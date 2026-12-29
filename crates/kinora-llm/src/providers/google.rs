//! Google Gemini and Vertex AI (port of `llmai/google`, `llmai/vertex` and
//! the request/response conversion of the `google-genai` SDK).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};

use super::openai::{model_ids, read_json};
use super::{Machine, drive, dump_map};
use crate::client::{Call, EventStream, Inner, VertexCredentials, error_stream};
use crate::error::{Cause, ErrorKind, LlmError, Result, payload_error_message, reason_phrase};
use crate::generation::{CapabilitySource, Effort, PreparedGeneration, ReasoningEffort};
use crate::http::{HttpRequest, HttpResponse, RetryPolicy, Sse, StatusError, send_with_retries, sse_stream};
use crate::py::py_repr;
use crate::schema::{self, ProcessOptions};
use crate::types::{
    AssistantMessage, ChunkType, ContentPart, Message, Output, Response, ResponseFormat, Spans, StreamEvent, ToolCall,
    Usage, collapse_thinking, finish_spans, parse_tool_arguments, resolve_tools, rf_schema, tool_call_id,
};

const TOOL_FIELDS: &[&str] = &[
    "additionalProperties",
    "anyOf",
    "default",
    "description",
    "enum",
    "example",
    "format",
    "items",
    "maxItems",
    "maxLength",
    "maxProperties",
    "maximum",
    "minItems",
    "minLength",
    "minProperties",
    "minimum",
    "nullable",
    "pattern",
    "properties",
    "propertyOrdering",
    "required",
    "title",
    "type",
];

const CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
const DEFAULT_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
const METADATA_HOST: &str = "http://metadata.google.internal";

/// `GoogleClient.prepare_generation`: effort levels → thinking budget for
/// models whose levels are only inferred.
pub(crate) fn adjust_prepared(prepared: &mut PreparedGeneration) {
    let Some(effort) = prepared.reasoning_effort() else { return };
    let Some(level) = effort.effort.filter(|e| *e != Effort::None) else { return };
    if effort.tokens.is_some() || prepared.capabilities.reasoning_levels.source != CapabilitySource::Inferred {
        return;
    }
    let Some(limits) = prepared.capabilities.reasoning_budget.value.as_object().cloned() else { return };
    let desired: i64 = match level {
        Effort::Minimal => 128,
        Effort::Low => 1_024,
        Effort::High => 8_192,
        Effort::Xhigh => 16_384,
        Effort::Max => 24_576,
        _ => 4_096,
    };
    let minimum = limits.get("min").and_then(Value::as_i64).unwrap_or(0);
    let maximum = limits.get("max").and_then(Value::as_i64).unwrap_or(desired);
    let budget = minimum.max(desired.min(maximum));
    prepared.reasoning = prepared.reasoning.clone().budget_tokens(Some(budget)).effort(None);
}

/// How a Vertex request is authorised.
enum VertexAuth {
    ApiKey,
    Token { credentials: VertexCredentials, cache: Mutex<Option<(String, Option<String>, Instant)>> },
}

struct Vertex {
    project: Option<String>,
    location: Option<String>,
    custom_base_url: bool,
    auth: VertexAuth,
}

pub(crate) struct GoogleClient {
    pub vertex_mode: bool,
    api_key: Option<String>,
    base_url: String,
    api_version: &'static str,
    vertex: Option<Vertex>,
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

/// `get_env_api_key`.
fn env_api_key() -> Option<String> {
    env_nonempty("GOOGLE_API_KEY").or_else(|| env_nonempty("GEMINI_API_KEY"))
}

impl GoogleClient {
    pub fn gemini(api_key: &str, base_url: Option<String>) -> Self {
        Self {
            api_key: Some(api_key.trim().to_owned()),
            base_url: base_url.unwrap_or_else(|| "https://generativelanguage.googleapis.com/".to_owned()),
            api_version: "v1beta",
            vertex_mode: false,
            vertex: None,
        }
    }

    /// The Vertex AI client (`genai.Client(vertexai=True, ...)`).
    pub fn vertex(
        api_key: Option<String>,
        base_url: Option<String>,
        project: Option<String>,
        location: Option<String>,
        credentials: VertexCredentials,
    ) -> Result<Self> {
        let (project_param, location_param, api_key_param) = (project.is_some(), location.is_some(), api_key.is_some());
        let has_credentials = credentials != VertexCredentials::Default;
        let env_project = env_nonempty("GOOGLE_CLOUD_PROJECT");
        let env_location = env_nonempty("GOOGLE_CLOUD_LOCATION");
        let env_key = env_api_key();
        let env_place = env_location.is_some() || env_project.is_some();
        let mut project = project.or(env_project);
        let mut location = location.or(env_location);
        let mut key = api_key.or_else(|| env_key.clone());
        if has_credentials && env_key.is_some() {
            key = None;
        } else if env_place && api_key_param {
            project = None;
            location = None;
        } else if ((project_param || location_param) && env_key.is_some()) || (env_place && env_key.is_some()) {
            key = None;
        }
        let custom = base_url;
        if location.is_none() && key.is_none() {
            match &custom {
                None => location = Some("global".to_owned()),
                Some(u) if u.ends_with(".googleapis.com") => location = Some("global".to_owned()),
                Some(_) => {}
            }
        }
        if project.is_none() && key.is_none() && custom.is_none() {
            project = default_project(&credentials);
        }
        let sufficient = (project.is_some() && location.is_some()) || key.is_some();
        if !sufficient && custom.is_none() {
            return Err(LlmError::configuration("Project or API key must be set when using the Vertex AI API."));
        }
        let default_base = if key.is_some() || location.as_deref() == Some("global") {
            "https://aiplatform.googleapis.com/".to_owned()
        } else if matches!(location.as_deref(), Some("us" | "eu")) {
            format!("https://aiplatform.{}.rep.googleapis.com/", location.as_deref().unwrap_or_default())
        } else {
            format!("https://{}-aiplatform.googleapis.com/", location.as_deref().unwrap_or_default())
        };
        if let Some(c) = &custom
            && !c.ends_with(".googleapis.com")
            && !((project.is_some() && location.is_some()) || key.is_some())
        {
            project = None;
            location = None;
        }
        let auth = if key.is_some() {
            VertexAuth::ApiKey
        } else {
            VertexAuth::Token { credentials, cache: Mutex::new(None) }
        };
        Ok(Self {
            api_key: key.map(|k| k.trim().to_owned()),
            base_url: custom.clone().unwrap_or(default_base),
            api_version: "v1beta1",
            vertex_mode: true,
            vertex: Some(Vertex { project, location, custom_base_url: custom.is_some(), auth }),
        })
    }

