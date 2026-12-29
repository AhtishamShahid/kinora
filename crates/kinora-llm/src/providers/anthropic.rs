//! Anthropic Messages API (port of `llmai/anthropic` and the parts of the
//! Anthropic SDK it relies on: retries, the non-streaming duration guard and
//! stream accumulation).

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::openai::{model_ids, read_json};
use super::{Machine, drive, dump, dump_map, join_url, merge_extra};
use crate::client::{Call, EventStream, Inner, error_stream};
use crate::error::{Cause, ErrorKind, LlmError, Result, payload_error_message};
use crate::generation::{Effort, PreparedGeneration, ReasoningEffort};
use crate::http::{HttpResponse, HttpRequest, RetryPolicy, Sse, StatusError, send_with_retries, sse_stream};
use crate::py::{py_repr, py_truthy};
use crate::schema::{self, ProcessOptions};
use crate::types::{
    AssistantMessage, ChunkType, ContentPart, Message, Output, ReasoningItem, Redacted, Response, Spans,
    StreamEvent, ToolCall, Usage, content_from_text, parse_tool_arguments, resolve_tools, rf_name, rf_schema, rf_strict,
};

pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";

const STRICT_STRING_FORMATS: &[&str] =
    &["date-time", "time", "date", "duration", "email", "hostname", "uri", "ipv4", "ipv6", "uuid"];
const STRICT_FIELDS: &[&str] = &[
    "$defs",
    "$ref",
    "additionalProperties",
    "allOf",
    "anyOf",
    "description",
    "enum",
    "format",
    "items",
    "properties",
    "required",
    "title",
    "type",
];

fn effort_budget(prepared_effort: Effort) -> i64 {
    match prepared_effort {
        Effort::Minimal => 1_024,
        Effort::Low => 4_096,
        Effort::High => 16_384,
        Effort::Xhigh | Effort::Max => 32_768,
        _ => 8_192,
    }
}

fn int_or(map: &Map<String, Value>, key: &str, default: i64) -> i64 {
    map.get(key).and_then(Value::as_i64).unwrap_or(default)
}

/// `AnthropicClient.prepare_generation`: map effort levels onto a thinking
/// budget for budget-only models.
pub(crate) fn adjust_prepared(prepared: &mut PreparedGeneration) {
    let Some(effort) = prepared.reasoning_effort() else { return };
    let Some(level) = effort.effort.filter(|e| *e != Effort::None) else { return };
    if effort.tokens.is_some() {
        return;
    }
    let Some(limits) = prepared.capabilities.reasoning_budget.value.as_object().cloned() else { return };
    let levels_empty = match &prepared.capabilities.reasoning_levels.value {
        Value::Array(a) => a.is_empty(),
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Object(o) => o.is_empty(),
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
    };
    if !(levels_empty || prepared.capabilities.reasoning_levels.source == crate::generation::CapabilitySource::Inferred) {
        return;
    }
    let desired = effort_budget(level);
    let minimum = int_or(&limits, "min", 1_024);
    let maximum = int_or(&limits, "max", desired);
    let budget = minimum.max(desired.min(maximum));
    prepared.reasoning = prepared.reasoning.clone().budget_tokens(Some(budget)).effort(None);
}

/// The Anthropic SDK's per-model non-streaming token caps
/// (`MODEL_NONSTREAMING_TOKENS`): the first Opus 4 releases.
fn nonstreaming_token_cap(model: &str) -> Option<i64> {
    let opus4 = ["opus-4-20250514", "opus-4-0", "4-opus-20250514", "opus-4@20250514", "opus-4-1-20250805", "opus-4-1@20250805"];
    let exact = |suffix: &str| {
        model == format!("claude-{suffix}")
            || model == format!("anthropic.claude-{suffix}-v1:0")
    };
    opus4.iter().any(|s| exact(s)).then_some(8_192)
}

pub(crate) struct AnthropicClient {
    api_key: String,
    base_url: String,
}

