//! The structured-output LLM loops of `templates/v2/generation.py`
//! (`_generate_with_validation_retries`) and
//! `templates/v2/certified_generation.py`
//! (`_generate_structured_with_provider_fallback`), with their repair
//! prompts.

use std::path::{Path, PathBuf};

use presenton_llm::types::Content;
use presenton_llm::{AssistantMessage, Client, ContentPart, GenerateRequest, Message, Output, ResponseFormat};
use serde_json::{Value, json};

use super::pyval::{self, ValidationError};
use crate::pyjson::dumps_indent;
use crate::state::AppState;

/// `TEMPLATE_GENERATION_MAX_COMPLETION_TOKENS`.
pub const TEMPLATE_GENERATION_MAX_COMPLETION_TOKENS: i64 = 16000;
/// `DEFAULT_VALIDATION_RETRIES`.
pub const DEFAULT_VALIDATION_RETRIES: usize = 5;

/// The configured client and model (`generation.resolve_configured_llm()`).
#[derive(Clone)]
pub struct TemplateLlm {
    pub client: Client,
    pub model: String,
}

impl TemplateLlm {
    /// Resolves the configured provider for one template LLM pass.
    pub async fn resolve(state: &AppState) -> Result<Self, StructuredError> {
        match crate::llm::configured::resolve_configured_llm(state, false).await {
            Ok(r) => Ok(Self { client: r.client, model: r.model.unwrap_or_default() }),
            Err(e) => Err(StructuredError::Other { class: "HTTPException".into(), msg: llm_call_error_text(&e) }),
        }
    }
}

fn llm_call_error_text(e: &crate::llm::errors::LlmCallError) -> String {
    match e {
        crate::llm::errors::LlmCallError::Http(api) => format!("{api:?}"),
        crate::llm::errors::LlmCallError::Provider(f) => format!("{f:?}"),
    }
}

/// An exception raised inside a structured-output attempt.
#[derive(Debug, Clone)]
pub enum StructuredError {
    /// pydantic `ValidationError`.
    Validation(ValidationError),
    /// `json.JSONDecodeError` (its `str()`).
    Json(String),
    /// `ValueError` (its `str()`), e.g. from an extra validator.
    Value(String),
    /// Any other exception: its class name and `str()`.
    Other { class: String, msg: String },
}

impl std::fmt::Display for StructuredError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(e) => write!(f, "{e}"),
            Self::Json(m) | Self::Value(m) | Self::Other { msg: m, .. } => f.write_str(m),
        }
    }
}

impl std::error::Error for StructuredError {}

impl From<ValidationError> for StructuredError {
    fn from(e: ValidationError) -> Self {
        Self::Validation(e)
    }
}

impl StructuredError {
    fn from_llm(e: &presenton_llm::LlmError) -> Self {
        use presenton_llm::error::ErrorKind;
        let class = match e.kind {
            ErrorKind::Llm => "LLMError",
            ErrorKind::Configuration => "LLMConfigurationError",
            ErrorKind::Authentication => "LLMAuthenticationError",
            ErrorKind::RateLimit => "LLMRateLimitError",
            ErrorKind::Connection => "LLMConnectionError",
            ErrorKind::Tool => "ToolError",
        };
        Self::Other { class: class.into(), msg: e.to_string() }
    }

    /// `_format_error_for_prompt`.
    #[must_use]
    pub fn format_for_prompt(&self) -> String {
        let v = match self {
            Self::Validation(e) => Value::Array(e.errors.clone()),
            Self::Json(m) => json!([{"type": "JSONDecodeError", "msg": m}]),
            Self::Value(m) => json!([{"type": "ValueError", "msg": m}]),
            Self::Other { class, msg } => json!([{"type": class, "msg": msg}]),
        };
        json_dumps_for_prompt(&v)
    }
}

/// `_json_dumps_for_prompt`: `json.dumps(indent=2, ensure_ascii=False)`.
#[must_use]
pub fn json_dumps_for_prompt(v: &Value) -> String {
    dumps_indent(v, 2, false)
}

