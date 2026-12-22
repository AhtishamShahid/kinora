//! Port of `templates/v2/certified_generation.py`: the certified multi-pass
//! slide-layout generation (semantic manifest, flexible regions, text
//! capacity, deterministic compilation and certification) and the
//! similar-component clustering.
//!
//! The Python code works on `model_dump(mode="json", exclude_none=True)`
//! dicts; this port does the same on `serde_json::Value`s. Validated plans
//! (manifests, flexible plans, text capacity plans) are their
//! `model_dump(mode="json")` values.

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::items_after_statements, clippy::needless_range_loop, clippy::similar_names, clippy::cast_precision_loss, clippy::needless_pass_by_value, clippy::format_collect)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use presenton_llm::{ContentPart, Message};
use serde_json::{Map, Value, json};

use super::llm::{self, DEFAULT_VALIDATION_RETRIES, OutputModel, StructuredError, certified_structured, prompt, user_text};
use super::pyutil::{dumps_indent, py_round, py_strip};
use crate::state::AppState;
use crate::template_schema::LayoutGenerationOptions;

pub const MAX_PARALLEL_SLIDE_LAYOUTS: usize = 10;
const TEXT_CAPACITY_SAFETY_FACTOR: f64 = 0.85;
pub const CONTENT_IMAGE_PLACEHOLDER_URL: &str = "/static/images/replaceable_template_image.png";
pub const CONTENT_ICON_PLACEHOLDER_URL: &str = "/static/icons/placeholder.svg";
const DUPLICATE_POSITION_GRID_UNITS: f64 = 5.0;
const IGNORED_DUPLICATE_SCHEMA_KEYS: &[&str] = &[
    "name", "max_length", "min_length", "max_items", "min_items", "max_item_length", "min_item_length", "max_columns", "min_columns",
    "max_rows", "min_rows", "max_children", "min_children",
];
const SEMANTIC_ELEMENT_TYPES: &[&str] = &["text", "image", "text-list", "table", "chart", "infographic"];
pub(crate) const SCHEMA_LIMIT_PAIRS: &[(&str, &str)] = &[
    ("min_length", "max_length"),
    ("min_items", "max_items"),
    ("min_item_length", "max_item_length"),
    ("min_columns", "max_columns"),
    ("min_rows", "max_rows"),
    ("min_children", "max_children"),
];

type Res<T> = Result<T, String>;

fn content_value_keys(element_type: &str) -> &'static [&'static str] {
    match element_type {
        "chart" => &["categories", "series", "source", "title", "title_color", "x_axis_title", "y_axis_title"],
        "image" => &["data", "prompt"],
        "infographic" => &["data"],
        "text" => &["runs"],
        "text-list" => &["items"],
        _ => &[],
    }
}

// ------------------------------------------------------------------ bounds

/// `{"x", "y", "width", "height"}`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Bounds {
    fn get(&self, axis: &str) -> f64 {
        match axis {
            "x" => self.x,
            "y" => self.y,
            "width" => self.width,
            _ => self.height,
        }
    }
}

/// `_coerce_number`.
pub(crate) fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// `float(x or 0)`-style reads of optional numbers.
fn f(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// `_element_children`.
pub(crate) fn element_children(element: &Value) -> Vec<&Value> {
    let mut out = Vec::new();
    for key in ["children", "elements"] {
        if let Some(a) = element.get(key).and_then(Value::as_array) {
            out.extend(a.iter().filter(|c| c.is_object()));
        }
    }
    for key in ["child", "item"] {
        if let Some(c) = element.get(key).filter(|c| c.is_object()) {
            out.push(c);
        }
    }
    out
}

/// `_walk_element_dicts`.
pub(crate) fn walk_element_dicts<'a>(elements: impl IntoIterator<Item = &'a Value>, out: &mut Vec<&'a Value>) {
    for element in elements {
        if !element.is_object() {
            continue;
        }
        out.push(element);
        walk_element_dicts(element_children(element), out);
    }
}

fn walk_all(elements: &[Value]) -> Vec<&Value> {
    let mut out = Vec::new();
    walk_element_dicts(elements, &mut out);
    out
}

fn offset_bounds(b: Option<Bounds>, dx: f64, dy: f64) -> Option<Bounds> {
    b.map(|b| Bounds { x: b.x + dx, y: b.y + dy, ..b })
}

/// `_merge_bounds`.
pub(crate) fn merge_bounds(values: impl IntoIterator<Item = Option<Bounds>>) -> Option<Bounds> {
    let bounds: Vec<Bounds> = values.into_iter().flatten().collect();
    if bounds.is_empty() {
        return None;
    }
    let left = bounds.iter().map(|b| b.x).fold(f64::INFINITY, f64::min);
    let top = bounds.iter().map(|b| b.y).fold(f64::INFINITY, f64::min);
    let right = bounds.iter().map(|b| b.x + b.width).fold(f64::NEG_INFINITY, f64::max);
    let bottom = bounds.iter().map(|b| b.y + b.height).fold(f64::NEG_INFINITY, f64::max);
    Some(Bounds { x: left, y: top, width: (right - left).max(1.0), height: (bottom - top).max(1.0) })
}

/// Python `max(1.0, v)` keeps the first maximum (`1.0` on ties).
fn max1(v: f64) -> f64 {
    if v > 1.0 { v } else { 1.0 }
}

/// `_element_bounds`.
pub(crate) fn element_bounds(element: &Value) -> Option<Bounds> {
    let element_type = element.get("type").and_then(Value::as_str).unwrap_or("");
    if element_type == "vector" {
        let points: Vec<(f64, f64)> = element
            .get("points")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| Some((num(p.get("x")?)?, num(p.get("y")?)?)))
            .collect();
        if !points.is_empty() {
            let left = points.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
            let top = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
            let right = points.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
            let bottom = points.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
            return Some(Bounds { x: left, y: top, width: max1(right - left), height: max1(bottom - top) });
        }
    }
    let position = element.get("position").filter(|p| p.is_object());
    let size = element.get("size").filter(|s| s.is_object());
    let x = position.and_then(|p| p.get("x")).and_then(num);
    let y = position.and_then(|p| p.get("y")).and_then(num);
    let width = size.and_then(|s| s.get("width")).and_then(num);
    let height = size.and_then(|s| s.get("height")).and_then(num);
    let own = match (width, height) {
        (Some(w), Some(h)) => Some(Bounds { x: x.unwrap_or(0.0), y: y.unwrap_or(0.0), width: max1(w), height: max1(h) }),
        _ => None,
    };
    if element_type == "container" && own.is_some() {
        return own;
    }
    let child = merge_bounds(element_children(element).into_iter().map(|c| offset_bounds(element_bounds(c), x.unwrap_or(0.0), y.unwrap_or(0.0))));
    merge_bounds([own, child])
}

fn vector_has_visible_paint(element: &Value) -> bool {
    if element.get("type").and_then(Value::as_str) != Some("vector") {
        return true;
    }
    for name in ["fill", "stroke", "shadow"] {
        let Some(paint) = element.get(name).filter(|p| p.is_object()) else { continue };
        if paint.get("opacity").and_then(num).is_some_and(|o| o <= 0.0) {
            continue;
        }
        if name == "stroke" && paint.get("width").and_then(num).is_some_and(|w| w <= 0.0) {
            continue;
        }
        return true;
    }
    false
}

fn vector_is_text_bounds_twin(element: &Value, target: &Value, target_bounds: Bounds, element_bounds: Bounds) -> bool {
    if element.get("type").and_then(Value::as_str) != Some("vector") || target.get("type").and_then(Value::as_str) != Some("text") {
        return false;
    }
    if let Some(fill) = element.get("fill").filter(|f| f.is_object())
        && fill.get("opacity").and_then(num) != Some(0.0)
    {
        return false;
    }
    ["x", "y", "width", "height"].iter().all(|k| (element_bounds.get(k) - target_bounds.get(k)).abs() <= 0.5)
}

/// `_bounds_for_indices`.
fn bounds_for_indices(elements: &[Value], indices: &[i64]) -> Res<Bounds> {
    merge_bounds(indices.iter().map(|i| elements.get(usize::try_from(*i).unwrap_or(usize::MAX)).and_then(element_bounds)))
        .ok_or_else(|| "source elements do not have derivable bounds".to_owned())
}

fn ranges_overlap(a0: f64, a1: f64, b0: f64, b1: f64) -> bool {
    a0 < b1 && b0 < a1
}

fn bounds_overlap(a: Bounds, b: Bounds) -> bool {
    ranges_overlap(a.x, a.x + a.width, b.x, b.x + b.width) && ranges_overlap(a.y, a.y + a.height, b.y, b.y + b.height)
}

fn bounds_contains(outer: Bounds, inner: Bounds) -> bool {
    let t = 0.5;
    outer.x <= inner.x + t && outer.y <= inner.y + t && outer.x + outer.width + t >= inner.x + inner.width && outer.y + outer.height + t >= inner.y + inner.height
}

// ------------------------------------------------------------ path helpers

/// `_element_at_semantic_path`.
pub(crate) fn element_at_path<'a>(elements: &'a [Value], path: &str) -> Res<&'a Value> {
    let tokens: Vec<&str> = path.split('.').collect();
    let invalid = || format!("invalid semantic element path {path}");
    if tokens.len() < 2 || tokens[0] != "elements" {
        return Err(invalid());
    }
    let mut value = elements.get(parse_index(tokens[1]).ok_or_else(invalid)?).ok_or_else(|| "list index out of range".to_owned())?;
    let mut i = 2;
    while i < tokens.len() {
        if tokens[i] == "child" {
            value = value.get("child").ok_or_else(|| "'child'".to_owned())?;
            i += 1;
        } else if tokens[i] == "children" && i + 1 < tokens.len() {
            let idx = parse_index(tokens[i + 1]).ok_or_else(invalid)?;
            value = value.get("children").and_then(|c| c.get(idx)).ok_or_else(|| "list index out of range".to_owned())?;
            i += 2;
        } else {
            return Err(invalid());
        }
    }
    if value.is_object() { Ok(value) } else { Err(format!("semantic path {path} does not resolve to an element")) }
}

fn parse_index(s: &str) -> Option<usize> {
    s.trim().parse().ok()
}

/// Mutable `_element_at_semantic_path`.
pub(crate) fn element_at_path_mut<'a>(elements: &'a mut [Value], path: &str) -> Res<&'a mut Value> {
    element_at_path(elements, path)?;
    let tokens: Vec<&str> = path.split('.').collect();
    let mut value = &mut elements[parse_index(tokens[1]).unwrap_or(0)];
    let mut i = 2;
    while i < tokens.len() {
        if tokens[i] == "child" {
            value = &mut value["child"];
            i += 1;
        } else {
            value = &mut value["children"][parse_index(tokens[i + 1]).unwrap_or(0)];
            i += 2;
        }
    }
    Ok(value)
}

/// `_element_context_at_semantic_path`: (siblings, index of the element in
/// them, boundary).
fn element_context(elements: &[Value], path: &str) -> Res<(Vec<Value>, usize, Bounds)> {
    let tokens: Vec<&str> = path.split('.').collect();
    let invalid = || format!("invalid semantic element path {path}");
    if tokens.len() < 2 || tokens[0] != "elements" {
        return Err(invalid());
    }
    let mut collection: Vec<Value> = elements.to_vec();
    let mut index = parse_index(tokens[1]).ok_or_else(invalid)?;
    let mut boundary = Bounds { x: 0.0, y: 0.0, width: 1280.0, height: 720.0 };
    let mut i = 2;
    while i < tokens.len() {
        let parent = collection.get(index).ok_or_else(|| "list index out of range".to_owned())?.clone();
        if let Some(size) = parent.get("size").filter(|s| s.is_object()) {
            boundary = Bounds { x: 0.0, y: 0.0, width: f(&size["width"]), height: f(&size["height"]) };
        }
        if tokens[i] == "child" {
            let child = parent.get("child").filter(|c| c.is_object()).ok_or_else(invalid)?;
            collection = vec![child.clone()];
            index = 0;
            i += 1;
        } else if tokens[i] == "children" && i + 1 < tokens.len() {
            let children = parent.get("children").and_then(Value::as_array).ok_or_else(invalid)?;
            collection.clone_from(children);
            index = parse_index(tokens[i + 1]).ok_or_else(invalid)?;
            i += 2;
        } else {
            return Err(invalid());
        }
    }
    if index >= collection.len() {
        return Err("list index out of range".into());
    }
    Ok((collection, index, boundary))
}

// ----------------------------------------------------------- text geometry

fn runs_of(element: &Value) -> impl Iterator<Item = &Value> {
    element.get("runs").and_then(Value::as_array).into_iter().flatten().filter(|r| r.is_object())
}

fn run_text(run: &Value) -> String {
    for key in ["text", "latex"] {
        if let Some(v) = run.get(key).filter(|v| super::pyutil::py_truthy(v)) {
            return super::pyutil::py_str(v);
        }
    }
    String::new()
}

fn positive_size(v: Option<&Value>) -> Option<f64> {
    num(v?).filter(|s| *s > 0.0)
}

/// `_text_capacity_geometry`: (width, height, font size, line height).
fn text_capacity_geometry(element: &Value) -> (f64, f64, f64, f64) {
    let empty = json!({});
    let size = element.get("size").filter(|s| !s.is_null()).unwrap_or(&empty);
    let font = element.get("font").filter(|s| !s.is_null()).unwrap_or(&empty);
    let mut sizes: Vec<f64> = positive_size(font.get("size")).into_iter().collect();
    sizes.extend(runs_of(element).filter_map(|r| positive_size(r.get("font").filter(|f| !f.is_null()).and_then(|f| f.get("size")))));
    let font_size = sizes.into_iter().fold(None, |m: Option<f64>, s| Some(m.map_or(s, |m| if s > m { s } else { m }))).unwrap_or(18.0);
    let line_height = match font.get("line_height").and_then(num) {
        Some(lh) if lh > 2.0 => lh,
        Some(lh) if lh > 0.0 => font_size * lh,
        _ => font_size * 1.2,
    };
    let width = max1(size.get("width").map_or(1.0, |w| if super::pyutil::py_truthy(w) { f(w) } else { 1.0 }));
    let height = max1(size.get("height").map_or(1.0, |w| if super::pyutil::py_truthy(w) { f(w) } else { 1.0 }));
    (width, height, font_size, line_height)
}

fn estimated_text_character_width(element: &Value, font_size: f64) -> f64 {
    let empty = json!({});
    let font = element.get("font").filter(|s| !s.is_null()).unwrap_or(&empty);
    let mut candidates = vec![font];
    candidates.extend(runs_of(element).map(|r| r.get("font").filter(|f| !f.is_null()).unwrap_or(&empty)));
    let mut best: Option<f64> = None;
    for c in candidates {
        let size = positive_size(c.get("size")).unwrap_or(font_size);
        let factor = if c.get("bold") == Some(&Value::Bool(true)) { 0.62 } else { 0.58 };
        let spacing = c.get("letter_spacing").and_then(num).filter(|v| *v > 0.0).unwrap_or(0.0);
        let w = size * factor + spacing;
        best = Some(best.map_or(w, |b| if w > b { w } else { b }));
    }
    best.unwrap_or(font_size * 0.58)
}

