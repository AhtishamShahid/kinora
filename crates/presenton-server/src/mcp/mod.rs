//! The MCP server (`mcp_server.py`): fastmcp's Streamable HTTP transport at
//! `/mcp`, authenticated with user API keys, exposing the presentation
//! workflow routes as tools.
//!
//! Upstream ran it as a second process behind nginx (which rewrote `Host`
//! to `localhost:8001`); here it shares the API process and calls the routes
//! in-process. Wire behaviour follows fastmcp 4.1.2 / mcp 2.2.0:
//! stateful sessions for the `initialize` handshake revisions, and the
//! 2026-07-28 single-exchange requests (`Mcp-Protocol-Version` header).

pub mod jsonrpc;
pub mod pyfmt;
pub mod server;
#[cfg(test)]
mod tests;
pub mod tools;

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tokio::sync::watch;

use self::jsonrpc::{INTERNAL_ERROR, INVALID_REQUEST, Message, PARSE_ERROR};
use self::pyfmt::{json_dumps, pydantic_json};
use self::server::{Ctx, HANDSHAKE_VERSIONS, MODERN_VERSIONS, Outcome};
use self::tools::{Caller, Mode};
use crate::state::AppState;

/// The transport's request body limit (`DEFAULT_MAX_REQUEST_BODY_SIZE`).
const MAX_BODY: usize = 4 * 1024 * 1024;
/// Sessions with nothing in flight are closed after this long.
const SESSION_IDLE: Duration = Duration::from_mins(30);
const MAX_SESSIONS: usize = 10_000;
/// sse-starlette's keepalive interval.
const PING_INTERVAL: Duration = Duration::from_secs(15);
/// The internal session minted for each authenticated MCP request.
const INTERNAL_SESSION_TTL_SECONDS: i64 = 60 * 60;
const LOCAL_ALLOWED_ORIGINS: [&str; 6] = [
    "http://localhost:*",
    "https://localhost:*",
    "http://127.0.0.1:*",
    "https://127.0.0.1:*",
    "http://[::1]:*",
    "https://[::1]:*",
];
const INVALID_TOKEN_DESCRIPTION: &str = "Authentication failed. The provided bearer token is invalid, expired, or no longer recognized by the server. To resolve: clear authentication tokens in your MCP client and reconnect. Your client should automatically re-register and obtain new tokens.";

/// `is_mcp_server_enabled`: not in the Electron desktop app.
#[must_use]
pub fn enabled() -> bool {
    !std::env::var("PRESENTON_ELECTRON").is_ok_and(|v| crate::config::is_truthy(&v))
}

// ------------------------------------------------------------------ sessions

struct Session {
    id: String,
    /// The API-key owner that opened it; `None` without auth.
    owner: Option<String>,
    inner: Mutex<SessionInner>,
    closed: watch::Sender<bool>,
}

struct SessionInner {
    in_flight: usize,
    idle_since: Instant,
    get_stream: bool,
    terminated: bool,
}

impl Session {
    fn lock(&self) -> std::sync::MutexGuard<'_, SessionInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn terminate(&self) {
        self.lock().terminated = true;
        let _ = self.closed.send(true);
    }
}

/// Keeps a session alive while a request (or GET stream) is being served.
struct InFlight(Arc<Session>);

