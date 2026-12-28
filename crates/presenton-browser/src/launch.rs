//! Finding and starting Chromium.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::cdp::Connection;
use crate::transport::{Reader, Writer};
use crate::{BrowserConfig, Error};

/// Environment variables naming a Chromium executable, in priority order.
/// `PUPPETEER_EXECUTABLE_PATH` is what the old stack (and Electron builds) set.
pub const EXECUTABLE_ENV: [&str; 3] = ["PRESENTON_CHROMIUM_PATH", "PUPPETEER_EXECUTABLE_PATH", "CHROME_PATH"];

/// Where the Docker image installs the pinned `chrome-headless-shell`.
pub const BUNDLED_DIR: &str = "/opt/chrome-headless-shell";

/// Executables looked up on `PATH`, leanest first.
const PATH_NAMES: [&str; 7] =
    ["chrome-headless-shell", "chromium", "chromium-browser", "google-chrome-stable", "google-chrome", "chrome", "msedge"];

#[cfg(target_os = "macos")]
const PLATFORM_PATHS: &[&str] = &[
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
];
#[cfg(target_os = "windows")]
const PLATFORM_PATHS: &[&str] = &[
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
];
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const PLATFORM_PATHS: &[&str] = &[];

fn is_executable(p: &Path) -> bool {
    p.is_file()
}

/// `chrome-headless-shell` (or `chrome`) inside a bundled install directory:
/// the directory itself, or one level down (`chrome-headless-shell-linux64/`).
fn in_bundle(dir: &Path) -> Option<PathBuf> {
    let names = ["chrome-headless-shell", "chrome-headless-shell.exe", "chrome", "chrome.exe"];
    let direct = names.iter().map(|n| dir.join(n)).find(|p| is_executable(p));
    direct.or_else(|| {
        let mut subdirs: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_dir()).collect();
        subdirs.sort();
        subdirs.iter().find_map(|d| names.iter().map(|n| d.join(n)).find(|p| is_executable(p)))
    })
}

/// Whether there is a browser to launch.
#[must_use]
pub fn is_installed(config: &BrowserConfig) -> bool {
    find_executable(config).is_some_and(|p| is_executable(&p))
}

/// Resolve the browser to launch: the configured path, then the environment
/// ([`EXECUTABLE_ENV`]), the bundled headless shell ([`BUNDLED_DIR`] and
/// `config.search_dirs`), `PATH`, and the platform's usual install locations.
#[must_use]
pub fn find_executable(config: &BrowserConfig) -> Option<PathBuf> {
    if let Some(p) = &config.executable {
        return Some(p.clone());
    }
    for var in EXECUTABLE_ENV {
        if let Ok(v) = std::env::var(var) {
            let v = v.trim();
            if !v.is_empty() {
                return Some(PathBuf::from(v));
            }
        }
    }
    let bundled = std::iter::once(PathBuf::from(BUNDLED_DIR)).chain(config.search_dirs.iter().cloned());
    for dir in bundled {
        if let Some(p) = in_bundle(&dir) {
            return Some(p);
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for name in PATH_NAMES {
            for dir in std::env::split_paths(&path) {
                for candidate in [dir.join(name), dir.join(format!("{name}.exe"))] {
                    if is_executable(&candidate) {
                        return Some(candidate);
                    }
                }
            }
        }
    }
    PLATFORM_PATHS.iter().map(PathBuf::from).find(|p| is_executable(p))
}

/// Flags for a small, deterministic, offline-by-default headless browser.
/// They follow Puppeteer's defaults where those affect rendering
/// (`--force-color-profile=srgb`, `--hide-scrollbars`, no background
/// throttling) and drop everything an export does not use.
pub const LEAN_FLAGS: &[&str] = &[
    "--headless=new",
    "--disable-gpu",
    "--disable-dev-shm-usage",
    "--renderer-process-limit=1",
    "--disable-extensions",
    "--disable-background-networking",
    "--disable-background-timer-throttling",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-breakpad",
    "--disable-component-update",
    "--disable-default-apps",
    "--disable-sync",
    "--disable-client-side-phishing-detection",
    "--disable-hang-monitor",
    "--disable-ipc-flooding-protection",
    "--disable-popup-blocking",
    "--disable-prompt-on-repost",
    "--disable-domain-reliability",
    "--disable-features=Translate,BackForwardCache,MediaRouter,OptimizationHints,AcceptCHFrame,InterestFeedContentSuggestions,CalculateNativeWinOcclusion,DialMediaRouteProvider",
    "--metrics-recording-only",
    "--mute-audio",
    "--no-first-run",
    "--no-default-browser-check",
    "--no-pings",
    "--password-store=basic",
    "--use-mock-keychain",
    "--force-color-profile=srgb",
    "--hide-scrollbars",
    "--js-flags=--max-old-space-size=256",
];

fn running_as_root() -> bool {
    std::fs::read_to_string("/proc/self/status").ok().is_some_and(|s| {
        s.lines().find_map(|l| l.strip_prefix("Uid:")).and_then(|v| v.split_whitespace().nth(1)).is_some_and(|euid| euid == "0")
    })
}

/// A running browser process.
pub struct Process {
    child: Child,
    profile_dir: PathBuf,
    pub pid: Option<u32>,
}

/// The last lines Chromium wrote to stderr (start-up failures explain themselves there).
type Tail = Arc<Mutex<Vec<String>>>;

fn drain_stderr(stderr: tokio::process::ChildStderr) -> (Tail, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let tail: Tail = Arc::default();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let t = Arc::clone(&tail);
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::trace!(target: "presenton_browser::chromium", "{line}");
            let _ = tx.send(line.clone());
            let mut t = crate::lock(&t);
            if t.len() == 20 {
                t.remove(0);
            }
            t.push(line);
        }
    });
    (tail, rx)
}

