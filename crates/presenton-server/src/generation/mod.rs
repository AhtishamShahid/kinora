//! Presentation generation (the old `api/v1/ppt/endpoints/presentation.py`,
//! `outlines.py`, `slide.py`, `api/v2/ppt/endpoints/presentation.py` and
//! the `utils/llm_calls/*` they use).
//!
//! * [`outline`]: outline prompts, streaming and outline model helpers.
//! * [`layout`]: template layouts as the LLM sees them (`PresentationLayoutModel`).
//! * [`structure`], [`slide_content`], [`edit`]: the other LLM calls.
//! * [`hydrate`]: generated content into template slide UI.
//! * [`assets`]: images and icons of generated slides (`utils/process_slides.py`).
//! * [`standard`]: the `/generate` pipeline; [`smart`]: Smart (HTML) decks.
//! * [`hooks`]: single marked call sites for work owned elsewhere (export,
//!   mem0 memory, document loading, web search).

pub mod assets;
pub mod edit;
pub mod hooks;
pub mod hydrate;
pub mod latex_text;
pub mod layout;
pub mod outline;
pub mod outline_markdown;
pub mod pyhtml;
pub mod schema;
pub mod slide_content;
pub mod smart;
pub mod sse;
pub mod standard;
pub mod structure;
pub mod text;
pub mod tv2;
pub mod web_search;
pub mod webrouter;

use serde_json::{Value, json};

use crate::error::{ApiError, SERVER_ERROR_MESSAGE};
use crate::llm::errors::{LlmCallError, LlmHttpError, ProviderHttpError, handle_llm_client_exceptions};
use crate::llm::utils::LlmUtilError;

/// What a generation step failed with.
#[derive(Debug)]
pub enum GenError {
    /// `HTTPException` (and anything already mapped to an API error).
    Http(ApiError),
    /// `ProviderHTTPException`.
    Provider(ProviderHttpError),
    /// The client went away (`asyncio.CancelledError`).
    Cancelled,
}

pub type GenResult<T> = Result<T, GenError>;

impl From<ApiError> for GenError {
    fn from(e: ApiError) -> Self {
        Self::Http(e)
    }
}

impl From<sqlx::Error> for GenError {
    fn from(e: sqlx::Error) -> Self {
        Self::Http(e.into())
    }
}

impl From<anyhow::Error> for GenError {
    fn from(e: anyhow::Error) -> Self {
        Self::Http(ApiError::Internal(e))
    }
}

impl From<LlmHttpError> for GenError {
    fn from(e: LlmHttpError) -> Self {
        match e {
            LlmHttpError::Api(a) => Self::Http(a),
            LlmHttpError::Provider(p) => Self::Provider(p),
        }
    }
}

impl From<GenError> for ApiError {
    fn from(e: GenError) -> Self {
        match e {
            GenError::Http(a) => a,
            GenError::Provider(p) => p.into(),
            GenError::Cancelled => ApiError::http(499, "Client disconnected"),
        }
    }
}

impl axum::response::IntoResponse for GenError {
    fn into_response(self) -> axum::response::Response {
        match self {
            Self::Provider(p) => p.into_response(),
            other => ApiError::from(other).into_response(),
        }
    }
}

/// `handle_llm_client_exceptions` for an LLM helper failure.
#[must_use]
pub fn llm_failure(e: LlmUtilError, codex: bool) -> GenError {
    match e {
        LlmUtilError::Cancelled => GenError::Cancelled,
        LlmUtilError::Llm(e) => handle_llm_client_exceptions(LlmCallError::from(&e), codex).into(),
        LlmUtilError::Http(a) => handle_llm_client_exceptions(LlmCallError::Http(a), codex).into(),
    }
}

/// `handle_llm_client_exceptions` for a failed `resolve_configured_llm`.
#[must_use]
pub fn resolve_failure(e: LlmCallError, codex: bool) -> GenError {
    handle_llm_client_exceptions(e, codex).into()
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

impl GenError {
    /// `(status_code, detail)` as `APIErrorModel.from_exception` reads them.
    #[must_use]
    pub fn status_detail(&self) -> (u16, Value) {
        match self {
            Self::Http(ApiError::Http { status, detail }) => (status.as_u16(), detail.clone()),
            Self::Http(ApiError::Raw { status, body }) => {
                (status.as_u16(), body.get("detail").cloned().unwrap_or_else(|| Value::String(String::new())))
            }
            Self::Http(ApiError::Validation(_)) => (422, Value::String("validation failed".into())),
            Self::Http(ApiError::Internal(_)) | Self::Cancelled => (500, Value::String("Presentation generation failed".into())),
            Self::Provider(p) => (p.status, Value::String(p.detail.clone())),
        }
    }

    /// `api_error_payload(error, fallback_detail=..., source=...)`.
    #[must_use]
    pub fn payload(&self, fallback: &str, source: &str) -> Value {
        match self {
            Self::Provider(p) => p.payload(),
            Self::Http(ApiError::Http { status, detail }) => {
                let status = status.as_u16();
                let structured = detail.as_object().is_some_and(|m| {
                    m.len() == 3
                        && m.get("code").is_some_and(Value::is_string)
                        && m.get("message").is_some_and(Value::is_string)
                        && m.get("retryable").is_some_and(Value::is_boolean)
                });
                let detail = if status < 500 || structured { detail.clone() } else { Value::String(fallback.into()) };
                let nested = detail.as_object();
                let mut code = nested
                    .and_then(|m| m.get("code"))
                    .and_then(Value::as_str)
                    .filter(|c| c.chars().count() <= 100 && !c.is_empty())
                    .unwrap_or_else(|| status_code_name(status))
                    .to_owned();
                if status == 422
                    && let Some(d) = detail.as_str()
                {
                    let lower = d.to_lowercase();
                    if lower.contains("context window") {
                        code = "context_window_exceeded".into();
                    } else if lower.contains("response was incomplete") {
                        code = "provider_response_incomplete".into();
                    }
                }
                let retryable = match nested.and_then(|m| m.get("retryable")) {
                    Some(v) => crate::llm::utils::py_truthy(v),
                    None => matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504),
                };
                json!({"detail": detail, "code": code, "status_code": status, "retryable": retryable, "source": source})
            }
            Self::Http(ApiError::Raw { body, .. }) if body.get("code").is_some() => body.clone(),
            _ => json!({
                "detail": if fallback.is_empty() { SERVER_ERROR_MESSAGE } else { fallback },
                "code": "internal_error",
                "status_code": 500,
                "retryable": true,
                "source": source,
            }),
        }
    }
}
