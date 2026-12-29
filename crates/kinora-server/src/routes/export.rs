//! The Next.js export routes (`app/api/export-presentation/route.ts`,
//! `.../file/route.ts`, `app/api/export-presentation-data/[id]/route.ts`).
//! FastAPI's `/api/v1/ppt/presentation/{id}/export` lives with the other
//! presentation routes and calls [`crate::export::export_presentation`].

use std::path::{Component, Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as UrlPath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use crate::auth::principal::{Owner, user_from_cookie};
use crate::error::ApiError;
use crate::export::{self, Format};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/export-presentation", post(export_presentation).layer(DefaultBodyLimit::max(crate::validate::MAX_SETTINGS_BYTES)))
        .route("/api/export-presentation/file", get(export_file))
        .route("/api/export-presentation-data/{id}", get(export_data))
}

fn reply(status: u16, body: &Value) -> Response {
    (StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), axum::Json(body)).into_response()
}

/// `authStatusForRequest`: authenticated, admin, user id (none in single-user mode).
struct AuthStatus {
    authenticated: bool,
    admin: bool,
    user_id: Option<uuid::Uuid>,
}

async fn auth_status(state: &AppState, headers: &HeaderMap) -> AuthStatus {
    if state.config.disable_auth {
        return AuthStatus { authenticated: true, admin: true, user_id: None };
    }
    match user_from_cookie(state, headers).await {
        Ok(Some(u)) => AuthStatus { authenticated: true, admin: u.is_superuser, user_id: Some(u.id) },
        _ => AuthStatus { authenticated: false, admin: false, user_id: None },
    }
}

/// JavaScript `encodeURIComponent`.
const URI_COMPONENT: &AsciiSet =
    &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'!').remove(b'~').remove(b'*').remove(b'\'').remove(b'(').remove(b')');

/// `buildExportDownloadUrl(outPath)`.
fn download_url(state: &AppState, out: &Path) -> Result<String, String> {
    let exports = crate::temp_files::abspath(&state.config.app_data_dir).join("exports");
    let rel = out.strip_prefix(&exports).ok().filter(|r| !r.as_os_str().is_empty()).ok_or("Export finished outside the configured exports directory.")?;
    let rel = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
    Ok(format!("/api/export-presentation/file?name={}", utf8_percent_encode(&rel, URI_COMPONENT)))
}

async fn export_presentation(State(state): State<AppState>, headers: HeaderMap, body: String) -> Response {
    let auth = auth_status(&state, &headers).await;
    if !auth.authenticated {
        return reply(401, &json!({ "detail": "Unauthorized" }));
    }
    let invalid = || reply(400, &json!({ "error": "Invalid export request JSON body" }));
    if body.trim().is_empty() {
        return invalid();
    }
    let Ok(Value::Object(body)) = serde_json::from_str::<Value>(&body) else { return invalid() };
    let id = match body.get("id") {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_owned(),
        _ => return reply(400, &json!({ "error": "Missing Presentation ID" })),
    };
    let Some(format) = body.get("format").and_then(Value::as_str).and_then(Format::parse) else {
        return reply(400, &json!({ "error": "Invalid export format" }));
    };
    let title = body.get("title").and_then(Value::as_str);
    let result = match export::export_for_next(&state, auth.user_id, &id, title, format).await {
        Ok(path) => download_url(&state, &path),
        Err(e) => Err(e),
    };
    match result {
        Ok(path) => reply(200, &json!({ "success": true, "path": path })),
        Err(message) => {
            tracing::error!("[export-presentation:{}] {message}", format.ext());
            reply(500, &json!({ "error": message, "success": false }))
        }
    }
}

/// Node's `path.normalize` for a relative POSIX path.
fn normalize(p: &str) -> String {
    let trailing = p.ends_with('/');
    let mut out: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." if out.last().is_some_and(|l| *l != "..") => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let mut s = out.join("/");
    if s.is_empty() {
        s.push('.');
    }
    if trailing && !s.ends_with('/') {
        s.push('/');
    }
    s
}

/// `getSafeExportName`.
fn safe_export_name(name: Option<&str>, user_id: Option<uuid::Uuid>, admin: bool) -> Option<String> {
    let name = name.filter(|n| !n.is_empty() && !n.contains('\\') && !n.starts_with('/'))?;
    let normalized = normalize(name);
    if normalized == ".." || normalized.starts_with("../") {
        return None;
    }
    let Some(uid) = user_id else { return Some(normalized) };
    let parts: Vec<&str> = normalized.split('/').collect();
    if parts[0] == "users" {
        return (parts.len() >= 3 && parts[1] == uid.hyphenated().to_string()).then_some(normalized);
    }
    (admin && parts.len() == 1).then_some(normalized)
}

