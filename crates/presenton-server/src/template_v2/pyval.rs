//! A small pydantic v2 (lax, Python-mode) validator driven by the models'
//! own `model_json_schema()` output (`assets/llm_schemas.json`).
//!
//! The LLM retry prompts embed `ValidationError.errors(include_input=False)`
//! verbatim, so the error list (type, loc, msg, ctx, url, and their order)
//! must match pydantic exactly. Successful validation returns
//! `model_dump(mode="json")`: every field in declaration order, defaults
//! filled in, ints as ints and floats as floats.
//!
//! `model_validator`s cannot be derived from a schema; they are ported in
//! [`after_validator`] / [`before_validator`] keyed by the model title.

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::unused_self, clippy::single_match_else, clippy::redundant_guards, clippy::float_cmp, clippy::collapsible_match)]

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

static SCHEMAS: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("assets/llm_schemas.json")).expect("embedded llm_schemas.json"));

/// One of the embedded schemas by name (see `tools/template_v2/gen_assets.py`).
#[must_use]
pub fn schema(name: &str) -> &'static Value {
    SCHEMAS.get(name).unwrap_or_else(|| panic!("unknown embedded schema {name}"))
}

/// A pydantic `ValidationError`: the `errors(include_input=False)` list.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationError {
    pub errors: Vec<Value>,
    /// The model title (for `str(exc)`).
    pub title: String,
}

impl std::fmt::Display for ValidationError {
    /// `str(ValidationError)`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.errors.len();
        write!(f, "{n} validation error{} for {}", if n == 1 { "" } else { "s" }, self.title)?;
        for e in &self.errors {
            let loc: Vec<String> = e["loc"]
                .as_array()
                .map(|l| l.iter().map(|p| p.as_str().map_or_else(|| p.to_string(), str::to_owned)).collect())
                .unwrap_or_default();
            write!(f, "\n{}\n  {} [type={}]", loc.join("."), e["msg"].as_str().unwrap_or(""), e["type"].as_str().unwrap_or(""))?;
        }
        Ok(())
    }
}

/// `Model.model_validate(input).model_dump(mode="json")` for the embedded
/// schema `name`.
pub fn validate(name: &str, input: &Value) -> Result<Value, ValidationError> {
    let root = schema(name);
    let v = Validator { root };
    let mut errors = Vec::new();
    let out = v.node(root, input, &mut Vec::new(), &mut errors);
    let title = root.get("title").and_then(Value::as_str).unwrap_or(name).to_owned();
    match out {
        Some(value) if errors.is_empty() => Ok(value),
        _ => Err(ValidationError { errors, title }),
    }
}

type Loc = Vec<Value>;

fn error(kind: &str, loc: &Loc, msg: &str, ctx: Option<Value>) -> Value {
    let mut m = Map::new();
    m.insert("type".into(), json!(kind));
    m.insert("loc".into(), Value::Array(loc.clone()));
    m.insert("msg".into(), json!(msg));
    if let Some(ctx) = ctx {
        m.insert("ctx".into(), ctx);
    }
    m.insert("url".into(), json!(format!("https://errors.pydantic.dev/2.13/v/{kind}")));
    Value::Object(m)
}

/// `'a', 'b' or 'c'` (pydantic's expected-values list).
fn expected_list(values: &[Value]) -> String {
    let reprs: Vec<String> = values.iter().map(py_repr).collect();
    match reprs.len() {
        0 => String::new(),
        1 => reprs[0].clone(),
        n => format!("{} or {}", reprs[..n - 1].join(", "), reprs[n - 1]),
    }
}

fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => {
            if s.contains('\'') && !s.contains('"') {
                format!("\"{s}\"")
            } else {
                format!("'{}'", s.replace('\'', "\\'"))
            }
        }
        other => crate::llm::utils::py_str(other),
    }
}

fn plural(n: i64, word: &str) -> String {
    if n == 1 { format!("{n} {word}") } else { format!("{n} {word}s") }
}

static REGEX_CACHE: LazyLock<std::sync::Mutex<std::collections::HashMap<String, Regex>>> = LazyLock::new(Default::default);

