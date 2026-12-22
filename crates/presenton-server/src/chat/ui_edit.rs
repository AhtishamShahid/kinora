//! The update half of `services/chat/slide_ui_helpers.py` (chart/image
//! normalization, insert validation, ungrouping, element content and style
//! updates) plus the slide-UI geometry helpers of `memory_layer.py`
//! (`_sync_ui_text_fields`, boxes, resize scaling, stage fitting).
//!
//! Python dict semantics are kept: an assignment to an existing key keeps
//! its position, `pop` removes in place (`shift_remove`), new keys append.

// `max(1, min(x, hi))` keeps Python's NaN handling, which `clamp` does not;
// the box helpers mirror upstream's single-letter names.
#![allow(clippy::manual_clamp, clippy::many_single_char_names)]

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::chat::{infographic, py, slide_ui};
use crate::generation::latex_text::{normalize_latex, replace_text_runs, text_runs_to_tagged_text};
use crate::llm::utils::{py_round, py_str, py_truthy};

pub type Obj = Map<String, Value>;
pub type EditResult<T = ()> = Result<T, String>;

const SUPPORTED_CHART_TYPES: [&str; 12] = [
    "area", "bar", "bubble", "donut", "horizontal_bar", "horizontal_stacked_bar", "line", "pie", "polar_area", "radar", "scatter",
    "stacked_bar",
];
const DATA_LABEL_POSITIONS: [&str; 4] = ["base", "mid", "top", "outside"];
const VECTOR_MARKERS: [&str; 7] = ["none", "arrow", "stealth", "triangle", "circle", "square", "diamond"];
const REMOVED_GEOMETRY_ELEMENT_TYPES: [&str; 6] = ["circle", "ellipse", "line", "polygon", "rectangle", "vector_shape"];
const DEFAULT_CHART_COLORS: [&str; 8] = ["#7F22FE", "#155DFC", "#F59E0B", "#12B76A", "#EF4444", "#06B6D4", "#8B5CF6", "#64748B"];
const CHART_UPDATE_KEYS: [&str; 17] = [
    "axis_color",
    "categories",
    "chart_type",
    "colors",
    "data_labels",
    "grid_color",
    "legend",
    "legend_color",
    "series",
    "title",
    "title_color",
    "x_axis",
    "x_axis_grid",
    "x_axis_title",
    "y_axis",
    "y_axis_grid",
    "y_axis_title",
];
const TEXT_STYLE_ELEMENT_TYPES: [&str; 4] = ["text", "math", "text-list", "table"];
pub const SLIDE_STAGE_WIDTH: f64 = 1280.0;
pub const SLIDE_STAGE_HEIGHT: f64 = 720.0;

#[allow(clippy::unwrap_used)]
static PATH_SEGMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(components|elements|children)\[(\d+)\]$").unwrap());
#[allow(clippy::unwrap_used)]
static CHART_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[-+]?(?:\d[\d,]*(?:\.\d+)?|\.\d+)(?:[eE][-+]?\d+)?").unwrap());
#[allow(clippy::unwrap_used)]
static HEX_COLOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#?([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$").unwrap());
#[allow(clippy::unwrap_used)]
static NON_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());

// ------------------------------------------------------------ values

/// A Python float as JSON.
#[must_use]
pub fn fv(x: f64) -> Value {
    serde_json::Number::from_f64(x).map_or(Value::Null, Value::Number)
}

/// `_finite_number`: an int or float (not a bool).
#[must_use]
pub fn fin(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        _ => None,
    }
}

/// `isinstance(v, (int, float))` (bools count) as a float.
#[must_use]
pub fn pnum(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}


fn obj_clone(v: Option<&Value>) -> Obj {
    v.and_then(Value::as_object).cloned().unwrap_or_default()
}

fn type_of(m: &Obj) -> String {
    m.get("type").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default()
}

/// `int(x)` for the values a slide JSON can hold.
pub fn py_int(v: &Value) -> EditResult<i64> {
    match v {
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::Number(n) => {
            #[allow(clippy::cast_possible_truncation)]
            Ok(n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64))
        }
        Value::String(s) => {
            let t = py::strip(s).replace('_', "");
            t.parse::<i64>().map_err(|_| format!("invalid literal for int() with base 10: {}", crate::llm::utils::py_repr(v)))
        }
        other => Err(format!("int() argument must be a string, a bytes-like object or a real number, not '{}'", py::type_name(other))),
    }
}

/// `float(x)` for the values a slide JSON can hold.
pub fn py_float(v: &Value) -> EditResult<f64> {
    match v {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => Ok(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => {
            let t = py::strip(s);
            let lower = t.to_lowercase();
            let parsed = match lower.trim_start_matches(['+', '-']) {
                "inf" | "infinity" | "nan" => None,
                _ => t.replace('_', "").parse::<f64>().ok(),
            };
            parsed.ok_or_else(|| format!("could not convert string to float: {}", crate::llm::utils::py_repr(v)))
        }
        other => Err(format!("float() argument must be a string or a real number, not '{}'", py::type_name(other))),
    }
}

/// `_int_or_none`: an int (bools included).
fn int_or_none(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Bool(b)) => Some(i64::from(*b)),
        Some(Value::Number(n)) => n.as_i64(),
        _ => None,
    }
}

/// `int(float)` / `int` of a chart number as JSON.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn number_value(f: f64) -> Value {
    if f.fract() == 0.0 && f.abs() < 9.0e18 { Value::from(f as i64) } else { fv(f) }
}

// ------------------------------------------------------------ charts

/// `_chart_number`.
#[must_use]
pub fn chart_number(v: &Value) -> Option<Value> {
    match v {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(number_value),
        Value::String(s) => {
            let m = CHART_NUMBER.find(py::strip(s))?;
            let f: f64 = m.as_str().replace(',', "").parse().ok()?;
            f.is_finite().then(|| number_value(f))
        }
        _ => None,
    }
}

fn normalize_chart_type(v: Option<&Value>) -> String {
    if let Some(Value::String(s)) = v {
        let n = py::strip(s).to_lowercase();
        if SUPPORTED_CHART_TYPES.contains(&n.as_str()) {
            return n;
        }
    }
    "bar".into()
}

/// `_normalize_chart_series`.
#[must_use]
pub fn normalize_chart_series(v: Option<&Value>, fallback_name: &str) -> Vec<Obj> {
    let Some(Value::Array(items)) = v else { return Vec::new() };
    let mut out = Vec::new();
    for (index, item) in items.iter().take(20).enumerate() {
        let default_name = if index == 0 && !fallback_name.is_empty() { fallback_name.to_owned() } else { format!("Series {}", index + 1) };
        let (raw, name) = match item {
            Value::Object(m) => {
                let raw = match m.get("values") {
                    Some(Value::Array(a)) => a,
                    _ => match m.get("data") {
                        Some(Value::Array(a)) => a,
                        _ => continue,
                    },
                };
                let name = match m.get("name") {
                    Some(Value::String(s)) if !py::strip(s).is_empty() => py::strip(s).to_owned(),
                    _ => default_name,
                };
                (raw, name)
            }
            Value::Array(a) => (a, default_name),
            _ => continue,
        };
        let values: Vec<Value> = raw.iter().take(100).filter_map(chart_number).collect();
        if !values.is_empty() {
            let mut s = Obj::new();
            s.insert("name".into(), json!(name));
            s.insert("values".into(), Value::Array(values));
            out.push(s);
        }
    }
    out
}

fn first_chart_label(values: &[Option<&Value>]) -> String {
    for v in values.iter().flatten() {
        if v.is_null() {
            continue;
        }
        let label = py::strip(&py_str(v)).to_owned();
        if !label.is_empty() {
            return label;
        }
    }
    String::new()
}

/// `_normalize_legacy_chart_data`.
#[must_use]
pub fn normalize_legacy_chart_data(v: Option<&Value>) -> Vec<Obj> {
    let Some(Value::Array(items)) = v else { return Vec::new() };
    let mut rows = Vec::new();
    for item in items.iter().take(100) {
        if let Some(n) = chart_number(item) {
            rows.push(Map::from_iter([("label".to_owned(), json!("")), ("value".to_owned(), n)]));
            continue;
        }
        let Value::Object(m) = item else { continue };
        let Some(number) = [m.get("value"), m.get("data"), m.get("y")].into_iter().flatten().find_map(chart_number) else { continue };
        let mut row = Obj::new();
        row.insert("label".into(), json!(first_chart_label(&[m.get("label"), m.get("name"), m.get("category"), m.get("x")])));
        row.insert("value".into(), number);
        if let Some(c) = normalize_chart_color(m.get("color")) {
            row.insert("color".into(), json!(c));
        }
        rows.push(row);
    }
    rows
}

fn normalize_chart_categories(v: &Value, length: usize) -> Vec<String> {
    let raw: &[Value] = match v {
        Value::Array(a) if !a.is_empty() => a,
        _ => &[],
    };
    let target = length.max(raw.len()).max(1);
    (0..target)
        .map(|i| {
            let s = raw.get(i).map(|x| py::strip(&py_str(x)).to_owned()).unwrap_or_default();
            if s.is_empty() { format!("Item {}", i + 1) } else { s }
        })
        .collect()
}

fn max_value_len(series: &[Obj]) -> usize {
    series.iter().filter_map(|s| s.get("values").and_then(Value::as_array)).map(Vec::len).max().unwrap_or(0)
}

fn validate_chart_shape(chart_type: &str, categories: &[String], series: &[Obj]) -> EditResult {
    if matches!(chart_type, "pie" | "donut") && series.len() > 1 {
        return Err("Pie and donut charts support exactly one series.".into());
    }
    if categories.is_empty() {
        return Ok(());
    }
    for s in series {
        if let Some(Value::Array(v)) = s.get("values")
            && v.len() != categories.len()
        {
            return Err("Each chart series must match the category count.".into());
        }
    }
    Ok(())
}

