//! The browser-free export path (docs/export-design.md §5): native layout
//! (`presenton_scene::layout`) into the `BoxSnapshot`, native rendering
//! (`presenton_render`) of PDF pages, PNG pictures and template previews.
//!
//! [`NativeResources`] serves the bytes a deck references to both crates,
//! from the same places the browser path's [`Assets`] loader serves them:
//! `/app_data` (with the owner checks), `/static`, the Next.js `public/`
//! directory, `data:` URLs, and remote URLs through `outbound::url`.
//!
//! `PRESENTON_EXPORT_BACKEND` picks the path (debugging aid):
//! * `auto` (default): slides the native layout covers go native, Smart slides
//!   too, once `presenton-smart` has resolved their Tailwind classes and chart
//!   scripts ([`super::smart`]). The others go through the on-demand browser if
//!   one is installed ([`super::browser::installed`]), and are approximated if not;
//! * `native`: like `auto`, but uncovered features are always approximated; only
//!   Smart slides whose scripts need a browser go there;
//! * `browser`: every slide through the browser.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use presenton_browser::Intercept;
use presenton_export::snapshot::DeckSnapshot;
use presenton_render::fonts::{CHAR_FALLBACK, EMOJI};
use presenton_render::{FontLibrary, Renderer};
use presenton_scene::html::DeckSlideKind;
use presenton_scene::layout::{Gap, LayoutOptions, SlideCoverage, formula_request, layout_deck_document, layout_smart_deck_document};
use presenton_smart::Response;
use std::fmt::Write as _;

use serde_json::{Map, Value, json};

use super::browser::Assets;
use crate::auth::principal::Owner;
use crate::state::AppState;

/// Which path exports take (`PRESENTON_EXPORT_BACKEND`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Auto,
    Native,
    Browser,
}

impl Backend {
    #[must_use]
    pub fn from_env() -> Self {
        Self::parse(&std::env::var("PRESENTON_EXPORT_BACKEND").unwrap_or_default())
    }

    #[must_use]
    pub fn parse(v: &str) -> Self {
        match v.trim().to_ascii_lowercase().as_str() {
            "browser" => Self::Browser,
            "native" => Self::Native,
            _ => Self::Auto,
        }
    }

    /// Whether a slide goes through the browser, if there is one.
    #[must_use]
    pub fn needs_browser(self, kind: DeckSlideKind, coverage: Option<&SlideCoverage>) -> bool {
        match self {
            Self::Browser => true,
            Self::Native => coverage.is_none_or(|c| kind == DeckSlideKind::Smart && c.gaps.iter().any(|g| matches!(g, Gap::SmartScript | Gap::TooLarge))),
            Self::Auto => !coverage.is_some_and(SlideCoverage::native),
        }
    }
}

/// [`Config::font_dirs`](crate::config::Config::font_dirs), set when the server starts.
static FONT_DIRS: OnceLock<Vec<PathBuf>> = OnceLock::new();

/// Search `dirs` for the fallback fonts before the system's directories. Without effect once
/// fonts have been looked up.
pub fn set_font_dirs(dirs: Vec<PathBuf>) {
    let _ = FONT_DIRS.set(dirs);
}

/// Directories searched for the fallback chain and the layout's system families.
fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = FONT_DIRS.get().cloned().unwrap_or_default();
    dirs.extend(["/usr/share/fonts", "/usr/local/share/fonts"].map(PathBuf::from));
    dirs
}

/// File name → path of every font file under [`font_dirs`] (first wins).
static SYSTEM_FONTS: LazyLock<HashMap<String, PathBuf>> = LazyLock::new(|| {
    fn walk(dir: &Path, depth: usize, out: &mut HashMap<String, PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                if depth < 6 {
                    walk(&p, depth + 1, out);
                }
            } else if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
                out.entry(n.to_owned()).or_insert(p.clone());
            }
        }
    }
    let mut out = HashMap::new();
    for d in font_dirs() {
        walk(&d, 0, &mut out);
    }
    out
});

/// The directories holding the default fallback chain's files.
fn chain_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let families = ["LiberationSerif-Regular.ttf", "LiberationSans-Regular.ttf", "LiberationMono-Regular.ttf", "Carlito-Regular.ttf", "Caladea-Regular.ttf", EMOJI];
    for file in families.iter().chain(CHAR_FALLBACK) {
        if let Some(dir) = SYSTEM_FONTS.get(*file).and_then(|p| p.parent())
            && !dirs.iter().any(|d| d == dir)
        {
            dirs.push(dir.to_owned());
        }
    }
    dirs
}

