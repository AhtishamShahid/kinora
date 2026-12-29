//! JSON-RPC envelope parsing as the upstream transport does it
//! (`pydantic_core.from_json` + the `JSONRPCMessage` union adapter),
//! including the text of its parse and validation errors.

use std::fmt::Write as _;

use serde_json::{Map, Value};

use crate::py::py_repr;





pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

/// One validated JSON-RPC message.
#[derive(Debug, Clone)]
pub enum Message {
    Request {
        id: Value,
        method: String,
        params: Option<Map<String, Value>>,
    },
    Notification,
    Response,
    Error,
}

/// `Parse error: ...` / `Validation error: ...` with the JSON-RPC code.
pub struct Rejection {
    pub code: i64,
    pub message: String,
}

/// Parse and validate a POST body.
pub fn parse(body: &[u8]) -> Result<Message, Rejection> {
    if crate::validate::too_many_values(body) {
        return Err(Rejection { code: PARSE_ERROR, message: "Parse error: too many values".into() });
    }
    let raw: Value = serde_json::from_slice(body).map_err(|e| Rejection {
        code: PARSE_ERROR,
        message: format!("Parse error: {}", parse_error_text(&e, body)),
    })?;
    validate(&raw).map_err(|message| Rejection {
        code: INVALID_PARAMS,
        message,
    })
}

/// serde_json's error text, reworded where jiter (pydantic's parser) says
/// something else.
fn parse_error_text(e: &serde_json::Error, body: &[u8]) -> String {
    let full = e.to_string();
    let (msg, pos) = full
        .rsplit_once(" at line ")
        .map_or((full.as_str(), ""), |(m, p)| (m, p));
    let msg = match msg {
        "expected ident" | "invalid value: expected value" => "expected value",
        "lone leading surrogate in hex escape" => "unexpected end of hex escape",
        m => m,
    };
    // jiter reports a premature end of a literal as "EOF while parsing a value".
    let msg = if msg == "expected value" && e.classify() == serde_json::error::Category::Eof {
        "EOF while parsing a value"
    } else {
        msg
    };
    if pos.is_empty() {
        let _ = body;
        return msg.to_owned();
    }
    format!("{msg} at line {pos}")
}

struct ErrLine {
    loc: String,
    msg: String,
    kind: &'static str,
    input: Value,
}

const MODELS: [&str; 4] = [
    "JSONRPCRequest",
    "JSONRPCNotification",
    "JSONRPCResponse",
    "JSONRPCError",
];

/// The `JSONRPCMessage` union: the valid member with the most fields set
/// (pydantic's smart mode), or the error text listing every member's errors.
fn validate(raw: &Value) -> Result<Message, String> {
    let mut errors = Vec::new();
    let Value::Object(obj) = raw else {
        for m in MODELS {
            errors.push(ErrLine {
                loc: m.into(),
                msg: format!("Input should be a valid dictionary or instance of {m}"),
                kind: "model_type",
                input: raw.clone(),
            });
        }
        return Err(render(&errors));
    };
    let fields: [&[&str]; 4] = [
        &["jsonrpc", "id", "method", "params"],
        &["jsonrpc", "method", "params"],
        &["jsonrpc", "id", "result"],
        &["jsonrpc", "id", "error"],
    ];
    let mut best: Option<(usize, usize)> = None;
    for (i, model) in MODELS.iter().enumerate() {
        let before = errors.len();
        for field in fields[i] {
            check_field(model, i, field, obj, raw, &mut errors);
        }
        if errors.len() == before {
            let set = fields[i].iter().filter(|f| obj.contains_key(**f)).count();
            if best.is_none_or(|(_, n)| set > n) {
                best = Some((i, set));
            }
        }
    }
    match best {
        Some((0, _)) => Ok(Message::Request {
            id: obj["id"].clone(),
            method: obj["method"].as_str().unwrap_or_default().to_owned(),
            params: obj.get("params").and_then(Value::as_object).cloned(),
        }),
        Some((1, _)) => Ok(Message::Notification),
        Some((2, _)) => Ok(Message::Response),
        Some(_) => Ok(Message::Error),
        None => Err(render(&errors)),
    }
}

