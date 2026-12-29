//! Keeps other web sites, open in the same browser, away from this server.
//!
//! * Without login, whoever reaches the server may do everything. A web site can point its own name
//!   at this server's address (DNS rebinding) and then counts as the same origin. Its name in `Host`
//!   gives it away: only loopback names, IP addresses, the public address and
//!   `KINORA_ALLOWED_HOSTS` are answered.
//! * Any web site can make the browser send a form or plain text here, with the user's cookie where
//!   `SameSite` allows it. Requests that change something must come from this server's own pages.
//!
//! Programs other than browsers send neither `Origin` nor `Sec-Fetch-Site` and are not concerned.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::error::ApiError;
use crate::state::AppState;

/// Marks a request the server makes to itself (an MCP tool): the outer request was checked.
#[derive(Clone, Copy)]
pub struct Internal;

pub async fn guard(State(state): State<AppState>, req: Request, next: Next) -> Response {
    if req.extensions().get::<Internal>().is_none() {
        let headers = req.headers();
        if state.config.disable_auth
            && let Some(host) = text(headers, "host").or_else(|| req.uri().authority().map(axum::http::uri::Authority::as_str))
            && !is_known_host(host, &state.config.allowed_hosts, &public_origins())
        {
            tracing::warn!(%host, "refused: with DISABLE_AUTH, names must be listed in KINORA_ALLOWED_HOSTS");
            return refused("This server has no login, so it answers only to names it knows. Add this one to KINORA_ALLOWED_HOSTS.");
        }
        let reads = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
        // MCP has its own list of origins.
        let is_mcp = matches!(req.uri().path(), "/mcp" | "/mcp/");
        if !reads && !is_mcp && !is_own_page(headers, &public_origins()) {
            return refused("Forbidden Origin");
        }
    }
    next.run(req).await
}

fn refused(detail: &str) -> Response {
    ApiError::raw(403, json!({ "detail": detail })).into_response()
}

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).map(|v| v.to_str().unwrap_or_default())
}

/// Addresses the server is known to have from outside.
fn public_origins() -> Vec<reqwest::Url> {
    ["KINORA_PUBLIC_URL", "NEXT_PUBLIC_URL"].iter().filter_map(|name| std::env::var(name).ok()?.trim().parse().ok()).collect()
}

/// `name[:port]` as host and port, the name in lower case and without a final dot.
fn split(host: &str) -> Option<(String, Option<u16>)> {
    let authority: axum::http::uri::Authority = host.trim().parse().ok()?;
    if authority.as_str().contains('@') {
        return None;
    }
    Some((authority.host().trim_end_matches('.').to_ascii_lowercase(), authority.port_u16()))
}

fn is_known_host(host: &str, allowed: &[String], public: &[reqwest::Url]) -> bool {
    let Some((name, _)) = split(host) else { return false };
    name == "localhost"
        || name.ends_with(".localhost")
        || name.trim_start_matches('[').trim_end_matches(']').parse::<std::net::IpAddr>().is_ok()
        || allowed.iter().any(|a| a.trim() == "*" || split(a).is_some_and(|(a, _)| a == name))
        || public.iter().any(|url| url.host_str() == Some(name.as_str()))
}

/// Whether a browser says that one of this server's pages sent the request, or it is not a browser.
fn is_own_page(headers: &HeaderMap, public: &[reqwest::Url]) -> bool {
    // Pages cannot set it; `none` is the user.
    if matches!(text(headers, "sec-fetch-site"), Some("same-origin" | "none")) {
        return true;
    }
    // Other sites would need permission (CORS) to send this one, which nobody gives them.
    if headers.contains_key(header::AUTHORIZATION) {
        return true;
    }
    let Some(origin) = text(headers, "origin") else {
        return !matches!(text(headers, "sec-fetch-site"), Some("cross-site" | "same-site"));
    };
    let Ok(origin) = origin.parse::<reqwest::Url>() else { return false };
    let Some(name) = origin.host_str() else { return false };
    // A proxy in front may have taken the scheme's port away, or put its own name into `Host`.
    let is_origin = |host: &str| split(host).is_some_and(|(host, port)| host == name && (port == origin.port() || port == origin.port_or_known_default()));
    text(headers, "host").is_some_and(is_origin)
        || text(headers, "x-forwarded-host").is_some_and(|hosts| hosts.split(',').any(is_origin))
        || public.iter().any(|url| url.origin() == origin.origin())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(list: &[(&'static str, &str)]) -> HeaderMap {
        list.iter().map(|(k, v)| (k.parse().expect("name"), v.parse().expect("value"))).collect::<HeaderMap>()
    }

    #[test]
    fn hosts() {
        let allowed = ["Kinora.lan".to_owned(), "deck.example:8080".to_owned()];
        let public = ["https://slides.example/x".parse().expect("url")];
        for host in ["localhost", "localhost:5050", "LOCALHOST.", "a.localhost:1", "127.0.0.1:5001", "192.168.1.7", "[::1]:5001", "kinora.lan:80", "deck.example", "slides.example"] {
            assert!(is_known_host(host, &allowed, &public), "{host}");
        }
        for host in ["", "evil.example:5001", "localhost.evil.example", "127.0.0.1.evil.example", "x@localhost", "xkinora.lan", "é"] {
            assert!(!is_known_host(host, &allowed, &public), "{host}");
        }
        assert!(is_known_host("anything.example", &["*".to_owned()], &[]));
    }

    #[test]
    fn origins() {
        let public = ["https://slides.example".parse().expect("url")];
        for own in [
            &[][..],
            &[("host", "localhost:5050"), ("origin", "http://localhost:5050")],
            &[("host", "deck.example"), ("origin", "https://deck.example")],
            &[("host", "deck.example:443"), ("origin", "https://deck.example")],
            &[("host", "127.0.0.1:5001"), ("x-forwarded-host", "deck.example"), ("origin", "https://deck.example")],
            &[("host", "127.0.0.1:5001"), ("origin", "https://slides.example")],
            &[("host", "127.0.0.1:5001"), ("origin", "https://deck.example"), ("sec-fetch-site", "same-origin")],
            &[("host", "deck.example"), ("origin", "https://elsewhere.example"), ("authorization", "Bearer x")],
        ] {
            assert!(is_own_page(&headers(own), &public), "{own:?}");
        }
        for foreign in [
            &[("host", "localhost:5050"), ("origin", "https://evil.example")][..],
            &[("host", "localhost:5050"), ("origin", "http://localhost:3000")],
            &[("host", "localhost:5050"), ("origin", "null")],
            &[("host", "localhost:5050"), ("origin", "http://localhost:5050.evil.example")],
            &[("host", "localhost:5050"), ("sec-fetch-site", "cross-site")],
        ] {
            assert!(!is_own_page(&headers(foreign), &public), "{foreign:?}");
        }
    }
}
