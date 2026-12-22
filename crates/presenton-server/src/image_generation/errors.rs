//! Image provider failures as safe API errors (`utils/provider_errors.py`,
//! `utils/provider_error_messages.py`, `utils/image_generation_error.py`):
//! classified from status and response text without echoing either.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

use crate::error::ApiError;

pub const INVALID_API_KEY_MESSAGE: &str = "Invalid API key. Please verify your API key and try again.";
const IMAGE_MODERATION_MESSAGE: &str = "An image request was blocked by the provider's safety system. Try a different prompt.";
const LEGACY_CODES: &[&str] = &["insufficient_quota", "moderation_blocked", "invalid_api_key"];

/// A failed image request.
#[derive(Debug, Clone, PartialEq)]
pub enum ImageError {
    /// A plain `HTTPException` (server source; 5xx details are masked).
    Http { status: u16, detail: String },
    /// `ProviderHTTPException`: detail kept, with its own code and source.
    Provider { status: u16, detail: String, code: String, retryable: bool, source: String, provider_code: Option<String> },
}

impl ImageError {
    #[must_use]
    pub fn http(status: u16, detail: impl Into<String>) -> Self {
        Self::Http { status, detail: detail.into() }
    }

    /// A plain exception with this message, normalized like any image failure.
    #[must_use]
    pub fn from_failure_message(message: &str) -> Self {
        normalize(&Failure::message(message), "image provider", "image generation")
    }

    #[must_use]
    pub fn status(&self) -> u16 {
        match self {
            Self::Http { status, .. } | Self::Provider { status, .. } => *status,
        }
    }

    /// The API error response for this failure.
    #[must_use]
    pub fn into_api_error(self) -> ApiError {
        match self {
            Self::Http { status, detail } => ApiError::http(status, detail),
            Self::Provider { status, detail, code, retryable, source, .. } => ApiError::raw(
                status,
                json!({ "detail": detail, "code": code, "status_code": status, "retryable": retryable, "source": source }),
            ),
        }
    }

    /// `image_generation_warning`: what generation reports when an image
    /// could not be made.
    #[must_use]
    pub fn warning(&self) -> Value {
        match self {
            Self::Http { status, detail } => json!({
                "status_code": status, "detail": detail, "code": Value::Null, "error_code": Value::Null, "retryable": false,
            }),
            Self::Provider { status, detail, code, retryable, provider_code, .. } => json!({
                "status_code": status,
                "detail": detail,
                "code": provider_code.as_deref().filter(|c| LEGACY_CODES.contains(c)),
                "error_code": code,
                "retryable": retryable,
            }),
        }
    }
}

impl From<ImageError> for ApiError {
    fn from(e: ImageError) -> Self {
        e.into_api_error()
    }
}

/// How a request failed below HTTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    None,
    Timeout,
    Dns,
    Tls,
    Connect,
    Decode,
}

impl Transport {
    #[must_use]
    pub fn of(e: &reqwest::Error) -> Self {
        let chain = error_chain_text(e);
        if e.is_timeout() {
            Self::Timeout
        } else if chain.contains("dns error") || chain.contains("failed to lookup address") {
            Self::Dns
        } else if chain.contains("certificate") || chain.contains("tls") || chain.contains("ssl") {
            Self::Tls
        } else if e.is_connect() || e.is_request() {
            Self::Connect
        } else if e.is_decode() || e.is_body() {
            Self::Decode
        } else {
            Self::None
        }
    }
}

fn error_chain_text(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut src = e.source();
    while let Some(s) = src {
        out.push_str(": ");
        out.push_str(&s.to_string());
        src = s.source();
    }
    out.to_lowercase()
}

/// A failure to classify: status (if any), response/error text, transport.
#[derive(Debug, Clone)]
pub struct Failure {
    pub status: Option<u16>,
    pub text: String,
    pub transport: Transport,
    /// The provider's own error code (`{"error": {"code": ...}}`), if any.
    pub provider_code: Option<String>,
}

impl Failure {
    /// `ProviderResponseError(status, body)`.
    #[must_use]
    pub fn response(status: u16, body: &str) -> Self {
        Self { status: Some(status), text: format!("{body} provider returned http {status}"), transport: Transport::None, provider_code: None }
    }

    /// A plain exception with this message.
    #[must_use]
    pub fn message(text: impl Into<String>) -> Self {
        Self { status: None, text: text.into(), transport: Transport::None, provider_code: None }
    }

    #[must_use]
    pub fn transport(e: &reqwest::Error) -> Self {
        Self { status: None, text: error_chain_text(e), transport: Transport::of(e), provider_code: None }
    }
}

static INVALID_KEY_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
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
});

fn normalize_code(v: &str) -> String {
    v.trim().to_lowercase().replace(['-', ' '], "_")
}

