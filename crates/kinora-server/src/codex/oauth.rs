//! ChatGPT (Codex) OAuth: PKCE, the authorization URL, JWT profile claims,
//! pasted-redirect parsing, and the token endpoint
//! (`utils/oauth/openai_codex.py`, `utils/oauth/pkce.py`).

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::outbound;

pub const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
pub const AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
pub const TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub const REDIRECT_URI: &str = "http://localhost:1455/auth/callback";
pub const SCOPE: &str = "openid profile email offline_access";
pub const JWT_CLAIM_PATH: &str = "https://api.openai.com/auth";
const PROFILE_CLAIM_PATH: &str = "https://api.openai.com/profile";
const TOKEN_TIMEOUT: Duration = Duration::from_secs(30);

/// Tokens from a successful exchange or refresh.
#[derive(Debug, Clone)]
pub struct TokenSuccess {
    pub access: String,
    pub refresh: String,
    /// Unix milliseconds when the access token expires.
    pub expires: i64,
    pub id_token: Option<String>,
}

/// `TokenSuccess | TokenFailure`.
pub type TokenResult = Result<TokenSuccess, String>;

#[derive(Debug, Clone)]
pub struct AuthorizationFlow {
    pub verifier: String,
    pub state: String,
    pub url: String,
}

/// What the JWTs say about the account.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountProfile {
    pub account_id: Option<String>,
    pub username: Option<String>,
    pub email: Option<String>,
    pub is_pro: Option<bool>,
}

/// PKCE `(verifier, challenge)` (S256, base64url without padding).
#[must_use]
pub fn generate_pkce() -> (String, String) {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    (verifier.clone(), pkce_challenge(&verifier))
}

#[must_use]
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The payload of a JWT, unverified (`_decode_jwt_payload`).
#[must_use]
pub fn decode_jwt_payload(token: &str) -> Option<Map<String, Value>> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut b64 = parts[1].to_owned();
    let pad = 4 - b64.len() % 4;
    if pad != 4 {
        b64.push_str(&"=".repeat(pad));
    }
    let bytes = URL_SAFE.decode(b64.as_bytes()).ok()?;
    match serde_json::from_slice(&bytes).ok()? {
        Value::Object(m) => Some(m),
        _ => None,
    }
}

fn non_empty(v: Option<&Value>) -> Option<String> {
    let s = v?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

fn object<'a>(m: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    m.get(key).and_then(Value::as_object)
}

/// The ChatGPT account id in an access token.
#[must_use]
pub fn get_account_id(access_token: &str) -> Option<String> {
    let payload = decode_jwt_payload(access_token)?;
    let id = object(&payload, JWT_CLAIM_PATH)?.get("chatgpt_account_id")?.as_str()?;
    (!id.is_empty()).then(|| id.to_owned())
}

/// `get_account_profile`: the exact observed claim paths of the access and
/// id tokens.
#[must_use]
pub fn get_account_profile(access_token: &str, id_token: Option<&str>) -> AccountProfile {
    let empty = Map::new();
    let access = decode_jwt_payload(access_token).unwrap_or_default();
    let access_auth = object(&access, JWT_CLAIM_PATH).unwrap_or(&empty);
    let access_profile = object(&access, PROFILE_CLAIM_PATH).unwrap_or(&empty);
    let id = id_token.filter(|t| !t.is_empty()).and_then(decode_jwt_payload).unwrap_or_default();
    let id_auth = object(&id, JWT_CLAIM_PATH).unwrap_or(&empty);

    let account_id = non_empty(access_auth.get("chatgpt_account_id")).or_else(|| non_empty(id_auth.get("chatgpt_account_id")));
    let username = non_empty(id.get("name"));
    let email = non_empty(access_profile.get("email")).or_else(|| non_empty(id.get("email")));
    let plan = non_empty(access_auth.get("chatgpt_plan_type")).or_else(|| non_empty(id_auth.get("chatgpt_plan_type")));
    let is_pro = plan.map(|p| p.trim().to_lowercase() != "free");
    AccountProfile { account_id, username, email, is_pro }
}

/// A fresh PKCE verifier, state and the authorization URL.
#[must_use]
pub fn create_authorization_flow(originator: &str) -> AuthorizationFlow {
    let (verifier, challenge) = generate_pkce();
    let state = crate::db::hex(&rand::random::<[u8; 16]>());
    let url = authorization_url(&challenge, &state, originator);
    AuthorizationFlow { verifier, state, url }
}

