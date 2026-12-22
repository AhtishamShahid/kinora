//! The keyless search members: each one's request and its mapping into
//! `SearchResult`s (`nimble.py`, `tavily.py`, `you_mcp.py`/`you.py`,
//! `exa_mcp.py`/`exa.py`, `parallel_mcp.py`/`parallel_search.py`,
//! `keenable.py`, over `_mcp.py` and `_http_base.py`).

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::http::{self, HTTPX_UA, Http, Reply, Request, Transport};
use super::pages::as_snippet;
use super::pyval::{self, PyErr, PyResult, dict, get, get_or, items, join, or, truthy};
use super::{Deadline, Kind, SearchResponse, SearchResult, WrError, request_timeout};

/// A member of `auto`'s keyless search chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Member {
    Nimble,
    Tavily,
    YouMcp,
    ExaMcp,
    ParallelMcp,
    Keenable,
}

impl Member {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nimble => "nimble",
            Self::Tavily => "tavily",
            Self::YouMcp => "you-mcp",
            Self::ExaMcp => "exa-mcp",
            Self::ParallelMcp => "parallel-mcp",
            Self::Keenable => "keenable",
        }
    }

    /// The static p90 latency the budget ledger prices the member at (`routing.pricing.attempt_p90`).
    pub const fn p90(self) -> Option<f64> {
        match self {
            Self::Nimble => Some(1.331),
            Self::Tavily => Some(3.991),
            Self::YouMcp => Some(1.418),
            Self::Keenable => Some(0.552),
            Self::ExaMcp | Self::ParallelMcp => None,
        }
    }
}

/// The headers the Stainless `nimble-python` 1.6.0 SDK sends.
pub fn nimble_headers(timeout: f64) -> Vec<(&'static str, String)> {
    vec![
        ("accept", "application/json".into()),
        ("content-type", "application/json".into()),
        ("user-agent", "AsyncNimble/Python 1.6.0".into()),
        ("x-stainless-lang", "python".into()),
        ("x-stainless-package-version", "1.6.0".into()),
        ("x-stainless-os", "Linux".into()),
        ("x-stainless-arch", "x64".into()),
        ("x-stainless-runtime", "CPython".into()),
        ("x-stainless-runtime-version", "3.11.18".into()),
        ("x-stainless-async", "async:asyncio".into()),
        ("x-client-source", "sdk".into()),
        ("x-stainless-retry-count", "0".into()),
        ("x-stainless-read-timeout", presenton_llm::pyjson::float_repr(timeout)),
    ]
}

/// The headers `tavily-python` 0.8.5's keyless async client sends.
pub fn tavily_headers() -> Vec<(&'static str, String)> {
    vec![
        ("accept", "*/*".into()),
        ("user-agent", HTTPX_UA.into()),
        ("content-type", "application/json".into()),
        ("x-tavily-access-mode", "keyless".into()),
        ("x-client-source", "tavily-python-keyless".into()),
    ]
}

/// `_wrapped`'s error for an exception raised while calling or mapping.
pub fn py_error(provider: &str, what: &str, e: PyErr) -> WrError {
    match e {
        PyErr::Local => WrError::provider(provider, format!("{what} failed: the answer had an unexpected shape"), Kind::Local, None),
        PyErr::Value => WrError::provider(provider, format!("{what} failed: the answer could not be read"), Kind::Upstream, None),
    }
}

/// `_wrapped`'s error for a transport failure.
pub fn transport_error(provider: &str, what: &str, t: &Transport) -> WrError {
    WrError::provider(provider, format!("{what} failed: {}", t.describe()), t.kind(), None)
}

/// The Stainless SDK's `APIStatusError` for a non-2xx answer, wrapped.
pub fn nimble_status_error(provider: &str, what: &str, reply: &Reply) -> WrError {
    let text = reply.text();
    let stripped = text.trim_matches(crate::generation::pyhtml::is_py_space);
    let body = match http::json_loads(stripped) {
        Ok(v) => format!("Error code: {} - {}", reply.status, pyval::py_str(&v)),
        Err(_) if stripped.is_empty() => format!("Error code: {}", reply.status),
        Err(_) => stripped.to_owned(),
    };
    let message = format!("{what} failed: {body}");
    let kind = http::classify(Some(reply.status), &format!("{message} {body}"), false, false);
    WrError::provider(provider, message, kind, Some(reply.status))
}

