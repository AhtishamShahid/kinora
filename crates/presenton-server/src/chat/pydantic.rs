//! Validation of chat tool arguments as the upstream pydantic input models
//! (`services/chat/schemas.py`, all `strict=True`, `extra="forbid"`) do it.
//!
//! The models are described by `data/input_models.json`, exported from the
//! Python classes by `tools/chat/dump_input_models.py`; their custom
//! `model_validator`/`field_validator` hooks are ported below. A failure
//! renders as `str(ValidationError)`, because the chat tools send that text
//! back to the model.

use std::fmt::Write as _;
use std::sync::OnceLock;

use serde_json::{Map, Value};

use crate::chat::py;

/// The pydantic docs version in error links.
const PYDANTIC_DOCS: &str = "https://errors.pydantic.dev/2.13/v/";

fn specs() -> &'static Map<String, Value> {
    static SPECS: OnceLock<Map<String, Value>> = OnceLock::new();
    SPECS.get_or_init(|| match serde_json::from_str(include_str!("data/input_models.json")) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    })
}

struct LineError {
    loc: Vec<String>,
    msg: String,
    kind: &'static str,
    input: Value,
}

/// A `ValidationError`.
#[derive(Debug, Clone)]
pub struct ValidationError(pub String);

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// `Model(**args).model_dump()` (field names as keys), or the error text.
pub fn validate(model: &str, input: &Value) -> Result<Map<String, Value>, ValidationError> {
    let mut errors = Vec::new();
    let out = validate_model(model, input, &[], &mut errors);
    match out {
        Some(m) if errors.is_empty() => Ok(m),
        _ => Err(ValidationError(render(model, &errors))),
    }
}

fn render(model: &str, errors: &[LineError]) -> String {
    let n = errors.len();
    let mut out = format!("{n} validation error{} for {model}", if n == 1 { "" } else { "s" });
    for e in errors {
        if !e.loc.is_empty() {
            out.push('\n');
            out.push_str(&e.loc.join("."));
        }
        let _ = write!(
            out,
            "\n  {} [type={}, input_value={}, input_type={}]\n    For further information visit {PYDANTIC_DOCS}{}",
            e.msg,
            e.kind,
            py::input_repr(&e.input),
            py::type_name(&e.input),
            e.kind
        );
    }
    out
}

fn push(errors: &mut Vec<LineError>, loc: &[String], msg: impl Into<String>, kind: &'static str, input: &Value) {
    errors.push(LineError { loc: loc.to_vec(), msg: msg.into(), kind, input: input.clone() });
}

fn at(loc: &[String], part: impl Into<String>) -> Vec<String> {
    let mut l = loc.to_vec();
    l.push(part.into());
    l
}