#[allow(clippy::cast_possible_truncation)]
fn existing_text_box_line_capacity(element: &Value) -> i64 {
    let (_, height, _, line_height) = text_capacity_geometry(element);
    ((height / line_height).floor() as i64).clamp(1, 12)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn estimated_text_capacity_units(element: &Value, max_lines: i64) -> i64 {
    let (width, height, font_size, line_height) = text_capacity_geometry(element);
    let line_count = ((height / line_height).ceil() as i64).min(max_lines).max(1);
    let cw = estimated_text_character_width(element, font_size);
    let per_line = ((width / cw).floor() as i64).max(1);
    per_line * line_count
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn estimated_text_capacity(element: &Value, max_lines: i64) -> i64 {
    let units = estimated_text_capacity_units(element, max_lines);
    let current: String = runs_of(element).map(run_text).collect();
    (super::pyutil::py_len(&current)).max((units as f64 * TEXT_CAPACITY_SAFETY_FACTOR).floor() as i64)
}

fn int_or(v: Option<&Value>, default: i64) -> i64 {
    match v {
        Some(v) if super::pyutil::py_truthy(v) => {
            #[allow(clippy::cast_possible_truncation)]
            let i = v.as_i64().unwrap_or_else(|| f(v).trunc() as i64);
            i
        }
        _ => default,
    }
}

fn source_compatible_text_minimum(element: &Value) -> i64 {
    let current: i64 = runs_of(element).map(|r| super::pyutil::py_len(&run_text(r))).sum();
    let existing = int_or(element.get("min_length"), 1);
    if current < 1 {
        return 1;
    }
    existing.min(current).max(1)
}

fn raise_text_limits_for_geometry(element: &mut Value, max_lines: i64) {
    element["min_length"] = json!(source_compatible_text_minimum(element));
    let estimated = estimated_text_capacity(element, max_lines);
    let existing = int_or(element.get("max_length"), 0);
    if estimated <= existing {
        return;
    }
    element["max_length"] = json!(estimated);
}

/// Mutable walk over every element dict (`_walk_element_dicts`).
fn for_each_element_mut(elements: &mut [Value], fun: &mut dyn FnMut(&mut Value)) {
    for element in elements.iter_mut() {
        if !element.is_object() {
            continue;
        }
        fun(element);
        for key in ["children", "elements"] {
            if let Some(a) = element.get_mut(key).and_then(Value::as_array_mut) {
                for_each_element_mut(a, fun);
            }
        }
        for key in ["child", "item"] {
            if let Some(c) = element.get_mut(key).filter(|c| c.is_object()) {
                for_each_element_mut(std::slice::from_mut(c), fun);
            }
        }
    }
}

fn normalize_existing_text_box_limits(elements: &mut [Value]) {
    for_each_element_mut(elements, &mut |element| {
        if element.get("type").and_then(Value::as_str) != Some("text") || element.get("decorative") != Some(&Value::Bool(false)) {
            return;
        }
        let lines = existing_text_box_line_capacity(element);
        raise_text_limits_for_geometry(element, lines);
    });
}

/// `_expand_text_bounds`.
fn expand_text_bounds(bounds: Bounds, siblings: &[Value], target_index: usize, mut boundary: Bounds, directions: &BTreeSet<&str>) -> Bounds {
    let margin = 6.0;
    let (mut left, mut top) = (bounds.x, bounds.y);
    let (mut right, mut bottom) = (left + bounds.width, top + bounds.height);
    let target = &siblings[target_index];
    let mut obstacle_entries: Vec<(Bounds, bool, usize)> = Vec::new();
    let mut enclosing: Vec<Bounds> = Vec::new();
    for (i, sibling) in siblings.iter().enumerate() {
        if i == target_index || !sibling.is_object() {
            continue;
        }
        let Some(sb) = element_bounds(sibling) else { continue };
        if vector_is_text_bounds_twin(sibling, target, bounds, sb) || !vector_has_visible_paint(sibling) {
            continue;
        }
        if bounds_contains(sb, bounds) {
            enclosing.push(sb);
            continue;
        }
        if bounds_overlap(bounds, sb) {
            continue;
        }
        obstacle_entries.push((sb, sibling.get("decorative") == Some(&Value::Bool(true)), i));
    }
    let boundary_area = boundary.width * boundary.height;
    let local: Vec<Bounds> = enclosing.into_iter().filter(|s| s.width * s.height < boundary_area * 0.95).collect();
    if !local.is_empty() {
        let mut surface = local[0];
        for s in &local[1..] {
            if s.width * s.height < surface.width * surface.height {
                surface = *s;
            }
        }
        let ll = boundary.x.max(surface.x + margin);
        let lt = boundary.y.max(surface.y + margin);
        let lr = (boundary.x + boundary.width).min(surface.x + surface.width - margin);
        let lb = (boundary.y + boundary.height).min(surface.y + surface.height - margin);
        if lr > ll && lb > lt {
            boundary = Bounds { x: ll, y: lt, width: lr - ll, height: lb - lt };
            obstacle_entries.retain(|e| !(e.1 && e.2 < target_index && !bounds_contains(surface, e.0)));
        }
    }
    let obstacles: Vec<Bounds> = obstacle_entries.iter().map(|e| e.0).collect();
    if directions.contains("left") {
        let mut limit = boundary.x;
        for o in &obstacles {
            if ranges_overlap(top, bottom, o.y, o.y + o.height) && o.x + o.width <= left {
                limit = limit.max(o.x + o.width + margin);
            }
        }
        left = left.min(limit);
    }
    if directions.contains("right") {
        let mut limit = boundary.x + boundary.width;
        for o in &obstacles {
            if ranges_overlap(top, bottom, o.y, o.y + o.height) && o.x >= right {
                limit = limit.min(o.x - margin);
            }
        }
        right = right.max(limit);
    }
    if directions.contains("top") {
        let mut limit = boundary.y;
        for o in &obstacles {
            if ranges_overlap(left, right, o.x, o.x + o.width) && o.y + o.height <= top {
                limit = limit.max(o.y + o.height + margin);
            }
        }
        top = top.min(limit);
    }
    if directions.contains("bottom") {
        let mut limit = boundary.y + boundary.height;
        for o in &obstacles {
            if ranges_overlap(left, right, o.x, o.x + o.width) && o.y >= bottom {
                limit = limit.min(o.y - margin);
            }
        }
        bottom = bottom.max(limit);
    }
    Bounds {
        x: py_round(left, 2),
        y: py_round(top, 2),
        width: py_round(bounds.width.max(right - left), 2),
        height: py_round(bounds.height.max(bottom - top), 2),
    }
}

// --------------------------------------------------------- text capacity

/// A `TextCapacityAdjustment` dump.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Adjustment {
    path: String,
    left: i64,
    right: i64,
    top: i64,
    bottom: i64,
    horizontal: String,
    vertical: String,
}

impl Adjustment {
    fn from_value(v: &Value) -> Self {
        Self {
            path: v["path"].as_str().unwrap_or_default().to_owned(),
            left: v["left_characters"].as_i64().unwrap_or(0),
            right: v["right_characters"].as_i64().unwrap_or(0),
            top: v["top_lines"].as_i64().unwrap_or(0),
            bottom: v["bottom_lines"].as_i64().unwrap_or(0),
            horizontal: v["horizontal_alignment"].as_str().unwrap_or("preserve").to_owned(),
            vertical: v["vertical_alignment"].as_str().unwrap_or("preserve").to_owned(),
        }
    }

    fn to_value(&self) -> Value {
        json!({
            "path": self.path, "left_characters": self.left, "right_characters": self.right, "top_lines": self.top,
            "bottom_lines": self.bottom, "horizontal_alignment": self.horizontal, "vertical_alignment": self.vertical,
        })
    }

    fn requests_growth(&self) -> bool {
        self.left != 0 || self.right != 0 || self.top != 0 || self.bottom != 0
    }
}

fn adjustments(plan: &Value) -> Vec<Adjustment> {
    plan["adjustments"].as_array().into_iter().flatten().map(Adjustment::from_value).collect()
}

/// `_TextCapacityGrowthNotApplicable`.
struct GrowthNotApplicable(String);

#[allow(clippy::cast_precision_loss)]
fn planned_text_capacity(siblings: &[Value], target_index: usize, boundary: Bounds, a: &Adjustment) -> Result<(Bounds, i64), GrowthNotApplicable> {
    let element = &siblings[target_index];
    let (Some(position), Some(size)) = (element.get("position").filter(|p| p.is_object()), element.get("size").filter(|p| p.is_object())) else {
        return Err(GrowthNotApplicable(format!("text capacity path has no explicit bounds: {}", a.path)));
    };
    if f(element.get("rotation").unwrap_or(&Value::Null)).abs() > 0.1 {
        return Err(GrowthNotApplicable(format!("rotated text boxes cannot be expanded safely: {}", a.path)));
    }
    let original = Bounds { x: f(&position["x"]), y: f(&position["y"]), width: f(&size["width"]), height: f(&size["height"]) };
    let directions: BTreeSet<&str> =
        [("left", a.left), ("right", a.right), ("top", a.top), ("bottom", a.bottom)].into_iter().filter(|(_, n)| *n > 0).map(|(d, _)| d).collect();
    let safe = expand_text_bounds(original, siblings, target_index, boundary, &directions);
    let (_, _, font_size, line_height) = text_capacity_geometry(element);
    let cw = estimated_text_character_width(element, font_size);
    let el = safe.x.max(original.x - a.left as f64 * cw);
    let et = safe.y.max(original.y - a.top as f64 * line_height);
    let er = (safe.x + safe.width).min(original.x + original.width + a.right as f64 * cw);
    let eb = (safe.y + safe.height).min(original.y + original.height + a.bottom as f64 * line_height);
    let expanded = Bounds {
        x: py_round(el, 2),
        y: py_round(et, 2),
        width: py_round(original.width.max(er - el), 2),
        height: py_round(original.height.max(eb - et), 2),
    };
    let original_area = original.width * original.height;
    if original_area <= 0.0 || expanded.width * expanded.height < original_area * 1.08 {
        return Err(GrowthNotApplicable(format!("text capacity path has no meaningful safe expansion: {}", a.path)));
    }
    let mut expanded_element = element.clone();
    expanded_element["size"] = json!({"width": expanded.width, "height": expanded.height});
    let lines = existing_text_box_line_capacity(&expanded_element);
    let existing = int_or(element.get("max_length"), 0);
    Ok((expanded, existing.max(estimated_text_capacity(&expanded_element, lines))))
}

fn apply_text_alignment_adjustment(element: &mut Value, a: &Adjustment) {
    if a.horizontal == "preserve" && a.vertical == "preserve" {
        return;
    }
    let obj = element.as_object_mut().expect("element dict");
    let alignment = obj.entry("alignment").or_insert_with(|| json!({}));
    if !alignment.is_object() {
        *alignment = json!({});
    }
    if a.horizontal != "preserve" {
        alignment["horizontal"] = json!(a.horizontal);
    }
    if a.vertical != "preserve" {
        alignment["vertical"] = json!(a.vertical);
    }
}

/// `_apply_text_capacity_plan`; returns the pending vertical reflow paths.
fn apply_text_capacity_plan(source_elements: &mut [Value], plan: &[Adjustment], vertical_reflow_paths: &HashSet<String>) -> Res<HashSet<String>> {
    let mut pending = HashSet::new();
    for a in plan {
        let (siblings, index, boundary) = element_context(source_elements, &a.path)?;
        let element_snapshot = siblings[index].clone();
        let original_position = element_snapshot.get("position").cloned().unwrap_or(json!({}));
        let original_size = element_snapshot.get("size").cloned().unwrap_or(json!({}));
        let requested_flow_reflow = vertical_reflow_paths.contains(&a.path) && (a.top != 0 || a.bottom != 0);
        let mut planned: Option<(Bounds, i64)> = None;
        if a.requests_growth() {
            match planned_text_capacity(&siblings, index, boundary, a) {
                Ok(p) => planned = Some(p),
                Err(GrowthNotApplicable(msg)) => {
                    if !requested_flow_reflow {
                        return Err(msg);
                    }
                    let geometry = Adjustment { top: 0, bottom: 0, ..a.clone() };
                    if geometry.requests_growth() {
                        planned = planned_text_capacity(&siblings, index, boundary, &geometry).ok();
                    }
                    pending.insert(a.path.clone());
                }
            }
        }
        let element = element_at_path_mut(source_elements, &a.path)?;
        if let Some((expanded, max_length)) = planned {
            let source_minimum = source_compatible_text_minimum(element);
            element["position"] = json!({"x": expanded.x, "y": expanded.y});
            element["size"] = json!({"width": expanded.width, "height": expanded.height});
            let existing = int_or(element.get("max_length"), 0);
            element["max_length"] = json!(existing.max(max_length));
            element["min_length"] = json!(source_minimum);
            let lines = existing_text_box_line_capacity(element);
            raise_text_limits_for_geometry(element, lines);
            if requested_flow_reflow {
                let applied = expanded.height > f(&original_size["height"]) + 0.5 || expanded.y < f(&original_position["y"]) - 0.5;
                if !applied {
                    pending.insert(a.path.clone());
                }
            }
        }
        apply_text_alignment_adjustment(element, a);
    }
    Ok(pending)
}

/// `_reserve_single_line_text_overflow_space`.
fn reserve_single_line_text_overflow_space(elements: &mut [Value], manifest: &Value, plan: &[Adjustment]) -> Res<()> {
    let growth_paths: HashSet<&str> = plan.iter().filter(|a| a.requests_growth()).map(|a| a.path.as_str()).collect();
    for annotation in manifest["annotations"].as_array().into_iter().flatten() {
        let name = annotation["name"].as_str().unwrap_or("").to_lowercase();
        let tokens: HashSet<&str> = name.split('_').collect();
        let path = annotation["path"].as_str().unwrap_or("");
        if annotation["decorative"] == Value::Bool(true) || growth_paths.contains(path) || !(tokens.contains("metric") && tokens.contains("value")) {
            continue;
        }
        let (siblings, index, boundary) = element_context(elements, path)?;
        let element = &siblings[index];
        if element.get("type").and_then(Value::as_str) != Some("text")
            || existing_text_box_line_capacity(element) != 1
            || f(element.get("rotation").unwrap_or(&Value::Null)).abs() > 0.1
        {
            continue;
        }
        let (Some(position), Some(size)) = (element.get("position").filter(|p| p.is_object()), element.get("size").filter(|p| p.is_object())) else {
            continue;
        };
        let (width, height) = (f(&size["width"]), f(&size["height"]));
        if width <= 0.0 || height <= 0.0 {
            continue;
        }
        let horizontal = element.get("alignment").and_then(|a| a.get("horizontal")).and_then(Value::as_str);
        let directions: BTreeSet<&str> = match horizontal {
            Some("right") => ["left"].into(),
            Some("center" | "justify") => ["left", "right"].into(),
            _ => ["right"].into(),
        };
        let original = Bounds { x: f(&position["x"]), y: f(&position["y"]), width, height };
        let available = expand_text_bounds(original, &siblings, index, boundary, &directions);
        let extra = width / TEXT_CAPACITY_SAFETY_FACTOR - width;
        if extra <= 0.0 {
            continue;
        }
        let original_right = original.x + width;
        let (l, r) = if directions.len() == 1 && directions.contains("left") {
            (available.x.max(original.x - extra), original_right)
        } else if directions.len() == 2 {
            let half = extra / 2.0;
            (available.x.max(original.x - half), (available.x + available.width).min(original_right + half))
        } else {
            (original.x, (available.x + available.width).min(original_right + extra))
        };
        let expanded_width = r - l;
        if expanded_width <= width + 0.5 {
            continue;
        }
        let element = element_at_path_mut(elements, path)?;
        element["position"]["x"] = json!(py_round(l, 2));
        element["size"]["width"] = json!(py_round(expanded_width, 2));
    }
    Ok(())
}

// ---------------------------------------------------------- flexible plans

/// A `FlexibleFlowItemPlan` dump.
#[derive(Debug, Clone)]
struct FlowItem {
    indices: Option<Vec<i64>>,
    flow_id: Option<String>,
}

/// A `FlexibleFlowNodePlan` dump.
#[derive(Debug, Clone)]
struct Flow {
    id: String,
    name: String,
    mode: String,
    items: Vec<FlowItem>,
}

/// A `FlexibleRegionPlan` dump.
#[derive(Debug, Clone)]
struct Region {
    component_id: String,
    root_flow_id: String,
    flows: Vec<Flow>,
}

fn ints(v: &Value) -> Vec<i64> {
    v.as_array().into_iter().flatten().filter_map(Value::as_i64).collect()
}

fn regions(plan: &Value) -> Vec<Region> {
    plan["regions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| Region {
            component_id: r["component_id"].as_str().unwrap_or_default().to_owned(),
            root_flow_id: r["root_flow_id"].as_str().unwrap_or_default().to_owned(),
            flows: r["flows"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|fl| Flow {
                    id: fl["id"].as_str().unwrap_or_default().to_owned(),
                    name: fl["name"].as_str().unwrap_or_default().to_owned(),
                    mode: fl["mode"].as_str().unwrap_or_default().to_owned(),
                    items: fl["items"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|i| FlowItem { indices: i["indices"].as_array().map(|_| ints(&i["indices"])), flow_id: i["flow_id"].as_str().map(str::to_owned) })
                        .collect(),
                })
                .collect(),
        })
        .collect()
}

