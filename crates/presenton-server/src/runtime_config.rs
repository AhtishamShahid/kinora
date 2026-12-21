//! The provider configuration as the UI sees it: port of the Next.js
//! `normalizeLLMConfig`, `getLLMConfigValidationError` (`utils/storeHelpers.ts`)
//! and `readRuntimeProviderConfig` (`lib/runtime-provider-config.ts`).

use std::path::Path;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::user_config;

pub const REDACTED_SECRET_PLACEHOLDER: &str = "__configured__";
const DEFAULT_OPENAI_IMAGE_PROVIDER: &str = "gpt-image-2.5-flare";

/// A JavaScript `TypeError` in the original (e.g. `.trim()` on a number):
/// the callers turn it into their error response.
#[derive(Debug)]
pub struct ScriptError;

/// JavaScript truthiness.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `isProvided`: not `""`, `null` or missing.
fn provided(v: Option<&Value>) -> bool {
    !matches!(v, None | Some(Value::Null)) && v != Some(&Value::String(String::new()))
}

fn parse_optional_bool(v: Option<&Value>) -> Option<bool> {
    match v? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// `Number(value)` for a trimmed, non-empty string, when it is an integer.
fn js_integer(s: &str) -> Option<i64> {
    let t = s.trim();
    let radix = |p: &str, r| t.strip_prefix(p).or_else(|| t.strip_prefix(&p.to_uppercase())).and_then(|d| i64::from_str_radix(d, r).ok());
    if let Some(n) = radix("0x", 16).or_else(|| radix("0o", 8)).or_else(|| radix("0b", 2)) {
        return Some(n);
    }
    if !t.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E')) {
        return None;
    }
    let f: f64 = t.parse().ok()?;
    #[allow(clippy::cast_possible_truncation)]
    (f.is_finite() && f.fract() == 0.0 && f.abs() < 9.007_199_254_740_992e15).then_some(f as i64)
}

fn is_codex(llm: Option<&Value>) -> bool {
    matches!(llm.and_then(Value::as_str), Some("codex" | "chatgpt"))
}

fn str_of<'a>(c: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    c.get(k).and_then(Value::as_str)
}

/// `normalizeLLMConfig`.
#[must_use]
pub fn normalize(mut c: Map<String, Value>) -> Map<String, Value> {
    if str_of(&c, "IMAGE_PROVIDER") == Some("dall-e-3") {
        c.insert("IMAGE_PROVIDER".into(), json!("gpt-image-2"));
        if !truthy(c.get("GPT_IMAGE_2_QUALITY")) {
            let q = if str_of(&c, "DALL_E_3_QUALITY") == Some("hd") { "high" } else { "medium" };
            c.insert("GPT_IMAGE_2_QUALITY".into(), json!(q));
        }
    }
    c.remove("DALL_E_3_QUALITY");
    if matches!(str_of(&c, "IMAGE_PROVIDER"), Some("gpt-image-1.5" | "gpt-image-1.5-2025-12-16")) {
        c.insert("IMAGE_PROVIDER".into(), json!(DEFAULT_OPENAI_IMAGE_PROVIDER));
        if !truthy(c.get("GPT_IMAGE_2_5_QUALITY")) {
            let q = if truthy(c.get("GPT_IMAGE_1_5_QUALITY")) { c["GPT_IMAGE_1_5_QUALITY"].clone() } else { json!("medium") };
            c.insert("GPT_IMAGE_2_5_QUALITY".into(), q);
        }
    }
    c.remove("GPT_IMAGE_1_5_QUALITY");
    for key in ["DISABLE_IMAGE_GENERATION", "WEB_GROUNDING", "OPENROUTER_ALLOW_FALLBACKS", "OPENROUTER_REQUIRE_PARAMETERS", "OPENROUTER_ZDR"] {
        if let Some(b) = parse_optional_bool(c.get(key)) {
            c.insert(key.into(), json!(b));
        }
    }
    if let Some(Value::String(s)) = c.get("LLM_MAX_OUTPUT_TOKENS")
        && !s.trim().is_empty()
        && let Some(n) = js_integer(s)
    {
        c.insert("LLM_MAX_OUTPUT_TOKENS".into(), json!(n));
    }
    let manual_limit = provided(c.get("LLM_MAX_OUTPUT_TOKENS"));
    if str_of(&c, "LLM_GENERATION_PROFILE") != Some("model_max") || manual_limit {
        c.insert("LLM_GENERATION_PROFILE".into(), json!(""));
    }
    c.insert("LLM_REASONING_BUDGET_TOKENS".into(), json!(""));
    if str_of(&c, "LLM_REASONING_EFFORT") == Some("none") && !is_codex(c.get("LLM")) {
        c.insert("LLM_REASONING_EFFORT".into(), json!(""));
    }
    if let Some(Value::String(order)) = c.get("OPENROUTER_PROVIDER_ORDER") {
        let list: Vec<Value> = order.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|s| json!(s)).collect();
        c.insert("OPENROUTER_PROVIDER_ORDER".into(), Value::Array(list));
    }
    c
}

