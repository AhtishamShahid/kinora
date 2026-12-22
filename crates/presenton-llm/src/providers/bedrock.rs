//! Amazon Bedrock Converse API (port of `llmai/bedrock` plus the parts of
//! botocore it relies on: rest-json serialisation, SigV4 / bearer auth,
//! legacy retries, error parsing and the `vnd.amazon.eventstream` framing).

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Buf, BytesMut};
use futures::StreamExt;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{Machine, drive};
use crate::client::{Call, EventStream, Inner, error_stream};
use crate::error::{Cause, ErrorKind, LlmError, Result};
use crate::generation::{Effort, ReasoningEffort};
use crate::http::{HttpRequest, HttpResponse, RetryPolicy, send_with_retries};
use crate::schema::{self, ProcessOptions};
use crate::types::{
    AssistantMessage, ChunkType, ContentPart, Message, Output, ReasoningItem, Redacted, ResolvedTools, Response,
    ResponseFormat, Spans, StreamEvent, ToolCall, Usage, collapse_thinking, finish_spans, parse_tool_arguments,
    resolve_tools, rf_name, rf_schema, tool_call_id,
};

const STRUCTURED_FIELDS: &[&str] =
    &["$defs", "$ref", "additionalProperties", "description", "enum", "items", "properties", "required", "type"];

const AUTH_CODES: &[&str] = &[
    "AccessDenied",
    "AccessDeniedException",
    "ExpiredToken",
    "ExpiredTokenException",
    "IncompleteSignature",
    "InvalidClientTokenId",
    "MissingAuthenticationToken",
    "NotAuthorized",
    "NotAuthorizedException",
    "SignatureDoesNotMatch",
    "UnauthorizedOperation",
    "UnrecognizedClientException",
];
const RATE_CODES: &[&str] = &[
    "ProvisionedThroughputExceededException",
    "RequestLimitExceeded",
    "ThrottledException",
    "Throttling",
    "ThrottlingException",
    "TooManyRequestsException",
];

/// How requests are authorised.
#[derive(Debug, Clone)]
pub(crate) enum Auth {
    /// A Bedrock API key sent as a bearer token.
    ApiKey(String),
    /// Static IAM credentials (SigV4).
    SigV4 { key_id: String, secret: String, token: Option<String> },
    /// A named profile from the shared AWS config/credentials files.
    Profile(String),
}

pub(crate) struct BedrockClient {
    region: String,
    auth: Auth,
}

#[derive(Debug, Clone, PartialEq)]
struct Credentials {
    key_id: String,
    secret: String,
    token: Option<String>,
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

/// Minimal INI reader for `~/.aws/credentials` / `~/.aws/config`.
fn ini_section(text: &str, section: &str) -> Option<Map<String, Value>> {
    let mut current: Option<String> = None;
    let mut found: Option<Map<String, Value>> = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            current = Some(name.trim().to_owned());
            if current.as_deref() == Some(section) {
                found.get_or_insert_with(Map::new);
            }
            continue;
        }
        if current.as_deref() == Some(section)
            && let Some((k, v)) = line.split_once('=')
            && let Some(m) = found.as_mut()
        {
            m.insert(k.trim().to_owned(), Value::String(v.trim().to_owned()));
        }
    }
    found
}

fn aws_file(env: &str, name: &str) -> Option<String> {
    let path = env_nonempty(env).map(std::path::PathBuf::from).or_else(|| {
        env_nonempty("HOME").map(|h| std::path::PathBuf::from(h).join(".aws").join(name))
    })?;
    std::fs::read_to_string(path).ok()
}

/// Static credentials of a named profile.
fn profile_credentials(profile: &str) -> Result<Credentials> {
    let creds = aws_file("AWS_SHARED_CREDENTIALS_FILE", "credentials").and_then(|t| ini_section(&t, profile));
    let config_section = if profile == "default" { "default".to_owned() } else { format!("profile {profile}") };
    let config = aws_file("AWS_CONFIG_FILE", "config").and_then(|t| ini_section(&t, &config_section));
    if creds.is_none() && config.is_none() {
        return Err(LlmError::llm(500, format!("The config profile ({profile}) could not be found")));
    }
    let get = |k: &str| -> Option<String> {
        creds
            .as_ref()
            .and_then(|m| m.get(k))
            .or_else(|| config.as_ref().and_then(|m| m.get(k)))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    match (get("aws_access_key_id"), get("aws_secret_access_key")) {
        (Some(key_id), Some(secret)) => Ok(Credentials { key_id, secret, token: get("aws_session_token") }),
        _ => Err(LlmError::new(ErrorKind::Authentication, 401, "Unable to locate credentials")),
    }
}

/// SigV4 percent-encoding (RFC 3986 unreserved characters kept).
fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') || (keep_slash && b == b'/') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).unwrap_or_else(|_| unreachable!("HMAC accepts any key"));
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// botocore `SigV4Auth.add_auth` for a JSON POST (signed headers:
/// content-type, host, x-amz-date[, x-amz-security-token]).
fn sigv4_headers(
    creds: &Credentials,
    region: &str,
    host: &str,
    path: &str,
    body: &[u8],
    amz_date: &str,
) -> Vec<(String, String)> {
    let date = &amz_date[..8];
    let mut signed: Vec<(&str, String)> =
        vec![("content-type", "application/json".to_owned()), ("host", host.to_owned()), ("x-amz-date", amz_date.to_owned())];
    if let Some(t) = &creds.token {
        signed.push(("x-amz-security-token", t.clone()));
    }
    let signed_names = signed.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(";");
    let canonical_headers = signed.iter().fold(String::new(), |mut acc, (k, v)| {
        let _ = writeln!(acc, "{k}:{}", v.trim());
        acc
    });
    // Non-S3 services encode the (already encoded) path once more.
    let canonical_uri = uri_encode(path, true);
    let canonical = format!(
        "POST\n{canonical_uri}\n\n{canonical_headers}\n{signed_names}\n{}",
        hex(&Sha256::digest(body))
    );
    let scope = format!("{date}/{region}/bedrock/aws4_request");
    let to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", hex(&Sha256::digest(canonical.as_bytes())));
    let k_date = hmac(format!("AWS4{}", creds.secret).as_bytes(), date.as_bytes());
    let k_region = hmac(&k_date, region.as_bytes());
    let k_service = hmac(&k_region, b"bedrock");
    let k_signing = hmac(&k_service, b"aws4_request");
    let signature = hex(&hmac(&k_signing, to_sign.as_bytes()));
    let mut headers = vec![("x-amz-date".to_owned(), amz_date.to_owned())];
    if let Some(t) = &creds.token {
        headers.push(("x-amz-security-token".to_owned(), t.clone()));
    }
    headers.push((
        "authorization".to_owned(),
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_names}, Signature={signature}",
            creds.key_id
        ),
    ));
    headers
}

