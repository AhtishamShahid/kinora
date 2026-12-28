//! The desktop app's gate in front of every route (`api/v1/auth/desktop.py`, Electron's
//! `desktop-auth.ts`).
//!
//! The desktop app needs no login, so on its loopback port this gate is all that stands between
//! the user's decks and API keys and other programs or web sites. A request passes when it
//! * names the app's own address in `Host` (web sites that point their own name at the loopback
//!   address do not) and, if it says where it comes from, in `Origin`;
//! * carries the secret made up at each launch, in the window's cookie or in [`HEADER`].
//!
//! Electron put the header on every request of its window. A Tauri window cannot, so it gets the
//! cookie by opening [`Session::entry_path`] once. Sandboxed frames (Smart slides) send no
//! `SameSite` cookies: what they show ([`is_frame_asset`]) is given to requests that come from
//! the app's own pages.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::principal::cookie;
use crate::app_data;

pub const COOKIE: &str = "presenton_desktop_session";
pub const HEADER: &str = "x-presenton-desktop-token";
const ENTRY: &str = "/desktop-session/";

/// What the app's pages may load: nothing but their own server, and pictures of the web (stock
/// photos). The UI and Smart slides rely on inline scripts and `eval`; Smart slides' frames are
/// `srcdoc`, which `frame-src` does not concern. `ipc:` and
/// `ipc.localhost` are Tauri's calls into the app.
const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
    script-src 'self' 'unsafe-inline' 'unsafe-eval' blob:; \
    style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: blob: https:; \
    font-src 'self' data: blob:; \
    media-src 'self' data: blob: https:; \
    connect-src 'self' data: blob: ipc: http://ipc.localhost; \
    worker-src 'self' blob:; \
    frame-src 'none'; \
    object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'self'";

/// One launch of the desktop app.
pub struct Session {
    host: String,
    origin: String,
    token: String,
    entry: String,
    entered: AtomicBool,
}