    /// `t_model`.
    fn model_path(&self, model: &str) -> Result<String> {
        if model.is_empty() {
            return Err(LlmError::value_error("model is required."));
        }
        if model.contains("..") || model.contains('?') || model.contains('&') {
            return Err(LlmError::value_error("invalid model parameter."));
        }
        Ok(if self.vertex.is_some() {
            if model.starts_with("projects/") || model.starts_with("models/") || model.starts_with("publishers/") {
                model.to_owned()
            } else if let Some((publisher, id)) = model.split_once('/') {
                format!("publishers/{publisher}/models/{id}")
            } else {
                format!("publishers/google/models/{model}")
            }
        } else if model.starts_with("models/") || model.starts_with("tunedModels/") {
            model.to_owned()
        } else {
            format!("models/{model}")
        })
    }

    /// `BaseApiClient._build_request` URL rules.
    fn url(&self, path: &str, get: bool) -> String {
        let mut path = path.to_owned();
        let mut join = true;
        if let Some(v) = &self.vertex {
            let base_models = get && path.starts_with("publishers/google/models");
            if !path.starts_with("projects/") && !base_models && (v.project.is_some() || v.location.is_some()) {
                path = format!(
                    "projects/{}/locations/{}/{path}",
                    v.project.as_deref().unwrap_or("None"),
                    v.location.as_deref().unwrap_or("None")
                );
            }
            join = !v.custom_base_url || (v.project.is_some() && v.location.is_some()) || self.api_key.is_some();
        }
        if !join {
            return self.base_url.clone();
        }
        let (prefix, query) = match self.base_url.split_once('?') {
            Some((p, q)) => (p.to_owned(), Some(q.to_owned())),
            None => (self.base_url.clone(), None),
        };
        let base = prefix.strip_suffix('/').unwrap_or(&prefix);
        let (path, path_query) = match path.split_once('?') {
            Some((p, q)) => (p.to_owned(), Some(q.to_owned())),
            None => (path, None),
        };
        // `urlunparse` keeps the base URL's query, the path's own query wins
        // when present (it is appended by the caller below).
        let mut url = format!("{base}/{}/{path}", self.api_version);
        if let Some(q) = path_query.or(query) {
            url.push('?');
            url.push_str(&q);
        }
        url
    }

    async fn request(&self, inner: &Inner, method: &'static str, path: &str) -> Result<HttpRequest> {
        let mut r = HttpRequest::new(method, self.url(path, method == "GET"))
            .header("accept", "*/*")
            .header("content-type", "application/json");
        if let Some(k) = &self.api_key {
            r = r.header("x-goog-api-key", k.clone());
        }
        if let Some(Vertex { auth: VertexAuth::Token { credentials, cache }, .. }) = &self.vertex {
            let (token, quota_project) = access_token(inner, credentials, cache).await?;
            r = r.header("authorization", format!("Bearer {token}"));
            if let Some(q) = quota_project {
                r = r.header("x-goog-user-project", q);
            }
        }
        Ok(r.timeout(Duration::from_mins(10)))
    }

    async fn send(&self, inner: &Inner, request: HttpRequest) -> Result<HttpResponse> {
        let response = send_with_retries(inner.transport.as_ref(), request, RetryPolicy::None).await?;
        if response.status != 200 {
            return Err(genai_status_error(&StatusError::read(response).await));
        }
        Ok(response)
    }

    fn body(call: &Call) -> Result<Map<String, Value>> {
        let req = &call.req;
        let mut body = Map::new();
        body.insert("contents".to_owned(), Value::Array(contents(&call.messages)?));
        if let Some(system) = call.messages.iter().find_map(|m| match m {
            Message::System { content } => Some(content.clone()),
            _ => None,
        }) {
            body.insert("systemInstruction".to_owned(), json!({"parts": [{"text": system}], "role": "user"}));
        }
        let (tools, tool_config) = tools_and_config(call)?;
        if let Some(t) = tools {
            body.insert("tools".to_owned(), Value::Array(t));
        }
        if let Some(c) = tool_config {
            body.insert("toolConfig".to_owned(), c);
        }
        let rf = req.response_format.as_ref();
        let mut config = Map::new();
        if let Some(t) = req.temperature {
            config.insert("temperature".to_owned(), json!(t));
        }
        config.insert("maxOutputTokens".to_owned(), json!(call.max_tokens));
        if matches!(rf, Some(ResponseFormat::JsonSchema { .. } | ResponseFormat::JsonObject)) {
            config.insert("responseMimeType".to_owned(), json!("application/json"));
        }
        if let Some(schema) = rf_schema(rf) {
            config.insert("responseJsonSchema".to_owned(), schema);
        }
        if let Some(t) = thinking_config(call.effort.as_ref()) {
            config.insert("thinkingConfig".to_owned(), t);
        }
        body.insert("generationConfig".to_owned(), Value::Object(config));
        Ok(body)
    }

