//! Value readers and CSS/HTML helpers of `template-v2-json-to-html.ts`.

use std::sync::LazyLock;

use serde_json::{Map, Value};

use super::js;

pub type Rec = Map<String, Value>;

static EMPTY_MAP: LazyLock<Rec> = LazyLock::new(Map::new);

/// `a ?? b`.
#[must_use]
pub fn nn<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    match a {
        None | Some(Value::Null) => b,
        some => some,
    }
}

/// `readRecord`.
#[must_use]
pub fn rec(v: Option<&Value>) -> &Rec {
    match v {
        Some(Value::Object(m)) => m,
        _ => &EMPTY_MAP,
    }
}

/// An empty record.
#[must_use]
pub fn empty() -> &'static Rec {
    &EMPTY_MAP
}

/// `readRecordOrNull`: a non-empty object.
#[must_use]
pub fn rec_nn(v: Option<&Value>) -> Option<&Rec> {
    match v {
        Some(Value::Object(m)) if !m.is_empty() => Some(m),
        _ => None,
    }
}

/// `asRecord` (any object, empty included).
#[must_use]
pub fn as_rec(v: Option<&Value>) -> Option<&Rec> {
    match v {
        Some(Value::Object(m)) => Some(m),
        _ => None,
    }
}

/// `readArray`.
#[must_use]
pub fn arr(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a,
        _ => &[],
    }
}

/// `readString` (trimmed, non-empty).
#[must_use]
pub fn rstr(v: Option<&Value>) -> Option<&str> {
    match v {
        Some(Value::String(s)) => {
            let t = js::trim(s);
            (!t.is_empty()).then_some(t)
        }
        _ => None,
    }
}

/// `typeof v === "string" ? v : null` (untrimmed, empty allowed).
#[must_use]
pub fn raw_str(v: Option<&Value>) -> Option<&str> {
    match v {
        Some(Value::String(s)) => Some(s),
        _ => None,
    }
}

/// `readStringValue`.
#[must_use]
pub fn rstr_value(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        None | Some(Value::Null) => String::new(),
        other => js::to_js_string(other),
    }
}

/// `readNumber` (numbers and numeric strings).
#[must_use]
pub fn rnum(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(s)) if !js::trim(s).is_empty() => {
            let parsed = js::str_to_number(s);
            parsed.is_finite().then_some(parsed)
        }
        _ => None,
    }
}

/// `typeof v === "number" && Number.isFinite(v)`.
#[must_use]
pub fn strict_num(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        _ => None,
    }
}

/// `typeof v === "boolean" ? v : null`.
#[must_use]
pub fn strict_bool(v: Option<&Value>) -> Option<bool> {
    match v {
        Some(Value::Bool(b)) => Some(*b),
        _ => None,
    }
}

/// `readBoolean`: `true`, `"true"` or `"1"`.
#[must_use]
pub fn rbool(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "true" || s == "1",
        _ => false,
    }
}

/// `Object.prototype.hasOwnProperty.call(record, key)`.
#[must_use]
pub fn has_own(r: &Rec, key: &str) -> bool {
    r.contains_key(key)
}

/// `cssNumber`.
#[must_use]
pub fn css_number(v: f64) -> String {
    if v.is_finite() {
        js::num_to_string(v)
    } else {
        "0".to_owned()
    }
}

/// `escapeHtml` / `escapeAttribute`.
#[must_use]
pub fn escape_html(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// `escapeStyleText`.
#[must_use]
pub fn escape_style_text(v: &str) -> String {
    v.replace("</style", "<\\/style")
}

/// `/^[#(),.%\s\w-]+$/` (JS `\s`, ASCII `\w`).
fn css_color_safe(v: &str) -> bool {
    !v.is_empty()
        && v.chars().all(|c| {
            matches!(c, '#' | '(' | ')' | ',' | '.' | '%' | '-' | '_')
                || c.is_ascii_alphanumeric()
                || js::is_js_space(c)
        })
}

/// `escapeCssColor`.
#[must_use]
pub fn escape_css_color(v: &str) -> String {
    if css_color_safe(v) {
        v.to_owned()
    } else {
        "transparent".to_owned()
    }
}

/// `escapeCssFont`.
#[must_use]
pub fn escape_css_font(v: &str) -> String {
    let name = v.replace('\\', "\\\\").replace('\'', "\\'").replace(['\n', '\r', '\u{c}'], " ");
    // It is put in a style attribute.
    format!("'{}'", name.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;"))
}

/// `escapeCssUrl`.
#[must_use]
pub fn escape_css_url(v: &str) -> String {
    v.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\'', "\\'")
        .replace(['\n', '\r'], "")
}

/// `cssUrl`.
#[must_use]
pub fn css_url(v: &str) -> String {
    format!("url('{}')", escape_css_url(v))
}

fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `normalizeCssColor`.
#[must_use]
pub fn normalize_css_color(color: &str) -> String {
    let n = js::trim(color);
    let body = n.strip_prefix('#').unwrap_or(n);
    if is_hex(body, 6) {
        format!("#{body}")
    } else {
        n.to_owned()
    }
}

/// `colorWithOpacity`.
#[must_use]
pub fn color_with_opacity(color: &str, opacity: Option<f64>) -> String {
    let normalized = normalize_css_color(color);
    let Some(opacity) = opacity else {
        return normalized;
    };
    if opacity >= 1.0 || normalized == "transparent" {
        return normalized;
    }
    let hex = normalized.replacen('#', "", 1);
    if !is_hex(&hex, 6) {
        return normalized;
    }
    let value = u32::from_str_radix(&hex, 16).unwrap_or(0);
    format!(
        "rgba({},{},{},{})",
        (value >> 16) & 255,
        (value >> 8) & 255,
        value & 255,
        js::num_to_string(js::max(0.0, opacity))
    )
}

/// `horizontalAlign`.
#[must_use]
pub fn horizontal_align(v: Option<&str>) -> &'static str {
    match v {
        Some("center") => "center",
        Some("right") => "flex-end",
        _ => "flex-start",
    }
}

/// `verticalAlign`.
#[must_use]
pub fn vertical_align(v: Option<&str>) -> &'static str {
    match v {
        Some("middle" | "center") => "center",
        Some("bottom") => "flex-end",
        _ => "flex-start",
    }
}

/// `textAlign`.
#[must_use]
pub fn text_align(v: Option<&str>) -> &'static str {
    match v {
        Some("center") => "center",
        Some("right") => "right",
        Some("justify") => "justify",
        _ => "left",
    }
}

/// `cssAlignment`.
#[must_use]
pub fn css_alignment<'a>(v: Option<&'a str>, fallback: &'a str) -> &'a str {
    match v {
        Some(s @ ("flex-start" | "flex-end" | "center" | "stretch")) => s,
        _ => fallback,
    }
}

/// `clamp(value, min, max)` = `Math.min(Math.max(value, min), max)`.
#[must_use]
pub fn clamp(value: f64, min: f64, max: f64) -> f64 {
    js::min(js::max(value, min), max)
}

/// Clone a record and set keys (JS `{...record, k: v}`).
#[must_use]
pub fn with(r: &Rec, entries: impl IntoIterator<Item = (&'static str, Value)>) -> Rec {
    let mut out = r.clone();
    for (k, v) in entries {
        out.insert(k.to_owned(), v);
    }
    out
}

/// `{...a, ...b}`.
#[must_use]
pub fn merge(a: &Rec, b: &Rec) -> Rec {
    let mut out = a.clone();
    for (k, v) in b {
        out.insert(k.clone(), v.clone());
    }
    out
}