impl Session {
    /// A new secret for the server listening on `address`.
    #[must_use]
    pub fn new(address: SocketAddr) -> Self {
        let secret = || crate::db::hex(&rand::random::<[u8; 32]>());
        Self {
            host: address.to_string(),
            origin: format!("http://{address}"),
            token: secret(),
            entry: format!("{ENTRY}{}", secret()),
            entered: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn origin(&self) -> &str {
        &self.origin
    }

    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Where the window starts: sets the cookie and goes on to `next`. Works once, so the
    /// address is worth nothing to whoever finds it later.
    #[must_use]
    pub fn entry_path(&self, next: &str) -> String {
        format!("{}?{}", self.entry, percent_encoding::utf8_percent_encode(next, percent_encoding::NON_ALPHANUMERIC))
    }

    fn enter(&self, req: &Request) -> Option<Response> {
        if req.method() != Method::GET || !same(req.uri().path(), &self.entry) || self.entered.swap(true, Ordering::SeqCst) {
            return None;
        }
        let next = percent_encoding::percent_decode_str(req.uri().query().unwrap_or_default()).decode_utf8_lossy().into_owned();
        // Only pages of this server: `//host` would be another one.
        let next = if next.starts_with('/') && !next.starts_with("//") { next } else { "/".to_owned() };
        let cookie = format!("{COOKIE}={}; Path=/; HttpOnly; SameSite=Strict", self.token);
        Some((StatusCode::SEE_OTHER, [(header::SET_COOKIE, cookie), (header::LOCATION, next), (header::CACHE_CONTROL, "no-store".to_owned())]).into_response())
    }

    fn check(&self, req: &Request) -> Result<(), Response> {
        let deny = |status: StatusCode, detail: &str| Err((status, axum::Json(json!({ "detail": detail }))).into_response());
        let headers = req.headers();
        let path = req.uri().path();
        let reading = matches!(*req.method(), Method::GET | Method::HEAD);
        let origin = text(headers, &header::ORIGIN);
        // Frames without an origin of their own load fonts with `Origin: null`.
        let from_frame = origin == Some("null") && reading && is_frame_asset(path);
        let foreign = headers.contains_key(header::ORIGIN) && origin != Some(self.origin.as_str()) && !from_frame;
        if text(headers, &header::HOST) != Some(self.host.as_str()) || foreign {
            return deny(StatusCode::FORBIDDEN, "Forbidden desktop origin");
        }
        let supplied = headers.get(HEADER).and_then(|v| v.to_str().ok()).or_else(|| cookie(headers, COOKIE)).unwrap_or_default();
        if same(supplied, &self.token) || (reading && is_frame_asset(path) && self.is_referrer(headers)) {
            return Ok(());
        }
        deny(StatusCode::UNAUTHORIZED, "Unauthorized")
    }

    fn is_referrer(&self, headers: &HeaderMap) -> bool {
        text(headers, &header::REFERER).and_then(|r| r.strip_prefix(&self.origin)).is_some_and(|rest| rest.starts_with('/'))
    }
}

fn text<'a>(headers: &'a HeaderMap, name: &header::HeaderName) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// Compares in a time that does not tell how much of a guess is right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// Files the slides in sandboxed frames show: the app's own, fonts, and pictures, whose names are
/// random.
fn is_frame_asset(path: &str) -> bool {
    path.starts_with("/static/")
        || path.starts_with("/vendor/")
        || app_data::normalized_parts(path).is_some_and(|parts| parts[0] == "images" || app_data::is_public_font(&parts))
}

/// `app` for the window of `session` only.
pub fn protect(app: Router, session: Arc<Session>) -> Router {
    // As a fallback, so that the gate runs before `app` looks at the path.
    Router::new().fallback_service(app).layer(middleware::from_fn_with_state(session, gate))
}

async fn gate(State(session): State<Arc<Session>>, req: Request, next: Next) -> Response {
    if let Some(entered) = session.enter(&req) {
        return entered;
    }
    if let Err(denied) = session.check(&req) {
        return denied;
    }
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(CONTENT_SECURITY_POLICY));
    headers.entry(header::X_CONTENT_TYPE_OPTIONS).or_insert(HeaderValue::from_static("nosniff"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt as _;

    const HOST: &str = "127.0.0.1:40123";
    const ORIGIN: &str = "http://127.0.0.1:40123";

    fn session() -> Arc<Session> {
        Arc::new(Session::new(HOST.parse().expect("address")))
    }

    async fn send(session: &Arc<Session>, method: &str, uri: &str, headers: &[(&str, &str)]) -> Response {
        let app = protect(Router::new().fallback(|| async { "in" }), Arc::clone(session));
        let mut req = Request::builder().method(method).uri(uri);
        if !headers.iter().any(|(k, _)| *k == "host") {
            req = req.header("host", HOST);
        }
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        app.oneshot(req.body(Body::empty()).expect("request")).await.expect("response")
    }

    async fn status(session: &Arc<Session>, uri: &str, headers: &[(&str, &str)]) -> u16 {
        send(session, "GET", uri, headers).await.status().as_u16()
    }

    #[tokio::test]
    async fn only_the_window_gets_in() {
        let s = session();
        let cookie = format!("a=b; {COOKIE}={}", s.token());
        for path in ["/", "/api/v1/auth/status", "/api/user-config", "/docs", "/app_data/exports/x.pdf", "/static/a.svg"] {
            assert_eq!(status(&s, path, &[]).await, 401, "{path}");
            assert_eq!(status(&s, path, &[("cookie", &cookie)]).await, 200, "{path}");
            assert_eq!(status(&s, path, &[(HEADER, s.token())]).await, 200, "{path}");
            assert_eq!(status(&s, path, &[("cookie", &cookie), ("origin", ORIGIN)]).await, 200, "{path}");
        }
        assert_eq!(status(&s, "/", &[(HEADER, session().token())]).await, 401);
    }

    #[tokio::test]
    async fn web_sites_are_refused_even_with_the_secret() {
        let s = session();
        for headers in [("host", "evil.example:40123"), ("host", "localhost:40123"), ("origin", "https://evil.example"), ("origin", "http://127.0.0.1:40124"), ("origin", "null")] {
            assert_eq!(status(&s, "/api/v1/auth/status", &[(HEADER, s.token()), headers]).await, 403, "{headers:?}");
        }
    }

    #[tokio::test]
    async fn the_window_enters_once() {
        let s = session();
        assert_eq!(status(&s, &format!("{ENTRY}{}", s.token()), &[]).await, 401);
        let path = s.entry_path("/upload?a=1");
        let first = send(&s, "GET", &path, &[]).await;
        assert_eq!(first.status(), 303);
        assert_eq!(first.headers()["location"], "/upload?a=1");
        assert_eq!(first.headers()["set-cookie"], format!("{COOKIE}={}; Path=/; HttpOnly; SameSite=Strict", s.token()));
        assert_eq!(status(&s, &path, &[]).await, 401);
        let elsewhere = session();
        assert_eq!(send(&elsewhere, "GET", &elsewhere.entry_path("//evil.example"), &[]).await.headers()["location"], "/");
    }

    #[tokio::test]
    async fn sandboxed_frames_get_pictures_and_fonts() {
        let s = session();
        let page = format!("{ORIGIN}/presentation?id=1");
        let referer = ("referer", page.as_str());
        for path in ["/app_data/images/x.png", "/app_data/fonts/x.ttf", "/static/icons/a.svg", "/vendor/a.js"] {
            assert_eq!(status(&s, path, &[referer]).await, 200, "{path}");
            assert_eq!(status(&s, path, &[referer, ("origin", "null")]).await, 200, "{path}");
            assert_eq!(status(&s, path, &[]).await, 401, "{path}");
            assert_eq!(status(&s, path, &[("referer", "http://127.0.0.1:401234/")]).await, 401, "{path}");
            assert_eq!(send(&s, "POST", path, &[referer]).await.status(), 401, "{path}");
        }
        for path in ["/app_data/uploads/x.txt", "/app_data/images/../uploads/x.txt", "/api/user-config", "/"] {
            assert_eq!(status(&s, path, &[referer]).await, 401, "{path}");
        }
    }

    #[tokio::test]
    async fn pages_may_not_talk_to_other_servers() {
        let s = session();
        let policy = send(&s, "GET", "/", &[(HEADER, s.token())]).await;
        let policy = policy.headers()["content-security-policy"].to_str().expect("text").to_owned();
        assert!(policy.contains("connect-src 'self' data: blob: ipc: http://ipc.localhost;"));
    }
}