fn regions_to_value(regions: &[Region]) -> Value {
    json!({"regions": regions.iter().map(|r| json!({
        "component_id": r.component_id,
        "root_flow_id": r.root_flow_id,
        "flows": r.flows.iter().map(|fl| json!({
            "id": fl.id, "name": fl.name, "mode": fl.mode,
            "items": fl.items.iter().map(|i| json!({"indices": i.indices, "flow_id": i.flow_id})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })).collect::<Vec<_>>()})
}

fn flow_map(flows: &[Flow]) -> HashMap<&str, &Flow> {
    // Python `{flow.id: flow}`: the last flow with an id wins.
    flows.iter().map(|fl| (fl.id.as_str(), fl)).collect()
}

fn flow_item_indices(item: &FlowItem, by_id: &HashMap<&str, &Flow>) -> Vec<i64> {
    if let Some(i) = &item.indices {
        return i.clone();
    }
    let nested = by_id[item.flow_id.as_deref().unwrap_or("None")];
    nested.items.iter().flat_map(|n| flow_item_indices(n, by_id)).collect()
}

fn flow_node_item_indices(flow: &Flow, by_id: &HashMap<&str, &Flow>) -> Vec<Vec<i64>> {
    flow.items.iter().map(|i| flow_item_indices(i, by_id)).collect()
}

fn is_straight_divider_vector(element: &Value) -> bool {
    if element.get("type").and_then(Value::as_str) != Some("vector") || element.get("closed") == Some(&Value::Bool(true)) {
        return false;
    }
    let Some(points) = element.get("points").and_then(Value::as_array) else { return false };
    if points.len() != 2 || points.iter().any(|p| !p.is_object()) {
        return false;
    }
    let (Some(x0), Some(x1), Some(y0), Some(y1)) = (num(&points[0]["x"]), num(&points[1]["x"]), num(&points[0]["y"]), num(&points[1]["y"])) else {
        return false;
    };
    let (dx, dy) = ((x1 - x0).abs(), (y1 - y0).abs());
    (dx <= 1.0 && 1.0 < dy) || (dy <= 1.0 && 1.0 < dx)
}

fn repeat_item_structure_signature(indices: &[i64], source: &[Value]) -> Vec<String> {
    fn visit(element: &Value, fields: &mut Vec<String>, decorative_fields: &mut Vec<String>) {
        if !element.is_object() {
            return;
        }
        if let Some(t) = element.get("type").and_then(Value::as_str) {
            let decorative = element.get("decorative").is_none_or(super::pyutil::py_truthy);
            if !decorative {
                let name = element.get("name").map(|n| if super::pyutil::py_truthy(n) { super::pyutil::py_str(n) } else { String::new() }).unwrap_or_default();
                fields.push(format!("{t}:{}", repeatable_base_name(&name)));
            } else if !is_straight_divider_vector(element) {
                decorative_fields.push(format!("{t}:True:"));
            }
        }
        if let Some(c) = element.get("child").filter(|c| c.is_object()) {
            visit(c, fields, decorative_fields);
        }
        if let Some(children) = element.get("children").and_then(Value::as_array) {
            for c in children {
                visit(c, fields, decorative_fields);
            }
        }
    }
    let (mut fields, mut decorative) = (Vec::new(), Vec::new());
    for i in indices {
        if let Some(e) = source.get(usize::try_from(*i).unwrap_or(usize::MAX)) {
            visit(e, &mut fields, &mut decorative);
        }
    }
    let mut out = if fields.is_empty() { decorative } else { fields };
    out.sort();
    out
}

fn region_items_are_structurally_equivalent(items: &[Vec<i64>], source: &[Value]) -> bool {
    let sigs: Vec<Vec<String>> = items.iter().map(|i| repeat_item_structure_signature(i, source)).collect();
    !sigs.is_empty() && sigs.iter().all(|s| *s == sigs[0])
}

fn coordinate_clusters(values: &[f64], tolerance: f64) -> Vec<f64> {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mut clusters: Vec<Vec<f64>> = Vec::new();
    for v in sorted {
        let push_new = clusters.last().is_none_or(|c| (v - c.iter().sum::<f64>() / c.len() as f64).abs() > tolerance);
        if push_new {
            clusters.push(vec![v]);
        } else if let Some(c) = clusters.last_mut() {
            c.push(v);
        }
    }
    #[allow(clippy::cast_precision_loss)]
    clusters.iter().map(|c| c.iter().sum::<f64>() / c.len() as f64).collect()
}

fn require_regular_distances(values: &[f64], label: &str) -> Res<()> {
    if values.len() < 2 {
        return Ok(());
    }
    #[allow(clippy::cast_precision_loss)]
    let average = values.iter().sum::<f64>() / values.len() as f64;
    let tolerance = 8.0_f64.max(average.abs() * 0.25);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    if max - min > tolerance {
        return Err(format!("{label} must be visually regular"));
    }
    Ok(())
}

fn sorted_by_axis(bounds: &[Bounds], axis: &str) -> Vec<Bounds> {
    let mut ordered = bounds.to_vec();
    ordered.sort_by(|a, b| a.get(axis).total_cmp(&b.get(axis)));
    ordered
}

fn nearest(clusters: &[f64], value: f64) -> usize {
    let mut best = 0;
    for i in 1..clusters.len() {
        if (clusters[i] - value).abs() < (clusters[best] - value).abs() {
            best = i;
        }
    }
    best
}

fn validate_regular_repeat_geometry(mode: &str, bounds: &[Bounds], x_clusters: &[f64], y_clusters: &[f64]) -> Res<()> {
    if mode == "row" || mode == "column" {
        let (axis, size) = if mode == "row" { ("x", "width") } else { ("y", "height") };
        let ordered = sorted_by_axis(bounds, axis);
        if ordered.windows(2).any(|w| w[1].get(axis) - (w[0].get(axis) + w[0].get(size)) < -1.0) {
            return Err("flexible items cannot overlap along their flow axis".into());
        }
        return Ok(());
    }
    require_regular_distances(&x_clusters.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>(), "grid columns")?;
    require_regular_distances(&y_clusters.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>(), "grid rows")?;
    let occupied: BTreeSet<(usize, usize)> =
        bounds.iter().map(|b| (nearest(y_clusters, b.y + b.height / 2.0), nearest(x_clusters, b.x + b.width / 2.0))).collect();
    let expected: BTreeSet<(usize, usize)> =
        (0..y_clusters.len()).flat_map(|r| (0..x_clusters.len()).map(move |c| (r, c))).take(bounds.len()).collect();
    if occupied.len() != bounds.len() || occupied != expected {
        return Err("grid items must fill cells in regular row-major order".into());
    }
    Ok(())
}

#[allow(clippy::cast_precision_loss)]
fn infer_repeat_geometry(items: &[Vec<i64>], source: &[Value]) -> Res<(String, usize)> {
    let bounds: Vec<Bounds> = items.iter().map(|i| bounds_for_indices(source, i)).collect::<Res<_>>()?;
    let widths: Vec<f64> = bounds.iter().map(|b| b.width).collect();
    let heights: Vec<f64> = bounds.iter().map(|b| b.height).collect();
    let (min_w, max_w) = (widths.iter().copied().fold(f64::INFINITY, f64::min), widths.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    let (min_h, max_h) = (heights.iter().copied().fold(f64::INFINITY, f64::min), heights.iter().copied().fold(f64::NEG_INFINITY, f64::max));
    if min_w <= 0.0 || min_h <= 0.0 {
        return Err("flexible items must have positive bounds".into());
    }
    if max_w / min_w > 1.35 || max_h / min_h > 1.35 {
        return Err("flexible items have incompatible sizes".into());
    }
    let xc = coordinate_clusters(&bounds.iter().map(|b| b.x + b.width / 2.0).collect::<Vec<_>>(), 8.0_f64.max(widths.iter().sum::<f64>() / widths.len() as f64 * 0.25));
    let yc = coordinate_clusters(&bounds.iter().map(|b| b.y + b.height / 2.0).collect::<Vec<_>>(), 8.0_f64.max(heights.iter().sum::<f64>() / heights.len() as f64 * 0.25));
    let (mode, columns) = if yc.len() == 1 {
        ("row", items.len())
    } else if xc.len() == 1 {
        ("column", 1)
    } else if xc.len() > 1 && yc.len() > 1 && items.len() >= 4 {
        ("grid", xc.len())
    } else {
        return Err("repeated items do not form a regular row, column, or grid".into());
    };
    validate_regular_repeat_geometry(mode, &bounds, &xc, &yc)?;
    Ok((mode.to_owned(), columns))
}

fn items_do_not_overlap(bounds: &[Bounds], axis: &str) -> bool {
    let size = if axis == "x" { "width" } else { "height" };
    let ordered = sorted_by_axis(bounds, axis);
    ordered.windows(2).all(|w| w[1].get(axis) >= w[0].get(axis) + w[0].get(size) - 2.0_f64.max(w[0].get(size).min(w[1].get(size)) * 0.05))
}

fn cross_axis_alignment(bounds: &[Bounds], axis: &str) -> Option<&'static str> {
    let size = if axis == "x" { "width" } else { "height" };
    let tolerance = 4.0_f64.max(bounds.iter().map(|b| b.get(size)).fold(f64::INFINITY, f64::min) * 0.05);
    let spread = |vals: Vec<f64>| vals.iter().copied().fold(f64::NEG_INFINITY, f64::max) - vals.iter().copied().fold(f64::INFINITY, f64::min);
    [
        ("flex-start", bounds.iter().map(|b| b.get(axis)).collect::<Vec<_>>()),
        ("center", bounds.iter().map(|b| b.get(axis) + b.get(size) / 2.0).collect()),
        ("flex-end", bounds.iter().map(|b| b.get(axis) + b.get(size)).collect()),
    ]
    .into_iter()
    .find(|(_, v)| spread(v.clone()) <= tolerance)
    .map(|(a, _)| a)
}

fn infer_fixed_flow_geometry(items: &[Vec<i64>], source: &[Value]) -> Res<(String, String)> {
    let bounds: Vec<Bounds> = items.iter().map(|i| bounds_for_indices(source, i)).collect::<Res<_>>()?;
    if bounds.iter().any(|b| b.width <= 0.0 || b.height <= 0.0) {
        return Err("fixed flow items must have positive bounds".into());
    }
    let mut candidates = Vec::new();
    if let Some(a) = cross_axis_alignment(&bounds, "y")
        && items_do_not_overlap(&bounds, "x")
    {
        candidates.push(("row", a));
    }
    if let Some(a) = cross_axis_alignment(&bounds, "x")
        && items_do_not_overlap(&bounds, "y")
    {
        candidates.push(("column", a));
    }
    let pick = |c: (&str, &str)| (c.0.to_owned(), c.1.to_owned());
    match candidates.len() {
        0 => Err("fixed flow items do not form an aligned row or column".into()),
        1 => Ok(pick(candidates[0])),
        _ => {
            let cx: Vec<f64> = bounds.iter().map(|b| b.x + b.width / 2.0).collect();
            let cy: Vec<f64> = bounds.iter().map(|b| b.y + b.height / 2.0).collect();
            let span = |v: &[f64]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max) - v.iter().copied().fold(f64::INFINITY, f64::min);
            Ok(if span(&cx) >= span(&cy) { pick(candidates[0]) } else { pick(candidates[1]) })
        }
    }
}

fn annotated(source: &[Value], manifest: &Value) -> Res<Vec<Value>> {
    let mut out = source.to_vec();
    for a in manifest["annotations"].as_array().into_iter().flatten() {
        let e = element_at_path_mut(&mut out, a["path"].as_str().unwrap_or(""))?;
        e["name"] = a["name"].clone();
        e["decorative"] = a["decorative"].clone();
    }
    Ok(out)
}

/// `_validate_flexible_plan`; may downgrade flow modes to `group`, so it
/// returns the (possibly mutated) plan dump.
fn validate_flexible_plan(plan: &Value, manifest: &Value, source: &[Value]) -> Res<Value> {
    let components: HashMap<&str, &Value> =
        manifest["components"].as_array().into_iter().flatten().map(|c| (c["id"].as_str().unwrap_or(""), c)).collect();
    let annotated_elements = annotated(source, manifest)?;
    let mut regions = regions(plan);
    for region in &mut regions {
        let component = components.get(region.component_id.as_str()).ok_or_else(|| format!("flexible region references unknown component {}", region.component_id))?;
        let mut referenced: Vec<String> = Vec::new();
        let mut leaf: Vec<i64> = Vec::new();
        let mut downgrade: HashSet<String> = HashSet::new();
        let snapshot = region.flows.clone();
        let by_id = flow_map(&snapshot);
        #[allow(clippy::too_many_arguments)]
        fn validate_flow(
            flow_id: &str,
            ancestors: &[String],
            by_id: &HashMap<&str, &Flow>,
            referenced: &mut Vec<String>,
            leaf: &mut Vec<i64>,
            downgrade: &mut HashSet<String>,
            annotated_elements: &[Value],
            source: &[Value],
        ) -> Res<Vec<i64>> {
            if ancestors.iter().any(|a| a == flow_id) {
                return Err(format!("flexible flow tree contains a cycle at {flow_id}"));
            }
            let flow = by_id.get(flow_id).ok_or_else(|| format!("flexible flow references unknown flow {flow_id}"))?;
            let mut item_indices: Vec<Vec<i64>> = Vec::new();
            for item in &flow.items {
                let indices = if let Some(indices) = &item.indices {
                    let mut sorted = indices.clone();
                    sorted.sort_unstable();
                    if *indices != sorted {
                        return Err(format!("flexible flow {} must preserve source order inside each leaf", flow.name));
                    }
                    leaf.extend(indices);
                    indices.clone()
                } else {
                    let id = item.flow_id.clone().unwrap_or_default();
                    referenced.push(id.clone());
                    let mut next = ancestors.to_vec();
                    next.push(flow_id.to_owned());
                    validate_flow(&id, &next, by_id, referenced, leaf, downgrade, annotated_elements, source)?
                };
                item_indices.push(indices);
            }
            let flattened: Vec<i64> = item_indices.iter().flatten().copied().collect();
            if flattened.iter().collect::<HashSet<_>>().len() != flattened.len() {
                return Err(format!("flexible flow {} reuses source indices", flow.name));
            }
            let repeatable = region_items_are_structurally_equivalent(&item_indices, annotated_elements);
            if flow.mode != "group" {
                let inferred = if repeatable { infer_repeat_geometry(&item_indices, source).map(|r| r.0) } else { infer_fixed_flow_geometry(&item_indices, source).map(|r| r.0) };
                match inferred {
                    Err(e) => {
                        tracing::info!(name = %flow.name, requested_mode = %flow.mode, reason = %e, "[templates.v2.generate] preserving flexible flow as group");
                        downgrade.insert(flow.id.clone());
                    }
                    Ok(m) if m != flow.mode => {
                        tracing::info!(name = %flow.name, requested_mode = %flow.mode, inferred_mode = %m, "[templates.v2.generate] preserving flexible flow as group");
                        downgrade.insert(flow.id.clone());
                    }
                    Ok(_) => {}
                }
            }
            Ok(flattened)
        }
        let root = validate_flow(&region.root_flow_id, &[], &by_id, &mut referenced, &mut leaf, &mut downgrade, &annotated_elements, source)?;
        let root_set: BTreeSet<i64> = root.into_iter().collect();
        let comp_set: BTreeSet<i64> = ints(&component["element_indices"]).into_iter().collect();
        if root_set != comp_set {
            return Err(format!("flexible region for {} must partition its entire component", region.component_id));
        }
        if leaf.iter().collect::<HashSet<_>>().len() != leaf.len() {
            return Err("flexible flow tree must reference each source index once".into());
        }
        let mut reachable: BTreeSet<&str> = referenced.iter().map(String::as_str).collect();
        reachable.insert(&region.root_flow_id);
        let declared: BTreeSet<&str> = by_id.keys().copied().collect();
        if reachable != declared {
            return Err("every declared flexible flow must be reachable from the root".into());
        }
        if referenced.iter().collect::<HashSet<_>>().len() != referenced.len() {
            return Err("nested flexible flows cannot be shared by multiple parent items".into());
        }
        // `flow.mode = "group"` mutates the object the id maps to (the last
        // flow declared with that id).
        for id in downgrade {
            if let Some(fl) = region.flows.iter_mut().rev().find(|fl| fl.id == id) {
                fl.mode = "group".into();
            }
        }
    }
    Ok(regions_to_value(&regions))
}

fn fixed_column_vertical_reflow_paths(flexible: &[Region], manifest: &Value, source: &[Value]) -> HashSet<String> {
    let editable: HashSet<&str> =
        manifest["annotations"].as_array().into_iter().flatten().filter(|a| a["decorative"] != Value::Bool(true)).filter_map(|a| a["path"].as_str()).collect();
    let mut paths = HashSet::new();
    for region in flexible {
        for flow in region.flows.iter().filter(|fl| fl.mode == "column") {
            for item in &flow.items {
                let Some(indices) = item.indices.as_ref().filter(|i| i.len() == 1) else { continue };
                let path = format!("elements.{}", indices[0]);
                if editable.contains(path.as_str()) && source.get(usize::try_from(indices[0]).unwrap_or(usize::MAX)).and_then(|e| e["type"].as_str()) == Some("text") {
                    paths.insert(path);
                }
            }
        }
    }
    paths
}

fn semantic_path_sort_key(path: &str) -> Vec<(u8, i64, String)> {
    path.split('.').map(|t| if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) { (0, t.parse().unwrap_or(0), String::new()) } else { (1, 0, t.to_owned()) }).collect()
}

fn editable_text_paths_for_indices(indices: &[i64], manifest: &Value, source: &[Value]) -> Vec<String> {
    let set: HashSet<i64> = indices.iter().copied().collect();
    let mut out: Vec<String> = manifest["annotations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["decorative"] != Value::Bool(true))
        .filter_map(|a| a["path"].as_str())
        .filter(|p| p.split('.').nth(1).and_then(|i| i.parse::<i64>().ok()).is_some_and(|i| set.contains(&i)))
        .filter(|p| element_at_path(source, p).ok().and_then(|e| e["type"].as_str()) == Some("text"))
        .map(str::to_owned)
        .collect();
    out.sort_by_key(|p| semantic_path_sort_key(p));
    out
}

/// `_validate_text_capacity_plan`; returns the normalised plan dump.
fn validate_text_capacity_plan(plan: &Value, manifest: &Value, flexible: &Value, source: &[Value]) -> Res<Value> {
    let annotated_elements = annotated(source, manifest)?;
    let editable_text_paths: HashSet<String> = manifest["annotations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["decorative"] != Value::Bool(true))
        .filter_map(|a| a["path"].as_str())
        .filter(|p| element_at_path(source, p).ok().and_then(|e| e["type"].as_str()) == Some("text"))
        .map(str::to_owned)
        .collect();
    let flexible_regions = regions(flexible);
    let reflow = fixed_column_vertical_reflow_paths(&flexible_regions, manifest, source);
    let mut adjustments_list = adjustments(plan);
    let mut unsupported: HashSet<String> = HashSet::new();
    for a in &adjustments_list {
        if !editable_text_paths.contains(&a.path) {
            return Err(format!("text capacity path is not an editable text box: {}", a.path));
        }
        if a.requests_growth() {
            let (siblings, index, boundary) = element_context(source, &a.path)?;
            if let Err(GrowthNotApplicable(reason)) = planned_text_capacity(&siblings, index, boundary, a) {
                if reflow.contains(&a.path) && (a.top != 0 || a.bottom != 0) {
                    continue;
                }
                unsupported.insert(a.path.clone());
                tracing::info!(path = %a.path, reason = %reason, "[templates.v2.generate] ignoring unsupported text-capacity growth");
            }
        }
    }
    let mut groups: Vec<(String, usize, Vec<String>)> = Vec::new();
    for region in &flexible_regions {
        let by_id = flow_map(&region.flows);
        for flow in &region.flows {
            let items = flow_node_item_indices(flow, &by_id);
            if !region_items_are_structurally_equivalent(&items, &annotated_elements) {
                continue;
            }
            let item_paths: Vec<Vec<String>> = items.iter().map(|i| editable_text_paths_for_indices(i, manifest, source)).collect();
            if item_paths.iter().map(Vec::len).collect::<HashSet<_>>().len() != 1 {
                return Err(format!("flexible flow {} has incompatible editable text fields", flow.name));
            }
            let n = item_paths[0].len();
            for field in 0..n {
                groups.push((flow.name.clone(), field + 1, item_paths.iter().map(|p| p[field].clone()).collect()));
            }
        }
    }
    let mut changed = true;
    while changed {
        changed = false;
        for (_, _, paths) in &groups {
            if !paths.iter().any(|p| unsupported.contains(p)) {
                continue;
            }
            let before = unsupported.len();
            unsupported.extend(paths.iter().cloned());
            changed = changed || unsupported.len() != before;
        }
    }
    if !unsupported.is_empty() {
        adjustments_list = adjustments_list
            .into_iter()
            .filter_map(|a| {
                if !unsupported.contains(&a.path) {
                    return Some(a);
                }
                if a.horizontal == "preserve" && a.vertical == "preserve" {
                    return None;
                }
                Some(Adjustment { left: 0, right: 0, top: 0, bottom: 0, ..a })
            })
            .collect();
    }
    let by_path: HashMap<&str, &Adjustment> = adjustments_list.iter().map(|a| (a.path.as_str(), a)).collect();
    for (flow_name, field, paths) in &groups {
        let corresponding: Vec<Option<&&Adjustment>> = paths.iter().map(|p| by_path.get(p.as_str())).collect();
        if corresponding.iter().all(Option::is_none) {
            continue;
        }
        if corresponding.iter().any(Option::is_none) {
            return Err(format!("text capacity field {field} in flexible flow {flow_name} must be adjusted for every repeated item"));
        }
        let settings: HashSet<(i64, i64, i64, i64, &str, &str)> =
            corresponding.iter().flatten().map(|a| (a.left, a.right, a.top, a.bottom, a.horizontal.as_str(), a.vertical.as_str())).collect();
        if settings.len() != 1 {
            return Err(format!("text capacity field {field} in flexible flow {flow_name} must use identical settings"));
        }
    }
    Ok(json!({"adjustments": adjustments_list.iter().map(Adjustment::to_value).collect::<Vec<_>>()}))
}

// ------------------------------------------------------------- compiling

/// `_localize_top_level_element`.
fn localize_top_level_element(element: &Value, dx: f64, dy: f64) -> Value {
    let mut localized = element.clone();
    if localized.get("position").is_some_and(Value::is_object) {
        let p = &mut localized["position"];
        let x = p.get("x").map_or(0.0, f);
        let y = p.get("y").map_or(0.0, f);
        p["x"] = json!(x - dx);
        p["y"] = json!(y - dy);
    } else if localized.get("type").and_then(Value::as_str) == Some("vector")
        && let Some(points) = localized.get_mut("points").and_then(Value::as_array_mut)
    {
        for point in points.iter_mut().filter(|p| p.is_object()) {
            let x = point.get("x").map_or(0.0, f);
            let y = point.get("y").map_or(0.0, f);
            point["x"] = json!(x - dx);
            point["y"] = json!(y - dy);
        }
    }
    localized
}

/// Addresses (child steps) of the `_editable_element_dicts` of `element`.
#[derive(Debug, Clone)]
enum Step {
    Child,
    Children(usize),
}

fn editable_addresses(element: &Value, prefix: &mut Vec<Step>, out: &mut Vec<Vec<Step>>) {
    if !element.is_object() {
        return;
    }
    if element.get("type").and_then(Value::as_str).is_some_and(|t| SEMANTIC_ELEMENT_TYPES.contains(&t)) && element.get("decorative") == Some(&Value::Bool(false)) {
        out.push(prefix.clone());
    }
    if let Some(c) = element.get("child").filter(|c| c.is_object()) {
        prefix.push(Step::Child);
        editable_addresses(c, prefix, out);
        prefix.pop();
    }
    if let Some(children) = element.get("children").and_then(Value::as_array) {
        for (i, c) in children.iter().enumerate() {
            prefix.push(Step::Children(i));
            editable_addresses(c, prefix, out);
            prefix.pop();
        }
    }
}

fn at<'a>(element: &'a Value, address: &[Step]) -> &'a Value {
    address.iter().fold(element, |v, s| match s {
        Step::Child => &v["child"],
        Step::Children(i) => &v["children"][*i],
    })
}

fn at_mut<'a>(element: &'a mut Value, address: &[Step]) -> &'a mut Value {
    address.iter().fold(element, |v, s| match s {
        Step::Child => &mut v["child"],
        Step::Children(i) => &mut v["children"][*i],
    })
}