fn pad_values(v: Option<&Value>, len: usize) -> Vec<Value> {
    let mut out: Vec<Value> = v.and_then(Value::as_array).map(|a| a.iter().take(len).cloned().collect()).unwrap_or_default();
    while out.len() < len {
        out.push(json!(0));
    }
    out
}

/// `_normalize_chart_color`.
#[must_use]
pub fn normalize_chart_color(v: Option<&Value>) -> Option<String> {
    let Some(Value::String(s)) = v else { return None };
    let color = py::strip(s);
    if color.is_empty() {
        return None;
    }
    if let Some(c) = HEX_COLOR.captures(color) {
        let raw = &c[1];
        let full: String = if raw.len() == 3 { raw.chars().flat_map(|ch| [ch, ch]).collect() } else { raw.to_owned() };
        return Some(format!("#{}", full.to_uppercase()));
    }
    Some(color.to_owned())
}

fn read_chart_colors(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().filter_map(|c| normalize_chart_color(Some(c))).collect(),
        _ => Vec::new(),
    }
}

fn theme_colors(theme: Option<&Value>) -> Obj {
    let Some(Value::Object(t)) = theme else { return Obj::new() };
    if let Some(Value::Object(d)) = t.get("data")
        && let Some(Value::Object(c)) = d.get("colors")
    {
        return c.clone();
    }
    obj_clone(t.get("colors").filter(|c| c.is_object()))
}

fn theme_chart_palette(theme: Option<&Value>) -> Vec<String> {
    let colors = theme_colors(theme);
    let palette: Vec<String> = (0..10).filter_map(|i| normalize_chart_color(colors.get(&format!("graph_{i}")))).collect();
    if !palette.is_empty() {
        return palette;
    }
    ["primary", "card", "stroke", "background_text", "primary_text"].iter().filter_map(|k| normalize_chart_color(colors.get(*k))).collect()
}

fn resolve_chart_colors(element: &Obj, theme: Option<&Value>, count: usize) -> Vec<String> {
    let mut source = read_chart_colors(element.get("colors"));
    if source.is_empty() {
        source = theme_chart_palette(theme);
    }
    if source.is_empty() {
        source = vec![normalize_chart_color(element.get("color")).unwrap_or_else(|| DEFAULT_CHART_COLORS[0].to_owned())];
    }
    let target = count.max(source.len()).clamp(1, 12);
    (0..target).map(|i| source[i % source.len()].clone()).collect()
}

fn chart_data_from_series(categories: &[String], series: &[Obj], colors: &[String], chart_type: &str) -> Vec<Value> {
    let zero = vec![json!(0)];
    let values = series.first().and_then(|s| s.get("values")).and_then(Value::as_array).unwrap_or(&zero);
    let category_colors = matches!(chart_type, "pie" | "donut") || series.len() == 1;
    let n = categories.len().max(values.len()).clamp(1, 8);
    (0..n)
        .map(|i| {
            let label = categories.get(i).cloned().unwrap_or_else(|| format!("Item {}", i + 1));
            let value = chart_number(values.get(i).unwrap_or(&json!(0))).filter(|v| v.as_f64() != Some(0.0)).unwrap_or(json!(0));
            let color = if category_colors { &colors[i % colors.len()] } else { &colors[0] };
            json!({"label": label, "value": value, "color": color})
        })
        .collect()
}

fn normalize_data_labels(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Bool(true)) => json!("top"),
        Some(Value::String(s)) => {
            let n = py::strip(s).to_lowercase();
            if DATA_LABEL_POSITIONS.contains(&n.as_str()) { json!(n) } else { Value::Null }
        }
        _ => Value::Null,
    }
}

/// `_normalize_chart_element`.
pub fn normalize_chart_element(element: &mut Obj, theme: Option<&Value>) -> EditResult {
    element.shift_remove("data_labels_color");
    element.shift_remove("dataLabelsColor");
    element.shift_remove("grid");
    if !element.contains_key("title_color")
        && let Some(v) = element.get("titleColor").cloned()
    {
        element.insert("title_color".into(), v);
    }
    if !element.contains_key("legend_color")
        && let Some(v) = element.get("legendColor").cloned()
    {
        element.insert("legend_color".into(), v);
    }
    let chart_type = normalize_chart_type(element.get("chart_type"));
    element.insert("chart_type".into(), json!(chart_type));

    let title_name = element.get("title").filter(|v| py_truthy(v)).map_or_else(|| "Series 1".to_owned(), py_str);
    let legacy = normalize_legacy_chart_data(element.get("data"));
    let mut series = normalize_chart_series(element.get("series"), &title_name);
    if series.is_empty() && !legacy.is_empty() {
        series = vec![Map::from_iter([
            ("name".to_owned(), json!(title_name)),
            ("values".to_owned(), Value::Array(legacy.iter().map(|r| r["value"].clone()).collect())),
        ])];
    }
    if series.is_empty() {
        series = vec![Map::from_iter([("name".to_owned(), json!("Series 1")), ("values".to_owned(), json!([0]))])];
    }
    let legacy_categories = Value::Array(legacy.iter().map(|r| r["label"].clone()).collect());
    let cat_source = element.get("categories").filter(|v| py_truthy(v)).cloned().unwrap_or(legacy_categories);
    let categories = normalize_chart_categories(&cat_source, max_value_len(&series));
    validate_chart_shape(&chart_type, &categories, &series)?;
    let count = categories.len().max(max_value_len(&series)).max(1);
    let categories = normalize_chart_categories(&json!(categories), count);
    for s in &mut series {
        let padded = pad_values(s.get("values"), count);
        s.insert("values".into(), Value::Array(padded));
    }
    if read_chart_colors(element.get("colors")).is_empty() {
        let legacy_colors: Vec<Value> = legacy.iter().filter_map(|r| normalize_chart_color(r.get("color"))).map(Value::String).collect();
        if !legacy_colors.is_empty() {
            element.insert("colors".into(), Value::Array(legacy_colors));
        }
    }
    let color_count = if !matches!(chart_type.as_str(), "pie" | "donut") && series.len() > 1 { series.len() } else { categories.len() };
    let colors = resolve_chart_colors(element, theme, color_count);
    element.insert("colors".into(), json!(colors));
    element.insert("color".into(), json!(colors[0]));
    element.insert("categories".into(), json!(categories));
    let data = chart_data_from_series(&categories, &series, &colors, &chart_type);
    element.insert("series".into(), Value::Array(series.iter().cloned().map(Value::Object).collect()));
    element.insert("data".into(), Value::Array(data));

    let tc = theme_colors(theme);
    let axis = normalize_chart_color(element.get("axis_color"))
        .or_else(|| normalize_chart_color(tc.get("background_text")))
        .or_else(|| normalize_chart_color(tc.get("primary")))
        .unwrap_or_else(|| "#475467".into());
    element.insert("axis_color".into(), json!(axis));
    let grid = normalize_chart_color(element.get("grid_color"))
        .or_else(|| normalize_chart_color(tc.get("stroke")))
        .or_else(|| normalize_chart_color(tc.get("card")))
        .unwrap_or_else(|| "#D0D5DD".into());
    element.insert("grid_color".into(), json!(grid));
    for key in ["title_color", "legend_color"] {
        if let Some(c) = normalize_chart_color(element.get(key)) {
            element.insert(key.into(), json!(c));
        }
    }
    let radial = matches!(chart_type.as_str(), "pie" | "donut" | "polar_area" | "radar");
    let round = matches!(chart_type.as_str(), "pie" | "donut");
    if !element.contains_key("x_axis") && !radial {
        element.insert("x_axis".into(), json!(true));
    }
    if !element.contains_key("y_axis") && !radial {
        element.insert("y_axis".into(), json!(true));
    }
    if !element.contains_key("x_axis_grid") && !round {
        element.insert("x_axis_grid".into(), json!(true));
    }
    if !element.contains_key("y_axis_grid") && !round {
        element.insert("y_axis_grid".into(), json!(true));
    }
    if !element.contains_key("legend") {
        element.insert("legend".into(), json!(round || series.len() > 1));
    }
    let labels = normalize_data_labels(element.get("data_labels"));
    element.insert("data_labels".into(), labels);
    Ok(())
}

