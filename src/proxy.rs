//! 转发：别名 → 后端，改写请求里的 model，转发，再把响应里的 model 改回别名。
//!
//! 两条响应路径：
//! - 后端返回 `text/event-stream`：交给 `sse::rewrite_stream` 逐块改写转发，不缓冲；
//! - 其他：读完整个响应体，改写 model 后返回。

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, Uri, header};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

use crate::config::Protocol;
use crate::errors::{ErrorKind, ProxyError};
use crate::log::RequestLog;
use crate::rewrite::{rewrite_json_body, rewrite_request};
use crate::server::AppState;
use crate::sse;

/// 不转发给后端的请求头。
///
/// - host / content-length：由 reqwest 按新的目标地址、新的请求体重新生成；
/// - accept-encoding：不让后端压缩，否则我们改写不了响应里的 model；
/// - 其余是「逐跳」头，只对单段 TCP 连接有意义，代理不能原样往下传。
const SKIP_REQUEST_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "accept-encoding",
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// 不转发给调用方的响应头。content-length 会因为改写 model 而变，由 axum 重新计算。
const SKIP_RESPONSE_HEADERS: &[&str] = &[
    "content-length",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "trailer",
    "upgrade",
];

fn copy_headers(from: &HeaderMap, skip: &[&str]) -> HeaderMap {
    let mut to = HeaderMap::new();
    // HeaderMap 允许同名头出现多次，`iter()` 会逐个给出，`append` 保留多值。
    for (name, value) in from.iter() {
        if !skip.contains(&name.as_str()) {
            to.append(name.clone(), value.clone());
        }
    }
    to
}

