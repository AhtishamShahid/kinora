//! Provider failure classification: `utils/provider_errors.py`,
//! `utils/provider_error_messages.py` and `utils/llm_client_error_handler.py`.
//!
//! Upstream walks a Python exception chain (status attributes, bodies,
//! exception classes). A [`Failure`] is that chain flattened: the first HTTP
//! status found, the texts used for detection (never shown to users) and
//! the transport-level failure classes.

use std::sync::OnceLock;

use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use presenton_llm::{Cause, ErrorKind, LlmError};
use regex::Regex;
use serde_json::{Value, json};

use crate::error::ApiError;

pub const INVALID_API_KEY_MESSAGE: &str = "Invalid API key. Please verify your API key and try again.";
pub const IMAGE_MODERATION_MESSAGE: &str =
    "An image request was blocked by the provider's safety system. Try a different prompt.";
pub const GENERIC_PROVIDER_ERROR_MESSAGE: &str = "The AI provider returned an error. Please try again.";

/// `CHATGPT_AUTH_REQUIRED_PREFIX`.
pub const CHATGPT_AUTH_REQUIRED_PREFIX: &str = "CHATGPT_AUTH_REQUIRED:";
/// `CHATGPT_AUTH_REQUIRED_HEADER(S)`.
pub const CHATGPT_AUTH_REQUIRED_HEADER: (&str, &str) = ("X-Presenton-Auth-Action", "codex-reauth");

// ---------------------------------------------------------------- messages

fn invalid_key_patterns() -> &'static [Regex] {
    static P: OnceLock<Vec<Regex>> = OnceLock::new();
    P.get_or_init(|| {
        [
            r"(?i)\binvalid[_\s-]*api[_\s-]*key\b",
            r"(?i)\bincorrect\s+api\s+key\b",
            r"(?i)\bapi\s+key\s+(?:is\s+)?invalid\b",
            r"(?i)\bapi[_\s-]*key[_\s-]*invalid\b",
            r"(?i)\bno\s+api\s+key\b",
            r"(?i)\bauthentication(?:_error|\s+error)?\b",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("regex"))
        .collect()
    })
}

/// `_normalize_code`.
fn normalize_code(value: Option<&str>) -> String {
    value.unwrap_or("").trim().to_lowercase().replace(['-', ' '], "_")
}

