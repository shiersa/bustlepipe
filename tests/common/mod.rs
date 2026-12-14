//! 集成测试共用的辅助函数。
//!
//! `tests/` 下每个 .rs 文件都会被编译成独立的测试程序；放在 `tests/common/mod.rs`
//! 里的代码不会被当成测试程序，而是由各测试文件用 `mod common;` 引入。

// 每个测试文件只用到这里的一部分函数，没用到的会被报 dead_code；这是集成测试共用模块的常见情况。
#![allow(dead_code)]

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use bustlepipe::config::Config;
use bustlepipe::server;
use serde_json::{Value, json};

/// 在 127.0.0.1 的随机空闲端口上起一个 bustlepipe，返回它的基础 URL。
///
/// 端口写 0 让操作系统分配，测试之间不会抢端口。服务跑在 `tokio::spawn` 出来的
/// 后台任务里，测试函数结束、运行时关闭时它随之结束，不需要手动停。
pub async fn spawn_bustlepipe(config_toml: &str) -> String {
    let config = Config::from_toml_str(config_toml).expect("测试配置应当有效");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = server::app(server::AppState::new(config));
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

// ---- mock 后端 ----

/// 起一个 mock 推理后端，返回它的基础 URL。所有路由都走 `mock_handler`。
///
/// 它不保存状态，而是把「收到了什么」放进响应里回显，测试从响应里检查：
/// 这样不需要在测试和 mock 之间共享 `Arc<Mutex<..>>`。
pub async fn spawn_mock_backend() -> String {
    let app = Router::new()
        .route("/v1/chat/completions", post(mock_handler))
        .route("/v1/messages", post(mock_handler))
        .route("/v1/messages/count_tokens", post(mock_handler))
        // 状态接口探测后端时会 GET 这个路径。
        .route("/v1/models", get(mock_models))
        // mock 自己也是 axum，默认只收 2 MB；放开，好让大请求体测试测的是 bustlepipe 而不是 mock。
        .layer(axum::extract::DefaultBodyLimit::disable());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn mock_models() -> axum::Json<Value> {
    axum::Json(json!({"object": "list", "data": [{"id": "mock-model-1"}, {"id": "mock-model-2"}]}))
}

/// mock 的行为按请求里的 model（已被 bustlepipe 改写成后端真实 id）区分：
/// - `force-422`：返回 422 和一段后端自己的错误 JSON，用来测错误透传；
/// - `raw-order`：返回一段键顺序特意不按字母排的 JSON 原文，用来测键序保持；
/// - 其他：200，回显 `{"id", "model", "received": {path, headers, body}}`。
async fn mock_handler(uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let model = body["model"].as_str().unwrap_or_default().to_string();
    match model.as_str() {
        "force-422" => (
            StatusCode::UNPROCESSABLE_ENTITY,
            [("content-type", "application/json"), ("x-backend", "mock")],
            r#"{"detail":"backend says no"}"#,
        )
            .into_response(),
        "raw-order" => (
            [("content-type", "application/json")],
            r#"{"zeta":1,"model":"raw-order","alpha":{"model":"inner"},"num":0.5}"#,
        )
            .into_response(),
        _ => {
            // 把收到的请求头转成 JSON 对象回显（只取能转成字符串的）。
            let mut seen_headers = serde_json::Map::new();
            for (name, value) in headers.iter() {
                if let Ok(v) = value.to_str() {
                    seen_headers.insert(name.to_string(), json!(v));
                }
            }
            let received = json!({
                "path": uri.path_and_query().map(|pq| pq.as_str()).unwrap_or(""),
                "headers": seen_headers,
                "body": body,
            });
            (
                [("x-backend", "mock")],
                axum::Json(json!({"id": "resp-1", "model": model, "received": received})),
            )
                .into_response()
        }
    }
}

/// 一个肯定连不上的地址：先绑一个随机端口拿到端口号，再立刻关掉。
pub async fn dead_backend_url() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}")
}
