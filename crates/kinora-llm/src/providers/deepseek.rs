//! DeepSeek (port of `llmai/deepseek`): OpenAI-compatible chat with the
//! response schema delivered through a "response" tool and DeepSeek's
//! `thinking` switch.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use super::openai::{Flavor, OpenAiClient, PartialTool, read_json, response_usage, sse_json};
use super::{Machine, drive, merge_extra};
use crate::client::{ApiType, Call, EventStream, Inner, error_stream};
use crate::error::{LlmError, Result};
use crate::generation::{Effort, ValidationMode};
use crate::http::{Sse, sse_stream};
use crate::types::{
    AssistantMessage, ChunkType, Message, Output, ReasoningItem, Response, ResponseFormat, Spans, StreamEvent,
    ToolCall, ToolChoice, ToolChoiceMode, Usage, content_from_text, finish_spans, parse_tool_arguments,
    resolve_tools, rf_name, rf_schema, rf_strict, text_from_provider_content,
};

pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com";

pub(crate) struct DeepSeekClient {
    base_url: String,
    chat: OpenAiClient,
}

impl DeepSeekClient {
    pub fn new(api_key: String, base_url: Option<String>) -> Self {
        let base_url = base_url.unwrap_or_else(|| DEFAULT_BASE_URL.to_owned());
        Self { chat: OpenAiClient::new(Flavor::DeepSeek, api_key, base_url.clone(), ApiType::Completions, false), base_url }
    }

    fn supports_strict_tools(&self) -> bool {
        self.base_url.trim_end_matches('/').ends_with("/beta")
    }

    /// `_adapt_tool_choice_for_thinking`.
    fn adapt_tool_choice(call: &Call) -> Option<ToolChoice> {
        let choice = call.req.tool_choice.clone();
        let c = choice.as_ref()?;
        if c.mode != Some(ToolChoiceMode::Required) || call.prepared.capabilities.reasoning.supported() != Some(true) {
            return choice;
        }
        Some(ToolChoice { mode: Some(ToolChoiceMode::Auto), tools: c.tools.clone() })
    }

