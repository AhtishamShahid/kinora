//! Generated slide content into template slide UI: the
//! `_apply_template_content_*` helpers of `endpoints/presentation.py`.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde_json::{Map, Value, json};

use super::latex_text::{parse_latex_tags, replace_text_runs};
use super::layout::{is_template_payload, template_slide_ui};
use crate::py::{py_prefix, py_str, py_truthy};
use crate::template_v2::content::{hydrate_repeated_top_level_groups, infographic_markdown_to_plain_text, repeated_child_source_index};

const GENERATED_VALUE_TYPES: &[&str] = &["text", "math", "image", "text-list", "table", "chart", "infographic"];
const STRONG: &[&str] = &["**", "__"];
const EMPHASIS: &[&str] = &["*", "_"];
const ALL_DELIMS: &[&str] = &["**", "__", "*", "_"];
const CHART_TYPES: &[&str] = &[
    "area", "bar", "bubble", "donut", "horizontal_bar", "horizontal_stacked_bar", "line", "pie", "polar_area", "radar", "scatter",
    "stacked_bar",
];

#[allow(clippy::unwrap_used)]
static NUMERIC_TOKEN: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(r"_\d+(?=_|$)").unwrap());

fn table_text_font() -> Value {
    json!({"family": "Sniglet", "size": 12, "color": "#082314"})
}
fn table_header_font() -> Value {
    json!({"family": "Sniglet", "size": 12, "color": "#082314", "bold": true})
}
fn table_cell_fill() -> Value {
    json!({"color": "#F8F4E9", "opacity": 1})
}
fn table_cell_stroke() -> Value {
    json!({"color": "#D8D3C4", "opacity": 1, "width": 1})
}

fn sub_numeric(name: &str, rep: &str) -> String {
    NUMERIC_TOKEN.try_replacen(name, 0, rep).map_or_else(|_| name.to_owned(), std::borrow::Cow::into_owned)
}

/// `_template_component_content_keys`.
#[must_use]
pub fn component_content_keys(components: &[Value]) -> Vec<String> {
    let ids: Vec<String> = components
        .iter()
        .enumerate()
        .map(|(i, c)| match c.get("id") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => format!("component_{i}"),
        })
        .collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for id in &ids {
        *counts.entry(id).or_default() += 1;
    }
    let mut indexes: HashMap<&str, usize> = HashMap::new();
    let mut used = HashSet::new();
    let mut keys = Vec::new();
    for id in &ids {
        let occ = *indexes.get(id.as_str()).unwrap_or(&0);
        indexes.insert(id, occ + 1);
        let base = if counts[id.as_str()] > 1 { format!("{id}_{occ}") } else { id.clone() };
        let mut key = base.clone();
        let mut suffix = 1;
        while used.contains(&key) {
            key = format!("{base}_{suffix}");
            suffix += 1;
        }
        used.insert(key.clone());
        keys.push(key);
    }
    keys
}

/// `_apply_template_content_to_ui`.
#[must_use]
pub fn apply_content_to_ui(ui: &Value, content: &Value) -> Value {
    let Some(components) = ui.get("components").and_then(Value::as_array).filter(|c| !c.is_empty()) else { return ui.clone() };
    let keys = component_content_keys(components);
    let empty = Map::new();
    let content = content.as_object().unwrap_or(&empty);
    let mut hydrated = ui.clone();
    let Some(Value::Array(comps)) = hydrated.get_mut("components") else { return hydrated };
    for (index, component) in comps.iter_mut().enumerate() {
        let Value::Object(component) = component else { continue };
        let mut cc = content.get(&keys[index]).filter(|v| v.is_object());
        if cc.is_none()
            && let Some(Value::String(id)) = component.get("id")
        {
            cc = content.get(id).filter(|v| v.is_object());
        }
        let cc = cc.cloned().unwrap_or_else(|| Value::Object(Map::new()));
        if let Some(Value::Array(elements)) = component.get("elements") {
            let groups = hydrate_repeated_top_level_groups(elements, &cc, |el, item| Some(apply_to_element(&el, item, true, None, None)));
            let new = match groups {
                Some(g) => g,
                None => apply_to_element_list(elements, &cc, false, None),
            };
            component.insert("elements".into(), Value::Array(new));
        }
    }
    hydrated
}