fn name_or_type(e: &Value) -> String {
    for key in ["name", "type"] {
        if let Some(v) = e.get(key).filter(|v| super::pyutil::py_truthy(v)) {
            return super::pyutil::py_str(v);
        }
    }
    String::new()
}

/// `sorted(_editable_element_dicts([child]), key=(base name, type))`.
fn sorted_editable(element: &Value) -> Vec<Vec<Step>> {
    let mut out = Vec::new();
    editable_addresses(element, &mut Vec::new(), &mut out);
    out.sort_by_key(|a| {
        let e = at(element, a);
        (repeatable_base_name(&name_or_type(e)), e.get("type").map(super::pyutil::py_str).unwrap_or_default())
    });
    out
}

fn normalize_repeatable_field_limits(children: &mut [Value]) {
    let field_sets: Vec<Vec<Vec<Step>>> = children.iter().map(sorted_editable).collect();
    if field_sets.len() < 2 || field_sets.iter().map(Vec::len).collect::<HashSet<_>>().len() != 1 {
        return;
    }
    let signature = |ci: usize| -> Vec<(String, String)> {
        field_sets[ci]
            .iter()
            .map(|a| {
                let e = at(&children[ci], a);
                (e.get("type").map(super::pyutil::py_str).unwrap_or_default(), repeatable_base_name(&name_or_type(e)))
            })
            .collect()
    };
    let first = signature(0);
    if (1..children.len()).any(|i| signature(i) != first) {
        return;
    }
    for field in 0..field_sets[0].len() {
        for (min_key, max_key) in SCHEMA_LIMIT_PAIRS {
            let values: Vec<(Option<i64>, Option<i64>)> = (0..children.len())
                .map(|ci| {
                    let e = at(&children[ci], &field_sets[ci][field]);
                    let int = |k: &str| e.get(k).filter(|v| v.is_i64() || v.is_u64() || v.is_boolean()).map(|v| v.as_i64().unwrap_or(i64::from(v.as_bool() == Some(true))));
                    (int(min_key), int(max_key))
                })
                .collect();
            if values.iter().any(|(a, b)| a.is_none() || b.is_none()) {
                continue;
            }
            let shared_max = values.iter().filter_map(|v| v.1).min().unwrap_or(0);
            let shared_min = values.iter().filter_map(|v| v.0).min().unwrap_or(0).min(shared_max);
            for ci in 0..children.len() {
                let e = at_mut(&mut children[ci], &field_sets[ci][field]);
                e[*min_key] = json!(shared_min);
                e[*max_key] = json!(shared_max);
            }
        }
    }
}

