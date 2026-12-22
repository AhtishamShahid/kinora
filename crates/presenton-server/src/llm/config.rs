//! `utils/llm_config.py`: provider client configuration, generation
//! defaults and provider-specific request extras, all read from one
//! [`LlmEnv`].

use presenton_llm::{ApiType, Effort, GenerationDefaults, Profile, ProviderConfig, ReasoningConfig, VertexCredentials};
use serde_json::{Map, Value, json};

use crate::error::ApiError;
use crate::llm::available_models::normalize_openai_compatible_base_url;
use crate::llm::env::{LlmEnv, parse_bool_or_none};
use crate::llm::ollama::get_ollama_url;
use crate::llm::provider::{LlmProvider, get_llm_provider};

/// `enable_web_grounding()`.
#[must_use]
pub fn enable_web_grounding(env: &LlmEnv) -> bool {
    parse_bool_or_none(env.get("WEB_GROUNDING")).unwrap_or(false)
}

/// `disable_thinking()`.
#[must_use]
pub fn disable_thinking(env: &LlmEnv) -> bool {
    parse_bool_or_none(env.get("DISABLE_THINKING")).unwrap_or(false)
}

/// `_optional_int`.
fn optional_int(value: Option<&str>) -> Result<Option<i64>, ApiError> {
    let Some(v) = value.filter(|v| !v.trim().is_empty()) else { return Ok(None) };
    v.trim().parse::<i64>().map(Some).map_err(|_| ApiError::http(400, format!("Invalid integer value: {v}")))
}

/// `has_explicit_reasoning_settings()`.
#[must_use]
pub fn has_explicit_reasoning_settings(env: &LlmEnv) -> bool {
    ["LLM_REASONING_MODE", "LLM_REASONING_EFFORT", "LLM_REASONING_BUDGET_TOKENS"]
        .iter()
        .any(|k| env.get(k).is_some_and(|v| !v.trim().is_empty()))
}

/// `get_generation_defaults()`.
pub fn get_generation_defaults(env: &LlmEnv) -> Result<GenerationDefaults, ApiError> {
    let profile_value = env.non_empty("LLM_GENERATION_PROFILE").unwrap_or("balanced").trim();
    let profile = Profile::parse(profile_value)
        .ok_or_else(|| ApiError::http(400, format!("Invalid LLM_GENERATION_PROFILE: {profile_value}")))?;

    let mut reasoning = ReasoningConfig::new();
    let mode = env.get("LLM_REASONING_MODE").unwrap_or("").trim().to_lowercase();
    let effort = env.get("LLM_REASONING_EFFORT").unwrap_or("").trim().to_lowercase();
    let budget = optional_int(env.get("LLM_REASONING_BUDGET_TOKENS"))?;

    match mode.as_str() {
        "enabled" => reasoning = reasoning.enabled(Some(true)),
        "disabled" => reasoning = reasoning.enabled(Some(false)),
        "" | "auto" => {}
        other => return Err(ApiError::http(400, format!("Invalid LLM_REASONING_MODE: {other}"))),
    }
    if !matches!(effort.as_str(), "" | "default") {
        let parsed = Effort::parse(&effort).ok_or_else(|| ApiError::http(400, format!("Invalid LLM_REASONING_EFFORT: {effort}")))?;
        reasoning = reasoning.effort(Some(parsed));
    }
    if let Some(b) = budget {
        if b < 0 {
            return Err(ApiError::http(400, "LLM_REASONING_BUDGET_TOKENS cannot be negative"));
        }
        reasoning = reasoning.budget_tokens(Some(b));
    }
    if !has_explicit_reasoning_settings(env) {
        if parse_bool_or_none(env.get("DISABLE_THINKING")) == Some(true) {
            reasoning = reasoning.enabled(Some(false));
        } else if parse_bool_or_none(env.get("EXTENDED_REASONING")) == Some(true) {
            reasoning = reasoning.enabled(Some(true)).effort(Some(Effort::High));
        }
    }
    let max_output_tokens = optional_int(env.get("LLM_MAX_OUTPUT_TOKENS"))?;
    if max_output_tokens.is_some_and(|m| m <= 0) {
        return Err(ApiError::http(400, "LLM_MAX_OUTPUT_TOKENS must be greater than zero"));
    }
    Ok(GenerationDefaults { profile, max_output_tokens, reasoning, ..GenerationDefaults::default() })
}

