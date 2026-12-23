//! Rendering a presentation to PDF or PPTX bytes.
//!
//! `PRESENTON_EXPORT_DEBUG_DIR` (diagnostics): the last export page and
//! snapshot are written there as `page.html` / `snapshot.json`.
//!
//! Per deck, the [`Exporter`] picks a path:
//!
//! 1. **native** (no browser): [`native_export`], the seam where the native
//!    scene layout (`presenton-scene::layout`, S4) plugs in. It declines every
//!    deck until that lands;
//! 2. **browser**: the deck document of `presenton_scene::html::deck_document`
//!    (upstream's `/pdf-maker` page: Template V2 slides, and Smart slides with
//!    the Tailwind runtime and the `useSmartChartInjection` port) is loaded
//!    into the shared headless Chromium, then printed (`printToPDF`) or
//!    snapshotted (`presenton_export::snapshot::SNAPSHOT_JS`) and mapped to a
//!    PPTX ([`pptx`]).

use std::sync::Arc;
use std::time::Duration;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use presenton_browser::{Clip, Intercept, Page, ResourceLoader, SettleOptions};
use presenton_export::snapshot::{DeckSnapshot, SNAPSHOT_JS};
use presenton_export::{MapOptions, Mapped, RasterMode, RasterRequest, map_deck};
use serde_json::Value;

use super::browser::{self, Assets, PAGE_ORIGIN};
use crate::auth::principal::Owner;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Pdf,
    Pptx,
}

impl Format {
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pdf" => Some(Self::Pdf),
            "pptx" => Some(Self::Pptx),
            _ => None,
        }
    }

    #[must_use]
    pub fn ext(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Pptx => "pptx",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error(transparent)]
    Browser(#[from] presenton_browser::Error),
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Render(String),
}

/// `/vendor/...` URLs of upstream's vendored runtimes (`lib/tailwind-browser.ts`,
/// `lib/chart-browser.ts`), served from the Next.js `public/` directory.
pub const TAILWIND_BROWSER_SCRIPT_URL: &str = "/vendor/tailwindcss-browser-4.3.3.js";
pub const CHART_BROWSER_SCRIPT_URL: &str = "/vendor/chart-4.5.1.umd.min.js";
pub const CHART_DATALABELS_SCRIPT_URL: &str = "/vendor/chartjs-plugin-datalabels-2.2.0.min.js";

/// The deck document's readiness: fonts loaded, text fitted, charts drawn.
const DECK_READY: &str = "document.documentElement.dataset.presentonDeck === 'ready' \
    && (!window.__PRESENTON_JSON_CHARTS__ || window.__PRESENTON_JSON_CHARTS__.status === 'ready')";

/// `/pdf-maker` URL of export pages (relative URLs resolve against it).
fn page_url() -> String {
    format!("{PAGE_ORIGIN}/pdf-maker")
}

/// The native seam (S4): render without a browser when the native layout
/// covers every slide of the deck. Not available yet.
#[allow(clippy::unnecessary_wraps)]
fn native_export(_presentation: &Value, _format: Format) -> Option<Result<Vec<u8>, ExportError>> {
    None
}

pub struct Exporter<'a> {
    state: &'a AppState,
    owner: Owner,
}

impl<'a> Exporter<'a> {
    #[must_use]
    pub fn new(state: &'a AppState, owner: Owner) -> Self {
        Self { state, owner }
    }

    /// Render `presentation` (`PresentationWithSlides` JSON, as
    /// `/api/export-presentation-data/{id}` returns it).
    pub async fn render(&self, presentation: &Value, format: Format) -> Result<Vec<u8>, ExportError> {
        if let Some(done) = native_export(presentation, format) {
            return done;
        }
        let html = deck_html(presentation)?;
        let assets = Assets::new(self.state, self.owner);
        // export-core measured PPTX geometry in a 3000 px wide viewport (see
        // PDF_PRINT_STYLE); printing lays out on the @page box instead.
        let viewport = match format {
            Format::Pptx => (3000, 720),
            Format::Pdf => (1280, 720),
        };
        let browser = browser::shared(self.state);
        let loader = browser::loader(assets);
        let mut page = browser.new_page(Arc::clone(&loader), viewport).await?;
        let debug_dir = std::env::var_os("PRESENTON_EXPORT_DEBUG_DIR").map(PathBuf::from);
        if let Some(dir) = &debug_dir {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(dir.join("page.html"), &html);
        }
        page.set_content(&page_url(), html).await?;
        let waited = page
            .settle(&SettleOptions { quiet: Duration::from_millis(300), max: Duration::from_secs(30), ready_when: Some(DECK_READY.to_owned()) })
            .await?;
        tracing::debug!(waited_ms = waited, "export page settled");
        let out = match format {
            Format::Pdf => page.print_pdf().await?,
            Format::Pptx => {
                let work = crate::temp_files::abspath(&self.state.config.temp_dir).join(format!("export-{}", uuid::Uuid::new_v4().simple()));
                let out = pptx(&page, loader.as_ref(), &work, debug_dir.as_deref()).await;
                let _ = tokio::fs::remove_dir_all(&work).await;
                out?
            }
        };
        page.close().await;
        Ok(out)
    }
}

