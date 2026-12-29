//! `services/chat/service.py` (`PresentationChatService`).

use std::sync::LazyLock;

use kinora_llm::{AssistantMessage, ContentPart, LlmTool, Message, Response, StreamEvent, ToolCall};
use regex::Regex;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;

use crate::auth::principal::Owner;
use crate::chat::budget::{self, ChatContextBudget, CONTEXT_ERROR_DETAIL, TRUNCATED_ERROR_DETAIL};
use crate::chat::history::{self, Resource};
use crate::chat::memory::ChatMemory;
use crate::chat::repairs::ui_context_message;
use crate::chat::tools::ChatTools;
use crate::chat::{attachments, mem0, prompts, py};
use crate::error::ApiError;
use crate::generation::{GenError, GenResult};
use crate::llm::ResolvedLlm;
use crate::llm::errors::{LlmCallError, handle_llm_client_exceptions};
use crate::llm::utils::{LlmUtilError, extract_text, get_generate_kwargs, stream_generate_events};
use crate::py::{collapse_ws, py_isspace, py_len, py_prefix, py_str, py_strip, py_truthy};
use crate::pyjson::dumps_unicode;
use crate::state::AppState;

const MAX_TOOL_ROUNDS: usize = 40;
const MAX_CHAT_ATTACHMENT_CONTEXT_CHARS: usize = 6000;
const MAX_CHAT_ATTACHMENT_FILE_CHARS: usize = 3000;
const NO_RESPONSE: &str = "I could not generate a response for that request.";

static DOCUMENT_CONTENT_INTENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(read|extract|parse|analy[sz]e|summari[sz]e|review|reference|cite|quote|compare|content|from|data|numbers?|metrics?|table|chart|outline|presentation|create|generate|build|draft|write|convert)\b|\bbased\s+on\b|\baccording\s+to\b|\buse\s+(?:the\s+)?(?:attached|provided|this)\s+(?:document|pdf|file|attachment)\b",
    )
    .expect("regex")
});
static DIRECT_FILE_PLACEMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(place|put|insert|attach|display|show|move|resize|position|replace|add)\b").expect("regex")
});

/// `ChatAttachment`.
#[derive(Debug, Clone)]
pub struct ChatAttachment {
    pub name: String,
    pub file_path: String,
}

/// `ChatTurnResult`.
#[derive(Debug, Clone)]
pub struct ChatTurnResult {
    pub conversation_id: uuid::Uuid,
    pub response_text: String,
    pub tool_calls: Vec<String>,
}

impl ChatTurnResult {
    /// `ChatMessageResponse.model_dump(mode="json")`.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "conversation_id": self.conversation_id.hyphenated().to_string(),
            "response": self.response_text,
            "tool_calls": self.tool_calls,
        })
    }
}

/// One `stream_reply` event.
#[derive(Debug, Clone)]
pub enum ChatEvent {
    Status(String),
    Trace(Value),
    Chunk(String),
    Complete(ChatTurnResult),
}

fn attachment_display_name(a: &ChatAttachment) -> String {
    let name = py_strip(&a.name);
    if !name.is_empty() {
        return name.to_owned();
    }
    let base = py_strip(a.file_path.rsplit(crate::temp_files::is_path_syntax).next().unwrap_or(""));
    if base.is_empty() { "attachment".into() } else { base.to_owned() }
}

fn trim_attachment_text(text: &str, limit: usize) -> String {
    let value = py_strip(text);
    if py_len(value) <= limit {
        return value.to_owned();
    }
    format!("{}\n[Attachment truncated]", py_prefix(value, limit).trim_end_matches(py_isspace))
}

fn should_parse_attachments(message: &str, attachments: &[ChatAttachment]) -> bool {
    if attachments.is_empty() {
        return false;
    }
    let stripped = ui_context_message(message).unwrap_or(message);
    let text = py_strip(stripped);
    if text.is_empty() || DOCUMENT_CONTENT_INTENT.is_match(text) {
        return true;
    }
    !DIRECT_FILE_PLACEMENT.is_match(text)
}

