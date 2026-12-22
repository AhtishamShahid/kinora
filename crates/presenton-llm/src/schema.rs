//! JSON-schema processing (port of `llmai/shared/schema.py`).
//!
//! Maps keep insertion order (`serde_json` `preserve_order`), and inserting an
//! existing key keeps its position, which mirrors Python dict semantics.

use serde_json::{Map, Value};

/// Options of `process_schema`.
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)] // mirrors the keyword arguments of `process_schema`
pub struct ProcessOptions<'a> {
    pub flatten_refs: bool,
    pub flatten_allof: bool,
    pub collapse_anyof: bool,
    pub ensure_additional_properties: bool,
    pub ensure_required_properties: bool,
    pub forbid_additional_properties: bool,
    pub remove_additional_properties: bool,
    pub supported_string_types: Option<&'a [&'a str]>,
    pub supported_schema_fields: Option<&'a [&'a str]>,
}

/// `process_schema`.
#[must_use]
pub fn process_schema(schema: &Value, opts: &ProcessOptions<'_>) -> Value {
    let mut processed = schema.clone();
    if opts.flatten_refs || opts.flatten_allof || opts.collapse_anyof {
        let original_definitions: Map<String, Value> = processed
            .as_object()
            .map(|m| {
                m.iter()
                    .filter(|(k, _)| matches!(k.as_str(), "$defs" | "definitions"))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let root = processed.clone();
        processed = flatten(&processed, &root, &[], opts, false, false);
        if opts.flatten_refs
            && has_def_ref(&processed)
            && let Value::Object(m) = &mut processed
        {
            for (k, v) in original_definitions {
                m.insert(k, v);
            }
        }
    }
    processed = filter(&processed, opts.supported_string_types, opts.supported_schema_fields, false);
    if opts.ensure_additional_properties || opts.forbid_additional_properties {
        processed = ensure_additional_properties(&processed);
    }
    if opts.ensure_required_properties {
        processed = ensure_required(&processed);
    }
    if opts.remove_additional_properties {
        processed = strip_keys(&processed, &["additionalProperties", "additional_properties"]);
    }
    processed
}

fn flatten(
    schema: &Value,
    root: &Value,
    seen: &[String],
    opts: &ProcessOptions<'_>,
    in_definition: bool,
    in_allof: bool,
) -> Value {
    match schema {
        Value::Object(map) => {
            let mut flattened = Map::new();
            for (key, value) in map {
                let keep_ref = key != "$ref" || !(opts.flatten_refs || in_allof);
                let keep_defs = !opts.flatten_refs || in_definition || !matches!(key.as_str(), "$defs" | "definitions");
                if keep_ref && keep_defs {
                    flattened.insert(
                        key.clone(),
                        flatten(
                            value,
                            root,
                            seen,
                            opts,
                            matches!(key.as_str(), "$defs" | "definitions"),
                            in_allof || key == "allOf",
                        ),
                    );
                }
            }
            if (opts.flatten_refs || in_allof)
                && let Some(Value::String(r)) = map.get("$ref")
            {
                if seen.contains(r) {
                    let mut out = Map::new();
                    out.insert("$ref".to_owned(), Value::String(r.clone()));
                    for (k, v) in flattened {
                        out.insert(k, v);
                    }
                    return Value::Object(out);
                }
                let resolved = resolve_local_ref(root, r);
                if resolved.is_object() {
                    let mut next_seen = seen.to_vec();
                    next_seen.push(r.clone());
                    let resolved_flat = flatten(&resolved, root, &next_seen, opts, in_definition, in_allof);
                    let mut merged = resolved_flat.as_object().cloned().unwrap_or_default();
                    for (k, v) in flattened {
                        merged.insert(k, v);
                    }
                    flattened = merged;
                }
            }
            if opts.flatten_allof {
                flattened = merge_allof(flattened);
            }
            if opts.collapse_anyof {
                flattened = collapse_anyof(flattened);
            }
            Value::Object(flattened)
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| flatten(v, root, seen, opts, in_definition, in_allof)).collect())
        }
        other => other.clone(),
    }
}

fn merge_allof(schema: Map<String, Value>) -> Map<String, Value> {
    if matches!(schema.get("allOf"), Some(Value::Array(_))) {
        merge_subschema_keyword(schema, "allOf")
    } else {
        schema
    }
}

