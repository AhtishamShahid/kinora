//! Native layout of export deck documents (docs/export-design.md §3 E2/E3, §5.1, stream S4).
//!
//! Input is the page [`crate::html::deck_document`] builds (the same document the browser
//! path loads), output is the [`presenton_export::snapshot::DeckSnapshot`] that
//! `snapshot.js` would read from Chromium for it, plus per-slide coverage: the features a
//! slide uses that native layout does not reproduce, so the exporter can send that slide to
//! the browser.
//!
//! The renderer's output is mostly absolutely positioned boxes with sizes the renderer already
//! computed (`flowLayout.ts` arithmetic, inline in the markup), so the engine is small: a CSS
//! subset (cascade over the host CSS for the wrapper elements, inline styles), block flow,
//! absolute positioning, the flex/grid subset the 383 layouts use, and text layout with
//! parley under Chromium's line-box rules, in `LayoutUnit` (1/64 px) arithmetic.
//!
//! Pure library: resources (fonts, images) come through [`Resources`].

mod autofit;
mod chart;
mod css;
mod dom;
mod engine;
mod font;
mod grid;
mod image;
mod shorthand;
mod snapshot;
mod style;
mod svg;
mod text;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use presenton_export::snapshot::{DeckSnapshot, SCHEMA_VERSION};
use serde_json::Value;

pub use engine::Gap;
pub use font::{Resources, system_family};

use css::{Stylesheet, Viewport};
use engine::{Avail, Engine};

/// Layout options.
#[derive(Debug, Clone)]
pub struct LayoutOptions {
    /// The layout viewport in CSS px. The PPTX exporter loads the page in a 3000 px wide
    /// viewport (export-core's measuring width); PDF printing uses 1280.
    pub viewport: (f32, f32),
    /// The document URL (relative resource URLs resolve against it; the snapshot reports
    /// absolute URLs, as the browser does).
    pub base_url: String,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        Self { viewport: (3000.0, 720.0), base_url: "http://presenton.export/__deck".to_owned() }
    }
}

/// Coverage of one slide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlideCoverage {
    /// Slide position in the deck.
    pub position: usize,
    /// Features used by the slide that native layout does not reproduce exactly.
    pub gaps: Vec<Gap>,
}

impl SlideCoverage {
    /// Whether the slide can be exported from the native snapshot. Charts are covered for
    /// layout (the canvas box); their Chart.js-resolved details are approximated.
    #[must_use]
    pub fn native(&self) -> bool {
        !self.gaps.iter().any(|g| matches!(g, Gap::Math | Gap::Smart | Gap::WritingMode | Gap::Float | Gap::AtomicInline))
    }
}

/// Native layout result.
#[derive(Debug, Clone)]
pub struct LayoutResult {
    pub snapshot: DeckSnapshot,
    pub coverage: Vec<SlideCoverage>,
}

static HOST_SHEETS: LazyLock<Mutex<HashMap<(u32, u32), &'static Stylesheet>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The parsed host CSS for a viewport (parsed once per viewport and kept).
fn host_sheet(vp: Viewport) -> &'static Stylesheet {
    let key = (vp.width.to_bits(), vp.height.to_bits());
    let mut map = HOST_SHEETS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    map.entry(key).or_insert_with(|| Box::leak(Box::new(Stylesheet::parse(crate::html::host_css(), vp))))
}

/// Lay out a presentation's export deck (built with [`crate::html::deck_document`]).
#[must_use]
pub fn layout_presentation(presentation: &Value, deck: &crate::html::DeckOptions, res: &dyn Resources, opts: &LayoutOptions) -> LayoutResult {
    let doc = crate::html::deck_document(presentation, deck);
    let mut result = layout_deck_document(&doc.html, res, opts);
    for (k, slide) in doc.slides.iter().enumerate() {
        if slide.kind == crate::html::DeckSlideKind::Smart
            && let Some(c) = result.coverage.get_mut(k)
            && !c.gaps.contains(&Gap::Smart)
        {
            c.gaps.push(Gap::Smart);
        }
    }
    result
}

