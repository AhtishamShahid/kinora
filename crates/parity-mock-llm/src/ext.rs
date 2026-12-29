//! Canned responses for third-party HTTP services (`/_ext/<host>/<path>`).
//!
//! The old stack reaches hardcoded hosts (`Pexels`, `Pixabay`, `Anthropic`, `Google`, `OpenRouter`,
//! the cloud service, `OpenAI` OAuth); a test-only shim (`tools/old-stack/shim/sitecustomize.py`)
//! rewrites them to `http://<mock>/_ext/<host>/...`. Configurable endpoints (Ollama,
//! webhooks, `ComfyUI`, image APIs) are pointed here directly.
//!
//! Routes file (JSON array, first match wins):
//! ```json
//! [{ "method": "GET", "path": "^/api.pexels.com/v1/search", "status": 200,
//!    "json": {"photos": []} },
//!  { "method": "POST", "path": "^/ollama/api/pull", "ndjson": [{"status": "success"}] },
//!  { "path": "^/files/", "file": "fixtures/cat.png", "content_type": "image/png" }]
//! ```
//! Every request is appended to `<record-dir>/ext-requests.jsonl`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use axum::{
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct RawRoute {
    #[serde(default)]
    method: Option<String>,
    path: String,
    #[serde(default = "ok")]
    status: u16,
    #[serde(default)]
    json: Option<Value>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    ndjson: Option<Vec<Value>>,
    #[serde(default)]
    file: Option<PathBuf>,
    #[serde(default)]
    content_type: Option<String>,
}

const fn ok() -> u16 {
    200
}

pub struct Route {
    method: Option<Method>,
    path: Regex,
    status: StatusCode,
    body: Vec<u8>,
    content_type: String,
}

#[derive(Default)]
pub struct Routes(Vec<Route>);

impl Routes {
    pub fn load(path: &Path) -> Result<Self> {
        let base = path.parent().unwrap_or(Path::new("."));
        let raw: Vec<RawRoute> = serde_json::from_str(&std::fs::read_to_string(path)?)
            .with_context(|| format!("parsing {}", path.display()))?;
        raw.into_iter()
            .map(|r| {
                let (body, ct) = if let Some(j) = r.json {
                    (j.to_string().into_bytes(), "application/json")
                } else if let Some(lines) = r.ndjson {
                    (lines.iter().map(|l| l.to_string() + "\n").collect::<String>().into_bytes(), "application/x-ndjson")
                } else if let Some(f) = r.file {
                    let p = base.join(f);
                    (std::fs::read(&p).with_context(|| format!("ext fixture {}", p.display()))?, "application/octet-stream")
                } else {
                    (r.text.unwrap_or_default().into_bytes(), "text/plain")
                };
                Ok(Route {
                    method: r.method.map(|m| m.parse()).transpose()?,
                    path: Regex::new(&r.path)?,
                    status: StatusCode::from_u16(r.status)?,
                    body,
                    content_type: r.content_type.unwrap_or_else(|| ct.to_owned()),
                })
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    /// `rest` is everything after `/_ext`, including the query string.
    pub fn respond(&self, method: &Method, rest: &str) -> Response {
        match self.0.iter().find(|r| r.method.as_ref().is_none_or(|m| m == method) && r.path.is_match(rest)) {
            Some(r) => (r.status, [(header::CONTENT_TYPE, r.content_type.clone())], r.body.clone()).into_response(),
            None => (StatusCode::NOT_FOUND, axum::Json(json!({ "error": "no mock route", "path": rest }))).into_response(),
        }
    }
}

/// The recorded form of an external request: header names that matter for parity are
/// kept (auth headers are reduced to their scheme so keys never land in goldens).
pub fn record_line(seq: u64, method: &Method, uri: &Uri, headers: &HeaderMap, body: &Bytes) -> Value {
    let rest = uri.path_and_query().map_or("", |p| p.as_str()).trim_start_matches("/_ext");
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split_whitespace().next().unwrap_or_default().to_owned());
    let body: Value = serde_json::from_slice(body).unwrap_or_else(|_| {
        if body.is_empty() { Value::Null } else { json!({ "bytes": body.len() }) }
    });
    json!({ "seq": seq, "method": method.as_str(), "path": rest, "auth_scheme": auth, "body": body })
}
