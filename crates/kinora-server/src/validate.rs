//! Request-body validation that reports errors exactly as FastAPI + pydantic v2
//! did (`loc`, `msg`, `type`), so clients and goldens see the same 422 bodies.
//!
//! Usage: parse the body with [`JsonBody`], then pull typed fields with
//! [`Fields`]; every rule failure is collected and returned together.

use axum::body::{Body, Bytes};
use axum::extract::{FromRequest, Request};
use axum::http::header::CONTENT_TYPE;
use http_body_util::Limited;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::error::{ApiError, FieldError};

/// A JSON object request body (FastAPI body model).
pub struct JsonBody(pub Map<String, Value>);

/// Any JSON request body (FastAPI `Body(...)` of `dict`/`list`).
pub struct JsonValue(pub Value);

fn decode(content_type: Option<&str>, bytes: &Bytes) -> Result<Value, ApiError> {
    if bytes.is_empty() {
        return Err(ApiError::Validation(vec![err(vec![json!("body")], "Field required", "missing")]));
    }
    let is_json = content_type
        .map(|c| c.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        // Without a type it could be another web site's request, which needs no permission.
        .is_some_and(|c| c == "application/json" || c.ends_with("+json"));
    if !is_json {
        return Err(ApiError::Validation(vec![err(
            vec![json!("body")],
            "Input should be a valid dictionary or object to extract fields from",
            "model_attributes_type",
        )]));
    }
    if too_many_values(bytes) {
        return Err(ApiError::raw(413, json!({ "detail": "Request body too large" })));
    }
    serde_json::from_slice(bytes).map_err(|e| {
        let text = String::from_utf8_lossy(bytes);
        let pos = char_offset(&text, e.line(), e.column());
        ApiError::Validation(vec![err(vec![json!("body"), json!(pos)], "JSON decode error", "json_invalid")])
    })
}

/// Python's `JSONDecodeError.pos` from serde's 1-based line/column.
fn char_offset(text: &str, line: usize, column: usize) -> usize {
    let mut offset = 0;
    for (i, l) in text.split('\n').enumerate() {
        if i + 1 == line {
            return offset + column.saturating_sub(1);
        }
        offset += l.chars().count() + 1;
    }
    offset
}

fn content_type(req: &Request) -> Option<String> {
    req.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(str::to_owned)
}

impl<S: Send + Sync> FromRequest<S> for JsonBody {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let ct = content_type(&req);
        let bytes = body_bytes(req, state).await?;
        match decode(ct.as_deref(), &bytes)? {
            Value::Object(m) => Ok(Self(m)),
            _ => Err(ApiError::Validation(vec![err(
                vec![json!("body")],
                "Input should be a valid dictionary or object to extract fields from",
                "model_attributes_type",
            )])),
        }
    }
}

impl<S: Send + Sync> FromRequest<S> for JsonValue {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let ct = content_type(&req);
        let bytes = body_bytes(req, state).await?;
        decode(ct.as_deref(), &bytes).map(Self)
    }
}

/// A body whose fields are all optional: an empty body reads as `{}`.
pub struct OptJsonBody(pub Map<String, Value>);

impl<S: Send + Sync> FromRequest<S> for OptJsonBody {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let ct = content_type(&req);
        let bytes = body_bytes(req, state).await?;
        if bytes.is_empty() {
            return Ok(Self(Map::new()));
        }
        match decode(ct.as_deref(), &bytes)? {
            Value::Object(m) => Ok(Self(m)),
            _ => Err(ApiError::Validation(vec![err(
                vec![json!("body")],
                "Input should be a valid dictionary or object to extract fields from",
                "model_attributes_type",
            )])),
        }
    }
}

/// Largest request body (nginx `client_max_body_size 110M` on `/api/v1`).
pub const MAX_BODY_BYTES: usize = 110 * 1024 * 1024;

/// nginx's `@request_entity_too_large` answer.
#[must_use]
pub fn too_large() -> ApiError {
    ApiError::raw(413, json!({ "detail": "File size must be less than 100MB." }))
}