    pub async fn generate(&self, inner: &Inner, call: Call) -> Result<Response> {
        let path = format!("{}:generateContent", self.model_path(&call.req.model)?);
        let body = Self::body(&call)?;
        let request = self.request(inner, "POST", &path).await?.json(&Value::Object(body));
        let response = self.send(inner, request).await?;
        let data = read_json(response).await?;
        let parts = data
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .filter(|p| !p.is_empty())
            .cloned()
            .ok_or_else(|| LlmError::llm(400, "No content returned from LLM"))?;
        let assistant = assistant_from_parts(&parts);
        let content = final_content(assistant.content.as_ref(), &assistant.tool_calls, call.req.response_format.as_ref())?;
        let duration = call.duration();
        let mut messages = call.messages;
        messages.push(Message::Assistant(assistant.clone()));
        Ok(Response {
            content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls: assistant.tool_calls,
            usage: response_usage(data.get("usageMetadata")),
            duration_seconds: Some(duration),
            finish_reason: None,
        })
    }

    pub async fn stream(&self, inner: Arc<Inner>, call: Call) -> EventStream {
        let opened = async {
            let path = format!("{}:streamGenerateContent?alt=sse", self.model_path(&call.req.model)?);
            let body = Self::body(&call)?;
            let request = self.request(&inner, "POST", &path).await?.json(&Value::Object(body));
            self.send(&inner, request).await
        }
        .await;
        match opened {
            Ok(response) => drive(sse_stream(response.body), GoogleMachine::new(call)),
            Err(e) => error_stream(e),
        }
    }

    pub async fn list_models(&self, inner: &Inner) -> Result<Vec<String>> {
        let base = if self.vertex.is_some() { "publishers/google/models" } else { "models" };
        let mut items = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut path = format!("{base}?pageSize=100");
            if let Some(t) = &token {
                path.push_str("&pageToken=");
                path.push_str(&percent_encoding::utf8_percent_encode(t, percent_encoding::NON_ALPHANUMERIC).to_string());
            }
            let request = self.request(inner, "GET", &path).await?;
            let response = self.send(inner, request).await?;
            let page = read_json(response).await?;
            for key in ["models", "publisherModels", "tunedModels"] {
                if let Some(Value::Array(a)) = page.get(key) {
                    items.extend(a.iter().cloned());
                }
            }
            token = page.get("nextPageToken").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            if token.is_none() {
                break;
            }
        }
        Ok(model_ids(&items))
    }
}

/// `errors.APIError.raise_for_response` mapped by `normalize_llm_error`.
fn genai_status_error(e: &StatusError) -> LlmError {
    let parsed: Option<Value> = serde_json::from_slice(&e.body).ok();
    let text = String::from_utf8_lossy(&e.body).into_owned();
    let details = match &parsed {
        Some(Value::Array(a)) if a.len() == 1 => a[0].clone(),
        Some(v) => v.clone(),
        None => json!({"message": text, "status": reason_phrase(e.status)}),
    };
    let field = |key: &str| -> Option<Value> {
        let m = details.as_object()?;
        m.get(key).cloned().or_else(|| m.get("error").and_then(|x| x.get(key)).cloned())
    };
    let status = field("status").and_then(|v| v.as_str().map(str::to_owned));
    let message_attr = field("message").and_then(|v| v.as_str().map(str::to_owned));
    let as_text = format!(
        "{} {}. {}",
        e.status,
        status.clone().unwrap_or_else(|| "None".to_owned()),
        py_repr(&details)
    );
    let message = parsed
        .as_ref()
        .and_then(payload_error_message)
        .or_else(|| message_attr.filter(|m| !m.is_empty()))
        .unwrap_or_else(|| if as_text.is_empty() { "Request failed.".to_owned() } else { as_text.clone() });
    let (kind, code) = if (400..500).contains(&e.status) {
        if matches!(e.status, 401 | 403) || matches!(status.as_deref(), Some("PERMISSION_DENIED" | "UNAUTHENTICATED")) {
            (ErrorKind::Authentication, e.status)
        } else if e.status == 429 || status.as_deref() == Some("RESOURCE_EXHAUSTED") {
            (ErrorKind::RateLimit, 429)
        } else {
            (ErrorKind::Llm, e.status)
        }
    } else {
        (ErrorKind::Llm, e.status)
    };
    LlmError::new(kind, code, message).with_cause(Cause::Status).with_detection(format!("{as_text} {text}"))
}