fn pattern_matches(pattern: &str, s: &str) -> bool {
    let mut cache = REGEX_CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let re = cache.entry(pattern.to_owned()).or_insert_with(|| Regex::new(pattern).unwrap_or_else(|_| Regex::new("$^").expect("regex")));
    // pydantic uses `re.search` semantics for `pattern`.
    re.is_match(s)
}

struct Validator<'a> {
    root: &'a Value,
}

impl<'a> Validator<'a> {
    fn resolve(&self, schema: &'a Value) -> &'a Value {
        match schema.get("$ref").and_then(Value::as_str) {
            Some(r) => {
                let name = r.trim_start_matches("#/$defs/");
                self.root.get("$defs").and_then(|d| d.get(name)).unwrap_or(&Value::Null)
            }
            None => schema,
        }
    }

    /// Validates `input` against `schema`; pushes errors and returns the
    /// dumped value (or `None` when it failed).
    fn node(&self, schema: &'a Value, input: &Value, loc: &mut Loc, errors: &mut Vec<Value>) -> Option<Value> {
        let is_ref = schema.get("$ref").is_some();
        let schema = self.resolve(schema);
        if let Some(alternatives) = schema.get("anyOf").and_then(Value::as_array) {
            return self.any_of(alternatives, input, loc, errors);
        }
        if let (Some(options), Some(disc)) = (schema.get("oneOf").and_then(Value::as_array), schema.get("discriminator")) {
            return self.tagged_union(options, disc, input, loc, errors);
        }
        if schema.get("properties").is_some() {
            return self.model(schema, input, loc, errors);
        }
        if let Some(c) = schema.get("const") {
            return self.literal(std::slice::from_ref(c), input, loc, errors);
        }
        if let Some(values) = schema.get("enum").and_then(Value::as_array) {
            // A referenced `$defs` entry is a Python `Enum` class; an inline
            // enum is a `Literal`.
            if is_ref {
                return self.enum_(values, input, loc, errors);
            }
            return self.literal(values, input, loc, errors);
        }
        match schema.get("type").and_then(Value::as_str) {
            Some("string") => self.string(schema, input, loc, errors),
            Some("integer") => self.integer(schema, input, loc, errors),
            Some("number") => self.number(schema, input, loc, errors),
            Some("boolean") => self.boolean(input, loc, errors),
            Some("array") => self.array(schema, input, loc, errors),
            Some("null") => {
                if input.is_null() {
                    Some(Value::Null)
                } else {
                    errors.push(error("none_required", loc, "Input should be None", None));
                    None
                }
            }
            _ => Some(input.clone()),
        }
    }

    fn any_of(&self, alternatives: &'a [Value], input: &Value, loc: &mut Loc, errors: &mut Vec<Value>) -> Option<Value> {
        let nullable = alternatives.iter().any(|a| a.get("type").and_then(Value::as_str) == Some("null"));
        let members: Vec<&Value> = alternatives.iter().filter(|a| a.get("type").and_then(Value::as_str) != Some("null")).collect();
        if nullable && input.is_null() {
            return Some(Value::Null);
        }
        if members.len() == 1 {
            return self.node(members[0], input, loc, errors);
        }
        // Smart union: first member that validates wins; otherwise every
        // member's errors, tagged with the member label.
        let mut collected = Vec::new();
        for member in &members {
            let mut member_errors = Vec::new();
            let label = self.union_label(member);
            loc.push(json!(label));
            let out = self.node(member, input, loc, &mut member_errors);
            loc.pop();
            if member_errors.is_empty()
                && let Some(out) = out
            {
                return Some(out);
            }
            collected.extend(member_errors);
        }
        errors.extend(collected);
        None
    }

    fn union_label(&self, member: &Value) -> String {
        if let Some(r) = member.get("$ref").and_then(Value::as_str) {
            return r.trim_start_matches("#/$defs/").to_owned();
        }
        match member.get("type").and_then(Value::as_str) {
            Some("string") => "str".into(),
            Some("integer") => "int".into(),
            Some("number") => "float".into(),
            Some("boolean") => "bool".into(),
            Some("array") => "list".into(),
            Some(other) => other.into(),
            None => "any".into(),
        }
    }

    fn tagged_union(&self, options: &'a [Value], disc: &Value, input: &Value, loc: &mut Loc, errors: &mut Vec<Value>) -> Option<Value> {
        let prop = disc.get("propertyName").and_then(Value::as_str).unwrap_or("type");
        let tags: Vec<(Value, &'a Value)> = options
            .iter()
            .filter_map(|o| {
                let def = self.resolve(o);
                let tag = def.get("properties")?.get(prop)?.get("const")?.clone();
                Some((tag, o))
            })
            .collect();
        let Some(obj) = input.as_object() else {
            errors.push(error(
                "model_attributes_type",
                loc,
                "Input should be a valid dictionary or object to extract fields from",
                None,
            ));
            return None;
        };
        let Some(tag) = obj.get(prop) else {
            errors.push(error(
                "union_tag_not_found",
                loc,
                &format!("Unable to extract tag using discriminator '{prop}'"),
                Some(json!({"discriminator": format!("'{prop}'")})),
            ));
            return None;
        };
        let Some((tag_value, option)) = tags.iter().find(|(t, _)| t == tag) else {
            let expected = tags.iter().map(|(t, _)| py_repr(t)).collect::<Vec<_>>().join(", ");
            let tag_str = crate::llm::utils::py_str(tag);
            errors.push(error(
                "union_tag_invalid",
                loc,
                &format!("Input tag '{tag_str}' found using '{prop}' does not match any of the expected tags: {expected}"),
                Some(json!({"discriminator": format!("'{prop}'"), "tag": tag_str, "expected_tags": expected})),
            ));
            return None;
        };
        loc.push(json!(crate::llm::utils::py_str(tag_value)));
        let out = self.node(option, input, loc, errors);
        loc.pop();
        out
    }

    fn model(&self, schema: &'a Value, input: &Value, loc: &mut Loc, errors: &mut Vec<Value>) -> Option<Value> {
        let title = schema.get("title").and_then(Value::as_str).unwrap_or("Model");
        let upgraded;
        let input = match before_validator(title, input) {
            Some(v) => {
                upgraded = v;
                &upgraded
            }
            None => input,
        };
        let Some(obj) = input.as_object() else {
            errors.push(error(
                "model_type",
                loc,
                &format!("Input should be a valid dictionary or instance of {title}"),
                Some(json!({"class_name": title})),
            ));
            return None;
        };
        let empty = Map::new();
        let properties = schema.get("properties").and_then(Value::as_object).unwrap_or(&empty);
        let required: HashSet<&str> =
            schema.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let before = errors.len();
        let mut out = Map::new();
        for (name, field) in properties {
            loc.push(json!(name));
            match obj.get(name) {
                Some(value) => {
                    if let Some(v) = self.node(field, value, loc, errors) {
                        out.insert(name.clone(), v);
                    }
                }
                None if required.contains(name.as_str()) => {
                    errors.push(error("missing", loc, "Field required", None));
                }
                None => {
                    let default = field.get("default").cloned().unwrap_or_else(|| {
                        // `default_factory=list` leaves no `default` in the schema.
                        let resolved = self.resolve(field);
                        if resolved.get("type").and_then(Value::as_str) == Some("array") { json!([]) } else { Value::Null }
                    });
                    out.insert(name.clone(), default);
                }
            }
            loc.pop();
        }
        if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
            for key in obj.keys() {
                if !properties.contains_key(key) {
                    loc.push(json!(key));
                    errors.push(error("extra_forbidden", loc, "Extra inputs are not permitted", None));
                    loc.pop();
                }
            }
        }
        if errors.len() > before {
            return None;
        }
        let value = Value::Object(out);
        if let Err(msg) = after_validator(title, &value) {
            errors.push(error("value_error", loc, &format!("Value error, {msg}"), Some(json!({"error": msg}))));
            return None;
        }
        Some(value)
    }

    fn literal(&self, values: &[Value], input: &Value, loc: &Loc, errors: &mut Vec<Value>) -> Option<Value> {
        if values.iter().any(|v| v == input) {
            return Some(input.clone());
        }
        let expected = expected_list(values);
        errors.push(error("literal_error", loc, &format!("Input should be {expected}"), Some(json!({"expected": expected}))));
        None
    }

    fn enum_(&self, values: &[Value], input: &Value, loc: &Loc, errors: &mut Vec<Value>) -> Option<Value> {
        if values.iter().any(|v| v == input) {
            return Some(input.clone());
        }
        let expected = expected_list(values);
        errors.push(error("enum", loc, &format!("Input should be {expected}"), Some(json!({"expected": expected}))));
        None
    }

    fn string(&self, schema: &Value, input: &Value, loc: &Loc, errors: &mut Vec<Value>) -> Option<Value> {
        let Some(s) = input.as_str() else {
            errors.push(error("string_type", loc, "Input should be a valid string", None));
            return None;
        };
        let len = super::pyutil::py_len(s);
        if let Some(min) = schema.get("minLength").and_then(Value::as_i64)
            && len < min
        {
            errors.push(error(
                "string_too_short",
                loc,
                &format!("String should have at least {}", plural(min, "character")),
                Some(json!({"min_length": min})),
            ));
            return None;
        }
        if let Some(max) = schema.get("maxLength").and_then(Value::as_i64)
            && len > max
        {
            errors.push(error(
                "string_too_long",
                loc,
                &format!("String should have at most {}", plural(max, "character")),
                Some(json!({"max_length": max})),
            ));
            return None;
        }
        if let Some(pattern) = schema.get("pattern").and_then(Value::as_str)
            && !pattern_matches(pattern, s)
        {
            errors.push(error(
                "string_pattern_mismatch",
                loc,
                &format!("String should match pattern '{pattern}'"),
                Some(json!({"pattern": pattern})),
            ));
            return None;
        }
        Some(json!(s))
    }

    fn integer(&self, schema: &Value, input: &Value, loc: &Loc, errors: &mut Vec<Value>) -> Option<Value> {
        let value: i64 = match input {
            Value::Bool(b) => i64::from(*b),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    i
                } else if let Some(f) = n.as_f64() {
                    if !f.is_finite() {
                        errors.push(error("finite_number", loc, "Input should be a finite number", None));
                        return None;
                    }
                    if f.fract() != 0.0 {
                        errors.push(error("int_from_float", loc, "Input should be a valid integer, got a number with a fractional part", None));
                        return None;
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let i = f as i64;
                    i
                } else {
                    errors.push(error("int_type", loc, "Input should be a valid integer", None));
                    return None;
                }
            }
            Value::String(s) => match parse_py_int(s) {
                Some(i) => i,
                None => {
                    errors.push(error("int_parsing", loc, "Input should be a valid integer, unable to parse string as an integer", None));
                    return None;
                }
            },
            _ => {
                errors.push(error("int_type", loc, "Input should be a valid integer", None));
                return None;
            }
        };
        #[allow(clippy::cast_precision_loss)]
        if !self.check_bounds(schema, value as f64, loc, errors) {
            return None;
        }
        Some(json!(value))
    }

