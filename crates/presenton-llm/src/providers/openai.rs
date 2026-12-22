//! OpenAI and OpenAI-compatible providers (port of `llmai/openai`,
//! `azure`, `openrouter`, `cerebras`, `fireworks`, `togetherai`, `lmstudio`
//! and `litellm`): Chat Completions and the Responses API.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{Map, Value, json};

use super::{Machine, as_i64, drive, dump, dump_map, final_content, join_url, merge_extra, nonempty_str};
use crate::client::{ApiType, Call, EventStream, Inner, error_stream};
use crate::error::{self, Cause, ErrorKind, LlmError, Result, payload_error_message};
use crate::generation::ReasoningEffort;
use crate::http::{HttpRequest, HttpResponse, RetryPolicy, Sse, StatusError, send_with_retries, sse_stream};
use crate::schema::{self, ProcessOptions};
use crate::types::{
    AssistantMessage, ChunkType, ContentPart, LlmTool, Message, ReasoningItem, ResolvedTools, Response,
    ResponseFormat, Spans, StreamEvent, Tool, ToolCall, Usage, content_from_text, finish_spans,
    resolve_tools, rf_name, rf_schema, rf_strict, text_from_provider_content, thinking_text,
};

/// `OPENAI_BASE_URL` / default base URL resolution of the OpenAI SDK.
#[must_use]
pub fn sdk_base_url(explicit: Option<String>) -> String {
    explicit
        .or_else(|| std::env::var("OPENAI_BASE_URL").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "https://api.openai.com/v1".to_owned())
}

/// Which OpenAI-compatible client this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flavor {
    OpenAi,
    Azure,
    OpenRouter,
    Cerebras,
    Fireworks,
    Together,
    LmStudio,
    LiteLlm,
    DeepSeek,
}

const STRICT_STRING_FORMATS: &[&str] = &["date-time", "time", "date", "duration", "email", "hostname", "ipv4", "ipv6", "uuid"];
const STRICT_FIELDS: &[&str] = &[
    "$defs",
    "$ref",
    "additionalProperties",
    "anyOf",
    "description",
    "enum",
    "exclusiveMaximum",
    "exclusiveMinimum",
    "format",
    "items",
    "maxItems",
    "maximum",
    "minItems",
    "minimum",
    "maxLength",
    "minLength",
    "multipleOf",
    "pattern",
    "properties",
    "required",
    "type",
];
const CEREBRAS_FIELDS: &[&str] = &[
    "$defs",
    "$ref",
    "additionalProperties",
    "anyOf",
    "enum",
    "exclusiveMaximum",
    "exclusiveMinimum",
    "items",
    "maximum",
    "minimum",
    "multipleOf",
    "prefixItems",
    "properties",
    "required",
    "type",
];
const FIREWORKS_FIELDS: &[&str] =
    &["$defs", "$ref", "anyOf", "definitions", "description", "enum", "items", "properties", "required", "type"];
const LMSTUDIO_FIELDS: &[&str] = &[
    "$defs",
    "$ref",
    "additionalProperties",
    "anyOf",
    "description",
    "enum",
    "items",
    "maxItems",
    "minItems",
    "properties",
    "required",
    "type",
];

impl Flavor {
    #[must_use]
    pub fn provider_name(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Azure => "azure",
            Self::OpenRouter => "openrouter",
            Self::Cerebras => "cerebras",
            Self::Fireworks => "fireworks",
            Self::Together => "togetherai",
            Self::LmStudio => "lmstudio",
            Self::LiteLlm => "litellm",
            Self::DeepSeek => "deepseek",
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Azure => "Azure OpenAI",
            Self::OpenRouter => "OpenRouter",
            Self::Cerebras => "Cerebras",
            Self::Fireworks => "Fireworks",
            Self::Together => "Together AI",
            Self::LmStudio => "LM Studio",
            Self::LiteLlm => "LiteLLM",
            Self::DeepSeek => "DeepSeek",
        }
    }

    /// `_openai_schema`.
    fn schema(self, schema: &Value, strict: bool) -> Result<Value> {
        match self {
            Self::OpenAi | Self::Azure | Self::OpenRouter | Self::Together => {
                if !strict {
                    return Ok(schema.clone());
                }
                let normalized = schema::normalize_openai_strict(schema).map_err(LlmError::value_error)?;
                Ok(schema::process_schema(
                    &normalized,
                    &ProcessOptions {
                        flatten_allof: true,
                        ensure_additional_properties: true,
                        ensure_required_properties: true,
                        supported_string_types: Some(STRICT_STRING_FORMATS),
                        supported_schema_fields: Some(STRICT_FIELDS),
                        ..Default::default()
                    },
                ))
            }
            Self::Cerebras => {
                if !strict {
                    return Ok(schema.clone());
                }
                Ok(schema::process_schema(
                    schema,
                    &ProcessOptions {
                        flatten_allof: true,
                        ensure_additional_properties: true,
                        supported_schema_fields: Some(CEREBRAS_FIELDS),
                        ..Default::default()
                    },
                ))
            }
            Self::Fireworks => Ok(schema::process_schema(
                schema,
                &ProcessOptions {
                    flatten_refs: true,
                    flatten_allof: true,
                    remove_additional_properties: true,
                    supported_schema_fields: Some(FIREWORKS_FIELDS),
                    ..Default::default()
                },
            )),
            Self::LmStudio => Ok(schema::process_schema(
                schema,
                &ProcessOptions { flatten_allof: true, supported_schema_fields: Some(LMSTUDIO_FIELDS), ..Default::default() },
            )),
            Self::LiteLlm | Self::DeepSeek => Ok(schema.clone()),
        }
    }

    /// `_chat_completion_message_to_thinking_items`.
    pub(crate) fn message_thinking(self, message: &Map<String, Value>) -> Vec<ReasoningItem> {
        match self {
            Self::Fireworks | Self::LmStudio => {
                nonempty_str(message.get("reasoning_content")).map(|r| vec![ReasoningItem::summary(r)]).unwrap_or_default()
            }
            Self::Together => nonempty_str(message.get("reasoning"))
                .or_else(|| nonempty_str(message.get("reasoning_content")))
                .map(|r| vec![ReasoningItem::summary(r)])
                .unwrap_or_default(),
            _ => {
                let mut items = Vec::new();
                if let Some(Value::Array(details)) = message.get("reasoning_details") {
                    for detail in details {
                        let raw = match dump(detail) {
                            Value::Object(m) => m,
                            _ => Map::new(),
                        };
                        let text = nonempty_str(raw.get("text")).or_else(|| nonempty_str(raw.get("reasoning")));
                        let summaries = match raw.get("summary") {
                            Some(Value::String(s)) => vec![s.clone()],
                            Some(Value::Array(v)) => v.iter().map(py_str).collect(),
                            _ => text.map(|t| vec![t.to_owned()]).unwrap_or_default(),
                        };
                        items.push(ReasoningItem {
                            id: raw.get("id").and_then(Value::as_str).map(str::to_owned),
                            summary: summaries,
                            encrypted_content: raw.get("encrypted_content").and_then(Value::as_str).map(str::to_owned),
                            provider: Some(self.provider_name().to_owned()),
                            raw: Some(Value::Object(raw)),
                            ..ReasoningItem::default()
                        });
                    }
                }
                if !items.is_empty() {
                    return items;
                }
                let text = nonempty_str(message.get("reasoning_content")).or_else(|| nonempty_str(message.get("reasoning")));
                text.map(|t| {
                    vec![ReasoningItem {
                        summary: vec![t.to_owned()],
                        provider: Some(self.provider_name().to_owned()),
                        ..ReasoningItem::default()
                    }]
                })
                .unwrap_or_default()
            }
        }
    }

    /// `_chat_completion_delta_to_thinking_text`.
    pub(crate) fn delta_thinking(self, delta: &Map<String, Value>) -> Option<String> {
        let rc = nonempty_str(delta.get("reasoning_content"));
        let r = nonempty_str(delta.get("reasoning"));
        match self {
            Self::Fireworks | Self::LmStudio => rc,
            Self::Together => r.or(rc),
            _ => rc.or(r),
        }
        .map(str::to_owned)
    }
}

