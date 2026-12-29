//! Password hashing compatible with FastAPI Users (`pwdlib` Argon2id with
//! argon2-cffi defaults) and the pre-multi-user `pbkdf2_sha256$` format.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use tokio::sync::Semaphore;

/// Each hash takes 64 MB while it is computed, so only a few may be at once; the others wait.
/// API keys have their own turns: a flood of sign-ins, which needs no account, does not stop them.
static PASSWORDS: Semaphore = Semaphore::const_new(2);
static API_KEYS: Semaphore = Semaphore::const_new(2);

/// Runs `work` on its own thread when it is its turn. The turn lasts until `work` is done, also if
/// the caller has gone.
async fn in_turn<T: Send + 'static>(turns: &'static Semaphore, work: impl FnOnce() -> T + Send + 'static) -> anyhow::Result<T> {
    let turn = turns.acquire().await?;
    Ok(tokio::task::spawn_blocking(move || {
        let _turn = turn;
        work()
    })
    .await?)
}

/// [`hash`], in turn.
pub async fn hash_in_turn(password: String) -> anyhow::Result<String> {
    in_turn(&PASSWORDS, move || hash(&password)).await
}

/// [`verify_and_update`], in turn.
pub async fn verify_in_turn(password: String, stored: String) -> anyhow::Result<(bool, Option<String>)> {
    in_turn(&PASSWORDS, move || verify_and_update(&password, &stored)).await
}

/// [`verify_and_update`] for the secret of an API key.
pub async fn verify_key_in_turn(secret: String, stored: String) -> anyhow::Result<(bool, Option<String>)> {
    in_turn(&API_KEYS, move || verify_and_update(&secret, &stored)).await
}

fn argon2() -> Argon2<'static> {
    // argon2-cffi defaults: m=64 MiB, t=3, p=4, 32-byte hash.
    let params = Params::new(65536, 3, 4, Some(32)).expect("static argon2 params");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Hash a password (`$argon2id$v=19$m=65536,t=3,p=4$...`).
fn hash(password: &str) -> String {
    let mut salt = [0u8; 16];
    rand::fill(&mut salt);
    let salt = SaltString::encode_b64(&salt).expect("16-byte salt");
    argon2().hash_password(password.as_bytes(), &salt).expect("argon2 hashing").to_string()
}

/// Verify; the second value is a replacement hash when the stored one should
/// be upgraded (legacy pbkdf2, or argon2 with other parameters).
fn verify_and_update(password: &str, stored: &str) -> (bool, Option<String>) {
    if stored.starts_with("pbkdf2_sha256$") {
        let ok = verify_legacy_pbkdf2(password, stored);
        return (ok, ok.then(|| hash(password)));
    }
    let Ok(parsed) = PasswordHash::new(stored) else {
        return (false, None);
    };
    if Argon2::default().verify_password(password.as_bytes(), &parsed).is_err() {
        return (false, None);
    }
    let current = parsed.algorithm.as_str() == "argon2id"
        && Params::try_from(&parsed).is_ok_and(|p| p.m_cost() == 65536 && p.t_cost() == 3 && p.p_cost() == 4);
    (true, (!current).then(|| hash(password)))
}

fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok()
}

/// `pbkdf2_sha256$<iterations>$<salt b64url>$<digest b64url>`.
#[must_use]
pub fn verify_legacy_pbkdf2(password: &str, encoded: &str) -> bool {
    let parts: Vec<&str> = encoded.split('$').collect();
    let [alg, iterations, salt, digest] = parts.as_slice() else { return false };
    if *alg != "pbkdf2_sha256" {
        return false;
    }
    let (Ok(iterations), Some(salt), Some(expected)) = (iterations.parse::<u32>(), b64url_decode(salt), b64url_decode(digest))
    else {
        return false;
    };
    let mut actual = vec![0u8; expected.len()];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), &salt, iterations, &mut actual);
    constant_eq(&actual, &expected)
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_hashes_made_by_the_old_stack() {
        // Created by the old stack for "admin-password-1".
        let stored = "$argon2id$v=19$m=65536,t=3,p=4$+HbuoaLlntD8szeGVpjVAQ$CPWyOZKjYkg5iWoDzK2ix2ThwRrBrNeD+FYf6C06LGs";
        assert_eq!(verify_and_update("admin-password-1", stored), (true, None));
        assert!(!verify_and_update("wrong", stored).0);
    }

    #[test]
    fn round_trip_and_legacy_upgrade() {
        let h = hash("secret-pass");
        assert!(h.starts_with("$argon2id$v=19$m=65536,t=3,p=4$"));
        assert_eq!(verify_and_update("secret-pass", &h), (true, None));

        let salt = b"0123456789abcdef";
        let mut digest = [0u8; 32];
        pbkdf2::pbkdf2_hmac::<sha2::Sha256>(b"old-pass", salt, 1000, &mut digest);
        let legacy = format!("pbkdf2_sha256$1000${}${}", URL_SAFE_NO_PAD.encode(salt), URL_SAFE_NO_PAD.encode(digest));
        let (ok, upgraded) = verify_and_update("old-pass", &legacy);
        assert!(ok);
        assert!(upgraded.is_some_and(|u| u.starts_with("$argon2id$")));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn few_at_once() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static TURNS: Semaphore = Semaphore::const_new(2);
        static NOW: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        let work = || {
            MOST.fetch_max(NOW.fetch_add(1, SeqCst) + 1, SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(20));
            NOW.fetch_sub(1, SeqCst);
        };
        // Callers that give up at once leave their work running.
        for _ in 0..4 {
            let _ = tokio::time::timeout(std::time::Duration::from_millis(1), in_turn(&TURNS, work)).await;
        }
        futures::future::join_all((0..8).map(|_| in_turn(&TURNS, work))).await;
        assert_eq!(MOST.load(SeqCst), 2);
    }
}
