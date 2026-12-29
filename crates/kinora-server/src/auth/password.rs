//! Password hashing compatible with FastAPI Users (`pwdlib` Argon2id with
//! argon2-cffi defaults) and the pre-multi-user `pbkdf2_sha256$` format.

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

fn argon2() -> Argon2<'static> {
    // argon2-cffi defaults: m=64 MiB, t=3, p=4, 32-byte hash.
    let params = Params::new(65536, 3, 4, Some(32)).expect("static argon2 params");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Hash a password (`$argon2id$v=19$m=65536,t=3,p=4$...`).
#[must_use]
pub fn hash(password: &str) -> String {
    let mut salt = [0u8; 16];
    rand::fill(&mut salt);
    let salt = SaltString::encode_b64(&salt).expect("16-byte salt");
    argon2().hash_password(password.as_bytes(), &salt).expect("argon2 hashing").to_string()
}

/// Verify; the second value is a replacement hash when the stored one should
/// be upgraded (legacy pbkdf2, or argon2 with other parameters).
#[must_use]
pub fn verify_and_update(password: &str, stored: &str) -> (bool, Option<String>) {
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
}