#[must_use]
pub fn authorization_url(challenge: &str, state: &str, originator: &str) -> String {
    let params = [
        ("response_type", "code"),
        ("client_id", CLIENT_ID),
        ("redirect_uri", REDIRECT_URI),
        ("scope", SCOPE),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
        ("id_token_add_organizations", "true"),
        ("codex_cli_simplified_flow", "true"),
        ("originator", originator),
    ];
    format!("{AUTHORIZE_URL}?{}", urlencode(&params))
}

/// Python's `urlencode` (`quote_plus`: unreserved `A-Za-z0-9_.-~`, space → `+`).
#[must_use]
pub fn urlencode(params: &[(&str, &str)]) -> String {
    fn quote_plus(s: &str) -> String {
        let mut out = String::with_capacity(s.len());
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => out.push(b as char),
                b' ' => out.push('+'),
                _ => {
                    use std::fmt::Write as _;
                    let _ = write!(out, "%{b:02X}");
                }
            }
        }
        out
    }
    params.iter().map(|(k, v)| format!("{}={}", quote_plus(k), quote_plus(v))).collect::<Vec<_>>().join("&")
}

/// `parse_qs` (blank values dropped, `+` as space), first value per key.
fn parse_qs_first(query: &str, keys: &[&str]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for pair in query.split(['&', ';']) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let decode = |s: &str| percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().into_owned();
        let (k, v) = (decode(k), decode(v));
        if v.is_empty() || !keys.contains(&k.as_str()) || out.iter().any(|(ek, _)| *ek == k) {
            continue;
        }
        out.push((k, v));
    }
    out
}

/// Code and state from a pasted value (`parse_authorization_input`): a
/// redirect URL, `code#state`, a query string or a bare code.
#[must_use]
pub fn parse_authorization_input(raw: &str) -> (Option<String>, Option<String>) {
    let value = raw.trim();
    if value.is_empty() {
        return (None, None);
    }
    let pick = |pairs: Vec<(String, String)>| {
        let get = |k: &str| pairs.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
        (get("code"), get("state"))
    };
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let no_frag = value.split('#').next().unwrap_or(value);
        let query = no_frag.split_once('?').map_or("", |(_, q)| q);
        return pick(parse_qs_first(query, &["code", "state"]));
    }
    if let Some((code, state)) = value.split_once('#') {
        return (Some(code.to_owned()), Some(state.to_owned()));
    }
    if value.contains("code=") {
        return pick(parse_qs_first(value, &["code", "state"]));
    }
    (Some(value.to_owned()), None)
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

async fn token_request(http: &reqwest::Client, form: &[(&str, &str)], missing: &str) -> TokenResult {
    let response = http
        .post(outbound::url(TOKEN_URL).as_ref())
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(urlencode(form))
        .timeout(TOKEN_TIMEOUT)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = response.status();
    let text = response.text().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        let snippet: String = text.chars().take(200).collect();
        return Err(format!("HTTP {}: {snippet}", status.as_u16()));
    }
    let body: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let Some(obj) = body.as_object() else { return Err("Token response is not an object".into()) };
    let str_of = |k: &str| obj.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let expires_in = obj.get("expires_in").filter(|v| v.is_number()).and_then(Value::as_f64);
    let (Some(access), Some(refresh), Some(expires_in)) = (str_of("access_token"), str_of("refresh_token"), expires_in) else {
        let keys: Vec<String> = obj.keys().map(|k| format!("'{k}'")).collect();
        return Err(format!("{missing}: [{}]", keys.join(", ")));
    };
    #[allow(clippy::cast_possible_truncation)]
    let expires = now_ms() + (expires_in.trunc() as i64) * 1000;
    let id_token = obj.get("id_token").and_then(Value::as_str).map(str::to_owned);
    Ok(TokenSuccess { access, refresh, expires, id_token })
}

/// Exchange an authorization code for tokens.
pub async fn exchange_authorization_code(http: &reqwest::Client, code: &str, verifier: &str) -> TokenResult {
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", CLIENT_ID),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", REDIRECT_URI),
    ];
    token_request(http, &form, "Token response missing fields").await
}