fn collapse_anyof(schema: Map<String, Value>) -> Map<String, Value> {
    let Some(Value::Array(subs)) = schema.get("anyOf") else {
        return schema;
    };
    if subs.is_empty() || !subs.iter().all(Value::is_object) {
        return schema;
    }
    let types: Vec<Option<&str>> = subs.iter().map(|s| s.get("type").and_then(Value::as_str)).collect();
    if !types.iter().all(Option::is_some) {
        return schema;
    }
    let common = types[0];
    if types.iter().any(|t| *t != common) {
        return schema;
    }
    let mut collapsed = Map::new();
    collapsed.insert("type".to_owned(), Value::String(common.unwrap_or_default().to_owned()));
    let mut enums: Vec<Value> = Vec::new();
    let mut all_have_enum = true;
    for item in subs {
        match item.get("enum") {
            Some(Value::Array(values)) => {
                for v in values {
                    if !enums.iter().any(|e| py_eq(e, v)) {
                        enums.push(v.clone());
                    }
                }
            }
            _ => all_have_enum = false,
        }
    }
    if all_have_enum && !enums.is_empty() {
        collapsed.insert("enum".to_owned(), Value::Array(enums));
    }
    let siblings: Map<String, Value> = schema.iter().filter(|(k, _)| *k != "anyOf").map(|(k, v)| (k.clone(), v.clone())).collect();
    merge_schema_dicts(collapsed, &siblings)
}

fn merge_subschema_keyword(schema: Map<String, Value>, key: &str) -> Map<String, Value> {
    let Some(Value::Array(subs)) = schema.get(key) else {
        return schema;
    };
    let mut merged = Map::new();
    for item in subs {
        match item {
            Value::Object(m) => merged = merge_schema_dicts(merged, m),
            _ => return schema,
        }
    }
    let siblings: Map<String, Value> = schema.iter().filter(|(k, _)| *k != key).map(|(k, v)| (k.clone(), v.clone())).collect();
    merge_schema_dicts(merged, &siblings)
}

fn merge_schema_dicts(left: Map<String, Value>, right: &Map<String, Value>) -> Map<String, Value> {
    let mut merged = left;
    for (key, value) in right {
        if key == "properties"
            && let (Some(Value::Object(existing)), Value::Object(new)) = (merged.get_mut(key), value)
        {
            for (k, v) in new {
                existing.insert(k.clone(), v.clone());
            }
            continue;
        }
        if key == "required"
            && let (Some(Value::Array(existing)), Value::Array(new)) = (merged.get_mut(key), value)
        {
            let base = existing.clone();
            for item in new {
                if !base.iter().any(|e| py_eq(e, item)) {
                    existing.push(item.clone());
                }
            }
            continue;
        }
        merged.insert(key.clone(), value.clone());
    }
    merged
}

fn resolve_local_ref(root: &Value, r: &str) -> Value {
    if r == "#" {
        return root.clone();
    }
    let unresolved = || {
        let mut m = Map::new();
        m.insert("$ref".to_owned(), Value::String(r.to_owned()));
        Value::Object(m)
    };
    let Some(path) = r.strip_prefix("#/") else {
        return unresolved();
    };
    let mut current = root;
    for part in path.split('/') {
        let Value::Object(m) = current else {
            return unresolved();
        };
        let key = part.replace("~1", "/").replace("~0", "~");
        match m.get(&key) {
            Some(v) => current = v,
            None => return unresolved(),
        }
    }
    current.clone()
}

fn has_def_ref(schema: &Value) -> bool {
    match schema {
        Value::Object(m) => {
            if let Some(Value::String(r)) = m.get("$ref")
                && (r.starts_with("#/$defs/") || r.starts_with("#/definitions/"))
            {
                return true;
            }
            m.values().any(has_def_ref)
        }
        Value::Array(items) => items.iter().any(has_def_ref),
        _ => false,
    }
}

