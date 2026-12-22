//! `utils/llm_provider.py` and `constants/llm.py`: the selected provider and
//! its model.

use crate::error::ApiError;
use crate::llm::env::LlmEnv;

pub const OPENAI_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_OPENAI_MODEL: &str = "gpt-4.1";
pub const DEFAULT_DEEPSEEK_MODEL: &str = "deepseek-chat";
pub const DEFAULT_GOOGLE_MODEL: &str = "models/gemini-2.5-flash";
pub const DEFAULT_VERTEX_MODEL: &str = "gemini-3.8-flash";
pub const DEFAULT_AZURE_MODEL: &str = "gpt-4.1";
pub const DEFAULT_BEDROCK_MODEL: &str = "us.anthropic.claude-haiku-4-5-20251001-v1:0";
pub const DEFAULT_OPENROUTER_MODEL: &str = "openai/gpt-4o";
pub const DEFAULT_FIREWORKS_MODEL: &str = "accounts/fireworks/models/llama-v3p1-8b-instruct";
pub const DEFAULT_TOGETHER_MODEL: &str = "openai/gpt-oss-20b";
pub const DEFAULT_CEREBRAS_MODEL: &str = "gpt-oss-120b";
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-sonnet-5-5";
pub const DEFAULT_LITELLM_MODEL: &str = "gpt-4.1";
pub const DEFAULT_LMSTUDIO_MODEL: &str = "openai/gpt-oss-20b";

const INVALID_PROVIDER: &str = "Invalid LLM provider. Please select one of: openai, deepseek, google, vertex, azure, bedrock, openrouter, fireworks, together, cerebras, anthropic, litellm, lmstudio, ollama, custom, codex";

/// `enums/llm_provider.py::LLMProvider`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmProvider {
    Ollama,
    DeepSeek,
    OpenAi,
    Google,
    Vertex,
    Azure,
    Bedrock,
    OpenRouter,
    Fireworks,
    Together,
    Cerebras,
    Anthropic,
    LiteLlm,
    LmStudio,
    Custom,
    Codex,
}

impl LlmProvider {
    /// `LLMProvider(value)`.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "ollama" => Self::Ollama,
            "deepseek" => Self::DeepSeek,
            "openai" => Self::OpenAi,
            "google" => Self::Google,
            "vertex" => Self::Vertex,
            "azure" => Self::Azure,
            "bedrock" => Self::Bedrock,
            "openrouter" => Self::OpenRouter,
            "fireworks" => Self::Fireworks,
            "together" => Self::Together,
            "cerebras" => Self::Cerebras,
            "anthropic" => Self::Anthropic,
            "litellm" => Self::LiteLlm,
            "lmstudio" => Self::LmStudio,
            "custom" => Self::Custom,
            "codex" => Self::Codex,
            _ => return None,
        })
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::DeepSeek => "deepseek",
            Self::OpenAi => "openai",
            Self::Google => "google",
            Self::Vertex => "vertex",
            Self::Azure => "azure",
            Self::Bedrock => "bedrock",
            Self::OpenRouter => "openrouter",
            Self::Fireworks => "fireworks",
            Self::Together => "together",
            Self::Cerebras => "cerebras",
            Self::Anthropic => "anthropic",
            Self::LiteLlm => "litellm",
            Self::LmStudio => "lmstudio",
            Self::Custom => "custom",
            Self::Codex => "codex",
        }
    }
}

/// `get_llm_provider()` (`"chatgpt"` is an alias of Codex).
pub fn get_llm_provider(env: &LlmEnv) -> Result<LlmProvider, ApiError> {
    match env.get("LLM") {
        Some("chatgpt") => Ok(LlmProvider::Codex),
        Some(v) => LlmProvider::parse(v).ok_or_else(invalid_provider),
        None => Err(invalid_provider()),
    }
}

fn invalid_provider() -> ApiError {
    ApiError::http(500, INVALID_PROVIDER)
}

fn or_default(env: &LlmEnv, key: &str, default: &str) -> String {
    env.non_empty(key).unwrap_or(default).to_owned()
}

/// `get_model()`. Ollama and custom have no default (`None`).
pub fn get_model(env: &LlmEnv) -> Result<Option<String>, ApiError> {
    Ok(Some(match get_llm_provider(env)? {
        LlmProvider::OpenAi => or_default(env, "OPENAI_MODEL", DEFAULT_OPENAI_MODEL),
        LlmProvider::DeepSeek => or_default(env, "DEEPSEEK_MODEL", DEFAULT_DEEPSEEK_MODEL),
        LlmProvider::Google => or_default(env, "GOOGLE_MODEL", DEFAULT_GOOGLE_MODEL),
        LlmProvider::Vertex => or_default(env, "VERTEX_MODEL", DEFAULT_VERTEX_MODEL),
        LlmProvider::Azure => env
            .non_empty("AZURE_OPENAI_MODEL")
            .or_else(|| env.non_empty("AZURE_OPENAI_DEPLOYMENT"))
            .unwrap_or(DEFAULT_AZURE_MODEL)
            .to_owned(),
        LlmProvider::Bedrock => or_default(env, "BEDROCK_MODEL", DEFAULT_BEDROCK_MODEL),
        LlmProvider::OpenRouter => or_default(env, "OPENROUTER_MODEL", DEFAULT_OPENROUTER_MODEL),
        LlmProvider::Fireworks => or_default(env, "FIREWORKS_MODEL", DEFAULT_FIREWORKS_MODEL),
        LlmProvider::Together => or_default(env, "TOGETHER_MODEL", DEFAULT_TOGETHER_MODEL),
        LlmProvider::Cerebras => or_default(env, "CEREBRAS_MODEL", DEFAULT_CEREBRAS_MODEL),
        LlmProvider::Anthropic => or_default(env, "ANTHROPIC_MODEL", DEFAULT_ANTHROPIC_MODEL),
        LlmProvider::Ollama => return Ok(env.get("OLLAMA_MODEL").map(str::to_owned)),
        LlmProvider::Custom => return Ok(env.get("CUSTOM_MODEL").map(str::to_owned)),
        LlmProvider::LiteLlm => or_default(env, "LITELLM_MODEL", DEFAULT_LITELLM_MODEL),
        LlmProvider::LmStudio => or_default(env, "LMSTUDIO_MODEL", DEFAULT_LMSTUDIO_MODEL),
        LlmProvider::Codex => match env.get("CODEX_MODEL") {
            Some(m) if !m.trim().is_empty() => m.to_owned(),
            _ => return Err(ApiError::http(400, "Select a ChatGPT model in Settings.")),
        },
    }))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env(pairs: &[(&str, &str)]) -> LlmEnv {
        LlmEnv::from_values(pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect::<HashMap<_, _>>())
    }

    #[test]
    fn provider_and_model_defaults() {
        assert_eq!(get_llm_provider(&env(&[("LLM", "chatgpt")])).ok(), Some(LlmProvider::Codex));
        assert!(get_llm_provider(&env(&[("LLM", "nope")])).is_err());
        assert_eq!(get_model(&env(&[("LLM", "openai")])).ok().flatten().as_deref(), Some("gpt-4.1"));
        assert_eq!(get_model(&env(&[("LLM", "ollama")])).ok().flatten(), None);
        assert_eq!(
            get_model(&env(&[("LLM", "azure"), ("AZURE_OPENAI_DEPLOYMENT", "dep")])).ok().flatten().as_deref(),
            Some("dep")
        );
    }
}
