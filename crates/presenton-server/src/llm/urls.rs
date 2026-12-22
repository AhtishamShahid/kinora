//! URL checks shared by the provider-discovery endpoints: a port of the
//! parts of Python's `urllib.parse.urlsplit`/`unquote`, yarl's URL
//! canonicalisation and the discovery URL allow-list regex.

use std::sync::OnceLock;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use regex::Regex;

/// `urllib.parse.urlsplit` result.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SplitUrl {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

/// `ValueError` raised by `urlsplit` or its accessors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidUrl;

fn is_scheme_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')
}

/// `urlsplit(url)` (Python 3.12 semantics).
pub fn urlsplit(url: &str) -> Result<SplitUrl, InvalidUrl> {
    let url = url.trim_start_matches(|c: char| c <= ' ');
    let cleaned: String = url.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut rest = cleaned.as_str();
    let mut out = SplitUrl::default();
    if let Some(i) = rest.find(':')
        && i > 0
        && rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && rest[..i].chars().all(is_scheme_char)
    {
        out.scheme = rest[..i].to_lowercase();
        rest = &rest[i + 1..];
    }
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let netloc = &after[..end];
        rest = &after[end..];
        let (open, close) = (netloc.contains('['), netloc.contains(']'));
        if open != close {
            return Err(InvalidUrl);
        }
        if open && close {
            // `_check_bracketed_netloc`: the bracketed part must be an IPv6 (or IPvFuture) address.
            let host = netloc.rsplit('@').next().unwrap_or("");
            let inner = host.split_once('[').and_then(|(_, b)| b.split_once(']')).map_or("", |(h, _)| h);
            let addr = inner.split('%').next().unwrap_or("");
            if !(addr.parse::<std::net::Ipv6Addr>().is_ok() || addr.starts_with('v')) {
                return Err(InvalidUrl);
            }
        }
        netloc.clone_into(&mut out.netloc);
    }
    if let Some((before, frag)) = rest.split_once('#') {
        frag.clone_into(&mut out.fragment);
        rest = before;
    }
    if let Some((before, query)) = rest.split_once('?') {
        query.clone_into(&mut out.query);
        rest = before;
    }
    rest.clone_into(&mut out.path);
    Ok(out)
}

impl SplitUrl {
    fn hostinfo(&self) -> &str {
        self.netloc.rsplit_once('@').map_or(self.netloc.as_str(), |(_, h)| h)
    }

    /// `.hostname` (lowercased; `None` when empty).
    #[must_use]
    pub fn hostname(&self) -> Option<String> {
        let hostinfo = self.hostinfo();
        let host = match hostinfo.split_once('[') {
            Some((_, bracketed)) => bracketed.split_once(']').map_or(bracketed, |(h, _)| h),
            None => hostinfo.split_once(':').map_or(hostinfo, |(h, _)| h),
        };
        if host.is_empty() {
            return None;
        }
        Some(match host.split_once('%') {
            Some((h, zone)) => format!("{}%{zone}", h.to_lowercase()),
            None => host.to_lowercase(),
        })
    }

    /// `.port` (`Err` for a non-numeric or out-of-range port).
    pub fn port(&self) -> Result<Option<u16>, InvalidUrl> {
        let hostinfo = self.hostinfo();
        let port = match hostinfo.split_once('[') {
            Some((_, bracketed)) => bracketed.split_once(']').map_or("", |(_, p)| p).split_once(':').map_or("", |(_, p)| p),
            None => hostinfo.split_once(':').map_or("", |(_, p)| p),
        };
        if port.is_empty() {
            return Ok(None);
        }
        if !port.chars().all(|c| c.is_ascii_digit()) {
            return Err(InvalidUrl);
        }
        port.parse::<u32>().ok().and_then(|p| u16::try_from(p).ok()).map(Some).ok_or(InvalidUrl)
    }

    /// `.username is not None` (any userinfo present).
    #[must_use]
    pub fn has_userinfo(&self) -> bool {
        self.netloc.contains('@')
    }

    /// `.password is not None`.
    #[must_use]
    pub fn has_password(&self) -> bool {
        self.netloc.rsplit_once('@').is_some_and(|(u, _)| u.contains(':'))
    }
}

/// `urllib.parse.unquote` (invalid UTF-8 becomes U+FFFD).
#[must_use]
pub fn unquote(s: &str) -> String {
    percent_decode_str(s).decode_utf8_lossy().into_owned()
}

/// Characters `urllib.parse.quote` leaves alone besides alphanumerics.
const QUOTE_SAFE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'_').remove(b'.').remove(b'-').remove(b'~');
const QUOTE_SAFE_SLASH: &AsciiSet = &QUOTE_SAFE.remove(b'/');

/// `urllib.parse.quote(s, safe="")`.
#[must_use]
pub fn quote_component(s: &str) -> String {
    utf8_percent_encode(s, QUOTE_SAFE).to_string()
}

/// `urllib.parse.quote(s, safe="/")`.
#[must_use]
pub fn quote_path(s: &str) -> String {
    utf8_percent_encode(s, QUOTE_SAFE_SLASH).to_string()
}

