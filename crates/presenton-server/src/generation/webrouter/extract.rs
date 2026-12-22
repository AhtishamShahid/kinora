//! The keyless extract members: each one's request for one batch of URLs
//! and its mapping into documents and failures (`nimble.py`,
//! `tavily_extract.py`, `jina.py`, `firecrawl.py`, `keenable_extract.py`).

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::http::{self, HTTPX_UA, Http, Reply, Request, Transport};
use super::pyval::{self, PyErr, PyResult, dict, get, get_or, items, or, truthy};
use super::search::{httpx_status_error, nimble_headers, nimble_payload, nimble_status_error, py_error, tavily_error, tavily_headers, transport_error};
use super::{Deadline, Document, ExtractResponse, Failure, Kind, WrError, request_timeout};

/// `MSG_EXTRACT_UNSUCCESSFUL`.
const MSG_UNSUCCESSFUL: &str = "the backend reported the fetch as unsuccessful and gave no reason";
/// `EXTRACT_MAX_CHARS`.
const EXTRACT_MAX_CHARS: u32 = 500_000;
/// `TAVILY_SDK_EXTRACT_TIMEOUT`.
const TAVILY_EXTRACT_TIMEOUT: f64 = 30.0;
/// `TAVILY_EXTRACT_MIN_TIMEOUT`.
const TAVILY_EXTRACT_MIN_TIMEOUT: f64 = 1.0;

static EMPTY: Value = Value::String(String::new());
static EMPTY_OBJECT: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| Value::Object(Map::new()));

/// A member of `auto`'s keyless extract chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Member {
    Nimble,
    Tavily,
    Jina,
    Firecrawl,
    Keenable,
}

impl Member {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Nimble => "nimble",
            Self::Tavily => "tavily",
            Self::Jina => "jina",
            Self::Firecrawl => "firecrawl",
            Self::Keenable => "keenable",
        }
    }

    /// `batches_urls`: Tavily takes every URL in one call; the rest one each.
    pub const fn batches_urls(self) -> bool {
        matches!(self, Self::Tavily)
    }
}

/// One batch's `_aextract`, before the deadline bounds it; any exception it
/// raises is the `ProviderError` `_failure` makes of it.
pub async fn call(http: &Http<'_>, member: Member, urls: &[String], deadline: &Deadline) -> Result<ExtractResponse, WrError> {
    match member {
        Member::Nimble => nimble(http, &urls[0], deadline).await,
        Member::Tavily => tavily(http, urls, deadline).await,
        Member::Jina => jina(http, &urls[0], deadline).await,
        Member::Firecrawl => firecrawl(http, &urls[0], deadline).await,
        Member::Keenable => keenable(http, &urls[0], deadline).await,
    }
}

/// `ExtractedDocument(...)`, validated.
fn document(url: &Value, title: &Value, content: &Value, status_code: Option<i64>, published: &Value, warnings: Vec<String>) -> PyResult<Document> {
    let doc = Document {
        url: pyval::str_field(url)?,
        title: pyval::str_field(title)?,
        content: pyval::str_field(content)?,
        status_code,
        warnings,
    };
    pyval::opt_str_field(published)?;
    Ok(doc)
}

/// `ExtractFailure(url=, error=, status_code=)`, validated, its kind read from the status and text.
fn failure(url: &Value, error: &Value, status_code: Option<i64>) -> PyResult<Failure> {
    Ok(Failure::new(pyval::str_field(url)?, pyval::str_field(error)?, None, status_code))
}

fn one(provider: &str, documents: Vec<Document>, failures: Vec<Failure>) -> ExtractResponse {
    ExtractResponse { provider: provider.to_owned(), documents, failures }
}

// ------------------------------------------------------------------ Nimble

/// `_as_int` of the status the SDK built: its lax float, truncated.
fn nimble_status(v: &Value) -> PyResult<Option<i64>> {
    match v {
        Value::String(s) => {
            let t = s.trim();
            match t.parse::<f64>() {
                Ok(f) if f.is_finite() => pyval::py_int(&json!(f)),
                Ok(_) => Err(PyErr::Value),
                Err(_) => pyval::py_int(v),
            }
        }
        other => pyval::py_int(other),
    }
}

