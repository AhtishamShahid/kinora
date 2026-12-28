//! Rendering a presentation to PDF or PPTX bytes.
//!
//! `PRESENTON_EXPORT_DEBUG_DIR` (diagnostics): the last export page and
//! snapshot are written there as `page.html` / `snapshot.json`.
//!
//! The deck document of `presenton_scene::html::deck_document` (upstream's
//! `/pdf-maker` page) is laid out natively first (`presenton_scene::layout`,
//! [`native`]). Per slide, the [`Exporter`] then picks a path
//! ([`native::Backend`], `PRESENTON_EXPORT_BACKEND`):
//!
//! 1. **native** (no browser) for every slide the native layout covers:
//!    PPTX through the snapshot mapper, with pictures rendered by
//!    `presenton-render`; PDF pages drawn by `presenton-render`.
//!    [`smart`] first turns LaTeX into MathML and resolves the classes and
//!    chart scripts of Smart slides;
//! 2. **browser**, if one is installed, for the others (features the native
//!    layout does not have, scripts that need a page; without a browser they
//!    are approximated): the same document is
//!    loaded into the shared headless Chromium (started only then), then
//!    printed (`printToPDF`, its pages merged with the native ones) or
//!    snapshotted (`presenton_export::snapshot::SNAPSHOT_JS`); its slides
//!    replace the native ones in the snapshot that is mapped to the PPTX.

use std::sync::Arc;
use std::time::Duration;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use presenton_browser::{Clip, Intercept, Page, ResourceLoader, SettleOptions};
use presenton_export::snapshot::{DeckSnapshot, SNAPSHOT_JS};
use presenton_export::{MapOptions, Mapped, RasterMode, RasterRequest, map_deck};
use presenton_render::{PdfPage, Renderer};
use presenton_scene::html::{DeckDocument, DeckSlideKind};
use presenton_scene::layout::{Gap, formula_request, smart_request};
use serde_json::Value;

use super::browser::{self, Assets, PAGE_ORIGIN};
use super::{native, smart};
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
    /// A page that asks for more than its share of work.
    #[error("Failed to render the presentation: {0}")]
    TooMuchWork(presenton_render::Error),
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
pub(super) fn page_url() -> String {
    format!("{PAGE_ORIGIN}/pdf-maker")
}

/// export-core measured PPTX geometry in a 3000 px wide viewport (see
/// `PDF_PRINT_STYLE`); printing lays out on the @page box instead.
fn viewport(format: Format) -> (u32, u32) {
    match format {
        Format::Pptx => (3000, 720),
        Format::Pdf => (1280, 720),
    }
}

/// Device pixels per CSS px of rasterised pictures (browser and native).
const RASTER_SCALE: f64 = 2.0;

pub struct Exporter<'a> {
    state: &'a AppState,
    owner: Owner,
}

/// The deck's formulas and, if `smart_slides`, its Smart slides without a browser
/// ([`smart`]); `None` when it has none.
async fn resolve_scripts(html: &str, smart_slides: bool, res: &Arc<native::NativeResources>) -> Result<Option<presenton_smart::Response>, smart::Error> {
    let Some(request) = (if smart_slides { smart_request(html) } else { formula_request(html) }) else {
        return Ok(None);
    };
    match smart::resolve(&request, native::text_widths(html, res)).await {
        Ok(response) => {
            for (i, slide) in response.slides.iter().enumerate().filter(|(_, s)| !s.gaps.is_empty()) {
                tracing::info!(smart_slide = i, gaps = ?slide.gaps, "export: the slide's scripts need the browser");
            }
            Ok(Some(response))
        }
        Err(e) => {
            tracing::warn!(error = %e, "Smart slides and formulas could not be resolved natively");
            Err(e)
        }
    }
}

/// The deck after native layout, with the slides that need the browser.
struct Planned {
    snapshot: DeckSnapshot,
    browser: Vec<bool>,
}

impl<'a> Exporter<'a> {
    #[must_use]
    pub fn new(state: &'a AppState, owner: Owner) -> Self {
        Self { state, owner }
    }

