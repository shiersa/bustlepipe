//! 请求和响应的改写。
//!
//! - 请求：model 换成后端真实 id；按别名配置剔除字段、补采样参数、注入思考默认值。
//!   调用方给了的参数一律不覆盖（剔除除外）。
//! - 响应：只把 model 字段从后端真实 id 换回调用方用的名字，其余原样。

use axum::body::Bytes;
use serde_json::{Map, Value};

use crate::config::Alias;

/// 后端会读的、表达「要不要思考」的请求字段（见 DECISIONS D-9 的源码分析）。
/// 请求里出现其中任何一个，就算调用方表达了偏好，bustlepipe 不再注入默认值。
const THINKING_FIELDS: &[&str] = &[
    "enable_thinking",
    "reasoning_effort",
    "reasoning",
    "thinking",
];

/// 改写请求体（已确认是 JSON 对象）。
///
/// 参数是 `&mut Map`：直接原地修改调用方传进来的那个对象，不复制整个请求体。
/// 顺序：先剔除，再补缺省，最后注入思考默认值；model 由调用方（proxy）单独处理。
pub fn rewrite_request(request: &mut Map<String, Value>, alias: &Alias) {
    for field in &alias.drop_fields {
        request.remove(field);
    }

    for (key, value) in &alias.sampling {
        // `entry(..).or_insert_with(..)`：键不存在才插入，存在就什么都不做。
        // 用 `_with` 加闭包，是为了只在真的要插入时才 clone 值。
        request.entry(key.clone()).or_insert_with(|| value.clone());
    }

    if let Some(default) = alias.thinking_default
        && !caller_expressed_thinking(request)
    {
        // 两个当前后端的 OpenAI 与 Anthropic 端点都认 `enable_thinking`，且它优先级最高（D-9 实测）。
        request.insert("enable_thinking".to_string(), Value::Bool(default));
    }
}

/// 调用方有没有在请求里表达思考偏好。
fn caller_expressed_thinking(request: &Map<String, Value>) -> bool {
    THINKING_FIELDS.iter().any(|f| request.contains_key(*f))
        || request
            .get("chat_template_kwargs")
            .and_then(|kw| kw.get("enable_thinking"))
            .is_some()
}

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

    /// 构造一个测试用的别名配置。
    fn alias(thinking_default: Option<bool>, drop: &[&str], sampling: Value) -> Alias {
        Alias {
            backend: "b".into(),
            model: "m".into(),
            context_length: None,
            thinking_default,
            drop_fields: drop.iter().map(|s| s.to_string()).collect(),
            // `serde_json::from_value` 把 json!({..}) 转成 BTreeMap<String, Value>。
            sampling: serde_json::from_value(sampling).unwrap(),
        }
    }

    /// 对一个 JSON 请求跑 rewrite_request，返回结果。
    fn run(request: Value, alias: &Alias) -> Value {
        let Value::Object(mut map) = request else {
            panic!("测试请求必须是对象")
        };
        rewrite_request(&mut map, alias);
        Value::Object(map)
    }

    #[test]
    fn fills_missing_sampling_but_never_overrides_caller() {
        let a = alias(
            None,
            &[],
            json!({"temperature": 1.0, "top_p": 0.95, "top_k": 20}),
        );
        let out = run(json!({"model": "x", "temperature": 0.2, "top_k": null}), &a);
        assert_eq!(out["temperature"], 0.2, "调用方给了的不覆盖");
        assert_eq!(out["top_k"], Value::Null, "调用方显式给 null 也算给了");
        assert_eq!(out["top_p"], 0.95, "没给的补上");
    }

    #[test]
    fn drops_configured_fields_even_if_caller_set_them() {
        let a = alias(None, &["enable_mtp"], json!({}));
        let out = run(json!({"model": "x", "enable_mtp": true, "keep": 1}), &a);
        assert!(out.get("enable_mtp").is_none());
        assert_eq!(out["keep"], 1);
    }

    #[test]
    fn injects_thinking_default_when_caller_is_silent() {
        let off = alias(Some(false), &[], json!({}));
        assert_eq!(run(json!({"model": "x"}), &off)["enable_thinking"], false);
        let on = alias(Some(true), &[], json!({}));
        assert_eq!(run(json!({"model": "x"}), &on)["enable_thinking"], true);
    }

    #[test]
    fn caller_thinking_preference_is_respected_in_every_form() {
        let a = alias(Some(false), &[], json!({}));
        for request in [
            json!({"reasoning_effort": "high"}),
            json!({"reasoning": {"effort": "high"}}),
            json!({"thinking": {"type": "enabled", "budget_tokens": 1024}}),
            json!({"enable_thinking": true}),
            json!({"chat_template_kwargs": {"enable_thinking": true}}),
        ] {
            let out = run(request.clone(), &a);
            assert_eq!(out, request, "调用方表达了偏好，请求应原样不动：{request}");
        }
    }

    #[test]
    fn no_thinking_default_means_no_injection() {
        let a = alias(None, &[], json!({}));
        assert_eq!(run(json!({"model": "x"}), &a), json!({"model": "x"}));
    }

    #[test]
    fn chat_template_kwargs_without_thinking_key_does_not_count() {
        let a = alias(Some(true), &[], json!({}));
        let out = run(json!({"chat_template_kwargs": {"other": 1}}), &a);
        assert_eq!(out["enable_thinking"], true);
    }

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