pub(crate) fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".to_owned(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_owned(),
        Value::Number(n) => n.as_f64().filter(|_| n.is_f64()).map_or_else(|| n.to_string(), crate::pyjson::float_repr),
        other => py_repr(other),
    }
}

/// Python `repr()` of a JSON value (dict/list literal syntax).
pub(crate) fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => crate::generation::py_repr(s),
        Value::Array(items) => format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!(
            "{{{}}}",
            m.iter().map(|(k, v)| format!("{}: {}", crate::generation::py_repr(k), py_repr(v))).collect::<Vec<_>>().join(", ")
        ),
        other => py_str(other),
    }
}

/// An OpenAI SDK `APIStatusError` mapped by `normalize_llm_error`.
pub(crate) fn sdk_status_error(e: &StatusError) -> LlmError {
    let text = e.text();
    let trimmed = error::py_strip(&text);
    let parsed: Option<Value> = serde_json::from_str(trimmed).ok();
    let (data, err_msg) = match &parsed {
        Some(body) => {
            let data = match body {
                Value::Object(m) if m.contains_key("error") => m.get("error").cloned().unwrap_or(Value::Null),
                other => other.clone(),
            };
            (data, format!("Error code: {} - {}", e.status, py_repr(body)))
        }
        None => (
            Value::String(trimmed.to_owned()),
            if trimmed.is_empty() { format!("Error code: {}", e.status) } else { trimmed.to_owned() },
        ),
    };
    let message = payload_error_message(&data)
        .or_else(|| parsed.as_ref().and_then(payload_error_message))
        .unwrap_or_else(|| err_msg.clone());
    let kind = match e.status {
        401 | 403 => ErrorKind::Authentication,
        429 => ErrorKind::RateLimit,
        _ => ErrorKind::Llm,
    };
    LlmError::new(kind, e.status, message).with_cause(Cause::Status).with_detection(format!("{err_msg} {text}"))
}

/// An error object inside an SDK stream (`APIError` with `body=data["error"]`).
pub(crate) fn sdk_stream_error(error: &Value) -> LlmError {
    let message = match error.get("message") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        _ => "An error occurred during streaming".to_owned(),
    };
    let status = error.get("code").and_then(Value::as_i64).and_then(|c| u16::try_from(c).ok()).unwrap_or(500);
    let message = payload_error_message(error).unwrap_or(message);
    LlmError::llm(status, message).with_detection(error.to_string())
}

/// Parse an SDK stream event's JSON; raise its `error` member if truthy.
pub(crate) fn sse_json(sse: &Sse) -> Result<Value> {
    let data: Value = serde_json::from_str(&sse.data).map_err(|e| {
        LlmError::llm(500, format!("Expecting value: line {} column {}", e.line(), e.column())).with_cause(Cause::Decode)
    })?;
    if let Some(err) = data.get("error").filter(|e| truthy(e)) {
        return Err(sdk_stream_error(err));
    }
    Ok(data)
}

pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `_response_usage`.
pub(crate) fn response_usage(usage: Option<&Value>, chat_fallbacks: bool) -> Option<Usage> {
    let usage = usage.filter(|u| !u.is_null())?;
    let raw = dump_map(Some(usage));
    let get = |k: &str| as_i64(usage.get(k));
    let mut input = get("input_tokens");
    let mut output = get("output_tokens");
    if chat_fallbacks {
        input = input.or_else(|| get("prompt_tokens"));
        output = output.or_else(|| get("completion_tokens"));
    }
    let total = get("total_tokens");
    if raw.is_empty() && input.is_none() && output.is_none() && total.is_none() {
        return None;
    }
    let mut details = raw;
    for k in ["input_tokens", "output_tokens", "prompt_tokens", "completion_tokens", "total_tokens"] {
        if chat_fallbacks || !matches!(k, "prompt_tokens" | "completion_tokens") {
            details.shift_remove(k);
        }
    }
    Some(Usage { input_tokens: input, output_tokens: output, total_tokens: total, details, reasoning: None })
}

/// The assistant text sent back to OpenAI (`_assistant_content_to_openai_content`).
pub(crate) fn assistant_text(content: Option<&[ContentPart]>, image_error: &str) -> Result<Option<String>> {
    let Some(parts) = content else { return Ok(None) };
    if parts.iter().any(ContentPart::is_image) {
        return Err(LlmError::llm(400, image_error));
    }
    Ok(Some(crate::types::join_text(parts)))
}

pub(crate) fn image_url(part: &ContentPart) -> String {
    match part {
        ContentPart::Image { url: Some(u), .. } => u.clone(),
        ContentPart::Image { data, mime_type, .. } => {
            let encoded = crate::types::b64encode(data.as_deref().unwrap_or_default());
            format!("data:{};base64,{encoded}", mime_type.as_deref().unwrap_or("None"))
        }
        ContentPart::Text { .. } => String::new(),
    }
}

/// `_message_content_to_openai_responses_content`.
pub(crate) fn responses_content(parts: &[ContentPart]) -> Value {
    Value::Array(
        parts
            .iter()
            .map(|p| match p {
                ContentPart::Image { .. } => json!({"type": "input_image", "detail": "auto", "image_url": image_url(p)}),
                ContentPart::Text { text } => json!({"type": "input_text", "text": text}),
            })
            .collect(),
    )
}

/// `_text_content_to_string`.
pub(crate) fn tool_text(content: Option<&[ContentPart]>) -> String {
    content.map(crate::types::join_text).unwrap_or_default()
}

/// Responses API tools + tool_choice (`_get_openai_responses_tools_and_tool_choice_or_omit`).
pub(crate) fn responses_tools(
    resolved: &ResolvedTools<'_>,
    params: impl Fn(&Tool) -> Result<Value>,
) -> Result<(Option<Value>, Option<Value>)> {
    let mut tools: Vec<Value> = Vec::new();
    for t in resolved.function_tools() {
        tools.push(json!({
            "type": "function",
            "name": t.name,
            "description": t.description,
            "parameters": params(t)?,
            "strict": t.strict,
        }));
    }
    if resolved.has_web_search() {
        tools.push(json!({"type": "web_search"}));
    }
    if tools.is_empty() {
        return Ok((None, None));
    }
    let requires = resolved.requires_tool();
    let choice = if resolved.has_web_search() && (resolved.is_explicit || requires) {
        Some(json!({
            "type": "allowed_tools",
            "mode": if requires { "required" } else { "auto" },
            "tools": tools.clone(),
        }))
    } else if !requires {
        None
    } else {
        let function_tools = resolved.function_tools();
        if function_tools.len() == 1 {
            Some(json!({"type": "function", "name": function_tools[0].name}))
        } else {
            Some(json!("required"))
        }
    };
    Ok((Some(Value::Array(tools)), choice))
}