/// `_normalize_chart_tree`.
pub fn normalize_chart_tree(node: &mut Value, theme: Option<&Value>) -> EditResult {
    match node {
        Value::Object(m) => {
            if m.get("type").and_then(Value::as_str) == Some("chart") {
                normalize_chart_element(m, theme)?;
            }
            for v in m.values_mut() {
                normalize_chart_tree(v, theme)?;
            }
        }
        Value::Array(a) => {
            for v in a {
                normalize_chart_tree(v, theme)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// `_apply_chart_content_update`.
pub fn apply_chart_content_update(element: &mut Obj, chart: &Obj, theme: Option<&Value>) -> EditResult {
    for key in [
        "chart_type",
        "title",
        "title_color",
        "legend_color",
        "categories",
        "series",
        "colors",
        "axis_color",
        "grid_color",
        "x_axis_title",
        "y_axis_title",
        "x_axis",
        "y_axis",
        "x_axis_grid",
        "y_axis_grid",
        "data_labels",
        "legend",
    ] {
        if let Some(v) = chart.get(key) {
            element.insert(key.into(), v.clone());
        }
    }
    normalize_chart_element(element, theme)
}

/// `_update_chart_element`.
pub fn update_chart_element(element: &mut Obj, chart: &Obj, theme: Option<&Value>) -> EditResult {
    apply_chart_content_update(element, chart, theme)?;
    if let (Some(Value::Array(c)), Some(Value::Array(series))) = (element.get("categories"), element.get("series")) {
        for s in series.iter().filter_map(Value::as_object) {
            if let Some(Value::Array(v)) = s.get("values")
                && v.len() != c.len()
            {
                return Err("Each chart series must match the category count.".into());
            }
        }
    }
    Ok(())
}

/// `_chart_update_has_content`.
#[must_use]
pub fn chart_update_has_content(chart: Option<&Obj>) -> bool {
    chart.is_some_and(|c| CHART_UPDATE_KEYS.iter().any(|k| c.get(*k).is_some_and(|v| !v.is_null())))
}

// ------------------------------------------------------------ insert checks

/// `_chart_element_has_explicit_data`.
#[must_use]
pub fn chart_has_explicit_data(element: &Obj) -> bool {
    let fallback = element.get("title").filter(|v| py_truthy(v)).map_or_else(|| "Series 1".to_owned(), py_str);
    !normalize_chart_series(element.get("series"), &fallback).is_empty() || !normalize_legacy_chart_data(element.get("data")).is_empty()
}

/// `_table_element_has_explicit_data`.
#[must_use]
pub fn table_has_explicit_data(element: &Obj) -> bool {
    let non_empty = |k: &str| element.get(k).and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    (non_empty("columns") || non_empty("headers")) && non_empty("rows")
}

/// `_image_element_has_explicit_data`.
#[must_use]
pub fn image_has_explicit_data(element: &Obj, app_data: &Path) -> bool {
    template_asset_url(&Value::Object(element.clone()), app_data).is_some_and(|u| !u.is_empty() && looks_like_asset_reference(&u))
}

/// `_validate_vector_element`.
pub fn validate_vector_element(element: &Obj) -> EditResult {
    let points = match element.get("points") {
        Some(Value::Array(p)) if p.len() >= 2 => p,
        _ => return Err("Vector elements require at least two numeric points.".into()),
    };
    for p in points {
        if !(pnum(p.get("x")).is_some() && pnum(p.get("y")).is_some() && p.is_object()) {
            return Err("Each vector point must contain numeric x and y values.".into());
        }
    }
    match element.get("shape") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s == "polygon" || s == "ellipse" => {}
        Some(_) => return Err("vector.shape must be 'polygon' or 'ellipse'.".into()),
    }
    match element.get("curve") {
        None | Some(Value::Null) => {}
        Some(Value::Object(c)) if c.get("type").and_then(Value::as_str) == Some("smooth") => {}
        Some(_) => return Err("vector.curve supports only type='smooth'.".into()),
    }
    if let Some(Value::Array(r)) = element.get("corner_radii")
        && r.len() != points.len()
    {
        return Err("vector.corner_radii must match the number of points.".into());
    }
    for field in ["start_marker", "end_marker"] {
        match element.get(field) {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if VECTOR_MARKERS.contains(&s.as_str()) => {}
            Some(_) => return Err(format!("vector.{field} must be a supported line endpoint marker.")),
        }
    }
    Ok(())
}

/// `_validate_infographic_element` (normalizes `data` in place).
pub fn validate_infographic_element(element: &mut Obj) -> EditResult {
    let Some(Value::Object(data)) = element.get("data") else {
        return Err("Infographic elements require a nested data object.".into());
    };
    let t = match data.get("type") {
        Some(Value::String(t)) if infographic::by_type(t).is_some() => t.clone(),
        _ => return Err(format!("infographic.data.type must be a supported infographic type: {}.", infographic::supported_types())),
    };
    let normalized = infographic::normalize_data(&t, data)?;
    element.insert("data".into(), Value::Object(normalized));
    match element.get("colors") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(c)) if !c.is_empty() && c.iter().all(|x| matches!(x, Value::String(s) if !py::strip(s).is_empty())) => Ok(()),
        Some(_) => Err("infographic.colors must be a non-empty string array.".into()),
    }
}

/// `_validate_current_element_model`.
pub fn validate_current_element_model(element: &mut Obj) -> EditResult {
    let t = element.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
    if element.get("type").is_some_and(Value::is_string) && REMOVED_GEOMETRY_ELEMENT_TYPES.contains(&t.as_str()) {
        return Err(format!(
            "Element type '{t}' was removed. Use type='vector' with points, shape='ellipse' for circles/ellipses or shape='polygon' for other shapes, and closed=false for lines."
        ));
    }
    if t == "vector" {
        validate_vector_element(element)?;
    }
    if t == "infographic" {
        validate_infographic_element(element)?;
    }
    Ok(())
}

/// `_validate_visual_insert_tree` (`_validate_chart_insert_tree`).
pub fn validate_visual_insert_tree(node: &mut Value, app_data: &Path) -> EditResult {
    match node {
        Value::Object(m) => {
            validate_current_element_model(m)?;
            let t = m.get("type").and_then(Value::as_str);
            if t == Some("chart") && !chart_has_explicit_data(m) {
                return Err("Chart elements must include numeric data via series.values or data before they can be added.".into());
            }
            if t == Some("table") && !table_has_explicit_data(m) {
                return Err("Table elements must include headers/columns and rows before they can be added.".into());
            }
            if t == Some("image") && !image_has_explicit_data(m, app_data) {
                return Err("Image elements must include an image/icon URL in data before they can be added.".into());
            }
            for v in m.values_mut() {
                validate_visual_insert_tree(v, app_data)?;
            }
        }
        Value::Array(a) => {
            for v in a {
                validate_visual_insert_tree(v, app_data)?;
            }
        }
        _ => {}
    }
    Ok(())
}

// ------------------------------------------------------------ images

/// `normalize_slide_asset_url`.
#[must_use]
pub fn normalize_asset_url(s: &str, app_data: &Path) -> String {
    if s.is_empty() {
        return String::new();
    }
    crate::images::app_data_url(s, app_data)
}

/// `_looks_like_asset_reference`.
#[must_use]
pub fn looks_like_asset_reference(v: &str) -> bool {
    let s = py::strip(v);
    ["http://", "https://", "/app_data/", "/static/", "data:", "blob:"].iter().any(|p| s.starts_with(p))
}

/// `_template_asset_url`.
#[must_use]
pub fn template_asset_url(value: &Value, app_data: &Path) -> Option<String> {
    match value {
        Value::String(s) => Some(normalize_asset_url(s, app_data)),
        Value::Object(m) => {
            let mut fallback = None;
            for key in ["data", "url", "image_url", "icon_url", "__image_url__", "__icon_url__"] {
                if let Some(Value::String(u)) = m.get(key)
                    && !py::strip(u).is_empty()
                {
                    let n = normalize_asset_url(u, app_data);
                    if looks_like_asset_reference(&n) {
                        return Some(n);
                    }
                    if fallback.is_none() {
                        fallback = Some(n);
                    }
                }
            }
            fallback
        }
        _ => None,
    }
}

/// `_template_asset_prompt`.
#[must_use]
pub fn template_asset_prompt(value: &Value, is_icon: bool) -> Option<String> {
    let m = value.as_object()?;
    let keys: [&str; 4] = if is_icon { ["icon_query", "__icon_query__", "query", "prompt"] } else { ["image_prompt", "__image_prompt__", "prompt", "query"] };
    keys.iter().find_map(|k| match m.get(*k) {
        Some(Value::String(s)) if !py::strip(s).is_empty() => Some(s.clone()),
        _ => None,
    })
}

/// `_normalize_image_tree`.
pub fn normalize_image_tree(node: &mut Value, app_data: &Path) {
    match node {
        Value::Object(m) => {
            if m.get("type").and_then(Value::as_str) == Some("image") {
                let snapshot = Value::Object(m.clone());
                if let Some(url) = template_asset_url(&snapshot, app_data).filter(|u| !u.is_empty() && looks_like_asset_reference(u)) {
                    m.insert("data".into(), json!(url));
                }
                m.entry("is_icon").or_insert(json!(false));
                let is_icon = m.get("is_icon") == Some(&json!(true));
                if let Some(p) = template_asset_prompt(&Value::Object(m.clone()), is_icon) {
                    m.entry("prompt").or_insert(json!(p));
                }
            }
            for v in m.values_mut() {
                normalize_image_tree(v, app_data);
            }
        }
        Value::Array(a) => {
            for v in a {
                normalize_image_tree(v, app_data);
            }
        }
        _ => {}
    }
}

/// `_resolve_image_update_payload`.
#[must_use]
pub fn resolve_image_update_payload(text: Option<&str>, items: Option<&[Value]>) -> Option<Value> {
    if let Some(text) = text {
        let stripped = py::strip(text);
        if stripped.is_empty() {
            return None;
        }
        if stripped.starts_with('{')
            && stripped.ends_with('}')
            && let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(stripped)
        {
            return Some(v);
        }
        return Some(json!(text));
    }
    if let Some([only]) = items {
        let c = if py_truthy(only) { py_str(only) } else { String::new() };
        let c = py::strip(&c);
        if !c.is_empty() {
            return Some(json!(c));
        }
    }
    None
}

/// `_looks_like_chart_request`.
#[must_use]
pub fn looks_like_chart_request(value: &str) -> bool {
    if looks_like_asset_reference(value) {
        return false;
    }
    let normalized = crate::generation::text::casefold(value).split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return false;
    }
    let phrases = [
        "pie chart",
        "bar chart",
        "line chart",
        "area chart",
        "donut chart",
        "horizontal bar",
        "horizontal stack bar",
        "horizontal stacked bar",
        "stacked bar",
        "radial chart",
        "chart with",
        "chart showing",
        "dummy metrics",
        "dummy chart",
    ];
    if phrases.iter().any(|p| normalized.contains(p)) {
        return true;
    }
    if !normalized.contains("chart") {
        return false;
    }
    ["pie", "bar", "line", "donut", "metrics", "graph", "visualization"].iter().any(|t| normalized.contains(t))
}

/// `_chart_request_on_image_error`.
pub const CHART_REQUEST_ON_IMAGE_ERROR: &str = "Chart requests must use a chart element, not an image. If the target is an image/icon, delete that component and addComponent with type chart (chart_type bar|horizontal_bar|stacked_bar|line|area|pie|donut|scatter|bubble|radar|polar_area, title, categories, series with values, and optional colors). If the target is already chart, use updateElement with chart.";

/// `_apply_image_element_value`.
pub fn apply_image_element_value(element: &mut Obj, value: &Value, app_data: &Path) -> EditResult {
    let Some(url) = template_asset_url(value, app_data).filter(|u| !u.is_empty()) else {
        return Err("Image/icon updates require `text` with an image or icon URL.".into());
    };
    element.insert("data".into(), json!(url));
    crate::generation::hydrate::normalize_generated_image_fit(element, Some(&url));
    let is_icon = element.get("is_icon") == Some(&json!(true));
    if let Some(p) = template_asset_prompt(value, is_icon) {
        element.insert("prompt".into(), json!(p));
    }
    Ok(())
}