/// A font library with the documented fallback chain and every `@font-face`
/// rule of `css` (the deck document: presentation and template fonts).
#[must_use]
pub fn font_library(css: &str) -> FontLibrary {
    let dirs = chain_dirs();
    let mut fonts = if dirs.is_empty() { FontLibrary::with_default_chain(&[]) } else { FontLibrary::with_default_chain(&dirs) };
    fonts.add_css(css);
    fonts
}

/// Widths of canvas texts in the fonts of the deck document `html`, which are read when the
/// first is asked for.
pub fn text_widths(html: &str, res: &Arc<NativeResources>) -> super::smart::Measure {
    let mut source = Some((html.to_owned(), Arc::clone(res)));
    let mut ready: Option<(FontLibrary, Arc<NativeResources>)> = None;
    Box::new(move |q| {
        if let Some((html, res)) = source.take() {
            ready = Some((font_library(&html), res));
        }
        let (fonts, res) = ready.take()?;
        let mut renderer = Renderer::new(fonts, res.as_ref());
        #[allow(clippy::cast_possible_truncation)]
        let width = renderer.text_width(&q.text, &q.family, q.size as f32, q.weight as f32, q.italic);
        ready = Some((renderer.into_fonts(), res));
        Some(f64::from(width))
    })
}

/// Bytes behind the URLs of an export page, for native layout and rendering.
/// Must be used from a blocking thread (remote URLs are fetched with
/// `Handle::block_on`).
pub struct NativeResources {
    assets: Assets,
    handle: tokio::runtime::Handle,
    /// Roots `file://` URLs may point into (template previews reference
    /// uploaded fonts by file URL).
    file_roots: Vec<PathBuf>,
    cache: Mutex<HashMap<String, Option<Arc<Vec<u8>>>>>,
}

impl NativeResources {
    #[must_use]
    pub fn new(state: &AppState, owner: Owner) -> Self {
        let file_roots = [&state.config.app_data_dir, &state.config.temp_dir]
            .into_iter()
            .filter_map(|r| crate::temp_files::canonicalize(crate::temp_files::abspath(r)).ok())
            .collect();
        Self { assets: Assets::new(state, owner), handle: tokio::runtime::Handle::current(), file_roots, cache: Mutex::new(HashMap::new()) }
    }

    fn file_url(&self, url: &str) -> Option<Vec<u8>> {
        let raw = url.strip_prefix("file://")?;
        let path = percent_encoding::percent_decode_str(raw.split(['?', '#']).next().unwrap_or("")).decode_utf8_lossy().into_owned();
        let resolved = crate::temp_files::canonicalize(path).ok()?;
        if !self.file_roots.iter().any(|r| resolved.starts_with(r)) {
            return None;
        }
        std::fs::read(resolved).ok()
    }

    fn load(&self, url: &str) -> Option<Vec<u8>> {
        if url.starts_with("data:") {
            return presenton_render::resources::decode_data_url(url);
        }
        if url.starts_with("file://") {
            return self.file_url(url);
        }
        let absolute = if url.starts_with('/') && !url.starts_with("//") { format!("{}{url}", super::browser::PAGE_ORIGIN) } else { url.to_owned() };
        match self.handle.block_on(presenton_browser::ResourceLoader::load(&self.assets, &absolute, "GET")) {
            Intercept::Fulfill(res) if (200..300).contains(&res.status) => Some(res.body),
            _ => None,
        }
    }

    /// The bytes of `url` (cached per export).
    pub fn get(&self, url: &str) -> Option<Arc<Vec<u8>>> {
        if let Some(v) = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(url) {
            return v.clone();
        }
        let v = self.load(url).map(Arc::new);
        // `data:` URLs are decoded again when needed rather than kept twice.
        if !url.starts_with("data:") {
            self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(url.to_owned(), v.clone());
        }
        v
    }
}

impl presenton_scene::layout::Resources for NativeResources {
    fn fetch(&self, url: &str) -> Option<Arc<Vec<u8>>> {
        self.get(url)
    }

    fn system_font(&self, file: &str) -> Option<Arc<Vec<u8>>> {
        let key = format!("system-font:{file}");
        if let Some(v) = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key) {
            return v.clone();
        }
        let v = SYSTEM_FONTS.get(file).and_then(|p| std::fs::read(p).ok()).map(Arc::new);
        self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, v.clone());
        v
    }
}

impl presenton_render::Resources for NativeResources {
    fn fetch(&self, url: &str) -> Option<Vec<u8>> {
        self.get(url).map(|b| b.as_ref().clone())
    }
}