fn combined(code: &str, message: &str) -> String {
    [code, message].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// `looks_like_invalid_api_key_error`.
#[must_use]
pub fn looks_like_invalid_api_key(status: Option<u16>, code: &str, message: &str) -> bool {
    let c = normalize_code(code);
    if ["invalid_api_key", "invalid_api_key_error", "authentication_error", "unauthorized"].contains(&c.as_str()) || status == Some(401) {
        return true;
    }
    let text = combined(code, message);
    INVALID_KEY_PATTERNS.iter().any(|re| re.is_match(&text))
}

/// `safe_provider_error_detail` (without an `error_type`).
#[must_use]
pub fn safe_provider_error_detail(provider: &str, operation: &str, status: Option<u16>, code: &str, message: &str) -> String {
    if looks_like_invalid_api_key(status, code, message) {
        return INVALID_API_KEY_MESSAGE.into();
    }
    let text = combined(code, message).to_lowercase();
    if normalize_code(code) == "moderation_blocked" || text.contains("moderation_blocked") || (text.contains("safety system") && text.contains("image_generation")) {
        return if operation.to_lowercase().contains("image") {
            IMAGE_MODERATION_MESSAGE.into()
        } else {
            "The request was blocked by the provider's safety system. Please revise it and try again.".into()
        };
    }
    let provider = if provider.trim().is_empty() { "AI provider" } else { provider.trim() };
    let operation_label = if operation.trim().is_empty() { "request" } else { operation.trim() };
    let prefix = format!("{provider} {operation_label}");
    let c = normalize_code(code);
    let known = match c.as_str() {
        "provider_dns_error" => Some(format!("The {provider} hostname could not be resolved. Check the provider URL and Docker network configuration.")),
        "provider_unreachable" => Some(format!("Cannot connect to the {provider}. Check that it is running and that the provider URL and Docker network are correct.")),
        "provider_timeout" => Some(timeout_message(provider)),
        "context_window_exceeded" => Some("The AI request exceeded the model's context window. Try a smaller edit or use a model with a larger context window.".into()),
        "provider_invalid_response" => Some(format!("The {provider} returned an incomplete or invalid response. Try again, or check that the configured URL and model support this operation.")),
        "provider_configuration_error" => Some("The AI provider configuration is incomplete or invalid. Check provider settings or contact your administrator.".into()),
        "provider_unavailable" => Some(unavailable_message(provider)),
        "provider_tls_error" => Some(format!("A secure connection to the {provider} could not be established. Check the provider's HTTPS certificate and the system trust store.")),
        "provider_endpoint_not_found" => Some(format!("The {provider} endpoint was not found. Check the configured API URL and selected model.")),
        _ => None,
    };
    if let Some(m) = known {
        return m;
    }
    if c == "insufficient_credits" || status == Some(402) {
        return format!("The {provider} account is out of credits. Add credits or check billing for the account that owns this API key.");
    }
    if c == "insufficient_quota" {
        return format!(
            "{prefix} failed because API quota is unavailable. Check {provider} API billing and the limits for the project that owns this API key."
        );
    }
    if status == Some(403) {
        return format!("{provider} rejected the request because the configured API key does not have access. Check the key permissions and selected model.");
    }
    if status == Some(429) || c == "rate_limit_exceeded" || c == "rate_limit" {
        return format!("{prefix} is temporarily rate limited. Please wait and try again.");
    }
    let model_text = combined(code, message).to_lowercase();
    if c == "model_not_found"
        || c == "model_not_available"
        || (model_text.contains("model")
            && ["not found", "does not exist", "do not have access", "doesn't exist"].iter().any(|m| model_text.contains(m)))
    {
        return format!("The selected {provider} model is not available. Choose another model or check model access.");
    }
    match status {
        Some(408 | 504) => timeout_message(provider),
        Some(s) if s >= 500 => unavailable_message(provider),
        Some(400 | 422) => format!("The {provider} rejected the request. Check the selected model and provider settings, or try a smaller request."),
        _ => format!("{prefix} failed. Please try again."),
    }
}

fn timeout_message(provider: &str) -> String {
    format!("The {provider} took too long to respond. Try again, or check the provider's load and connection.")
}

fn unavailable_message(provider: &str) -> String {
    format!("The {provider} is temporarily unavailable. Try again shortly or check the provider's status.")
}

const OUT_OF_CREDITS: &[&str] =
    &["insufficient credits", "insufficient_credits", "payment required", "credit balance is too low", "out of credits", "insufficient balance"];

/// `normalize_provider_error` + `normalize_image_generation_error`.
#[must_use]
pub fn normalize(f: &Failure, provider: &str, operation: &str) -> ImageError {
    let text: String = f.text.chars().take(16000).collect::<String>().to_lowercase();
    let has = |markers: &[&str]| markers.iter().any(|m| text.contains(m));
    let mut status = f.status.filter(|s| (400..=599).contains(s));
    let mut code = "provider_error";
    let mut retryable = false;
    let mut detection: Option<&str> = None;
    if has(&["context_length_exceeded", "maximum context length", "prompt is too long", "input_too_long", "exceeds the context window", "input token count exceeds"]) {
        (code, status) = ("context_window_exceeded", Some(422));
    } else if looks_like_invalid_api_key(status, "", &text) {
        (code, detection, status) = ("provider_authentication_failed", Some("invalid_api_key"), Some(status.unwrap_or(401)));
    } else if has(&["insufficient_quota", "quota exceeded", "quota_exceeded"]) {
        (code, detection, status) = ("provider_quota_exceeded", Some("insufficient_quota"), Some(status.unwrap_or(429)));
    } else if status == Some(402) || has(OUT_OF_CREDITS) {
        (code, detection, status) = ("provider_quota_exceeded", Some("insufficient_credits"), Some(status.unwrap_or(402)));
    } else if f.transport == Transport::Dns
        || has(&["getaddrinfo failed", "name or service not known", "nodename nor servname", "temporary failure in name resolution", "dns resolution failed", "cannot resolve host"])
    {
        (code, status, retryable) = ("provider_dns_error", Some(503), true);
    } else if f.transport == Transport::Timeout
        || has(&["request timed out", "connection timed out", "workflow timed out", "read timeout", "connect timeout"])
        || matches!(status, Some(408 | 504))
    {
        (code, status, retryable) = ("provider_timeout", Some(504), true);
    } else if f.transport == Transport::Tls {
        (code, status) = ("provider_tls_error", Some(502));
    } else if f.transport == Transport::Connect {
        (code, status, retryable) = ("provider_unreachable", Some(503), true);
    } else if status == Some(403) {
        code = "provider_permission_denied";
    } else if has(&["model_not_found", "model_not_available"])
        || (text.contains("model") && has(&["does not exist", "not found", "do not have access"]))
    {
        (code, detection, status) = ("provider_model_unavailable", Some("model_not_found"), Some(status.unwrap_or(400)));
    } else if status == Some(429) || text.contains("rate_limit_exceeded") {
        (code, status, retryable) = ("provider_rate_limited", Some(429), true);
    } else if status == Some(404) {
        code = "provider_endpoint_not_found";
    } else if f.transport == Transport::Decode || text.contains("invalid_response") {
        (code, status, retryable) = ("provider_invalid_response", Some(502), true);
    } else if has(&["moderation_blocked", "safety system", "content_policy_violation"]) {
        (code, detection, status) = ("provider_safety_blocked", Some("moderation_blocked"), Some(status.unwrap_or(400)));
    } else if status.is_some_and(|s| s >= 500) {
        (code, retryable) = ("provider_unavailable", true);
    } else if has(&["environment variable is not set", "api key is not set", "configuration_error"]) {
        (code, status) = ("provider_configuration_error", Some(400));
    } else if matches!(status, Some(400 | 422)) {
        code = "provider_request_rejected";
    }
    let detail = safe_provider_error_detail(provider, operation, status, detection.unwrap_or(code), &text);
    let mut provider_code = f.provider_code.clone().filter(|c| LEGACY_CODES.contains(&c.as_str()));
    if provider_code.is_none() && code == "provider_quota_exceeded" {
        provider_code = Some("insufficient_quota".into());
    }
    ImageError::Provider { status: status.unwrap_or(502), detail, code: code.into(), retryable, source: "image".into(), provider_code }
}

/// A `ProviderHTTPException` raised directly by provider code.
#[must_use]
pub fn provider_exception(status: u16, detail: &str, code: &str, retryable: bool) -> ImageError {
    ImageError::Provider { status, detail: detail.into(), code: code.into(), retryable, source: "image".into(), provider_code: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_python_fixture() {
        // tools/ported/make_fixtures.py: `normalize_image_generation_error` on the same failures.
        let f: Value = serde_json::from_str(include_str!("../../tests/fixtures/image_errors.json")).expect("fixture");
        for case in f.as_array().expect("cases") {
            let failure = match case["kind"].as_str() {
                Some("response") => Failure::response(
                    u16::try_from(case["status"].as_u64().unwrap_or_default()).unwrap_or_default(),
                    case["body"].as_str().unwrap_or_default(),
                ),
                Some("timeout") => Failure { transport: Transport::Timeout, ..Failure::message(case["message"].as_str().unwrap_or_default()) },
                Some("connect") => Failure { transport: Transport::Connect, ..Failure::message(case["message"].as_str().unwrap_or_default()) },
                _ => Failure::message(case["message"].as_str().unwrap_or_default()),
            };
            let got = normalize(&failure, case["provider"].as_str().unwrap_or_default(), case["operation"].as_str().unwrap_or_default());
            let ImageError::Provider { status, detail, code, retryable, provider_code, .. } = got else { panic!("provider error") };
            let e = &case["expected"];
            assert_eq!(u64::from(status), e["status_code"].as_u64().unwrap_or_default(), "{case}");
            assert_eq!(detail, e["detail"].as_str().unwrap_or_default(), "{case}");
            assert_eq!(code, e["error_code"].as_str().unwrap_or_default(), "{case}");
            assert_eq!(retryable, e["retryable"].as_bool().unwrap_or_default(), "{case}");
            assert_eq!(provider_code.as_deref(), e["provider_code"].as_str(), "{case}");
        }
    }
}