/// The genai `Schema` model dump (snake_case keys in field order, upper-case
/// types, floats for `minimum`/`maximum`, `None` values dropped).
fn genai_schema(v: &Value) -> Value {
    const FIELDS: &[(&str, &str)] = &[
        ("additionalProperties", "additional_properties"),
        ("$defs", "defs"),
        ("$ref", "ref"),
        ("anyOf", "any_of"),
        ("default", "default"),
        ("description", "description"),
        ("enum", "enum"),
        ("example", "example"),
        ("format", "format"),
        ("items", "items"),
        ("maxItems", "max_items"),
        ("maxLength", "max_length"),
        ("maxProperties", "max_properties"),
        ("maximum", "maximum"),
        ("minItems", "min_items"),
        ("minLength", "min_length"),
        ("minProperties", "min_properties"),
        ("minimum", "minimum"),
        ("nullable", "nullable"),
        ("pattern", "pattern"),
        ("properties", "properties"),
        ("propertyOrdering", "property_ordering"),
        ("required", "required"),
        ("title", "title"),
        ("type", "type"),
    ];
    let Value::Object(m) = v else { return v.clone() };
    let mut out = Map::new();
    for (camel, snake) in FIELDS {
        let Some(value) = m.get(*camel).or_else(|| m.get(*snake)) else { continue };
        if value.is_null() {
            continue;
        }
        let converted = match *snake {
            "any_of" => match value {
                Value::Array(a) => Value::Array(a.iter().map(genai_schema).collect()),
                other => other.clone(),
            },
            "items" => genai_schema(value),
            "properties" | "defs" => match value {
                Value::Object(p) => Value::Object(p.iter().map(|(k, s)| (k.clone(), genai_schema(s))).collect()),
                other => other.clone(),
            },
            "maximum" | "minimum" => match value.as_f64() {
                Some(f) => json!(f),
                None => value.clone(),
            },
            "max_items" | "max_length" | "max_properties" | "min_items" | "min_length" | "min_properties" => {
                match value.as_f64() {
                    #[allow(clippy::cast_possible_truncation)]
                    Some(f) if value.is_f64() && f.fract() == 0.0 => json!(f as i64),
                    _ => value.clone(),
                }
            }
            "type" => match value {
                Value::String(s) => Value::String(s.to_uppercase()),
                Value::Array(a) => Value::Array(
                    a.iter().map(|t| t.as_str().map_or_else(|| t.clone(), |s| Value::String(s.to_uppercase()))).collect(),
                ),
                other => other.clone(),
            },
            _ => value.clone(),
        };
        out.insert((*snake).to_owned(), converted);
    }
    Value::Object(out)
}

fn tools_and_config(call: &Call) -> Result<(Option<Vec<Value>>, Option<Value>)> {
    let resolved = resolve_tools(call.req.tools(), call.req.tool_choice.as_ref(), true)?;
    let function_tools = resolved.function_tools();
    let mut tools: Vec<Value> = function_tools
        .iter()
        .map(|t| {
            let schema = schema::process_schema(
                &t.schema_dict(),
                &ProcessOptions {
                    flatten_refs: true,
                    flatten_allof: true,
                    supported_schema_fields: Some(TOOL_FIELDS),
                    remove_additional_properties: true,
                    ..Default::default()
                },
            );
            let mut decl = Map::new();
            decl.insert("description".to_owned(), json!(t.description));
            decl.insert("name".to_owned(), json!(t.name));
            decl.insert("parameters".to_owned(), genai_schema(&schema));
            json!({"functionDeclarations": [decl]})
        })
        .collect();
    if resolved.has_web_search() {
        tools.push(json!({"googleSearch": {}}));
    }
    if tools.is_empty() {
        return Ok((None, None));
    }
    if function_tools.is_empty() {
        return Ok((Some(tools), None));
    }
    let mut fcc = Map::new();
    let mut mode = "AUTO";
    if resolved.requires_tool() {
        mode = "ANY";
        if function_tools.len() == 1 {
            fcc.insert("allowedFunctionNames".to_owned(), json!([function_tools[0].name]));
        }
    }
    fcc.insert("mode".to_owned(), json!(mode));
    Ok((Some(tools), Some(json!({"functionCallingConfig": fcc}))))
}

/// `_get_google_thinking_config` dumped as the SDK sends it (snake_case).
fn thinking_config(effort: Option<&ReasoningEffort>) -> Option<Value> {
    let e = effort?;
    let mut budget = e.tokens;
    if e.effort == Some(Effort::None) && budget.is_none() {
        budget = Some(0);
    }
    let level = match e.effort {
        Some(Effort::Minimal | Effort::Low) => Some("LOW"),
        Some(Effort::Medium) => Some("MEDIUM"),
        Some(Effort::High | Effort::Xhigh | Effort::Max) => Some("HIGH"),
        _ => None,
    };
    let mut include = e.include_trace;
    if e.effort == Some(Effort::None) {
        include = Some(false);
    } else if include.is_none() && (e.summary.is_some() || e.effort.is_some() || e.tokens.is_some()) {
        include = Some(true);
    }
    let mut m = Map::new();
    if let Some(i) = include {
        m.insert("include_thoughts".to_owned(), json!(i));
    }
    if let Some(b) = budget {
        m.insert("thinking_budget".to_owned(), json!(b));
    }
    if let Some(l) = level {
        m.insert("thinking_level".to_owned(), json!(l));
    }
    Some(Value::Object(m))
}

/// `mimetypes.guess_type` for the image types a URL may name.
fn guess_mime(uri: &str) -> Option<&'static str> {
    let path = match uri.split_once(':') {
        Some((scheme, rest)) if scheme.len() > 1 && !scheme.contains('/') => {
            let rest = rest.strip_prefix("//").map_or(rest, |r| r.find('/').map_or("", |i| &r[i..]));
            rest.split(['?', '#']).next().unwrap_or_default()
        }
        _ => uri,
    };
    let ext = path.rsplit_once('.').map(|(_, e)| e)?;
    if ext.contains('/') {
        return None;
    }
    Some(match ext.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" | "jpe" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        "ico" => "image/vnd.microsoft.icon",
        "avif" => "image/avif",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "wav" => "audio/x-wav",
        _ => return None,
    })
}

fn configuration(message: &str) -> LlmError {
    LlmError::configuration(message)
}

