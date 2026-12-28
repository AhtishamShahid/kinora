//! The web UI (`ui/`): static files, answered for every path no other route takes.
//!
//! `PRESENTON_UI_DIR` has the build: `index.html`, `assets/` under names that change with their
//! contents, and `.br`/`.gz` files beside what compresses. Then come the public files
//! ([`Config::public_dir`](crate::config::Config::public_dir)): fonts and pictures that decks refer
//! to as well. The pages are drawn in the browser, so each of them is `index.html`.

use std::path::Path;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value};

use super::files;
use crate::state::AppState;

const PAGES: &[&str] = &[
    "/",
    "/dashboard",
    "/templates",
    "/community",
    "/settings",
    "/admin",
    "/upload",
    "/outline",
    "/documents-preview",
    "/presentation",
    "/custom-template",
    "/template-preview",
];
/// Settings upstream's server components took from the environment.
const ENVIRONMENT: &[&str] = &["PRESENTATION_GENERATION_MODE", "PRESENTON_COMMUNITY_ENABLED"];

/// What the UI answers to `req`; without a UI, that there is nothing.
pub async fn serve(State(state): State<AppState>, req: Request) -> Response {
    let Some(ui) = state.config.ui_dir.as_deref() else { return StatusCode::NOT_FOUND.into_response() };
    let path = files::decoded(req.uri().path());
    if path.starts_with("/api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if path == "/ui-env.js" {
        return environment(state.config.disable_auth);
    }
    let is_file = path.rsplit('/').next().is_some_and(|name| name.contains('.'));
    if !is_file {
        return page(ui, &path, req).await;
    }
    let caching = if path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else if path.starts_with("/vendor/") {
        "public, max-age=86400"
    } else {
        "no-cache"
    };
    let public = state.config.public_dir();
    for root in [ui, &public] {
        if let Some(file) = files::resolve(root, path.trim_start_matches('/'), true)
            && file.is_file()
        {
            let mut response = files::serve_compressed(&file, caching, req).await;
            if path.starts_with("/vendor/fonts/") {
                // Previews in sandboxed frames have no origin of their own.
                response.headers_mut().insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            }
            return response;
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn page(ui: &Path, path: &str, mut req: Request) -> Response {
    let known = path == "/" || PAGES.contains(&path.trim_end_matches('/'));
    if !known {
        // The page saying so is sent in full, whatever the browser has of `index.html`.
        for name in [header::IF_MODIFIED_SINCE, header::IF_NONE_MATCH, header::RANGE] {
            req.headers_mut().remove(name);
        }
    }
    let mut response = files::serve_compressed(&ui.join("index.html"), "no-cache", req).await;
    if !known && response.status() == StatusCode::OK {
        *response.status_mut() = StatusCode::NOT_FOUND;
    }
    response
}

/// `window.env`, on top of what the desktop app has set.
fn environment(disable_auth: bool) -> Response {
    let mut env: Map<String, Value> =
        ENVIRONMENT.iter().filter_map(|name| Some(((*name).to_owned(), std::env::var(name).ok()?.into()))).collect();
    env.insert("DISABLE_AUTH".to_owned(), disable_auth.to_string().into());
    let script = format!("window.env=Object.assign(window.env||{{}},{});", Value::Object(env));
    ([(header::CONTENT_TYPE, "text/javascript"), (header::CACHE_CONTROL, "no-store")], script).into_response()
}
