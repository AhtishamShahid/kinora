//! `utils/model_availability.py`: check that the selected LLM and image
//! provider are configured before a generation starts.

use crate::image_generation::Provider as ImageProvider;
use crate::llm::env::LlmEnv;
use crate::llm::ollama::list_available_ollama_models;
use crate::llm::provider::{LlmProvider, get_llm_provider};

fn missing(env: &LlmEnv, key: &str) -> bool {
    env.non_empty(key).is_none()
}

fn blank(env: &LlmEnv, key: &str) -> bool {
    env.stripped(key).is_empty()
}

fn need(cond: bool, message: &str) -> Result<(), String> {
    if cond { Err(message.to_owned()) } else { Ok(()) }
}

/// `_check_image_provider_configuration`.
fn check_image_provider_configuration(env: &LlmEnv) -> Result<(), String> {
    let raw = env.get("IMAGE_PROVIDER").unwrap_or("");
    let Some(provider) = ImageProvider::selected(raw)? else {
        return Err("IMAGE_PROVIDER must be provided".into());
    };
    match provider {
        ImageProvider::Pexels => need(missing(env, "PEXELS_API_KEY"), "PEXELS_API_KEY must be provided"),
        ImageProvider::Pixabay => need(missing(env, "PIXABAY_API_KEY"), "PIXABAY_API_KEY must be provided"),
        ImageProvider::GeminiFlash | ImageProvider::NanobananaPro => {
            need(missing(env, "GOOGLE_API_KEY"), "GOOGLE_API_KEY must be provided")
        }
        ImageProvider::GptImage2 | ImageProvider::GptImage25Flare | ImageProvider::GptImage25Sunburst => {
            need(missing(env, "OPENAI_API_KEY"), "OPENAI_API_KEY must be provided")
        }
        ImageProvider::ComfyUi => {
            need(missing(env, "COMFYUI_URL"), "COMFYUI_URL must be provided")?;
            need(missing(env, "COMFYUI_WORKFLOW"), "COMFYUI_WORKFLOW must be provided")
        }
        ImageProvider::OpenWebUi | ImageProvider::OpenAiCompatible => Ok(()),
    }
}

/// `check_llm_and_image_provider_api_or_model_availability`. The error is
/// the message of the plain `Exception` upstream raises.
pub async fn check_llm_and_image_provider_api_or_model_availability(env: &LlmEnv) -> Result<(), String> {
    let skip_image_validation = env.get("DISABLE_IMAGE_GENERATION").is_some_and(|v| v.to_lowercase() == "true");
    let provider = get_llm_provider(env).map_err(|e| e.to_string())?;
    match provider {
        LlmProvider::OpenAi => {
            need(missing(env, "OPENAI_API_KEY"), "OPENAI_API_KEY must be provided")?;
            need(blank(env, "OPENAI_MODEL"), "OPENAI_MODEL must be provided")?;
        }
        LlmProvider::Google => {
            need(missing(env, "GOOGLE_API_KEY"), "GOOGLE_API_KEY must be provided")?;
            need(blank(env, "GOOGLE_MODEL"), "GOOGLE_MODEL must be provided")?;
        }
        LlmProvider::DeepSeek => {
            need(blank(env, "DEEPSEEK_API_KEY"), "DEEPSEEK_API_KEY must be provided")?;
            need(blank(env, "DEEPSEEK_MODEL"), "DEEPSEEK_MODEL must be provided")?;
        }
        LlmProvider::Vertex => {
            let (key, project, location) = (!missing(env, "VERTEX_API_KEY"), !missing(env, "VERTEX_PROJECT"), !missing(env, "VERTEX_LOCATION"));
            need(!key && !project, "Configure VERTEX_API_KEY or VERTEX_PROJECT for Vertex AI")?;
            need(
                key && (project || location),
                "Vertex config is ambiguous. Use either VERTEX_API_KEY or VERTEX_PROJECT/VERTEX_LOCATION, not both.",
            )?;
        }
        LlmProvider::Azure => {
            need(missing(env, "AZURE_OPENAI_API_KEY"), "AZURE_OPENAI_API_KEY must be provided")?;
            need(missing(env, "AZURE_OPENAI_API_VERSION"), "AZURE_OPENAI_API_VERSION must be provided")?;
            need(
                missing(env, "AZURE_OPENAI_ENDPOINT") && missing(env, "AZURE_OPENAI_BASE_URL"),
                "AZURE_OPENAI_ENDPOINT or AZURE_OPENAI_BASE_URL must be provided",
            )?;
        }
        LlmProvider::Bedrock => {
            need(blank(env, "BEDROCK_MODEL"), "BEDROCK_MODEL must be provided")?;
            let has_key = !blank(env, "BEDROCK_API_KEY");
            let has_pair = !blank(env, "BEDROCK_AWS_ACCESS_KEY_ID") && !blank(env, "BEDROCK_AWS_SECRET_ACCESS_KEY");
            need(!has_key && !has_pair, "Set BEDROCK_API_KEY, or set BEDROCK_AWS_ACCESS_KEY_ID and BEDROCK_AWS_SECRET_ACCESS_KEY")?;
        }
        LlmProvider::OpenRouter => {
            need(missing(env, "OPENROUTER_API_KEY"), "OPENROUTER_API_KEY must be provided")?;
            need(blank(env, "OPENROUTER_MODEL"), "OPENROUTER_MODEL must be provided")?;
        }
        LlmProvider::Fireworks => {
            need(blank(env, "FIREWORKS_API_KEY"), "FIREWORKS_API_KEY must be provided")?;
            need(blank(env, "FIREWORKS_MODEL"), "FIREWORKS_MODEL must be provided")?;
        }
        LlmProvider::Together => {
            need(blank(env, "TOGETHER_API_KEY"), "TOGETHER_API_KEY must be provided")?;
            need(blank(env, "TOGETHER_MODEL"), "TOGETHER_MODEL must be provided")?;
        }
        LlmProvider::Cerebras => need(missing(env, "CEREBRAS_API_KEY"), "CEREBRAS_API_KEY must be provided")?,
        LlmProvider::LiteLlm => {
            need(blank(env, "LITELLM_BASE_URL"), "LITELLM_BASE_URL must be provided")?;
            need(blank(env, "LITELLM_MODEL"), "LITELLM_MODEL must be provided")?;
        }
        LlmProvider::LmStudio => need(blank(env, "LMSTUDIO_MODEL"), "LMSTUDIO_MODEL must be provided")?,
        LlmProvider::Anthropic => {
            need(missing(env, "ANTHROPIC_API_KEY"), "ANTHROPIC_API_KEY must be provided")?;
            need(blank(env, "ANTHROPIC_MODEL"), "ANTHROPIC_MODEL must be provided")?;
        }
        LlmProvider::Ollama => {
            let Some(model) = env.non_empty("OLLAMA_MODEL") else { return Err("OLLAMA_MODEL must be provided".into()) };
            let available = list_available_ollama_models(env, None).await.map_err(|e| e.to_string())?;
            if !available.iter().any(|m| m.name == model) {
                return Err(format!("Model {model} is not available in Ollama. Pull it in Ollama, then check models in Presenton."));
            }
        }
        LlmProvider::Custom => {
            need(missing(env, "CUSTOM_MODEL"), "CUSTOM_MODEL must be provided")?;
            need(missing(env, "CUSTOM_LLM_URL"), "CUSTOM_LLM_URL must be provided")?;
        }
        LlmProvider::Codex => {}
    }
    if !skip_image_validation {
        check_image_provider_configuration(env)?;
    }
    Ok(())
}