impl InFlight {
    fn new(s: &Arc<Session>) -> Self {
        s.lock().in_flight += 1;
        Self(s.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut g = self.0.lock();
        g.in_flight = g.in_flight.saturating_sub(1);
        if g.in_flight == 0 {
            g.idle_since = Instant::now();
        }
    }
}

static SESSIONS: LazyLock<Mutex<HashMap<String, Arc<Session>>>> = LazyLock::new(Mutex::default);

fn sessions() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Session>>> {
    SESSIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Close sessions idle for longer than [`SESSION_IDLE`].
fn reap_idle() {
    let mut map = sessions();
    map.retain(|_, s| {
        let g = s.lock();
        let keep = g.in_flight > 0 || g.idle_since.elapsed() < SESSION_IDLE;
        drop(g);
        if !keep {
            s.terminate();
        }
        keep
    });
}

fn admit(owner: Option<String>) -> Option<Arc<Session>> {
    let mut map = sessions();
    if map.len() >= MAX_SESSIONS {
        return None;
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    let (closed, _) = watch::channel(false);
    let s = Arc::new(Session {
        id: id.clone(),
        owner,
        inner: Mutex::new(SessionInner {
            in_flight: 0,
            idle_since: Instant::now(),
            get_stream: false,
            terminated: false,
        }),
        closed,
    });
    map.insert(id, s.clone());
    Some(s)
}

fn discard(s: &Session) {
    sessions().remove(&s.id);
    s.terminate();
}

// ------------------------------------------------------------------ responses

fn plain(status: u16, text: &'static str) -> Response {
    let mut r = Response::new(Body::from(text));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
    r
}

/// The transport's JSON-RPC error with no id (`_create_error_response`).
fn rpc_error(status: u16, code: i64, message: &str, session: Option<&str>) -> Response {
    let body = pydantic_json(
        &json!({ "jsonrpc": "2.0", "id": null, "error": { "code": code, "message": message } }),
    );
    let mut r = Response::new(Body::from(body));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST);
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Some(id) = session.and_then(|s| HeaderValue::from_str(s).ok()) {
        r.headers_mut().insert("mcp-session-id", id);
    }
    r
}

/// An empty `application/json` response carrying the session id.
fn empty_json(status: StatusCode, session: &str) -> Response {
    let mut r = Response::new(Body::empty());
    *r.status_mut() = status;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Ok(v) = HeaderValue::from_str(session) {
        r.headers_mut().insert("mcp-session-id", v);
    }
    r
}

fn sse_headers(r: &mut Response, session: Option<&str>) {
    let h = r.headers_mut();
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    h.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    if let Some(v) = session.and_then(|s| HeaderValue::from_str(s).ok()) {
        h.insert("mcp-session-id", v);
    }
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
}

fn sse_event(data: &str) -> String {
    format!("event: message\r\ndata: {data}\r\n\r\n")
}

fn sse_ping() -> Bytes {
    let now = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S%.6f+00:00");
    Bytes::from(format!(": ping - {now}\r\n\r\n"))
}

/// An SSE body that sends `work`'s event when it finishes, with keepalive
/// comments meanwhile. `first_ping` sends one immediately.
fn sse_body<F>(
    work: tokio::task::JoinHandle<String>,
    guard: Option<InFlight>,
    ping: F,
    first_ping: bool,
) -> Body
where
    F: Fn() -> Bytes + Send + Sync + 'static,
{
    let ping = Arc::new(ping);
    let state = Some((work, guard, first_ping));
    let stream = futures::stream::unfold(state, move |st| {
        let ping = ping.clone();
        async move {
            let (mut work, guard, first) = st?;
            if first {
                return Some((Ok::<_, Infallible>(ping()), Some((work, guard, false))));
            }
            tokio::select! {
                r = &mut work => {
                    drop(guard);
                    Some((Ok(Bytes::from(r.unwrap_or_default())), None))
                }
                () = tokio::time::sleep(PING_INTERVAL) => Some((Ok(ping()), Some((work, guard, false)))),
            }
        }
    });
    Body::from_stream(stream)
}

// ------------------------------------------------------------------ header checks

/// `check_accept_headers`: `(has_json, has_sse)`.
fn accepts(h: &HeaderMap) -> (bool, bool) {
    let accept = h
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let types: Vec<String> = accept
        .split(',')
        .map(|t| {
            t.trim()
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_lowercase()
        })
        .collect();
    let wild = types.iter().any(|t| t == "*/*");
    let json = wild
        || types
            .iter()
            .any(|t| t == "application/json" || t == "application/*");
    let sse = wild
        || types
            .iter()
            .any(|t| t == "text/event-stream" || t == "text/*");
    (json, sse)
}

fn header_str<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// The SDK's POST Content-Type guard.
fn content_type_ok(h: &HeaderMap) -> bool {
    header_str(h, "content-type").is_some_and(|c| c.to_lowercase().starts_with("application/json"))
}

/// `_check_content_type`: one of the comma-separated media types is exactly JSON.
fn content_type_exact(h: &HeaderMap) -> bool {
    let c = header_str(h, "content-type").unwrap_or("");
    c.split(';')
        .next()
        .unwrap_or("")
        .split(',')
        .any(|p| p.trim() == "application/json")
}

fn normalize_host(host: &str) -> String {
    let host = host.trim().to_lowercase();
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_owned();
    }
    if host.matches(':').count() == 1 {
        return host
            .rsplit_once(':')
            .map_or(host.clone(), |(h, _)| h.to_owned());
    }
    host
}

fn is_loopback(host: &str) -> bool {
    let host = normalize_host(host);
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// `(scheme, host, port)` of an origin, as `urlsplit` reads it.
fn split_origin(origin: &str) -> Option<(String, String, Option<String>)> {
    let (scheme, rest) = origin.split_once("://")?;
    if scheme.is_empty() || rest.contains(['/', '?', '#']) {
        return None;
    }
    let authority = rest.rsplit('@').next().unwrap_or(rest);
    let (host, port) = if let Some(r) = authority.strip_prefix('[') {
        let (h, after) = r.split_once(']')?;
        (h.to_owned(), after.strip_prefix(':').map(str::to_owned))
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h.to_owned(), Some(p.to_owned())),
            None => (authority.to_owned(), None),
        }
    };
    (!host.is_empty()).then(|| (scheme.to_lowercase(), host.to_lowercase(), port))
}