/// `_decode_image_data_uri`.
fn decode_data_uri(uri: &str, fallback: Option<&str>) -> Result<Option<(Vec<u8>, String)>> {
    if !uri.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:")) {
        return Ok(None);
    }
    let Some((metadata, payload)) = uri[5..].split_once(',') else {
        return Err(configuration("Invalid image data URI: missing comma separator"));
    };
    let meta: Vec<&str> = metadata.split(';').collect();
    let mime = Some(meta[0]).filter(|m| !m.is_empty()).or(fallback).map(str::to_owned);
    let Some(mime) = mime.filter(|m| m.to_lowercase().starts_with("image/")) else {
        return Err(configuration("Invalid image data URI: an image MIME type is required"));
    };
    let raw: Vec<u8> = percent_encoding::percent_decode_str(payload).collect();
    let data = if meta[1..].iter().any(|p| p.eq_ignore_ascii_case("base64")) {
        base64::engine::general_purpose::STANDARD
            .decode(&raw)
            .map_err(|_| configuration("Invalid image data URI: malformed base64 payload"))?
    } else {
        raw
    };
    if data.is_empty() {
        return Err(configuration("Invalid image data URI: payload is empty"));
    }
    Ok(Some((data, mime)))
}

/// `_is_s3_https_url`.
fn is_s3_https_url(uri: &str) -> bool {
    let Some(rest) = uri.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")).map(|_| &uri[8..]) else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default().to_lowercase();
    let host = host.trim_end_matches('.');
    for suffix in [".amazonaws.com", ".amazonaws.com.cn"] {
        if host == &suffix[1..] {
            return false;
        }
        let Some(labels) = host.strip_suffix(suffix) else { continue };
        return labels.split('.').any(|l| l == "s3" || l.starts_with("s3-"));
    }
    false
}

fn inline(data: &[u8], mime: &str) -> Value {
    json!({"inlineData": {"data": crate::types::b64encode(data), "mimeType": mime}})
}

fn google_parts(parts: &[ContentPart]) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for p in parts {
        match p {
            ContentPart::Text { text } => out.push(json!({"text": text})),
            ContentPart::Image { url: Some(url), mime_type, .. } => {
                if let Some((data, mime)) = decode_data_uri(url, mime_type.as_deref())? {
                    out.push(inline(&data, &mime));
                } else if is_s3_https_url(url) {
                    // Presigned S3 URLs are not reachable by Google; llmai
                    // downloads them. This port does not fetch arbitrary URLs.
                    return Err(configuration("Could not download S3 image"));
                } else {
                    let mime = match mime_type {
                        Some(m) => m.clone(),
                        None => guess_mime(url)
                            .map(str::to_owned)
                            .ok_or_else(|| LlmError::value_error(format!("Failed to determine mime type for file: {url}")))?,
                    };
                    out.push(json!({"fileData": {"fileUri": url, "mimeType": mime}}));
                }
            }
            ContentPart::Image { data, mime_type, .. } => {
                out.push(inline(data.as_deref().unwrap_or_default(), mime_type.as_deref().unwrap_or("")));
            }
        }
    }
    Ok(out)
}

/// `_messages_to_google_messages`.
fn contents(messages: &[Message]) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut names: Vec<(String, String)> = Vec::new();
    for m in messages {
        match m {
            Message::System { .. } => {}
            Message::User { content } => out.push(json!({"parts": google_parts(&content.parts())?, "role": "user"})),
            Message::Assistant(a) => {
                let mut parts = google_parts(a.content.as_deref().unwrap_or_default())?;
                for t in &a.tool_calls {
                    names.retain(|(id, _)| id != &t.id);
                    names.push((t.id.clone(), t.name.clone()));
                    let mut part = Map::new();
                    part.insert(
                        "functionCall".to_owned(),
                        json!({"id": t.id, "args": parse_tool_arguments(t.arguments.as_deref()), "name": t.name}),
                    );
                    if let Some(sig) = &t.thought_signature {
                        part.insert("thoughtSignature".to_owned(), json!(crate::types::b64encode(sig)));
                    }
                    parts.push(Value::Object(part));
                }
                if !parts.is_empty() {
                    out.push(json!({"parts": parts, "role": "model"}));
                }
            }
            Message::Tool { id, content } => {
                let name = names.iter().find(|(i, _)| i == id).map_or(id.clone(), |(_, n)| n.clone());
                let result = crate::types::join_text(content.as_deref().unwrap_or_default());
                out.push(json!({"parts": [{"functionResponse": {"id": id, "name": name, "response": {"result": result}}}], "role": "user"}));
            }
        }
    }
    Ok(out)
}

fn b64decode(v: Option<&Value>) -> Option<Vec<u8>> {
    let s = v?.as_str()?;
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(s))
        .ok()
}

fn image_part(part: &Value) -> Vec<ContentPart> {
    let mut out = Vec::new();
    if let Some(d) = part.get("inlineData")
        && let Some(mime) = d.get("mimeType").and_then(Value::as_str).filter(|m| m.starts_with("image/"))
        && let Some(data) = b64decode(d.get("data"))
    {
        out.push(ContentPart::Image { url: None, data: Some(data), mime_type: Some(mime.to_owned()) });
    }
    if let Some(f) = part.get("fileData")
        && let Some(uri) = f.get("fileUri").and_then(Value::as_str).filter(|u| !u.is_empty())
        && let Some(mime) = f.get("mimeType").and_then(Value::as_str).filter(|m| m.starts_with("image/"))
    {
        out.push(ContentPart::Image { url: Some(uri.to_owned()), data: None, mime_type: Some(mime.to_owned()) });
    }
    out
}

/// A `functionCall` part: id, name, JSON arguments and thought signature.
type FunctionCallPart = (Option<String>, String, String, Option<Vec<u8>>);

fn function_call(part: &Value) -> Option<FunctionCallPart> {
    let fc = part.get("functionCall").filter(|f| f.as_object().is_some_and(|m| !m.is_empty()))?;
    let args = fc.get("args").filter(|a| a.as_object().is_some_and(|m| !m.is_empty())).cloned().unwrap_or(json!({}));
    Some((
        fc.get("id").and_then(Value::as_str).map(str::to_owned),
        fc.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
        crate::pyjson::dumps(&args),
        b64decode(part.get("thoughtSignature")),
    ))
}