    /// Render `presentation` (`PresentationWithSlides` JSON, as
    /// `/api/export-presentation-data/{id}` returns it).
    ///
    /// Slides the native layout covers are laid out and rendered in
    /// process; the others go through the shared headless Chromium, if it is
    /// installed, which is only started when at least one slide needs it
    /// ([`native::Backend`]).
    pub async fn render(&self, presentation: &Value, format: Format) -> Result<Vec<u8>, ExportError> {
        let deck = deck_document(presentation)?;
        let debug_dir = std::env::var_os("PRESENTON_EXPORT_DEBUG_DIR").map(PathBuf::from);
        if let Some(dir) = &debug_dir {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(dir.join("page.html"), &deck.html);
        }
        let backend = native::Backend::from_env();
        let res = Arc::new(native::NativeResources::new(self.state, self.owner));
        let plan = if backend == native::Backend::Browser { None } else { self.plan(&deck, &res, format, backend).await? };
        let Some(plan) = plan else {
            return self.render_browser(&deck.html, format, debug_dir.as_deref()).await;
        };
        let page = if plan.browser.iter().any(|b| *b) { Some(self.open_page(&deck.html, format).await?) } else { None };
        let out = match format {
            Format::Pdf => self.pdf_mixed(&deck.html, plan, page.as_ref(), &res).await,
            Format::Pptx => {
                let work = self.work_dir();
                let out = self.pptx_mixed(&deck.html, plan, page.as_ref(), &res, &work, debug_dir.as_deref()).await;
                let _ = tokio::fs::remove_dir_all(&work).await;
                out
            }
        };
        if let Some(page) = page {
            page.0.close().await;
        }
        match out {
            Err(ExportError::TooMuchWork(e)) if backend == native::Backend::Auto && browser::installed(self.state) => {
                tracing::warn!(error = %e, "native export stopped; exporting through the browser");
                self.render_browser(&deck.html, format, debug_dir.as_deref()).await
            }
            out => out,
        }
    }

    fn work_dir(&self) -> PathBuf {
        crate::temp_files::abspath(&self.state.config.temp_dir).join(format!("export-{}", uuid::Uuid::new_v4().simple()))
    }

    /// Lay the deck out natively and decide, per slide, native or browser.
    /// `None`: every slide needs the browser.
    async fn plan(&self, deck: &DeckDocument, res: &Arc<native::NativeResources>, format: Format, backend: native::Backend) -> Result<Option<Planned>, ExportError> {
        let kinds: Vec<DeckSlideKind> = deck.slides.iter().map(|s| s.kind).collect();
        let has_browser = browser::installed(self.state);
        let (html, res2) = (deck.html.clone(), Arc::clone(res));
        let (w, h) = viewport(format);
        #[allow(clippy::cast_precision_loss)]
        let vp = (w as f32, h as f32);
        let k2 = kinds.clone();
        let resolved = match resolve_scripts(&deck.html, kinds.contains(&DeckSlideKind::Smart), res).await {
            Ok(resolved) => resolved,
            Err(_) if has_browser => None,
            // The slides would be empty.
            Err(e) => return Err(ExportError::Render(format!("Failed to render the presentation: {e}"))),
        };
        let started = std::time::Instant::now();
        let (snapshot, coverage) = tokio::task::spawn_blocking(move || native::layout(&html, &k2, resolved.as_ref(), &res2, vp, &page_url()))
            .await
            .map_err(|e| ExportError::Render(format!("native layout stopped: {e}")))?;
        if snapshot.slides.len() != kinds.len() {
            tracing::warn!(native = snapshot.slides.len(), deck = kinds.len(), "native layout slide count differs; exporting through the browser");
            return Ok(None);
        }
        if !has_browser && let Some(i) = coverage.iter().position(|c| c.gaps.contains(&Gap::TooLarge)) {
            return Err(ExportError::Render(format!("Failed to render the presentation: slide {} is too complex", i + 1)));
        }
        let browser: Vec<bool> = kinds.iter().enumerate().map(|(i, k)| has_browser && backend.needs_browser(*k, coverage.get(i))).collect();
        for (i, c) in coverage.iter().enumerate() {
            if browser.get(i).copied().unwrap_or(true) {
                tracing::info!(slide = i, gaps = ?c.gaps, kind = ?kinds.get(i), "export: slide goes through the browser");
            } else if !c.native() {
                tracing::warn!(slide = i, gaps = ?c.gaps, "export: slide exported natively with approximated features");
            }
        }
        tracing::info!(slides = kinds.len(), browser = browser.iter().filter(|b| **b).count(), layout_ms = started.elapsed().as_millis(), ?backend, "export plan");
        if browser.iter().all(|b| *b) {
            return Ok(None);
        }
        Ok(Some(Planned { snapshot, browser }))
    }

    /// Load the deck document into the shared browser and wait until it is ready.
    async fn open_page(&self, html: &str, format: Format) -> Result<(Page, Arc<dyn ResourceLoader>), ExportError> {
        let assets = Assets::new(self.state, self.owner);
        let browser = browser::shared(self.state);
        let loader = browser::loader(assets);
        let mut page = browser.new_page(Arc::clone(&loader), viewport(format)).await?;
        page.set_content(&page_url(), html.to_owned()).await?;
        let waited = page
            .settle(&SettleOptions { quiet: Duration::from_millis(300), max: Duration::from_secs(30), ready_when: Some(DECK_READY.to_owned()) })
            .await?;
        tracing::debug!(waited_ms = waited, "export page settled");
        Ok((page, loader))
    }