/// `value?.trim()` provided: `Err` where JavaScript would throw.
fn provided_trimmed(c: &Map<String, Value>, k: &str) -> Result<bool, ScriptError> {
    match c.get(k) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(s)) => Ok(!s.trim().is_empty()),
        Some(_) => Err(ScriptError),
    }
}

/// `getLLMConfigValidationError`: a user-facing message, or `None` when valid.
#[allow(clippy::too_many_lines)] // one arm per provider, as in the original
pub fn validation_error(input: &Map<String, Value>) -> Result<Option<&'static str>, ScriptError> {
    let c = normalize(input.clone());
    let has = |k: &str| provided(c.get(k));
    let need = |pairs: &[(&str, &'static str)]| pairs.iter().find(|(k, _)| !has(k)).map(|(_, m)| *m);

    if !truthy(c.get("LLM")) {
        return Ok(Some("Select a text provider."));
    }
    let llm = match c.get("LLM") {
        Some(Value::String(s)) => s.as_str(),
        _ => "",
    };
    if llm == "presenton" {
        return Ok(None);
    }
    let max_tokens = c.get("LLM_MAX_OUTPUT_TOKENS");
    if provided(max_tokens) && !max_tokens.and_then(Value::as_f64).is_some_and(|f| f.fract() == 0.0 && f > 0.0) {
        return Ok(Some("Max output tokens must be a whole number greater than zero."));
    }
    let images = !truthy(c.get("DISABLE_IMAGE_GENERATION"));
    if images && !truthy(c.get("IMAGE_PROVIDER")) {
        return Ok(Some("Select an image provider, or turn off image generation."));
    }

    let text_error = match llm {
        "openai" => need(&[
            ("OPENAI_API_KEY", "OpenAI API key is required."),
            ("OPENAI_MODEL", "Enter or select an OpenAI chat model ID on the Text Provider tab."),
        ]),
        "deepseek" => need(&[("DEEPSEEK_API_KEY", "DeepSeek API key is required."), ("DEEPSEEK_MODEL", "Enter or select a DeepSeek model ID.")]),
        "google" => need(&[("GOOGLE_API_KEY", "Google API key is required."), ("GOOGLE_MODEL", "Enter or select a Google model ID.")]),
        "vertex" => {
            let (key, project, location) = (has("VERTEX_API_KEY"), has("VERTEX_PROJECT"), has("VERTEX_LOCATION"));
            if !key && !project {
                Some("Vertex AI requires either a Vertex API key or a GCP project.")
            } else if key && (project || location) {
                Some("Use either Vertex API key mode or project/location mode, not both.")
            } else {
                need(&[("VERTEX_MODEL", "Vertex model is required.")])
            }
        }
        "azure" => need(&[
            ("AZURE_OPENAI_API_KEY", "Azure OpenAI API key is required."),
            ("AZURE_OPENAI_ENDPOINT", "Azure endpoint is required."),
            ("AZURE_OPENAI_API_VERSION", "Azure OpenAI API version is required."),
            ("AZURE_OPENAI_MODEL", "Azure model name is required."),
        ]),
        "bedrock" => need(&[("BEDROCK_MODEL", "Bedrock model is required.")]).or_else(|| {
            let aws = has("BEDROCK_AWS_ACCESS_KEY_ID") && has("BEDROCK_AWS_SECRET_ACCESS_KEY");
            (!has("BEDROCK_API_KEY") && !aws)
                .then_some("Provide Bedrock API key, or AWS access key ID + secret key.")
        }),
        "openrouter" => need(&[("OPENROUTER_API_KEY", "OpenRouter API key is required."), ("OPENROUTER_MODEL", "Select or enter an OpenRouter model id.")]),
        "cerebras" => need(&[("CEREBRAS_API_KEY", "Cerebras API key is required."), ("CEREBRAS_MODEL", "Select or enter a Cerebras model id.")]),
        "fireworks" => need(&[("FIREWORKS_API_KEY", "Fireworks API key is required."), ("FIREWORKS_MODEL", "Select or enter a Fireworks model id.")]),
        "together" => need(&[("TOGETHER_API_KEY", "Together API key is required."), ("TOGETHER_MODEL", "Select or enter a Together model id.")]),
        "anthropic" => need(&[("ANTHROPIC_API_KEY", "Anthropic API key is required."), ("ANTHROPIC_MODEL", "Enter or select an Anthropic model ID.")]),
        "ollama" => {
            if provided_trimmed(&c, "OLLAMA_URL")? {
                need(&[("OLLAMA_MODEL", "Select an Ollama model. If none appear, confirm Ollama is running and reachable.")])
            } else {
                Some("Ollama URL is required. Enter your Ollama server URL, or click \"Check models\" to fill the reachable default.")
            }
        }
        "custom" => need(&[
            ("CUSTOM_LLM_URL", "Enter your custom LLM endpoint URL (OpenAI-compatible)."),
            ("CUSTOM_MODEL", "Enter a model ID or alias for your custom endpoint."),
        ]),
        "litellm" => need(&[("LITELLM_BASE_URL", "LiteLLM base URL is required."), ("LITELLM_MODEL", "Enter or select a LiteLLM model ID or alias.")]),
        "lmstudio" => need(&[("LMSTUDIO_MODEL", "Enter or select an LM Studio model ID.")]),
        "codex" | "chatgpt" => need(&[("CODEX_MODEL", "Select a Codex model.")]),
        _ => Some("Unsupported or unknown text provider."),
    };
    if text_error.is_some() {
        return Ok(text_error);
    }

    if images {
        let error = match str_of(&c, "IMAGE_PROVIDER") {
            Some("pexels") => need(&[("PEXELS_API_KEY", "Pexels API key is required.")]),
            Some("pixabay") => need(&[("PIXABAY_API_KEY", "Pixabay API key is required.")]),
            Some("gpt-image-2") => need(&[("OPENAI_API_KEY", "OpenAI API key is required for GPT Image 2.")]),
            Some("gpt-image-2.5-flare" | "gpt-image-2.5-sunburst") => need(&[("OPENAI_API_KEY", "OpenAI API key is required for GPT Image 2.5.")]),
            Some("gemini_flash") => need(&[("GOOGLE_API_KEY", "Google API key is required for Gemini Flash image generation.")]),
            Some("nanobanana_pro") => need(&[("GOOGLE_API_KEY", "Google API key is required for NanoBanana Pro.")]),
            Some("comfyui") => need(&[("COMFYUI_URL", "ComfyUI server URL is required.")]),
            Some("open_webui") => need(&[("OPEN_WEBUI_IMAGE_URL", "Open WebUI URL is required.")]),
            Some("openai_compatible") => {
                let ok = provided_trimmed(&c, "OPENAI_COMPAT_IMAGE_BASE_URL")?
                    && provided_trimmed(&c, "OPENAI_COMPAT_IMAGE_API_KEY")?
                    && provided_trimmed(&c, "OPENAI_COMPAT_IMAGE_MODEL")?;
                (!ok).then_some("OpenAI-compatible image API requires base URL, API key, and model.")
            }
            _ => Some("Select a valid image provider."),
        };
        if error.is_some() {
            return Ok(error);
        }
    }

    if truthy(c.get("WEB_GROUNDING")) {
        if !has("WEB_SEARCH_PROVIDER") {
            return Ok(Some("Select a web search provider, or turn off web search."));
        }
        return Ok(match str_of(&c, "WEB_SEARCH_PROVIDER") {
            Some("searxng") => need(&[("SEARXNG_BASE_URL", "SearXNG base URL is required.")]),
            Some("tavily") => need(&[("TAVILY_API_KEY", "Tavily API key is required.")]),
            Some("exa") => need(&[("EXA_API_KEY", "Exa API key is required.")]),
            Some("brave") => need(&[("BRAVE_SEARCH_API_KEY", "Brave Search API key is required.")]),
            Some("firecrawl") => need(&[("FIRECRAWL_API_KEY", "Firecrawl API key is required.")]),
            Some("tinyfish") => need(&[("TINYFISH_API_KEY", "TinyFish API key is required.")]),
            Some("keenable" | "webrouter" | "auto") => None,
            _ => Some("Select a valid web search provider."),
        });
    }
    Ok(None)
}

fn secret_field(key: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:API_KEY|ACCESS_KEY_ID|SECRET_ACCESS_KEY|SESSION_TOKEN|ACCESS_TOKEN|REFRESH_TOKEN|PASSWORD)$").expect("valid regex")
    })
    .is_match(key)
}

