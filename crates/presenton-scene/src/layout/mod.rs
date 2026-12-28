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

// Layout arithmetic moves between CSS px (f32/f64), LayoutUnits (i32, 1/64 px) and DOM
// counts. Values are bounded by the slide viewport, and the truncating conversions are the
// ones Blink makes; geometry code names boxes x/y/w/h as CSS does.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    clippy::similar_names,
    // Layout procedures follow Blink's (long) algorithms step by step; keyword tables list
    // CSS values one per arm; per-line helper structs sit next to their use.
    clippy::too_many_lines,
    clippy::match_same_arms,
    clippy::items_after_statements,
    clippy::type_complexity,
    clippy::struct_excessive_bools
)]

mod abs;
mod autofit;
mod block;
mod boxes;
mod boxstyle;
mod chart;
mod clamp;
mod columns;
mod css;
mod dom;
mod effects;
mod engine;
mod flex;
mod font;
mod formulas;
mod grid;
mod hints;
mod hyphen;
mod image;
mod math;
mod para;
mod shorthand;
mod sizing;
mod smart;
mod snapshot;
mod style;
mod svg;
mod table;
mod text;
mod vertical;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use presenton_export::snapshot::{ChartSnapshot, DeckSnapshot, SCHEMA_VERSION};
use serde_json::Value;

pub use engine::Gap;
pub use font::{Resources, system_family};

use css::{Stylesheet, Viewport};
use engine::Engine;
use sizing::Avail;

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
    /// Whether the slide can be exported from the native snapshot. Charts of template slides are
    /// covered for layout (the canvas box); their Chart.js-resolved details are approximated.
    #[must_use]
    pub fn native(&self) -> bool {
        self.gaps.iter().all(|g| matches!(g, Gap::Chart | Gap::ImageSize | Gap::Smart))
    }
}

/// Native layout result.
#[derive(Debug, Clone, Default)]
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

/// `aria-label` of Template V2 slides.
const PREVIEW: &str = "Template v2 slide preview";

/// What `presenton-smart` has to resolve before [`layout_smart_deck_document`] can lay out the
/// document's Smart slides and formulas; `None` when it has neither.
#[must_use]
pub fn smart_request(html: &str) -> Option<presenton_smart::Request> {
    let smart = smart::SmartDeck::parse(html).map(|deck| deck.request());
    let formulas = formula_request(html).map(|r| r.formulas);
    (smart.is_some() || formulas.is_some())
        .then(|| presenton_smart::Request { formulas: formulas.unwrap_or_default(), ..smart.unwrap_or_default() })
}

/// [`smart_request`] for the formulas alone; `None` when there are none.
#[must_use]
pub fn formula_request(html: &str) -> Option<presenton_smart::Request> {
    if !html.contains("data-presenton-math") {
        return None;
    }
    let formulas: Vec<_> = formulas::find(&dom::parse(html)).into_iter().map(|(_, f)| f).collect();
    (!formulas.is_empty()).then(|| presenton_smart::Request { formulas, ..presenton_smart::Request::default() })
}

/// [`layout_deck_document`] with the document's formulas and Smart slides laid out too, from the
/// answer to its [`smart_request`] or [`formula_request`]. Smart slides keep [`Gap::Smart`];
/// [`Gap::SmartScript`] marks the ones whose scripts were not reproduced, [`Gap::TooLarge`] the
/// ones left empty.
#[must_use]
pub fn layout_smart_deck_document(
    html: &str,
    resolved: &presenton_smart::Response,
    res: &dyn Resources,
    opts: &LayoutOptions,
) -> LayoutResult {
    let without_smart = |formulas: &[Option<String>]| {
        let mut dom = dom::parse(html);
        formulas::fill(&mut dom, formulas);
        layout_dom(dom, HashMap::new(), &[], FORMULA_BUDGET, res, opts)
            .unwrap_or_else(|| layout_deck_document(html, res, opts))
    };
    let Some(deck) = smart::SmartDeck::parse(html).filter(|_| !resolved.slides.is_empty()) else {
        return without_smart(&resolved.formulas);
    };
    let (mut dom, charts, unresolved) = deck.apply(resolved);
    formulas::fill(&mut dom, &resolved.formulas);
    layout_dom(dom, charts, &unresolved, SMART_BUDGET, res, opts).unwrap_or_else(|| {
        // Too much work: the other slides, and the Smart ones empty.
        let mut result = without_smart(&resolved.formulas);
        for c in result.coverage.iter_mut().filter(|c| c.gaps.contains(&Gap::Smart)) {
            c.gaps.push(Gap::TooLarge);
        }
        result
    })
}

