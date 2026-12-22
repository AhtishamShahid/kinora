//! When Presenton Cloud is the selected provider (`LLM=presenton`), whole
//! API requests for generation, editing, chat, templates, community and
//! private assets are forwarded to the cloud API with the global provider
//! token, and cloud results are mirrored locally
//! (`services/presenton_cloud_proxy.py`, called from the auth middleware).

use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

use super::{CloudError, ISSUER, persistence};
use crate::state::AppState;

pub const COMMUNITY_PRESENTATIONS_PATH: &str = "/api/v1/ppt/community/presentations";
const GENERATION_PATHS: &[&str] =
    &["/api/v1/ppt/files/upload", "/api/v1/ppt/files/decompose", "/api/v1/ppt/presentation/create", "/api/v1/ppt/presentation/prepare"];
const EDIT_PATHS: &[&str] = &["/api/v1/ppt/slide/edit", "/api/v1/ppt/presentation/update", "/api/v1/ppt/presentation/slide_update"];
const SMART_PATHS: &[&str] = &["/api/v2/ppt/presentation/generate-html/init", "/api/v2/ppt/presentation/update"];
const API_PREFIXES: &[&str] = &[
    "/api/v1/async-tasks",
    "/api/v1/ppt/outlines/",
    "/api/v1/ppt/presentation/stream/",
    "/api/v1/ppt/template/",
    "/api/v1/ppt/community/presentations",
    "/api/v1/ppt/chat/",
    "/api/v2/ppt/presentation/stream/",
];
const PRIVATE_ASSET_PREFIXES: &[&str] =
    &["/app_data/images/", "/app_data/exports/", "/app_data/uploads/", "/app_data/pptx-to-html/", "/app_data/pptx-to-json/"];
const HOP_BY_HOP: &[&str] =
    &["connection", "keep-alive", "proxy-authenticate", "proxy-authorization", "te", "trailer", "transfer-encoding", "upgrade"];
const REQUEST_DROP: &[&str] = &["authorization", "content-length", "cookie", "host", "x-presenton-desktop-token"];
const RESPONSE_DROP: &[&str] = &["content-length", "set-cookie"];

/// `should_proxy_presenton_cloud`.
#[must_use]
pub fn should_proxy(path: &str) -> bool {
    GENERATION_PATHS.contains(&path)
        || EDIT_PATHS.contains(&path)
        || SMART_PATHS.contains(&path)
        || API_PREFIXES.iter().chain(PRIVATE_ASSET_PREFIXES).any(|p| path.starts_with(p))
}

fn method_supported(path: &str, method: &Method) -> bool {
    !path.starts_with(COMMUNITY_PRESENTATIONS_PATH) || method == Method::GET
}

fn asset_belongs_to(path: &str, subject: &str) -> bool {
    if !PRIVATE_ASSET_PREFIXES.iter().any(|p| path.starts_with(p)) {
        return true;
    }
    let Some(parts) = crate::app_data::normalized_parts(path) else { return false };
    if parts.len() < 4 || parts[1] != "users" {
        return false;
    }
    match (uuid::Uuid::parse_str(&parts[2]), uuid::Uuid::parse_str(subject)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn forward_headers(headers: &HeaderMap, drop: &[&str]) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (k, v) in headers {
        let name = k.as_str();
        if !HOP_BY_HOP.contains(&name) && !drop.contains(&name) {
            out.append(k.clone(), v.clone());
        }
    }
    out
}

fn json_object(bytes: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice(bytes).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

fn parse_uuid(v: Option<&Value>) -> Option<uuid::Uuid> {
    match v? {
        Value::String(s) => uuid::Uuid::parse_str(s).ok(),
        _ => None,
    }
}

/// Complete `type: "complete"` SSE payloads at the front of `buffer`
/// (consumed); a partial frame stays buffered.
#[must_use]
pub fn complete_payloads_from_sse(buffer: &mut Vec<u8>) -> Vec<Map<String, Value>> {
    let mut out = Vec::new();
    while let Some(boundary) = buffer.windows(2).position(|w| w == b"\n\n") {
        let frame: Vec<u8> = buffer.drain(..boundary + 2).take(boundary).collect();
        let frame = String::from_utf8_lossy(&frame).replace("\r\n", "\n");
        let data: Vec<&str> = frame.lines().filter_map(|l| l.strip_prefix("data: ")).collect();
        if let Some(p) = json_object(data.join("\n").as_bytes())
            && p.get("type").and_then(Value::as_str) == Some("complete")
        {
            out.push(p);
        }
    }
    out
}

fn query_value(query: &str, key: &str) -> Option<String> {
    query.split(['&', ';']).find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        let dec = |s: &str| percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned();
        (dec(k) == key && !v.is_empty()).then(|| dec(v))
    })
}

