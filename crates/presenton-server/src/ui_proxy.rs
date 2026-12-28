//! Interim web UI: upstream's Next.js app (`output: "standalone"`), run as a
//! child process and reverse-proxied for every path the Rust server does not
//! route itself. This replaces upstream's nginx + `start.js` front so the Rust
//! server is the single entry point. It goes away with the native UI.
//!
//! Upstream's pages are server components (auth checks through
//! `/api/v1/auth/status`, the locale from cookies, `process.env` reads), so a
//! static export is not possible without forking the UI; the standalone server
//! is kept as is and only started when a page is requested.
//!
//! Configuration (environment, read once at startup):
//! * `PRESENTON_UI_DIR`: the standalone build (`server.js`, `.next-build/`,
//!   `public/`). Unset: no UI, unrouted paths answer 404 as before.
//! * `PRESENTON_UI_NODE`: the Node.js executable (default `node` on `PATH`).
//! * `PRESENTON_UI_IDLE_SECONDS`: stop Node after this long without a UI
//!   request (default 900; `0` keeps it running once started).
//! * `PRESENTON_UI_EAGER`: start Node at boot instead of on the first page.
//!
//! Node gets `HOSTNAME=127.0.0.1`, a free loopback `PORT`, and
//! `FAST_API_INTERNAL_URL` pointing back at this server (unless set), as
//! `start.js` gave it. Requests carry `X-Forwarded-For/Proto/Host` as
//! upstream's nginx set them.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

const START_TIMEOUT: Duration = Duration::from_mins(1);
pub const DEFAULT_IDLE: Duration = Duration::from_mins(15);

static UI: OnceLock<Arc<UiProxy>> = OnceLock::new();

/// The configured UI proxy, if `PRESENTON_UI_DIR` was set at startup.
#[must_use]
pub fn get() -> Option<&'static Arc<UiProxy>> {
    UI.get()
}

/// Which UI to run and how.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The standalone build.
    pub dir: PathBuf,
    /// The Node.js executable.
    pub node: PathBuf,
    /// Stop Node after this long without a request.
    pub idle: Option<Duration>,
    /// Start Node at once.
    pub eager: bool,
    /// Node's environment, besides this process's.
    pub env: Vec<(String, String)>,
}

impl Settings {
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let path = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        Some(Self {
            dir: path("PRESENTON_UI_DIR")?,
            node: path("PRESENTON_UI_NODE").unwrap_or_else(|| "node".into()),
            idle: match std::env::var("PRESENTON_UI_IDLE_SECONDS").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
                Some(0) => None,
                Some(s) => Some(Duration::from_secs(s)),
                None => Some(DEFAULT_IDLE),
            },
            eager: crate::config::is_truthy(&std::env::var("PRESENTON_UI_EAGER").unwrap_or_default()),
            env: Vec::new(),
        })
    }
}

/// Run the UI of `settings`. `listen` is the address this server is bound to (Node's server
/// components call back into it).
pub fn init(settings: Settings, listen: SocketAddr) {
    let Settings { dir, node, idle, eager, env } = settings;
    if !dir.join("server.js").is_file() {
        tracing::warn!("PRESENTON_UI_DIR={} has no server.js; the web UI is disabled", dir.display());
        return;
    }
    let host = if listen.ip().is_unspecified() { Ipv4Addr::LOCALHOST.into() } else { listen.ip() };
    let backend = format!("http://{}", SocketAddr::new(host, listen.port()));
    let client = match reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build() {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!("web UI disabled: {e}");
            return;
        }
    };
    let ui = Arc::new(UiProxy {
        dir,
        node,
        env,
        backend,
        client,
        child: Mutex::new(None),
        inflight: Arc::new(AtomicUsize::new(0)),
        last_used: Arc::new(StdMutex::new(Instant::now())),
    });
    if UI.set(ui.clone()).is_err() {
        return;
    }
    if let Some(idle) = idle {
        tokio::spawn(reap_idle(ui.clone(), idle));
    }
    if eager {
        tokio::spawn(async move {
            if let Err(e) = ui.ensure_running().await {
                tracing::warn!("web UI failed to start: {e}");
            }
        });
    }
}

/// Stop Node (server shutdown).
pub async fn shutdown() {
    if let Some(ui) = get() {
        ui.stop().await;
    }
}

struct Running {
    child: Child,
    port: u16,
}

pub struct UiProxy {
    dir: PathBuf,
    node: PathBuf,
    env: Vec<(String, String)>,
    backend: String,
    client: reqwest::Client,
    child: Mutex<Option<Running>>,
    inflight: Arc<AtomicUsize>,
    last_used: Arc<StdMutex<Instant>>,
}

/// Counts a request (and its streamed response body) as UI activity.
struct Activity {
    inflight: Arc<AtomicUsize>,
    last_used: Arc<StdMutex<Instant>>,
}

impl Activity {
    fn new(ui: &UiProxy) -> Self {
        ui.inflight.fetch_add(1, Ordering::SeqCst);
        *ui.last_used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
        Self { inflight: ui.inflight.clone(), last_used: ui.last_used.clone() }
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        *self.last_used.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
        self.inflight.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Hop-by-hop headers (RFC 9110 §7.6.1) are not forwarded either way.
fn is_hop_by_hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection" | "keep-alive" | "proxy-authenticate" | "proxy-authorization" | "proxy-connection" | "te" | "trailer"
            | "transfer-encoding" | "upgrade"
    )
}