/// Largest JSON body: whole decks, but no files. Parsed, JSON can take 60 times as much memory.
const MAX_JSON_BYTES: usize = 16 * 1024 * 1024;

/// Most values in a JSON body. 16 MB of a real deck have about as many, so this stops only bodies made of
/// tiny ones, such as `[0,0,…]`: each value takes up to some hundred bytes of memory, however short its text.
const MAX_JSON_VALUES: usize = 1_000_000;

/// Whether a JSON text has more than [`MAX_JSON_VALUES`] values, without parsing it.
#[must_use]
pub fn too_many_values(json: &[u8]) -> bool {
    let (mut values, mut text, mut escaped) = (0, false, false);
    for &b in json {
        if text {
            (escaped, text) = (b == b'\\' && !escaped, b != b'"' || escaped);
        } else {
            text = b == b'"';
            values += usize::from(matches!(b, b',' | b'[' | b'{'));
        }
    }
    values > MAX_JSON_VALUES
}

/// Largest body of settings and other short requests.
pub const MAX_SETTINGS_BYTES: usize = 1024 * 1024;

/// The body of a JSON request: at most [`MAX_JSON_BYTES`], or what the route allows if that is less.
async fn body_bytes<S: Send + Sync>(req: Request, state: &S) -> Result<Bytes, ApiError> {
    let req = req.map(|body| Body::new(Limited::new(body, MAX_JSON_BYTES)));
    Bytes::from_request(req, state).await.map_err(|e| {
        if e.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::raw(413, json!({ "detail": "Request body too large" }))
        } else {
            ApiError::Internal(e.into())
        }
    })
}

/// One part of a `multipart/form-data` body.
#[derive(Debug, Clone)]
pub struct Part {
    pub name: String,
    /// Set for file parts (Starlette's `UploadFile`).
    pub filename: Option<String>,
    pub content_type: Option<String>,
    pub data: Bytes,
}

/// A form body (FastAPI `File(...)`/`Form(...)` parameters), read whole.
/// A body that isn't `multipart/form-data` reads as an empty form, so every
/// required field is then reported missing, as FastAPI did.
#[derive(Debug, Default)]
pub struct Form {
    pub parts: Vec<Part>,
}

impl<S: Send + Sync> FromRequest<S> for Form {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let is_multipart = content_type(&req).is_some_and(|c| c.trim_start().to_ascii_lowercase().starts_with("multipart/form-data"));
        if !is_multipart {
            return Ok(Self::default());
        }
        let parse_error = || ApiError::http(400, "There was an error parsing the body");
        let mut multipart = axum::extract::Multipart::from_request(req, state).await.map_err(|_| parse_error())?;
        let mut parts = Vec::new();
        loop {
            let field = match multipart.next_field().await {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(e) if e.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE => return Err(too_large()),
                Err(_) => return Err(parse_error()),
            };
            let name = field.name().unwrap_or_default().to_owned();
            let filename = field.file_name().map(str::to_owned);
            let content_type = field.content_type().map(str::to_owned);
            let data = field.bytes().await.map_err(|e| {
                if e.status() == axum::http::StatusCode::PAYLOAD_TOO_LARGE { too_large() } else { parse_error() }
            })?;
            parts.push(Part { name, filename, content_type, data });
        }
        Ok(Self { parts })
    }
}

impl Form {
    /// File parts named `name`.
    pub fn files<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Part> + 'a {
        self.parts.iter().filter(move |p| p.name == name && p.filename.is_some())
    }

    /// The last text value named `name` (Starlette keeps the last).
    #[must_use]
    pub fn text(&self, name: &str) -> Option<String> {
        self.parts.iter().rev().find(|p| p.name == name && p.filename.is_none()).map(|p| String::from_utf8_lossy(&p.data).into_owned())
    }

    /// A required single `UploadFile` parameter: missing → 422 at `body/<name>`.
    pub fn required_file(&self, name: &str) -> Result<&Part, ApiError> {
        match self.parts.iter().rev().find(|p| p.name == name) {
            Some(p) if p.filename.is_some() => Ok(p),
            Some(_) => Err(param_error("body", name, &format!("Expected UploadFile, received: {}", "<class 'str'>"), "value_error")),
            None => Err(param_error("body", name, "Field required", "missing")),
        }
    }
}