fn check_field(
    model: &str,
    idx: usize,
    field: &str,
    obj: &Map<String, Value>,
    raw: &Value,
    errors: &mut Vec<ErrLine>,
) {
    let loc = format!("{model}.{field}");
    let Some(v) = obj.get(field) else {
        if field != "params" {
            errors.push(ErrLine {
                loc,
                msg: "Field required".into(),
                kind: "missing",
                input: raw.clone(),
            });
        }
        return;
    };
    match field {
        "jsonrpc" => {
            if v.as_str() != Some("2.0") {
                errors.push(ErrLine {
                    loc,
                    msg: "Input should be '2.0'".into(),
                    kind: "literal_error",
                    input: v.clone(),
                });
            }
        }
        "id" => {
            let ok = v.is_string() || v.is_i64() || v.is_u64() || (idx == 3 && v.is_null());
            if !ok {
                errors.push(ErrLine {
                    loc: format!("{loc}.int"),
                    msg: "Input should be a valid integer".into(),
                    kind: "int_type",
                    input: v.clone(),
                });
                errors.push(ErrLine {
                    loc: format!("{loc}.str"),
                    msg: "Input should be a valid string".into(),
                    kind: "string_type",
                    input: v.clone(),
                });
            }
        }
        "method" => {
            if !v.is_string() {
                errors.push(ErrLine {
                    loc,
                    msg: "Input should be a valid string".into(),
                    kind: "string_type",
                    input: v.clone(),
                });
            }
        }
        "params" | "result" => {
            if !(v.is_object() || (field == "params" && v.is_null())) {
                errors.push(ErrLine {
                    loc,
                    msg: "Input should be a valid dictionary".into(),
                    kind: "dict_type",
                    input: v.clone(),
                });
            }
        }
        _ => check_error_data(&loc, v, errors),
    }
}

fn check_error_data(loc: &str, v: &Value, errors: &mut Vec<ErrLine>) {
    let Value::Object(m) = v else {
        errors.push(ErrLine {
            loc: loc.into(),
            msg: "Input should be a valid dictionary or instance of ErrorData".into(),
            kind: "model_type",
            input: v.clone(),
        });
        return;
    };
    let code_loc = format!("{loc}.code");
    match m.get("code") {
        None => errors.push(ErrLine {
            loc: code_loc,
            msg: "Field required".into(),
            kind: "missing",
            input: v.clone(),
        }),
        Some(c) => {
            if let Some((msg, kind)) = lax_int_error(c) {
                errors.push(ErrLine {
                    loc: code_loc,
                    msg: msg.into(),
                    kind,
                    input: c.clone(),
                });
            }
        }
    }
    let msg_loc = format!("{loc}.message");
    match m.get("message") {
        None => errors.push(ErrLine {
            loc: msg_loc,
            msg: "Field required".into(),
            kind: "missing",
            input: v.clone(),
        }),
        Some(s) if !s.is_string() => {
            errors.push(ErrLine {
                loc: msg_loc,
                msg: "Input should be a valid string".into(),
                kind: "string_type",
                input: s.clone(),
            });
        }
        Some(_) => {}
    }
}

/// pydantic lax `int` validation of a `json.loads` value.
fn lax_int_error(v: &Value) -> Option<(&'static str, &'static str)> {
    match v {
        Value::Bool(_) => None,
        Value::Number(n) if n.is_i64() || n.is_u64() => None,
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.5);
            if f.fract() == 0.0 {
                None
            } else {
                Some((
                    "Input should be a valid integer, got a number with a fractional part",
                    "int_from_float",
                ))
            }
        }
        Value::String(s) => {
            let t = s.trim().replace('_', "");
            if t.parse::<i128>().is_ok() {
                None
            } else {
                Some((
                    "Input should be a valid integer, unable to parse string as an integer",
                    "int_parsing",
                ))
            }
        }
        _ => Some(("Input should be a valid integer", "int_type")),
    }
}

fn input_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// pydantic shortens an `input_value` repr longer than 50 characters.
fn truncated_repr(v: &Value) -> String {
    let r = py_repr(v);
    let chars: Vec<char> = r.chars().collect();
    if chars.len() <= 50 {
        return r;
    }
    let head: String = chars[..25].iter().collect();
    let tail: String = chars[chars.len() - 24..].iter().collect();
    format!("{head}...{tail}")
}

fn render(errors: &[ErrLine]) -> String {
    let n = errors.len();
    let mut out = format!(
        "Validation error: {n} validation error{} for union[JSONRPCRequest,JSONRPCNotification,JSONRPCResponse,JSONRPCError]",
        if n == 1 { "" } else { "s" }
    );
    for e in errors {
        let _ = write!(
            out,
            "\n{}\n  {} [type={}, input_value={}, input_type={}]\n    For further information visit https://errors.pydantic.dev/2.13/v/{}",
            e.loc,
            e.msg,
            e.kind,
            truncated_repr(&e.input),
            input_type(&e.input),
            e.kind
        );
    }
    out
}