    fn number(&self, schema: &Value, input: &Value, loc: &Loc, errors: &mut Vec<Value>) -> Option<Value> {
        let value: f64 = match input {
            Value::Bool(b) => f64::from(u8::from(*b)),
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::String(s) => match super::pyutil::py_strip(s).parse::<f64>() {
                Ok(f) => f,
                Err(_) => {
                    errors.push(error("float_parsing", loc, "Input should be a valid number, unable to parse string as a number", None));
                    return None;
                }
            },
            _ => {
                errors.push(error("float_type", loc, "Input should be a valid number", None));
                return None;
            }
        };
        if !self.check_bounds(schema, value, loc, errors) {
            return None;
        }
        Some(json!(value))
    }

    /// `le` / `ge` checks (pydantic order: le, lt, ge, gt).
    fn check_bounds(&self, schema: &Value, value: f64, loc: &Loc, errors: &mut Vec<Value>) -> bool {
        if let Some(max) = schema.get("maximum")
            && max.as_f64().is_some_and(|m| value > m)
        {
            let shown = crate::llm::utils::py_str(max);
            errors.push(error("less_than_equal", loc, &format!("Input should be less than or equal to {shown}"), Some(json!({"le": max}))));
            return false;
        }
        if let Some(min) = schema.get("minimum")
            && min.as_f64().is_some_and(|m| value < m)
        {
            let shown = crate::llm::utils::py_str(min);
            errors.push(error("greater_than_equal", loc, &format!("Input should be greater than or equal to {shown}"), Some(json!({"ge": min}))));
            return false;
        }
        true
    }

