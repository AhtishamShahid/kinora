//! `services/configured_llm.py`: resolve the model, client config and client
//! from one configuration snapshot, so an operation never mixes settings
//! read at different times.

use std::sync::Arc;

use presenton_llm::http::Transport;
use presenton_llm::{Client, ProviderConfig};
use serde_json::{Map, Value};

use crate::codex::{self, models::CodexModel};
use crate::error::ApiError;
use crate::provider_settings::Settings;
use crate::llm::config::{get_extra_body, get_llm_config};
use crate::llm::env::LlmEnv;
use crate::llm::errors::LlmCallError;
use crate::llm::provider::{LlmProvider, get_llm_provider, get_model};
use crate::state::AppState;

/// `ResolvedLLM` plus the values upstream stashes on the client
/// (`_presenton_extra_bodies`, `_presenton_environment`, ...).
#[derive(Debug, Clone)]
pub struct ResolvedLlm {
    pub client: Client,
    /// `get_model()` (`None` for Ollama/custom without a model).
    pub model: Option<String>,
    pub provider: LlmProvider,
    pub client_config: ProviderConfig,
    /// The Codex catalog's context window (Codex only).
    pub context_window: Option<i64>,
    /// `LLM_CONTEXT_WINDOW` as captured.
    pub context_window_override: Option<String>,
    /// `get_extra_body(uses_tool_choice=False/True)`, indexed by `uses_tools`.
    pub extra_bodies: [Option<Map<String, Value>>; 2],
    /// The snapshot every getter of this operation reads.
    pub env: LlmEnv,
}

/// The provider transport: the shared connection pool, with every URL
/// passed through [`crate::outbound::url`].
#[must_use]
pub fn llm_transport(http: &reqwest::Client) -> Arc<dyn Transport> {
    presenton_llm::client::reqwest_transport(http.clone(), Some(Arc::new(|u: &str| crate::outbound::url(u).into_owned())))
}

/// `resolve_configured_llm()` from the saved provider settings.
pub async fn resolve_configured_llm(state: &AppState, use_openai_responses_api: bool) -> Result<ResolvedLlm, LlmCallError> {
    let settings = crate::provider_settings::get(&state.db, &state.user_config_path).await.map_err(ApiError::Internal)?;
    let env = LlmEnv::saved(&settings);
    if matches!(env.get("LLM"), Some("codex" | "chatgpt")) {
        return resolve_codex(state, use_openai_responses_api).await;
    }
    resolve_with_env(env, &state.http, use_openai_responses_api)
}

/// `resolve_configured_llm()` over an already captured snapshot.
pub fn resolve_with_env(env: LlmEnv, http: &reqwest::Client, use_openai_responses_api: bool) -> Result<ResolvedLlm, LlmCallError> {
    if matches!(env.get("LLM"), Some("codex" | "chatgpt")) {
        return Err(codex_auth_required().into());
    }
    let provider = get_llm_provider(&env)?;
    let model = get_model(&env)?;
    let (config, defaults) = get_llm_config(&env, use_openai_responses_api)?;
    let client = Client::new(config.clone(), defaults, llm_transport(http)).map_err(|e| LlmCallError::from(&e))?;
    let extra_bodies = [get_extra_body(&env, false), get_extra_body(&env, true)];
    Ok(ResolvedLlm {
        client,
        model,
        provider,
        client_config: config,
        context_window: None,
        context_window_override: env.get("LLM_CONTEXT_WINDOW").map(str::to_owned),
        extra_bodies,
        env,
    })
}

// ======================================================================
// CODEX (ChatGPT subscription) RESOLUTION
// ======================================================================

/// Reasoning toggles of other providers; Codex uses reasoning effort only.
const CODEX_IGNORED_FIELDS: [&str; 3] = ["LLM_REASONING_MODE", "DISABLE_THINKING", "EXTENDED_REASONING"];