/// `_normalize_origin`.
fn normalize_origin(origin: &str) -> String {
    let origin = origin.trim().trim_end_matches('/');
    let Some((scheme, host, port)) = split_origin(origin) else {
        return origin.to_lowercase();
    };
    let port = match port {
        Some(p) => match p.parse::<u16>() {
            Ok(n) => Some(n),
            Err(_) => return origin.to_lowercase(),
        },
        None => match scheme.as_str() {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        },
    };
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    match port {
        Some(p) => format!("{scheme}://{host}:{p}"),
        None => format!("{scheme}://{host}"),
    }
}

/// `fnmatchcase` with `*` only (the only wildcard the allowlist uses).
fn glob_match(text: &str, pattern: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return text == pattern;
    }
    let mut rest = text;
    for (i, part) in parts.iter().enumerate() {
        if i == 0 {
            let Some(r) = rest.strip_prefix(part) else {
                return false;
            };
            rest = r;
        } else if i == parts.len() - 1 {
            return rest.ends_with(part);
        } else {
            let Some(pos) = rest.find(part) else {
                return false;
            };
            rest = &rest[pos + part.len()..];
        }
    }
    true
}

/// `get_mcp_allowed_origins`.
fn allowed_origins() -> Vec<String> {
    let mut out: Vec<String> = LOCAL_ALLOWED_ORIGINS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let public = std::env::var("PRESENTON_PUBLIC_URL").unwrap_or_default();
    let public = public.trim().trim_end_matches('/');
    if (public.starts_with("http://") || public.starts_with("https://"))
        && let Some((scheme, rest)) = public.split_once("://")
    {
        let netloc = rest.split(['/', '?', '#']).next().unwrap_or("");
        if !netloc.is_empty() {
            let o = format!("{scheme}://{netloc}");
            if !out.contains(&o) {
                out.push(o);
            }
        }
    }
    out
}

/// fastmcp's Origin guard. nginx pinned `Host` to `localhost:8001`, so a
/// loopback origin always passed the same-origin fallback.
fn origin_allowed(origin: &str) -> bool {
    let normalized = normalize_origin(origin);
    if allowed_origins().iter().any(|p| {
        let p = normalize_origin(p);
        p == "*" || glob_match(&normalized, &p)
    }) {
        return true;
    }
    split_origin(origin).is_some_and(|(_, host, _)| is_loopback(&host))
}

