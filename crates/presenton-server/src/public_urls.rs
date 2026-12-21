//! Absolute links for clients that cannot resolve host-relative paths
//! (`utils/mcp_public_urls.py`, `absolute_fastapi_asset_url`).

use axum::http::HeaderMap;
use serde_json::Value;

pub const MCP_REQUEST_HEADER: &str = "x-presenton-mcp-request";
const MCP_LINK_FIELDS: &[&str] = &["path", "edit_path", "preview_url"];

fn env_trimmed(name: &str) -> Option<String> {
    let v = std::env::var(name).ok()?;
    let v = v.trim().trim_end_matches('/').to_owned();
    (!v.is_empty()).then_some(v)
}

fn header<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

#[must_use]
pub fn is_mcp_request(h: &HeaderMap) -> bool {
    header(h, MCP_REQUEST_HEADER).is_some_and(|v| v.trim() == "1")
}

/// `absolute_mcp_url`.
#[must_use]
pub fn absolute_mcp_url(h: &HeaderMap, value: &str) -> String {
    if !is_mcp_request(h) || !value.starts_with('/') {
        return value.to_owned();
    }
    if let Some(origin) = env_trimmed("PRESENTON_PUBLIC_URL").filter(|o| o.starts_with("http://") || o.starts_with("https://")) {
        return format!("{origin}{value}");
    }
    let first = |n: &str| header(h, n).map(|v| v.split(',').next().unwrap_or("").trim().to_owned()).filter(|v| !v.is_empty());
    let scheme = first("x-forwarded-proto").filter(|p| p == "http" || p == "https").unwrap_or_else(|| "http".into());
    let Some(host) = first("x-forwarded-host").or_else(|| header(h, "host").map(str::to_owned)) else {
        return value.to_owned();
    };
    format!("{scheme}://{host}{value}")
}

/// `absolute_mcp_result_links`: qualify the known link fields of a result.
#[must_use]
pub fn absolute_mcp_result_links(h: &HeaderMap, payload: &Value) -> Value {
    let mut out = payload.clone();
    if let Value::Object(m) = &mut out {
        for field in MCP_LINK_FIELDS {
            if let Some(Value::String(s)) = m.get(*field) {
                let abs = absolute_mcp_url(h, s);
                m.insert((*field).to_owned(), Value::String(abs));
            }
        }
    }
    out
}

/// `absolute_fastapi_asset_url`: prefix `NEXT_PUBLIC_FAST_API` when set.
#[must_use]
pub fn asset_url(path: &str) -> String {
    let p = path.trim();
    if p.is_empty() || p.starts_with("http://") || p.starts_with("https://") {
        return p.to_owned();
    }
    let p = if p.starts_with('/') { p.to_owned() } else { format!("/{p}") };
    match env_trimmed("NEXT_PUBLIC_FAST_API") {
        Some(base) => format!("{base}{p}"),
        None => p,
    }
}
