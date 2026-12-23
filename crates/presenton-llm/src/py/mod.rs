//! Python semantics for ported code: the string methods, truthiness,
//! equality, `repr`/`str` and `int()` upstream applies to text and to values
//! `json.loads` produced.
//!
//! The one home for these helpers; `json.dumps` and float `repr` are in
//! [`crate::pyjson`]. JavaScript's rules differ (`[]` is truthy, U+FEFF is
//! white space, U+0085 is not) and live with the JavaScript ports. Checked
//! against CPython 3.11 by `tests/py.rs` (fixtures from `tools/py/gen.py`).

mod tables;

use std::fmt::Write as _;

use serde_json::{Number, Value};

use crate::pyjson::float_repr;

// ------------------------------------------------------------ strings

/// `str.isspace()` for one character; also what `re`'s `\s` matches in a
/// `str` pattern. Wider than `char::is_whitespace` by U+001C..U+001F.
#[must_use]
pub fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `s.strip()`.
#[must_use]
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(py_isspace)
}

/// `s.split()`.
pub fn py_split(s: &str) -> impl Iterator<Item = &str> {
    s.split(py_isspace).filter(|p| !p.is_empty())
}

/// `" ".join(s.split())`.
#[must_use]
pub fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in py_split(s) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// `s.splitlines()`.
#[must_use]
pub fn py_splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some((i, c)) = rest.char_indices().find(|(_, c)| {
        matches!(c, '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{1c}'..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}')
    }) {
        out.push(&rest[..i]);
        rest = &rest[i + c.len_utf8()..];
        if c == '\r' {
            rest = rest.strip_prefix('\n').unwrap_or(rest);
        }
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

/// `s.casefold()`.
#[must_use]
pub fn py_casefold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
        } else if let Ok(i) = tables::CASEFOLD.binary_search_by_key(&c, |e| e.0) {
            out.push_str(tables::CASEFOLD[i].1);
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// `s.capitalize()` (upper case instead of title case for the few digraphs
/// that have both).
#[must_use]
pub fn py_capitalize(s: &str) -> String {
    let mut chars = s.chars();
    let Some(first) = chars.next() else { return String::new() };
    let mut out: String = first.to_uppercase().collect();
    out.push_str(&chars.as_str().to_lowercase());
    out
}

/// `len(s)`: code points.
#[must_use]
pub fn py_len(s: &str) -> usize {
    s.chars().count()
}

/// `s[:n]`: the first `n` code points.
#[must_use]
pub fn py_prefix(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or(s, |(i, _)| &s[..i])
}

/// `unicodedata.decimal(c)`: the digits `int()` and `re`'s `\d` accept.
#[must_use]
pub fn py_decimal(c: char) -> Option<u32> {
    if c.is_ascii() {
        return c.to_digit(10);
    }
    let cp = u32::from(c);
    let i = tables::DECIMAL_ZEROS.partition_point(|&z| z <= cp);
    let digit = cp - tables::DECIMAL_ZEROS.get(i.checked_sub(1)?)?;
    (digit < 10).then_some(digit)
}

/// `int(s)` (base 10, saturating); `None` where Python raises `ValueError`.
#[must_use]
pub fn py_int_from_str(s: &str) -> Option<i128> {
    // CPython turns non-ASCII white space into spaces, then drops C white space: not U+001C..1F.
    let s = s.trim_matches(|c: char| if c.is_ascii() { matches!(c, ' ' | '\t'..='\r') } else { py_isspace(c) });
    let (negative, digits) = match s.as_bytes().first()? {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let mut n: i128 = 0;
    for c in digits.chars().filter(|&c| c != '_') {
        n = n.saturating_mul(10).saturating_add(i128::from(py_decimal(c)?));
    }
    Some(if negative { -n } else { n })
}

// ------------------------------------------------------------ JSON values

/// `bool(v)`.
#[must_use]
pub fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `bool(d.get(key))`: a missing key is falsy.
#[must_use]
pub fn py_truthy_opt(v: Option<&Value>) -> bool {
    v.is_some_and(py_truthy)
}

/// `type(v).__name__`.
#[must_use]
pub fn py_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// `a == b`: `1 == 1.0 == True`, dict order ignored.
#[must_use]
pub fn py_eq(a: &Value, b: &Value) -> bool {
    fn number(v: &Value) -> Option<Number> {
        match v {
            Value::Bool(b) => Some(Number::from(u8::from(*b))),
            Value::Number(n) => Some(n.clone()),
            _ => None,
        }
    }
    /// Python compares an int with a float exactly, not after rounding.
    #[allow(clippy::cast_possible_truncation, clippy::float_cmp)]
    fn number_eq(x: &Number, y: &Number) -> bool {
        match (x.as_i128(), y.as_i128(), x.as_f64(), y.as_f64()) {
            (Some(i), Some(j), ..) => i == j,
            (Some(i), None, _, Some(f)) | (None, Some(i), Some(f), _) => f.fract() == 0.0 && f as i128 == i,
            (None, None, x, y) => x == y,
            _ => false,
        }
    }
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => match (number(a), number(b)) {
            (Some(x), Some(y)) => number_eq(&x, &y),
            _ => a == b,
        },
    }
}

/// `str(v)`: a string as it is, anything else as its `repr`.
#[must_use]
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// `str(v or "")`.
#[must_use]
pub fn py_str_or_empty(v: Option<&Value>) -> String {
    v.filter(|v| py_truthy(v)).map(py_str).unwrap_or_default()
}

/// `repr(v)`.
#[must_use]
pub fn py_repr(v: &Value) -> String {
    let mut out = String::new();
    write_repr(&mut out, v);
    out
}

/// `repr(s)`.
#[must_use]
pub fn py_repr_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    write_repr_str(&mut out, s);
    out
}

/// `repr(items)` of a list of strings.
#[must_use]
pub fn py_repr_list<S: AsRef<str>>(items: &[S]) -> String {
    let mut out = String::from("[");
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write_repr_str(&mut out, s.as_ref());
    }
    out.push(']');
    out
}

fn write_repr(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("None"),
        Value::Bool(b) => out.push_str(if *b { "True" } else { "False" }),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => out.push_str(&float_repr(f)),
            _ => {
                let _ = write!(out, "{n}");
            }
        },
        Value::String(s) => write_repr_str(out, s),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_repr(out, item);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_repr_str(out, k);
                out.push_str(": ");
                write_repr(out, v);
            }
            out.push('}');
        }
    }
}

fn write_repr_str(out: &mut String, s: &str) {
    let quote = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    out.push(quote);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if py_isprintable(c) => out.push(c),
            c => {
                let n = u32::from(c);
                let _ = match n {
                    0..0x100 => write!(out, "\\x{n:02x}"),
                    0x100..0x1_0000 => write!(out, "\\u{n:04x}"),
                    _ => write!(out, "\\U{n:08x}"),
                };
            }
        }
    }
    out.push(quote);
}

/// `str.isprintable()` for one character.
#[must_use]
pub fn py_isprintable(c: char) -> bool {
    if (' '..='~').contains(&c) {
        return true;
    }
    let cp = u32::from(c);
    let i = tables::NOT_PRINTABLE.partition_point(|r| r.0 <= cp);
    cp > 0x7e && i.checked_sub(1).is_none_or(|i| tables::NOT_PRINTABLE[i].1 < cp)
}

/// `round(x, ndigits)` for `ndigits >= 0`.
#[must_use]
pub fn py_round(x: f64, ndigits: usize) -> f64 {
    format!("{x:.ndigits$}").parse().unwrap_or(x)
}