// ------------------------------------------------------------ content updates

fn validate_text_length(text: &str, min: Option<&Value>, max: Option<&Value>, label: &str) -> EditResult {
    let n = i64::try_from(py::len(text)).unwrap_or(i64::MAX);
    if let Some(m) = int_or_none(min)
        && n < m
    {
        return Err(format!("{label} must be at least {m} character(s)."));
    }
    if let Some(m) = int_or_none(max)
        && n > m
    {
        return Err(format!("{label} must be at most {m} character(s)."));
    }
    Ok(())
}

fn has_latex_run(runs: &[Value]) -> bool {
    runs.iter().any(|r| r.get("type").and_then(Value::as_str) == Some("latex"))
}

/// `_update_text_element`.
pub fn update_text_element(element: &mut Obj, text: &str) -> EditResult {
    let label = element.get("name").filter(|v| py_truthy(v)).map_or_else(|| "text".to_owned(), py_str);
    validate_text_length(text, element.get("min_length"), element.get("max_length"), &label)?;
    let runs = replace_text_runs(element.get("runs"), text, element.get("font"), false);
    let latex = has_latex_run(&runs);
    element.insert("runs".into(), Value::Array(runs));
    if latex {
        element.shift_remove("text");
    } else {
        element.insert("text".into(), json!(text));
    }
    Ok(())
}

/// `_update_text_list_element`.
pub fn update_text_list_element(element: &mut Obj, items: &[String]) -> EditResult {
    let n = i64::try_from(items.len()).unwrap_or(i64::MAX);
    if let Some(m) = int_or_none(element.get("min_items"))
        && n < m
    {
        return Err(format!("Text list requires at least {m} item(s)."));
    }
    if let Some(m) = int_or_none(element.get("max_items"))
        && n > m
    {
        return Err(format!("Text list allows at most {m} item(s)."));
    }
    for (i, item) in items.iter().enumerate() {
        validate_text_length(item, element.get("min_item_length"), element.get("max_item_length"), &format!("list item {}", i + 1))?;
    }
    let source: Vec<Value> = element.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
    let font = element.get("font").cloned();
    let new: Vec<Value> = items.iter().enumerate().map(|(i, item)| Value::Array(replace_text_runs(source.get(i), item, font.as_ref(), false))).collect();
    element.insert("items".into(), Value::Array(new));
    Ok(())
}

/// `_update_table_cell`.
pub fn update_table_cell(element: &mut Obj, cell: &Obj) -> EditResult {
    let column_index = usize::try_from(cell.get("column_index").and_then(Value::as_i64).unwrap_or(0)).unwrap_or(0);
    let text = cell.get("text").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default();
    let target = if cell.get("section").and_then(Value::as_str) == Some("columns") {
        match element.get_mut("columns") {
            Some(Value::Array(c)) if column_index < c.len() => &mut c[column_index],
            _ => return Err("Invalid table column index.".into()),
        }
    } else {
        let row_index = match cell.get("row_index") {
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => usize::try_from(n.as_i64().unwrap_or(0)).ok(),
            Some(Value::Bool(b)) => Some(usize::from(*b)),
            _ => None,
        };
        let Some(Value::Array(rows)) = element.get_mut("rows") else { return Err("Invalid table row index.".into()) };
        let Some(row_index) = row_index.filter(|r| *r < rows.len()) else { return Err("Invalid table row index.".into()) };
        match &mut rows[row_index] {
            Value::Array(row) if column_index < row.len() => &mut row[column_index],
            _ => return Err("Invalid table cell column index.".into()),
        }
    };
    let Value::Object(target) = target else { return Err("Target table cell is invalid.".into()) };
    let runs = replace_text_runs(target.get("runs"), &text, target.get("font"), false);
    target.insert("runs".into(), Value::Array(runs));
    Ok(())
}

fn dicts(v: Option<&Value>) -> Vec<Obj> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).cloned().collect()).unwrap_or_default()
}

fn replacement_table_cell(value: &Value, existing: Option<&Obj>) -> Value {
    let mut cell = existing.cloned().unwrap_or_default();
    let runs = replace_text_runs(cell.get("runs"), &slide_ui::table_value_text(value), cell.get("font"), false);
    cell.insert("runs".into(), Value::Array(runs));
    Value::Object(cell)
}

/// `_update_table_element`.
pub fn update_table_element(element: &mut Obj, table: &Obj) -> EditResult {
    let columns = table.get("columns").filter(|v| py_truthy(v)).or_else(|| table.get("headers"));
    let (Some(Value::Array(columns)), Some(Value::Array(rows))) = (columns, table.get("rows")) else {
        return Err("table update requires columns/headers and rows.".into());
    };
    if !rows.iter().all(Value::is_array) {
        return Err("table rows must be lists.".into());
    }
    let count = columns.len();
    if count == 0 {
        return Err("table must contain at least one column.".into());
    }
    if rows.iter().any(|r| r.as_array().map_or(0, Vec::len) != count) {
        return Err("each table row must match the column count.".into());
    }
    let limit = |key: &str, default: usize| -> EditResult<i64> {
        match element.get(key).filter(|v| py_truthy(v)) {
            Some(v) => py_int(v),
            None => Ok(i64::try_from(default).unwrap_or(i64::MAX)),
        }
    };
    let n_cols = i64::try_from(count).unwrap_or(i64::MAX);
    let n_rows = i64::try_from(rows.len()).unwrap_or(i64::MAX);
    let min_columns = limit("min_columns", 0)?;
    let max_columns = limit("max_columns", count.max(100))?;
    let min_rows = limit("min_rows", 0)?;
    let max_rows = limit("max_rows", rows.len().max(100))?;
    if n_cols < min_columns || n_cols > max_columns {
        return Err("table column count is outside this element's limits.".into());
    }
    if n_rows < min_rows || n_rows > max_rows {
        return Err("table row count is outside this element's limits.".into());
    }
    let existing_columns = dicts(element.get("columns"));
    let existing_rows: Vec<Vec<Obj>> = match element.get("rows") {
        Some(Value::Array(r)) => r.iter().filter(|x| x.is_array()).map(|x| dicts(Some(x))).collect(),
        None | Some(Value::Object(_) | Value::String(_)) => Vec::new(),
        Some(other) => return Err(format!("'{}' object is not iterable", py::type_name(other))),
    };
    let new_columns: Vec<Value> = columns.iter().enumerate().map(|(i, v)| replacement_table_cell(v, existing_columns.get(i))).collect();
    let new_rows: Vec<Value> = rows
        .iter()
        .enumerate()
        .map(|(ri, row)| {
            Value::Array(
                row.as_array()
                    .map(|cells| cells.iter().enumerate().map(|(ci, v)| replacement_table_cell(v, existing_rows.get(ri).and_then(|r| r.get(ci)))).collect())
                    .unwrap_or_default(),
            )
        })
        .collect();
    element.insert("columns".into(), Value::Array(new_columns));
    element.insert("rows".into(), Value::Array(new_rows));
    Ok(())
}

/// `_update_vector_element`.
pub fn update_vector_element(element: &mut Obj, vector: &Obj) -> EditResult {
    for key in ["shape", "points", "closed", "curve", "corner_radii", "start_marker", "end_marker"] {
        if let Some(v) = vector.get(key) {
            element.insert(key.into(), v.clone());
        }
    }
    validate_vector_element(element)
}

const INFOGRAPHIC_DATA_KEY_ALIASES: [(&str, &str); 13] = [
    ("afterLabel", "after_label"),
    ("beforeLabel", "before_label"),
    ("centerImage", "center_image"),
    ("centerLabel", "center_label"),
    ("highLabel", "high_label"),
    ("lowLabel", "low_label"),
    ("maxValue", "max_value"),
    ("minValue", "min_value"),
    ("parentId", "parent_id"),
    ("startColor", "start_color"),
    ("textColor", "text_color"),
    ("xAxisLabel", "x_axis_label"),
    ("yAxisLabel", "y_axis_label"),
];