/// `_openai_responses_reasoning_and_extra_body`.
pub(crate) fn responses_reasoning(
    effort: Option<&ReasoningEffort>,
    extra_body: Option<&Map<String, Value>>,
    always_summary: bool,
) -> (Option<Value>, Option<Map<String, Value>>) {
    let mut extra = extra_body.cloned().unwrap_or_default();
    let raw = extra.shift_remove("reasoning");
    let mut reasoning = match raw {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m,
        Some(other) => {
            if effort.is_none() {
                return (Some(other), (!extra.is_empty()).then_some(extra));
            }
            Map::new()
        }
    };
    if let Some(e) = effort {
        if let Some(level) = e.effort {
            reasoning.insert("effort".to_owned(), json!(level.as_str()));
        }
        if let Some(s) = e.summary {
            reasoning.insert("summary".to_owned(), json!(s.as_str()));
        }
    }
    if (always_summary || effort.is_none_or(|e| e.include_trace != Some(false))) && !reasoning.contains_key("summary") {
        reasoning.insert("summary".to_owned(), json!("auto"));
    }
    ((!reasoning.is_empty()).then_some(Value::Object(reasoning)), (!extra.is_empty()).then_some(extra))
}

/// `_responses_output_to_assistant_message`.
pub(crate) fn responses_output_to_assistant(output: Option<&Value>, provider: &str) -> AssistantMessage {
    let mut text = String::new();
    let mut thinking = Vec::new();
    let mut tool_calls = Vec::new();
    let mut message_id: Option<String> = None;
    for item in output.and_then(Value::as_array).into_iter().flatten() {
        match item.get("type").and_then(Value::as_str) {
            Some("message") => {
                if message_id.is_none() {
                    message_id = item.get("id").and_then(Value::as_str).map(str::to_owned);
                }
                for c in item.get("content").and_then(Value::as_array).into_iter().flatten() {
                    match c.get("type").and_then(Value::as_str) {
                        Some("output_text") => {
                            if let Some(t) = nonempty_str(c.get("text")) {
                                text.push_str(t);
                            }
                        }
                        Some("refusal") => {
                            if let Some(t) = nonempty_str(c.get("refusal")) {
                                text.push_str(t);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Some("reasoning") => {
                let summaries: Vec<String> = item
                    .get("summary")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|s| nonempty_str(s.get("text")).map(str::to_owned))
                    .collect();
                let id = item.get("id").and_then(Value::as_str).map(str::to_owned);
                let encrypted = item.get("encrypted_content").and_then(Value::as_str).map(str::to_owned);
                if !summaries.is_empty() || id.is_some() || encrypted.is_some() {
                    thinking.push(ReasoningItem {
                        id,
                        summary: summaries,
                        encrypted_content: encrypted,
                        provider: Some(provider.to_owned()),
                        raw: Some(dump(item)),
                        ..ReasoningItem::default()
                    });
                }
            }
            Some("function_call") => {
                let id = nonempty_str(item.get("call_id")).or_else(|| nonempty_str(item.get("id"))).unwrap_or("");
                tool_calls.push(ToolCall::new(
                    id,
                    nonempty_str(item.get("name")).unwrap_or(""),
                    item.get("arguments").and_then(Value::as_str).map(str::to_owned),
                ));
            }
            _ => {}
        }
    }
    AssistantMessage {
        id: message_id,
        content: content_from_text((!text.is_empty()).then_some(text)),
        thinking: (!thinking.is_empty()).then_some(thinking),
        tool_calls,
    }
}

/// `_responses_finish_reason`.
pub(crate) fn responses_finish_reason(response: &Value) -> Option<String> {
    if response.get("status").and_then(Value::as_str) == Some("completed") {
        return Some("stop".to_owned());
    }
    let reason = response.get("incomplete_details").and_then(|d| d.get("reason"));
    match reason.and_then(Value::as_str) {
        Some("max_output_tokens" | "max_tokens") => Some("length".to_owned()),
        Some(r) if !r.is_empty() => Some(r.to_owned()),
        _ => reason.filter(|r| truthy(r)).map(py_str),
    }
}

/// OpenAI-compatible client.
pub(crate) struct OpenAiClient {
    pub flavor: Flavor,
    api_key: String,
    base_url: String,
    api_type: ApiType,
    system_as_instructions: bool,
    pub litellm_extra: Map<String, Value>,
}

const SDK_TIMEOUT: Duration = Duration::from_secs(600);

impl OpenAiClient {
    pub fn new(flavor: Flavor, api_key: String, base_url: String, api_type: ApiType, instructions: bool) -> Self {
        Self { flavor, api_key, base_url, api_type, system_as_instructions: instructions, litellm_extra: Map::new() }
    }

    fn request(&self, method: &'static str, path: &str) -> HttpRequest {
        let mut r = HttpRequest::new(method, join_url(&self.base_url, path)).header("accept", "application/json");
        if method == "POST" {
            r = r.header("content-type", "application/json");
        }
        r.header("authorization", format!("Bearer {}", self.api_key)).timeout(SDK_TIMEOUT)
    }

    fn extra_body(&self, call: &Call) -> Option<Map<String, Value>> {
        if self.flavor == Flavor::LiteLlm {
            let mut merged = self.litellm_extra.clone();
            merge_extra(&mut merged, call.req.extra_body.as_ref());
            return (!merged.is_empty()).then_some(merged);
        }
        call.req.extra_body.clone()
    }

    // ------------------------------------------------------------ chat

    pub(crate) fn chat_messages(&self, messages: &[Message]) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for m in messages {
            match m {
                Message::System { content } => out.push(json!({"role": "system", "content": content})),
                Message::User { content } => {
                    let parts: Vec<Value> = content
                        .parts()
                        .iter()
                        .map(|p| match p {
                            ContentPart::Image { .. } => json!({"type": "image_url", "image_url": {"url": image_url(p)}}),
                            ContentPart::Text { text } => json!({"type": "text", "text": text}),
                        })
                        .collect();
                    out.push(json!({"role": "user", "content": parts}));
                }
                Message::Assistant(a) => out.push(self.chat_assistant(a)?),
                Message::Tool { id, content } => {
                    out.push(json!({"role": "tool", "content": tool_text(content.as_deref()), "tool_call_id": id}));
                }
            }
        }
        Ok(out)
    }

    fn chat_assistant(&self, a: &AssistantMessage) -> Result<Value> {
        let text = assistant_text(
            a.content.as_deref(),
            "OpenAI chat completions does not support assistant message image content in conversation history",
        )?;
        let mut m = Map::new();
        m.insert("role".to_owned(), json!("assistant"));
        m.insert("content".to_owned(), text.map_or(Value::Null, Value::String));
        if !a.tool_calls.is_empty() {
            m.insert(
                "tool_calls".to_owned(),
                Value::Array(
                    a.tool_calls
                        .iter()
                        .map(|t| {
                            json!({"id": t.id, "type": "function", "function": {
                                "arguments": t.arguments.clone().unwrap_or_default(), "name": t.name}})
                        })
                        .collect(),
                ),
            );
        }
        match self.flavor {
            Flavor::OpenRouter => {
                let details: Vec<Value> = a
                    .thinking
                    .iter()
                    .flatten()
                    .filter_map(|i| i.raw.clone())
                    .filter(truthy)
                    .collect();
                if !details.is_empty() {
                    m.insert("reasoning_details".to_owned(), Value::Array(details));
                }
            }
            Flavor::Fireworks | Flavor::Together | Flavor::LmStudio | Flavor::DeepSeek => {
                let rc = thinking_text(a.thinking.as_deref());
                if !rc.is_empty() {
                    m.insert("reasoning_content".to_owned(), Value::String(rc));
                }
            }
            _ => {}
        }
        Ok(Value::Object(m))
    }

    pub(crate) fn chat_response_format(&self, rf: Option<&ResponseFormat>) -> Result<Option<Value>> {
        Ok(match rf {
            Some(ResponseFormat::JsonSchema { .. }) => {
                if self.flavor == Flavor::Fireworks {
                    let strict = rf_strict(rf, false);
                    Some(json!({"type": "json_schema", "json_schema": {
                        "name": rf_name(rf),
                        "schema": self.flavor.schema(&rf_schema(rf).unwrap_or_else(|| json!({})), strict)?,
                    }}))
                } else {
                    let strict = rf_strict(rf, true);
                    Some(json!({"type": "json_schema", "json_schema": {
                        "name": rf_name(rf),
                        "schema": self.flavor.schema(&rf_schema(rf).unwrap_or_else(|| json!({})), strict)?,
                        "strict": strict,
                    }}))
                }
            }
            Some(ResponseFormat::JsonObject) => Some(json!({"type": "json_object"})),
            Some(ResponseFormat::Text) => Some(json!({"type": "text"})),
            None => None,
        })
    }

    pub(crate) fn chat_tools(&self, tools: &[LlmTool], choice: Option<&crate::types::ToolChoice>) -> Result<(Option<Value>, Option<Value>)> {
        let resolved = resolve_tools(tools, choice, false)?;
        let function_tools = resolved.function_tools();
        if function_tools.is_empty() {
            return Ok((None, None));
        }
        let any_strict = function_tools.iter().any(|t| t.strict);
        let mut out = Vec::new();
        for t in &function_tools {
            let strict = if self.flavor == Flavor::Cerebras { any_strict } else { t.strict };
            out.push(json!({"type": "function", "function": {
                "name": t.name,
                "description": t.description,
                "parameters": self.flavor.schema(&t.schema_dict(), strict)?,
                "strict": strict,
            }}));
        }
        let choice = if !resolved.requires_tool() {
            None
        } else if function_tools.len() == 1 {
            Some(json!({"type": "function", "function": {"name": function_tools[0].name}}))
        } else {
            Some(json!("required"))
        };
        Ok((Some(Value::Array(out)), choice))
    }

    pub(crate) fn token_field(&self, inner: &Inner, model: &str) -> String {
        if self.flavor == Flavor::Together {
            if let Ok(mut c) = inner.compat.lock() {
                c.insert(model.to_owned(), "max_tokens".to_owned());
            }
            return "max_tokens".to_owned();
        }
        inner
            .compat
            .lock()
            .ok()
            .and_then(|c| c.get(model).cloned())
            .unwrap_or_else(|| "max_completion_tokens".to_owned())
    }

    fn chat_body(&self, call: &Call, field: &str, stream: bool) -> Result<Map<String, Value>> {
        let req = &call.req;
        let (tools, tool_choice) = self.chat_tools(req.tools(), req.tool_choice.as_ref())?;
        let response_format = self.chat_response_format(req.response_format.as_ref())?;
        let mut body = Map::new();
        body.insert("messages".to_owned(), Value::Array(self.chat_messages(&call.messages)?));
        body.insert("model".to_owned(), json!(req.model));
        body.insert(field.to_owned(), json!(call.max_tokens));
        if let Some(e) = call.effort.as_ref().and_then(|e| e.effort) {
            body.insert("reasoning_effort".to_owned(), json!(e.as_str()));
        }
        if let Some(rf) = response_format {
            body.insert("response_format".to_owned(), rf);
        }
        if stream {
            body.insert("stream".to_owned(), json!(true));
            body.insert("stream_options".to_owned(), json!({"include_usage": true}));
        }
        if let Some(t) = req.temperature {
            body.insert("temperature".to_owned(), json!(t));
        }
        if let Some(c) = tool_choice {
            body.insert("tool_choice".to_owned(), c);
        }
        if let Some(t) = tools {
            body.insert("tools".to_owned(), t);
        }
        merge_extra(&mut body, self.extra_body(call).as_ref());
        Ok(body)
    }

    /// `_is_unsupported_token_parameter`.
    fn unsupported_token_parameter(e: &LlmError, field: &str) -> bool {
        if !matches!(e.status_code, 400 | 422) || e.cause != Cause::Status {
            return false;
        }
        let message = e.classification_text().to_lowercase();
        message.contains(field)
            && ["unsupported", "unrecognized", "unknown parameter", "unexpected keyword", "extra inputs", "not permitted"]
                .iter()
                .any(|m| message.contains(m))
    }

    /// `_create_chat_completion`: send, negotiating the output-token field.
    async fn create_chat(&self, inner: &Inner, call: &Call, stream: bool) -> Result<HttpResponse> {
        self.create_chat_with(inner, &call.req.model, |field| self.chat_body(call, field, stream)).await
    }

    /// `_create_chat_completion` with a caller-built body.
    pub(crate) async fn create_chat_with(
        &self,
        inner: &Inner,
        model: &str,
        body: impl Fn(&str) -> Result<Map<String, Value>>,
    ) -> Result<HttpResponse> {
        let field = self.token_field(inner, model);
        let first = body(&field)?;
        match self.send(inner, "/chat/completions", &first).await {
            Ok(r) => Ok(r),
            Err(e) if Self::unsupported_token_parameter(&e, &field) => {
                let alternate = if field == "max_completion_tokens" { "max_tokens" } else { "max_completion_tokens" };
                if let Ok(mut c) = inner.compat.lock() {
                    c.insert(model.to_owned(), alternate.to_owned());
                }
                let retry = body(alternate)?;
                self.send(inner, "/chat/completions", &retry).await
            }
            Err(e) => Err(e),
        }
    }

    pub(crate) async fn send(&self, inner: &Inner, path: &str, body: &Map<String, Value>) -> Result<HttpResponse> {
        let request = self.request("POST", path).json(&Value::Object(body.clone()));
        let response = send_with_retries(inner.transport.as_ref(), request, RetryPolicy::Sdk).await?;
        if response.status >= 400 {
            return Err(sdk_status_error(&StatusError::read(response).await));
        }
        Ok(response)
    }

    pub async fn generate(&self, inner: &Inner, call: Call) -> Result<Response> {
        if self.api_type == ApiType::Responses {
            return self.responses_once(inner, call).await;
        }
        let response = self.create_chat(inner, &call, false).await?;
        let body = read_json(response).await?;
        let choice = body.get("choices").and_then(Value::as_array).and_then(|c| c.first());
        let Some(choice) = choice else {
            return Err(LlmError::llm(400, "No content returned from LLM"));
        };
        let message = choice.get("message").and_then(Value::as_object).cloned().unwrap_or_default();
        let thinking = self.flavor.message_thinking(&message);
        let tool_calls: Vec<ToolCall> = message
            .get("tool_calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|t| {
                let f = t.get("function");
                ToolCall::new(
                    t.get("id").and_then(Value::as_str).unwrap_or(""),
                    f.and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or(""),
                    f.and_then(|f| f.get("arguments")).and_then(Value::as_str).map(str::to_owned),
                )
            })
            .collect();
        let text = text_from_provider_content(message.get("content"));
        let assistant = AssistantMessage {
            id: None,
            content: content_from_text(text.clone()),
            thinking: (!thinking.is_empty()).then_some(thinking),
            tool_calls,
        };
        let content = final_content(text.as_deref(), assistant.content.clone(), call.req.response_format.as_ref())?;
        let duration = call.duration();
        let mut messages = call.messages;
        messages.push(Message::Assistant(assistant.clone()));
        Ok(Response {
            content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls: assistant.tool_calls,
            usage: response_usage(body.get("usage"), true),
            duration_seconds: Some(duration),
            finish_reason: choice.get("finish_reason").and_then(Value::as_str).map(str::to_owned),
        })
    }

    pub async fn stream(&self, inner: Arc<Inner>, call: Call) -> EventStream {
        if self.api_type == ApiType::Responses {
            return match self.responses_body(&call, true) {
                Ok(body) => match self.send(&inner, "/responses", &body).await {
                    Ok(r) => drive(sse_stream(r.body), ResponsesMachine::new(call, self.flavor.provider_name(), false)),
                    Err(e) => error_stream(e),
                },
                Err(e) => error_stream(e),
            };
        }
        match self.create_chat(&inner, &call, true).await {
            Ok(r) => drive(sse_stream(r.body), ChatMachine::new(call, self.flavor)),
            Err(e) => error_stream(e),
        }
    }

    // ------------------------------------------------------------ responses

    fn responses_input(&self, messages: &[Message]) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for m in messages {
            match m {
                Message::System { content } => {
                    if !self.system_as_instructions {
                        out.push(json!({"type": "message", "role": "system",
                            "content": responses_content(&[ContentPart::text(content.clone())])}));
                    }
                }
                Message::User { content } => {
                    out.push(json!({"type": "message", "role": "user", "content": responses_content(&content.parts())}));
                }
                Message::Assistant(a) => out.extend(responses_assistant_items(
                    a,
                    true,
                    "OpenAI chat completions does not support assistant message image content in conversation history",
                )?),
                Message::Tool { id, content } => {
                    out.push(json!({"type": "function_call_output", "call_id": id, "output": tool_text(content.as_deref())}));
                }
            }
        }
        Ok(out)
    }

    fn responses_body(&self, call: &Call, stream: bool) -> Result<Map<String, Value>> {
        let req = &call.req;
        let resolved = resolve_tools(req.tools(), req.tool_choice.as_ref(), true)?;
        let (tools, tool_choice) = responses_tools(&resolved, |t| self.flavor.schema(&t.schema_dict(), t.strict))?;
        let extra = self.extra_body(call);
        let (reasoning, extra) = responses_reasoning(call.effort.as_ref(), extra.as_ref(), false);
        let text = match &req.response_format {
            Some(rf @ ResponseFormat::JsonSchema { .. }) => {
                let strict = rf.strict_or(true);
                Some(json!({"format": {"type": "json_schema", "name": rf.name_or_default(),
                    "schema": self.flavor.schema(&rf.schema().unwrap_or_else(|| json!({})), strict)?, "strict": strict}}))
            }
            Some(ResponseFormat::JsonObject) => Some(json!({"format": {"type": "json_object"}})),
            Some(ResponseFormat::Text) => Some(json!({"format": {"type": "text"}})),
            None => None,
        };
        let mut body = Map::new();
        body.insert("input".to_owned(), Value::Array(self.responses_input(&call.messages)?));
        if self.system_as_instructions {
            let systems: Vec<&str> = call
                .messages
                .iter()
                .filter_map(|m| match m {
                    Message::System { content } => Some(content.as_str()),
                    _ => None,
                })
                .collect();
            if !systems.is_empty() {
                body.insert("instructions".to_owned(), json!(systems.join("\n\n")));
            }
        }
        body.insert("max_output_tokens".to_owned(), json!(call.max_tokens));
        body.insert("model".to_owned(), json!(req.model));
        if let Some(r) = reasoning {
            body.insert("reasoning".to_owned(), r);
        }
        if stream {
            body.insert("stream".to_owned(), json!(true));
        }
        if let Some(t) = req.temperature {
            body.insert("temperature".to_owned(), json!(t));
        }
        if let Some(t) = text {
            body.insert("text".to_owned(), t);
        }
        if let Some(c) = tool_choice {
            body.insert("tool_choice".to_owned(), c);
        }
        if let Some(t) = tools {
            body.insert("tools".to_owned(), t);
        }
        merge_extra(&mut body, extra.as_ref());
        Ok(body)
    }

    async fn responses_once(&self, inner: &Inner, call: Call) -> Result<Response> {
        let body = self.responses_body(&call, false)?;
        let response = self.send(inner, "/responses", &body).await?;
        let data = read_json(response).await?;
        let assistant = responses_output_to_assistant(data.get("output"), self.flavor.provider_name());
        let text = assistant.content.as_deref().map(crate::types::join_text);
        let content = final_content(text.as_deref(), assistant.content.clone(), call.req.response_format.as_ref())?;
        let duration = call.duration();
        let mut messages = call.messages;
        messages.push(Message::Assistant(assistant.clone()));
        Ok(Response {
            content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls: assistant.tool_calls,
            usage: response_usage(data.get("usage"), true),
            duration_seconds: Some(duration),
            finish_reason: responses_finish_reason(&data),
        })
    }

    // ------------------------------------------------------------ models

    pub async fn list_models(&self, inner: &Inner) -> Result<Vec<String>> {
        let label = self.flavor.label();
        if self.flavor == Flavor::Together {
            let request = HttpRequest::new("GET", format!("{}/models", self.base_url.trim_end_matches('/')))
                .header("accept", "*/*")
                .header("authorization", format!("Bearer {}", self.api_key))
                .timeout(Duration::from_secs(30));
            let response = inner.transport.send(request).await?;
            if response.status >= 400 {
                return Err(StatusError::read(response).await.httpx_error());
            }
            let bytes = response.bytes().await?;
            let invalid = || LlmError::llm(502, "Together AI returned an invalid model-list response.");
            let payload: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            return openai_compatible_model_ids(&payload).ok_or_else(invalid);
        }
        let request = self.request("GET", "/models");
        let response = send_with_retries(inner.transport.as_ref(), request, RetryPolicy::Sdk).await?;
        if response.status >= 400 {
            return Err(sdk_status_error(&StatusError::read(response).await));
        }
        let bytes = response.bytes().await?;
        let invalid = || LlmError::llm(502, format!("{label} returned an invalid model-list response."));
        let payload: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        openai_compatible_model_ids(&payload).ok_or_else(invalid)
    }

    /// `_discover_model_capabilities` (OpenRouter and Cerebras).
    pub async fn discover(&self, inner: &Inner, model: &str) -> Result<Option<Map<String, Value>>> {
        if !matches!(self.flavor, Flavor::OpenRouter | Flavor::Cerebras) {
            return Ok(None);
        }
        let request = self.request("GET", "/models");
        let response = send_with_retries(inner.transport.as_ref(), request, RetryPolicy::Sdk).await?;
        if response.status >= 400 {
            return Err(sdk_status_error(&StatusError::read(response).await));
        }
        let payload: Value = serde_json::from_slice(&response.bytes().await?)
            .map_err(|_| LlmError::llm(500, "invalid model list"))?;
        let items = match &payload {
            Value::Object(m) => m.get("data").cloned().unwrap_or(Value::Null),
            other => other.clone(),
        };
        let stripped = model.strip_prefix("models/").unwrap_or(model);
        for item in items.as_array().into_iter().flatten() {
            let raw = dump_map(Some(item));
            let id = raw.get("id").map(py_str).unwrap_or_default();
            let matches = match self.flavor {
                Flavor::OpenRouter => id == model || id == stripped,
                _ => id == model,
            };
            if !matches {
                continue;
            }
            let params: HashSet<String> = raw
                .get("supported_parameters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            let mut maximum = raw.get("max_completion_tokens").cloned();
            match self.flavor {
                Flavor::OpenRouter => {
                    if !maximum.as_ref().is_some_and(is_int)
                        && let Some(Value::Object(top)) = raw.get("top_provider")
                    {
                        maximum = top.get("max_completion_tokens").cloned();
                    }
                }
                _ => {
                    if !maximum.as_ref().is_some_and(truthy) {
                        maximum = raw.get("max_output_tokens").cloned();
                    }
                }
            }
            let mut result = Map::new();
            if let Some(m) = maximum.filter(is_int) {
                result.insert("max_output_tokens".to_owned(), m);
            }
            if !params.is_empty() {
                let has = |names: &[&str]| names.iter().any(|n| params.contains(*n));
                result.insert("tool_call".to_owned(), json!(has(&["tools", "tool_choice"])));
                let reasoning_names: &[&str] = if self.flavor == Flavor::OpenRouter {
                    &["reasoning", "reasoning_effort", "include_reasoning"]
                } else {
                    &["reasoning", "reasoning_effort"]
                };
                result.insert("reasoning".to_owned(), json!(has(reasoning_names)));
            }
            return Ok((!result.is_empty()).then_some(result));
        }
        Ok(None)
    }
}

fn is_int(v: &Value) -> bool {
    matches!(v, Value::Number(n) if n.is_i64() || n.is_u64()) || v.is_boolean()
}

/// `openai_compatible_model_ids`.
#[must_use]
pub fn openai_compatible_model_ids(payload: &Value) -> Option<Vec<String>> {
    let items = match payload {
        Value::Array(items) => items,
        Value::Object(m) => match m.get("data") {
            Some(Value::Array(items)) => items,
            _ => match m.get("models") {
                Some(Value::Array(items)) => items,
                _ => return None,
            },
        },
        _ => return None,
    };
    Some(model_ids(items))
}

/// `model_ids`: unique stripped ids (or names) in provider order.
#[must_use]
pub fn model_ids(items: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let id = match item {
            Value::String(s) => Some(s.as_str()),
            Value::Object(m) => nonempty_str(m.get("id")).or_else(|| m.get("name").and_then(Value::as_str)),
            _ => None,
        };
        let Some(id) = id.map(error::py_strip).filter(|s| !s.is_empty()) else { continue };
        if !out.iter().any(|x| x == id) {
            out.push(id.to_owned());
        }
    }
    out
}

pub(crate) async fn read_json(response: HttpResponse) -> Result<Value> {
    let bytes = response.bytes().await?;
    serde_json::from_slice(&bytes).map_err(|e| {
        LlmError::llm(500, format!("Expecting value: line {} column {}", e.line(), e.column()))
            .with_cause(Cause::Decode)
            .with_detection(String::from_utf8_lossy(&bytes).into_owned())
    })
}

/// Assistant message → Responses input items.
pub(crate) fn responses_assistant_items(a: &AssistantMessage, include_ids: bool, image_error: &str) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    for r in a.thinking.iter().flatten() {
        let summary: Vec<Value> = r.summary.iter().map(|s| json!({"type": "summary_text", "text": s})).collect();
        let mut item = Map::new();
        if include_ids {
            let Some(id) = &r.id else { continue };
            item.insert("id".to_owned(), json!(id));
            item.insert("type".to_owned(), json!("reasoning"));
            item.insert("summary".to_owned(), Value::Array(summary));
        } else {
            let Some(enc) = &r.encrypted_content else { continue };
            item.insert("type".to_owned(), json!("reasoning"));
            item.insert("summary".to_owned(), Value::Array(summary));
            item.insert("encrypted_content".to_owned(), json!(enc));
        }
        if let Some(enc) = &r.encrypted_content {
            item.insert("encrypted_content".to_owned(), json!(enc));
        }
        items.push(Value::Object(item));
    }
    if let Some(text) = assistant_text(a.content.as_deref(), image_error)? {
        let mut item = Map::new();
        item.insert("type".to_owned(), json!("message"));
        item.insert("role".to_owned(), json!("assistant"));
        item.insert("content".to_owned(), json!([{"type": "output_text", "text": text, "annotations": []}]));
        if include_ids && let Some(id) = &a.id {
            item.insert("id".to_owned(), json!(id));
        }
        items.push(Value::Object(item));
    }
    for t in &a.tool_calls {
        items.push(json!({"type": "function_call", "call_id": t.id, "name": t.name,
            "arguments": t.arguments.clone().unwrap_or_default()}));
    }
    Ok(items)
}

