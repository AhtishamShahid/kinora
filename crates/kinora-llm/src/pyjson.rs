//! Python `json.dumps` compatible serialisation, and pydantic's variant.
//!
//! llmai serialises some values with `json.dumps` (tool-call arguments,
//! Bedrock schemas): `", "`/`": "` separators, `ensure_ascii`, and Python's
//! float `repr`. The exact text matters because it is sent to providers or
//! handed to callers.

use std::fmt::Write as _;

use serde_json::Value;

/// How a value is written: `json.dumps`' keyword arguments.
struct Style<'a> {
    ascii: bool,
    indent: Option<usize>,
    item: &'a str,
    key: &'a str,
    float: fn(f64) -> String,
}

impl Style<'_> {
    fn write(&self, value: &Value) -> String {
        let mut out = String::new();
        write_value(&mut out, value, self, 0);
        out
    }
}

/// `json.dumps(value)` (default separators, `ensure_ascii=True`).
#[must_use]
pub fn dumps(value: &Value) -> String {
    dumps_sep(value, true, ", ", ": ")
}

/// `json.dumps(value, ensure_ascii=False)`.
#[must_use]
pub fn dumps_unicode(value: &Value) -> String {
    dumps_sep(value, false, ", ", ": ")
}

/// `json.dumps(value, separators=(",", ":"))`.
#[must_use]
pub fn dumps_compact(value: &Value) -> String {
    dumps_sep(value, true, ",", ":")
}

/// `json.dumps(value, ensure_ascii=ascii, separators=(item, key))`.
#[must_use]
pub fn dumps_sep(value: &Value, ascii: bool, item: &str, key: &str) -> String {
    Style { ascii, indent: None, item, key, float: float_repr }.write(value)
}

/// `json.dumps(value, ensure_ascii=ascii, indent=indent)`.
#[must_use]
pub fn dumps_indent(value: &Value, indent: usize, ascii: bool) -> String {
    Style { ascii, indent: Some(indent), item: ",", key: ": ", float: float_repr }.write(value)
}

/// pydantic's compact JSON (`model_dump_json`, `pydantic_core.to_json`): raw
/// non-ASCII and pydantic's own float format.
#[must_use]
pub fn pydantic_json(value: &Value) -> String {
    Style { ascii: false, indent: None, item: ",", key: ":", float: pydantic_float }.write(value)
}

fn write_value(out: &mut String, value: &Value, style: &Style<'_>, level: usize) {
    let newline = |out: &mut String, level: usize| {
        if let Some(n) = style.indent {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', n * level));
        }
    };
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => out.push_str(&(style.float)(f)),
            _ => {
                let _ = write!(out, "{n}");
            }
        },
        Value::String(s) => write_str(out, s, style.ascii),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(style.item);
                }
                newline(out, level + 1);
                write_value(out, item, style, level + 1);
            }
            if !items.is_empty() {
                newline(out, level);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(style.item);
                }
                newline(out, level + 1);
                write_str(out, k, style.ascii);
                out.push_str(style.key);
                write_value(out, v, style, level + 1);
            }
            if !map.is_empty() {
                newline(out, level);
            }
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

/// Python `repr(float)`, with `json.dumps`' spelling of non-finite values.
#[must_use]
pub fn float_repr(f: f64) -> String {
    float_text(f, -4, 2)
}

/// pydantic's float format: scientific below 1e-5 and from 1e16, with an
/// unpadded exponent.
#[must_use]
pub fn pydantic_float(f: f64) -> String {
    float_text(f, -5, 1)
}

/// The shortest round-trip digits, in fixed notation for decimal exponents
/// in `min_exp..16`, else scientific with at least `exp_width` exponent digits.
fn float_text(f: f64, min_exp: i32, exp_width: usize) -> String {
    if f.is_nan() {
        return "NaN".to_owned();
    }
    let sign = if f.is_sign_negative() { "-" } else { "" };
    if f.is_infinite() {
        return format!("{sign}Infinity");
    }
    let sci = format!("{:e}", f.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(min_exp..16).contains(&exp) {
        let exp_sign = if exp < 0 { '-' } else { '+' };
        return format!("{sign}{mantissa}e{exp_sign}{:0exp_width$}", exp.unsigned_abs());
    }
    // Rust never uses an exponent here; Python always shows a fraction.
    let fixed = format!("{}", f.abs());
    let fraction = if fixed.contains('.') { "" } else { ".0" };
    format!("{sign}{fixed}{fraction}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_python() {
        assert_eq!(dumps(&json!({"a": [1, 2.5, "é\n"], "b": null})), r#"{"a": [1, 2.5, "\u00e9\n"], "b": null}"#);
        assert_eq!(dumps_unicode(&json!({"a": "é"})), r#"{"a": "é"}"#);
        assert_eq!(float_repr(1.0), "1.0");
        assert_eq!(float_repr(1e16), "1e+16");
        assert_eq!(float_repr(1.5e-5), "1.5e-05");
        assert_eq!(float_repr(0.0001), "0.0001");
        assert_eq!(float_repr(123_456.789), "123456.789");
        assert_eq!(dumps(&json!("😀")), r#""\ud83d\ude00""#);
        assert_eq!(dumps_indent(&json!({"a": [1, {}], "b": []}), 2, false), "{\n  \"a\": [\n    1,\n    {}\n  ],\n  \"b\": []\n}");
        assert_eq!(float_repr(-0.0), "-0.0");
        assert_eq!(pydantic_json(&json!([1e-5, 1e-6, 1e16, 1.0, "é"])), "[0.00001,1e-6,1e+16,1.0,\"é\"]");
    }
}
