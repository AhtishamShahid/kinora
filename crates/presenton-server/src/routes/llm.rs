//! Provider discovery and generation defaults: `/api/v1/ppt/ollama/*`,
//! `/openai|anthropic|google/models/available`,
//! `/openrouter/providers/available` and `/generation/defaults`
//! (`api/v1/ppt/endpoints/{ollama,openai,anthropic,google,openrouter,generation}.py`).

use std::collections::HashMap;
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::{Query as AxQuery, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures::StreamExt;
use presenton_llm::generation::{GenerationParams, get_model_capabilities, prepare_generation};
use presenton_llm::{GenerationDefaults, Profile};
use serde_json::{Map, Value, json};

use crate::error::{ApiError, ApiResult};
use crate::llm::available_models::{
    ListError, list_available_anthropic_models, list_available_google_models, list_available_openai_compatible_models,
};
use crate::llm::env::LlmEnv;
use crate::llm::errors::{Failure, normalize_provider_error};
use crate::llm::ollama::{
    OllamaModelMetadata, OllamaModelStatus, get_ollama_library_models, get_ollama_url, get_supported_ollama_models, list_available_ollama_models,
    pull_ollama_model,
};
use crate::llm::urls::{http_origin, quote_component, quote_path, unquote, urlsplit};
use crate::state::AppState;
use crate::validate::{Fields, JsonBody, param_error};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/ollama/models/supported", get(ollama_supported))
        .route("/api/v1/ppt/ollama/models/available", get(ollama_available))
        .route("/api/v1/ppt/ollama/models/library", get(ollama_library))
        .route("/api/v1/ppt/ollama/models/pull", post(ollama_pull))
        .route("/api/v1/ppt/openai/models/available", post(openai_models))
        .route("/api/v1/ppt/anthropic/models/available", post(anthropic_models))
        .route("/api/v1/ppt/google/models/available", post(google_models))
        .route("/api/v1/ppt/openrouter/providers/available", post(openrouter_providers))
        .route("/api/v1/ppt/generation/defaults", post(generation_defaults))
}

/// The request-time configuration view (`update_env_with_user_config`).
async fn saved_env(state: &AppState) -> ApiResult<LlmEnv> {
    let settings = crate::provider_settings::get(&state.db, &state.user_config_path).await?;
    Ok(LlmEnv::saved(&settings))
}

fn statuses_json(models: &[OllamaModelStatus]) -> Json<Value> {
    Json(Value::Array(models.iter().map(OllamaModelStatus::to_json).collect()))
}

// ------------------------------------------------------------------ ollama

async fn ollama_supported(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let env = saved_env(&state).await?;
    let pulled = list_available_ollama_models(&env, None).await.unwrap_or_default();
    Ok(Json(Value::Array(get_supported_ollama_models(&pulled).iter().map(OllamaModelMetadata::to_json).collect())))
}

/// `_require_provider_request_intent`: an Ollama URL override must come
/// from the app itself (trusted Origin/Referer, or a same-origin fetch).
fn require_provider_request_intent(headers: &HeaderMap) -> ApiResult<()> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let mut trusted = Vec::new();
    if let Some(host) = header("host") {
        trusted.push(http_origin(&format!("http://{host}/")));
    }
    for name in ["PRESENTON_PUBLIC_URL", "NEXT_PUBLIC_URL", "NEXT_PUBLIC_FAST_API"] {
        trusted.push(http_origin(&std::env::var(name).unwrap_or_default()));
    }
    for origin in std::env::var("PRESENTON_DESKTOP_ORIGINS").unwrap_or_default().split(',') {
        trusted.push(http_origin(origin.trim()));
    }
    let trusted: Vec<_> = trusted.into_iter().flatten().collect();
    let reported: Vec<&str> = ["origin", "referer"].iter().filter_map(|n| header(n)).collect();
    if reported.is_empty() {
        if header("sec-fetch-site") == Some("same-origin") {
            return Ok(());
        }
    } else if reported.iter().all(|v| http_origin(v).is_some_and(|o| trusted.contains(&o))) {
        return Ok(());
    }
    Err(ApiError::http(403, "Custom provider discovery requires a trusted Origin or Referer"))
}

async fn ollama_available(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxQuery(q): AxQuery<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let ollama_url = q.get("ollama_url").map(String::as_str);
    // SameSite=Lax cookies accompany cross-site top-level GET navigations.
    if ollama_url.is_some() && !state.config.disable_auth {
        require_provider_request_intent(&headers)?;
    }
    let env = saved_env(&state).await?;
    Ok(statuses_json(&list_available_ollama_models(&env, ollama_url).await?))
}