// ---------------------------------------------------------------- streams

#[derive(Default)]
pub(crate) struct PartialTool {
    pub id: Option<String>,
    pub name: Option<String>,
    pub arguments: Option<String>,
}

/// Chat Completions stream (`_generate_completions_stream`).
struct ChatMachine {
    call: Call,
    flavor: Flavor,
    spans: Spans,
    content: String,
    thinking: String,
    tools: HashMap<i64, PartialTool>,
    order: Vec<i64>,
    usage: Option<Usage>,
    finish_reason: Option<String>,
}

impl ChatMachine {
    fn new(call: Call, flavor: Flavor) -> Self {
        Self {
            call,
            flavor,
            spans: Spans::default(),
            content: String::new(),
            thinking: String::new(),
            tools: HashMap::new(),
            order: Vec::new(),
            usage: None,
            finish_reason: None,
        }
    }
}

impl Machine for ChatMachine {
    type Item = Sse;

    fn on_item(&mut self, sse: Sse, out: &mut Vec<StreamEvent>) -> Result<bool> {
        if sse.data.starts_with("[DONE]") {
            return Ok(false);
        }
        if sse.event.as_deref().is_some_and(|e| e.starts_with("thread.")) {
            return Ok(true);
        }
        let event = sse_json(&sse)?;
        if let Some(u) = response_usage(event.get("usage"), true) {
            self.usage = Some(u);
        }
        let Some(choice) = event.get("choices").and_then(Value::as_array).and_then(|c| c.first()) else {
            return Ok(true);
        };
        if let Some(fr) = choice.get("finish_reason").filter(|v| !v.is_null()) {
            self.finish_reason = fr.as_str().map(str::to_owned);
        }
        let delta = choice.get("delta").and_then(Value::as_object).cloned().unwrap_or_default();
        if let Some(t) = self.flavor.delta_thinking(&delta) {
            self.thinking.push_str(&t);
            self.spans.transition(ChunkType::Thinking, None, out);
            out.push(StreamEvent::thinking(t));
        }
        if let Some(c) = text_from_provider_content(delta.get("content")).filter(|c| !c.is_empty()) {
            self.content.push_str(&c);
            self.spans.transition(ChunkType::Content, None, out);
            out.push(StreamEvent::Content { chunk: c });
        }
        let Some(Value::Array(calls)) = delta.get("tool_calls") else { return Ok(true) };
        for tc in calls {
            let index = tc.get("index").and_then(Value::as_i64).unwrap_or(0);
            let current = self.tools.entry(index).or_insert_with(|| {
                self.order.push(index);
                PartialTool::default()
            });
            if let Some(id) = nonempty_str(tc.get("id")) {
                current.id = Some(id.to_owned());
            }
            let function = tc.get("function");
            if let Some(n) = function.and_then(|f| nonempty_str(f.get("name"))) {
                current.name = Some(n.to_owned());
            }
            let args = function.and_then(|f| f.get("arguments")).and_then(Value::as_str);
            match (&mut current.arguments, args) {
                (None, a) => current.arguments = a.map(str::to_owned),
                (Some(existing), Some(a)) if !a.is_empty() => existing.push_str(a),
                _ => {}
            }
            if let Some(a) = args.filter(|a| !a.is_empty()) {
                let name = current.name.clone();
                let id = current.id.clone().or_else(|| name.clone()).unwrap_or_default();
                self.spans.transition(ChunkType::Tool, name.as_deref(), out);
                out.push(StreamEvent::Tool { id, tool: name, chunk: a.to_owned() });
            }
        }
        Ok(true)
    }

