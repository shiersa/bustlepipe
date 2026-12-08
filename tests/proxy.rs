//! 非流式转发：别名路由、model 改写、错误格式（验收标准 1）。

mod common;

use serde_json::{Value, json};

/// 起一个 mock 后端和一个指向它的 bustlepipe，返回 bustlepipe 的基础 URL。
///
/// 别名：
/// - local-main / local（默认）→ mock，model-a，两种协议
/// - local-openai-only → mock，只声明 openai 协议
/// - local-422 / local-raw → mock 的特殊行为（见 common::mock_handler）
/// - local-dead → 连不上的后端
/// - local-rw → mock，带请求改写配置（思考默认关、剔除 enable_mtp 与 output_config.format、补采样参数、reasoning_effort 对照表）
async fn setup() -> String {
    let mock = common::spawn_mock_backend().await;
    let dead = common::dead_backend_url().await;
    let config = format!(
        r#"
        default_alias = "local-main"

        [backends.mock]
        base_url = "{mock}/"
        protocols = ["openai", "anthropic"]

        [backends.mock-openai]
        base_url = "{mock}"
        protocols = ["openai"]

        [backends.dead]
        base_url = "{dead}"
        protocols = ["openai", "anthropic"]

        [aliases.local-main]
        backend = "mock"
        model = "model-a"

        [aliases.local-openai-only]
        backend = "mock-openai"
        model = "model-a"

        [aliases.local-422]
        backend = "mock"
        model = "force-422"

        [aliases.local-raw]
        backend = "mock"
        model = "raw-order"

        [aliases.local-dead]
        backend = "dead"
        model = "model-a"

        [aliases.local-rw]
        backend = "mock"
        model = "model-rw"
        thinking_default = false
        drop_fields = ["enable_mtp", "output_config.format"]
        sampling = {{ temperature = 1.0, top_p = 0.95, top_k = 20 }}
        reasoning_effort_map = {{ high = "high", none = "off" }}
        "#
    );
    common::spawn_bustlepipe(&config).await
}

async fn post_json(url: &str, body: &Value) -> (u16, Value) {
    let resp = reqwest::Client::new()
        .post(url)
        .json(body)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap())
}

// ---- 路由与 model 改写 ----

#[tokio::test]
async fn openai_routes_alias_and_rewrites_model_both_ways() {
    let base = setup().await;
    let request = json!({
        "model": "local-main",
        "messages": [{"role": "user", "content": "hi"}],
        "temperature": 0.3,
    });
    let (status, body) = post_json(&format!("{base}/v1/chat/completions"), &request).await;
    assert_eq!(status, 200);

    // 后端收到的是真实 model id，其他字段不变。
    let received = &body["received"];
    assert_eq!(received["path"], "/v1/chat/completions");
    assert_eq!(
        received["body"],
        json!({
            "model": "model-a",
            "messages": [{"role": "user", "content": "hi"}],
            "temperature": 0.3,
        })
    );
    // 调用方拿到的顶层 model 是别名；其余字段（id 等）原样。
    assert_eq!(body["model"], "local-main");
    assert_eq!(body["id"], "resp-1");
}

