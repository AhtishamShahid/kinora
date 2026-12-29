//! Container start-up chores upstream's `start.js` did before starting the
//! servers: the app-data directory layout, and `userConfig.json` seeded from
//! the environment (`scripts/user-config-env.cjs`), so `docker run -e LLM=...
//! -e OPENAI_API_KEY=...` keeps working.
//!
//! Seeding is opt-in (`KINORA_USER_CONFIG_FROM_ENV=true`, set by the Docker
//! image): desktop and test runs never had it.

use std::path::Path;

use anyhow::Result;
use kinora_scene::html::js;
use serde_json::{Map, Value};

use crate::user_config;

const VALID_LLM_PROVIDERS: &[&str] = &[
    "ollama", "openai", "deepseek", "google", "vertex", "azure", "bedrock", "openrouter", "fireworks", "together",
    "cerebras", "anthropic", "litellm", "lmstudio", "custom", "codex",
];

/// `USER_CONFIG_ENV_KEYS`, in upstream's order.
pub const USER_CONFIG_ENV_KEYS: &[&str] = &[
    "LLM", "OPENAI_API_KEY", "OPENAI_MODEL", "DEEPSEEK_API_KEY", "DEEPSEEK_MODEL", "DEEPSEEK_BASE_URL",
    "GOOGLE_API_KEY", "GOOGLE_MODEL", "VERTEX_API_KEY", "VERTEX_MODEL", "VERTEX_PROJECT", "VERTEX_LOCATION",
    "VERTEX_BASE_URL", "AZURE_OPENAI_API_KEY", "AZURE_OPENAI_MODEL", "AZURE_OPENAI_ENDPOINT", "AZURE_OPENAI_BASE_URL",
    "AZURE_OPENAI_API_VERSION", "AZURE_OPENAI_DEPLOYMENT", "BEDROCK_REGION", "BEDROCK_API_KEY",
    "BEDROCK_AWS_ACCESS_KEY_ID", "BEDROCK_AWS_SECRET_ACCESS_KEY", "BEDROCK_AWS_SESSION_TOKEN", "BEDROCK_PROFILE_NAME",
    "BEDROCK_MODEL", "OPENROUTER_API_KEY", "OPENROUTER_MODEL", "OPENROUTER_BASE_URL", "OPENROUTER_PROVIDER_ORDER",
    "OPENROUTER_ALLOW_FALLBACKS", "OPENROUTER_REQUIRE_PARAMETERS", "OPENROUTER_DATA_COLLECTION", "OPENROUTER_ZDR",
    "FIREWORKS_API_KEY", "FIREWORKS_MODEL", "FIREWORKS_BASE_URL", "TOGETHER_API_KEY", "TOGETHER_MODEL",
    "TOGETHER_BASE_URL", "CEREBRAS_API_KEY", "CEREBRAS_MODEL", "CEREBRAS_BASE_URL", "OLLAMA_URL", "OLLAMA_MODEL",
    "ANTHROPIC_API_KEY", "ANTHROPIC_MODEL", "CUSTOM_LLM_URL", "CUSTOM_LLM_API_KEY", "CUSTOM_MODEL",
    "LITELLM_BASE_URL", "LITELLM_API_KEY", "LITELLM_MODEL", "LMSTUDIO_BASE_URL", "LMSTUDIO_API_KEY", "LMSTUDIO_MODEL",
    "PEXELS_API_KEY", "PIXABAY_API_KEY", "IMAGE_PROVIDER", "DISABLE_IMAGE_GENERATION", "DISABLE_THINKING",
    "EXTENDED_REASONING", "LLM_GENERATION_PROFILE", "LLM_MAX_OUTPUT_TOKENS", "LLM_REASONING_MODE",
    "LLM_REASONING_EFFORT", "LLM_REASONING_BUDGET_TOKENS", "WEB_GROUNDING", "WEB_SEARCH_PROVIDER",
    "WEB_SEARCH_MAX_RESULTS", "SEARXNG_BASE_URL", "TAVILY_API_KEY", "EXA_API_KEY", "BRAVE_SEARCH_API_KEY",
    "KEENABLE_API_KEY", "SERPER_API_KEY", "FIRECRAWL_API_KEY", "TINYFISH_API_KEY", "USE_CUSTOM_URL", "COMFYUI_URL",
    "COMFYUI_WORKFLOW", "OPEN_WEBUI_IMAGE_URL", "OPEN_WEBUI_IMAGE_API_KEY", "OPENAI_COMPAT_IMAGE_BASE_URL",
    "OPENAI_COMPAT_IMAGE_API_KEY", "OPENAI_COMPAT_IMAGE_MODEL", "DALL_E_3_QUALITY", "GPT_IMAGE_2_QUALITY",
    "GPT_IMAGE_2_5_QUALITY", "GPT_IMAGE_1_5_QUALITY", "CODEX_MODEL", "CODEX_ACCESS_TOKEN", "CODEX_REFRESH_TOKEN",
    "CODEX_TOKEN_EXPIRES", "CODEX_ACCOUNT_ID", "CODEX_USERNAME", "CODEX_EMAIL", "CODEX_IS_PRO",
    "DISABLE_ANONYMOUS_TRACKING",
];