    fn finish(&mut self, out: &mut Vec<StreamEvent>) -> Result<()> {
        let tool_calls: Vec<ToolCall> = self
            .order
            .iter()
            .filter_map(|i| self.tools.get(i))
            .filter(|t| t.name.as_deref().is_some_and(|n| !n.is_empty()))
            .map(|t| {
                let name = t.name.clone().unwrap_or_default();
                ToolCall::new(t.id.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| name.clone()), name, t.arguments.clone())
            })
            .collect();
        let content_text = (!self.content.is_empty()).then(|| self.content.clone());
        let assistant = AssistantMessage {
            id: None,
            content: content_from_text(content_text.clone()),
            thinking: (!self.thinking.is_empty()).then(|| vec![ReasoningItem::summary(self.thinking.clone())]),
            tool_calls: tool_calls.clone(),
        };
        finish_spans(&self.spans, &tool_calls, out);
        let content = final_content(content_text.as_deref(), assistant.content.clone(), self.call.req.response_format.as_ref())?;
        let mut messages = std::mem::take(&mut self.call.messages);
        messages.push(Message::Assistant(assistant.clone()));
        out.push(StreamEvent::Completion(Box::new(Response {
            content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls,
            usage: self.usage.take(),
            duration_seconds: Some(self.call.duration()),
            finish_reason: self.finish_reason.take(),
        })));
        Ok(())
    }
}

