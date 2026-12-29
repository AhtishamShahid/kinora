//! Accounts, sessions and API keys.

pub mod admin;
pub mod api_keys;
pub mod desktop;
pub mod guard;
pub mod password;
pub mod principal;

use std::path::Path;

use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;

use crate::user_config;

pub const SESSION_COOKIE: &str = "kinora_session";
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

/// Keep the recovery copy of the primary admin credential in `userConfig.json`. A new secret ends all sessions.
pub fn persist_admin_credentials(config_path: &Path, username: &str, password_hash: &str, new_secret: bool) -> Result<()> {
    user_config::update(config_path, |mut c| {
        c.insert("AUTH_USERNAME".into(), Value::String(username.trim().to_owned()));
        c.insert("AUTH_PASSWORD_HASH".into(), Value::String(password_hash.to_owned()));
        if new_secret || c.get("AUTH_SECRET_KEY").and_then(Value::as_str).is_none_or(str::is_empty) {
            c.insert("AUTH_SECRET_KEY".into(), Value::String(random_b64url(32)));
        }
        c
    })?;
    Ok(())
}

fn session_mac(secret: &str, signed: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC takes keys of any length");
    mac.update(signed.as_bytes());
    mac
}

/// FastAPI Users JWT: HS256, `{sub, av, aud: ["fastapi-users:auth"], exp}`.
#[must_use]
pub fn write_session_token(secret: &str, user_id: uuid::Uuid, auth_version: i64, ttl_seconds: i64) -> String {
    let claims = json!({
        "sub": user_id.hyphenated().to_string(),
        "av": auth_version,
        "aud": [AUDIENCE],
        "exp": chrono::Utc::now().timestamp() + ttl_seconds,
    });
    let signed = format!("{}.{}", URL_SAFE_NO_PAD.encode(r#"{"typ":"JWT","alg":"HS256"}"#), URL_SAFE_NO_PAD.encode(claims.to_string()));
    let signature = URL_SAFE_NO_PAD.encode(session_mac(secret, &signed).finalize().into_bytes());
    format!("{signed}.{signature}")
}

/// `(user_id, auth_version)` from a valid, unexpired session token.
#[must_use]
pub fn read_session_token(secret: &str, token: &str) -> Option<(uuid::Uuid, i64)> {
    let part = |b64: &str| serde_json::from_slice::<Value>(&URL_SAFE_NO_PAD.decode(b64).ok()?).ok();
    let (signed, signature) = token.rsplit_once('.')?;
    let (header, claims) = signed.split_once('.')?;
    session_mac(secret, signed).verify_slice(&URL_SAFE_NO_PAD.decode(signature).ok()?).ok()?;
    // The only algorithm accepted, whatever the token names; `crit` extensions are not understood.
    let header = part(header)?;
    if header.get("alg")? != "HS256" || header.get("crit").is_some() {
        return None;
    }
    let claims = part(claims)?;
    let for_us = match claims.get("aud")? {
        Value::Array(audiences) => audiences.iter().any(|a| a == AUDIENCE),
        audience => audience == AUDIENCE,
    };
    if !for_us || claims.get("exp")?.as_i64()? <= chrono::Utc::now().timestamp() {
        return None;
    }
    let user = uuid::Uuid::parse_str(claims.get("sub")?.as_str()?).ok()?;
    Some((user, claims.get("av")?.as_i64()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_token_round_trip() {
        let id = uuid::Uuid::new_v4();
        let t = write_session_token("s3cret", id, 2, 60);
        assert_eq!(read_session_token("s3cret", &t), Some((id, 2)));
        assert_eq!(read_session_token("other", &t), None);
        let expired = write_session_token("s3cret", id, 2, -10);
        assert_eq!(read_session_token("s3cret", &expired), None);
    }

    /// Tokens made by PyJWT (`tools/auth/gen_jwt.py`): sessions survive the move to this server.
    #[test]
    fn session_tokens_of_the_old_stack() {
        let fx: Value = serde_json::from_str(include_str!("../../tests/fixtures/session_tokens.json")).expect("fixture");
        let secret = fx["secret"].as_str().expect("secret");
        let expected = (uuid::Uuid::parse_str(fx["user"].as_str().expect("user")).expect("uuid"), 3);
        for (name, token) in fx["tokens"].as_object().expect("tokens") {
            let want = name.starts_with("valid").then_some(expected);
            assert_eq!(read_session_token(secret, token.as_str().expect("token")), want, "{name}");
        }
        assert_eq!(read_session_token(secret, ""), None);
        // The bytes earlier versions of this server issued.
        let ours = write_session_token(secret, expected.0, 3, 60);
        assert!(ours.starts_with("eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9."));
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