fn smart_slide(slide: &Map<String, Value>, presentation: uuid::Uuid) -> Value {
    let html = slide.get("html").filter(|v| truthy(v)).or_else(|| slide.get("html_content")).cloned().unwrap_or(Value::Null);
    json!({
        "id": slide.get("id").cloned().unwrap_or(Value::Null),
        "presentation_id": presentation.hyphenated().to_string(),
        "index": slide.get("index").cloned().unwrap_or(json!(0)),
        "html": html,
        "speaker_note": slide.get("speaker_note").cloned().unwrap_or(Value::Null),
    })
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn smart_update_payload(payload: &Map<String, Value>, presentation: uuid::Uuid) -> Value {
    let mut out = Map::new();
    out.insert("id".into(), json!(presentation.hyphenated().to_string()));
    for key in ["n_slides", "title"] {
        if let Some(v) = payload.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(Value::Array(slides)) = payload.get("slides") {
        out.insert("slides".into(), slides.iter().filter_map(Value::as_object).map(|s| smart_slide(s, presentation)).collect());
    }
    Value::Object(out)
}

fn json_response(status: u16, body: &Value) -> Response {
    (StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), axum::Json(body)).into_response()
}

fn detail_response(status: u16, detail: impl Into<Value>) -> Response {
    json_response(status, &json!({ "detail": detail.into() }))
}

fn cloud_error_response(e: &CloudError) -> Response {
    detail_response(e.status, e.detail.clone())
}

/// A community error as the proxy answers it: `{"detail": <structured detail>}`.
fn community_response(e: crate::error::ApiError) -> Response {
    match e {
        crate::error::ApiError::Http { status, detail } => json_response(status.as_u16(), &json!({ "detail": detail })),
        other => other.into_response(),
    }
}

/// GET a cloud JSON document (`_read_cloud_json`).
async fn read_cloud_json(state: &AppState, path: &str) -> Result<Map<String, Value>, CloudError> {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
    let resp = super::open_response(state, ISSUER, Method::GET, path, "", headers, None).await?;
    let status = resp.status().as_u16();
    let body = resp.bytes().await.unwrap_or_default();
    let payload = json_object(&body);
    if !(200..300).contains(&status) {
        let detail = payload.as_ref().and_then(|p| p.get("detail")).and_then(Value::as_str).unwrap_or("Presenton cloud request failed");
        return Err(CloudError::new(status, detail));
    }
    payload.ok_or_else(|| CloudError::new(502, "Presenton cloud returned invalid JSON"))
}

async fn fetch_cloud_presentation(state: &AppState, id: uuid::Uuid, mode: &str) -> Result<Map<String, Value>, CloudError> {
    let version = if mode == "smart" { "v2" } else { "v1" };
    read_cloud_json(state, &format!("/api/{version}/ppt/presentation/{}/ui", id.hyphenated())).await
}

/// Mirror the cloud presentation locally; failures are only logged.
async fn sync_cloud_presentation(state: &AppState, owner: Option<uuid::Uuid>, id: uuid::Uuid, mode: &str) {
    match fetch_cloud_presentation(state, id, mode).await {
        Ok(p) => {
            if let Err(e) = persistence::presentation_complete(&state.db, owner, &p, Some(mode)).await {
                tracing::warn!("Could not mirror cloud presentation {id} locally: {e}");
            }
        }
        Err(e) => tracing::warn!("Could not mirror cloud presentation {id} locally: {}", e.detail),
    }
}

async fn resolve_context(
    state: &AppState,
    owner: Option<uuid::Uuid>,
    path: &str,
    query: &str,
    payload: Option<&Map<String, Value>>,
) -> (Option<uuid::Uuid>, &'static str) {
    if path == "/api/v2/ppt/presentation/generate-html/init" {
        return (None, "smart");
    }
    if path == "/api/v1/ppt/presentation/create" {
        let smart = payload.and_then(|p| p.get("generation_mode")).and_then(Value::as_str) == Some("smart");
        return (None, if smart { "smart" } else { "standard" });
    }
    let mut id = None;
    if let Some(p) = payload {
        let v = p.get("presentation_id").filter(|v| truthy(v)).or_else(|| p.get("id"));
        id = parse_uuid(v);
        if id.is_none()
            && let Some(slide) = p.get("slide").and_then(Value::as_object)
        {
            id = parse_uuid(slide.get("presentation"));
        }
    }
    if id.is_none()
        && path == "/api/v1/ppt/slide/edit"
        && let Some(slide_id) = payload.and_then(|p| parse_uuid(p.get("id")))
    {
        id = persistence::local_slide_presentation(&state.db, owner, slide_id).await.ok().flatten();
    }
    if id.is_none() {
        id = query_value(query, "presentation_id").and_then(|s| uuid::Uuid::parse_str(&s).ok());
    }
    if id.is_none()
        && ["/api/v1/ppt/presentation/stream/", "/api/v2/ppt/presentation/stream/", "/api/v1/ppt/outlines/"]
            .iter()
            .any(|p| path.starts_with(p))
    {
        id = path.rsplit('/').next().and_then(|s| uuid::Uuid::parse_str(s).ok());
    }
    let requested = payload
        .and_then(|p| p.get("presentation_type"))
        .filter(|v| truthy(v))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| query_value(query, "presentation_type"));
    let mode = if path.starts_with("/api/v2/ppt/presentation/stream/") || requested.as_deref() == Some("smart") {
        "smart"
    } else if let Some(id) = id {
        persistence::local_generation_mode(&state.db, owner, id).await.ok().flatten().unwrap_or("standard")
    } else {
        "standard"
    };
    (id, mode)
}

