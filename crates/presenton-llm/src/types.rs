//! Messages, tools, response formats and results (port of
//! `llmai/shared/{messages,tools,response_formats,responses}.py`).
//!
//! The serde representation matches llmai's pydantic `model_dump()` (field
//! names and order; bytes as base64), so persisted chat history and token
//! estimates computed from dumps stay compatible.

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{LlmError, Result};

pub(crate) mod b64 {
    use base64::Engine as _;
    use serde::{Deserialize, Deserializer, Serializer};

    #[allow(clippy::ref_option)] // serde `with` signature
    pub fn serialize<S: Serializer>(v: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(bytes) => s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        let v: Option<String> = Option::deserialize(d)?;
        v.map(|s| {
            base64::engine::general_purpose::STANDARD
                .decode(s.as_bytes())
                .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(s.as_bytes()))
                .map_err(serde::de::Error::custom)
        })
        .transpose()
    }
}

/// `TextContentPart` / `ImageContentPart`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ContentPart {
    Text {
        text: String,
    },
    Image {
        url: Option<String>,
        #[serde(with = "b64", default)]
        data: Option<Vec<u8>>,
        mime_type: Option<String>,
    },
}

impl ContentPart {
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// An image by URL (http(s), data:, gs://, s3://).
    #[must_use]
    pub fn image_url(url: impl Into<String>, mime_type: Option<String>) -> Self {
        Self::Image { url: Some(url.into()), data: None, mime_type }
    }

    /// Inline image bytes (a MIME type is required, as in llmai).
    #[must_use]
    pub fn image_data(data: Vec<u8>, mime_type: impl Into<String>) -> Self {
        Self::Image { url: None, data: Some(data), mime_type: Some(mime_type.into()) }
    }

    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            Self::Image { .. } => None,
        }
    }

    #[must_use]
    pub fn is_image(&self) -> bool {
        matches!(self, Self::Image { .. })
    }

    /// `ImageContentPart` validation: exactly one of url/data, and a MIME
    /// type with data.
    pub fn validate(&self) -> Result<()> {
        if let Self::Image { url, data, mime_type } = self {
            if url.is_some() == data.is_some() {
                return Err(LlmError::value_error("Image content requires exactly one of url or data"));
            }
            if data.is_some() && mime_type.as_deref().is_none_or(str::is_empty) {
                return Err(LlmError::value_error("mime_type is required when image data is provided"));
            }
        }
        Ok(())
    }
}

/// A message's content: a plain string or a list of parts (llmai accepts
/// both and normalises strings to one text part).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    Text(String),
    Parts(Vec<ContentPart>),
}

impl Content {
    /// `normalize_content_parts`.
    #[must_use]
    pub fn parts(&self) -> Vec<ContentPart> {
        match self {
            Self::Text(t) => vec![ContentPart::text(t.clone())],
            Self::Parts(p) => p.clone(),
        }
    }

    /// Concatenated text of all text parts.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::Text(t) => t.clone(),
            Self::Parts(p) => join_text(p),
        }
    }
}

impl From<&str> for Content {
    fn from(s: &str) -> Self {
        Self::Text(s.to_owned())
    }
}

impl From<String> for Content {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

impl From<Vec<ContentPart>> for Content {
    fn from(p: Vec<ContentPart>) -> Self {
        Self::Parts(p)
    }
}

/// Concatenate the text parts.
#[must_use]
pub fn join_text(parts: &[ContentPart]) -> String {
    parts.iter().filter_map(ContentPart::as_text).collect()
}

/// `AssistantReasoningItem.redacted_content` (`str | bytes`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Redacted {
    Text(String),
    Bytes(Vec<u8>),
}

/// `AssistantReasoningItem`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ReasoningItem {
    pub id: Option<String>,
    #[serde(default)]
    pub summary: Vec<String>,
    pub encrypted_content: Option<String>,
    pub signature: Option<String>,
    pub redacted_content: Option<Redacted>,
    pub provider: Option<String>,
    /// Provider-native block, replayed verbatim by some providers
    /// (OpenRouter `reasoning_details`, Bedrock `reasoningContent`). Not
    /// serialised (pydantic `exclude=True`).
    #[serde(skip)]
    pub raw: Option<Value>,
}