/// botocore rest-json error parsing + llmai `normalize_llm_error`.
fn client_error(status: u16, errortype: Option<&str>, body: &[u8], operation: &str) -> LlmError {
    let parsed: Map<String, Value> = if body.is_empty() {
        Map::new()
    } else if let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(body) {
        m
    } else {
        let mut m = Map::new();
        m.insert("message".to_owned(), Value::String(String::from_utf8_lossy(body).into_owned()));
        m
    };
    let str_of = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_owned);
    let message = str_of(parsed.get("message")).or_else(|| str_of(parsed.get("Message"))).unwrap_or_default();
    let mut code = str_of(parsed.get("__type")).unwrap_or_else(|| status.to_string());
    if let Some(h) = errortype {
        h.clone_into(&mut code);
    } else if let Some(c) = str_of(parsed.get("code")).or_else(|| str_of(parsed.get("Code"))) {
        code = c;
    }
    let code = code.split(':').next().unwrap_or_default().rsplit('#').next().unwrap_or_default().to_owned();
    let text = format!("An error occurred ({code}) when calling the {operation} operation: {message}");
    let message = if message.is_empty() { text.clone() } else { message };
    let error = if AUTH_CODES.contains(&code.as_str()) {
        LlmError::new(ErrorKind::Authentication, status, message)
    } else if RATE_CODES.contains(&code.as_str()) {
        LlmError::new(ErrorKind::RateLimit, 429, message)
    } else {
        LlmError::llm(status, message)
    };
    error.with_cause(Cause::Status).with_detection(text)
}

impl BedrockClient {
    pub fn new(region: String, auth: Auth) -> Self {
        Self { region, auth }
    }

    fn host(&self) -> String {
        let suffix = if self.region.starts_with("cn-") { "amazonaws.com.cn" } else { "amazonaws.com" };
        format!("bedrock-runtime.{}.{suffix}", self.region)
    }

    fn credentials(&self) -> Result<Option<Credentials>> {
        match &self.auth {
            Auth::ApiKey(_) => Ok(None),
            Auth::SigV4 { key_id, secret, token } => {
                Ok(Some(Credentials { key_id: key_id.clone(), secret: secret.clone(), token: token.clone() }))
            }
            Auth::Profile(p) => profile_credentials(p).map(Some),
        }
    }

    fn request(&self, operation: &str, model: &str, body: &Value) -> Result<HttpRequest> {
        let path = format!("/model/{}/{operation}", uri_encode(model, false));
        let host = self.host();
        let bytes = crate::pyjson::dumps(body).into_bytes();
        let mut request = HttpRequest::new("POST", format!("https://{host}{path}")).header("content-type", "application/json");
        match &self.auth {
            Auth::ApiKey(k) => request = request.header("authorization", format!("Bearer {k}")),
            _ => {
                if let Some(creds) = self.credentials()? {
                    let amz_date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
                    for (k, v) in sigv4_headers(&creds, &self.region, &host, &path, &bytes, &amz_date) {
                        request = request.header(&k, v);
                    }
                }
            }
        }
        Ok(request.body(bytes).timeout(Duration::from_secs(600)))
    }

    async fn send(&self, inner: &Inner, operation: &str, model: &str, body: &Value) -> Result<HttpResponse> {
        let request = self.request(if operation == "Converse" { "converse" } else { "converse-stream" }, model, body)?;
        let response = send_with_retries(inner.transport.as_ref(), request, RetryPolicy::Boto).await?;
        if response.status >= 300 {
            let status = response.status;
            let errortype = response.header("x-amzn-errortype").map(str::to_owned);
            let bytes = response.bytes().await.unwrap_or_default();
            return Err(client_error(status, errortype.as_deref(), &bytes, operation));
        }
        Ok(response)
    }

