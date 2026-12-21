//! Deterministic JSON-schema instance synthesis for the common subset of JSON Schema
//! used for structured output. Strings read like slide copy (derived from the field
//! name, padded with fixed filler words), arrays get up to three distinct items, so
//! generated decks exercise real layout paths while staying byte-for-byte reproducible.

use serde_json::{Map, Value, json};

/// Build a value for `schema`, resolving `$ref`s against `root`.
#[must_use]
pub fn synthesize(schema: &Value, root: &Value) -> Value {
    synth(schema, root, 0, "value", 0)
}

const FILLER: &[&str] = &[
    "market", "growth", "customers", "strategy", "quarterly", "results", "drive", "clear",
    "value", "across", "teams", "with", "focused", "execution", "and", "measurable", "impact",
];

/// `heading_text` -> "Heading text 2" (index is 0-based, shown 1-based when > 0).
fn text_for(name: &str, idx: usize, min: usize, max: Option<usize>) -> String {
    let words: Vec<String> = name
        .trim_matches('_')
        .split(|c: char| c == '_' || c == '-' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    let mut s = if words.is_empty() { "Sample".to_owned() } else { words.join(" ") };
    if let Some(first) = s.get(..1) {
        s = first.to_uppercase() + &s[1..];
    }
    if idx > 0 {
        s.push(' ');
        s.push_str(&(idx + 1).to_string());
    }
    let mut i = 0;
    while s.chars().count() < min {
        s.push(' ');
        s.push_str(FILLER[i % FILLER.len()]);
        i += 1;
    }
    if let Some(max) = max {
        s.chars().take(max).collect::<String>().trim_end().clone_into(&mut s);
    }
    s
}

fn resolve<'a>(r: &str, root: &'a Value) -> Option<&'a Value> {
    let ptr = r.strip_prefix('#')?;
    root.pointer(ptr)
}

fn synth(schema: &Value, root: &Value, depth: usize, name: &str, idx: usize) -> Value {
    if depth > 24 {
        return Value::Null;
    }
    let Some(obj) = schema.as_object() else {
        return Value::Null;
    };
    if let Some(r) = obj.get("$ref").and_then(Value::as_str) {
        return resolve(r, root).map_or(Value::Null, |s| synth(s, root, depth + 1, name, idx));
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
            return synth(first, root, depth + 1, name, idx);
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
                        out.insert(k.clone(), synth(v, root, depth + 1, k, idx));
                    }
                }
            }
            Value::Object(out)
        }
        "array" => {
            let min = obj.get("minItems").and_then(Value::as_u64).unwrap_or(1).max(1);
            let max = obj.get("maxItems").and_then(Value::as_u64).unwrap_or(3);
            let n = usize::try_from(min.max(max.min(3))).unwrap_or(3);
            let item_name = name.strip_suffix('s').unwrap_or(name);
            Value::Array(match obj.get("items") {
                Some(i) => (0..n).map(|k| synth(i, root, depth + 1, item_name, k)).collect(),
                None => vec![Value::Null; n],
            })
        }
        // Array items get distinct values (index lists are often validated as unique).
        "integer" => {
            let lo = obj.get("minimum").and_then(Value::as_i64).unwrap_or(i64::from(!(name.contains("index") || name.ends_with("indice"))));
            let v = lo + i64::try_from(idx).unwrap_or(0);
            json!(obj.get("maximum").and_then(Value::as_i64).map_or(v, |hi| v.min(hi)))
        }
        "number" => json!(obj.get("minimum").and_then(Value::as_f64).unwrap_or(1.0)),
        "boolean" => json!(false),
        "null" => Value::Null,
        // Identifiers are usually validated as snake_case.
        _ if name == "id" || name.ends_with("_id") => Value::String(format!("{}_{depth}_{idx}", name.to_lowercase())),
        _ => {
            let min = obj.get("minLength").and_then(Value::as_u64).and_then(|v| usize::try_from(v).ok()).unwrap_or(0);
            let max = obj.get("maxLength").and_then(Value::as_u64).and_then(|v| usize::try_from(v).ok());
            Value::String(text_for(name, idx, min, max))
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
        assert_eq!(v["title"], json!("Title market"));
        assert!(v.get("optional").is_none());
        assert_eq!(v["slides"].as_array().map(Vec::len), Some(3));
        assert_eq!(v["slides"][0], json!({ "kind": "title", "n": 3 }));
    }
}
