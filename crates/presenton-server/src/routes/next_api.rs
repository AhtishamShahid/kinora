//! The Next.js server's own `/api/*` routes (not FastAPI's `/api/v1`): the
//! settings page's provider config, telemetry and key flags, GitHub stars.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::auth::principal::user_from_cookie;
use crate::error::ApiError;
use crate::icons::repaint;
use crate::routes::admin;
use crate::runtime_config;
use crate::state::AppState;
use crate::user_config;
use crate::validate::Form;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/runtime-config", get(runtime_config))
        .route("/api/user-config", get(read_user_config).post(write_user_config))
        .route("/api/has-required-key", get(has_required_key))
        .route("/api/telemetry-status", get(telemetry_status))
        .route("/api/github-stars", get(github_stars))
        .route("/api/update-svg", get(update_svg))
        .route("/api/upload-image", axum::routing::post(upload_image))
}

fn reply(status: u16, body: Value) -> Response {
    (StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), Json(body)).into_response()
}

#[derive(PartialEq, Eq)]
enum Role {
    Anonymous,
    User,
    Admin,
}

/// `authStatusForRequest`: what `/api/v1/auth/status` says for the cookie
/// (role, and the user id, which single-user mode doesn't have).
async fn auth_status(state: &AppState, headers: &HeaderMap) -> (Role, Option<uuid::Uuid>) {
    if state.config.disable_auth {
        return (Role::Admin, None);
    }
    match user_from_cookie(state, headers).await {
        Ok(Some(u)) if u.is_superuser => (Role::Admin, Some(u.id)),
        Ok(Some(u)) => (Role::User, Some(u.id)),
        _ => (Role::Anonymous, None),
    }
}

async fn role(state: &AppState, headers: &HeaderMap) -> Role {
    auth_status(state, headers).await.0
}