    /// `_converse_kwargs` minus `modelId` (it goes in the URL).
    fn body(call: &Call, native: bool) -> Result<Value> {
        let req = &call.req;
        let mut body = Map::new();
        body.insert("messages".to_owned(), Value::Array(messages(&call.messages)?));
        let system: Vec<Value> = call
            .messages
            .iter()
            .filter_map(|m| match m {
                Message::System { content } => Some(json!({"text": content})),
                _ => None,
            })
            .collect();
        if !system.is_empty() {
            body.insert("system".to_owned(), Value::Array(system));
        }
        let mut inference = Map::new();
        if let Some(t) = req.temperature {
            inference.insert("temperature".to_owned(), json!(t));
        }
        inference.insert("maxTokens".to_owned(), json!(call.max_tokens));
        body.insert("inferenceConfig".to_owned(), Value::Object(inference));
        let rf = req.response_format.as_ref();
        let resolved = resolve_tools(req.tools(), req.tool_choice.as_ref(), false)?;
        if let Some(config) = tool_config(&resolved, if native { None } else { rf }) {
            body.insert("toolConfig".to_owned(), config);
        }
        if native && let Some(schema) = response_schema(rf) {
            body.insert(
                "outputConfig".to_owned(),
                json!({"textFormat": {"type": "json_schema", "structure": {"jsonSchema": {"schema": crate::pyjson::dumps(&schema)}}}}),
            );
        }
        let mut fields = req.extra_body.clone().unwrap_or_default();
        if !fields.contains_key("thinking") {
            fields.insert("thinking".to_owned(), thinking(call.effort.as_ref()).unwrap_or(Value::Null));
        }
        fields.retain(|_, v| !v.is_null());
        if !fields.is_empty() {
            body.insert("additionalModelRequestFields".to_owned(), Value::Object(fields));
        }
        Ok(Value::Object(body))
    }

    /// Send, retrying with a schema tool when native structured output is
    /// rejected.
    async fn open(&self, inner: &Inner, call: &Call, operation: &str) -> Result<(HttpResponse, bool)> {
        let body = Self::body(call, true)?;
        match self.send(inner, operation, &call.req.model, &body).await {
            Ok(r) => Ok((r, true)),
            Err(e) => {
                let lowered = e.message.to_lowercase();
                let retry = response_schema(call.req.response_format.as_ref()).is_some()
                    && e.status_code == 400
                    && lowered.contains("extra inputs are not permitted")
                    && (lowered.contains("output_config.format") || lowered.contains("outputconfig"));
                if !retry {
                    return Err(e);
                }
                let body = Self::body(call, false)?;
                Ok((self.send(inner, operation, &call.req.model, &body).await?, false))
            }
        }
    }

    pub async fn generate(&self, inner: &Inner, call: Call) -> Result<Response> {
        let (response, native) = self.open(inner, &call, "Converse").await?;
        let data = super::openai::read_json(response).await?;
        let message = data.pointer("/output/message").cloned().unwrap_or(Value::Null);
        let mut content = Vec::new();
        let mut thinking_blocks = Vec::new();
        let mut items = Vec::new();
        let mut raw_tools = Vec::new();
        for block in message.get("content").and_then(Value::as_array).into_iter().flatten() {
            if block.is_object() {
                append_block(block, &mut content, &mut thinking_blocks, Some(&mut items), &mut raw_tools);
            }
        }
        let schema_tool = if native { None } else { schema_tool_name(call.req.response_format.as_ref()) };
        let (schema_content, user_tools) = split_schema_tool(raw_tools, schema_tool.as_deref());
        let assistant = AssistantMessage {
            id: None,
            content: (!content.is_empty()).then_some(content),
            thinking: if items.is_empty() { collapse_thinking(thinking_blocks) } else { Some(items) },
            tool_calls: user_tools.clone(),
        };
        let content = final_content(assistant.content.as_ref(), &user_tools, call.req.response_format.as_ref(), schema_content)?;
        let duration = call.duration();
        let mut messages = call.messages;
        messages.push(Message::Assistant(assistant.clone()));
        Ok(Response {
            content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls: user_tools,
            usage: response_usage(data.get("usage")),
            duration_seconds: Some(duration),
            finish_reason: None,
        })
    }

    pub async fn stream(&self, inner: Arc<Inner>, call: Call) -> EventStream {
        match self.open(&inner, &call, "ConverseStream").await {
            Ok((response, native)) => {
                let schema_tool = if native { None } else { schema_tool_name(call.req.response_format.as_ref()) };
                drive(event_stream(response), BedrockMachine::new(call, schema_tool))
            }
            Err(e) => error_stream(e),
        }
    }
}

fn thinking(effort: Option<&ReasoningEffort>) -> Option<Value> {
    let e = effort?;
    if e.effort == Some(Effort::None) || e.tokens == Some(0) {
        return Some(json!({"type": "disabled"}));
    }
    if let Some(t) = e.tokens {
        return Some(json!({"type": "enabled", "budget_tokens": t}));
    }
    let mut m = Map::new();
    m.insert("type".to_owned(), json!("adaptive"));
    if let Some(level) = e.effort {
        m.insert("effort".to_owned(), json!(level.as_str()));
    }
    Some(Value::Object(m))
}