/// Path characters yarl leaves unescaped.
const YARL_PATH: &AsciiSet = &QUOTE_SAFE_SLASH
    .remove(b'!')
    .remove(b'$')
    .remove(b'&')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')')
    .remove(b'*')
    .remove(b'+')
    .remove(b',')
    .remove(b';')
    .remove(b'=')
    .remove(b':')
    .remove(b'@')
    .remove(b'%');

/// `str(yarl.URL(value))` for an already validated http(s) URL without
/// query or fragment: lowercased scheme and host, requoted path.
#[must_use]
pub fn yarl_str(parts: &SplitUrl) -> String {
    let (userinfo, hostport) = match parts.netloc.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, parts.netloc.as_str()),
    };
    let hostport = match hostport.split_once('[') {
        Some(_) => hostport.to_lowercase(),
        None => match hostport.split_once(':') {
            Some((h, p)) => format!("{}:{p}", h.to_lowercase()),
            None => hostport.to_lowercase(),
        },
    };
    let netloc = match userinfo {
        Some(u) => format!("{u}@{hostport}"),
        None => hostport,
    };
    format!("{}://{netloc}{}", parts.scheme, utf8_percent_encode(&parts.path, YARL_PATH))
}

/// The allow-list every discovery base URL must match after canonicalisation.
#[must_use]
pub fn discovery_url_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(concat!(
            r"^https?://(?:[A-Za-z0-9._~!$&'()*+,;=:%-]+@)?",
            r"(?:[A-Za-z0-9._~-]+|\[[0-9A-Fa-f:.]+(?:%[A-Za-z0-9._~-]+)?\])",
            r"(?::[0-9]+)?(?:/[A-Za-z0-9._~!$&'()*+,;=:@%/-]*)?$",
        ))
        .expect("regex")
    })
}

fn has_control(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 32 || c as u32 == 127)
}

/// The shared base-URL checks of `_get_ollama_url` and
/// `_validated_model_discovery_base_url`: http(s), a host, no query or
/// fragment, a clean decoded path and a valid port. Returns the canonical
/// (yarl) form.
pub fn checked_base_url(value: &str) -> Result<String, InvalidUrl> {
    let parts = urlsplit(value)?;
    let decoded = unquote(&parts.path);
    if !matches!(parts.scheme.as_str(), "http" | "https")
        || parts.hostname().is_none()
        || !parts.query.is_empty()
        || !parts.fragment.is_empty()
        || decoded.contains(['\\', '%', '?', '#'])
        || has_control(&decoded)
        || decoded.split('/').any(|p| p == "." || p == "..")
    {
        return Err(InvalidUrl);
    }
    parts.port()?;
    Ok(yarl_str(&parts))
}

/// Raw-value checks done before parsing (control characters, backslashes).
#[must_use]
pub fn has_forbidden_chars(value: &str) -> bool {
    has_control(value) || value.contains('\\')
}

/// `_http_origin`: (scheme, lowercase host, port with the scheme default).
#[must_use]
pub fn http_origin(value: &str) -> Option<(String, String, u16)> {
    let parts = urlsplit(value.trim()).ok()?;
    if !matches!(parts.scheme.as_str(), "http" | "https") || parts.has_userinfo() {
        return None;
    }
    let host = parts.hostname()?;
    let port = parts.port().ok()?.unwrap_or(if parts.scheme == "https" { 443 } else { 80 });
    Some((parts.scheme, host, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urlsplit_matches_python() {
        let p = urlsplit("HTTP://User@Example.COM:8080/a/b?q=1#f").expect("valid");
        assert_eq!(p.scheme, "http");
        assert_eq!(p.netloc, "User@Example.COM:8080");
        assert_eq!(p.path, "/a/b");
        assert_eq!(p.query, "q=1");
        assert_eq!(p.fragment, "f");
        assert_eq!(p.hostname().as_deref(), Some("example.com"));
        assert_eq!(p.port(), Ok(Some(8080)));
        assert!(urlsplit("http://[::1").is_err());
        assert_eq!(urlsplit("http://x:99999").expect("split").port(), Err(InvalidUrl));
        assert_eq!(urlsplit("ftp://x").expect("split").scheme, "ftp");
    }

    #[test]
    fn base_url_checks() {
        assert_eq!(checked_base_url("http://127.0.0.1:11999/_ext/ollama").as_deref(), Ok("http://127.0.0.1:11999/_ext/ollama"));
        assert!(checked_base_url("ftp://x").is_err());
        assert!(checked_base_url("http://x/a/../b").is_err());
        assert!(checked_base_url("http://x/?a").is_err());
        assert_eq!(checked_base_url("http://X/a b").as_deref(), Ok("http://x/a%20b"));
        assert!(discovery_url_re().is_match("http://x/a%20b"));
        assert!(!discovery_url_re().is_match("file:///etc"));
        assert_eq!(http_origin("http://127.0.0.1:5001"), Some(("http".into(), "127.0.0.1".into(), 5001)));
        assert_eq!(http_origin("https://evil.example/x"), Some(("https".into(), "evil.example".into(), 443)));
        assert_eq!(quote_component("a:b/c"), "a%3Ab%2Fc");
    }
}
