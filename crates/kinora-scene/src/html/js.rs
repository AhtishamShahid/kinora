//! The JavaScript semantics the upstream TypeScript relies on: `String(number)`,
//! `Number(string)`, `toFixed`, `Math.round`, `String.prototype.trim`, `JSON.stringify`,
//! UTF-16 lengths and object key order.

use serde_json::{Map, Value};
use std::fmt::Write as _;

/// `String(x)` / template-literal interpolation of a number.
#[must_use]
pub fn num_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".to_owned();
    }
    if x == 0.0 {
        return "0".to_owned();
    }
    if x.is_infinite() {
        return if x > 0.0 {
            "Infinity".to_owned()
        } else {
            "-Infinity".to_owned()
        };
    }
    let mut out = String::new();
    if x < 0.0 {
        out.push('-');
    }
    let (digits, n) = shortest_digits(x.abs());
    let k = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    if k <= n && n <= 21 {
        out.push_str(&digits);
        for _ in 0..(n - k) {
            out.push('0');
        }
    } else if 0 < n && n <= 21 {
        let split = usize::try_from(n).unwrap_or(0);
        out.push_str(&digits[..split]);
        out.push('.');
        out.push_str(&digits[split..]);
    } else if -6 < n && n <= 0 {
        out.push_str("0.");
        for _ in 0..(-n) {
            out.push('0');
        }
        out.push_str(&digits);
    } else {
        out.push_str(&digits[..1]);
        if k > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        let e = n - 1;
        if e >= 0 {
            out.push('+');
        }
        let _ = write!(out, "{e}");
    }
    out
}

/// Shortest round-trip decimal digits of a positive finite `x` and the exponent `n` such that
/// `x = 0.d1d2...dk × 10^n` (ECMAScript Number::toString's `s`, `k`, `n`).
fn shortest_digits(x: f64) -> (String, i32) {
    let mut buf = ryu::Buffer::new();
    let s = buf.format_finite(x);
    let (mantissa, exp) = match s.find(['e', 'E']) {
        Some(i) => (&s[..i], s[i + 1..].parse::<i32>().unwrap_or(0)),
        None => (s, 0),
    };
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut digits: String = int_part.chars().chain(frac_part.chars()).collect();
    let mut n = i32::try_from(int_part.len()).unwrap_or(0) + exp;
    // strip leading zeros
    let lead = digits.len() - digits.trim_start_matches('0').len();
    if lead > 0 {
        digits.drain(..lead);
        n -= i32::try_from(lead).unwrap_or(0);
    }
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }
    if digits.is_empty() {
        digits.push('0');
    }
    (digits, n)
}

/// `Math.round`.
#[must_use]
pub fn round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let r = x.floor();
    if x - r >= 0.5 { r + 1.0 } else { r }
}

/// `Math.max(...values)` (NaN-propagating, -Infinity for none).
#[must_use]
pub fn max_of(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut m = f64::NEG_INFINITY;
    for v in values {
        if v.is_nan() {
            return f64::NAN;
        }
        if v > m || (v == 0.0 && m == 0.0 && m.is_sign_negative()) {
            m = v;
        }
    }
    m
}

/// `Math.min(...values)`.
#[must_use]
pub fn min_of(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut m = f64::INFINITY;
    for v in values {
        if v.is_nan() {
            return f64::NAN;
        }
        if v < m || (v == 0.0 && m == 0.0 && v.is_sign_negative()) {
            m = v;
        }
    }
    m
}

/// `Math.max(a, b)`.
#[must_use]
pub fn max(a: f64, b: f64) -> f64 {
    max_of([a, b])
}

/// `Math.min(a, b)`.
#[must_use]
pub fn min(a: f64, b: f64) -> f64 {
    min_of([a, b])
}

/// ECMAScript WhiteSpace + LineTerminator.
#[must_use]
pub fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{A}' | '\u{B}' | '\u{C}' | '\u{D}' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `String.prototype.trim`.
#[must_use]
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_js_space)
}

#[must_use]
pub fn trim_start(s: &str) -> &str {
    s.trim_start_matches(is_js_space)
}

/// `Number(string)` (ECMAScript StringToNumber).
#[must_use]
#[allow(clippy::many_single_char_names)]
pub fn str_to_number(s: &str) -> f64 {
    let t = trim(s);
    if t.is_empty() {
        return 0.0;
    }
    let b = t.as_bytes();
    if b.len() > 2 && b[0] == b'0' {
        let radix = match b[1] {
            b'x' | b'X' => 16,
            b'o' | b'O' => 8,
            b'b' | b'B' => 2,
            _ => 0,
        };
        if radix != 0 {
            let mut v = 0f64;
            for &c in &b[2..] {
                let Some(d) = char::from(c).to_digit(radix) else {
                    return f64::NAN;
                };
                v = v * f64::from(radix) + f64::from(d);
            }
            return v;
        }
    }
    let (sign, body) = match b[0] {
        b'+' => (1.0, &t[1..]),
        b'-' => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    if !is_decimal_literal(body) {
        return f64::NAN;
    }
    body.parse::<f64>().map_or(f64::NAN, |v| sign * v)
}

fn is_decimal_literal(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let int_digits = i - int_start;
    let mut frac_digits = 0;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let fs = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        frac_digits = i - fs;
    }
    if int_digits == 0 && frac_digits == 0 {
        return false;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let es = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == es {
            return false;
        }
    }
    i == b.len()
}