fn normalize_dynamic_region_field_limits(elements: &mut [Value]) {
    for element in elements.iter_mut().filter(|e| e.is_object()) {
        let is_dynamic = matches!(element.get("type").and_then(Value::as_str), Some("flex" | "grid"))
            && matches!((element.get("min_children").and_then(Value::as_i64), element.get("max_children").and_then(Value::as_i64)), (Some(a), Some(b)) if a < b);
        if let Some(children) = element.get_mut("children").and_then(Value::as_array_mut) {
            if is_dynamic {
                normalize_repeatable_field_limits(children);
            }
            normalize_dynamic_region_field_limits(children);
        }
        if let Some(c) = element.get_mut("child").filter(|c| c.is_object()) {
            normalize_dynamic_region_field_limits(std::slice::from_mut(c));
        }
    }
}

fn repeatable_base_name(name: &str) -> String {
    // `re.sub(r"_\d+(?=_|$)", "", name, count=1)`
    let bytes = name.as_bytes();
    let mut out = name.to_owned();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'_' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 {
                // Backtracking lets `\d+` stop before a later `_`/end only at
                // the digit run's end (the run cannot contain `_`).
                if j == bytes.len() || bytes[j] == b'_' {
                    out = format!("{}{}", &name[..i], &name[j..]);
                    break;
                }
            }
        }
        i += 1;
    }
    safe_identifier(&out, "content")
}

fn singular_name(name: &str) -> String {
    if name.ends_with("ies") && name.chars().count() > 3 {
        return format!("{}y", &name[..name.len() - 3]);
    }
    if name.ends_with('s') && name.chars().count() > 1 {
        return name[..name.len() - 1].to_owned();
    }
    name.to_owned()
}

#[allow(clippy::cast_precision_loss)]
fn axis_gap(bounds: &[Bounds], axis: &str) -> f64 {
    let size = if axis == "x" { "width" } else { "height" };
    let ordered = sorted_by_axis(bounds, axis);
    let gaps: Vec<f64> = ordered
        .windows(2)
        .filter(|w| w[1].get(axis) >= w[0].get(axis) + w[0].get(size) - 1.0)
        .map(|w| w[1].get(axis) - (w[0].get(axis) + w[0].get(size)))
        .collect();
    if gaps.is_empty() { 0.0 } else { py_round(0.0_f64.max(gaps.iter().sum::<f64>() / gaps.len() as f64), 2) }
}

fn apply_fixed_flow_child_sizing(children: &mut [Value], bounds: &[Bounds], fluid: &[bool], mode: &str, cross_size: f64, align_items: Option<&str>) {
    let eligible: Vec<usize> = fluid.iter().enumerate().filter(|(_, c)| **c).map(|(i, _)| i).collect();
    if children.is_empty() || eligible.is_empty() {
        return;
    }
    let main = if mode == "row" { "width" } else { "height" };
    let sizes: Vec<f64> = bounds.iter().map(|b| b.get(main)).collect();
    let max = sizes.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min = sizes.iter().copied().fold(f64::INFINITY, f64::min);
    let equal_share = eligible.len() == children.len() && max / min <= 1.1;
    let flexible: Vec<usize> = if equal_share {
        (0..children.len()).collect()
    } else {
        let mut best = eligible[0];
        for &i in &eligible[1..] {
            if sizes[i] > sizes[best] {
                best = i;
            }
        }
        vec![best]
    };
    let is_text = |c: &Value| matches!(c.get("type").and_then(Value::as_str), Some("text" | "text-list"));
    if mode == "column" {
        if align_items == Some("flex-start") {
            for i in flexible {
                if is_text(&children[i]) {
                    continue;
                }
                if let Some(size) = children[i].get_mut("size").filter(|s| s.is_object()) {
                    let w = f(&size["width"]);
                    size["width"] = json!(w.max(cross_size));
                }
            }
        }
        return;
    }
    for i in flexible {
        if is_text(&children[i]) {
            continue;
        }
        if let Some(o) = children[i].as_object_mut() {
            o.shift_remove("size");
        }
    }
}

fn apply_requested_fixed_column_vertical_growth(children: &mut [Value], plans: &[FlowItem], original_bounds: &[Bounds], growth: &HashMap<i64, i64>) {
    for ((child, plan), bounds) in children.iter_mut().zip(plans).zip(original_bounds) {
        let Some(indices) = plan.indices.as_ref().filter(|_| child.get("type").and_then(Value::as_str) == Some("text")) else { continue };
        let requested = indices.iter().map(|i| growth.get(i).copied().unwrap_or(0)).max().unwrap_or(0);
        if requested < 1 || !child.get("size").is_some_and(Value::is_object) {
            continue;
        }
        let mut original = child.clone();
        let w = child["size"].get("width").filter(|w| super::pyutil::py_truthy(w)).map_or(bounds.width, f);
        original["size"] = json!({"width": w, "height": bounds.height});
        let original_lines = existing_text_box_line_capacity(&original);
        let (_, height, _, line_height) = text_capacity_geometry(child);
        let target = (original_lines + requested).min(12);
        #[allow(clippy::cast_precision_loss)]
        let requested_height = target as f64 * line_height;
        if requested_height > height + 0.5 {
            child["size"]["height"] = json!(py_round(requested_height, 2));
        }
        raise_text_limits_for_geometry(child, target);
    }
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn compile_flow_node(flow: &Flow, by_id: &HashMap<&str, &Flow>, source: &[Value], node_bounds: Bounds, geometry: &[Value], growth: &HashMap<i64, i64>) -> Res<Value> {
    let flow_items = flow_node_item_indices(flow, by_id);
    let repeatable = region_items_are_structurally_equivalent(&flow_items, source);
    let (mode, columns, mut align_items): (String, usize, Option<String>) = if flow.mode == "group" {
        ("group".into(), 1, None)
    } else if repeatable {
        let (m, c) = infer_repeat_geometry(&flow_items, geometry)?;
        (m, c, None)
    } else {
        let (m, a) = infer_fixed_flow_geometry(&flow_items, geometry)?;
        (m, 1, Some(a))
    };
    let item_bounds: Vec<Bounds> = flow_items.iter().map(|i| bounds_for_indices(source, i)).collect::<Res<_>>()?;
    let mut order: Vec<usize> = (0..flow_items.len()).collect();
    match mode.as_str() {
        "group" => {}
        "row" => order.sort_by(|a, b| item_bounds[*a].x.total_cmp(&item_bounds[*b].x)),
        "column" => order.sort_by(|a, b| item_bounds[*a].y.total_cmp(&item_bounds[*b].y)),
        _ => order.sort_by(|a, b| item_bounds[*a].y.total_cmp(&item_bounds[*b].y).then(item_bounds[*a].x.total_cmp(&item_bounds[*b].x))),
    }
    let ordered_plans: Vec<FlowItem> = order.iter().map(|i| flow.items[*i].clone()).collect();
    let ordered_items: Vec<Vec<i64>> = order.iter().map(|i| flow_items[*i].clone()).collect();
    let ordered_bounds: Vec<Bounds> = order.iter().map(|i| item_bounds[*i]).collect();
    let geometry_bounds: Vec<Bounds> = flow_items.iter().map(|i| bounds_for_indices(geometry, i)).collect::<Res<_>>()?;
    let ordered_geometry: Vec<Bounds> = order.iter().map(|i| geometry_bounds[*i]).collect();
    let mut children: Vec<Value> = Vec::new();
    let mut fluid: Vec<bool> = Vec::new();
    let mut first_names: Option<Vec<String>> = None;
    let mut first_types: Option<Vec<String>> = None;
    let elem = |i: i64| &source[usize::try_from(i).unwrap_or(0)];
    for (n, ((plan, indices), bounds)) in ordered_plans.iter().zip(&ordered_items).zip(&ordered_bounds).enumerate() {
        let item_number = n + 1;
        let (mut child, can_fill) = if let Some(flow_id) = &plan.flow_id {
            let mut child = compile_flow_node(by_id[flow_id.as_str()], by_id, source, *bounds, geometry, growth)?;
            if mode == "group" {
                child["position"] = json!({"x": bounds.x - node_bounds.x, "y": bounds.y - node_bounds.y});
            } else if let Some(o) = child.as_object_mut() {
                o.shift_remove("position");
            }
            (child, true)
        } else {
            let mut sorted = indices.clone();
            sorted.sort_unstable();
            let loc = if mode == "group" { node_bounds } else { *bounds };
            let mut item_children: Vec<Value> = sorted.iter().map(|i| localize_top_level_element(elem(*i), loc.x, loc.y)).collect();
            if mode == "group" && item_children.len() == 1 {
                (item_children.remove(0), false)
            } else if !repeatable && item_children.len() == 1 {
                let mut c = item_children.remove(0);
                if let Some(o) = c.as_object_mut() {
                    o.shift_remove("position");
                }
                (c, true)
            } else {
                if mode == "group" {
                    item_children = sorted.iter().map(|i| localize_top_level_element(elem(*i), bounds.x, bounds.y)).collect();
                }
                let position = if mode == "group" { json!({"x": bounds.x - node_bounds.x, "y": bounds.y - node_bounds.y}) } else { Value::Null };
                (
                    json!({
                        "type": "group",
                        "name": format!("{}_item_{item_number}", singular_name(&flow.name)),
                        "position": position,
                        "size": {"width": bounds.width, "height": bounds.height},
                        "children": item_children,
                    }),
                    false,
                )
            }
        };
        let editable = sorted_editable(&child);
        let names: Vec<String> = editable.iter().map(|a| repeatable_base_name(&name_or_type(at(&child, a)))).collect();
        let types: Vec<String> = editable.iter().map(|a| at(&child, a).get("type").map_or_else(|| "None".into(), super::pyutil::py_str)).collect();
        if repeatable && first_names.is_none() {
            first_names = Some(names);
            first_types = Some(types);
        } else if repeatable && (Some(&names) != first_names.as_ref() || Some(&types) != first_types.as_ref()) {
            return Err(format!("flexible flow {} has incompatible fields", flow.name));
        }
        if repeatable && editable.len() != first_names.as_ref().map_or(0, Vec::len) {
            return Err(format!("flexible flow {} has incompatible fields", flow.name));
        }
        if repeatable {
            for (a, base) in editable.iter().zip(first_names.clone().unwrap_or_default()) {
                at_mut(&mut child, a)["name"] = json!(base);
            }
            let mut rename = |e: &mut Value| {
                if let Some(name) = e.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
                    let base = repeatable_base_name(name);
                    e["name"] = json!(base);
                }
            };
            for key in ["children", "elements"] {
                if let Some(a) = child.get_mut(key).and_then(Value::as_array_mut) {
                    for_each_element_mut(a, &mut rename);
                }
            }
            for key in ["child", "item"] {
                if let Some(c) = child.get_mut(key).filter(|c| c.is_object()) {
                    for_each_element_mut(std::slice::from_mut(c), &mut rename);
                }
            }
        }
        children.push(child);
        fluid.push(can_fill);
    }
    if repeatable {
        normalize_repeatable_field_limits(&mut children);
    }
    if !repeatable && mode != "group" {
        let cross = if mode == "column" { node_bounds.width } else { node_bounds.height };
        apply_fixed_flow_child_sizing(&mut children, &ordered_bounds, &fluid, &mode, cross, align_items.as_deref());
        if mode == "column" && align_items.as_deref() == Some("flex-start") && children.iter().any(|c| c.get("size").is_none_or(Value::is_null)) {
            align_items = Some("stretch".into());
        }
    }
    let main_gap = if mode == "row" || mode == "column" { axis_gap(&ordered_bounds, if mode == "row" { "x" } else { "y" }) } else { 0.0 };
    let mut compiled_height = node_bounds.height;
    if !repeatable && mode == "column" {
        apply_requested_fixed_column_vertical_growth(&mut children, &ordered_plans, &ordered_geometry, growth);
        let heights: Vec<f64> = children.iter().filter_map(|c| c.get("size").filter(|s| s.is_object()).and_then(|s| num(&s["height"]))).collect();
        if heights.len() == children.len() {
            #[allow(clippy::cast_precision_loss)]
            let total = heights.iter().sum::<f64>() + main_gap * children.len().saturating_sub(1) as f64;
            compiled_height = compiled_height.max(total);
        }
    }
    let count = children.len();
    let min_children = if repeatable { count.div_ceil(2).max(1) } else { count };
    let element_type = match mode.as_str() {
        "group" => "group",
        "grid" => "grid",
        _ => "flex",
    };
    let mut base = Map::new();
    base.insert("type".into(), json!(element_type));
    base.insert("name".into(), json!(flow.name));
    base.insert("position".into(), json!({"x": 0.0, "y": 0.0}));
    base.insert("size".into(), json!({"width": node_bounds.width, "height": py_round(compiled_height, 2)}));
    base.insert("children".into(), Value::Array(children));
    if mode != "group" {
        base.insert("min_children".into(), json!(min_children));
        base.insert("max_children".into(), json!(count));
    }
    if mode == "grid" {
        base.insert("columns".into(), json!(columns));
        base.insert("rows".into(), json!(count.div_ceil(columns.max(1))));
        base.insert("column_gap".into(), json!(axis_gap(&ordered_bounds, "x")));
        base.insert("row_gap".into(), json!(axis_gap(&ordered_bounds, "y")));
    } else if mode != "group" {
        base.insert("direction".into(), json!(mode));
        base.insert("gap".into(), json!(main_gap));
        if let Some(a) = align_items {
            base.insert("align_items".into(), json!(a));
        }
        if repeatable {
            base.insert("justify_content".into(), json!("center"));
        }
    }
    Ok(Value::Object(base))
}

fn component_rendered_bounds(component: &Value) -> Bounds {
    let elements = component["elements"].as_array().cloned().unwrap_or_default();
    let idx: Vec<i64> = (0..i64::try_from(elements.len()).unwrap_or(0)).collect();
    let b = bounds_for_indices(&elements, &idx).unwrap_or(Bounds { x: 0.0, y: 0.0, width: 1.0, height: 1.0 });
    Bounds { x: f(&component["position"]["x"]) + b.x, y: f(&component["position"]["y"]) + b.y, width: b.width, height: b.height }
}