/// `_content_to_assistant_message`.
fn assistant_from_parts(parts: &[Value]) -> AssistantMessage {
    let mut content = Vec::new();
    let mut thinking = Vec::new();
    let mut tool_calls = Vec::new();
    for part in parts {
        if let Some(text) = part.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
            if part.get("thought").and_then(Value::as_bool) == Some(true) {
                thinking.push(text.to_owned());
            } else {
                content.push(ContentPart::text(text));
            }
        }
        content.extend(image_part(part));
        if let Some((id, name, arguments, signature)) = function_call(part) {
            let mut t = ToolCall::new(tool_call_id(id.as_deref()), name, Some(arguments));
            t.thought_signature = signature;
            tool_calls.push(t);
        }
    }
    AssistantMessage {
        id: None,
        content: (!content.is_empty()).then_some(content),
        thinking: collapse_thinking(thinking),
        tool_calls,
    }
}

/// Google `_final_content`.
fn final_content(content: Option<&Vec<ContentPart>>, tools: &[ToolCall], rf: Option<&ResponseFormat>) -> Result<Option<Output>> {
    let text = content.map(|c| crate::types::join_text(c)).unwrap_or_default();
    if !text.is_empty() && matches!(rf, Some(ResponseFormat::JsonSchema { .. } | ResponseFormat::JsonObject)) {
        return super::parse_json_output(&text).map(|v| Some(Output::Json(v)));
    }
    if content.is_none() && tools.is_empty() {
        return Ok(None);
    }
    Ok(content.cloned().map(Output::Parts))
}

/// Google `_response_usage` over the camelCase wire usage, with the details
/// keyed like the SDK's snake_case model dump.
fn response_usage(usage: Option<&Value>) -> Option<Usage> {
    let wire = dump_map(usage);
    if wire.is_empty() {
        return None;
    }
    let mut raw = Map::new();
    for (k, v) in wire {
        raw.insert(snake_case(&k), v);
    }
    let prompt = raw.get("prompt_token_count").and_then(Value::as_i64);
    let tool_prompt = raw.get("tool_use_prompt_token_count").and_then(Value::as_i64).unwrap_or(0);
    let input = (prompt.is_some() || tool_prompt != 0).then(|| prompt.unwrap_or(0) + tool_prompt);
    let output_count = raw
        .get("response_token_count")
        .and_then(Value::as_i64)
        .or_else(|| raw.get("candidates_token_count").and_then(Value::as_i64));
    let thoughts = raw.get("thoughts_token_count").and_then(Value::as_i64).unwrap_or(0);
    let output = (output_count.is_some() || thoughts != 0).then(|| output_count.unwrap_or(0) + thoughts);
    let total = raw
        .get("total_token_count")
        .and_then(Value::as_i64)
        .or_else(|| (input.is_some() || output.is_some()).then(|| input.unwrap_or(0) + output.unwrap_or(0)));
    for k in ["prompt_token_count", "response_token_count", "candidates_token_count", "total_token_count"] {
        raw.shift_remove(k);
    }
    Some(Usage { input_tokens: input, output_tokens: output, total_tokens: total, details: raw, reasoning: None })
}

fn snake_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            out.push('_');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

struct GoogleMachine {
    call: Call,
    spans: Spans,
    active_thinking: Option<usize>,
    content: Vec<ContentPart>,
    thinking: Vec<(usize, String)>,
    tools: Vec<ToolCall>,
    last_emitted: Vec<(String, String)>,
    generated_ids: Vec<(usize, String)>,
    seen_images: Vec<ContentPart>,
    usage: Option<Usage>,
}

impl GoogleMachine {
    fn new(call: Call) -> Self {
        Self {
            call,
            spans: Spans::default(),
            active_thinking: None,
            content: Vec::new(),
            thinking: Vec::new(),
            tools: Vec::new(),
            last_emitted: Vec::new(),
            generated_ids: Vec::new(),
            seen_images: Vec::new(),
            usage: None,
        }
    }
}

impl Machine for GoogleMachine {
    type Item = Sse;