impl ReasoningItem {
    #[must_use]
    pub fn summary(text: impl Into<String>) -> Self {
        Self { summary: vec![text.into()], ..Self::default() }
    }

    fn is_opaque(&self) -> bool {
        self.encrypted_content.as_deref().is_some_and(|s| !s.is_empty())
            || self.signature.as_deref().is_some_and(|s| !s.is_empty())
            || match &self.redacted_content {
                Some(Redacted::Text(t)) => !t.is_empty(),
                Some(Redacted::Bytes(b)) => !b.is_empty(),
                None => false,
            }
            || self.raw.as_ref().is_some_and(|r| r.as_object().is_none_or(|m| !m.is_empty()))
    }
}

/// `AssistantToolCall`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Option<String>,
    #[serde(with = "b64", default)]
    pub thought_signature: Option<Vec<u8>>,
}

impl ToolCall {
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: Option<String>) -> Self {
        Self { id: id.into(), name: name.into(), arguments, thought_signature: None }
    }
}

/// `AssistantMessage`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct AssistantMessage {
    pub id: Option<String>,
    pub content: Option<Vec<ContentPart>>,
    pub thinking: Option<Vec<ReasoningItem>>,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
}

impl AssistantMessage {
    /// `content_from_text`.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self { content: Some(vec![ContentPart::text(text)]), ..Self::default() }
    }
}

/// A conversation message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum Message {
    System {
        content: String,
    },
    User {
        content: Content,
    },
    Assistant(AssistantMessage),
    /// `ToolResponseMessage`: the result of the tool call with this id.
    Tool {
        id: String,
        content: Option<Vec<ContentPart>>,
    },
}

impl Message {
    #[must_use]
    pub fn system(content: impl Into<String>) -> Self {
        Self::System { content: content.into() }
    }

    #[must_use]
    pub fn user(content: impl Into<Content>) -> Self {
        Self::User { content: content.into() }
    }

    #[must_use]
    pub fn tool(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self::Tool { id: id.into(), content: Some(vec![ContentPart::text(text)]) }
    }

    /// Validate image parts (pydantic validation at construction in llmai).
    pub fn validate(&self) -> Result<()> {
        let parts: Vec<ContentPart> = match self {
            Self::User { content } => content.parts(),
            Self::Assistant(a) => a.content.clone().unwrap_or_default(),
            Self::Tool { content, .. } => content.clone().unwrap_or_default(),
            Self::System { .. } => Vec::new(),
        };
        parts.iter().try_for_each(ContentPart::validate)
    }
}

/// `Tool`: a function the model may call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub strict: bool,
    /// JSON schema of the arguments (`None` = `{}`).
    #[serde(rename = "schema")]
    pub schema: Option<Value>,
}

impl Tool {
    #[must_use]
    pub fn new(name: impl Into<String>, description: impl Into<String>, schema: Value) -> Self {
        Self { name: name.into(), description: description.into(), strict: false, schema: Some(schema) }
    }

    /// `get_schema_as_dict`.
    #[must_use]
    pub fn schema_dict(&self) -> Value {
        schema_as_dict(self.schema.as_ref())
    }
}

/// `get_schema_as_dict` for an optional dict schema.
#[must_use]
pub fn schema_as_dict(schema: Option<&Value>) -> Value {
    match schema {
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Object(Map::new()),
    }
}

/// `Tool | WebSearchTool`.
#[derive(Debug, Clone, PartialEq)]
pub enum LlmTool {
    Function(Tool),
    /// The provider-hosted web search tool.
    WebSearch,
}

pub const WEB_SEARCH_TOOL_NAME: &str = "web_search";

