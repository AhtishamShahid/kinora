//! What the ported mappings do with a backend's JSON, read the way Python
//! reads it: `.get` on a dict, `x or y`, iteration, `str.join`, and the
//! pydantic field types the result models declare.
//!
//! A mapping that meets an unexpected shape fails the way upstream does: an
//! `AttributeError`/`TypeError` (a `.get` on a list, `len(5)`) is WebRouter's
//! `local` kind, which stops an `auto` chain, and a pydantic `ValidationError`
//! or a `ValueError` is `upstream`, which moves on to the next member.

use serde_json::{Map, Value};

/// Which Python exception a mapping raised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PyErr {
    /// `AttributeError`, `TypeError`, `KeyError`, `IndexError`: WebRouter's `local`.
    Local,
    /// `ValueError`, pydantic's `ValidationError`, a JSON decode error: `upstream`.
    Value,
}

pub type PyResult<T> = Result<T, PyErr>;

pub static NONE: Value = Value::Null;

/// Python truthiness of a JSON value.
#[must_use]
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `a or b`.
#[must_use]
pub fn or<'a>(a: &'a Value, b: &'a Value) -> &'a Value {
    if truthy(a) { a } else { b }
}

/// The value as a dict for `.get` / `.items()`: anything else has no such attribute.
pub fn dict(v: &Value) -> PyResult<&Map<String, Value>> {
    v.as_object().ok_or(PyErr::Local)
}

/// `d.get(key)` (a JSON `null` and a missing key are both `None`).
#[must_use]
pub fn get<'a>(d: &'a Map<String, Value>, key: &str) -> &'a Value {
    d.get(key).unwrap_or(&NONE)
}

/// `d.get(key, default)`: the default only for a missing key, not for `null`.
#[must_use]
pub fn get_or<'a>(d: &'a Map<String, Value>, key: &str, default: &'a Value) -> &'a Value {
    d.get(key).unwrap_or(default)
}

/// One element of `for x in value` for the loops the mappings run, each of
/// which calls `.get` on `x`: a falsy value is `or []`d away by the caller,
/// a list yields its items, and a truthy dict or string yields strings whose
/// `.get` fails, as a number's iteration does.
pub fn items(v: &Value) -> PyResult<&[Value]> {
    match v {
        Value::Array(a) => Ok(a),
        v if !truthy(v) => Ok(&[]),
        _ => Err(PyErr::Local),
    }
}

/// The strings `for x in value` yields, for a loop that does not call `.get`
/// (`str.join`, a comprehension that filters on truthiness).
pub fn iter_values(v: &Value) -> PyResult<Vec<Value>> {
    match v {
        Value::Array(a) => Ok(a.clone()),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        Value::Object(o) => Ok(o.keys().map(|k| Value::String(k.clone())).collect()),
        _ => Err(PyErr::Local),
    }
}

/// `sep.join(value)`: every element must be a string.
pub fn join(sep: &str, v: &Value) -> PyResult<String> {
    let parts = iter_values(v)?;
    let mut out = Vec::with_capacity(parts.len());
    for p in &parts {
        out.push(p.as_str().ok_or(PyErr::Local)?);
    }
    Ok(out.join(sep))
}

/// `len(value)` for a value that has one.
pub fn len(v: &Value) -> PyResult<usize> {
    match v {
        Value::String(s) => Ok(s.chars().count()),
        Value::Array(a) => Ok(a.len()),
        Value::Object(o) => Ok(o.len()),
        _ => Err(PyErr::Local),
    }
}

/// A pydantic `str` field.
pub fn str_field(v: &Value) -> PyResult<String> {
    v.as_str().map(str::to_owned).ok_or(PyErr::Value)
}

/// A pydantic `str | None` field.
pub fn opt_str_field(v: &Value) -> PyResult<Option<String>> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(PyErr::Value),
    }
}

/// A pydantic `int | None` field in lax mode: an integral number, a bool, or
/// a string holding one (`" 200 "`, `"200.0"`).
pub fn lax_int(v: &Value) -> PyResult<Option<i64>> {
    match v {
        Value::Null => Ok(None),
        Value::Bool(b) => Ok(Some(i64::from(*b))),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().and_then(integral)).map(Some).ok_or(PyErr::Value),
        Value::String(s) => {
            let t = s.trim();
            t.parse::<i64>().ok().or_else(|| t.parse::<f64>().ok().filter(|_| t.contains('.') && !t.contains(['e', 'E'])).and_then(integral)).map(Some).ok_or(PyErr::Value)
        }
        _ => Err(PyErr::Value),
    }
}

#[allow(clippy::cast_possible_truncation)]
fn integral(f: f64) -> Option<i64> {
    (f.is_finite() && f.fract() == 0.0 && f.abs() < 9.2e18).then_some(f as i64)
}

/// A pydantic `float | None` field in lax mode.
pub fn lax_float(v: &Value) -> PyResult<()> {
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
        Value::String(s) => {
            let t = s.trim().to_ascii_lowercase();
            let ok = t.parse::<f64>().is_ok() || matches!(t.trim_start_matches(['+', '-']), "nan" | "inf" | "infinity");
            if ok { Ok(()) } else { Err(PyErr::Value) }
        }
        _ => Err(PyErr::Value),
    }
}


/// `int(value)`, which upstream's Nimble mapping calls on a status code.
pub fn py_int(v: &Value) -> PyResult<Option<i64>> {
    match v {
        Value::Null => Ok(None),
        Value::Bool(b) => Ok(Some(i64::from(*b))),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(f64::trunc).and_then(integral)).map(Some).ok_or(PyErr::Value),
        Value::String(s) => s.trim().replace('_', "").parse::<i64>().map(Some).map_err(|_| PyErr::Value),
        _ => Err(PyErr::Local),
    }
}

/// `str(value)` (what goes into a failure's text).
#[must_use]
pub fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => crate::llm::utils::py_str(other),
    }
}