fn bedrock_schema(schema: &Value) -> Value {
    schema::process_schema(
        schema,
        &ProcessOptions {
            flatten_refs: true,
            flatten_allof: true,
            collapse_anyof: true,
            forbid_additional_properties: true,
            supported_schema_fields: Some(STRUCTURED_FIELDS),
            ..Default::default()
        },
    )
}

fn response_schema(rf: Option<&ResponseFormat>) -> Option<Value> {
    rf_schema(rf).map(|s| bedrock_schema(&s))
}

fn schema_tool_name(rf: Option<&ResponseFormat>) -> Option<String> {
    response_schema(rf).map(|_| rf_name(rf))
}

fn tool_spec(name: &str, description: &str, schema: &Value, strict: bool) -> Value {
    let mut spec = Map::new();
    spec.insert("name".to_owned(), json!(name));
    spec.insert("description".to_owned(), json!(description));
    spec.insert("inputSchema".to_owned(), json!({"json": schema}));
    if strict {
        spec.insert("strict".to_owned(), json!(true));
    }
    json!({"toolSpec": spec})
}

/// `_get_bedrock_tool_config`.
fn tool_config(resolved: &ResolvedTools<'_>, rf: Option<&ResponseFormat>) -> Option<Value> {
    let function_tools = resolved.function_tools();
    let mut tools: Vec<Value> =
        function_tools.iter().map(|t| tool_spec(&t.name, &t.description, &bedrock_schema(&t.schema_dict()), t.strict)).collect();
    let schema = response_schema(rf);
    let schema_name = schema.as_ref().map(|_| rf_name(rf));
    if let (Some(s), Some(name)) = (schema.as_ref().filter(|s| s.as_object().is_some_and(|m| !m.is_empty())), &schema_name) {
        tools.push(tool_spec(name, "Provide the final response to the user", &bedrock_schema(s), false));
    }
    if tools.is_empty() {
        return None;
    }
    let mut config = Map::new();
    config.insert("tools".to_owned(), Value::Array(tools));
    if resolved.requires_tool() {
        let choice = if function_tools.len() == 1 { json!({"tool": {"name": function_tools[0].name}}) } else { json!({"any": {}}) };
        config.insert("toolChoice".to_owned(), choice);
    } else if let Some(name) = schema_name {
        let choice = if resolved.is_explicit && !function_tools.is_empty() {
            json!({"any": {}})
        } else {
            json!({"tool": {"name": name}})
        };
        config.insert("toolChoice".to_owned(), choice);
    }
    Some(Value::Object(config))
}

fn image_format(mime: Option<&str>) -> Result<&'static str> {
    let Some(mime) = mime.filter(|m| !m.is_empty()) else {
        return Err(LlmError::llm(400, "mime_type is required for Bedrock image content"));
    };
    let lower = mime.to_lowercase();
    Ok(match lower.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpeg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return Err(LlmError::llm(400, "Bedrock Converse only supports png, jpeg, gif, and webp images")),
    })
}

fn content_blocks(parts: &[ContentPart]) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for p in parts {
        match p {
            ContentPart::Text { text } => out.push(json!({"text": text})),
            ContentPart::Image { url, data, mime_type } => {
                let format = image_format(mime_type.as_deref())?;
                let source = match url {
                    Some(u) if u.starts_with("s3://") => json!({"s3Location": {"uri": u}}),
                    Some(_) => {
                        return Err(LlmError::llm(400, "Bedrock Converse only supports image bytes or s3:// image URIs"));
                    }
                    None => json!({"bytes": crate::types::b64encode(data.as_deref().unwrap_or_default())}),
                };
                out.push(json!({"image": {"format": format, "source": source}}));
            }
        }
    }
    Ok(out)
}

/// `_messages_to_bedrock_messages`.
fn messages(messages: &[Message]) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut pending: Vec<Value> = Vec::new();
    for m in messages {
        if let Message::Tool { id, content } = m {
            let blocks: Vec<Value> = content
                .as_deref()
                .unwrap_or_default()
                .iter()
                .filter_map(ContentPart::as_text)
                .map(|t| json!({"text": t}))
                .collect();
            pending.push(json!({"toolResult": {"toolUseId": id, "content": blocks, "status": "success"}}));
            continue;
        }
        if !pending.is_empty() {
            out.push(json!({"role": "user", "content": std::mem::take(&mut pending)}));
        }
        match m {
            Message::User { content } => out.push(json!({"role": "user", "content": content_blocks(&content.parts())?})),
            Message::Assistant(a) => out.push(assistant_message(a)?),
            Message::System { .. } | Message::Tool { .. } => {}
        }
    }
    if !pending.is_empty() {
        out.push(json!({"role": "user", "content": pending}));
    }
    Ok(out)
}

