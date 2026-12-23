//! `services/chat/context_budget.py`: request-local context budgeting.
//! Never changes persisted history or truncates edit JSON.

use presenton_llm::{GenerateRequest, LlmError, LlmTool, Message, Response, Tool};
use serde_json::{Map, Value, json};

use crate::chat::py;
use crate::error::ApiError;
use crate::llm::configured::ResolvedLlm;
use crate::py::{py_len, py_prefix, py_truthy};
use crate::pyjson::dumps_unicode;

pub const CONTEXT_ERROR_DETAIL: &str = "The AI editor could not fit this request within the model's context window. \
Try a smaller edit or a model with a larger context window. For a custom deployment, set LLM_CONTEXT_WINDOW to its \
deployed token limit.";
pub const TRUNCATED_ERROR_DETAIL: &str = "The AI response was incomplete, so edits from that response were not applied. \
Try a smaller edit or increase Max output tokens in Advanced Settings. Earlier successful edits in this turn are still saved.";

/// `HTTPException(422, detail)`; `api_error_payload` derives the code
/// (`context_window_exceeded` / `provider_response_incomplete`) from it.
#[must_use]
pub fn http_422(detail: &str) -> ApiError {
    ApiError::http(422, detail)
}

/// `model_dump(exclude_none=True)` of an llmai message, as `_json_value`
/// sees it. Assistant text parts are plain strings in the chat flow.
fn message_value(m: &Message) -> Value {
    match m {
        Message::System { content } => json!({"role": "system", "content": content}),
        Message::User { content } => {
            let content = match content {
                presenton_llm::types::Content::Text(t) => Value::String(t.clone()),
                presenton_llm::types::Content::Parts(p) => serde_json::to_value(p).unwrap_or(Value::Null),
            };
            json!({"role": "user", "content": content})
        }
        Message::Assistant(a) => {
            let mut out = Map::new();
            out.insert("role".into(), json!("assistant"));
            if let Some(id) = &a.id {
                out.insert("id".into(), json!(id));
            }
            if let Some(content) = &a.content {
                out.insert(
                    "content".into(),
                    Value::Array(
                        content
                            .iter()
                            .map(|p| match p {
                                presenton_llm::ContentPart::Text { text } => Value::String(text.clone()),
                                other @ presenton_llm::ContentPart::Image { .. } => serde_json::to_value(other).unwrap_or(Value::Null),
                            })
                            .collect(),
                    ),
                );
            }
            let calls: Vec<Value> = a
                .tool_calls
                .iter()
                .map(|c| {
                    let mut t = Map::new();
                    t.insert("id".into(), json!(c.id));
                    t.insert("name".into(), json!(c.name));
                    if let Some(args) = &c.arguments {
                        t.insert("arguments".into(), json!(args));
                    }
                    Value::Object(t)
                })
                .collect();
            out.insert("tool_calls".into(), Value::Array(calls));
            Value::Object(out)
        }
        Message::Tool { id, content } => {
            let mut out = Map::new();
            out.insert("role".into(), json!("tool"));
            out.insert("id".into(), json!(id));
            if let Some(content) = content {
                out.insert("content".into(), serde_json::to_value(content).unwrap_or(Value::Null));
            }
            Value::Object(out)
        }
    }
}

fn tool_value(t: &LlmTool) -> Value {
    match t {
        LlmTool::Function(t) => json!({
            "name": t.name,
            "description": t.description,
            "strict": t.strict,
            "input_schema": t.schema_dict(),
        }),
        LlmTool::WebSearch => json!({"type": "web_search"}),
    }
}

/// `_request_bytes`.
fn request_bytes(messages: &[Message], tools: &[LlmTool]) -> usize {
    let payload = json!({
        "messages": messages.iter().map(message_value).collect::<Vec<_>>(),
        "tools": tools.iter().map(tool_value).collect::<Vec<_>>(),
    });
    dumps_unicode(&payload).len()
}