/// `_hydrate_template_slide_ui`: the slide's UI with its content applied.
#[must_use]
pub fn hydrate_slide_ui(ui: &Value, layout_id: &str, content: &Value, payload: &Value) -> Value {
    if !is_template_payload(payload) {
        return ui.clone();
    }
    let ui = if ui.is_object() { Some(ui.clone()) } else { template_slide_ui(payload, layout_id) };
    match ui {
        Some(ui) => apply_content_to_ui(&ui, content),
        None => Value::Null,
    }
}

pub(crate) fn name_candidates(name: &str) -> Vec<String> {
    let without = sub_numeric(name, "");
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

pub(crate) fn content_value<'a>(content: &'a Map<String, Value>, name: &str, preferred: Option<&[String]>) -> Option<&'a Value> {
    let mut cands: Vec<String> = Vec::new();
    for c in preferred.unwrap_or(&[]).iter().cloned().chain(name_candidates(name)) {
        if !c.is_empty() && !cands.contains(&c) {
            cands.push(c);
        }
    }
    cands.iter().find_map(|c| content.get(c))
}

fn repeated_keys_for_name(name: &str, content: &Map<String, Value>, occ: &mut HashMap<String, usize>) -> Option<Vec<String>> {
    let i = *occ.get(name).unwrap_or(&0);
    occ.insert(name.to_owned(), i + 1);
    if i == 0 {
        return None;
    }
    let key = format!("{name}_{}", i + 1);
    content.contains_key(&key).then(|| vec![key])
}

fn apply_to_element(
    element: &Value,
    content: &Value,
    direct_value: bool,
    preferred: Option<Vec<String>>,
    name_occurrences: Option<&mut HashMap<String, usize>>,
) -> Value {
    let Value::Object(el) = element else { return element.clone() };
    let empty = Map::new();
    let values = content.as_object().unwrap_or(&empty);
    let el_type = el.get("type").and_then(Value::as_str).unwrap_or("");
    let name = el.get("name").and_then(Value::as_str).filter(|s| !s.is_empty());
    let mut value: Option<&Value> = None;
    let mut occurrences = name_occurrences;
    if let Some(name) = name {
        if direct_value && matches!(el_type, "container" | "flex" | "grid" | "group") {
            if let Some(v) = values.get(name) {
                value = Some(v);
            } else if values.len() == 1 {
                value = name_candidates(name).iter().skip(1).find_map(|c| values.get(c));
            }
        } else {
            let mut preferred = preferred;
            if preferred.is_none()
                && let Some(occ) = occurrences.as_deref_mut()
            {
                preferred = repeated_keys_for_name(name, values, occ);
            }
            value = content_value(values, name, preferred.as_deref());
        }
    }
    let has_value = value.is_some();
    let decorative_false = el.get("decorative") == Some(&Value::Bool(false));
    let generated = GENERATED_VALUE_TYPES.contains(&el_type);
    if decorative_false && name.is_some() && has_value && generated {
        return apply_value(el, value.unwrap_or(&Value::Null));
    }
    if direct_value && !has_value && decorative_false && generated {
        return apply_value(el, content);
    }
    let nested_content = match value {
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Object(values.clone()),
    };
    let nested_direct = direct_value && !has_value;
    let mut fresh = HashMap::new();
    let nested_occ: Option<&mut HashMap<String, usize>> = if matches!(value, Some(Value::Object(_))) { Some(&mut fresh) } else { occurrences };
    if el_type == "container" {
        let mut updated = el.clone();
        let child = apply_to_element(el.get("child").unwrap_or(&Value::Null), &nested_content, nested_direct, None, nested_occ);
        updated.insert("child".into(), child);
        return Value::Object(updated);
    }
    if matches!(el_type, "flex" | "grid" | "group") {
        let mut updated = el.clone();
        let children = el.get("children").and_then(Value::as_array).cloned().unwrap_or_default();
        let out = apply_to_children(&children, value, &nested_content, nested_direct, nested_occ, el_type == "group");
        updated.insert("children".into(), Value::Array(out));
        return Value::Object(updated);
    }
    element.clone()
}

fn apply_to_children(
    children: &[Value],
    value: Option<&Value>,
    content: &Value,
    direct_value: bool,
    occ: Option<&mut HashMap<String, usize>>,
    center: bool,
) -> Vec<Value> {
    if let Some(Value::Array(items)) = value
        && !children.is_empty()
    {
        return items
            .iter()
            .enumerate()
            .map(|(i, item)| apply_to_element(&repeated_child(children, i, items.len(), center), item, true, None, None))
            .collect();
    }
    apply_to_element_list(children, content, direct_value, occ)
}

