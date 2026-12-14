//! 状态：`GET /status` 接口（服务端）和 `bustlepipe status` 子命令（客户端）共用的部分。
//!
//! 两边用同一组结构体：服务端把它序列化成 JSON，命令行把 JSON 反序列化回来再排版打印。
//! 内容只有 bustlepipe 自己知道的事：别名指向、后端是否连得上、请求统计。

use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::State;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{Backend, Config, DEFAULT_ALIAS};
use crate::server::AppState;
use crate::stats::{Counts, LastRequest, WINDOW};

/// 探测一个后端最多等这么久。推理服务常是串行的，正在生成时可能顾不上回应，
/// 所以超时不等于挂了，单独报成「无响应」。
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// 命令行等 `/status` 的时间：要比上面的探测超时长，否则服务端还在等后端，这边先放弃了。
const FETCH_TIMEOUT: Duration = Duration::from_secs(6);

/// `GET /status` 的响应体。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusReport {
    pub version: String,
    pub listen: String,
    pub started_at: String,
    pub uptime_secs: u64,
    /// 正在处理的请求数（含还没流完的流式响应）。
    pub in_flight: usize,
    /// 下面的请求统计覆盖最近多少秒。
    pub window_secs: u64,
    pub requests: Counts,
    pub last_request: Option<LastRequest>,
    pub aliases: Vec<AliasStatus>,
    pub backends: Vec<BackendStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AliasStatus {
    pub name: String,
    /// 只有默认别名 `local` 有：它指向哪个别名。
    /// `default`：JSON 里没有这个键时填 `None`；`skip_serializing_if`：是 `None` 时不输出这个键。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points_to: Option<String>,
    pub backend: String,
    /// 统计窗口内命中这个别名的请求数。`local` 的请求记在它指向的别名上，所以它自己没有这一项。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendStatus {
    pub name: String,
    pub base_url: String,
    pub state: BackendState,
    /// 后端的 `/v1/models` 报告的 model id；拿不到就是空的。
    pub models: Vec<String>,
    /// 给人看的补充说明（连不上的原因等）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// 探测花的毫秒数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe_ms: Option<u64>,
}

/// `rename_all = "snake_case"`：JSON 里写成 `"up"` / `"down"` / `"no_response"`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendState {
    /// 连得上，并且有 HTTP 响应。
    Up,
    /// 连不上（没在监听、地址不对）。
    Down,
    /// 连上了，但限时内没有响应：可能正忙着生成，也可能卡住了，从外面分不出来。
    NoResponse,
}

// ---- 服务端 ----

/// `GET /status`。
pub async fn handler(State(state): State<AppState>) -> Json<StatusReport> {
    Json(build_report(&state).await)
}

async fn build_report(state: &AppState) -> StatusReport {
    let config: &Config = &state.config;
    let summary = state.stats.summary();

    let mut aliases = Vec::new();
    for name in config.alias_names() {
        // alias_names() 里的名字都能解析到，这里的 else 分支不会走到。
        let Some(r) = config.resolve(name) else {
            continue;
        };
        let is_pointer = name == DEFAULT_ALIAS;
        aliases.push(AliasStatus {
            name: name.to_string(),
            points_to: is_pointer.then(|| r.alias_name.to_string()),
            backend: r.backend_name.to_string(),
            requests: if is_pointer {
                None
            } else {
                Some(summary.by_alias.get(name).copied().unwrap_or(0))
            },
        });
    }

    // 所有后端同时探测：`map` 只是造出一批还没开始跑的 future，`join_all` 把它们一起推进，
    // 等全部完成后按原顺序给出结果。总耗时取决于最慢的那个，而不是全部相加。
    let probes = config
        .backends
        .iter()
        .map(|(name, backend)| probe_backend(&state.client, name, backend));
    let backends = join_all(probes).await;

    StatusReport {
        version: env!("CARGO_PKG_VERSION").to_string(),
        listen: config.listen.clone(),
        started_at: state.stats.started_at().to_string(),
        uptime_secs: state.stats.uptime().as_secs(),
        in_flight: state.stats.in_flight(),
        window_secs: WINDOW.as_secs(),
        requests: summary.counts,
        last_request: summary.last,
        aliases,
        backends,
    }
}

