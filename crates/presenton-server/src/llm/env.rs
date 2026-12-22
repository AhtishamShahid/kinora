//! The configuration view LLM code reads (`utils/get_env.py` getters over
//! `update_env_with_user_config`, and `services/configured_llm.py::_environment`).
//!
//! Upstream mutates `os.environ` from the saved provider settings on every
//! request and then reads provider values through `_getenv`. [`LlmEnv`] is
//! that view captured once: the process environment overlaid with the saved
//! settings using the same precedence, so one operation never sees a mix of
//! two configurations.

use std::collections::HashMap;

use serde_json::Value;

use crate::provider_settings::Settings;

/// `models/user_config.py::UserConfig` fields, in declaration order.
pub const USER_CONFIG_KEYS: &[&str] = &[
    "LLM",
    "OPENAI_API_KEY",
    "OPENAI_MODEL",
    "GOOGLE_API_KEY",
    "GOOGLE_MODEL",
    "VERTEX_API_KEY",
    "VERTEX_MODEL",
    "VERTEX_PROJECT",
    "VERTEX_LOCATION",
    "VERTEX_BASE_URL",
    "AZURE_OPENAI_API_KEY",
    "AZURE_OPENAI_MODEL",
    "AZURE_OPENAI_ENDPOINT",
    "AZURE_OPENAI_BASE_URL",
    "AZURE_OPENAI_API_VERSION",
    "AZURE_OPENAI_DEPLOYMENT",
    "BEDROCK_REGION",
    "BEDROCK_API_KEY",
    "BEDROCK_AWS_ACCESS_KEY_ID",
    "BEDROCK_AWS_SECRET_ACCESS_KEY",
    "BEDROCK_AWS_SESSION_TOKEN",
    "BEDROCK_PROFILE_NAME",
    "BEDROCK_MODEL",
    "OPENROUTER_API_KEY",
    "OPENROUTER_MODEL",
    "OPENROUTER_BASE_URL",
    "OPENROUTER_PROVIDER_ORDER",
    "OPENROUTER_ALLOW_FALLBACKS",
    "OPENROUTER_REQUIRE_PARAMETERS",
    "OPENROUTER_DATA_COLLECTION",
    "OPENROUTER_ZDR",
    "FIREWORKS_API_KEY",
    "FIREWORKS_MODEL",
    "FIREWORKS_BASE_URL",
    "TOGETHER_API_KEY",
    "TOGETHER_MODEL",
    "TOGETHER_BASE_URL",
    "CEREBRAS_API_KEY",
    "CEREBRAS_MODEL",
    "CEREBRAS_BASE_URL",
    "LITELLM_BASE_URL",
    "LITELLM_API_KEY",
    "LITELLM_MODEL",
    "LMSTUDIO_BASE_URL",
    "LMSTUDIO_API_KEY",
    "LMSTUDIO_MODEL",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_MODEL",
    "OLLAMA_URL",
    "OLLAMA_MODEL",
    "CUSTOM_LLM_URL",
    "CUSTOM_LLM_API_KEY",
    "CUSTOM_MODEL",
    "DEEPSEEK_BASE_URL",
    "DEEPSEEK_API_KEY",
    "DEEPSEEK_MODEL",
    "DISABLE_IMAGE_GENERATION",
    "IMAGE_PROVIDER",
    "PEXELS_API_KEY",
    "PIXABAY_API_KEY",
    "COMFYUI_URL",
    "COMFYUI_WORKFLOW",
    "OPEN_WEBUI_IMAGE_URL",
    "OPEN_WEBUI_IMAGE_API_KEY",
    "OPENAI_COMPAT_IMAGE_BASE_URL",
    "OPENAI_COMPAT_IMAGE_API_KEY",
    "OPENAI_COMPAT_IMAGE_MODEL",
    "OPENAI_COMPAT_IMAGE_SIZE",
    "GPT_IMAGE_2_QUALITY",
    "GPT_IMAGE_2_5_QUALITY",
    "DISABLE_THINKING",
    "EXTENDED_REASONING",
    "LLM_GENERATION_PROFILE",
    "LLM_MAX_OUTPUT_TOKENS",
    "LLM_REASONING_MODE",
    "LLM_REASONING_EFFORT",
    "LLM_REASONING_BUDGET_TOKENS",
    "WEB_GROUNDING",
    "WEB_SEARCH_PROVIDER",
    "WEB_SEARCH_MAX_RESULTS",
    "SEARXNG_BASE_URL",
    "TAVILY_API_KEY",
    "EXA_API_KEY",
    "BRAVE_SEARCH_API_KEY",
    "KEENABLE_API_KEY",
    "SERPER_API_KEY",
    "FIRECRAWL_API_KEY",
    "TINYFISH_API_KEY",
    "CODEX_MODEL",
    "CODEX_ACCESS_TOKEN",
    "CODEX_REFRESH_TOKEN",
    "CODEX_TOKEN_EXPIRES",
    "CODEX_ACCOUNT_ID",
    "CODEX_USERNAME",
    "CODEX_EMAIL",
    "CODEX_IS_PRO",
];