/// The `/pdf-maker` deck document (S2).
fn deck_html(presentation: &Value) -> Result<String, ExportError> {
    let fastapi = std::env::var("NEXT_PUBLIC_FAST_API").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let opts = presenton_scene::html::DeckOptions {
        assets: presenton_scene::html::AssetEnv::Browser { page_origin: PAGE_ORIGIN.to_owned(), configured_fastapi_url: fastapi },
        chart_script_url: CHART_BROWSER_SCRIPT_URL.to_owned(),
        chart_datalabels_script_url: CHART_DATALABELS_SCRIPT_URL.to_owned(),
        tailwind_script_url: TAILWIND_BROWSER_SCRIPT_URL.to_owned(),
    };
    let deck = presenton_scene::html::deck_document(presentation, &opts);
    if deck.html.is_empty() {
        return Err(ExportError::Unavailable("The export page could not be built".into()));
    }
    Ok(deck.html)
}

/// Pictures the mapper wants rendered: the slide's `node`, alone, on a
/// transparent canvas. `node` counts elements the way `snapshot.js` does
/// (document pre-order; skipped tags, `display: none` subtrees and replaced
/// elements' insides left out).
const RASTER_BEGIN_JS: &str = r##"((slide, node, mode, unfaded) => {
  const SKIP = new Set(["script", "style", "link", "meta", "template", "noscript", "title", "head"]);
  const LEAF = new Set(["img", "svg", "canvas", "video", "iframe", "object", "embed"]);
  const wrapper = document.querySelector("#presentation-slides-wrapper");
  const roots = Array.from((wrapper || document.body).children).filter((c) => !SKIP.has(c.localName));
  const root = roots[slide];
  if (!root) return null;
  let n = 0, found = null;
  (function visit(el) {
    if (found || SKIP.has(el.localName) || getComputedStyle(el).display === "none") return;
    if (n++ === node) { found = el; return; }
    if (LEAF.has(el.localName)) return;
    for (const c of el.children) visit(c);
  })(root);
  if (!found || getComputedStyle(found).visibility !== "visible") return null;
  const style = document.createElement("style");
  style.id = "__presenton-raster-style";
  style.textContent = `html[data-presenton-raster], html[data-presenton-raster] body { background: transparent !important; }
[data-presenton-raster-hide] { visibility: hidden !important; }
[data-presenton-raster-unfade] { opacity: 1 !important; }
[data-presenton-raster-unfade][data-presenton-raster-target] { transform: none !important; }
[data-presenton-raster-target] { visibility: visible !important; }
[data-presenton-raster-target="background"] { color: transparent !important; text-shadow: none !important; }
[data-presenton-raster-target="background"]::before, [data-presenton-raster-target="background"]::after { visibility: hidden !important; }`;
  document.head.appendChild(style);
  document.documentElement.setAttribute("data-presenton-raster", "");
  for (const e of document.body.querySelectorAll("*")) {
    if (e === found) continue;
    if (mode === "element" && found.contains(e)) continue;
    e.setAttribute("data-presenton-raster-hide", "");
  }
  found.setAttribute("data-presenton-raster-target", mode);
  // RasterRequest.unfaded: the model's picture carries the (cumulative) opacity.
  if (unfaded) for (let e = found; e; e = e.parentElement) e.setAttribute("data-presenton-raster-unfade", "");
  const r = root.getBoundingClientRect();
  return { x: r.left + window.scrollX, y: r.top + window.scrollY };
})"##;

const RASTER_END_JS: &str = r#"(() => {
  document.getElementById("__presenton-raster-style")?.remove();
  document.documentElement.removeAttribute("data-presenton-raster");
  for (const e of document.querySelectorAll("[data-presenton-raster-hide]")) e.removeAttribute("data-presenton-raster-hide");
  for (const e of document.querySelectorAll("[data-presenton-raster-target]")) e.removeAttribute("data-presenton-raster-target");
  for (const e of document.querySelectorAll("[data-presenton-raster-unfade]")) e.removeAttribute("data-presenton-raster-unfade");
})()"#;

/// Device pixels per CSS px of rasterised pictures.
const RASTER_SCALE: f64 = 2.0;

#[derive(serde::Deserialize)]
struct Origin {
    x: f64,
    y: f64,
}

