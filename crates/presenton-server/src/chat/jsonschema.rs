//! The `jsonschema` (Draft 2020-12) check of `_validate_slide_content`:
//! errors sorted by their instance path (stable), formatted
//! `"a.0.b: message"` (`"$"` for the root), at most ten.
//!
//! DEDUP: the keyword engine below is a copy of the private validator in
//! `generation/schema.rs` (`get_schema_validation_errors`), which formats
//! and orders its errors differently and is not public.

use serde_json::Value;

use crate::generation::schema::{Guide, JsonPath, resolve_ref};
use crate::generation::text::py_len;
use crate::llm::utils::py_repr;

const MAX_SCHEMA_ERRORS: usize = 10;

/// `_validate_slide_content`: `content` must already have its runtime
/// fields stripped.
#[must_use]
pub fn slide_content_errors(schema: &Value, content: &Value) -> Vec<String> {
    let mut errors: Vec<(JsonPath, String)> = Vec::new();
    descend(schema, schema, content, &mut Vec::new(), &mut errors);
    // Python sorts by the error's path deque (lexicographic, stable).
    errors.sort_by(|a, b| cmp_path(&a.0, &b.0));
    errors
        .into_iter()
        .take(MAX_SCHEMA_ERRORS)
        .map(|(p, m)| {
            let loc = p
                .iter()
                .map(|g| match g {
                    Guide::Key(k) => k.clone(),
                    Guide::Index(i) => i.to_string(),
                })
                .collect::<Vec<_>>()
                .join(".");
            format!("{}: {m}", if loc.is_empty() { "$" } else { &loc })
        })
        .collect()
}

fn cmp_path(a: &JsonPath, b: &JsonPath) -> std::cmp::Ordering {
    for (x, y) in a.iter().zip(b) {
        let o = match (x, y) {
            (Guide::Key(p), Guide::Key(q)) => p.chars().cmp(q.chars()),
            (Guide::Index(p), Guide::Index(q)) => p.cmp(q),
            (Guide::Index(_), Guide::Key(_)) => std::cmp::Ordering::Less,
            (Guide::Key(_), Guide::Index(_)) => std::cmp::Ordering::Greater,
        };
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

fn is_type(v: &Value, t: &str) -> bool {
    match t {
        "string" => v.is_string(),
        "object" => v.is_object(),
        "array" => v.is_array(),
        "null" => v.is_null(),
        "boolean" => v.is_boolean(),
        "number" => v.is_number(),
        "integer" => v.as_number().is_some_and(|n| !n.is_f64() || n.as_f64().is_some_and(|f| f.fract() == 0.0)),
        _ => false,
    }
}

fn is_valid(root: &Value, schema: &Value, instance: &Value) -> bool {
    let mut errs = Vec::new();
    descend(root, schema, instance, &mut Vec::new(), &mut errs);
    errs.is_empty()
}

fn num_cmp(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    a.as_f64()?.partial_cmp(&b.as_f64()?)
}

fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w))),
        _ => a == b,
    }
}