    /// Every slide through the browser (the S5 path).
    async fn render_browser(&self, html: &str, format: Format, debug_dir: Option<&Path>) -> Result<Vec<u8>, ExportError> {
        let (page, loader) = self.open_page(html, format).await?;
        let out = match format {
            Format::Pdf => page.print_pdf().await.map_err(ExportError::from),
            Format::Pptx => {
                let work = self.work_dir();
                let out = async {
                    let snapshot = browser_snapshot(&page, debug_dir).await?;
                    let mapped = map_deck(&snapshot, &MapOptions::default());
                    let rasters = capture_rasters(&page, &mapped, &work, |_| true).await?;
                    finish_pptx(mapped, loader.as_ref(), &work, rasters).await
                }
                .await;
                let _ = tokio::fs::remove_dir_all(&work).await;
                out
            }
        };
        page.close().await;
        out
    }

    /// PDF: native pages drawn by `presenton-render`, browser-printed pages copied in.
    async fn pdf_mixed(&self, html: &str, plan: Planned, page: Option<&(Page, Arc<dyn ResourceLoader>)>, res: &Arc<native::NativeResources>) -> Result<Vec<u8>, ExportError> {
        let printed = match page {
            Some((p, _)) => Some(Arc::new(p.print_pdf().await?)),
            None => None,
        };
        let (html, res) = (html.to_owned(), Arc::clone(res));
        let fallback = printed.clone();
        let started = std::time::Instant::now();
        let out = tokio::task::spawn_blocking(move || {
            let mut renderer = Renderer::new(native::font_library(&html), res.as_ref());
            let pages: Vec<PdfPage<'_>> = plan
                .snapshot
                .slides
                .iter()
                .enumerate()
                .map(|(i, slide)| match (&printed, plan.browser[i]) {
                    (Some(bytes), true) => PdfPage::Pdf { bytes: Arc::clone(bytes), page: i },
                    _ => PdfPage::Slide(slide),
                })
                .collect();
            renderer.render_pdf(&pages)
        })
        .await
        .map_err(|e| ExportError::Render(format!("PDF renderer stopped: {e}")))?;
        tracing::debug!(ms = started.elapsed().as_millis(), "native PDF rendered");
        match (out, fallback) {
            (Ok(bytes), _) => Ok(bytes),
            // The browser's print did not paginate one slide per page: keep it whole.
            (Err(e), Some(printed)) => {
                tracing::warn!(error = %e, "mixed PDF failed; using the browser's PDF");
                Ok(printed.as_ref().clone())
            }
            (Err(e @ presenton_render::Error::TooMuchWork), None) => Err(ExportError::TooMuchWork(e)),
            (Err(e), None) => Err(ExportError::Render(format!("Failed to render the PDF: {e}"))),
        }
    }

    /// PPTX: the combined snapshot (native slides, browser slides) mapped once;
    /// pictures rendered natively or captured in the browser, per slide.
    async fn pptx_mixed(&self, html: &str, plan: Planned, page: Option<&(Page, Arc<dyn ResourceLoader>)>, res: &Arc<native::NativeResources>, work: &Path, debug_dir: Option<&Path>) -> Result<Vec<u8>, ExportError> {
        let Planned { mut snapshot, browser } = plan;
        if let Some((p, _)) = page {
            let from_browser = browser_snapshot(p, None).await?;
            if from_browser.slides.len() != snapshot.slides.len() {
                return Err(ExportError::Render(format!("browser snapshot has {} slides, the deck {}", from_browser.slides.len(), snapshot.slides.len())));
            }
            for (i, slide) in from_browser.slides.into_iter().enumerate() {
                if browser[i] {
                    snapshot.slides[i] = slide;
                }
            }
        }
        if let Some(dir) = debug_dir {
            let _ = std::fs::write(dir.join("snapshot.json"), serde_json::to_vec(&snapshot).unwrap_or_default());
        }
        tokio::fs::create_dir_all(work).await.map_err(|e| ExportError::Render(format!("cannot create {}: {e}", work.display())))?;
        let mapped = map_deck(&snapshot, &MapOptions::default());
        // Native pictures.
        let (res2, work2, html2) = (Arc::clone(res), work.to_owned(), html.to_owned());
        let requests: Vec<RasterRequest> = mapped.rasters.iter().filter(|r| !browser.get(r.slide).copied().unwrap_or(false)).cloned().collect();
        let mut rasters = tokio::task::spawn_blocking(move || -> Result<HashMap<String, PathBuf>, ExportError> {
            let mut out = HashMap::new();
            if requests.is_empty() {
                return Ok(out);
            }
            let mut renderer = Renderer::new(native::font_library(&html2), res2.as_ref());
            for (i, r) in requests.iter().enumerate() {
                let Some(slide) = snapshot.slides.get(r.slide) else { continue };
                if r.clip.w <= 0.0 || r.clip.h <= 0.0 {
                    continue;
                }
                #[allow(clippy::cast_possible_truncation)]
                match renderer.render_request(slide, r, RASTER_SCALE as f32) {
                    Ok(png) => {
                        let path = work2.join(format!("native-raster-{i}.png"));
                        std::fs::write(&path, png).map_err(|e| ExportError::Render(e.to_string()))?;
                        out.insert(r.key.clone(), path);
                    }
                    Err(e @ presenton_render::Error::TooMuchWork) => return Err(ExportError::TooMuchWork(e)),
                    Err(e) => tracing::warn!(error = %e, key = %r.key, "native raster failed"),
                }
            }
            Ok(out)
        })
        .await
        .map_err(|e| ExportError::Render(format!("raster renderer stopped: {e}")))??;
        let loader: Arc<dyn ResourceLoader> = match page {
            Some((p, loader)) => {
                rasters.extend(capture_rasters(p, &mapped, work, |r| browser.get(r.slide).copied().unwrap_or(false)).await?);
                Arc::clone(loader)
            }
            None => browser::loader(Assets::new(self.state, self.owner)),
        };
        finish_pptx(mapped, loader.as_ref(), work, rasters).await
    }
}