/// An Anthropic SDK status error mapped by `normalize_llm_error`.
fn anthropic_status_error(e: &StatusError) -> LlmError {
    super::openai::sdk_status_error(e)
}

impl AnthropicClient {
    pub fn new(api_key: String, base_url: Option<String>) -> Self {
        let base_url = base_url
            .or_else(|| std::env::var("ANTHROPIC_BASE_URL").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned());
        Self { api_key, base_url }
    }

    fn request(&self, method: &'static str, path: &str) -> HttpRequest {
        let mut r = HttpRequest::new(method, join_url(&self.base_url, path)).header("accept", "application/json");
        if method == "POST" {
            r = r.header("content-type", "application/json");
        }
        r.header("x-api-key", self.api_key.clone()).header("anthropic-version", "2023-06-01")
    }

    fn input_schema(schema: &Value, strict: bool) -> Value {
        if !strict {
            return schema.clone();
        }
        schema::process_schema(
            schema,
            &ProcessOptions {
                ensure_additional_properties: true,
                supported_string_types: Some(STRICT_STRING_FORMATS),
                supported_schema_fields: Some(STRICT_FIELDS),
                ..Default::default()
            },
        )
    }

    /// `_get_anthropic_tools_and_tool_choice_or_omit`.
    fn tools(call: &Call, strict_override: Option<bool>) -> Result<(Option<Vec<Value>>, Option<Value>)> {
        let req = &call.req;
        let rf = req.response_format.as_ref();
        let resolved = resolve_tools(req.tools(), req.tool_choice.as_ref(), true)?;
        let mut tools: Vec<Value> = Vec::new();
        for t in resolved.function_tools() {
            let strict = strict_override.unwrap_or(t.strict);
            tools.push(json!({
                "name": t.name,
                "description": t.description,
                "strict": strict,
                "input_schema": Self::input_schema(&t.schema_dict(), strict),
            }));
        }
        if resolved.has_web_search() {
            tools.push(json!({"type": "web_search_20250305", "name": "web_search"}));
        }
        let schema_strict = strict_override.unwrap_or_else(|| rf_strict(rf, false));
        let schema = rf_schema(rf).filter(non_empty_object).map(|s| Self::input_schema(&s, schema_strict));
        let mut schema_tool: Option<String> = None;
        if let Some(schema) = schema.filter(non_empty_object) {
            let name = rf_name(rf);
            tools.push(json!({
                "name": name,
                "description": "Provide the final response to the user",
                "strict": strict_override.unwrap_or_else(|| rf_strict(rf, true)),
                "input_schema": schema,
            }));
            schema_tool = Some(name);
        }
        let mut choice = None;
        if resolved.requires_tool() {
            choice = Some(if resolved.tools.len() == 1 {
                json!({"type": "tool", "name": resolved.tools[0].name()})
            } else {
                json!({"type": "any"})
            });
        } else if let Some(name) = schema_tool {
            choice = Some(if resolved.is_explicit && !resolved.tools.is_empty() {
                json!({"type": "any"})
            } else {
                json!({"type": "tool", "name": name})
            });
        }
        Ok(((!tools.is_empty()).then_some(tools), choice))
    }

    fn content_blocks(parts: &[ContentPart]) -> Vec<Value> {
        parts
            .iter()
            .map(|p| match p {
                ContentPart::Text { text } => json!({"type": "text", "text": text}),
                ContentPart::Image { url: Some(u), .. } => json!({"type": "image", "source": {"type": "url", "url": u}}),
                ContentPart::Image { data, mime_type, .. } => json!({"type": "image", "source": {
                    "type": "base64",
                    "data": crate::types::b64encode(data.as_deref().unwrap_or_default()),
                    "media_type": mime_type,
                }}),
            })
            .collect()
    }