async fn merge_single_slide_update(state: &AppState, id: uuid::Uuid, mode: &str, slide: &Map<String, Value>) -> Result<Vec<u8>, CloudError> {
    let presentation = fetch_cloud_presentation(state, id, mode).await?;
    let mut slides: Vec<Value> = presentation.get("slides").and_then(Value::as_array).cloned().unwrap_or_default();
    let py_str = |v: Option<&Value>| match v {
        Some(Value::String(s)) => s.clone(),
        None | Some(Value::Null) => "None".into(),
        Some(other) => other.to_string(),
    };
    let slide_id = py_str(slide.get("id"));
    let replacement = if mode == "smart" { smart_slide(slide, id) } else { Value::Object(slide.clone()) };
    match slides.iter().position(|s| s.as_object().is_some_and(|s| py_str(s.get("id")) == slide_id)) {
        Some(i) => slides[i] = replacement,
        None => slides.push(replacement),
    }
    let mut update = Map::new();
    update.insert("id".into(), json!(id.hyphenated().to_string()));
    update.insert("n_slides".into(), json!(slides.len()));
    update.insert("title".into(), presentation.get("title").cloned().unwrap_or(Value::Null));
    update.insert("slides".into(), Value::Array(slides));
    if mode == "standard"
        && let Some(theme) = presentation.get("theme").filter(|t| t.is_object())
    {
        update.insert("theme".into(), theme.clone());
    }
    Ok(Value::Object(update).to_string().into_bytes())
}

struct ChannelBody(tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>);

