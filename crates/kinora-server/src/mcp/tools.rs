//! The MCP tools: fastmcp's OpenAPI tools for the allowlisted routes
//! (`MCP_*_ROUTE_MAPS`, renamed by `MCP_TOOL_NAMES`). A call is turned into
//! the HTTP request fastmcp's `RequestDirector` would build and dispatched
//! in-process through the application router, the way the old MCP process
//! called FastAPI on 127.0.0.1:8000.

use std::fmt::Write as _;
use std::sync::LazyLock;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Request};
use serde_json::{Map, Value, json};
use tower::ServiceExt;

use super::reason::reason_phrase;
use crate::py::{py_repr, py_repr_str, py_str};
use crate::pyjson::pydantic_json;
use crate::state::AppState;

/// One exposed route.
pub struct Tool {
    pub name: &'static str,
    method: Method,
    path: &'static str,
    path_params: &'static [&'static str],
    query_params: &'static [&'static str],
    /// Enabled by PRESENTATION_GENERATION_MODE.
    standard: bool,
    smart: bool,
}

/// In `tools/list` order (the OpenAPI document's path order).
static TOOLS: LazyLock<Vec<Tool>> = LazyLock::new(|| {
    let t = |name, method, path, path_params, query_params, standard, smart| Tool {
        name,
        method,
        path,
        path_params,
        query_params,
        standard,
        smart,
    };
    vec![
        t(
            "upload_files",
            Method::POST,
            "/api/v1/ppt/files/mcp-upload",
            &[],
            &[],
            true,
            true,
        ),
        t(
            "start_standard_presentation",
            Method::POST,
            "/api/v1/ppt/presentation/generate/async",
            &[],
            &[],
            true,
            false,
        ),
        t(
            "list_templates",
            Method::GET,
            "/api/v1/ppt/template/all",
            &[],
            &["page", "page_size", "default"],
            true,
            false,
        ),
        t(
            "upload_template_assets",
            Method::POST,
            "/api/v1/ppt/template/mcp-upload",
            &[],
            &[],
            true,
            false,
        ),
        t(
            "start_template_generation",
            Method::POST,
            "/api/v1/ppt/template/async",
            &[],
            &[],
            true,
            false,
        ),
        t(
            "get_job_status",
            Method::GET,
            "/api/v1/async-tasks/status/{id}",
            &["id"],
            &[],
            true,
            true,
        ),
        t(
            "start_smart_presentation",
            Method::POST,
            "/api/v2/ppt/presentation/generate/smart/async",
            &[],
            &[],
            false,
            true,
        ),
    ]
});

/// Tool definitions as fastmcp lists them, in its key order, for the
/// handshake transport and for 2026-07-28 single-exchange requests.
static DEFS_LEGACY: LazyLock<Vec<Value>> =
    LazyLock::new(|| load_defs(include_str!("tools_legacy.json")));
static DEFS_MODERN: LazyLock<Vec<Value>> =
    LazyLock::new(|| load_defs(include_str!("tools_modern.json")));

fn load_defs(text: &str) -> Vec<Value> {
    serde_json::from_str(text).unwrap_or_default()
}

/// `PRESENTATION_GENERATION_MODE`: `both` unless `standard` or `smart`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Both,
    Standard,
    Smart,
}

impl Mode {
    #[must_use]
    pub fn from_env() -> Self {
        match std::env::var("PRESENTATION_GENERATION_MODE")
            .unwrap_or_default()
            .trim()
            .to_lowercase()
            .as_str()
        {
            "standard" => Self::Standard,
            "smart" => Self::Smart,
            _ => Self::Both,
        }
    }

    fn enables(self, t: &Tool) -> bool {
        match self {
            Self::Both => true,
            Self::Standard => t.standard,
            Self::Smart => t.smart,
        }
    }
}

/// The enabled tool definitions.
#[must_use]
pub fn definitions(mode: Mode, modern: bool) -> Vec<Value> {
    let defs = if modern { &*DEFS_MODERN } else { &*DEFS_LEGACY };
    defs.iter()
        .filter(|d| {
            TOOLS
                .iter()
                .any(|t| Some(t.name) == d["name"].as_str() && mode.enables(t))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
pub(crate) fn find_for_test(name: &str) -> &'static Tool {
    find(Mode::Both, name).expect("tool")
}

fn find(mode: Mode, name: &str) -> Option<&'static Tool> {
    TOOLS.iter().find(|t| t.name == name && mode.enables(t))
}

/// Who the call runs as.
pub enum Caller {
    /// An internal session cookie for the API-key owner.
    Session(String),
    /// Auth disabled: the client's own `Authorization` header, if any.
    Passthrough,
}

/// A `CallToolResult`: content text, structured content, error flag.
pub struct CallResult {
    pub text: String,
    pub structured: Option<Value>,
    pub is_error: bool,
}

impl CallResult {
    fn error(name: &str, msg: &str) -> Self {
        Self {
            text: format!("Error calling tool {}: {msg}", py_repr_str(name)),
            structured: None,
            is_error: true,
        }
    }

    /// The result object (handshake transport key order).
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert(
            "content".into(),
            json!([{"text": self.text, "type": "text"}]),
        );
        m.insert("isError".into(), Value::Bool(self.is_error));
        if let Some(s) = &self.structured {
            m.insert("structuredContent".into(), s.clone());
        }
        Value::Object(m)
    }
}