fn py_index<T>(items: &[T], i: i64) -> &T {
    let len = i64::try_from(items.len()).unwrap_or(i64::MAX);
    let idx = if i < 0 { len + i } else { i };
    &items[usize::try_from(idx.clamp(0, len - 1)).unwrap_or(0)]
}

fn repeated_child(children: &[Value], index: usize, count: usize, center: bool) -> Value {
    let to_i = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    let src = repeated_child_source_index(to_i(index), to_i(children.len()), to_i(count), center);
    let mut source = py_index(children, src).clone();
    if let Value::Object(m) = &mut source {
        m.remove(crate::upstream::MANUAL_POSITION);
        if index >= children.len() {
            normalize_repeated_names(&mut source, index);
        }
    }
    source
}

fn normalize_repeated_names(v: &mut Value, index: usize) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| normalize_repeated_names(x, index)),
        Value::Object(m) => {
            if let Some(Value::String(name)) = m.get("name") {
                let n = sub_numeric(name, &format!("_{}", index + 1));
                m.insert("name".into(), Value::String(n));
            }
            for (_, nested) in m.iter_mut() {
                normalize_repeated_names(nested, index);
            }
        }
        _ => {}
    }
}

fn apply_to_element_list(elements: &[Value], content: &Value, direct_value: bool, occ: Option<&mut HashMap<String, usize>>) -> Vec<Value> {
    let mut local = HashMap::new();
    let occ = match occ {
        Some(o) => o,
        None => &mut local,
    };
    elements.iter().map(|e| apply_to_element(e, content, direct_value, None, Some(&mut *occ))).collect()
}

fn apply_value(el: &Map<String, Value>, value: &Value) -> Value {
    match el.get("type").and_then(Value::as_str).unwrap_or("") {
        "text" => apply_text(el, value),
        "math" => apply_math(el, value),
        "image" => apply_image(el, value),
        "text-list" => apply_text_list(el, value),
        "table" => apply_table(el, value),
        "chart" => apply_chart(el, value),
        "infographic" => apply_infographic(el, value),
        _ => Value::Object(el.clone()),
    }
}

fn apply_infographic(el: &Map<String, Value>, value: &Value) -> Value {
    let mut updated = el.clone();
    let Value::Object(v) = value else { return Value::Object(updated) };
    if let Some(data @ Value::Object(_)) = v.get("data") {
        let mut incoming = infographic_markdown_to_plain_text(data);
        match el.get("data") {
            Some(Value::Object(current)) => {
                if let (Some(Value::String(t)), Value::Object(inc)) = (current.get("type"), &mut incoming) {
                    inc.insert("type".into(), json!(t));
                }
                let mut merged = current.clone();
                if let Value::Object(inc) = incoming {
                    for (k, x) in inc {
                        merged.insert(k, x);
                    }
                }
                updated.insert("data".into(), Value::Object(merged));
            }
            _ => {
                updated.insert("data".into(), incoming);
            }
        }
    }
    if let Some(Value::Array(c)) = v.get("colors")
        && !c.is_empty()
    {
        updated.insert("colors".into(), Value::Array(c.clone()));
    }
    Value::Object(updated)
}

fn read_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(_) => Some(py_str(value)),
        Value::Object(m) => match m.get("text") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(n @ Value::Number(_)) => Some(py_str(n)),
            _ => None,
        },
        _ => None,
    }
}

fn apply_math(el: &Map<String, Value>, value: &Value) -> Value {
    let Some(latex) = read_text(value).filter(|s| !s.trim().is_empty()) else { return Value::Object(el.clone()) };
    let n = latex.trim();
    let len = n.chars().count();
    let n = if len > 4 && ((n.starts_with("$$") && n.ends_with("$$")) || (n.starts_with(r"\[") && n.ends_with(r"\]"))) {
        n[2..n.len() - 2].trim()
    } else {
        n
    };
    let mut updated = el.clone();
    updated.insert("latex".into(), json!(py_prefix(n, 4000)));
    Value::Object(updated)
}

fn first_run(runs: Option<&Value>) -> Map<String, Value> {
    match runs {
        Some(Value::Array(a)) => a.first().and_then(Value::as_object).cloned().unwrap_or_default(),
        _ => Map::new(),
    }
}

fn apply_text(el: &Map<String, Value>, value: &Value) -> Value {
    let Some(text) = read_text(value).filter(|s| !s.is_empty()) else { return Value::Object(el.clone()) };
    let mut updated = el.clone();
    let fr = first_run(el.get("runs"));
    updated.insert("runs".into(), Value::Array(runs_from_markdown(&text, &fr, el.get("font"))));
    updated.remove("text");
    Value::Object(updated)
}