/// `_error_text` (lowercased).
#[must_use]
pub fn error_text(e: &LlmError) -> String {
    format!("{} {}", e.message, e.detection_text).to_lowercase()
}

/// `is_context_overflow`.
#[must_use]
pub fn is_context_overflow(text: &str) -> bool {
    [
        "context_length_exceeded",
        "maximum context length",
        "prompt is too long",
        "input_too_long",
        "exceeds the context window",
        "exceed context window",
        "exceeds the available context",
        "input token count exceeds",
    ]
    .iter()
    .any(|m| text.contains(m))
}

/// `validate_completion`.
pub fn validate_completion(completion: Option<&Response>, max_tokens: i64) -> Result<(), ApiError> {
    let Some(c) = completion else { return Err(http_422(TRUNCATED_ERROR_DETAIL)) };
    let reason = c.finish_reason.as_deref().unwrap_or("").to_lowercase();
    let output_tokens = c.usage.as_ref().and_then(|u| u.output_tokens);
    let exhausted = reason.is_empty() && output_tokens.is_some_and(|o| o >= max_tokens);
    if matches!(reason.as_str(), "length" | "max_tokens" | "max_output_tokens") || exhausted {
        return Err(http_422(TRUNCATED_ERROR_DETAIL));
    }
    for call in &c.tool_calls {
        let text = call.arguments.as_deref().unwrap_or("{}");
        let text = if text.is_empty() { "{}" } else { text };
        let is_object = py::json_error(text).is_none()
            && crate::llm::utils::dirtyjson::loads(text).is_some_and(|v| v.is_object());
        if !is_object {
            return Err(http_422(TRUNCATED_ERROR_DETAIL));
        }
    }
    Ok(())
}

const RECEIPT_ELEMENT_KEYS: [&str; 4] = ["path", "component_id", "type", "name"];
const RECEIPT_MAX_ELEMENTS: usize = 50;

fn receipt(content: Option<&Vec<presenton_llm::ContentPart>>, tool_name: &str) -> Value {
    let text: String = content.map(|c| presenton_llm::types::join_text(c)).unwrap_or_default();
    let payload = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({}));
    let mut result = payload.get("result").cloned();
    let mut out = Map::new();
    out.insert("tool".into(), json!(tool_name));
    out.insert("ok".into(), payload.get("ok").cloned().filter(|_| payload.is_object()).unwrap_or(Value::Null));
    if let Some(Value::Object(r)) = &result
        && let Some(Value::Object(slide)) = r.get("slide")
    {
        let mut merged: Map<String, Value> = r.iter().filter(|(k, _)| k.as_str() != "slide").map(|(k, v)| (k.clone(), v.clone())).collect();
        for (k, v) in slide {
            merged.insert(k.clone(), v.clone());
        }
        result = Some(Value::Object(merged));
    }
    if let Some(Value::Object(r)) = &result {
        for key in ["message", "index", "slide_number", "slide_id", "component_id", "element_path", "saved", "updated", "added", "deleted"] {
            match r.get(key) {
                Some(Value::String(s)) if key == "message" && py_len(s) > 240 => {
                    out.insert(key.into(), json!(format!("{}...", py_prefix(s, 240))));
                }
                Some(v @ (Value::String(_) | Value::Bool(_))) => {
                    out.insert(key.into(), v.clone());
                }
                Some(v @ Value::Number(n)) if !n.is_f64() => {
                    out.insert(key.into(), v.clone());
                }
                _ => {}
            }
        }
        let summary = match r.get("ui_summary") {
            Some(Value::Object(s)) => s,
            _ => r,
        };
        if let Some(Value::Array(elements)) = summary.get("elements") {
            let kept: Vec<Value> = elements
                .iter()
                .take(RECEIPT_MAX_ELEMENTS)
                .filter_map(Value::as_object)
                .filter(|e| e.get("path").is_some_and(py_truthy))
                .map(|e| {
                    Value::Object(
                        RECEIPT_ELEMENT_KEYS
                            .iter()
                            .filter_map(|k| e.get(*k).filter(|v| !v.is_null()).map(|v| ((*k).to_owned(), v.clone())))
                            .collect(),
                    )
                })
                .collect();
            out.insert("elements".into(), Value::Array(kept));
            if let Some(next) = summary.get("next_offset").filter(|v| !v.is_null()) {
                out.insert("next_offset".into(), next.clone());
            }
        }
    }
    Value::Object(out)
}