const BOOLEAN_CONFIG_KEYS: &[&str] = &[
    "DISABLE_IMAGE_GENERATION",
    "DISABLE_THINKING",
    "EXTENDED_REASONING",
    "OPENROUTER_ALLOW_FALLBACKS",
    "OPENROUTER_REQUIRE_PARAMETERS",
    "OPENROUTER_ZDR",
    "WEB_GROUNDING",
    "USE_CUSTOM_URL",
    "CODEX_IS_PRO",
];

/// Directories `start.js` created under the app data directory.
const APP_DATA_DIRS: &[&str] = &["exports", "images", "uploads", "fonts", "templates", "pptx-to-html", "pptx-to-json"];

/// Run the start-up chores. `env` is the process environment.
pub fn run(app_data: &Path, user_config_path: &Path, env: &dyn Fn(&str) -> Option<String>) -> Result<()> {
    for d in APP_DATA_DIRS {
        std::fs::create_dir_all(app_data.join(d))?;
    }
    if env("KINORA_USER_CONFIG_FROM_ENV").is_some_and(|v| crate::config::is_truthy(&v)) {
        let from_env = read_user_config_env(env);
        let existing = user_config::read(user_config_path);
        // `setupUserConfigFromEnv`: an existing file with nothing to merge is left alone.
        if existing.is_empty() || !from_env.is_empty() {
            user_config::update(user_config_path, |existing| build_user_config(existing, from_env))?;
        }
    }
    Ok(())
}

/// `readUserConfigEnv`: the known keys that are set and non-empty.
pub fn read_user_config_env(env: &dyn Fn(&str) -> Option<String>) -> Map<String, Value> {
    USER_CONFIG_ENV_KEYS
        .iter()
        .filter_map(|k| env(k).filter(|v| !v.is_empty()).map(|v| ((*k).to_owned(), Value::String(v))))
        .collect()
}

/// Saved settings win over variables, so say which of these do not count (any more).
pub fn warn_about_ignored(saved: &Map<String, Value>, env: &dyn Fn(&str) -> Option<String>) {
    if !env("KINORA_USER_CONFIG_FROM_ENV").is_some_and(|v| crate::config::is_truthy(&v)) {
        return;
    }
    let ignored = ignored_variables(saved, read_user_config_env(env));
    if !ignored.is_empty() {
        tracing::warn!("these variables do not count, as other values are saved; change them on the settings page: {}", ignored.join(", "));
    }
}

/// The variables that a different saved value hides. Without a saved value most count. Sign-in data changes by itself and is left out.
fn ignored_variables(saved: &Map<String, Value>, from_env: Map<String, Value>) -> Vec<&'static str> {
    let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    let given: Vec<&str> = USER_CONFIG_ENV_KEYS.iter().copied().filter(|k| from_env.contains_key(*k)).collect();
    let wanted = build_user_config(Map::new(), from_env);
    // Saved by itself at a first start without a picture provider.
    let no_pictures = [saved, &wanted].map(|c| c.get("DISABLE_IMAGE_GENERATION") == Some(&Value::Bool(true))) == [true, false];
    given
        .into_iter()
        .filter(|k| !k.starts_with("CODEX_") || *k == "CODEX_MODEL")
        // Without those that were replaced by newer ones.
        .filter(|k| wanted.get(*k).is_some_and(|v| match saved.get(*k).filter(|s| !s.is_null() && s.as_str() != Some("")) {
            Some(s) => text(s) != text(v),
            None => *k == "LLM" || crate::llm::env::POPPED_WHEN_ABSENT.contains(k) || no_pictures && matches!(*k, "IMAGE_PROVIDER" | "PEXELS_API_KEY" | "PIXABAY_API_KEY"),
        }))
        .collect()
}