fn compose_user_message(message: &str, attachment_context: &str) -> String {
    const MARKER: &str = "\nUser message:";
    if attachment_context.is_empty() {
        return message.to_owned();
    }
    if message.starts_with("UI context:")
        && let Some(i) = message.find(MARKER)
    {
        return format!(
            "{}\n{attachment_context}\n{}",
            message[..i].trim_end_matches(py_isspace),
            message[i..].trim_start_matches(py_isspace)
        );
    }
    format!("{attachment_context}\n\nUser message: {message}")
}

fn persisted_user_message(message: &str, attachments: &[ChatAttachment]) -> String {
    let stripped = ui_context_message(message).unwrap_or(message);
    let display = if stripped.is_empty() { message } else { stripped };
    if attachments.is_empty() {
        return display.to_owned();
    }
    let names: Vec<String> = attachments.iter().map(attachment_display_name).collect();
    format!("{display}\n\nAttached files: {}", names.join(", "))
}

fn summarize_model_note(chunks: &[String]) -> String {
    let text = chunks.concat();
    let text = py_strip(&text);
    if text.is_empty() || text == "{}" || text == "[]" {
        return String::new();
    }
    let compact = collapse_ws(text);
    if matches!(compact.to_lowercase().as_str(), "start" | "end") {
        return String::new();
    }
    if py_len(&compact) > 600 {
        return format!("{}...", py_prefix(&compact, 600).trim_end_matches(py_isspace));
    }
    compact
}

const FOCUS_TOOLS: [&str; 13] = [
    "getSlideAtIndex",
    "addNewSlide",
    "addNewSlideLayout",
    "saveSlide",
    "updateSlide",
    "deleteSlide",
    "addElement",
    "updateElement",
    "deleteElement",
    "addComponent",
    "createComponent",
    "updateComponent",
    "deleteComponent",
];

fn target_slide_indices(payload: &serde_json::Map<String, Value>) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    for key in ["target_slide_indices", "targetSlideIndices", "target_indices", "targetIndices", "slide_indices", "slideIndices", "indices"] {
        for c in payload.get(key).and_then(Value::as_array).into_iter().flatten() {
            if let Some(i) = c.as_i64().filter(|_| c.is_i64() || c.is_u64()) {
                let i = i.max(0);
                if !out.contains(&i) {
                    out.push(i);
                }
            }
        }
    }
    out
}

