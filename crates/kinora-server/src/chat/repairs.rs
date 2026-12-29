//! The insert-argument repairs of `services/chat/tools.py`: chart rows and
//! table cells read from the turn's user message, and generated asset URLs,
//! filled into chart/table/image elements that arrived without data.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::chat::py;
use crate::chat::ui_edit::{chart_has_explicit_data, image_has_explicit_data, table_has_explicit_data};
use crate::py::{py_isspace, py_str, py_strip, py_truthy};

const STRIP: &str = " \t\r\n.:-–—";

#[allow(clippy::unwrap_used)]
static CHART_SPLIT: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(r"(?i)[\n;,|]+|(?<=\s)\band\b(?=\s)").unwrap());
#[allow(clippy::unwrap_used)]
static CHART_ROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?P<label>[A-Za-z][A-Za-z0-9&'./() -]{0,80}?)(?:\s*(?:[:=\-–—]|\bhas\b|\bhave\b|\bwith\b))?\s+(?P<value>[-+]?(?:\d[\d,]*(?:\.\d+)?|\.\d+))\b",
    )
    .unwrap()
});
#[allow(clippy::unwrap_used)]
static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
#[allow(clippy::unwrap_used)]
static LABEL_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:and|the|for|category|label|value|metric|series)\s+").unwrap());
#[allow(clippy::unwrap_used)]
static DATA_MARKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bdata\s*:").unwrap());
#[allow(clippy::unwrap_used)]
static HEADER_PATTERNS: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [
        Regex::new(r"(?i)\bfirst\s+row\s+with\s+(?P<headers>[^.\n;]+)").unwrap(),
        Regex::new(r"(?i)\bheaders?(?:\s*(?:are|with|:))?\s+(?P<headers>[^.\n;]+)").unwrap(),
        Regex::new(r"(?i)\bcolumns?(?:\s*(?:are|with|:))?\s+(?P<headers>[^.\n;]+)").unwrap(),
    ]
});
#[allow(clippy::unwrap_used)]
static ROW_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[;\n]+").unwrap());
#[allow(clippy::unwrap_used)]
static CELL_SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[|,]").unwrap());
#[allow(clippy::unwrap_used)]
static QUOTED_TITLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\b(?:titled|called|named)\s+["']([^"']{1,80})["']"#).unwrap());
#[allow(clippy::unwrap_used)]
static COUNT_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:number\s+of|no\.?\s*of|no\s+of)\s+(?P<title>[A-Za-z][A-Za-z ]{1,40}?)(?:\s+(?:the|for|by|of|that|which)\b|[.,;\n]|\z)").unwrap()
});

/// The user's text behind the frontend's `UI context:` prefix; `None` when
/// the message does not carry one.
#[must_use]
pub fn ui_context_message(message: &str) -> Option<&str> {
    let (_, text) = message.strip_prefix("UI context:")?.split_once("\nUser message:")?;
    Some(text.trim_start_matches(py_isspace))
}

/// `ChatTools._strip_ui_context_prefix`: the service's variant leaves an
/// unmarked message as it is, this one strips it.
#[must_use]
pub fn strip_ui_context_prefix(message: &str) -> String {
    ui_context_message(message).unwrap_or_else(|| py_strip(message)).to_owned()
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn clean_chart_label(value: &str) -> String {
    let collapsed = WS.replace_all(value, " ");
    let label = py::strip_chars(&collapsed, STRIP);
    let label = LABEL_PREFIX.replace(label, "");
    let label = py::strip_chars(&label, STRIP).to_owned();
    if label.is_empty() {
        return String::new();
    }
    if ["slide", "index", "chart", "bar chart", "line chart", "user message"].contains(&label.to_lowercase().as_str()) {
        return String::new();
    }
    if label == label.to_lowercase() { capitalize_first(&label) } else { label }
}

#[allow(clippy::cast_possible_truncation)]
fn parse_chart_number(value: &str) -> Option<Value> {
    let f: f64 = value.replace(',', "").parse().ok()?;
    if !f.is_finite() {
        return None;
    }
    Some(if f.fract() == 0.0 && f.abs() < 9.0e18 { json!(f as i64) } else { json!(f) })
}

fn fancy_split<'a>(re: &fancy_regex::Regex, text: &'a str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut last = 0;
    #[expect(clippy::disallowed_methods, reason = "stops at the first error")]
    for m in re.find_iter(text).map_while(Result::ok) {
        out.push(&text[last..m.start()]);
        last = m.end();
    }
    out.push(&text[last..]);
    out
}

