//! The server's export browser: one lazily started Chromium shared by every
//! export, and the resource loader that serves an export page's requests
//! from disk (`/app_data`, `/static`, the Next.js `public/` assets) without a
//! round trip through the HTTP server or its auth.

use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use kinora_browser::{Browser, BrowserConfig, Intercept, Resource, ResourceLoader};
use kinora_scene::html::SVG_UPDATE_ROUTE;

use crate::auth::principal::Owner;
use crate::state::AppState;

/// Origin of export pages. Requests to it never leave the process.
pub const PAGE_ORIGIN: &str = "http://kinora.export";

/// Largest remote asset fetched for an export page.
const MAX_REMOTE_BYTES: usize = 64 << 20;

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok())
}

/// Whether there is a browser to fall back to. The standard container image has none.
#[must_use]
pub fn installed(state: &AppState) -> bool {
    kinora_browser::is_installed(&config(state))
}

/// The process-wide browser (`EXPORT_TASK_SERVICE`'s counterpart).
pub fn shared(state: &AppState) -> &'static Browser {
    static B: OnceLock<Browser> = OnceLock::new();
    B.get_or_init(|| Browser::new(config(state)))
}

fn config(state: &AppState) -> BrowserConfig {
    BrowserConfig {
        search_dirs: vec![state.config.app_data_dir.join("cache").join("chromium")],
        temp_dir: crate::temp_files::abspath(&state.config.temp_dir),
        idle_timeout: Duration::from_secs(env_u64("KINORA_CHROMIUM_IDLE_SECONDS").unwrap_or(60)),
        max_pages: usize::try_from(env_u64("KINORA_EXPORT_CONCURRENCY").unwrap_or(2)).unwrap_or(2).max(1),
        command_timeout: Duration::from_secs(env_u64("KINORA_EXPORT_TIMEOUT_SECONDS").unwrap_or(300)),
        // Containers block the user namespaces Chromium's sandbox needs (the Docker image sets it).
        no_sandbox: std::env::var("KINORA_CHROMIUM_NO_SANDBOX").ok().map(|v| crate::config::is_truthy(&v)),
        ..BrowserConfig::default()
    }
}

/// Answers an export page's requests.
pub struct Assets {
    app_data: PathBuf,
    static_dir: PathBuf,
    public_dir: PathBuf,
    owner: Owner,
    http: reqwest::Client,
}

impl Assets {
    #[must_use]
    pub fn new(state: &AppState, owner: Owner) -> Self {
        Self {
            app_data: crate::temp_files::abspath(&state.config.app_data_dir),
            static_dir: crate::temp_files::abspath(&state.config.static_dir),
            public_dir: state.config.public_dir(),
            owner,
            http: state.http.clone(),
        }
    }

    fn local(&self, path: &str) -> Option<Resource> {
        let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy().into_owned();
        let file = if let Some(rel) = decoded.strip_prefix("/app_data/") {
            if let Some(uid) = self.owner.0 {
                let parts = crate::app_data::normalized_parts(path)?;
                if !crate::app_data::is_public_font(&parts) && !crate::app_data::is_authorized(path, &self.app_data, uid, false) {
                    return Some(status(404));
                }
            }
            confined(&self.app_data, rel)
        } else if let Some(rel) = decoded.strip_prefix("/static/") {
            if let Some(svg) = crate::icons::bundled::icon(rel) {
                return Some(Resource { status: 200, content_type: "image/svg+xml".into(), body: svg.into() });
            }
            confined(&self.static_dir, rel)
        } else {
            confined(&self.public_dir, decoded.trim_start_matches('/'))
        };
        let Some(file) = file else { return Some(status(404)) };
        match std::fs::read(&file) {
            Ok(body) => Some(Resource { status: 200, content_type: mime_for(&file).to_owned(), body }),
            Err(_) => Some(status(404)),
        }
    }

    /// An icon in the colour of the deck's theme.
    fn icon(&self, query: &str) -> Resource {
        match crate::icons::repaint::repaint(&self.static_dir, query) {
            Ok(svg) => Resource { status: 200, content_type: "image/svg+xml".into(), body: svg.into_bytes() },
            Err((code, _)) => status(code),
        }
    }

    async fn remote(&self, url: &str) -> Intercept {
        // In the parity harness only redirected hosts may be contacted.
        if std::env::var_os("PARITY_EXT_BASE").is_some() && crate::outbound::url(url) == url {
            return Intercept::Fail;
        }
        let target = crate::outbound::url(url).into_owned();
        let Ok(mut resp) = self.http.get(&target).timeout(Duration::from_secs(20)).send().await else { return Intercept::Fail };
        let status = resp.status().as_u16();
        let content_type = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_owned();
        let mut body = Vec::new();
        loop {
            match resp.chunk().await {
                Ok(Some(c)) if body.len() + c.len() <= MAX_REMOTE_BYTES => body.extend_from_slice(&c),
                Ok(Some(_)) | Err(_) => return Intercept::Fail,
                Ok(None) => break,
            }
        }
        Intercept::Fulfill(Resource { status, content_type, body })
    }
}

fn status(code: u16) -> Resource {
    Resource { status: code, content_type: "text/plain".into(), body: Vec::new() }
}

/// `root/rel` when it stays inside `root` (no `..`, no absolute parts).
fn confined(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let path = root.join(rel);
    let resolved = crate::temp_files::canonicalize(&path).ok()?;
    let resolved_root = crate::temp_files::canonicalize(root).ok()?;
    resolved.starts_with(&resolved_root).then_some(resolved)
}

fn mime_for(path: &Path) -> &'static str {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

/// Whether `host` is this server as the page may name it.
fn is_local_host(host: &str) -> bool {
    let h = host.rsplit_once(':').map_or(host, |(h, p)| if p.chars().all(|c| c.is_ascii_digit()) { h } else { host });
    matches!(h, "kinora.export" | "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]")
}

impl ResourceLoader for Assets {
    fn load<'a>(&'a self, url: &'a str, method: &'a str) -> Pin<Box<dyn Future<Output = Intercept> + Send + 'a>> {
        Box::pin(async move {
            let Some(rest) = url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")) else {
                return Intercept::Continue;
            };
            let (host, path) = rest.find('/').map_or((rest, "/"), |i| (&rest[..i], &rest[i..]));
            let path = path.split('#').next().unwrap_or("/");
            let (path, query) = path.split_once('?').unwrap_or((path, ""));
            if is_local_host(host) {
                if path == SVG_UPDATE_ROUTE {
                    return Intercept::Fulfill(self.icon(query));
                }
                return self.local(path).map_or(Intercept::Fail, Intercept::Fulfill);
            }
            if method != "GET" {
                return Intercept::Fail;
            }
            self.remote(url).await
        })
    }
}

/// Make the loader shareable with the browser crate.
#[must_use]
pub fn loader(assets: Assets) -> Arc<dyn ResourceLoader> {
    Arc::new(assets)
}