    fn body(
        &self,
        call: &Call,
        tool_choice: Option<&ToolChoice>,
        field: &str,
        stream: bool,
    ) -> Result<(Map<String, Value>, Option<String>)> {
        let req = &call.req;
        let rf = req.response_format.as_ref();
        let resolved = resolve_tools(req.tools(), tool_choice, false)?;
        let function_tools = resolved.function_tools();
        let mut tools: Vec<Value> = function_tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t.name, "description": t.description, "parameters": t.schema_dict(), "strict": t.strict}})
            })
            .collect();
        let schema = rf_schema(rf);
        let mut schema_tool: Option<String> = None;
        if let Some(schema) = schema.as_ref().filter(|s| s.as_object().is_some_and(|m| !m.is_empty())) {
            let name = rf_name(rf);
            tools.push(json!({"type": "function", "function": {
                "name": name,
                "description": "Provide the final response to the user",
                "parameters": schema,
                "strict": if self.supports_strict_tools() { rf_strict(rf, true) } else { false },
            }}));
            schema_tool = Some(name);
        }
        let mut choice: Option<Value> = None;
        if !tools.is_empty() {
            if resolved.requires_tool() {
                choice = Some(if function_tools.len() == 1 {
                    json!({"type": "function", "function": {"name": function_tools[0].name}})
                } else {
                    json!("required")
                });
            } else if let Some(name) = &schema_tool {
                choice = Some(if resolved.is_explicit && !function_tools.is_empty() {
                    json!("required")
                } else {
                    json!({"type": "function", "function": {"name": name}})
                });
            }
        }
        let response_format = if schema.is_some() { None } else { self.chat.chat_response_format(rf)? };
        let mut extra = req.extra_body.clone().unwrap_or_default();
        if let Some(e) = &call.effort
            && !extra.contains_key("thinking")
        {
            let disabled = e.effort == Some(Effort::None) || e.tokens == Some(0);
            extra.insert("thinking".to_owned(), json!({"type": if disabled { "disabled" } else { "enabled" }}));
        }
        let mut body = Map::new();
        body.insert("messages".to_owned(), Value::Array(self.chat.chat_messages(&call.messages)?));
        body.insert("model".to_owned(), json!(req.model));
        body.insert(field.to_owned(), json!(call.max_tokens));
        if let Some(rf) = response_format {
            body.insert("response_format".to_owned(), rf);
        }
        if stream {
            body.insert("stream".to_owned(), json!(true));
            body.insert("stream_options".to_owned(), json!({"include_usage": true}));
        }
        body.insert("temperature".to_owned(), req.temperature.map_or(Value::Null, |t| json!(t)));
        if let Some(c) = choice {
            body.insert("tool_choice".to_owned(), c);
        }
        if !tools.is_empty() {
            body.insert("tools".to_owned(), Value::Array(tools));
        }
        merge_extra(&mut body, (!extra.is_empty()).then_some(&extra));
        Ok((body, schema_tool))
    }

    async fn open(&self, inner: &Inner, call: &Call, stream: bool) -> Result<(crate::http::HttpResponse, Option<String>)> {
        let choice = Self::adapt_tool_choice(call);
        if choice != call.req.tool_choice && inner.defaults.validation == ValidationMode::Strict {
            return Err(LlmError::configuration(
                "DeepSeek thinking models do not support forced tool_choice; using provider-auto while preserving the selected tools.",
            ));
        }
        let (_, schema_tool) = self.body(call, choice.as_ref(), "max_completion_tokens", stream)?;
        let response = self
            .chat
            .create_chat_with(inner, &call.req.model, |field| self.body(call, choice.as_ref(), field, stream).map(|b| b.0))
            .await?;
        Ok((response, schema_tool))
    }

    pub async fn generate(&self, inner: &Inner, call: Call) -> Result<Response> {
        let (response, schema_tool) = self.open(inner, &call, false).await?;
        let body = read_json(response).await?;
        let Some(choice) = body.get("choices").and_then(Value::as_array).and_then(|c| c.first()) else {
            return Err(LlmError::llm(400, "No content returned from LLM"));
        };
        let message = choice.get("message").and_then(Value::as_object).cloned().unwrap_or_default();
        let thinking = Flavor::DeepSeek.message_thinking(&message);
        let mut schema_content = None;
        let mut user_tools = Vec::new();
        for t in message.get("tool_calls").and_then(Value::as_array).into_iter().flatten() {
            let f = t.get("function");
            let call_ = ToolCall::new(
                t.get("id").and_then(Value::as_str).unwrap_or(""),
                f.and_then(|f| f.get("name")).and_then(Value::as_str).unwrap_or(""),
                f.and_then(|f| f.get("arguments")).and_then(Value::as_str).map(str::to_owned),
            );
            if schema_tool.as_deref() == Some(call_.name.as_str()) {
                schema_content = Some(parse_tool_arguments(call_.arguments.as_deref()));
            } else {
                user_tools.push(call_);
            }
        }
        let text = text_from_provider_content(message.get("content"));
        let assistant = AssistantMessage {
            id: None,
            content: content_from_text(text),
            thinking: (!thinking.is_empty()).then_some(thinking),
            tool_calls: user_tools.clone(),
        };
        let content = deepseek_final_content(&assistant, call.req.response_format.as_ref(), schema_content);
        let duration = call.duration();
        let mut messages = call.messages;
        messages.push(Message::Assistant(assistant.clone()));
        Ok(Response {
            content,
            thinking: assistant.thinking,
            reasoning_state: None,
            messages,
            tool_calls: user_tools,
            usage: response_usage(body.get("usage"), true),
            duration_seconds: Some(duration),
            finish_reason: None,
        })
    }

    pub async fn stream(&self, inner: Arc<Inner>, call: Call) -> EventStream {
        match self.open(&inner, &call, true).await {
            Ok((response, schema_tool)) => drive(sse_stream(response.body), DeepSeekMachine::new(call, schema_tool)),
            Err(e) => error_stream(e),
        }
    }

    pub async fn list_models(&self, inner: &Inner) -> Result<Vec<String>> {
        self.chat.list_models(inner).await
    }
}

/// DeepSeek `_final_content`.
fn deepseek_final_content(a: &AssistantMessage, rf: Option<&ResponseFormat>, schema_content: Option<Value>) -> Option<Output> {
    if let Some(v) = schema_content {
        return Some(Output::Json(v));
    }
    let text = a.content.as_deref().map(crate::types::join_text);
    if let Some(t) = text.as_deref().filter(|t| !t.is_empty())
        && rf.is_some_and(ResponseFormat::is_json)
        && let Ok(v) = serde_json::from_str::<Value>(t)
    {
        return Some(Output::Json(v));
    }
    if matches!(rf, Some(ResponseFormat::Text))
        && let Some(t) = text
    {
        return Some(Output::Json(Value::String(t)));
    }
    a.content.clone().map(Output::Parts)
}