/// Responses API stream (`_generate_responses_stream`; shared with ChatGPT).
pub(crate) struct ResponsesMachine {
    call: Call,
    provider: &'static str,
    chatgpt: bool,
    spans: Spans,
    content: String,
    message_id: Option<String>,
    active_thinking: Option<(String, i64)>,
    thinking_blocks: HashMap<(String, i64), String>,
    thinking_order: Vec<(String, i64)>,
    tools: HashMap<String, PartialTool>,
    tool_order: Vec<String>,
    completed: HashSet<String>,
    final_response: Option<Value>,
}

impl ResponsesMachine {
    pub fn new(call: Call, provider: &'static str, chatgpt: bool) -> Self {
        Self {
            call,
            provider,
            chatgpt,
            spans: Spans::default(),
            content: String::new(),
            message_id: None,
            active_thinking: None,
            thinking_blocks: HashMap::new(),
            thinking_order: Vec::new(),
            tools: HashMap::new(),
            tool_order: Vec::new(),
            completed: HashSet::new(),
            final_response: None,
        }
    }

    fn thinking_key(event: &Value) -> (String, i64) {
        (
            event.get("item_id").and_then(Value::as_str).unwrap_or("").to_owned(),
            event.get("summary_index").and_then(Value::as_i64).unwrap_or(0),
        )
    }