fn required(value: Option<&str>, detail: &str) -> Result<String, ApiError> {
    value.filter(|v| !v.is_empty()).map(str::to_owned).ok_or_else(|| ApiError::http(400, detail))
}

fn opt(v: &str) -> Option<String> {
    (!v.is_empty()).then(|| v.to_owned())
}

/// `_get_llm_config()` for every provider but Codex, whose credentials are
/// resolved by [`crate::llm::configured::resolve_codex`].
#[allow(clippy::too_many_lines)]
pub fn provider_config(env: &LlmEnv, use_openai_responses_api: bool) -> Result<ProviderConfig, ApiError> {
    Ok(match get_llm_provider(env)? {
        LlmProvider::OpenAi => ProviderConfig::OpenAi {
            api_key: required(env.get("OPENAI_API_KEY"), "OpenAI API Key is not set")?,
            base_url: None,
            api_type: if use_openai_responses_api { ApiType::Responses } else { ApiType::Completions },
            system_as_instructions: false,
        },
        LlmProvider::DeepSeek => ProviderConfig::DeepSeek {
            api_key: required(env.get("DEEPSEEK_API_KEY"), "DeepSeek API Key is not set")?,
            base_url: env.non_empty("DEEPSEEK_BASE_URL").map(str::to_owned),
        },
        LlmProvider::Google => ProviderConfig::Google {
            api_key: required(env.get("GOOGLE_API_KEY"), "Google API Key is not set")?,
            base_url: None,
        },
        LlmProvider::Vertex => {
            let api_key = env.non_empty("VERTEX_API_KEY");
            let project = env.non_empty("VERTEX_PROJECT");
            let location = env.non_empty("VERTEX_LOCATION");
            let base_url = env.non_empty("VERTEX_BASE_URL").map(str::to_owned);
            if api_key.is_some() && (project.is_some() || location.is_some()) {
                return Err(ApiError::http(
                    400,
                    "Vertex configuration is ambiguous. Configure either VERTEX_API_KEY or VERTEX_PROJECT/VERTEX_LOCATION, not both.",
                ));
            }
            if let Some(key) = api_key {
                ProviderConfig::Vertex {
                    api_key: Some(key.to_owned()),
                    base_url,
                    project: None,
                    location: None,
                    credentials: VertexCredentials::Default,
                }
            } else {
                let Some(project) = project else {
                    return Err(ApiError::http(
                        400,
                        "Vertex configuration is incomplete. Set VERTEX_API_KEY or VERTEX_PROJECT (optionally with VERTEX_LOCATION).",
                    ));
                };
                ProviderConfig::Vertex {
                    api_key: None,
                    base_url,
                    project: Some(project.to_owned()),
                    location: location.map(str::to_owned),
                    credentials: VertexCredentials::Default,
                }
            }
        }
        LlmProvider::Azure => {
            let api_key = required(env.get("AZURE_OPENAI_API_KEY"), "Azure OpenAI API Key is not set")?;
            let api_version = required(env.get("AZURE_OPENAI_API_VERSION"), "Azure OpenAI API Version is not set")?;
            let endpoint = env.non_empty("AZURE_OPENAI_ENDPOINT").map(str::to_owned);
            let base_url = env.non_empty("AZURE_OPENAI_BASE_URL").map(str::to_owned);
            if endpoint.is_none() && base_url.is_none() {
                return Err(ApiError::http(
                    400,
                    "Azure OpenAI endpoint is not set. Configure AZURE_OPENAI_ENDPOINT or AZURE_OPENAI_BASE_URL.",
                ));
            }
            ProviderConfig::Azure {
                api_type: ApiType::Responses,
                api_key: Some(api_key),
                azure_ad_token: None,
                endpoint,
                base_url,
                api_version,
                deployment: env.non_empty("AZURE_OPENAI_DEPLOYMENT").map(str::to_owned),
            }
        }
        LlmProvider::Bedrock => {
            let region = env.non_empty("BEDROCK_REGION").unwrap_or("us-east-1").trim().to_owned();
            let api_key = opt(env.stripped("BEDROCK_API_KEY"));
            let key_id = opt(env.stripped("BEDROCK_AWS_ACCESS_KEY_ID"));
            let secret = opt(env.stripped("BEDROCK_AWS_SECRET_ACCESS_KEY"));
            if api_key.is_none() && !(key_id.is_some() && secret.is_some()) {
                return Err(ApiError::http(
                    400,
                    "Bedrock auth is incomplete. Set BEDROCK_API_KEY, or set BEDROCK_AWS_ACCESS_KEY_ID and BEDROCK_AWS_SECRET_ACCESS_KEY.",
                ));
            }
            ProviderConfig::Bedrock {
                region,
                api_key,
                aws_access_key_id: key_id,
                aws_secret_access_key: secret,
                aws_session_token: opt(env.stripped("BEDROCK_AWS_SESSION_TOKEN")),
                profile_name: opt(env.stripped("BEDROCK_PROFILE_NAME")),
            }
        }
        LlmProvider::Anthropic => ProviderConfig::Anthropic {
            api_key: required(env.get("ANTHROPIC_API_KEY"), "Anthropic API Key is not set")?,
            base_url: None,
        },
        LlmProvider::OpenRouter => ProviderConfig::OpenRouter {
            api_key: required(env.get("OPENROUTER_API_KEY"), "OpenRouter API Key is not set")?,
            base_url: env.non_empty("OPENROUTER_BASE_URL").map(str::to_owned),
        },
        LlmProvider::Fireworks => ProviderConfig::Fireworks {
            api_key: required(opt(env.stripped("FIREWORKS_API_KEY")).as_deref(), "Fireworks API Key is not set")?,
            base_url: opt(env.stripped("FIREWORKS_BASE_URL")),
        },
        LlmProvider::Together => ProviderConfig::Together {
            api_key: required(opt(env.stripped("TOGETHER_API_KEY")).as_deref(), "Together API Key is not set")?,
            base_url: opt(env.stripped("TOGETHER_BASE_URL")),
        },
        LlmProvider::Cerebras => ProviderConfig::Cerebras {
            api_key: required(env.get("CEREBRAS_API_KEY"), "Cerebras API Key is not set")?,
            base_url: env.non_empty("CEREBRAS_BASE_URL").map(str::to_owned),
        },
        LlmProvider::LiteLlm => {
            let base_url = normalize_openai_compatible_base_url(env.get("LITELLM_BASE_URL").unwrap_or(""));
            if base_url.is_empty() {
                return Err(ApiError::http(400, "LiteLLM base URL is not set (LITELLM_BASE_URL)."));
            }
            ProviderConfig::LiteLlm {
                api_key: opt(env.stripped("LITELLM_API_KEY")),
                base_url: Some(base_url),
                api_type: ApiType::Completions,
                extra_kwargs: Map::new(),
            }
        }
        LlmProvider::LmStudio => ProviderConfig::LmStudio {
            api_key: opt(env.stripped("LMSTUDIO_API_KEY")),
            base_url: opt(env.stripped("LMSTUDIO_BASE_URL")),
        },
        LlmProvider::Ollama => ProviderConfig::openai("ollama", Some(format!("{}/v1", get_ollama_url(env, None)?))),
        LlmProvider::Custom => {
            let base_url = required(env.get("CUSTOM_LLM_URL"), "Custom LLM URL is not set")?;
            ProviderConfig::openai(env.non_empty("CUSTOM_LLM_API_KEY").unwrap_or("null"), Some(base_url))
        }
        LlmProvider::Codex => {
            // `ChatGPTClientConfig(access_token=..., account_id=...)`; the token
            // refresh belongs to the operation-scoped Codex resolver.
            let Some(access_token) = env.non_empty("CODEX_ACCESS_TOKEN") else {
                return Err(crate::llm::configured::codex_auth_required());
            };
            ProviderConfig::ChatGpt {
                access_token: access_token.to_owned(),
                base_url: None,
                account_id: env.non_empty("CODEX_ACCOUNT_ID").map(str::to_owned),
                session_id: None,
                parallel_tool_calls: None,
                supports_reasoning_summary: None,
            }
        }
    })
}

