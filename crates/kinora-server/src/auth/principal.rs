//! Who is calling, and the request gate in front of every route
//! (`api/middlewares.py::SessionAuthMiddleware`).

use axum::extract::{FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::app_data;
use crate::error::ApiError;
use crate::state::AppState;
use crate::users::{self, User};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    Jwt,
    ApiKey,
}

/// The authenticated caller.
#[derive(Debug, Clone)]
pub struct Principal {
    pub user: User,
    pub method: AuthMethod,
}

impl Principal {
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.user.is_superuser
    }
    #[must_use]
    pub fn method_name(&self) -> &'static str {
        match self.method {
            AuthMethod::Jwt => "jwt",
            AuthMethod::ApiKey => "api_key",
        }
    }
}

/// A `name=value` cookie from the request.
#[must_use]
pub fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|kv| kv.trim().split_once('=').filter(|(k, _)| *k == name).map(|(_, v)| v))
}

/// The user behind a valid session cookie.
pub async fn user_from_cookie(state: &AppState, headers: &HeaderMap) -> Result<Option<User>, ApiError> {
    let Some(token) = cookie(headers, super::SESSION_COOKIE) else { return Ok(None) };
    let Some((id, av)) = super::read_session_token(&state.auth_secret, token) else { return Ok(None) };
    Ok(users::get(&state.db, id).await?.filter(|u| u.is_active && u.auth_version == av))
}