/// 一次转发的完整流程。成功或后端返回错误都是 `Ok(Response)`；
/// 只有 bustlepipe 自己判定的错误（未知别名、连不上……）走 `Err`。
///
/// 返回 `Result` 让函数体里可以用 `?` 提前返回错误，最后由 `forward` 统一按协议格式化。
async fn try_forward(
    state: &AppState,
    protocol: Protocol,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
    log: &mut RequestLog,
) -> Result<Response, ProxyError> {
    // 1. 解析请求体。`map_err` 把 serde_json 的错误换成我们自己的错误类型，`?` 再把它返回。
    let mut request: Value = serde_json::from_slice(body).map_err(|e| {
        ProxyError::new(
            ErrorKind::InvalidRequest,
            format!("request body is not valid JSON: {e}"),
        )
    })?;

    // 2. 取 model 字段。`.and_then(Value::as_str)` 只在它是字符串时得到 Some。
    //    `.to_string()` 复制一份：后面要修改 request，不能一边借着它的字段一边改它。
    let requested = request
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| {
            let mut err = ProxyError::new(
                ErrorKind::InvalidRequest,
                format!(
                    "missing string field `model`; available aliases: {}",
                    state.config.alias_names().join(", ")
                ),
            );
            err.extra = Some(("available_aliases", state.config.alias_names().into()));
            err
        })?;

    log.requested = Some(requested.clone());

    // 3. 查别名。查不到就 404，绝不回落。
    let Some(resolved) = state.config.resolve(&requested) else {
        let mut err = ProxyError::new(
            ErrorKind::UnknownAlias,
            format!(
                "unknown model alias `{requested}`; available aliases: {}",
                state.config.alias_names().join(", ")
            ),
        );
        err.extra = Some(("available_aliases", state.config.alias_names().into()));
        return Err(err);
    };

    log.alias = Some(resolved.alias_name.to_string());
    log.backend = Some(resolved.backend_name.to_string());

    // 4. 只做同协议转发：后端没声明支持这个协议就报错。
    if !resolved.backend.protocols.contains(&protocol) {
        return Err(ProxyError::new(
            ErrorKind::InvalidRequest,
            format!(
                "alias `{requested}` -> backend `{}` does not support the {} protocol",
                resolved.backend_name,
                protocol.name()
            ),
        ));
    }

    // 5. 改写请求：model 换成后端真实 id，再按别名配置剔除字段、补采样参数、注入思考默认值。
    //    能走到这里说明 request 是带字符串 model 的对象（第 2 步已检查）。
    //    `if let Value::Object(map) = &mut request`：拿到对象内部 Map 的可变借用，原地修改。
    if let Value::Object(map) = &mut request {
        map.insert(
            "model".to_string(),
            Value::String(resolved.alias.model.clone()),
        );
        rewrite_request(map, resolved.alias);
    }
    // 序列化回字节。Value 序列化不会失败（键都是字符串），所以这里 expect 是安全的。
    let new_body = serde_json::to_vec(&request).expect("serializing a JSON Value cannot fail");

    // 6. 拼目标 URL：后端地址 + 原路径 + 原查询串（Claude Code 会带 `?beta=true`）。
    let path_and_query = uri.path_and_query().map(|pq| pq.as_str()).unwrap_or("/");
    let url = format!(
        "{}{}",
        resolved.backend.base_url.trim_end_matches('/'),
        path_and_query
    );

    let mut forward_headers = copy_headers(headers, SKIP_REQUEST_HEADERS);
    forward_headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );

    // 7. 发请求。`.await` 在等后端时让出线程，别的请求照常处理。
    //    若调用方在此期间断开，axum 会丢弃整个处理函数的 future，
    //    这个 send() 也随之被丢弃，到后端的连接就此取消——Rust 的 async 取消是「丢弃即取消」。
    let response = state
        .client
        .request(Method::POST, &url)
        .headers(forward_headers)
        .body(new_body)
        .send()
        .await
        .map_err(|e| {
            if e.is_connect() {
                ProxyError::new(
                    ErrorKind::BackendUnavailable,
                    format!(
                        "backend `{}` for alias `{requested}` is unreachable ({}): {e}",
                        resolved.backend_name, resolved.backend.base_url
                    ),
                )
            } else {
                ProxyError::new(
                    ErrorKind::BadGateway,
                    format!(
                        "request to backend `{}` for alias `{requested}` failed: {e}",
                        resolved.backend_name
                    ),
                )
            }
        })?;

    let status = response.status();
    let response_headers = copy_headers(response.headers(), SKIP_RESPONSE_HEADERS);

    // 8a. 流式：响应头立刻发给调用方，响应体边读边改写边发。
    //     请求里有没有 `stream: true` 不作数，以后端实际返回的 content-type 为准。
    if is_event_stream(&response_headers) {
        // `response` 的所有权移进流里，之后由流负责读完或（调用方断开时）丢弃它。
        // 日志交给流：流结束（或调用方断开）时才写，记下总耗时和结局。
        let body = sse::rewrite_stream(response, &requested, log.clone(), status.as_u16());
        log.handed_to_stream = true;
        return Ok((status, response_headers, body).into_response());
    }

    // 8b. 非流式：`bytes()` 读完整个响应体。它会消耗 `response`（取 self），
    //     所以状态码和头要先拿出来。
    let response_body = response.bytes().await.map_err(|e| {
        ProxyError::new(
            ErrorKind::BadGateway,
            format!(
                "reading response from backend `{}` failed: {e}",
                resolved.backend_name
            ),
        )
    })?;

    // 响应只改 model 字段：换回调用方用的名字（请求 `local` 就回 `local`）。
    let response_body = rewrite_json_body(response_body, &requested);
    Ok((status, response_headers, response_body).into_response())
}

/// content-type 是不是 `text/event-stream`（后面可能跟 `; charset=utf-8`）。
fn is_event_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim_start().starts_with("text/event-stream"))
}

/// 处理函数的公共入口：跑转发流程，出错时按调用方协议格式化。
pub async fn forward(
    state: AppState,
    protocol: Protocol,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut log = RequestLog::new(uri.path(), state.stats.clone());
    let response = match try_forward(&state, protocol, &uri, &headers, &body, &mut log).await {
        Ok(response) => response,
        Err(err) => err.into_response_for(protocol),
    };
    // 流式响应的日志由流自己在结束时写；其余情况（含错误）在这里写。
    // 注意：调用方若在非流式请求进行中断开，整个 future 被丢弃，走不到这里，那次请求不会有日志行。
    if !log.handed_to_stream {
        log.write(response.status().as_u16(), None);
    }
    response
}