    fn ensure_tool(&mut self, key: &str) {
        if !self.tools.contains_key(key) {
            self.tools.insert(key.to_owned(), PartialTool::default());
            self.tool_order.push(key.to_owned());
        }
    }
}

impl Machine for ResponsesMachine {
    type Item = Sse;

    #[allow(clippy::too_many_lines)]
    fn on_item(&mut self, sse: Sse, out: &mut Vec<StreamEvent>) -> Result<bool> {
        if sse.data.starts_with("[DONE]") {
            return Ok(false);
        }
        if sse.event.as_deref().is_some_and(|e| e.starts_with("thread.")) {
            return Ok(true);
        }
        let event = sse_json(&sse)?;
        let ty = event.get("type").and_then(Value::as_str).unwrap_or("");
        let delta = || event.get("delta").and_then(Value::as_str).unwrap_or("").to_owned();
        match ty {
            "response.output_text.delta" => {
                if self.message_id.is_none() {
                    self.message_id = event.get("item_id").and_then(Value::as_str).map(str::to_owned);
                }
                if self.spans.is(ChunkType::Thinking) {
                    self.active_thinking = None;
                }
                let d = delta();
                self.content.push_str(&d);
                self.spans.transition(ChunkType::Content, None, out);
                out.push(StreamEvent::Content { chunk: d });
            }
            "response.reasoning_summary_text.delta" => {
                let key = Self::thinking_key(&event);
                if !self.thinking_blocks.contains_key(&key) {
                    self.thinking_blocks.insert(key.clone(), String::new());
                    self.thinking_order.push(key.clone());
                }
                if self.spans.is(ChunkType::Thinking) && self.active_thinking.as_ref() != Some(&key) {
                    self.spans.close_reset(out);
                }
                self.active_thinking = Some(key.clone());
                let d = delta();
                if let Some(b) = self.thinking_blocks.get_mut(&key) {
                    b.push_str(&d);
                }
                self.spans.transition(ChunkType::Thinking, None, out);
                out.push(StreamEvent::thinking(d));
            }
            "response.reasoning_summary_text.done" | "response.reasoning_summary_part.done" => {
                let key = Self::thinking_key(&event);
                if !self.thinking_blocks.contains_key(&key) {
                    self.thinking_blocks.insert(key.clone(), String::new());
                    self.thinking_order.push(key.clone());
                }
                if let Some(t) = event.get("text").and_then(Value::as_str) {
                    self.thinking_blocks.insert(key.clone(), t.to_owned());
                }
                if self.spans.is(ChunkType::Thinking) && self.active_thinking.as_ref() == Some(&key) {
                    self.spans.close_reset(out);
                    self.active_thinking = None;
                }
            }
            "response.output_item.added" => {
                let item = event.get("item").cloned().unwrap_or(Value::Null);
                if item.get("type").and_then(Value::as_str) != Some("function_call") {
                    return Ok(true);
                }
                let key = nonempty_str(item.get("id"))
                    .or_else(|| nonempty_str(item.get("call_id")))
                    .map_or_else(|| format!("tool_{}", crate::types::uuid_hex()), str::to_owned);
                self.ensure_tool(&key);
                if let Some(t) = self.tools.get_mut(&key) {
                    t.id = nonempty_str(item.get("call_id")).or_else(|| nonempty_str(item.get("id"))).map(str::to_owned);
                    t.name = item.get("name").and_then(Value::as_str).map(str::to_owned);
                    if t.arguments.is_none() {
                        t.arguments = item.get("arguments").and_then(Value::as_str).map(str::to_owned);
                    }
                }
            }
            "response.output_item.done" => {
                let item = event.get("item").cloned().unwrap_or(Value::Null);
                if item.get("type").and_then(Value::as_str) != Some("function_call") {
                    return Ok(true);
                }
                let Some(key) = nonempty_str(item.get("id")).or_else(|| nonempty_str(item.get("call_id"))).map(str::to_owned)
                else {
                    return Ok(true);
                };
                self.ensure_tool(&key);
                let (id, name, args) = {
                    let Some(t) = self.tools.get_mut(&key) else { return Ok(true) };
                    t.id = nonempty_str(item.get("call_id")).or_else(|| nonempty_str(item.get("id"))).map(str::to_owned);
                    t.name = item.get("name").and_then(Value::as_str).map(str::to_owned);
                    t.arguments = item.get("arguments").and_then(Value::as_str).map(str::to_owned);
                    (t.id.clone(), t.name.clone(), t.arguments.clone())
                };
                let completed_id = id
                    .filter(|s| !s.is_empty())
                    .or_else(|| name.clone().filter(|s| !s.is_empty()))
                    .unwrap_or_else(|| key.clone());
                if name.as_deref().is_some_and(|n| !n.is_empty()) && !self.completed.contains(&completed_id) {
                    self.completed.insert(completed_id.clone());
                    out.push(StreamEvent::ToolComplete { id: completed_id, tool: name, arguments: args });
                }
            }
            "response.function_call_arguments.delta" => {
                let key = event.get("item_id").and_then(Value::as_str).unwrap_or("").to_owned();
                self.ensure_tool(&key);
                let d = delta();
                let (id, name) = {
                    let Some(t) = self.tools.get_mut(&key) else { return Ok(true) };
                    match &mut t.arguments {
                        None => t.arguments = Some(d.clone()),
                        Some(a) => a.push_str(&d),
                    }
                    (t.id.clone(), t.name.clone())
                };
                if self.spans.is(ChunkType::Thinking) {
                    self.active_thinking = None;
                }
                self.spans.transition(ChunkType::Tool, name.as_deref(), out);
                let id = id.filter(|s| !s.is_empty()).or_else(|| name.clone().filter(|s| !s.is_empty())).unwrap_or(key);
                out.push(StreamEvent::Tool { id, tool: name, chunk: d });
            }
            "response.completed" => self.final_response = event.get("response").cloned(),
            "response.incomplete" if !self.chatgpt => self.final_response = event.get("response").cloned(),
            _ => {}
        }
        Ok(true)
    }