    fn messages(messages: &[Message]) -> Vec<Value> {
        let mut out = Vec::new();
        for m in messages {
            match m {
                Message::System { .. } => {}
                Message::User { content } => {
                    out.push(json!({"role": "user", "content": Self::content_blocks(&content.parts())}));
                }
                Message::Assistant(a) => {
                    let mut blocks = Vec::new();
                    for item in a.thinking.iter().flatten() {
                        if let Some(r) = &item.redacted_content {
                            let data = match r {
                                Redacted::Text(t) => json!(t),
                                Redacted::Bytes(b) => json!(String::from_utf8_lossy(b)),
                            };
                            blocks.push(json!({"type": "redacted_thinking", "data": data}));
                        } else if item.signature.as_deref().is_some_and(|s| !s.is_empty()) && !item.summary.is_empty() {
                            blocks.push(json!({"type": "thinking", "thinking": item.summary.join("\n"), "signature": item.signature}));
                        }
                    }
                    blocks.extend(Self::content_blocks(a.content.as_deref().unwrap_or_default()));
                    for t in &a.tool_calls {
                        blocks.push(json!({"type": "tool_use", "id": t.id, "name": t.name,
                            "input": parse_tool_arguments(t.arguments.as_deref())}));
                    }
                    out.push(json!({"role": "assistant", "content": blocks}));
                }
                Message::Tool { id, content } => {
                    out.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id,
                        "content": crate::types::join_text(content.as_deref().unwrap_or_default()), "is_error": false}]}));
                }
            }
        }
        out
    }

    fn thinking(effort: Option<&ReasoningEffort>) -> Option<Value> {
        let e = effort?;
        if e.effort == Some(Effort::None) || e.tokens == Some(0) {
            return Some(json!({"type": "disabled"}));
        }
        if let Some(t) = e.tokens {
            return Some(json!({"type": "enabled", "budget_tokens": t}));
        }
        Some(json!({"type": "adaptive"}))
    }

    fn output_config(effort: Option<&ReasoningEffort>) -> Option<Value> {
        let level = effort?.effort?;
        let value = match level {
            Effort::None | Effort::Default => return None,
            Effort::Minimal | Effort::Low => "low",
            Effort::Xhigh | Effort::Max => "max",
            Effort::Medium => "medium",
            Effort::High => "high",
        };
        Some(json!({"effort": value}))
    }

    fn body(call: &Call, tools: Option<&Vec<Value>>, choice: Option<&Value>, stream: bool) -> Map<String, Value> {
        let req = &call.req;
        let max_tokens = if call.max_tokens == 0 { 8000 } else { call.max_tokens };
        let system = call.messages.iter().find_map(|m| match m {
            Message::System { content } => Some(content.clone()),
            _ => None,
        });
        let effort = call.effort.as_ref();
        let mut body = Map::new();
        body.insert("max_tokens".to_owned(), json!(max_tokens));
        body.insert("messages".to_owned(), Value::Array(Self::messages(&call.messages)));
        body.insert("model".to_owned(), json!(req.model));
        if let Some(o) = Self::output_config(effort) {
            body.insert("output_config".to_owned(), o);
        }
        if let Some(s) = system {
            body.insert("system".to_owned(), json!(s));
        }
        if let Some(t) = req.temperature {
            body.insert("temperature".to_owned(), json!(t));
        }
        if stream {
            if let Some(t) = tools {
                body.insert("tools".to_owned(), Value::Array(t.clone()));
            }
            if let Some(t) = Self::thinking(effort) {
                body.insert("thinking".to_owned(), t);
            }
            if let Some(c) = choice {
                body.insert("tool_choice".to_owned(), c.clone());
            }
        } else {
            if let Some(t) = Self::thinking(effort) {
                body.insert("thinking".to_owned(), t);
            }
            if let Some(c) = choice {
                body.insert("tool_choice".to_owned(), c.clone());
            }
            if let Some(t) = tools {
                body.insert("tools".to_owned(), Value::Array(t.clone()));
            }
        }
        merge_extra(&mut body, req.extra_body.as_ref());
        if stream {
            body.insert("stream".to_owned(), json!(true));
        }
        body
    }

    async fn post(&self, inner: &Inner, body: &Map<String, Value>, stream: bool) -> Result<HttpResponse> {
        let mut request = self.request("POST", "/v1/messages").json(&Value::Object(body.clone()));
        request = request.timeout(Duration::from_mins(10));
        let _ = stream;
        let response = send_with_retries(inner.transport.as_ref(), request, RetryPolicy::Sdk).await?;
        if response.status >= 400 {
            return Err(anthropic_status_error(&StatusError::read(response).await));
        }
        Ok(response)
    }

    /// Send, retrying once without strict tools when Anthropic rejects them.
    async fn send(&self, inner: &Inner, call: &Call, stream: bool) -> Result<HttpResponse> {
        let (tools, choice) = Self::tools(call, None)?;
        if !stream {
            let max_tokens = if call.max_tokens == 0 { 8000 } else { call.max_tokens };
            #[allow(clippy::cast_precision_loss)]
            let expected = 3600.0 * max_tokens as f64 / 128_000.0;
            if expected > 600.0 || nonstreaming_token_cap(&call.req.model).is_some_and(|cap| max_tokens > cap) {
                return Err(LlmError::value_error(
                    "Streaming is required for operations that may take longer than 10 minutes. See https://github.com/anthropics/anthropic-sdk-python#long-requests for more details",
                ));
            }
        }
        let body = Self::body(call, tools.as_ref(), choice.as_ref(), stream);
        match self.post(inner, &body, stream).await {
            Ok(r) => Ok(r),
            Err(e) => {
                let uses_strict = tools.iter().flatten().any(|t| t.get("strict").is_some_and(py_truthy));
                let lowered = e.message.to_lowercase();
                let retryable = e.status_code == 400
                    && (lowered.contains("compiled grammar is too large") || lowered.contains("does not support strict tools"));
                if !(uses_strict && retryable) {
                    return Err(e);
                }
                let (tools, choice) = Self::tools(call, Some(false))?;
                let body = Self::body(call, tools.as_ref(), choice.as_ref(), stream);
                self.post(inner, &body, stream).await
            }
        }
    }

    pub async fn generate(&self, inner: &Inner, call: Call) -> Result<Response> {
        let response = self.send(inner, &call, false).await?;
        let message = read_json(response).await?;
        let blocks: Vec<Value> = message.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
        let thinking = reasoning_items(&blocks);
        let schema_tool = schema_tool_name(&call);
        let mut text = String::new();
        let mut schema_content = None;
        let mut user_tools = Vec::new();
        for b in &blocks {
            match b.get("type").and_then(Value::as_str) {
                Some("text") => text.push_str(b.get("text").and_then(Value::as_str).unwrap_or("")),
                Some("tool_use") => {
                    let t = ToolCall::new(
                        b.get("id").and_then(Value::as_str).unwrap_or(""),
                        b.get("name").and_then(Value::as_str).unwrap_or(""),
                        Some(crate::pyjson::dumps(b.get("input").unwrap_or(&Value::Null))),
                    );
                    if schema_tool.as_deref() == Some(t.name.as_str()) {
                        schema_content = Some(parse_tool_arguments(t.arguments.as_deref()));
                    } else {
                        user_tools.push(t);
                    }
                }
                _ => {}
            }
        }
        let assistant = AssistantMessage {
            id: None,
            content: content_from_text((!text.is_empty()).then_some(text)),
            thinking: (!thinking.is_empty()).then_some(thinking),
            tool_calls: user_tools.clone(),
        };
        let content = final_content(schema_content, &assistant, &user_tools);
        let duration = call.duration();
        let mut messages = call.messages;
        messages.push(Message::Assistant(assistant.clone()));
        Ok(Response {
            content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls: user_tools,
            usage: response_usage(message.get("usage")),
            duration_seconds: Some(duration),
            finish_reason: None,
        })
    }

    pub async fn stream(&self, inner: Arc<Inner>, call: Call) -> EventStream {
        match self.send(&inner, &call, true).await {
            Ok(response) => {
                let status = response.status;
                let schema_tool = schema_tool_name(&call);
                drive(sse_stream(response.body), AnthropicMachine::new(call, schema_tool, status))
            }
            Err(e) => error_stream(e),
        }
    }

    pub async fn list_models(&self, inner: &Inner) -> Result<Vec<String>> {
        let request = self.request("GET", "/v1/models?limit=100");
        let response = send_with_retries(inner.transport.as_ref(), request, RetryPolicy::Sdk).await?;
        if response.status >= 400 {
            return Err(anthropic_status_error(&StatusError::read(response).await));
        }
        let page = read_json(response).await?;
        let mut items: Vec<Value> = page.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
        // The SDK pager follows `has_more` with `after_id`.
        let mut page = page;
        while page.get("has_more") == Some(&Value::Bool(true)) {
            let Some(last) = page.get("last_id").and_then(Value::as_str) else { break };
            let request = self.request("GET", &format!("/v1/models?limit=100&after_id={last}"));
            let response = send_with_retries(inner.transport.as_ref(), request, RetryPolicy::Sdk).await?;
            if response.status >= 400 {
                return Err(anthropic_status_error(&StatusError::read(response).await));
            }
            page = read_json(response).await?;
            let more = page.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
            if more.is_empty() {
                break;
            }
            items.extend(more);
        }
        Ok(model_ids(&items))
    }
}