/// `_compact_one`: drop the oldest compactable part of the history.
fn compact_one(messages: &mut Vec<Message>) -> bool {
    let is_user = |m: &Message| matches!(m, Message::User { .. });
    let is_system = |m: &Message| matches!(m, Message::System { .. });
    let latest_user = messages.iter().rposition(is_user).unwrap_or(0);
    let old_users: Vec<usize> = messages[..latest_user].iter().enumerate().filter(|(_, m)| is_user(m)).map(|(i, _)| i).collect();
    if let Some(&start) = old_users.first() {
        let end = old_users.get(1).copied().unwrap_or(latest_user);
        let kept: Vec<Message> = messages[start..end].iter().filter(|m| is_system(m)).cloned().collect();
        messages.splice(start..end, kept);
        return true;
    }
    if messages[..latest_user].iter().any(|m| !is_system(m)) {
        let kept: Vec<Message> = messages[..latest_user].iter().filter(|m| is_system(m)).cloned().collect();
        messages.splice(..latest_user, kept);
        return true;
    }
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for (start, m) in messages.iter().enumerate() {
        let Message::Assistant(a) = m else { continue };
        if a.tool_calls.is_empty() {
            continue;
        }
        let mut end = start + 1;
        while end < messages.len() && matches!(messages[end], Message::Tool { .. }) {
            end += 1;
        }
        let expected: std::collections::HashSet<&str> = a.tool_calls.iter().map(|c| c.id.as_str()).collect();
        let actual: Vec<&str> = messages[start + 1..end]
            .iter()
            .filter_map(|m| if let Message::Tool { id, .. } = m { Some(id.as_str()) } else { None })
            .collect();
        let actual_set: std::collections::HashSet<&str> = actual.iter().copied().collect();
        if actual.len() == expected.len() && actual_set == expected {
            groups.push((start, end));
        }
    }
    if groups.len() < 2 {
        return false;
    }
    let (start, end) = groups[0];
    let Message::Assistant(a) = &messages[start] else { return false };
    let names: std::collections::HashMap<String, String> = a.tool_calls.iter().map(|c| (c.id.clone(), c.name.clone())).collect();
    let receipts: Vec<Value> = messages[start + 1..end]
        .iter()
        .filter_map(|m| match m {
            Message::Tool { id, content } => Some(receipt(content.as_ref(), names.get(id).map_or("", String::as_str))),
            _ => None,
        })
        .collect();
    let text = format!(
        "Earlier tool results (already executed; do not repeat successful edits). Full JSON omitted for space; element \
         paths and ids below are still valid unless the slide was changed since. Use them directly and read a single \
         target by elementPath or componentId only when its full content is needed: {}",
        dumps_unicode(&Value::Array(receipts))
    );
    messages.splice(start..end, [Message::Assistant(presenton_llm::AssistantMessage::text(text))]);
    true
}

/// `ChatContextBudget`.
#[derive(Debug, Clone)]
pub struct ChatContextBudget {
    pub context_window: i64,
    pub output_limit: i64,
    pub minimum_output: i64,
    pub tokens_per_byte: f64,
    pub margin: i64,
}

/// The prepared request: the (possibly compacted) messages and `max_tokens`.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub messages: Vec<Message>,
    pub max_tokens: i64,
}