async fn update_svg(State(state): State<AppState>, RawQuery(query): RawQuery) -> Response {
    let static_dir = state.config.static_dir.clone();
    let icon = tokio::task::spawn_blocking(move || repaint::repaint(&static_dir, &query.unwrap_or_default())).await;
    match icon.unwrap_or(Err((500, "Error processing SVG"))) {
        Ok(svg) => ([(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], svg).into_response(),
        Err((status, error)) => reply(status, json!({ "error": error })),
    }
}

fn unauthorized() -> Response {
    reply(401, json!({ "detail": "Unauthorized" }))
}

async fn runtime_config(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if role(&state, &headers).await == Role::Anonymous {
        return unauthorized();
    }
    match runtime_config::read(state.config.user_config_path.as_deref()) {
        Ok(v) => reply(200, v),
        Err(_) => reply(200, json!({ "configured": false, "config": {} })),
    }
}

/// FastAPI's answer, passed through as the Next route did.
fn forwarded(result: Result<Value, ApiError>) -> Response {
    match result {
        Ok(v) => reply(200, v),
        Err(e) => e.into_response(),
    }
}

async fn read_user_config(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match role(&state, &headers).await {
        Role::Anonymous => unauthorized(),
        // Regular users get the effective selection, never shared secrets.
        Role::User => match runtime_config::read(state.config.user_config_path.as_deref()) {
            Ok(v) => reply(200, v["config"].clone()),
            Err(_) => reply(500, json!({ "error": "Unable to read provider settings", "status": 500 })),
        },
        Role::Admin => forwarded(admin::settings_payload(&state).await),
    }
}

async fn write_user_config(State(state): State<AppState>, headers: HeaderMap, body: String) -> Response {
    match role(&state, &headers).await {
        Role::Anonymous => return unauthorized(),
        Role::User => return reply(403, json!({ "detail": "Admin access required" })),
        Role::Admin => {}
    }
    let content_type = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    if content_type.split(';').next().unwrap_or_default().trim().to_lowercase() != "application/json" {
        return reply(415, json!({ "error": "Content-Type must be application/json" }));
    }
    let invalid = || reply(400, json!({ "error": "Invalid user config JSON body", "status": 400 }));
    if body.trim().is_empty() {
        return invalid();
    }
    match serde_json::from_str::<Value>(&body) {
        Ok(Value::Object(incoming)) => forwarded(admin::save_settings(&state, &incoming).await),
        _ => invalid(),
    }
}

fn file_string(state: &AppState, key: &str) -> Option<Value> {
    let path = state.config.user_config_path.as_deref()?;
    user_config::read(path).get(key).cloned()
}

async fn has_required_key(State(state): State<AppState>) -> Response {
    let from_file = match file_string(&state, "OPENAI_API_KEY") {
        Some(Value::String(s)) if !s.is_empty() => Some(s),
        _ => None,
    };
    let key = from_file.or_else(|| std::env::var("OPENAI_API_KEY").ok()).unwrap_or_default();
    reply(200, json!({ "hasKey": !key.trim().is_empty() }))
}

async fn telemetry_status(State(state): State<AppState>) -> Response {
    let is_true = |s: &str| s == "true" || s == "True";
    let env_disabled = std::env::var("DISABLE_ANONYMOUS_TRACKING").is_ok_and(|v| is_true(&v));
    let file_disabled = matches!(file_string(&state, "DISABLE_ANONYMOUS_TRACKING"), Some(Value::String(s)) if is_true(&s));
    reply(200, json!({ "telemetryEnabled": !(env_disabled || file_disabled) }))
}

const GITHUB_REPOSITORY_API_URL: &str = "https://api.github.com/repos/presenton/presenton";
/// `export const revalidate = 3600`.
const STARS_TTL: Duration = Duration::from_hours(1);

async fn github_stars(State(state): State<AppState>) -> Response {
    static CACHE: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    let cached = *CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, stars)) = cached
        && at.elapsed() < STARS_TTL
    {
        return reply(200, json!({ "stars": stars }));
    }
    let failed = || reply(502, json!({ "error": "Failed to fetch GitHub stars" }));
    let response = state
        .http
        .get(crate::outbound::url(GITHUB_REPOSITORY_API_URL).as_ref())
        .header(header::ACCEPT, "application/vnd.github+json")
        .header(header::USER_AGENT, "presenton-dashboard")
        .send()
        .await;
    let Ok(response) = response.and_then(reqwest::Response::error_for_status) else {
        return failed();
    };
    let Ok(data) = response.json::<Value>().await else {
        return failed();
    };
    match data.get("stargazers_count").and_then(Value::as_u64) {
        Some(stars) => {
            *CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((Instant::now(), stars));
            reply(200, json!({ "stars": stars }))
        }
        None => reply(502, json!({ "error": "Invalid GitHub repository response" })),
    }
}

const MAX_UPLOAD_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// Saves the editor's pasted/dropped image as `<app_data>/uploads/.../<hex>.png`
/// (whatever its real type) and returns the filesystem path.
async fn upload_image(State(state): State<AppState>, headers: HeaderMap, form: Result<Form, ApiError>) -> Response {
    let (role, user_id) = auth_status(&state, &headers).await;
    if role == Role::Anonymous {
        return unauthorized();
    }
    let failed = || reply(500, json!({ "error": "Failed to save image" }));
    let Ok(form) = form else { return failed() };
    let Some(file) = form.parts.iter().find(|p| p.name == "file") else {
        return reply(400, json!({ "error": "No file provided" }));
    };
    if file.filename.is_none() {
        // `file.stream()` on a string field throws.
        return failed();
    }
    if file.data.len() > MAX_UPLOAD_IMAGE_BYTES {
        return reply(413, json!({ "error": "Image file is too large" }));
    }
    let mut dir = state.config.app_data_dir.join("uploads");
    if let Some(id) = user_id {
        dir = dir.join("users").join(id.hyphenated().to_string());
    }
    let name = format!("{}.png", crate::db::hex(&rand::random::<[u8; 16]>()));
    let path = dir.join(&name);
    let write = async {
        tokio::fs::create_dir_all(&dir).await?;
        tokio::fs::write(&path, &file.data).await
    };
    if write.await.is_err() {
        let _ = tokio::fs::remove_file(&path).await;
        return failed();
    }
    reply(200, json!({ "success": true, "filePath": format!("{}/{name}", dir.display()) }))
}