/// Native layout of a deck document: the snapshot and per-slide coverage
/// (Smart slides marked, as `layout_presentation` does). `resolved` is what the
/// deck's formulas and Smart slides resolved to. Without it formulas are gaps,
/// and Smart slides stay empty and marked [`Gap::SmartScript`].
#[must_use]
pub fn layout(html: &str, kinds: &[DeckSlideKind], resolved: Option<&Response>, res: &NativeResources, viewport: (f32, f32), base_url: &str) -> (DeckSnapshot, Vec<SlideCoverage>) {
    let opts = LayoutOptions { viewport, base_url: base_url.to_owned() };
    let mut result = match resolved {
        Some(resolved) => layout_smart_deck_document(html, resolved, res, &opts),
        None => layout_deck_document(html, res, &opts),
    };
    for (k, kind) in kinds.iter().enumerate() {
        if *kind == DeckSlideKind::Smart
            && let Some(c) = result.coverage.get_mut(k)
        {
            c.gaps.push(Gap::Smart);
            if resolved.is_none_or(|r| r.slides.is_empty()) {
                c.gaps.push(Gap::SmartScript);
            }
            c.gaps.sort_unstable();
            c.gaps.dedup();
        }
    }
    (result.snapshot, result.coverage)
}

/// `json-to-image(s)`: PNG previews of Template V2 slide UIs (the
/// `pptx-to-json` layouts, `{elements: [...]}`), `width`×`height` px each.
/// `fonts` is the runner's font payload: `family → URL` entries plus an
/// optional `css` string of extra `@font-face` rules.
pub fn render_ui_previews(res: &NativeResources, uis: &[Value], width: u32, height: u32, fonts: Option<&Map<String, Value>>) -> Result<Vec<Vec<u8>>, String> {
    // The runner's `fonts`: `@font-face` rules for `family → URL` entries
    // (data URIs, app-data URLs), then the extra `css`.
    let mut css = String::new();
    let mut extra = String::new();
    for (k, v) in fonts.into_iter().flatten() {
        match (k.as_str(), v.as_str()) {
            ("css", Some(c)) => extra.push_str(c),
            (family, Some(url)) if !url.trim().is_empty() && !family.trim().is_empty() => {
                let _ = writeln!(css, "@font-face {{ font-family: \"{}\"; src: url(\"{}\"); font-display: block; }}", css_escape(family.trim()), css_escape(url.trim()));
            }
            _ => {}
        }
    }
    css.push_str(&extra);
    let slides: Vec<Value> = uis.iter().enumerate().map(|(i, ui)| json!({ "index": i, "layout": format!("preview-{}", i + 1), "ui": preview_ui(ui) })).collect();
    let presentation = json!({ "version": "v2-standard", "title": "Preview", "slides": slides });
    let deck = presenton_scene::html::deck_document(&presentation, &super::exporter::deck_options());
    let mut html = deck.html;
    if !css.trim().is_empty() {
        let style = format!("<style data-presenton-preview-fonts=\"true\">{}</style>", css.replace("</", "<\\/"));
        match html.find("</head>") {
            Some(i) => html.insert_str(i, &style),
            None => html.insert_str(0, &style),
        }
    }
    if let Some(dir) = std::env::var_os("PRESENTON_EXPORT_DEBUG_DIR") {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(Path::new(&dir).join("preview.html"), &html);
    }
    let kinds: Vec<DeckSlideKind> = deck.slides.iter().map(|s| s.kind).collect();
    #[allow(clippy::cast_precision_loss)]
    let viewport = (width.max(1) as f32, (height.max(1) as f32).max(720.0));
    // Formulas have no canvas text to measure.
    let resolved = formula_request(&html).and_then(|request| match res.handle.block_on(super::smart::resolve(&request, Box::new(|_| None))) {
        Ok(resolved) => Some(resolved),
        Err(e) => {
            tracing::warn!(error = %e, "preview: formulas are left out");
            None
        }
    });
    let (snapshot, _) = layout(&html, &kinds, resolved.as_ref(), res, viewport, &super::exporter::page_url());
    let mut renderer = Renderer::new(font_library(&html), res);
    let mut out = Vec::with_capacity(uis.len());
    for i in 0..uis.len() {
        // A slide with nothing renderable is a blank (white) page.
        let mut slide = snapshot.slides.get(i).cloned().unwrap_or_default();
        slide.width = f64::from(width);
        slide.height = f64::from(height);
        out.push(renderer.render_png(&slide, 1.0).map_err(|e| format!("Failed to render slide {}: {e}", i + 1))?);
    }
    Ok(out)
}

