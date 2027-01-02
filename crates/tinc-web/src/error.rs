//! 统一 HTTP API 错误类型与 JSON 响应转换。

use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use winc_json::JsonWriter;

/// 网关统一 API 错误响应。
#[derive(Debug, Clone)]
pub struct ApiError {
    /// HTTP 状态码。
    pub status: StatusCode,
    /// 机器可读错误码。
    pub code: &'static str,
    /// 面向用户的错误消息。
    pub message: String,
    /// 可选 `Retry-After` 秒数（用于 429 限速响应）。
    pub retry_after: Option<u64>,
}

impl ApiError {
    /// 构造一般 API 错误。
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            retry_after: None,
        }
    }

    /// 400 参数无效。
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    /// 401 未认证。
    pub fn unauthenticated() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthenticated", "需要登录认证")
    }

    /// 403 禁止访问。
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    /// 404 未找到。
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    /// 429 触发限速。
    pub fn rate_limited(retry_after_secs: u64) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: "rate_limited",
            message: format!("尝试次数过多，请 {retry_after_secs} 秒后重试"),
            retry_after: Some(retry_after_secs),
        }
    }

    /// 503 上游桌面 Tinc 未连接。
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", message)
    }

    /// 500 内部错误。
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut w = JsonWriter::with_capacity(self.message.len() + 64);
        w.object(|w| {
            w.field_bool("ok", false);
            w.field_str("code", self.code);
            w.field_str("error", &self.message);
            if let Some(secs) = self.retry_after {
                w.field_display("retry_after", secs);
            }
        });
        let mut resp = (
            self.status,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            w.into_string(),
        )
            .into_response();
        if let Some(secs) = self.retry_after
            && let Ok(val) = header::HeaderValue::from_str(&secs.to_string())
        {
            resp.headers_mut().insert(header::RETRY_AFTER, val);
        }
        resp
    }
}