    fn on_item(&mut self, sse: Sse, out: &mut Vec<StreamEvent>) -> Result<bool> {
        if sse.data.trim().is_empty() {
            return Ok(true);
        }
        let event: Value = super::parse_json_output(&sse.data)?;
        if let Some(u) = response_usage(event.get("usageMetadata")) {
            self.usage = Some(u);
        }
        let Some(parts) = event.pointer("/candidates/0/content/parts").and_then(Value::as_array).filter(|p| !p.is_empty())
        else {
            return Ok(true);
        };
        for (index, part) in parts.iter().enumerate() {
            if let Some(text) = part.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                if part.get("thought").and_then(Value::as_bool) == Some(true) {
                    if !self.thinking.iter().any(|(i, _)| *i == index) {
                        self.thinking.push((index, String::new()));
                    }
                    if self.spans.is(ChunkType::Thinking) && self.active_thinking != Some(index) {
                        self.spans.close_reset(out);
                    }
                    self.active_thinking = Some(index);
                    if let Some((_, block)) = self.thinking.iter_mut().find(|(i, _)| *i == index) {
                        block.push_str(text);
                    }
                    self.spans.transition(ChunkType::Thinking, None, out);
                    out.push(StreamEvent::thinking(text));
                } else {
                    if self.spans.is(ChunkType::Thinking) {
                        self.active_thinking = None;
                    }
                    self.content.push(ContentPart::text(text));
                    self.spans.transition(ChunkType::Content, None, out);
                    out.push(StreamEvent::Content { chunk: text.to_owned() });
                }
            }
            for image in image_part(part) {
                if !self.seen_images.contains(&image) {
                    self.seen_images.push(image.clone());
                    self.content.push(image);
                }
            }
            let Some((id, name, arguments, signature)) = function_call(part) else { continue };
            let id = match id.filter(|i| !i.is_empty()) {
                Some(i) => i,
                None => {
                    if let Some((_, g)) = self.generated_ids.iter().find(|(i, _)| *i == index) {
                        g.clone()
                    } else {
                        let g = tool_call_id(None);
                        self.generated_ids.push((index, g.clone()));
                        g
                    }
                }
            };
            let existing = self.tools.iter().position(|t| t.id == id);
            let signature = signature.or_else(|| existing.and_then(|i| self.tools[i].thought_signature.clone()));
            let mut call = ToolCall::new(id.clone(), name.clone(), Some(arguments.clone()));
            call.thought_signature = signature;
            match existing {
                Some(i) => self.tools[i] = call,
                None => self.tools.push(call),
            }
            let last = self.last_emitted.iter().position(|(i, _)| *i == id);
            if last.is_none_or(|p| self.last_emitted[p].1 != arguments) {
                match last {
                    Some(p) => self.last_emitted[p].1.clone_from(&arguments),
                    None => self.last_emitted.push((id.clone(), arguments.clone())),
                }
                if self.spans.is(ChunkType::Thinking) {
                    self.active_thinking = None;
                }
                self.spans.transition(ChunkType::Tool, Some(&name), out);
                out.push(StreamEvent::Tool { id, tool: Some(name), chunk: arguments });
            }
        }
        Ok(true)
    }

    fn finish(&mut self, out: &mut Vec<StreamEvent>) -> Result<()> {
        let thinking = collapse_thinking(self.thinking.iter().filter(|(_, t)| !t.is_empty()).map(|(_, t)| t.clone()).collect());
        let content = (!self.content.is_empty()).then(|| self.content.clone());
        let tools = self.tools.clone();
        finish_spans(&self.spans, &tools, out);
        let final_content = final_content(content.as_ref(), &tools, self.call.req.response_format.as_ref())?;
        let assistant = AssistantMessage { id: None, content, thinking, tool_calls: tools.clone() };
        let mut messages = std::mem::take(&mut self.call.messages);
        messages.push(Message::Assistant(assistant.clone()));
        out.push(StreamEvent::Completion(Box::new(Response {
            content: final_content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls: tools,
            usage: self.usage.take(),
            duration_seconds: Some(self.call.duration()),
            finish_reason: None,
        })));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Vertex AI credentials (google-auth `default()` subset).

fn adc_document(credentials: &VertexCredentials) -> Option<Value> {
    match credentials {
        VertexCredentials::Json(doc) => serde_json::from_str(doc).ok(),
        VertexCredentials::AccessToken(_) => None,
        VertexCredentials::Default => {
            let path = env_nonempty("GOOGLE_APPLICATION_CREDENTIALS").map(std::path::PathBuf::from).or_else(|| {
                let config = env_nonempty("CLOUDSDK_CONFIG").map(std::path::PathBuf::from).or_else(|| {
                    env_nonempty("APPDATA")
                        .map(|a| std::path::PathBuf::from(a).join("gcloud"))
                        .or_else(|| env_nonempty("HOME").map(|h| std::path::PathBuf::from(h).join(".config/gcloud")))
                })?;
                let p = config.join("application_default_credentials.json");
                p.exists().then_some(p)
            })?;
            std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok())
        }
    }
}

/// The project `google.auth.default()` reports (environment or file; the
/// metadata server is consulted lazily and not for the project).
fn default_project(credentials: &VertexCredentials) -> Option<String> {
    env_nonempty("GOOGLE_CLOUD_PROJECT").or_else(|| env_nonempty("GCLOUD_PROJECT")).or_else(|| {
        let doc = adc_document(credentials)?;
        doc.get("project_id").or_else(|| doc.get("quota_project_id")).and_then(Value::as_str).map(str::to_owned)
    })
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                percent_encoding::utf8_percent_encode(k, percent_encoding::NON_ALPHANUMERIC),
                percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn auth_error(message: impl Into<String>) -> LlmError {
    LlmError::new(ErrorKind::Authentication, 401, message).with_provider("vertex")
}

/// A JWT signed with a PEM RSA key (PKCS#8, as Google issues them, or PKCS#1).
fn sign_rs256(key_id: Option<&str>, claims: &Value, pem: &str) -> Result<String> {
    use rustls_pki_types::PrivateKeyDer;
    use rustls_pki_types::pem::PemObject as _;

    let key = match PrivateKeyDer::from_pem_slice(pem.as_bytes()) {
        Ok(PrivateKeyDer::Pkcs8(der)) => ring::rsa::KeyPair::from_pkcs8(der.secret_pkcs8_der()).ok(),
        Ok(PrivateKeyDer::Pkcs1(der)) => ring::rsa::KeyPair::from_der(der.secret_pkcs1_der()).ok(),
        _ => None,
    }
    .ok_or_else(|| LlmError::configuration("Invalid service account private key.").with_provider("vertex"))?;
    let mut header = json!({"typ": "JWT", "alg": "RS256"});
    if let Some(id) = key_id {
        header["kid"] = json!(id);
    }
    let mut token = format!("{}.{}", URL_SAFE_NO_PAD.encode(header.to_string()), URL_SAFE_NO_PAD.encode(claims.to_string()));
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(&ring::signature::RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), token.as_bytes(), &mut signature)
        .map_err(|_| LlmError::configuration("Could not sign the service account token."))?;
    token.push('.');
    URL_SAFE_NO_PAD.encode_string(signature, &mut token);
    Ok(token)
}