fn reflow_components_after_vertical_capacity(components: &mut [Value], original: &HashMap<String, Bounds>, growing: &BTreeSet<String>) -> Res<()> {
    if growing.is_empty() {
        return Ok(());
    }
    let mut affected: BTreeSet<String> = growing.clone();
    let mut ordered: Vec<&String> = growing.iter().collect();
    ordered.sort_by(|a, b| original[*a].y.total_cmp(&original[*b].y));
    let index_of = |components: &[Value], id: &str| components.iter().position(|c| c["id"] == id).unwrap_or(0);
    for id in ordered {
        let ci = index_of(components, id);
        let current = component_rendered_bounds(&components[ci]);
        let orig = original[id];
        let growth = current.height - orig.height;
        if growth <= 0.5 {
            continue;
        }
        let original_bottom = orig.y + orig.height;
        for oi in 0..components.len() {
            let other_id = components[oi]["id"].as_str().unwrap_or("").to_owned();
            if other_id == *id || original[&other_id].y < original_bottom - 0.5 {
                continue;
            }
            let oc = component_rendered_bounds(&components[oi]);
            if !ranges_overlap(current.x, current.x + current.width, oc.x, oc.x + oc.width) {
                continue;
            }
            let y = f(&components[oi]["position"]["y"]);
            components[oi]["position"]["y"] = json!(py_round(y + growth, 2));
            affected.insert(other_id);
        }
    }
    for id in &affected {
        let b = component_rendered_bounds(&components[index_of(components, id)]);
        if b.y < -0.5 || b.y + b.height > 720.5 {
            return Err(format!("explicit vertical text-capacity growth moves a component outside the slide: {id}"));
        }
    }
    Ok(())
}

fn require_finite_numbers(value: &Map<String, Value>, label: &str) -> Res<()> {
    for v in value.values() {
        match v {
            Value::Number(n) if n.as_f64().is_some_and(f64::is_finite) => {}
            Value::Number(_) => return Err(format!("{label} must contain only finite numbers")),
            _ => return Err(format!("{label} must contain only numbers")),
        }
    }
    Ok(())
}

fn certify_element_tree(element: &Value) -> Res<()> {
    if let Some(p) = element.get("position").and_then(Value::as_object) {
        require_finite_numbers(p, "position")?;
    }
    if let Some(s) = element.get("size").and_then(Value::as_object) {
        require_finite_numbers(s, "size")?;
        if s.get("width").map_or(0.0, f) <= 0.0 || s.get("height").map_or(0.0, f) <= 0.0 {
            return Err("element sizes must be positive".into());
        }
    }
    for (min_name, max_name) in SCHEMA_LIMIT_PAIRS {
        let (Some(min), Some(max)) = (element.get(*min_name).filter(|v| !v.is_null()), element.get(*max_name).filter(|v| !v.is_null())) else { continue };
        let (min, max) = (f(min), f(max));
        if min < 0.0 || max < 0.0 || min > max {
            return Err(format!("invalid schema limits {min_name}/{max_name}"));
        }
    }
    let t = element.get("type").and_then(Value::as_str);
    if t == Some("table") {
        let columns = element.get("columns").and_then(Value::as_array).map_or(0, Vec::len);
        if element.get("rows").and_then(Value::as_array).into_iter().flatten().any(|r| r.as_array().map_or(0, Vec::len) != columns) {
            return Err("table rows must match the declared column count".into());
        }
    }
    if t == Some("chart")
        && let Some(categories) = element.get("categories").and_then(Value::as_array)
        && element.get("series").and_then(Value::as_array).into_iter().flatten().any(|s| s.get("values").and_then(Value::as_array).map_or(0, Vec::len) != categories.len())
    {
        return Err("chart series values must match categories".into());
    }
    if matches!(t, Some("flex" | "grid")) {
        #[allow(clippy::cast_precision_loss)]
        let count = element.get("children").and_then(Value::as_array).map_or(0, Vec::len) as f64;
        let min = element.get("min_children").map_or(0.0, f);
        let max = element.get("max_children").map_or(0.0, f);
        if !(min <= count && count <= max) {
            return Err("flexible child count must fit its declared limits".into());
        }
    }
    if t == Some("grid") {
        let columns = element.get("columns").map_or(0.0, f);
        let rows = element.get("rows").filter(|r| !r.is_null()).map(f);
        if columns < 1.0 || rows.is_some_and(|r| r < 1.0) {
            return Err("grid dimensions must be positive".into());
        }
        #[allow(clippy::cast_precision_loss)]
        let count = element.get("children").and_then(Value::as_array).map_or(0, Vec::len) as f64;
        if rows.is_some_and(|r| count > columns * r) {
            return Err("grid dimensions cannot contain all children".into());
        }
    }
    for child in element_children(element) {
        certify_element_tree(child)?;
    }
    Ok(())
}

/// `_certify_compiled_layout` (on the validated layout dump).
fn certify_compiled_layout(layout: &Value) -> Res<()> {
    let components = layout["components"].as_array().cloned().unwrap_or_default();
    if components.is_empty() {
        return Err("compiled layout must contain at least one component".into());
    }
    for component in &components {
        let id = component["id"].as_str().unwrap_or("");
        let elements = component["elements"].as_array().cloned().unwrap_or_default();
        if elements.is_empty() {
            return Err(format!("component {id} is empty"));
        }
        if !f(&component["position"]["x"]).is_finite() || !f(&component["position"]["y"]).is_finite() {
            return Err(format!("component {id} has non-finite position"));
        }
        for e in &elements {
            certify_element_tree(e)?;
        }
        if walk_all(&elements).iter().any(|e| e.get("decorative") == Some(&Value::Bool(false))) && super::schema::get_component_schema(component)?.is_none() {
            return Err(format!("component {id} has editable elements but no content schema"));
        }
    }
    Ok(())
}

/// `_compile_semantic_layout`: the validated `SlideLayout` dump
/// (`exclude_none=True`).
#[allow(clippy::too_many_lines)]
fn compile_semantic_layout(source_layout: &Value, manifest: &Value, flexible: &Value, text_capacity: &Value, enable_text_growth: bool) -> Res<Value> {
    let mut source = source_layout["elements"].as_array().cloned().unwrap_or_default();
    for_each_element_mut(&mut source, &mut |e| {
        if e.get("type").and_then(Value::as_str) == Some("infographic") && !is_supported_template_infographic(e) {
            e["decorative"] = json!(true);
        }
    });
    for a in manifest["annotations"].as_array().into_iter().flatten() {
        let e = element_at_path_mut(&mut source, a["path"].as_str().unwrap_or(""))?;
        e["name"] = a["name"].clone();
        e["decorative"] = a["decorative"].clone();
        if e.get("type").and_then(Value::as_str) == Some("image") && !a["is_icon"].is_null() {
            e["is_icon"] = a["is_icon"].clone();
            if a["is_icon"] == Value::Bool(true) && !a["color"].is_null() {
                e["color"] = a["color"].clone();
            }
            if a["is_icon"] == Value::Bool(true) && !a["icon_type"].is_null() {
                e["icon_type"] = a["icon_type"].clone();
            }
        }
    }
    let plan = adjustments(text_capacity);
    if enable_text_growth {
        reserve_single_line_text_overflow_space(&mut source, manifest, &plan)?;
    }
    normalize_existing_text_box_limits(&mut source);
    let geometry = source.clone();
    let flexible_regions = regions(flexible);
    let reflow = fixed_column_vertical_reflow_paths(&flexible_regions, manifest, &source);
    let pending = apply_text_capacity_plan(&mut source, &plan, &reflow)?;
    let growth: HashMap<i64, i64> = plan
        .iter()
        .filter(|a| pending.contains(&a.path) && (a.top != 0 || a.bottom != 0))
        .map(|a| (a.path.split('.').nth(1).and_then(|i| i.parse().ok()).unwrap_or(0), a.top + a.bottom))
        .collect();
    let region_by_component: HashMap<&str, &Region> = flexible_regions.iter().map(|r| (r.component_id.as_str(), r)).collect();
    let manifest_components: Vec<&Value> = manifest["components"].as_array().into_iter().flatten().collect();
    let mut original_bounds: HashMap<String, Bounds> = HashMap::new();
    for c in &manifest_components {
        original_bounds.insert(c["id"].as_str().unwrap_or("").to_owned(), bounds_for_indices(&geometry, &ints(&c["element_indices"]))?);
    }
    let mut ordered = manifest_components.clone();
    ordered.sort_by_key(|c| ints(&c["element_indices"]).first().copied().unwrap_or(0));
    let mut components: Vec<Value> = Vec::new();
    for cm in ordered {
        let id = cm["id"].as_str().unwrap_or("");
        let indices = ints(&cm["element_indices"]);
        let cb = bounds_for_indices(&source, &indices)?;
        let mut elements: Vec<Value> = match region_by_component.get(id) {
            None => indices.iter().map(|i| localize_top_level_element(&source[usize::try_from(*i).unwrap_or(0)], cb.x, cb.y)).collect(),
            Some(region) => {
                let by_id = flow_map(&region.flows);
                vec![compile_flow_node(by_id[region.root_flow_id.as_str()], &by_id, &source, cb, &geometry, &growth)?]
            }
        };
        normalize_dynamic_region_field_limits(&mut elements);
        let component = json!({"id": id, "description": cm["description"], "position": {"x": cb.x, "y": cb.y}, "elements": elements});
        components.push(crate::template_schema::normalize_component(&component)?);
    }
    let growing: BTreeSet<String> = manifest_components
        .iter()
        .filter(|c| ints(&c["element_indices"]).iter().any(|i| growth.contains_key(i)))
        .map(|c| c["id"].as_str().unwrap_or("").to_owned())
        .collect();
    reflow_components_after_vertical_capacity(&mut components, &original_bounds, &growing)?;
    let layout = crate::template_schema::normalize_slide_layout(&json!({"id": manifest["id"], "description": manifest["description"], "components": components}))?;
    certify_compiled_layout(&layout)?;
    Ok(layout)
}

// --------------------------------------------------------- semantic pass

fn is_supported_template_infographic(element: &Value) -> bool {
    element.get("data").and_then(|d| d.get("type")).and_then(Value::as_str).is_some_and(|t| super::schema::INFOGRAPHIC_TYPES.contains(&t))
}

fn truncate_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn element_content_preview(element: &Value) -> Value {
    let s = match element.get("type").and_then(Value::as_str) {
        Some("text") => runs_of(element).map(run_text).collect::<String>(),
        Some("text-list") => super::pyutil::dumps_unicode(element.get("items").unwrap_or(&json!([]))),
        Some("image") => ["prompt", "data"].iter().find_map(|k| element.get(*k).filter(|v| super::pyutil::py_truthy(v)).map(super::pyutil::py_str)).unwrap_or_default(),
        Some("chart") => ["title", "chart_type"].iter().find_map(|k| element.get(*k).filter(|v| super::pyutil::py_truthy(v)).map(super::pyutil::py_str)).unwrap_or_default(),
        _ => return Value::Null,
    };
    json!(truncate_chars(&s, 240))
}

fn semantic_candidates(elements: &[Value]) -> Vec<Value> {
    fn visit(element: &Value, path: String, out: &mut Vec<Value>) {
        if !element.is_object() {
            return;
        }
        if let Some(t) = element.get("type").and_then(Value::as_str)
            && SEMANTIC_ELEMENT_TYPES.contains(&t)
            && (t != "infographic" || is_supported_template_infographic(element))
        {
            out.push(json!({"path": path, "type": t, "current_name": element.get("name").cloned().unwrap_or(Value::Null), "content_preview": element_content_preview(element)}));
        }
        if let Some(c) = element.get("child").filter(|c| c.is_object()) {
            visit(c, format!("{path}.child"), out);
        }
        if let Some(children) = element.get("children").and_then(Value::as_array) {
            for (i, c) in children.iter().enumerate() {
                visit(c, format!("{path}.children.{i}"), out);
            }
        }
    }
    let mut out = Vec::new();
    for (i, e) in elements.iter().enumerate() {
        visit(e, format!("elements.{i}"), &mut out);
    }
    out
}

/// `_strip_decorative_fields`.
pub(crate) fn strip_decorative_fields(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().filter(|(k, _)| *k != "decorative").map(|(k, c)| (k.clone(), strip_decorative_fields(c))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(strip_decorative_fields).collect()),
        other => other.clone(),
    }
}

fn semantic_generation_payload(source_layout: &Value, fonts: &Map<String, Value>) -> (Value, HashSet<String>) {
    let elements = source_layout["elements"].as_array().cloned().unwrap_or_default();
    let candidates = semantic_candidates(&elements);
    let mut font_names: Vec<&String> = fonts.keys().collect();
    font_names.sort();
    let payload = json!({
        "source_layout": {"id": source_layout["id"], "description": source_layout["description"]},
        "available_font_families": font_names,
        "indexed_elements": elements.iter().enumerate().map(|(i, e)| json!({"source_index": i, "element": e})).collect::<Vec<_>>(),
        "editable_candidates": candidates,
    });
    let paths = candidates.iter().filter_map(|c| c["path"].as_str().map(str::to_owned)).collect();
    (strip_decorative_fields(&payload), paths)
}

fn validate_semantic_manifest(manifest: &Value, source_element_count: usize, candidate_paths: &HashSet<String>, source: &[Value]) -> Res<()> {
    let components: Vec<&Value> = manifest["components"].as_array().into_iter().flatten().collect();
    let referenced: Vec<i64> = components.iter().flat_map(|c| ints(&c["element_indices"])).collect();
    let expected: BTreeSet<i64> = (0..i64::try_from(source_element_count).unwrap_or(0)).collect();
    if referenced.len() != source_element_count || referenced.iter().copied().collect::<BTreeSet<_>>() != expected {
        return Err("components must assign every source index exactly once".into());
    }
    for c in &components {
        let indices = ints(&c["element_indices"]);
        let mut sorted = indices.clone();
        sorted.sort_unstable();
        if indices != sorted {
            return Err(format!("component {} must preserve relative source order", c["id"].as_str().unwrap_or("")));
        }
    }
    if components.iter().any(|c| !c["repeated_items"].is_null()) {
        return Err("repeated_items must be null in the semantic pass".into());
    }
    let annotations: Vec<&Value> = manifest["annotations"].as_array().into_iter().flatten().collect();
    let paths: HashSet<String> = annotations.iter().filter_map(|a| a["path"].as_str().map(str::to_owned)).collect();
    if paths != *candidate_paths {
        let mut missing: Vec<&String> = candidate_paths.difference(&paths).collect();
        let mut extra: Vec<&String> = paths.difference(candidate_paths).collect();
        missing.sort();
        extra.sort();
        let repr = |v: Vec<&String>| format!("[{}]", v.iter().map(|s| crate::llm::utils::py_repr(&json!(s))).collect::<Vec<_>>().join(", "));
        return Err(format!("annotations must exactly cover editable candidates; missing={} extra={}", repr(missing), repr(extra)));
    }
    for a in annotations {
        let path = a["path"].as_str().unwrap_or("");
        let element = element_at_path(source, path)?;
        let is_image = element.get("type").and_then(Value::as_str) == Some("image");
        let t = element.get("type").and_then(Value::as_str).unwrap_or("");
        if is_image && a["is_icon"].is_null() {
            return Err(format!("image annotation must classify is_icon: {path}"));
        }
        if !is_image && !a["is_icon"].is_null() {
            return Err(format!("non-image annotation cannot classify is_icon: {path}"));
        }
        if !is_image && !a["color"].is_null() {
            return Err(format!("non-image annotation cannot classify icon color: {path}"));
        }
        if !is_image && !a["icon_type"].is_null() {
            return Err(format!("non-image annotation cannot classify icon type: {path}"));
        }
        if is_image && a["is_icon"] == Value::Bool(true) {
            if a["color"].is_null() {
                return Err(format!("replaceable icon annotation must classify color: {path}"));
            }
            if a["icon_type"].is_null() {
                return Err(format!("replaceable icon annotation must classify icon_type: {path}"));
            }
        } else if !a["color"].is_null() {
            return Err(format!("non-icon annotation cannot classify icon color: {path}"));
        } else if !a["icon_type"].is_null() {
            return Err(format!("non-icon annotation cannot classify icon type: {path}"));
        }
        if matches!(t, "chart" | "infographic" | "table" | "text-list") && a["decorative"] == Value::Bool(true) {
            return Err(format!("structured data element must be replaceable: {path}"));
        }
    }
    Ok(())
}