fn normalize_infographic_data_keys(v: &Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(normalize_infographic_data_keys).collect()),
        Value::Object(m) => {
            let mut out = Obj::new();
            for (k, item) in m {
                let key = INFOGRAPHIC_DATA_KEY_ALIASES.iter().find(|(a, _)| a == k).map_or(k.as_str(), |(_, t)| *t);
                out.insert(key.to_owned(), normalize_infographic_data_keys(item));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `_update_infographic_element`.
pub fn update_infographic_element(element: &mut Obj, update: &Obj) -> EditResult {
    if let Some(data) = update.get("data") {
        let patch = normalize_infographic_data_keys(data);
        let mut merged = obj_clone(element.get("data").filter(|d| d.is_object()));
        match patch {
            Value::Object(p) => merged.extend(p),
            Value::Null => return Err("'NoneType' object is not a mapping".into()),
            other => return Err(format!("'{}' object is not a mapping", py::type_name(&other))),
        }
        element.insert("data".into(), Value::Object(merged));
    }
    if let Some(c) = update.get("colors") {
        element.insert("colors".into(), c.clone());
    }
    validate_infographic_element(element)
}

/// `_content_update_requested_for_type`.
#[must_use]
pub fn content_update_requested(element_type: &str, u: &ContentUpdate<'_>) -> bool {
    match element_type {
        "text" | "math" => u.text.is_some(),
        "text-list" => u.items.is_some(),
        "table" => u.table.is_some() || u.table_cell.is_some(),
        "chart" => chart_update_has_content(u.chart),
        "vector" => u.vector.is_some_and(|v| !v.is_empty()),
        "infographic" => u.infographic.is_some_and(|v| !v.is_empty()),
        "image" => resolve_image_update_payload(u.text, u.items).is_some(),
        _ => {
            u.text.is_some()
                || u.items.is_some()
                || u.table_cell.is_some()
                || u.table.is_some()
                || u.chart.is_some()
                || u.vector.is_some()
                || u.infographic.is_some()
        }
    }
}

/// The content fields of an `updateElement` call.
#[derive(Default)]
pub struct ContentUpdate<'a> {
    pub text: Option<&'a str>,
    pub items: Option<&'a [Value]>,
    pub table_cell: Option<&'a Obj>,
    pub table: Option<&'a Obj>,
    pub chart: Option<&'a Obj>,
    pub vector: Option<&'a Obj>,
    pub infographic: Option<&'a Obj>,
}

// ------------------------------------------------------------ style patches

fn merge_font_patch(target: &mut Obj, patch: &Obj) {
    let mut font = obj_clone(target.get("font").filter(|f| f.is_object()));
    for (k, v) in patch {
        font.insert(k.clone(), v.clone());
    }
    target.insert("font".into(), Value::Object(font));
}

fn normalize_font_patch(value: &Obj) -> Obj {
    const ALIASES: [(&str, &str); 24] = [
        ("family", "family"),
        ("fontFamily", "family"),
        ("font_family", "family"),
        ("fontName", "family"),
        ("font_name", "family"),
        ("name", "family"),
        ("size", "size"),
        ("fontSize", "size"),
        ("font_size", "size"),
        ("color", "color"),
        ("fontColor", "color"),
        ("font_color", "color"),
        ("textColor", "color"),
        ("text_color", "color"),
        ("bold", "bold"),
        ("italic", "italic"),
        ("underline", "underline"),
        ("line_height", "line_height"),
        ("lineHeight", "line_height"),
        ("letter_spacing", "letter_spacing"),
        ("letterSpacing", "letter_spacing"),
        ("wrap", "wrap"),
        ("ellipsis", "ellipsis"),
        ("opacity", "opacity"),
    ];
    let mut out = Obj::new();
    for (source, target) in ALIASES {
        if let Some(v) = value.get(source) {
            out.insert(target.into(), v.clone());
        }
    }
    out
}

fn text_font_patch(element_type: &str, patch: &Obj) -> Obj {
    if !TEXT_STYLE_ELEMENT_TYPES.contains(&element_type) {
        return Obj::new();
    }
    let mut font = Obj::new();
    if let Some(Value::Object(raw)) = patch.get("font") {
        font.extend(normalize_font_patch(raw));
    }
    if let Some(Value::String(c)) = patch.get("color")
        && !py::strip(c).is_empty()
    {
        font.insert("color".into(), json!(c));
    }
    font.into_iter().filter(|(_, v)| !v.is_null()).collect()
}

fn apply_direct_color_patch(element: &mut Obj, element_type: &str, value: Option<&Value>, patch: &Obj) {
    let Some(Value::String(color)) = value else { return };
    if py::strip(color).is_empty() {
        return;
    }
    if TEXT_STYLE_ELEMENT_TYPES.contains(&element_type) {
        let mut font = obj_clone(element.get("font").filter(|f| f.is_object()));
        font.insert("color".into(), json!(color));
        element.insert("font".into(), Value::Object(font));
        return;
    }
    if element_type == "vector" {
        let n_points = element.get("points").and_then(Value::as_array).map_or(0, Vec::len);
        let closed = element.get("shape").and_then(Value::as_str) == Some("ellipse")
            || match element.get("closed") {
                Some(Value::Bool(b)) => *b,
                _ => n_points > 2,
            };
        let key = if closed { "fill" } else { "stroke" };
        let mut style = obj_clone(element.get(key).filter(|f| f.is_object()));
        style.insert("color".into(), json!(color));
        element.insert(key.into(), Value::Object(style));
        return;
    }
    if element_type == "infographic" {
        let colors: Vec<Value> = element.get("colors").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut out: Vec<Value> = if colors.is_empty() { vec![json!("#E5E7EB")] } else { vec![colors[0].clone()] };
        out.push(json!(color));
        out.extend(colors.iter().skip(2).cloned());
        element.insert("colors".into(), Value::Array(out));
        return;
    }
    if !patch.contains_key("fill") && matches!(element_type, "container" | "flex" | "grid" | "grid-view" | "group") {
        let mut fill = obj_clone(element.get("fill").filter(|f| f.is_object()));
        fill.insert("color".into(), json!(color));
        element.insert("fill".into(), Value::Object(fill));
    }
}

fn font_patch_table_cell(cell: &mut Value, patch: &Obj) {
    let Value::Object(cell) = cell else { return };
    merge_font_patch(cell, patch);
    if let Some(Value::Array(runs)) = cell.get_mut("runs") {
        for r in runs.iter_mut().filter_map(Value::as_object_mut) {
            merge_font_patch(r, patch);
        }
    }
}

/// `_apply_element_style_patch`.
pub fn apply_element_style_patch(element: &mut Obj, patch: &Obj) {
    let element_type = type_of(element);
    if patch.contains_key("color") {
        apply_direct_color_patch(element, &element_type, patch.get("color"), patch);
    }
    let font = text_font_patch(&element_type, patch);
    if font.is_empty() {
        return;
    }
    match element_type.as_str() {
        "text" => {
            merge_font_patch(element, &font);
            match element.get_mut("runs") {
                Some(Value::Array(runs)) if !runs.is_empty() => {
                    for r in runs.iter_mut().filter_map(Value::as_object_mut) {
                        merge_font_patch(r, &font);
                    }
                }
                _ => {
                    let text = element.get("text").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default();
                    let f = element.get("font").cloned().unwrap_or(Value::Null);
                    element.insert("runs".into(), json!([{"text": text, "font": f}]));
                }
            }
        }
        "math" => merge_font_patch(element, &font),
        "text-list" => {
            merge_font_patch(element, &font);
            let f = element.get("font").cloned().unwrap_or(Value::Null);
            if let Some(Value::Array(items)) = element.get_mut("items") {
                for item in items.iter_mut() {
                    match item {
                        Value::Array(runs) => {
                            for r in runs.iter_mut().filter_map(Value::as_object_mut) {
                                merge_font_patch(r, &font);
                            }
                        }
                        Value::Object(m) => {
                            merge_font_patch(m, &font);
                            if let Some(Value::Array(runs)) = m.get_mut("runs") {
                                for r in runs.iter_mut().filter_map(Value::as_object_mut) {
                                    merge_font_patch(r, &font);
                                }
                            }
                        }
                        Value::String(s) => {
                            *item = json!([{"text": s.clone(), "font": f.clone()}]);
                        }
                        _ => {}
                    }
                }
            }
        }
        "table" => {
            merge_font_patch(element, &font);
            if let Some(Value::Array(columns)) = element.get_mut("columns") {
                for c in columns.iter_mut() {
                    font_patch_table_cell(c, &font);
                }
            }
            if let Some(Value::Array(rows)) = element.get_mut("rows") {
                for row in rows.iter_mut() {
                    if let Value::Array(cells) = row {
                        for c in cells.iter_mut() {
                            font_patch_table_cell(c, &font);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// `_merge_ui_patch` / `ChatTools._merge_dict_patch` (in place).
pub fn merge_ui_patch(target: &mut Obj, patch: &Obj) {
    for (k, v) in patch {
        match (v, target.get_mut(k)) {
            (Value::Object(p), Some(Value::Object(t))) => merge_ui_patch(t, p),
            _ => {
                target.insert(k.clone(), v.clone());
            }
        }
    }
}

// ------------------------------------------------------------ text sync

/// `_table_cell_text_value`.
#[must_use]
pub fn table_cell_text_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(_) | Value::Number(_) | Value::Bool(_) => py_str(v),
        Value::Array(a) => a.iter().map(table_cell_text_value).collect(),
        Value::Object(m) => {
            if let Some(runs @ Value::Array(_)) = m.get("runs") {
                let t = text_runs_to_tagged_text(runs);
                if !t.is_empty() {
                    return t;
                }
            }
            for k in ["text", "latex", "content", "value", "label", "data"] {
                if let Some(x) = m.get(k) {
                    return table_cell_text_value(x);
                }
            }
            String::new()
        }
    }
}

/// `_replacement_runs_from_existing` (Markdown bold parsed).
#[must_use]
pub fn replacement_runs_bold(existing: Option<&Value>, text: &str, font: Option<&Value>) -> Vec<Value> {
    replace_text_runs(existing, text, font, true)
}

fn pick<'a>(m: &'a Obj, keys: [&str; 3]) -> &'a Value {
    static NULL: Value = Value::Null;
    for k in &keys[..2] {
        if let Some(v) = m.get(*k) {
            return v;
        }
    }
    m.get(keys[2]).unwrap_or(&NULL)
}

fn normalized_ui_text_runs(runs: &[Value], fallback_font: Option<&Value>) -> Vec<Value> {
    runs.iter()
        .map(|run| match run {
            Value::Object(r) => {
                let mut next = r.clone();
                if next.get("type").and_then(Value::as_str) == Some("latex") {
                    let latex = table_cell_text_value(pick(&next, ["latex", "content", "value"]));
                    next.insert("latex".into(), json!(normalize_latex(&latex)));
                    next.shift_remove("text");
                } else {
                    let text = table_cell_text_value(pick(&next, ["text", "content", "value"]));
                    next.insert("text".into(), json!(text));
                }
                Value::Object(next)
            }
            other => {
                let mut next = Obj::new();
                next.insert("text".into(), json!(table_cell_text_value(other)));
                if let Some(f @ Value::Object(_)) = fallback_font {
                    next.insert("font".into(), f.clone());
                }
                Value::Object(next)
            }
        })
        .collect()
}

fn normalized_ui_table_cell(cell: &Value, fallback_font: Option<&Value>) -> Value {
    if let Value::Object(c) = cell {
        let mut normalized = c.clone();
        let font = normalized.get("font").filter(|v| py_truthy(v)).cloned().or_else(|| fallback_font.cloned());
        let existing = normalized.get("runs").cloned();
        let normalized_runs = match &existing {
            Some(Value::Array(r)) => normalized_ui_text_runs(r, font.as_ref()),
            _ => Vec::new(),
        };
        let alias = ["text", "content", "value", "label", "data"]
            .iter()
            .find_map(|k| normalized.get(*k).map(table_cell_text_value))
            .unwrap_or_default();
        let runs = if !normalized_runs.is_empty() && (!text_runs_to_tagged_text(&Value::Array(normalized_runs.clone())).is_empty() || alias.is_empty()) {
            normalized_runs
        } else {
            replacement_runs_bold(existing.as_ref(), &alias, font.as_ref())
        };
        normalized.insert("runs".into(), Value::Array(runs));
        return Value::Object(normalized);
    }
    json!({"runs": replacement_runs_bold(None, &table_cell_text_value(cell), fallback_font)})
}

fn sync_ui_table_cells(element: &mut Obj) {
    let fallback = element.get("font").cloned();
    let columns = match element.get("columns") {
        Some(c @ Value::Array(_)) => Some(c.clone()),
        _ => element.get("headers").filter(|h| h.is_array()).cloned(),
    };
    if let Some(Value::Array(cols)) = columns {
        let new: Vec<Value> = cols.iter().map(|c| normalized_ui_table_cell(c, fallback.as_ref())).collect();
        element.insert("columns".into(), Value::Array(new));
    }
    if let Some(Value::Array(rows)) = element.get("rows") {
        let new: Vec<Value> = rows
            .iter()
            .map(|row| match row {
                Value::Array(cells) => Value::Array(cells.iter().map(|c| normalized_ui_table_cell(c, fallback.as_ref())).collect()),
                other => other.clone(),
            })
            .collect();
        element.insert("rows".into(), Value::Array(new));
    }
}

/// `_sync_ui_text_fields`.
pub fn sync_ui_text_fields(node: &mut Value) {
    match node {
        Value::Object(m) => {
            match m.get("type").and_then(Value::as_str) {
                Some("text") => match m.get("runs") {
                    Some(Value::Array(runs)) if !runs.is_empty() => {
                        let joined = text_runs_to_tagged_text(&Value::Array(runs.clone()));
                        if has_latex_run(runs) {
                            m.shift_remove("text");
                        } else {
                            m.insert("text".into(), json!(joined));
                        }
                    }
                    _ => {
                        if let Some(Value::String(t)) = m.get("text") {
                            let t = t.clone();
                            m.insert("runs".into(), json!([{"text": t}]));
                        }
                    }
                },
                Some("table") => sync_ui_table_cells(m),
                _ => {}
            }
            for v in m.values_mut() {
                sync_ui_text_fields(v);
            }
        }
        Value::Array(a) => {
            for v in a {
                sync_ui_text_fields(v);
            }
        }
        _ => {}
    }
}

// ------------------------------------------------------------ paths

fn segment(s: &str) -> Option<(&str, usize)> {
    let c = PATH_SEGMENT.captures(s)?;
    let key = c.get(1)?.as_str();
    Some((key, c.get(2)?.as_str().parse().unwrap_or(usize::MAX)))
}

/// `_resolve_element_path` (mutable).
pub fn resolve_element_path_mut<'a>(layout: &'a mut Value, path: &str) -> EditResult<&'a mut Obj> {
    slide_ui::resolve_element_path(layout, path)?;
    let mut current = layout;
    for seg in path.split('.') {
        current = if seg == "child" {
            current.get_mut("child").ok_or("Invalid element path")?
        } else {
            let (key, index) = segment(seg).or_else(|| {
                // `resolve_element_path` accepted it: same grammar.
                let (k, rest) = seg.split_once('[')?;
                Some((k, rest.strip_suffix(']')?.parse().ok()?))
            }).ok_or("Invalid element path")?;
            current.get_mut(key).and_then(|v| v.get_mut(index)).ok_or("Invalid element path")?
        };
    }
    current.as_object_mut().ok_or_else(|| "Path does not resolve to an element.".into())
}

/// `_component_id_for_path`.
#[must_use]
pub fn component_id_for_path(layout: &Value, path: &str) -> Option<String> {
    let first = path.split('.').next().unwrap_or("");
    let (key, index) = segment(first)?;
    if key != "components" {
        return None;
    }
    let component = layout.get("components")?.as_array()?.get(index)?;
    component.is_object().then(|| py_str(component.get("id").unwrap_or(&Value::Null)))
}

/// `_remove_element_at_path`.
pub fn remove_element_at_path(ui: &mut Value, path: &str) -> bool {
    let segments: Vec<&str> = path.split('.').collect();
    let Some((last, parents)) = segments.split_last() else { return false };
    let Some((key, target)) = segment(last) else { return false };
    let mut parent = ui;
    for seg in parents {
        if *seg == "child" {
            match parent.get_mut("child") {
                Some(c @ Value::Object(_)) => parent = c,
                _ => return false,
            }
            continue;
        }
        let Some((k, i)) = segment(seg) else { return false };
        match parent.get_mut(k) {
            Some(Value::Array(values)) if i < values.len() && values[i].is_object() => parent = &mut values[i],
            _ => return false,
        }
    }
    match parent.get_mut(key) {
        Some(Value::Array(values)) if target < values.len() => {
            values.remove(target);
            true
        }
        _ => false,
    }
}

// ------------------------------------------------------------ boxes (memory layer)

/// A box `{x, y, width, height}`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Box4 {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Box4 {
    #[must_use]
    pub fn to_value(self) -> Value {
        json!({"x": fv(self.x), "y": fv(self.y), "width": fv(self.width), "height": fv(self.height)})
    }
}

/// `PresentationChatMemoryLayer._vector_element_box`.
#[must_use]
pub fn vector_element_box(element: &Obj) -> Option<Box4> {
    let points = element.get("points")?.as_array()?;
    let parsed: Vec<(f64, f64)> = points.iter().filter(|p| p.is_object()).filter_map(|p| Some((pnum(p.get("x"))?, pnum(p.get("y"))?))).collect();
    if parsed.is_empty() {
        return None;
    }
    let min_x = parsed.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let min_y = parsed.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let max_x = parsed.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    let max_y = parsed.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    let mut stroke = 1.0;
    if let Some(Value::Object(s)) = element.get("stroke")
        && let Some(w) = pnum(s.get("width"))
    {
        stroke = w.max(0.0);
    }
    Some(Box4 { x: min_x, y: min_y, width: (max_x - min_x).max(stroke).max(1.0), height: (max_y - min_y).max(stroke).max(1.0) })
}

/// `_element_local_box`.
fn element_local_box(element: &Obj) -> Option<Box4> {
    if type_of(element).to_lowercase() == "vector" {
        return vector_element_box(element);
    }
    let zero = json!(0);
    let (x, y) = match element.get("position") {
        Some(Value::Object(p)) => (p.get("x"), p.get("y")),
        _ => (Some(&zero), Some(&zero)),
    };
    let (w, h) = match element.get("size") {
        Some(Value::Object(s)) => (s.get("width"), s.get("height")),
        _ => (None, None),
    };
    let (x, y, w, h) = (pnum(x)?, pnum(y)?, pnum(w)?, pnum(h)?);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some(Box4 { x, y, width: w, height: h })
}

/// `PresentationChatMemoryLayer._component_content_size`.
#[must_use]
pub fn component_content_size(component: &Obj) -> Option<(f64, f64)> {
    let elements = component.get("elements")?.as_array()?;
    let (mut w, mut h, mut any) = (1.0_f64, 1.0_f64, false);
    for e in elements.iter().filter_map(Value::as_object) {
        let Some(b) = element_local_box(e) else { continue };
        any = true;
        w = w.max(b.x + b.width);
        h = h.max(b.y + b.height);
    }
    any.then_some((w, h))
}

/// `PresentationChatMemoryLayer._component_box`.
#[must_use]
pub fn component_box(component: &Obj) -> Option<Box4> {
    let Some(Value::Object(p)) = component.get("position") else { return None };
    let (x, y) = (p.get("x"), p.get("y"));
    let (w, h) = component_content_size(component)?;
    let (x, y) = (pnum(x)?, pnum(y)?);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    Some(Box4 { x, y, width: w, height: h })
}

fn scale_vector_point(point: &Value, sx: f64, sy: f64) -> Value {
    let Value::Object(p) = point else { return point.clone() };
    let (Some(x), Some(y)) = (pnum(p.get("x")), pnum(p.get("y"))) else { return point.clone() };
    let mut out = p.clone();
    out.insert("x".into(), fv(x * sx));
    out.insert("y".into(), fv(y * sy));
    Value::Object(out)
}

fn scale_font_metrics(value: &mut Value, scale: f64) {
    match value {
        Value::Array(a) => {
            for v in a {
                scale_font_metrics(v, scale);
            }
        }
        Value::Object(m) => {
            if let Some(Value::Object(font)) = m.get_mut("font") {
                if let Some(size) = pnum(font.get("size")) {
                    font.insert("size".into(), fv(py_round(size * scale, 2).max(1.0).min(512.0)));
                }
                for key in ["letter_spacing", "letterSpacing"] {
                    if let Some(sp) = pnum(font.get(key)) {
                        font.insert(key.into(), fv(py_round(sp * scale, 2)));
                    }
                }
            }
            for (k, v) in m.iter_mut() {
                if matches!(k.as_str(), "font" | "children" | "elements" | "child") {
                    continue;
                }
                if v.is_object() || v.is_array() {
                    scale_font_metrics(v, scale);
                }
            }
        }
        _ => {}
    }
}

fn scale_ui_element(element: &mut Obj, sx: f64, sy: f64, font_scale: f64) {
    if let Some(Value::Object(p)) = element.get("position")
        && let (Some(x), Some(y)) = (pnum(p.get("x")), pnum(p.get("y")))
    {
        element.insert("position".into(), json!({"x": fv(x * sx), "y": fv(y * sy)}));
    }
    if let Some(Value::Object(s)) = element.get("size")
        && let (Some(w), Some(h)) = (pnum(s.get("width")), pnum(s.get("height")))
    {
        element.insert("size".into(), json!({"width": fv((w * sx).max(1.0)), "height": fv((h * sy).max(1.0))}));
    }
    let t = type_of(element).to_lowercase();
    if t == "vector"
        && let Some(Value::Array(points)) = element.get("points")
    {
        let scaled: Vec<Value> = points.iter().map(|p| scale_vector_point(p, sx, sy)).collect();
        element.insert("points".into(), Value::Array(scaled));
    }
    if TEXT_STYLE_ELEMENT_TYPES.contains(&t.as_str()) {
        let mut v = Value::Object(std::mem::take(element));
        scale_font_metrics(&mut v, font_scale);
        if let Value::Object(m) = v {
            *element = m;
        }
    }
    for key in ["children", "elements"] {
        if let Some(Value::Array(children)) = element.get_mut(key) {
            for c in children.iter_mut().filter_map(Value::as_object_mut) {
                scale_ui_element(c, sx, sy, font_scale);
            }
        }
    }
    if let Some(Value::Object(c)) = element.get_mut("child") {
        scale_ui_element(c, sx, sy, font_scale);
    }
}

/// `_scale_component_contents_for_resize`.
pub fn scale_component_contents_for_resize(component: &mut Obj, target_width: Option<f64>, target_height: Option<f64>) -> bool {
    let Some((cw, ch)) = component_content_size(component) else { return false };
    let (Some(tw), Some(th)) = (target_width, target_height) else { return false };
    if cw <= 0.0 || ch <= 0.0 {
        return false;
    }
    let sx = tw / cw;
    let sy = th / ch;
    if (sx - 1.0).abs() < 0.001 && (sy - 1.0).abs() < 0.001 {
        return false;
    }
    let Some(Value::Array(elements)) = component.get_mut("elements") else { return false };
    let font_scale = (sx * sy).powf(0.5);
    for e in elements.iter_mut().filter_map(Value::as_object_mut) {
        scale_ui_element(e, sx, sy, font_scale);
    }
    true
}

/// `_fit_component_to_stage`.
pub fn fit_component_to_stage(component: &mut Obj) {
    let Some(Value::Object(position)) = component.get("position") else { return };
    let (Some(x), Some(y)) = (pnum(position.get("x")), pnum(position.get("y"))) else { return };
    let Some(b) = component_box(component) else { return };
    let mut width = b.width.max(1.0);
    let mut height = b.height.max(1.0);
    let scale = (SLIDE_STAGE_WIDTH / width).min(SLIDE_STAGE_HEIGHT / height).min(1.0);
    if scale < 1.0 {
        scale_component_contents_for_resize(component, Some(width * scale), Some(height * scale));
        let Some(b) = component_box(component) else { return };
        width = b.width.max(1.0).min(SLIDE_STAGE_WIDTH);
        height = b.height.max(1.0).min(SLIDE_STAGE_HEIGHT);
    }
    component.insert(
        "position".into(),
        json!({"x": fv(x.max(0.0).min(SLIDE_STAGE_WIDTH - width)), "y": fv(y.max(0.0).min(SLIDE_STAGE_HEIGHT - height))}),
    );
}

fn insert_visual_kind(component: &Obj) -> Option<&'static str> {
    let elements = component.get("elements")?.as_array()?;
    let has = |t: &str| elements.iter().any(|e| e.is_object() && e.get("type").and_then(Value::as_str) == Some(t));
    if has("chart") {
        Some("chart")
    } else if has("table") {
        Some("table")
    } else {
        None
    }
}

