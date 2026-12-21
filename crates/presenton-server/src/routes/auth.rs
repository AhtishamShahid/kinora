//! `/api/v1/auth`: first-run setup, login, logout, status, nginx `verify`.

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use crate::auth::principal::{self, user_from_cookie};
use crate::auth::{self, password};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::users::{self, NewUser};
use crate::validate::{Fields, JsonBody};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/auth/status", get(status))
        .route("/api/v1/auth/verify", get(verify))
        .route("/api/v1/auth/setup", post(setup))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/logout", post(logout))
}

const USERNAME_PATTERN: &str = r"^\S+$";

/// Username/password with the old pydantic limits (login accepts the
/// pre-multi-user 6-character minimum).
fn credentials(body: &serde_json::Map<String, Value>, min_password: usize) -> ApiResult<(String, String)> {
    let mut f = Fields::new(body);
    let username = f.string("username").min(3).max(128).pattern(USERNAME_PATTERN).get();
    let password = f.string("password").min(min_password).max(128).get();
    f.finish()?;
    Ok((username.unwrap_or_default(), password.unwrap_or_default()))
}

fn secure(headers: &HeaderMap) -> bool {
    headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

fn session_cookie(token: &str, max_age: i64, secure: bool) -> HeaderValue {
    let mut c = format!("{}={token}; HttpOnly; Max-Age={max_age}; Path=/; SameSite=lax", auth::SESSION_COOKIE);
    if max_age == 0 {
        c = format!(
            "{}=\"\"; expires=Thu, 01 Jan 1970 00:00:00 GMT; HttpOnly; Max-Age=0; Path=/; SameSite=lax",
            auth::SESSION_COOKIE
        );
    }
    if secure {
        c.push_str("; Secure");
    }
    HeaderValue::from_str(&c).expect("cookie header")
}

async fn status(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    if state.config.disable_auth {
        return Ok(Json(json!({
            "configured": true, "authenticated": true, "username": "electron", "user_id": null, "role": "admin",
        })));
    }
    let configured = users::count(&state.db).await? > 0;
    let user = user_from_cookie(&state, &headers).await?;
    Ok(Json(json!({
        "configured": configured,
        "authenticated": user.is_some(),
        "username": user.as_ref().map(|u| u.username.clone()),
        "user_id": user.as_ref().map(|u| u.id.hyphenated().to_string()),
        "role": user.as_ref().map(users::User::role),
    })))
}

/// nginx `auth_request` target; with `X-Original-URI` also checks asset ownership.
async fn verify(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    if state.config.disable_auth {
        return Ok(Json(json!({ "authenticated": true, "username": "electron", "role": "admin", "method": "local" })));
    }
    let Some(p) = principal::resolve(&state, &headers).await? else {
        return Err(ApiError::http(401, "Unauthorized"));
    };
    if let Some(uri) = headers.get("x-original-uri").and_then(|v| v.to_str().ok())
        && !crate::app_data::is_authorized(uri, &state.config.app_data_dir, p.user.id, p.is_admin())
    {
        return Err(ApiError::http(403, "Asset access denied"));
    }
    let mut body = p.user.public();
    body["authenticated"] = json!(true);
    body["method"] = json!(p.method_name());
    Ok(Json(body))
}

async fn setup(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let (username, password_plain) = credentials(&body, 8)?;
    if users::count(&state.db).await? > 0 {
        return Err(ApiError::http(409, "Credentials already configured"));
    }
    let username = username.trim().to_owned();
    if username.chars().count() < 3 {
        return Err(ApiError::http(422, "Username must be at least 3 characters"));
    }
    let hash = tokio::task::spawn_blocking(move || password::hash(&password_plain)).await.map_err(anyhow::Error::from)?;
    let new = NewUser { username: &username, hashed_password: &hash, is_superuser: true, admin_slot: Some("primary") };
    let Some(user) = users::create(&state.db, new).await? else {
        return Err(ApiError::http(409, "Credentials already configured"));
    };
    let path = state.user_config_path.clone();
    let (name, h) = (user.username.clone(), hash.clone());
    tokio::task::spawn_blocking(move || auth::persist_admin_credentials(&path, &name, &h))
        .await
        .map_err(anyhow::Error::from)??;
    Ok(Json(json!({ "configured": true, "authenticated": false, "username": user.username, "role": "admin" })))
}

async fn login(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult<Response> {
    let (username, password_plain) = credentials(&body, 6)?;
    if users::count(&state.db).await? == 0 {
        return Err(ApiError::http(428, "Login setup is required"));
    }
    let user = users::by_username(&state.db, username.trim()).await?.filter(|u| u.is_active);
    let Some(user) = user else {
        // Spend the same time as a real check so usernames cannot be probed.
        let _ = tokio::task::spawn_blocking(move || password::hash(&password_plain)).await;
        return Err(ApiError::http(401, "Unauthorized"));
    };
    let stored = user.hashed_password.clone();
    let (ok, replacement) = tokio::task::spawn_blocking(move || password::verify_and_update(&password_plain, &stored))
        .await
        .map_err(anyhow::Error::from)?;
    if !ok {
        return Err(ApiError::http(401, "Unauthorized"));
    }
    if let Some(h) = replacement {
        users::set_password(&state.db, user.id, &h, false).await?;
    }
    let token = auth::write_session_token(&state.auth_secret, user.id, user.auth_version, auth::SESSION_TTL_SECONDS)?;
    let mut body = user.public();
    body["configured"] = json!(true);
    body["authenticated"] = json!(true);
    let mut resp = Json(body).into_response();
    resp.headers_mut().append(header::SET_COOKIE, session_cookie(&token, auth::SESSION_TTL_SECONDS, secure(&headers)));
    Ok(resp)
}

async fn logout(headers: HeaderMap) -> Response {
    let mut resp = Json(json!({ "success": true })).into_response();
    resp.headers_mut().append(header::SET_COOKIE, session_cookie("", 0, secure(&headers)));
    resp
}