/// Lay out a deck document (the `/pdf-maker`-equivalent page) and snapshot its slides.
#[must_use]
pub fn layout_deck_document(html: &str, res: &dyn Resources, opts: &LayoutOptions) -> LayoutResult {
    let vp = Viewport { width: opts.viewport.0, height: opts.viewport.1 };
    let host = (html.contains("data-presenton-host-css")).then(|| host_sheet(vp));
    let dom = dom::parse(html);
    let mut e = Engine::new(dom, res, vp, host, &opts.base_url);
    // `useFontLoader`'s explicit loads (400 and 700 of every presentation font).
    for family in deck_font_families(&e) {
        e.fonts.load(&family, 400.0, false);
        e.fonts.load(&family, 700.0, false);
    }
    let root = e.dom.find(|el| el.tag == "html").unwrap_or(0);
    let lay = |e: &mut Engine<'_>| {
        e.layout(root, Avail { cb_w: engine::lu(vp.width), cb_h: Some(engine::lu(vp.height)), w: Some(engine::lu(vp.width)), h: None, shrink: false });
    };
    lay(&mut e);
    // Runtime effects of the deck page: chart state attributes, then text autofit.
    let previews: Vec<usize> = e
        .dom
        .descendants(0)
        .into_iter()
        .filter(|&i| e.dom.element(i).is_some_and(|el| el.attr("aria-label") == Some("Template v2 slide preview")))
        .collect();
    for &p in &previews {
        let canvases: Vec<usize> = e
            .dom
            .descendants(p)
            .into_iter()
            .filter(|&c| e.dom.element(c).is_some_and(|el| el.tag == "canvas" && el.attr("data-presenton-chart").is_some() && el.attr("data-chart-config").is_some_and(|v| !v.is_empty())))
            .collect();
        for c in &canvases {
            if let Some(el) = e.dom.element_mut(*c) {
                el.set_attr("data-presenton-chart-rendered", "true".into());
            }
        }
        if let Some(el) = e.dom.element_mut(p) {
            el.set_attr("data-presenton-charts", "ready".into());
        }
        if e.dom.descendants(p).iter().any(|&d| e.dom.element(d).is_some_and(|el| el.attr("data-presenton-math").is_some())) {
            e.note_gap(p, Gap::Math);
        }
    }
    mark_used_fonts(&mut e);
    for &p in &previews {
        autofit::fit(&mut e, p);
    }
    lay(&mut e);
    let mut em = snapshot::Emitter::new(&mut e);
    let slides = em.slides();
    drop(em);
    let mut coverage = Vec::new();
    for (k, (root, _)) in slides.iter().enumerate() {
        let mut gaps: Vec<Gap> = Vec::new();
        let mut nodes = vec![*root];
        nodes.extend(e.dom.descendants(*root));
        for n in nodes {
            if let Some(g) = e.gaps.get(&n) {
                gaps.extend(g.iter().copied());
            }
        }
        if e.dom.descendants(*root).iter().any(|&d| e.dom.element(d).is_some_and(|el| el.attr("data-smart-slide-instance").is_some())) {
            gaps.push(Gap::Smart);
        }
        gaps.sort_unstable();
        gaps.dedup();
        coverage.push(SlideCoverage { position: k, gaps });
    }
    LayoutResult {
        snapshot: DeckSnapshot { version: SCHEMA_VERSION, slides: slides.into_iter().map(|(_, s)| s).collect() },
        coverage,
    }
}

/// `window.__PRESENTON_DECK__.fontFamilies` of the deck document.
fn deck_font_families(e: &Engine<'_>) -> Vec<String> {
    for i in e.dom.descendants(0) {
        if e.dom.element(i).is_some_and(|el| el.tag == "script") {
            let t = e.dom.own_text(i);
            if let Some(json) = t.strip_prefix("window.__PRESENTON_DECK__=").and_then(|j| j.strip_suffix(';'))
                && let Ok(v) = serde_json::from_str::<Value>(json)
            {
                return v
                    .get("fontFamilies")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                    .unwrap_or_default();
            }
        }
    }
    Vec::new()
}

