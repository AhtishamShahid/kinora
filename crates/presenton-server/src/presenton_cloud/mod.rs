//! The administrator-managed Presenton Cloud account link
//! (`services/presenton_cloud.py`): device-flow credentials stored
//! Fernet-encrypted in the singleton `presenton_cloud_provider` row, and the
//! authenticated transport to the cloud API.

pub mod persistence;
pub mod proxy;

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;
use chrono::NaiveDateTime;
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::db::Db;
use crate::outbound;
use crate::state::AppState;
use crate::time;

pub const ISSUER: &str = crate::provider_settings::PRESENTON_ISSUER;
pub const CLIENT_ID: &str = "ptc_presenton_open_source";
pub const DEVICE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";
const GLOBAL_PROVIDER_ID: i64 = 1;
/// Timeout of the OAuth endpoints (`httpx.Timeout(15.0)`).
pub const OAUTH_TIMEOUT: Duration = Duration::from_secs(15);
/// Timeout of proxied cloud API calls (generation streams run long).
pub const API_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// `PresentonCloudError(status, detail)`.
#[derive(Debug, Clone)]
pub struct CloudError {
    pub status: u16,
    pub detail: String,
}

impl CloudError {
    #[must_use]
    pub fn new(status: u16, detail: impl Into<String>) -> Self {
        Self { status, detail: detail.into() }
    }
}

/// The stored provider row.
#[derive(Debug, Clone)]
pub struct Provider {
    pub issuer: String,
    pub subject: String,
    pub email: String,
    pub access_token_encrypted: Option<String>,
    pub token_expires_at: Option<NaiveDateTime>,
}

impl Provider {
    /// `has_cloud_credentials`: a token that has not expired.
    #[must_use]
    pub fn has_credentials(&self) -> bool {
        self.access_token_encrypted.as_deref().is_some_and(|t| !t.is_empty())
            && self.token_expires_at.is_some_and(|e| e > time::now())
    }
}

/// `has_cloud_credentials(provider)` for an optional row.
#[must_use]
pub fn has_credentials(provider: Option<&Provider>) -> bool {
    provider.is_some_and(Provider::has_credentials)
}

fn cipher(auth_secret: &str) -> fernet::Fernet {
    let mut h = Sha256::new();
    h.update(b"presenton-oauth-credentials-v1:");
    h.update(auth_secret.as_bytes());
    fernet::Fernet::new(&URL_SAFE.encode(h.finalize())).expect("32-byte key")
}

#[must_use]
pub fn encrypt_token(auth_secret: &str, token: &str) -> String {
    cipher(auth_secret).encrypt(token.as_bytes())
}

/// `_decrypt_token`: `Ok(None)` for no token, 401 when it cannot be read.
pub fn decrypt_token(auth_secret: &str, token: Option<&str>) -> Result<Option<String>, CloudError> {
    let Some(token) = token.filter(|t| !t.is_empty()) else { return Ok(None) };
    let fail = || CloudError::new(401, "Stored Presenton credentials cannot be decrypted; reconnect the account");
    let bytes = cipher(auth_secret).decrypt(token).map_err(|_| fail())?;
    String::from_utf8(bytes).map(Some).map_err(|_| fail())
}

/// The provider row for `issuer`.
pub async fn get_provider(db: &Db, issuer: &str) -> sqlx::Result<Option<Provider>> {
    let row = sqlx::query(
        "SELECT issuer, subject, email, access_token_encrypted, token_expires_at FROM presenton_cloud_provider \
         WHERE id = ? AND issuer = ?",
    )
    .bind(GLOBAL_PROVIDER_ID)
    .bind(issuer)
    .fetch_optional(db)
    .await?;
    let Some(r) = row else { return Ok(None) };
    Ok(Some(Provider {
        issuer: r.try_get("issuer")?,
        subject: r.try_get("subject")?,
        email: r.try_get("email")?,
        access_token_encrypted: r.try_get("access_token_encrypted")?,
        token_expires_at: r.try_get::<Option<String>, _>("token_expires_at")?.and_then(|s| time::from_db(&s)),
    }))
}