/// The pydantic output models the template LLM passes validate against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputModel {
    SemanticSlideManifest,
    VisualDataReplacementPlan,
    FlexibleSlidePlan,
    TextCapacityPlan,
    SimilarComponentsList,
    SlideLayout,
    ThemeRoleSelection,
}

impl OutputModel {
    fn schema_key(self) -> &'static str {
        match self {
            Self::SemanticSlideManifest => "SemanticSlideManifest",
            Self::VisualDataReplacementPlan => "VisualDataReplacementPlan",
            Self::FlexibleSlidePlan => "FlexibleSlidePlan",
            Self::TextCapacityPlan => "TextCapacityPlan",
            Self::SimilarComponentsList => "SimilarComponentsList",
            Self::SlideLayout => "SlideLayout",
            Self::ThemeRoleSelection => "ThemeRoleSelection",
        }
    }

    /// `_llm_output_json_schema`.
    #[must_use]
    pub fn llm_schema(self) -> &'static Value {
        match self {
            Self::FlexibleSlidePlan => pyval::schema("llm:FlexibleSlidePlan"),
            Self::SlideLayout => pyval::schema("llm:SlideLayout"),
            other => pyval::schema(other.schema_key()),
        }
    }

    /// `output_model.model_validate(parsed).model_dump(mode="json")`.
    pub fn validate(self, parsed: &Value) -> Result<Value, ValidationError> {
        let dumped = pyval::validate(self.schema_key(), parsed)?;
        if self == Self::SlideLayout {
            // The element models carry validators the schema cannot express.
            crate::template_schema::normalize_slide_layout(&dumped).map_err(|e| ValidationError {
                errors: vec![json!({
                    "type": "value_error",
                    "loc": [],
                    "msg": format!("Value error, {e}"),
                    "ctx": {"error": e},
                    "url": "https://errors.pydantic.dev/2.13/v/value_error",
                })],
                title: "SlideLayout".into(),
            })?;
        }
        Ok(dumped)
    }

    /// `_structured_output_repair_rules`.
    fn repair_rules(self) -> &'static [&'static str] {
        match self {
            Self::FlexibleSlidePlan => &[
                "Omit a component from regions unless its root can contain at least two visual items.",
                "Every flow items array must contain at least two items; collapse unary helper flows.",
                "Return both keys for every item with exactly one non-null: indices plus flow_id=null, or indices=null plus flow_id.",
                "Sort indices inside every leaf and partition the component element_indices exactly once with no missing, extra, or reused indices.",
                "Keep every declared flow reachable exactly once from root_flow_id; remove orphan and shared flows.",
                "Use row only for an aligned horizontal sequence, column only for an aligned vertical sequence, grid only for a regular repeated grid, and group for meaningful irregular or overlapping items.",
                "If the geometry or partition remains uncertain, omit the region instead of guessing.",
            ],
            Self::TextCapacityPlan => &[
                "Return every adjustment as one complete object containing path, all four growth fields, and both alignment fields; never split fields across array entries.",
                "Omit every no-op adjustment whose growth values are all zero and whose alignments are both preserve.",
                "Return an empty adjustments list when no text box needs growth or an alignment change.",
            ],
            Self::SemanticSlideManifest => &[
                "Give every semantic component a unique id; never reuse an id for separate components.",
                "Assign every source index exactly once and preserve ascending source order inside each component.",
                "Order components by their earliest source index so component stacking follows the source slide.",
            ],
            _ => &[],
        }
    }
}

/// `prompts.json`: the system prompts, verbatim.
static PROMPTS: std::sync::LazyLock<Value> =
    std::sync::LazyLock::new(|| serde_json::from_str(include_str!("assets/prompts.json")).expect("embedded prompts.json"));

/// One of the upstream system prompt constants.
#[must_use]
pub fn prompt(name: &str) -> &'static str {
    PROMPTS.get(name).and_then(Value::as_str).unwrap_or_else(|| panic!("unknown prompt {name}"))
}