    fn boolean(&self, input: &Value, loc: &Loc, errors: &mut Vec<Value>) -> Option<Value> {
        let parsing = || error("bool_parsing", loc, "Input should be a valid boolean, unable to interpret input", None);
        match input {
            Value::Bool(b) => Some(json!(b)),
            Value::Number(n) if n.as_i64().is_some() => match n.as_i64() {
                Some(0) => Some(json!(false)),
                Some(1) => Some(json!(true)),
                _ => {
                    errors.push(parsing());
                    None
                }
            },
            Value::Number(n) => match n.as_f64() {
                Some(f) if f == 0.0 => Some(json!(false)),
                Some(f) if f == 1.0 => Some(json!(true)),
                _ => {
                    errors.push(error("bool_type", loc, "Input should be a valid boolean", None));
                    None
                }
            },
            Value::String(s) => match super::pyutil::py_strip(s).to_lowercase().as_str() {
                "0" | "off" | "f" | "false" | "n" | "no" => Some(json!(false)),
                "1" | "on" | "t" | "true" | "y" | "yes" => Some(json!(true)),
                _ => {
                    errors.push(parsing());
                    None
                }
            },
            _ => {
                errors.push(error("bool_type", loc, "Input should be a valid boolean", None));
                None
            }
        }
    }