impl LlmTool {
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Function(t) => &t.name,
            Self::WebSearch => WEB_SEARCH_TOOL_NAME,
        }
    }
}

impl From<Tool> for LlmTool {
    fn from(t: Tool) -> Self {
        Self::Function(t)
    }
}

/// `ToolChoiceMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolChoiceMode {
    #[default]
    Auto,
    Required,
}

/// `ToolChoice` (`{"mode": ..., "tools": [...]}`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolChoice {
    pub mode: Option<ToolChoiceMode>,
    pub tools: Option<Vec<String>>,
}

impl ToolChoice {
    #[must_use]
    pub fn required(tools: &[&str]) -> Self {
        Self { mode: Some(ToolChoiceMode::Required), tools: Some(tools.iter().map(|s| (*s).to_owned()).collect()) }
    }

    #[must_use]
    pub fn auto(tools: &[&str]) -> Self {
        Self { mode: Some(ToolChoiceMode::Auto), tools: Some(tools.iter().map(|s| (*s).to_owned()).collect()) }
    }

    /// A Python dict with no keys is falsy (`not tool_choice`).
    fn is_empty(&self) -> bool {
        self.mode.is_none() && self.tools.is_none()
    }
}

/// `ResolvedToolChoice`.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedTools<'a> {
    pub tools: Vec<&'a LlmTool>,
    pub mode: ToolChoiceMode,
    pub is_explicit: bool,
}

impl<'a> ResolvedTools<'a> {
    pub fn function_tools(&self) -> Vec<&'a Tool> {
        self.tools
            .iter()
            .filter_map(|t| match t {
                LlmTool::Function(f) => Some(f),
                LlmTool::WebSearch => None,
            })
            .collect()
    }

    pub fn has_web_search(&self) -> bool {
        self.tools.iter().any(|t| matches!(t, LlmTool::WebSearch))
    }

    pub fn requires_tool(&self) -> bool {
        self.mode == ToolChoiceMode::Required && !self.tools.is_empty()
    }
}

/// `resolve_tools` followed by `filter_resolved_tools_for_provider`.
pub(crate) fn resolve_tools<'a>(
    tools: &'a [LlmTool],
    choice: Option<&ToolChoice>,
    supports_web_search: bool,
) -> Result<ResolvedTools<'a>> {
    let mut by_name: Vec<(&str, &LlmTool)> = Vec::new();
    for tool in tools {
        if let LlmTool::Function(f) = tool
            && f.name == WEB_SEARCH_TOOL_NAME
        {
            return Err(LlmError::tool(format!(
                "Tool name {WEB_SEARCH_TOOL_NAME} is reserved for the hosted web search tool"
            )));
        }
        let name = tool.name();
        if by_name.iter().any(|(n, _)| *n == name) {
            return Err(LlmError::tool(format!("Tool {name} is defined multiple times")));
        }
        by_name.push((name, tool));
    }
    let resolved = match choice.filter(|c| !c.is_empty()) {
        None => ResolvedTools { tools: tools.iter().collect(), mode: ToolChoiceMode::Auto, is_explicit: false },
        Some(choice) => {
            let mode = choice.mode.unwrap_or_default();
            let mut names: Vec<&str> = Vec::new();
            for n in choice.tools.iter().flatten() {
                if !names.contains(&n.as_str()) {
                    names.push(n);
                }
            }
            let unknown: Vec<&str> = names.iter().copied().filter(|n| !by_name.iter().any(|(k, _)| k == n)).collect();
            if !unknown.is_empty() {
                return Err(LlmError::tool(format!("Unknown tool names in tool_choice: {}", unknown.join(", "))));
            }
            let visible: Vec<&LlmTool> = if names.is_empty() {
                tools.iter().collect()
            } else {
                names
                    .iter()
                    .filter_map(|n| by_name.iter().find(|(k, _)| k == n).map(|(_, t)| *t))
                    .collect()
            };
            if visible.is_empty() && mode == ToolChoiceMode::Required {
                return Err(LlmError::tool("tool_choice mode='required' requires at least one visible tool"));
            }
            ResolvedTools { tools: visible, mode, is_explicit: true }
        }
    };
    let filtered: Vec<&LlmTool> = resolved
        .tools
        .into_iter()
        .filter(|t| matches!(t, LlmTool::Function(_)) || supports_web_search)
        .collect();
    if filtered.is_empty() {
        return Ok(ResolvedTools { tools: Vec::new(), mode: ToolChoiceMode::Auto, is_explicit: false });
    }
    Ok(ResolvedTools { tools: filtered, mode: resolved.mode, is_explicit: resolved.is_explicit })
}

