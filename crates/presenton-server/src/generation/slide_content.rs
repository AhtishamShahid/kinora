//! `utils/llm_calls/generate_slide_content.py`.

use presenton_llm::{Message, ResponseFormat};
use serde_json::{Map, Value, json};

use super::layout::SlideLayout;
use super::schema::{
    add_field_in_schema, clamp_strings_to_schema_max_length, drop_repeated_table_header_rows, ensure_array_schemas_have_items,
    get_schema_validation_errors, remove_fields_from_schema, remove_string_length_limits, strip_code_fence_markers,
};
use super::{GenResult, llm_failure, resolve_failure};
use crate::llm::utils::{DisconnectChecker, generate_structured_with_schema_retries};
use crate::pyjson::dumps_unicode;
use crate::state::AppState;

const SYSTEM_PROMPT: &str = r#"
You will be given slide content and response schema.
You need to generate structured content json based on the schema.

# Steps
1. Analyze the content.
2. Analyze the response schema.
3. Generate structured content json based on the schema.
4. Generate speaker note if required.
5. Provide structured content json as output.

# General Rules
- Follow language guidelines.
- Slide Language is authoritative when it is explicitly set. If slide content
  or user instructions request a different language, ignore that conflicting
  language request unless Slide Language says auto-detect.
- Speaker notes must be plain text (no markdown).
- Never exceed max character limits; do not clip mid-sentence to fit—rephrase instead.
- Do not use emojis or $schema fields.
- Follow the intended outcome of user instructions when they do not conflict with Slide
  Language; do not generalize or expand their scope.
- Apply slide-specific instructions only to the exact slide mentioned (first/second/last/named) and only once.
- Do not apply patterns across multiple slides unless explicitly requested.
- If instructions are ambiguous, use the most direct interpretation without extending scope.
- Treat chart, layout, styling, positioning, and other visual instructions as production
  controls. Honor them through the selected schema, but never emit those instructions or
  meta-commentary as a title, body, label, table cell, or speaker note.
- Output fields must contain only audience-facing content and data. For chart fields,
  populate the requested labels, series, and values rather than text such as "create a
  bar chart" or "show this data as a graph".
- Never invent quotes, testimonials, named people, job titles, or attributions that are
  not in the slide content or user instructions. If a field asks for a quote, person, or
  role that is not given, use a statement and the organization or topic from the content.

# Math Expression Rules
- Wrap every LaTeX expression in `<latex>` and `</latex>` inside the generated string.
- Put only valid LaTeX inside the tags and do not include `$`, `$$`, `\(`, or `\[` delimiters.
- Keep surrounding prose outside the tags. Example: `The area is <latex>\pi r^2</latex>.`
- Apply the same rule to strings in text lists and table cells.
- Do not use `<latex>` tags for ordinary text.

{markdown_emphasis_rules}

{user_instructions}

{tone_instructions}

{verbosity_instructions}

{output_fields_instructions}
"#;

const USER_PROMPT: &str = r"
# Current Date and Time:
{current_date_time}

# Icon Query And Image Prompt Language:
English

# Slide Language:
{language}

{slide_number_section}
# SLIDE CONTENT: START
{content}
# SLIDE CONTENT: END
";

const ASSET_ONLY_FIELDS: &[&str] = &["__image_url__", "__icon_url__"];
const AUTO_DETECT: &str = "auto-detect from the slide content and use the same language as the slide content";

fn prompt_language(language: Option<&str>) -> String {
    match language.map(str::trim) {
        None | Some("") => AUTO_DETECT.into(),
        Some(s) if matches!(s.to_lowercase().as_str(), "auto" | "auto-detect") => AUTO_DETECT.into(),
        Some(s) => s.to_owned(),
    }
}

