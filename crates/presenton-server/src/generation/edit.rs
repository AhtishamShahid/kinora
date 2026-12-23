//! Slide edits: `utils/llm_calls/select_slide_type_on_edit.py`,
//! `edit_slide.py` and `edit_slide_html.py`.

use presenton_llm::{Message, ResponseFormat};
use serde_json::{Map, Value, json};

use super::layout::{PresentationLayout, SlideLayout};
use super::schema::{
    add_field_in_schema, clamp_strings_to_schema_max_length, drop_repeated_table_header_rows, ensure_array_schemas_have_items,
    get_schema_validation_errors, prepare_schema_for_validation, remove_fields_from_schema, remove_string_length_limits,
    strip_code_fence_markers,
};
use super::{GenError, GenResult, llm_failure, resolve_failure};
use crate::error::ApiError;
use crate::llm::utils::{extract_text, generate_structured_with_schema_retries, get_generate_kwargs};
use crate::py::py_repr;
use crate::state::AppState;

fn codex(llm: &crate::llm::ResolvedLlm) -> bool {
    llm.provider == crate::llm::provider::LlmProvider::Codex
}

/// `get_slide_layout_from_prompt`.
pub async fn select_layout_on_edit(
    state: &AppState,
    prompt: &str,
    layout: &PresentationLayout,
    current_layout_id: &str,
    content: &Value,
    memory_context: &str,
) -> GenResult<SlideLayout> {
    let llm = crate::llm::resolve_configured_llm(state, false).await.map_err(|e| resolve_failure(e, false))?;
    let current = layout.index_of(current_layout_id)?;
    let memory_block = if memory_context.is_empty() {
        String::new()
    } else {
        format!("\n                # Retrieved Presentation Memory Context\n                {memory_context}\n")
    };
    let system = format!(
        "\n                Select a Slide Layout index based on provided user prompt and current slide data.\n                {}\n                {memory_block}\n\n                # Notes\n                - Do not select different slide layout than current unless absolutely necessary as per user prompt. \n                - If user prompt is not clear, select the layout that is most relevant to the slide data.\n                - If user prompt is not clear, select the layout that is most relevant to the slide data.\n                **Go through all notes and steps and make sure they are followed, including mentioned constraints**\n            ",
        layout.to_string(false)
    );
    let user = format!(
        "\n                - User Prompt: {prompt}\n                - Current Slide Data: {}\n                - Current Slide Layout: {current}\n            ",
        py_repr(content)
    );
    let schema = prepare_schema_for_validation(
        &json!({"properties": {"index": {"title": "Index", "type": "integer"}}, "required": ["index"], "title": "SlideLayoutIndex", "type": "object"}),
        false,
    );
    let rf = ResponseFormat::json_schema("response", schema.clone(), false);
    let validate = move |c: &Map<String, Value>| get_schema_validation_errors(&schema, &Value::Object(c.clone()), false);
    let model = llm.model.clone().unwrap_or_default();
    let content = generate_structured_with_schema_retries(&llm, &model, &[Message::system(system), Message::user(user)], &rf, Some(&validate), 4, None, None)
        .await
        .map_err(|e| llm_failure(e, codex(&llm)))?;
    let index = content.get("index").and_then(Value::as_i64).ok_or_else(|| GenError::Http(ApiError::Internal(anyhow::anyhow!("invalid layout index"))))?;
    let len = i64::try_from(layout.slides.len()).unwrap_or(i64::MAX);
    let idx = if index < 0 { index + len } else { index };
    usize::try_from(idx)
        .ok()
        .and_then(|i| layout.slides.get(i))
        .cloned()
        .ok_or_else(|| GenError::Http(ApiError::Internal(anyhow::anyhow!("list index out of range"))))
}

fn prompt_language(language: Option<&str>) -> String {
    match language.map(str::trim) {
        None | Some("") => "auto-detect".into(),
        Some(s) if matches!(s.to_lowercase().as_str(), "auto" | "auto-detect") => "auto-detect".into(),
        Some(s) => s.to_owned(),
    }
}

fn edit_system_prompt(tone: Option<&str>, verbosity: Option<&str>, instructions: Option<&str>, memory: &str) -> String {
    let memory_block = if memory.is_empty() {
        String::new()
    } else {
        format!("\n    # Retrieved Presentation Memory Context\n    {memory}\n    - Use this context only if it is relevant to the user prompt.\n    - Prefer this context over assumptions when resolving ambiguity.\n")
    };
    let instr = instructions.filter(|s| !s.is_empty());
    let tone = tone.filter(|s| !s.is_empty());
    let verb = verbosity.filter(|s| !s.is_empty());
    format!(
        "\n    Edit Slide data and speaker note based on provided prompt, follow mentioned steps and notes and provide structured output.\n\n    {}\n    {}\n\n    {}\n    {}\n\n    {}\n    {}\n\n    # Notes\n    - Provide output in language mentioned in **Input**.\n    - The goal is to change Slide data based on the provided prompt.\n    - Do not change **Image prompts** and **Icon queries** if not asked for in prompt.\n    - Generate **Image prompts** and **Icon queries** if asked to generate or change in prompt.\n    - Make sure to follow language guidelines.\n    - Speaker note should be normal text, not markdown.\n    - Speaker note should be simple, clear, concise and to the point.\n    - Never invent quotes, testimonials, named people, job titles or attributions that are not in the slide data or prompt.\n    {memory_block}\n\n    **Go through all notes and steps and make sure they are followed, including mentioned constraints**\n    ",
        if instr.is_some() { "# User Instruction:" } else { "" },
        instr.unwrap_or(""),
        if tone.is_some() { "# Tone:" } else { "" },
        tone.unwrap_or(""),
        if verb.is_some() { "# Verbosity:" } else { "" },
        verb.unwrap_or(""),
    )
}

