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

/// 后端视为「关闭思考」的 reasoning_effort 取值（与 mlx-vlm 源码一致，见 DECISIONS D-9）。
const DISABLED_EFFORTS: &[&str] = &["none", "off", "disabled", "false", "0"];

/// 改写请求体（已确认是 JSON 对象）。
///
/// 参数是 `&mut Map`：直接原地修改调用方传进来的那个对象，不复制整个请求体。
/// 顺序：先剔除，再补缺省，再改写 reasoning_effort，最后注入思考默认值；
/// model 由调用方（proxy）单独处理。
pub fn rewrite_request(request: &mut Map<String, Value>, alias: &Alias) {
    for field in &alias.drop_fields {
        remove_path(request, field);
    }

    for (key, value) in &alias.sampling {
        // `entry(..).or_insert_with(..)`：键不存在才插入，存在就什么都不做。
        // 用 `_with` 加闭包，是为了只在真的要插入时才 clone 值。
        request.entry(key.clone()).or_insert_with(|| value.clone());
    }

    rewrite_reasoning_effort(request, alias);

    if let Some(default) = alias.thinking_default
        && !caller_expressed_thinking(request)
    {
        // 两个当前后端的 OpenAI 与 Anthropic 端点都认 `enable_thinking`，且它优先级最高（D-9 实测）。
        request.insert("enable_thinking".to_string(), Value::Bool(default));
    }
}

/// 按点分路径删除字段：`"enable_mtp"` 删顶层，`"output_config.format"` 删 `output_config` 对象里的 `format`。
///
/// 路径中途不存在、或中间那一层不是对象，就什么都不做——调用方没发这个字段，本来就没什么可删。
/// 删完后留下的空对象（如 `"output_config": {}`）不再清理，后端把它当作「没有要求」。
///
/// 这是一个**递归**函数：每次切掉路径的第一段，对下一层对象调用自己，直到只剩最后一段。
fn remove_path(map: &mut Map<String, Value>, path: &str) {
    match path.split_once('.') {
        // 没有点：已经到最后一段，直接删。
        None => {
            map.remove(path);
        }
        // 有点：`head` 是这一层的键，`rest` 是剩下的路径。
        Some((head, rest)) => {
            // `get_mut` 拿到下一层的可变引用；只有它是对象时才往下走。
            if let Some(Value::Object(inner)) = map.get_mut(head) {
                remove_path(inner, rest);
            }
        }
    }
}

/// 按别名的对照表改写 `reasoning_effort`（DECISIONS D-12，A+B）。
///
/// - 表里有（按小写、去首尾空格匹配）：换成表里的值；
/// - 表里没有：删掉这个字段（原样透传会让模型模板 500），按开/关退化成 `enable_thinking`；
///   调用方自己写了 `enable_thinking` 的，以它为准，不再设置；
/// - 不是字符串（如 null）或空串：不认识，删掉，不推断开关，后面照常注入默认值。
fn rewrite_reasoning_effort(request: &mut Map<String, Value>, alias: &Alias) {
    // `remove` 把值从 map 里拿出来（所有权转给 effort）；表里有的话再插回去。
    let Some(effort) = request.remove("reasoning_effort") else {
        return; // 调用方没写，什么都不做
    };
    let Some(effort) = effort.as_str() else {
        return;
    };
    let normalized = effort.trim().to_lowercase();
    if normalized.is_empty() {
        return;
    }
    if let Some(mapped) = alias.reasoning_effort_map.get(&normalized) {
        request.insert(
            "reasoning_effort".to_string(),
            Value::String(mapped.clone()),
        );
        return;
    }
    let enabled = !DISABLED_EFFORTS.contains(&normalized.as_str());
    request
        .entry("enable_thinking".to_string())
        .or_insert(Value::Bool(enabled));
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
            reasoning_effort_map: Default::default(),
        }
    }

    /// 带 reasoning_effort 对照表的别名（模拟「只认 xhigh/high/low/off」的模型）。
    fn alias_with_map(thinking_default: Option<bool>) -> Alias {
        let mut a = alias(thinking_default, &[], json!({}));
        a.reasoning_effort_map = serde_json::from_value(json!({
            "xhigh": "xhigh", "high": "high", "low": "low", "off": "off",
            "none": "off", "medium": "high",
        }))
        .unwrap();
        a
    }

    #[test]
    fn effort_in_map_is_translated() {
        let a = alias_with_map(Some(false));
        assert_eq!(
            run(json!({"reasoning_effort": "medium"}), &a),
            json!({"reasoning_effort": "high"})
        );
        // 大小写、首尾空格不影响匹配
        assert_eq!(
            run(json!({"reasoning_effort": " None "}), &a),
            json!({"reasoning_effort": "off"})
        );
        // 恒等映射：原值保留
        assert_eq!(
            run(json!({"reasoning_effort": "xhigh"}), &a),
            json!({"reasoning_effort": "xhigh"})
        );
    }

    #[test]
    fn effort_not_in_map_falls_back_to_enable_thinking() {
        let a = alias_with_map(Some(false));
        assert_eq!(
            run(json!({"reasoning_effort": "minimal"}), &a),
            json!({"enable_thinking": true})
        );
        assert_eq!(
            run(json!({"reasoning_effort": "disabled"}), &a),
            json!({"enable_thinking": false})
        );
    }

    #[test]
    fn alias_without_map_always_falls_back() {
        let a = alias(Some(true), &[], json!({}));
        assert_eq!(
            run(json!({"reasoning_effort": "high"}), &a),
            json!({"enable_thinking": true})
        );
        assert_eq!(
            run(json!({"reasoning_effort": "none"}), &a),
            json!({"enable_thinking": false})
        );
    }

    #[test]
    fn caller_enable_thinking_wins_over_effort_fallback() {
        let a = alias(None, &[], json!({}));
        assert_eq!(
            run(
                json!({"reasoning_effort": "weird", "enable_thinking": false}),
                &a
            ),
            json!({"enable_thinking": false})
        );
    }

    #[test]
    fn empty_or_non_string_effort_is_dropped_then_default_applies() {
        let a = alias_with_map(Some(true));
        assert_eq!(
            run(json!({"reasoning_effort": ""}), &a),
            json!({"enable_thinking": true})
        );
        assert_eq!(
            run(json!({"reasoning_effort": null}), &a),
            json!({"enable_thinking": true})
        );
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
    fn drops_nested_field_by_dotted_path() {
        let a = alias(
            None,
            &["output_config.format", "response_format"],
            json!({}),
        );
        let out = run(
            json!({
                "output_config": {"format": {"type": "json_schema"}, "effort": "high"},
                "response_format": {"type": "json_object"},
                "keep": 1
            }),
            &a,
        );
        // 只删指定的那一个嵌套键，同一对象里的其他键保留。
        assert_eq!(out, json!({"output_config": {"effort": "high"}, "keep": 1}));
    }

    #[test]
    fn dotted_path_is_noop_when_missing_or_not_object() {
        let a = alias(None, &["output_config.format"], json!({}));
        for request in [
            json!({"keep": 1}),
            json!({"output_config": "not an object"}),
            json!({"output_config": {"other": 1}}),
        ] {
            assert_eq!(run(request.clone(), &a), request);
        }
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
        // reasoning_effort 按 D-12 改写，另有专门测试；这里测其余形式原样不动。
        for request in [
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