fn non_empty_object(v: &Value) -> bool {
    v.as_object().is_some_and(|m| !m.is_empty())
}

fn schema_tool_name(call: &Call) -> Option<String> {
    let rf = call.req.response_format.as_ref();
    rf_schema(rf).filter(non_empty_object).map(|_| rf_name(rf))
}

/// `_anthropic_reasoning_items`.
fn reasoning_items(blocks: &[Value]) -> Vec<ReasoningItem> {
    let mut items = Vec::new();
    for b in blocks {
        match b.get("type").and_then(Value::as_str) {
            Some("thinking") => items.push(ReasoningItem {
                summary: vec![b.get("thinking").and_then(Value::as_str).unwrap_or("").to_owned()],
                signature: b.get("signature").and_then(Value::as_str).map(str::to_owned),
                provider: Some("anthropic".to_owned()),
                raw: Some(dump(b)),
                ..ReasoningItem::default()
            }),
            Some("redacted_thinking") => items.push(ReasoningItem {
                redacted_content: b.get("data").and_then(Value::as_str).map(|s| Redacted::Text(s.to_owned())),
                provider: Some("anthropic".to_owned()),
                raw: Some(dump(b)),
                ..ReasoningItem::default()
            }),
            _ => {}
        }
    }
    items
}

/// Anthropic `_response_usage`.
fn response_usage(usage: Option<&Value>) -> Option<Usage> {
    let raw = dump_map(usage);
    if raw.is_empty() {
        return None;
    }
    let direct = raw.get("input_tokens").and_then(Value::as_i64);
    let creation = raw.get("cache_creation_input_tokens").and_then(Value::as_i64).unwrap_or(0);
    let read = raw.get("cache_read_input_tokens").and_then(Value::as_i64).unwrap_or(0);
    let output = raw.get("output_tokens").and_then(Value::as_i64);
    let input = (direct.is_some() || creation != 0 || read != 0).then(|| direct.unwrap_or(0) + creation + read);
    let total = (input.is_some() || output.is_some()).then(|| input.unwrap_or(0) + output.unwrap_or(0));
    let mut details = raw;
    details.shift_remove("input_tokens");
    details.shift_remove("output_tokens");
    Some(Usage { input_tokens: input, output_tokens: output, total_tokens: total, details, reasoning: None })
}