fn err(loc: Vec<Value>, msg: &str, kind: &str) -> FieldError {
    FieldError { loc, msg: msg.to_owned(), kind: kind.to_owned() }
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 { format!("{n} {word}") } else { format!("{n} {word}s") }
}

/// Typed field access over a JSON object, collecting pydantic-style errors.
pub struct Fields<'a> {
    obj: &'a Map<String, Value>,
    loc: Vec<Value>,
    errors: Vec<FieldError>,
}

impl<'a> Fields<'a> {
    #[must_use]
    pub fn new(obj: &'a Map<String, Value>) -> Self {
        Self { obj, loc: vec![json!("body")], errors: Vec::new() }
    }

    fn at(&self, name: &str) -> Vec<Value> {
        let mut l = self.loc.clone();
        l.push(json!(name));
        l
    }

    pub fn push(&mut self, name: &str, msg: &str, kind: &str) {
        let loc = self.at(name);
        self.errors.push(err(loc, msg, kind));
    }

    /// An error at `body/<path...>` (for nested items such as list entries).
    pub fn push_path(&mut self, path: &[Value], msg: &str, kind: &str) {
        let mut loc = self.loc.clone();
        loc.extend_from_slice(path);
        self.errors.push(err(loc, msg, kind));
    }

    /// A model-level `value_error` (loc is the body itself).
    pub fn model_error(&mut self, msg: &str) {
        self.errors.push(err(self.loc.clone(), &format!("Value error, {msg}"), "value_error"));
    }

    /// Present and not null.
    fn present(&self, name: &str) -> Option<&'a Value> {
        self.obj.get(name).filter(|v| !v.is_null())
    }

    fn missing(&mut self, name: &str) {
        self.push(name, "Field required", "missing");
    }

    #[must_use]
    pub fn string(&mut self, name: &'static str) -> StrRule<'_, 'a> {
        StrRule { f: self, name, required: true, min: None, max: None, pattern: None }
    }

    #[must_use]
    pub fn int(&mut self, name: &'static str) -> IntRule<'_, 'a> {
        IntRule { f: self, name, default: None, optional: false, ge: None, le: None }
    }

    /// A boolean with pydantic's lax parsing (`Optional[bool]` when `default` is `None`).
    pub fn bool(&mut self, name: &'static str, default: Option<bool>) -> Option<bool> {
        let Some(v) = self.obj.get(name) else {
            if default.is_none() {
                self.missing(name);
            }
            return default;
        };
        match v {
            Value::Bool(b) => Some(*b),
            Value::Number(n) if n.as_f64() == Some(0.0) => Some(false),
            Value::Number(n) if n.as_f64() == Some(1.0) => Some(true),
            Value::String(s) => {
                let b = parse_bool(s);
                if b.is_none() {
                    self.push(name, "Input should be a valid boolean, unable to interpret input", "bool_parsing");
                }
                b
            }
            _ => {
                self.push(name, "Input should be a valid boolean", "bool_type");
                None
            }
        }
    }

    /// A string restricted to `choices` (an `Enum` when `kind` is `"enum"`, a
    /// `Literal` when it is `"literal_error"`). Absent → `default`.
    pub fn choice(&mut self, name: &'static str, choices: &[&str], kind: &str, default: &str) -> Option<String> {
        let Some(v) = self.obj.get(name) else { return Some(default.to_owned()) };
        if let Value::String(s) = v
            && choices.contains(&s.as_str())
        {
            return Some(s.clone());
        }
        self.push(name, &format!("Input should be {}", one_of(choices)), kind);
        None
    }

    /// An `Optional[List[str]]`.
    pub fn str_list(&mut self, name: &'static str) -> Option<Vec<String>> {
        self.list(name, |v| v.as_str().map(str::to_owned).ok_or(("Input should be a valid string", "string_type")))
    }

    /// An `Optional[List[int]]` (lax: integral floats and numeric strings).
    pub fn int_list(&mut self, name: &'static str) -> Option<Vec<i64>> {
        self.list(name, |v| match v {
            Value::Number(n) if n.is_i64() => Ok(n.as_i64().unwrap_or_default()),
            #[allow(clippy::cast_possible_truncation)]
            Value::Number(n) if n.as_f64().is_some_and(|f| f.fract() == 0.0) => Ok(n.as_f64().unwrap_or_default() as i64),
            Value::String(s) => s
                .trim()
                .parse()
                .map_err(|_| ("Input should be a valid integer, unable to parse string as an integer", "int_parsing")),
            Value::Bool(b) => Ok(i64::from(*b)),
            _ => Err(("Input should be a valid integer", "int_type")),
        })
    }

    fn list<T>(&mut self, name: &'static str, item: impl Fn(&Value) -> Result<T, (&'static str, &'static str)>) -> Option<Vec<T>> {
        let v = self.present(name)?;
        let Value::Array(items) = v else {
            self.push(name, "Input should be a valid list", "list_type");
            return None;
        };
        let mut out = Vec::with_capacity(items.len());
        let mut ok = true;
        for (i, x) in items.iter().enumerate() {
            match item(x) {
                Ok(t) => out.push(t),
                Err((msg, kind)) => {
                    let mut loc = self.at(name);
                    loc.push(json!(i));
                    self.errors.push(err(loc, msg, kind));
                    ok = false;
                }
            }
        }
        ok.then_some(out)
    }

    /// A raw value (present and not null).
    #[must_use]
    pub fn raw(&self, name: &str) -> Option<&'a Value> {
        self.present(name)
    }

    /// A required UUID field.
    pub fn uuid(&mut self, name: &'static str) -> Option<uuid::Uuid> {
        match self.obj.get(name) {
            None => {
                self.missing(name);
                None
            }
            Some(Value::String(s)) => match parse_uuid(s) {
                Ok(u) => Some(u),
                Err(e) => {
                    self.push(name, &format!("Input should be a valid UUID, {e}"), "uuid_parsing");
                    None
                }
            },
            Some(_) => {
                self.push(name, "UUID input should be a string, bytes or UUID object", "uuid_type");
                None
            }
        }
    }

    /// Fail with every collected error, or succeed.
    pub fn finish(self) -> Result<(), ApiError> {
        if self.errors.is_empty() { Ok(()) } else { Err(ApiError::Validation(self.errors)) }
    }
}