/// `resolve_app_path_to_filesystem` for the paths template generation uses
/// (`/app_data/...`, `/static/...` and absolute paths).
#[must_use]
pub fn resolve_app_path_to_filesystem(state: &AppState, path_or_url: &str) -> Option<PathBuf> {
    let trimmed = path_or_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut path = trimmed.to_owned();
    if path_or_url.starts_with("http") || path_or_url.starts_with("file:") {
        let rest = path_or_url.split_once("://").map_or(path_or_url, |(_, r)| r);
        let raw_path = rest.find('/').map_or("", |i| &rest[i..]);
        let raw_path = raw_path.split(['?', '#']).next().unwrap_or("");
        path = percent_encoding::percent_decode_str(raw_path).decode_utf8_lossy().into_owned();
    }
    if path.starts_with("/app_data/") {
        let parts = crate::app_data::normalized_parts(&path)?;
        let root = state.config.app_data_dir.join(&parts[0]);
        let candidate = parts.iter().fold(state.config.app_data_dir.clone(), |p, s| p.join(s));
        return existing_file_within(&candidate, &root);
    }
    if let Some(rel) = path.strip_prefix("/static/") {
        let root = &state.config.static_dir;
        return existing_file_within(&root.join(rel), root);
    }
    let p = Path::new(&path);
    if p.is_absolute() {
        let app_data = &state.config.app_data_dir;
        return existing_file_within(p, app_data).or_else(|| {
            let temp = std::env::temp_dir();
            existing_file_within(p, &temp)
        });
    }
    None
}

fn existing_file_within(candidate: &Path, root: &Path) -> Option<PathBuf> {
    let real = crate::temp_files::canonicalize(candidate).ok()?;
    let root = crate::temp_files::canonicalize(root).ok()?;
    (real.starts_with(&root) && real.is_file()).then_some(real)
}

/// `mimetypes.guess_type(path)[0] or "image/png"` for image files.
#[must_use]
pub fn guess_image_mime(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("jpg" | "jpeg" | "jpe") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/vnd.microsoft.icon",
        Some("tif" | "tiff") => "image/tiff",
        _ => "image/png",
    }
}

/// `_openai_image_part` / `_slide_image_content`.
pub async fn image_part(state: &AppState, slide_image_url: &str) -> ContentPart {
    if let Some(path) = resolve_app_path_to_filesystem(state, slide_image_url)
        && let Ok(bytes) = tokio::fs::read(&path).await
    {
        return ContentPart::image_data(bytes, guess_image_mime(&path));
    }
    ContentPart::image_url(slide_image_url, None)
}

/// A user message with a list of text parts (`UserMessage(content=str)`
/// normalised the way llmai sends it).
#[must_use]
pub fn user_text(text: String) -> Message {
    Message::user(Content::Parts(vec![ContentPart::text(text)]))
}

fn assistant_text(text: String) -> Message {
    Message::Assistant(AssistantMessage::text(text))
}

/// The raw `response.content` of one call: a parsed JSON value, a text
/// string, or nothing.
#[derive(Debug, Clone)]
enum RawResponse {
    Json(Value),
    Text(String),
    None,
}

impl RawResponse {
    fn from_output(output: Option<&Output>) -> Self {
        match output {
            Some(Output::Json(v)) => Self::Json(v.clone()),
            Some(o @ Output::Parts(_)) => o.text().map_or(Self::None, Self::Text),
            None => Self::None,
        }
    }

    /// `_parse_json_content`.
    fn parse(&self) -> Result<Value, StructuredError> {
        let parsed = match self {
            Self::Text(t) => serde_json::from_str::<Value>(t).map_err(|e| StructuredError::Json(json_decode_error(t, &e)))?,
            Self::Json(v) => v.clone(),
            Self::None => Value::Null,
        };
        if parsed.is_object() {
            Ok(parsed)
        } else {
            Err(StructuredError::Value("LLM response must be a JSON object".into()))
        }
    }

    /// The value `_json_dumps_for_prompt` renders for this response.
    fn as_value(&self) -> Value {
        match self {
            Self::Json(v) => v.clone(),
            Self::Text(t) => Value::String(t.clone()),
            Self::None => Value::Null,
        }
    }
}