/// Run `name` with `arguments` (fastmcp `OpenAPITool.run`).
pub async fn call(
    state: &AppState,
    mode: Mode,
    name: &str,
    arguments: &Map<String, Value>,
    incoming: &HeaderMap,
    caller: &Caller,
) -> CallResult {
    let Some(tool) = find(mode, name) else {
        return CallResult {
            text: format!("Unknown tool: {}", py_repr_str(name)),
            structured: None,
            is_error: true,
        };
    };
    let mut req = match build_request(tool, arguments, incoming, caller) {
        Ok(r) => r,
        Err(e) => {
            return CallResult::error(
                name,
                &format!(
                    "Error building request for {} {}: ValueError: {e}",
                    tool.method, tool.path
                ),
            );
        }
    };
    req.extensions_mut().insert(crate::auth::guard::Internal);
    let app = crate::routes::app(state.clone());
    let resp = match app.oneshot(req).await {
        Ok(r) => r,
        Err(e) => match e {},
    };
    let status = resp.status().as_u16();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    from_response(name, status, &bytes)
}

/// The tool result for an API response (`_raise_for_status`, then JSON
/// structured content or the raw text).
#[must_use]
pub fn from_response(name: &str, status: u16, bytes: &[u8]) -> CallResult {
    let parsed = serde_json::from_slice::<Value>(bytes);
    if !(200..300).contains(&status) {
        let mut msg = format!("HTTP error {status}: {}", reason_phrase(status));
        if let Ok(v) = &parsed {
            let _ = write!(msg, " - {}", py_repr(v));
        } else if !bytes.is_empty() {
            let _ = write!(msg, " - {}", String::from_utf8_lossy(bytes));
        }
        return CallResult::error(name, &msg);
    }
    match parsed {
        Ok(v) => {
            let structured = if v.is_object() {
                v
            } else {
                json!({ "result": v })
            };
            CallResult {
                text: pydantic_json(&structured),
                structured: Some(structured),
                is_error: false,
            }
        }
        Err(_) => CallResult {
            text: String::from_utf8_lossy(bytes).into_owned(),
            structured: None,
            is_error: false,
        },
    }
}

/// `get_http_headers()`'s default exclusions: never forwarded to the API.
const EXCLUDED: &[&str] = &[
    "host",
    "content-length",
    "content-type",
    "connection",
    "transfer-encoding",
    "upgrade",
    "te",
    "keep-alive",
    "expect",
    "accept",
    "authorization",
    "cookie",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "mcp-session-id",
];

/// Headers the API client sets itself, so the client's own are not copied.
const CLIENT_DEFAULTS: &[&str] = &["accept-encoding", "user-agent"];

pub(crate) fn build_request(
    tool: &Tool,
    args: &Map<String, Value>,
    incoming: &HeaderMap,
    caller: &Caller,
) -> Result<Request<Body>, String> {
    let mut path_values = Map::new();
    let mut query: Vec<(String, String)> = Vec::new();
    let mut body = Map::new();
    let body_props = body_properties(tool);
    for (k, v) in args {
        if v.is_null() {
            continue;
        }
        if tool.path_params.contains(&k.as_str()) {
            path_values.insert(k.clone(), v.clone());
        } else if tool.query_params.contains(&k.as_str()) {
            push_query(&mut query, k, v);
        } else if body_props.iter().any(|p| p == k) {
            body.insert(k.clone(), v.clone());
        }
    }
    let path = build_path(tool.path, &path_values)?;
    let mut uri = path;
    if !query.is_empty() {
        let q: Vec<String> = query
            .iter()
            .map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v)))
            .collect();
        uri = format!("{uri}?{}", q.join("&"));
    }
    let mut b = Request::builder().method(tool.method.clone()).uri(uri);
    let headers = b.headers_mut().ok_or("invalid request")?;
    headers.insert("accept", HeaderValue::from_static("*/*"));
    let content = if body.is_empty() {
        if tool.method == Method::POST {
            headers.insert("content-length", HeaderValue::from_static("0"));
        }
        Vec::new()
    } else {
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        serde_json::to_vec(&Value::Object(body)).map_err(|e| e.to_string())?
    };
    for (k, v) in incoming {
        let name = k.as_str();
        if EXCLUDED.contains(&name) || CLIENT_DEFAULTS.contains(&name) || headers.contains_key(k) {
            continue;
        }
        headers.append(k.clone(), v.clone());
    }
    // `attach_request_auth_header`.
    headers.insert(
        crate::public_urls::MCP_REQUEST_HEADER,
        HeaderValue::from_static("1"),
    );
    if let Some(h) = incoming
        .get("x-forwarded-host")
        .or_else(|| incoming.get("host"))
    {
        headers.insert("x-forwarded-host", h.clone());
    }
    if let Some(p) = incoming.get("x-forwarded-proto") {
        headers.insert("x-forwarded-proto", p.clone());
    }
    match caller {
        Caller::Session(token) => {
            let cookie = format!("{}={token}", crate::auth::SESSION_COOKIE);
            headers.insert(
                "cookie",
                HeaderValue::from_str(&cookie).map_err(|e| e.to_string())?,
            );
        }
        Caller::Passthrough => {
            if let Some(a) = incoming.get("authorization") {
                headers.insert("authorization", a.clone());
            }
        }
    }
    b.body(Body::from(content)).map_err(|e| e.to_string())
}

