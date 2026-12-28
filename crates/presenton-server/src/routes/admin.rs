//! `/api/v1/admin`: users, API keys, provider settings.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use serde_json::{Value, json};

use crate::auth::principal::user_from_cookie;
use crate::auth::{api_keys, password};
use crate::error::{ApiError, ApiResult};
use crate::provider_settings;
use crate::state::AppState;
use crate::users::{self, NewUser, User};
use crate::validate::{Fields, JsonBody, JsonValue, path_uuid};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/admin/api-keys", get(list_keys).post(create_key))
        .route("/api/v1/admin/api-keys/{id}/token", get(reveal_key))
        .route("/api/v1/admin/api-keys/{id}/revoke", post(revoke_key))
        .route("/api/v1/admin/provider-settings", get(read_settings).put(update_settings))
        .route("/api/v1/admin/users", get(list_users).post(create_user))
        .route("/api/v1/admin/users/{id}/password", put(reset_password))
        .route("/api/v1/admin/users/{id}", axum::routing::delete(delete_user))
}

/// `get_current_admin`: a session-cookie user who is an admin.
async fn admin(state: &AppState, headers: &HeaderMap) -> ApiResult<User> {
    let Some(user) = user_from_cookie(state, headers).await? else {
        return Err(ApiError::http(401, "Unauthorized"));
    };
    if !user.is_superuser {
        return Err(ApiError::http(403, "Admin access required"));
    }
    Ok(user)
}

/// `require_settings_admin` (also allowed in single-user mode).
pub async fn settings_admin(state: &AppState, headers: &HeaderMap) -> ApiResult<()> {
    if state.config.disable_auth {
        return Ok(());
    }
    admin(state, headers).await.map(drop)
}

async fn list_keys(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    admin(&state, &headers).await?;
    Ok(Json(api_keys::list(&state.db).await?.iter().map(api_keys::ApiKey::public).collect()))
}