/// `_safe_identifier`.
pub(crate) fn safe_identifier(value: &str, fallback: &str) -> String {
    let lower = py_strip(value).to_lowercase();
    let mut normalized = String::new();
    let mut in_run = false;
    for c in lower.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            normalized.push(c);
            in_run = false;
        } else if !in_run {
            normalized.push('_');
            in_run = true;
        }
    }
    let mut normalized = normalized.trim_matches('_').to_owned();
    if normalized.is_empty() || !normalized.chars().next().is_some_and(char::is_alphabetic) {
        format!("{fallback}_{normalized}").trim_matches('_').clone_into(&mut normalized);
    }
    let cut: String = normalized.chars().take(80).collect();
    if cut.is_empty() { fallback.to_owned() } else { cut }
}

/// `_fallback_semantic_manifest`.
fn fallback_semantic_manifest(source_layout: &Value) -> Res<Value> {
    let elements = source_layout["elements"].as_array().cloned().unwrap_or_default();
    let mut annotations = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    for candidate in semantic_candidates(&elements) {
        let element_type = candidate["type"].as_str().unwrap_or("").to_owned();
        let path = candidate["path"].as_str().unwrap_or("");
        let element = element_at_path(&elements, path)?;
        let current = candidate.get("current_name").filter(|v| super::pyutil::py_truthy(v)).map_or_else(|| element_type.clone(), super::pyutil::py_str);
        let base = safe_identifier(&current, "content");
        let mut name = base.clone();
        let mut suffix = 2;
        while used.contains(&name) {
            let s = suffix.to_string();
            let keep = 79usize.saturating_sub(s.len());
            name = format!("{}_{s}", base.chars().take(keep).collect::<String>());
            suffix += 1;
        }
        used.insert(name.clone());
        let decorative = if matches!(element_type.as_str(), "chart" | "infographic" | "table" | "text" | "text-list") {
            false
        } else {
            element.get("decorative").is_none_or(super::pyutil::py_truthy)
        };
        let mut annotation = json!({"path": path, "name": name, "decorative": decorative});
        if element_type == "image" {
            let is_icon = element.get("is_icon") == Some(&Value::Bool(true));
            annotation["is_icon"] = json!(is_icon);
            if is_icon {
                annotation["icon_type"] = element.get("icon_type").filter(|v| super::pyutil::py_truthy(v)).cloned().unwrap_or(json!(crate::templates::DEFAULT_ICON_TYPE));
            }
        }
        annotations.push(annotation);
    }
    let mut description = py_strip(source_layout["description"].as_str().unwrap_or("")).to_owned();
    if description.chars().count() < 10 {
        description = "Faithful reusable slide layout preserving all source elements.".into();
    }
    let manifest = json!({
        "id": safe_identifier(source_layout["id"].as_str().unwrap_or(""), "slide_layout"),
        "description": truncate_chars(&description, 300),
        "components": [{
            "id": "slide_content",
            "description": "Complete source slide preserved as one safe reusable component.",
            "element_indices": (0..elements.len()).collect::<Vec<_>>(),
            "repeated_items": null,
        }],
        "annotations": annotations,
    });
    super::pyval::validate("SemanticSlideManifest", &manifest).map_err(|e| e.to_string())
}

fn fallback_slide_layout(source_layout: &Value, enable_text_growth: bool) -> Res<Value> {
    compile_semantic_layout(source_layout, &fallback_semantic_manifest(source_layout)?, &json!({"regions": []}), &json!({"adjustments": []}), enable_text_growth)
}

/// `_replace_content_image_urls` (on a layout dump).
pub(crate) fn replace_content_image_urls(mut layout: Value, replace_visuals: bool) -> Value {
    if let Some(components) = layout.get_mut("components").and_then(Value::as_array_mut) {
        for c in components {
            if let Some(elements) = c.get_mut("elements").and_then(Value::as_array_mut) {
                replace_in_elements(elements, replace_visuals);
            }
        }
    }
    layout
}

fn replace_in_elements(elements: &mut [Value], replace_visuals: bool) {
    for e in elements {
        if e.get("type").and_then(Value::as_str) == Some("image") && e.get("decorative") == Some(&Value::Bool(false)) {
            if !replace_visuals {
                e["decorative"] = json!(true);
            } else if e.get("is_icon") == Some(&Value::Bool(true)) {
                e["data"] = json!(CONTENT_ICON_PLACEHOLDER_URL);
            } else {
                e["data"] = json!(CONTENT_IMAGE_PLACEHOLDER_URL);
                e["fit"] = json!("cover");
            }
        }
        // Only container-like models carry `child` / `children`.
        if let Some(c) = e.get_mut("child").filter(|c| c.is_object()) {
            replace_in_elements(std::slice::from_mut(c), replace_visuals);
        }
        if let Some(children) = e.get_mut("children").and_then(Value::as_array_mut) {
            replace_in_elements(children, replace_visuals);
        }
    }
}

fn image_message(system: &str, image: &ContentPart, payload: &Value) -> Vec<Message> {
    vec![Message::system(system), Message::user(presenton_llm::types::Content::Parts(vec![image.clone(), ContentPart::text(dumps_indent(payload, 2, true))]))]
}

/// `generate_slide_layout(source_layout, slide_index, slide_image_url,
/// fonts, max_tokens=..., generation_options=...)`: a validated
/// `SlideLayout` dump (`exclude_none=True`).
#[allow(clippy::too_many_lines)]
pub async fn generate_slide_layout(
    state: &AppState,
    source_layout: &Value,
    slide_index: usize,
    slide_image_url: &str,
    fonts: &Map<String, Value>,
    max_tokens: Option<i64>,
    options: LayoutGenerationOptions,
) -> Res<Value> {
    let mut source_layout = source_layout.clone();
    if source_layout["elements"].as_array().is_none_or(Vec::is_empty) {
        return Err("source slide must contain at least one element".into());
    }
    let n = slide_index + 1;
    let image = llm::image_part(state, slide_image_url).await;
    if options.visual_replacement {
        let (payload, candidate_paths) = super::visual::visual_data_generation_payload(&source_layout);
        if !candidate_paths.is_empty() {
            let elements = source_layout["elements"].as_array().cloned().unwrap_or_default();
            let validator = |plan: &Value| super::visual::validate_visual_data_replacement_plan(plan, &candidate_paths, &elements);
            let result = certified_structured(
                state,
                image_message(prompt("DETECT_VISUAL_DATA_REGIONS_SYSTEM_PROMPT"), &image, &payload),
                &format!("slide {n} visual data regions"),
                OutputModel::VisualDataReplacementPlan,
                "VisualDataReplacementPlanResponse",
                DEFAULT_VALIDATION_RETRIES,
                Some(&validator),
                max_tokens,
            )
            .await;
            match result.map_err(|e| e.to_string()).and_then(|plan| super::visual::apply_visual_data_replacement_plan(&source_layout, &plan)) {
                Ok(updated) => source_layout = updated,
                Err(e) => tracing::error!(slide = n, error = %e, "[templates.v2.generate] visual-data pass failed; preserving source regions"),
            }
        }
    }
    let source = source_layout["elements"].as_array().cloned().unwrap_or_default();
    let (payload, candidate_paths) = semantic_generation_payload(&source_layout, fonts);
    let validator = |m: &Value| validate_semantic_manifest(m, source.len(), &candidate_paths, &source);
    let manifest = match certified_structured(
        state,
        image_message(prompt("GENERATE_SLIDE_LAYOUT_SYSTEM_PROMPT"), &image, &payload),
        &format!("slide {n} semantic manifest"),
        OutputModel::SemanticSlideManifest,
        "SemanticSlideManifestResponse",
        DEFAULT_VALIDATION_RETRIES,
        Some(&validator),
        max_tokens,
    )
    .await
    {
        Ok(m) => m,
        Err(e) => {
            tracing::error!(slide = n, error = %e, "[templates.v2.generate] semantic pass failed; using fidelity-preserving fallback");
            return Ok(replace_content_image_urls(fallback_slide_layout(&source_layout, options.text_growth)?, options.visual_replacement));
        }
    };

    let mut flexible = json!({"regions": []});
    if options.flexible_grouping {
        let payload = json!({
            "semantic_manifest": manifest,
            "indexed_elements": source.iter().enumerate().map(|(i, e)| json!({"source_index": i, "element": strip_decorative_fields(e)})).collect::<Vec<_>>(),
        });
        let normalized = std::sync::Mutex::new(None);
        let validator = |plan: &Value| {
            let v = validate_flexible_plan(plan, &manifest, &source)?;
            *normalized.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(v);
            Ok(())
        };
        match certified_structured(
            state,
            image_message(prompt("GENERATE_FLEXIBLE_REGIONS_SYSTEM_PROMPT"), &image, &payload),
            &format!("slide {n} flexible regions"),
            OutputModel::FlexibleSlidePlan,
            "FlexibleSlidePlanResponse",
            DEFAULT_VALIDATION_RETRIES,
            Some(&validator),
            max_tokens,
        )
        .await
        {
            // The extra validator mutated the plan before `model_dump`.
            Ok(_) => flexible = normalized.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner).unwrap_or(flexible),
            Err(e) => tracing::error!(slide = n, error = %e, "[templates.v2.generate] flexible-region pass failed; preserving the semantic layout"),
        }
    }

    let mut text_capacity = json!({"adjustments": []});
    if options.text_growth {
        let editable_text: BTreeSet<String> = manifest["annotations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a["decorative"] != Value::Bool(true))
            .filter_map(|a| a["path"].as_str())
            .filter(|p| element_at_path(&source, p).ok().and_then(|e| e["type"].as_str()) == Some("text"))
            .map(str::to_owned)
            .collect();
        let payload = json!({
            "semantic_manifest": manifest,
            "flexible_plan": flexible,
            "editable_text_boxes": editable_text.iter().map(|p| json!({"path": p, "element": strip_decorative_fields(element_at_path(&source, p).unwrap_or(&Value::Null))})).collect::<Vec<_>>(),
            "indexed_elements": source.iter().enumerate().map(|(i, e)| json!({"source_index": i, "element": strip_decorative_fields(e)})).collect::<Vec<_>>(),
        });
        let normalized = std::sync::Mutex::new(None);
        let validator = |plan: &Value| {
            let v = validate_text_capacity_plan(plan, &manifest, &flexible, &source)?;
            *normalized.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(v);
            Ok(())
        };
        match certified_structured(
            state,
            image_message(prompt("GENERATE_TEXT_CAPACITY_SYSTEM_PROMPT"), &image, &payload),
            &format!("slide {n} text capacity"),
            OutputModel::TextCapacityPlan,
            "TextCapacityPlanResponse",
            DEFAULT_VALIDATION_RETRIES,
            Some(&validator),
            max_tokens,
        )
        .await
        {
            Ok(_) => text_capacity = normalized.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner).unwrap_or(text_capacity),
            Err(e) => tracing::error!(slide = n, error = %e, "[templates.v2.generate] text-capacity pass failed; preserving validated semantic and flexible decisions"),
        }
    }

    let empty_flex = json!({"regions": []});
    let empty_text = json!({"adjustments": []});
    let attempts = [(&flexible, &text_capacity), (&flexible, &empty_text), (&empty_flex, &text_capacity), (&empty_flex, &empty_text)];
    let mut seen: HashSet<String> = HashSet::new();
    for (fx, tc) in attempts {
        let signature = super::pyutil::dumps(&sort_keys(&json!([fx, tc])));
        if !seen.insert(signature) {
            continue;
        }
        match compile_semantic_layout(&source_layout, &manifest, fx, tc, options.text_growth) {
            Ok(layout) => return Ok(replace_content_image_urls(layout, options.visual_replacement)),
            Err(e) => tracing::error!(
                slide = n,
                flex = fx["regions"].as_array().is_some_and(|r| !r.is_empty()),
                text = tc["adjustments"].as_array().is_some_and(|r| !r.is_empty()),
                error = %e,
                "[templates.v2.generate] compile certification failed; retrying with fewer optional decisions"
            ),
        }
    }
    tracing::error!(slide = n, "[templates.v2.generate] all compile certifications failed; using fidelity-preserving fallback");
    Ok(replace_content_image_urls(fallback_slide_layout(&source_layout, options.text_growth)?, options.visual_replacement))
}

pub(crate) fn sort_keys(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let sorted: BTreeMap<&String, Value> = m.iter().map(|(k, v)| (k, sort_keys(v))).collect();
            Value::Object(sorted.into_iter().map(|(k, v)| (k.clone(), v)).collect())
        }
        Value::Array(a) => Value::Array(a.iter().map(sort_keys).collect()),
        other => other.clone(),
    }
}

/// `_ensure_unique_slide_layout_ids`.
pub fn ensure_unique_slide_layout_ids(layouts: Vec<Value>) -> Vec<Value> {
    let mut used: HashSet<String> = HashSet::new();
    let mut duplicates = 0;
    let out = layouts
        .into_iter()
        .enumerate()
        .map(|(index, mut layout)| {
            let id = layout["id"].as_str().unwrap_or("").to_owned();
            if used.insert(id.clone()) {
                return layout;
            }
            duplicates += 1;
            let mut suffix = index + 1;
            let mut candidate = format!("{id}_{suffix}");
            while used.contains(&candidate) {
                suffix += 1;
                candidate = format!("{id}_{suffix}");
            }
            used.insert(candidate.clone());
            layout["id"] = json!(candidate);
            layout
        })
        .collect();
    if duplicates > 0 {
        tracing::warn!(count = duplicates, "[templates.v2.generate] repaired duplicate slide layout ids");
    }
    out
}