/// `_extract_chart_rows_from_user_message`: `(label, value)` rows.
#[must_use]
pub fn chart_rows(user_message: &str) -> Vec<(String, Value)> {
    let text = strip_ui_context_prefix(user_message);
    if text.is_empty() {
        return Vec::new();
    }
    let mut rows: Vec<(String, Value)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for segment in fancy_split(&CHART_SPLIT, &text) {
        let segment = py::strip_chars(segment, STRIP);
        if segment.is_empty() {
            continue;
        }
        for c in CHART_ROW.captures_iter(segment) {
            let label = clean_chart_label(&c["label"]);
            if label.is_empty() {
                continue;
            }
            let Some(number) = parse_chart_number(&c["value"]) else { continue };
            let key = label.to_lowercase();
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            rows.push((label, number));
            if rows.len() >= 12 {
                return rows;
            }
        }
    }
    if rows.len() >= 2 { rows } else { Vec::new() }
}

fn split_table_cells(text: &str) -> Vec<String> {
    let raw: Vec<&str> = CELL_SPLIT.split(text).collect();
    let n = raw.len();
    let mut cells = Vec::new();
    for (i, cell) in raw.into_iter().enumerate() {
        let mut c = cell;
        if i > 0 {
            c = c.trim_start_matches(py_isspace);
        }
        if i + 1 < n {
            c = c.trim_end_matches(py_isspace);
        }
        let c = py::strip_chars(c, STRIP);
        if !c.is_empty() {
            cells.push(c.to_owned());
        }
    }
    cells
}

fn parse_table_rows(text: &str) -> Vec<Vec<String>> {
    ROW_SPLIT.split(text).map(split_table_cells).filter(|c| !c.is_empty()).collect()
}

fn extract_table_headers(text: &str) -> Vec<String> {
    for re in HEADER_PATTERNS.iter() {
        let Some(c) = re.captures(text) else { continue };
        let headers = split_table_cells(&c["headers"]);
        if !headers.is_empty() {
            return headers;
        }
    }
    Vec::new()
}

fn align(rows: Vec<Vec<String>>, n: usize) -> Vec<Vec<String>> {
    rows.into_iter().filter(|r| r.len() == n).collect()
}

/// `_extract_table_from_user_message`: `(columns, rows)`.
#[must_use]
pub fn table_from_message(user_message: &str) -> Option<(Vec<String>, Vec<Vec<String>>)> {
    let text = strip_ui_context_prefix(user_message);
    if text.is_empty() {
        return None;
    }
    if let Some(m) = DATA_MARKER.find(&text)
        && m.end() < text.len()
    {
        let headers = extract_table_headers(&text[..m.start()]);
        let data = &text[m.end()..];
        let trimmed = data.trim_start_matches(py_isspace);
        let data = if trimmed.is_empty() { data.char_indices().last().map_or("", |(i, _)| &data[i..]) } else { trimmed };
        let rows = parse_table_rows(data);
        if !headers.is_empty() && !rows.is_empty() {
            let n = headers.len();
            let rows = align(rows, n);
            if !rows.is_empty() {
                return Some((headers, rows));
            }
        }
    }
    let csv = parse_table_rows(&text);
    if csv.len() >= 2 {
        let headers = csv[0].clone();
        let rows = align(csv[1..].to_vec(), headers.len());
        if !headers.is_empty() && !rows.is_empty() {
            return Some((headers, rows));
        }
    }
    None
}

/// `_infer_chart_title_from_user_message`.
#[must_use]
pub fn chart_title(user_message: &str) -> String {
    let text = strip_ui_context_prefix(user_message);
    if let Some(c) = QUOTED_TITLE.captures(&text) {
        return py_strip(&c[1]).to_owned();
    }
    if let Some(c) = COUNT_TITLE.captures(&text) {
        let title = py_strip(&c["title"]);
        if !title.is_empty() {
            return capitalize_first(title);
        }
    }
    let lowered = text.to_lowercase();
    for (k, t) in [("goal", "Goals"), ("revenue", "Revenue"), ("sales", "Sales"), ("profit", "Profit"), ("age", "Age")] {
        if lowered.contains(k) {
            return t.into();
        }
    }
    "Chart".into()
}

