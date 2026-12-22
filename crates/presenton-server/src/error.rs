//! The JSON error envelope of the old API (`utils/api_errors.py`).
//!
//! Route errors become `{detail, code, status_code, retryable, source}`;
//! request validation errors become pydantic-style `{detail: [{loc, msg, type}],
//! code: "validation_error", retryable: false, status_code: 422}`; a few
//! middleware responses (`{"detail": "Unauthorized"}`) are bare JSON.

use axum::Json;
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{Value, json};

pub const SERVER_ERROR_MESSAGE: &str = "The server could not complete this request. Please try again. If it keeps failing, contact your administrator.";

/// One pydantic validation error.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FieldError {
    pub loc: Vec<Value>,
    pub msg: String,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// FastAPI `HTTPException(status, detail)`.
    #[error("{status}: {detail}")]
    Http { status: StatusCode, detail: Value },
    /// A bare `JSONResponse` (no envelope), as the auth middleware sends.
    #[error("{status}")]
    Raw { status: StatusCode, body: Value },
    #[error("validation failed")]
    Validation(Vec<FieldError>),
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn http(status: u16, detail: impl Into<String>) -> Self {
        Self::Http {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            detail: Value::String(detail.into()),
        }
    }

    /// `HTTPException(status, detail)` with a non-string detail (e.g. a dict).
    #[must_use]
    pub fn http_detail(status: u16, detail: Value) -> Self {
        Self::Http { status: StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), detail }
    }

    #[must_use]
    pub fn raw(status: u16, body: Value) -> Self {
        Self::Raw { status: StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), body }
    }

    #[must_use]
    pub fn not_found(detail: &str) -> Self {
        Self::http(404, detail)
    }

    /// The middleware's `{"detail": "Unauthorized"}`.
    #[must_use]
    pub fn unauthorized_raw() -> Self {
        Self::raw(401, json!({ "detail": "Unauthorized" }))
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(e: sqlx::Error) -> Self {
        Self::Internal(e.into())
    }
}

fn status_code_name(status: u16) -> &'static str {
    match status {
        400 => "invalid_request",
        401 => "authentication_required",
        403 => "permission_denied",
        404 => "not_found",
        409 => "conflict",
        413 => "request_too_large",
        415 => "unsupported_media_type",
        422 => "validation_error",
        429 => "rate_limited",
        502 => "bad_gateway",
        503 => "service_unavailable",
        504 => "request_timeout",
        _ => "internal_error",
    }
}

/// A structured application detail (`{code, message, retryable}`, e.g. the
/// Community errors): kept even on 5xx, and its code/retryable win.
fn is_structured(detail: &Value) -> bool {
    detail.as_object().is_some_and(|m| {
        m.len() == 3
            && m.get("code").is_some_and(Value::is_string)
            && m.get("message").is_some_and(Value::is_string)
            && m.get("retryable").is_some_and(Value::is_boolean)
    })
}

/// `api_error_payload` for an `HTTPException` raised by server code.
#[must_use]
pub fn envelope(status: u16, detail: &Value) -> Value {
    let detail =
        if status < 500 || is_structured(detail) { detail.clone() } else { Value::String(SERVER_ERROR_MESSAGE.into()) };
    let nested = detail.as_object();
    let code = nested
        .and_then(|m| m.get("code"))
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty() && c.chars().count() <= 100)
        .unwrap_or_else(|| status_code_name(status));
    let retryable = match nested.and_then(|m| m.get("retryable")) {
        Some(v) => !matches!(v, Value::Null | Value::Bool(false)) && v != &json!(0) && v != &json!(""),
        None => matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504),
    };
    json!({
        "detail": detail,
        "code": code,
        "status_code": status,
        "retryable": retryable,
        "source": "server",
    })
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::Http { status, detail } => (status, Json(envelope(status.as_u16(), &detail))).into_response(),
            Self::Raw { status, body } => (status, Json(body)).into_response(),
            Self::Validation(errors) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(json!({
                    "detail": errors,
                    "code": "validation_error",
                    "retryable": false,
                    "status_code": 422,
                })),
            )
                .into_response(),
            Self::Internal(e) => {
                let request_id = uuid::Uuid::new_v4().simple().to_string();
                tracing::error!(request_id, error = %format!("{e:#}"), "request failed");
                let mut body = envelope(500, &Value::Null);
                body["request_id"] = Value::String(request_id.clone());
                let mut resp = (StatusCode::INTERNAL_SERVER_ERROR, Json(body)).into_response();
                if let Ok(v) = HeaderValue::from_str(&request_id) {
                    resp.headers_mut().insert("x-request-id", v);
                }
                resp
            }
        }
    }
}