// ------------------------------------------------------------------ auth

/// The verified caller of an authenticated request.
struct Principal {
    owner: String,
    session_token: String,
}

enum Auth {
    Disabled,
    Ok(Principal),
    Missing,
    Invalid,
}

/// `PresentonTokenVerifier.verify_token` behind fastmcp's bearer middleware.
async fn authenticate(state: &AppState, h: &HeaderMap) -> Auth {
    if state.config.disable_auth {
        return Auth::Disabled;
    }
    let Some(value) = h.get(header::AUTHORIZATION).map(HeaderValue::as_bytes) else {
        return Auth::Missing;
    };
    if value.len() < 7 || !value[..7].eq_ignore_ascii_case(b"bearer ") {
        return Auth::Missing;
    }
    let token = String::from_utf8_lossy(&value[7..]).into_owned();
    if !token.starts_with(crate::auth::api_keys::PREFIX) {
        return Auth::Invalid;
    }
    let Ok(Some((_, user_id))) = crate::auth::api_keys::verify(&state.db, &token).await else {
        return Auth::Invalid;
    };
    let Ok(Some(user)) = crate::users::get(&state.db, user_id).await else {
        return Auth::Invalid;
    };
    if !user.is_active {
        return Auth::Invalid;
    }
    let Ok(session_token) = crate::auth::write_session_token(
        &state.auth_secret,
        user.id,
        user.auth_version,
        INTERNAL_SESSION_TTL_SECONDS,
    ) else {
        return Auth::Invalid;
    };
    Auth::Ok(Principal {
        owner: user.id.to_string(),
        session_token,
    })
}

fn missing_auth() -> Response {
    let mut r = Response::new(Body::empty());
    *r.status_mut() = StatusCode::UNAUTHORIZED;
    r.headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    r
}