/// Session cookie first, then `Authorization: Bearer <api key>`.
pub async fn resolve(state: &AppState, headers: &HeaderMap) -> Result<Option<Principal>, ApiError> {
    if let Some(user) = user_from_cookie(state, headers).await? {
        return Ok(Some(Principal { user, method: AuthMethod::Jwt }));
    }
    let auth = headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or("");
    if auth.len() > 7 && auth[..7].eq_ignore_ascii_case("bearer ") {
        let token = auth[7..].trim();
        if let Some((_, user_id)) = super::api_keys::verify(&state.db, token).await? {
            return Ok(users::get(&state.db, user_id)
                .await?
                .filter(|u| u.is_active)
                .map(|user| Principal { user, method: AuthMethod::ApiKey }));
        }
    }
    Ok(None)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Capability {
    Admin,
    FontsRead,
    FontsWrite,
}

/// Privileged routes, checked in order; unlisted routes are open to every
/// authenticated principal.
fn required_capability(method: &Method, path: &str) -> Option<Capability> {
    let p = path.trim_end_matches('/');
    let p = if p.is_empty() { "/" } else { p };
    let prefix = |pre: &str| p == pre.trim_end_matches('/') || p.starts_with(pre);
    let any = [
        prefix("/api/v1/admin/"),
        prefix("/api/v1/ppt/codex/auth/"),
        p == "/api/v1/ppt/ollama/models/pull",
        p == "/api/v1/ppt/ollama/models/available",
        p == "/api/v1/ppt/openai/models/available",
        p == "/api/v1/ppt/images/test",
        p == "/api/v1/ppt/openrouter/providers/available",
    ];
    if any.iter().any(|b| *b) {
        return Some(Capability::Admin);
    }
    match (method, p) {
        (&Method::POST, "/api/v1/ppt/fonts/check") => Some(Capability::FontsRead),
        (&Method::POST, "/api/v1/ppt/fonts/upload") => Some(Capability::FontsWrite),
        (&Method::DELETE, _) if prefix("/api/v1/ppt/fonts/delete/") => Some(Capability::FontsWrite),
        _ => None,
    }
}

const PUBLIC_AUTH_PATHS: &[&str] =
    &["/api/v1/auth/status", "/api/v1/auth/verify", "/api/v1/auth/setup", "/api/v1/auth/login", "/api/v1/auth/logout"];

/// Paths behind the old FastAPI auth middleware. (`/app_data` was served by
/// nginx with its own `auth_request` rules; see `routes::files`.)
fn requires_auth(path: &str) -> bool {
    path.starts_with("/api/v1/") || path.starts_with("/api/v2/") || path.starts_with("/docs") || path == "/openapi.json"
}

/// The web UI's own API (`proxy.ts`): for browser sessions, except what needs no session.
fn takes_no_api_keys(path: &str) -> bool {
    path.starts_with("/api/")
        && !requires_auth(path)
        && !matches!(path, "/api/v1" | "/api/v2" | "/api/telemetry-status" | "/api/update-svg")
        && !path.starts_with("/api/export-presentation-data/")
}

fn has_api_key(headers: &HeaderMap) -> bool {
    let value = headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let starts = |s: &str, with: &str| s.get(..with.len()).is_some_and(|v| v.eq_ignore_ascii_case(with));
    starts(value, "bearer ") && [super::api_keys::PREFIX, crate::upstream::API_KEY_PREFIX].iter().any(|p| starts(&value[7..], p))
}

/// The gate: setup-required (428), authentication (401), capability (403),
/// owner-scoped `/app_data` (404). Puts the [`Principal`] in extensions.
pub async fn gate(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    if state.config.disable_auth {
        // Single-user mode still forwards to the cloud service when selected.
        return match crate::cloud::proxy::maybe_proxy(&state, req, None, true).await {
            Ok(resp) => resp,
            Err(req) => next.run(req).await,
        };
    }
    let path = req.uri().path().to_owned();
    if req.method() != Method::OPTIONS && takes_no_api_keys(&path) && has_api_key(req.headers()) {
        return ApiError::raw(403, json!({ "detail": "API keys are only accepted by the Kinora API" })).into_response();
    }
    if req.method() == Method::OPTIONS || !requires_auth(&path) || PUBLIC_AUTH_PATHS.contains(&path.as_str()) {
        return next.run(req).await;
    }
    let (method, headers) = (req.method().clone(), req.headers().clone());
    match check(&state, &method, &headers, &path).await {
        Ok(principal) => {
            let cloud_owner = (principal.method == AuthMethod::Jwt).then_some(principal.user.id);
            req.extensions_mut().insert(principal);
            if let Some(owner) = cloud_owner {
                match crate::cloud::proxy::maybe_proxy(&state, req, Some(owner), false).await {
                    Ok(resp) => return resp,
                    Err(r) => req = r,
                }
            }
            next.run(req).await
        }
        Err(e) => e.into_response(),
    }
}

async fn check(state: &AppState, method: &Method, headers: &HeaderMap, path: &str) -> Result<Principal, ApiError> {
    if users::count(&state.db).await? == 0 {
        return Err(ApiError::raw(428, json!({ "detail": "Login setup is required", "setup_required": true })));
    }
    let Some(principal) = resolve(state, headers).await? else {
        return Err(ApiError::unauthorized_raw());
    };
    let allowed = match required_capability(method, path) {
        None | Some(Capability::FontsRead) => true,
        Some(Capability::Admin | Capability::FontsWrite) => principal.method == AuthMethod::Jwt && principal.is_admin(),
    };
    if !allowed {
        return Err(ApiError::raw(403, json!({ "detail": "Admin browser session required" })));
    }
    if path.starts_with("/app_data/")
        && !app_data::is_authorized(path, &state.config.app_data_dir, principal.user.id, principal.is_admin())
    {
        return Err(ApiError::raw(404, json!({ "detail": "Asset not found" })));
    }
    Ok(principal)
}

/// Extractor for handlers behind [`gate`].
impl<S: Send + Sync> FromRequestParts<S> for Principal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        parts.extensions.get::<Self>().cloned().ok_or_else(|| ApiError::http(401, "Unauthorized"))
    }
}

/// The row owner for this request (`get_current_owner_id`): the signed-in
/// user, or `None` in single-user `DISABLE_AUTH` mode.
#[derive(Debug, Clone, Copy)]
pub struct Owner(pub Option<uuid::Uuid>);

impl FromRequestParts<crate::state::AppState> for Owner {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &crate::state::AppState) -> Result<Self, Self::Rejection> {
        if let Some(p) = parts.extensions.get::<Principal>() {
            return Ok(Self(Some(p.user.id)));
        }
        if state.config.disable_auth {
            return Ok(Self(None));
        }
        Err(ApiError::http(401, "Unauthorized"))
    }
}

impl Owner {
    /// The `owner_id` column value.
    #[must_use]
    pub fn db(self) -> Option<String> {
        self.0.map(crate::db::uuid_db)
    }
}
