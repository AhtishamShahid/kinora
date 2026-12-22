//! Error types (port of `llmai/shared/errors.py`).
//!
//! Every failure a client reports is an [`LlmError`]: a class ([`ErrorKind`],
//! mirroring llmai's `LLMError` subclasses), an HTTP-like status code and a
//! human-readable message. [`LlmError::detection_text`] carries the raw
//! provider payload (never shown to users) so callers can classify errors
//! the way Presenton's `normalize_provider_error` does with the Python
//! exception chain.

use std::fmt;

use serde_json::Value;

/// llmai's error classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// `LLMError`.
    Llm,
    /// `LLMConfigurationError`.
    Configuration,
    /// `LLMAuthenticationError`.
    Authentication,
    /// `LLMRateLimitError`.
    RateLimit,
    /// `LLMConnectionError`.
    Connection,
    /// `ToolError` (invalid tool / tool_choice definitions).
    Tool,
}

impl ErrorKind {
    /// The Python class name.
    #[must_use]
    pub fn class_name(self) -> &'static str {
        match self {
            Self::Llm => "LLMError",
            Self::Configuration => "LLMConfigurationError",
            Self::Authentication => "LLMAuthenticationError",
            Self::RateLimit => "LLMRateLimitError",
            Self::Connection => "LLMConnectionError",
            Self::Tool => "ToolError",
        }
    }
}

/// What the underlying failure was, when it was not an HTTP status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cause {
    #[default]
    None,
    /// Connect/read timeout.
    Timeout,
    /// Could not connect (refused, reset, ...).
    Connect,
    /// Name resolution failed.
    Dns,
    /// TLS handshake / certificate failure.
    Tls,
    /// Invalid URL or request (scheme, host, header values).
    InvalidRequest,
    /// The provider answered with a body that could not be decoded.
    Decode,
    /// An HTTP error status.
    Status,
}

/// An error raised by a provider client.
#[derive(Debug, Clone)]
pub struct LlmError {
    pub kind: ErrorKind,
    pub status_code: u16,
    pub message: String,
    pub provider: Option<String>,
    pub cause: Cause,
    /// Raw provider text (response body, SDK error string) used only for
    /// classification. Never shown to users.
    pub detection_text: String,
}

impl LlmError {
    #[must_use]
    pub fn new(kind: ErrorKind, status_code: u16, message: impl Into<String>) -> Self {
        Self {
            kind,
            status_code,
            message: message.into(),
            provider: None,
            cause: Cause::None,
            detection_text: String::new(),
        }
    }

    /// `LLMError(status, message)`.
    #[must_use]
    pub fn llm(status_code: u16, message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Llm, status_code, message)
    }

    /// `configuration_error(message)` (status 400).
    #[must_use]
    pub fn configuration(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Configuration, 400, message)
    }

    /// `ToolError(400, message)`.
    #[must_use]
    pub fn tool(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Tool, 400, message)
    }

    /// A `ValueError` raised inside generation, wrapped the way
    /// `raise_llm_error` wraps unknown exceptions (status 500).
    #[must_use]
    pub fn value_error(message: impl Into<String>) -> Self {
        Self::llm(500, message)
    }

    #[must_use]
    pub fn with_provider(mut self, provider: &str) -> Self {
        if self.provider.is_none() {
            self.provider = Some(provider.to_owned());
        }
        self
    }

    #[must_use]
    pub fn with_cause(mut self, cause: Cause) -> Self {
        self.cause = cause;
        self
    }

    #[must_use]
    pub fn with_detection(mut self, text: impl Into<String>) -> Self {
        self.detection_text = text.into();
        self
    }

    /// Text Presenton's provider-error classifier inspects (lowercased by the
    /// caller): the message plus the raw provider payload.
    #[must_use]
    pub fn classification_text(&self) -> String {
        let mut out = format!("{}: {}", self.status_code, self.message);
        out.push(' ');
        out.push_str(&self.message);
        if !self.detection_text.is_empty() {
            out.push(' ');
            out.push_str(&self.detection_text);
        }
        out
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.status_code, self.message)
    }
}

impl std::error::Error for LlmError {}

pub type Result<T, E = LlmError> = std::result::Result<T, E>;

/// `_payload_error_message`: the most specific message in an error payload.
#[must_use]
pub fn payload_error_message(payload: &Value) -> Option<String> {
    match payload {
        Value::String(s) => {
            let t = py_strip(s);
            (!t.is_empty()).then(|| t.to_owned())
        }
        Value::Object(map) => {
            for key in ["error", "detail"] {
                if let Some(nested) = map.get(key).and_then(payload_error_message) {
                    return Some(nested);
                }
            }
            for key in ["message", "error_description", "msg", "code"] {
                if let Some(Value::String(s)) = map.get(key) {
                    let t = py_strip(s);
                    if !t.is_empty() {
                        return Some(t.to_owned());
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// `str.strip()` (Unicode whitespace).
#[must_use]
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// The reason phrase httpx reports for a status code.
#[must_use]
pub fn reason_phrase(status: u16) -> &'static str {
    reqwest::StatusCode::from_u16(status).ok().and_then(|s| s.canonical_reason()).unwrap_or("")
}

/// `_httpx_response_error_message`: message for a raw HTTP error response.
#[must_use]
pub fn http_response_error_message(status: u16, content_type: &str, body: &[u8]) -> String {
    let mut message = None;
    match serde_json::from_slice::<Value>(body) {
        Ok(v) => message = payload_error_message(&v),
        Err(_) => {
            if content_type.starts_with("text/plain") {
                let text = String::from_utf8_lossy(body);
                let text = py_strip(&text);
                if !text.is_empty() && !text.contains('<') {
                    message = Some(text.to_owned());
                }
            }
        }
    }
    let message = message.unwrap_or_else(|| {
        let reason = reason_phrase(status);
        if reason.is_empty() {
            format!("Provider returned HTTP {status}.")
        } else {
            format!("Provider returned HTTP {status} {reason}.")
        }
    });
    let joined = message.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(1000).collect()
}

/// `normalize_llm_error` for a plain `httpx.HTTPStatusError`.
#[must_use]
pub fn from_http_status(status: u16, content_type: &str, body: &[u8]) -> LlmError {
    let message = http_response_error_message(status, content_type, body);
    let kind = match status {
        401 | 403 => ErrorKind::Authentication,
        429 => ErrorKind::RateLimit,
        408 | 504 => ErrorKind::Connection,
        _ => ErrorKind::Llm,
    };
    LlmError::new(kind, status, message)
        .with_cause(Cause::Status)
        .with_detection(String::from_utf8_lossy(body).into_owned())
}
