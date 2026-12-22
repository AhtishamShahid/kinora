//! Serialized ChatGPT credential transitions with revision-checked commits
//! (`services/codex_credentials.py`).
//!
//! Token HTTP happens outside the transition lock. A late refresh can never
//! resurrect a logged-out account or replace credentials from a newer login,
//! including one committed by another process (the row update is
//! compare-and-set on the revision and both tokens).

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use serde_json::{Map, Value, json};
use sqlx::Row;
use tokio::sync::watch;

use super::models::auth_required;
use super::oauth::{self, AccountProfile, TokenSuccess};
use crate::error::{ApiError, ApiResult};
use crate::provider_settings::{CODEX_MANAGED, CONFIG_REVISION_KEY, REVISION_KEY, Settings, mirror_to_file};
use crate::state::AppState;
use crate::time;

/// The credential fields of the provider settings.
pub const CREDENTIAL_FIELDS: &[&str] = CODEX_MANAGED;

/// Serializes transitions in this process (the upstream `Condition`).
static TRANSITION: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));
/// Credential identities with a refresh in flight.
static REFRESHING: LazyLock<Mutex<HashSet<(i64, String)>>> = LazyLock::new(|| Mutex::new(HashSet::new()));
/// Bumped whenever an in-flight refresh finishes.
static REFRESH_DONE: LazyLock<watch::Sender<u64>> = LazyLock::new(|| watch::channel(0).0);

/// The stored credentials at one revision.
#[derive(Clone)]
pub struct CredentialSnapshot {
    pub revision: i64,
    pub access_token: String,
    pub refresh_token: String,
    pub account_id: Option<String>,
    /// Unix milliseconds.
    pub expires: Option<i64>,
    /// The whole provider configuration it was read from.
    pub config: Settings,
}

impl std::fmt::Debug for CredentialSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialSnapshot").field("revision", &self.revision).field("expires", &self.expires).finish_non_exhaustive()
    }
}

impl CredentialSnapshot {
    #[must_use]
    pub fn identity(&self) -> (i64, String) {
        (self.revision, self.refresh_token.clone())
    }

    fn same(&self, other: &Self) -> bool {
        self.identity() == other.identity() && self.access_token == other.access_token
    }
}

/// Python `int(value)` for the revision counters.
/// Python `int(float)` (saturating, like a JSON number can need).
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn py_int(f: f64) -> i64 {
    f.trunc() as i64
}

fn as_int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(py_int)).unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        Some(Value::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

/// `str(value or "")`.
fn py_str_or_empty(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null | Value::Bool(false)) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
        Some(other) => other.to_string(),
    }
}

fn snapshot(config: Settings) -> CredentialSnapshot {
    let expires = match config.get("CODEX_TOKEN_EXPIRES") {
        Some(Value::String(s)) if !s.is_empty() => s.trim().parse().ok(),
        Some(Value::Number(n)) => n.as_i64(),
        _ => None,
    };
    CredentialSnapshot {
        revision: as_int(config.get(REVISION_KEY)),
        access_token: py_str_or_empty(config.get("CODEX_ACCESS_TOKEN")),
        refresh_token: py_str_or_empty(config.get("CODEX_REFRESH_TOKEN")),
        account_id: config.get("CODEX_ACCOUNT_ID").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned),
        expires,
        config,
    }
}

async fn read_row(conn: &mut sqlx::SqliteConnection) -> ApiResult<Option<(Settings, String)>> {
    let row = sqlx::query("SELECT config, updated_at FROM provider_settings WHERE id = 1").fetch_optional(conn).await?;
    let Some(r) = row else { return Ok(None) };
    let text: Option<String> = r.try_get("config")?;
    let config = text.and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default();
    Ok(Some((config, r.try_get::<String, _>("updated_at")?)))
}

/// The stored credentials (the raw provider settings row).
pub async fn current_credentials(state: &AppState) -> ApiResult<CredentialSnapshot> {
    let mut conn = state.db.acquire().await?;
    Ok(snapshot(read_row(&mut conn).await?.map(|(c, _)| c).unwrap_or_default()))
}

fn changed() -> ApiError {
    ApiError::http(409, "ChatGPT credentials changed. Retry the operation.")
}