impl futures_core::Stream for ChannelBody {
    type Item = Result<Bytes, std::io::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

fn with_headers(status: u16, headers: &reqwest::header::HeaderMap, body: Body) -> Response {
    let mut resp = Response::new(body);
    *resp.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    *resp.headers_mut() = forward_headers(headers, RESPONSE_DROP);
    resp
}

/// Forward `req` to Presenton Cloud when it applies; otherwise hand the
/// request back untouched. `owner` is the signed-in user (`None` in
/// single-user mode, where `allow_unowned` is set).
pub async fn maybe_proxy(state: &AppState, req: Request, owner: Option<uuid::Uuid>, allow_unowned: bool) -> Result<Response, Request> {
    let path = req.uri().path().to_owned();
    if (owner.is_none() && !allow_unowned) || !should_proxy(&path) || !method_supported(&path, req.method()) {
        return Err(req);
    }
    if path.starts_with(COMMUNITY_PRESENTATIONS_PATH) && !crate::community::enabled() {
        return Ok(community_response(crate::community::http_error(
            404,
            "community_disabled",
            "Community is disabled for this deployment.",
            false,
        )));
    }
    let query = req.uri().query().unwrap_or("").to_owned();
    let settings = match crate::provider_settings::get(&state.db, &state.user_config_path).await {
        Ok(s) => s,
        Err(e) => return Ok(crate::error::ApiError::Internal(e).into_response()),
    };
    if settings.get("LLM").and_then(Value::as_str) != Some("presenton") {
        if query_value(&query, "presenton_cloud_only").as_deref() == Some("true") {
            return Ok(detail_response(409, "Presenton cloud templates were requested but Presenton is not selected"));
        }
        return Err(req);
    }
    let provider = match super::get_provider(&state.db, ISSUER).await {
        Ok(p) => p,
        Err(e) => return Ok(crate::error::ApiError::from(e).into_response()),
    };
    let Some(provider) = provider.filter(super::Provider::has_credentials) else {
        return Ok(detail_response(503, "Presenton is selected but the global provider is not connected"));
    };
    if !asset_belongs_to(&path, &provider.subject) {
        return Err(req);
    }
    Ok(proxy(state, req, owner, &path, &query).await)
}

#[allow(clippy::too_many_lines)] // one flow, as `maybe_proxy_presenton_cloud_request`
async fn proxy(state: &AppState, req: Request, owner: Option<uuid::Uuid>, path: &str, query: &str) -> Response {
    let method = req.method().clone();
    let headers = forward_headers(req.headers(), REQUEST_DROP);
    let Ok(body) = axum::body::to_bytes(req.into_body(), crate::validate::MAX_BODY_BYTES).await else {
        return crate::validate::too_large().into_response();
    };
    let payload = json_object(&body);
    if !crate::community::enabled() && payload.as_ref().is_some_and(|p| p.get("community_design_ids").is_some_and(truthy)) {
        return community_response(crate::community::http_error(
            422,
            "community_references_disabled",
            "Community design references are disabled for this deployment.",
            false,
        ));
    }
    let (presentation_id, mode) = resolve_context(state, owner, path, query, payload.as_ref()).await;

    let mut upstream_path = path.to_owned();
    let mut upstream_method = method.clone();
    let mut upstream_body = body.to_vec();
    if let Some(rest) = path.strip_prefix("/api/v1/async-tasks") {
        upstream_path = format!("/api/v3/async-task{rest}");
    } else if let Some(rest) = path.strip_prefix("/api/v1/ppt/chat/") {
        upstream_path = format!("/api/v3/chat/{rest}");
    } else if let Some(rest) = path.strip_prefix(COMMUNITY_PRESENTATIONS_PATH) {
        upstream_path = format!("/api/v3/community/presentations{rest}");
    } else if path == "/api/v1/ppt/presentation/create" && mode == "smart" {
        upstream_path = "/api/v2/ppt/presentation/generate-html/init".into();
    } else if let Some(rest) = path.strip_prefix("/api/v1/ppt/presentation/stream/").filter(|_| mode == "smart") {
        upstream_path = format!("/api/v2/ppt/presentation/stream/{rest}");
    } else if path == "/api/v1/ppt/presentation/update" && mode == "smart" {
        if let (Some(id), Some(p)) = (presentation_id, payload.as_ref()) {
            upstream_body = smart_update_payload(p, id).to_string().into_bytes();
        }
        upstream_path = "/api/v2/ppt/presentation/update".into();
        upstream_method = Method::PUT;
    } else if path == "/api/v1/ppt/presentation/slide_update" {
        let slide = payload.as_ref().and_then(|p| p.get("slide")).and_then(Value::as_object);
        let (Some(id), Some(slide)) = (presentation_id, slide) else {
            return detail_response(400, "A valid presentation slide is required");
        };
        match merge_single_slide_update(state, id, mode, slide).await {
            Ok(b) => upstream_body = b,
            Err(e) => return cloud_error_response(&e),
        }
        upstream_path = if mode == "smart" { "/api/v2/ppt/presentation/update" } else { "/api/v1/ppt/presentation/update" }.into();
        upstream_method = if mode == "smart" { Method::PUT } else { Method::PATCH };
    }

    let upstream = match super::open_response(state, ISSUER, upstream_method, &upstream_path, query, headers, Some(upstream_body)).await {
        Ok(r) => r,
        Err(e) => return cloud_error_response(&e),
    };
    let status = upstream.status().as_u16();
    let resp_headers = upstream.headers().clone();

    if path.starts_with(COMMUNITY_PRESENTATIONS_PATH) && status >= 400 {
        let body = upstream.bytes().await.unwrap_or_default();
        let not_found = if path.trim_end_matches('/') == COMMUNITY_PRESENTATIONS_PATH {
            "The Community gallery endpoint was not found. Check the Presenton Cloud connection."
        } else {
            "The requested community presentation was not found or is no longer shared."
        };
        return community_response(crate::community::upstream_error(status, &body, not_found));
    }

    let is_success = (200..300).contains(&status);
    let is_chat_stream = path.ends_with("/chat/message/stream");
    let is_presentation_stream = path.starts_with("/api/v1/ppt/presentation/stream/") || path.starts_with("/api/v2/ppt/presentation/stream/");
    let is_create = path == "/api/v1/ppt/presentation/create" || path == "/api/v2/ppt/presentation/generate-html/init";
    let should_buffer = is_create || EDIT_PATHS.contains(&path) || (path.starts_with("/api/v1/ppt/chat/") && !is_chat_stream);

    if should_buffer {
        let mut body = upstream.bytes().await.unwrap_or_default().to_vec();
        let mut response_payload = json_object(&body);
        if is_success && is_create {
            if path == "/api/v1/ppt/presentation/create" && mode == "smart"
                && let Some(rp) = &response_payload
            {
                let mut created = payload.clone().unwrap_or_default();
                created.insert("id".into(), rp.get("presentation_id").cloned().unwrap_or(Value::Null));
                created.insert("version".into(), json!("v2-standard"));
                created.insert("generation_mode".into(), json!("smart"));
                created.insert("fonts".into(), rp.get("fonts").filter(|f| truthy(f)).cloned().unwrap_or_else(|| json!({})));
                created.insert("slides".into(), json!([]));
                body = Value::Object(created.clone()).to_string().into_bytes();
                response_payload = Some(created);
            }
            if let (Some(request), Some(created)) = (&payload, &response_payload)
                && let Err(e) = persistence::presentation_created(&state.db, owner, request, created).await
            {
                return crate::error::ApiError::from(e).into_response();
            }
        } else if is_success
            && let Some(id) = presentation_id
            && (EDIT_PATHS.contains(&path) || path == "/api/v1/ppt/chat/message")
        {
            sync_cloud_presentation(state, owner, id, mode).await;
        }
        return with_headers(status, &resp_headers, Body::from(body));
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let (state, mode) = (state.clone(), mode.to_owned());
    let watch_complete = is_success && (is_presentation_stream || is_chat_stream);
    tokio::spawn(async move {
        let mut upstream = upstream;
        let mut buffer = Vec::new();
        let (mut saw_complete, mut synced) = (false, false);
        loop {
            let chunk = match upstream.chunk().await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(e) => {
                    let _ = tx.send(Err(std::io::Error::other(e))).await;
                    break;
                }
            };
            if watch_complete {
                buffer.extend_from_slice(&chunk);
                for p in complete_payloads_from_sse(&mut buffer) {
                    saw_complete = true;
                    if let Some(presentation) = p.get("presentation").and_then(Value::as_object) {
                        if let Err(e) = persistence::presentation_complete(&state.db, owner, presentation, Some(&mode)).await {
                            tracing::warn!("Could not mirror cloud presentation locally: {e}");
                        }
                        synced = true;
                    } else if let Some(id) = presentation_id.filter(|_| mode == "smart" || is_chat_stream) {
                        sync_cloud_presentation(&state, owner, id, &mode).await;
                        synced = true;
                    }
                }
            }
            if tx.send(Ok(chunk)).await.is_err() {
                break;
            }
        }
        if saw_complete
            && !synced
            && let Some(id) = presentation_id.filter(|_| mode == "smart" || is_chat_stream)
        {
            sync_cloud_presentation(&state, owner, id, &mode).await;
        }
    });
    with_headers(status, &resp_headers, Body::from_stream(ChannelBody(rx)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_and_assets() {
        assert!(should_proxy("/api/v1/ppt/presentation/create"));
        assert!(should_proxy("/api/v1/async-tasks/x"));
        assert!(!should_proxy("/api/v1/ppt/presentation/all"));
        let subject = "28944da3-87fa-4fa9-9659-1d37b33762db";
        assert!(asset_belongs_to(&format!("/app_data/images/users/{subject}/a.png"), subject));
        assert!(!asset_belongs_to("/app_data/images/users/other/a.png", subject));
        assert!(asset_belongs_to("/api/v1/ppt/chat/x", subject));
    }

    #[test]
    fn sse_complete_frames() {
        let mut buf = b"data: {\"type\":\"chunk\"}\n\ndata: {\"type\":\"complete\",\"presentation\":{}}\r\n\ndata: {\"type\":\"comp".to_vec();
        let got = complete_payloads_from_sse(&mut buf);
        assert_eq!(got.len(), 1);
        assert_eq!(buf, b"data: {\"type\":\"comp");
    }

    #[test]
    fn smart_update() {
        let id = uuid::Uuid::nil();
        let p = json!({"title": "T", "slides": [{"id": "s", "html_content": "<p/>", "x": 1}, 3]});
        let out = smart_update_payload(p.as_object().expect("obj"), id);
        assert_eq!(out["slides"][0]["html"], json!("<p/>"));
        assert_eq!(out["slides"].as_array().map(Vec::len), Some(1));
        assert!(out.get("n_slides").is_none());
    }
}
