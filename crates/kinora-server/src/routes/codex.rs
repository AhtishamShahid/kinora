//! `/api/v1/ppt/codex/auth/*` (ChatGPT sign-in) and
//! `/api/v1/admin/codex/models` (`api/v1/ppt/endpoints/codex_auth.py`).

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use crate::codex::{self, credentials, models, oauth};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::validate::{Fields, JsonBody};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/codex/auth/initiate", post(initiate))
        .route("/api/v1/ppt/codex/auth/status/{session_id}", get(poll_status))
        .route("/api/v1/ppt/codex/auth/exchange", post(exchange))
        .route("/api/v1/ppt/codex/auth/refresh", post(refresh))
        .route("/api/v1/ppt/codex/auth/status", get(status))
        .route("/api/v1/ppt/codex/auth/logout", post(logout))
        .route("/api/v1/admin/codex/models", get(admin_models))
}

/// Errors as responses, with the re-login hint header on `CHATGPT_AUTH_REQUIRED`.
fn finish(result: ApiResult<Response>) -> Response {
    match result {
        Ok(r) => r,
        Err(e) => {
            let reauth = models::is_auth_required(&e);
            let mut resp = e.into_response();
            if reauth {
                let (name, value) = models::AUTH_ACTION_HEADER;
                resp.headers_mut().insert(name, HeaderValue::from_static(value));
            }
            resp
        }
    }
}

fn status_body(status: &str, profile: Option<&oauth::AccountProfile>, detail: Option<&str>) -> Value {
    let p = profile.cloned().unwrap_or_default();
    json!({
        "status": status,
        "account_id": p.account_id,
        "username": p.username,
        "email": p.email,
        "is_pro": p.is_pro,
        "detail": detail,
    })
}

async fn initiate(State(state): State<AppState>) -> Response {
    finish(
        async {
            let (session_id, url, started) = codex::initiate(&state).await?;
            let instructions = format!(
                "Open the URL in your browser and complete the OpenAI login. {}",
                if started {
                    "The callback will be captured automatically."
                } else {
                    "Port 1455 could not be bound — paste the redirect URL or code into /exchange."
                }
            );
            Ok(Json(json!({ "session_id": session_id, "url": url, "instructions": instructions })).into_response())
        }
        .await,
    )
}

fn session_gone() -> ApiError {
    ApiError::not_found("Session not found or already consumed")
}

async fn poll_status(State(state): State<AppState>, Path(session_id): Path<String>) -> Response {
    finish(
        async {
            let session = codex::session(&session_id).ok_or_else(session_gone)?;
            let rx = if let Some(rx) = session.exchange_started() {
                rx
            } else {
                let Some(code) = session.captured_code() else {
                    return Ok(Json(status_body("pending", None, None)).into_response());
                };
                codex::start_exchange(&state, &session_id, &session, code)
            };
            let body = match codex::outcome(rx).await?.into_result()? {
                Err(reason) => status_body("failed", None, Some(&reason)),
                Ok(profile) => status_body("success", Some(&profile), None),
            };
            Ok(Json(body).into_response())
        }
        .await,
    )
}

async fn exchange(State(state): State<AppState>, body: Result<JsonBody, ApiError>) -> Response {
    finish(
        async {
            let JsonBody(body) = body?;
            let mut f = Fields::new(&body);
            let session_id = f.string("session_id").get();
            let raw = f.string("code").get();
            f.finish()?;
            let (Some(session_id), Some(raw)) = (session_id, raw) else { return Err(ApiError::http(422, "invalid body")) };
            let session = codex::session(&session_id).ok_or_else(session_gone)?;
            if session.exchange_started().is_some() {
                return Err(ApiError::http(409, "ChatGPT sign-in is already being completed. Wait for it to finish."));
            }
            let (code, incoming_state) = oauth::parse_authorization_input(&raw);
            let Some(code) = code.filter(|c| !c.is_empty()) else {
                return Err(ApiError::http(400, "Could not extract authorization code from input"));
            };
            if incoming_state.as_deref().is_some_and(|s| !s.is_empty() && s != session.state) {
                return Err(ApiError::http(400, "State mismatch — possible CSRF"));
            }
            let rx = codex::start_exchange(&state, &session_id, &session, code);
            let profile = match codex::outcome(rx).await?.into_result()? {
                Err(reason) => return Err(ApiError::http(502, format!("Token exchange failed: {reason}"))),
                Ok(p) => p,
            };
            if profile.account_id.is_none() {
                return Err(ApiError::http(502, "Token exchanged but could not extract account ID"));
            }
            Ok(Json(json!({
                "account_id": profile.account_id,
                "username": profile.username,
                "email": profile.email,
                "is_pro": profile.is_pro,
            }))
            .into_response())
        }
        .await,
    )
}

async fn refresh(State(state): State<AppState>) -> Response {
    finish(
        async {
            let snapshot = credentials::refresh_credentials(&state, true).await?;
            let p = oauth::get_account_profile(&snapshot.access_token, None);
            Ok(Json(json!({
                "account_id": p.account_id,
                "username": p.username,
                "email": p.email,
                "is_pro": p.is_pro,
                "detail": "Token refreshed successfully",
            }))
            .into_response())
        }
        .await,
    )
}

/// `_parse_optional_bool(str(value))`.
fn parse_optional_bool(v: Option<&Value>) -> Option<bool> {
    let s = match v? {
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        Value::Null => "None".into(),
        other => other.to_string(),
    };
    match s.trim().to_lowercase().as_str() {
        "true" | "1" | "yes" | "y" => Some(true),
        "false" | "0" | "no" | "n" => Some(false),
        _ => None,
    }
}

async fn status(State(state): State<AppState>) -> Response {
    finish(
        async {
            let snapshot = credentials::current_credentials(&state).await?;
            if snapshot.access_token.is_empty() {
                return Ok(Json(status_body("not_authenticated", None, Some("No access token stored"))).into_response());
            }
            if snapshot.expires.is_some_and(|e| e != 0 && chrono::Utc::now().timestamp_millis() >= e) {
                return Ok(Json(status_body("expired", None, Some("Access token has expired — call /refresh"))).into_response());
            }
            let mut p = oauth::get_account_profile(&snapshot.access_token, None);
            let cfg = |k: &str| snapshot.config.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
            p.username = p.username.or_else(|| cfg("CODEX_USERNAME"));
            p.email = p.email.or_else(|| cfg("CODEX_EMAIL"));
            if p.is_pro.is_none() {
                p.is_pro = snapshot.config.get("CODEX_IS_PRO").and_then(|v| parse_optional_bool(Some(v)));
            }
            Ok(Json(status_body("authenticated", Some(&p), None)).into_response())
        }
        .await,
    )
}

async fn logout(State(state): State<AppState>) -> Response {
    finish(credentials::logout(&state).await.map(|()| Json(json!({ "detail": "Logged out successfully" })).into_response()))
}

async fn admin_models(State(state): State<AppState>, headers: HeaderMap) -> Response {
    finish(
        async {
            super::admin::settings_admin(&state, &headers).await?;
            let models = codex::discover_models(&state).await?;
            let mut resp = Json(models::models_response(&models)).into_response();
            resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
            Ok(resp)
        }
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_bool_like_python() {
        assert_eq!(parse_optional_bool(Some(&json!(true))), Some(true));
        assert_eq!(parse_optional_bool(Some(&json!(" Yes "))), Some(true));
        assert_eq!(parse_optional_bool(Some(&json!("0"))), Some(false));
        assert_eq!(parse_optional_bool(Some(&Value::Null)), None);
        assert_eq!(parse_optional_bool(None), None);
    }
}
