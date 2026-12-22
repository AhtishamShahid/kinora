//! `PresentationChatMemoryLayer._apply_template_content_to_ui` and its
//! helpers: saved slide content written into a template layout's UI.
//!
//! DEDUP: `generation/hydrate.rs` ports the same-named helpers of
//! `endpoints/presentation.py`, which differ from the memory layer's copy
//! (component key matching, chart normalization through the theme, the
//! `__presenton_manual_position` drop, table cells), so this is kept apart.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use serde_json::{Map, Value, json};

use crate::chat::ui_edit::{self, EditResult, Obj, replacement_runs_bold, table_cell_text_value, template_asset_prompt, template_asset_url};
use crate::chat::{infographic, py};
use crate::llm::utils::{py_str, py_truthy};
use crate::template_v2::content::{hydrate_repeated_top_level_groups, infographic_markdown_to_plain_text, repeated_child_source_index};

const GENERATED_TYPES: [&str; 7] = ["text", "math", "image", "text-list", "table", "chart", "infographic"];

#[allow(clippy::unwrap_used)]
static NUMERIC_TOKEN: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(r"_\d+(?=_|$)").unwrap());

/// What the helpers need besides the values.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub theme: Option<&'a Value>,
    pub app_data: &'a Path,
}

/// `_apply_template_content_to_ui`.
pub fn apply_content_to_ui(ui: &mut Value, content: &Value, ctx: Ctx<'_>) -> EditResult {
    let empty = Map::new();
    let content = content.as_object().unwrap_or(&empty);
    let Some(Value::Array(components)) = ui.get_mut("components") else { return Ok(()) };
    let id_of = |c: &Obj| c.get("id").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for c in components.iter().filter_map(Value::as_object) {
        *counts.entry(id_of(c)).or_default() += 1;
    }
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut used: Vec<String> = Vec::new();
    for component in components.iter_mut().filter_map(Value::as_object_mut) {
        let id = id_of(component);
        let occurrence = *seen.get(&id).unwrap_or(&0);
        seen.insert(id.clone(), occurrence + 1);
        let mut candidates = vec![id.clone()];
        if counts.get(&id).copied().unwrap_or(0) > 1 {
            candidates.insert(0, format!("{id}_{occurrence}"));
        }
        let mut found = None;
        for key in candidates {
            if used.contains(&key) {
                continue;
            }
            if let Some(v @ Value::Object(_)) = content.get(&key) {
                found = Some(v.clone());
                used.push(key);
                break;
            }
        }
        let Some(component_content) = found else { continue };
        apply_component_content(component, &component_content, ctx)?;
    }
    Ok(())
}

fn apply_component_content(component: &mut Obj, content: &Value, ctx: Ctx<'_>) -> EditResult {
    let Some(Value::Array(elements)) = component.get("elements") else { return Ok(()) };
    let mut failure: Option<String> = None;
    let groups = hydrate_repeated_top_level_groups(elements, content, |element, item| {
        let mut element = element;
        if let Value::Object(m) = &mut element
            && let Err(e) = apply_element_content(m, item, ctx, true, None, None)
        {
            failure = Some(e);
            return None;
        }
        Some(element)
    });
    if let Some(e) = failure {
        return Err(e);
    }
    if let Some(groups) = groups {
        component.insert("elements".into(), Value::Array(groups));
        return Ok(());
    }
    if let Some(Value::Array(elements)) = component.get_mut("elements") {
        apply_elements_content(elements, content, ctx, false, None)?;
    }
    Ok(())
}

fn apply_elements_content(elements: &mut [Value], content: &Value, ctx: Ctx<'_>, direct: bool, occurrences: Option<&mut HashMap<String, usize>>) -> EditResult {
    let mut local = HashMap::new();
    let occ = match occurrences {
        Some(o) => o,
        None => &mut local,
    };
    for e in elements.iter_mut().filter_map(Value::as_object_mut) {
        apply_element_content(e, content, ctx, direct, None, Some(&mut *occ))?;
    }
    Ok(())
}

