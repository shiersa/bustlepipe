//! bustlepipe 自己产生的错误，按调用方协议的格式返回。
//!
//! 后端返回的错误（4xx/5xx）不经过这里，原样透传。

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::config::Protocol;

/// bustlepipe 自己会报的几类错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// 请求体不是 JSON、缺 model 字段、别名的后端不支持该协议。→ 400
    InvalidRequest,
    /// 未知别名。→ 404（不回落到默认别名）
    UnknownAlias,
    /// 连不上后端。→ 503
    BackendUnavailable,
    /// 连上了，但后端中途断开或响应读不完。→ 502
    BadGateway,
}

impl ErrorKind {
    fn status(self) -> StatusCode {
        match self {
            ErrorKind::InvalidRequest => StatusCode::BAD_REQUEST,
            ErrorKind::UnknownAlias => StatusCode::NOT_FOUND,
            ErrorKind::BackendUnavailable => StatusCode::SERVICE_UNAVAILABLE,
            ErrorKind::BadGateway => StatusCode::BAD_GATEWAY,
        }
    }
}

/// 一个待返回的错误。`extra` 是附加在错误对象里的字段（如可用别名列表），
/// 两种协议的客户端都会忽略不认识的字段，人和脚本却能直接读到。
#[derive(Debug)]
pub struct ProxyError {
    pub kind: ErrorKind,
    pub message: String,
    pub extra: Option<(&'static str, Value)>,
}

impl ProxyError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        ProxyError {
            kind,
            message: message.into(),
            extra: None,
        }
    }

    /// 按协议生成 HTTP 响应。
    ///
    /// 这里取 `self` 而不是 `&self`：转成响应之后错误对象就没用了，直接把它「消耗」掉，
    /// 里面的 String 可以移动进 JSON 而不用复制。
    pub fn into_response_for(self, protocol: Protocol) -> Response {
        let status = self.kind.status();
        let mut body = match protocol {
            // OpenAI 格式：{"error": {"message", "type", "code"}}
            Protocol::Openai => {
                let (err_type, code) = match self.kind {
                    ErrorKind::InvalidRequest => ("invalid_request_error", Value::Null),
                    ErrorKind::UnknownAlias => ("invalid_request_error", json!("model_not_found")),
                    ErrorKind::BackendUnavailable => ("server_error", json!("backend_unavailable")),
                    ErrorKind::BadGateway => ("server_error", json!("bad_gateway")),
                };
                json!({
                    "error": {
                        "message": self.message,
                        "type": err_type,
                        "param": if self.kind == ErrorKind::UnknownAlias { json!("model") } else { Value::Null },
                        "code": code,
                    }
                })
            }
            // Anthropic 格式：{"type": "error", "error": {"type", "message"}}
            Protocol::Anthropic => {
                let err_type = match self.kind {
                    ErrorKind::InvalidRequest => "invalid_request_error",
                    ErrorKind::UnknownAlias => "not_found_error",
                    ErrorKind::BackendUnavailable | ErrorKind::BadGateway => "api_error",
                };
                json!({
                    "type": "error",
                    "error": { "type": err_type, "message": self.message }
                })
            }
        };
        if let Some((key, value)) = self.extra {
            // 两种格式的错误对象都在 body["error"] 下。
            body["error"][key] = value;
        }
        (status, Json(body)).into_response()
    }
}