/// 409 unless the stored credentials are still `snapshot`'s.
pub async fn ensure_current(state: &AppState, snapshot: &CredentialSnapshot) -> ApiResult<()> {
    if current_credentials(state).await?.same(snapshot) { Ok(()) } else { Err(changed()) }
}

/// Merge `updates` into the row if it still holds `expected`; bumps both
/// revisions and mirrors the result to `userConfig.json`.
async fn commit(state: &AppState, expected: &CredentialSnapshot, updates: &Map<String, Value>) -> ApiResult<CredentialSnapshot> {
    for _ in 0..3 {
        let mut tx = state.db.begin().await?;
        let row = read_row(&mut tx).await?;
        let (config, updated_at) = match &row {
            Some((c, u)) => (c.clone(), Some(u.clone())),
            None => (Map::new(), None),
        };
        let current = snapshot(config.clone());
        if !current.same(expected) {
            return Err(changed());
        }
        let mut merged = current.config.clone();
        for (k, v) in updates {
            merged.insert(k.clone(), v.clone());
        }
        merged.insert(REVISION_KEY.into(), json!(current.revision + 1));
        merged.insert(CONFIG_REVISION_KEY.into(), json!(as_int(config.get(CONFIG_REVISION_KEY)) + 1));
        let text = serde_json::to_string(&merged).map_err(|e| ApiError::Internal(e.into()))?;
        let now = time::to_db(time::now());
        if let Some(updated_at) = updated_at {
            let done = sqlx::query(
                "UPDATE provider_settings SET config = ?, updated_at = ? WHERE id = 1 AND updated_at = ? \
                 AND COALESCE(json_extract(config, '$._codex_credentials_revision'), 0) = ? \
                 AND COALESCE(json_extract(config, '$.CODEX_ACCESS_TOKEN'), '') = ? \
                 AND COALESCE(json_extract(config, '$.CODEX_REFRESH_TOKEN'), '') = ?",
            )
            .bind(&text)
            .bind(&now)
            .bind(&updated_at)
            .bind(expected.revision)
            .bind(&expected.access_token)
            .bind(&expected.refresh_token)
            .execute(&mut *tx)
            .await?;
            if done.rows_affected() != 1 {
                // A settings-only write raced this one: re-read and merge
                // without repeating the token HTTP.
                continue;
            }
        } else {
            sqlx::query("INSERT INTO provider_settings (config, updated_at, id) VALUES (?, ?, 1)")
                .bind(&text)
                .bind(&now)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        let (path, c) = (state.user_config_path.clone(), merged.clone());
        tokio::task::spawn_blocking(move || mirror_to_file(&path, &c))
            .await
            .map_err(|e| ApiError::Internal(e.into()))?
            .map_err(ApiError::Internal)?;
        return Ok(snapshot(merged));
    }
    Err(ApiError::http(409, "Provider settings changed. Retry the operation."))
}

/// Caller holds [`TRANSITION`].
async fn store_token_locked(
    state: &AppState,
    result: &TokenSuccess,
    expected: Option<&CredentialSnapshot>,
) -> ApiResult<(CredentialSnapshot, AccountProfile)> {
    let profile = oauth::get_account_profile(&result.access, result.id_token.as_deref());
    let current;
    let expected = if let Some(e) = expected {
        e
    } else {
        current = current_credentials(state).await?;
        &current
    };
    let mut updates = Map::new();
    updates.insert("CODEX_ACCESS_TOKEN".into(), json!(result.access));
    updates.insert("CODEX_REFRESH_TOKEN".into(), json!(result.refresh));
    updates.insert("CODEX_TOKEN_EXPIRES".into(), json!(result.expires.to_string()));
    updates.insert("CODEX_ACCOUNT_ID".into(), json!(profile.account_id.clone().unwrap_or_default()));
    updates.insert("CODEX_USERNAME".into(), json!(profile.username.clone().unwrap_or_default()));
    updates.insert("CODEX_EMAIL".into(), json!(profile.email.clone().unwrap_or_default()));
    updates.insert("CODEX_IS_PRO".into(), json!(profile.is_pro));
    let committed = commit(state, expected, &updates).await?;
    Ok((committed, profile))
}

/// Persist new tokens, provided the credentials are still `expected` (or
/// the current ones when `None`).
pub async fn store_token(
    state: &AppState,
    result: &TokenSuccess,
    expected: Option<&CredentialSnapshot>,
) -> ApiResult<(CredentialSnapshot, AccountProfile)> {
    let _guard = TRANSITION.lock().await;
    store_token_locked(state, result, expected).await
}

/// Clear every credential field and the selected model.
pub async fn logout(state: &AppState) -> ApiResult<()> {
    let _guard = TRANSITION.lock().await;
    let current = current_credentials(state).await?;
    let mut updates: Map<String, Value> = CREDENTIAL_FIELDS.iter().map(|k| ((*k).to_owned(), json!(""))).collect();
    updates.insert("CODEX_IS_PRO".into(), Value::Null);
    updates.insert("CODEX_MODEL".into(), json!(""));
    commit(state, &current, &updates).await.map(drop)
}

/// Removes an identity from [`REFRESHING`] however the refresh ends.
struct InFlight((i64, String));

impl Drop for InFlight {
    fn drop(&mut self) {
        if let Ok(mut set) = REFRESHING.lock() {
            set.remove(&self.0);
        }
        REFRESH_DONE.send_modify(|n| *n = n.wrapping_add(1));
    }
}

fn in_flight(identity: &(i64, String)) -> bool {
    REFRESHING.lock().is_ok_and(|s| s.contains(identity))
}

/// Usable credentials: the stored ones unless expired (within a minute) or
/// `force`, else refreshed once across concurrent callers. 401
/// `CHATGPT_AUTH_REQUIRED` when there is nothing to refresh or it fails.
pub async fn refresh_credentials(state: &AppState, force: bool) -> ApiResult<CredentialSnapshot> {
    let mut force = force;
    let (snapshot, _flight) = loop {
        let mut done = REFRESH_DONE.subscribe();
        let waiting_for = {
            let _guard = TRANSITION.lock().await;
            let snap = current_credentials(state).await?;
            if snap.access_token.is_empty() {
                return Err(auth_required());
            }
            let now_ms = chrono::Utc::now().timestamp_millis();
            let expired = snap.expires.is_some_and(|e| e <= now_ms + 60_000);
            if !force && !expired {
                return Ok(snap);
            }
            if snap.refresh_token.is_empty() {
                return Err(auth_required());
            }
            let identity = snap.identity();
            let claimed = REFRESHING.lock().map_err(|_| ApiError::Internal(anyhow::anyhow!("refresh set poisoned")))?.insert(identity.clone());
            if claimed {
                break (snap, InFlight(identity));
            }
            snap
        };
        while in_flight(&waiting_for.identity()) {
            if done.changed().await.is_err() {
                break;
            }
        }
        let after = {
            let _guard = TRANSITION.lock().await;
            current_credentials(state).await?
        };
        if after.same(&waiting_for) {
            return Err(auth_required());
        }
        // Another request's successful refresh already satisfies this one.
        force = false;
    };
    let result = oauth::refresh_access_token(&state.http, &snapshot.refresh_token).await;
    let _guard = TRANSITION.lock().await;
    let current = current_credentials(state).await?;
    if !current.same(&snapshot) {
        return if current.access_token.is_empty() { Err(auth_required()) } else { Ok(current) };
    }
    let Ok(tokens) = result else { return Err(auth_required()) };
    store_token_locked(state, &tokens, Some(&snapshot)).await.map(|(s, _)| s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_reads_python_shapes() {
        let c = json!({"_codex_credentials_revision": 3, "CODEX_ACCESS_TOKEN": "a", "CODEX_REFRESH_TOKEN": null,
            "CODEX_TOKEN_EXPIRES": "1700000000000", "CODEX_ACCOUNT_ID": ""});
        let s = snapshot(c.as_object().cloned().unwrap_or_default());
        assert_eq!(s.identity(), (3, String::new()));
        assert_eq!(s.access_token, "a");
        assert_eq!(s.expires, Some(1_700_000_000_000));
        assert_eq!(s.account_id, None);
        let s = snapshot(Map::new());
        assert_eq!((s.revision, s.expires), (0, None));
    }
}