/// `_raise_for_status` / `_rpc_result`'s `ProviderError` for a non-2xx answer of an httpx backend.
pub fn httpx_status_error(provider: &str, reply: &Reply, url: &str) -> WrError {
    let message = format!("HTTP {}: {}", reply.status, reply.error_body());
    let original = http::status_error_text(reply.status, url);
    let kind = http::classify(Some(reply.status), &format!("{message} {original}"), false, false);
    WrError::provider(provider, message, kind, Some(reply.status))
}

/// Stainless `_process_response` then `model_to_dict`: the answer as a dict.
pub fn nimble_payload(reply: &Reply) -> PyResult<Map<String, Value>> {
    let value = if reply.media_type().ends_with("json") {
        http::json_loads_bytes(&reply.body)?
    } else {
        match http::json_loads_bytes(&reply.body) {
            Ok(v) => v,
            Err(_) => Value::String(reply.text()),
        }
    };
    py_dict(value)
}

/// `dict(value)` for what an SDK handed back.
fn py_dict(value: Value) -> PyResult<Map<String, Value>> {
    match value {
        Value::Object(m) => Ok(m),
        Value::String(s) if s.is_empty() => Ok(Map::new()),
        Value::String(_) => Err(PyErr::Value),
        Value::Array(items) => {
            let mut out = Map::new();
            for item in items {
                let pair: Vec<Value> = match item {
                    Value::Array(a) => a,
                    Value::String(s) => s.chars().map(|c| Value::String(c.to_string())).collect(),
                    Value::Object(o) => o.keys().map(|k| Value::String(k.clone())).collect(),
                    _ => return Err(PyErr::Local),
                };
                let [k, v] = <[Value; 2]>::try_from(pair).map_err(|_| PyErr::Value)?;
                match k {
                    Value::String(k) => {
                        out.insert(k, v);
                    }
                    Value::Array(_) | Value::Object(_) => return Err(PyErr::Local),
                    _ => {}
                }
            }
            Ok(out)
        }
        _ => Err(PyErr::Local),
    }
}

/// One member's `asearch`, before the deadline bounds it.
pub async fn call(http: &Http<'_>, member: Member, query: &str, max_results: usize, deadline: &Deadline) -> Result<SearchResponse, WrError> {
    match member {
        Member::Nimble => nimble(http, query, max_results, deadline).await,
        Member::Tavily => tavily(http, query, max_results, deadline).await,
        Member::YouMcp | Member::ExaMcp | Member::ParallelMcp => mcp(http, member, query, max_results, deadline).await,
        Member::Keenable => keenable(http, query, max_results, deadline).await,
    }
}

/// A result's fields as the mapping evaluated them; checked as pydantic's `SearchResult` would.
struct Fields<'v> {
    url: &'v Value,
    title: &'v Value,
    description: Value,
    content: &'v Value,
    score: &'v Value,
    published: &'v Value,
}

impl Fields<'_> {
    fn validated(&self) -> PyResult<SearchResult> {
        let r = SearchResult {
            url: pyval::str_field(self.url)?,
            title: pyval::str_field(self.title)?,
            description: pyval::str_field(&self.description)?,
            content: pyval::str_field(self.content)?,
        };
        pyval::lax_float(self.score)?;
        pyval::opt_str_field(self.published)?;
        Ok(r)
    }
}

static EMPTY: Value = Value::String(String::new());

/// `as_snippet(text)` on whatever the mapping holds: a string is cut, a
/// short container passes to fail validation, a number has no `len`.
fn snippet(v: &Value) -> PyResult<Value> {
    match v {
        Value::String(s) => Ok(Value::String(as_snippet(s))),
        Value::Array(_) | Value::Object(_) if pyval::len(v)? <= 500 => Ok(v.clone()),
        _ => Err(PyErr::Local),
    }
}

/// `SearchResponse(answer=, request_id=)`.
fn response(provider: &'static str, results: Vec<SearchResult>, answer: &Value, request_id: &Value) -> PyResult<SearchResponse> {
    let answer = pyval::opt_str_field(answer)?;
    pyval::opt_str_field(request_id)?;
    Ok(SearchResponse { provider, results, answer })
}

// ------------------------------------------------------------------ Nimble