/// `_normalize_added_visual_block`.
pub fn normalize_added_visual_block(component: &mut Obj) {
    let Some(kind) = insert_visual_kind(component) else { return };
    let (pos, size, min) = if kind == "chart" { ((128.0, 108.0), (1024.0, 460.0), (320.0, 180.0)) } else { ((128.0, 120.0), (1024.0, 410.0), (420.0, 160.0)) };
    let mut reset = false;
    if let Some(Value::Array(elements)) = component.get_mut("elements") {
        for e in elements.iter_mut().filter_map(Value::as_object_mut) {
            if e.get("type").and_then(Value::as_str) != Some(kind) {
                continue;
            }
            let too_small = match e.get("size") {
                Some(Value::Object(s)) => match (pnum(s.get("width")), pnum(s.get("height"))) {
                    (Some(w), Some(h)) => w < min.0 || h < min.1,
                    _ => true,
                },
                _ => true,
            };
            if too_small {
                reset = true;
                e.insert("position".into(), json!({"x": 0, "y": 0}));
                e.insert("size".into(), json!({"width": fv(size.0), "height": fv(size.1)}));
            }
        }
    }
    if reset {
        component.insert("position".into(), json!({"x": fv(pos.0), "y": fv(pos.1)}));
    }
}

/// `_update_ui_box`.
pub fn update_ui_box(target: &mut Obj, position: Option<&Obj>, size: Option<&Obj>) -> EditResult<bool> {
    let mut updated = false;
    if let Some(p) = position {
        let x = py_float(p.get("x").ok_or("'x'")?)?;
        let y = py_float(p.get("y").ok_or("'y'")?)?;
        target.insert("position".into(), json!({"x": fv(x), "y": fv(y)}));
        updated = true;
    }
    if let Some(s) = size {
        let w = py_float(s.get("width").ok_or("'width'")?)?;
        let h = py_float(s.get("height").ok_or("'height'")?)?;
        target.insert("size".into(), json!({"width": fv(w), "height": fv(h)}));
        updated = true;
    }
    Ok(updated)
}

