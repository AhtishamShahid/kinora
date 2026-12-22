//! `utils/available_models.py`: live model listing for the settings UI
//! (OpenAI-compatible servers, Together, Anthropic, Google).
//!
//! Every outbound request goes through [`crate::outbound::url`].

use std::sync::Arc;
use std::time::Duration;

use presenton_llm::http::{HttpRequest, RetryPolicy, Transport, send_with_retries};
use presenton_llm::{Cause, LlmError};
use serde_json::Value;

use crate::llm::errors::{Failure, safe_provider_error_detail};
use crate::llm::urls::{checked_base_url, discovery_url_re, has_forbidden_chars, urlsplit};

/// The listing timeout of the OpenAI SDK.
const SDK_TIMEOUT: Duration = Duration::from_secs(600);
/// aiohttp's default total timeout.
const AIOHTTP_TIMEOUT: Duration = Duration::from_secs(300);

/// `ModelAvailabilityError`.
#[derive(Debug, Clone)]
pub struct ModelAvailabilityError {
    pub provider: String,
    pub raw_message: String,
    pub provider_status_code: u16,
    /// 400 for a 4xx provider status, else 500.
    pub status_code: u16,
    /// `str(error)`: the safe detail.
    pub message: String,
    /// The exception this was raised from.
    pub cause: Option<Box<Failure>>,
}

impl ModelAvailabilityError {
    #[must_use]
    pub fn new(provider: &str, message: &str, provider_status_code: Option<u16>) -> Self {
        let status = provider_status_code.unwrap_or(500);
        Self {
            provider: provider.to_owned(),
            raw_message: message.to_owned(),
            provider_status_code: status,
            status_code: if (400..500).contains(&status) { 400 } else { 500 },
            message: safe_provider_error_detail(provider, "model validation", Some(status), None, None, Some(message)),
            cause: None,
        }
    }

    #[must_use]
    pub fn caused_by(mut self, cause: Failure) -> Self {
        self.cause = Some(Box::new(cause));
        self
    }

    /// The exception chain (`error`, then `error.__cause__`).
    #[must_use]
    pub fn failure(&self) -> Failure {
        let mut f = Failure::default().status(Some(self.status_code)).text(&self.raw_message).text(&self.message);
        if let Some(c) = &self.cause {
            f = f.status(c.status);
            f.texts.extend(c.texts.iter().cloned());
            f.dns |= c.dns;
            f.timeout |= c.timeout;
            f.tls |= c.tls;
            f.connect |= c.connect;
            f.decode |= c.decode;
            f.from_provider |= c.from_provider;
        }
        f
    }
}

/// A model listing failure: the exception upstream would see.
#[derive(Debug, Clone)]
pub enum ListError {
    Availability(Box<ModelAvailabilityError>),
    Other(Box<Failure>),
}

impl ListError {
    #[must_use]
    pub fn failure(&self) -> Failure {
        match self {
            Self::Availability(e) => e.failure(),
            Self::Other(f) => (**f).clone(),
        }
    }
}

impl From<ModelAvailabilityError> for ListError {
    fn from(e: ModelAvailabilityError) -> Self {
        Self::Availability(Box::new(e))
    }
}

impl From<Failure> for ListError {
    fn from(f: Failure) -> Self {
        Self::Other(Box::new(f))
    }
}

/// `_payload_error_message` (this module's variant).
#[must_use]
pub fn payload_error_message(payload: &Value) -> Option<String> {
    fn truthy(v: &Value) -> bool {
        match v {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64() != Some(0.0),
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
        }
    }
    fn py_str(v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            other => crate::llm::utils::py_str(other),
        }
    }
    match payload {
        Value::Object(map) => {
            match map.get("error") {
                Some(Value::Object(err)) => {
                    let m = ["message", "detail", "code"].iter().map(|k| err.get(*k)).find(|v| v.is_some_and(truthy)).flatten();
                    if let Some(m) = m {
                        return Some(py_str(m));
                    }
                }
                Some(Value::String(s)) if !s.is_empty() => return Some(s.clone()),
                _ => {}
            }
            ["message", "detail"].iter().filter_map(|k| map.get(*k)).find(|v| truthy(v)).map(py_str)
        }
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// `_aiohttp_error_message`.
fn aiohttp_error_message(status: u16, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    if !text.is_empty() {
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => {
                if let Some(m) = payload_error_message(&v) {
                    return m;
                }
            }
            Err(_) => return text.into_owned(),
        }
    }
    let reason = presenton_llm::error::reason_phrase(status);
    if reason.is_empty() { format!("Provider returned HTTP {status}") } else { reason.to_owned() }
}