/// A new access token from a refresh token (the id token is not kept).
pub async fn refresh_access_token(http: &reqwest::Client, refresh_token: &str) -> TokenResult {
    let form = [("grant_type", "refresh_token"), ("refresh_token", refresh_token), ("client_id", CLIENT_ID)];
    token_request(http, &form, "Token refresh response missing fields").await.map(|t| TokenSuccess { id_token: None, ..t })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tokens from parity/mock/ext-routes.json.
    const ACCESS: &str = "eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0.eyJleHAiOjQxMDI0NDQ4MDAsImh0dHBzOi8vYXBpLm9wZW5haS5jb20vYXV0aCI6eyJjaGF0Z3B0X2FjY291bnRfaWQiOiJhY2N0X3Bhcml0eSIsImNoYXRncHRfcGxhbl90eXBlIjoicGx1cyJ9LCJodHRwczovL2FwaS5vcGVuYWkuY29tL3Byb2ZpbGUiOnsiZW1haWwiOiJjb2RleC11c2VyQGV4YW1wbGUuY29tIn19.sig";
    const ID: &str = "eyJhbGciOiJub25lIiwidHlwIjoiSldUIn0.eyJleHAiOjQxMDI0NDQ4MDAsIm5hbWUiOiJQYXJpdHkgVXNlciIsImVtYWlsIjoiY29kZXgtdXNlckBleGFtcGxlLmNvbSIsImh0dHBzOi8vYXBpLm9wZW5haS5jb20vYXV0aCI6eyJjaGF0Z3B0X2FjY291bnRfaWQiOiJhY2N0X3Bhcml0eSIsImNoYXRncHRfcGxhbl90eXBlIjoicGx1cyJ9fQ.sig";

    #[test]
    fn profile_from_tokens() {
        let p = get_account_profile(ACCESS, Some(ID));
        assert_eq!(p.account_id.as_deref(), Some("acct_parity"));
        assert_eq!(p.username.as_deref(), Some("Parity User"));
        assert_eq!(p.email.as_deref(), Some("codex-user@example.com"));
        assert_eq!(p.is_pro, Some(true));
        let p = get_account_profile(ACCESS, None);
        assert_eq!(p.username, None);
        assert_eq!(get_account_id(ACCESS).as_deref(), Some("acct_parity"));
        assert_eq!(get_account_profile("garbage", None), AccountProfile::default());
    }

    #[test]
    fn pkce_is_s256() {
        // RFC 7636 appendix B.
        assert_eq!(pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let (v, c) = generate_pkce();
        assert_eq!(v.len(), 43);
        assert_eq!(c, pkce_challenge(&v));
    }

    #[test]
    fn parses_pasted_input() {
        let p = |s| parse_authorization_input(s);
        assert_eq!(p("http://localhost:1455/auth/callback?code=c1&state=s1"), (Some("c1".into()), Some("s1".into())));
        assert_eq!(p("http://localhost:1455/auth/callback?state=s1"), (None, Some("s1".into())));
        assert_eq!(p("c2#s2"), (Some("c2".into()), Some("s2".into())));
        assert_eq!(p("code=c3&state="), (Some("c3".into()), None));
        assert_eq!(p("  bare "), (Some("bare".into()), None));
        assert_eq!(p("   "), (None, None));
    }

    #[test]
    fn matches_python_fixture() {
        // tools/ported/make_fixtures.py: the Python helpers on the same inputs.
        let f: Value = serde_json::from_str(include_str!("../../tests/fixtures/codex_oauth.json")).expect("fixture");
        for case in f["profiles"].as_array().expect("profiles") {
            let p = get_account_profile(case["access"].as_str().unwrap_or_default(), case["id_token"].as_str());
            let e = &case["expected"];
            assert_eq!(p.account_id.as_deref(), e["account_id"].as_str());
            assert_eq!(p.username.as_deref(), e["username"].as_str());
            assert_eq!(p.email.as_deref(), e["email"].as_str());
            assert_eq!(p.is_pro, e["is_pro"].as_bool());
        }
        for case in f["parse"].as_array().expect("parse") {
            let (code, state) = parse_authorization_input(case["input"].as_str().unwrap_or_default());
            assert_eq!(code.as_deref(), case["expected"]["code"].as_str(), "{}", case["input"]);
            assert_eq!(state.as_deref(), case["expected"]["state"].as_str(), "{}", case["input"]);
        }
        let u = &f["url"];
        let s = |k: &str| u[k].as_str().unwrap_or_default();
        assert_eq!(authorization_url(s("challenge"), s("state"), s("originator")), s("expected"));
    }

    #[test]
    fn authorization_url_matches_urlencode() {
        let url = authorization_url("CH", "st", "pi");
        assert_eq!(
            url,
            "https://auth.openai.com/oauth/authorize?response_type=code&client_id=app_EMoamEEZ73f0CkXaXp7hrann&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback&scope=openid+profile+email+offline_access&code_challenge=CH&code_challenge_method=S256&state=st&id_token_add_organizations=true&codex_cli_simplified_flow=true&originator=pi"
        );
    }
}
