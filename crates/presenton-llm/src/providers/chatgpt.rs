//! ChatGPT (Codex subscription) transport over the Responses API (port of
//! `llmai/chatgpt`, plus Presenton's `CatalogChatGPTClient` adjustments).
//!
//! Access token, account id and per-model capability overrides are plain
//! inputs; obtaining and refreshing them is the caller's job.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::openai::{
    ResponsesMachine, collect_completion, responses_assistant_items, responses_content, responses_reasoning,
    responses_tools, sdk_status_error, tool_text,
};
use super::{drive, join_url, merge_extra};
use crate::client::{Call, EventStream, Inner, error_stream};
use crate::error::{LlmError, Result};
use crate::http::{HttpRequest, RetryPolicy, StatusError, send_with_retries, sse_stream};
use crate::types::{Message, Response, ResponseFormat, resolve_tools};

pub const DEFAULT_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";
const DEFAULT_INSTRUCTIONS: &str = "Follow the prompt";
const MODELS_CLIENT_VERSIONS: [&str; 2] = ["99.0.0", "0.0.0"];

pub(crate) struct ChatGptClient {
    token: String,
    base_url: String,
    account_id: Option<String>,
    pub session_id: String,
    parallel_tool_calls: Option<bool>,
    supports_reasoning_summary: Option<bool>,
}

impl ChatGptClient {
    pub fn new(
        token: String,
        base_url: Option<String>,
        account_id: Option<String>,
        session_id: Option<String>,
        parallel_tool_calls: Option<bool>,
        supports_reasoning_summary: Option<bool>,
    ) -> Self {
        Self {
            token,
            base_url: base_url.unwrap_or_else(|| DEFAULT_BASE_URL.to_owned()),
            account_id,
            session_id: session_id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            parallel_tool_calls,
            supports_reasoning_summary,
        }
    }

    fn request(&self, method: &'static str, path: &str) -> HttpRequest {
        let mut r = HttpRequest::new(method, join_url(&self.base_url, path)).header("accept", "application/json");
        if method == "POST" {
            r = r.header("content-type", "application/json");
        }
        r = r
            .header("authorization", format!("Bearer {}", self.token))
            .header("openai-beta", "responses=experimental")
            .header("originator", "pi")
            .header("x-opencode-session", self.session_id.clone());
        if let Some(a) = &self.account_id {
            r = r.header("chatgpt-account-id", a.clone());
        }
        r.timeout(Duration::from_secs(120))
    }