/// pydantic's lax string → bool table.
#[must_use]
pub fn parse_bool(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
        "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
        _ => None,
    }
}

/// `'a', 'b' or 'c'` as pydantic lists expected values.
#[must_use]
pub fn one_of(choices: &[&str]) -> String {
    let quoted: Vec<String> = choices.iter().map(|c| format!("'{c}'")).collect();
    match quoted.split_last() {
        None => String::new(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
    }
}

/// A 422 for one request parameter outside the body (`path`, `query`).
#[must_use]
pub fn param_error(place: &str, name: &str, msg: &str, kind: &str) -> ApiError {
    ApiError::Validation(vec![err(vec![json!(place), json!(name)], msg, kind)])
}

/// Query-string validation that, like FastAPI, reports every bad parameter
/// at once (in declaration order).
pub struct Query<'a> {
    q: &'a std::collections::HashMap<String, String>,
    errors: Vec<FieldError>,
}

impl<'a> Query<'a> {
    #[must_use]
    pub fn new(q: &'a std::collections::HashMap<String, String>) -> Self {
        Self { q, errors: Vec::new() }
    }

    fn fail(&mut self, name: &str, msg: &str, kind: &str) {
        self.errors.push(err(vec![json!("query"), json!(name)], msg, kind));
    }

    #[must_use]
    pub fn str(&self, name: &str) -> Option<String> {
        self.q.get(name).cloned()
    }

    /// An int with optional bounds; absent → `default`.
    pub fn int(&mut self, name: &str, default: i64, ge: Option<i64>, le: Option<i64>) -> i64 {
        let Some(raw) = self.q.get(name) else { return default };
        let Ok(n) = raw.trim().parse::<i64>() else {
            self.fail(name, "Input should be a valid integer, unable to parse string as an integer", "int_parsing");
            return default;
        };
        if let Some(ge) = ge.filter(|g| n < *g) {
            self.fail(name, &format!("Input should be greater than or equal to {ge}"), "greater_than_equal");
        } else if let Some(le) = le.filter(|l| n > *l) {
            self.fail(name, &format!("Input should be less than or equal to {le}"), "less_than_equal");
        }
        n
    }