async fn ollama_library() -> Json<Value> {
    Json(Value::Array(get_ollama_library_models()))
}

async fn ollama_pull(State(state): State<AppState>, AxQuery(q): AxQuery<HashMap<String, String>>) -> ApiResult<Response> {
    let Some(model_name) = q.get("model_name").cloned() else {
        return Err(param_error("query", "model_name", "Field required", "missing"));
    };
    let ollama_url = q.get("ollama_url").map(String::as_str);
    let env = saved_env(&state).await?;
    list_available_ollama_models(&env, ollama_url).await?;
    let base = get_ollama_url(&env, ollama_url)?;
    let stream = pull_ollama_model(base, model_name).map(|chunk| Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(chunk)));
    let mut resp = Body::from_stream(stream).into_response();
    resp.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream; charset=utf-8"));
    Ok(resp)
}

// ------------------------------------------------------------------ model listing

fn listing_error(e: &ListError, provider: &str) -> ApiError {
    normalize_provider_error(&e.failure(), provider, "API request", "llm").into()
}

async fn openai_models(JsonBody(body): JsonBody) -> ApiResult<Json<Vec<String>>> {
    let mut f = Fields::new(&body);
    let url = f.string("url").get();
    let api_key = f.string("api_key").get();
    f.finish()?;
    let (url, api_key) = (url.unwrap_or_default(), api_key.unwrap_or_default());
    list_available_openai_compatible_models(&url, &api_key)
        .await
        .map(Json)
        .map_err(|e| listing_error(&e, "OpenAI-compatible provider"))
}

async fn anthropic_models(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult<Json<Vec<String>>> {
    let mut f = Fields::new(&body);
    let api_key = f.string("api_key").get();
    f.finish()?;
    list_available_anthropic_models(&state.http, &api_key.unwrap_or_default())
        .await
        .map(Json)
        .map_err(|e| listing_error(&e, "Anthropic"))
}

async fn google_models(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult<Json<Vec<String>>> {
    let mut f = Fields::new(&body);
    let api_key = f.string("api_key").get();
    f.finish()?;
    list_available_google_models(&state.http, &api_key.unwrap_or_default())
        .await
        .map(Json)
        .map_err(|e| listing_error(&e, "Google"))
}

// ------------------------------------------------------------------ openrouter

const DEFAULT_OPENROUTER_API_URL: &str = "https://openrouter.ai/api/v1";

type Origin = (String, String, u16);

/// `_url_parts`: (origin, decoded path without trailing slash).
fn url_parts(value: &str) -> ApiResult<(Origin, String)> {
    let invalid = || ApiError::http(400, "Invalid OpenRouter discovery URL");
    let parts = urlsplit(value.trim()).map_err(|_| invalid())?;
    let path = unquote(&parts.path).trim_end_matches('/').to_owned();
    let control = |s: &str| s.chars().any(|c| (c as u32) < 32 || c as u32 == 127);
    let host = parts.hostname();
    if !matches!(parts.scheme.as_str(), "http" | "https")
        || host.is_none()
        || parts.has_userinfo()
        || !parts.query.is_empty()
        || !parts.fragment.is_empty()
        || value.contains('\\')
        || path.contains('\\')
        || control(value)
        || control(&path)
        || path.split('/').any(|p| p == "." || p == "..")
    {
        return Err(invalid());
    }
    let port = parts.port().map_err(|_| invalid())?.unwrap_or(if parts.scheme == "https" { 443 } else { 80 });
    let host = host.unwrap_or_default();
    if !host.is_ascii() {
        return Err(invalid());
    }
    Ok(((parts.scheme.clone(), host.to_lowercase(), port), path))
}

fn approved_api_roots(env: &LlmEnv) -> Vec<String> {
    let mut roots = vec![DEFAULT_OPENROUTER_API_URL.to_owned()];
    let configured = env.stripped("OPENROUTER_BASE_URL").trim_end_matches('/');
    if !configured.is_empty() && configured != DEFAULT_OPENROUTER_API_URL {
        roots.push(configured.to_owned());
    }
    roots
}

/// `_select_api_root`: the server-owned root matching the requested one.
fn select_api_root(env: &LlmEnv, requested: Option<&str>) -> ApiResult<String> {
    let requested = requested.filter(|r| !r.is_empty()).unwrap_or(DEFAULT_OPENROUTER_API_URL);
    let target = url_parts(requested.trim().trim_end_matches('/'))?;
    for approved in approved_api_roots(env) {
        if target == url_parts(&approved)? {
            return Ok(approved);
        }
    }
    Err(ApiError::http(400, "OpenRouter base URL must match the default or server-configured OPENROUTER_BASE_URL"))
}

fn is_model_segment(s: &str) -> bool {
    let mut chars = s.chars();
    let ok = |c: char, dot: bool| c.is_ascii_alphanumeric() || matches!(c, '_' | '~' | ':' | '@' | '-') || (dot && c == '.');
    chars.next().is_some_and(|c| ok(c, false)) && chars.all(|c| ok(c, true))
}

/// `_validated_discovery_url`.
fn validated_discovery_url(env: &LlmEnv, url: &str) -> ApiResult<String> {
    let (origin, path) = url_parts(url)?;
    for approved in approved_api_roots(env) {
        let (approved_origin, prefix) = url_parts(&approved)?;
        if origin != approved_origin {
            continue;
        }
        if path == format!("{prefix}/providers") {
            return Ok(format!("{approved}/providers"));
        }
        if let Some(model_path) = path.strip_prefix(&format!("{prefix}/")) {
            let segs: Vec<&str> = model_path.split('/').collect();
            if segs.len() == 4 && segs[0] == "models" && segs[3] == "endpoints" && is_model_segment(segs[1]) && is_model_segment(segs[2]) {
                return Ok(format!("{approved}/{}", quote_path(model_path)));
            }
        }
    }
    Err(ApiError::http(400, "Invalid OpenRouter discovery endpoint"))
}

/// An unhandled provider exception (`api_error_payload` with source "server").
fn unhandled(e: &reqwest::Error) -> ApiError {
    let normalized = normalize_provider_error(&Failure::from_reqwest(e), "AI provider", "API request", "server");
    if normalized.code == "provider_error" { ApiError::Internal(anyhow::anyhow!("{e}")) } else { normalized.into() }
}

/// `_get_json`: (status, JSON payload or `None`).
async fn get_json(env: &LlmEnv, api_key: &str, url: &str) -> ApiResult<(u16, Option<Value>)> {
    let destination = validated_discovery_url(env, url)?;
    let response = crate::outbound::no_redirect_client()
        .get(crate::outbound::url(&destination).as_ref())
        .header("authorization", format!("Bearer {api_key}"))
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .map_err(|e| unhandled(&e))?;
    let status = response.status().as_u16();
    if (300..400).contains(&status) {
        return Err(ApiError::http(502, "OpenRouter discovery redirects are not allowed; configure the final API URL"));
    }
    let payload = response.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok());
    Ok((status, payload))
}

/// `int` fields of the options (`isinstance(x, int)`, bools included).
fn py_int(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => Value::Number(n.clone()),
        Some(Value::Bool(b)) => json!(i64::from(*b)),
        _ => Value::Null,
    }
}