    fn array(&self, schema: &'a Value, input: &Value, loc: &mut Loc, errors: &mut Vec<Value>) -> Option<Value> {
        let Some(items) = input.as_array() else {
            errors.push(error("list_type", loc, "Input should be a valid list", None));
            return None;
        };
        let actual = i64::try_from(items.len()).unwrap_or(i64::MAX);
        if let Some(max) = schema.get("maxItems").and_then(Value::as_i64)
            && actual > max
        {
            errors.push(error(
                "too_long",
                loc,
                &format!("List should have at most {} after validation, not {actual}", plural(max, "item")),
                Some(json!({"field_type": "List", "max_length": max, "actual_length": actual})),
            ));
            return None;
        }
        let item_schema = schema.get("items").unwrap_or(&Value::Null);
        let before = errors.len();
        let mut out = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            loc.push(json!(i));
            if let Some(v) = self.node(item_schema, item, loc, errors) {
                out.push(v);
            }
            loc.pop();
        }
        if errors.len() > before {
            return None;
        }
        if let Some(min) = schema.get("minItems").and_then(Value::as_i64)
            && actual < min
        {
            errors.push(error(
                "too_short",
                loc,
                &format!("List should have at least {} after validation, not {actual}", plural(min, "item")),
                Some(json!({"field_type": "List", "min_length": min, "actual_length": actual})),
            ));
            return None;
        }
        Some(Value::Array(out))
    }
}

/// pydantic's str → int parsing (surrounding whitespace, sign, `_`
/// separators between digits).
fn parse_py_int(s: &str) -> Option<i64> {
    let t = super::pyutil::py_strip(s);
    let (sign, digits) = match t.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, t.strip_prefix('+').unwrap_or(t)),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let clean: String = digits.chars().filter(|c| *c != '_').collect();
    if !clean.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    clean.parse::<i64>().ok().map(|v| v * sign)
}

fn ints(v: &Value) -> Vec<i64> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default()
}

fn unique<T: std::hash::Hash + Eq>(items: &[T]) -> bool {
    items.iter().collect::<HashSet<_>>().len() == items.len()
}

fn strs(v: &Value, key: &str) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|i| i.get(key).and_then(Value::as_str).map(str::to_owned)).collect()).unwrap_or_default()
}

