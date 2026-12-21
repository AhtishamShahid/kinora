//! Accounts, sessions and API keys.

pub mod api_keys;
pub mod password;
pub mod principal;

use std::path::Path;

use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::user_config;

pub const SESSION_COOKIE: &str = "presenton_session";
pub const SESSION_TTL_SECONDS: i64 = 60 * 60 * 24 * 30;
const AUDIENCE: &str = "fastapi-users:auth";

fn random_b64url(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    rand::fill(bytes.as_mut_slice());
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The deployment signing secret (`AUTH_SECRET_KEY` in `userConfig.json`),
/// created on first use. Shared with the old stack, so sessions survive.
pub fn get_or_create_secret(config_path: &Path) -> Result<String> {
    if let Some(Value::String(s)) = user_config::read(config_path).get("AUTH_SECRET_KEY")
        && !s.is_empty()
    {
        return Ok(s.clone());
    }
    let mut created = String::new();
    user_config::update(config_path, |mut c| {
        match c.get("AUTH_SECRET_KEY") {
            Some(Value::String(s)) if !s.is_empty() => created.clone_from(s),
            _ => {
                created = random_b64url(32);
                c.insert("AUTH_SECRET_KEY".into(), Value::String(created.clone()));
            }
        }
        c
    })?;
    Ok(created)
}

/// Keep the recovery copy of the primary admin credential in `userConfig.json`.
pub fn persist_admin_credentials(config_path: &Path, username: &str, password_hash: &str) -> Result<()> {
    user_config::update(config_path, |mut c| {
        c.insert("AUTH_USERNAME".into(), Value::String(username.trim().to_owned()));
        c.insert("AUTH_PASSWORD_HASH".into(), Value::String(password_hash.to_owned()));
        if c.get("AUTH_SECRET_KEY").and_then(Value::as_str).is_none_or(str::is_empty) {
            c.insert("AUTH_SECRET_KEY".into(), Value::String(random_b64url(32)));
        }
        c
    })?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Claims {
    sub: String,
    av: i64,
    aud: Vec<String>,
    exp: i64,
}

/// FastAPI Users JWT: HS256, `{sub, av, aud: ["fastapi-users:auth"], exp}`.
pub fn write_session_token(secret: &str, user_id: uuid::Uuid, auth_version: i64, ttl_seconds: i64) -> Result<String> {
    let claims = Claims {
        sub: user_id.hyphenated().to_string(),
        av: auth_version,
        aud: vec![AUDIENCE.into()],
        exp: chrono::Utc::now().timestamp() + ttl_seconds,
    };
    Ok(jsonwebtoken::encode(&Header::new(Algorithm::HS256), &claims, &EncodingKey::from_secret(secret.as_bytes())?)?)
}

/// `(user_id, auth_version)` from a valid, unexpired session token.
#[must_use]
pub fn read_session_token(secret: &str, token: &str) -> Option<(uuid::Uuid, i64)> {
    let mut v = Validation::new(Algorithm::HS256);
    v.set_audience(&[AUDIENCE]);
    v.leeway = 0;
    let key = DecodingKey::from_secret(secret.as_bytes()).ok()?;
    let data = jsonwebtoken::decode::<Value>(token, &key, &v).ok()?;
    let user = uuid::Uuid::parse_str(data.claims.get("sub")?.as_str()?).ok()?;
    let av = data.claims.get("av")?.as_i64()?;
    Some((user, av))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_token_round_trip() {
        let id = uuid::Uuid::new_v4();
        let t = write_session_token("s3cret", id, 2, 60).expect("encode");
        assert_eq!(read_session_token("s3cret", &t), Some((id, 2)));
        assert_eq!(read_session_token("other", &t), None);
        let expired = write_session_token("s3cret", id, 2, -10).expect("encode");
        assert_eq!(read_session_token("s3cret", &expired), None);
    }

    #[test]
    fn secret_is_created_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let p = dir.path().join("userConfig.json");
        let a = get_or_create_secret(&p).expect("create");
        assert_eq!(a.len(), 43);
        assert_eq!(get_or_create_secret(&p).expect("read"), a);
    }
}