/// The JSON-to-image renderer draws a `text` element's run only when the
/// run has a font size (its own, else the element's) above 0; other runs
/// are invisible (observed black-box, `docs/html-pptx-map.md`-style probe:
/// runs without a size, and `size: 0`, leave no ink; `text-list` items
/// without a size use a default size). Template V2's HTML renderer gives
/// such runs a default size, so they are dropped here to keep previews the
/// picture the old stack showed the LLM.
fn preview_ui(ui: &Value) -> Value {
    const DROPPED: &str = "\u{0}presenton-preview-dropped";
    fn positive(v: Option<&Value>) -> Option<f64> {
        v.and_then(Value::as_f64).filter(|s| *s > 0.0)
    }
    fn walk(v: &Value) -> Value {
        match v {
            Value::Array(a) => Value::Array(a.iter().map(walk).collect()),
            Value::Object(m) => {
                let mut out: Map<String, Value> = m.iter().map(|(k, x)| (k.clone(), walk(x))).collect();
                if out.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(Value::Array(runs)) = out.get("runs")
                {
                    let element_size = positive(out.get("font").and_then(|f| f.get("size")));
                    let kept: Vec<Value> = runs
                        .iter()
                        .filter(|r| positive(r.get("font").and_then(|f| f.get("size"))).or(element_size).is_some())
                        .cloned()
                        .collect();
                    if kept.is_empty() {
                        return Value::String(DROPPED.to_owned());
                    }
                    out.insert("runs".into(), Value::Array(kept));
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }
    /// Drop the elements that became empty.
    fn prune(v: &mut Value) {
        match v {
            Value::Array(a) => {
                a.retain(|x| x.as_str() != Some(DROPPED));
                a.iter_mut().for_each(prune);
            }
            Value::Object(m) => m.values_mut().for_each(prune),
            _ => {}
        }
    }
    let mut ui = walk(ui);
    prune(&mut ui);
    ui
}

/// A CSS string body (inside double quotes).
fn css_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use presenton_scene::layout::Gap;

    #[test]
    fn backend_choice() {
        assert_eq!(Backend::parse(""), Backend::Auto);
        assert_eq!(Backend::parse(" Browser "), Backend::Browser);
        assert_eq!(Backend::parse("native"), Backend::Native);
        let covered = SlideCoverage { position: 0, gaps: vec![] };
        let math = SlideCoverage { position: 0, gaps: vec![Gap::Math] };
        assert!(!Backend::Auto.needs_browser(DeckSlideKind::TemplateV2, Some(&covered)));
        assert!(Backend::Auto.needs_browser(DeckSlideKind::TemplateV2, Some(&math)));
        assert!(!Backend::Auto.needs_browser(DeckSlideKind::Smart, Some(&covered)));
        assert!(!Backend::Native.needs_browser(DeckSlideKind::TemplateV2, Some(&math)));
        let smart = SlideCoverage { position: 0, gaps: vec![Gap::Smart] };
        let scripts = SlideCoverage { position: 0, gaps: vec![Gap::Smart, Gap::SmartScript] };
        assert!(!Backend::Auto.needs_browser(DeckSlideKind::Smart, Some(&smart)));
        assert!(Backend::Auto.needs_browser(DeckSlideKind::Smart, Some(&scripts)));
        assert!(!Backend::Native.needs_browser(DeckSlideKind::Smart, Some(&smart)));
        assert!(Backend::Native.needs_browser(DeckSlideKind::Smart, Some(&scripts)));
        assert!(Backend::Native.needs_browser(DeckSlideKind::Smart, None));
        assert!(Backend::Browser.needs_browser(DeckSlideKind::TemplateV2, Some(&covered)));
    }

    #[test]
    fn preview_drops_unsized_text_runs_only() {
        let ui = json!({"elements": [
            {"type": "text", "font": {"bold": false}, "runs": [{"text": "title"}]},
            {"type": "text", "font": {"size": 0}, "runs": [{"text": "zero"}]},
            {"type": "text", "runs": [{"text": "a"}, {"text": "b", "font": {"size": 32}}]},
            {"type": "text", "font": {"size": 20}, "runs": [{"text": "c"}]},
            {"type": "text-list", "items": [[{"text": "item"}]]},
            {"type": "chart", "series": [{"values": [1, null, 3]}]},
        ]});
        let out = preview_ui(&ui);
        let els = out["elements"].as_array().expect("elements");
        assert_eq!(els.len(), 4);
        assert_eq!(els[0]["runs"], json!([{"text": "b", "font": {"size": 32}}]));
        assert_eq!(els[1]["runs"], json!([{"text": "c"}]));
        assert_eq!(els[2]["type"], "text-list");
        assert_eq!(els[3]["series"][0]["values"], json!([1, null, 3]));
    }
}
