//! Files the old nginx front door served directly: `/static/*` (bundled UI
//! assets), `/app_data/*` (generated and uploaded files, mostly behind
//! `auth_request`), plus FastAPI's `/docs` and `/openapi.json`.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::auth::principal;
use crate::state::AppState;

/// Bundled `docs` assets: FastAPI's Swagger UI pages and the OpenAPI document.
const SWAGGER_UI: &str = include_str!("../../data/swagger-ui.html");
const SWAGGER_OAUTH2_REDIRECT: &str = include_str!("../../data/swagger-oauth2-redirect.html");
// TODO(phase 1): generate the document from the routes instead of shipping
// the old stack's (identical) one.
const OPENAPI_JSON: &str = include_str!("../../data/openapi.json");

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/static/{*path}", get(static_file))
        .route("/app_data/{*path}", get(app_data_file))
        .route("/docs", get(|| async { Html(SWAGGER_UI) }))
        .route("/docs/oauth2-redirect", get(|| async { Html(SWAGGER_OAUTH2_REDIRECT) }))
        .route("/openapi.json", get(|| async { ([(header::CONTENT_TYPE, "application/json")], OPENAPI_JSON) }))
}

/// nginx's `mime.types`: extension → type (anything else is
/// `application/octet-stream`, the `default_type`).
fn mime_types() -> &'static HashMap<String, &'static str> {
    static TABLE: OnceLock<HashMap<String, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let src: &'static str = include_str!("../../data/nginx-mime.types");
        let mut map = HashMap::new();
        for stmt in src.split(';') {
            let mut words = stmt.split_whitespace().filter(|w| *w != "types" && *w != "{" && *w != "}");
            let Some(kind) = words.next() else { continue };
            for ext in words {
                map.insert(ext.to_ascii_lowercase(), kind);
            }
        }
        map
    })
}

fn mime_for(path: &Path) -> &'static str {
    path.extension()
        .and_then(|e| e.to_str())
        .and_then(|e| mime_types().get(&e.to_ascii_lowercase()).copied())
        .unwrap_or("application/octet-stream")
}

fn status(code: StatusCode) -> Response {
    code.into_response()
}

/// Resolve `rel` (already percent-decoded) under `root`, refusing `..`,
/// absolute components and (like `disable_symlinks on`) any symlink.
pub(super) fn resolve(root: &Path, rel: &str, follow_symlinks: bool) -> Option<PathBuf> {
    let mut path = root.to_path_buf();
    for c in Path::new(rel).components() {
        match c {
            // A drive in the middle of a path (Windows) would replace what comes before it.
            Component::Normal(n) if n.to_string_lossy().contains(crate::temp_files::is_path_syntax) => return None,
            Component::Normal(n) => {
                path.push(n);
                if !follow_symlinks && std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
                    return None;
                }
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(path)
}

async fn serve(path: &Path, cache_control: &'static str, req: Request) -> Response {
    match tokio::fs::metadata(path).await {
        Ok(m) if m.is_file() => {}
        // nginx: a directory without autoindex is forbidden.
        Ok(m) if m.is_dir() => return status(StatusCode::FORBIDDEN),
        _ => return status(StatusCode::NOT_FOUND),
    }
    send(file(path), cache_control, req).await
}

/// `path`, or the `.br` or `.gz` beside it if the client takes that.
pub(super) async fn serve_compressed(path: &Path, cache_control: &'static str, req: Request) -> Response {
    send(file(path).precompressed_br().precompressed_gzip(), cache_control, req).await
}

fn file(path: &Path) -> ServeFile {
    let mime: mime::Mime = mime_for(path).parse().unwrap_or(mime::APPLICATION_OCTET_STREAM);
    ServeFile::new_with_mime(path, &mime)
}

async fn send(file: ServeFile, cache_control: &'static str, req: Request) -> Response {
    let Ok(mut res) = file.oneshot(req).await;
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_control));
    res.map(Body::new)
}

pub(super) fn decoded(path: &str) -> String {
    percent_encoding::percent_decode_str(path).decode_utf8_lossy().into_owned()
}

/// `location /static/ { alias …/fastapi/static/; }`
async fn static_file(State(state): State<AppState>, req: Request) -> Response {
    let rel = decoded(req.uri().path().trim_start_matches("/static/"));
    if let Some(svg) = crate::icons::bundled::icon(&rel) {
        return ([(header::CONTENT_TYPE, "image/svg+xml"), (header::CACHE_CONTROL, "public, immutable")], svg).into_response();
    }
    match resolve(&state.config.static_dir, &rel, true) {
        Some(p) => serve(&p, "public, immutable", req).await,
        None => status(StatusCode::NOT_FOUND),
    }
}

/// The `/app_data/<area>/` locations. `fonts` and `templates` are public;
/// the rest go through `auth_request` (`/api/v1/auth/verify`): 401 without a
/// session or key, 403 for someone else's file. Other areas were never
/// exposed (they fell through to the UI, which answered 404).
async fn app_data_file(State(state): State<AppState>, headers: HeaderMap, req: Request) -> Response {
    let raw = req.uri().path().to_owned();
    let rel = decoded(raw.trim_start_matches("/app_data/"));
    let area = rel.split('/').next().unwrap_or_default();
    match area {
        "fonts" | "templates" => {}
        "images" | "exports" | "uploads" | "pptx-to-html" | "pptx-to-json" => {
            if !state.config.disable_auth {
                match principal::resolve(&state, &headers).await {
                    Ok(Some(p)) => {
                        if !crate::app_data::is_authorized(&raw, &state.config.app_data_dir, p.user.id, p.is_admin()) {
                            return status(StatusCode::FORBIDDEN);
                        }
                    }
                    Ok(None) => return status(StatusCode::UNAUTHORIZED),
                    Err(_) => return status(StatusCode::INTERNAL_SERVER_ERROR),
                }
            }
        }
        _ => return status(StatusCode::NOT_FOUND),
    }
    match resolve(&state.config.app_data_dir, &rel, false) {
        Some(p) => {
            let mut res = serve(&p, "private, max-age=31536000", req).await;
            // Preview fonts are fetched from an opaque origin by the export
            // runtime (`_OwnerScopedStaticFiles.get_response`).
            let parts: Vec<String> = rel.split('/').map(str::to_owned).collect();
            if crate::app_data::is_public_font(&parts) {
                res.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            }
            res
        }
        None => status(StatusCode::NOT_FOUND),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nginx_mime_table() {
        assert_eq!(mime_for(Path::new("a.svg")), "image/svg+xml");
        assert_eq!(mime_for(Path::new("a.JS")), "application/javascript");
        assert_eq!(mime_for(Path::new("a.ttf")), "application/octet-stream");
        assert_eq!(mime_for(Path::new("a.jpg")), "image/jpeg");
    }

    #[test]
    fn refuses_escapes() {
        let root = Path::new("/srv");
        assert!(resolve(root, "../etc/passwd", true).is_none());
        assert!(resolve(root, "/etc/passwd", true).is_none());
        assert_eq!(resolve(root, "a/./b.png", true), Some(PathBuf::from("/srv/a/b.png")));
    }
}
