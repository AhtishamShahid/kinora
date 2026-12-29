//! User-scoped API keys: `sk-kinora-<16 hex id>.<secret>`.
//!
//! The secret is stored as an Argon2 hash; the whole token is also stored
//! Fernet-encrypted (key = SHA-256 of the auth secret) so an admin can reveal
//! it again. Both match the old stack, so existing keys keep working.

use base64::Engine;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use chrono::NaiveDateTime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Row;

use super::password;
use crate::db::{Db, uuid_db, uuid_from_db};
use crate::time;

pub const PREFIX: &str = "sk-kinora-";

#[derive(Debug, Clone)]
pub struct ApiKey {
    pub id: String,
    pub secret_hash: String,
    pub token_encrypted: Option<String>,
    pub user_id: uuid::Uuid,
    pub created_by_id: uuid::Uuid,
    pub label: String,
    pub created_at: NaiveDateTime,
    pub expires_at: NaiveDateTime,
    pub last_used_at: Option<NaiveDateTime>,
    pub revoked_at: Option<NaiveDateTime>,
}

impl ApiKey {
    fn from_row(r: &sqlx::sqlite::SqliteRow) -> Option<Self> {
        let ts = |col: &str| r.try_get::<Option<String>, _>(col).ok().flatten().and_then(|s| time::from_db(&s));
        Some(Self {
            id: r.try_get("id").ok()?,
            secret_hash: r.try_get("secret_hash").ok()?,
            token_encrypted: r.try_get("token_encrypted").ok()?,
            user_id: uuid_from_db(&r.try_get::<String, _>("user_id").ok()?)?,
            created_by_id: uuid_from_db(&r.try_get::<String, _>("created_by_id").ok()?)?,
            label: r.try_get("label").ok()?,
            created_at: ts("created_at")?,
            expires_at: ts("expires_at")?,
            last_used_at: ts("last_used_at"),
            revoked_at: ts("revoked_at"),
        })
    }

    /// `ApiKeyPublic` (pydantic serialisation of naive datetimes).
    #[must_use]
    pub fn public(&self) -> Value {
        let iso = |t: Option<NaiveDateTime>| t.map(time::isoformat);
        json!({
            "id": self.id,
            "user_id": self.user_id.hyphenated().to_string(),
            "created_by_id": self.created_by_id.hyphenated().to_string(),
            "label": self.label,
            "created_at": time::isoformat(self.created_at),
            "expires_at": time::isoformat(self.expires_at),
            "last_used_at": iso(self.last_used_at),
            "revoked_at": iso(self.revoked_at),
        })
    }
}

fn fernet(secret: &str) -> fernet::Fernet {
    let key = URL_SAFE.encode(Sha256::digest(secret.as_bytes()));
    fernet::Fernet::new(&key).expect("32-byte key")
}

/// Whether `token` looks like a key of ours, or of before the new name.
#[must_use]
pub fn is_key(token: &str) -> bool {
    [PREFIX, crate::upstream::API_KEY_PREFIX].iter().any(|p| token.starts_with(p))
}

/// `(id, secret)` of a well-formed token.
#[must_use]
pub fn parse(token: &str) -> Option<(&str, &str)> {
    let (id, secret) = token.strip_prefix(PREFIX).or_else(|| token.strip_prefix(crate::upstream::API_KEY_PREFIX))?.split_once('.')?;
    let hex16 = id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (hex16 && secret.len() >= 32).then_some((id, secret))
}

pub async fn get(db: &Db, id: &str) -> sqlx::Result<Option<ApiKey>> {
    let row = sqlx::query("SELECT * FROM api_keys WHERE id = ?").bind(id).fetch_optional(db).await?;
    Ok(row.as_ref().and_then(ApiKey::from_row))
}

pub async fn list(db: &Db) -> sqlx::Result<Vec<ApiKey>> {
    let rows = sqlx::query("SELECT * FROM api_keys ORDER BY created_at DESC").fetch_all(db).await?;
    Ok(rows.iter().filter_map(ApiKey::from_row).collect())
}

