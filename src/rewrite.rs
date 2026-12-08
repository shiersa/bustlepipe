//! 响应改写：只把 model 字段从后端真实 id 换回调用方用的名字，其余原样。

use axum::body::Bytes;
use serde_json::Value;

/// 在一个 JSON 值里把 model 换成 `alias`。改了返回 true。
///
/// 会出现 model 的位置：
/// - 顶层 `model`：OpenAI 非流式响应、OpenAI 流式块、Anthropic 非流式响应；
/// - `message.model`：Anthropic 流式的 `message_start` 事件（只有这个事件带 model）。
///
/// 只认这两个位置，不递归找——嵌套在内容里的 `model` 不是我们该动的。
pub fn replace_model(value: &mut Value, alias: &str) -> bool {
    let mut changed = false;
    // `if let Some(slot) = ...`：拿到可变引用才进分支；`*slot = ...` 原地替换。
    if let Some(slot) = value.get_mut("model")
        && slot.is_string()
    {
        *slot = Value::String(alias.to_string());
        changed = true;
    }
    if value.get("type").and_then(Value::as_str) == Some("message_start")
        && let Some(slot) = value.get_mut("message").and_then(|m| m.get_mut("model"))
        && slot.is_string()
    {
        *slot = Value::String(alias.to_string());
        changed = true;
    }
    changed
}

/// 非流式响应体：是 JSON 且有 model 就改写，否则原样返回。
///
/// 不是 JSON（或解析失败）就原样透传——我们不假装懂后端返回的所有东西。
/// `preserve_order` 特性保证重新序列化时键的顺序不变。
pub fn rewrite_json_body(body: Bytes, alias: &str) -> Bytes {
    let Ok(mut value) = serde_json::from_slice::<Value>(&body) else {
        return body;
    };
    if replace_model(&mut value, alias) {
        Bytes::from(serde_json::to_vec(&value).expect("serializing a JSON Value cannot fail"))
    } else {
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replaces_top_level_model_only() {
        let mut v = json!({"model": "real", "choices": [{"model": "inner"}]});
        assert!(replace_model(&mut v, "local"));
        assert_eq!(
            v,
            json!({"model": "local", "choices": [{"model": "inner"}]})
        );
    }

    #[test]
    fn replaces_message_model_in_anthropic_message_start() {
        let mut v = json!({"type": "message_start", "message": {"id": "m", "model": "real"}});
        assert!(replace_model(&mut v, "local"));
        assert_eq!(v["message"]["model"], "local");
    }

    #[test]
    fn leaves_message_model_alone_in_other_events() {
        let mut v = json!({"type": "content_block_delta", "message": {"model": "real"}});
        assert!(!replace_model(&mut v, "local"));
        assert_eq!(v["message"]["model"], "real");
    }

    #[test]
    fn non_string_model_is_left_alone() {
        let mut v = json!({"model": null});
        assert!(!replace_model(&mut v, "local"));
    }

    #[test]
    fn non_json_body_passes_through_unchanged() {
        let body = Bytes::from_static(b"not json");
        assert_eq!(rewrite_json_body(body.clone(), "local"), body);
    }
}