/// Keys `update_env_with_user_config` drops from the process environment
/// when the persisted config does not contain them.
const POPPED_WHEN_ABSENT: &[&str] = &[
    "LLM_GENERATION_PROFILE",
    "LLM_MAX_OUTPUT_TOKENS",
    "LLM_REASONING_MODE",
    "LLM_REASONING_EFFORT",
    "LLM_REASONING_BUDGET_TOKENS",
    "DISABLE_THINKING",
    "EXTENDED_REASONING",
    "OPENROUTER_PROVIDER_ORDER",
    "OPENROUTER_ALLOW_FALLBACKS",
    "OPENROUTER_REQUIRE_PARAMETERS",
    "OPENROUTER_DATA_COLLECTION",
    "OPENROUTER_ZDR",
];

/// Settings `update_env_with_user_config` exports when they are not `None`
/// (rather than when truthy), as `str(value)`.
const EXPORTED_WHEN_SET: &[&str] = &[
    "OPENROUTER_ALLOW_FALLBACKS",
    "OPENROUTER_REQUIRE_PARAMETERS",
    "OPENROUTER_ZDR",
    "OLLAMA_URL",
    "DISABLE_IMAGE_GENERATION",
    "DISABLE_THINKING",
    "EXTENDED_REASONING",
    "LLM_MAX_OUTPUT_TOKENS",
    "LLM_REASONING_BUDGET_TOKENS",
    "WEB_GROUNDING",
    "CODEX_IS_PRO",
];

/// `bool`-typed `UserConfig` fields (pydantic coerces `"true"` to `True`).
const BOOL_KEYS: &[&str] = &[
    "OPENROUTER_ALLOW_FALLBACKS",
    "OPENROUTER_REQUIRE_PARAMETERS",
    "OPENROUTER_ZDR",
    "DISABLE_IMAGE_GENERATION",
    "DISABLE_THINKING",
    "EXTENDED_REASONING",
    "WEB_GROUNDING",
    "CODEX_IS_PRO",
];

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python's `repr` of a JSON value (`str(list)` in `_environment`).
fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => presenton_llm::generation::py_repr(s),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter().map(|(k, v)| format!("{}: {}", presenton_llm::generation::py_repr(k), py_repr(v))).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// `str(value)` of a validated `UserConfig` field as `set_*_env` exports it.
fn exported(key: &str, v: &Value) -> String {
    match v {
        Value::String(s) if BOOL_KEYS.contains(&key) => match crate::validate::parse_bool(s) {
            Some(true) => "True".into(),
            Some(false) => "False".into(),
            None => s.clone(),
        },
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        // `",".join(OPENROUTER_PROVIDER_ORDER)`.
        Value::Array(items) => items.iter().map(|i| i.as_str().map_or_else(|| py_repr(i), str::to_owned)).collect::<Vec<_>>().join(","),
        other => py_repr(other),
    }
}

/// One captured provider configuration.
#[derive(Debug, Clone, Default)]
pub struct LlmEnv {
    values: HashMap<String, String>,
}

impl LlmEnv {
    /// The request-time view: the process environment after
    /// `update_env_with_user_config()` applied the saved settings.
    #[must_use]
    pub fn saved(settings: &Settings) -> Self {
        Self::saved_over(std::env::vars().collect(), settings)
    }

    /// [`LlmEnv::saved`] over an explicit base environment.
    #[must_use]
    pub fn saved_over(mut values: HashMap<String, String>, settings: &Settings) -> Self {
        if !settings.get("LLM").is_some_and(truthy) {
            values.remove("LLM");
        }
        for key in POPPED_WHEN_ABSENT {
            if !settings.contains_key(*key) {
                values.remove(*key);
            }
        }
        for key in USER_CONFIG_KEYS {
            let Some(v) = settings.get(*key) else { continue };
            let export = if EXPORTED_WHEN_SET.contains(key) { !v.is_null() } else { truthy(v) };
            if export {
                values.insert((*key).to_owned(), exported(key, v));
            }
        }
        Self { values }
    }