fn filter(schema: &Value, string_types: Option<&[&str]>, fields: Option<&[&str]>, in_named_map: bool) -> Value {
    match schema {
        Value::Array(items) => Value::Array(items.iter().map(|v| filter(v, string_types, fields, false)).collect()),
        Value::Object(map) => {
            let is_string = map.get("type").and_then(Value::as_str) == Some("string");
            let mut out = Map::new();
            for (key, value) in map {
                if should_drop(key, value, is_string, string_types, fields, in_named_map) {
                    continue;
                }
                let child_named = !in_named_map && matches!(key.as_str(), "properties" | "$defs" | "definitions");
                out.insert(key.clone(), filter(value, string_types, fields, child_named));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn should_drop(
    key: &str,
    value: &Value,
    is_string: bool,
    string_types: Option<&[&str]>,
    fields: Option<&[&str]>,
    in_named_map: bool,
) -> bool {
    if is_string
        && key == "format"
        && let (Some(types), Value::String(v)) = (string_types, value)
        && !types.contains(&v.as_str())
    {
        return true;
    }
    match fields {
        Some(f) if !in_named_map => !f.contains(&key),
        _ => false,
    }
}

fn ensure_additional_properties(schema: &Value) -> Value {
    match schema {
        Value::Array(items) => Value::Array(items.iter().map(ensure_additional_properties).collect()),
        Value::Object(map) => {
            let mut out: Map<String, Value> =
                map.iter().map(|(k, v)| (k.clone(), ensure_additional_properties(v))).collect();
            if out.get("type").and_then(Value::as_str) == Some("object") {
                out.insert("additionalProperties".to_owned(), Value::Bool(false));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn ensure_required(schema: &Value) -> Value {
    match schema {
        Value::Array(items) => Value::Array(items.iter().map(ensure_required).collect()),
        Value::Object(map) => {
            let mut out: Map<String, Value> = map.iter().map(|(k, v)| (k.clone(), ensure_required(v))).collect();
            if let Some(Value::Object(props)) = out.get("properties") {
                let names: Vec<Value> = props.keys().map(|k| Value::String(k.clone())).collect();
                out.insert("required".to_owned(), Value::Array(names));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `strip_schema_keys`.
#[must_use]
pub fn strip_keys(schema: &Value, keys: &[&str]) -> Value {
    match schema {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| !keys.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), strip_keys(v, keys)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(|v| strip_keys(v, keys)).collect()),
        other => other.clone(),
    }
}

/// Python `==` between JSON values (`1 == 1.0 == True`).
#[must_use]
pub fn py_eq(a: &Value, b: &Value) -> bool {
    fn num(v: &Value) -> Option<f64> {
        match v {
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::Number(n) => n.as_f64(),
            _ => None,
        }
    }
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => match (num(a), num(b)) {
            (Some(x), Some(y)) => (x - y).abs() < f64::EPSILON || x == y,
            _ => a == b,
        },
    }
}

/// `_normalize_openai_strict_schema`: oneOf → anyOf, const → enum.
pub fn normalize_openai_strict(schema: &Value) -> Result<Value, String> {
    fn json_type(v: &Value) -> &'static str {
        match v {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        }
    }
    fn normalize(value: &Value, in_named: bool) -> Result<Value, String> {
        match value {
            Value::Array(items) => Ok(Value::Array(items.iter().map(|v| normalize(v, false)).collect::<Result<_, _>>()?)),
            Value::Object(map) => {
                if in_named {
                    return Ok(Value::Object(
                        map.iter().map(|(k, v)| Ok((k.clone(), normalize(v, false)?))).collect::<Result<_, String>>()?,
                    ));
                }
                let mut out = Map::new();
                for (k, v) in map {
                    let item = if matches!(k.as_str(), "const" | "enum" | "default" | "examples" | "example") {
                        v.clone()
                    } else {
                        normalize(v, matches!(k.as_str(), "properties" | "$defs" | "definitions"))?
                    };
                    out.insert(k.clone(), item);
                }
                if let Some(Value::Array(_)) = out.get("oneOf") {
                    if out.contains_key("anyOf") {
                        return Err("OpenAI strict schema node cannot contain both oneOf and anyOf".to_owned());
                    }
                    let one_of = out.shift_remove("oneOf").unwrap_or(Value::Null);
                    out.insert("anyOf".to_owned(), one_of);
                }
                if let Some(c) = out.shift_remove("const") {
                    if let Some(Value::Array(e)) = out.get("enum")
                        && !e.iter().any(|x| py_eq(x, &c))
                    {
                        return Err("OpenAI strict schema const must be included in its enum".to_owned());
                    }
                    let ty = json_type(&c);
                    out.insert("enum".to_owned(), Value::Array(vec![c]));
                    if !out.contains_key("type") {
                        out.insert("type".to_owned(), Value::String(ty.to_owned()));
                    }
                }
                Ok(Value::Object(out))
            }
            other => Ok(other.clone()),
        }
    }
    let normalized = normalize(schema, false)?;
    if !normalized.is_object() {
        return Err("JSON Schema root must be an object".to_owned());
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flatten_refs_and_allof() {
        let schema = json!({
            "type": "object",
            "properties": {"a": {"$ref": "#/$defs/A"}, "b": {"allOf": [{"$ref": "#/$defs/A"}], "description": "b"}},
            "$defs": {"A": {"type": "object", "properties": {"x": {"type": "string"}}}}
        });
        let out = process_schema(&schema, &ProcessOptions { flatten_refs: true, flatten_allof: true, ..Default::default() });
        assert_eq!(
            out,
            json!({
                "type": "object",
                "properties": {
                    "a": {"type": "object", "properties": {"x": {"type": "string"}}},
                    "b": {"type": "object", "properties": {"x": {"type": "string"}}, "description": "b"}
                }
            })
        );
    }
}
