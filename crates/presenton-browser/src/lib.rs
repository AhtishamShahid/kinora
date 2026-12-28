//! On-demand headless Chromium for exports that need a real browser (Smart
//! slides: LLM-written HTML with the Tailwind runtime and Chart.js scripts;
//! for now also Template V2 decks, until the native layout covers them).
//!
//! * One browser process per [`Browser`], started on first use, stopped after
//!   [`BrowserConfig::idle_timeout`] without open pages, and restarted
//!   transparently after a crash.
//! * At most [`BrowserConfig::max_pages`] pages at once (a semaphore); other
//!   callers wait.
//! * Pages are offline by construction: every request goes through the
//!   caller's [`ResourceLoader`] (CDP `Fetch` interception), so assets come
//!   from disk and nothing reaches the network unless the loader allows it.
//! * Chromium is found through [`find_executable`]: `PRESENTON_CHROMIUM_PATH`,
//!   `PUPPETEER_EXECUTABLE_PATH`, `CHROME_PATH`, the bundled
//!   `chrome-headless-shell` (`/opt/chrome-headless-shell` in the Docker
//!   image), `PATH`, then the platform's usual install locations.
//!
//! The CDP client is ours (`cdp`, `transport`, `ws`): a few hundred lines
//! over `--remote-debugging-pipe` (Unix; the browser exits with this process)
//! or a loopback WebSocket, instead of a generated binding of the whole
//! protocol. `chromiumoxide` was the alternative: its generated protocol
//! types (every CDP domain) cost far more compile time and binary size than
//! the dozen methods used here, and it brings its own WebSocket and async
//! stack; this crate adds no crate to the workspace's lock file.

mod cdp;
mod launch;
mod page;
mod transport;
mod ws;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub use launch::{BUNDLED_DIR, EXECUTABLE_ENV, LEAN_FLAGS, find_executable, is_installed};
pub use page::{Clip, Page, SettleOptions};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "No Chromium executable found. Install chromium or chrome-headless-shell, or set PUPPETEER_EXECUTABLE_PATH to a Chromium binary."
    )]
    NoExecutable,
    #[error("Chromium failed to start: {0}")]
    Launch(String),
    #[error("browser connection: {0}")]
    Io(#[from] std::io::Error),
    #[error("browser connection closed")]
    Closed,
    #[error("the page crashed")]
    Crashed,
    #[error("{method} failed: {message}")]
    Protocol { method: String, message: String },
    #[error("timed out waiting for {0}")]
    Timeout(String),
    #[error("navigation failed: {0}")]
    Navigation(String),
    #[error("script error: {0}")]
    Script(String),
}

impl Error {
    /// Whether the browser itself is gone (a relaunch may help).
    #[must_use]
    pub fn is_browser_gone(&self) -> bool {
        matches!(self, Self::Closed | Self::Crashed | Self::Io(_))
    }
}

#[derive(Debug, Clone)]
pub struct BrowserConfig {
    /// Explicit executable; `None` searches (see [`find_executable`]).
    pub executable: Option<PathBuf>,
    /// Extra directories that may hold a bundled `chrome-headless-shell`.
    pub search_dirs: Vec<PathBuf>,
    /// Parent of the throw-away profile directories.
    pub temp_dir: PathBuf,
    /// Stop the browser after this long without open pages.
    pub idle_timeout: Duration,
    /// Pages open at once.
    pub max_pages: usize,
    pub launch_timeout: Duration,
    /// Per-command timeout (navigation, printing, evaluation).
    pub command_timeout: Duration,
    /// `--no-sandbox`; `None`: only when running as root (as in Docker).
    pub no_sandbox: Option<bool>,
    pub extra_args: Vec<String>,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            executable: None,
            search_dirs: Vec::new(),
            temp_dir: std::env::temp_dir(),
            idle_timeout: Duration::from_mins(1),
            max_pages: 2,
            launch_timeout: Duration::from_secs(30),
            command_timeout: Duration::from_mins(2),
            no_sandbox: None,
            extra_args: Vec::new(),
        }
    }
}

/// A response for an intercepted request.
#[derive(Debug, Clone)]
pub struct Resource {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// What to do with a request the page makes.
#[derive(Debug)]
pub enum Intercept {
    Fulfill(Resource),
    /// Let Chromium fetch it itself.
    Continue,
    /// Fail it (`net::ERR_BLOCKED_BY_CLIENT`).
    Fail,
}

/// Answers a page's requests.
pub trait ResourceLoader: Send + Sync + 'static {
    fn load<'a>(&'a self, url: &'a str, method: &'a str) -> Pin<Box<dyn Future<Output = Intercept> + Send + 'a>>;
}

/// A loader that fails every request (fully offline pages).
pub struct Offline;

impl ResourceLoader for Offline {
    fn load<'a>(&'a self, _url: &'a str, _method: &'a str) -> Pin<Box<dyn Future<Output = Intercept> + Send + 'a>> {
        Box::pin(async { Intercept::Fail })
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Running {
    process: launch::Process,
    conn: cdp::Connection,
}

struct Activity {
    open_pages: usize,
    last_used: Instant,
}