async fn nimble(http: &Http<'_>, url: &str, deadline: &Deadline) -> Result<ExtractResponse, WrError> {
    let timeout = request_timeout(deadline, 60.0);
    let body = serde_json::to_vec(&json!({"url": url, "formats": ["markdown"]})).unwrap_or_default();
    let req = Request { method: Method::POST, url: "https://sdk.nimbleway.com/v2/extract".into(), headers: nimble_headers(timeout), body: Some(body), timeout };
    let reply = http.send_following(&req).await.map_err(|t| transport_error("nimble", "extract", &t))?;
    if !reply.success() {
        return Err(nimble_status_error("nimble", "extract", &reply));
    }
    let asked = Value::String(url.to_owned());
    let map = |reply: &Reply| -> PyResult<ExtractResponse> {
        let payload = nimble_payload(reply)?;
        let url = or(get(&payload, "url"), &asked);
        let status = get(&payload, "status");
        if status.as_str() != Some("success") {
            let mut parts = vec![format!("the backend fetched nothing and reported status {}", py_repr_str(status))];
            let warnings = or(get(&payload, "warnings"), &Value::Null).clone();
            if truthy(&warnings) {
                for w in pyval::iter_values(&warnings)? {
                    parts.push(w.as_str().ok_or(PyErr::Local)?.to_owned());
                }
            }
            let reason = Value::String(parts.join("; "));
            let status_code = nimble_status(get(&payload, "status_code"))?;
            return Ok(one("nimble", Vec::new(), vec![failure(url, &reason, status_code)?]));
        }
        let data = dict(or(get(&payload, "data"), &EMPTY_OBJECT))?;
        let content = or(get(data, "markdown"), &EMPTY);
        let status_code = nimble_status(get(&payload, "status_code"))?;
        Ok(one("nimble", vec![document(url, &EMPTY, content, status_code, &pyval::NONE, Vec::new())?], Vec::new()))
    };
    map(&reply).map_err(|e| py_error("nimble", "extract", e))
}

/// `repr(value)` as `{status!r}` formats it.
fn py_repr_str(v: &Value) -> String {
    crate::llm::utils::py_repr(v)
}

// ------------------------------------------------------------------ Tavily

async fn tavily(http: &Http<'_>, urls: &[String], deadline: &Deadline) -> Result<ExtractResponse, WrError> {
    let timeout = request_timeout(deadline, TAVILY_EXTRACT_TIMEOUT);
    if timeout < TAVILY_EXTRACT_MIN_TIMEOUT {
        let message = format!(
            "{timeout:.2}s is left before the deadline, under the {TAVILY_EXTRACT_MIN_TIMEOUT:.0}s Tavily's extract accepts; nothing was sent"
        );
        return Err(WrError::provider("tavily", message, http::classify_text(""), None));
    }
    let body = presenton_llm::pyjson::dumps(&json!({"urls": urls, "format": "markdown", "timeout": timeout}));
    let url = "https://api.tavily.com/extract";
    let req = Request { method: Method::POST, url: url.into(), headers: tavily_headers(), body: Some(body.into_bytes()), timeout };
    let reply = match http.send(&req).await {
        Ok(r) => r,
        Err(Transport::Timeout) => {
            return Err(WrError::provider("tavily", format!("extract failed: Request timed out after {timeout} seconds."), Kind::Timeout, None));
        }
        Err(t) => return Err(transport_error("tavily", "extract", &t)),
    };
    if reply.status != 200 {
        return Err(tavily_error("extract", &reply, url));
    }
    let map = |reply: &Reply| -> PyResult<ExtractResponse> {
        let payload = http::json_loads_bytes(&reply.body)?;
        let payload = dict(&payload)?;
        let mut documents = Vec::new();
        for item in items(get_or(payload, "results", &Value::Array(Vec::new())))? {
            let item = dict(item)?;
            let content = or(get(item, "raw_content"), &EMPTY);
            documents.push(document(get_or(item, "url", &EMPTY), or(get(item, "title"), &EMPTY), content, None, &pyval::NONE, Vec::new())?);
        }
        let mut failures = Vec::new();
        for item in items(get_or(payload, "failed_results", &Value::Array(Vec::new())))? {
            let item = dict(item)?;
            failures.push(failure(get_or(item, "url", &EMPTY), or(get(item, "error"), &EMPTY), None)?);
        }
        pyval::opt_str_field(get(payload, "request_id"))?;
        Ok(one("tavily", documents, failures))
    };
    map(&reply).map_err(|e| py_error("tavily", "extract", e))
}

// ------------------------------------------------------------------ Jina

async fn jina(http: &Http<'_>, url: &str, deadline: &Deadline) -> Result<ExtractResponse, WrError> {
    let endpoint = "https://r.jina.ai/";
    let headers = vec![
        ("user-agent", HTTPX_UA.to_owned()),
        ("accept", "application/json".to_owned()),
        ("x-return-format", "markdown".to_owned()),
        ("content-type", "application/json".to_owned()),
    ];
    let body = serde_json::to_vec(&json!({"url": url})).unwrap_or_default();
    let timeout = request_timeout(deadline, 60.0);
    let req = Request { method: Method::POST, url: endpoint.into(), headers, body: Some(body), timeout };
    let reply = http.send(&req).await.map_err(|t| transport_error("jina", "extract", &t))?;
    if !reply.success() {
        return Err(httpx_status_error("jina", &reply, endpoint));
    }
    let asked = Value::String(url.to_owned());
    let map = |reply: &Reply| -> PyResult<ExtractResponse> {
        let payload = http::json_loads_bytes(&reply.body)?;
        let payload = dict(&payload)?;
        let data = dict(or(get(payload, "data"), &EMPTY_OBJECT))?;
        let status_code = pyval::lax_int(get(data, "httpStatus"));
        let warning = get(data, "warning");
        let warnings = if truthy(warning) { vec![pyval::py_str(warning)] } else { Vec::new() };
        let doc = Document {
            url: pyval::str_field(or(get(data, "url"), &asked))?,
            title: pyval::str_field(or(get(data, "title"), &EMPTY))?,
            content: pyval::str_field(or(get(data, "content"), &EMPTY))?,
            status_code: status_code?,
            warnings,
        };
        pyval::opt_str_field(get(data, "publishedTime"))?;
        Ok(one("jina", vec![doc], Vec::new()))
    };
    map(&reply).map_err(|e| py_error("jina", "extract", e))
}