/// `normalize_openai_compatible_base_url`.
#[must_use]
pub fn normalize_openai_compatible_base_url(url: &str) -> String {
    let u = presenton_llm::error::py_strip(url).trim_end_matches('/');
    if u.is_empty() || u.ends_with("/v1") {
        return u.to_owned();
    }
    let base = u.split('?').next().unwrap_or(u);
    if base.contains("/v1") {
        return u.to_owned();
    }
    format!("{u}/v1")
}

/// `is_together_api_base_url`.
#[must_use]
pub fn is_together_api_base_url(url: &str) -> bool {
    urlsplit(url).is_ok_and(|p| {
        matches!(p.scheme.as_str(), "http" | "https")
            && p.hostname().is_some_and(|h| matches!(h.trim_end_matches('.'), "api.together.ai" | "api.together.xyz"))
    })
}

fn invalid_discovery_url() -> ModelAvailabilityError {
    ModelAvailabilityError::new("OpenAI-compatible provider", "Invalid model discovery URL", Some(400))
}

/// `_validated_model_discovery_base_url`.
pub fn validated_model_discovery_base_url(url: &str) -> Result<String, ModelAvailabilityError> {
    if has_forbidden_chars(url) {
        return Err(invalid_discovery_url().caused_by(Failure::default().text("Invalid URL characters")));
    }
    let canonical = checked_base_url(presenton_llm::error::py_strip(url))
        .map_err(|_| invalid_discovery_url().caused_by(Failure::default().text("Invalid API base URL")))?;
    let base = normalize_openai_compatible_base_url(&canonical);
    if !discovery_url_re().is_match(&base) {
        return Err(invalid_discovery_url());
    }
    Ok(base)
}

/// `_model_ids_from_openai_compatible_payload`.
#[must_use]
pub fn model_ids_from_openai_compatible_payload(data: &Value) -> Vec<String> {
    let items = match data {
        Value::Array(items) => items,
        Value::Object(map) => match map.get("data") {
            Some(Value::Array(items)) => items,
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };
    items
        .iter()
        .filter_map(|item| match item {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Object(m) => {
                // `item.get("id") or item.get("name")`.
                let id = match m.get("id") {
                    Some(v) if crate::llm::utils::py_truthy(v) => Some(v),
                    _ => m.get("name"),
                };
                id.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
            }
            _ => None,
        })
        .collect()
}

/// The transport discovery requests use: no redirects, outbound rewrite.
fn no_redirect_transport() -> Arc<dyn Transport> {
    presenton_llm::client::reqwest_transport(
        crate::outbound::no_redirect_client().clone(),
        Some(Arc::new(|u: &str| crate::outbound::url(u).into_owned())),
    )
}

fn transport_failure(e: &LlmError) -> Failure {
    Failure::from_llm(e)
}

async fn read_body(response: presenton_llm::http::HttpResponse) -> Result<Vec<u8>, Failure> {
    response.bytes().await.map_err(|e| transport_failure(&e))
}

/// aiohttp's `response.json()`: the content type must be JSON.
fn aiohttp_json(content_type: &str, body: &[u8]) -> Result<Value, Failure> {
    let ct = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    if ct != "application/json" {
        return Err(Failure { decode: true, from_provider: true, ..Failure::default() }
            .text(format!("Attempt to decode JSON with unexpected mimetype: {ct}")));
    }
    serde_json::from_slice(body).map_err(|e| Failure { decode: true, ..Failure::default() }.text(e.to_string()))
}

/// `list_together_models`.
pub async fn list_together_models(url: &str, api_key: &str) -> Result<Vec<String>, ListError> {
    let base = validated_model_discovery_base_url(url)?;
    let request = HttpRequest::new("GET", format!("{}/models", base.trim_end_matches('/')))
        .header("authorization", format!("Bearer {}", presenton_llm::error::py_strip(api_key)))
        .timeout(AIOHTTP_TIMEOUT);
    let response = no_redirect_transport().send(request).await.map_err(|e| ListError::from(transport_failure(&e)))?;
    let status = response.status;
    if (300..400).contains(&status) {
        return Err(ModelAvailabilityError::new(
            "Together",
            "Model discovery redirects are not allowed; configure the final API URL",
            Some(502),
        )
        .into());
    }
    let content_type = response.content_type().to_owned();
    let body = read_body(response).await.map_err(ListError::from)?;
    if status >= 400 {
        return Err(ModelAvailabilityError::new("Together", &aiohttp_error_message(status, &body), Some(status)).into());
    }
    let data = aiohttp_json(&content_type, &body).map_err(ListError::from)?;
    Ok(model_ids_from_openai_compatible_payload(&data))
}

/// The OpenAI SDK's `APIStatusError` for a non-2xx response: (body, message).
fn openai_status_error(status: u16, body: &[u8]) -> (Value, String) {
    let text = String::from_utf8_lossy(body);
    let text = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        let message = format!("Error code: {status} - {}", crate::llm::utils::py_repr(&v));
        return (v, message);
    }
    let message = if text.is_empty() { format!("Error code: {status}") } else { text.to_owned() };
    (Value::String(text.to_owned()), message)
}