/// Presentation settings an edit prompt uses.
#[derive(Debug, Clone, Copy, Default)]
pub struct EditOptions<'a> {
    pub language: Option<&'a str>,
    pub tone: Option<&'a str>,
    pub verbosity: Option<&'a str>,
    pub instructions: Option<&'a str>,
    pub memory_context: &'a str,
}

/// `get_edited_slide_content`.
pub async fn edit_slide_content(state: &AppState, prompt: &str, content: &Value, layout: &SlideLayout, o: &EditOptions<'_>) -> GenResult<Map<String, Value>> {
    let llm = crate::llm::resolve_configured_llm(state, false).await.map_err(|e| resolve_failure(e, false))?;
    let schema = remove_fields_from_schema(&layout.json_schema, &["__image_url__", "__icon_url__"]);
    let schema = add_field_in_schema(
        &schema,
        "__speaker_note__",
        json!({"type": "string", "minLength": 100, "maxLength": 500, "description": "Speaker note for the slide"}),
        true,
    );
    let schema = ensure_array_schemas_have_items(&schema);
    let rf = ResponseFormat::json_schema("response", remove_string_length_limits(&schema), true);
    let user = format!(
        "\n        ## Icon Query And Image Prompt Language\n        English\n\n        ## Current Date and Time\n        {}\n\n        ## Slide Content Language\n        {}\n\n        ## Prompt\n        {prompt}\n\n        ## Slide data\n        {}\n    ",
        super::text::now_local("%Y-%m-%d %H:%M:%S"),
        prompt_language(o.language),
        py_repr(content)
    );
    let msgs = vec![Message::system(edit_system_prompt(o.tone, o.verbosity, o.instructions, o.memory_context)), Message::user(user)];
    let vs = schema.clone();
    let validate = move |c: &Map<String, Value>| get_schema_validation_errors(&vs, &Value::Object(c.clone()), false);
    let model = llm.model.clone().unwrap_or_default();
    let out = generate_structured_with_schema_retries(&llm, &model, &msgs, &rf, Some(&validate), 4, None, None)
        .await
        .map_err(|e| llm_failure(e, codex(&llm)))?;
    let v = clamp_strings_to_schema_max_length(&drop_repeated_table_header_rows(&strip_code_fence_markers(&Value::Object(out))), &schema);
    Ok(match v {
        Value::Object(m) => m,
        _ => Map::new(),
    })
}

const HTML_SYSTEM_PROMPT: &str = r"
    You are an expert HTML slide editor. Your task is to modify slide HTML content based on user prompts while maintaining proper structure, styling, and functionality.

    Guidelines:
    1. **Preserve Structure**: Maintain the overall HTML structure, including essential containers, classes, and IDs
    2. **Content Updates**: Modify text, images, lists, and other content elements as requested
    3. **Style Consistency**: Keep existing CSS classes and styling unless specifically asked to change them
    4. **Responsive Design**: Ensure modifications work across different screen sizes
    5. **Accessibility**: Maintain proper semantic HTML and accessibility attributes
    6. **Clean Output**: Return only the modified HTML without explanations unless errors occur

    Common Edit Types:
    - Text content changes (headings, paragraphs, lists)
    - Image updates (src, alt text, captions)
    - Layout modifications (adding/removing sections)
    - Style adjustments (colors, fonts, spacing via classes)
    - Interactive elements (buttons, links, forms)

    Error Handling:
    - If the HTML structure is invalid, fix it while making requested changes
    - If a request would break functionality, suggest an alternative approach
    - For unclear prompts, make reasonable assumptions and note any ambiguities

    Output Format:
    Return the complete modified HTML. If the original HTML contains <style> or <script> tags, preserve them unless specifically asked to modify.
";

/// `extract_html_from_response`.
#[must_use]
pub fn extract_html(text: &str) -> Option<String> {
    let start = text.find('<')?;
    let end = text.rfind('>')?;
    (end > start).then(|| text[start..=end].to_owned())
}

/// `get_edited_slide_html`.
pub async fn edit_slide_html(state: &AppState, prompt: &str, html: &str, memory: &str) -> GenResult<String> {
    let llm = crate::llm::resolve_configured_llm(state, false).await.map_err(|e| resolve_failure(e, false))?;
    let memory_block = if memory.is_empty() {
        String::new()
    } else {
        format!("\n        **Retrieved Presentation Memory Context:**\n        {memory}\n")
    };
    let user = format!(
        "\n        Please edit the following slide HTML based on this prompt:\n\n        **Edit Request:** {prompt}\n        {memory_block}\n\n        **Current HTML:**\n        ```html\n        {html}\n        ```\n\n        Return the modified HTML with your changes applied.\n    "
    );
    let model = llm.model.clone().unwrap_or_default();
    let req = get_generate_kwargs(&llm, &model, vec![Message::system(HTML_SYSTEM_PROMPT), Message::user(user)], None, None, None, None);
    let resp = llm.client.generate(&req).await.map_err(|e| llm_failure(crate::llm::utils::LlmUtilError::Llm(e), codex(&llm)))?;
    let text = resp.content.as_ref().and_then(extract_text);
    let Some(text) = text else {
        return Err(super::resolve_failure(crate::llm::LlmCallError::Http(ApiError::http(400, "LLM did not return any content")), codex(&llm)));
    };
    Ok(extract_html(&text).unwrap_or_else(|| html.to_owned()))
}
