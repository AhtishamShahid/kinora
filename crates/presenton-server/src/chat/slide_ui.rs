//! Read-side helpers of `services/chat/slide_ui_helpers.py` (+ the
//! `text_runs_to_tagged_text` of `utils/latex_text.py`): element discovery
//! over a slide's rendered `ui` layout.

use serde_json::{Map, Value, json};

const CONTENT_EDITABLE_ELEMENT_TYPES: [&str; 8] = ["text", "math", "text-list", "table", "image", "chart", "vector", "infographic"];
const VISIBLE_EXTRA_TYPES: [&str; 6] = ["container", "svg", "flex", "grid", "grid-view", "group"];

fn str_of(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(v) => crate::llm::utils::py_str(v),
    }
}

fn get(v: &Value, key: &str) -> Value {
    v.get(key).cloned().unwrap_or(Value::Null)
}

/// `text_runs_to_tagged_text`.
#[must_use]
pub fn runs_text(runs: &Value) -> String {
    let Some(runs) = runs.as_array() else { return String::new() };
    let mut out = String::new();
    for run in runs.iter().filter(|r| r.is_object()) {
        if run.get("type").and_then(Value::as_str) == Some("latex") {
            let latex = run.get("latex").filter(|v| crate::llm::utils::py_truthy(v));
            out.push_str("<latex>");
            out.push_str(&str_of(latex));
            out.push_str("</latex>");
        } else {
            let text = run.get("text").filter(|v| crate::llm::utils::py_truthy(v));
            out.push_str(&str_of(text));
        }
    }
    out
}

/// `_table_value_text`.
#[must_use]
pub fn table_value_text(value: &Value) -> String {
    match value {
        Value::Object(m) => {
            if let Some(runs @ Value::Array(_)) = m.get("runs") {
                let text = runs_text(runs);
                if !text.is_empty() {
                    return text;
                }
            }
            for key in ["text", "content", "value", "label", "data"] {
                if let Some(v) = m.get(key) {
                    return table_value_text(v);
                }
            }
            String::new()
        }
        Value::Array(items) => items.iter().map(table_value_text).collect(),
        Value::Null => String::new(),
        other => crate::llm::utils::py_str(other),
    }
}

