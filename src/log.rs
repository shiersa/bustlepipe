//! 访问日志：每个请求一行，只记别名、后端、状态码、耗时，不记请求内容。
//!
//! 写到 stderr；部署时由 launchd 的 plist 把 stderr 重定向到日志文件。
//! `eprintln!` 每次调用都会锁住 stderr 再写，多个请求并发时也不会把两行搅在一起。

use std::sync::Arc;
use std::time::Instant;

use crate::stats::{InFlight, Stats};

/// 本地时间，精确到毫秒，例如 `2026-12-08 17:03:01.123`。
pub fn timestamp() -> String {
    chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string()
}

/// 本地时间，精确到秒，例如 `2026-12-08 17:03:01`。状态接口里给人看的时间用它。
pub fn timestamp_secs() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 带时间戳打印一行（启动信息等非请求日志也用它）。
pub fn info(message: &str) {
    eprintln!("{} {message}", timestamp());
}

/// 一个请求的日志信息，在处理过程中逐步填写，最后写一行。
///
/// 派生 `Clone`：流式响应要把一份交给流，在流结束时再写。
#[derive(Debug, Clone)]
pub struct RequestLog {
    start: Instant,
    path: String,
    /// 调用方请求里写的 model（可能是未知别名）。
    pub requested: Option<String>,
    /// 实际命中的别名（请求 `local` 时这里是它指向的别名）。
    pub alias: Option<String>,
    pub backend: Option<String>,
    /// 已把日志交给流式响应体，由它在流结束时写；`forward` 不再重复写。
    pub handed_to_stream: bool,
    /// 运行时统计：写日志行的同时往这里记一笔。
    stats: Arc<Stats>,
    /// 「这个请求正在处理」的凭证，见 `stats::InFlight`。
    ///
    /// 包在 `Arc` 里：流式响应会把日志克隆一份交给流，两份共用同一个凭证，
    /// 等两份都被丢弃（处理函数返回、且流也结束）计数才减一，不会减两次。
    /// 字段名以下划线开头：它只靠「存在」和「被丢弃」起作用，没有代码去读它。
    _in_flight: Arc<InFlight>,
}

impl RequestLog {
    /// 只记路径，不记查询串（查询串理论上也可能带内容）。
    pub fn new(path: &str, stats: Arc<Stats>) -> RequestLog {
        RequestLog {
            _in_flight: Arc::new(InFlight::new(stats.clone())),
            stats,
            start: Instant::now(),
            path: path.to_string(),
            requested: None,
            alias: None,
            backend: None,
            handed_to_stream: false,
        }
    }

    /// 写一行到 stderr，同时记进运行时统计。
    /// `stream` 是流式响应的结局（done / backend_error / client_disconnected），非流式传 None。
    pub fn write(&self, status: u16, stream: Option<&str>) {
        eprintln!("{} {}", timestamp(), self.format_line(status, stream));
        self.stats.record(
            self.alias.as_deref(),
            status,
            stream,
            self.start.elapsed().as_secs_f64(),
        );
    }

    /// 拼出日志行（不含时间戳）。拆成纯函数，测试不必截取 stderr。
    fn format_line(&self, status: u16, stream: Option<&str>) -> String {
        // `as_deref()`：把 `Option<String>` 借成 `Option<&str>`，再 `unwrap_or("-")` 给缺省值。
        let requested = self.requested.as_deref().unwrap_or("-");
        let alias = self.alias.as_deref().unwrap_or("-");
        let backend = self.backend.as_deref().unwrap_or("-");
        let stream = match stream {
            Some(outcome) => format!(" stream={outcome}"),
            None => String::new(),
        };
        format!(
            "POST {} model={requested} alias={alias} backend={backend} status={status}{stream} {:.3}s",
            self.path,
            self.start.elapsed().as_secs_f64(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolved_request_line() {
        let mut log = RequestLog::new("/v1/messages", Arc::new(Stats::new()));
        log.requested = Some("local".into());
        log.alias = Some("local-main".into());
        log.backend = Some("b1".into());
        let line = log.format_line(200, Some("done"));
        assert!(
            line.starts_with(
                "POST /v1/messages model=local alias=local-main backend=b1 status=200 stream=done "
            ),
            "{line}"
        );
        assert!(line.ends_with('s'), "以耗时结尾：{line}");
    }

    #[test]
    fn unknown_alias_line_uses_dashes() {
        let mut log = RequestLog::new("/v1/chat/completions", Arc::new(Stats::new()));
        log.requested = Some("nope".into());
        let line = log.format_line(404, None);
        assert!(
            line.starts_with("POST /v1/chat/completions model=nope alias=- backend=- status=404 "),
            "{line}"
        );
        assert!(!line.contains("stream="));
    }
}