/// `get_system_prompt`.
#[must_use]
pub fn system_prompt(tone: Option<&str>, verbosity: Option<&str>, instructions: Option<&str>, schema: Option<&Value>) -> String {
    let emphasis = "- Strictly use markdown to emphasize important points, by bolding or italicizing the part of text.\n- Bold and italic are the only markdown rendered in text fields. Never use code fences (```), headings or links; write code as plain lines.";
    let user = instructions.filter(|s| !s.is_empty()).map(|i| format!("# User Instructions:\n{i}")).unwrap_or_default();
    let tone = tone.filter(|s| !s.is_empty()).map(|t| format!("# Tone Instructions:\nMake slide as {t} as possible.")).unwrap_or_default();
    let verbosity = match verbosity.filter(|s| !s.is_empty()) {
        None => String::new(),
        Some(v) => {
            let mut s = String::from("# Verbosity Instructions:\n");
            match v {
                "concise" => s.push_str("Make slide as concise as possible."),
                "standard" => s.push_str("Make slide as standard as possible."),
                "text-heavy" => s.push_str("Make slide as text-heavy as possible."),
                _ => {}
            }
            s
        }
    };
    let schema_md = match schema.filter(|s| s.as_object().is_some_and(|m| !m.is_empty())) {
        None => "- Follow the provided response schema strictly.".to_owned(),
        Some(s) => format!("- Follow this response schema exactly: {}", dumps_unicode(s)),
    };
    SYSTEM_PROMPT
        .replace("{markdown_emphasis_rules}", emphasis)
        .replace("{user_instructions}", &user)
        .replace("{tone_instructions}", &tone)
        .replace("{verbosity_instructions}", &verbosity)
        .replace("{output_fields_instructions}", &format!("# Output Fields:\n{schema_md}"))
}

/// `get_user_prompt`.
#[must_use]
pub fn user_prompt(outline: &str, language: Option<&str>, slide_number: Option<usize>) -> String {
    USER_PROMPT
        .replace("{current_date_time}", &super::text::now_local("%Y-%m-%d %H:%M:%S"))
        .replace("{language}", &prompt_language(language))
        .replace("{slide_number_section}", &slide_number.map(|n| format!("# Slide Number:\n{n}\n")).unwrap_or_default())
        .replace("{content}", outline)
}

/// `_prepare_response_schema`.
#[must_use]
pub fn prepare_response_schema(json_schema: &Value) -> Option<Value> {
    if !json_schema.is_object() {
        return None;
    }
    let mut schema = remove_fields_from_schema(json_schema, ASSET_ONLY_FIELDS);
    if schema.get("properties").and_then(Value::as_object).is_none_or(serde_json::Map::is_empty) {
        return None;
    }
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        schema["type"] = json!("object");
    }
    let schema = add_field_in_schema(
        &schema,
        "__speaker_note__",
        json!({"type": "string", "minLength": 100, "maxLength": 500, "description": "Speaker note for the slide"}),
        true,
    );
    Some(ensure_array_schemas_have_items(&schema))
}

/// The request options of one slide's content call.
#[derive(Debug, Clone, Default)]
pub struct SlideContentOptions<'a> {
    pub language: Option<&'a str>,
    pub tone: Option<&'a str>,
    pub verbosity: Option<&'a str>,
    pub instructions: Option<&'a str>,
    pub slide_number: Option<usize>,
}

/// `get_slide_content_from_type_and_outline`.
pub async fn generate_slide_content(
    state: &AppState,
    layout: &SlideLayout,
    outline: &str,
    opts: &SlideContentOptions<'_>,
    disconnect: Option<&DisconnectChecker>,
) -> GenResult<Map<String, Value>> {
    let Some(schema) = prepare_response_schema(&layout.json_schema) else { return Ok(Map::new()) };
    let llm = crate::llm::resolve_configured_llm(state, false).await.map_err(|e| resolve_failure(e, false))?;
    let codex = llm.provider == crate::llm::provider::LlmProvider::Codex;
    let rf = ResponseFormat::json_schema("response", remove_string_length_limits(&schema), true);
    let msgs = vec![
        Message::system(system_prompt(opts.tone, opts.verbosity, opts.instructions, Some(&schema))),
        Message::user(user_prompt(outline, opts.language, opts.slide_number)),
    ];
    let vs = schema.clone();
    let validate = move |c: &Map<String, Value>| get_schema_validation_errors(&vs, &Value::Object(c.clone()), false);
    let model = llm.model.clone().unwrap_or_default();
    let content = generate_structured_with_schema_retries(&llm, &model, &msgs, &rf, Some(&validate), 4, disconnect, None)
        .await
        .map_err(|e| llm_failure(e, codex))?;
    let v = clamp_strings_to_schema_max_length(&drop_repeated_table_header_rows(&strip_code_fence_markers(&Value::Object(content))), &schema);
    Ok(match v {
        Value::Object(m) => m,
        _ => Map::new(),
    })
}