/// Run Chromium with fds 3/4 wired to our stdin/stdout pipes through `/bin/sh`
/// (no `unsafe` fd juggling here): `exec chrome ... 3<&0 4>&1 </dev/null >/dev/null`.
fn pipe_command(exe: &Path) -> Option<Command> {
    if !cfg!(unix) || !Path::new("/bin/sh").is_file() {
        return None;
    }
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c").arg(r#"exec "$0" "$@" 3<&0 4>&1 </dev/null >/dev/null"#).arg(exe).arg("--remote-debugging-pipe");
    Some(cmd)
}

/// Remove profile directories left behind by servers that are gone (a killed
/// server's browser exits on its own, but its profile stays).
fn sweep_stale_profiles(temp_dir: &Path) {
    if !Path::new("/proc/self").exists() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(temp_dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|n| n.strip_prefix("chromium-profile-")) else { continue };
        let Some(pid) = rest.split('-').next().and_then(|p| p.parse::<u32>().ok()) else { continue };
        if pid != std::process::id() && !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

impl Process {
    pub async fn launch(exe: &Path, config: &BrowserConfig) -> Result<(Self, Connection), Error> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        sweep_stale_profiles(&config.temp_dir);
        let profile_dir = config.temp_dir.join(format!("chromium-profile-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&profile_dir).map_err(|e| Error::Launch(format!("cannot create {}: {e}", profile_dir.display())))?;

        let piped = pipe_command(exe);
        let use_pipe = piped.is_some();
        let mut cmd = piped.unwrap_or_else(|| {
            let mut c = Command::new(exe);
            c.arg("--remote-debugging-address=127.0.0.1").arg("--remote-debugging-port=0");
            c
        });
        cmd.args(LEAN_FLAGS).args(&config.extra_args).arg(format!("--user-data-dir={}", profile_dir.display()));
        if config.no_sandbox.unwrap_or_else(running_as_root) {
            cmd.arg("--no-sandbox");
        }
        cmd.arg("about:blank").stderr(Stdio::piped()).kill_on_drop(true);
        if use_pipe {
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null()).stdout(Stdio::null());
        }
        let mut child = cmd.spawn().map_err(|e| Error::Launch(format!("cannot start {}: {e}", exe.display())))?;
        let pid = child.id();
        let stderr = child.stderr.take().ok_or_else(|| Error::Launch("no stderr pipe".into()))?;
        let (tail, mut lines) = drain_stderr(stderr);
        let mut process = Self { child, profile_dir, pid };
        let failed = |process: Self, why: String| async move {
            let msg = format!("{} {why}: {}", exe.display(), crate::lock(&tail).join(" | "));
            process.stop(Duration::from_millis(100)).await;
            Err(Error::Launch(msg))
        };

        let conn = if use_pipe {
            let (Some(stdin), Some(stdout)) = (process.child.stdin.take(), process.child.stdout.take()) else {
                return failed(process, "has no pipes".into()).await;
            };
            let conn = Connection::over(Reader::Pipe(tokio::io::BufReader::with_capacity(256 * 1024, stdout)), Writer::Pipe(stdin));
            match conn.call("Browser.getVersion", serde_json::json!({}), None, config.launch_timeout).await {
                Ok(_) => conn,
                Err(e) => return failed(process, format!("did not answer over the DevTools pipe ({e})")).await,
            }
        } else {
            let found = tokio::time::timeout(config.launch_timeout, async {
                while let Some(line) = lines.recv().await {
                    if let Some(url) = line.split("DevTools listening on ").nth(1) {
                        return Some(url.trim().to_owned());
                    }
                }
                None
            })
            .await;
            match found {
                Ok(Some(url)) => match Connection::connect(&url).await {
                    Ok(c) => c,
                    Err(e) => return failed(process, format!("refused the DevTools connection ({e})")).await,
                },
                Ok(None) => return failed(process, "exited during start-up".into()).await,
                Err(_) => return failed(process, format!("did not open DevTools within {:?}", config.launch_timeout)).await,
            }
        };
        tracing::info!(pid, exe = %exe.display(), pipe = use_pipe, "chromium started");
        Ok((process, conn))
    }

    /// Whether the process has exited.
    pub fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// Stop the browser: `Browser.close` was already attempted by the caller;
    /// wait briefly, then kill, and remove the profile directory.
    pub async fn stop(mut self, grace: Duration) {
        if tokio::time::timeout(grace, self.child.wait()).await.is_err() {
            let _ = self.child.kill().await;
        }
        let dir = std::mem::take(&mut self.profile_dir);
        let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir)).await;
        tracing::info!(pid = self.pid, "chromium stopped");
    }
}