/// `_combined_text` over (code, error_type, message).
fn combined(parts: &[Option<&str>]) -> String {
    parts.iter().flatten().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// `looks_like_invalid_api_key_error`.
#[must_use]
pub fn looks_like_invalid_api_key_error(
    status_code: Option<u16>,
    code: Option<&str>,
    error_type: Option<&str>,
    message: Option<&str>,
) -> bool {
    let nc = normalize_code(code);
    if matches!(nc.as_str(), "invalid_api_key" | "invalid_api_key_error" | "authentication_error" | "unauthorized") {
        return true;
    }
    if matches!(normalize_code(error_type).as_str(), "authentication_error" | "invalid_api_key") {
        return true;
    }
    if status_code == Some(401) {
        return true;
    }
    let text = combined(&[code, error_type, message]);
    invalid_key_patterns().iter().any(|p| p.is_match(&text))
}

fn looks_like_moderation_block(code: Option<&str>, error_type: Option<&str>, message: Option<&str>) -> bool {
    let text = combined(&[code, error_type, message]).to_lowercase();
    normalize_code(code) == "moderation_blocked"
        || text.contains("moderation_blocked")
        || (text.contains("safety system") && text.contains("image_generation"))
}

fn looks_like_model_access_error(code: Option<&str>, message: Option<&str>) -> bool {
    if matches!(normalize_code(code).as_str(), "model_not_found" | "model_not_available") {
        return true;
    }
    let text = combined(&[code, message]).to_lowercase();
    text.contains("model")
        && (text.contains("not found")
            || text.contains("does not exist")
            || text.contains("do not have access")
            || text.contains("doesn't exist"))
}

/// `safe_provider_error_detail`.
#[must_use]
pub fn safe_provider_error_detail(
    provider: &str,
    operation: &str,
    status_code: Option<u16>,
    code: Option<&str>,
    error_type: Option<&str>,
    message: Option<&str>,
) -> String {
    if looks_like_invalid_api_key_error(status_code, code, error_type, message) {
        return INVALID_API_KEY_MESSAGE.into();
    }
    if looks_like_moderation_block(code, error_type, message) {
        if operation.to_lowercase().contains("image") {
            return IMAGE_MODERATION_MESSAGE.into();
        }
        return "The request was blocked by the provider's safety system. Please revise it and try again.".into();
    }
    let provider_label = if provider.trim().is_empty() { "AI provider" } else { provider.trim() };
    let operation_label = if operation.trim().is_empty() { "request" } else { operation.trim() };
    let prefix = format!("{provider_label} {operation_label}");
    let nc = normalize_code(code);
    let fixed = match nc.as_str() {
        "provider_dns_error" => Some(format!(
            "The {provider} hostname could not be resolved. Check the provider URL and Docker network configuration."
        )),
        "provider_unreachable" => Some(format!(
            "Cannot connect to the {provider}. Check that it is running and that the provider URL and Docker network are correct."
        )),
        "provider_timeout" => Some(timeout_message(provider)),
        "context_window_exceeded" => Some(
            "The AI request exceeded the model's context window. Try a smaller edit or use a model with a larger context window."
                .into(),
        ),
        "provider_invalid_response" => Some(format!(
            "The {provider} returned an incomplete or invalid response. Try again, or check that the configured URL and model support this operation."
        )),
        "provider_configuration_error" => Some(
            "The AI provider configuration is incomplete or invalid. Check provider settings or contact your administrator."
                .into(),
        ),
        "provider_unavailable" => Some(unavailable_message(provider)),
        "provider_tls_error" => Some(format!(
            "A secure connection to the {provider} could not be established. Check the provider's HTTPS certificate and the system trust store."
        )),
        "provider_endpoint_not_found" => Some(format!(
            "The {provider} endpoint was not found. Check the configured API URL and selected model."
        )),
        _ => None,
    };
    if let Some(m) = fixed {
        return m;
    }
    if nc == "insufficient_credits" || status_code == Some(402) {
        return format!(
            "The {provider} account is out of credits. Add credits or check billing for the account that owns this API key."
        );
    }
    if nc == "insufficient_quota" {
        return format!(
            "{prefix} failed because API quota is unavailable. Check {provider} API billing and the limits for the project that owns this API key."
        );
    }
    if status_code == Some(403) {
        return format!(
            "{provider} rejected the request because the configured API key does not have access. Check the key permissions and selected model."
        );
    }
    if status_code == Some(429) || matches!(nc.as_str(), "rate_limit_exceeded" | "rate_limit") {
        return format!("{prefix} is temporarily rate limited. Please wait and try again.");
    }
    if looks_like_model_access_error(code, message) {
        return format!("The selected {provider} model is not available. Choose another model or check model access.");
    }
    match status_code {
        Some(408 | 504) => return timeout_message(provider),
        Some(s) if s >= 500 => return unavailable_message(provider),
        Some(400 | 422) => {
            return format!(
                "The {provider} rejected the request. Check the selected model and provider settings, or try a smaller request."
            );
        }
        _ => {}
    }
    format!("{prefix} failed. Please try again.")
}

fn timeout_message(provider: &str) -> String {
    format!("The {provider} took too long to respond. Try again, or check the provider's load and connection.")
}

fn unavailable_message(provider: &str) -> String {
    format!("The {provider} is temporarily unavailable. Try again shortly or check the provider's status.")
}

/// `safe_llm_provider_error_detail`.
#[must_use]
pub fn safe_llm_provider_error_detail(status_code: Option<u16>, message: Option<&str>) -> String {
    if looks_like_invalid_api_key_error(status_code, None, None, message) {
        return INVALID_API_KEY_MESSAGE.into();
    }
    let text = message.unwrap_or("").trim();
    if text.is_empty() {
        return GENERIC_PROVIDER_ERROR_MESSAGE.into();
    }
    safe_provider_error_detail("AI provider", "API request", status_code, None, None, Some(text))
}

// ---------------------------------------------------------------- failures

/// An exception chain, flattened for `normalize_provider_error`.
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct Failure {
    /// The first `status_code`/`status`/`code` in 400..=599 along the chain.
    pub status: Option<u16>,
    /// `body`, `message`, `raw_message` and `str()` of every chain item.
    pub texts: Vec<String>,
    /// `socket.gaierror` in the chain.
    pub dns: bool,
    /// `TimeoutError`/`httpx.TimeoutException`/`APITimeoutError`.
    pub timeout: bool,
    /// `ssl.SSLError`/`aiohttp.ClientSSLError`.
    pub tls: bool,
    /// `ConnectionError`/`httpx.ConnectError`/`APIConnectionError`/`LLMConnectionError`.
    pub connect: bool,
    /// `JSONDecodeError`/`httpx.DecodingError`/`aiohttp.ContentTypeError`.
    pub decode: bool,
    /// An already classified `ProviderHTTPException` (returned unchanged).
    pub classified: Option<Box<ProviderHttpError>>,
    /// A provider-library exception (`is_provider_failure`).
    pub from_provider: bool,
}

impl Failure {
    /// Record a status attribute (only the first in range counts).
    #[must_use]
    pub fn status(mut self, status: Option<u16>) -> Self {
        if self.status.is_none() {
            self.status = status.filter(|s| (400..=599).contains(s));
        }
        self
    }

    #[must_use]
    pub fn text(mut self, text: impl Into<String>) -> Self {
        let t = text.into();
        if !t.is_empty() {
            self.texts.push(t);
        }
        self
    }

    /// An llmai `LLMError` (and the SDK exception it wraps).
    #[must_use]
    pub fn from_llm(e: &LlmError) -> Self {
        let mut f = Self { from_provider: true, ..Self::default() }.status(Some(e.status_code)).text(e.classification_text());
        match e.cause {
            Cause::Timeout => f.timeout = true,
            Cause::Dns => f.dns = true,
            Cause::Tls => f.tls = true,
            Cause::Connect => f.connect = true,
            Cause::Decode => f.decode = true,
            Cause::None | Cause::InvalidRequest | Cause::Status => {}
        }
        if e.kind == ErrorKind::Connection {
            f.connect = true;
        }
        f
    }

    /// An HTTP client error (aiohttp/httpx) without a response.
    #[must_use]
    pub fn from_reqwest(e: &reqwest::Error) -> Self {
        let mut parts = vec![e.to_string()];
        let mut source = std::error::Error::source(e);
        while let Some(s) = source {
            parts.push(s.to_string());
            source = s.source();
        }
        let text = parts.join(": ");
        let lower = text.to_lowercase();
        let mut f = Self { from_provider: true, ..Self::default() };
        if e.is_timeout() {
            f.timeout = true;
        } else if lower.contains("dns error") || lower.contains("failed to lookup address") {
            f.dns = true;
        } else if lower.contains("certificate") || lower.contains("tls") || lower.contains("ssl") {
            f.tls = true;
        } else if e.is_connect() || e.is_request() || e.is_body() {
            f.connect = true;
        } else if e.is_decode() {
            f.decode = true;
        }
        f.text(text)
    }

    /// An `HTTPException(status, detail)` raised inside the wrapped call.
    #[must_use]
    pub fn from_http_exception(status: u16, detail: &str) -> Self {
        Self::default().status(Some(status)).text(format!("{status}: {detail}"))
    }
}

/// `ProviderHTTPException`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderHttpError {
    pub status: u16,
    pub detail: String,
    pub code: String,
    pub retryable: bool,
    pub source: String,
    pub headers: Vec<(&'static str, &'static str)>,
}