/// `JSONSchemaResponse` / `JSONObjectResponse` / `TextResponse`.
#[derive(Debug, Clone, PartialEq)]
pub enum ResponseFormat {
    JsonSchema { name: Option<String>, strict: bool, schema: Value },
    JsonObject,
    Text,
}

impl ResponseFormat {
    /// `JSONSchemaResponse(name=..., strict=..., json_schema=...)`.
    #[must_use]
    pub fn json_schema(name: impl Into<String>, schema: Value, strict: bool) -> Self {
        Self::JsonSchema { name: Some(name.into()), strict, schema }
    }

    /// `get_response_schema`.
    #[must_use]
    pub fn schema(&self) -> Option<Value> {
        match self {
            Self::JsonSchema { schema, .. } => Some(schema_as_dict(Some(schema))),
            Self::JsonObject => Some(serde_json::json!({"type": "object"})),
            Self::Text => None,
        }
    }

    /// `get_response_format_name(default="response")`.
    #[must_use]
    pub fn name_or_default(&self) -> String {
        match self {
            Self::JsonSchema { name: Some(n), .. } if !n.is_empty() => n.clone(),
            _ => "response".to_owned(),
        }
    }

    /// `get_response_format_strict(default=...)`.
    #[must_use]
    pub fn strict_or(&self, default: bool) -> bool {
        match self {
            Self::JsonSchema { strict, .. } => *strict,
            _ => default,
        }
    }

    #[must_use]
    pub fn is_json(&self) -> bool {
        matches!(self, Self::JsonSchema { .. } | Self::JsonObject)
    }
}

pub(crate) fn rf_schema(rf: Option<&ResponseFormat>) -> Option<Value> {
    rf.and_then(ResponseFormat::schema)
}

pub(crate) fn rf_name(rf: Option<&ResponseFormat>) -> String {
    rf.map_or_else(|| "response".to_owned(), ResponseFormat::name_or_default)
}

pub(crate) fn rf_strict(rf: Option<&ResponseFormat>, default: bool) -> bool {
    rf.map_or(default, |r| r.strict_or(default))
}

/// `ReasoningUsage`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ReasoningUsage {
    pub billed_tokens: Option<i64>,
    pub visible_tokens: Option<i64>,
    pub billed_estimated: bool,
    pub visible_estimated: bool,
    /// `provider` | `provider_details` | `estimated_visible` | `unavailable`.
    pub source: String,
}

/// `ResponseUsage`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
    #[serde(default)]
    pub details: Map<String, Value>,
    pub reasoning: Option<ReasoningUsage>,
}

impl Usage {
    /// Best available thinking count: provider-billed first, visible second.
    #[must_use]
    pub fn thinking_tokens(&self) -> Option<i64> {
        let r = self.reasoning.as_ref()?;
        r.billed_tokens.or(r.visible_tokens)
    }
}

/// `ReasoningState`: opaque continuation state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReasoningState {
    pub provider: String,
    #[serde(default)]
    pub blocks: Vec<Value>,
    #[serde(default)]
    pub signatures: Vec<String>,
}

/// The final content of a generation: message parts, or the parsed JSON
/// value for structured output (any JSON value, as `json.loads` returns).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Output {
    Parts(Vec<ContentPart>),
    Json(Value),
}

