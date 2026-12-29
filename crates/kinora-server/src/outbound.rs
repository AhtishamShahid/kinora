//! Outbound URL hook for the parity harness. With `PARITY_EXT_BASE` and
//! `PARITY_EXT_HOSTS` set, `https://<host>/<path>` for a listed host goes to
//! `<base>/<host>/<path>` (the mock server), exactly like the old stack's
//! test shim. Unset in real deployments, where it changes nothing.

use std::borrow::Cow;
use std::sync::OnceLock;

struct Redirect {
    base: String,
    hosts: Vec<String>,
}

fn redirect() -> Option<&'static Redirect> {
    static R: OnceLock<Option<Redirect>> = OnceLock::new();
    R.get_or_init(|| {
        let base = std::env::var("PARITY_EXT_BASE").ok()?.trim_end_matches('/').to_owned();
        let hosts: Vec<String> =
            std::env::var("PARITY_EXT_HOSTS").ok()?.split(',').filter(|h| !h.is_empty()).map(str::to_owned).collect();
        (!base.is_empty() && !hosts.is_empty()).then_some(Redirect { base, hosts })
    })
    .as_ref()
}

fn rewrite<'a>(url: &'a str, r: &Redirect) -> Cow<'a, str> {
    let Some(rest) = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")) else {
        return Cow::Borrowed(url);
    };
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(split);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    if !r.hosts.iter().any(|h| h == host) {
        return Cow::Borrowed(url);
    }
    Cow::Owned(format!("{}/{host}{tail}", r.base))
}

/// The URL to actually request for `url`.
#[must_use]
pub fn url(url: &str) -> Cow<'_, str> {
    match redirect() {
        Some(r) => rewrite(url, r),
        None => Cow::Borrowed(url),
    }
}

/// A shared client that never follows redirects (httpx
/// `follow_redirects=False`, aiohttp `allow_redirects=False`). Timeouts are
/// set per request by the callers.
#[must_use]
pub fn no_redirect_client() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_listed_hosts_only() {
        let r = Redirect { base: "http://127.0.0.1:1/_ext".into(), hosts: vec!["api.github.com".into()] };
        assert_eq!(rewrite("https://api.github.com/repos/a/b?x=1", &r), "http://127.0.0.1:1/_ext/api.github.com/repos/a/b?x=1");
        assert_eq!(rewrite("https://example.com/a", &r), "https://example.com/a");
    }
}