impl ProviderHttpError {
    /// `api_error_payload` for a `ProviderHTTPException`: the detail is kept
    /// even for 5xx, and code/retryable/source are the exception's own.
    #[must_use]
    pub fn payload(&self) -> Value {
        json!({
            "detail": self.detail,
            "code": self.code,
            "status_code": self.status,
            "retryable": self.retryable,
            "source": self.source,
        })
    }
}

impl From<ProviderHttpError> for ApiError {
    fn from(e: ProviderHttpError) -> Self {
        ApiError::raw(e.status, e.payload())
    }
}

impl IntoResponse for ProviderHttpError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::BAD_GATEWAY);
        let mut resp = (status, axum::Json(self.payload())).into_response();
        for (k, v) in &self.headers {
            resp.headers_mut().insert(*k, HeaderValue::from_static(v));
        }
        resp
    }
}

const OUT_OF_CREDITS_MARKERS: &[&str] = &[
    "insufficient credits",
    "insufficient_credits",
    "payment required",
    "credit balance is too low",
    "out of credits",
    "insufficient balance",
];

fn any(text: &str, markers: &[&str]) -> bool {
    markers.iter().any(|m| text.contains(m))
}

/// `normalize_provider_error(error, provider=..., operation=..., source=...)`.
#[must_use]
pub fn normalize_provider_error(f: &Failure, provider: &str, operation: &str, source: &str) -> ProviderHttpError {
    if let Some(c) = &f.classified {
        return (**c).clone();
    }
    let mut status = f.status;
    // Detection only: never part of the response or logs.
    let text = f.texts.iter().map(|t| t.chars().take(16000).collect::<String>()).collect::<Vec<_>>().join(" ").to_lowercase();
    let mut code = "provider_error";
    let mut retryable = false;
    let mut detection: Option<&str> = None;

    if any(
        &text,
        &[
            "context_length_exceeded",
            "maximum context length",
            "prompt is too long",
            "input_too_long",
            "exceeds the context window",
            "input token count exceeds",
        ],
    ) {
        (code, status) = ("context_window_exceeded", Some(422));
    } else if looks_like_invalid_api_key_error(status, None, None, Some(&text)) {
        (code, detection, status) = ("provider_authentication_failed", Some("invalid_api_key"), Some(status.unwrap_or(401)));
    } else if any(&text, &["insufficient_quota", "quota exceeded", "quota_exceeded"]) {
        (code, detection, status) = ("provider_quota_exceeded", Some("insufficient_quota"), Some(status.unwrap_or(429)));
    } else if status == Some(402) || any(&text, OUT_OF_CREDITS_MARKERS) {
        (code, detection, status) = ("provider_quota_exceeded", Some("insufficient_credits"), Some(status.unwrap_or(402)));
    } else if f.dns
        || any(
            &text,
            &[
                "getaddrinfo failed",
                "name or service not known",
                "nodename nor servname",
                "temporary failure in name resolution",
                "dns resolution failed",
                "cannot resolve host",
            ],
        )
    {
        (code, status, retryable) = ("provider_dns_error", Some(503), true);
    } else if f.timeout
        || any(&text, &["request timed out", "connection timed out", "workflow timed out", "read timeout", "connect timeout"])
        || matches!(status, Some(408 | 504))
    {
        (code, status, retryable) = ("provider_timeout", Some(504), true);
    } else if f.tls {
        (code, status) = ("provider_tls_error", Some(502));
    } else if f.connect {
        (code, status, retryable) = ("provider_unreachable", Some(503), true);
    } else if status == Some(403) {
        code = "provider_permission_denied";
    } else if text.contains("model_not_found")
        || text.contains("model_not_available")
        || (text.contains("model") && any(&text, &["does not exist", "not found", "do not have access"]))
    {
        (code, detection, status) = ("provider_model_unavailable", Some("model_not_found"), Some(status.unwrap_or(400)));
    } else if status == Some(429) || text.contains("rate_limit_exceeded") {
        (code, status, retryable) = ("provider_rate_limited", Some(429), true);
    } else if status == Some(404) {
        code = "provider_endpoint_not_found";
    } else if f.decode || text.contains("invalid_response") {
        (code, status, retryable) = ("provider_invalid_response", Some(502), true);
    } else if any(&text, &["moderation_blocked", "safety system", "content_policy_violation"]) {
        (code, detection, status) = ("provider_safety_blocked", Some("moderation_blocked"), Some(status.unwrap_or(400)));
    } else if status.is_some_and(|s| s >= 500) {
        (code, retryable) = ("provider_unavailable", true);
    } else if any(&text, &["environment variable is not set", "api key is not set", "configuration_error"]) {
        (code, status) = ("provider_configuration_error", Some(400));
    } else if matches!(status, Some(400 | 422)) {
        code = "provider_request_rejected";
    }

    ProviderHttpError {
        status: status.unwrap_or(502),
        detail: safe_provider_error_detail(provider, operation, status, Some(detection.unwrap_or(code)), None, Some(&text)),
        code: code.into(),
        retryable,
        source: source.into(),
        headers: Vec::new(),
    }
}