/// Request-body properties: the tool's input properties that are not
/// path or query parameters (GET routes take no body).
fn body_properties(tool: &Tool) -> Vec<String> {
    if tool.method == Method::GET {
        return Vec::new();
    }
    DEFS_LEGACY
        .iter()
        .find(|d| d["name"] == tool.name)
        .and_then(|d| d["inputSchema"]["properties"].as_object())
        .map(|p| {
            p.keys()
                .filter(|k| {
                    !tool.path_params.contains(&k.as_str())
                        && !tool.query_params.contains(&k.as_str())
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// httpx's `primitive_value_to_str`, applied per list item (form, explode).
fn push_query(out: &mut Vec<(String, String)>, key: &str, v: &Value) {
    let scalar = |v: &Value| match v {
        Value::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        Value::Null => String::new(),
        other => py_str(other),
    };
    match v {
        Value::Array(items) => {
            for item in items {
                out.push((key.to_owned(), scalar(item)));
            }
        }
        Value::Object(m) => {
            for (k, x) in m {
                out.push((k.clone(), scalar(x)));
            }
        }
        other => out.push((key.to_owned(), scalar(other))),
    }
}

fn form_encode(s: &str) -> String {
    const SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    percent_encoding::utf8_percent_encode(s, SET).to_string()
}

/// `RequestDirector._build_url`: substitute and quote path parameters,
/// refusing dot segments.
fn build_path(template: &str, values: &Map<String, Value>) -> Result<String, String> {
    // `quote(safe="")`, plus `.`: unreserved characters but dots stay literal.
    const QUOTE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'~');
    let mut missing = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let Some(end) = rest[start..].find('}') else {
            break;
        };
        let name = &rest[start + 1..start + end];
        if !values.contains_key(name) && !missing.contains(&name) {
            missing.push(name);
        }
        rest = &rest[start + end + 1..];
    }
    if !missing.is_empty() {
        let names: Vec<String> = missing.iter().map(|n| py_repr_str(n)).collect();
        return Err(format!(
            "Missing required path parameters: {{{}}}",
            names.join(", ")
        ));
    }
    let mut out = template.to_owned();
    for (name, value) in values {
        let placeholder = format!("{{{name}}}");
        if !out.contains(&placeholder) {
            continue;
        }
        let raw = py_str(value);
        let mut decoded = raw.clone();
        let mut settled = false;
        for _ in 0..32 {
            if decoded
                .replace('\\', "/")
                .split('/')
                .any(|p| p == "." || p == "..")
            {
                return Err(format!(
                    "Path parameter {} cannot contain dot segments",
                    py_repr_str(name)
                ));
            }
            let expanded = percent_encoding::percent_decode_str(&decoded)
                .decode_utf8_lossy()
                .into_owned();
            if expanded == decoded {
                settled = true;
                break;
            }
            decoded = expanded;
        }
        if !settled {
            return Err(format!(
                "Path parameter {} has too many encoding layers",
                py_repr_str(name)
            ));
        }
        let safe = percent_encoding::utf8_percent_encode(&raw, QUOTE).to_string();
        out = out.replace(&placeholder, &safe);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_quoting_and_dot_segments() {
        let mut v = Map::new();
        v.insert("id".into(), json!("a/b c?d.e"));
        assert_eq!(
            build_path("/x/{id}", &v).as_deref(),
            Ok("/x/a%2Fb%20c%3Fd%2Ee")
        );
        v.insert("id".into(), json!("a/%2E%2E/b"));
        assert_eq!(
            build_path("/x/{id}", &v),
            Err("Path parameter 'id' cannot contain dot segments".into())
        );
        assert_eq!(
            build_path("/x/{id}", &Map::new()),
            Err("Missing required path parameters: {'id'}".into())
        );
    }

    #[test]
    fn definitions_follow_mode() {
        let names = |m| {
            definitions(m, false)
                .iter()
                .map(|d| d["name"].as_str().unwrap_or("").to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(Mode::Both).len(), 7);
        assert_eq!(
            names(Mode::Smart),
            ["upload_files", "get_job_status", "start_smart_presentation"]
        );
        assert!(!names(Mode::Standard).contains(&"start_smart_presentation".to_owned()));
    }
}