fn assistant_message(a: &AssistantMessage) -> Result<Value> {
    if a.content.iter().flatten().any(|p| matches!(p, ContentPart::Image { .. })) {
        return Err(LlmError::llm(
            400,
            "Bedrock Converse does not support assistant image content in conversation history",
        ));
    }
    let mut blocks = Vec::new();
    for item in a.thinking.iter().flatten() {
        if let Some(raw) = item.raw.as_ref().filter(|r| r.get("reasoningContent").is_some()) {
            blocks.push(raw.clone());
            continue;
        }
        let mut reasoning = Map::new();
        if !item.summary.is_empty() {
            let mut text = Map::new();
            text.insert("text".to_owned(), json!(item.summary.join("\n")));
            if let Some(sig) = item.signature.as_ref().filter(|s| !s.is_empty()) {
                text.insert("signature".to_owned(), json!(sig));
            }
            reasoning.insert("reasoningText".to_owned(), Value::Object(text));
        }
        if let Some(r) = &item.redacted_content {
            let v = match r {
                Redacted::Text(t) => json!(t),
                Redacted::Bytes(b) => json!(crate::types::b64encode(b)),
            };
            reasoning.insert("redactedContent".to_owned(), v);
        }
        if !reasoning.is_empty() {
            blocks.push(json!({"reasoningContent": reasoning}));
        }
    }
    blocks.extend(content_blocks(a.content.as_deref().unwrap_or_default())?);
    for t in &a.tool_calls {
        blocks.push(json!({"toolUse": {"toolUseId": t.id, "name": t.name, "input": parse_tool_arguments(t.arguments.as_deref())}}));
    }
    Ok(json!({"role": "assistant", "content": blocks}))
}

fn b64decode(s: &str) -> Vec<u8> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(s).unwrap_or_default()
}

/// `_append_generated_content_block`.
fn append_block(
    block: &Value,
    content: &mut Vec<ContentPart>,
    thinking_blocks: &mut Vec<String>,
    items: Option<&mut Vec<ReasoningItem>>,
    tools: &mut Vec<ToolCall>,
) {
    if let Some(text) = block.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
        content.push(ContentPart::text(text));
    }
    if let Some(image) = block.get("image").filter(|i| i.as_object().is_some_and(|m| !m.is_empty())) {
        let mime = image.get("format").and_then(Value::as_str).filter(|f| !f.is_empty()).map(|f| format!("image/{f}"));
        if let Some(source) = image.get("source").and_then(Value::as_object) {
            if let Some(bytes) = source.get("bytes").filter(|b| !b.is_null()) {
                let data = bytes.as_str().map(b64decode).unwrap_or_default();
                content.push(ContentPart::Image { url: None, data: Some(data), mime_type: mime });
            } else if let Some(uri) = source.get("s3Location").and_then(|s| s.get("uri")).and_then(Value::as_str).filter(|u| !u.is_empty())
            {
                content.push(ContentPart::Image { url: Some(uri.to_owned()), data: None, mime_type: mime });
            }
        }
    }
    if let Some(reasoning) = block.get("reasoningContent").and_then(Value::as_object) {
        let text_obj = reasoning.get("reasoningText").and_then(Value::as_object);
        let value = text_obj.and_then(|t| t.get("text")).and_then(Value::as_str).filter(|t| !t.is_empty());
        if let Some(v) = value {
            thinking_blocks.push(v.to_owned());
        }
        let redacted = reasoning.get("redactedContent").filter(|r| !r.is_null());
        if let Some(items) = items
            && (value.is_some() || redacted.is_some())
        {
            items.push(ReasoningItem {
                summary: value.map(|v| vec![v.to_owned()]).unwrap_or_default(),
                signature: text_obj.and_then(|t| t.get("signature")).and_then(Value::as_str).map(str::to_owned),
                redacted_content: redacted.map(|r| match r {
                    Value::String(s) => Redacted::Bytes(b64decode(s)),
                    other => Redacted::Text(other.to_string()),
                }),
                provider: Some("bedrock".to_owned()),
                raw: Some(block.clone()),
                ..ReasoningItem::default()
            });
        }
    }
    if let Some(citations) = block.get("citationsContent").and_then(|c| c.get("content")).and_then(Value::as_array) {
        for generated in citations {
            if let Some(t) = generated.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                content.push(ContentPart::text(t));
            }
        }
    }
    if let Some(tool_use) = block.get("toolUse").and_then(Value::as_object)
        && let Some(name) = tool_use.get("name").and_then(Value::as_str).filter(|n| !n.is_empty())
    {
        let arguments = match tool_use.get("input") {
            Some(Value::String(s)) => s.clone(),
            Some(v) if !v.is_null() && v.as_object().is_none_or(|m| !m.is_empty()) => crate::pyjson::dumps(v),
            _ => "{}".to_owned(),
        };
        tools.push(ToolCall::new(tool_call_id(tool_use.get("toolUseId").and_then(Value::as_str)), name, Some(arguments)));
    }
}

fn split_schema_tool(calls: Vec<ToolCall>, schema_tool: Option<&str>) -> (Option<Value>, Vec<ToolCall>) {
    let mut schema_content = None;
    let mut user = Vec::new();
    for c in calls {
        if schema_tool == Some(c.name.as_str()) {
            schema_content = Some(parse_tool_arguments(c.arguments.as_deref()));
        } else {
            user.push(c);
        }
    }
    (schema_content, user)
}

fn final_content(
    content: Option<&Vec<ContentPart>>,
    tools: &[ToolCall],
    rf: Option<&ResponseFormat>,
    schema_content: Option<Value>,
) -> Result<Option<Output>> {
    if let Some(v) = schema_content {
        return Ok(Some(Output::Json(v)));
    }
    let text = content.map(|c| crate::types::join_text(c)).unwrap_or_default();
    if !text.is_empty() && matches!(rf, Some(ResponseFormat::JsonSchema { .. } | ResponseFormat::JsonObject)) {
        return super::parse_json_output(&text).map(|v| Some(Output::Json(v)));
    }
    if content.is_none() && tools.is_empty() {
        return Ok(None);
    }
    Ok(content.cloned().map(Output::Parts))
}