fn name_candidates(name: &str) -> Vec<String> {
    let without = NUMERIC_TOKEN.replace_all(name, "").into_owned();
    let without_prefix = match without.split_once('_') {
        Some((_, rest)) => rest.to_owned(),
        None => without.clone(),
    };
    let mut out: Vec<String> = Vec::new();
    for c in [name.to_owned(), without, without_prefix] {
        if !c.is_empty() && !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

fn content_value(content: &Obj, name: &str, preferred: Option<&[String]>) -> Option<Value> {
    let mut candidates: Vec<String> = Vec::new();
    for c in preferred.unwrap_or(&[]).iter().cloned().chain(name_candidates(name)) {
        if !c.is_empty() && !candidates.contains(&c) {
            candidates.push(c);
        }
    }
    candidates.iter().find_map(|c| content.get(c).cloned())
}

fn apply_element_content(
    element: &mut Obj,
    content: &Value,
    ctx: Ctx<'_>,
    direct: bool,
    preferred: Option<Vec<String>>,
    occurrences: Option<&mut HashMap<String, usize>>,
) -> EditResult {
    let empty = Map::new();
    let values = content.as_object().unwrap_or(&empty);
    let element_type = element.get("type").and_then(Value::as_str).map(str::to_owned);
    let et = element_type.as_deref().unwrap_or("");
    let mut occurrences = occurrences;
    let mut value: Option<Value> = None;
    if let Some(Value::String(name)) = element.get("name") {
        if direct && matches!(et, "container" | "flex" | "grid" | "group") {
            if let Some(v) = values.get(name) {
                value = Some(v.clone());
            } else if values.len() == 1 {
                value = name_candidates(name).iter().skip(1).find_map(|c| values.get(c).cloned());
            }
        } else {
            let mut preferred = preferred;
            if preferred.is_none()
                && let Some(occ) = occurrences.as_deref_mut()
            {
                let i = *occ.get(name).unwrap_or(&0);
                occ.insert(name.clone(), i + 1);
                if i > 0 {
                    let key = format!("{name}_{}", i + 1);
                    if values.contains_key(&key) {
                        preferred = Some(vec![key]);
                    }
                }
            }
            value = content_value(values, name, preferred.as_deref());
        }
    }
    let has = value.is_some();
    let generated = element.get("decorative") == Some(&Value::Bool(false)) && GENERATED_TYPES.contains(&et) && element_type.is_some();
    if let Some(v) = &value
        && generated
    {
        return set_element_value(element, v, ctx);
    }
    if direct && !has && generated {
        return set_element_value(element, content, ctx);
    }
    let nested_content = match &value {
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Object(values.clone()),
    };
    let nested_direct = direct && !has;
    let mut fresh: HashMap<String, usize> = HashMap::new();
    let mut nested_occ: Option<&mut HashMap<String, usize>> =
        if matches!(value, Some(Value::Object(_))) { Some(&mut fresh) } else { occurrences };

    if let Some(Value::Object(child)) = element.get_mut("child") {
        apply_element_content(child, &nested_content, ctx, nested_direct, None, nested_occ.as_deref_mut())?;
    }
    if let Some(Value::Array(children)) = element.get_mut("children") {
        if let Some(Value::Array(items)) = &value
            && !children.is_empty()
        {
            let template_count = i64::try_from(children.len()).unwrap_or(i64::MAX);
            let content_count = i64::try_from(items.len()).unwrap_or(i64::MAX);
            let mut next = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                let idx = repeated_child_source_index(i64::try_from(i).unwrap_or(i64::MAX), template_count, content_count, et == "group");
                let idx = if idx < 0 { template_count + idx } else { idx };
                let mut source = usize::try_from(idx).ok().and_then(|i| children.get(i)).cloned().unwrap_or(Value::Null);
                if let Value::Object(m) = &mut source {
                    m.shift_remove("__presenton_manual_position");
                    apply_element_content(m, item, ctx, true, None, None)?;
                }
                next.push(source);
            }
            element.insert("children".into(), Value::Array(next));
            return Ok(());
        }
        apply_elements_content(children, &nested_content, ctx, nested_direct, nested_occ)?;
    }
    Ok(())
}

fn text_value(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(_) => Some(py_str(v)),
        Value::Object(m) => match m.get("text") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(n @ Value::Number(_)) => Some(py_str(n)),
            _ => None,
        },
        _ => None,
    }
}