struct Shared {
    config: BrowserConfig,
    running: tokio::sync::Mutex<Option<Running>>,
    permits: Arc<Semaphore>,
    activity: Mutex<Activity>,
    reaper_started: AtomicBool,
    launches: AtomicU64,
}

/// Held by every open page: its concurrency permit and activity bookkeeping.
pub(crate) struct Lease {
    shared: Arc<Shared>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut a = lock(&self.shared.activity);
        a.open_pages = a.open_pages.saturating_sub(1);
        a.last_used = Instant::now();
    }
}

/// The lazily started browser. Cheap to clone.
#[derive(Clone)]
pub struct Browser {
    shared: Arc<Shared>,
}

impl Browser {
    #[must_use]
    pub fn new(config: BrowserConfig) -> Self {
        let permits = Arc::new(Semaphore::new(config.max_pages.max(1)));
        Self {
            shared: Arc::new(Shared {
                config,
                running: tokio::sync::Mutex::new(None),
                permits,
                activity: Mutex::new(Activity { open_pages: 0, last_used: Instant::now() }),
                reaper_started: AtomicBool::new(false),
                launches: AtomicU64::new(0),
            }),
        }
    }

    #[must_use]
    pub fn config(&self) -> &BrowserConfig {
        &self.shared.config
    }

    /// The executable this browser would launch.
    #[must_use]
    pub fn executable(&self) -> Option<PathBuf> {
        find_executable(&self.shared.config)
    }

    /// Process id of the running browser, if one is running.
    pub async fn pid(&self) -> Option<u32> {
        let mut g = self.shared.running.lock().await;
        match g.as_mut() {
            Some(r) => (!r.process.exited() && !r.conn.is_closed()).then_some(r.process.pid).flatten(),
            None => None,
        }
    }

    /// How many times a browser process was started.
    #[must_use]
    pub fn launches(&self) -> u64 {
        self.shared.launches.load(Ordering::Relaxed)
    }

    /// Open a new page (tab) whose requests `loader` answers, with a
    /// `viewport` of CSS px. Starts the browser if needed, waits for a free
    /// slot, and relaunches once if the browser died.
    pub async fn new_page(&self, loader: Arc<dyn ResourceLoader>, viewport: (u32, u32)) -> Result<Page, Error> {
        let mut last_err = Error::Closed;
        for _ in 0..2 {
            let permit = Arc::clone(&self.shared.permits).acquire_owned().await.map_err(|_| Error::Closed)?;
            {
                let mut a = lock(&self.shared.activity);
                a.open_pages += 1;
                a.last_used = Instant::now();
            }
            let lease = Lease { shared: Arc::clone(&self.shared), _permit: permit };
            let conn = self.ensure_running().await?;
            match Page::open(conn, Arc::clone(&loader), viewport, self.shared.config.command_timeout, lease).await {
                Ok(p) => return Ok(p),
                Err(e) if e.is_browser_gone() || matches!(e, Error::Timeout(_)) => {
                    tracing::warn!("browser unusable ({e}); restarting it");
                    self.shutdown().await;
                    last_err = e;
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err)
    }

    async fn ensure_running(&self) -> Result<cdp::Connection, Error> {
        let mut guard = self.shared.running.lock().await;
        if let Some(r) = guard.as_mut() {
            if !r.conn.is_closed() && !r.process.exited() {
                return Ok(r.conn.clone());
            }
            tracing::warn!(pid = r.process.pid, "chromium exited unexpectedly; starting a new one");
        }
        if let Some(old) = guard.take() {
            old.process.stop(Duration::from_millis(100)).await;
        }
        let exe = find_executable(&self.shared.config).ok_or(Error::NoExecutable)?;
        let (process, conn) = launch::Process::launch(&exe, &self.shared.config).await?;
        self.shared.launches.fetch_add(1, Ordering::Relaxed);
        *guard = Some(Running { process, conn: conn.clone() });
        drop(guard);
        self.start_reaper();
        Ok(conn)
    }

    fn start_reaper(&self) {
        if self.shared.reaper_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let weak: Weak<Shared> = Arc::downgrade(&self.shared);
        let idle = self.shared.config.idle_timeout;
        let tick = (idle / 4).clamp(Duration::from_millis(100), Duration::from_secs(5));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(tick).await;
                let Some(shared) = weak.upgrade() else { break };
                let idle_now = {
                    let a = lock(&shared.activity);
                    a.open_pages == 0 && a.last_used.elapsed() >= idle
                };
                if idle_now {
                    let browser = Browser { shared };
                    if browser.shared.running.lock().await.is_some() {
                        tracing::info!("chromium idle for {idle:?}; stopping it");
                        browser.shutdown().await;
                    }
                }
            }
        });
    }

    /// Stop the browser now (open pages fail). The next [`Browser::new_page`]
    /// starts a new one.
    pub async fn shutdown(&self) {
        let running = self.shared.running.lock().await.take();
        if let Some(r) = running {
            let _ = r.conn.call("Browser.close", json!({}), None, Duration::from_secs(2)).await;
            r.conn.close().await;
            r.process.stop(Duration::from_secs(3)).await;
        }
    }
}