/// `normalize_provider_error(e)` with the defaults (`"AI provider"`, `"API request"`, `"llm"`).
#[must_use]
pub fn normalize_llm_failure(f: &Failure) -> ProviderHttpError {
    normalize_provider_error(f, "AI provider", "API request", "llm")
}

/// What an LLM operation failed with: an `HTTPException` raised by server
/// code, or a provider failure.
#[derive(Debug)]
pub enum LlmCallError {
    Http(ApiError),
    Provider(Box<Failure>),
}

impl From<ApiError> for LlmCallError {
    fn from(e: ApiError) -> Self {
        Self::Http(e)
    }
}

impl From<&LlmError> for LlmCallError {
    fn from(e: &LlmError) -> Self {
        Self::Provider(Box::new(Failure::from_llm(e)))
    }
}

/// The error an LLM route answers with (`HTTPException` or
/// `ProviderHTTPException`, possibly with the Codex re-auth header).
#[derive(Debug)]
pub enum LlmHttpError {
    Api(ApiError),
    Provider(ProviderHttpError),
}

impl IntoResponse for LlmHttpError {
    fn into_response(self) -> Response {
        match self {
            Self::Api(e) => e.into_response(),
            Self::Provider(e) => e.into_response(),
        }
    }
}

impl From<LlmHttpError> for ApiError {
    fn from(e: LlmHttpError) -> Self {
        match e {
            LlmHttpError::Api(e) => e,
            LlmHttpError::Provider(p) => p.into(),
        }
    }
}