impl Output {
    /// The text of `Parts` output (`None` for structured output).
    #[must_use]
    pub fn text(&self) -> Option<String> {
        match self {
            Self::Parts(p) => Some(join_text(p)),
            Self::Json(Value::String(s)) => Some(s.clone()),
            Self::Json(_) => None,
        }
    }

    /// The output as a JSON value (parts are dumped like pydantic would).
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::Parts(p) => serde_json::to_value(p).unwrap_or(Value::Null),
            Self::Json(v) => v.clone(),
        }
    }
}

/// `ResponseContent` (and the payload of the stream's completion event).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Response {
    pub content: Option<Output>,
    pub thinking: Option<Vec<ReasoningItem>>,
    pub reasoning_state: Option<ReasoningState>,
    /// The input messages plus the assistant reply.
    pub messages: Vec<Message>,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
    pub duration_seconds: Option<f64>,
    pub finish_reason: Option<String>,
}

impl Response {
    /// Apply the pydantic `model_validator` of `ResponseContent`: derive
    /// `reasoning_state` and normalise reasoning usage.
    #[must_use]
    pub(crate) fn finalize(mut self) -> Self {
        if self.reasoning_state.is_none()
            && let Some(thinking) = &self.thinking
        {
            let opaque: Vec<&ReasoningItem> = thinking.iter().filter(|i| i.is_opaque()).collect();
            if !opaque.is_empty() {
                let provider = opaque
                    .iter()
                    .find_map(|i| i.provider.clone().filter(|p| !p.is_empty()))
                    .unwrap_or_else(|| "unknown".to_owned());
                self.reasoning_state = Some(ReasoningState {
                    provider,
                    blocks: opaque
                        .iter()
                        .map(|i| {
                            serde_json::json!({
                                "id": i.id,
                                "encrypted_content": i.encrypted_content,
                                "signature": i.signature,
                                "redacted_content": match &i.redacted_content {
                                    None => Value::Null,
                                    Some(Redacted::Text(t)) => Value::String(t.clone()),
                                    Some(Redacted::Bytes(b)) => Value::String(
                                        base64::engine::general_purpose::STANDARD.encode(b),
                                    ),
                                },
                                "raw": i.raw,
                            })
                        })
                        .collect(),
                    signatures: Vec::new(),
                });
            }
        }
        if self.reasoning_state.is_none() {
            let sigs: Vec<String> = self
                .tool_calls
                .iter()
                .filter_map(|t| t.thought_signature.as_ref())
                .map(|s| base64::engine::general_purpose::STANDARD.encode(s))
                .collect();
            if !sigs.is_empty() {
                self.reasoning_state =
                    Some(ReasoningState { provider: "google".to_owned(), blocks: Vec::new(), signatures: sigs });
            }
        }
        self.usage = normalize_reasoning_usage(self.usage.take(), self.thinking.as_deref());
        self
    }

    /// The assistant reply appended to `messages`.
    #[must_use]
    pub fn assistant(&self) -> Option<&AssistantMessage> {
        match self.messages.last() {
            Some(Message::Assistant(a)) => Some(a),
            _ => None,
        }
    }

    /// Text of the content (`None` for structured output or no content).
    #[must_use]
    pub fn text(&self) -> Option<String> {
        self.content.as_ref().and_then(Output::text)
    }

