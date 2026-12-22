//! `/api/v1/auth/presenton/*`: link the global Presenton Cloud provider
//! with the OAuth device flow (`api/v1/auth/presenton_oauth.py`).

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Map, Value, json};

use crate::auth::principal::user_from_cookie;
use crate::error::{ApiError, ApiResult};
use crate::outbound;
use crate::presenton_cloud::{self as cloud, CLIENT_ID, DEVICE_GRANT_TYPE, ISSUER, OAUTH_TIMEOUT};
use crate::provider_settings;
use crate::state::AppState;
use crate::validate::{Fields, JsonBody};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/auth/presenton/status", get(status))
        .route("/api/v1/auth/presenton/logout", post(logout))
        .route("/api/v1/auth/presenton/device/start", post(device_start))
        .route("/api/v1/auth/presenton/device/poll", post(device_poll))
}

fn no_store(status: StatusCode, body: &Value) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp.headers_mut().insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    resp
}

/// `require_presenton_manager`: an admin session (or single-user mode).
async fn require_manager(state: &AppState, headers: &HeaderMap) -> ApiResult<()> {
    if state.config.disable_auth {
        return Ok(());
    }
    let Some(user) = user_from_cookie(state, headers).await? else { return Err(ApiError::http(401, "Unauthorized")) };
    if !user.is_superuser {
        return Err(ApiError::http(403, "Admin access required"));
    }
    Ok(())
}

async fn status(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let provider = cloud::get_provider(&state.db, ISSUER).await?;
    let linked = cloud::has_credentials(provider.as_ref());
    let can_manage = state.config.disable_auth || user_from_cookie(&state, &headers).await?.is_some_and(|u| u.is_superuser);
    Ok(Json(json!({
        "enabled": true,
        "issuer": ISSUER,
        "global_provider": true,
        "managed_by_admin": true,
        "can_manage": can_manage,
        "linked": linked,
        "cloud_generation_enabled": linked,
        "email": provider.filter(|_| can_manage).map(|p| p.email),
    })))
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    require_manager(&state, &headers).await?;
    if let Some(provider) = cloud::get_provider(&state.db, ISSUER).await? {
        cloud::revoke_and_clear(&state, &provider).await?;
    }
    let settings = provider_settings::get(&state.db, &state.user_config_path).await?;
    if settings.get("LLM").and_then(Value::as_str) == Some("presenton") {
        // No usable text provider is left: make the UI ask for a new one.
        let mut patch = Map::new();
        patch.insert("LLM".into(), Value::Null);
        provider_settings::save(&state.db, &state.user_config_path, &patch).await?;
    }
    Ok(Json(json!({ "detail": "Disconnected from Presenton successfully" })))
}

fn unreachable_service() -> ApiError {
    ApiError::http(502, "Could not connect to the Presenton authorization service")
}

/// `_provider_json`: a JSON object body, else `{}`.
async fn provider_json(resp: reqwest::Response) -> (u16, Map<String, Value>) {
    let status = resp.status().as_u16();
    let body = resp.bytes().await.ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    (status, body.and_then(|v| v.as_object().cloned()).unwrap_or_default())
}

/// `_provider_error`: the provider's description, else `fallback`.
fn provider_error(payload: &Map<String, Value>, fallback: &str) -> String {
    ["error_description", "detail"]
        .iter()
        .find_map(|k| payload.get(*k).and_then(Value::as_str).filter(|s| !s.trim().is_empty()))
        .unwrap_or(fallback)
        .to_owned()
}

async fn form_post(path: &str, form: &[(&str, &str)]) -> Result<reqwest::Response, ApiError> {
    outbound::no_redirect_client()
        .post(outbound::url(&format!("{ISSUER}{path}")).as_ref())
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(crate::codex::oauth::urlencode(form))
        .timeout(OAUTH_TIMEOUT)
        .send()
        .await
        .map_err(|_| unreachable_service())
}