    /// `configured_llm._environment(config)`: the process environment
    /// without any `UserConfig` key, plus the config's own values (`None`
    /// removes, booleans as `"true"`/`"false"`, everything else `str()`).
    #[must_use]
    pub fn explicit(config: &Settings) -> Self {
        Self::explicit_over(std::env::vars().collect(), config)
    }

    /// [`LlmEnv::explicit`] over an explicit base environment.
    #[must_use]
    pub fn explicit_over(mut values: HashMap<String, String>, config: &Settings) -> Self {
        for key in USER_CONFIG_KEYS {
            values.remove(*key);
        }
        for (key, value) in config {
            if key.starts_with('_') {
                continue;
            }
            match value {
                Value::Null => {
                    values.remove(key);
                }
                Value::Bool(b) => {
                    values.insert(key.clone(), if *b { "true" } else { "false" }.into());
                }
                Value::String(s) => {
                    values.insert(key.clone(), s.clone());
                }
                other => {
                    values.insert(key.clone(), py_repr(other));
                }
            }
        }
        Self { values }
    }

    /// A view over exactly these values (tests, other captured snapshots).
    #[must_use]
    pub fn from_values(values: HashMap<String, String>) -> Self {
        Self { values }
    }

    /// `_getenv(name)`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// `_getenv(name) or ""`, stripped (`(get_x_env() or "").strip()`).
    #[must_use]
    pub fn stripped(&self, key: &str) -> &str {
        presenton_llm::error::py_strip(self.get(key).unwrap_or(""))
    }

    /// `_getenv(name)` when non-empty (`get_x_env() or None`).
    #[must_use]
    pub fn non_empty(&self, key: &str) -> Option<&str> {
        self.get(key).filter(|v| !v.is_empty())
    }

    /// Set a value (the codex resolver layers credentials this way).
    pub fn set(&mut self, key: &str, value: impl Into<String>) {
        self.values.insert(key.to_owned(), value.into());
    }

    /// Remove a value.
    pub fn remove(&mut self, key: &str) {
        self.values.remove(key);
    }
}

/// `utils/parsers.py::parse_bool_or_none`.
#[must_use]
pub fn parse_bool_or_none(value: Option<&str>) -> Option<bool> {
    value.map(|v| v.to_lowercase() == "true")
}

/// `utils/get_env.py::_is_truthy`.
#[must_use]
pub fn is_truthy(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn settings(v: &Value) -> Settings {
        v.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn saved_settings_override_env_with_upstream_precedence() {
        let base: HashMap<String, String> = [
            ("LLM", "openai"),
            ("OPENAI_API_KEY", "env-key"),
            ("OPENAI_MODEL", "env-model"),
            ("LLM_REASONING_MODE", "enabled"),
            ("DISABLE_THINKING", "true"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let env = LlmEnv::saved_over(
            base.clone(),
            &settings(&json!({"OPENAI_API_KEY": "saved", "OPENAI_MODEL": "", "DISABLE_THINKING": false,
                             "OPENROUTER_PROVIDER_ORDER": ["a", "b"]})),
        );
        assert_eq!(env.get("LLM"), None, "LLM is config-only");
        assert_eq!(env.get("OPENAI_API_KEY"), Some("saved"));
        assert_eq!(env.get("OPENAI_MODEL"), Some("env-model"), "falsy saved values fall back to env");
        assert_eq!(env.get("LLM_REASONING_MODE"), None, "advanced keys absent from config are dropped");
        assert_eq!(env.get("DISABLE_THINKING"), Some("False"));
        assert_eq!(env.get("OPENROUTER_PROVIDER_ORDER"), Some("a,b"));

        let explicit = LlmEnv::explicit_over(base, &settings(&json!({"LLM": "anthropic", "DISABLE_THINKING": true, "X": null})));
        assert_eq!(explicit.get("LLM"), Some("anthropic"));
        assert_eq!(explicit.get("OPENAI_API_KEY"), None);
        assert_eq!(explicit.get("DISABLE_THINKING"), Some("true"));
    }
}