fn forwarded_headers(src: &HeaderMap, peer: Option<SocketAddr>) -> HeaderMap {
    let mut out = HeaderMap::with_capacity(src.len() + 3);
    for (k, v) in src {
        if !is_hop_by_hop(k) {
            out.append(k.clone(), v.clone());
        }
    }
    // nginx: `$proxy_add_x_forwarded_for`, and the forwarded proto/host kept
    // from an outer proxy, else this hop's own.
    if let Some(ip) = peer.map(|p| p.ip().to_string()) {
        let xff = match src.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            Some(prev) if !prev.is_empty() => format!("{prev}, {ip}"),
            _ => ip.clone(),
        };
        if let Ok(v) = HeaderValue::from_str(&xff) {
            out.insert("x-forwarded-for", v);
        }
        if let Ok(v) = HeaderValue::from_str(&ip) {
            out.insert("x-real-ip", v);
        }
    }
    if !src.contains_key("x-forwarded-proto") {
        out.insert("x-forwarded-proto", HeaderValue::from_static("http"));
    }
    if !src.contains_key("x-forwarded-host")
        && let Some(host) = src.get(header::HOST)
    {
        out.insert("x-forwarded-host", host.clone());
    }
    out
}

fn unavailable(msg: &str) -> Response {
    (StatusCode::BAD_GATEWAY, format!("The web UI is unavailable: {msg}")).into_response()
}

impl UiProxy {
    /// Forward one request to Node, starting it first if needed.
    pub async fn forward(&self, req: Request) -> Response {
        let activity = Activity::new(self);
        let port = match self.ensure_running().await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!("web UI: {e}");
                return unavailable(&e);
            }
        };
        let (parts, body) = req.into_parts();
        let peer = parts.extensions.get::<axum::extract::ConnectInfo<SocketAddr>>().map(|c| c.0);
        let pq = parts.uri.path_and_query().map_or("/", axum::http::uri::PathAndQuery::as_str);
        let url = format!("http://127.0.0.1:{port}{pq}");
        let upstream = self
            .client
            .request(parts.method, url)
            .headers(forwarded_headers(&parts.headers, peer))
            .body(reqwest::Body::wrap_stream(body.into_data_stream()))
            .send()
            .await;
        let resp = match upstream {
            Ok(r) => r,
            Err(e) => return unavailable(&e.to_string()),
        };
        let status = resp.status();
        let mut headers = HeaderMap::with_capacity(resp.headers().len());
        for (k, v) in resp.headers() {
            if !is_hop_by_hop(k) {
                headers.append(k.clone(), v.clone());
            }
        }
        let stream = resp.bytes_stream().map(move |chunk| {
            let _ = &activity;
            chunk
        });
        let mut out = Response::new(Body::from_stream(stream));
        *out.status_mut() = status;
        *out.headers_mut() = headers;
        out
    }

    /// The port Node listens on, after starting it if it is not running.
    async fn ensure_running(&self) -> Result<u16, String> {
        let mut guard = self.child.lock().await;
        if let Some(run) = guard.as_mut() {
            match run.child.try_wait() {
                Ok(None) => return Ok(run.port),
                Ok(Some(status)) => tracing::warn!("web UI process exited ({status}); restarting"),
                Err(e) => tracing::warn!("web UI process state unknown ({e}); restarting"),
            }
            *guard = None;
        }
        let port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|l| l.local_addr())
            .map_err(|e| format!("no free port: {e}"))?
            .port();
        let started = Instant::now();
        let mut cmd = Command::new(&self.node);
        cmd.arg("server.js")
            .current_dir(&self.dir)
            .env("NODE_ENV", "production")
            .env("NEXT_TELEMETRY_DISABLED", "1")
            .env("HOSTNAME", "127.0.0.1")
            .env("PORT", port.to_string())
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null())
            .kill_on_drop(true);
        crate::child_process::hide_window(cmd.as_std_mut());
        if std::env::var_os("FAST_API_INTERNAL_URL").is_none_or(|v| v.is_empty()) {
            cmd.env("FAST_API_INTERNAL_URL", &self.backend);
        }
        let mut child = cmd.spawn().map_err(|e| format!("starting {}: {e}", self.node.display()))?;
        loop {
            if tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.is_ok() {
                break;
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("Node.js exited during startup ({status})"));
            }
            if started.elapsed() > START_TIMEOUT {
                let _ = child.start_kill();
                return Err("Node.js did not start listening in time".to_owned());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        tracing::info!(port, ms = started.elapsed().as_millis(), "web UI started");
        *guard = Some(Running { child, port });
        Ok(port)
    }

    async fn stop(&self) {
        if let Some(mut run) = self.child.lock().await.take() {
            let _ = run.child.start_kill();
            let _ = run.child.wait().await;
        }
    }

    fn idle_for(&self) -> Option<Duration> {
        if self.inflight.load(Ordering::SeqCst) > 0 {
            return None;
        }
        Some(self.last_used.lock().unwrap_or_else(PoisonError::into_inner).elapsed())
    }
}

/// Stops Node once it has served nothing for `idle`.
async fn reap_idle(ui: Arc<UiProxy>, idle: Duration) {
    let tick = (idle / 4).clamp(Duration::from_secs(1), Duration::from_secs(30));
    loop {
        tokio::time::sleep(tick).await;
        if ui.idle_for().is_some_and(|d| d >= idle) {
            let mut guard = ui.child.lock().await;
            // Re-check under the lock: a request may have started meanwhile.
            if ui.idle_for().is_some_and(|d| d >= idle)
                && let Some(mut run) = guard.take()
            {
                let _ = run.child.start_kill();
                let _ = run.child.wait().await;
                tracing::info!("web UI stopped after {}s idle", idle.as_secs());
            }
        }
    }
}