async fn fetch_token(inner: &Inner, request: HttpRequest) -> Result<(String, i64)> {
    let response = send_with_retries(inner.transport.as_ref(), request, RetryPolicy::None).await?;
    let status = response.status;
    let body = read_json(response).await.unwrap_or(Value::Null);
    if status >= 400 {
        let detail = payload_error_message(&body).unwrap_or_else(|| format!("HTTP {status}"));
        return Err(auth_error(format!("Could not refresh Google credentials: {detail}")));
    }
    let token = body
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| auth_error("No access token in response."))?
        .to_owned();
    Ok((token, body.get("expires_in").and_then(Value::as_i64).unwrap_or(3600)))
}

async fn access_token(
    inner: &Inner,
    credentials: &VertexCredentials,
    cache: &Mutex<Option<(String, Option<String>, Instant)>>,
) -> Result<(String, Option<String>)> {
    if let VertexCredentials::AccessToken(t) = credentials {
        return Ok((t.clone(), None));
    }
    if let Ok(guard) = cache.lock()
        && let Some((token, quota, expiry)) = guard.as_ref()
        && Instant::now() < *expiry
    {
        return Ok((token.clone(), quota.clone()));
    }
    let doc = adc_document(credentials);
    let quota = doc.as_ref().and_then(|d| d.get("quota_project_id")).and_then(Value::as_str).map(str::to_owned);
    let (token, expires_in) = match doc.as_ref().and_then(|d| d.get("type")).and_then(Value::as_str) {
        Some("service_account") => {
            let doc = doc.as_ref().unwrap_or(&Value::Null);
            let email = doc.get("client_email").and_then(Value::as_str).unwrap_or_default();
            let key = doc.get("private_key").and_then(Value::as_str).unwrap_or_default();
            let token_uri = doc.get("token_uri").and_then(Value::as_str).unwrap_or(DEFAULT_TOKEN_URI);
            let now = chrono::Utc::now().timestamp();
            let claims = json!({"iss": email, "scope": CLOUD_PLATFORM_SCOPE, "aud": token_uri, "iat": now, "exp": now + 3600});
            let assertion = sign_rs256(doc.get("private_key_id").and_then(Value::as_str), &claims, key)?;
            let body = form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &assertion)]);
            let request = HttpRequest::new("POST", token_uri.to_owned())
                .header("content-type", "application/x-www-form-urlencoded")
                .body(body.into_bytes())
                .timeout(Duration::from_mins(2));
            fetch_token(inner, request).await?
        }
        Some("authorized_user") => {
            let doc = doc.as_ref().unwrap_or(&Value::Null);
            let field = |k: &str| doc.get(k).and_then(Value::as_str).unwrap_or_default().to_owned();
            let token_uri = doc.get("token_uri").and_then(Value::as_str).unwrap_or(DEFAULT_TOKEN_URI).to_owned();
            let body = form(&[
                ("grant_type", "refresh_token"),
                ("client_id", &field("client_id")),
                ("client_secret", &field("client_secret")),
                ("refresh_token", &field("refresh_token")),
            ]);
            let request = HttpRequest::new("POST", token_uri)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(body.into_bytes())
                .timeout(Duration::from_mins(2));
            fetch_token(inner, request).await?
        }
        Some(other) => {
            return Err(LlmError::configuration(format!("The credentials type {other} is not supported.")).with_provider("vertex"));
        }
        None if matches!(credentials, VertexCredentials::Default) => {
            let host = env_nonempty("GCE_METADATA_HOST").map_or_else(|| METADATA_HOST.to_owned(), |h| format!("http://{h}"));
            let url = format!(
                "{host}/computeMetadata/v1/instance/service-accounts/default/token?scopes={}",
                percent_encoding::utf8_percent_encode(CLOUD_PLATFORM_SCOPE, percent_encoding::NON_ALPHANUMERIC)
            );
            let request = HttpRequest::new("GET", url).header("metadata-flavor", "Google").timeout(Duration::from_secs(3));
            fetch_token(inner, request).await.map_err(|_| {
                auth_error(
                    "Your default credentials were not found. To set up Application Default Credentials, see https://cloud.google.com/docs/authentication/external/set-up-adc for more information.",
                )
            })?
        }
        None => return Err(LlmError::configuration("Invalid Vertex AI credentials JSON.").with_provider("vertex")),
    };
    let lifetime = u64::try_from((expires_in - 60).max(0)).unwrap_or(0);
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((token.clone(), quota.clone(), Instant::now() + Duration::from_secs(lifetime)));
    }
    Ok((token, quota))
}

#[cfg(test)]
mod tests {
    #[test]
    fn data_uris() {
        assert_eq!(super::decode_data_uri("abcd\u{e9}", None).expect("no data URI"), None);
        assert_eq!(super::decode_data_uri("DATA:image/png;base64,AA==", None).expect("image"), Some((vec![0], "image/png".to_owned())));
    }

    use super::*;

    /// Signed by Python's `cryptography` (`tools/auth/gen_jwt.py`); RS256 is deterministic.
    #[test]
    fn service_account_assertion() {
        let fx: Value = serde_json::from_str(include_str!("../../tests/jwt_data/rs256.json")).expect("fixture");
        for (format, label) in [("pkcs8", "PRIVATE KEY"), ("pkcs1", "RSA PRIVATE KEY")] {
            let body = fx[format].as_str().expect("key");
            let pem = format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n");
            let token = sign_rs256(fx["key_id"].as_str(), &fx["claims"], &pem).expect("sign");
            assert_eq!(token, fx["token"], "{format}");
        }
        let error = sign_rs256(None, &json!({}), "not a key").expect_err("no key");
        assert!(error.to_string().contains("Invalid service account private key."), "{error}");
    }
}