/// `str(JSONDecodeError)` (best effort: Python's message wording).
fn json_decode_error(text: &str, e: &serde_json::Error) -> String {
    let char_index = text
        .lines()
        .take(e.line().saturating_sub(1))
        .map(|l| l.chars().count() + 1)
        .sum::<usize>()
        + e.column().saturating_sub(1);
    let msg = match e.classify() {
        serde_json::error::Category::Eof if text.trim().is_empty() => "Expecting value",
        serde_json::error::Category::Syntax if e.to_string().contains("trailing characters") => "Extra data",
        _ => "Expecting value",
    };
    format!("{msg}: line {} column {} (char {char_index})", e.line(), e.column())
}

async fn call(
    llm: &TemplateLlm,
    messages: &[Message],
    schema: &Value,
    response_name: &str,
    max_tokens: i64,
) -> Result<Option<Output>, StructuredError> {
    let mut req = GenerateRequest::new(llm.model.clone(), messages.to_vec());
    req.response_format = Some(ResponseFormat::json_schema(response_name, schema.clone(), false));
    req.max_tokens = Some(max_tokens);
    llm.client.generate(&req).await.map(|r| r.content).map_err(|e| StructuredError::from_llm(&e))
}

/// An extra validator over the dumped model (raises `ValueError`).
pub type ExtraValidator<'a> = &'a (dyn Fn(&Value) -> Result<(), String> + Send + Sync);

/// `certified_generation._generate_structured_with_provider_fallback`
/// (a single configured provider).
#[allow(clippy::too_many_arguments)]
pub async fn certified_structured(
    state: &AppState,
    messages: Vec<Message>,
    label: &str,
    output_model: OutputModel,
    response_name: &str,
    validation_retries: usize,
    extra_validator: Option<ExtraValidator<'_>>,
    max_tokens: Option<i64>,
) -> Result<Value, StructuredError> {
    let llm = TemplateLlm::resolve(state).await?;
    let gemini_visual = llm.model.to_lowercase().contains("gemini") && response_name == "VisualDataReplacementPlanResponse";
    let schema = if gemini_visual { pyval::schema("llm:VisualDataReplacementPlanGemini") } else { output_model.llm_schema() };
    let max_tokens = max_tokens.unwrap_or(TEMPLATE_GENERATION_MAX_COMPLETION_TOKENS);
    let attempts = validation_retries.max(1);
    let mut attempt_messages = if gemini_visual { gemini_messages(messages) } else { messages };
    let mut last_error = None;
    for attempt in 1..=attempts {
        tracing::info!(label, provider = %llm.model, attempt, attempts, messages = attempt_messages.len(), "[templates.v2.llm] request start");
        let mut raw = RawResponse::None;
        let mut responded = false;
        let result = async {
            let output = call(&llm, &attempt_messages, schema, response_name, max_tokens).await?;
            responded = true;
            raw = RawResponse::from_output(output.as_ref());
            let mut parsed = raw.parse()?;
            if output_model == OutputModel::VisualDataReplacementPlan {
                parsed = normalize_visual_data_replacement_response(parsed)?;
            }
            let validated = output_model.validate(&parsed)?;
            if let Some(extra) = extra_validator {
                extra(&validated).map_err(StructuredError::Value)?;
            }
            Ok::<Value, StructuredError>(validated)
        }
        .await;
        match result {
            Ok(v) => {
                tracing::info!(label, provider = %llm.model, attempt, attempts, schema = response_name, "[templates.v2.llm] response validated");
                return Ok(v);
            }
            Err(e) => {
                tracing::warn!(label, provider = %llm.model, attempt, attempts, error = %e, "[templates.v2.llm] request failed");
                if attempt < attempts {
                    let invalid = responded.then(|| raw.as_value());
                    attempt_messages = messages_for_structured_retry(attempt_messages, label, output_model, &e, invalid.as_ref(), schema);
                }
                last_error = Some(e);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| StructuredError::Other { class: "RuntimeError".into(), msg: format!("LLM failed to generate {label}") }))
}

fn gemini_messages(messages: Vec<Message>) -> Vec<Message> {
    let mut added = false;
    messages
        .into_iter()
        .map(|m| match m {
            Message::System { content } if !added => {
                added = true;
                Message::system(format!("{}\n\n{}", content.trim_end(), prompt("GEMINI_VISUAL_DATA_TABLE_ENCODING_PROMPT").trim()))
            }
            other => other,
        })
        .collect()
}

/// `_normalize_visual_data_replacement_response`.
fn normalize_visual_data_replacement_response(mut parsed: Value) -> Result<Value, StructuredError> {
    if let Some(replacements) = parsed.get_mut("replacements").and_then(Value::as_array_mut) {
        for replacement in replacements.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(Value::String(data_json)) = replacement.shift_remove("data_json") {
                let payload: Value = serde_json::from_str(&data_json).map_err(|e| StructuredError::Json(json_decode_error(&data_json, &e)))?;
                let Value::Object(payload) = payload else {
                    return Err(StructuredError::Value("visual replacement data_json must encode an object".into()));
                };
                replacement.extend(payload);
            }
        }
    }
    Ok(parsed)
}