impl ChatContextBudget {
    /// `ChatContextBudget.from_client`.
    pub async fn from_client(llm: &ResolvedLlm, model: &str) -> Result<Self, crate::llm::errors::LlmCallError> {
        let mut req = GenerateRequest::new(model, Vec::new());
        req.tools = Some(vec![LlmTool::Function(Tool::new("_", "", json!({})))]);
        let prepared = llm.client.prepare_generation(&req).await.map_err(|e| crate::llm::errors::LlmCallError::from(&e))?;
        let override_text = llm.context_window_override.as_deref().unwrap_or("").trim().to_owned();
        let window = if override_text.is_empty() {
            llm.context_window.filter(|w| *w > 0).unwrap_or_else(|| {
                presenton_llm::models::get_context_window(model, Some(llm.client.provider_name()), 32768)
            })
        } else {
            match override_text.parse::<i64>() {
                Ok(w) if w > 0 => w,
                _ => return Err(ApiError::http(400, "LLM_CONTEXT_WINDOW must be a positive integer.").into()),
            }
        };
        let reasoning = prepared.reasoning.get_budget_tokens().unwrap_or(0);
        let max_out = prepared.max_output_tokens;
        let minimum = max_out.min(1024).max(if reasoning > 0 { reasoning + 512 } else { 0 });
        if minimum > max_out {
            return Err(ApiError::http(
                400,
                "Max output tokens must leave room for an answer after the configured reasoning token budget.",
            )
            .into());
        }
        Ok(Self { context_window: window, output_limit: max_out, minimum_output: minimum, tokens_per_byte: 1.0 / 3.0, margin: 1024 })
    }

    fn remaining(&self, messages: &[Message], tools: &[LlmTool], margin: i64) -> i64 {
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let estimate = (request_bytes(messages, tools) as f64 * self.tokens_per_byte).ceil() as i64;
        self.context_window - estimate - margin
    }

    /// `prepare`.
    pub fn prepare(&self, messages: &[Message], tools: &[LlmTool]) -> Result<Prepared, ApiError> {
        let mut working = messages.to_vec();
        let margin = self.margin.max(self.context_window / 20);
        let mut available = self.remaining(&working, tools, margin);
        while available < self.output_limit && compact_one(&mut working) {
            available = self.remaining(&working, tools, margin);
        }
        if available < self.minimum_output {
            return Err(http_422(CONTEXT_ERROR_DETAIL));
        }
        Ok(Prepared { messages: working, max_tokens: self.output_limit.min(available) })
    }

    /// `learn_overflow`.
    pub fn learn_overflow(&mut self, text: &str, messages: &[Message], tools: &[LlmTool]) {
        let limit_re = regex::Regex::new(r"(?:maximum context length(?: is| of)?|max_model_len[=:]?|context window(?: is| of)?)\s*([\d,]+)")
            .expect("valid regex");
        let limit = limit_re
            .captures(text)
            .and_then(|c| c[1].replace(',', "").parse::<i64>().ok())
            .filter(|l| *l > 0);
        if let Some(limit) = limit {
            self.context_window = self.context_window.min(limit);
        } else {
            self.context_window = (self.context_window * 3 / 4).max(1);
        }
        self.output_limit = self.minimum_output.max(self.output_limit / 2);
        let actual_re = regex::Regex::new(r"messages resulted in\s*([\d,]+)\s*tokens|([\d,]+)\s+in the messages").expect("valid regex");
        if let Some(c) = actual_re.captures(text) {
            let raw = c.get(1).or_else(|| c.get(2)).map_or("", |m| m.as_str()).replace(',', "");
            if let Ok(actual) = raw.parse::<f64>() {
                #[allow(clippy::cast_precision_loss)]
                let bytes = request_bytes(messages, tools).max(1) as f64;
                self.tokens_per_byte = self.tokens_per_byte.max(actual / bytes);
            }
        }
    }
}
