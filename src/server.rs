//! HTTP 层：路由表和各端点的处理函数。

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::routing::get;
use serde::Serialize;

use crate::config::Config;

/// 所有处理函数共享的状态。
///
/// `Arc`（原子引用计数指针）让多个并发请求同时只读地共享同一份 Config：
/// 克隆 `Arc` 只是把计数加一，不复制配置本身。配置启动后不再修改（不做热重载），
/// 所以不需要 `Mutex`。
pub type AppState = Arc<Config>;

/// 组装路由表。测试和 main 用的是同一个函数，保证测到的就是实际跑的。
pub fn app(config: AppState) -> Router {
    Router::new()
        .route("/v1/models", get(list_models))
        // `with_state` 把状态交给 Router，处理函数用 `State<AppState>` 参数取出来。
        .with_state(config)
}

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
/// 参数里的 `State(config)` 是**模式解构**：把 `State` 包装拆开，直接拿到里面的 Arc。
async fn list_models(State(config): State<AppState>) -> Json<ModelList> {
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
