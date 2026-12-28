//! LaTeX runs of Template V2 slides through the native layout: laid out from KaTeX's markup, a
//! gap without it, and never a danger to the process.
#![allow(clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use presenton_scene::html::{AssetEnv, DeckOptions, deck_document};
use presenton_scene::layout::{Gap, LayoutOptions, LayoutResult, Resources, formula_request, layout_deck_document, layout_smart_deck_document, smart_request};
use presenton_smart::{Limits, Response, resolve};
use serde_json::json;

/// The first maths font.
const FONT: &str = "LiberationSerif-Regular.ttf";

/// Where the export image has it, or `PRESENTON_FONT_DIRS`.
fn font() -> Option<Vec<u8>> {
    let dirs = std::env::var_os("PRESENTON_FONT_DIRS").unwrap_or_else(|| "/usr/share/fonts/truetype/liberation".into());
    std::env::split_paths(&dirs).find_map(|dir| std::fs::read(dir.join(FONT)).ok())
}

struct Files;

impl Resources for Files {
    fn fetch(&self, _url: &str) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn system_font(&self, file: &str) -> Option<Arc<Vec<u8>>> {
        if file == FONT { font().map(Arc::new) } else { None }
    }
}

/// A deck with a slide for each formula.
fn deck(latex: &[&str]) -> String {
    let opts = DeckOptions {
        assets: AssetEnv::Browser { page_origin: "http://presenton.export".into(), configured_fastapi_url: None },
        chart_script_url: String::new(),
        chart_datalabels_script_url: String::new(),
        tailwind_script_url: String::new(),
    };
    let slide = |(i, latex): (usize, &&str)| {
        json!({ "index": i, "layout": "a", "ui": { "elements": [{ "type": "text", "position": { "x": 40, "y": 40 },
            "size": { "width": 900, "height": 200 }, "font": { "size": 24 }, "runs": [{ "text": "See " }, { "type": "latex", "latex": latex }] }] } })
    };
    let slides: Vec<_> = latex.iter().enumerate().map(slide).collect();
    deck_document(&json!({ "version": "v2-standard", "slides": slides }), &opts).html
}

fn with(html: &str, formulas: Vec<Option<String>>) -> LayoutResult {
    layout_smart_deck_document(html, &Response { formulas, ..Response::default() }, &Files, &LayoutOptions::default())
}

fn has_gap(result: &LayoutResult) -> Vec<bool> {
    result.coverage.iter().map(|c| c.gaps.contains(&Gap::Math)).collect()
}

#[test]
fn laid_out_from_markup() {
    let html = deck(&["\\frac{a}{\\sqrt{b}}", "x"]);
    let request = formula_request(&html).expect("formulas");
    assert_eq!(request.formulas.iter().map(|f| f.latex.as_str()).collect::<Vec<_>>(), ["\\frac{a}{\\sqrt{b}}", "x"]);
    assert_eq!(smart_request(&html), Some(request.clone()));
    assert_eq!(formula_request(&deck(&[])), None);

    let mut markup = resolve(&request, &Limits::default()).expect("rendered").formulas;
    let result = with(&html, markup.clone());
    assert_eq!(has_gap(&result), [false, false]);
    if font().is_some() {
        let nodes = &result.snapshot.slides[0].nodes;
        let marks: BTreeMap<_, _> = nodes.iter().filter_map(|n| Some((n.tag.as_str(), n.math.as_ref()?))).collect();
        assert!(marks["mfrac"].bar.is_some_and(|bar| bar.w > 0.0));
        assert!(marks["msqrt"].bar.is_some() && marks["msqrt"].symbol == "√");
    }

    // The slide of a formula that could not be rendered is the browser's.
    markup[0] = None;
    assert_eq!(has_gap(&with(&html, markup)), [true, false]);
    assert_eq!(has_gap(&layout_deck_document(&html, &Files, &LayoutOptions::default())), [true, true]);
}

/// Runs on a small stack, like tokio's blocking threads.
#[test]
fn hostile_markup() {
    let math = |inner: String| format!("<span class=\"katex\"><math>{inner}</math></span>");
    let nested = |open: &str, close: &str, depth| math(open.repeat(depth) + "<mi>x</mi>" + &close.repeat(depth));
    let fine = [
        nested("<mrow>", "</mrow>", 70),
        nested("<msqrt>", "</msqrt>", 70),
        nested("<mfrac><mn>1</mn>", "</mfrac>", 70),
        nested("<msubsup><mi>x</mi>", "<mn>1</mn></msubsup>", 70),
        nested("<munderover><mo>∑</mo>", "<mn>1</mn></munderover>", 70),
        nested("<mover><mo stretchy=\"true\">→</mo>", "</mover>", 70),
        nested("<mrow><mo>(</mo>", "<mo>)</mo></mrow>", 70),
        nested("<mtable><mtr><mtd>", "</mtd></mtr></mtable>", 22),
        nested("<mpadded width=\"1e30px\" height=\"1e30px\" voffset=\"-1e30px\">", "</mpadded>", 70),
        math("<mspace width=\"1e38em\" height=\"-1e38em\"/><mo minsize=\"1e38em\">(</mo><mfrac linethickness=\"1e38px\"><mi>a</mi><mi>b</mi></mfrac>".into()),
        math("<mfrac/><msup/><mroot/><mtable/><mi/><mo> </mo><mover><mi>x</mi></mover>text".into()),
        math("<mi>x</mi>".repeat(2_000)),
    ];
    // Too deep, or too large.
    let refused = [nested("<mrow>", "</mrow>", 5_000), math("<mi>x</mi>".repeat(20_000))];
    let count = fine.len() + refused.len();
    let html = deck(&vec!["x"; count]);
    let markup: Vec<_> = fine.iter().chain(&refused).cloned().map(Some).collect();
    let start = Instant::now();
    let worker = std::thread::Builder::new().stack_size(2 << 20).spawn(move || with(&html, markup)).expect("thread");
    let result = worker.join().expect("no panic");
    assert!(start.elapsed() < Duration::from_mins(1), "{:?}", start.elapsed());
    let gaps = has_gap(&result);
    assert_eq!(gaps[..fine.len()], vec![false; fine.len()]);
    assert_eq!(gaps[fine.len()..], [true, true]);
    let finite = |v: f64| v.is_finite();
    assert!(result.snapshot.slides.iter().flat_map(|s| &s.nodes).all(|n| [n.rect.x, n.rect.y, n.rect.w, n.rect.h].into_iter().all(finite)));
}