/// `_normalize_generated_image_fit`.
pub fn normalize_generated_image_fit(el: &mut Map<String, Value>, url: Option<&str>) {
    if el.get("is_icon") == Some(&Value::Bool(true)) || el.get("fit").and_then(Value::as_str) == Some("cover") {
        return;
    }
    for k in ["clip_path", "clipPath", "clippath"] {
        if let Some(Value::String(s)) = el.get(k)
            && !s.trim().is_empty()
            && s.trim().to_lowercase() != "none"
        {
            return;
        }
    }
    if let Some(u) = url {
        let n = u.trim().to_lowercase();
        if n.starts_with("data:image/svg+xml") {
            return;
        }
        let base = n.split('?').next().unwrap_or("").split('#').next().unwrap_or("");
        // Python `str.endswith`: case-sensitive like upstream.
        #[allow(clippy::case_sensitive_file_extension_comparisons)]
        let is_svg = base.ends_with(".svg");
        if is_svg {
            return;
        }
    }
    el.insert("fit".into(), json!("cover"));
}

fn apply_image(el: &Map<String, Value>, value: &Value) -> Value {
    let Value::Object(v) = value else { return Value::Object(el.clone()) };
    let url = ["image_url", "icon_url", "__image_url__", "__icon_url__", "url"]
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()));
    let Some(url) = url else { return Value::Object(el.clone()) };
    let mut updated = el.clone();
    updated.insert("data".into(), json!(url));
    normalize_generated_image_fit(&mut updated, Some(url));
    let keys: &[&str] = if el.get("is_icon") == Some(&Value::Bool(true)) {
        &["icon_query", "__icon_query__", "query", "prompt"]
    } else {
        &["image_prompt", "__image_prompt__", "prompt", "query"]
    };
    if let Some(p) = keys.iter().find_map(|k| v.get(*k).and_then(Value::as_str).filter(|s| !s.trim().is_empty())) {
        updated.insert("prompt".into(), json!(p));
    }
    Value::Object(updated)
}

fn apply_text_list(el: &Map<String, Value>, value: &Value) -> Value {
    let Value::Array(values) = value else { return Value::Object(el.clone()) };
    let existing = el.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut items = Vec::new();
    for (i, item) in values.iter().enumerate() {
        if let Some(text) = read_text(item).filter(|s| !s.is_empty()) {
            let fr = existing.get(i).and_then(Value::as_array).and_then(|r| r.first()).and_then(Value::as_object).cloned().unwrap_or_default();
            items.push(Value::Array(runs_from_markdown(&text, &fr, el.get("font"))));
        }
    }
    let mut updated = el.clone();
    updated.insert("items".into(), Value::Array(items));
    Value::Object(updated)
}

fn primitive_table_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(_) => Some(py_str(v)),
        _ => None,
    }
}

fn table_text(v: &Value) -> Option<String> {
    let cut = |s: String| py_prefix(&s, 80).to_owned();
    if let Some(t) = primitive_table_text(v) {
        return Some(cut(t));
    }
    let Value::Object(m) = v else { return None };
    if let Some(Value::Array(runs)) = m.get("runs") {
        let t: String = runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect();
        if !t.is_empty() {
            return Some(cut(t));
        }
    }
    for k in ["text", "value"] {
        if let Some(t) = m.get(k).and_then(primitive_table_text) {
            return Some(cut(t));
        }
    }
    None
}

fn apply_table(el: &Map<String, Value>, value: &Value) -> Value {
    let Value::Object(v) = value else { return Value::Object(el.clone()) };
    let tcols = el.get("columns").and_then(Value::as_array).cloned().unwrap_or_default();
    let trows: Vec<Vec<Value>> =
        el.get("rows").and_then(Value::as_array).map(|r| r.iter().filter_map(|x| x.as_array().cloned()).collect()).unwrap_or_default();
    let gcols: Vec<Option<String>> = v.get("columns").and_then(Value::as_array).map(|c| c.iter().map(table_text).collect()).unwrap_or_default();
    let grows: Vec<Vec<Option<String>>> = v
        .get("rows")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_array).map(|row| row.iter().map(table_text).collect()).collect())
        .unwrap_or_default();
    let fallback = trows.last().cloned().unwrap_or_else(|| tcols.clone());
    let mut updated = el.clone();
    let cols = if gcols.is_empty() { tcols.clone() } else { merge_row(&tcols, &gcols, true) };
    updated.insert("columns".into(), Value::Array(cols));
    let rows: Vec<Value> = if grows.is_empty() {
        trows.iter().map(|r| Value::Array(r.clone())).collect()
    } else {
        grows.iter().enumerate().map(|(i, row)| Value::Array(merge_row(trows.get(i).unwrap_or(&fallback), row, false))).collect()
    };
    updated.insert("rows".into(), Value::Array(rows));
    Value::Object(updated)
}

