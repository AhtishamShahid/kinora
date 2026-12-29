//! `utils/schema_utils.py` (the helpers generation uses) and the subset of
//! Python `jsonschema` (Draft 2020-12) that `get_schema_validation_errors`
//! relies on, with the library's exact error messages: the messages are fed
//! back to the model, so they are part of the prompts.

use serde_json::{Map, Value, json};

use crate::py::{py_casefold, py_len, py_repr};





const SUPPORTED_STRING_FORMATS: &[&str] = &["date-time", "time", "date", "duration", "email", "hostname", "ipv4", "ipv6", "uuid"];

/// A dict path (`JsonPathGuide`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Guide {
    Key(String),
    Index(usize),
}

pub type JsonPath = Vec<Guide>;

/// `get_dict_paths_with_key`: every dict (depth-first, document order) that
/// holds `key`.
#[must_use]
pub fn paths_with_key(data: &Value, key: &str) -> Vec<JsonPath> {
    fn walk(v: &Value, key: &str, cur: &mut JsonPath, out: &mut Vec<JsonPath>) {
        match v {
            Value::Object(m) => {
                if m.contains_key(key) {
                    out.push(cur.clone());
                }
                for (k, child) in m {
                    cur.push(Guide::Key(k.clone()));
                    walk(child, key, cur, out);
                    cur.pop();
                }
            }
            Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    cur.push(Guide::Index(i));
                    walk(child, key, cur, out);
                    cur.pop();
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(data, key, &mut Vec::new(), &mut out);
    out
}

/// `get_dict_at_path`.
#[must_use]
pub fn at_path<'a>(data: &'a Value, path: &[Guide]) -> Option<&'a Value> {
    let mut cur = data;
    for g in path {
        cur = match g {
            Guide::Key(k) => cur.get(k)?,
            Guide::Index(i) => cur.get(*i)?,
        };
    }
    Some(cur)
}

pub fn at_path_mut<'a>(data: &'a mut Value, path: &[Guide]) -> Option<&'a mut Value> {
    let mut cur = data;
    for g in path {
        cur = match g {
            Guide::Key(k) => cur.get_mut(k)?,
            Guide::Index(i) => cur.get_mut(*i)?,
        };
    }
    Some(cur)
}

/// `remove_fields_from_schema`.
#[must_use]
pub fn remove_fields_from_schema(schema: &Value, fields: &[&str]) -> Value {
    let mut schema = schema.clone();
    for path in paths_with_key(&schema, "properties") {
        if let Some(Value::Object(props)) = at_path_mut(&mut schema, &path).and_then(|p| p.get_mut("properties")) {
            for f in fields {
                props.shift_remove(*f);
            }
        }
    }
    for path in paths_with_key(&schema, "required") {
        if let Some(Value::Array(req)) = at_path_mut(&mut schema, &path).and_then(|p| p.get_mut("required")) {
            req.retain(|r| !r.as_str().is_some_and(|s| fields.contains(&s)));
        }
    }
    schema
}

/// `add_field_in_schema(schema, {name: field_schema}, required)`.
#[must_use]
pub fn add_field_in_schema(schema: &Value, name: &str, field_schema: Value, required: bool) -> Value {
    let mut updated = schema.clone();
    let Value::Object(root) = &mut updated else { return updated };
    if !root.get("properties").is_some_and(Value::is_object) {
        root.insert("properties".into(), Value::Object(Map::new()));
    }
    if let Some(Value::Object(props)) = root.get_mut("properties") {
        props.insert(name.into(), field_schema);
    }
    let mut existing: Vec<Value> = match root.get("required") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    if required {
        if !existing.iter().any(|v| v.as_str() == Some(name)) {
            existing.push(Value::String(name.into()));
        }
    } else {
        existing.retain(|v| v.as_str() != Some(name));
    }
    if existing.is_empty() {
        root.shift_remove("required");
    } else {
        root.insert("required".into(), Value::Array(existing));
    }
    updated
}

fn is_array_type(t: Option<&Value>) -> bool {
    match t {
        Some(Value::String(s)) => s == "array",
        Some(Value::Array(a)) => a.iter().any(|v| v.as_str() == Some("array")),
        _ => false,
    }
}