/// `_compact_components`.
#[must_use]
pub fn compact_components(layout: &Value) -> Vec<Value> {
    let Some(components) = layout.get("components").and_then(Value::as_array) else { return Vec::new() };
    components
        .iter()
        .filter(|c| c.is_object())
        .map(|c| {
            let elements = c.get("elements").and_then(Value::as_array);
            json!({
                "component_id": get(c, "id"),
                "description": get(c, "description"),
                "element_count": elements.map_or(0, Vec::len),
                "element_types": elements.into_iter().flatten().filter(|e| e.is_object()).map(|e| get(e, "type")).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// `_collect_editable_elements`.
#[must_use]
pub fn collect_editable_elements(layout: &Value, include_visual: bool) -> Vec<Map<String, Value>> {
    let mut out = Vec::new();
    if let Some(root) = layout.get("elements").and_then(Value::as_array) {
        for (i, e) in root.iter().enumerate().filter(|(_, e)| e.is_object()) {
            visit(e, &format!("elements[{i}]"), "", &mut out, include_visual);
        }
    }
    let Some(components) = layout.get("components").and_then(Value::as_array) else { return out };
    for (ci, c) in components.iter().enumerate().filter(|(_, c)| c.is_object()) {
        let cid = match c.get("id") {
            Some(v) if crate::llm::utils::py_truthy(v) => crate::llm::utils::py_str(v),
            _ => String::new(),
        };
        let Some(elements) = c.get("elements").and_then(Value::as_array) else { continue };
        for (ei, e) in elements.iter().enumerate().filter(|(_, e)| e.is_object()) {
            visit(e, &format!("components[{ci}].elements[{ei}]"), &cid, &mut out, include_visual);
        }
    }
    out
}

fn visit(element: &Value, path: &str, cid: &str, out: &mut Vec<Map<String, Value>>, include_visual: bool) {
    let kind = match element.get("type") {
        Some(v) if crate::llm::utils::py_truthy(v) => crate::llm::utils::py_str(v),
        _ => String::new(),
    };
    let content_editable = CONTENT_EDITABLE_ELEMENT_TYPES.contains(&kind.as_str());
    if content_editable || (include_visual && VISIBLE_EXTRA_TYPES.contains(&kind.as_str())) {
        let mut m = Map::new();
        m.insert("path".into(), json!(path));
        m.insert("component_id".into(), json!(cid));
        m.insert("type".into(), json!(kind));
        m.insert("name".into(), get(element, "name"));
        m.insert("decorative".into(), get(element, "decorative"));
        m.insert("content_editable".into(), json!(content_editable));
        m.insert("geometry_editable".into(), json!(true));
        m.insert("content".into(), element_content(element));
        m.insert("style".into(), Value::Object(element_style(element)));
        m.insert("limits".into(), Value::Object(element_limits(element)));
        out.push(m);
    }
    if let Some(child @ Value::Object(_)) = element.get("child") {
        visit(child, &format!("{path}.child"), cid, out, include_visual);
    }
    if let Some(children) = element.get("children").and_then(Value::as_array) {
        for (i, c) in children.iter().enumerate().filter(|(_, c)| c.is_object()) {
            visit(c, &format!("{path}.children[{i}]"), cid, out, include_visual);
        }
    }
}

/// `_element_limits`.
#[must_use]
pub fn element_limits(element: &Value) -> Map<String, Value> {
    const KEYS: [&str; 14] = [
        "max_length", "min_length", "max_items", "min_items", "max_item_length", "min_item_length", "max_columns",
        "min_columns", "max_rows", "min_rows", "max_children", "min_children", "max_value", "min_value",
    ];
    KEYS.iter().filter_map(|k| element.get(*k).map(|v| ((*k).to_owned(), v.clone()))).collect()
}

/// `_element_content`.
#[must_use]
pub fn element_content(e: &Value) -> Value {
    match e.get("type").and_then(Value::as_str) {
        Some("text") => json!({"text": runs_text(&get(e, "runs"))}),
        Some("math") => json!({"latex": get(e, "latex"), "display_mode": e.get("display_mode").cloned().unwrap_or(json!(true))}),
        Some("text-list") => {
            let items = e.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
            json!({"items": items.iter().map(runs_text).collect::<Vec<_>>()})
        }
        Some("table") => {
            let mut columns = e.get("columns").filter(|c| c.is_array());
            if columns.is_none() {
                columns = e.get("headers").filter(|c| c.is_array());
            }
            let columns: Vec<String> = columns.and_then(Value::as_array).into_iter().flatten().map(table_value_text).collect();
            let rows: Vec<Vec<String>> = e
                .get("rows")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_array)
                .map(|row| row.iter().map(table_value_text).collect())
                .collect();
            json!({"columns": columns, "rows": rows})
        }
        Some("chart") => {
            let mut m = Map::new();
            for k in [
                "chart_type", "title", "title_color", "legend_color", "categories", "series", "colors", "axis_color",
                "grid_color", "x_axis", "y_axis", "x_axis_grid", "y_axis_grid", "x_axis_title", "y_axis_title",
                "data_labels", "legend",
            ] {
                m.insert(k.into(), get(e, k));
            }
            Value::Object(m)
        }
        Some("image") => json!({"data": get(e, "data"), "is_icon": get(e, "is_icon")}),
        Some("vector") => {
            let shape = e.get("shape").filter(|v| crate::llm::utils::py_truthy(v)).cloned().unwrap_or(json!("polygon"));
            json!({
                "shape": shape,
                "points": get(e, "points"),
                "closed": get(e, "closed"),
                "curve": get(e, "curve"),
                "corner_radii": get(e, "corner_radii"),
            })
        }
        Some("infographic") => json!({"data": get(e, "data"), "colors": get(e, "colors")}),
        Some("svg") => {
            let len = e.get("svg").and_then(Value::as_str).map_or(0, crate::chat::py::len);
            json!({"svg_length": len})
        }
        _ => Value::Null,
    }
}

/// `_element_style`.
#[must_use]
pub fn element_style(e: &Value) -> Map<String, Value> {
    const KEYS: [&str; 15] = [
        "font", "alignment", "fill", "stroke", "color", "opacity", "shadow", "border_radius", "borderRadius", "padding",
        "marker", "fit", "focus_x", "focus_y", "crop_scale",
    ];
    let mut style: Map<String, Value> = KEYS.iter().filter_map(|k| e.get(*k).map(|v| ((*k).to_owned(), v.clone()))).collect();
    let base = style.get("font").and_then(Value::as_object).cloned().unwrap_or_default();
    let run = first_text_font(e).unwrap_or_default();
    if !base.is_empty() || !run.is_empty() {
        let mut merged = base;
        for (k, v) in run {
            merged.insert(k, v);
        }
        style.insert("font".into(), Value::Object(merged));
    }
    style
}

fn first_run_font(runs: Option<&Value>) -> Option<Map<String, Value>> {
    runs?.as_array()?.iter().find_map(|r| r.get("font").and_then(Value::as_object).cloned())
}

fn table_cell_font(cell: &Value) -> Option<Map<String, Value>> {
    if !cell.is_object() {
        return None;
    }
    if let Some(f) = cell.get("font").and_then(Value::as_object) {
        return Some(f.clone());
    }
    first_run_font(cell.get("runs"))
}

fn first_text_font(e: &Value) -> Option<Map<String, Value>> {
    let non_empty = |f: Option<Map<String, Value>>| f.filter(|m| !m.is_empty());
    match e.get("type").and_then(Value::as_str) {
        Some("text") => first_run_font(e.get("runs")),
        Some("text-list") => {
            for item in e.get("items")?.as_array()? {
                let font = match item {
                    Value::Array(_) => first_run_font(Some(item)),
                    Value::Object(m) => match m.get("font") {
                        Some(Value::Object(f)) => Some(f.clone()),
                        _ => first_run_font(m.get("runs")),
                    },
                    _ => None,
                };
                if let Some(f) = non_empty(font) {
                    return Some(f);
                }
            }
            None
        }
        Some("table") => {
            if let Some(cols) = e.get("columns").and_then(Value::as_array) {
                for c in cols {
                    if let Some(f) = non_empty(table_cell_font(c)) {
                        return Some(f);
                    }
                }
            }
            for row in e.get("rows").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_array) {
                for c in row {
                    if let Some(f) = non_empty(table_cell_font(c)) {
                        return Some(f);
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// `_resolve_element_path`.
pub fn resolve_element_path<'a>(layout: &'a Value, path: &str) -> Result<&'a Value, String> {
    let mut current = layout;
    for segment in path.split('.') {
        if segment == "child" {
            match current.get("child") {
                Some(c @ Value::Object(_)) => current = c,
                _ => return Err(format!("Invalid element path segment: {segment}")),
            }
            continue;
        }
        let parsed = segment.split_once('[').and_then(|(key, rest)| {
            let index = rest.strip_suffix(']')?;
            (matches!(key, "components" | "elements" | "children") && !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
                .then(|| (key, index.parse::<usize>().unwrap_or(usize::MAX)))
        });
        let Some((key, index)) = parsed else { return Err(format!("Invalid element path segment: {segment}")) };
        let Some(values) = current.get(key).and_then(Value::as_array) else {
            return Err(format!("Invalid element path segment: {segment}"));
        };
        match values.get(index) {
            Some(v @ Value::Object(_)) => current = v,
            _ => return Err(format!("Invalid element path index: {segment}")),
        }
    }
    if current.get("type").is_some_and(Value::is_string) {
        Ok(current)
    } else {
        Err("Path does not resolve to an element.".into())
    }
}