/// 探测一个后端：`GET <base_url>/v1/models`。只读、不触发推理。
async fn probe_backend(client: &reqwest::Client, name: &str, backend: &Backend) -> BackendStatus {
    let url = format!("{}/v1/models", backend.base_url.trim_end_matches('/'));
    let started = Instant::now();
    // 这里的 `timeout` 管的是「发请求到读完响应体」的整段时间。
    let result = async {
        let response = client.get(&url).timeout(PROBE_TIMEOUT).send().await?;
        let status = response.status();
        let body = response.bytes().await?;
        // `Ok::<_, reqwest::Error>`：async 块没有函数签名，要这样告诉编译器 `?` 的错误类型。
        Ok::<_, reqwest::Error>((status, body))
    }
    .await;
    let probe_ms = Some(started.elapsed().as_millis() as u64);

    let (state, models, detail) = match result {
        Ok((status, body)) => {
            let models = model_ids(&body);
            let detail = if status.is_success() {
                None
            } else {
                Some(format!("GET /v1/models 返回 {}", status.as_u16()))
            };
            (BackendState::Up, models, detail)
        }
        // 先判断超时：连接阶段超时也算「无响应」而不是「连不上」。
        Err(e) if e.is_timeout() => (
            BackendState::NoResponse,
            Vec::new(),
            Some(format!("{} 秒内没有响应", PROBE_TIMEOUT.as_secs())),
        ),
        Err(e) => (BackendState::Down, Vec::new(), Some(root_cause(&e))),
    };
    BackendStatus {
        name: name.to_string(),
        base_url: backend.base_url.clone(),
        state,
        models,
        detail,
        probe_ms,
    }
}

/// 错误链最里面那一层的说明。
///
/// reqwest 的错误是一层包一层的：最外层只说「发请求出错」，真正的原因（比如
/// `Connection refused`）在里面。`source()` 给出下一层，一直走到没有下一层为止。
/// `&dyn Error`：只要求「是个错误」，不关心每一层的具体类型。
fn root_cause(error: &dyn std::error::Error) -> String {
    let mut current = error;
    while let Some(inner) = current.source() {
        current = inner;
    }
    current.to_string()
}