    /// `ReasoningTrace.text`.
    #[must_use]
    pub fn reasoning_text(&self) -> String {
        self.thinking
            .iter()
            .flatten()
            .flat_map(|i| i.summary.iter())
            .filter(|s| !s.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn estimate_visible_reasoning_tokens(thinking: Option<&[ReasoningItem]>) -> Option<i64> {
    let text = thinking
        .unwrap_or_default()
        .iter()
        .flat_map(|i| i.summary.iter().cloned())
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() {
        None
    } else {
        Some(i64::try_from(text.len().div_ceil(4)).unwrap_or(i64::MAX))
    }
}

fn native_reasoning_tokens(value: &Value) -> Option<i64> {
    match value {
        Value::Object(map) => {
            for key in ["reasoning_tokens", "thoughts_token_count", "thinking_tokens", "reasoning_token_count"] {
                if let Some(Value::Number(n)) = map.get(key)
                    && let Some(i) = n.as_i64()
                {
                    return Some(i);
                }
            }
            map.values().find_map(native_reasoning_tokens)
        }
        Value::Array(items) => items.iter().find_map(native_reasoning_tokens),
        _ => None,
    }
}

fn normalize_reasoning_usage(usage: Option<Usage>, thinking: Option<&[ReasoningItem]>) -> Option<Usage> {
    let visible = estimate_visible_reasoning_tokens(thinking);
    if usage.is_none() && visible.is_none() {
        return None;
    }
    let mut usage = usage.unwrap_or_default();
    if let Some(r) = usage.reasoning.as_mut()
        && r.billed_tokens.is_some()
    {
        if r.visible_tokens.is_none() {
            r.visible_tokens = visible;
            r.visible_estimated = visible.is_some();
        }
        return Some(usage);
    }
    if let Some(native) = native_reasoning_tokens(&Value::Object(usage.details.clone())) {
        usage.reasoning = Some(ReasoningUsage {
            billed_tokens: Some(native),
            visible_tokens: visible,
            billed_estimated: false,
            visible_estimated: visible.is_some(),
            source: "provider_details".to_owned(),
        });
    } else if visible.is_some() {
        usage.reasoning = Some(ReasoningUsage {
            billed_tokens: None,
            visible_tokens: visible,
            billed_estimated: false,
            visible_estimated: true,
            source: "estimated_visible".to_owned(),
        });
    }
    Some(usage)
}

/// Kind of a stream span (`ResponseStreamChunkType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChunkType {
    Content,
    Thinking,
    Tool,
}

/// Span boundary (`ResponseStreamChunkEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpanEvent {
    Start,
    End,
}

/// A streaming event (`ResponseStreamEvent`).
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// `ResponseStreamChunk`: a content/thinking/tool span starts or ends.
    Span { chunk_type: ChunkType, event: SpanEvent, tool: Option<String> },
    /// `ResponseStreamContentChunk`.
    Content { chunk: String },
    /// `ResponseStreamThinkingChunk`.
    Thinking { chunk: String, thinking_tokens: Option<i64> },
    /// `ResponseStreamToolChunk`: a piece of a tool call's arguments.
    Tool { id: String, tool: Option<String>, chunk: String },
    /// `ResponseStreamToolCompleteChunk`.
    ToolComplete { id: String, tool: Option<String>, arguments: Option<String> },
    /// `ResponseStreamCompletionChunk`: the final result.
    Completion(Box<Response>),
}

impl StreamEvent {
    pub(crate) fn thinking(chunk: impl Into<String>) -> Self {
        let chunk = chunk.into();
        let tokens = (!chunk.is_empty()).then(|| i64::try_from(chunk.len().div_ceil(4)).unwrap_or(i64::MAX));
        Self::Thinking { chunk, thinking_tokens: tokens }
    }

    /// The Python `type` discriminator.
    #[must_use]
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Span { .. } => "event",
            Self::Content { .. } => "content",
            Self::Thinking { .. } => "thinking",
            Self::Tool { .. } => "tool",
            Self::ToolComplete { .. } => "tool_complete",
            Self::Completion(_) => "completion",
        }
    }
}

/// Tracks the open span (`_transition_stream_chunk` / `_close_stream_chunk`).
#[derive(Debug, Default)]
pub(crate) struct Spans {
    pub current: Option<ChunkType>,
    pub tool: Option<String>,
}

impl Spans {
    pub fn transition(&mut self, next: ChunkType, next_tool: Option<&str>, out: &mut Vec<StreamEvent>) {
        let next_tool = if next == ChunkType::Tool { next_tool.map(str::to_owned) } else { None };
        if self.current == Some(next) && self.tool == next_tool {
            return;
        }
        if let Some(cur) = self.current {
            out.push(StreamEvent::Span {
                chunk_type: cur,
                event: SpanEvent::End,
                tool: if cur == ChunkType::Tool { self.tool.clone() } else { None },
            });
        }
        out.push(StreamEvent::Span { chunk_type: next, event: SpanEvent::Start, tool: next_tool.clone() });
        self.current = Some(next);
        self.tool = next_tool;
    }