fn response_usage(usage: Option<&Value>) -> Option<Usage> {
    let raw = usage?.as_object().filter(|m| !m.is_empty())?;
    let mut details = raw.clone();
    for k in ["inputTokens", "outputTokens", "totalTokens"] {
        details.shift_remove(k);
    }
    Some(Usage {
        input_tokens: raw.get("inputTokens").and_then(Value::as_i64),
        output_tokens: raw.get("outputTokens").and_then(Value::as_i64),
        total_tokens: raw.get("totalTokens").and_then(Value::as_i64),
        details,
        reasoning: None,
    })
}

// ---------------------------------------------------------------------------
// application/vnd.amazon.eventstream

/// A decoded event-stream message.
#[derive(Debug, Clone)]
pub(crate) struct EsMessage {
    headers: Vec<(String, String)>,
    payload: Vec<u8>,
}

impl EsMessage {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(data);
    c.sum()
}

fn checksum_error() -> LlmError {
    LlmError::llm(500, "Checksum mismatch in the event stream.").with_cause(Cause::Decode)
}

/// Parse one complete message frame.
fn parse_message(frame: &[u8]) -> Result<EsMessage> {
    let be32 = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let total = frame.len();
    let headers_len = be32(&frame[4..8]) as usize;
    if crc32(&frame[..8]) != be32(&frame[8..12]) || crc32(&frame[..total - 4]) != be32(&frame[total - 4..]) {
        return Err(checksum_error());
    }
    if 12 + headers_len + 4 > total {
        return Err(checksum_error());
    }
    let mut headers = Vec::new();
    let mut h = &frame[12..12 + headers_len];
    while !h.is_empty() {
        let name_len = h[0] as usize;
        let name = String::from_utf8_lossy(h.get(1..1 + name_len).unwrap_or_default()).into_owned();
        h = h.get(1 + name_len..).unwrap_or_default();
        let Some((&ty, rest)) = h.split_first() else { break };
        h = rest;
        let fixed = |n: usize, h: &mut &[u8]| -> String {
            let v = h.get(..n).map(<[u8]>::to_vec).unwrap_or_default();
            *h = h.get(n..).unwrap_or_default();
            hex(&v)
        };
        let value = match ty {
            0 => "true".to_owned(),
            1 => "false".to_owned(),
            2 => fixed(1, &mut h),
            3 => fixed(2, &mut h),
            4 => fixed(4, &mut h),
            5 | 8 => fixed(8, &mut h),
            9 => fixed(16, &mut h),
            6 | 7 => {
                let len = h.get(..2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize);
                let v = h.get(2..2 + len).unwrap_or_default();
                let s = String::from_utf8_lossy(v).into_owned();
                h = h.get(2 + len..).unwrap_or_default();
                s
            }
            _ => break,
        };
        headers.push((name, value));
    }
    Ok(EsMessage { headers, payload: frame[12 + headers_len..total - 4].to_vec() })
}

/// Split the body into event-stream messages.
fn event_stream(response: HttpResponse) -> impl futures::Stream<Item = Result<EsMessage>> + Send {
    let state = (response.body, BytesMut::new(), false);
    futures::stream::unfold(state, |(mut body, mut buf, done)| async move {
        if done {
            return None;
        }
        loop {
            if buf.len() >= 12 {
                let total = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
                if total < 16 {
                    return Some((Err(checksum_error()), (body, buf, true)));
                }
                if buf.len() >= total {
                    let frame = buf.split_to(total);
                    return Some((parse_message(&frame), (body, buf, false)));
                }
            }
            match body.next().await {
                Some(Ok(chunk)) => buf.extend_from_slice(chunk.chunk()),
                Some(Err(e)) => return Some((Err(e), (body, buf, true))),
                None => return None,
            }
        }
    })
}

struct BedrockMachine {
    call: Call,
    schema_tool: Option<String>,
    spans: Spans,
    active_thinking: Option<i64>,
    usage: Option<Usage>,
    blocks: std::collections::BTreeMap<i64, Value>,
    thinking: Vec<(i64, String)>,
}

impl BedrockMachine {
    fn new(call: Call, schema_tool: Option<String>) -> Self {
        Self {
            call,
            schema_tool,
            spans: Spans::default(),
            active_thinking: None,
            usage: None,
            blocks: std::collections::BTreeMap::new(),
            thinking: Vec::new(),
        }
    }

