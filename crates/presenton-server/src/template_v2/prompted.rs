//! `templates/v2/generation.py::generate_prompted_slide_layout`: a new
//! template layout from a text request, using the template's own layouts
//! and merged components as context.

use std::collections::HashSet;
use std::sync::LazyLock;

use presenton_llm::Message;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::llm::{self, OutputModel, StructuredError, TemplateLlm};
use super::char_len;
use crate::py::py_strip;
use crate::pyjson::dumps_unicode;

const MAX_REFERENCE_LAYOUTS: usize = 4;
const MAX_REUSABLE_COMPONENTS: usize = 8;
const MAX_CONTEXT_CHARS: i64 = 160_000;
const DEFAULT_VALIDATION_RETRIES: usize = 5;

static ID_PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9_]{2,79}$").expect("regex"));
static TERM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z0-9]+").expect("regex"));

/// `_search_terms`.
fn search_terms(value: &str) -> HashSet<String> {
    TERM.find_iter(&value.to_lowercase()).map(|m| m.as_str().to_owned()).filter(|t| t.chars().count() > 2).collect()
}

/// `_template_context_match_score`.
fn match_score(terms: &HashSet<String>, values: &[&str]) -> usize {
    let searchable = values.join(" ").to_lowercase().replace('_', " ");
    terms.iter().filter(|t| searchable.contains(t.as_str())).count()
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// `_prompted_layout_context`. `layouts` is a `SlideLayouts` dump and
/// `merged` a `MergedComponents` dump (both `exclude_none`).
fn prompted_layout_context(prompt: &str, layouts: &[Value], merged: Option<&[Value]>, name: Option<&str>, description: Option<&str>, fonts: &Map<String, Value>) -> Value {
    let terms = search_terms(prompt);
    let mut ranked: Vec<(usize, usize, &Value)> = layouts
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let mut values = vec![s(&l["id"]), s(&l["description"])];
            values.extend(l["components"].as_array().into_iter().flatten().map(|c| s(&c["description"])));
            (match_score(&terms, &values), i, l)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let selected_layouts: Vec<Value> = ranked.iter().take(MAX_REFERENCE_LAYOUTS).map(|(_, _, l)| (*l).clone()).collect();
    let mut components: Vec<(usize, usize, &Value)> = merged
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(i, c)| (match_score(&terms, &[s(&c["id"]), s(&c["description"])]), i, c))
        .collect();
    components.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let selected_components: Vec<Value> = components.iter().take(MAX_REUSABLE_COMPONENTS).map(|(_, _, c)| (*c).clone()).collect();
    let mut font_names: Vec<&String> = fonts.keys().collect();
    font_names.sort();
    let mut context = json!({
        "template": {
            "name": name,
            "description": description,
            "fonts": font_names,
            "existing_layout_ids": layouts.iter().map(|l| l["id"].clone()).collect::<Vec<_>>(),
        },
        "reference_layouts": selected_layouts,
        "reusable_components": selected_components,
    });
    while char_len(&dumps_unicode(&context)) > MAX_CONTEXT_CHARS {
        if let Some(c) = context["reusable_components"].as_array_mut().filter(|c| !c.is_empty()) {
            c.pop();
            continue;
        }
        if let Some(l) = context["reference_layouts"].as_array_mut().filter(|l| l.len() > 1) {
            l.pop();
            continue;
        }
        break;
    }
    context
}

/// `_contains_editable_template_content`.
fn contains_editable_content(v: &Value) -> bool {
    match v {
        Value::Object(m) => (m.get("decorative") == Some(&Value::Bool(false)) && m.get("type").is_some_and(Value::is_string)) || m.values().any(contains_editable_content),
        Value::Array(a) => a.iter().any(contains_editable_content),
        _ => false,
    }
}

/// `generate_prompted_slide_layout`: a validated `SlideLayout` dump
/// (`exclude_none`). `llm` is the resolved provider (upstream resolves it
/// first, inside the generation thread).
pub async fn generate_prompted_slide_layout(
    llm: &TemplateLlm,
    prompt: &str,
    template_layouts: &[Value],
    merged_components: Option<&[Value]>,
    template_name: Option<&str>,
    template_description: Option<&str>,
    fonts: &Map<String, Value>,
) -> Result<Value, StructuredError> {
    let prompt = py_strip(prompt);
    if prompt.is_empty() {
        return Err(StructuredError::Value("Prompt is required".into()));
    }
    let context = prompted_layout_context(prompt, template_layouts, merged_components, template_name, template_description, fonts);
    let existing: HashSet<String> = template_layouts.iter().map(|l| s(&l["id"]).to_owned()).collect();
    let validate = move |layout: &Value| -> Result<(), String> {
        let id = s(&layout["id"]);
        if !ID_PATTERN.is_match(id) {
            return Err("layout.id must be snake_case and begin with a lowercase letter".into());
        }
        if existing.contains(id) {
            return Err(format!("layout.id '{id}' already exists; create a unique layout id"));
        }
        if layout["components"].as_array().is_none_or(Vec::is_empty) {
            return Err("layout.components must contain at least one component".into());
        }
        if !contains_editable_content(layout) {
            return Err("layout must contain at least one semantic element with decorative=false".into());
        }
        Ok(())
    };
    let messages = vec![
        Message::system(llm::prompt("GENERATE_PROMPTED_TEMPLATE_LAYOUT_SYSTEM_PROMPT")),
        llm::user_text(format!("User request:\n{prompt}\n\nTemplate context:\n{}", dumps_unicode(&context))),
    ];
    let generated = llm::generation_structured(
        llm,
        messages,
        "prompted template layout",
        OutputModel::SlideLayout,
        "PromptedTemplateLayoutResponse",
        DEFAULT_VALIDATION_RETRIES,
        Some(&validate),
        16_000,
    )
    .await?;
    let layout = crate::template_schema::normalize_slide_layout(&generated).map_err(StructuredError::Value)?;
    Ok(super::certified::replace_content_image_urls(layout, true))
}