// ------------------------------------------------------------------ Firecrawl

async fn firecrawl(http: &Http<'_>, url: &str, deadline: &Deadline) -> Result<ExtractResponse, WrError> {
    let endpoint = "https://api.firecrawl.dev/v2/scrape";
    let headers = vec![
        ("user-agent", HTTPX_UA.to_owned()),
        ("accept", "application/json".to_owned()),
        ("content-type", "application/json".to_owned()),
    ];
    let body = serde_json::to_vec(&json!({"url": url, "formats": ["markdown"]})).unwrap_or_default();
    let timeout = request_timeout(deadline, 60.0);
    let req = Request { method: Method::POST, url: endpoint.into(), headers, body: Some(body), timeout };
    let reply = http.send(&req).await.map_err(|t| transport_error("firecrawl", "extract", &t))?;
    if !reply.success() {
        return Err(httpx_status_error("firecrawl", &reply, endpoint));
    }
    let asked = Value::String(url.to_owned());
    let map = |reply: &Reply| -> PyResult<ExtractResponse> {
        let payload = http::json_loads_bytes(&reply.body)?;
        let payload = dict(&payload)?;
        let data = dict(or(get(payload, "data"), &EMPTY_OBJECT))?;
        let metadata = or(get(data, "metadata"), &EMPTY_OBJECT);
        if !truthy(get(payload, "success")) {
            let error = or(get(payload, "error"), get(payload, "warning"));
            let error = if truthy(error) {
                error.clone()
            } else {
                let metadata = dict(metadata)?;
                get(metadata, "error").clone()
            };
            let text = if truthy(&error) { pyval::py_str(&error) } else { MSG_UNSUCCESSFUL.to_owned() };
            return Ok(one("firecrawl", Vec::new(), vec![Failure::new(url_of(&asked), text, None, None)]));
        }
        let metadata = dict(metadata)?;
        let status_code = pyval::lax_int(get(metadata, "statusCode"));
        let doc = Document {
            url: pyval::str_field(or(get(metadata, "sourceURL"), &asked))?,
            title: pyval::str_field(or(get(metadata, "title"), &EMPTY))?,
            content: pyval::str_field(or(get(data, "markdown"), &EMPTY))?,
            status_code: status_code?,
            warnings: Vec::new(),
        };
        Ok(one("firecrawl", vec![doc], Vec::new()))
    };
    map(&reply).map_err(|e| py_error("firecrawl", "extract", e))
}

fn url_of(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

// ------------------------------------------------------------------ Keenable

async fn keenable(http: &Http<'_>, url: &str, deadline: &Deadline) -> Result<ExtractResponse, WrError> {
    let endpoint = format!("https://api.keenable.ai/v1/fetch/public?url={}&max_chars={EXTRACT_MAX_CHARS}", http::quote_plus(url));
    let headers = vec![
        ("user-agent", HTTPX_UA.to_owned()),
        ("accept", "application/json".to_owned()),
        ("x-keenable-title", "web-router".to_owned()),
    ];
    let timeout = request_timeout(deadline, 60.0);
    let req = Request { method: Method::GET, url: endpoint.clone(), headers, body: None, timeout };
    let reply = http.send(&req).await.map_err(|t| transport_error("keenable", "extract", &t))?;
    if !reply.success() {
        return Err(httpx_status_error("keenable", &reply, &endpoint));
    }
    let asked = Value::String(url.to_owned());
    let map = |reply: &Reply| -> PyResult<ExtractResponse> {
        let payload = http::json_loads_bytes(&reply.body)?;
        let payload = dict(&payload)?;
        if !payload.contains_key("content") {
            let message = get(payload, "message");
            let text = if truthy(message) { pyval::py_str(message) } else { MSG_UNSUCCESSFUL.to_owned() };
            return Ok(one("keenable", Vec::new(), vec![Failure::new(url, text, None, None)]));
        }
        let doc = document(or(get(payload, "url"), &asked), or(get(payload, "title"), &EMPTY), or(get(payload, "content"), &EMPTY), None, &pyval::NONE, Vec::new())?;
        Ok(one("keenable", vec![doc], Vec::new()))
    };
    map(&reply).map_err(|e| py_error("keenable", "extract", e))
}