/// Upsert the singleton row with a fresh token.
pub async fn store_credentials(
    state: &AppState,
    issuer: &str,
    subject: &str,
    email: &str,
    access_token: &str,
    expires_in: i64,
) -> sqlx::Result<()> {
    let now = time::now();
    let expires = now + chrono::Duration::seconds(expires_in.max(1));
    let encrypted = encrypt_token(&state.auth_secret, access_token);
    sqlx::query(
        "INSERT INTO presenton_cloud_provider (id, issuer, subject, email, access_token_encrypted, token_expires_at, \
         created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(id) DO UPDATE SET issuer = excluded.issuer, \
         subject = excluded.subject, email = excluded.email, access_token_encrypted = excluded.access_token_encrypted, \
         token_expires_at = excluded.token_expires_at, updated_at = excluded.updated_at",
    )
    .bind(GLOBAL_PROVIDER_ID)
    .bind(issuer)
    .bind(subject)
    .bind(email)
    .bind(encrypted)
    .bind(time::to_db(expires))
    .bind(time::to_db(now))
    .bind(time::to_db(now))
    .execute(&state.db)
    .await?;
    Ok(())
}

/// POST `<issuer>/oauth/revoke` with the token; failures are ignored.
pub async fn best_effort_revoke(issuer: &str, access_token: Option<&str>) {
    let Some(token) = access_token.filter(|t| !t.is_empty()) else { return };
    let _ = outbound::no_redirect_client()
        .post(outbound::url(&format!("{issuer}/oauth/revoke")).as_ref())
        .bearer_auth(token)
        .timeout(OAUTH_TIMEOUT)
        .send()
        .await;
}

/// Revoke (best effort) and delete the provider row.
pub async fn revoke_and_clear(state: &AppState, provider: &Provider) -> sqlx::Result<()> {
    let token = decrypt_token(&state.auth_secret, provider.access_token_encrypted.as_deref()).ok().flatten();
    best_effort_revoke(&provider.issuer, token.as_deref()).await;
    sqlx::query("DELETE FROM presenton_cloud_provider WHERE id = ?").bind(GLOBAL_PROVIDER_ID).execute(&state.db).await?;
    Ok(())
}

/// `get_valid_presenton_access_token`.
pub async fn valid_access_token(state: &AppState, issuer: &str) -> Result<(String, Provider), CloudError> {
    let provider = get_provider(&state.db, issuer).await.map_err(|e| {
        tracing::error!(error = %e, "reading the Presenton provider failed");
        CloudError::new(500, "Presenton provider unavailable")
    })?;
    let Some(provider) = provider.filter(Provider::has_credentials) else {
        return Err(CloudError::new(401, "Connect the global Presenton provider first"));
    };
    match decrypt_token(&state.auth_secret, provider.access_token_encrypted.as_deref())? {
        Some(token) => Ok((token, provider)),
        None => Err(CloudError::new(401, "Reconnect your Presenton account")),
    }
}

/// `open_presenton_cloud_response`: send a request to the cloud API with the
/// global provider token; the response body is left unread (streamable).
pub async fn open_response(
    state: &AppState,
    issuer: &str,
    method: reqwest::Method,
    path: &str,
    query: &str,
    headers: reqwest::header::HeaderMap,
    body: Option<Vec<u8>>,
) -> Result<reqwest::Response, CloudError> {
    let (token, _) = valid_access_token(state, issuer).await?;
    let mut url = format!("{issuer}{path}");
    if !query.is_empty() {
        url = format!("{url}?{query}");
    }
    let mut req = outbound::no_redirect_client().request(method, outbound::url(&url).as_ref()).headers(headers).bearer_auth(token);
    req = req.timeout(API_TIMEOUT);
    if let Some(body) = body {
        req = req.body(body);
    }
    req.send().await.map_err(|_| CloudError::new(502, "Could not connect to the Presenton cloud API"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_roundtrip_and_python_key() {
        let t = encrypt_token("secret", "pt_token");
        assert_eq!(decrypt_token("secret", Some(&t)).expect("decrypt").as_deref(), Some("pt_token"));
        assert!(decrypt_token("other", Some(&t)).is_err());
        assert_eq!(decrypt_token("secret", Some("")).expect("empty"), None);
        // Fernet token made by the Python implementation (`_encrypt_token` with secret "secret").
        let py = include_str!("../../tests/fixtures/presenton_cloud_token.txt").trim();
        assert_eq!(decrypt_token("secret", Some(py)).expect("python token").as_deref(), Some("pt_parity_access"));
    }
}
