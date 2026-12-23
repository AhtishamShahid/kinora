//! HTTP routes, grouped like the old routers.

pub mod admin;
pub mod auth;
pub mod chat;
pub mod codex;
pub mod community;
pub mod documents;
pub mod export;
pub mod files;
pub mod fonts;
pub mod generation_v2;
pub mod icons;
pub mod images;
pub mod llm;
pub mod mcp;
pub mod next_api;
pub mod outlines;
pub mod presentation_gen;
pub mod ppt;
pub mod presenton_cloud;
pub mod slide;
pub mod tasks;
pub mod template_v2;
pub mod templates;

use axum::Router;
use axum::middleware;

use crate::state::AppState;

/// The full application router.
pub fn app(state: AppState) -> Router {
    let inner = Router::new()
        .merge(auth::router())
        .merge(admin::router())
        .merge(ppt::router())
        .merge(outlines::router())
        .merge(presentation_gen::router())
        .merge(slide::router())
        .merge(generation_v2::router())
        .merge(tasks::router())
        .merge(templates::router())
        .merge(template_v2::router())
        .merge(fonts::router())
        .merge(icons::router())
        .merge(images::router())
        .merge(llm::router())
        .merge(files::router())
        .merge(documents::router())
        .merge(next_api::router())
        .merge(codex::router())
        .merge(chat::router())
        .merge(community::router())
        .merge(presenton_cloud::router())
        .merge(mcp::router())
        .merge(export::router())
        .layer(middleware::from_fn_with_state(state.clone(), crate::auth::principal::gate))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(axum::extract::DefaultBodyLimit::max(crate::validate::MAX_BODY_BYTES))
        .with_state(state);
    // Runs before `inner` routes the request.
    Router::new().fallback_service(inner).layer(middleware::map_request(decode_api_slashes))
}

/// Starlette routes on the percent-decoded path, so an encoded slash in an
/// API path parameter (`/fonts/delete/..%2Fx`) never matches a one-segment
/// route and answers 404. axum routes on the raw path; decode `%2F` first.
async fn decode_api_slashes(mut req: axum::extract::Request) -> axum::extract::Request {
    let uri = req.uri();
    let path = uri.path();
    if path.starts_with("/api/") && (path.contains("%2F") || path.contains("%2f")) {
        let decoded = path.replace("%2F", "/").replace("%2f", "/");
        let rebuilt = match uri.query() {
            Some(q) => format!("{decoded}?{q}"),
            None => decoded,
        };
        if let Ok(pq) = rebuilt.parse::<axum::http::uri::PathAndQuery>() {
            let mut parts = uri.clone().into_parts();
            parts.path_and_query = Some(pq);
            if let Ok(new) = axum::http::Uri::from_parts(parts) {
                *req.uri_mut() = new;
            }
        }
    }
    req
}

fn is_fastapi(uri: &axum::http::Uri) -> bool {
    let p = uri.path();
    p.starts_with("/api/v1/") || p.starts_with("/api/v2/")
}

/// FastAPI's route miss (enveloped like every API error); elsewhere the web
/// UI (`ui_proxy`, upstream's nginx `location /`) when configured, else a bare 404.
async fn not_found(req: axum::extract::Request) -> axum::response::Response {
    use axum::response::IntoResponse;
    let uri = req.uri().clone();
    if !is_fastapi(&uri)
        && let Some(ui) = crate::ui_proxy::get()
    {
        return ui.forward(req).await;
    }
    if is_fastapi(&uri) {
        crate::error::ApiError::http(404, "Not Found").into_response()
    } else {
        axum::http::StatusCode::NOT_FOUND.into_response()
    }
}

async fn method_not_allowed(uri: axum::http::Uri) -> axum::response::Response {
    use axum::response::IntoResponse;
    if is_fastapi(&uri) {
        crate::error::ApiError::http(405, "Method Not Allowed").into_response()
    } else {
        axum::http::StatusCode::METHOD_NOT_ALLOWED.into_response()
    }
}