/// `_messages_for_structured_retry`.
fn messages_for_structured_retry(
    mut messages: Vec<Message>,
    label: &str,
    output_model: OutputModel,
    error: &StructuredError,
    invalid_response: Option<&Value>,
    response_schema: &Value,
) -> Vec<Message> {
    let invalid_response = invalid_response.filter(|v| !v.is_null());
    if let Some(invalid) = invalid_response {
        messages.push(assistant_text(json_dumps_for_prompt(invalid)));
    }
    let prompt = if matches!(error, StructuredError::Validation(_)) {
        let invalid = match invalid_response {
            Some(v @ Value::Object(_)) => v.clone(),
            other => json!({"response": other.cloned().unwrap_or(Value::Null)}),
        };
        certified_model_validation_repair_prompt(label, output_model, &invalid, error, response_schema)
    } else {
        certified_json_repair_prompt(label, output_model, invalid_response, error)
    };
    messages.push(user_text(prompt));
    messages
}

fn certified_json_repair_prompt(label: &str, output_model: OutputModel, invalid_response: Option<&Value>, error: &StructuredError) -> String {
    let mut parts = vec![
        format!("The previous {label} response was not valid for this task."),
        "Return a complete replacement JSON object.".into(),
        "Return raw JSON only. Do not include markdown fences, comments, explanations, or text outside the JSON object.".into(),
        String::new(),
        "errors:".into(),
        error.format_for_prompt(),
    ];
    let rules = output_model.repair_rules();
    if !rules.is_empty() {
        parts.push(String::new());
        parts.push("task_specific_correction_rules:".into());
        parts.extend(rules.iter().map(|r| format!("- {r}")));
    }
    if let Some(invalid) = invalid_response {
        parts.extend([String::new(), "invalid_response:".into(), json_dumps_for_prompt(invalid)]);
    }
    parts.join("\n")
}

fn certified_model_validation_repair_prompt(
    label: &str,
    output_model: OutputModel,
    invalid_response: &Value,
    error: &StructuredError,
    response_schema: &Value,
) -> String {
    let mut parts = vec![
        format!("The previous {label} JSON did not match the required schema."),
        "Return a complete corrected replacement JSON object.".to_owned(),
    ];
    if output_model == OutputModel::SlideLayout {
        parts.push("Return id, description, and the complete components list.".into());
        parts.push("Each component must include position and local-coordinate elements.".into());
    }
    let rules = output_model.repair_rules();
    if !rules.is_empty() {
        parts.push(String::new());
        parts.push("Task-specific correction rules:".into());
        parts.extend(rules.iter().map(|r| format!("- {r}")));
    }
    parts.extend([
        "Return raw JSON only, with no markdown, comments, or explanation.".into(),
        String::new(),
        "validation_errors:".into(),
        error.format_for_prompt(),
        String::new(),
        "invalid_response:".into(),
        json_dumps_for_prompt(invalid_response),
        String::new(),
        "required_json_schema:".into(),
        json_dumps_for_prompt(response_schema),
    ]);
    parts.join("\n")
}