async fn create_key(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult<Response> {
    let admin = admin(&state, &headers).await?;
    let mut f = Fields::new(&body);
    let user_id = f.uuid("user_id");
    let label = f.string("label").optional().min(1).max(120).get();
    let days = f.int("expiry_days").default(90).ge(1).le(365).get();
    f.finish()?;
    let (Some(user_id), Some(days)) = (user_id, days) else { return Err(ApiError::http(422, "invalid body")) };
    let label = label.unwrap_or_else(|| "API client".into());
    let target = users::get(&state.db, user_id).await?.filter(|u| u.is_active);
    let Some(target) = target else { return Err(ApiError::not_found("Active user not found")) };
    let (key, token) = api_keys::issue(&state.db, &state.auth_secret, target.id, admin.id, &label, days).await?;
    let mut out = key.public();
    out["token"] = json!(token);
    Ok((StatusCode::CREATED, Json(out)).into_response())
}

async fn reveal_key(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Response> {
    admin(&state, &headers).await?;
    let Some(key) = api_keys::get(&state.db, &id).await? else { return Err(ApiError::not_found("API key not found")) };
    if key.revoked_at.is_some() {
        return Err(ApiError::http(410, "API key has been revoked"));
    }
    let Some(token) = api_keys::reveal(&key, &state.auth_secret) else {
        return Err(ApiError::http(409, "This API key cannot be revealed"));
    };
    let mut resp = Json(json!({ "id": key.id, "token": token })).into_response();
    resp.headers_mut().insert(header::CACHE_CONTROL, "no-store".parse().expect("static"));
    resp.headers_mut().insert(header::PRAGMA, "no-cache".parse().expect("static"));
    Ok(resp)
}

async fn revoke_key(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    admin(&state, &headers).await?;
    if api_keys::get(&state.db, &id).await?.is_none() {
        return Err(ApiError::not_found("API key not found"));
    }
    api_keys::revoke(&state.db, &id).await?;
    let key = api_keys::get(&state.db, &id).await?.ok_or_else(|| ApiError::not_found("API key not found"))?;
    Ok(Json(key.public()))
}

async fn read_settings(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    settings_admin(&state, &headers).await?;
    settings_payload(&state).await.map(Json)
}

/// The admin view of provider settings (also behind Next's `/api/user-config`).
pub async fn settings_payload(state: &AppState) -> ApiResult<Value> {
    let settings = provider_settings::get(&state.db, &state.user_config_path).await?;
    let (connected, email) = provider_settings::presenton_status(&state.db).await?;
    let mut out = provider_settings::public(&settings);
    out.insert("PRESENTON_CONNECTED".into(), json!(connected));
    out.insert("PRESENTON_EMAIL".into(), json!(email));
    Ok(Value::Object(out))
}

async fn update_settings(State(state): State<AppState>, headers: HeaderMap, JsonValue(body): JsonValue) -> ApiResult<Json<Value>> {
    settings_admin(&state, &headers).await?;
    let Value::Object(incoming) = body else {
        return Err(ApiError::Validation(vec![crate::error::FieldError {
            loc: vec![json!("body")],
            msg: "Input should be a valid dictionary".into(),
            kind: "dict_type".into(),
        }]));
    };
    save_settings(&state, &incoming).await.map(Json)
}

/// Fields whose change re-validates a ChatGPT (Codex) configuration.
const CODEX_VALIDATION_FIELDS: [&str; 10] = [
    "LLM",
    "CODEX_MODEL",
    "LLM_REASONING_MODE",
    "LLM_REASONING_EFFORT",
    "LLM_REASONING_BUDGET_TOKENS",
    "LLM_GENERATION_PROFILE",
    "DISABLE_THINKING",
    "EXTENDED_REASONING",
    "LLM_MAX_OUTPUT_TOKENS",
    "LLM_CONTEXT_WINDOW",
];

pub async fn save_settings(state: &AppState, incoming: &serde_json::Map<String, Value>) -> ApiResult<Value> {
    let mut incoming = incoming.clone();
    incoming.shift_remove(provider_settings::REVISION_KEY);
    incoming.shift_remove(provider_settings::CONFIG_REVISION_KEY);
    let existing = provider_settings::raw(&state.db).await?;
    let candidate = provider_settings::merge(&existing, &incoming);
    let is_codex = matches!(candidate.get("LLM").and_then(Value::as_str), Some("codex" | "chatgpt"));
    let needs_validation = is_codex && CODEX_VALIDATION_FIELDS.iter().any(|k| existing.get(*k) != candidate.get(*k));
    let credentials = if needs_validation {
        let (_, credentials) = crate::llm::configured::validate_codex_configuration(state, &candidate).await?;
        Some(credentials)
    } else {
        None
    };
    let saved = provider_settings::save_checked(
        &state.db,
        &state.user_config_path,
        &incoming,
        Some(&existing),
        credentials.as_ref().map(|c| (c.revision, c.access_token.as_str())),
    )
    .await?;
    Ok(Value::Object(provider_settings::public(&saved)))
}

async fn list_users(State(state): State<AppState>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    admin(&state, &headers).await?;
    Ok(Json(users::list(&state.db).await?.iter().map(User::public).collect()))
}

async fn create_user(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult<Response> {
    admin(&state, &headers).await?;
    let mut f = Fields::new(&body);
    let username = f.string("username").min(3).max(128).pattern(r"^\S+$").get();
    let password_plain = f.string("password").min(8).max(128).get();
    f.finish()?;
    let (Some(username), Some(password_plain)) = (username, password_plain) else {
        return Err(ApiError::http(422, "invalid body"));
    };
    let username = username.trim().to_owned();
    if username.chars().count() < 3 {
        return Err(ApiError::http(422, "Username must be at least 3 characters"));
    }
    if users::by_username(&state.db, &username).await?.is_some() {
        return Err(ApiError::http(409, "Username already exists"));
    }
    let hash = tokio::task::spawn_blocking(move || password::hash(&password_plain)).await.map_err(anyhow::Error::from)?;
    let new = NewUser { username: &username, hashed_password: &hash, is_superuser: false, admin_slot: None };
    let Some(user) = users::create(&state.db, new).await? else {
        return Err(ApiError::http(409, "Username already exists"));
    };
    Ok((StatusCode::CREATED, Json(user.public())).into_response())
}

async fn reset_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    JsonBody(body): JsonBody,
) -> ApiResult<Json<Value>> {
    let admin = admin(&state, &headers).await?;
    let id = path_uuid("user_id", &id)?;
    let mut f = Fields::new(&body);
    let password_plain = f.string("password").min(8).max(128).get();
    f.finish()?;
    let password_plain = password_plain.unwrap_or_default();
    let Some(user) = users::get(&state.db, id).await? else { return Err(ApiError::not_found("User not found")) };
    if user.id == admin.id || user.is_superuser {
        return Err(ApiError::http(403, "The primary administrator password is managed through deployment settings"));
    }
    let hash = tokio::task::spawn_blocking(move || password::hash(&password_plain)).await.map_err(anyhow::Error::from)?;
    users::set_password(&state.db, user.id, &hash, true).await?;
    Ok(Json(user.public()))
}

async fn delete_user(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let admin = admin(&state, &headers).await?;
    let id = path_uuid("user_id", &id)?;
    let Some(user) = users::get(&state.db, id).await? else { return Err(ApiError::not_found("User not found")) };
    if user.id == admin.id || user.is_superuser {
        return Err(ApiError::http(403, "The primary administrator account cannot be deleted"));
    }
    users::delete(&state.db, id).await?;
    let data = &state.config.app_data_dir;
    let roots = [
        data.join("images/users"),
        data.join("exports/users"),
        data.join("uploads/users"),
        data.join("pptx-to-html/users"),
        data.join("pptx-to-json/users"),
        state.config.temp_dir.clone(),
    ];
    for root in roots {
        let owned = root.join(id.hyphenated().to_string());
        if let (Ok(r), Ok(o)) = (crate::temp_files::canonicalize(&root), crate::temp_files::canonicalize(&owned))
            && o.starts_with(&r)
            && o != r
            && o.is_dir()
        {
            let _ = std::fs::remove_dir_all(o);
        }
    }
    Ok(StatusCode::NO_CONTENT)
}
