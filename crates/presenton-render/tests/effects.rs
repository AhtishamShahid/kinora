//! CSS painting features by a few pixels each, with the values their definitions give.

#![allow(clippy::unwrap_used)]

use presenton_export::snapshot::DeckSnapshot;
use presenton_render::{FontLibrary, NoResources, PdfPage, Renderer};
use serde_json::{Value, json};

fn slide(nodes: &[Value]) -> DeckSnapshot {
    let children: Vec<usize> = (1..=nodes.len()).collect();
    let mut all = vec![
        json!({ "tag": "div", "rect": {"x": 0, "y": 0, "w": 400, "h": 300}, "size": {"w": 400, "h": 300},
        "style": {"background-color": "rgb(255, 255, 255)"}, "children": children }),
    ];
    all.extend(nodes.iter().cloned());
    serde_json::from_value(
        json!({ "version": 1, "slides": [{ "width": 400, "height": 300, "nodes": all }] }),
    )
    .unwrap()
}

/// A 100×100 box at (100, 100).
fn square(style: &Value) -> Value {
    json!({ "tag": "div", "parent": 0, "rect": {"x": 100, "y": 100, "w": 100, "h": 100}, "size": {"w": 100, "h": 100}, "style": style })
}

fn paint(nodes: &[Value]) -> tiny_skia::Pixmap {
    let deck = slide(nodes);
    let mut r = Renderer::new(FontLibrary::with_default_chain(&[]), &NoResources);
    assert!(
        r.render_pdf(&[PdfPage::Slide(&deck.slides[0])])
            .unwrap()
            .starts_with(b"%PDF-")
    );
    tiny_skia::Pixmap::decode_png(&r.render_png(&deck.slides[0], 1.0).unwrap()).unwrap()
}

#[track_caller]
fn assert_pixel(p: &tiny_skia::Pixmap, x: u32, y: u32, want: [u8; 3]) {
    let c = p.pixel(x, y).unwrap();
    let got = [c.red(), c.green(), c.blue()];
    assert!(
        got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 6),
        "({x}, {y}): {got:?} instead of {want:?}"
    );
}

#[test]
fn filters() {
    let p = paint(&[square(
        &json!({"background-color": "rgb(0, 0, 0)", "filter": "blur(10px)"}),
    )]);
    assert_pixel(&p, 150, 150, [0, 0, 0]);
    // Half way at the edge, gone three deviations out.
    assert_pixel(&p, 100, 150, [128, 128, 128]);
    assert_pixel(&p, 65, 150, [255, 255, 255]);
    let p = paint(&[square(
        &json!({"background-color": "rgb(255, 0, 0)", "filter": "grayscale(1)"}),
    )]);
    assert_pixel(&p, 150, 150, [54, 54, 54]);
    let p = paint(&[square(
        &json!({"background-color": "rgb(255, 0, 0)", "filter": "drop-shadow(rgb(0, 0, 255) 20px 0px 0px)"}),
    )]);
    assert_pixel(&p, 150, 150, [255, 0, 0]);
    assert_pixel(&p, 210, 150, [0, 0, 255]);
}

#[test]
fn gradients() {
    let p = paint(&[square(
        &json!({"background-image": "repeating-linear-gradient(90deg, rgb(255, 0, 0) 0px, rgb(255, 0, 0) 10px, rgb(0, 0, 255) 10px, rgb(0, 0, 255) 20px)"}),
    )]);
    for (x, want) in [
        (105, [255, 0, 0]),
        (115, [0, 0, 255]),
        (125, [255, 0, 0]),
        (195, [0, 0, 255]),
    ] {
        assert_pixel(&p, x, 150, want);
    }
    let p = paint(&[square(
        &json!({"background-image": "conic-gradient(rgb(255, 0, 0) 0deg, rgb(255, 0, 0) 90deg, rgb(0, 0, 255) 90deg)"}),
    )]);
    assert_pixel(&p, 170, 130, [255, 0, 0]);
    assert_pixel(&p, 130, 130, [0, 0, 255]);
    let p = paint(&[square(
        &json!({"background-image": "radial-gradient(rgb(0, 0, 0) 4px, rgba(0, 0, 0, 0) 4px)", "background-size": "20px 20px"}),
    )]);
    assert_pixel(&p, 110, 110, [0, 0, 0]);
    assert_pixel(&p, 130, 110, [0, 0, 0]);
    assert_pixel(&p, 120, 120, [255, 255, 255]);
}