/// Box layouts for a deck with Smart slides, whose markup is not under our control. The decks
/// of `parity/smart-corpus` need at most 846
/// (development set).
const SMART_BUDGET: u32 = 100_000;
/// The same for a deck of Template V2 slides with formulas.
const FORMULA_BUDGET: u32 = 1_000_000;

/// Lay out a deck document (the `/pdf-maker`-equivalent page) and snapshot its slides.
#[must_use]
pub fn layout_deck_document(html: &str, res: &dyn Resources, opts: &LayoutOptions) -> LayoutResult {
    layout_dom(dom::parse(html), HashMap::new(), &[], u32::MAX, res, opts).unwrap_or_default()
}

/// `None` when more than `budget` box layouts would be needed.
fn layout_dom(
    dom: dom::Dom,
    charts: HashMap<usize, ChartSnapshot>,
    unresolved: &[(usize, Gap)],
    budget: u32,
    res: &dyn Resources,
    opts: &LayoutOptions,
) -> Option<LayoutResult> {
    let vp = Viewport { width: opts.viewport.0, height: opts.viewport.1 };
    let host = dom.find(|e| e.attr("data-presenton-host-css").is_some()).map(|_| host_sheet(vp));
    let mut e = Engine::new(dom, res, vp, host, &opts.base_url);
    e.charts = charts;
    e.budget = budget;
    for &(mount, gap) in unresolved {
        e.note_gap(mount, gap);
    }
    // `useFontLoader`'s explicit loads (400 and 700 of every presentation font).
    for family in deck_font_families(&e) {
        e.fonts.load(&family, 400.0, false);
        e.fonts.load(&family, 700.0, false);
    }
    let root = e.dom.find(|el| el.tag == "html").unwrap_or(0);
    let lay = |e: &mut Engine<'_>| {
        let (w, h) = (engine::lu(vp.width), engine::lu(vp.height));
        e.layout_tree(root, Avail { cb_w: w, cb_h: Some(h), w: Some(w), ..Avail::default() });
    };
    lay(&mut e);
    // Runtime effects of the deck page: chart state attributes, then text autofit.
    let previews: Vec<usize> = e
        .dom
        .descendants(0)
        .into_iter()
        .filter(|&i| e.dom.element(i).is_some_and(|el| el.attr("aria-label") == Some(PREVIEW)))
        .collect();
    for (span, _) in formulas::find(&e.dom) {
        e.note_gap(span, Gap::Math);
    }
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
    }
    mark_used_fonts(&mut e);
    e.clear_caches();
    e.memoize_matching(true);
    for &p in &previews {
        autofit::fit(&mut e, p);
    }
    e.memoize_matching(false);
    lay(&mut e);
    if e.budget == 0 {
        return None;
    }
    vertical::turn(&mut e, root);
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
        let is_mount = |&d: &usize| e.dom.element(d).is_some_and(|el| el.attr("data-smart-slide-instance").is_some());
        if let Some(mount) = e.dom.descendants(*root).into_iter().find(is_mount) {
            gaps.push(Gap::Smart);
            // Without what its scripts compute the slide has not been filled.
            if e.dom.nodes[mount].children.is_empty() {
                gaps.push(Gap::SmartScript);
            }
        }
        gaps.sort_unstable();
        gaps.dedup();
        coverage.push(SlideCoverage { position: k, gaps });
    }
    Some(LayoutResult {
        snapshot: DeckSnapshot { version: SCHEMA_VERSION, slides: slides.into_iter().map(|(_, s)| s).collect() },
        coverage,
    })
}