/// `_chatgpt_auth_required_exception`.
#[must_use]
pub fn chatgpt_auth_required() -> ProviderHttpError {
    ProviderHttpError {
        status: 401,
        detail: format!("{CHATGPT_AUTH_REQUIRED_PREFIX} Your ChatGPT session expired. Please sign in again from Settings."),
        code: "chatgpt_auth_required".into(),
        retryable: false,
        source: "llm".into(),
        headers: vec![CHATGPT_AUTH_REQUIRED_HEADER],
    }
}

/// `handle_llm_client_exceptions(e)`; `codex_selected` is `_is_codex_provider()`.
#[must_use]
pub fn handle_llm_client_exceptions(e: LlmCallError, codex_selected: bool) -> LlmHttpError {
    match e {
        LlmCallError::Http(api) => {
            let status = match &api {
                ApiError::Http { status, .. } | ApiError::Raw { status, .. } => Some(status.as_u16()),
                _ => None,
            };
            if codex_selected && matches!(status, Some(401 | 403)) {
                return LlmHttpError::Provider(chatgpt_auth_required());
            }
            LlmHttpError::Api(api)
        }
        LlmCallError::Provider(f) => {
            let error = normalize_llm_failure(&f);
            if codex_selected && matches!(error.status, 401 | 403) {
                return LlmHttpError::Provider(chatgpt_auth_required());
            }
            tracing::warn!(code = %error.code, status = error.status, "LLM request failed");
            LlmHttpError::Provider(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_like_upstream() {
        let f = Failure::default().status(Some(400)).text("Invalid model discovery URL").text("Invalid API base URL");
        let e = normalize_provider_error(&f, "OpenAI-compatible provider", "API request", "llm");
        assert_eq!(e.code, "provider_request_rejected");
        assert_eq!(e.status, 400);
        assert_eq!(
            e.detail,
            "The OpenAI-compatible provider rejected the request. Check the selected model and provider settings, or try a smaller request."
        );

        let auth = normalize_llm_failure(&Failure::default().status(Some(401)).text("nope"));
        assert_eq!((auth.code.as_str(), auth.status, auth.detail.as_str()), ("provider_authentication_failed", 401, INVALID_API_KEY_MESSAGE));

        let dns = normalize_llm_failure(&Failure { dns: true, ..Failure::default() });
        assert_eq!((dns.code.as_str(), dns.status, dns.retryable), ("provider_dns_error", 503, true));
        assert!(dns.detail.starts_with("The AI provider hostname could not be resolved."));

        let ctx = normalize_llm_failure(&Failure::default().status(Some(400)).text("This model's maximum context length is 8192"));
        assert_eq!((ctx.code.as_str(), ctx.status), ("context_window_exceeded", 422));

        let unknown = normalize_llm_failure(&Failure::default());
        assert_eq!((unknown.code.as_str(), unknown.status), ("provider_error", 502));
        assert_eq!(unknown.detail, "AI provider API request failed. Please try again.");
    }

    #[test]
    fn codex_auth_maps_to_reauth() {
        let e = handle_llm_client_exceptions(LlmCallError::Http(ApiError::http(401, "x")), true);
        let LlmHttpError::Provider(p) = e else { panic!("expected provider error") };
        assert_eq!(p.code, "chatgpt_auth_required");
        assert_eq!(p.headers, vec![CHATGPT_AUTH_REQUIRED_HEADER]);
    }
}