/// `_update_ui_element_box`.
pub fn update_ui_element_box(target: &mut Obj, position: Option<&Obj>, size: Option<&Obj>) -> EditResult<bool> {
    if type_of(target).to_lowercase() != "vector" {
        return update_ui_box(target, position, size);
    }
    if position.is_none() && size.is_none() {
        return Ok(false);
    }
    let b = vector_element_box(target);
    let (Some(b), Some(Value::Array(points))) = (b, target.get("points")) else {
        return Err("Vector geometry requires at least two numeric points.".into());
    };
    let get = |m: Option<&Obj>, k: &str, d: f64| -> EditResult<f64> {
        match m {
            Some(m) => py_float(m.get(k).ok_or_else(|| format!("'{k}'"))?),
            None => Ok(d),
        }
    };
    let nx = get(position, "x", b.x)?;
    let ny = get(position, "y", b.y)?;
    let nw = get(size, "width", b.width)?;
    let nh = get(size, "height", b.height)?;
    let sx = nw / b.width;
    let sy = nh / b.height;
    let new_points: Vec<Value> = points
        .iter()
        .filter_map(|p| {
            let m = p.as_object()?;
            let (x, y) = (pnum(m.get("x"))?, pnum(m.get("y"))?);
            let mut out = m.clone();
            out.insert("x".into(), fv(nx + (x - b.x) * sx));
            out.insert("y".into(), fv(ny + (y - b.y) * sy));
            Some(Value::Object(out))
        })
        .collect();
    target.insert("points".into(), Value::Array(new_points));
    if size.is_some()
        && let Some(Value::Array(radii)) = target.get("corner_radii")
    {
        let rs = sx.abs().min(sy.abs());
        let scaled: Vec<Value> = radii.iter().map(|v| pnum(Some(v)).map_or_else(|| v.clone(), |r| fv(r * rs))).collect();
        target.insert("corner_radii".into(), Value::Array(scaled));
    }
    target.shift_remove("position");
    target.shift_remove("size");
    Ok(true)
}

/// `_unique_ui_component_id`.
#[must_use]
pub fn unique_ui_component_id(base: &str, components: &[Value]) -> String {
    let lowered = py::strip(base).to_lowercase();
    let replaced = NON_ID.replace_all(&lowered, "_");
    let normalized = replaced.trim_matches('_');
    let normalized = if normalized.is_empty() { "component" } else { normalized };
    let used: HashSet<String> =
        components.iter().filter_map(Value::as_object).filter_map(|c| c.get("id").filter(|v| py_truthy(v)).map(py_str)).collect();
    let mut candidate: String = normalized.chars().take(80).collect();
    let mut suffix = 2;
    while used.contains(&candidate) {
        let s = format!("_{suffix}");
        candidate = format!("{}{s}", normalized.chars().take(80 - s.len()).collect::<String>());
        suffix += 1;
    }
    candidate
}

// ------------------------------------------------------------ ungroup (slide_ui_helpers)

fn h_vector_box(value: &Obj) -> Option<Box4> {
    if type_of(value).to_lowercase() != "vector" {
        return None;
    }
    let points = value.get("points")?.as_array()?;
    let parsed: Vec<(f64, f64)> = points.iter().filter(|p| p.is_object()).filter_map(|p| Some((fin(p.get("x"))?, fin(p.get("y"))?))).collect();
    if parsed.is_empty() {
        return None;
    }
    let min_x = parsed.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let min_y = parsed.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let max_x = parsed.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    let max_y = parsed.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    let mut stroke = 1.0;
    if let Some(Value::Object(s)) = value.get("stroke")
        && let Some(w) = fin(s.get("width"))
    {
        stroke = w.max(0.0);
    }
    Some(Box4 { x: min_x, y: min_y, width: (max_x - min_x).max(stroke).max(1.0), height: (max_y - min_y).max(stroke).max(1.0) })
}

fn h_optional_box(value: &Obj) -> Option<Box4> {
    if let Some(b) = h_vector_box(value) {
        return Some(b);
    }
    let (Some(Value::Object(p)), Some(Value::Object(s))) = (value.get("position"), value.get("size")) else { return None };
    let b = Box4 { x: fin(p.get("x"))?, y: fin(p.get("y"))?, width: fin(s.get("width"))?, height: fin(s.get("height"))? };
    (b.width > 0.0 && b.height > 0.0).then_some(b)
}