async fn nimble(http: &Http<'_>, query: &str, max_results: usize, deadline: &Deadline) -> Result<SearchResponse, WrError> {
    let timeout = request_timeout(deadline, 60.0);
    let body = serde_json::to_vec(&json!({"query": query, "max_results": max_results})).unwrap_or_default();
    let req = Request { method: Method::POST, url: "https://sdk.nimbleway.com/v2/search".into(), headers: nimble_headers(timeout), body: Some(body), timeout };
    let reply = http.send_following(&req).await.map_err(|t| transport_error("nimble", "search", &t))?;
    if !reply.success() {
        return Err(nimble_status_error("nimble", "search", &reply));
    }
    let map = |reply: &Reply| -> PyResult<SearchResponse> {
        let payload = nimble_payload(reply)?;
        let mut results = Vec::new();
        for item in items(get(&payload, "results"))? {
            let item = dict(item)?;
            let additional = or(get(item, "additional_data"), &EMPTY_OBJECT);
            let description = or(get(item, "description"), &EMPTY);
            // The SDK builds each result with its declared fields, so a missing `url` reads as None.
            let fields = Fields {
                url: get(item, "url"),
                title: or(get(item, "title"), &EMPTY),
                description: snippet(description)?,
                content: or(get(item, "content"), description),
                score: &pyval::NONE,
                published: {
                    let additional = dict(additional)?;
                    or(get(additional, "publish_date"), get(additional, "published_date"))
                },
            };
            results.push(fields.validated()?);
        }
        response("nimble", results, get(&payload, "answer"), get(&payload, "request_id"))
    };
    map(&reply).map_err(|e| py_error("nimble", "search", e))
}

static EMPTY_OBJECT: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| Value::Object(Map::new()));

// ------------------------------------------------------------------ Tavily