    fn finish(&mut self, out: &mut Vec<StreamEvent>) -> Result<()> {
        let mut by_id: Vec<(String, ReasoningItem)> = Vec::new();
        for key in &self.thinking_order {
            let Some(text) = self.thinking_blocks.get(key).filter(|t| !t.is_empty()) else { continue };
            if let Some((_, item)) = by_id.iter_mut().find(|(id, _)| *id == key.0) {
                item.summary.push(text.clone());
            } else {
                by_id.push((
                    key.0.clone(),
                    ReasoningItem { id: Some(key.0.clone()), summary: vec![text.clone()], ..ReasoningItem::default() },
                ));
            }
        }
        let streamed_thinking: Vec<ReasoningItem> = by_id.into_iter().map(|(_, i)| i).collect();
        let streamed_tools: Vec<ToolCall> = self
            .tool_order
            .iter()
            .filter_map(|k| self.tools.get(k).map(|t| (k, t)))
            .filter(|(_, t)| t.name.as_deref().is_some_and(|n| !n.is_empty()))
            .map(|(k, t)| {
                let id = t
                    .id
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or_else(|| t.name.clone().filter(|s| !s.is_empty()))
                    .unwrap_or_else(|| k.clone());
                ToolCall::new(id, t.name.clone().unwrap_or_default(), t.arguments.clone())
            })
            .collect();
        let streamed = AssistantMessage {
            id: self.message_id.clone(),
            content: content_from_text((!self.content.is_empty()).then(|| self.content.clone())),
            thinking: (!streamed_thinking.is_empty()).then_some(streamed_thinking),
            tool_calls: streamed_tools.clone(),
        };
        let (assistant, usage) = if let Some(final_response) = &self.final_response {
            let r = responses_output_to_assistant(final_response.get("output"), self.provider);
            let mut thinking = r.thinking.clone();
            if streamed.thinking.is_some() && !thinking.iter().flatten().all(|i| i.id.is_some()) {
                thinking.clone_from(&streamed.thinking);
            }
            let thinking = thinking.filter(|t| !t.is_empty()).or_else(|| streamed.thinking.clone());
            (
                AssistantMessage {
                    id: r.id.clone().or_else(|| streamed.id.clone()),
                    content: r.content.clone().filter(|c| !c.is_empty()).or_else(|| streamed.content.clone()),
                    thinking,
                    tool_calls: if r.tool_calls.is_empty() { streamed.tool_calls.clone() } else { r.tool_calls.clone() },
                },
                response_usage(final_response.get("usage"), !self.chatgpt),
            )
        } else {
            (streamed, None)
        };
        let tool_calls = assistant.tool_calls.clone();
        let pending: Vec<ToolCall> = tool_calls.iter().filter(|t| !self.completed.contains(&t.id)).cloned().collect();
        finish_spans(&self.spans, &pending, out);
        let text = assistant.content.as_deref().map(crate::types::join_text);
        let content = final_content(text.as_deref(), assistant.content.clone(), self.call.req.response_format.as_ref())?;
        let finish_reason = if self.chatgpt { None } else { self.final_response.as_ref().and_then(responses_finish_reason) };
        let mut messages = std::mem::take(&mut self.call.messages);
        messages.push(Message::Assistant(assistant.clone()));
        out.push(StreamEvent::Completion(Box::new(Response {
            content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls,
            usage,
            duration_seconds: Some(self.call.duration()),
            finish_reason,
        })));
        Ok(())
    }
}

/// Drain an event stream into its completion (`_generate_responses_once`
/// of streaming-only providers).
pub(crate) async fn collect_completion(mut stream: EventStream) -> Result<Option<Response>> {
    let mut completion = None;
    while let Some(ev) = stream.next().await {
        if let StreamEvent::Completion(r) = ev? {
            completion = Some(*r);
        }
    }
    Ok(completion)
}