#[test]
fn borders_and_blending() {
    let side = |s: &str| {
        [
            format!("border-{s}-width"),
            format!("border-{s}-style"),
            format!("border-{s}-color"),
        ]
    };
    let border = |style: &str| -> Value {
        let mut m = serde_json::Map::new();
        for s in ["top", "right", "bottom", "left"] {
            for (k, v) in side(s).into_iter().zip(["9px", style, "rgb(0, 0, 0)"]) {
                m.insert(k, json!(v));
            }
        }
        m.into()
    };
    let p = paint(&[square(&border("double"))]);
    assert_pixel(&p, 101, 150, [0, 0, 0]);
    assert_pixel(&p, 104, 150, [255, 255, 255]);
    assert_pixel(&p, 107, 150, [0, 0, 0]);
    // Dashes start and end at the corners.
    let p = paint(&[square(&border("dashed"))]);
    assert_pixel(&p, 104, 102, [0, 0, 0]);
    assert_pixel(&p, 195, 102, [0, 0, 0]);
    let white = (110..190)
        .filter(|&x| p.pixel(x, 104).unwrap().red() > 200)
        .count();
    assert!((20..45).contains(&white), "{white}");
    let p = paint(&[
        square(&json!({"background-color": "rgb(255, 204, 0)"})),
        square(&json!({"background-color": "rgb(0, 170, 255)", "mix-blend-mode": "multiply"})),
    ]);
    assert_pixel(&p, 150, 150, [0, 136, 0]);
}

/// A wrapped inline box is painted piece by piece.
#[test]
fn inline_fragments() {
    let mut n = square(&json!({"background-color": "rgb(255, 0, 0)", "display": "inline"}));
    n["fragments"] =
        json!([{"x": 150, "y": 100, "w": 50, "h": 40}, {"x": 100, "y": 160, "w": 30, "h": 40}]);
    let p = paint(&[n]);
    assert_pixel(&p, 175, 120, [255, 0, 0]);
    assert_pixel(&p, 120, 180, [255, 0, 0]);
    assert_pixel(&p, 120, 120, [255, 255, 255]);
    assert_pixel(&p, 175, 180, [255, 255, 255]);
}

#[test]
fn generated_boxes() {
    let mut n = square(&json!({}));
    n["pseudo"] = json!([{ "which": "after", "content": "\"\"", "rect": {"x": 100, "y": 190, "w": 40, "h": 10}, "size": {"w": 40, "h": 10},
        "style": {"background-color": "rgb(255, 102, 0)", "display": "block"} }]);
    let p = paint(&[n]);
    assert_pixel(&p, 120, 195, [255, 102, 0]);
    assert_pixel(&p, 160, 195, [255, 255, 255]);
}

/// Lengths no rasteriser takes, from markup nobody checked.
#[test]
fn absurd_sizes() {
    let huge = |style: Value| json!({ "tag": "div", "parent": 0, "rect": {"x": -1e7, "y": 100, "w": 1e9, "h": 100}, "size": {"w": 1e9, "h": 100}, "style": style });
    let p = paint(&[huge(json!({"background-color": "rgb(255, 0, 0)"}))]);
    assert_pixel(&p, 200, 150, [255, 0, 0]);
    assert_pixel(&p, 200, 50, [255, 255, 255]);
    for style in [
        json!({"border-top-width": "3px", "border-top-style": "dashed", "border-top-color": "rgb(0, 0, 0)", "border-top-left-radius": "9px"}),
        json!({"background-image": "conic-gradient(red, blue)", "background-size": "0.001px 0.001px"}),
        json!({"background-color": "rgb(255, 0, 0)", "filter": "blur(1000000000px)"}),
        json!({"background-color": "rgb(255, 0, 0)", "box-shadow": "rgb(0, 0, 0) 0px 0px 1000000000px 1000000px", "clip-path": "inset(-1000000000px)"}),
        json!({"background-color": "rgb(255, 0, 0)", "mask-image": "linear-gradient(rgb(0, 0, 0), rgba(0, 0, 0, 0))"}),
    ] {
        paint(&[huge(style)]);
    }
}
