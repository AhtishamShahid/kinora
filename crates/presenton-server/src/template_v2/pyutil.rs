//! Small Python-semantics helpers shared by the Template V2 port.

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::many_single_char_names)]

use std::fmt::Write as _;

use serde_json::Value;

pub use crate::llm::utils::{py_round, py_str};

/// Python `==` on JSON values: `1 == 1.0`, dict equality ignores order.
#[must_use]
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64()) {
            (Some(i), Some(j)) => i == j,
            _ => x.as_f64() == y.as_f64(),
        },
        // Python: True == 1, False == 0.
        (Value::Bool(x), Value::Number(y)) | (Value::Number(y), Value::Bool(x)) => y.as_f64() == Some(f64::from(u8::from(*x))),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| py_eq(a, b)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w))),
        _ => a == b,
    }
}

/// Python `len(str)` (code points).
#[must_use]
pub fn py_len(s: &str) -> i64 {
    i64::try_from(s.chars().count()).unwrap_or(i64::MAX)
}

/// Python `str.isspace()` for one character.
#[must_use]
pub fn py_is_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

/// Python `str.strip()`.
#[must_use]
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(py_is_space)
}

/// `not s.strip()`.
#[must_use]
pub fn py_strip_is_empty(s: &str) -> bool {
    py_strip(s).is_empty()
}

/// Python truthiness of a JSON value.
#[must_use]
pub fn py_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python `str.capitalize()`.
#[must_use]
pub fn py_capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect(),
    }
}

/// Python float for a JSON number (`float(v)`).
#[must_use]
pub fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// `json.dumps(value, indent=indent, ensure_ascii=ascii)`.
#[must_use]
pub fn dumps_indent(value: &Value, indent: usize, ascii: bool) -> String {
    let mut out = String::new();
    write_value(&mut out, value, ascii, Some(indent), 0, (", ", ": "));
    out
}

/// `json.dumps(value, ensure_ascii=ascii, separators=(item, key))`.
#[must_use]
pub fn dumps_sep(value: &Value, ascii: bool, item: &str, key: &str) -> String {
    let mut out = String::new();
    write_value(&mut out, value, ascii, None, 0, (item, key));
    out
}

/// `json.dumps(value)` (default separators, ASCII).
#[must_use]
pub fn dumps(value: &Value) -> String {
    dumps_sep(value, true, ", ", ": ")
}

/// `json.dumps(value, ensure_ascii=False)`.
#[must_use]
pub fn dumps_unicode(value: &Value) -> String {
    dumps_sep(value, false, ", ", ": ")
}

fn write_value(out: &mut String, value: &Value, ascii: bool, indent: Option<usize>, level: usize, seps: (&str, &str)) {
    let newline = |out: &mut String, level: usize| {
        if let Some(n) = indent {
            out.push('\n');
            out.push_str(&" ".repeat(n * level));
        }
    };
    // With an indent Python uses "," as the item separator (plus newline).
    let item_sep = if indent.is_some() { "," } else { seps.0 };
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                let _ = write!(out, "{i}");
            } else if let Some(u) = n.as_u64() {
                let _ = write!(out, "{u}");
            } else if let Some(f) = n.as_f64() {
                out.push_str(&presenton_llm::pyjson::float_repr(f));
            }
        }
        Value::String(s) => write_str(out, s, ascii),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(item_sep);
                }
                newline(out, level + 1);
                write_value(out, item, ascii, indent, level + 1, seps);
            }
            newline(out, level);
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(item_sep);
                }
                newline(out, level + 1);
                write_str(out, k, ascii);
                out.push_str(seps.1);
                write_value(out, v, ascii, indent, level + 1, seps);
            }
            newline(out, level);
            out.push('}');
        }
    }
}

fn write_str(out: &mut String, s: &str, ascii: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if ascii && (c as u32) > 0x7e => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dumps_like_python() {
        let v = json!({"a": [1, 2.5, "\u{2022}"], "b": {}, "c": []});
        assert_eq!(dumps_indent(&v, 2, true), "{\n  \"a\": [\n    1,\n    2.5,\n    \"\\u2022\"\n  ],\n  \"b\": {},\n  \"c\": []\n}");
        assert_eq!(dumps_sep(&v, true, ",", ":"), "{\"a\":[1,2.5,\"\\u2022\"],\"b\":{},\"c\":[]}");
        assert_eq!(dumps_unicode(&v), "{\"a\": [1, 2.5, \"\u{2022}\"], \"b\": {}, \"c\": []}");
    }

    #[test]
    fn equality() {
        assert!(py_eq(&json!({"a": 1, "b": 2}), &json!({"b": 2.0, "a": 1})));
        assert!(!py_eq(&json!([1]), &json!([2])));
    }
}