    /// Emit the end of the open span (state is left untouched, like
    /// `_close_stream_chunk`).
    pub fn close(&self, out: &mut Vec<StreamEvent>) {
        if let Some(cur) = self.current {
            out.push(StreamEvent::Span {
                chunk_type: cur,
                event: SpanEvent::End,
                tool: if cur == ChunkType::Tool { self.tool.clone() } else { None },
            });
        }
    }

    /// Close the open span and reset (`current_chunk_type = None`).
    pub fn close_reset(&mut self, out: &mut Vec<StreamEvent>) {
        self.close(out);
        self.current = None;
        self.tool = None;
    }

    pub fn is(&self, t: ChunkType) -> bool {
        self.current == Some(t)
    }
}

/// Emit the tool-complete events and the final span end in llmai's order.
pub(crate) fn finish_spans(spans: &Spans, tool_calls: &[ToolCall], out: &mut Vec<StreamEvent>) {
    let complete = |t: &ToolCall| StreamEvent::ToolComplete {
        id: t.id.clone(),
        tool: Some(t.name.clone()),
        arguments: t.arguments.clone(),
    };
    if spans.is(ChunkType::Tool) {
        out.extend(tool_calls.iter().map(complete));
    }
    spans.close(out);
    if !spans.is(ChunkType::Tool) {
        out.extend(tool_calls.iter().map(complete));
    }
}

/// `collapse_thinking_blocks`.
pub(crate) fn collapse_thinking(blocks: Vec<String>) -> Option<Vec<ReasoningItem>> {
    let items: Vec<ReasoningItem> = blocks.into_iter().map(ReasoningItem::summary).collect();
    (!items.is_empty()).then_some(items)
}

/// `content_from_text`.
pub(crate) fn content_from_text(text: Option<String>) -> Option<Vec<ContentPart>> {
    text.map(|t| vec![ContentPart::text(t)])
}

/// `flatten_thinking_content` joined with newlines.
pub(crate) fn thinking_text(thinking: Option<&[ReasoningItem]>) -> String {
    thinking.unwrap_or_default().iter().flat_map(|i| i.summary.iter().cloned()).collect::<Vec<_>>().join("\n")
}

/// `text_from_provider_content`: text of a chat `content` value (string or
/// list of typed parts).
pub(crate) fn text_from_provider_content(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            let mut out = Vec::new();
            for part in items {
                match part {
                    Value::String(s) => out.push(s.clone()),
                    Value::Object(m) => {
                        let ty = m.get("type").and_then(Value::as_str);
                        if matches!(ty, Some("text" | "output_text"))
                            && let Some(Value::String(t)) = m.get("text")
                        {
                            out.push(t.clone());
                        }
                    }
                    _ => {}
                }
            }
            (!out.is_empty()).then(|| out.concat())
        }
        _ => None,
    }
}

/// Base64 (standard alphabet) used for inline images.
pub(crate) fn b64encode(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// `uuid4().hex`.
pub(crate) fn uuid_hex() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// `_tool_call_id`.
pub(crate) fn tool_call_id(id: Option<&str>) -> String {
    match id {
        Some(i) if !i.is_empty() => i.to_owned(),
        _ => format!("call_{}", uuid_hex()),
    }
}

/// `_parse_tool_arguments`: a dict or `{}`.
pub(crate) fn parse_tool_arguments(arguments: Option<&str>) -> Value {
    match arguments.filter(|a| !a.is_empty()).and_then(|a| serde_json::from_str::<Value>(a).ok()) {
        Some(v @ Value::Object(_)) => v,
        _ => Value::Object(Map::new()),
    }
}