/// `get_llm_config()`: the provider config with its generation defaults.
pub fn get_llm_config(env: &LlmEnv, use_openai_responses_api: bool) -> Result<(ProviderConfig, GenerationDefaults), ApiError> {
    let config = provider_config(env, use_openai_responses_api)?;
    Ok((config, get_generation_defaults(env)?))
}

/// `get_extra_body(uses_tool_choice=...)`.
#[must_use]
pub fn get_extra_body(env: &LlmEnv, uses_tool_choice: bool) -> Option<Map<String, Value>> {
    let Ok(provider) = get_llm_provider(env) else { return None };
    let mut extra = Map::new();
    let legacy_disable = disable_thinking(env) && !has_explicit_reasoning_settings(env);
    if provider == LlmProvider::DeepSeek && (legacy_disable || uses_tool_choice) {
        extra.insert("thinking".into(), json!({"type": "disabled"}));
    }
    if provider == LlmProvider::Custom && legacy_disable {
        extra.insert("enable_thinking".into(), Value::Bool(false));
    }
    if provider == LlmProvider::OpenRouter {
        let mut p = Map::new();
        let order: Vec<Value> = env
            .get("OPENROUTER_PROVIDER_ORDER")
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| Value::String(s.to_owned()))
            .collect();
        if !order.is_empty() {
            p.insert("order".into(), Value::Array(order));
        }
        if let Some(b) = parse_bool_or_none(env.get("OPENROUTER_ALLOW_FALLBACKS")) {
            p.insert("allow_fallbacks".into(), Value::Bool(b));
        }
        if let Some(b) = parse_bool_or_none(env.get("OPENROUTER_REQUIRE_PARAMETERS")) {
            p.insert("require_parameters".into(), Value::Bool(b));
        }
        let data_collection = env.stripped("OPENROUTER_DATA_COLLECTION");
        if matches!(data_collection, "allow" | "deny") {
            p.insert("data_collection".into(), Value::String(data_collection.to_owned()));
        }
        if let Some(b) = parse_bool_or_none(env.get("OPENROUTER_ZDR")) {
            p.insert("zdr".into(), Value::Bool(b));
        }
        if !p.is_empty() {
            extra.insert("provider".into(), Value::Object(p));
        }
    }
    (!extra.is_empty()).then_some(extra)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> LlmEnv {
        LlmEnv::from_values(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<HashMap<_, _>>())
    }

    #[test]
    fn generation_defaults_follow_env() {
        let d = get_generation_defaults(&env(&[("EXTENDED_REASONING", "True"), ("LLM_MAX_OUTPUT_TOKENS", "100")])).expect("defaults");
        assert_eq!(d.max_output_tokens, Some(100));
        assert_eq!(d.reasoning.get_enabled(), Some(true));
        assert_eq!(d.reasoning.get_effort(), Some(Effort::High));
        let bad = get_generation_defaults(&env(&[("LLM_REASONING_MODE", "sometimes")]));
        assert!(matches!(bad, Err(ApiError::Http { .. })));
        assert!(get_generation_defaults(&env(&[("LLM_MAX_OUTPUT_TOKENS", "0")])).is_err());
    }

    #[test]
    fn configs_and_extra_body() {
        let vertex = provider_config(&env(&[("LLM", "vertex"), ("VERTEX_API_KEY", "k"), ("VERTEX_PROJECT", "p")]), false);
        assert!(vertex.is_err());
        let custom = provider_config(&env(&[("LLM", "custom"), ("CUSTOM_LLM_URL", "http://x/v1")]), false).expect("config");
        assert_eq!(custom, ProviderConfig::openai("null", Some("http://x/v1".into())));
        let or = get_extra_body(
            &env(&[("LLM", "openrouter"), ("OPENROUTER_PROVIDER_ORDER", "a, b"), ("OPENROUTER_ZDR", "True")]),
            false,
        );
        assert_eq!(Value::Object(or.expect("extra")), json!({"provider": {"order": ["a", "b"], "zdr": true}}));
        let ds = get_extra_body(&env(&[("LLM", "deepseek")]), true);
        assert_eq!(Value::Object(ds.expect("extra")), json!({"thinking": {"type": "disabled"}}));
    }
}