    /// An `Optional[bool]`.
    pub fn bool(&mut self, name: &str) -> Option<bool> {
        let raw = self.q.get(name)?;
        let b = parse_bool(raw);
        if b.is_none() {
            self.fail(name, "Input should be a valid boolean, unable to interpret input", "bool_parsing");
        }
        b
    }

    /// A value from `choices` (`kind` is `"enum"` or `"literal_error"`).
    pub fn choice(&mut self, name: &str, choices: &[&str], kind: &str) -> Option<String> {
        let raw = self.q.get(name)?;
        if choices.contains(&raw.as_str()) {
            return Some(raw.clone());
        }
        self.fail(name, &format!("Input should be {}", one_of(choices)), kind);
        None
    }

    /// Record a custom error.
    pub fn error(&mut self, name: &str, msg: &str, kind: &str) {
        self.fail(name, msg, kind);
    }

    /// Fail with every collected error, or succeed.
    pub fn finish(self) -> Result<(), ApiError> {
        if self.errors.is_empty() { Ok(()) } else { Err(ApiError::Validation(self.errors)) }
    }
}

/// A UUID path parameter, with FastAPI's 422 on malformed input.
pub fn path_uuid(name: &str, raw: &str) -> Result<uuid::Uuid, ApiError> {
    parse_uuid(raw).map_err(|e| param_error("path", name, &format!("Input should be a valid UUID, {e}"), "uuid_parsing"))
}

/// pydantic's UUID parsing messages (from the `uuid` crate it wraps).
pub fn parse_uuid(s: &str) -> Result<uuid::Uuid, String> {
    uuid::Uuid::parse_str(s).map_err(|_| {
        let allowed = |c: char| c.is_ascii_hexdigit() || c == '-';
        if let Some((i, c)) = s.chars().enumerate().find(|(_, c)| !allowed(*c)) {
            format!("invalid character: found `{c}` at {}", i + 1)
        } else {
            let n = s.chars().filter(|c| *c != '-').count();
            if s.contains('-') {
                "invalid group count: expected 5, found 1".to_owned()
            } else {
                format!("invalid length: expected length 32 for simple format, found {n}")
            }
        }
    })
}

pub struct StrRule<'f, 'a> {
    f: &'f mut Fields<'a>,
    name: &'static str,
    required: bool,
    min: Option<usize>,
    max: Option<usize>,
    pattern: Option<&'static str>,
}

impl StrRule<'_, '_> {
    #[must_use]
    pub fn optional(mut self) -> Self {
        self.required = false;
        self
    }
    #[must_use]
    pub fn min(mut self, n: usize) -> Self {
        self.min = Some(n);
        self
    }
    #[must_use]
    pub fn max(mut self, n: usize) -> Self {
        self.max = Some(n);
        self
    }
    #[must_use]
    pub fn pattern(mut self, p: &'static str) -> Self {
        self.pattern = Some(p);
        self
    }

    /// The validated value (`None` when absent-and-optional or invalid).
    #[must_use]
    pub fn get(self) -> Option<String> {
        let name = self.name;
        let Some(v) = self.f.obj.get(name) else {
            if self.required {
                self.f.missing(name);
            }
            return None;
        };
        let Value::String(s) = v else {
            if v.is_null() && !self.required {
                return None;
            }
            self.f.push(name, "Input should be a valid string", "string_type");
            return None;
        };
        let len = s.chars().count();
        if let Some(min) = self.min.filter(|m| len < *m) {
            self.f.push(name, &format!("String should have at least {}", plural(min, "character")), "string_too_short");
            return None;
        }
        if let Some(max) = self.max.filter(|m| len > *m) {
            self.f.push(name, &format!("String should have at most {}", plural(max, "character")), "string_too_long");
            return None;
        }
        if let Some(p) = self.pattern
            && !Regex::new(p).is_ok_and(|re| re.is_match(s))
        {
            self.f.push(name, &format!("String should match pattern '{p}'"), "string_pattern_mismatch");
            return None;
        }
        Some(s.clone())
    }
}