    fn on_event(&mut self, name: &str, payload: &Value, out: &mut Vec<StreamEvent>) -> Result<()> {
        let statuses = [
            ("validationException", 400),
            ("throttlingException", 429),
            ("internalServerException", 500),
            ("modelStreamErrorException", 500),
            ("serviceUnavailableException", 503),
        ];
        if let Some((key, status)) = statuses.iter().find(|(k, _)| *k == name)
            && payload.is_object()
        {
            let message = payload.get("message").and_then(Value::as_str).filter(|m| !m.is_empty()).unwrap_or(key);
            return Err(LlmError::llm(*status, message));
        }
        match name {
            "metadata" => {
                if let Some(u) = response_usage(payload.get("usage")) {
                    self.usage = Some(u);
                }
            }
            "contentBlockStart" => {
                let Some(index) = payload.get("contentBlockIndex").and_then(Value::as_i64) else { return Ok(()) };
                let start = payload.get("start").cloned().unwrap_or(json!({}));
                if let Some(tool) = start.get("toolUse").filter(|t| t.is_object()) {
                    self.blocks.insert(
                        index,
                        json!({"toolUse": {
                            "toolUseId": tool_call_id(tool.get("toolUseId").and_then(Value::as_str)),
                            "name": tool.get("name").cloned().unwrap_or(Value::Null),
                            "input": "",
                        }}),
                    );
                } else if let Some(image) = start.get("image").filter(|i| i.is_object()) {
                    self.blocks.insert(
                        index,
                        json!({"image": {"format": image.get("format").cloned().unwrap_or(Value::Null), "source": {}}}),
                    );
                }
            }
            "contentBlockStop" => {
                let index = payload.get("contentBlockIndex").and_then(Value::as_i64);
                if index.is_some() && self.spans.is(ChunkType::Thinking) && self.active_thinking == index {
                    self.spans.close_reset(out);
                    self.active_thinking = None;
                }
            }
            "contentBlockDelta" => self.on_delta(payload, out),
            _ => {}
        }
        Ok(())
    }

    fn on_delta(&mut self, payload: &Value, out: &mut Vec<StreamEvent>) {
        let Some(index) = payload.get("contentBlockIndex").and_then(Value::as_i64) else { return };
        let Some(delta) = payload.get("delta").filter(|d| d.is_object()) else { return };
        if let Some(text) = delta.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
            let block = self.blocks.entry(index).or_insert_with(|| json!({"text": ""}));
            let prev = block.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
            if let Value::Object(b) = block {
                b.insert("text".to_owned(), json!(format!("{prev}{text}")));
            }
            if self.spans.is(ChunkType::Thinking) {
                self.active_thinking = None;
            }
            self.spans.transition(ChunkType::Content, None, out);
            out.push(StreamEvent::Content { chunk: text.to_owned() });
        }
        if let Some(text) = delta.pointer("/reasoningContent/text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
            if !self.thinking.iter().any(|(i, _)| *i == index) {
                self.thinking.push((index, String::new()));
            }
            if self.spans.is(ChunkType::Thinking) && self.active_thinking != Some(index) {
                self.spans.close_reset(out);
            }
            self.active_thinking = Some(index);
            if let Some((_, t)) = self.thinking.iter_mut().find(|(i, _)| *i == index) {
                t.push_str(text);
            }
            self.spans.transition(ChunkType::Thinking, None, out);
            out.push(StreamEvent::thinking(text));
        }
        if let Some(input) = delta.get("toolUse").and_then(|t| t.get("input")).filter(|i| !i.is_null()) {
            let chunk = match input {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let block = self
                .blocks
                .entry(index)
                .or_insert_with(|| json!({"toolUse": {"toolUseId": tool_call_id(None), "name": null, "input": ""}}));
            if let Value::Object(b) = block {
                let tool = b.entry("toolUse").or_insert_with(|| json!({}));
                let prev = tool.get("input").and_then(Value::as_str).unwrap_or("").to_owned();
                if let Value::Object(t) = tool {
                    t.insert("input".to_owned(), json!(format!("{prev}{chunk}")));
                }
            }
            let tool = block.get("toolUse").cloned().unwrap_or(Value::Null);
            let name = tool.get("name").and_then(Value::as_str).map(str::to_owned);
            if self.spans.is(ChunkType::Thinking) {
                self.active_thinking = None;
            }
            if name == self.schema_tool {
                self.spans.transition(ChunkType::Content, None, out);
                out.push(StreamEvent::Content { chunk });
            } else {
                self.spans.transition(ChunkType::Tool, name.as_deref(), out);
                let id = tool_call_id(tool.get("toolUseId").and_then(Value::as_str));
                out.push(StreamEvent::Tool { id, tool: name, chunk });
            }
        }
        if let Some(image) = delta.get("image").and_then(Value::as_object) {
            let block = self.blocks.entry(index).or_insert_with(|| json!({"image": {"format": null, "source": {}}}));
            if let Value::Object(b) = block {
                let img = b.entry("image").or_insert_with(|| json!({}));
                if let Value::Object(img) = img {
                    let source = img.entry("source").or_insert_with(|| json!({}));
                    if let (Value::Object(src), Some(delta_source)) = (source, image.get("source").and_then(Value::as_object)) {
                        if let Some(b) = delta_source.get("bytes").filter(|b| !b.is_null()) {
                            src.insert("bytes".to_owned(), b.clone());
                        }
                        if let Some(s3) = delta_source.get("s3Location").filter(|s| s.is_object()) {
                            src.insert("s3Location".to_owned(), s3.clone());
                        }
                    }
                }
            }
        }
    }
}

impl Machine for BedrockMachine {
    type Item = EsMessage;