/// `model_validator(mode="before")` ports.
fn before_validator(title: &str, input: &Value) -> Option<Value> {
    if title != "TextCapacityAdjustment" {
        return None;
    }
    // `_upgrade_legacy_direction_request`.
    let obj = input.as_object()?;
    if !obj.contains_key("expand") {
        return None;
    }
    let mut upgraded = obj.clone();
    let directions: HashSet<String> = match upgraded.shift_remove("expand") {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
        Some(Value::String(s)) => s.chars().map(String::from).collect(),
        _ => HashSet::new(),
    };
    let legacy_lines = match upgraded.shift_remove("max_lines") {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| {
            #[allow(clippy::cast_possible_truncation)]
            let i = f.trunc() as i64;
            i
        })).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(b),
        _ => 0,
    };
    let has = |d: &str| directions.contains(d);
    upgraded.insert("left_characters".into(), json!(if has("left") { 200 } else { 0 }));
    upgraded.insert("right_characters".into(), json!(if has("right") { 200 } else { 0 }));
    upgraded.insert("top_lines".into(), json!(if has("top") { legacy_lines } else { 0 }));
    upgraded.insert("bottom_lines".into(), json!(if has("bottom") { legacy_lines } else { 0 }));
    upgraded.insert("horizontal_alignment".into(), json!("preserve"));
    upgraded.insert("vertical_alignment".into(), json!("preserve"));
    Some(Value::Object(upgraded))
}