/// 从 `/v1/models` 的响应里取出 `data[].id`。格式对不上就返回空列表，不算错误。
fn model_ids(body: &[u8]) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let Some(data) = value.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    data.iter()
        // `filter_map`：闭包返回 Some 的留下，返回 None 的跳过。
        .filter_map(|entry| entry.get("id").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

// ---- 命令行一侧 ----

/// 由配置里的监听地址推出「从本机怎么连它」。
/// `0.0.0.0` 表示监听所有网卡，本身不是一个能连的地址，换成回环地址。
pub fn local_base_url(listen: &str) -> String {
    // `rsplit_once(':')` 从右边找第一个冒号：IPv6 地址本身带冒号，端口总在最后一个冒号后面。
    let Some((host, port)) = listen.rsplit_once(':') else {
        return format!("http://{listen}");
    };
    let host = match host {
        "" | "0.0.0.0" => "127.0.0.1",
        "[::]" => "[::1]",
        other => other,
    };
    format!("http://{host}:{port}")
}

/// 向正在运行的 bustlepipe 要状态。出错时返回给人看的原因。
pub async fn fetch(client: &reqwest::Client, base_url: &str) -> Result<StatusReport, String> {
    let url = format!("{base_url}/status");
    let response = client
        .get(&url)
        .timeout(FETCH_TIMEOUT)
        .send()
        .await
        .map_err(|e| {
            if e.is_connect() {
                format!("连不上 {base_url}：bustlepipe 没在运行，或监听地址与这份配置不一致")
            } else {
                format!("请求 {url} 失败：{e}")
            }
        })?;
    let status = response.status();
    if status.as_u16() == 404 {
        return Err(format!(
            "{base_url} 没有 /status 接口：正在运行的可能是旧版本，重新构建并重启后再试"
        ));
    }
    if !status.is_success() {
        return Err(format!("{url} 返回 {}", status.as_u16()));
    }
    let body = response
        .bytes()
        .await
        .map_err(|e| format!("读取 {url} 的响应失败：{e}"))?;
    serde_json::from_slice(&body).map_err(|e| format!("{url} 的响应不是预期的格式：{e}"))
}

/// 把状态排成给人看的多行文本。纯函数：不做 I/O，测试直接比较字符串。
pub fn render(report: &StatusReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "bustlepipe {} · 监听 {} · 已运行 {}（{} 启动）· 处理中 {}\n",
        report.version,
        report.listen,
        format_duration(report.uptime_secs),
        report.started_at,
        report.in_flight
    ));
    let window = format!("近 {} 分钟", report.window_secs / 60);

    out.push_str("\n别名\n");
    let name_width = max_width(report.aliases.iter().map(|a| a.name.as_str()));
    let backend_width = max_width(report.aliases.iter().map(|a| a.backend.as_str()));
    for a in &report.aliases {
        let line = match (&a.points_to, a.requests) {
            (Some(target), _) => format!("  {} = {}", pad(&a.name, name_width), target),
            (None, Some(n)) => format!(
                "  {} → {}  {window} {n} 次",
                pad(&a.name, name_width),
                pad(&a.backend, backend_width)
            ),
            (None, None) => format!("  {} → {}", pad(&a.name, name_width), a.backend),
        };
        out.push_str(line.trim_end());
        out.push('\n');
    }

    out.push_str("\n后端\n");
    let name_width = max_width(report.backends.iter().map(|b| b.name.as_str()));
    let url_width = max_width(report.backends.iter().map(|b| b.base_url.as_str()));
    for b in &report.backends {
        let state = match b.state {
            BackendState::Up => "在线",
            BackendState::Down => "连不上",
            BackendState::NoResponse => "无响应",
        };
        // 最后一列：后端的 /v1/models 列出的模型，以及补充说明（连不上的原因等）。
        // 写明是「模型列表」：有的后端会把本机缓存里的模型都列出来，列出不等于已加载。
        let mut tail = if b.models.is_empty() {
            String::new()
        } else {
            format!("模型列表：{}", b.models.join(", "))
        };
        if let Some(detail) = &b.detail {
            if !tail.is_empty() {
                tail.push_str(" · ");
            }
            tail.push_str(detail);
        }
        let line = format!(
            "  {}  {}  {}  {tail}",
            pad(&b.name, name_width),
            pad(state, 6),
            pad(&b.base_url, url_width)
        );
        out.push_str(line.trim_end());
        out.push('\n');
    }

    let c = &report.requests;
    out.push_str(&format!(
        "\n{window}：{} 次请求 · 4xx {} · 5xx {} · 流中断 {}\n",
        c.total, c.client_errors, c.server_errors, c.stream_broken
    ));
    match &report.last_request {
        Some(last) => {
            let stream = match &last.stream {
                Some(outcome) => format!(" · stream={outcome}"),
                None => String::new(),
            };
            out.push_str(&format!(
                "最近一条：{} · {} · {}{stream} · {:.2}s\n",
                last.time,
                last.alias.as_deref().unwrap_or("（未命中别名）"),
                last.status,
                last.secs
            ));
        }
        None => out.push_str("最近一条：启动以来还没有请求\n"),
    }
    out
}