/// `contentDisposition(filename)`.
fn content_disposition(filename: &str) -> String {
    let fallback: String = filename.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{}", utf8_percent_encode(filename, URI_COMPONENT))
}

async fn export_file(State(state): State<AppState>, headers: HeaderMap, Query(q): Query<Vec<(String, String)>>, req: Request) -> Response {
    let auth = auth_status(&state, &headers).await;
    if !auth.authenticated {
        return reply(401, &json!({ "detail": "Unauthorized" }));
    }
    let name = q.iter().find(|(k, _)| k == "name").map(|(_, v)| v.as_str());
    let Some(filename) = safe_export_name(name, auth.user_id, auth.admin) else {
        return reply(400, &json!({ "error": "Invalid export file name" }));
    };
    let exports = crate::temp_files::abspath(&state.config.app_data_dir).join("exports");
    let not_found = || reply(404, &json!({ "error": "Export file not found" }));
    let Ok(real_exports) = crate::temp_files::canonicalize(&exports) else { return not_found() };
    let Ok(real_file) = crate::temp_files::canonicalize(exports.join(&filename)) else { return not_found() };
    if real_file != real_exports && !real_file.starts_with(&real_exports) {
        return reply(403, &json!({ "error": "Access denied" }));
    }
    if !real_file.is_file() {
        return reply(500, &json!({ "error": "Failed to download export file" }));
    }
    serve_export(&real_file, &filename, req).await
}

async fn serve_export(path: &PathBuf, requested: &str, req: Request) -> Response {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let ctype = match ext.as_str() {
        "pdf" => "application/pdf",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    };
    let mut basename = Path::new(requested).components().filter_map(|c| match c {
        Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
        _ => None,
    });
    let basename = basename.next_back().unwrap_or_default();
    let mime: mime::Mime = ctype.parse().unwrap_or(mime::APPLICATION_OCTET_STREAM);
    let (parts, _) = req.into_parts();
    let get = Request::from_parts(parts, Body::empty());
    let Ok(mut res) = tower_http::services::ServeFile::new_with_mime(path, &mime).oneshot(get).await;
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(v) = HeaderValue::from_str(&content_disposition(&basename)) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    res.map(Body::new)
}

async fn export_data(State(state): State<AppState>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Response {
    if id.is_empty() {
        return reply(400, &json!({ "detail": "Missing presentation id" }));
    }
    let cookie = headers.get("x-export-cookie").and_then(|v| v.to_str().ok()).map_or("", str::trim);
    if cookie.is_empty() {
        return reply(401, &json!({ "detail": "Unauthorized" }));
    }
    let mut forwarded = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(cookie) {
        forwarded.insert(header::COOKIE, v);
    }
    // What `GET /api/v1/ppt/presentation/{id}` answers for that cookie.
    let owner = if state.config.disable_auth {
        Owner(None)
    } else {
        match user_from_cookie(&state, &forwarded).await {
            Ok(Some(u)) => Owner(Some(u.id)),
            _ => return ApiError::unauthorized_raw().into_response(),
        }
    };
    let mut res = match crate::routes::outlines::load(&state, owner, &id).await {
        Ok(p) => match crate::presentations::slides(&state.db, owner, p.id).await {
            Ok(slides) => reply(200, &p.with_slides(&slides)),
            Err(e) => ApiError::from(e).into_response(),
        },
        Err(e) => e.into_response(),
    };
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_names_follow_the_next_route() {
        let uid = uuid::Uuid::nil();
        let me = Some(uid);
        assert_eq!(safe_export_name(Some("../../etc/passwd"), me, true), None);
        assert_eq!(safe_export_name(Some("users/nobody/x.pdf"), me, true), None);
        assert_eq!(safe_export_name(Some(&format!("users/{uid}/x.pdf")), me, false), Some(format!("users/{uid}/x.pdf")));
        assert_eq!(safe_export_name(Some(&format!("users/{uid}/../../x.pdf")), me, true), Some("x.pdf".into()));
        assert_eq!(safe_export_name(Some("x.pdf"), me, false), None);
        assert_eq!(safe_export_name(Some("x.pdf"), None, false), Some("x.pdf".into()));
        assert_eq!(safe_export_name(Some("/abs"), None, true), None);
        assert_eq!(safe_export_name(Some("a\\b"), None, true), None);
        assert_eq!(normalize("a/./b//c/../d/"), "a/b/d/");
        assert_eq!(content_disposition("Coffee 2026_x.pdf"), "attachment; filename=\"Coffee_2026_x.pdf\"; filename*=UTF-8''Coffee%202026_x.pdf");
        assert_eq!(utf8_percent_encode("users/a b/x.pdf", URI_COMPONENT).to_string(), "users%2Fa%20b%2Fx.pdf");
    }
}