/// `with_codex_model_fallback`: the effective Codex config of one operation.
#[must_use]
pub fn with_codex_model_fallback(config: &Settings, process_model: Option<&str>) -> Settings {
    let mut effective: Settings =
        config.iter().filter(|(k, _)| !CODEX_IGNORED_FIELDS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    if !effective.contains_key("CODEX_MODEL") {
        effective.insert("CODEX_MODEL".into(), process_model.map_or(Value::Null, |m| Value::String(m.to_owned())));
    }
    effective
}

/// `_codex_model_id`.
fn codex_model_id(config: &Settings) -> Result<String, ApiError> {
    let model = match config.get("CODEX_MODEL") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    if model.trim().is_empty() {
        return Err(ApiError::http(400, "Select a ChatGPT model in Settings."));
    }
    Ok(model)
}

fn max_output_known(model: &str) -> bool {
    presenton_llm::generation::get_model_capabilities(model, Some("chatgpt"), None).max_output_tokens.positive_int().is_some()
}

/// `validate_codex_configuration`: the settings about to be saved, checked
/// against the live catalog with fresh credentials.
pub async fn validate_codex_configuration(
    state: &AppState,
    config: &Settings,
) -> Result<(CodexModel, codex::credentials::CredentialSnapshot), ApiError> {
    let config = with_codex_model_fallback(config, std::env::var("CODEX_MODEL").ok().as_deref());
    let model = codex_model_id(&config)?;
    let credentials = codex::credentials::refresh_credentials(state, false).await?;
    let catalog = codex::models::fetch_catalog(&credentials.access_token, credentials.account_id.as_deref()).await?;
    let metadata = codex::models::validate_model(&catalog, &model, &config, max_output_known)?;
    codex::credentials::ensure_current(state, &credentials).await?;
    let mut merged = config.clone();
    for key in codex::credentials::CREDENTIAL_FIELDS {
        merged.insert((*key).to_owned(), credentials.config.get(*key).cloned().unwrap_or(Value::Null));
    }
    let env = LlmEnv::explicit(&merged);
    let invalid = || ApiError::http(400, "Invalid ChatGPT generation settings.");
    let (_, mut defaults) = get_llm_config(&env, false).map_err(|_| invalid())?;
    defaults.capability_overrides = overrides_for(&metadata);
    let capabilities =
        presenton_llm::generation::get_model_capabilities(&model, Some("chatgpt"), Some(&defaults.capability_overrides));
    presenton_llm::generation::prepare_generation(
        &model,
        Some("chatgpt"),
        &defaults,
        &presenton_llm::generation::GenerationParams::default(),
        capabilities,
    )
    .map_err(|_| invalid())?;
    Ok((metadata, credentials))
}

fn overrides_for(metadata: &CodexModel) -> presenton_llm::generation::CapabilityOverrides {
    codex::models::capability_overrides(metadata)
        .into_iter()
        .filter_map(|(k, v)| match v {
            Value::Object(m) => Some((k, m)),
            _ => None,
        })
        .collect()
}

/// The Codex resolver (`resolve_configured_llm` for `LLM=codex|chatgpt`):
/// refreshed credentials, the model checked against the live catalog, and a
/// ChatGPT client with the catalog's wire capabilities.
pub async fn resolve_codex(state: &AppState, use_openai_responses_api: bool) -> Result<ResolvedLlm, LlmCallError> {
    let credentials = codex::credentials::refresh_credentials(state, false).await?;
    let snapshot = with_codex_model_fallback(&credentials.config, std::env::var("CODEX_MODEL").ok().as_deref());
    let env = LlmEnv::explicit(&snapshot);
    if !matches!(env.get("LLM"), Some("codex" | "chatgpt")) {
        return Err(ApiError::http(409, "Provider configuration changed. Retry the operation.").into());
    }
    let selected = codex_model_id(&snapshot)?;
    let catalog = codex::models::fetch_catalog(&credentials.access_token, credentials.account_id.as_deref()).await?;
    let metadata = codex::models::validate_model(&catalog, &selected, &snapshot, max_output_known)?;
    codex::credentials::ensure_current(state, &credentials).await?;

    let provider = get_llm_provider(&env)?;
    let model = get_model(&env)?;
    let (mut config, mut defaults) = get_llm_config(&env, use_openai_responses_api)?;
    defaults.capability_overrides = overrides_for(&metadata);
    if let ProviderConfig::ChatGpt { parallel_tool_calls, supports_reasoning_summary, .. } = &mut config {
        *parallel_tool_calls = metadata.parallel_tool_calls;
        *supports_reasoning_summary = metadata.supports_reasoning_summary_parameter;
    }
    let client = Client::new(config.clone(), defaults, llm_transport(&state.http)).map_err(|e| LlmCallError::from(&e))?;
    let extra_bodies = [get_extra_body(&env, false), get_extra_body(&env, true)];
    Ok(ResolvedLlm {
        client,
        model,
        provider,
        client_config: config,
        context_window: metadata.context_window,
        context_window_override: env.get("LLM_CONTEXT_WINDOW").map(str::to_owned),
        extra_bodies,
        env,
    })
}

/// `services.codex_models.auth_required()`.
#[must_use]
pub fn codex_auth_required() -> ApiError {
    codex::models::auth_required()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> LlmEnv {
        LlmEnv::from_values(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<HashMap<_, _>>())
    }

    #[test]
    fn resolves_custom_and_requires_codex_credentials() {
        let http = reqwest::Client::new();
        let r = resolve_with_env(
            env(&[("LLM", "custom"), ("CUSTOM_LLM_URL", "http://127.0.0.1:1/v1"), ("CUSTOM_MODEL", "m")]),
            &http,
            false,
        )
        .expect("resolved");
        assert_eq!(r.model.as_deref(), Some("m"));
        assert_eq!(r.client.provider_name(), "openai");
        let codex = resolve_with_env(env(&[("LLM", "codex")]), &http, false);
        assert!(matches!(codex, Err(LlmCallError::Http(e)) if codex::models::is_auth_required(&e)));
    }
}