/// `String(value)` for a JSON value.
#[must_use]
pub fn to_js_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => num_to_string(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| {
                if x.is_null() {
                    String::new()
                } else {
                    to_js_string(Some(x))
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// JS truthiness of a JSON value (`undefined` = `None`).
#[must_use]
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// `JSON.stringify(value)`; `None` (undefined) gives `"undefined"` as template literals do.
#[must_use]
pub fn stringify(v: Option<&Value>) -> String {
    match v {
        None => "undefined".to_owned(),
        Some(v) => {
            let mut out = String::new();
            write_json(&mut out, v);
            out
        }
    }
}

/// `JSON.stringify` of a present value.
#[must_use]
pub fn json(v: &Value) -> String {
    let mut out = String::new();
    write_json(&mut out, v);
    out
}

fn write_json(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(f64::NAN);
            if f.is_finite() {
                out.push_str(&num_to_string(f));
            } else {
                out.push_str("null");
            }
        }
        Value::String(s) => write_json_str(out, s),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json(out, x);
            }
            out.push(']');
        }
        Value::Object(m) => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_str(out, k);
                out.push(':');
                write_json(out, x);
            }
            out.push('}');
        }
    }
}

/// `JSON.stringify(string)`.
pub fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A finite JSON number value, as JS numbers serialise (`1` not `1.0`).
#[must_use]
pub fn num(x: f64) -> Value {
    if x.is_finite() {
        if x.fract() == 0.0
            && x.abs() < 9.007_199_254_740_992e15
            && !(x == 0.0 && x.is_sign_negative())
        {
            #[allow(clippy::cast_possible_truncation)]
            return Value::from(x as i64);
        }
        serde_json::Number::from_f64(x).map_or(Value::Null, Value::Number)
    } else {
        Value::Null
    }
}

/// Length in UTF-16 code units (`string.length`).
#[must_use]
pub fn len16(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// Is `k` a canonical array index (`"0"`, `"17"`, not `"01"`)?
fn is_array_index(k: &str) -> bool {
    !k.is_empty()
        && k.bytes().all(|b| b.is_ascii_digit())
        && (k == "0" || !k.starts_with('0'))
        && k.parse::<u64>().is_ok_and(|n| n < 4_294_967_295)
}

/// Reorder object keys the way a JS engine enumerates them (array-index keys first, ascending),
/// recursively. `JSON.parse` already gives JS objects this order.
#[must_use]
pub fn js_key_order(v: Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.into_iter().map(js_key_order).collect()),
        Value::Object(m) => {
            let needs = m.keys().any(|k| is_array_index(k));
            let mut entries: Vec<(String, Value)> =
                m.into_iter().map(|(k, x)| (k, js_key_order(x))).collect();
            if needs {
                let (mut idx, rest): (Vec<_>, Vec<_>) =
                    entries.into_iter().partition(|(k, _)| is_array_index(k));
                idx.sort_by_key(|(k, _)| k.parse::<u64>().unwrap_or(0));
                entries = idx.into_iter().chain(rest).collect();
            }
            Value::Object(entries.into_iter().collect::<Map<String, Value>>())
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_strings() {
        assert_eq!(num_to_string(1.0), "1");
        assert_eq!(num_to_string(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(num_to_string(1e21), "1e+21");
        assert_eq!(
            num_to_string(123_456_789_012_345_680_000.0),
            "123456789012345680000"
        );
        assert_eq!(num_to_string(1e-7), "1e-7");
        assert_eq!(num_to_string(0.000_001), "0.000001");
        assert_eq!(num_to_string(-1.5e-9), "-1.5e-9");
        assert_eq!(num_to_string(25.5), "25.5");
    }

    #[test]
    fn numbers_from_strings() {
        assert!((str_to_number(" 12 ") - 12.0).abs() < f64::EPSILON);
        assert!(str_to_number("inf").is_nan());
        assert!((str_to_number("0x1F") - 31.0).abs() < f64::EPSILON);
        assert!((str_to_number(".5e1") - 5.0).abs() < f64::EPSILON);
        assert!(str_to_number("1.2.3").is_nan());
        assert!(str_to_number("-Infinity").is_infinite());
    }

    #[test]
    fn rounding() {
        assert!((round(-2.5) - -2.0).abs() < f64::EPSILON);
        assert!((round(2.5) - 3.0).abs() < f64::EPSILON);
        assert!((round(0.499_999_999_999_999_94) - 0.0).abs() < f64::EPSILON);
    }
}