/// `_handle_error_response` for a keyless Tavily call, wrapped as `sdk_errors` and `_wrapped` do.
pub fn tavily_error(what: &str, reply: &Reply, url: &str) -> WrError {
    let body = http::json_loads_bytes(&reply.body).ok();
    let envelope = body.as_ref().and_then(Value::as_object).and_then(|b| b.get("error")).and_then(Value::as_object).is_some_and(|e| e.get("code").is_some_and(Value::is_string));
    if envelope {
        return WrError::provider("tavily", format!("{what} failed: keyless limit"), Kind::RateLimit, None);
    }
    let detail = match &body {
        Some(Value::Object(b)) => match b.get("detail") {
            Some(Value::Object(d)) => d.get("error").filter(|e| truthy(e)).map(pyval::py_str).unwrap_or_default(),
            _ => String::new(),
        },
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let message = format!("{what} failed: {detail}");
    match reply.status {
        429 => WrError::provider("tavily", message, Kind::RateLimit, None),
        403 | 432 | 433 => {
            let kind = if detail.to_lowercase().contains("limit") { Kind::RateLimit } else { Kind::Auth };
            WrError::provider("tavily", message, kind, None)
        }
        401 => WrError::provider("tavily", message, Kind::Auth, None),
        400 => {
            let mut e = WrError::provider("tavily", message, Kind::BadRequest, None);
            e.status = Some(400);
            e
        }
        s if (200..300).contains(&s) => {
            // `raise response.raise_for_status()` raises the response itself: a TypeError.
            WrError::provider("tavily", format!("{what} failed: exceptions must derive from BaseException"), Kind::Local, None)
        }
        s => {
            let original = http::status_error_text(s, url);
            let message = format!("{what} failed: {original}");
            let kind = http::classify(Some(s), &format!("{message} {original}"), false, false);
            WrError::provider("tavily", message, kind, Some(s))
        }
    }
}

async fn tavily(http: &Http<'_>, query: &str, max_results: usize, deadline: &Deadline) -> Result<SearchResponse, WrError> {
    let timeout = request_timeout(deadline, 60.0).min(120.0);
    let body = presenton_llm::pyjson::dumps(&json!({"query": query, "max_results": max_results}));
    let url = "https://api.tavily.com/search";
    let req = Request { method: Method::POST, url: url.into(), headers: tavily_headers(), body: Some(body.into_bytes()), timeout };
    let reply = match http.send(&req).await {
        Ok(r) => r,
        Err(Transport::Timeout) => {
            return Err(WrError::provider("tavily", format!("search failed: Request timed out after {timeout} seconds."), Kind::Timeout, None));
        }
        Err(t) => return Err(transport_error("tavily", "search", &t)),
    };
    if reply.status != 200 {
        return Err(tavily_error("search", &reply, url));
    }
    let map = |reply: &Reply| -> PyResult<SearchResponse> {
        let payload = http::json_loads_bytes(&reply.body)?;
        let payload = dict(&payload)?;
        let mut results = Vec::new();
        for item in items(get_or(payload, "results", &EMPTY_LIST))? {
            let item = dict(item)?;
            let snippet_text = or(get(item, "content"), &EMPTY);
            let fields = Fields {
                url: get_or(item, "url", &EMPTY),
                title: or(get(item, "title"), &EMPTY),
                description: snippet(snippet_text)?,
                content: or(get(item, "raw_content"), snippet_text),
                score: get(item, "score"),
                published: get(item, "published_date"),
            };
            results.push(fields.validated()?);
        }
        response("tavily", results, get(payload, "answer"), get(payload, "request_id"))
    };
    map(&reply).map_err(|e| py_error("tavily", "search", e))
}

static EMPTY_LIST: Value = Value::Array(Vec::new());

// ------------------------------------------------------------------ MCP members

fn mcp_target(member: Member, query: &str, max_results: usize) -> (&'static str, Value) {
    match member {
        Member::YouMcp => (
            "https://api.you.com/mcp?profile=free",
            json!({"name": "you-search", "arguments": {"query": query, "count": max_results}}),
        ),
        Member::ExaMcp => (
            "https://mcp.exa.ai/mcp?tools=web_search_advanced_exa",
            json!({"name": "web_search_advanced_exa", "arguments": {"query": query, "enableHighlights": true, "numResults": max_results}}),
        ),
        _ => (
            "https://search.parallel.ai/mcp",
            json!({"name": "web_search", "arguments": {"objective": query, "search_queries": [query]}}),
        ),
    }
}

/// `MSG_MCP_NO_RESULT`.
fn no_result(provider: &str) -> WrError {
    WrError::provider(provider, "MCP response carried no result payload", Kind::Upstream, None)
}

/// `_tool_error`: a JSON-RPC or tool error, `rate_limit` when it says so.
fn tool_error(provider: &str, error: &Value) -> WrError {
    let message = format!("MCP call failed: {}", pyval::py_str(error));
    let kind = if http::throttled(&message) { Kind::RateLimit } else { http::classify_text(&message) };
    WrError::provider(provider, message, kind, None)
}

/// `_messages`: one JSON object, or each SSE `data:` line that parses.
fn messages(body: &str) -> Vec<Value> {
    let stripped = body.trim_start_matches(crate::generation::pyhtml::is_py_space);
    if stripped.starts_with('{') {
        return http::json_loads(stripped).map(|v| vec![v]).unwrap_or_default();
    }
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let (line, next) = match rest.find(['\r', '\n']) {
            Some(i) => {
                let skip = if rest[i..].starts_with("\r\n") { 2 } else { 1 };
                (&rest[..i], Some(&rest[i + skip..]))
            }
            None => (rest, None),
        };
        if let Some(data) = line.strip_prefix("data: ")
            && let Ok(v) = http::json_loads(data)
        {
            out.push(v);
        }
        match next {
            Some(n) => rest = n,
            None => break,
        }
    }
    out
}

enum McpOutcome {
    Payload(Value),
    Failed(WrError),
}

/// `_payload` of an MCP member: the tool's result unwrapped into the search payload.
fn mcp_payload(member: Member, reply: &Reply) -> PyResult<McpOutcome> {
    let provider = member.name();
    let mut result = None;
    for message in messages(&reply.text()) {
        let message = dict(&message)?;
        let error = get(message, "error");
        if truthy(error) {
            return Ok(McpOutcome::Failed(tool_error(provider, error)));
        }
        if let Some(r) = message.get("result") {
            result = Some(r.clone());
            break;
        }
    }
    let Some(result) = result else { return Ok(McpOutcome::Failed(no_result(provider))) };
    let result = dict(&result)?;
    if truthy(get(result, "isError")) {
        return Ok(McpOutcome::Failed(tool_error(provider, &Value::Object(result.clone()))));
    }
    let mut text = String::new();
    for block in items(get(result, "content"))? {
        let block = dict(block)?;
        match get_or(block, "text", &EMPTY) {
            Value::String(s) => text.push_str(s),
            _ => return Err(PyErr::Local),
        }
    }
    if text.is_empty() && get(result, "structuredContent").is_null() {
        return Ok(McpOutcome::Failed(no_result(provider)));
    }
    match member {
        Member::YouMcp => {
            if text.is_empty() {
                return Ok(McpOutcome::Failed(no_result(provider)));
            }
            match http::json_raw_decode(text.trim_start_matches(crate::generation::pyhtml::is_py_space)) {
                Ok(v @ Value::Object(_)) => Ok(McpOutcome::Payload(v)),
                _ => Ok(McpOutcome::Failed(no_result(provider))),
            }
        }
        Member::ExaMcp => {
            if text.is_empty() {
                return Ok(McpOutcome::Failed(no_result(provider)));
            }
            let Ok(payload) = http::json_loads(&text) else { return Ok(McpOutcome::Failed(no_result(provider))) };
            let Value::Object(map) = &payload else { return Ok(McpOutcome::Failed(no_result(provider))) };
            let hits = or(get(map, "results"), &EMPTY_LIST);
            let found = match hits {
                Value::Array(a) => a.iter().any(|h| h.as_object().is_some_and(|h| truthy(get(h, "url")))),
                Value::String(_) | Value::Object(_) => false,
                _ => return Err(PyErr::Local),
            };
            if found { Ok(McpOutcome::Payload(payload)) } else { Ok(McpOutcome::Failed(no_result(provider))) }
        }
        _ => {
            if text.is_empty() {
                return Ok(McpOutcome::Failed(no_result(provider)));
            }
            Ok(McpOutcome::Payload(http::json_loads(&text)?))
        }
    }
}