    fn on_item(&mut self, message: EsMessage, out: &mut Vec<StreamEvent>) -> Result<bool> {
        match message.header(":message-type") {
            Some("exception") => {
                let code = message.header(":exception-type").unwrap_or_default().to_owned();
                let body: Value = serde_json::from_slice(&message.payload).unwrap_or(Value::Null);
                let text = body
                    .get("Message")
                    .or_else(|| body.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                return Err(stream_client_error(&code, &text));
            }
            Some("error") => {
                let code = message.header(":error-code").unwrap_or_default().to_owned();
                let text = message.header(":error-message").unwrap_or_default().to_owned();
                return Err(stream_client_error(&code, &text));
            }
            _ => {}
        }
        let name = message.header(":event-type").unwrap_or_default().to_owned();
        let payload: Value = if message.payload.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&message.payload)
                .map_err(|e| LlmError::llm(500, format!("Expecting value: line {} column {}", e.line(), e.column())))?
        };
        self.on_event(&name, &payload, out)?;
        Ok(true)
    }

    fn finish(&mut self, out: &mut Vec<StreamEvent>) -> Result<()> {
        let mut content = Vec::new();
        let mut raw_tools = Vec::new();
        for block in self.blocks.values() {
            append_block(block, &mut content, &mut Vec::new(), None, &mut raw_tools);
        }
        let (schema_content, user_tools) = split_schema_tool(raw_tools, self.schema_tool.as_deref());
        if let Some(v) = &schema_content {
            content.push(ContentPart::text(crate::pyjson::dumps_unicode(v)));
        }
        let thinking = collapse_thinking(self.thinking.iter().filter(|(_, t)| !t.is_empty()).map(|(_, t)| t.clone()).collect());
        let content = (!content.is_empty()).then_some(content);
        finish_spans(&self.spans, &user_tools, out);
        let final_content = final_content(content.as_ref(), &user_tools, self.call.req.response_format.as_ref(), schema_content)?;
        let assistant = AssistantMessage { id: None, content, thinking, tool_calls: user_tools.clone() };
        let mut messages = std::mem::take(&mut self.call.messages);
        messages.push(Message::Assistant(assistant.clone()));
        out.push(StreamEvent::Completion(Box::new(Response {
            content: final_content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls: user_tools,
            usage: self.usage.take(),
            duration_seconds: Some(self.call.duration()),
            finish_reason: None,
        })));
        Ok(())
    }
}

/// An `EventStreamError` (a botocore `ClientError` without response
/// metadata, so status 500 unless the code is an auth/rate code).
fn stream_client_error(code: &str, message: &str) -> LlmError {
    let text = format!("An error occurred ({code}) when calling the ConverseStream operation: {message}");
    let msg = if message.is_empty() { text.clone() } else { message.to_owned() };
    let e = if AUTH_CODES.contains(&code) {
        LlmError::new(ErrorKind::Authentication, 500, msg)
    } else if RATE_CODES.contains(&code) {
        LlmError::new(ErrorKind::RateLimit, 429, msg)
    } else {
        LlmError::llm(500, msg)
    };
    e.with_cause(Cause::Status).with_detection(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The signature botocore produced for the `bedrock_sigv4` fixture.
    #[test]
    fn sigv4_matches_botocore() {
        let creds = Credentials {
            key_id: "AKIDEXAMPLE".into(),
            secret: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            token: None,
        };
        let body = json!({"messages": [{"role": "user", "content": [{"text": "x"}, {"image": {"format": "png", "source": {"bytes": "iVBORw0KGgpmYWtl"}}}]}], "system": [{"text": "Describe images."}], "inferenceConfig": {"temperature": 0.1, "maxTokens": 8192}});
        let bytes = crate::pyjson::dumps(&body).into_bytes();
        let headers = sigv4_headers(
            &creds,
            "eu-west-1",
            "bedrock-runtime.eu-west-1.amazonaws.com",
            "/model/mock-model/converse",
            &bytes,
            "20260102T030405Z",
        );
        let auth = headers.iter().find(|(k, _)| k == "authorization").map(|(_, v)| v.clone()).unwrap_or_default();
        assert!(auth.ends_with("Signature=5b459e6de811f4ccbc6e4ceb5fc0c027618305f99dcdcedb8cc3990b86777309"), "{auth}");
    }

    #[test]
    fn sigv4_session_token_matches_botocore() {
        let creds = Credentials {
            key_id: "AKIDEXAMPLE".into(),
            secret: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            token: Some("TOKEN/with+chars=".into()),
        };
        let body = json!({"messages": [{"role": "user", "content": [{"text": "Make an outline about tea."}]}], "system": [{"text": "You write decks."}], "inferenceConfig": {"maxTokens": 8192}});
        let bytes = crate::pyjson::dumps(&body).into_bytes();
        let headers = sigv4_headers(
            &creds,
            "eu-west-1",
            "bedrock-runtime.eu-west-1.amazonaws.com",
            "/model/mock-model/converse",
            &bytes,
            "20260102T030405Z",
        );
        let auth = headers.iter().find(|(k, _)| k == "authorization").map(|(_, v)| v.clone()).unwrap_or_default();
        assert!(auth.ends_with("Signature=44c599ea0405ea409b3eff51f73b9ae0a7bbaa13cf7f800e23f11d69e1d3d588"), "{auth}");
    }

    #[test]
    fn ini_profiles() {
        let text = "[default]\naws_access_key_id = A\n[profile dev]\nregion=us-east-1\n";
        assert_eq!(ini_section(text, "default").and_then(|m| m.get("aws_access_key_id").cloned()), Some(json!("A")));
        assert!(ini_section(text, "profile dev").is_some());
        assert!(ini_section(text, "nope").is_none());
    }
}