    fn body(&self, call: &Call) -> Result<Map<String, Value>> {
        let req = &call.req;
        let mut extra = Map::new();
        extra.insert("store".to_owned(), json!(false));
        extra.insert("include".to_owned(), json!(["reasoning.encrypted_content"]));
        extra.insert("parallel_tool_calls".to_owned(), json!(true));
        merge_extra(&mut extra, req.extra_body.as_ref());
        if req.response_format.is_none() && !extra.contains_key("text") {
            extra.insert("text".to_owned(), json!({"verbosity": "medium"}));
        }
        let resolved = resolve_tools(req.tools(), req.tool_choice.as_ref(), true)?;
        let (tools, tool_choice) = responses_tools(&resolved, |t| Ok(t.schema_dict()))?;
        let (mut reasoning, extra) = responses_reasoning(call.effort.as_ref(), Some(&extra), true);
        let include_ids = !extra.as_ref().is_some_and(|e| e.get("store") == Some(&Value::Bool(false)));
        let mut input = Vec::new();
        for m in &call.messages {
            match m {
                Message::System { .. } => {}
                Message::User { content } => {
                    input.push(json!({"type": "message", "role": "user", "content": responses_content(&content.parts())}));
                }
                Message::Assistant(a) => input.extend(responses_assistant_items(
                    a,
                    include_ids,
                    "ChatGPT conversation history does not support assistant image content",
                )?),
                Message::Tool { id, content } => {
                    input.push(json!({"type": "function_call_output", "call_id": id, "output": tool_text(content.as_deref())}));
                }
            }
        }
        let systems: Vec<&str> = call
            .messages
            .iter()
            .filter_map(|m| match m {
                Message::System { content } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        let instructions = if systems.is_empty() { DEFAULT_INSTRUCTIONS.to_owned() } else { systems.join("\n\n") };
        let text = match &req.response_format {
            Some(rf @ ResponseFormat::JsonSchema { .. }) => Some(json!({"format": {
                "type": "json_schema",
                "name": rf.name_or_default(),
                "schema": rf.schema().unwrap_or_else(|| json!({})),
                "strict": rf.strict_or(true),
            }})),
            Some(ResponseFormat::JsonObject) => Some(json!({"format": {"type": "json_object"}})),
            Some(ResponseFormat::Text) => Some(json!({"format": {"type": "text"}})),
            None => None,
        };
        // CatalogChatGPTClient adjustments.
        let mut extra = extra;
        if let Some(p) = self.parallel_tool_calls {
            extra.get_or_insert_with(Map::new).insert("parallel_tool_calls".to_owned(), json!(p));
        }
        if self.supports_reasoning_summary == Some(false)
            && let Some(Value::Object(r)) = &mut reasoning
        {
            r.shift_remove("summary");
            if r.is_empty() {
                reasoning = None;
            }
        }
        let mut body = Map::new();
        body.insert("input".to_owned(), Value::Array(input));
        body.insert("instructions".to_owned(), json!(instructions));
        body.insert("model".to_owned(), json!(req.model));
        if let Some(r) = reasoning {
            body.insert("reasoning".to_owned(), r);
        }
        body.insert("stream".to_owned(), json!(true));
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

    pub async fn stream(&self, inner: Arc<Inner>, call: Call) -> EventStream {
        let body = match self.body(&call) {
            Ok(b) => b,
            Err(e) => return error_stream(e),
        };
        let request = self.request("POST", "/responses").json(&Value::Object(body));
        match send_with_retries(inner.transport.as_ref(), request, RetryPolicy::Sdk).await {
            Ok(r) if r.status >= 400 => error_stream(sdk_status_error(&StatusError::read(r).await)),
            Ok(r) => drive(sse_stream(r.body), ResponsesMachine::new(call, "chatgpt", true)),
            Err(e) => error_stream(e),
        }
    }

    pub async fn generate(&self, inner: &Arc<Inner>, call: Call) -> Result<Response> {
        let stream = self.stream(inner.clone(), call).await;
        let completion = collect_completion(stream).await?;
        let mut r = completion.ok_or_else(|| LlmError::llm(500, "No completion returned from streamed ChatGPT response"))?;
        r.finish_reason = None;
        Ok(r)
    }

    pub async fn list_models(&self, inner: &Inner) -> Result<Vec<String>> {
        let mut last_error = None;
        for version in MODELS_CLIENT_VERSIONS {
            let request = self.request("GET", &format!("/models?client_version={version}"));
            let response = send_with_retries(inner.transport.as_ref(), request, RetryPolicy::Sdk).await?;
            if response.status >= 400 {
                last_error = Some(sdk_status_error(&StatusError::read(response).await));
                continue;
            }
            let payload: Value = serde_json::from_slice(&response.bytes().await?).unwrap_or(Value::Null);
            let ids = listed_model_ids(&payload);
            if !ids.is_empty() {
                return Ok(ids);
            }
        }
        match last_error {
            Some(e) => Err(e),
            None => Ok(Vec::new()),
        }
    }
}

/// `chatgpt_listed_model_ids`: listed slugs in catalog priority order.
#[must_use]
pub fn listed_model_ids(payload: &Value) -> Vec<String> {
    let Some(Value::Array(entries)) = payload.get("models") else { return Vec::new() };
    let mut ranked: Vec<(f64, usize, String)> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Value::Object(e) = entry else { continue };
        let Some(slug) = e.get("slug").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        if e.get("visibility").map_or("list", |v| v.as_str().unwrap_or("\u{0}")) != "list" {
            continue;
        }
        let rank = match e.get("priority") {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::INFINITY),
            _ => f64::INFINITY,
        };
        ranked.push((rank, index, slug.to_owned()));
    }
    ranked.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut out: Vec<String> = Vec::new();
    for (_, _, slug) in ranked {
        if !out.contains(&slug) {
            out.push(slug);
        }
    }
    out
}