fn set_element_value(element: &mut Obj, value: &Value, ctx: Ctx<'_>) -> EditResult {
    match element.get("type").and_then(Value::as_str).unwrap_or_default() {
        "text" => {
            let Some(text) = text_value(value).filter(|t| !t.is_empty()) else { return Ok(()) };
            let runs = replacement_runs_bold(element.get("runs"), &text, element.get("font"));
            let latex = runs.iter().any(|r| r.get("type").and_then(Value::as_str) == Some("latex"));
            element.insert("runs".into(), Value::Array(runs));
            if latex {
                element.shift_remove("text");
            } else {
                element.insert("text".into(), json!(text));
            }
        }
        "math" => {
            let Some(latex) = text_value(value) else { return Ok(()) };
            let mut n = py::strip(&latex).to_owned();
            if n.is_empty() {
                return Ok(());
            }
            if n.starts_with("$$") && n.ends_with("$$") || n.starts_with("\\[") && n.ends_with("\\]") {
                py::strip(&py::slice(&n, 2, py::len(&n).saturating_sub(2))).clone_into(&mut n);
            }
            element.insert("latex".into(), json!(py::take(&n, 4000)));
        }
        "text-list" => {
            let Value::Array(items) = value else { return Ok(()) };
            let source: Vec<Value> = element.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
            let font = element.get("font").cloned();
            let new: Vec<Value> = items
                .iter()
                .enumerate()
                .map(|(i, item)| Value::Array(replacement_runs_bold(source.get(i), &text_value(item).unwrap_or_default(), font.as_ref())))
                .collect();
            element.insert("items".into(), Value::Array(new));
        }
        "image" => {
            if let Some(url) = template_asset_url(value, ctx.app_data).filter(|u| !u.is_empty()) {
                element.insert("data".into(), json!(url));
                crate::generation::hydrate::normalize_generated_image_fit(element, Some(&url));
                let is_icon = element.get("is_icon") == Some(&json!(true));
                if let Some(p) = template_asset_prompt(value, is_icon) {
                    element.insert("prompt".into(), json!(p));
                }
            }
        }
        "chart" => {
            if let Value::Object(chart) = value {
                ui_edit::apply_chart_content_update(element, chart, ctx.theme)?;
            }
        }
        "infographic" => {
            if let Value::Object(v) = value {
                set_infographic_content(element, v)?;
            }
        }
        "table" => match value {
            Value::Object(v) => {
                if let Some(Value::Array(columns)) = v.get("columns") {
                    let existing: Vec<Value> = element.get("columns").and_then(Value::as_array).cloned().unwrap_or_default();
                    let font = element.get("font").cloned();
                    let cells = table_cells_from_values(&existing, columns, font.as_ref());
                    element.insert("columns".into(), Value::Array(cells));
                }
                if let Some(Value::Array(rows)) = v.get("rows") {
                    set_table_rows(element, rows);
                }
            }
            Value::Array(rows) => set_table_rows(element, rows),
            _ => {}
        },
        _ => {}
    }
    Ok(())
}

fn set_infographic_content(element: &mut Obj, value: &Obj) -> EditResult {
    if let Some(data @ Value::Object(_)) = value.get("data") {
        let Value::Object(mut incoming) = infographic_markdown_to_plain_text(data) else { return Ok(()) };
        let merged = match element.get("data") {
            Some(Value::Object(current)) => {
                if let Some(t @ Value::String(_)) = current.get("type") {
                    incoming.insert("type".into(), t.clone());
                }
                let mut m = current.clone();
                m.extend(incoming);
                m
            }
            _ => incoming,
        };
        if let Some(Value::String(t)) = merged.get("type") {
            let normalized = infographic::normalize_data(&t.clone(), &merged)?;
            element.insert("data".into(), Value::Object(normalized));
        }
    }
    if let Some(Value::Array(colors)) = value.get("colors") {
        let kept: Vec<Value> = colors.iter().filter(|c| matches!(c, Value::String(s) if !py::strip(s).is_empty())).cloned().collect();
        element.insert("colors".into(), Value::Array(kept));
    }
    if let Some(Value::String(c)) = value.get("text_color")
        && !py::strip(c).is_empty()
    {
        element.insert("text_color".into(), json!(c));
    }
    Ok(())
}

fn table_cells_from_values(existing: &[Value], values: &[Value], fallback_font: Option<&Value>) -> Vec<Value> {
    let fallback_cell = existing.last();
    values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let existing_cell = existing.get(i).or(fallback_cell);
            let existing_runs = existing_cell.and_then(|c| c.as_object()).and_then(|c| c.get("runs")).cloned();
            let mut cell = existing_cell.and_then(Value::as_object).cloned().unwrap_or_default();
            let font = cell.get("font").filter(|f| py_truthy(f)).cloned().or_else(|| fallback_font.cloned());
            let runs = replacement_runs_bold(existing_runs.as_ref(), &table_cell_text_value(v), font.as_ref());
            cell.insert("runs".into(), Value::Array(runs));
            Value::Object(cell)
        })
        .collect()
}

fn set_table_rows(element: &mut Obj, rows: &[Value]) {
    let existing: Vec<Value> = element.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
    let font = element.get("font").cloned();
    let mut next = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let Value::Array(row) = row else { continue };
        let existing_row: Vec<Value> = existing.get(i).and_then(Value::as_array).cloned().unwrap_or_default();
        next.push(Value::Array(table_cells_from_values(&existing_row, row, font.as_ref())));
    }
    element.insert("rows".into(), Value::Array(next));
}