/// `window.__PRESENTON_DECK__.fontFamilies` of the deck document.
fn deck_font_families(e: &Engine<'_>) -> Vec<String> {
    smart::deck_json(&e.dom)
        .as_ref()
        .and_then(|v| v.get("fontFamilies")?.as_array())
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default()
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
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Fonts from the system font directories, when present; nothing else.
    struct SysFonts;

    impl Resources for SysFonts {
        fn fetch(&self, _url: &str) -> Option<Arc<Vec<u8>>> {
            None
        }
        fn system_font(&self, file: &str) -> Option<Arc<Vec<u8>>> {
            fn find(dir: &std::path::Path, file: &str) -> Option<std::path::PathBuf> {
                for e in std::fs::read_dir(dir).ok()?.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        if let Some(f) = find(&p, file) {
                            return Some(f);
                        }
                    } else if p.file_name().is_some_and(|n| n == file) {
                        return Some(p);
                    }
                }
                None
            }
            let dirs = std::env::var_os("PRESENTON_FONT_DIRS").unwrap_or_else(|| "/usr/share/fonts".into());
            let p = std::env::split_paths(&dirs).find_map(|dir| find(&dir, file))?;
            std::fs::read(p).ok().map(Arc::new)
        }
    }

    fn doc(slide: &str) -> String {
        format!(
            "<!DOCTYPE html><html><head></head><body style=\"margin:0\"><div id=\"presentation-slides-wrapper\">\
             <div style=\"position:relative;width:1280px;height:720px;overflow:hidden\">{slide}</div></div></body></html>"
        )
    }

    fn run(slide: &str) -> LayoutResult {
        layout_deck_document(&doc(slide), &SysFonts, &LayoutOptions::default())
    }

    fn rect(r: &LayoutResult, id: &str) -> (f64, f64, f64, f64) {
        let n = r.snapshot.slides[0].nodes.iter().find(|n| n.attrs.get("id").map(String::as_str) == Some(id)).expect("node");
        (n.rect.x, n.rect.y, n.rect.w, n.rect.h)
    }

    #[test]
    fn absolute_boxes_use_inline_geometry() {
        let r = run("<div id=\"a\" style=\"position:absolute;left:10.5px;top:20px;width:100px;height:50.25px\"></div>");
        assert_eq!(r.snapshot.slides.len(), 1);
        assert_eq!((r.snapshot.slides[0].width, r.snapshot.slides[0].height), (1280.0, 720.0));
        assert_eq!(rect(&r, "a"), (10.5, 20.0, 100.0, 50.25));
        assert!(r.coverage[0].native());
    }

    #[test]
    fn flex_row_centres_items() {
        let r = run(
            "<div style=\"position:absolute;left:0;top:0;width:400px;height:100px;display:flex;justify-content:center;align-items:center;gap:20px\">\
             <div id=\"a\" style=\"width:100px;height:40px\"></div><div id=\"b\" style=\"width:60px;height:80px\"></div></div>",
        );
        assert_eq!(rect(&r, "a"), (110.0, 30.0, 100.0, 40.0));
        assert_eq!(rect(&r, "b"), (230.0, 10.0, 60.0, 80.0));
    }

    #[test]
    fn grid_fr_tracks() {
        let r = run(
            "<div style=\"position:absolute;left:0;top:0;width:300px;height:100px;display:grid;grid-template-columns:1fr 2fr\">\
             <div id=\"a\"></div><div id=\"b\"></div></div>",
        );
        assert_eq!(rect(&r, "a"), (0.0, 0.0, 100.0, 100.0));
        assert_eq!(rect(&r, "b"), (100.0, 0.0, 200.0, 100.0));
    }

    #[test]
    fn rotation_reports_aabb_and_matrix() {
        let r = run("<div id=\"a\" style=\"position:absolute;left:100px;top:100px;width:100px;height:50px;transform:rotate(90deg)\"></div>");
        assert_eq!(rect(&r, "a"), (125.0, 75.0, 50.0, 100.0));
        let n = r.snapshot.slides[0].nodes.iter().find(|n| n.attrs.get("id").map(String::as_str) == Some("a")).expect("node");
        assert_eq!(n.matrix, Some([0.0, 1.0, -1.0, 0.0]));
        assert_eq!((n.size.w, n.size.h), (100.0, 50.0));
    }

    #[test]
    fn coverage_gaps_route_slides_to_the_browser() {
        for covered in [
            "<div style=\"float:left;width:10px;height:10px\"></div>",
            "<div style=\"display:table\"><div style=\"display:table-cell\">a</div></div>",
            "<div style=\"writing-mode:vertical-rl\">a</div>",
            "<ul><li>a</li></ul>",
        ] {
            assert!(run(covered).coverage[0].native(), "{covered}");
        }
        for (html, gap) in [
            ("<div style=\"writing-mode:vertical-rl\">\u{65e5}\u{672c}</div>", Gap::WritingMode),
            ("<input value=\"a\">", Gap::FormControl),
            ("<ruby>a<rt>b</rt></ruby>", Gap::Display),
            ("<div style=\"zoom:2\">a</div>", Gap::Display),
            ("<div style=\"text-wrap:pretty\">a</div>", Gap::TextFeature),
            ("<div style=\"backdrop-filter:blur(4px)\">a</div>", Gap::Backdrop),
            ("<div style=\"font-variant:petite-caps\">a</div>", Gap::TextFeature),
            ("<div style=\"clip-path:url(#c)\">a</div>", Gap::Effect),
            ("<div style=\"filter:url(#f)\">a</div>", Gap::Effect),
            ("<svg><foreignObject><p>a</p></foreignObject></svg>", Gap::Effect),
            ("<svg><text textLength=\"50\">a</text></svg>", Gap::Effect),
            ("<svg><filter id=\"f\"><feTurbulence/></filter></svg>", Gap::Effect),
            ("<div style=\"border-image:url(a.png) 30 round\">a</div>", Gap::Effect),
            ("<div style=\"mask:linear-gradient(#000 0 0) content-box, linear-gradient(#000 0 0)\">a</div>", Gap::Effect),
        ] {
            let c = &run(html).coverage[0];
            assert_eq!(c.gaps, vec![gap], "{html}");
            assert!(!c.native());
        }
        let r = run("<div data-smart-slide-instance=\"1\"></div>");
        assert_eq!(r.coverage[0].gaps, vec![Gap::Smart, Gap::SmartScript]);
        assert!(!r.coverage[0].native());
    }

    /// The drawing's markup carries what style sheets say about its elements.
    #[test]
    fn style_sheets_reach_drawings() {
        let r = run(
            "<style>:root{--c:rgb(1, 2, 3)}.a{fill:var(--c);transform:translate(5px,calc(2px))}.t{font-size:20px;text-anchor:middle}</style>\
             <svg width=\"10\" height=\"10\" style=\"color:rgb(9, 8, 7)\"><rect class=\"a\" fill=\"red\"/><path fill=\"currentColor\" style=\"stroke:oklch(1 0 0)\"/>\
             <defs><g id=\"d\"><circle/></g></defs><text class=\"t\">a</text></svg>",
        );
        let slide = &r.snapshot.slides[0];
        let markup = slide.nodes.iter().find_map(|n| match &n.content {
            Some(presenton_export::snapshot::Content::Svg { markup }) => Some(markup.as_str()),
            _ => None,
        });
        let markup = markup.expect("a drawing");
        let element = |tag: &str| markup.split('<').find(|e| e.starts_with(tag)).expect("element");
        assert!(element("rect").contains("fill=\"rgb(1, 2, 3)\""), "{markup}");
        assert!(element("rect").contains("transform=\"matrix(1 0 0 1 5 2)\""), "{markup}");
        assert!(element("path").contains("fill=\"rgb(9, 8, 7)\""), "{markup}");
        assert!(element("path").contains("stroke=\"rgb(255, 255, 255)\""), "{markup}");
        assert!(!element("circle").contains("fill="), "what <use> draws inherits there: {markup}");
        assert!(element("text").contains("font-size=\"20px\"") && element("text").contains("text-anchor=\"middle\""), "{markup}");
        assert!(r.coverage[0].native(), "{:?}", r.coverage[0].gaps);
    }

    #[test]
    fn transforms_with_stray_values_are_invalid() {
        let r = run("<div id=\"a\" style=\"transform:skewX(12deg) 0;width:9px;height:9px\"></div><div id=\"b\" style=\"transform:rotate(calc(90deg * -1));width:20px;height:10px\"></div>");
        assert_eq!(rect(&r, "a"), (0.0, 0.0, 9.0, 9.0));
        assert_eq!(rect(&r, "b"), (5.0, 4.0, 10.0, 20.0));
    }

    #[test]
    fn text_lines_break_at_the_box_width() {
        if SysFonts.system_font("LiberationSans-Regular.ttf").is_none() {
            eprintln!("skipped: Liberation Sans not installed");
            return;
        }
        let r = run(
            "<div id=\"t\" style=\"position:absolute;left:0;top:0;width:120px;font:16px/20px Arial\">alpha beta gamma delta</div>",
        );
        let slide = &r.snapshot.slides[0];
        let n = slide.nodes.iter().find(|n| n.attrs.get("id").map(String::as_str) == Some("t")).expect("node");
        assert_eq!(n.font.as_deref(), Some("Arial"));
        let lines: Vec<&str> = n
            .children
            .iter()
            .filter_map(|c| match c {
                presenton_export::snapshot::Child::Text(t) => Some(t),
                presenton_export::snapshot::Child::Element(_) => None,
            })
            .flat_map(|t| t.lines.iter().map(|l| l.text.as_str()))
            .filter(|l| !l.trim().is_empty())
            .collect();
        assert!(lines.len() >= 2, "{lines:?}");
        assert!((n.rect.h - 20.0 * lines.len() as f64).abs() < 1e-9, "{}", n.rect.h);
    }
}