#[allow(clippy::too_many_lines)]
fn descend(root: &Value, schema: &Value, inst: &Value, path: &mut JsonPath, out: &mut Vec<(JsonPath, String)>) {
    let Value::Object(s) = schema else {
        if schema == &Value::Bool(false) {
            out.push((path.clone(), format!("False schema does not allow {}", py_repr(inst))));
        }
        return;
    };
    let len_of = |v: &Value| v.as_u64().map(|n| usize::try_from(n).unwrap_or(usize::MAX));
    for (kw, val) in s {
        match kw.as_str() {
            "$ref" => {
                if let Some(target) = val.as_str().and_then(|r| resolve_ref(root, r)) {
                    descend(root, target, inst, path, out);
                }
            }
            "type" => {
                let types: Vec<&str> = match val {
                    Value::String(t) => vec![t.as_str()],
                    Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                    _ => Vec::new(),
                };
                if !types.iter().any(|t| is_type(inst, t)) {
                    let reprs = types.iter().map(|t| py_repr(&Value::String((*t).to_owned()))).collect::<Vec<_>>().join(", ");
                    out.push((path.clone(), format!("{} is not of type {reprs}", py_repr(inst))));
                }
            }
            "properties" => {
                if let (Value::Object(props), Value::Object(obj)) = (val, inst) {
                    for (k, sub) in props {
                        if let Some(child) = obj.get(k) {
                            path.push(Guide::Key(k.clone()));
                            descend(root, sub, child, path, out);
                            path.pop();
                        }
                    }
                }
            }
            "required" => {
                if let (Value::Array(req), Value::Object(obj)) = (val, inst) {
                    for r in req {
                        if let Some(k) = r.as_str()
                            && !obj.contains_key(k)
                        {
                            out.push((path.clone(), format!("{} is a required property", py_repr(r))));
                        }
                    }
                }
            }
            "additionalProperties" => {
                if let Value::Object(obj) = inst {
                    let props = s.get("properties").and_then(Value::as_object);
                    let mut extras: Vec<&String> = obj.keys().filter(|k| !props.is_some_and(|p| p.contains_key(*k))).collect();
                    if val.is_object() {
                        for k in extras {
                            path.push(Guide::Key(k.clone()));
                            descend(root, val, &obj[k], path, out);
                            path.pop();
                        }
                    } else if val == &Value::Bool(false) && !extras.is_empty() {
                        extras.sort();
                        let verb = if extras.len() == 1 { "was" } else { "were" };
                        let joined = extras.iter().map(|k| py_repr(&Value::String((*k).clone()))).collect::<Vec<_>>().join(", ");
                        out.push((path.clone(), format!("Additional properties are not allowed ({joined} {verb} unexpected)")));
                    }
                }
            }
            "items" => {
                if let Value::Array(items) = inst {
                    let prefix = s.get("prefixItems").and_then(Value::as_array).map_or(0, Vec::len);
                    if items.len() > prefix {
                        if val == &Value::Bool(false) {
                            let extra = items.len() - prefix;
                            let rest = if extra == 1 { py_repr(&items[prefix]) } else { py_repr(&Value::Array(items[prefix..].to_vec())) };
                            let word = if prefix == 1 { "item" } else { "items" };
                            out.push((path.clone(), format!("Expected at most {prefix} {word} but found {extra} extra: {rest}")));
                        } else {
                            for (i, child) in items.iter().enumerate().skip(prefix) {
                                path.push(Guide::Index(i));
                                descend(root, val, child, path, out);
                                path.pop();
                            }
                        }
                    }
                }
            }
            "prefixItems" => {
                if let (Value::Array(prefix), Value::Array(items)) = (val, inst) {
                    for (i, (sub, child)) in prefix.iter().zip(items).enumerate() {
                        path.push(Guide::Index(i));
                        descend(root, sub, child, path, out);
                        path.pop();
                    }
                }
            }
            "minLength" | "maxLength" => {
                if let (Some(limit), Value::String(st)) = (len_of(val), inst) {
                    let n = py_len(st);
                    if kw == "minLength" && n < limit {
                        let msg = if limit == 1 { "should be non-empty" } else { "is too short" };
                        out.push((path.clone(), format!("{} {msg}", py_repr(inst))));
                    } else if kw == "maxLength" && n > limit {
                        let msg = if limit == 0 { "is expected to be empty" } else { "is too long" };
                        out.push((path.clone(), format!("{} {msg}", py_repr(inst))));
                    }
                }
            }
            "minItems" | "maxItems" => {
                if let (Some(limit), Value::Array(a)) = (len_of(val), inst) {
                    if kw == "minItems" && a.len() < limit {
                        let msg = if limit == 1 { "should be non-empty" } else { "is too short" };
                        out.push((path.clone(), format!("{} {msg}", py_repr(inst))));
                    } else if kw == "maxItems" && a.len() > limit {
                        let msg = if limit == 0 { "is expected to be empty" } else { "is too long" };
                        out.push((path.clone(), format!("{} {msg}", py_repr(inst))));
                    }
                }
            }
            "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => {
                if inst.is_number() && val.is_number() {
                    let ord = num_cmp(inst, val);
                    let (bad, msg) = match kw.as_str() {
                        "minimum" => (ord == Some(std::cmp::Ordering::Less), "is less than the minimum of"),
                        "maximum" => (ord == Some(std::cmp::Ordering::Greater), "is greater than the maximum of"),
                        "exclusiveMinimum" => (ord != Some(std::cmp::Ordering::Greater), "is less than or equal to the minimum of"),
                        _ => (ord != Some(std::cmp::Ordering::Less), "is greater than or equal to the maximum of"),
                    };
                    if bad {
                        out.push((path.clone(), format!("{} {msg} {}", py_repr(inst), py_repr(val))));
                    }
                }
            }
            "enum" => {
                if let Value::Array(choices) = val
                    && !choices.iter().any(|c| json_eq(c, inst))
                {
                    out.push((path.clone(), format!("{} is not one of {}", py_repr(inst), py_repr(val))));
                }
            }
            "const" => {
                if !json_eq(val, inst) {
                    out.push((path.clone(), format!("{} was expected", py_repr(val))));
                }
            }
            "anyOf" | "oneOf" => {
                if let Value::Array(branches) = val {
                    let valid: Vec<&Value> = branches.iter().filter(|b| is_valid(root, b, inst)).collect();
                    if valid.is_empty() {
                        out.push((path.clone(), format!("{} is not valid under any of the given schemas", py_repr(inst))));
                    } else if kw == "oneOf" && valid.len() > 1 {
                        let mut more: Vec<&Value> = valid[1..].to_vec();
                        more.push(valid[0]);
                        let reprs = more.iter().map(|v| py_repr(v)).collect::<Vec<_>>().join(", ");
                        out.push((path.clone(), format!("{} is valid under each of {reprs}", py_repr(inst))));
                    }
                }
            }
            "allOf" => {
                if let Value::Array(branches) = val {
                    for b in branches {
                        descend(root, b, inst, path, out);
                    }
                }
            }
            "not" if is_valid(root, val, inst) => {
                out.push((path.clone(), format!("{} should not be valid under {}", py_repr(inst), py_repr(val))));
            }
            _ => {}
        }
    }
}