#[tokio::test]
async fn default_alias_local_routes_to_default_target_and_echoes_local() {
    let base = setup().await;
    let (status, body) = post_json(
        &format!("{base}/v1/chat/completions"),
        &json!({"model": "local", "messages": []}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["received"]["body"]["model"], "model-a");
    // 调用方请求的是 local，响应里也回 local。
    assert_eq!(body["model"], "local");
}

#[tokio::test]
async fn anthropic_messages_forwards_query_and_headers() {
    let base = setup().await;
    let resp = reqwest::Client::new()
        .post(format!("{base}/v1/messages?beta=true"))
        .header("anthropic-version", "2023-06-01")
        .header("anthropic-beta", "some-beta")
        .header("x-api-key", "dummy")
        .header("accept-encoding", "gzip")
        .json(&json!({"model": "local-main", "max_tokens": 10, "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    // 后端的响应头原样转回来。
    assert_eq!(resp.headers()["x-backend"], "mock");
    let body: Value = resp.json().await.unwrap();
    let received = &body["received"];
    assert_eq!(received["path"], "/v1/messages?beta=true");
    assert_eq!(received["headers"]["anthropic-version"], "2023-06-01");
    assert_eq!(received["headers"]["anthropic-beta"], "some-beta");
    assert_eq!(received["headers"]["x-api-key"], "dummy");
    // accept-encoding 不转发：后端若压缩，我们就改不了 model。
    assert!(received["headers"].get("accept-encoding").is_none());
    assert_eq!(body["model"], "local-main");
}

#[tokio::test]
async fn anthropic_count_tokens_is_forwarded() {
    let base = setup().await;
    let (status, body) = post_json(
        &format!("{base}/v1/messages/count_tokens"),
        &json!({"model": "local", "messages": []}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["received"]["path"], "/v1/messages/count_tokens");
    assert_eq!(body["received"]["body"]["model"], "model-a");
}

#[tokio::test]
async fn response_rewrites_only_top_level_model_and_keeps_raw_order() {
    let base = setup().await;
    let text = reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": "local-raw", "messages": []}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    // 只换顶层 model；嵌套的 model、键顺序、其他值都不动。
    assert_eq!(
        text,
        r#"{"zeta":1,"model":"local-raw","alpha":{"model":"inner"},"num":0.5}"#
    );
}

#[tokio::test]
async fn backend_error_status_and_body_pass_through() {
    let base = setup().await;
    let resp = reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": "local-422", "messages": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 422);
    assert_eq!(resp.headers()["x-backend"], "mock");
    assert_eq!(
        resp.text().await.unwrap(),
        r#"{"detail":"backend says no"}"#
    );
}

#[tokio::test]
async fn large_request_body_over_axum_default_limit_is_accepted() {
    let base = setup().await;
    // 3 MB 的消息内容，超过 axum 默认的 2 MB 上限。
    let big = "x".repeat(3 * 1024 * 1024);
    let (status, body) = post_json(
        &format!("{base}/v1/chat/completions"),
        &json!({"model": "local", "messages": [{"role": "user", "content": big}]}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        body["received"]["body"]["messages"][0]["content"]
            .as_str()
            .unwrap()
            .len(),
        3 * 1024 * 1024
    );
}

// ---- 错误：404 未知别名 ----

#[tokio::test]
async fn unknown_alias_openai_404_lists_aliases() {
    let base = setup().await;
    let (status, body) = post_json(
        &format!("{base}/v1/chat/completions"),
        &json!({"model": "local-nope", "messages": []}),
    )
    .await;
    assert_eq!(status, 404);
    let err = &body["error"];
    assert_eq!(err["type"], "invalid_request_error");
    assert_eq!(err["code"], "model_not_found");
    assert_eq!(err["param"], "model");
    let message = err["message"].as_str().unwrap();
    assert!(message.contains("local-nope"), "{message}");
    // 列表以默认别名 local 开头，其余按字母序，所有别名都在。
    assert!(
        message.contains("available aliases: local, local-422, local-dead, local-main"),
        "{message}"
    );
    assert_eq!(err["available_aliases"][0], "local");
}

#[tokio::test]
async fn unknown_alias_anthropic_404_format() {
    let base = setup().await;
    let (status, body) = post_json(
        &format!("{base}/v1/messages"),
        &json!({"model": "claude-whatever", "max_tokens": 1, "messages": []}),
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["type"], "not_found_error");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("claude-whatever")
    );
    assert_eq!(body["error"]["available_aliases"][0], "local");
}

#[tokio::test]
async fn backend_real_model_id_is_not_an_alias() {
    let base = setup().await;
    let (status, _) = post_json(
        &format!("{base}/v1/chat/completions"),
        &json!({"model": "model-a", "messages": []}),
    )
    .await;
    assert_eq!(status, 404);
}

// ---- 错误：503 后端连不上 ----

#[tokio::test]
async fn dead_backend_openai_503_names_alias_and_backend() {
    let base = setup().await;
    let (status, body) = post_json(
        &format!("{base}/v1/chat/completions"),
        &json!({"model": "local-dead", "messages": []}),
    )
    .await;
    assert_eq!(status, 503);
    assert_eq!(body["error"]["type"], "server_error");
    assert_eq!(body["error"]["code"], "backend_unavailable");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.contains("local-dead"), "{message}");
    assert!(message.contains("`dead`"), "{message}");
}

#[tokio::test]
async fn dead_backend_anthropic_503_format() {
    let base = setup().await;
    let (status, body) = post_json(
        &format!("{base}/v1/messages"),
        &json!({"model": "local-dead", "max_tokens": 1, "messages": []}),
    )
    .await;
    assert_eq!(status, 503);
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["type"], "api_error");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("local-dead")
    );
}

// ---- 错误：400 ----

#[tokio::test]
async fn unsupported_protocol_is_rejected_not_translated() {
    let base = setup().await;
    let (status, body) = post_json(
        &format!("{base}/v1/messages"),
        &json!({"model": "local-openai-only", "max_tokens": 1, "messages": []}),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["type"], "invalid_request_error");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("anthropic")
    );
}

#[tokio::test]
async fn invalid_json_and_missing_model_are_400() {
    let base = setup().await;
    let client = reqwest::Client::new();

    let resp = client
        .post(format!("{base}/v1/chat/completions"))
        .header("content-type", "application/json")
        .body("{not json")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"]["type"], "invalid_request_error");

    let (status, body) = post_json(
        &format!("{base}/v1/messages"),
        &json!({"max_tokens": 1, "messages": []}),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["type"], "error");
    assert!(body["error"]["message"].as_str().unwrap().contains("model"));
}

// ---- 请求改写（思考开关、采样参数补缺省、剔除无效字段） ----

#[tokio::test]
async fn request_rewrite_applies_on_both_protocols() {
    let base = setup().await;
    for path in ["/v1/chat/completions", "/v1/messages"] {
        let (status, body) = post_json(
            &format!("{base}{path}"),
            &json!({"model": "local-rw", "max_tokens": 5, "messages": [],
                    "temperature": 0.3, "enable_mtp": true}),
        )
        .await;
        assert_eq!(status, 200, "{path}");
        assert_eq!(
            body["received"]["body"],
            json!({
                "model": "model-rw",
                "max_tokens": 5,
                "messages": [],
                "temperature": 0.3,       // 调用方给了，不覆盖
                "top_p": 0.95,            // 补缺省
                "top_k": 20,              // 补缺省
                "enable_thinking": false  // 调用方没表达偏好 → 注入别名默认值
                // enable_mtp 已剔除
            }),
            "{path}"
        );
    }
}

#[tokio::test]
async fn caller_thinking_choice_is_not_overridden() {
    let base = setup().await;
    let (_, body) = post_json(
        &format!("{base}/v1/messages"),
        &json!({"model": "local-rw", "max_tokens": 5, "messages": [],
                "thinking": {"type": "enabled", "budget_tokens": 2048}}),
    )
    .await;
    let received = &body["received"]["body"];
    assert_eq!(
        received["thinking"],
        json!({"type": "enabled", "budget_tokens": 2048})
    );
    assert!(
        received.get("enable_thinking").is_none(),
        "不应再注入默认值"
    );

    // reasoning_effort 在对照表里：按表改写（这里是恒等映射），不注入默认值。
    let (_, body) = post_json(
        &format!("{base}/v1/chat/completions"),
        &json!({"model": "local-rw", "messages": [], "reasoning_effort": "high"}),
    )
    .await;
    let received = &body["received"]["body"];
    assert_eq!(received["reasoning_effort"], "high");
    assert!(received.get("enable_thinking").is_none());

    // 对照表里的非恒等映射。
    let (_, body) = post_json(
        &format!("{base}/v1/chat/completions"),
        &json!({"model": "local-rw", "messages": [], "reasoning_effort": "none"}),
    )
    .await;
    assert_eq!(body["received"]["body"]["reasoning_effort"], "off");

    // 不在对照表里：不透传（模型模板会 500），退化成 enable_thinking 开/关（DECISIONS D-12）。
    let (_, body) = post_json(
        &format!("{base}/v1/chat/completions"),
        &json!({"model": "local-rw", "messages": [], "reasoning_effort": "medium"}),
    )
    .await;
    let received = &body["received"]["body"];
    assert!(received.get("reasoning_effort").is_none());
    assert_eq!(received["enable_thinking"], true);
}

#[tokio::test]
async fn alias_without_rewrite_config_forwards_request_untouched() {
    let base = setup().await;
    let request = json!({"model": "local-main", "messages": [], "enable_mtp": true});
    let (_, body) = post_json(&format!("{base}/v1/chat/completions"), &request).await;
    assert_eq!(
        body["received"]["body"],
        json!({"model": "model-a", "messages": [], "enable_mtp": true})
    );
}

#[tokio::test]
async fn nested_drop_field_removes_structured_output_request() {
    let base = setup().await;
    let (status, body) = post_json(
        &format!("{base}/v1/messages"),
        &json!({"model": "local-rw", "max_tokens": 5, "messages": [],
                "output_config": {"format": {"type": "json_schema", "schema": {}}, "effort": "low"}}),
    )
    .await;
    assert_eq!(status, 200);
    // 只删 output_config.format，output_config 里的其他键原样保留。
    assert_eq!(
        body["received"]["body"]["output_config"],
        json!({"effort": "low"})
    );
}