fn merge_row(template: &[Value], texts: &[Option<String>], header: bool) -> Vec<Value> {
    let fallback = template.last();
    texts.iter().enumerate().map(|(i, t)| replace_cell(template.get(i).or(fallback), t.as_deref().unwrap_or(""), header)).collect()
}

/// `v or None`.
fn or_none(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| py_truthy(x))
}

fn replace_cell(cell: Option<&Value>, text: &str, header: bool) -> Value {
    let font = if header { table_header_font() } else { table_text_font() };
    let Some(Value::Object(cell)) = cell else {
        let base: Map<String, Value> = Map::from_iter([("font".to_owned(), font.clone())]);
        return json!({
            "color": table_cell_fill(),
            "stroke": table_cell_stroke(),
            "font": font,
            "runs": runs_from_markdown(text, &base, None),
        });
    };
    let mut updated = cell.clone();
    let fr = first_run(cell.get("runs"));
    let run_font = fr.get("font").filter(|f| f.is_object());
    let next_font = or_none(run_font).or_else(|| or_none(cell.get("font"))).cloned().unwrap_or(font);
    let color = or_none(cell.get("color")).or_else(|| or_none(cell.get("fill"))).cloned().unwrap_or_else(table_cell_fill);
    updated.insert("color".into(), color);
    updated.insert("stroke".into(), or_none(cell.get("stroke")).cloned().unwrap_or_else(table_cell_stroke));
    updated.insert("font".into(), or_none(cell.get("font")).cloned().unwrap_or_else(|| next_font.clone()));
    updated.insert("runs".into(), Value::Array(runs_from_markdown(text, &fr, Some(&next_font))));
    updated.remove("text");
    updated.remove("fill");
    Value::Object(updated)
}

/// `_template_text_runs_from_markdown`.
#[must_use]
pub fn runs_from_markdown(text: &str, first: &Map<String, Value>, fallback_font: Option<&Value>) -> Vec<Value> {
    if parse_latex_tags(text).is_some()
        || first.get("type").and_then(Value::as_str) == Some("latex")
        || (text.starts_with("**") && !text[2..].contains("**"))
    {
        return replace_text_runs(Some(&Value::Array(vec![Value::Object(first.clone())])), text, fallback_font, true);
    }
    let parsed = parse_markdown(text);
    let has_style = parsed.iter().any(|(_, s)| !s.is_empty());
    let base = base_run(first.clone(), fallback_font, has_style);
    let mut runs: Vec<Map<String, Value>> = Vec::new();
    for (t, style) in parsed {
        let mut run = base.clone();
        run.insert("text".into(), json!(t));
        if !style.is_empty() {
            let mut font = run.get("font").and_then(Value::as_object).cloned().unwrap_or_default();
            for (k, v) in style {
                font.insert(k, v);
            }
            run.insert("font".into(), Value::Object(font));
        }
        append_run(&mut runs, run);
    }
    if runs.is_empty() {
        let mut r = base;
        r.insert("text".into(), json!(" "));
        return vec![Value::Object(r)];
    }
    runs.into_iter().map(Value::Object).collect()
}

fn base_run(mut base: Map<String, Value>, fallback_font: Option<&Value>, strip: bool) -> Map<String, Value> {
    let font = base.get("font").cloned();
    if let Some(Value::Object(fb)) = fallback_font {
        let mut merged = fb.clone();
        if let Some(Value::Object(f)) = font {
            for (k, v) in f {
                merged.insert(k, v);
            }
        }
        base.insert("font".into(), Value::Object(merged));
    }
    if strip && let Some(Value::Object(f)) = base.get_mut("font") {
        f.remove("bold");
        f.remove("italic");
    }
    base
}

