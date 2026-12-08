//! `GET /v1/models`：只列别名，带 context_length。

mod common;

use serde_json::{Value, json};

const CONFIG: &str = r#"
    default_alias = "local-main"

    [backends.a]
    base_url = "http://127.0.0.1:1"
    protocols = ["openai", "anthropic"]

    [aliases.local-main]
    backend = "a"
    model = "/secret/path/model-a"
    context_length = 131072

    [aliases.local-think]
    backend = "a"
    model = "model-b"
"#;

#[tokio::test]
async fn lists_aliases_with_context_length() {
    let base = common::spawn_bustlepipe(CONFIG).await;
    let resp = reqwest::get(format!("{base}/v1/models")).await.unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();

    assert_eq!(
        body,
        json!({
            "object": "list",
            "data": [
                // local 继承它指向的 local-main 的 context_length
                {"id": "local", "object": "model", "owned_by": "bustlepipe", "context_length": 131072},
                {"id": "local-main", "object": "model", "owned_by": "bustlepipe", "context_length": 131072},
                // 没配 context_length 的别名不输出这个字段
                {"id": "local-think", "object": "model", "owned_by": "bustlepipe"},
            ]
        })
    );
}

#[tokio::test]
async fn does_not_leak_backend_model_ids() {
    let base = common::spawn_bustlepipe(CONFIG).await;
    let text = reqwest::get(format!("{base}/v1/models"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        !text.contains("/secret/path"),
        "响应里不应出现后端真实 model id：{text}"
    );
    assert!(!text.contains("model-b"));
}
