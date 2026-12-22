//! Provider configuration (`services/provider_settings.py`): a singleton
//! JSON row in `provider_settings`, mirrored to `userConfig.json`.

use std::path::Path;

use anyhow::Result;
use serde_json::{Map, Value};
use sqlx::Row;

use crate::db::Db;
use crate::{time, user_config};

pub type Settings = Map<String, Value>;

pub const REVISION_KEY: &str = "_codex_credentials_revision";
pub const CONFIG_REVISION_KEY: &str = "_provider_settings_revision";
pub const PRESENTON_ISSUER: &str = "https://api.presenton.ai";

pub const CODEX_MANAGED: &[&str] = &[
    "CODEX_ACCESS_TOKEN",
    "CODEX_REFRESH_TOKEN",
    "CODEX_TOKEN_EXPIRES",
    "CODEX_ACCOUNT_ID",
    "CODEX_USERNAME",
    "CODEX_EMAIL",
    "CODEX_IS_PRO",
];
const PRESENTON_STATUS: &[&str] = &["PRESENTON_CONNECTED", "PRESENTON_EMAIL"];
const EMPTY_VALUE_PRESERVED: &[&str] = &["OPEN_WEBUI_IMAGE_URL", "OPEN_WEBUI_IMAGE_API_KEY", "CODEX_MODEL"];
const OPTIONAL_ADVANCED: &[&str] = &[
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
const LEGACY_GPT_IMAGE: &[&str] = &["gpt-image-1.5", "gpt-image-1.5-2025-12-16"];

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `utils/image_config.py::migrate_legacy_image_config`.
#[must_use]
pub fn migrate_legacy_image_config(mut c: Settings) -> Settings {
    let provider = c.get("IMAGE_PROVIDER").and_then(Value::as_str).map(str::to_owned);
    if provider.as_deref() == Some("dall-e-3") {
        c.insert("IMAGE_PROVIDER".into(), "gpt-image-2".into());
        if !truthy(c.get("GPT_IMAGE_2_QUALITY")) {
            let hd = c.get("DALL_E_3_QUALITY").and_then(Value::as_str) == Some("hd");
            c.insert("GPT_IMAGE_2_QUALITY".into(), (if hd { "high" } else { "medium" }).into());
        }
    } else if provider.as_deref().is_some_and(|p| LEGACY_GPT_IMAGE.contains(&p)) {
        c.insert("IMAGE_PROVIDER".into(), "gpt-image-2.5-flare".into());
        if !truthy(c.get("GPT_IMAGE_2_5_QUALITY")) {
            let q = c.get("GPT_IMAGE_1_5_QUALITY").filter(|v| truthy(Some(v))).cloned().unwrap_or_else(|| "medium".into());
            c.insert("GPT_IMAGE_2_5_QUALITY".into(), q);
        }
    }
    c.shift_remove("DALL_E_3_QUALITY");
    c.shift_remove("GPT_IMAGE_1_5_QUALITY");
    c
}

fn without_auth(c: &Settings) -> Settings {
    c.iter().filter(|(k, _)| !k.to_uppercase().starts_with("AUTH_")).map(|(k, v)| (k.clone(), v.clone())).collect()
}

#[must_use]
pub fn sanitize(c: &Settings) -> Settings {
    migrate_legacy_image_config(without_auth(c))
}

/// Patch `existing` with `incoming`, keeping OAuth-managed fields and the
/// "empty means keep" / "empty means unset" rules.
#[must_use]
pub fn merge(existing: &Settings, incoming: &Settings) -> Settings {
    let sanitized = without_auth(incoming);
    let mut overlaid = existing.clone();
    for (k, v) in &sanitized {
        overlaid.insert(k.clone(), v.clone());
    }
    let mut merged = sanitize(&overlaid);
    for key in CODEX_MANAGED.iter().chain(PRESENTON_STATUS) {
        match existing.get(*key) {
            Some(v) => {
                merged.insert((*key).into(), v.clone());
            }
            None => {
                merged.shift_remove(*key);
            }
        }
    }
    for key in EMPTY_VALUE_PRESERVED {
        if !truthy(sanitized.get(*key))
            && let Some(v) = existing.get(*key)
        {
            merged.insert((*key).into(), v.clone());
        }
    }
    for key in OPTIONAL_ADVANCED {
        if let Some(v) = sanitized.get(*key)
            && (v.is_null() || v.as_str() == Some("") || v.as_array().is_some_and(Vec::is_empty))
        {
            merged.shift_remove(*key);
        }
    }
    merged
}

fn as_int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

async fn load_row(db: &Db) -> Result<Option<Settings>> {
    let row = sqlx::query("SELECT config FROM provider_settings WHERE id = 1").fetch_optional(db).await?;
    Ok(match row {
        Some(r) => Some(serde_json::from_str::<Value>(&r.try_get::<String, _>("config")?)?.as_object().cloned().unwrap_or_default()),
        None => None,
    })
}

async fn store(db: &Db, config: &Settings, insert: bool) -> Result<()> {
    let json = serde_json::to_string(config)?;
    let now = time::to_db(time::now());
    let sql = if insert {
        "INSERT INTO provider_settings (config, updated_at, id) VALUES (?, ?, 1)"
    } else {
        "UPDATE provider_settings SET config = ?, updated_at = ? WHERE id = 1"
    };
    sqlx::query(sql).bind(json).bind(now).execute(db).await?;
    Ok(())
}

/// Mirror DB settings into `userConfig.json`, never clobbering newer
/// credentials written by another process or the `AUTH_*` recovery copy.
pub fn mirror_to_file(path: &Path, config: &Settings) -> Result<()> {
    user_config::update(path, |existing| {
        if as_int(existing.get(CONFIG_REVISION_KEY)) > as_int(config.get(CONFIG_REVISION_KEY)) {
            return existing;
        }
        let mut mirrored = config.clone();
        if as_int(existing.get(REVISION_KEY)) > as_int(config.get(REVISION_KEY)) {
            for key in CODEX_MANAGED.iter().chain(&[REVISION_KEY, "CODEX_MODEL"]) {
                if let Some(v) = existing.get(*key) {
                    mirrored.insert((*key).into(), v.clone());
                }
            }
        }
        for (k, v) in &existing {
            if k.to_uppercase().starts_with("AUTH_") {
                mirrored.insert(k.clone(), v.clone());
            }
        }
        mirrored
    })?;
    Ok(())
}

/// Current settings, importing `userConfig.json` on first use.
pub async fn get(db: &Db, config_path: &Path) -> Result<Settings> {
    if let Some(c) = load_row(db).await? {
        return Ok(sanitize(&c));
    }
    migrate_from_file(db, config_path).await
}

/// Startup import of the legacy file into the database, then mirror back.
pub async fn migrate_from_file(db: &Db, config_path: &Path) -> Result<Settings> {
    let config = match load_row(db).await? {
        None => {
            let c = sanitize(&user_config::read(config_path));
            store(db, &c, true).await?;
            tracing::info!("initialized provider settings in the database");
            c
        }
        Some(row) => {
            let c = sanitize(&row);
            if c != row {
                store(db, &c, false).await?;
            }
            c
        }
    };
    let (path, c) = (config_path.to_path_buf(), config.clone());
    tokio::task::spawn_blocking(move || mirror_to_file(&path, &c)).await??;
    Ok(config)
}

/// Apply a settings patch; returns the stored settings.
pub async fn save(db: &Db, config_path: &Path, incoming: &Settings) -> Result<Settings> {
    save_checked(db, config_path, incoming, None, None).await.map_err(|e| anyhow::anyhow!("{e:?}"))
}

/// The stored row as is (empty before the first save).
pub async fn raw(db: &Db) -> Result<Settings> {
    Ok(load_row(db).await?.unwrap_or_default())
}

/// `save_provider_settings` after an out-of-transaction Codex validation:
/// 409 when the settings (`expected`, OAuth-managed fields aside) or the
/// validated credentials (`(revision, access_token)`) changed meanwhile.
pub async fn save_checked(
    db: &Db,
    config_path: &Path,
    incoming: &Settings,
    expected: Option<&Settings>,
    credentials: Option<(i64, &str)>,
) -> crate::error::ApiResult<Settings> {
    use crate::error::ApiError;
    let mut incoming = incoming.clone();
    incoming.shift_remove(REVISION_KEY);
    incoming.shift_remove(CONFIG_REVISION_KEY);
    let latest = load_row(db).await?;
    let base = latest.clone().unwrap_or_default();
    if let Some(expected) = expected {
        let ignored = |k: &String| {
            CODEX_MANAGED.contains(&k.as_str())
                || PRESENTON_STATUS.contains(&k.as_str())
                || k == REVISION_KEY
                || k == CONFIG_REVISION_KEY
        };
        let strip = |c: &Settings| -> std::collections::BTreeMap<String, Value> {
            c.iter().filter(|(k, _)| !ignored(k)).map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        if strip(&base) != strip(expected) {
            return Err(ApiError::http(409, "Provider settings changed. Reload Settings and retry."));
        }
    }
    if let Some((revision, token)) = credentials {
        let stored_token = base.get("CODEX_ACCESS_TOKEN").and_then(Value::as_str).unwrap_or("");
        if as_int(base.get(REVISION_KEY)) != revision || stored_token != token {
            return Err(ApiError::http(409, "ChatGPT credentials changed. Retry the operation."));
        }
    }
    let mut config = merge(&base, &incoming);
    config.insert(CONFIG_REVISION_KEY.into(), Value::from(as_int(base.get(CONFIG_REVISION_KEY)) + 1));
    store(db, &config, latest.is_none()).await?;
    let (path, c) = (config_path.to_path_buf(), config.clone());
    tokio::task::spawn_blocking(move || mirror_to_file(&path, &c)).await.map_err(anyhow::Error::from)??;
    Ok(config)
}

/// Settings as the API returns them (revision bookkeeping hidden).
#[must_use]
pub fn public(c: &Settings) -> Settings {
    c.iter().filter(|(k, _)| *k != REVISION_KEY && *k != CONFIG_REVISION_KEY).map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// `(connected, email)` for the presenton.ai account link.
pub async fn presenton_status(db: &Db) -> Result<(bool, Option<String>)> {
    let row = sqlx::query(
        "SELECT email, access_token_encrypted, token_expires_at FROM presenton_cloud_provider WHERE id = 1 AND issuer = ?",
    )
    .bind(PRESENTON_ISSUER)
    .fetch_optional(db)
    .await?;
    let Some(r) = row else { return Ok((false, None)) };
    let email: String = r.try_get("email")?;
    let token: Option<String> = r.try_get("access_token_encrypted")?;
    let expires = r.try_get::<Option<String>, _>("token_expires_at")?.and_then(|s| time::from_db(&s));
    let connected = token.is_some_and(|t| !t.is_empty()) && expires.is_some_and(|e| e > time::now());
    Ok((connected, Some(email)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn m(v: Value) -> Settings {
        let Value::Object(o) = v else { panic!("object") };
        o
    }

    #[test]
    fn merge_rules() {
        let existing = m(json!({"LLM": "openai", "CODEX_EMAIL": "a@b", "OPEN_WEBUI_IMAGE_URL": "u", "LLM_REASONING_MODE": "x"}));
        let incoming = m(json!({"LLM": "custom", "CODEX_EMAIL": "evil", "AUTH_PASSWORD_HASH": "h",
            "OPEN_WEBUI_IMAGE_URL": "", "LLM_REASONING_MODE": "", "IMAGE_PROVIDER": "dall-e-3", "DALL_E_3_QUALITY": "hd"}));
        let out = merge(&existing, &incoming);
        assert_eq!(out.get("LLM"), Some(&json!("custom")));
        assert_eq!(out.get("CODEX_EMAIL"), Some(&json!("a@b")));
        assert_eq!(out.get("OPEN_WEBUI_IMAGE_URL"), Some(&json!("u")));
        assert!(!out.contains_key("LLM_REASONING_MODE"));
        assert!(!out.contains_key("AUTH_PASSWORD_HASH"));
        assert_eq!(out.get("IMAGE_PROVIDER"), Some(&json!("gpt-image-2")));
        assert_eq!(out.get("GPT_IMAGE_2_QUALITY"), Some(&json!("high")));
        assert!(!out.contains_key("DALL_E_3_QUALITY"));
    }
}