/// `_inject_missing_chart_data`.
pub fn inject_chart(node: &mut Value, rows: &[(String, Value)], title: &str) -> bool {
    let mut changed = false;
    match node {
        Value::Object(m) => {
            if m.get("type").and_then(Value::as_str) == Some("chart") && !chart_has_explicit_data(m) {
                m.entry("chart_type").or_insert(json!("bar"));
                m.entry("title").or_insert(json!(title));
                m.insert("categories".into(), json!(rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>()));
                let name = if title.is_empty() { "Series 1" } else { title };
                m.insert("series".into(), json!([{"name": name, "values": rows.iter().map(|r| r.1.clone()).collect::<Vec<_>>()}]));
                m.insert("data".into(), Value::Array(rows.iter().map(|(l, v)| json!({"label": l, "value": v})).collect()));
                changed = true;
            }
            for v in m.values_mut() {
                changed = inject_chart(v, rows, title) || changed;
            }
        }
        Value::Array(a) => {
            for v in a {
                changed = inject_chart(v, rows, title) || changed;
            }
        }
        _ => {}
    }
    changed
}

/// `_inject_missing_table_data`.
pub fn inject_table(node: &mut Value, columns: &[String], rows: &[Vec<String>]) -> bool {
    let mut changed = false;
    match node {
        Value::Object(m) => {
            if m.get("type").and_then(Value::as_str) == Some("table") && !table_has_explicit_data(m) {
                m.insert("columns".into(), json!(columns));
                m.insert("rows".into(), json!(rows));
                m.entry("min_columns").or_insert(json!(1));
                m.entry("max_columns").or_insert(json!(columns.len().max(1)));
                m.entry("min_rows").or_insert(json!(1));
                m.entry("max_rows").or_insert(json!(rows.len().max(1)));
                changed = true;
            }
            for v in m.values_mut() {
                changed = inject_table(v, columns, rows) || changed;
            }
        }
        Value::Array(a) => {
            for v in a {
                changed = inject_table(v, columns, rows) || changed;
            }
        }
        _ => {}
    }
    changed
}

/// One `generateAssets` result remembered for the turn.
#[derive(Debug, Clone)]
pub struct GeneratedAsset {
    pub kind: String,
    pub prompt: String,
    pub url: String,
}

/// `_latest_generated_asset_for_image`.
fn latest_asset(assets: &[GeneratedAsset], is_icon: bool) -> Option<&GeneratedAsset> {
    let preferred = if is_icon { "icon" } else { "image" };
    assets.iter().rev().find(|a| a.kind == preferred && !a.url.is_empty()).or_else(|| assets.iter().rev().find(|a| !a.url.is_empty()))
}

/// `_inject_missing_image_data`.
pub fn inject_image(node: &mut Value, assets: &[GeneratedAsset], app_data: &Path) -> bool {
    let mut changed = false;
    match node {
        Value::Object(m) => {
            if m.get("type").and_then(Value::as_str) == Some("image")
                && !image_has_explicit_data(m, app_data)
                && let Some(asset) = latest_asset(assets, m.get("is_icon") == Some(&json!(true)))
            {
                m.insert("data".into(), json!(asset.url));
                m.entry("is_icon").or_insert(json!(asset.kind == "icon"));
                let prompt = py_strip(&asset.prompt);
                if !prompt.is_empty() {
                    m.entry("prompt").or_insert(json!(prompt));
                }
                changed = true;
            }
            for v in m.values_mut() {
                changed = inject_image(v, assets, app_data) || changed;
            }
        }
        Value::Array(a) => {
            for v in a {
                changed = inject_image(v, assets, app_data) || changed;
            }
        }
        _ => {}
    }
    changed
}

/// `_remember_generated_assets`.
pub fn remember_assets(result: &Value, into: &mut Vec<GeneratedAsset>) {
    let Some(Value::Array(assets)) = result.get("assets") else { return };
    for a in assets.iter().filter_map(Value::as_object) {
        let Some(Value::String(url)) = a.get("url") else { continue };
        if py_strip(url).is_empty() {
            continue;
        }
        let text = |k: &str, d: &str| a.get(k).filter(|v| py_truthy(v)).map_or_else(|| d.to_owned(), py_str);
        into.push(GeneratedAsset { kind: text("kind", "image"), prompt: text("prompt", ""), url: py_strip(url).to_owned() });
    }
}

/// Parsed object of a JSON-string field (`_parse_json_object_field`).
#[must_use]
pub fn parse_object_field(v: Option<&Value>, loads: impl Fn(&str) -> Result<Value, String>) -> Option<Map<String, Value>> {
    match v? {
        Value::Object(m) => Some(m.clone()),
        Value::String(s) if !py_strip(s).is_empty() => match loads(s) {
            Ok(Value::Object(m)) => Some(m),
            _ => None,
        },
        _ => None,
    }
}