/// `model_validator(mode="after")` ports, run on the dumped model.
#[allow(clippy::too_many_lines)]
fn after_validator(title: &str, v: &Value) -> Result<(), String> {
    let err = |m: &str| Err(m.to_owned());
    match title {
        "SimilarComponents" => {
            let indices = ints(&v["indices"]);
            if indices.iter().any(|i| *i < 0) {
                return err("similar component indices must be non-negative");
            }
            if !unique(&indices) {
                return err("similar component indices must be unique");
            }
        }
        "SemanticComponentManifest" => {
            let indices = ints(&v["element_indices"]);
            if indices.iter().any(|i| *i < 0) {
                return err("component element indices must be non-negative");
            }
            if !unique(&indices) {
                return err("component element indices must be unique");
            }
            let Some(items) = v["repeated_items"].as_array() else { return Ok(()) };
            if items.len() < 2 {
                return err("repeated_items must contain at least two items");
            }
            if items.iter().any(|i| i.as_array().is_none_or(Vec::is_empty)) {
                return err("repeated_items cannot contain an empty item");
            }
            let repeated: Vec<i64> = items.iter().flat_map(ints).collect();
            let a: HashSet<i64> = repeated.iter().copied().collect();
            let b: HashSet<i64> = indices.iter().copied().collect();
            if !unique(&repeated) || a != b {
                return err("repeated_items must partition the component element indices");
            }
        }
        "SemanticSlideManifest" => {
            if !unique(&strs(&v["components"], "id")) {
                return err("semantic component ids must be unique");
            }
            if !unique(&strs(&v["annotations"], "path")) {
                return err("semantic annotation paths must be unique");
            }
        }
        "FlexibleFlowItemPlan" => {
            let indices = &v["indices"];
            let flow_id = &v["flow_id"];
            if indices.is_null() == flow_id.is_null() {
                return err("flow item must contain either indices or flow_id");
            }
            if !indices.is_null() {
                let list = ints(indices);
                if list.is_empty() {
                    return err("flow item indices cannot be empty");
                }
                if list.iter().any(|i| *i < 0) {
                    return err("flow item indices must be non-negative");
                }
                if !unique(&list) {
                    return err("flow item indices must be unique");
                }
            }
        }
        "FlexibleRegionPlan" => {
            let ids = strs(&v["flows"], "id");
            if !unique(&ids) {
                return err("flexible flow ids must be unique");
            }
            let root = v["root_flow_id"].as_str().unwrap_or("");
            if !ids.iter().any(|i| i == root) {
                return err("root_flow_id must reference a declared flow");
            }
        }
        "FlexibleSlidePlan" => {
            if !unique(&strs(&v["regions"], "component_id")) {
                return err("a component can contain at most one flexible region");
            }
        }
        "TextCapacityAdjustment" => {
            let growth = ["left_characters", "right_characters", "top_lines", "bottom_lines"].iter().any(|k| v[*k].as_i64().unwrap_or(0) != 0);
            let alignment = v["horizontal_alignment"] != "preserve" || v["vertical_alignment"] != "preserve";
            if !growth && !alignment {
                return err("text capacity adjustment must request growth or alignment");
            }
        }
        "TextCapacityPlan" => {
            if !unique(&strs(&v["adjustments"], "path")) {
                return err("a text box can have at most one capacity adjustment");
            }
        }
        "VisualChartReplacement" => {
            let categories = v["categories"].as_array().map_or(0, Vec::len);
            let series = v["series"].as_array().cloned().unwrap_or_default();
            if series.iter().any(|s| s["values"].as_array().map_or(0, Vec::len) != categories) {
                return err("chart series values must match categories");
            }
            if matches!(v["chart_type"].as_str(), Some("pie" | "donut")) && series.len() != 1 {
                return err("pie and donut replacements must contain one series");
            }
        }
        "VisualInfographicItem" => {
            if ["icon", "heading", "description", "focus", "value"].iter().all(|k| v[*k].is_null()) {
                return err("infographic item must contain visible content");
            }
        }
        "VisualMetricInfographicData" => {
            let (min, max, value) = (v["min_value"].as_f64().unwrap_or(0.0), v["max_value"].as_f64().unwrap_or(0.0), v["value"].as_f64().unwrap_or(0.0));
            if max <= min {
                return err("max_value must be greater than min_value");
            }
            if !(min <= value && value <= max) {
                return err("metric value must fit its declared range");
            }
        }
        "VisualInfographicReplacement" => {
            if v["data"]["type"] != "metric" {
                return Ok(());
            }
            if !v["text_color"].is_null() {
                return err("metric infographic text_color must be null");
            }
            if v["colors"].as_array().map_or(0, Vec::len) > 8 {
                return err("metric infographic colors cannot exceed eight slots");
            }
        }
        "VisualTableReplacement" => {
            let columns = v["columns"].as_array().map_or(0, Vec::len);
            if v["rows"].as_array().is_some_and(|rows| rows.iter().any(|r| r.as_array().map_or(0, Vec::len) != columns)) {
                return err("table replacement rows must match columns");
            }
        }
        "VisualTextListReplacement" => {
            if v["marker"] == "none" && v["marker_gap"].as_f64().unwrap_or(0.0) != 0.0 {
                return err("an unmarked text list must have marker_gap=0");
            }
        }
        "VisualDataReplacementPlan" => {
            let replacements = v["replacements"].as_array().cloned().unwrap_or_default();
            let primary: Vec<String> = replacements.iter().filter_map(|r| r["path"].as_str().map(str::to_owned)).collect();
            if !unique(&primary) {
                return err("a visual region can have at most one replacement");
            }
            let mut paths: Vec<String> = Vec::new();
            for r in &replacements {
                let path = r["path"].as_str().unwrap_or("").to_owned();
                let consumed: Vec<String> = r["consumed_paths"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect()).unwrap_or_default();
                if consumed.contains(&path) {
                    return err("consumed_paths must not repeat the primary path");
                }
                if !unique(&consumed) {
                    return err("consumed_paths must be unique per replacement");
                }
                paths.push(path);
                paths.extend(consumed);
            }
            if !unique(&paths) {
                return err("visual replacements cannot consume the same source path");
            }
            for (index, path) in paths.iter().enumerate() {
                let prefix = format!("{path}.");
                if paths.iter().enumerate().any(|(other_index, other)| other_index != index && other.starts_with(&prefix)) {
                    return err("replacement regions cannot contain one another");
                }
            }
        }
        "SlideLayout" => {
            if !unique(&strs(&v["components"], "id")) {
                return err("component ids must be unique within a slide layout");
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_pydantic_fixtures() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../tests/fixtures/template_v2_pyval.json")).expect("fixtures");
        let mut failures = Vec::new();
        for case in &cases {
            let model = case["model"].as_str().expect("model");
            let got = validate(model, &case["input"]);
            let ok = match (&got, case.get("errors"), case.get("dump")) {
                (Err(e), Some(expected), _) => Value::Array(e.errors.clone()) == *expected,
                (Ok(d), _, Some(expected)) => d == expected,
                _ => false,
            };
            if !ok {
                failures.push(format!("{model} {}\n  got {:?}\n  want {}", case["input"], got.map_err(|e| Value::Array(e.errors)), case.get("errors").or(case.get("dump")).unwrap_or(&Value::Null)));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