fn validate_model(name: &str, input: &Value, loc: &[String], errors: &mut Vec<LineError>) -> Option<Map<String, Value>> {
    let Some(spec) = specs().get(name) else {
        push(errors, loc, format!("Unknown model {name}"), "model_type", input);
        return None;
    };
    let Value::Object(obj) = input else {
        push(errors, loc, format!("Input should be a valid dictionary or instance of {name}"), "model_type", input);
        return None;
    };
    let mut obj = obj.clone();
    before_hook(name, &mut obj);
    let fields = spec.get("fields").and_then(Value::as_array).cloned().unwrap_or_default();
    let by_name = spec.get("populate_by_name").and_then(Value::as_bool).unwrap_or(false);
    if spec.get("openai_fill").and_then(Value::as_bool).unwrap_or(false) {
        for f in &fields {
            let fname = f["name"].as_str().unwrap_or_default();
            let alias = f["alias"].as_str();
            if obj.contains_key(fname) || alias.is_some_and(|a| obj.contains_key(a)) {
                continue;
            }
            obj.insert(alias.unwrap_or(fname).to_owned(), Value::Null);
        }
    }
    let whole = Value::Object(obj.clone());
    let before = errors.len();
    let mut used: Vec<String> = Vec::new();
    let mut out = Map::new();
    for f in &fields {
        let fname = f["name"].as_str().unwrap_or_default();
        let alias = f["alias"].as_str();
        let key = match alias {
            Some(a) if obj.contains_key(a) => Some(a),
            _ if (alias.is_none() || by_name) && obj.contains_key(fname) => Some(fname),
            _ => None,
        };
        let Some(key) = key else {
            if f["required"].as_bool().unwrap_or(true) {
                push(errors, &at(loc, alias.unwrap_or(fname)), "Field required", "missing", &whole);
            } else {
                out.insert(fname.to_owned(), f.get("default").cloned().unwrap_or(Value::Null));
            }
            continue;
        };
        used.push(key.to_owned());
        let value = &obj[key];
        let floc = at(loc, key);
        let start = errors.len();
        if let Some(v) = validate_type(&f["type"], &f["constraints"], value, &floc, errors)
            && errors.len() == start
        {
            match field_hook(name, fname, &v) {
                Ok(()) => {
                    out.insert(fname.to_owned(), v);
                }
                Err(msg) => push(errors, &floc, format!("Value error, {msg}"), "value_error", value),
            }
        }
    }
    if spec.get("extra").and_then(Value::as_str) == Some("forbid") {
        for (k, v) in &obj {
            if !used.iter().any(|u| u == k) {
                push(errors, &at(loc, k.clone()), "Extra inputs are not permitted", "extra_forbidden", v);
            }
        }
    }
    if errors.len() != before {
        return None;
    }
    if let Err(msg) = after_hook(name, &out) {
        push(errors, loc, format!("Value error, {msg}"), "value_error", input);
        return None;
    }
    Some(out)
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn num_text(v: &Value) -> String {
    crate::llm::utils::py_repr(v)
}

fn plural(n: u64, word: &str) -> String {
    if n == 1 { format!("{n} {word}") } else { format!("{n} {word}s") }
}

/// `(constraint key, message words, error type, holds)`.
type BoundCheck = (&'static str, &'static str, &'static str, fn(f64, f64) -> bool);

fn check_bounds(c: &Value, x: f64, value: &Value, loc: &[String], errors: &mut Vec<LineError>) -> bool {
    let checks: [BoundCheck; 4] = [
        ("gt", "greater than", "greater_than", |x, b| x > b),
        ("ge", "greater than or equal to", "greater_than_equal", |x, b| x >= b),
        ("lt", "less than", "less_than", |x, b| x < b),
        ("le", "less than or equal to", "less_than_equal", |x, b| x <= b),
    ];
    for (key, words, kind, ok) in checks {
        if let Some(b) = c.get(key)
            && let Some(bf) = num(b)
            && !ok(x, bf)
        {
            push(errors, loc, format!("Input should be {words} {}", num_text(b)), kind, value);
            return false;
        }
    }
    true
}

fn len_bound(c: &Value, key: &str) -> Option<u64> {
    c.get(key).and_then(Value::as_u64)
}

#[allow(clippy::too_many_lines)]
fn validate_type(t: &Value, c: &Value, value: &Value, loc: &[String], errors: &mut Vec<LineError>) -> Option<Value> {
    let empty = Value::Object(Map::new());
    let c = if c.is_object() { c } else { &empty };
    match t["k"].as_str().unwrap_or("any") {
        "none" => {
            if value.is_null() {
                Some(Value::Null)
            } else {
                push(errors, loc, "Input should be None", "none_required", value);
                None
            }
        }
        "str" => {
            let Value::String(s) = value else {
                push(errors, loc, "Input should be a valid string", "string_type", value);
                return None;
            };
            let n = py::len(s) as u64;
            if let Some(min) = len_bound(c, "min_length").filter(|m| n < *m) {
                push(errors, loc, format!("String should have at least {}", plural(min, "character")), "string_too_short", value);
                return None;
            }
            if let Some(max) = len_bound(c, "max_length").filter(|m| n > *m) {
                push(errors, loc, format!("String should have at most {}", plural(max, "character")), "string_too_long", value);
                return None;
            }
            Some(value.clone())
        }
        "int" => {
            let Value::Number(n) = value else {
                push(errors, loc, "Input should be a valid integer", "int_type", value);
                return None;
            };
            if n.is_f64() {
                push(errors, loc, "Input should be a valid integer", "int_type", value);
                return None;
            }
            let x = n.as_f64().unwrap_or_default();
            check_bounds(c, x, value, loc, errors).then(|| value.clone())
        }
        "float" => {
            let Value::Number(n) = value else {
                push(errors, loc, "Input should be a valid number", "float_type", value);
                return None;
            };
            let x = n.as_f64().unwrap_or_default();
            if !check_bounds(c, x, value, loc, errors) {
                return None;
            }
            Some(serde_json::Number::from_f64(x).map_or(Value::Null, Value::Number))
        }
        "bool" => {
            if value.is_boolean() {
                Some(value.clone())
            } else {
                push(errors, loc, "Input should be a valid boolean", "bool_type", value);
                None
            }
        }
        "dict" => {
            if value.is_object() {
                Some(value.clone())
            } else {
                push(errors, loc, "Input should be a valid dictionary", "dict_type", value);
                None
            }
        }
        "literal" => {
            let values = t["values"].as_array().cloned().unwrap_or_default();
            if values.iter().any(|v| v == value && std::mem::discriminant(v) == std::mem::discriminant(value)) {
                return Some(value.clone());
            }
            let quoted: Vec<String> = values.iter().map(crate::llm::utils::py_repr).collect();
            let expected = match quoted.split_last() {
                None => String::new(),
                Some((last, [])) => last.clone(),
                Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
            };
            push(errors, loc, format!("Input should be {expected}"), "literal_error", value);
            None
        }
        "list" => {
            let Value::Array(items) = value else {
                push(errors, loc, "Input should be a valid list", "list_type", value);
                return None;
            };
            let start = errors.len();
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                if let Some(v) = validate_type(&t["item"], &Value::Null, item, &at(loc, i.to_string()), errors) {
                    out.push(v);
                }
            }
            if errors.len() != start {
                return None;
            }
            let n = items.len() as u64;
            if let Some(min) = len_bound(c, "min_length").filter(|m| n < *m) {
                push(errors, loc, format!("List should have at least {} after validation, not {n}", plural(min, "item")), "too_short", value);
                return None;
            }
            if let Some(max) = len_bound(c, "max_length").filter(|m| n > *m) {
                push(errors, loc, format!("List should have at most {} after validation, not {n}", plural(max, "item")), "too_long", value);
                return None;
            }
            Some(Value::Array(out))
        }
        "model" => {
            let name = t["name"].as_str().unwrap_or_default();
            validate_model(name, value, loc, errors).map(Value::Object)
        }
        "union" => {
            let choices = t["choices"].as_array().cloned().unwrap_or_default();
            let nullable = choices.iter().any(|ch| ch["k"] == "none");
            let rest: Vec<&Value> = choices.iter().filter(|ch| ch["k"] != "none").collect();
            if nullable && value.is_null() {
                return Some(Value::Null);
            }
            if let [only] = rest.as_slice() {
                return validate_type(only, c, value, loc, errors);
            }
            let mut branch_errors = Vec::new();
            for ch in &rest {
                let mut errs = Vec::new();
                let tag = union_tag(ch);
                if let Some(v) = validate_type(ch, c, value, &at(loc, tag), &mut errs)
                    && errs.is_empty()
                {
                    return Some(v);
                }
                branch_errors.extend(errs);
            }
            errors.extend(branch_errors);
            None
        }
        _ => Some(value.clone()),
    }
}

fn union_tag(t: &Value) -> String {
    match t["k"].as_str().unwrap_or_default() {
        "model" => t["name"].as_str().unwrap_or_default().to_owned(),
        "literal" => {
            let vals: Vec<String> = t["values"].as_array().into_iter().flatten().map(crate::llm::utils::py_repr).collect();
            format!("literal[{}]", vals.join(","))
        }
        "list" => format!("list[{}]", union_tag(&t["item"])),
        "dict" => "dict[str,any]".to_owned(),
        k => k.to_owned(),
    }
}

fn move_key(m: &mut Map<String, Value>, from: &str, to: &str, into: &mut Map<String, Value>) {
    if m.contains_key(from)
        && !into.contains_key(to)
        && let Some(v) = m.shift_remove(from)
    {
        into.insert(to.to_owned(), v);
    }
}

const CHART_KEYS: [&str; 29] = [
    "axisColor", "axis_color", "categories", "chartType", "chart_type", "colors", "dataLabels", "data_labels",
    "gridColor", "grid_color", "legend", "legendColor", "legend_color", "series", "title", "titleColor",
    "title_color", "xAxis", "xAxisGrid", "xAxisTitle", "x_axis", "x_axis_grid", "x_axis_title", "yAxis",
    "yAxisGrid", "yAxisTitle", "y_axis", "y_axis_grid", "y_axis_title",
];

/// The models' `model_validator(mode="before")` hooks (subclass hooks run
/// before the inherited None-filling one).
fn before_hook(name: &str, m: &mut Map<String, Value>) {
    match name {
        "SlideElementChartSeriesInput" => {
            if !m.contains_key("values")
                && let Some(v) = m.shift_remove("data")
            {
                m.insert("values".into(), v);
            }
        }
        "SlideElementFontInput" => {
            const PAIRS: [(&str, &str); 15] = [
                ("fontFamily", "family"),
                ("font_family", "family"),
                ("fontName", "family"),
                ("font_name", "family"),
                ("name", "family"),
                ("fontSize", "size"),
                ("font_size", "size"),
                ("fontColor", "color"),
                ("font_color", "color"),
                ("textColor", "color"),
                ("text_color", "color"),
                ("line_height", "lineHeight"),
                ("line-height", "lineHeight"),
                ("letter_spacing", "letterSpacing"),
                ("letter-spacing", "letterSpacing"),
            ];
            for (src, dst) in PAIRS {
                if m.contains_key(src)
                    && !m.contains_key(dst)
                    && let Some(v) = m.shift_remove(src)
                {
                    m.insert(dst.into(), v);
                }
            }
        }
        "UpdateSlideElementInput" => normalize_update_element(m),
        _ => {}
    }
}

#[allow(clippy::items_after_statements)]
fn normalize_update_element(m: &mut Map<String, Value>) {
    if !m.contains_key("chart") && CHART_KEYS.iter().any(|k| m.contains_key(*k)) {
        let mut chart = Map::new();
        for k in CHART_KEYS {
            if let Some(v) = m.shift_remove(k) {
                chart.insert(k.to_owned(), v);
            }
        }
        m.insert("chart".into(), Value::Object(chart));
    }
    const FONT: [(&str, &str); 18] = [
        ("fontFamily", "family"),
        ("font_family", "family"),
        ("fontName", "family"),
        ("font_name", "family"),
        ("fontSize", "size"),
        ("font_size", "size"),
        ("fontColor", "color"),
        ("font_color", "color"),
        ("textColor", "color"),
        ("text_color", "color"),
        ("bold", "bold"),
        ("italic", "italic"),
        ("underline", "underline"),
        ("lineHeight", "lineHeight"),
        ("line_height", "lineHeight"),
        ("letterSpacing", "letterSpacing"),
        ("letter_spacing", "letterSpacing"),
        ("wrap", "wrap"),
    ];
    let mut font = m.get("font").and_then(Value::as_object).cloned().unwrap_or_default();
    for (src, dst) in FONT {
        move_key(m, src, dst, &mut font);
    }
    if !font.is_empty() {
        m.insert("font".into(), Value::Object(font));
    }
    const ALIGN: [(&str, &str); 9] = [
        ("align", "horizontal"),
        ("textAlign", "horizontal"),
        ("text_align", "horizontal"),
        ("horizontalAlign", "horizontal"),
        ("horizontal_align", "horizontal"),
        ("horizontalAlignment", "horizontal"),
        ("verticalAlign", "vertical"),
        ("vertical_align", "vertical"),
        ("verticalAlignment", "vertical"),
    ];
    let mut align = m.get("alignment").and_then(Value::as_object).cloned().unwrap_or_default();
    for (src, dst) in ALIGN {
        move_key(m, src, dst, &mut align);
    }
    if !align.is_empty() {
        m.insert("alignment".into(), Value::Object(align));
    }
    let mut fill = m.get("fill").and_then(Value::as_object).cloned().unwrap_or_default();
    for src in ["fillColor", "fill_color", "backgroundColor", "background_color"] {
        move_key(m, src, "color", &mut fill);
    }
    move_key(m, "fillOpacity", "opacity", &mut fill);
    move_key(m, "fill_opacity", "opacity", &mut fill);
    if !fill.is_empty() {
        m.insert("fill".into(), Value::Object(fill));
    }
    let mut stroke = m.get("stroke").and_then(Value::as_object).cloned().unwrap_or_default();
    for src in ["strokeColor", "stroke_color", "borderColor", "border_color"] {
        move_key(m, src, "color", &mut stroke);
    }
    for src in ["strokeWidth", "stroke_width", "borderWidth", "border_width"] {
        move_key(m, src, "width", &mut stroke);
    }
    move_key(m, "strokeOpacity", "opacity", &mut stroke);
    move_key(m, "stroke_opacity", "opacity", &mut stroke);
    if !stroke.is_empty() {
        m.insert("stroke".into(), Value::Object(stroke));
    }
}

/// `field_validator` hooks (run after the field's own validation).
fn field_hook(model: &str, field: &str, v: &Value) -> Result<(), String> {
    let json_content = matches!(model, "SaveSlideInput" | "AddNewSlideLayoutInput" | "UpdateSlideInput") && field == "content";
    if json_content {
        let text = v.as_str().unwrap_or_default();
        let parsed = py::loads_lenient(text)?;
        if !parsed.is_object() {
            return Err("'content' must be a JSON object.".into());
        }
    }
    Ok(())
}

/// `model_validator(mode="after")` hooks.
fn after_hook(model: &str, m: &Map<String, Value>) -> Result<(), String> {
    let s = |k: &str| m.get(k).and_then(Value::as_str);
    let truthy = |k: &str| s(k).is_some_and(|v| !v.is_empty());
    match model {
        "GetSlideAtIndexInput" if truthy("element_path") && truthy("component_id") => {
            Err("Use either elementPath or componentId, not both.".into())
        }
        "SlideElementTableCellInput" if s("section") == Some("rows") && m.get("row_index").is_none_or(Value::is_null) => {
            Err("rowIndex is required when section is rows.".into())
        }
        "SlideElementInfographicDataInput" => {
            let (lo, hi) = (m.get("min_value").and_then(Value::as_f64), m.get("max_value").and_then(Value::as_f64));
            if let (Some(lo), Some(hi)) = (lo, hi)
                && hi <= lo
            {
                return Err("maxValue must be greater than minValue.".into());
            }
            Ok(())
        }
        "SlideElementTableInput"
            if m.get("columns").is_none_or(Value::is_null) && m.get("headers").is_none_or(Value::is_null) =>
        {
            Err("columns or headers is required.".into())
        }
        "AddInfographicInput" => {
            if s("target") == Some("existing_slide") && m.get("slide_index").is_none_or(Value::is_null) {
                return Err("slideIndex is required for target existing_slide.".into());
            }
            if s("target") == Some("new_slide") && m.get("component_id").is_some_and(|v| !v.is_null()) {
                return Err("componentId must be null for target new_slide.".into());
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_python_fixtures() {
        let cases: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/chat/validation_cases.json")).expect("fixtures");
        let mut failures = Vec::new();
        for case in cases.as_array().expect("cases") {
            let model = case["model"].as_str().expect("model");
            let got = validate(model, &case["args"]);
            let ok = case["ok"].as_bool().unwrap_or(false);
            match (ok, got) {
                (true, Ok(m)) if Value::Object(m.clone()) == case["dump"] => {}
                (false, Err(e)) if e.0 == case["error"].as_str().unwrap_or_default() => {}
                (_, got) => failures.push(format!("{model} {}: expected {} got {got:?}", case["args"], if ok { &case["dump"] } else { &case["error"] })),
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }
}