/// Create a key; returns the row and the plaintext token (shown once).
pub async fn issue(
    db: &Db,
    auth_secret: &str,
    user_id: uuid::Uuid,
    created_by: uuid::Uuid,
    label: &str,
    expiry_days: i64,
) -> anyhow::Result<(ApiKey, String)> {
    let mut id_bytes = [0u8; 8];
    rand::fill(&mut id_bytes);
    let id = crate::db::hex(&id_bytes);
    let mut secret_bytes = [0u8; 40];
    rand::fill(&mut secret_bytes);
    let secret = URL_SAFE_NO_PAD.encode(secret_bytes);
    let token = format!("{PREFIX}{id}.{secret}");
    let label = if label.trim().is_empty() { "API client" } else { label.trim() };
    let secret_hash = password::hash_in_turn(secret).await?;
    let now = time::now();
    // The old stack computed expiry from a separate clock read just before the insert.
    let expires = now + chrono::Duration::days(expiry_days);
    sqlx::query(
        "INSERT INTO api_keys (id, secret_hash, token_encrypted, user_id, created_by_id, label, created_at, expires_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(&secret_hash)
    .bind(fernet(auth_secret).encrypt(token.as_bytes()))
    .bind(uuid_db(user_id))
    .bind(uuid_db(created_by))
    .bind(label)
    .bind(time::to_db(now))
    .bind(time::to_db(expires))
    .execute(db)
    .await?;
    let key = get(db, &id).await?.ok_or_else(|| anyhow::anyhow!("api key vanished after insert"))?;
    Ok((key, token))
}

/// Decrypt the stored token for an admin "reveal".
#[must_use]
pub fn reveal(key: &ApiKey, auth_secret: &str) -> Option<String> {
    let bytes = fernet(auth_secret).decrypt(key.token_encrypted.as_deref()?).ok()?;
    let token = String::from_utf8(bytes).ok()?;
    (parse(&token)?.0 == key.id).then_some(token)
}

pub async fn revoke(db: &Db, id: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE api_keys SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL")
        .bind(time::to_db(time::now()))
        .bind(id)
        .execute(db)
        .await?;
    Ok(())
}

/// The key's id and owner when `token` is a valid, live key; records use.
pub async fn verify(db: &Db, token: &str) -> anyhow::Result<Option<(String, uuid::Uuid)>> {
    let Some((id, secret)) = parse(token) else { return Ok(None) };
    let Some(key) = get(db, id).await? else { return Ok(None) };
    let now = time::now();
    if key.revoked_at.is_some() || key.expires_at <= now {
        return Ok(None);
    }
    let (ok, replacement) = password::verify_key_in_turn(secret.to_owned(), key.secret_hash.clone()).await?;
    if !ok {
        return Ok(None);
    }
    sqlx::query("UPDATE api_keys SET last_used_at = ?, secret_hash = COALESCE(?, secret_hash) WHERE id = ?")
        .bind(time::to_db(now))
        .bind(replacement)
        .bind(&key.id)
        .execute(db)
        .await?;
    Ok(Some((key.id, key.user_id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tokens() {
        let t = format!("{PREFIX}0123456789abcdef.{}", "x".repeat(32));
        let older = t.replace(PREFIX, crate::upstream::API_KEY_PREFIX);
        assert_eq!(parse(&older), parse(&t));
        assert_eq!(parse(&t).map(|p| p.0), Some("0123456789abcdef"));
        assert!(parse("sk-kinora-XYZ.short").is_none());
        assert!(parse("pk_invalid").is_none());
    }

    #[test]
    fn fernet_matches_python_key_derivation() {
        let f = fernet("secret");
        let tok = f.encrypt(b"hello");
        assert!(tok.starts_with("gAAAAA"));
        assert_eq!(f.decrypt(&tok).expect("decrypt"), b"hello");
    }
}