async fn mcp(http: &Http<'_>, member: Member, query: &str, max_results: usize, deadline: &Deadline) -> Result<SearchResponse, WrError> {
    let provider = member.name();
    let (url, params) = mcp_target(member, query, max_results);
    let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params});
    let headers = vec![
        ("user-agent", HTTPX_UA.to_owned()),
        ("accept", "application/json, text/event-stream".to_owned()),
        ("content-type", "application/json".to_owned()),
    ];
    let timeout = request_timeout(deadline, 60.0);
    let req = Request { method: Method::POST, url: url.into(), headers, body: Some(serde_json::to_vec(&body).unwrap_or_default()), timeout };
    let reply = http.send(&req).await.map_err(|t| transport_error(provider, "search", &t))?;
    if !reply.success() {
        return Err(httpx_status_error(provider, &reply, url));
    }
    let payload = match mcp_payload(member, &reply).map_err(|e| py_error(provider, "search", e))? {
        McpOutcome::Payload(p) => p,
        McpOutcome::Failed(e) => return Err(e),
    };
    let mapped = match member {
        Member::YouMcp => you_results(&payload),
        Member::ExaMcp => exa_results(&payload),
        _ => parallel_results(&payload, max_results),
    };
    mapped.map_err(|e| py_error(provider, "search", e))
}

/// `YouProvider._to_response`.
fn you_results(payload: &Value) -> PyResult<SearchResponse> {
    let payload = dict(payload)?;
    let sections = or(get(payload, "results"), &EMPTY_OBJECT);
    let metadata = or(get(payload, "metadata"), &EMPTY_OBJECT);
    let mut results = Vec::new();
    for section in ["web", "news"] {
        let sections = dict(sections)?;
        for hit in items(get(sections, section))? {
            let hit = dict(hit)?;
            let contents = or(get(hit, "contents"), &EMPTY_OBJECT);
            let description = or(get(hit, "description"), &EMPTY);
            let contents = dict(contents)?;
            let markdown = get(contents, "markdown");
            let body = if truthy(markdown) {
                markdown.clone()
            } else {
                let parts = or(get(contents, "highlights"), or(get(hit, "snippets"), &EMPTY_LIST));
                let joined = if truthy(parts) { join("\n\n", parts)? } else { String::new() };
                Value::String(joined)
            };
            let description_v = snippet(description)?;
            let content = if truthy(&body) { body } else { description.clone() };
            let fields = Fields {
                url: get_or(hit, "url", &EMPTY),
                title: or(get(hit, "title"), &EMPTY),
                description: description_v,
                content: &content,
                score: &pyval::NONE,
                published: get(hit, "page_age"),
            };
            results.push(fields.validated()?);
        }
    }
    let sections = dict(sections)?;
    let mut answer = &pyval::NONE;
    for item in items(or(get(sections, "knowledge"), &EMPTY_LIST))? {
        let item = dict(item)?;
        if get(item, "type").as_str() == Some("answer") && truthy(get(item, "description")) {
            answer = get(item, "description");
            break;
        }
    }
    let metadata = dict(metadata)?;
    response("you-mcp", results, answer, get(metadata, "search_uuid"))
}

