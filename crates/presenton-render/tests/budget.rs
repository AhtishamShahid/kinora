//! Pages that ask for more work than a slide is worth: an error soon, never a hang or a crash.

use std::time::{Duration, Instant};

use presenton_export::snapshot::{Child, Content, Node, Rect, Size, SlideSnapshot};
use presenton_render::{Error, budget, FontLibrary, NoResources, PdfPage, Renderer};

const FULL: Rect = Rect { x: 0.0, y: 0.0, w: 1280.0, h: 720.0 };

fn node(parent: Option<usize>, styles: &[(&str, &str)]) -> Node {
    let base = [("display", "block"), ("visibility", "visible"), ("opacity", "1"), ("background-color", "rgb(200, 30, 30)"), ("background-image", "none")];
    Node {
        tag: "div".into(),
        parent,
        rect: FULL,
        size: Size { w: FULL.w, h: FULL.h },
        style: base.iter().chain(styles).map(|&(k, v)| (k.to_owned(), v.to_owned())).collect(),
        ..Node::default()
    }
}

/// `count` boxes with `styles`, beside each other or each in the one before.
fn slide(count: usize, nested: bool, styles: &[(&str, &str)]) -> SlideSnapshot {
    let mut nodes = vec![node(None, &[])];
    for i in 1..=count {
        let parent = if nested { i - 1 } else { 0 };
        nodes[parent].children.push(Child::Element(i));
        nodes.push(node(Some(parent), styles));
    }
    SlideSnapshot { width: FULL.w, height: FULL.h, nodes, ..SlideSnapshot::default() }
}

fn stops(slide: &SlideSnapshot, picture: bool, pdf: bool) {
    let start = Instant::now();
    let mut r = Renderer::new(FontLibrary::with_default_chain(&[]), &NoResources);
    // Tests are not optimised.
    r.picture_work = budget::PICTURE / 30;
    if picture {
        assert!(matches!(r.render_png(slide, 2.0), Err(Error::TooMuchWork)));
    }
    if pdf {
        assert!(matches!(r.render_pdf(&[PdfPage::Slide(slide)]), Err(Error::TooMuchWork)));
    }
    assert!(start.elapsed() < Duration::from_mins(1), "{:?}", start.elapsed());
}

#[test]
fn blend_layers() {
    stops(&slide(3000, false, &[("mix-blend-mode", "soft-light"), ("position", "absolute"), ("z-index", "1")]), true, false);
}

#[test]
fn layers_in_layers() {
    // Every one of them stays in memory until the innermost is drawn.
    stops(&slide(150, true, &[("opacity", "0.9")]), true, false);
}

#[test]
fn contexts_in_contexts() {
    stops(&slide(20_000, true, &[("opacity", "0.9")]), true, true);
}

#[test]
fn filters_in_filters() {
    // A shadow draws its contents twice, so each level doubles the work.
    stops(&slide(60, true, &[("filter", "drop-shadow(rgb(0, 0, 0) 2px 2px 2px)")]), true, true);
}

#[test]
fn blurs() {
    stops(&slide(5000, false, &[("filter", "blur(4px)")]), true, true);
}

#[test]
fn drawings() {
    let drawing = |defs: &str, shape: &str| {
        let mut slide = slide(1, false, &[]);
        let markup = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="720"><defs>{defs}</defs>{shape}</svg>"#);
        slide.nodes[1].tag = "svg".into();
        slide.nodes[1].content = Some(Content::Svg { markup });
        slide
    };
    let blurred = r#"<rect width="1280" height="720" filter="url(#f)"/>"#.repeat(2000);
    stops(&drawing(r#"<filter id="f"><feGaussianBlur stdDeviation="9"/></filter>"#, &blurred), true, true);
    // Each pattern is filled with 49 tiles of the one before.
    let patterns: Vec<String> = (1..12)
        .map(|i| format!(r#"<pattern id="p{i}" width="4" height="4" patternUnits="userSpaceOnUse"><rect width="24" height="24" fill="url(#p{})"/></pattern>"#, i - 1))
        .collect();
    let first = r#"<pattern id="p0" width="4" height="4" patternUnits="userSpaceOnUse"><rect width="2" height="2"/></pattern>"#;
    stops(&drawing(&format!("{first}{}", patterns.concat()), r#"<rect width="24" height="24" fill="url(#p11)"/>"#), true, true);
}

#[test]
fn an_ordinary_slide_is_drawn() {
    let slide = slide(3, false, &[("mix-blend-mode", "multiply"), ("filter", "blur(4px)")]);
    let mut r = Renderer::new(FontLibrary::with_default_chain(&[]), &NoResources);
    assert!(r.render_png(&slide, 1.0).is_ok());
    assert!(r.last_work() > 0);
    assert!(r.render_pdf(&[PdfPage::Slide(&slide)]).is_ok());
}
