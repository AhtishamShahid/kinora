//! Minimal JSON-schema instance synthesis: the smallest deterministic value
//! that satisfies the common subset of JSON Schema used for structured output.

use serde_json::{Map, Value, json};

/// Build a value for `schema`, resolving `$ref`s against `root`.
#[must_use]
pub fn synthesize(schema: &Value, root: &Value) -> Value {
    synth(schema, root, 0)
}

fn resolve<'a>(r: &str, root: &'a Value) -> Option<&'a Value> {
    let ptr = r.strip_prefix('#')?;
    root.pointer(ptr)
}

fn synth(schema: &Value, root: &Value, depth: usize) -> Value {
    if depth > 24 {
        return Value::Null;
    }
    let Some(obj) = schema.as_object() else {
        return Value::Null;
    };
    if let Some(r) = obj.get("$ref").and_then(Value::as_str) {
        return resolve(r, root).map_or(Value::Null, |s| synth(s, root, depth + 1));
    }
    if let Some(c) = obj.get("const") {
        return c.clone();
    }
    if let Some(e) = obj.get("enum").and_then(Value::as_array).and_then(|e| e.first()) {
        return e.clone();
    }
    if let Some(d) = obj.get("default") {
        return d.clone();
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(first) = obj.get(key).and_then(Value::as_array).and_then(|v| {
            // Prefer a non-null alternative.
            v.iter().find(|s| s.get("type") != Some(&json!("null"))).or_else(|| v.first())
        }) {
            return synth(first, root, depth + 1);
        }
    }
    let ty = match obj.get("type") {
        Some(Value::String(s)) => s.as_str(),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null")
            .unwrap_or("null"),
        _ if obj.contains_key("properties") => "object",
        _ if obj.contains_key("items") => "array",
        _ => "string",
    };
    match ty {
        "object" => {
            let mut out = Map::new();
            let props = obj.get("properties").and_then(Value::as_object);
            let required: Vec<&str> = obj
                .get("required")
                .and_then(Value::as_array)
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if let Some(props) = props {
                for (k, v) in props {
                    if required.is_empty() || required.contains(&k.as_str()) {
                        out.insert(k.clone(), synth(v, root, depth + 1));
                    }
                }
            }
            Value::Object(out)
        }
        "array" => {
            let n = obj.get("minItems").and_then(Value::as_u64).unwrap_or(1).max(1);
            let item = obj.get("items").map_or(Value::Null, |i| synth(i, root, depth + 1));
            Value::Array((0..n).map(|_| item.clone()).collect())
        }
        "integer" => json!(obj.get("minimum").and_then(Value::as_i64).unwrap_or(1)),
        "number" => json!(obj.get("minimum").and_then(Value::as_f64).unwrap_or(1.0)),
        "boolean" => json!(false),
        "null" => Value::Null,
        _ => {
            let min = obj.get("minLength").and_then(Value::as_u64).unwrap_or(0);
            let mut s = String::from("mock");
            while (s.len() as u64) < min {
                s.push('x');
            }
            if let Some(max) = obj.get("maxLength").and_then(Value::as_u64) {
                s.truncate(usize::try_from(max).unwrap_or(usize::MAX));
            }
            Value::String(s)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesizes_required_fields_refs_and_arrays() {
        let schema = json!({
            "type": "object",
            "required": ["title", "slides"],
            "properties": {
                "title": { "type": "string", "minLength": 6 },
                "optional": { "type": "string" },
                "slides": { "type": "array", "minItems": 2, "items": { "$ref": "#/$defs/Slide" } }
            },
            "$defs": { "Slide": { "type": "object", "properties": {
                "kind": { "enum": ["title", "body"] },
                "n": { "type": ["integer", "null"], "minimum": 3 }
            } } }
        });
        let v = synthesize(&schema, &schema);
        assert_eq!(v["title"], json!("mockxx"));
        assert!(v.get("optional").is_none());
        assert_eq!(v["slides"].as_array().map(Vec::len), Some(2));
        assert_eq!(v["slides"][0], json!({ "kind": "title", "n": 3 }));
    }
}