async fn capture_raster(page: &Page, r: &RasterRequest) -> Result<Option<Vec<u8>>, ExportError> {
    let mode = match r.mode {
        RasterMode::Element => "element",
        RasterMode::Background => "background",
    };
    let expr = format!("{RASTER_BEGIN_JS}({}, {}, {mode:?}, {})", r.slide, r.node, r.unfaded);
    let origin: Option<Origin> = page.evaluate_as(&expr).await?;
    let Some(origin) = origin else { return Ok(None) };
    let shot = if r.clip.w > 0.0 && r.clip.h > 0.0 {
        let clip = Clip { x: origin.x + r.clip.x, y: origin.y + r.clip.y, width: r.clip.w, height: r.clip.h, scale: RASTER_SCALE };
        page.screenshot_png(clip).await.map(Some)
    } else {
        Ok(None)
    };
    page.evaluate(RASTER_END_JS).await?;
    Ok(shot?)
}

/// File extension for a fetched picture.
fn picture_ext(content_type: &str, url: &str) -> &'static str {
    let ct = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    match ct.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/bmp" => "bmp",
        _ => {
            let path = url.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
            [".png", ".jpeg", ".jpg", ".gif", ".webp", ".svg", ".bmp"]
                .iter()
                .find(|e| path.ends_with(*e))
                .map_or("png", |e| match *e {
                    ".png" => "png",
                    ".jpeg" | ".jpg" => "jpg",
                    ".gif" => "gif",
                    ".webp" => "webp",
                    ".svg" => "svg",
                    _ => "bmp",
                })
        }
    }
}

/// Snapshot the loaded deck, map it (S3's clean-room mapper) and write the
/// PPTX, resolving rasters and network pictures into `work`.
async fn pptx(page: &Page, loader: &dyn ResourceLoader, work: &Path, debug_dir: Option<&Path>) -> Result<Vec<u8>, ExportError> {
    let snapshot: DeckSnapshot = page.evaluate_as(&format!("({SNAPSHOT_JS})({{}})")).await?;
    if let Some(dir) = debug_dir {
        let _ = std::fs::write(dir.join("snapshot.json"), serde_json::to_vec(&snapshot).unwrap_or_default());
    }
    let mapped = map_deck(&snapshot, &MapOptions::default());
    tokio::fs::create_dir_all(work).await.map_err(|e| ExportError::Render(format!("cannot create {}: {e}", work.display())))?;
    let io = |e: std::io::Error| ExportError::Render(e.to_string());

    let mut rasters: HashMap<String, PathBuf> = HashMap::new();
    if !mapped.rasters.is_empty() {
        page.set_transparent_background(true).await?;
        for (i, r) in mapped.rasters.iter().enumerate() {
            if let Some(png) = capture_raster(page, r).await? {
                let path = work.join(format!("raster-{i}.png"));
                tokio::fs::write(&path, png).await.map_err(io)?;
                rasters.insert(r.key.clone(), path);
            }
        }
        page.set_transparent_background(false).await?;
    }

    let mut urls: HashMap<String, PathBuf> = HashMap::new();
    let deck = mapped.presentation().map_err(|e| ExportError::Render(format!("invalid presentation model: {e}")))?;
    for shape in deck.slides.iter().flat_map(|s| &s.shapes).chain(&deck.shapes) {
        let presenton_pptx::Shape::Picture(p) = shape else { continue };
        let src = &p.picture;
        if !src.is_network || urls.contains_key(&src.path) {
            continue;
        }
        if let Intercept::Fulfill(res) = loader.load(&src.path, "GET").await
            && (200..300).contains(&res.status)
        {
            let path = work.join(format!("picture-{}.{}", urls.len(), picture_ext(&res.content_type, &src.path)));
            tokio::fs::write(&path, &res.body).await.map_err(io)?;
            urls.insert(src.path.clone(), path);
        }
    }
    let work = work.to_owned();
    tokio::task::spawn_blocking(move || write_pptx(&mapped, &work, &rasters, &urls))
        .await
        .map_err(|e| ExportError::Render(format!("PPTX writer stopped: {e}")))?
}

fn write_pptx(mapped: &Mapped, work: &Path, rasters: &HashMap<String, PathBuf>, urls: &HashMap<String, PathBuf>) -> Result<Vec<u8>, ExportError> {
    let raster = |r: &RasterRequest| rasters.get(&r.key).cloned();
    let url = |u: &str| urls.get(u).cloned();
    mapped
        .write(std::io::Cursor::new(Vec::new()), work, &raster, &url)
        .map(std::io::Cursor::into_inner)
        .map_err(|e| ExportError::Render(format!("Failed to write the PPTX: {e}")))
}