struct DsTool {
    partial: PartialTool,
    emitted: usize,
}

struct DeepSeekMachine {
    call: Call,
    schema_tool: Option<String>,
    spans: Spans,
    content: String,
    thinking: String,
    tools: HashMap<i64, DsTool>,
    order: Vec<i64>,
    usage: Option<Usage>,
}

impl DeepSeekMachine {
    fn new(call: Call, schema_tool: Option<String>) -> Self {
        Self {
            call,
            schema_tool,
            spans: Spans::default(),
            content: String::new(),
            thinking: String::new(),
            tools: HashMap::new(),
            order: Vec::new(),
            usage: None,
        }
    }
}

impl Machine for DeepSeekMachine {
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
        let delta = choice.get("delta").and_then(Value::as_object).cloned().unwrap_or_default();
        if let Some(t) = Flavor::DeepSeek.delta_thinking(&delta) {
            self.thinking.push_str(&t);
            self.spans.transition(ChunkType::Thinking, None, out);
            out.push(StreamEvent::thinking(t));
        }
        if let Some(c) = text_from_provider_content(delta.get("content")).filter(|c| !c.is_empty()) {
            self.content.push_str(&c);
            if self.schema_tool.is_none() {
                self.spans.transition(ChunkType::Content, None, out);
                out.push(StreamEvent::Content { chunk: c });
            }
        }
        let Some(Value::Array(calls)) = delta.get("tool_calls") else { return Ok(true) };
        for tc in calls {
            let index = tc.get("index").and_then(Value::as_i64).unwrap_or(0);
            let current = self.tools.entry(index).or_insert_with(|| {
                self.order.push(index);
                DsTool { partial: PartialTool { arguments: Some(String::new()), ..PartialTool::default() }, emitted: 0 }
            });
            if let Some(id) = tc.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                current.partial.id = Some(id.to_owned());
            }
            let function = tc.get("function");
            if let Some(n) = function.and_then(|f| f.get("name")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                current.partial.name = Some(n.to_owned());
            }
            if let Some(a) = function.and_then(|f| f.get("arguments")).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                current.partial.arguments.get_or_insert_with(String::new).push_str(a);
            }
            let Some(name) = current.partial.name.clone() else { continue };
            let args = current.partial.arguments.clone().unwrap_or_default();
            if current.emitted >= args.len() {
                continue;
            }
            let chunk = args[current.emitted..].to_owned();
            current.emitted = args.len();
            if self.schema_tool.as_deref() == Some(name.as_str()) {
                self.content.push_str(&chunk);
                self.spans.transition(ChunkType::Content, None, out);
                out.push(StreamEvent::Content { chunk });
                continue;
            }
            let id = current.partial.id.clone().unwrap_or_else(|| name.clone());
            self.spans.transition(ChunkType::Tool, Some(&name), out);
            out.push(StreamEvent::Tool { id, tool: Some(name), chunk });
        }
        Ok(true)
    }

    fn finish(&mut self, out: &mut Vec<StreamEvent>) -> Result<()> {
        let mut schema_content = None;
        let mut user_tools = Vec::new();
        for i in &self.order {
            let Some(t) = self.tools.get(i) else { continue };
            let Some(name) = t.partial.name.clone() else { continue };
            let args = t.partial.arguments.clone().filter(|a| !a.is_empty());
            let call_ = ToolCall::new(t.partial.id.clone().unwrap_or_else(|| name.clone()), name, args);
            if self.schema_tool.as_deref() == Some(call_.name.as_str()) {
                schema_content = Some(parse_tool_arguments(call_.arguments.as_deref()));
            } else {
                user_tools.push(call_);
            }
        }
        let assistant = AssistantMessage {
            id: None,
            content: content_from_text((!self.content.is_empty()).then(|| self.content.clone())),
            thinking: (!self.thinking.is_empty()).then(|| {
                vec![ReasoningItem { summary: vec![self.thinking.clone()], provider: Some("deepseek".into()), ..Default::default() }]
            }),
            tool_calls: user_tools.clone(),
        };
        finish_spans(&self.spans, &user_tools, out);
        let content = deepseek_final_content(&assistant, self.call.req.response_format.as_ref(), schema_content);
        let mut messages = std::mem::take(&mut self.call.messages);
        messages.push(Message::Assistant(assistant.clone()));
        out.push(StreamEvent::Completion(Box::new(Response {
            content,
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