fn final_content(schema_content: Option<Value>, assistant: &AssistantMessage, user_tools: &[ToolCall]) -> Option<Output> {
    if let Some(v) = schema_content {
        return Some(Output::Json(v));
    }
    if let Some(c) = &assistant.content {
        return Some(Output::Parts(c.clone()));
    }
    if user_tools.is_empty() {
        return Some(Output::Json(json!("")));
    }
    None
}

/// Stream accumulation (`MessageStream` + llmai's event handling).
struct AnthropicMachine {
    call: Call,
    schema_tool: Option<String>,
    http_status: u16,
    spans: Spans,
    text: String,
    thinking_blocks: Vec<String>,
    active_thinking: Option<Vec<String>>,
    active_tool: Option<(String, String)>,
    user_tools: Vec<ToolCall>,
    schema_content: Option<Value>,
    snapshot: Option<Map<String, Value>>,
    blocks: Vec<(Value, String)>,
}

impl AnthropicMachine {
    fn new(call: Call, schema_tool: Option<String>, http_status: u16) -> Self {
        Self {
            call,
            schema_tool,
            http_status,
            spans: Spans::default(),
            text: String::new(),
            thinking_blocks: Vec::new(),
            active_thinking: None,
            active_tool: None,
            user_tools: Vec::new(),
            schema_content: None,
            snapshot: None,
            blocks: Vec::new(),
        }
    }