/// `ExaProvider._to_response`.
fn exa_results(payload: &Value) -> PyResult<SearchResponse> {
    let payload = dict(payload)?;
    let mut results = Vec::new();
    for hit in items(or(get(payload, "results"), &EMPTY_LIST))? {
        let hit = dict(hit)?;
        let text = or(get(hit, "text"), &EMPTY);
        let summary = get(hit, "summary");
        let summary = if truthy(summary) {
            summary.clone()
        } else {
            let highlights = or(get(hit, "highlights"), &EMPTY_LIST);
            Value::String(if truthy(highlights) { join(" ", highlights)? } else { String::new() })
        };
        let description = snippet(or(&summary, text))?;
        let content = if truthy(text) { text.clone() } else if truthy(&summary) { summary.clone() } else { EMPTY.clone() };
        let fields = Fields {
            url: get_or(hit, "url", &EMPTY),
            title: or(get(hit, "title"), &EMPTY),
            description,
            content: &content,
            score: get(hit, "score"),
            published: get(hit, "publishedDate"),
        };
        results.push(fields.validated()?);
    }
    response("exa-mcp", results, &pyval::NONE, get(payload, "requestId"))
}

/// `ParallelProvider._to_response`, cut to `max_results`.
fn parallel_results(payload: &Value, max_results: usize) -> PyResult<SearchResponse> {
    let payload = dict(payload)?;
    let mut results = Vec::new();
    for hit in items(or(get(payload, "results"), &EMPTY_LIST))? {
        let hit = dict(hit)?;
        let raw = or(get(hit, "excerpts"), &EMPTY_LIST);
        let excerpts: Vec<Value> = if truthy(raw) { pyval::iter_values(raw)?.into_iter().filter(truthy).collect() } else { Vec::new() };
        let description = match excerpts.first() {
            Some(first) => snippet(first)?,
            None => EMPTY.clone(),
        };
        let content = Value::String(join("\n\n", &Value::Array(excerpts))?);
        let fields = Fields {
            url: get_or(hit, "url", &EMPTY),
            title: or(get(hit, "title"), &EMPTY),
            description,
            content: &content,
            score: &pyval::NONE,
            published: get(hit, "publish_date"),
        };
        results.push(fields.validated()?);
    }
    let mut response = response("parallel-mcp", results, &pyval::NONE, get(payload, "search_id"))?;
    response.results.truncate(max_results);
    Ok(response)
}

// ------------------------------------------------------------------ Keenable

async fn keenable(http: &Http<'_>, query: &str, max_results: usize, deadline: &Deadline) -> Result<SearchResponse, WrError> {
    let url = "https://api.keenable.ai/v1/search/public";
    let headers = vec![
        ("user-agent", HTTPX_UA.to_owned()),
        ("accept", "application/json".to_owned()),
        ("x-keenable-title", "web-router".to_owned()),
        ("content-type", "application/json".to_owned()),
    ];
    let body = serde_json::to_vec(&json!({"query": query, "max_results": max_results})).unwrap_or_default();
    let timeout = request_timeout(deadline, 60.0);
    let req = Request { method: Method::POST, url: url.into(), headers, body: Some(body), timeout };
    let reply = http.send(&req).await.map_err(|t| transport_error("keenable", "search", &t))?;
    if !reply.success() {
        return Err(httpx_status_error("keenable", &reply, url));
    }
    let map = |reply: &Reply| -> PyResult<SearchResponse> {
        let payload = http::json_loads_bytes(&reply.body)?;
        let payload = dict(&payload)?;
        let mut results = Vec::new();
        for hit in items(or(get(payload, "results"), &EMPTY_LIST))? {
            let hit = dict(hit)?;
            let snippet_text = or(get(hit, "snippet"), &EMPTY);
            let description = or(get(hit, "description"), &EMPTY);
            let published = get(hit, "published_at");
            let published = if published.is_string() { published } else { &pyval::NONE };
            let fields = Fields {
                url: get_or(hit, "url", &EMPTY),
                title: or(get(hit, "title"), &EMPTY),
                description: snippet(or(description, snippet_text))?,
                content: or(snippet_text, description),
                score: &pyval::NONE,
                published,
            };
            results.push(fields.validated()?);
        }
        response("keenable", results, &pyval::NONE, &pyval::NONE)
    };
    map(&reply).map_err(|e| py_error("keenable", "search", e))
}