pub struct IntRule<'f, 'a> {
    f: &'f mut Fields<'a>,
    name: &'static str,
    default: Option<i64>,
    optional: bool,
    ge: Option<i64>,
    le: Option<i64>,
}

impl IntRule<'_, '_> {
    #[must_use]
    pub fn default(mut self, d: i64) -> Self {
        self.default = Some(d);
        self
    }
    /// `Optional[int] = None`: absent or null is fine.
    #[must_use]
    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
    #[must_use]
    pub fn ge(mut self, n: i64) -> Self {
        self.ge = Some(n);
        self
    }
    #[must_use]
    pub fn le(mut self, n: i64) -> Self {
        self.le = Some(n);
        self
    }

    #[must_use]
    pub fn get(self) -> Option<i64> {
        let name = self.name;
        let v = match self.f.present(name) {
            None if self.optional => return None,
            None if self.f.obj.contains_key(name) => {
                self.f.push(name, "Input should be a valid integer", "int_type");
                return None;
            }
            None => {
                if self.default.is_none() {
                    self.f.missing(name);
                }
                return self.default;
            }
            Some(v) => v,
        };
        let n = match v {
            Value::Number(n) if n.is_i64() => n.as_i64(),
            #[allow(clippy::cast_possible_truncation)]
            Value::Number(n) => n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64),
            Value::String(s) => {
                let Ok(n) = s.trim().parse::<i64>() else {
                    self.f.push(name, "Input should be a valid integer, unable to parse string as an integer", "int_parsing");
                    return None;
                };
                Some(n)
            }
            Value::Bool(b) => Some(i64::from(*b)),
            _ => None,
        };
        let Some(n) = n else {
            self.f.push(name, "Input should be a valid integer", "int_type");
            return None;
        };
        if let Some(ge) = self.ge.filter(|g| n < *g) {
            self.f.push(name, &format!("Input should be greater than or equal to {ge}"), "greater_than_equal");
            return None;
        }
        if let Some(le) = self.le.filter(|l| n > *l) {
            self.f.push(name, &format!("Input should be less than or equal to {le}"), "less_than_equal");
            return None;
        }
        Some(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few bytes a value must not become a gigabyte of memory.
    #[test]
    fn values_are_counted() {
        let text = format!("[\"{}\\\"{}\"]", "[,{".repeat(MAX_JSON_VALUES), ",".repeat(9));
        assert!(!too_many_values(text.as_bytes()), "inside a text they are no values");
        assert!(!too_many_values(format!("[0{}]", ",0".repeat(MAX_JSON_VALUES - 1)).as_bytes()));
        for (one, times) in [("0,", 1), ("[],", 1), ("{\"\":0},", 1), ("\"\\\\\",", 1)] {
            let body = Bytes::from(format!("[{}0]", one.repeat(MAX_JSON_VALUES * times)));
            assert!(matches!(decode(Some("application/json"), &body), Err(ApiError::Raw { .. })), "{one}");
        }
    }

    #[test]
    fn reports_like_pydantic() {
        let body = json!({"username": "ad", "password": "short", "n": "x"});
        let obj = body.as_object().expect("object");
        let mut f = Fields::new(obj);
        let _ = f.string("username").min(3).max(128).pattern(r"^\S+$").get();
        let _ = f.string("password").min(8).get();
        let _ = f.int("n").get();
        let _ = f.string("label").get();
        let Err(ApiError::Validation(errs)) = f.finish() else { panic!("expected errors") };
        let kinds: Vec<_> = errs.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["string_too_short", "string_too_short", "int_parsing", "missing"]);
        assert_eq!(errs[0].msg, "String should have at least 3 characters");
    }

    #[test]
    fn uuid_errors() {
        assert_eq!(parse_uuid("${alice}").expect_err("invalid"), "invalid character: found `$` at 1");
    }
}