/// `_provider_option`.
fn provider_option(item: &Map<String, Value>) -> Option<(String, String, Value)> {
    let truthy = |k: &str| item.get(k).filter(|v| crate::llm::utils::py_truthy(v));
    let value = truthy("tag").or_else(|| truthy("slug")).or_else(|| item.get("provider_name"))?;
    let Value::String(value) = value else { return None };
    if value.trim().is_empty() {
        return None;
    }
    let label = truthy("provider_name").or_else(|| truthy("name")).map_or_else(|| value.clone(), crate::llm::utils::py_str);
    let label = if label.is_empty() { value.clone() } else { label };
    let available = !matches!(item.get("status").and_then(Value::as_str), Some("down" | "unavailable" | "disabled"));
    let parameters: Vec<Value> = match item.get("supported_parameters") {
        Some(Value::Array(p)) => p.iter().map(|v| Value::String(crate::llm::utils::py_str(v))).collect(),
        _ => Vec::new(),
    };
    let value = value.trim().to_owned();
    let label = label.trim().to_owned();
    let option = json!({
        "value": value,
        "label": label,
        "available": available,
        "context_length": py_int(item.get("context_length")),
        "max_completion_tokens": py_int(item.get("max_completion_tokens")),
        "supported_parameters": parameters,
    });
    Some((value, label, option))
}