/// `ensure_array_schemas_have_items`.
#[must_use]
pub fn ensure_array_schemas_have_items(schema: &Value) -> Value {
    fn ensure(node: &mut Value) {
        match node {
            Value::Object(m) => {
                if is_array_type(m.get("type")) && !m.contains_key("items") {
                    m.insert("items".into(), json!({"type": "string"}));
                }
                for (_, v) in m.iter_mut() {
                    ensure(v);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(ensure),
            _ => {}
        }
    }
    let mut out = schema.clone();
    ensure(&mut out);
    out
}

/// `resolve_ref` (`#/a/b` pointers into `root`).
#[must_use]
pub fn resolve_ref<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    let rest = reference.strip_prefix("#/")?;
    let mut cur = root;
    for part in rest.split('/') {
        cur = cur.get(part)?;
        if !cur.is_object() {
            return None;
        }
    }
    Some(cur)
}

/// `ensure_strict_json_schema` (OpenAI's strict-mode transform).
pub fn ensure_strict_json_schema(node: &mut Value, root: &Value) -> Result<(), String> {
    let Value::Object(m) = node else { return Err(format!("Expected {node} to be a dictionary")) };
    for defs_key in ["$defs", "definitions"] {
        if let Some(Value::Object(defs)) = m.get_mut(defs_key) {
            for (_, d) in defs.iter_mut() {
                ensure_strict_json_schema(d, root)?;
            }
        }
    }
    let typ = m.get("type").cloned();
    if typ.as_ref().and_then(Value::as_str) == Some("object") && !m.contains_key("additionalProperties") {
        m.insert("additionalProperties".into(), Value::Bool(false));
    }
    if let Some(Value::Object(props)) = m.get_mut("properties") {
        let keys: Vec<Value> = props.keys().map(|k| Value::String(k.clone())).collect();
        for (_, p) in props.iter_mut() {
            ensure_strict_json_schema(p, root)?;
        }
        m.insert("required".into(), Value::Array(keys));
    }
    if m.get("items").is_some_and(Value::is_object) {
        if let Some(items) = m.get_mut("items") {
            ensure_strict_json_schema(items, root)?;
        }
    } else if typ.as_ref().and_then(Value::as_str) == Some("array") {
        let first = match m.get("prefixItems") {
            Some(Value::Array(p)) if p.first().is_some_and(Value::is_object) => p.first().cloned(),
            _ => None,
        };
        if let Some(mut first) = first {
            ensure_strict_json_schema(&mut first, root)?;
            m.insert("items".into(), first);
            m.shift_remove("prefixItems");
        } else {
            m.insert("items".into(), json!({"type": "string"}));
        }
    }
    if let Some(Value::Array(variants)) = m.get_mut("anyOf") {
        for v in variants.iter_mut() {
            ensure_strict_json_schema(v, root)?;
        }
    }
    if let Some(Value::Array(all)) = m.get("allOf").cloned() {
        if all.len() == 1 {
            let mut only = all[0].clone();
            ensure_strict_json_schema(&mut only, root)?;
            if let Value::Object(o) = only {
                for (k, v) in o {
                    m.insert(k, v);
                }
            }
            m.shift_remove("allOf");
        } else {
            let mut all = all;
            for v in &mut all {
                ensure_strict_json_schema(v, root)?;
            }
            m.insert("allOf".into(), Value::Array(all));
        }
    }
    if typ.as_ref().and_then(Value::as_str) == Some("string")
        && let Some(f) = m.get("format")
        && !f.as_str().is_some_and(|f| SUPPORTED_STRING_FORMATS.contains(&f))
    {
        m.shift_remove("format");
    }
    if m.get("default").is_some_and(Value::is_null) {
        m.shift_remove("default");
    }
    if let Some(Value::String(r)) = m.get("$ref").cloned()
        && m.len() > 1
    {
        let resolved = resolve_ref(root, &r).ok_or_else(|| format!("Expected `$ref: {r}` to resolved to a dictionary"))?;
        let mut merged = resolved.as_object().cloned().unwrap_or_default();
        for (k, v) in m.iter() {
            merged.insert(k.clone(), v.clone());
        }
        // `json_schema.update({**resolved, **json_schema})` keeps the
        // existing keys in place and appends the resolved-only ones.
        let mut out = m.clone();
        for (k, v) in merged {
            out.insert(k, v);
        }
        out.shift_remove("$ref");
        *m = out;
        return ensure_strict_json_schema(node, root);
    }
    Ok(())
}

/// `prepare_schema_for_validation`.
#[must_use]
pub fn prepare_schema_for_validation(schema: &Value, strict: bool) -> Value {
    let mut prepared = schema.clone();
    if strict {
        let root = prepared.clone();
        let _ = ensure_strict_json_schema(&mut prepared, &root);
    }
    ensure_array_schemas_have_items(&prepared)
}

const SCHEMA_NAME_MAPS: &[&str] = &["properties", "patternProperties", "$defs", "definitions"];

/// `remove_string_length_limits`.
#[must_use]
pub fn remove_string_length_limits(schema: &Value) -> Value {
    fn strip(node: &Value, is_name_map: bool) -> Value {
        match node {
            Value::Array(a) => Value::Array(a.iter().map(|v| strip(v, false)).collect()),
            Value::Object(m) => {
                let mut out = Map::new();
                for (k, v) in m {
                    if !is_name_map && (k == "minLength" || k == "maxLength") && is_py_int(v) {
                        continue;
                    }
                    out.insert(k.clone(), strip(v, !is_name_map && SCHEMA_NAME_MAPS.contains(&k.as_str())));
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }
    strip(schema, false)
}

/// `isinstance(v, int)` for a JSON value (bools are ints in Python).
fn is_py_int(v: &Value) -> bool {
    matches!(v, Value::Bool(_)) || v.as_number().is_some_and(|n| !n.is_f64())
}

/// `truncate_text_on_word_boundary`.
#[must_use]
pub fn truncate_text_on_word_boundary(text: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return text.to_owned();
    }
    let head: String = chars[..=limit].iter().collect();
    let cut = if head.split_whitespace().count() > 1 {
        // `head.rsplit(None, 1)[0]`: drop the last word and the whitespace before it.
        let trimmed = head.trim_end_matches(char::is_whitespace);
        let idx = trimmed.rfind(char::is_whitespace).unwrap_or(0);
        trimmed[..idx].trim_end_matches(char::is_whitespace).to_owned()
    } else {
        String::new()
    };
    let prefix: String = chars[..limit].iter().collect();
    let cut = if cut.is_empty() || py_len(&cut) > limit { prefix.clone() } else { cut };
    let stripped = cut.trim_end_matches([' ', '\t', '\n', ',', ';', ':', '-', '–', '—']);
    if stripped.is_empty() { prefix } else { stripped.to_owned() }
}

fn value_matches_schema_type(value: &Value, node: &Value) -> bool {
    let Some(node) = node.as_object() else { return false };
    let Some(expected) = node.get("type") else {
        return if value.is_object() { node.contains_key("properties") } else { true };
    };
    let types: Vec<&str> = match expected {
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        Value::String(s) => vec![s.as_str()],
        _ => Vec::new(),
    };
    types.iter().any(|t| match *t {
        "string" => value.is_string(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "integer" => value.as_number().is_some_and(|n| !n.is_f64()),
        "number" => value.is_number(),
        _ => false,
    })
}

/// `clamp_strings_to_schema_max_length`.
#[must_use]
pub fn clamp_strings_to_schema_max_length(value: &Value, schema: &Value) -> Value {
    fn resolve<'a>(schema: &'a Value, mut node: &'a Value) -> Option<&'a Value> {
        let mut seen = 0;
        while let Some(r) = node.get("$ref").and_then(Value::as_str) {
            if seen >= 20 {
                break;
            }
            node = resolve_ref(schema, r)?;
            seen += 1;
        }
        Some(node)
    }
    fn clamp(item: &Value, node: &Value, schema: &Value) -> Value {
        let Some(node) = resolve(schema, node) else { return item.clone() };
        let Some(obj) = node.as_object() else { return item.clone() };
        for comb in ["anyOf", "oneOf"] {
            if let Some(Value::Array(branches)) = obj.get(comb) {
                for b in branches {
                    let Some(b) = resolve(schema, b) else { continue };
                    if value_matches_schema_type(item, b) {
                        return clamp(item, b, schema);
                    }
                }
            }
        }
        match item {
            Value::String(s) => match obj.get("maxLength").filter(|v| is_py_int(v)).and_then(Value::as_u64) {
                Some(limit) if py_len(s) > usize::try_from(limit).unwrap_or(usize::MAX) => {
                    Value::String(truncate_text_on_word_boundary(s, usize::try_from(limit).unwrap_or(usize::MAX)))
                }
                _ => item.clone(),
            },
            Value::Object(m) => {
                let Some(Value::Object(props)) = obj.get("properties") else { return item.clone() };
                Value::Object(
                    m.iter()
                        .map(|(k, v)| (k.clone(), props.get(k).map_or_else(|| v.clone(), |p| clamp(v, p, schema))))
                        .collect(),
                )
            }
            Value::Array(a) => {
                if let Some(items @ Value::Object(_)) = obj.get("items") {
                    return Value::Array(a.iter().map(|v| clamp(v, items, schema)).collect());
                }
                if let Some(Value::Array(prefix)) = obj.get("prefixItems") {
                    return Value::Array(
                        a.iter().enumerate().map(|(i, v)| prefix.get(i).map_or_else(|| v.clone(), |p| clamp(v, p, schema))).collect(),
                    );
                }
                item.clone()
            }
            _ => item.clone(),
        }
    }
    clamp(value, schema, schema)
}

/// `strip_code_fence_markers`.
#[must_use]
pub fn strip_code_fence_markers(value: &Value) -> Value {
    match value {
        Value::String(s) => {
            if !s.contains("```") && !s.contains("~~~") {
                return value.clone();
            }
            // `^[ \t]*(?:```|~~~)[^\n`]*$\n?` (MULTILINE)
            let mut out = String::with_capacity(s.len());
            for line in s.split_inclusive('\n') {
                let body = line.strip_suffix('\n').unwrap_or(line);
                let t = body.trim_start_matches([' ', '\t']);
                let is_fence =
                    (t.starts_with("```") && !t[3..].contains('`')) || (t.starts_with("~~~") && !t[3..].contains('`'));
                if !is_fence {
                    out.push_str(line);
                }
            }
            Value::String(out.trim_matches('\n').to_owned())
        }
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), strip_code_fence_markers(v))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(strip_code_fence_markers).collect()),
        other => other.clone(),
    }
}

fn table_header_key(cells: &[Value]) -> Option<Vec<String>> {
    cells
        .iter()
        .map(|c| {
            c.as_str().map(|s| {
                let cleaned: String = s.chars().filter(|ch| !matches!(ch, '*' | '_' | '`')).collect();
                py_casefold(&cleaned.split_whitespace().collect::<Vec<_>>().join(" "))
            })
        })
        .collect()
}

/// `drop_repeated_table_header_rows`.
#[must_use]
pub fn drop_repeated_table_header_rows(value: &Value) -> Value {
    match value {
        Value::Array(a) => Value::Array(a.iter().map(drop_repeated_table_header_rows).collect()),
        Value::Object(m) => {
            let mut result: Map<String, Value> = m.iter().map(|(k, v)| (k.clone(), drop_repeated_table_header_rows(v))).collect();
            if let (Some(Value::Array(columns)), Some(Value::Array(rows))) = (result.get("columns"), result.get("rows"))
                && rows.len() > 1
                && let Some(Value::Array(first)) = rows.first()
                && let Some(header) = table_header_key(columns)
                && header.iter().any(|h| !h.is_empty())
                && table_header_key(first).as_ref() == Some(&header)
            {
                let rest: Vec<Value> = rows[1..].to_vec();
                result.insert("rows".into(), Value::Array(rest));
            }
            Value::Object(result)
        }
        other => other.clone(),
    }
}

// ====================================================================== jsonschema

/// `format_json_path`.
fn format_json_path(path: &[Guide]) -> String {
    let mut out = String::from("$");
    for p in path {
        match p {
            Guide::Index(i) => {
                out.push('[');
                out.push_str(&i.to_string());
                out.push(']');
            }
            Guide::Key(k) => {
                out.push('.');
                out.push_str(k);
            }
        }
    }
    out
}

/// `get_schema_validation_errors(schema, instance, strict)`.
#[must_use]
pub fn get_schema_validation_errors(schema: &Value, instance: &Value, strict: bool) -> Vec<String> {
    let prepared = prepare_schema_for_validation(schema, strict);
    let mut formatted: Vec<(String, String)> = schema_errors(&prepared, instance).into_iter().map(|(p, m)| (format_json_path(&p), m)).collect();
    formatted.sort();
    formatted.into_iter().map(|(p, m)| format!("{p}: {m}")).collect()
}

/// `Draft202012Validator(schema).iter_errors(instance)`: the instance path
/// and message of each error, in jsonschema's order.
#[must_use]
pub fn schema_errors(schema: &Value, instance: &Value) -> Vec<(JsonPath, String)> {
    let mut errors = Vec::new();
    descend(schema, schema, instance, &mut Vec::new(), &mut errors);
    errors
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
    let mut errors = Vec::new();
    descend(root, schema, instance, &mut Vec::new(), &mut errors);
    errors.is_empty()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_match_jsonschema() {
        let schema = json!({
            "type": "object",
            "properties": {
                "a": {"type": "string", "minLength": 5},
                "b": {"type": "array", "items": {"$ref": "#/$defs/X"}, "minItems": 3},
                "c": {"type": "integer"},
            },
            "required": ["a", "z"],
            "$defs": {"X": {"type": "object", "properties": {"t": {"type": "string", "maxLength": 2}}}}
        });
        let errs = get_schema_validation_errors(&schema, &json!({"a": "ab", "b": [{"t": "long"}], "c": 1.5}), false);
        assert_eq!(
            errs,
            vec![
                "$: 'z' is a required property",
                "$.a: 'ab' is too short",
                "$.b: [{'t': 'long'}] is too short",
                "$.b[0].t: 'long' is too long",
                "$.c: 1.5 is not of type 'integer'",
            ]
        );
    }

    #[test]
    fn truncates_on_word_boundary() {
        assert_eq!(truncate_text_on_word_boundary("hello brave new world", 12), "hello brave");
        assert_eq!(truncate_text_on_word_boundary("abcdefghij", 4), "abcd");
        assert_eq!(truncate_text_on_word_boundary("short", 10), "short");
    }

    #[test]
    fn strips_fences() {
        assert_eq!(strip_code_fence_markers(&json!("```py\nx = 1\n```")), json!("x = 1"));
    }
}