/// `parseBooleanLike`.
fn parse_boolean_like(v: &Value) -> Option<bool> {
    match v {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn normalize_types(mut c: Map<String, Value>) -> Map<String, Value> {
    for k in BOOLEAN_CONFIG_KEYS {
        if let Some(b) = c.get(*k).and_then(parse_boolean_like) {
            c.insert((*k).to_owned(), Value::Bool(b));
        }
    }
    for k in ["LLM_MAX_OUTPUT_TOKENS", "LLM_REASONING_BUDGET_TOKENS"] {
        // `Number(s)` then `Number.isInteger`; JSON.stringify writes the integer.
        if let Some(Value::String(s)) = c.get(k)
            && !s.trim().is_empty()
            && let Ok(f) = s.trim().parse::<f64>()
            && f.fract() == 0.0
            && f.abs() < 9_007_199_254_740_992.0
        {
            #[allow(clippy::cast_possible_truncation)]
            c.insert(k.to_owned(), Value::from(f as i64));
        }
    }
    if let Some(Value::String(s)) = c.get("OPENROUTER_PROVIDER_ORDER") {
        let list: Vec<Value> =
            s.split(',').map(str::trim).filter(|v| !v.is_empty()).map(|v| Value::String(v.to_owned())).collect();
        c.insert("OPENROUTER_PROVIDER_ORDER".to_owned(), Value::Array(list));
    }
    c
}

fn str_of<'a>(c: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    c.get(k).and_then(Value::as_str)
}

fn normalize_image(mut c: Map<String, Value>) -> Map<String, Value> {
    let legacy_quality = c.get("GPT_IMAGE_1_5_QUALITY").cloned();
    let first_truthy = |c: &Map<String, Value>, k: &str, fallback: Value| -> Value {
        if js::truthy(c.get(k)) {
            c[k].clone()
        } else if js::truthy(legacy_quality.as_ref()) {
            legacy_quality.clone().unwrap_or(fallback)
        } else {
            fallback
        }
    };
    if matches!(str_of(&c, "IMAGE_PROVIDER"), Some("gpt-image-1.5" | "gpt-image-1.5-2025-12-16")) {
        c.insert("IMAGE_PROVIDER".into(), "gpt-image-2.5-flare".into());
        let q = first_truthy(&c, "GPT_IMAGE_2_5_QUALITY", "medium".into());
        c.insert("GPT_IMAGE_2_5_QUALITY".into(), q);
    }
    c.remove("GPT_IMAGE_1_5_QUALITY");
    if str_of(&c, "IMAGE_PROVIDER") == Some("dall-e-3") {
        c.insert("IMAGE_PROVIDER".into(), "gpt-image-2".into());
        if !js::truthy(c.get("GPT_IMAGE_2_QUALITY")) {
            let q = if str_of(&c, "DALL_E_3_QUALITY") == Some("hd") { "high" } else { "medium" };
            c.insert("GPT_IMAGE_2_QUALITY".into(), q.into());
        }
    }
    c.remove("DALL_E_3_QUALITY");
    if js::truthy(c.get("DISABLE_IMAGE_GENERATION")) || js::truthy(c.get("IMAGE_PROVIDER")) {
        return c;
    }
    let has = |k: &str| js::truthy(c.get(k));
    let llm = str_of(&c, "LLM");
    let provider = if has("OPENAI_COMPAT_IMAGE_BASE_URL") && has("OPENAI_COMPAT_IMAGE_API_KEY") && has("OPENAI_COMPAT_IMAGE_MODEL") {
        Some("openai_compatible")
    } else if has("OPEN_WEBUI_IMAGE_URL") {
        Some("open_webui")
    } else if has("COMFYUI_URL") {
        Some("comfyui")
    } else if has("PEXELS_API_KEY") {
        Some("pexels")
    } else if has("PIXABAY_API_KEY") {
        Some("pixabay")
    } else if llm == Some("openai") && has("OPENAI_API_KEY") {
        Some("gpt-image-2.5-flare")
    } else if llm == Some("google") && has("GOOGLE_API_KEY") {
        Some("gemini_flash")
    } else {
        None
    };
    match provider {
        Some(p) => {
            c.insert("IMAGE_PROVIDER".into(), p.into());
            if p == "gpt-image-2.5-flare" {
                let q = first_truthy(&c, "GPT_IMAGE_2_5_QUALITY", "medium".into());
                c.insert("GPT_IMAGE_2_5_QUALITY".into(), q);
            }
        }
        None => {
            c.insert("DISABLE_IMAGE_GENERATION".into(), Value::Bool(true));
        }
    }
    c
}

/// `buildUserConfigFromEnv`: the existing file (minus an unknown `LLM`),
/// overlaid with the environment, then normalised.
#[must_use]
pub fn build_user_config(mut existing: Map<String, Value>, from_env: Map<String, Value>) -> Map<String, Value> {
    if let Some(llm) = existing.get("LLM")
        && js::truthy(Some(llm))
        && !llm.as_str().is_some_and(|s| VALID_LLM_PROVIDERS.contains(&s))
    {
        existing.remove("LLM");
    }
    existing.extend(from_env);
    normalize_image(normalize_types(existing))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(pairs: &[(&str, &str)]) -> Map<String, Value> {
        let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        read_user_config_env(&|k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()))
    }

    #[test]
    fn openai_env_picks_image_provider() {
        let c = build_user_config(Map::new(), env(&[("LLM", "openai"), ("OPENAI_API_KEY", "sk"), ("WEB_GROUNDING", "yes")]));
        assert_eq!(
            Value::Object(c),
            json!({"LLM": "openai", "OPENAI_API_KEY": "sk", "WEB_GROUNDING": true,
                   "IMAGE_PROVIDER": "gpt-image-2.5-flare", "GPT_IMAGE_2_5_QUALITY": "medium"})
        );
    }

    #[test]
    fn empty_env_disables_images_and_types_are_normalised() {
        let c = build_user_config(
            json!({"LLM": "bogus", "OLLAMA_URL": "http://x"}).as_object().cloned().unwrap_or_default(),
            env(&[("LLM_MAX_OUTPUT_TOKENS", "4096"), ("OPENROUTER_PROVIDER_ORDER", "a, b,,c"), ("OLLAMA_MODEL", "")]),
        );
        assert_eq!(
            Value::Object(c),
            json!({"OLLAMA_URL": "http://x", "LLM_MAX_OUTPUT_TOKENS": 4096, "OPENROUTER_PROVIDER_ORDER": ["a", "b", "c"],
                   "DISABLE_IMAGE_GENERATION": true})
        );
    }

    #[test]
    fn variables_that_do_not_count() {
        let given = &[("LLM", "openai"), ("OPENAI_API_KEY", "new"), ("PEXELS_API_KEY", "p"), ("WEB_GROUNDING", "yes"), ("CODEX_ACCESS_TOKEN", "old"), ("DALL_E_3_QUALITY", "hd"), ("LLM_REASONING_EFFORT", "high")];
        let saved = json!({"LLM": "openai", "OPENAI_API_KEY": "first", "WEB_GROUNDING": true, "CODEX_ACCESS_TOKEN": "newer"});
        let saved = saved.as_object().expect("object");
        assert_eq!(ignored_variables(saved, env(given)), ["OPENAI_API_KEY", "LLM_REASONING_EFFORT"]);
        assert_eq!(ignored_variables(&Map::new(), env(given)), ["LLM", "LLM_REASONING_EFFORT"]);
        let without = build_user_config(Map::new(), env(&[("LLM", "anthropic")]));
        assert_eq!(ignored_variables(&without, env(&[("LLM", "anthropic"), ("PEXELS_API_KEY", "p")])), ["PEXELS_API_KEY"]);
        let first = build_user_config(Map::new(), env(given));
        assert_eq!(ignored_variables(&first, env(given)), [""; 0]);
    }

    #[test]
    fn legacy_image_providers_migrate() {
        let c = build_user_config(
            Map::new(),
            env(&[("IMAGE_PROVIDER", "dall-e-3"), ("DALL_E_3_QUALITY", "hd"), ("GPT_IMAGE_1_5_QUALITY", "low")]),
        );
        assert_eq!(Value::Object(c), json!({"IMAGE_PROVIDER": "gpt-image-2", "GPT_IMAGE_2_QUALITY": "high"}));
    }

    #[test]
    fn seeding_is_opt_in_and_keeps_existing_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("userConfig.json");
        let vars = |extra: &'static [(&'static str, &'static str)]| {
            move |k: &str| extra.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).to_owned())
        };
        run(dir.path(), &path, &vars(&[("LLM", "openai")])).expect("run");
        assert!(!path.exists());
        assert!(dir.path().join("pptx-to-json").is_dir());
        run(dir.path(), &path, &vars(&[("KINORA_USER_CONFIG_FROM_ENV", "true")])).expect("run");
        assert_eq!(Value::Object(user_config::read(&path)), json!({"DISABLE_IMAGE_GENERATION": true}));
        std::fs::write(&path, r#"{"LLM":"ollama"}"#).expect("write");
        run(dir.path(), &path, &vars(&[("KINORA_USER_CONFIG_FROM_ENV", "1")])).expect("run");
        assert_eq!(Value::Object(user_config::read(&path)), json!({"LLM": "ollama"}));
        run(dir.path(), &path, &vars(&[("KINORA_USER_CONFIG_FROM_ENV", "1"), ("LLM", "anthropic")])).expect("run");
        assert_eq!(Value::Object(user_config::read(&path))["LLM"], json!("anthropic"));
    }
}