/// `list_available_openai_compatible_models`.
pub async fn list_available_openai_compatible_models(url: &str, api_key: &str) -> Result<Vec<String>, ListError> {
    let url = validated_model_discovery_base_url(url)?;
    if is_together_api_base_url(&url) {
        return list_together_models(&url, api_key).await;
    }
    let key = presenton_llm::error::py_strip(api_key);
    let key = if key.is_empty() { "EMPTY" } else { key };
    let request = HttpRequest::new("GET", format!("{url}/models"))
        .header("accept", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .timeout(SDK_TIMEOUT);
    let transport = no_redirect_transport();
    let provider = "OpenAI-compatible provider";
    let response = match send_with_retries(transport.as_ref(), request, RetryPolicy::Sdk).await {
        Ok(r) => r,
        Err(e) => {
            // `APIConnectionError("Connection error.")` / `APITimeoutError("Request timed out.")`.
            let message = if e.cause == Cause::Timeout { "Request timed out." } else { "Connection error." };
            let cause = transport_failure(&e).text(message);
            return Err(ModelAvailabilityError::new(provider, message, Some(500)).caused_by(cause).into());
        }
    };
    let status = response.status;
    let body = read_body(response).await.map_err(ListError::from)?;
    if !(200..300).contains(&status) {
        let (payload, message) = openai_status_error(status, &body);
        let raw = payload_error_message(&payload).unwrap_or_else(|| message.clone());
        let cause = Failure { from_provider: true, ..Failure::default() }
            .status(Some(status))
            .text(crate::llm::utils::py_str(&payload))
            .text(&message);
        return Err(ModelAvailabilityError::new(provider, &raw, Some(status)).caused_by(cause).into());
    }
    let data: Value = serde_json::from_slice(&body)
        .map_err(|e| ListError::from(Failure { decode: true, ..Failure::default() }.text(e.to_string())))?;
    Ok(model_ids_from_openai_compatible_payload(&data))
}

fn attribute_error(what: &str) -> ListError {
    ListError::from(Failure::default().text(format!("'{what}' object has no attribute 'get'")))
}

fn py_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `list_available_anthropic_models`.
pub async fn list_available_anthropic_models(http: &reqwest::Client, api_key: &str) -> Result<Vec<String>, ListError> {
    let url = crate::outbound::url("https://api.anthropic.com/v1/models?limit=50").into_owned();
    let response = http
        .get(url)
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .timeout(AIOHTTP_TIMEOUT)
        .send()
        .await
        .map_err(|e| ListError::from(Failure::from_reqwest(&e)))?;
    let status = response.status().as_u16();
    let content_type =
        response.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
    let body = response.bytes().await.map_err(|e| ListError::from(Failure::from_reqwest(&e)))?;
    if status >= 400 {
        return Err(ModelAvailabilityError::new("Anthropic", &aiohttp_error_message(status, &body), Some(status)).into());
    }
    let data = aiohttp_json(&content_type, &body).map_err(ListError::from)?;
    let Value::Object(map) = &data else { return Err(attribute_error(py_type(&data))) };
    let models = map.get("data").cloned().unwrap_or(Value::Array(Vec::new()));
    let Value::Array(items) = models else { return Err(ListError::from(Failure::default().text("object is not iterable"))) };
    let mut ids = Vec::new();
    for item in &items {
        let Value::Object(m) = item else { return Err(attribute_error(py_type(item))) };
        match m.get("id") {
            Some(v) if crate::llm::utils::py_truthy(v) => ids.push(v.as_str().map_or_else(|| crate::llm::utils::py_str(v), str::to_owned)),
            _ => {}
        }
    }
    Ok(ids)
}

/// google-genai's `APIError` for an error response.
fn genai_error(status: u16, body: &[u8]) -> ModelAvailabilityError {
    let text = String::from_utf8_lossy(body);
    let (json, ok) = match serde_json::from_str::<Value>(&text) {
        Ok(v) => (v, true),
        Err(_) => (
            serde_json::json!({"message": text, "status": presenton_llm::error::reason_phrase(status)}),
            false,
        ),
    };
    let error = if ok { json.get("error").cloned().unwrap_or_else(|| json.clone()) } else { json.clone() };
    let code = error.get("code").and_then(Value::as_u64).and_then(|c| u16::try_from(c).ok()).unwrap_or(status);
    let message = error.get("message").and_then(Value::as_str).unwrap_or("").to_owned();
    let gstatus = error.get("status").and_then(Value::as_str).unwrap_or("");
    let rendered = format!("{code} {gstatus}. {}", crate::llm::utils::py_repr(&json));
    let shown = if message.is_empty() { rendered.clone() } else { message.clone() };
    let cause = Failure { from_provider: true, ..Failure::default() }.status(Some(code)).text(&message).text(&rendered);
    ModelAvailabilityError::new("Google", &shown, Some(code)).caused_by(cause)
}

/// `list_available_google_models` (`genai.Client(...).models.list(config={"page_size": 50})`).
pub async fn list_available_google_models(http: &reqwest::Client, api_key: &str) -> Result<Vec<String>, ListError> {
    let mut names = Vec::new();
    let mut page_token: Option<String> = None;
    loop {
        let mut url = String::from("https://generativelanguage.googleapis.com/v1beta/models?pageSize=50");
        if let Some(t) = &page_token {
            url.push_str("&pageToken=");
            url.push_str(&crate::llm::urls::quote_component(t));
        }
        let response = http
            .get(crate::outbound::url(&url).into_owned())
            .header("content-type", "application/json")
            .header("x-goog-api-key", api_key)
            .send()
            .await
            .map_err(|e| ListError::from(Failure::from_reqwest(&e)))?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(|e| ListError::from(Failure::from_reqwest(&e)))?;
        if status >= 400 {
            return Err(genai_error(status, &body).into());
        }
        let data: Value = if body.is_empty() {
            Value::Object(serde_json::Map::new())
        } else {
            serde_json::from_slice(&body)
                .map_err(|e| ListError::from(Failure { decode: true, ..Failure::default() }.text(e.to_string())))?
        };
        if let Some(Value::Array(models)) = data.get("models") {
            names.extend(
                models.iter().filter_map(|m| m.get("name").and_then(Value::as_str)).filter(|n| !n.is_empty()).map(str::to_owned),
            );
        }
        match data.get("nextPageToken").and_then(Value::as_str) {
            Some(t) if !t.is_empty() => page_token = Some(t.to_owned()),
            _ => break,
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn discovery_urls() {
        assert_eq!(validated_model_discovery_base_url("http://127.0.0.1:11999/v1").ok().as_deref(), Some("http://127.0.0.1:11999/v1"));
        assert_eq!(validated_model_discovery_base_url("http://h:1/api").ok().as_deref(), Some("http://h:1/api/v1"));
        let e = validated_model_discovery_base_url("file:///etc").expect_err("invalid");
        assert_eq!((e.status_code, e.provider_status_code), (400, 400));
        assert!(is_together_api_base_url("https://api.together.xyz/v1"));
        assert_eq!(normalize_openai_compatible_base_url(" http://x/v1/ "), "http://x/v1");
        assert_eq!(normalize_openai_compatible_base_url("http://x/v1beta"), "http://x/v1beta");
    }

    #[test]
    fn payload_ids_and_messages() {
        assert_eq!(model_ids_from_openai_compatible_payload(&json!({"data": [{"id": "a"}, {"name": "b"}, "c", 1]})), ["a", "b", "c"]);
        assert_eq!(model_ids_from_openai_compatible_payload(&json!([{"id": "", "name": "n"}])), ["n"]);
        assert_eq!(payload_error_message(&json!({"error": {"message": "m"}})).as_deref(), Some("m"));
        assert_eq!(payload_error_message(&json!({"error": "e"})).as_deref(), Some("e"));
        assert_eq!(payload_error_message(&json!({"detail": "d"})).as_deref(), Some("d"));
        assert_eq!(aiohttp_error_message(404, b""), "Not Found");
        assert_eq!(aiohttp_error_message(400, b"plain"), "plain");
    }
}