fn invalid_auth() -> Response {
    // `json.dumps` with its default separators.
    let body = format!(
        r#"{{"error": "invalid_token", "error_description": "{INVALID_TOKEN_DESCRIPTION}"}}"#
    );
    let challenge = format!(
        "Bearer error=\"invalid_token\", error_description=\"{INVALID_TOKEN_DESCRIPTION}\""
    );
    let mut r = Response::new(Body::from(body));
    *r.status_mut() = StatusCode::UNAUTHORIZED;
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Ok(v) = HeaderValue::from_str(&challenge) {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    r
}

// ------------------------------------------------------------------ entry points

/// `/mcp`: every method.
pub async fn handle(State(state): State<AppState>, req: Request) -> Response {
    if !enabled() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (parts, body) = req.into_parts();
    let headers = parts.headers;
    if let Some(origin) = header_str(&headers, "origin")
        && !origin_allowed(origin)
    {
        return plain(403, "Forbidden Origin");
    }
    if ![Method::GET, Method::HEAD, Method::POST, Method::DELETE].contains(&parts.method) {
        let mut r = plain(405, "Method Not Allowed");
        r.headers_mut().insert(
            header::ALLOW,
            HeaderValue::from_static("HEAD, POST, DELETE, GET"),
        );
        r.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
        return r;
    }
    let caller = match authenticate(&state, &headers).await {
        Auth::Missing => return missing_auth(),
        Auth::Invalid => return invalid_auth(),
        Auth::Disabled => (None, Caller::Passthrough),
        Auth::Ok(p) => (Some(p.owner), Caller::Session(p.session_token)),
    };
    let declared =
        header_str(&headers, "content-length").and_then(|v| v.trim().parse::<usize>().ok());
    if declared.is_some_and(|n| n > MAX_BODY) {
        return plain(413, "Request body too large");
    }
    let Ok(body) = axum::body::to_bytes(body, MAX_BODY).await else {
        return plain(413, "Request body too large");
    };
    let call = Call {
        state,
        headers,
        method: parts.method,
        body,
        owner: caller.0,
        caller: caller.1,
    };
    let pv = header_str(&call.headers, "mcp-protocol-version").map(str::to_owned);
    if pv
        .as_deref()
        .is_some_and(|v| !HANDSHAKE_VERSIONS.contains(&v))
    {
        return modern(call).await;
    }
    stateful(call)
}

/// `/mcp/`: Starlette's slash redirect.
pub async fn redirect(headers: HeaderMap) -> Response {
    if !enabled() {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(origin) = header_str(&headers, "origin")
        && !origin_allowed(origin)
    {
        return plain(403, "Forbidden Origin");
    }
    let host = header_str(&headers, "host").unwrap_or("localhost");
    let mut r = Response::new(Body::empty());
    *r.status_mut() = StatusCode::TEMPORARY_REDIRECT;
    if let Ok(v) = HeaderValue::from_str(&format!("http://{host}/mcp")) {
        r.headers_mut().insert(header::LOCATION, v);
    }
    r
}

struct Call {
    state: AppState,
    headers: HeaderMap,
    method: Method,
    body: Bytes,
    owner: Option<String>,
    caller: Caller,
}

/// `_handle_stateful_request`.
fn stateful(call: Call) -> Response {
    reap_idle();
    let requested = header_str(&call.headers, "mcp-session-id").map(str::to_owned);
    if let Some(id) = requested {
        let found = sessions().get(&id).cloned();
        let Some(s) = found else {
            return rpc_error(404, INVALID_REQUEST, "Session not found", None);
        };
        if s.owner != call.owner {
            return rpc_error(404, INVALID_REQUEST, "Session not found", None);
        }
        let resp = transport(&s, call);
        if s.lock().terminated {
            discard(&s);
        }
        return resp;
    }
    let Some(s) = admit(call.owner.clone()) else {
        return rpc_error(503, INTERNAL_ERROR, "Too many open sessions", None);
    };
    let resp = transport(&s, call);
    if resp.status().as_u16() >= 400 {
        discard(&s);
    }
    resp
}

/// `StreamableHTTPServerTransport._handle_request` for one session.
#[allow(clippy::too_many_lines)] // mirrors one upstream function step by step
fn transport(s: &Arc<Session>, call: Call) -> Response {
    let sid = s.id.as_str();
    if call.method == Method::POST && !content_type_ok(&call.headers) {
        return plain(400, "Invalid Content-Type header");
    }
    if s.lock().terminated {
        return rpc_error(
            404,
            INVALID_REQUEST,
            "Not Found: Session has been terminated",
            Some(sid),
        );
    }
    let has_session_header = call.headers.contains_key("mcp-session-id");
    let missing_session = || {
        rpc_error(
            400,
            INVALID_REQUEST,
            "Bad Request: Missing session ID",
            Some(sid),
        )
    };
    match call.method {
        Method::POST => {}
        Method::GET => {
            let (_, sse) = accepts(&call.headers);
            if !sse {
                return rpc_error(
                    406,
                    INVALID_REQUEST,
                    "Not Acceptable: Client must accept text/event-stream",
                    Some(sid),
                );
            }
            if !has_session_header {
                return missing_session();
            }
            if call.headers.contains_key("last-event-id") {
                // No event store: the transport answers nothing and the server fails the request.
                let mut r = plain(500, "Internal Server Error");
                r.headers_mut().insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/plain; charset=utf-8"),
                );
                return r;
            }
            return standalone_stream(s);
        }
        Method::DELETE => {
            if !has_session_header {
                return missing_session();
            }
            s.terminate();
            return empty_json(StatusCode::OK, sid);
        }
        _ => {
            let mut r = rpc_error(405, INVALID_REQUEST, "Method Not Allowed", Some(sid));
            r.headers_mut()
                .insert(header::ALLOW, HeaderValue::from_static("GET, POST, DELETE"));
            return r;
        }
    }
    let (json_ok, sse_ok) = accepts(&call.headers);
    if !(json_ok && sse_ok) {
        return rpc_error(
            406,
            INVALID_REQUEST,
            "Not Acceptable: Client must accept both application/json and text/event-stream",
            Some(sid),
        );
    }
    if !content_type_exact(&call.headers) {
        return rpc_error(
            415,
            INVALID_REQUEST,
            "Unsupported Media Type: Content-Type must be application/json",
            Some(sid),
        );
    }
    let message = match jsonrpc::parse(&call.body) {
        Ok(m) => m,
        Err(e) => return rpc_error(400, e.code, &e.message, Some(sid)),
    };
    let is_initialize =
        matches!(&message, Message::Request { method, .. } if method == "initialize");
    if !is_initialize && !has_session_header {
        return missing_session();
    }
    let Message::Request { id, method, params } = message else {
        return empty_json(StatusCode::ACCEPTED, sid);
    };
    let guard = InFlight::new(s);
    let mode = Mode::from_env();
    let work = tokio::spawn(async move {
        let ctx = Ctx {
            state: &call.state,
            mode,
            headers: &call.headers,
            caller: &call.caller,
            modern: false,
        };
        let outcome = server::dispatch(&ctx, &method, params.as_ref()).await;
        sse_event(&pydantic_json(&legacy_envelope(&id, outcome)))
    });
    let mut r = Response::new(sse_body(work, Some(guard), sse_ping, false));
    sse_headers(&mut r, Some(sid));
    r
}

/// A JSON-RPC reply as `model_dump_json(exclude_unset=True)` writes it.
fn legacy_envelope(id: &Value, outcome: Outcome) -> Value {
    match outcome {
        Outcome::Result(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Outcome::Error {
            code,
            message,
            data,
        } => {
            let mut err = json!({ "code": code, "message": message });
            if let Some(d) = data {
                err["data"] = d;
            }
            json!({ "jsonrpc": "2.0", "id": id, "error": err })
        }
    }
}

/// The session's GET stream for server-initiated messages (none are sent).
fn standalone_stream(s: &Arc<Session>) -> Response {
    /// Marks the stream open until the response body is dropped.
    struct Open(Arc<Session>, #[allow(dead_code)] InFlight);
    impl Drop for Open {
        fn drop(&mut self) {
            self.0.lock().get_stream = false;
        }
    }
    {
        let mut g = s.lock();
        if g.get_stream {
            drop(g);
            return rpc_error(
                409,
                INVALID_REQUEST,
                "Conflict: Only one SSE stream is allowed per session",
                Some(&s.id),
            );
        }
        g.get_stream = true;
    }
    let open = Open(s.clone(), InFlight::new(s));
    let closed = s.closed.subscribe();
    let stream = futures::stream::unfold((open, closed), |(open, mut closed)| async move {
        if *closed.borrow() {
            return None;
        }
        tokio::select! {
            _ = closed.changed() => None,
            () = tokio::time::sleep(PING_INTERVAL) => Some((Ok::<_, Infallible>(sse_ping()), (open, closed))),
        }
    });
    let mut r = Response::new(Body::from_stream(stream));
    sse_headers(&mut r, Some(&s.id));
    r
}

// ------------------------------------------------------------------ 2026-07-28

const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
const PROTOCOL_VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CLIENT_CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";

/// `ERROR_CODE_HTTP_STATUS`.
fn status_for(code: i64) -> u16 {
    match code {
        PARSE_ERROR
        | INVALID_REQUEST
        | jsonrpc::INVALID_PARAMS
        | HEADER_MISMATCH
        | UNSUPPORTED_PROTOCOL_VERSION
        | -32021 => 400,
        jsonrpc::METHOD_NOT_FOUND => 404,
        _ => 200,
    }
}

/// A reply as `json.dumps(model_dump(exclude_none=True))`, `id: null` last.
fn modern_envelope(id: &Value, outcome: Outcome) -> (u16, String) {
    let (status, mut v) = match outcome {
        Outcome::Result(r) => (200, json!({ "jsonrpc": "2.0", "id": id, "result": r })),
        Outcome::Error {
            code,
            message,
            data,
        } => {
            let mut err = json!({ "code": code, "message": message });
            if let Some(d) = data.filter(|d| !d.is_null()) {
                err["data"] = d;
            }
            if id.is_null() {
                (
                    status_for(code),
                    json!({ "jsonrpc": "2.0", "error": err, "id": null }),
                )
            } else {
                (
                    status_for(code),
                    json!({ "jsonrpc": "2.0", "id": id, "error": err }),
                )
            }
        }
    };
    if let Value::Object(m) = &mut v
        && m.get("id").is_some_and(Value::is_null)
        && m.contains_key("result")
    {
        m.shift_remove("id");
        m.insert("id".into(), Value::Null);
    }
    (status, json_dumps(&v))
}

fn modern_reply(id: &Value, outcome: Outcome) -> Response {
    let (status, body) = modern_envelope(id, outcome);
    let mut r = Response::new(Body::from(body));
    *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    r
}

fn rejection(id: &Value, code: i64, message: impl Into<String>, data: Option<Value>) -> Response {
    modern_reply(
        id,
        Outcome::Error {
            code,
            message: message.into(),
            data,
        },
    )
}

fn invalid_body() -> Response {
    rejection(
        &Value::Null,
        INVALID_REQUEST,
        "Body must be a single JSON-RPC request or notification object",
        None,
    )
}

fn unsupported_version(requested: &str) -> Option<(i64, String, Option<Value>)> {
    (!MODERN_VERSIONS.contains(&requested)).then(|| {
        (
            UNSUPPORTED_PROTOCOL_VERSION,
            "Unsupported protocol version".to_owned(),
            Some(json!({ "supported": MODERN_VERSIONS, "requested": requested })),
        )
    })
}

/// `handle_modern_request`: one self-contained request, no session.
#[allow(clippy::too_many_lines)] // mirrors one upstream function step by step
async fn modern(call: Call) -> Response {
    if call.method == Method::POST && !content_type_ok(&call.headers) {
        return plain(400, "Invalid Content-Type header");
    }
    if call.method != Method::POST {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::METHOD_NOT_ALLOWED;
        r.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("POST"));
        return r;
    }
    let (json_ok, sse_ok) = accepts(&call.headers);
    if !(json_ok && sse_ok) {
        let mut r = Response::new(Body::empty());
        *r.status_mut() = StatusCode::NOT_ACCEPTABLE;
        return r;
    }
    let Ok(decoded) = serde_json::from_slice::<Value>(&call.body) else {
        return rejection(&Value::Null, PARSE_ERROR, "Parse error", None);
    };
    let header_version = header_str(&call.headers, "mcp-protocol-version")
        .unwrap_or("")
        .to_owned();
    if let Value::Object(obj) = &decoded
        && !obj.contains_key("id")
    {
        let valid = obj.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
            && obj.get("method").is_some_and(Value::is_string)
            && obj
                .get("params")
                .is_none_or(|p| p.is_null() || p.is_object());
        if !valid {
            return invalid_body();
        }
        if let Some((code, msg, data)) = unsupported_version(&header_version) {
            return rejection(&Value::Null, code, msg, data);
        }
        return StatusCode::ACCEPTED.into_response();
    }
    let request = match &decoded {
        Value::Object(obj)
            if obj.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
                && obj
                    .get("id")
                    .is_some_and(|i| i.is_string() || i.is_i64() || i.is_u64())
                && obj.get("method").is_some_and(Value::is_string)
                && obj
                    .get("params")
                    .is_none_or(|p| p.is_null() || p.is_object()) =>
        {
            obj
        }
        _ => return invalid_body(),
    };
    let id = request["id"].clone();
    let method = request["method"].as_str().unwrap_or_default().to_owned();
    let params = request.get("params").and_then(Value::as_object).cloned();
    if let Some(name) = ["mcp-protocol-version", "mcp-method", "mcp-name"]
        .into_iter()
        .find(|n| call.headers.get_all(*n).iter().count() > 1)
    {
        return rejection(
            &id,
            HEADER_MISMATCH,
            format!("{name} header appears more than once"),
            None,
        );
    }
    if let Some((code, msg, data)) = classify(&call.headers, &method, params.as_ref()) {
        return rejection(&id, code, msg, data);
    }
    let mode = Mode::from_env();
    let reply_id = id.clone();
    let mut work = tokio::spawn(async move {
        let ctx = Ctx {
            state: &call.state,
            mode,
            headers: &call.headers,
            caller: &call.caller,
            modern: true,
        };
        server::dispatch(&ctx, &method, params.as_ref()).await
    });
    if let Ok(outcome) = tokio::time::timeout(PING_INTERVAL, &mut work).await {
        let outcome = outcome.unwrap_or_else(|_| Outcome::Error {
            code: INTERNAL_ERROR,
            message: "Internal error".into(),
            data: None,
        });
        return modern_reply(&id, outcome);
    }
    let finish = tokio::spawn(async move {
        let outcome = work.await.unwrap_or_else(|_| Outcome::Error {
            code: INTERNAL_ERROR,
            message: "Internal error".into(),
            data: None,
        });
        sse_event(&modern_envelope(&reply_id, outcome).1)
    });
    let mut r = Response::new(sse_body(
        finish,
        None,
        || Bytes::from_static(b": ping\r\n\r\n"),
        true,
    ));
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    h.insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    r
}

/// `classify_inbound_request`: the envelope and routing-header ladder.
fn classify(
    headers: &HeaderMap,
    method: &str,
    params: Option<&serde_json::Map<String, Value>>,
) -> Option<(i64, String, Option<Value>)> {
    let Some(meta) = params
        .and_then(|p| p.get("_meta"))
        .and_then(Value::as_object)
    else {
        return Some((
            jsonrpc::INVALID_PARAMS,
            format!(
                "params._meta must be an object carrying the required '{PROTOCOL_VERSION_KEY}' and '{CLIENT_CAPABILITIES_KEY}' envelope keys"
            ),
            None,
        ));
    };
    let missing: Vec<&str> = [PROTOCOL_VERSION_KEY, CLIENT_CAPABILITIES_KEY]
        .into_iter()
        .filter(|k| !meta.contains_key(*k))
        .collect();
    if !missing.is_empty() {
        return Some((
            jsonrpc::INVALID_PARAMS,
            format!(
                "params._meta is missing the required envelope key(s): {}",
                missing.join(", ")
            ),
            None,
        ));
    }
    let version = &meta[PROTOCOL_VERSION_KEY];
    if header_str(headers, "mcp-protocol-version").is_none_or(|h| version.as_str() != Some(h)) {
        return Some((
            HEADER_MISMATCH,
            "mcp-protocol-version header does not match the request envelope's protocol version"
                .into(),
            None,
        ));
    }
    if header_str(headers, "mcp-method") != Some(method) {
        return Some((
            HEADER_MISMATCH,
            "mcp-method header does not match the request body's method".into(),
            None,
        ));
    }
    let name_key = match method {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        _ => None,
    };
    if let Some(key) = name_key
        && let Some(body_value) = params.and_then(|p| p.get(key)).filter(|v| !v.is_null())
    {
        let header_value = decode_header_value(header_str(headers, "mcp-name"));
        if header_value
            .as_deref()
            .map(|s| Value::String(s.to_owned()))
            .as_ref()
            != Some(body_value)
        {
            return Some((
                HEADER_MISMATCH,
                format!("mcp-name header does not match the request body's '{key}' parameter"),
                None,
            ));
        }
    }
    let version = version.as_str()?;
    unsupported_version(version)
}

/// `decode_header_value`: `=?base64?...?=` sentinels carry non-ASCII values.
fn decode_header_value(v: Option<&str>) -> Option<String> {
    use base64::Engine;
    let v = v?;
    if let Some(payload) = v
        .strip_prefix("=?base64?")
        .and_then(|r| r.strip_suffix("?="))
    {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .ok()?;
        return String::from_utf8(bytes).ok();
    }
    Some(v.to_owned())
}