/// `readRuntimeProviderConfig`: `{configured, config}` with shared secrets
/// redacted and `AUTH_*` keys removed. `path` is `USER_CONFIG_PATH`.
pub fn read(path: Option<&Path>) -> Result<Value, ScriptError> {
    let Some(path) = path else {
        return Ok(json!({ "configured": false, "config": {} }));
    };
    let full = normalize(user_config::read(path));
    let configured = validation_error(&full)?.is_none();
    let config: Map<String, Value> = full
        .into_iter()
        .filter(|(k, _)| !k.to_uppercase().starts_with("AUTH_"))
        .map(|(k, v)| {
            let v = if secret_field(&k) && truthy(Some(&v)) { json!(REDACTED_SECRET_PLACEHOLDER) } else { v };
            (k, v)
        })
        .collect();
    Ok(json!({ "configured": configured, "config": config }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::needless_pass_by_value)]
mod tests {
    use super::*;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn normalizes_legacy_values() {
        let c = normalize(obj(json!({
            "IMAGE_PROVIDER": "dall-e-3", "DALL_E_3_QUALITY": "hd", "WEB_GROUNDING": "off",
            "LLM_MAX_OUTPUT_TOKENS": " 0x10 ", "LLM_GENERATION_PROFILE": "model_max",
            "OPENROUTER_PROVIDER_ORDER": "a, ,b", "LLM_REASONING_EFFORT": "none", "LLM": "openai",
        })));
        assert_eq!(c["IMAGE_PROVIDER"], "gpt-image-2");
        assert_eq!(c["GPT_IMAGE_2_QUALITY"], "high");
        assert!(!c.contains_key("DALL_E_3_QUALITY"));
        assert_eq!(c["WEB_GROUNDING"], false);
        assert_eq!(c["LLM_MAX_OUTPUT_TOKENS"], 16);
        assert_eq!(c["LLM_GENERATION_PROFILE"], "");
        assert_eq!(c["OPENROUTER_PROVIDER_ORDER"], json!(["a", "b"]));
        assert_eq!(c["LLM_REASONING_EFFORT"], "");
    }

    #[test]
    fn validates() {
        let ok = obj(json!({
            "LLM": "custom", "CUSTOM_LLM_URL": "u", "CUSTOM_MODEL": "m", "DISABLE_IMAGE_GENERATION": "true",
        }));
        assert_eq!(validation_error(&ok).unwrap(), None);
        let bad = obj(json!({ "LLM": "custom", "CUSTOM_LLM_URL": "u", "CUSTOM_MODEL": "m" }));
        assert_eq!(validation_error(&bad).unwrap(), Some("Select an image provider, or turn off image generation."));
        let thrown = obj(json!({ "LLM": "ollama", "OLLAMA_URL": 5, "DISABLE_IMAGE_GENERATION": true }));
        assert!(validation_error(&thrown).is_err());
        assert_eq!(js_integer("1e3"), Some(1000));
        assert_eq!(js_integer("Infinity"), None);
        assert_eq!(js_integer("1.5"), None);
    }
}