async fn device_start(State(state): State<AppState>, headers: HeaderMap, body: Result<JsonBody, ApiError>) -> ApiResult<Response> {
    let JsonBody(body) = body?;
    require_manager(&state, &headers).await?;
    let mut f = Fields::new(&body);
    let device_name = f.string("device_name").optional().max(120).get();
    f.finish()?;
    let name: String = device_name.filter(|n| !n.is_empty()).unwrap_or_else(|| "Presenton self-hosted".into()).chars().take(120).collect();
    let resp = form_post("/oauth/device_authorization", &[("client_id", CLIENT_ID), ("device_name", &name)]).await?;
    let (code, payload) = provider_json(resp).await;
    if !(200..300).contains(&code) {
        let status = if code >= 500 { 502 } else { code };
        return Err(ApiError::http(status, provider_error(&payload, "Could not connect Presenton Cloud")));
    }
    let required = ["device_code", "user_code", "verification_uri", "verification_uri_complete", "expires_in", "interval"];
    if !required.iter().all(|k| payload.contains_key(*k)) {
        return Err(ApiError::http(502, "Presenton returned an invalid device authorization response"));
    }
    // Send the browser to the plain approval page; the user types the code.
    let uri = match &payload["verification_uri"] {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let mut out = payload;
    out.insert("verification_uri".into(), json!(uri));
    out.insert("verification_uri_complete".into(), json!(uri));
    Ok(no_store(StatusCode::OK, &Value::Object(out)))
}

/// `PresentonUserInfo` validation.
fn user_info(p: &Map<String, Value>) -> Option<(String, String)> {
    let s = |k: &str, min: usize, max: usize| p.get(k).and_then(Value::as_str).filter(|v| (min..=max).contains(&v.chars().count()));
    let sub = s("sub", 1, 255)?;
    let email = s("email", 3, 320)?;
    if !p.get("name").is_none_or(|v| v.is_null() || v.as_str().is_some_and(|n| n.chars().count() <= 255)) {
        return None;
    }
    if !p.get("picture").is_none_or(|v| v.is_null() || v.is_string()) {
        return None;
    }
    Some((sub.to_owned(), email.to_owned()))
}

async fn device_poll(State(state): State<AppState>, headers: HeaderMap, body: Result<JsonBody, ApiError>) -> ApiResult<Response> {
    let JsonBody(body) = body?;
    require_manager(&state, &headers).await?;
    let mut f = Fields::new(&body);
    let device_code = f.string("device_code").min(16).max(512).get();
    f.finish()?;
    let Some(device_code) = device_code else { return Err(ApiError::http(422, "invalid body")) };
    let resp =
        form_post("/oauth/token", &[("grant_type", DEVICE_GRANT_TYPE), ("client_id", CLIENT_ID), ("device_code", &device_code)])
            .await?;
    let (code, token) = provider_json(resp).await;
    if !(200..300).contains(&code) {
        let err = token.get("error").and_then(Value::as_str);
        if let Some(e @ ("authorization_pending" | "slow_down")) = err {
            return Ok(no_store(StatusCode::ACCEPTED, &json!({ "status": "pending", "error": e })));
        }
        let status = if code < 500 { 400 } else { 502 };
        return Err(ApiError::http(status, provider_error(&token, "Presenton connection failed")));
    }
    let Some(access_token) = token.get("access_token").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned) else {
        return Err(ApiError::http(502, "Presenton did not return an access token"));
    };
    let expires_in = token.get("expires_in").filter(|v| v.is_i64() || v.is_u64()).and_then(Value::as_i64).unwrap_or(30 * 24 * 60 * 60);
    let stored = link(&state, &access_token, expires_in).await;
    if stored.is_err() {
        cloud::best_effort_revoke(ISSUER, Some(&access_token)).await;
    }
    let email = stored?;
    Ok(no_store(StatusCode::OK, &json!({ "status": "authorized", "connected": true, "email": email })))
}

/// Verify the account and store the token; the account email.
async fn link(state: &AppState, access_token: &str, expires_in: i64) -> ApiResult<String> {
    let verify_failed = || ApiError::http(502, "Could not verify the Presenton account");
    let resp = outbound::no_redirect_client()
        .get(outbound::url(&format!("{ISSUER}/oauth/userinfo")).as_ref())
        .bearer_auth(access_token)
        .timeout(OAUTH_TIMEOUT)
        .send()
        .await
        .map_err(|_| verify_failed())?;
    let (code, info) = provider_json(resp).await;
    if !(200..300).contains(&code) {
        return Err(verify_failed());
    }
    let Some((sub, email)) = user_info(&info) else {
        return Err(ApiError::http(502, "Presenton returned an invalid user profile"));
    };
    cloud::store_credentials(state, ISSUER, &sub, &email, access_token, expires_in).await?;
    Ok(email)
}