/// Web fonts Chromium loads because rendered text uses them.
fn mark_used_fonts(e: &mut Engine<'_>) {
    let texts: Vec<(usize, String)> = e
        .frags
        .iter()
        .filter(|(_, f)| !f.is_empty())
        .filter_map(|(&n, _)| match &e.dom.nodes[n].data {
            dom::NodeData::Text(t) => Some((n, t.clone())),
            _ => None,
        })
        .collect();
    for (n, text) in texts {
        let Some(parent) = e.dom.nodes[n].parent else { continue };
        let Some(s) = e.style(parent).cloned() else { continue };
        let mut missing: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
        for fam in s.families() {
            if font::is_generic(&fam) {
                break;
            }
            let Some(face) = e.fonts.match_family(&fam, s.font_weight(), s.italic()) else { continue };
            if e.fonts.faces[face].web {
                e.fonts.loaded.insert(face);
            }
            let f = &mut e.fonts.faces[face];
            missing.retain(|&c| !f.covers(c));
            if missing.is_empty() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod debug_tests {
    use super::*;
    struct NoRes;
    impl Resources for NoRes {
        fn fetch(&self, _: &str) -> Option<std::sync::Arc<Vec<u8>>> { None }
        fn system_font(&self, _: &str) -> Option<std::sync::Arc<Vec<u8>>> { None }
    }
    #[test]
    fn dbg_kern() {
        let data = std::fs::read(std::env::var("KFONT").unwrap()).unwrap();
        let mut fcx = parley::FontContext::new();
        let ov = parley::fontique::FontInfoOverride { family_name: Some("P"), ..Default::default() };
        fcx.collection.register_fonts(parley::fontique::Blob::new(std::sync::Arc::new(data) as std::sync::Arc<dyn AsRef<[u8]> + Send + Sync>), Some(ov));
        let mut lcx: parley::LayoutContext<u32> = parley::LayoutContext::new();
        for t in ["Elevated outdoor space offering", "AVATAR To", "Kathmandu location."] {
            let mut b = lcx.ranged_builder(&mut fcx, t, 1.0, false);
            b.push_default(parley::StyleProperty::FontFamily(parley::FontFamily::List(std::borrow::Cow::Owned(vec![parley::FontFamilyName::Named("P".into())]))));
            b.push_default(parley::StyleProperty::FontSize(12.44));
            let mut l = b.build(t);
            l.break_all_lines(None);
            let line = l.lines().next().unwrap();
            eprintln!("{t}: {}", line.metrics().advance);
        }
    }
    #[test]
    fn dbg_deck() {
        let html = std::fs::read_to_string("/tmp/claude-0/s/791557286697/scratchpad/s4/decks/tpl-general.html").unwrap();
        let vp = Viewport { width: 3000.0, height: 720.0 };
        let dom = dom::parse(&html);
        let e = Engine::new(dom, &NoRes, vp, Some(host_sheet(vp)), "http://x/");
        let a = e.dom.find(|el| el.attr("id") == Some("slide-0")).unwrap();
        let s = e.style(a).unwrap();
        eprintln!("S2 {:?}", e.sheets_debug()[2].rules[3].selectors);
        eprintln!("ox={} w={} flex-basis={} disp={}", s.get("overflow-x"), s.get("width"), s.get("flex-basis"), s.get("display"));
    }
    #[test]
    fn dbg_var() {
        let html = format!("<html><head><style data-presenton-host-css>{}</style></head><body><div id=a class=\"slide-export-inner group font-syne\">x</div></body></html>", crate::html::host_css());
        let vp = Viewport { width: 3000.0, height: 720.0 };
        let dom = dom::parse(&html);
        let e = Engine::new(dom, &NoRes, vp, Some(host_sheet(vp)), "http://x/");
        let a = e.dom.find(|el| el.attr("id") == Some("a")).unwrap();
        let s = e.style(a).unwrap();
        let root = e.dom.find(|el| el.tag == "html").unwrap();
        let st = Stylesheet::parse("#w .m {\n    width: 1280px !important;\n    flex: 0 0 720px !important;\n    overflow: hidden !important;\n  }", vp);
        eprintln!("rules={:?}", st.rules.iter().map(|r| r.decls.iter().map(|d| format!("{}={}/{}", d.name, d.value, d.important)).collect::<Vec<_>>()).collect::<Vec<_>>());
        eprintln!("ff={} vars={:?}", s.get("font-family"), e.style(root).unwrap().vars.get("--font-syne"));
    }
}