fn focus(payload: &serde_json::Map<String, Value>, index: Option<i64>) -> Option<Value> {
    let mut f = serde_json::Map::new();
    if let Some(i) = index {
        let i = i.max(0);
        f.insert("slide_index".into(), json!(i));
        f.insert("slide_number".into(), json!(i + 1));
    }
    let pick = |a: &str, b: &str| {
        payload
            .get(a)
            .filter(|v| py_truthy(v))
            .or_else(|| payload.get(b))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    if let Some(c) = pick("componentId", "component_id") {
        f.insert("component_id".into(), json!(c));
    }
    if let Some(p) = pick("elementPath", "element_path") {
        f.insert("element_path".into(), json!(p));
    }
    let targets = target_slide_indices(payload);
    if !targets.is_empty() {
        f.insert("target_slide_numbers".into(), json!(targets.iter().map(|i| i + 1).collect::<Vec<_>>()));
        f.insert("target_slide_indices".into(), json!(targets));
        // Keep upstream key order: indices before numbers.
        let numbers = f.shift_remove("target_slide_numbers");
        if let Some(n) = numbers {
            f.insert("target_slide_numbers".into(), n);
        }
    }
    (!f.is_empty()).then_some(Value::Object(f))
}

fn int_of(v: Option<&Value>) -> Option<i64> {
    v.filter(|v| v.is_i64() || v.is_u64()).and_then(Value::as_i64)
}

/// `_tool_focus_from_arguments`.
fn focus_from_arguments(tool: &str, arguments: Option<&str>) -> Option<Value> {
    if !FOCUS_TOOLS.contains(&tool) {
        return None;
    }
    let text = arguments.filter(|a| !a.is_empty()).unwrap_or("{}");
    let parsed = py::loads_lenient(text).ok()?;
    let m = parsed.as_object()?;
    // Upstream reads `componentId or component_id` (snake-case key only
    // when the camel-case one is missing/falsy).
    let mut normalized = m.clone();
    if !m.get("componentId").is_some_and(py_truthy) {
        normalized.remove("componentId");
    }
    if !m.get("elementPath").is_some_and(py_truthy) {
        normalized.remove("elementPath");
    }
    focus(&normalized, int_of(m.get("index")))
}

/// `_tool_focus_from_result`.
fn focus_from_result(tool: &str, result: &Value) -> Option<Value> {
    if !FOCUS_TOOLS.contains(&tool) || !result.get("ok").is_some_and(py_truthy) {
        return None;
    }
    let r = result.get("result")?.as_object()?;
    let index = int_of(r.get("resolved_index"))
        .or_else(|| int_of(r.get("index")))
        .or_else(|| int_of(r.get("slide").and_then(|s| s.get("index"))));
    let mut only = serde_json::Map::new();
    for k in ["component_id", "element_path"] {
        if let Some(v) = r.get(k) {
            only.insert(k.into(), v.clone());
        }
    }
    for k in ["target_slide_indices", "targetSlideIndices", "target_indices", "targetIndices", "slide_indices", "slideIndices", "indices"] {
        if let Some(v) = r.get(k) {
            only.insert(k.into(), v.clone());
        }
    }
    focus(&only, index)
}

/// `_tool_start_message`.
fn tool_start_message(tool: &str) -> String {
    match tool {
        "addOutline" => "Adding an outline slide",
        "updateOutline" => "Updating the outline slide",
        "deleteOutline" => "Deleting the outline slide",
        "addNewSlide" => "Adding a blank slide",
        "addNewSlideLayout" => "Adding slide from layout",
        "getTemplateSummary" => "Reading template summary",
        "getSmartPresentationContext" => "Reading Smart deck design context",
        "readSourceDocuments" => "Reading source documents",
        "searchSlide" => "Searching relevant slides",
        "getSlideAtIndex" => "Opening the requested slide",
        "getAvailableLayouts" => "Checking available layouts",
        "getContentSchemaFromLayoutId" => "Reading layout content schema",
        "generateAssets" => "Generating slide assets",
        "saveSlide" => "Saving the slide",
        "updateSlide" => "Updating the slide",
        "deleteSlide" => "Deleting the slide",
        "addElement" => "Adding slide element",
        "updateElement" => "Updating slide element",
        "deleteElement" => "Removing slide element",
        "addComponent" => "Adding slide component",
        "createComponent" => "Creating slide component",
        "updateComponent" => "Updating slide component",
        "deleteComponent" => "Removing slide component",
        other => return format!("Running {other}"),
    }
    .to_owned()
}

fn nonempty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(py_strip).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// `_build_tool_limit_fallback`.
fn tool_limit_fallback(results: &[Value]) -> String {
    for entry in results.iter().rev() {
        if !entry.get("ok").is_some_and(py_truthy) {
            continue;
        }
        if let Some(m) = nonempty_str(entry.get("result").and_then(|r| r.get("message"))) {
            return m;
        }
    }
    "I completed several tool operations but could not finalize the response within the tool limit. Please ask a follow-up and I will continue.".into()
}

/// `_summarize_tool_result`.
fn summarize_tool_result(tool: &str, result: &Value) -> String {
    if !result.get("ok").is_some_and(py_truthy) {
        if let Some(error) = nonempty_str(result.get("error")) {
            if let Some(g) = result.get("recovery").and_then(|r| r.get("guidance")).and_then(Value::as_array).and_then(|g| g.first()) {
                let first = py_str(g);
                let first = py_strip(&first);
                if !first.is_empty() {
                    return format!("{tool} failed: {error} Recovery: {first}");
                }
            }
            return format!("{tool} failed: {error}");
        }
        return format!("{tool} failed.");
    }
    if let Some(r) = result.get("result").filter(|r| r.is_object()) {
        if let Some(m) = nonempty_str(r.get("message")) {
            return m;
        }
        if let Some(n) = nonempty_str(r.get("note")) {
            return n;
        }
        if let Some(c) = r.get("count").filter(|c| c.is_i64() || c.is_u64()) {
            return format!("{tool} returned {c} result(s).");
        }
        if let Some(found) = r.get("found").and_then(Value::as_bool) {
            return if found { format!("{tool} found requested data.") } else { format!("{tool} did not find matching data.") };
        }
    }
    format!("{tool} completed.")
}

fn output_text(r: &Response) -> Option<String> {
    r.content.as_ref().and_then(extract_text).filter(|t| !t.is_empty())
}

/// `_append_sanitized_assistant_tool_turn`.
fn assistant_tool_turn(text: Option<String>, calls: Vec<ToolCall>) -> Message {
    Message::Assistant(AssistantMessage {
        content: text.filter(|t| !t.is_empty()).map(|t| vec![ContentPart::text(t)]),
        tool_calls: calls,
        ..AssistantMessage::default()
    })
}

fn tool_message(id: &str, result: &Value) -> Message {
    Message::Tool { id: id.to_owned(), content: Some(vec![ContentPart::text(dumps_unicode(result))]) }
}

fn llm_error(e: LlmCallError, codex: bool) -> GenError {
    match e {
        LlmCallError::Http(a) => GenError::Http(a),
        other @ LlmCallError::Provider(_) => handle_llm_client_exceptions(other, codex).into(),
    }
}

/// `PresentationChatService`.
pub struct ChatService {
    state: AppState,
    owner: Owner,
    presentation_id: uuid::Uuid,
    conversation_id: Option<uuid::Uuid>,
    presentation_type: &'static str,
    tools: ChatTools,
}

struct Turn {
    conversation_id: uuid::Uuid,
    messages: Vec<Message>,
    persisted_user_message: String,
}

/// An error once nobody listens any more: the user clicked Stop or left. A step that has begun is
/// finished, so that no slide is left half done.
fn still_wanted(tx: &UnboundedSender<ChatEvent>) -> GenResult<()> {
    if tx.is_closed() { Err(GenError::Cancelled) } else { Ok(()) }
}

impl ChatService {
    #[must_use]
    pub fn new(state: AppState, owner: Owner, presentation_id: uuid::Uuid, conversation_id: Option<uuid::Uuid>, smart: bool) -> Self {
        let presentation_type = if smart { "smart" } else { "standard" };
        let memory = ChatMemory { state: state.clone(), owner, presentation_id, presentation_type };
        Self { state, owner, presentation_id, conversation_id, presentation_type, tools: ChatTools::new(memory) }
    }

    fn resource(&self) -> Resource {
        Resource::Presentation(self.presentation_id)
    }

    /// `_build_attachment_context`.
    async fn attachment_context(&self, message: &str, attachments: &[ChatAttachment], language: Option<&str>) -> GenResult<(String, String)> {
        if attachments.is_empty() {
            return Ok((String::new(), String::new()));
        }
        if !should_parse_attachments(message, attachments) {
            let mut lines = vec![
                "UI context: the user attached document file(s), but this request appears to place or reference the file rather than read its contents. Use only the file names unless the user asks to read, extract, summarize, or build from them.".to_owned(),
            ];
            lines.extend(attachments.iter().enumerate().map(|(i, a)| format!("Document {}: {}", i + 1, attachment_display_name(a))));
            return Ok((lines.join("\n"), String::new()));
        }
        // Like DocumentsLoader, every path is resolved before any is read.
        for a in attachments {
            crate::temp_files::resolve(&self.state.config.temp_dir, self.owner, &a.file_path, true)?;
        }
        let mut documents = Vec::new();
        for a in attachments {
            documents.push(attachments::load_document_api(&self.state, self.owner, &a.file_path, language).await?);
        }
        let mut lines = vec![
            "UI context: the user attached parsed document(s) to this chat request. Use this content when the user asks to read, extract, summarize, or build slide/chart/data content from attachments.".to_owned(),
        ];
        let mut memory_lines = Vec::new();
        let mut remaining = MAX_CHAT_ATTACHMENT_CONTEXT_CHARS;
        for (i, a) in attachments.iter().enumerate() {
            if remaining == 0 {
                lines.push("[Additional attachment content omitted]".into());
                break;
            }
            let name = attachment_display_name(a);
            let parsed = documents.get(i).map_or("", String::as_str);
            let trimmed = trim_attachment_text(parsed, MAX_CHAT_ATTACHMENT_FILE_CHARS.min(remaining));
            lines.push(format!("Document {} ({name}):\n{trimmed}", i + 1));
            memory_lines.push(format!("Document {} ({name}):\n{trimmed}", i + 1));
            remaining = remaining.saturating_sub(py_len(&trimmed));
        }
        Ok((lines.join("\n"), py_strip(&memory_lines.join("\n\n")).to_owned()))
    }

    /// `_prepare_turn_context`.
    async fn prepare_turn(&self, message: &str, attachments: &[ChatAttachment]) -> GenResult<Turn> {
        if py_strip(message).is_empty() {
            return Err(ApiError::http(400, "Message is required").into());
        }
        let Some(presentation) = crate::presentations::get(&self.state.db, self.owner, self.presentation_id).await? else {
            return Err(ApiError::http(404, "Presentation not found").into());
        };
        if presentation.generation_mode != self.presentation_type {
            return Err(ApiError::http(400, "Presentation type does not match the stored generation mode.").into());
        }
        let (attachment_context, attachment_memory) =
            self.attachment_context(message, attachments, Some(presentation.language.as_str())).await?;
        let conversation_id = self.conversation_id.unwrap_or_else(uuid::Uuid::new_v4);
        let history = history::load_history(&self.state.db, self.owner, &self.resource(), conversation_id).await?;
        let normalized = ui_context_message(message).unwrap_or(message);
        let names: Vec<String> = attachments.iter().map(attachment_display_name).collect();
        let first = if normalized.is_empty() { message } else { normalized };
        let names = names.join(" ");
        let query: Vec<&str> = [first, names.as_str()].into_iter().map(py_strip).filter(|p| !p.is_empty()).collect();
        let query = query.join(" ");
        let presentation_memory = mem0::presentation_retrieve_context(self.presentation_id, &query).await;
        let chat_memory = history::retrieve_semantic_context(&self.resource(), conversation_id, &query).await;
        if !attachment_memory.is_empty() {
            mem0::presentation_store_document_text(self.presentation_id, &attachment_memory).await;
        }
        let mut messages = vec![Message::system(prompts::build_system_prompt(&presentation_memory, &chat_memory, self.presentation_type))];
        for (role, content) in history {
            if content.is_empty() {
                continue;
            }
            match role.as_str() {
                "user" => messages.push(Message::User { content: ui_context_message(&content).unwrap_or(&content).to_owned().into() }),
                "assistant" => messages.push(Message::Assistant(AssistantMessage::text(content))),
                _ => {}
            }
        }
        messages.push(Message::User { content: compose_user_message(message, &attachment_context).into() });
        Ok(Turn { conversation_id, messages, persisted_user_message: persisted_user_message(message, attachments) })
    }

    async fn persist(&self, conversation_id: uuid::Uuid, user_message: &str, response: String, tool_calls: Vec<String>) -> GenResult<ChatTurnResult> {
        let stripped = ui_context_message(user_message).unwrap_or(user_message);
        let user = if stripped.is_empty() { user_message } else { stripped };
        history::store_turn(&self.state.db, self.owner, &self.resource(), conversation_id, user, &response, &tool_calls).await?;
        Ok(ChatTurnResult { conversation_id, response_text: response, tool_calls })
    }

    async fn resolve(&self) -> GenResult<(ResolvedLlm, String, Vec<LlmTool>, ChatContextBudget, bool)> {
        let llm = crate::llm::resolve_configured_llm(&self.state, false).await.map_err(|e| llm_error(e, false))?;
        let codex = llm.provider == crate::llm::provider::LlmProvider::Codex;
        let model = llm.model.clone().unwrap_or_default();
        let tools = self.tools.llm_tools();
        let budget = ChatContextBudget::from_client(&llm, &model).await.map_err(|e| llm_error(e, codex))?;
        Ok((llm, model, tools, budget, codex))
    }

    /// `_generate_budgeted` (non-streaming).
    async fn generate_budgeted(
        llm: &ResolvedLlm,
        model: &str,
        messages: &[Message],
        tools: Option<&[LlmTool]>,
        budget: &mut ChatContextBudget,
        codex: bool,
    ) -> GenResult<Response> {
        let no_tools: Vec<LlmTool> = Vec::new();
        let tool_list = tools.unwrap_or(&no_tools);
        let mut previous: Option<budget::Prepared> = None;
        for attempt in 0..2 {
            let prepared = budget.prepare(messages, tool_list)?;
            if previous.as_ref() == Some(&prepared) {
                return Err(budget::http_422(CONTEXT_ERROR_DETAIL).into());
            }
            previous = Some(prepared.clone());
            let req = get_generate_kwargs(llm, model, prepared.messages.clone(), Some(prepared.max_tokens), tools.map(<[LlmTool]>::to_vec), None, None);
            match llm.client.generate(&req).await {
                Ok(response) => {
                    budget::validate_completion(Some(&response), prepared.max_tokens)?;
                    return Ok(response);
                }
                Err(e) => {
                    let text = budget::error_text(&e);
                    if budget::is_context_overflow(&text) {
                        if attempt == 0 {
                            budget.learn_overflow(&text, &prepared.messages, tool_list);
                            continue;
                        }
                        return Err(budget::http_422(CONTEXT_ERROR_DETAIL).into());
                    }
                    return Err(llm_error(LlmCallError::from(&e), codex));
                }
            }
        }
        Err(budget::http_422(CONTEXT_ERROR_DETAIL).into())
    }

    /// `_generate_budgeted(stream=True)`: content chunks go to `tx` as they arrive.
    async fn stream_budgeted(
        llm: &ResolvedLlm,
        model: &str,
        messages: &[Message],
        tools: &[LlmTool],
        budget: &mut ChatContextBudget,
        codex: bool,
        tx: &UnboundedSender<ChatEvent>,
    ) -> GenResult<(Option<Response>, Vec<String>, Vec<String>)> {
        let mut previous: Option<budget::Prepared> = None;
        for attempt in 0..2 {
            let prepared = budget.prepare(messages, tools)?;
            if previous.as_ref() == Some(&prepared) {
                return Err(budget::http_422(CONTEXT_ERROR_DETAIL).into());
            }
            previous = Some(prepared.clone());
            let req = get_generate_kwargs(llm, model, prepared.messages.clone(), Some(prepared.max_tokens), Some(tools.to_vec()), None, None);
            let mut completion: Option<Response> = None;
            let mut content: Vec<String> = Vec::new();
            let mut thinking: Vec<String> = Vec::new();
            let result = {
                let (completion, content, thinking) = (&mut completion, &mut content, &mut thinking);
                let reply = stream_generate_events(llm, req, None, |event| {
                    match event {
                        StreamEvent::Content { chunk } => {
                            if !chunk.is_empty() {
                                content.push(chunk.clone());
                                let _ = tx.send(ChatEvent::Chunk(chunk));
                            }
                        }
                        StreamEvent::Thinking { chunk, .. } => {
                            if !chunk.is_empty() {
                                thinking.push(chunk);
                            }
                        }
                        StreamEvent::Completion(r) => *completion = Some(*r),
                        _ => {}
                    }
                    Box::pin(async {})
                });
                tokio::select! {
                    result = reply => result,
                    () = tx.closed() => return Err(GenError::Cancelled),
                }
            };
            match result {
                Ok(()) => {
                    let Some(done) = completion else { return Err(budget::http_422(TRUNCATED_ERROR_DETAIL).into()) };
                    budget::validate_completion(Some(&done), prepared.max_tokens)?;
                    return Ok((Some(done), content, thinking));
                }
                Err(LlmUtilError::Cancelled) => return Err(GenError::Cancelled),
                Err(LlmUtilError::Http(a)) => return Err(GenError::Http(a)),
                Err(LlmUtilError::Llm(e)) => {
                    let text = budget::error_text(&e);
                    if budget::is_context_overflow(&text) {
                        if attempt == 0 && content.is_empty() && thinking.is_empty() {
                            budget.learn_overflow(&text, &prepared.messages, tools);
                            continue;
                        }
                        return Err(budget::http_422(CONTEXT_ERROR_DETAIL).into());
                    }
                    return Err(llm_error(LlmCallError::from(&e), codex));
                }
            }
        }
        Err(budget::http_422(CONTEXT_ERROR_DETAIL).into())
    }

    /// `_try_final_response_without_tools`.
    async fn final_without_tools(llm: &ResolvedLlm, model: &str, messages: &[Message], budget: &mut ChatContextBudget, codex: bool) -> Option<String> {
        if let Ok(r) = Self::generate_budgeted(llm, model, messages, None, budget, codex).await {
            output_text(&r)
        } else {
            tracing::warn!("Final no-tool synthesis call failed");
            None
        }
    }

    /// `generate_reply`.
    pub async fn generate_reply(&mut self, message: &str, attachments: &[ChatAttachment]) -> GenResult<ChatTurnResult> {
        self.tools.set_turn_context(message);
        let turn = self.prepare_turn(message, attachments).await?;
        let (llm, model, tools, mut budget, codex) = self.resolve().await?;
        let mut messages = turn.messages;
        let mut called: Vec<String> = Vec::new();
        let mut last_results: Vec<Value> = Vec::new();
        let mut response_text: Option<String> = None;
        for _ in 0..MAX_TOOL_ROUNDS {
            let response = Self::generate_budgeted(&llm, &model, &messages, Some(&tools), &mut budget, codex).await?;
            if response.tool_calls.is_empty() {
                response_text = Some(output_text(&response).unwrap_or_else(|| NO_RESPONSE.into()));
                break;
            }
            called.extend(response.tool_calls.iter().map(|c| c.name.clone()));
            messages.push(assistant_tool_turn(output_text(&response), response.tool_calls.clone()));
            last_results.clear();
            for call in &response.tool_calls {
                let result = self.tools.execute_tool_call(call).await;
                messages.push(tool_message(&call.id, &result));
                last_results.push(result);
            }
        }
        let text = if let Some(t) = response_text {
            t
        } else {
            tracing::warn!("Max tool rounds reached in chat flow");
            match Self::final_without_tools(&llm, &model, &messages, &mut budget, codex).await {
                Some(t) => t,
                None => tool_limit_fallback(&last_results),
            }
        };
        self.persist(turn.conversation_id, &turn.persisted_user_message, text, called).await
    }

    /// `stream_reply`: events go to `tx`; the error (if any) is returned.
    #[allow(clippy::too_many_lines)]
    pub async fn stream_reply(&mut self, message: &str, attachments: &[ChatAttachment], tx: &UnboundedSender<ChatEvent>) -> GenResult<()> {
        self.tools.set_turn_context(message);
        let _ = tx.send(ChatEvent::Status("Reading deck context".into()));
        let turn = self.prepare_turn(message, attachments).await?;
        let (llm, model, tools, mut budget, codex) = self.resolve().await?;
        let mut messages = turn.messages;
        let mut called: Vec<String> = Vec::new();
        let mut last_results: Vec<Value> = Vec::new();
        let mut response_text: Option<String> = None;
        for round in 1..=MAX_TOOL_ROUNDS {
            still_wanted(tx)?;
            let (completion, content, thinking) = Self::stream_budgeted(&llm, &model, &messages, &tools, &mut budget, codex, tx).await?;
            let note = summarize_model_note(&thinking);
            if !note.is_empty() {
                let _ = tx.send(ChatEvent::Trace(json!({"kind": "model_note", "round": round, "status": "info", "message": note})));
            }
            let calls = completion.as_ref().map(|c| c.tool_calls.clone()).unwrap_or_default();
            if !calls.is_empty() {
                let names: Vec<String> = calls.iter().map(|c| c.name.clone()).collect();
                called.extend(names.iter().cloned());
                let _ = tx.send(ChatEvent::Trace(json!({
                    "kind": "tool_plan",
                    "round": round,
                    "tools": names,
                    "message": format!("Using tools: {}", names.join(", ")),
                })));
                messages.push(assistant_tool_turn(completion.as_ref().and_then(output_text), calls.clone()));
                last_results.clear();
                for call in &calls {
                    still_wanted(tx)?;
                    let mut start = json!({
                        "kind": "tool_call",
                        "round": round,
                        "tool": call.name,
                        "status": "start",
                        "message": tool_start_message(&call.name),
                    });
                    if let (Some(Value::Object(f)), Some(s)) = (focus_from_arguments(&call.name, call.arguments.as_deref()), start.as_object_mut()) {
                        s.extend(f);
                    }
                    let _ = tx.send(ChatEvent::Trace(start));
                    let result = self.tools.execute_tool_call(call).await;
                    let ok = result.get("ok").is_some_and(py_truthy);
                    let mut done = json!({
                        "kind": "tool_call",
                        "round": round,
                        "tool": call.name,
                        "status": if ok { "success" } else { "error" },
                        "message": summarize_tool_result(&call.name, &result),
                    });
                    if let (Some(Value::Object(f)), Some(d)) = (focus_from_result(&call.name, &result), done.as_object_mut()) {
                        d.extend(f);
                    }
                    let _ = tx.send(ChatEvent::Trace(done));
                    messages.push(tool_message(&call.id, &result));
                    last_results.push(result);
                }
                continue;
            }
            let mut text = content.concat();
            if text.is_empty()
                && let Some(t) = completion.as_ref().and_then(output_text)
            {
                text = t;
            }
            if text.is_empty() {
                text = NO_RESPONSE.into();
            }
            if content.is_empty() {
                let _ = tx.send(ChatEvent::Chunk(text.clone()));
            }
            response_text = Some(text);
            break;
        }
        let text = if let Some(t) = response_text {
            t
        } else {
            tracing::warn!("Max tool rounds reached in chat stream flow");
            let _ = tx.send(ChatEvent::Trace(json!({
                "kind": "limit",
                "message": "Reached tool-call limit before final answer; attempting best-effort summary.",
            })));
            let _ = tx.send(ChatEvent::Status("Finalizing response".into()));
            let t = match Self::final_without_tools(&llm, &model, &messages, &mut budget, codex).await {
                Some(t) => t,
                None => tool_limit_fallback(&last_results),
            };
            let _ = tx.send(ChatEvent::Chunk(t.clone()));
            t
        };
        let _ = tx.send(ChatEvent::Status("Saving chat".into()));
        let result = self.persist(turn.conversation_id, &turn.persisted_user_message, text, called).await?;
        let _ = tx.send(ChatEvent::Complete(result));
        Ok(())
    }
}