async fn openrouter_providers(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let mut f = Fields::new(&body);
    let model = f.string("model").get();
    let api_key = f.string("api_key").get();
    let base_url = f.string("base_url").optional().get();
    f.finish()?;
    let model = model.unwrap_or_default().trim().to_owned();
    let api_key = api_key.unwrap_or_default().trim().to_owned();
    if model.is_empty() {
        return Err(ApiError::http(400, "OpenRouter model is required"));
    }
    if api_key.is_empty() {
        return Err(ApiError::http(400, "OpenRouter API key is required"));
    }
    let env = saved_env(&state).await?;
    let api_root = select_api_root(&env, base_url.as_deref())?;
    let mut items: Vec<Map<String, Value>> = Vec::new();
    if let Some((author, slug)) = model.split_once('/') {
        let url = format!("{api_root}/models/{}/{}/endpoints", quote_component(author), quote_component(slug));
        let (status, payload) = get_json(&env, &api_key, &url).await?;
        if status < 400
            && let Some(Value::Object(p)) = &payload
        {
            let data = p.get("data").unwrap_or(payload.as_ref().unwrap_or(&Value::Null));
            if let Some(Value::Array(endpoints)) = data.get("endpoints") {
                items = endpoints.iter().filter_map(|i| i.as_object().cloned()).collect();
            }
        }
    }
    if items.is_empty() {
        let (status, payload) = get_json(&env, &api_key, &format!("{api_root}/providers")).await?;
        if status >= 400 {
            return Err(ApiError::http(if status < 500 { 400 } else { 502 }, "OpenRouter could not list providers for this model"));
        }
        let data = match &payload {
            Some(Value::Object(p)) => p.get("data").cloned().unwrap_or(Value::Array(Vec::new())),
            Some(other) => other.clone(),
            None => Value::Null,
        };
        if let Value::Array(list) = data {
            items = list.iter().filter_map(|i| i.as_object().cloned()).collect();
        }
    }
    // `{option.value: option}`: the last option wins, at the first position.
    let mut dedup: Vec<(String, String, Value)> = Vec::new();
    for (value, label, option) in items.iter().filter_map(provider_option) {
        match dedup.iter_mut().find(|(v, _, _)| *v == value) {
            Some(slot) => *slot = (value, label, option),
            None => dedup.push((value, label, option)),
        }
    }
    dedup.sort_by_key(|(_, label, _)| label.to_lowercase());
    Ok(Json(Value::Array(dedup.into_iter().map(|(_, _, o)| o).collect())))
}

// ------------------------------------------------------------------ generation defaults

/// `PROVIDER_ALIASES`.
fn provider_alias(provider: &str) -> &str {
    match provider {
        "codex" => "chatgpt",
        "custom" | "ollama" => "openai",
        "together" => "togetherai",
        other => other,
    }
}

async fn generation_defaults(JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let mut f = Fields::new(&body);
    let provider = f.string("provider").min(1).max(40).get();
    if body.get("model").is_some_and(Value::is_null) {
        f.push("model", "Input should be a valid string", "string_type");
    }
    let model = f.string("model").optional().max(300).get();
    f.finish()?;
    let provider_key = provider.unwrap_or_default().trim().to_lowercase();
    let provider = provider_alias(&provider_key);
    let model = model.unwrap_or_default();
    let model = match model.trim() {
        "" => "unknown-model",
        m => m,
    };
    let capabilities = get_model_capabilities(model, Some(provider), None);
    let resolve = |profile: Profile| -> ApiResult<i64> {
        let defaults = GenerationDefaults { profile, ..GenerationDefaults::default() };
        prepare_generation(model, Some(provider), &defaults, &GenerationParams::default(), capabilities.clone())
            .map(|p| p.max_output_tokens)
            .map_err(|e| ApiError::Internal(anyhow::anyhow!("{e}")))
    };
    Ok(Json(json!({
        "default_max_output_tokens": resolve(Profile::Balanced)?,
        "model_max_output_tokens": resolve(Profile::ModelMax)?,
    })))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn openrouter_urls() {
        let env = LlmEnv::from_values(HashMap::new());
        assert_eq!(select_api_root(&env, None).ok().as_deref(), Some(DEFAULT_OPENROUTER_API_URL));
        assert_eq!(select_api_root(&env, Some("https://OpenRouter.ai:443/api/v1/")).ok().as_deref(), Some(DEFAULT_OPENROUTER_API_URL));
        assert!(select_api_root(&env, Some("https://evil.example/api/v1")).is_err());
        assert_eq!(
            validated_discovery_url(&env, "https://openrouter.ai/api/v1/models/openai/gpt%3Ax/endpoints").ok().as_deref(),
            Some("https://openrouter.ai/api/v1/models/openai/gpt%3Ax/endpoints")
        );
        assert!(validated_discovery_url(&env, "https://openrouter.ai/api/v1/models/a/b%2Fc/endpoints").is_err());
    }

    #[test]
    fn provider_options() {
        let item = json!({"tag": "azure", "provider_name": "Azure", "context_length": 128_000, "status": "down"});
        let (value, label, option) = provider_option(item.as_object().expect("object")).expect("option");
        assert_eq!((value.as_str(), label.as_str()), ("azure", "Azure"));
        assert_eq!(option["available"], false);
        assert_eq!(option["max_completion_tokens"], Value::Null);
    }
}
