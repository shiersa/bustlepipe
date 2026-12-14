//! `GET /status`：别名指向、后端可达性、请求统计。

mod common;

use serde_json::{Value, json};

/// 两个后端：`up` 是 mock，`down` 是一个肯定连不上的地址。
async fn setup() -> String {
    let mock = common::spawn_mock_backend().await;
    let dead = common::dead_backend_url().await;
    let config = format!(
        r#"
        default_alias = "local-main"

        [backends.up]
        base_url = "{mock}"
        protocols = ["openai", "anthropic"]

        [backends.down]
        base_url = "{dead}"
        protocols = ["openai"]

        [aliases.local-main]
        backend = "up"
        model = "/real/model/path"

        [aliases.local-dead]
        backend = "down"
        model = "dead-model"
        "#
    );
    common::spawn_bustlepipe(&config).await
}

async fn get_status(base: &str) -> Value {
    let resp = reqwest::get(format!("{base}/status")).await.unwrap();
    assert_eq!(resp.status(), 200);
    resp.json().await.unwrap()
}

async fn chat(base: &str, model: &str) -> u16 {
    reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": model, "messages": []}))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
async fn fresh_instance_reports_aliases_backends_and_zero_requests() {
    let base = setup().await;
    let s = get_status(&base).await;

    assert_eq!(s["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(s["in_flight"], 0);
    assert_eq!(s["window_secs"], 3600);
    assert_eq!(
        s["requests"],
        json!({"total": 0, "client_errors": 0, "server_errors": 0, "stream_broken": 0})
    );
    assert_eq!(s["last_request"], Value::Null);

    assert_eq!(
        s["aliases"],
        json!([
            // 默认别名只说明它指向谁，请求数记在目标别名上
            {"name": "local", "points_to": "local-main", "backend": "up"},
            {"name": "local-dead", "backend": "down", "requests": 0},
            {"name": "local-main", "backend": "up", "requests": 0},
        ])
    );

    let backends = s["backends"].as_array().unwrap();
    assert_eq!(backends.len(), 2);
    // BTreeMap 按名字排序：down 在前。
    assert_eq!(backends[0]["name"], "down");
    assert_eq!(backends[0]["state"], "down");
    assert_eq!(backends[0]["models"], json!([]));
    assert!(backends[0]["detail"].is_string(), "连不上要给出原因");
    assert_eq!(backends[1]["name"], "up");
    assert_eq!(backends[1]["state"], "up");
    assert_eq!(
        backends[1]["models"],
        json!(["mock-model-1", "mock-model-2"])
    );
    assert!(backends[1].get("detail").is_none());
}

#[tokio::test]
async fn requests_are_counted_by_outcome_and_alias() {
    let base = setup().await;
    assert_eq!(chat(&base, "local-main").await, 200);
    assert_eq!(chat(&base, "local").await, 200); // 记在 local-main 上
    assert_eq!(chat(&base, "no-such-alias").await, 404);
    assert_eq!(chat(&base, "local-dead").await, 503);

    let s = get_status(&base).await;
    assert_eq!(
        s["requests"],
        json!({"total": 4, "client_errors": 1, "server_errors": 1, "stream_broken": 0})
    );
    assert_eq!(s["in_flight"], 0, "请求都结束了");

    let aliases = s["aliases"].as_array().unwrap();
    let count = |name: &str| {
        aliases
            .iter()
            .find(|a| a["name"] == name)
            .unwrap_or_else(|| panic!("没有别名 {name}"))["requests"]
            .clone()
    };
    assert_eq!(count("local-main"), 2);
    assert_eq!(count("local-dead"), 1);

    let last = &s["last_request"];
    assert_eq!(last["alias"], "local-dead");
    assert_eq!(last["status"], 503);
    assert_eq!(last["stream"], Value::Null);
    assert!(last["secs"].is_number());
    assert!(last["time"].is_string());
}

#[tokio::test]
async fn status_requests_themselves_are_not_counted() {
    let base = setup().await;
    get_status(&base).await;
    get_status(&base).await;
    let s = get_status(&base).await;
    assert_eq!(s["requests"]["total"], 0);
    assert_eq!(s["last_request"], Value::Null);
}

#[tokio::test]
async fn does_not_change_models_endpoint() {
    // 状态接口会给出后端地址和后端报告的模型；/v1/models 仍然只列别名。
    let base = setup().await;
    let text = reqwest::get(format!("{base}/v1/models"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!text.contains("/real/model/path"), "{text}");
    assert!(!text.contains("mock-model-1"), "{text}");
}