/// `generation._generate_with_validation_retries` (also used by the theme
/// role selection).
#[allow(clippy::too_many_arguments)]
pub async fn generation_structured(
    llm: &TemplateLlm,
    messages: Vec<Message>,
    label: &str,
    output_model: OutputModel,
    response_name: &str,
    validation_retries: usize,
    extra_validator: Option<ExtraValidator<'_>>,
    max_tokens: i64,
) -> Result<Value, StructuredError> {
    let schema = if output_model == OutputModel::SlideLayout { pyval::schema("llm:SlideLayout") } else { pyval::schema(output_model.schema_key()) };
    let max_attempts = validation_retries + 1;
    let mut attempt_messages = messages;
    let mut last_error = None;
    for attempt in 1..=max_attempts {
        tracing::info!(label, model = %llm.model, attempt, max_attempts, messages = attempt_messages.len(), "[templates.v2.llm] request start");
        let output = match call(llm, &attempt_messages, schema, response_name, max_tokens).await {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(label, model = %llm.model, attempt, max_attempts, error = %e, "[templates.v2.llm] request failed");
                if attempt > validation_retries {
                    return Err(e);
                }
                attempt_messages.push(user_text(generation_json_repair_prompt(label, None, &e)));
                last_error = Some(e);
                continue;
            }
        };
        let raw = RawResponse::from_output(output.as_ref());
        let parsed = match raw.parse() {
            Ok(p) => p,
            Err(e) => {
                if attempt > validation_retries {
                    return Err(e);
                }
                let invalid = raw.as_value();
                attempt_messages.push(assistant_text(json_dumps_for_prompt(&invalid)));
                attempt_messages.push(user_text(generation_json_repair_prompt(label, Some(&invalid), &e)));
                last_error = Some(e);
                continue;
            }
        };
        let validated = output_model.validate(&parsed).map_err(StructuredError::Validation).and_then(|v| {
            if let Some(extra) = extra_validator {
                extra(&v).map_err(StructuredError::Value)?;
            }
            Ok(v)
        });
        match validated {
            Ok(v) => {
                tracing::info!(label, model = %llm.model, attempt, max_attempts, schema = response_name, "[templates.v2.llm] response validated");
                return Ok(v);
            }
            Err(e) => {
                if attempt > validation_retries {
                    return Err(e);
                }
                attempt_messages.push(assistant_text(json_dumps_for_prompt(&parsed)));
                let prompt = if matches!(e, StructuredError::Validation(_)) {
                    generation_model_validation_repair_prompt(label, output_model, &parsed, &e)
                } else {
                    // `_messages_for_json_repair_retry` re-reads `response.content`.
                    generation_json_repair_prompt(label, Some(&raw.as_value()), &e)
                };
                attempt_messages.push(user_text(prompt));
                last_error = Some(e);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| StructuredError::Other { class: "RuntimeError".into(), msg: format!("LLM failed to generate {label}") }))
}

fn generation_json_repair_prompt(label: &str, invalid_response: Option<&Value>, error: &StructuredError) -> String {
    let mut parts = vec![
        format!("The previous {label} response was not valid for this task."),
        "Return a complete replacement JSON object.".into(),
        "Return raw JSON only. Do not include markdown fences, comments, explanations, or text outside the JSON object.".into(),
        String::new(),
        "errors:".into(),
        error.format_for_prompt(),
    ];
    if let Some(invalid) = invalid_response {
        parts.extend([String::new(), "invalid_response:".into(), json_dumps_for_prompt(invalid)]);
    }
    parts.join("\n")
}

fn generation_model_validation_repair_prompt(label: &str, output_model: OutputModel, invalid_response: &Value, error: &StructuredError) -> String {
    let schema = if output_model == OutputModel::SlideLayout { pyval::schema("llm:SlideLayout") } else { pyval::schema(output_model.schema_key()) };
    [
        format!("The previous {label} JSON did not match the required schema."),
        "Return a complete corrected replacement JSON object.".into(),
        "For a SlideLayout, return id, description, and the complete components list in the same response.".into(),
        "Each component must include position and local-coordinate elements. Do not include component size.".into(),
        "Return raw JSON only. Do not include markdown fences, comments, explanations, or text outside the JSON object.".into(),
        String::new(),
        "validation_errors:".into(),
        error.format_for_prompt(),
        String::new(),
        "invalid_response:".into(),
        json_dumps_for_prompt(invalid_response),
        String::new(),
        "required_json_schema:".into(),
        json_dumps_for_prompt(schema),
    ]
    .join("\n")
}