fn h_component_box(value: &Obj) -> Option<Box4> {
    let Some(Value::Object(p)) = value.get("position") else { return None };
    let x = fin(p.get("x"));
    let y = fin(p.get("y"));
    let elements = value.get("elements")?.as_array()?;
    let (mut w, mut h, mut any) = (1.0_f64, 1.0_f64, false);
    for e in elements.iter().filter_map(Value::as_object) {
        let Some(b) = h_optional_box(e) else { continue };
        any = true;
        w = w.max(b.x + b.width);
        h = h.max(b.y + b.height);
    }
    if !any {
        return None;
    }
    Some(Box4 { x: x?, y: y?, width: w, height: h })
}

fn box_or_default(value: &Obj, d: Box4) -> Box4 {
    if let Some(b) = h_vector_box(value) {
        return b;
    }
    let p = value.get("position").and_then(Value::as_object);
    let s = value.get("size").and_then(Value::as_object);
    let x = p.and_then(|p| fin(p.get("x")));
    let y = p.and_then(|p| fin(p.get("y")));
    let w = s.and_then(|s| fin(s.get("width"))).filter(|w| *w > 0.0);
    let h = s.and_then(|s| fin(s.get("height"))).filter(|h| *h > 0.0);
    Box4 { x: x.unwrap_or(d.x), y: y.unwrap_or(d.y), width: w.unwrap_or(d.width), height: h.unwrap_or(d.height) }
}

fn falsy_or(v: Option<f64>, d: f64) -> f64 {
    v.filter(|x| *x != 0.0).unwrap_or(d)
}

/// `_padding`: top, right, bottom, left.
fn padding(v: Option<&Value>) -> [f64; 4] {
    match v {
        Some(Value::Number(n)) => {
            let x = n.as_f64().unwrap_or(0.0);
            [x; 4]
        }
        Some(Value::Object(m)) => {
            let x = falsy_or(fin(m.get("x")), falsy_or(fin(m.get("horizontal")), 0.0));
            let y = falsy_or(fin(m.get("y")), falsy_or(fin(m.get("vertical")), 0.0));
            [falsy_or(fin(m.get("top")), y), falsy_or(fin(m.get("right")), x), falsy_or(fin(m.get("bottom")), y), falsy_or(fin(m.get("left")), x)]
        }
        _ => [0.0; 4],
    }
}

fn child_items(element: &Obj) -> Vec<Obj> {
    for key in ["children", "elements"] {
        if let Some(Value::Array(a)) = element.get(key) {
            return a.iter().filter_map(Value::as_object).cloned().collect();
        }
    }
    match element.get("child") {
        Some(Value::Object(c)) => vec![c.clone()],
        _ => Vec::new(),
    }
}

#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn layout_child_boxes(parent: &Obj, children: &[Obj], pb: Box4) -> Vec<(Obj, Box4)> {
    let parent_type = parent.get("type").filter(|v| py_truthy(v)).map(py_str).unwrap_or_default();
    let [top, right, bottom, left] = padding(parent.get("padding"));
    let gap = falsy_or(fin(parent.get("gap")), 0.0);
    let content_w = (pb.width - left - right).max(1.0);
    let content_h = (pb.height - top - bottom).max(1.0);
    if matches!(parent_type.as_str(), "flex" | "list-view") {
        let count = children.len().max(1) as f64;
        if parent.get("direction").and_then(Value::as_str) == Some("row") {
            let width = ((content_w - gap * (count - 1.0)) / count).max(1.0);
            return children
                .iter()
                .enumerate()
                .map(|(i, c)| (c.clone(), box_or_default(c, Box4 { x: left + i as f64 * (width + gap), y: top, width, height: content_h })))
                .collect();
        }
        let height = ((content_h - gap * (count - 1.0)) / count).max(1.0);
        return children
            .iter()
            .enumerate()
            .map(|(i, c)| (c.clone(), box_or_default(c, Box4 { x: left, y: top + i as f64 * (height + gap), width: content_w, height })))
            .collect();
    }
    if matches!(parent_type.as_str(), "grid" | "grid-view") {
        let column_gap = fin(parent.get("column_gap")).unwrap_or(gap);
        let row_gap = fin(parent.get("row_gap")).unwrap_or(gap);
        let mut column_count = fin(parent.get("columns"));
        if column_count.is_none()
            && let Some(Value::Array(a)) = parent.get("columns")
        {
            column_count = Some(a.len() as f64);
        }
        let columns = (falsy_or(column_count, 1.0).trunc() as i64).max(1) as usize;
        let rows = children.len().div_ceil(columns).max(1);
        let cell_w = ((content_w - column_gap * (columns as f64 - 1.0)) / columns as f64).max(1.0);
        let cell_h = ((content_h - row_gap * (rows as f64 - 1.0)) / rows as f64).max(1.0);
        let sizes: Vec<(f64, f64)> = children
            .iter()
            .map(|c| {
                let s = c.get("size").and_then(Value::as_object);
                let w = s.and_then(|s| fin(s.get("width"))).filter(|w| *w > 0.0).unwrap_or(cell_w);
                let h = s.and_then(|s| fin(s.get("height"))).filter(|h| *h > 0.0).unwrap_or(cell_h);
                (w, h)
            })
            .collect();
        let mut widths = vec![cell_w; columns];
        let mut heights = vec![cell_h; rows];
        for (i, (w, h)) in sizes.iter().enumerate() {
            widths[i % columns] = widths[i % columns].max(*w);
            heights[i / columns] = heights[i / columns].max(*h);
        }
        let mut col_off = vec![left];
        for i in 1..columns {
            col_off.push(col_off[i - 1] + widths[i - 1] + column_gap);
        }
        let mut row_off = vec![top];
        for i in 1..rows {
            row_off.push(row_off[i - 1] + heights[i - 1] + row_gap);
        }
        return children
            .iter()
            .enumerate()
            .map(|(i, c)| (c.clone(), box_or_default(c, Box4 { x: col_off[i % columns], y: row_off[i / columns], width: sizes[i].0, height: sizes[i].1 })))
            .collect();
    }
    let [top, right, bottom, left] = if parent_type == "container" { [top, right, bottom, left] } else { [0.0; 4] };
    let content = Box4 { x: left, y: top, width: (pb.width - left - right).max(1.0), height: (pb.height - top - bottom).max(1.0) };
    children.iter().map(|c| (c.clone(), box_or_default(c, content))).collect()
}

fn normalize_component_id(value: &str) -> String {
    let lowered = py::strip(value).to_lowercase();
    let replaced = NON_ID.replace_all(&lowered, "_");
    let n = replaced.trim_matches('_');
    if n.is_empty() { "component".into() } else { n.to_owned() }
}

fn unique_component_id(base: &str, used: &mut HashSet<String>) -> String {
    let head: String = base.chars().take(80).collect();
    let stem = head.trim_matches('_');
    let stem = if stem.is_empty() { "component" } else { stem };
    let mut candidate = stem.to_owned();
    let mut suffix = 2;
    while used.contains(&candidate) {
        let s = format!("_{suffix}");
        candidate = format!("{}{s}", stem.chars().take(80usize.saturating_sub(s.len())).collect::<String>());
        suffix += 1;
    }
    used.insert(candidate.clone());
    candidate
}

fn normalize_ungrouped_frame(element: &mut Obj, b: Box4) {
    if type_of(element).to_lowercase() == "vector" {
        if let Some(vb) = h_vector_box(element)
            && let Some(Value::Array(points)) = element.get("points")
        {
            let moved: Vec<Value> = points
                .iter()
                .map(|p| {
                    let Some(m) = p.as_object() else { return p.clone() };
                    let (Some(x), Some(y)) = (fin(m.get("x")), fin(m.get("y"))) else { return p.clone() };
                    let mut out = m.clone();
                    out.insert("x".into(), fv(x - vb.x));
                    out.insert("y".into(), fv(y - vb.y));
                    Value::Object(out)
                })
                .collect();
            element.insert("points".into(), Value::Array(moved));
        }
        element.shift_remove("size");
        element.insert("position".into(), json!({"x": 0, "y": 0}));
        return;
    }
    element.insert("position".into(), json!({"x": 0, "y": 0}));
    element.insert("size".into(), json!({"width": fv(b.width), "height": fv(b.height)}));
}

/// `_ungrouped_components_from_component`.
#[allow(clippy::implicit_hasher)]
pub fn ungrouped_components(component: &Obj, component_index: usize, used: &mut HashSet<String>) -> EditResult<Vec<Value>> {
    let Some(cb) = h_component_box(component) else { return Err("Cannot safely ungroup component without position and elements.".into()) };
    let base = ["id", "name", "description"]
        .iter()
        .find_map(|k| component.get(*k).filter(|v| py_truthy(v)).map(py_str))
        .unwrap_or_else(|| format!("component_{}", component_index + 1));
    let id_base = normalize_component_id(&base);
    let Some(Value::Array(elements)) = component.get("elements") else { return Ok(Vec::new()) };
    let valid: Vec<&Obj> = elements.iter().filter_map(Value::as_object).collect();
    let default = Box4 { x: 0.0, y: 0.0, width: cb.width, height: cb.height };
    let mut entries: Vec<(Obj, Box4)> = Vec::new();
    if let [element] = valid.as_slice() {
        let b = box_or_default(element, default);
        let outer = Box4 { x: cb.x + b.x, y: cb.y + b.y, width: b.width, height: b.height };
        let children = child_items(element);
        if !children.is_empty() {
            for (child, cbox) in layout_child_boxes(element, &children, outer) {
                entries.push((child, Box4 { x: outer.x + cbox.x, y: outer.y + cbox.y, width: cbox.width, height: cbox.height }));
            }
        }
    } else {
        for element in valid {
            let b = box_or_default(element, default);
            entries.push(((*element).clone(), Box4 { x: cb.x + b.x, y: cb.y + b.y, width: b.width, height: b.height }));
        }
    }
    Ok(entries
        .into_iter()
        .enumerate()
        .map(|(i, (mut element, b))| {
            normalize_ungrouped_frame(&mut element, b);
            let id = unique_component_id(&format!("{id_base}_part_{}", i + 1), used);
            json!({
                "id": id,
                "description": "Ungrouped component element",
                "position": {"x": fv(b.x), "y": fv(b.y)},
                "elements": [element],
            })
        })
        .collect())
}