/// The `/pdf-maker` deck document options (S2).
pub(super) fn deck_options() -> presenton_scene::html::DeckOptions {
    let fastapi = std::env::var("NEXT_PUBLIC_FAST_API").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    presenton_scene::html::DeckOptions {
        assets: presenton_scene::html::AssetEnv::Browser { page_origin: PAGE_ORIGIN.to_owned(), configured_fastapi_url: fastapi },
        chart_script_url: CHART_BROWSER_SCRIPT_URL.to_owned(),
        chart_datalabels_script_url: CHART_DATALABELS_SCRIPT_URL.to_owned(),
        tailwind_script_url: TAILWIND_BROWSER_SCRIPT_URL.to_owned(),
    }
}

/// The `/pdf-maker` deck document (S2).
fn deck_document(presentation: &Value) -> Result<DeckDocument, ExportError> {
    let deck = presenton_scene::html::deck_document(presentation, &deck_options());
    if deck.html.is_empty() {
        return Err(ExportError::Unavailable("The export page could not be built".into()));
    }
    Ok(deck)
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

/// `snapshot.js` over the loaded deck.
async fn browser_snapshot(page: &Page, debug_dir: Option<&Path>) -> Result<DeckSnapshot, ExportError> {
    let snapshot: DeckSnapshot = page.evaluate_as(&format!("({SNAPSHOT_JS})({{}})")).await?;
    if let Some(dir) = debug_dir {
        let _ = std::fs::write(dir.join("snapshot.json"), serde_json::to_vec(&snapshot).unwrap_or_default());
    }
    Ok(snapshot)
}

/// Screenshot the mapper's picture requests `wanted` selects, into `work`.
async fn capture_rasters(page: &Page, mapped: &Mapped, work: &Path, wanted: impl Fn(&RasterRequest) -> bool) -> Result<HashMap<String, PathBuf>, ExportError> {
    let mut rasters = HashMap::new();
    let requests: Vec<(usize, &RasterRequest)> = mapped.rasters.iter().enumerate().filter(|(_, r)| wanted(r)).collect();
    if requests.is_empty() {
        return Ok(rasters);
    }
    tokio::fs::create_dir_all(work).await.map_err(|e| ExportError::Render(format!("cannot create {}: {e}", work.display())))?;
    page.set_transparent_background(true).await?;
    for (i, r) in requests {
        if let Some(png) = capture_raster(page, r).await? {
            let path = work.join(format!("raster-{i}.png"));
            tokio::fs::write(&path, png).await.map_err(|e| ExportError::Render(e.to_string()))?;
            rasters.insert(r.key.clone(), path);
        }
    }
    page.set_transparent_background(false).await?;
    Ok(rasters)
}

/// Fetch the network pictures of the mapped deck into `work` and write the PPTX.
async fn finish_pptx(mapped: Mapped, loader: &dyn ResourceLoader, work: &Path, rasters: HashMap<String, PathBuf>) -> Result<Vec<u8>, ExportError> {
    tokio::fs::create_dir_all(work).await.map_err(|e| ExportError::Render(format!("cannot create {}: {e}", work.display())))?;
    let io = |e: std::io::Error| ExportError::Render(e.to_string());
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
    drop(deck);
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