fn read_delim(text: &str, i: usize, delims: &[&'static str]) -> Option<&'static str> {
    delims.iter().copied().find(|d| text[i..].starts_with(d))
}

fn next_delim(text: &str, start: usize) -> Option<usize> {
    if start > text.len() {
        return None;
    }
    ALL_DELIMS.iter().filter_map(|d| text[start..].find(d).map(|p| p + start)).min()
}

fn next_boundary(text: &str, i: usize) -> usize {
    text[i..].chars().next().map_or(text.len() + 1, |c| i + c.len_utf8())
}

fn parse_markdown(text: &str) -> Vec<(String, Map<String, Value>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let mut matched = false;
        for (delims, key) in [(STRONG, "bold"), (EMPHASIS, "italic")] {
            if let Some(d) = read_delim(text, i, delims)
                && let Some(close) = text[i + d.len()..].find(d).map(|p| p + i + d.len())
                && close > i + d.len()
            {
                out.push((text[i + d.len()..close].to_owned(), Map::from_iter([(key.to_owned(), json!(true))])));
                i = close + d.len();
                matched = true;
                break;
            }
        }
        if matched {
            continue;
        }
        let next = next_delim(text, next_boundary(text, i));
        let end = next.unwrap_or(text.len());
        out.push((text[i..end].to_owned(), Map::new()));
        i = end;
    }
    out
}

fn append_run(runs: &mut Vec<Map<String, Value>>, run: Map<String, Value>) {
    let Some(text) = run.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned) else { return };
    if let Some(prev) = runs.last_mut() {
        let strip = |m: &Map<String, Value>| m.iter().filter(|(k, _)| *k != "text").map(|(k, v)| (k.clone(), v.clone())).collect::<HashMap<_, _>>();
        if strip(prev) == strip(&run)
            && let Some(Value::String(pt)) = prev.get_mut("text")
        {
            pt.push_str(&text);
            return;
        }
    }
    runs.push(run);
}

fn read_data_labels(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Bool(true)) => json!("top"),
        Some(Value::String(s)) => {
            let n = s.trim().to_lowercase();
            if matches!(n.as_str(), "base" | "mid" | "top" | "outside") { json!(n) } else { Value::Null }
        }
        _ => Value::Null,
    }
}

fn apply_chart(el: &Map<String, Value>, value: &Value) -> Value {
    let mut updated = el.clone();
    updated.remove("data_labels_color");
    updated.remove("grid");
    let Value::Object(v) = value else { return Value::Object(updated) };
    let ct = if v.contains_key("chartType") { v.get("chartType") } else { v.get("chart_type") };
    if let Some(Value::String(ct)) = ct
        && CHART_TYPES.contains(&ct.as_str())
    {
        updated.insert("chart_type".into(), json!(ct));
    }
    if let Some(t @ Value::String(_)) = v.get("title") {
        updated.insert("title".into(), t.clone());
    }
    for k in ["categories", "series", "colors"] {
        if let Some(Value::Array(a)) = v.get(k)
            && !a.is_empty()
        {
            updated.insert(k.into(), Value::Array(a.clone()));
        }
    }
    for (s, t) in [
        ("axisColor", "axis_color"),
        ("axis_color", "axis_color"),
        ("gridColor", "grid_color"),
        ("grid_color", "grid_color"),
        ("legendColor", "legend_color"),
        ("legend_color", "legend_color"),
        ("xAxisTitle", "x_axis_title"),
        ("x_axis_title", "x_axis_title"),
        ("yAxisTitle", "y_axis_title"),
        ("y_axis_title", "y_axis_title"),
        ("source", "source"),
    ] {
        if let Some(x @ Value::String(_)) = v.get(s) {
            updated.insert(t.into(), x.clone());
        }
    }
    for (s, t) in [
        ("xAxis", "x_axis"),
        ("x_axis", "x_axis"),
        ("yAxis", "y_axis"),
        ("y_axis", "y_axis"),
        ("xAxisGrid", "x_axis_grid"),
        ("x_axis_grid", "x_axis_grid"),
        ("yAxisGrid", "y_axis_grid"),
        ("y_axis_grid", "y_axis_grid"),
    ] {
        if let Some(x @ Value::Bool(_)) = v.get(s) {
            updated.insert(t.into(), x.clone());
        }
    }
    for k in ["dataLabels", "data_labels"] {
        if v.contains_key(k) {
            updated.insert("data_labels".into(), read_data_labels(v.get(k)));
        }
    }
    Value::Object(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_runs() {
        let r = runs_from_markdown("a **b** c", &Map::new(), None);
        assert_eq!(Value::Array(r), json!([{"text": "a "}, {"text": "b", "font": {"bold": true}}, {"text": " c"}]));
    }
}