    fn error(&self, sse: &Sse) -> LlmError {
        let body: Option<Value> = serde_json::from_str(&sse.data).ok();
        let err_msg = match &body {
            Some(b) => py_repr(b),
            None if !sse.data.is_empty() => sse.data.clone(),
            None => format!("Error code: {}", self.http_status),
        };
        let data = match &body {
            Some(Value::Object(m)) if m.contains_key("error") => m.get("error").cloned().unwrap_or(Value::Null),
            Some(b) => b.clone(),
            None => Value::String(sse.data.clone()),
        };
        let message = payload_error_message(&data)
            .or_else(|| body.as_ref().and_then(payload_error_message))
            .unwrap_or_else(|| err_msg.clone());
        let kind = match self.http_status {
            401 | 403 => ErrorKind::Authentication,
            429 => ErrorKind::RateLimit,
            _ => ErrorKind::Llm,
        };
        LlmError::new(kind, self.http_status, message).with_cause(Cause::Status).with_detection(format!("{err_msg} {}", sse.data))
    }
}

impl Machine for AnthropicMachine {
    type Item = Sse;

    #[allow(clippy::too_many_lines)]
    fn on_item(&mut self, sse: Sse, out: &mut Vec<StreamEvent>) -> Result<bool> {
        let event_name = sse.event.clone().unwrap_or_default();
        if event_name == "error" {
            return Err(self.error(&sse));
        }
        let known = matches!(
            event_name.as_str(),
            "message_start" | "message_delta" | "message_stop" | "content_block_start" | "content_block_delta" | "content_block_stop"
        );
        if !known {
            return Ok(true);
        }
        let mut event: Value = serde_json::from_str(&sse.data)
            .map_err(|e| LlmError::llm(500, format!("Expecting value: line {} column {}", e.line(), e.column())))?;
        if let Value::Object(m) = &mut event
            && !m.contains_key("type")
        {
            m.insert("type".to_owned(), json!(event_name));
        }
        let ty = event.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
        let index = event.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok()).unwrap_or(0);
        match ty.as_str() {
            "message_start" => {
                self.snapshot = event.get("message").and_then(Value::as_object).cloned();
            }
            "content_block_start" => {
                let block = event.get("content_block").cloned().unwrap_or(Value::Null);
                self.blocks.push((block.clone(), String::new()));
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") => {
                        self.active_tool = Some((
                            block.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
                            block.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                        ));
                    }
                    Some("thinking") => self.active_thinking = Some(Vec::new()),
                    _ => {}
                }
            }
            "content_block_delta" => {
                let delta = event.get("delta").cloned().unwrap_or(Value::Null);
                let dtype = delta.get("type").and_then(Value::as_str).unwrap_or("");
                // Accumulate the snapshot.
                if let Some((block, buf)) = self.blocks.get_mut(index) {
                    let btype = block.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
                    match dtype {
                        "text_delta" if btype == "text" => append_str(block, "text", delta.get("text")),
                        "thinking_delta" if btype == "thinking" => append_str(block, "thinking", delta.get("thinking")),
                        "signature_delta" if btype == "thinking" => {
                            if let Value::Object(b) = block {
                                b.insert("signature".to_owned(), delta.get("signature").cloned().unwrap_or(Value::Null));
                            }
                        }
                        "input_json_delta" if matches!(btype.as_str(), "tool_use" | "server_tool_use") => {
                            buf.push_str(delta.get("partial_json").and_then(Value::as_str).unwrap_or(""));
                            if !buf.is_empty()
                                && let Value::Object(b) = block
                            {
                                b.insert("input".to_owned(), parse_partial_json(buf));
                            }
                        }
                        _ => {}
                    }
                }
                match dtype {
                    "text_delta" => {
                        let t = delta.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
                        self.text.push_str(&t);
                        if self.schema_tool.is_none() {
                            self.spans.transition(ChunkType::Content, None, out);
                            out.push(StreamEvent::Content { chunk: t });
                        }
                    }
                    "thinking_delta" => {
                        let t = delta.get("thinking").and_then(Value::as_str).unwrap_or("").to_owned();
                        self.active_thinking.get_or_insert_with(Vec::new).push(t.clone());
                        self.spans.transition(ChunkType::Thinking, None, out);
                        out.push(StreamEvent::thinking(t));
                    }
                    "input_json_delta" => {
                        if let Some((name, id)) = self.active_tool.clone().filter(|(n, _)| !n.is_empty()) {
                            if self.schema_tool.as_deref() == Some(name.as_str()) {
                                return Ok(true);
                            }
                            let chunk = delta.get("partial_json").and_then(Value::as_str).unwrap_or("").to_owned();
                            self.spans.transition(ChunkType::Tool, Some(&name), out);
                            let id = if id.is_empty() { name.clone() } else { id };
                            out.push(StreamEvent::Tool { id, tool: Some(name), chunk });
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let block = self.blocks.get(index).map_or(Value::Null, |(b, _)| b.clone());
                match block.get("type").and_then(Value::as_str) {
                    Some("thinking") => {
                        if let Some(parts) = self.active_thinking.take().filter(|p| !p.is_empty()) {
                            self.thinking_blocks.push(parts.concat());
                        }
                        if self.spans.is(ChunkType::Thinking) {
                            self.spans.close_reset(out);
                        }
                    }
                    Some("tool_use") => {
                        let t = ToolCall::new(
                            block.get("id").and_then(Value::as_str).unwrap_or(""),
                            block.get("name").and_then(Value::as_str).unwrap_or(""),
                            Some(crate::pyjson::dumps(block.get("input").unwrap_or(&Value::Null))),
                        );
                        if self.schema_tool.as_deref() == Some(t.name.as_str()) {
                            self.schema_content = Some(parse_tool_arguments(t.arguments.as_deref()));
                        } else {
                            out.push(StreamEvent::ToolComplete {
                                id: t.id.clone(),
                                tool: Some(t.name.clone()),
                                arguments: t.arguments.clone(),
                            });
                            self.user_tools.push(t);
                        }
                        self.active_tool = None;
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(snapshot) = &mut self.snapshot {
                    let usage = event.get("usage").cloned().unwrap_or(Value::Null);
                    let entry = snapshot.entry("usage".to_owned()).or_insert_with(|| json!({}));
                    if let Value::Object(u) = entry {
                        u.insert("output_tokens".to_owned(), usage.get("output_tokens").cloned().unwrap_or(Value::Null));
                        for k in ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens", "server_tool_use"] {
                            if let Some(v) = usage.get(k).filter(|v| !v.is_null()) {
                                u.insert(k.to_owned(), v.clone());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(true)
    }

    fn finish(&mut self, out: &mut Vec<StreamEvent>) -> Result<()> {
        let (usage, final_thinking) = match &self.snapshot {
            Some(s) => {
                let blocks: Vec<Value> = self.blocks.iter().map(|(b, _)| b.clone()).collect();
                (response_usage(s.get("usage")), reasoning_items(&blocks))
            }
            None => (None, Vec::new()),
        };
        let mut collapsed = self.thinking_blocks.clone();
        if let Some(active) = self.active_thinking.as_ref().filter(|a| !a.is_empty()) {
            collapsed.push(active.concat());
        }
        let thinking = if final_thinking.is_empty() {
            let items: Vec<ReasoningItem> = collapsed.into_iter().map(ReasoningItem::summary).collect();
            (!items.is_empty()).then_some(items)
        } else {
            Some(final_thinking)
        };
        let assistant = AssistantMessage {
            id: None,
            content: content_from_text((!self.text.is_empty()).then(|| self.text.clone())),
            thinking,
            tool_calls: self.user_tools.clone(),
        };
        let content = final_content(self.schema_content.take(), &assistant, &self.user_tools);
        self.spans.close(out);
        let mut messages = std::mem::take(&mut self.call.messages);
        messages.push(Message::Assistant(assistant.clone()));
        out.push(StreamEvent::Completion(Box::new(Response {
            content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls: self.user_tools.clone(),
            usage,
            duration_seconds: Some(self.call.duration()),
            finish_reason: None,
        })));
        Ok(())
    }
}

fn append_str(block: &mut Value, key: &str, delta: Option<&Value>) {
    if let Value::Object(b) = block {
        let mut s = b.get(key).and_then(Value::as_str).unwrap_or("").to_owned();
        s.push_str(delta.and_then(Value::as_str).unwrap_or(""));
        b.insert(key.to_owned(), Value::String(s));
    }
}

/// `jiter.from_json(buf, partial_mode=True)`: parse JSON, completing a
/// truncated document (unterminated strings, arrays and objects).
fn parse_partial_json(buf: &str) -> Value {
    if let Ok(v) = serde_json::from_str(buf) {
        return v;
    }
    // Close open strings/containers and drop a dangling key or separator.
    let mut stack: Vec<char> = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for c in buf.chars() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => {
                stack.pop();
            }
            _ => {}
        }
    }
    let mut candidate = buf.to_owned();
    if in_string {
        if escaped {
            candidate.pop();
        }
        candidate.push('"');
    }
    for _ in 0..4 {
        let mut attempt = candidate.trim_end().trim_end_matches(',').to_owned();
        if attempt.ends_with(':') {
            attempt.push_str("null");
        }
        let closed: String = attempt.clone() + &stack.iter().rev().collect::<String>();
        if let Ok(v) = serde_json::from_str(&closed) {
            return v;
        }
        // Drop the last token and retry.
        let cut = attempt.rfind([',', '{', '[']).unwrap_or(0);
        attempt.get(..=cut).unwrap_or_default().clone_into(&mut candidate);
        if cut == 0 {
            break;
        }
    }
    Value::Object(Map::new())
}

#[cfg(test)]
mod tests {
    #[test]
    fn partial_json() {
        for text in ["", " ", ",", "\n,", "\u{e9}", "\u{e9}{", "{\u{e9},"] {
            assert_eq!(super::parse_partial_json(text), serde_json::json!({}), "{text:?}");
        }
        assert_eq!(super::parse_partial_json("{\"a\": [1, \"\u{e9}"), serde_json::json!({"a": [1, "\u{e9}"]}));
    }
}
