//! HTTP 层：路由表和各端点的处理函数。

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use serde::Serialize;

use crate::config::{Config, Protocol};
use crate::proxy;
use crate::stats::Stats;
use crate::status;

/// 连后端的超时：只限「建立 TCP 连接」这一段，秒级。
/// 读取不设总超时——长生成可能跑好几分钟（BRIEF「超时与断开」）。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// 请求体上限。axum 默认只收 2 MB，长上下文或带图片的请求会超，所以调大。
/// 不设成无限：防止一个异常请求把内存吃光。
const MAX_REQUEST_BODY: usize = 256 * 1024 * 1024;

/// 所有处理函数共享的状态。
///
/// `#[derive(Clone)]`：axum 每处理一个请求都会克隆一份状态。
/// - `Arc<Config>`：克隆只是引用计数 +1，不复制配置；配置启动后只读，不需要 `Mutex`。
/// - `reqwest::Client`：内部本身就是 Arc + 连接池，克隆同样很便宜，并且所有请求共用连接池。
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub client: reqwest::Client,
    /// 运行时统计。`Arc<Stats>`：所有请求往同一份里记；内部自己带锁，所以这里不用再包 `Mutex`。
    pub stats: Arc<Stats>,
}

impl AppState {
    pub fn new(config: Config) -> AppState {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            // 后端都在本机或局域网。不让 reqwest 读 HTTP_PROXY 之类的环境变量，
            // 否则开着代理的 shell 里，连 127.0.0.1 的请求也可能被送去代理。
            .no_proxy()
            .build()
            // 只有 TLS 后端初始化失败等极端情况才会出错，我们没启用 TLS；启动时出错就该直接停。
            .expect("building the HTTP client should not fail");
        AppState {
            config: Arc::new(config),
            client,
            stats: Arc::new(Stats::new()),
        }
    }
}

/// 组装路由表。测试和 main 用的是同一个函数，保证测到的就是实际跑的。
pub fn app(state: AppState) -> Router {
    Router::new()
        .route("/v1/models", get(list_models))
        .route("/v1/chat/completions", post(openai_chat))
        .route("/v1/messages", post(anthropic_messages))
        .route("/v1/messages/count_tokens", post(anthropic_messages))
        // 只读状态接口，不在 /v1 下：它不是推理 API 的一部分，`bustlepipe status` 读的就是它。
        .route("/status", get(status::handler))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY))
        // `with_state` 把状态交给 Router，处理函数用 `State<AppState>` 参数取出来。
        .with_state(state)
}

// ---- 转发端点 ----
//
// 处理函数的参数都是「提取器」：axum 按类型从请求里取出对应部分。
// `Bytes` 会读走整个请求体，所以必须放在最后一个参数。

async fn openai_chat(
    State(state): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy::forward(state, Protocol::Openai, uri, headers, body).await
}

/// `/v1/messages` 和 `/v1/messages/count_tokens` 共用：转发时保留原路径，所以不用区分。
async fn anthropic_messages(
    State(state): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy::forward(state, Protocol::Anthropic, uri, headers, body).await
}

// ---- /v1/models ----

/// `/v1/models` 的响应体，OpenAI 列表格式。
#[derive(Debug, Serialize)]
struct ModelList {
    object: &'static str,
    data: Vec<ModelEntry>,
}

#[derive(Debug, Serialize)]
struct ModelEntry {
    id: String,
    object: &'static str,
    owned_by: &'static str,
    /// 配置里没写就不输出这个字段，而不是输出 `null`。
    #[serde(skip_serializing_if = "Option::is_none")]
    context_length: Option<u64>,
}

/// `GET /v1/models`：只列别名（含默认别名 `local`），不暴露后端真实 model id。
///
/// 这是个 `async fn`：axum 在 tokio 运行时里调用它。函数体里没有要等待的 I/O，
/// 但处理函数统一写成 async，axum 才能把它当作 handler。
///
/// 参数里的 `State(state)` 是**模式解构**：把 `State` 包装拆开，直接拿到里面的 AppState。
async fn list_models(State(state): State<AppState>) -> Json<ModelList> {
    let config = &state.config;
    let data = config
        .alias_names()
        .into_iter()
        .map(|name| {
            // alias_names() 里的名字都能解析到（local 会解析到 default_alias），
            // 所以这里的 None 分支不会出现；写成 and_then 只是为了不 unwrap。
            let context_length = config.resolve(name).and_then(|r| r.alias.context_length);
            ModelEntry {
                id: name.to_string(),
                object: "model",
                owned_by: "bustlepipe",
                context_length,
            }
        })
        .collect();
    Json(ModelList {
        object: "list",
        data,
    })
}