/// `generate_template(layouts, slide_image_urls, fonts, generation_options)`:
/// a `SlideLayouts` dump.
pub async fn generate_template(
    state: &AppState,
    layouts: &[Value],
    slide_image_urls: &[String],
    fonts: &Map<String, Value>,
    options: LayoutGenerationOptions,
) -> Res<Value> {
    use futures::StreamExt as _;
    if layouts.is_empty() {
        return Err("layouts must contain at least one slide layout".into());
    }
    if slide_image_urls.len() != layouts.len() {
        return Err("slide_image_urls must contain one image for each layout".into());
    }
    let count = layouts.len();
    tracing::info!(slides = count, max_parallel = MAX_PARALLEL_SLIDE_LAYOUTS.min(count), "[templates.v2.generate] certified multi-pass generation start");
    let mut results: Vec<Option<Value>> = vec![None; count];
    let mut stream = futures::stream::iter(layouts.iter().enumerate().map(|(i, l)| async move {
        (i, generate_slide_layout(state, l, i, &slide_image_urls[i], fonts, None, options).await)
    }))
    .buffer_unordered(MAX_PARALLEL_SLIDE_LAYOUTS.min(count));
    while let Some((i, r)) = stream.next().await {
        results[i] = Some(r?);
    }
    let ordered: Vec<Value> = results.into_iter().map(Option::unwrap_or_default).collect();
    let generated = json!({"layouts": ensure_unique_slide_layout_ids(ordered)});
    crate::template_schema::normalize_slide_layouts(&generated)
}

// ------------------------------------------------------ similar components

fn component_content_size(component: &Value) -> Option<Value> {
    let elements = component.get("elements").and_then(Value::as_array)?;
    let b = merge_bounds(elements.iter().filter(|e| e.is_object()).map(element_bounds))?;
    Some(json!({"width": max1(b.x + b.width), "height": max1(b.y + b.height)}))
}

fn component_clustering_summary(component: &Value, index: usize) -> Res<Value> {
    let elements = component["elements"].as_array().cloned().unwrap_or_default();
    Ok(json!({
        "index": index,
        "id": component["id"],
        "description": component["description"],
        "position": component["position"],
        "content_bounds": component_content_size(component),
        "element_hierarchy": walk_all(&elements).iter().map(|e| e.get("type").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>(),
        "editable_schema": super::schema::get_component_schema(component)?,
    }))
}

fn validate_similarity_groups(clusters: &Value, component_count: usize) -> Res<()> {
    let mut seen = HashSet::new();
    for group in clusters["similar_components"].as_array().into_iter().flatten() {
        for index in ints(&group["indices"]) {
            if usize::try_from(index).is_ok_and(|i| i >= component_count) {
                return Err(format!("similar component index {index} is outside the available range"));
            }
            if !seen.insert(index) {
                return Err(format!("component index {index} appears in more than one similarity group"));
            }
        }
    }
    Ok(())
}

fn unique_merged_component_id(id: &str, used: &mut HashSet<String>) -> String {
    if used.insert(id.to_owned()) {
        return id.to_owned();
    }
    let mut suffix = 2;
    loop {
        let s = format!("_{suffix}");
        let candidate = format!("{}{s}", id.chars().take(80usize.saturating_sub(s.len())).collect::<String>());
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn build_merged_components(components: &[Value], groups: &[Vec<i64>]) -> Value {
    let mut group_by_index: HashMap<i64, Vec<i64>> = HashMap::new();
    for g in groups {
        let mut sorted = g.clone();
        sorted.sort_unstable();
        for i in g {
            group_by_index.insert(*i, sorted.clone());
        }
    }
    let mut used_indices: HashSet<i64> = HashSet::new();
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut merged = Vec::new();
    for (index, component) in components.iter().enumerate() {
        let index = i64::try_from(index).unwrap_or(0);
        if used_indices.contains(&index) {
            continue;
        }
        let variant_indices = group_by_index.get(&index).cloned().unwrap_or_else(|| vec![index]);
        let variants: Vec<Value> = variant_indices.iter().map(|i| components[usize::try_from(*i).unwrap_or(0)].clone()).collect();
        used_indices.extend(variant_indices);
        merged.push(json!({"id": unique_merged_component_id(component["id"].as_str().unwrap_or(""), &mut used_ids), "description": component["description"], "variants": variants}));
    }
    json!({"components": merged})
}

/// A hashable rendering of a Python signature tuple (numbers compare like
/// Python: `5 == 5.0`, `True == 1`).
fn sig_num(n: f64) -> String {
    if n == 0.0 { "n0".into() } else { format!("n{n:?}") }
}

fn normalize_signature_value(v: &Value) -> String {
    if let Some(n) = num(v) {
        return sig_num(py_round(n, 2));
    }
    match v {
        Value::String(s) => format!("s{:?}", py_strip(s)),
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            format!("({})", keys.iter().map(|k| format!("({k:?},{})", normalize_signature_value(&m[*k]))).collect::<Vec<_>>().join(","))
        }
        Value::Array(a) => format!("({})", a.iter().map(normalize_signature_value).collect::<Vec<_>>().join(",")),
        Value::Bool(b) => sig_num(f64::from(u8::from(*b))),
        _ => "None".into(),
    }
}

fn axis_signature(v: &Value, root: Option<&Value>, axis: &str) -> String {
    let Some(n) = num(v) else { return normalize_signature_value(v) };
    if let Some(size) = root.and_then(|r| r.get(axis)).and_then(num).filter(|s| *s > 0.0) {
        let normalized = n / size * 1000.0;
        return sig_num((normalized / DUPLICATE_POSITION_GRID_UNITS).round_ties_even() * DUPLICATE_POSITION_GRID_UNITS);
    }
    sig_num(py_round(n, 1))
}

fn element_duplicate_signature(element: &Value, root: Option<&Value>) -> String {
    let element_type = element.get("type").map(super::pyutil::py_str).unwrap_or_default();
    let decorative = element.get("decorative").is_some_and(super::pyutil::py_truthy);
    let mut keys: Vec<&String> = element.as_object().map(|m| m.keys().collect()).unwrap_or_default();
    keys.sort();
    let mut items = Vec::new();
    for key in keys {
        if IGNORED_DUPLICATE_SCHEMA_KEYS.contains(&key.as_str()) {
            continue;
        }
        let value = &element[key.as_str()];
        let rendered = match key.as_str() {
            "position" if value.is_object() => format!("((x,{}),(y,{}))", axis_signature(&value["x"], root, "width"), axis_signature(&value["y"], root, "height")),
            "size" if value.is_object() => format!("((width,{}),(height,{}))", axis_signature(&value["width"], root, "width"), axis_signature(&value["height"], root, "height")),
            "position" | "size" => "None".into(),
            "child" => if value.is_object() { element_duplicate_signature(value, root) } else { "None".into() },
            "children" => format!(
                "({})",
                value.as_array().into_iter().flatten().filter(|c| c.is_object()).map(|c| element_duplicate_signature(c, root)).collect::<Vec<_>>().join(",")
            ),
            k if !decorative && content_value_keys(&element_type).contains(&k) => continue,
            "columns" | "rows" if !decorative && element_type == "table" => normalize_signature_value(&strip_table_text(value)),
            _ => normalize_signature_value(value),
        };
        items.push(format!("({key:?},{rendered})"));
    }
    format!("({})", items.join(","))
}

fn strip_table_text(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().filter(|(k, _)| *k != "runs").map(|(k, c)| (k.clone(), strip_table_text(c))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(strip_table_text).collect()),
        other => other.clone(),
    }
}

#[allow(clippy::cast_precision_loss)]
fn component_duplicate_signature(component: &Value) -> String {
    let root = component_content_size(component);
    let aspect = root
        .as_ref()
        .and_then(|r| {
            let (w, h) = (num(&r["width"])?, num(&r["height"])?);
            (h > 0.0).then(|| sig_num((w / h * 100.0).round_ties_even()))
        })
        .unwrap_or_else(|| "None".into());
    let elements: Vec<String> = component["elements"].as_array().into_iter().flatten().map(|e| element_duplicate_signature(e, root.as_ref())).collect();
    format!("(component,(aspect,{aspect}),(elements,({})))", elements.join(","))
}

fn deduplicate_merged_components(merged: Value) -> Value {
    let components = merged["components"].as_array().cloned().unwrap_or_default();
    if components.len() < 2 {
        return merged;
    }
    let mut parent: Vec<usize> = (0..components.len()).collect();
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut owner: HashMap<String, usize> = HashMap::new();
    for (index, group) in components.iter().enumerate() {
        let mut seen = HashSet::new();
        for variant in group["variants"].as_array().into_iter().flatten() {
            let sig = component_duplicate_signature(variant);
            if !seen.insert(sig.clone()) {
                continue;
            }
            match owner.get(&sig) {
                None => {
                    owner.insert(sig, index);
                }
                Some(&previous) => {
                    let (a, b) = (find(&mut parent, index), find(&mut parent, previous));
                    if a != b {
                        if a < b {
                            parent[b] = a;
                        } else {
                            parent[a] = b;
                        }
                    }
                }
            }
        }
    }
    let mut by_root: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..components.len() {
        let r = find(&mut parent, i);
        by_root.entry(r).or_default().push(i);
    }
    let mut emitted = HashSet::new();
    let mut out = Vec::new();
    for (index, group) in components.iter().enumerate() {
        let root = find(&mut parent, index);
        if !emitted.insert(root) {
            continue;
        }
        let variants: Vec<Value> = by_root[&root].iter().flat_map(|i| components[*i]["variants"].as_array().cloned().unwrap_or_default()).collect();
        let mut g = group.clone();
        g["variants"] = Value::Array(variants);
        out.push(g);
    }
    json!({"components": out})
}

/// `merge_similar_components(layouts)`: a `MergedComponents` dump
/// (`exclude_none=True`).
pub async fn merge_similar_components(state: &AppState, layouts: &Value) -> Result<Value, StructuredError> {
    let components: Vec<Value> = layouts["layouts"].as_array().into_iter().flatten().flat_map(|l| l["components"].as_array().cloned().unwrap_or_default()).collect();
    let to_err = |e: String| StructuredError::Value(e);
    if components.len() < 2 {
        return crate::template_schema::normalize_merged_components(&build_merged_components(&components, &[])).map_err(to_err);
    }
    let summaries: Vec<Value> = components.iter().enumerate().map(|(i, c)| component_clustering_summary(c, i)).collect::<Res<_>>().map_err(to_err)?;
    tracing::info!(components = components.len(), "[templates.v2.deduplicate] clustering start");
    let count = components.len();
    let validator = move |clusters: &Value| validate_similarity_groups(clusters, count);
    let response = certified_structured(
        state,
        vec![Message::system(prompt("CLUSTER_SIMILAR_COMPONENTS_SYSTEM_PROMPT")), user_text(dumps_indent(&json!({"components": summaries}), 2, true))],
        "similar component clusters",
        OutputModel::SimilarComponentsList,
        "SimilarComponentsResponse",
        DEFAULT_VALIDATION_RETRIES,
        Some(&validator),
        Some(16000),
    )
    .await?;
    let groups: Vec<Vec<i64>> = response["similar_components"].as_array().into_iter().flatten().map(|g| ints(&g["indices"])).collect();
    let merged = build_merged_components(&components, &groups);
    let deduplicated = deduplicate_merged_components(merged);
    crate::template_schema::normalize_merged_components(&deduplicated).map_err(to_err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers() {
        assert_eq!(safe_identifier("Title 1", "content"), "title_1");
        assert_eq!(safe_identifier("1 abc", "content"), "content_1_abc");
        assert_eq!(safe_identifier("", "content"), "content");
        assert_eq!(repeatable_base_name("card_2_title"), "card_title");
        assert_eq!(repeatable_base_name("value_12"), "value");
        assert_eq!(singular_name("categories"), "category");
    }

    fn sha(s: &str) -> String {
        use sha2::Digest as _;
        sha2::Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The bundled templates, flattened into raw slides, compile exactly as
    /// upstream's fallback path does (set `TEMPLATES_DIR`).
    #[test]
    fn bundled_templates_match_python() {
        let Some(root) = std::env::var_os("TEMPLATES_DIR") else { return };
        let expected: Value = serde_json::from_str(include_str!("../../tests/fixtures/template_v2_certified.json")).expect("fixture");
        let mut failures = Vec::new();
        for (name, want) in expected.as_object().expect("object") {
            let path = std::path::Path::new(&root).join(name).join("template.json");
            let data: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("template")).expect("json");
            let layouts = crate::template_schema::normalize_slide_layouts(&json!({"layouts": data["layouts"]})).expect("layouts");
            let fonts = want["fonts"].as_object().cloned().unwrap_or_default();
            for (i, layout) in layouts["layouts"].as_array().expect("layouts").iter().enumerate() {
                let elements: Vec<Value> = layout["components"].as_array().into_iter().flatten().flat_map(|c| c["elements"].as_array().cloned().unwrap_or_default()).collect();
                let raw = crate::template_schema::normalize_raw_slide_layout(&json!({"id": layout["id"], "description": layout["description"], "elements": elements})).expect("raw");
                let case = &want["cases"][i];
                let (payload, paths) = semantic_generation_payload(&raw, &fonts);
                let mut paths: Vec<String> = paths.into_iter().collect();
                paths.sort();
                if sha(&dumps_indent(&payload, 2, true)) != case["payload_sha"].as_str().unwrap_or("") || json!(paths) != case["paths"] {
                    if let Some(dir) = std::env::var_os("TV2_DEBUG_DIR") {
                        let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{name}_{i}.payload")), dumps_indent(&payload, 2, true));
                    }
                    failures.push(format!("{name}[{i}] payload"));
                }
                let compiled = match fallback_slide_layout(&raw, true) {
                    Ok(l) => replace_content_image_urls(l, true),
                    Err(e) => json!({"error": format!("ValueError: {e}")}),
                };
                if sha(&super::super::pyutil::dumps(&sort_keys(&compiled))) != case["compiled_sha"].as_str().unwrap_or("") {
                    if let Some(dir) = std::env::var_os("TV2_DEBUG_DIR") {
                        let _ = std::fs::write(std::path::Path::new(&dir).join(format!("{name}_{i}.json")), serde_json::to_string_pretty(&compiled).unwrap_or_default());
                    }
                    failures.push(format!("{name}[{i}] compiled"));
                }
            }
            let components: Vec<Value> = layouts["layouts"].as_array().into_iter().flatten().flat_map(|l| l["components"].as_array().cloned().unwrap_or_default()).collect();
            let merged = crate::template_schema::normalize_merged_components(&deduplicate_merged_components(build_merged_components(&components, &[]))).expect("merged");
            if sha(&super::super::pyutil::dumps(&sort_keys(&merged))) != want["merged_sha"].as_str().unwrap_or("") {
                failures.push(format!("{name} merged"));
            }
            let summaries: Vec<Value> = components.iter().enumerate().map(|(i, c)| component_clustering_summary(c, i).expect("summary")).collect();
            if sha(&dumps_indent(&json!({"components": summaries}), 2, true)) != want["summaries_sha"].as_str().unwrap_or("") {
                failures.push(format!("{name} summaries"));
            }
        }
        assert!(failures.is_empty(), "{} failures: {:?}", failures.len(), &failures[..failures.len().min(40)]);
    }
}