/// `3天 04:05:06` 或 `04:05:06`。
fn format_duration(total_secs: u64) -> String {
    let (days, rest) = (total_secs / 86_400, total_secs % 86_400);
    let clock = format!(
        "{:02}:{:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    );
    if days > 0 {
        format!("{days}天 {clock}")
    } else {
        clock
    }
}

/// 在终端里占几列：ASCII 字符占 1 列，其余（中文等）按 2 列算。
/// 这是个近似，够对齐别名、后端名和状态词用，所以没有为它引入专门的依赖。
fn display_width(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

fn max_width<'a>(items: impl Iterator<Item = &'a str>) -> usize {
    items.map(display_width).max().unwrap_or(0)
}

/// 右侧补空格到指定列宽。标准库的 `{:<8}` 按字符数补，遇到中文会对不齐，所以自己算。
fn pad(text: &str, width: usize) -> String {
    let missing = width.saturating_sub(display_width(text));
    format!("{text}{}", " ".repeat(missing))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> StatusReport {
        StatusReport {
            version: "0.1.0".into(),
            listen: "0.0.0.0:4517".into(),
            started_at: "2026-12-08 23:40:12".into(),
            uptime_secs: 2 * 86_400 + 3 * 3600 + 4 * 60 + 5,
            in_flight: 1,
            window_secs: 3600,
            requests: Counts {
                total: 12,
                client_errors: 1,
                server_errors: 2,
                stream_broken: 0,
            },
            last_request: Some(LastRequest {
                time: "2026-12-14 13:20:01".into(),
                alias: Some("local-main".into()),
                status: 200,
                secs: 0.678,
                stream: Some("done".into()),
            }),
            aliases: vec![
                AliasStatus {
                    name: "local".into(),
                    points_to: Some("local-main".into()),
                    backend: "backend-a".into(),
                    requests: None,
                },
                AliasStatus {
                    name: "local-main".into(),
                    points_to: None,
                    backend: "backend-a".into(),
                    requests: Some(12),
                },
                AliasStatus {
                    name: "local-think".into(),
                    points_to: None,
                    backend: "b".into(),
                    requests: Some(0),
                },
            ],
            backends: vec![
                BackendStatus {
                    name: "backend-a".into(),
                    base_url: "http://127.0.0.1:8001".into(),
                    state: BackendState::Up,
                    models: vec!["example-model".into()],
                    detail: None,
                    probe_ms: Some(3),
                },
                BackendStatus {
                    name: "b".into(),
                    base_url: "http://127.0.0.1:8002".into(),
                    state: BackendState::Down,
                    models: vec![],
                    detail: Some("connection refused".into()),
                    probe_ms: Some(1),
                },
            ],
        }
    }

    #[test]
    fn render_lays_out_all_sections() {
        let want = "\
bustlepipe 0.1.0 · 监听 0.0.0.0:4517 · 已运行 2天 03:04:05（2026-12-08 23:40:12 启动）· 处理中 1

别名
  local       = local-main
  local-main  → backend-a  近 60 分钟 12 次
  local-think → b          近 60 分钟 0 次

后端
  backend-a  在线    http://127.0.0.1:8001  模型列表：example-model
  b          连不上  http://127.0.0.1:8002  connection refused

近 60 分钟：12 次请求 · 4xx 1 · 5xx 2 · 流中断 0
最近一条：2026-12-14 13:20:01 · local-main · 200 · stream=done · 0.68s
";
        assert_eq!(render(&sample()), want);
    }

    #[test]
    fn render_without_any_request() {
        let mut report = sample();
        report.last_request = None;
        report.uptime_secs = 59;
        let text = render(&report);
        assert!(text.contains("已运行 00:00:59"), "{text}");
        assert!(text.contains("最近一条：启动以来还没有请求"), "{text}");
    }

    #[test]
    fn report_survives_json_round_trip() {
        let report = sample();
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains(r#""state":"up""#), "{json}");
        assert!(json.contains(r#""state":"down""#), "{json}");
        let back: StatusReport = serde_json::from_str(&json).unwrap();
        assert_eq!(back, report);
    }

    #[test]
    fn local_base_url_maps_wildcard_to_loopback() {
        assert_eq!(local_base_url("0.0.0.0:4517"), "http://127.0.0.1:4517");
        assert_eq!(local_base_url("127.0.0.1:8080"), "http://127.0.0.1:8080");
        assert_eq!(local_base_url("192.0.2.7:4517"), "http://192.0.2.7:4517");
        assert_eq!(local_base_url("[::]:4517"), "http://[::1]:4517");
        assert_eq!(local_base_url(":4517"), "http://127.0.0.1:4517");
    }

    #[test]
    fn model_ids_tolerates_unexpected_bodies() {
        assert_eq!(
            model_ids(br#"{"data":[{"id":"a"},{"nope":1},{"id":"b"}]}"#),
            vec!["a", "b"]
        );
        assert!(model_ids(b"not json").is_empty());
        assert!(model_ids(br#"{"data":"x"}"#).is_empty());
    }
}
