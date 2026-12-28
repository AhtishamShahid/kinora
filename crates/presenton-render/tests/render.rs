//! End-to-end checks on a small synthetic snapshot: PNG size and pixels, PDF page count and
//! media boxes (the parity harness's regexes), browser-page merging, raster requests, and
//! chart painting.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use std::sync::Arc;

use presenton_export::mapper::{RasterMode, RasterRequest};
use presenton_export::snapshot::DeckSnapshot;
use presenton_render::{FontLibrary, NoResources, PdfPage, Renderer};

const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#00ff00"/></svg>"##;

fn deck() -> DeckSnapshot {
    let json = serde_json::json!({
        "version": 1,
        "slides": [{
            "width": 1280, "height": 720,
            "nodes": [
                { "tag": "div", "rect": {"x": 0, "y": 0, "w": 1280, "h": 720}, "size": {"w": 1280, "h": 720},
                  "style": {"background-color": "rgb(255, 255, 255)"}, "children": [1, 2, 3, 4] },
                { "tag": "div", "parent": 0, "rect": {"x": 100, "y": 100, "w": 200, "h": 100}, "size": {"w": 200, "h": 100},
                  "style": {"background-color": "rgb(255, 0, 0)", "border-top-left-radius": "20px",
                            "position": "absolute", "opacity": "0.5"} },
                { "tag": "p", "parent": 0, "rect": {"x": 100, "y": 300, "w": 600, "h": 40}, "size": {"w": 600, "h": 40},
                  "style": {"font-family": "Arial", "font-size": "32px", "color": "rgb(0, 0, 255)"},
                  "children": [{ "text": "Hello PDF", "lines": [{ "text": "Hello PDF",
                                 "rect": {"x": 100, "y": 300, "w": 140, "h": 37}}]}] },
                { "tag": "svg", "parent": 0, "rect": {"x": 800, "y": 100, "w": 100, "h": 100}, "size": {"w": 100, "h": 100},
                  "content": {"kind": "svg", "markup": SVG} },
                { "tag": "canvas", "parent": 0, "rect": {"x": 700, "y": 300, "w": 400, "h": 300}, "size": {"w": 400, "h": 300},
                  "content": {"kind": "canvas", "chart": {
                      "type": "bar", "labels": ["A", "B", "C"],
                      "datasets": [{"label": "S", "data": [3, 5, 2], "backgroundColor": "#000000"}],
                      "options": {"plugins": {"legend": {"display": false}}}}} }
            ]
        }]
    });
    serde_json::from_value(json).unwrap()
}

fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut r = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .unwrap();
    let mut buf = vec![0u8; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut buf).unwrap();
    buf.truncate(info.buffer_size());
    assert_eq!(info.color_type, png::ColorType::Rgba);
    (info.width, info.height, buf)
}

fn pixel(img: &(u32, u32, Vec<u8>), x: u32, y: u32) -> [u8; 4] {
    let o = ((y * img.0 + x) * 4) as usize;
    [img.2[o], img.2[o + 1], img.2[o + 2], img.2[o + 3]]
}

/// The page dictionaries and media boxes, as `crates/parity-harness` counts them.
fn page_summary(pdf: &[u8]) -> (usize, Vec<String>) {
    let s = String::from_utf8_lossy(pdf);
    let pages = s.match_indices("/Type").filter(|(i, _)| {
        let rest = s[i + 5..].trim_start();
        rest.starts_with("/Page") && !rest.starts_with("/Pages")
    });
    let boxes = s
        .match_indices("/MediaBox")
        .map(|(i, _)| {
            let rest = &s[i + 9..];
            let end = rest.find(']').unwrap();
            rest[..=end]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    (pages.count(), boxes)
}

#[test]
fn png_renders_boxes_svg_and_chart() {
    let deck = deck();
    let res = NoResources;
    let mut r = Renderer::new(FontLibrary::with_default_chain(&[]), &res);
    let img = decode(&r.render_png(&deck.slides[0], 1.0).unwrap());
    assert_eq!((img.0, img.1), (1280, 720));
    assert_eq!(pixel(&img, 5, 5), [255, 255, 255, 255]);
    // 50 % red over white.
    let p = pixel(&img, 200, 150);
    assert!(p[0] == 255 && (120..=135).contains(&p[1]), "{p:?}");
    // The rounded corner leaves the background.
    assert_eq!(pixel(&img, 101, 101), [255, 255, 255, 255]);
    assert_eq!(pixel(&img, 850, 150), [0, 255, 0, 255]);
    // Some black bar pixels in the chart area.
    let dark = (700..1100)
        .flat_map(|x| (300..600).map(move |y| (x, y)))
        .filter(|&(x, y)| pixel(&img, x, y)[0] < 40)
        .count();
    assert!(dark > 1000, "{dark}");

    let big = decode(&r.render_png(&deck.slides[0], 2.0).unwrap());
    assert_eq!((big.0, big.1), (2560, 1440));
}

#[test]
fn pdf_pages_media_boxes_and_merging() {
    let deck = deck();
    let res = NoResources;
    let mut r = Renderer::new(FontLibrary::with_default_chain(&[]), &res);
    let slide = &deck.slides[0];
    let pdf = r
        .render_pdf(&[PdfPage::Slide(slide), PdfPage::Slide(slide)])
        .unwrap();
    assert!(pdf.starts_with(b"%PDF-"));
    let (pages, boxes) = page_summary(&pdf);
    assert_eq!(pages, 2);
    assert!(boxes.iter().all(|b| b == "[0 0 960 540]"), "{boxes:?}");

    // A mixed deck: a native slide, then both pages of a "browser" PDF.
    let browser = Arc::new(pdf);
    let mixed = r
        .render_pdf(&[
            PdfPage::Slide(slide),
            PdfPage::Pdf {
                bytes: Arc::clone(&browser),
                page: 1,
            },
            PdfPage::Pdf {
                bytes: Arc::clone(&browser),
                page: 0,
            },
        ])
        .unwrap();
    assert_eq!(page_summary(&mixed).0, 3);
    assert!(
        r.render_pdf(&[PdfPage::Pdf {
            bytes: browser,
            page: 7
        }])
        .is_err()
    );
}

#[test]
fn raster_requests() {
    let deck = deck();
    let res = NoResources;
    let mut r = Renderer::new(FontLibrary::with_default_chain(&[]), &res);
    let slide = &deck.slides[0];
    let clip = |x, y, w, h| presenton_export::snapshot::Rect { x, y, w, h };
    let req = RasterRequest {
        key: "k".into(),
        slide: 0,
        node: 1,
        clip: clip(100.0, 100.0, 200.0, 100.0),
        mode: RasterMode::Element,
        unfaded: false,
    };
    let img = decode(&r.render_request(slide, &req, 1.0).unwrap());
    assert_eq!((img.0, img.1), (200, 100));
    let p = pixel(&img, 100, 50);
    assert_eq!(p[0], 255);
    assert!((120..=135).contains(&p[3]), "{p:?}");
    // Transparent outside the rounded corner.
    assert_eq!(pixel(&img, 1, 1)[3], 0);

    let unfaded = RasterRequest {
        unfaded: true,
        ..req.clone()
    };
    let img = decode(&r.render_request(slide, &unfaded, 2.0).unwrap());
    assert_eq!((img.0, img.1), (400, 200));
    assert_eq!(pixel(&img, 200, 100), [255, 0, 0, 255]);

    let bg = RasterRequest {
        node: 0,
        clip: clip(0.0, 0.0, 1280.0, 720.0),
        mode: RasterMode::Background,
        ..req
    };
    let img = decode(&r.render_request(slide, &bg, 0.25).unwrap());
    assert_eq!((img.0, img.1), (320, 180));
    // Descendants are not painted.
    assert_eq!(pixel(&img, 50, 37), [255, 255, 255, 255]);
}

#[test]
fn chart_png_from_config() {
    let res = NoResources;
    let mut r = Renderer::new(FontLibrary::with_default_chain(&[]), &res);
    for kind in [
        "bar",
        "line",
        "pie",
        "doughnut",
        "radar",
        "polarArea",
        "scatter",
        "bubble",
    ] {
        let data = if matches!(kind, "scatter" | "bubble") {
            serde_json::json!([{"x": 1, "y": 2, "r": 5}, {"x": 3, "y": 1, "r": 8}])
        } else {
            serde_json::json!([3, 5, 2])
        };
        let cfg = serde_json::json!({
            "type": kind,
            "data": {"labels": ["A", "B", "C"], "datasets": [{"label": "S", "data": data,
                     "backgroundColor": ["#ff0000", "#00ff00", "#0000ff"], "borderColor": "#000000"}]},
            "options": {"plugins": {"datalabels": {"display": true}}}
        });
        let img = decode(&r.chart_png(&cfg, 300.0, 200.0, 1.0).unwrap());
        assert_eq!((img.0, img.1), (300, 200));
        let painted = img.2.chunks_exact(4).filter(|p| p[3] > 0).count();
        assert!(painted > 500, "{kind}: {painted}");
    }
}

/// A chart that ran in `presenton-smart`: its recorded drawing is painted, scaled to the box.
#[test]
fn recorded_drawing() {
    let res = NoResources;
    let mut deck = deck();
    let drawing = serde_json::json!({ "width": 200, "height": 150, "ops": [
        { "op": "fill", "path": [0, 0, 0, 1, 100, 0, 1, 100, 150, 1, 0, 150, 3], "paint": {"color": "#ff0000"}, "alpha": 1, "evenodd": false },
        { "op": "clip", "path": [0, 100, 0, 1, 150, 0, 1, 150, 150, 1, 100, 150, 3], "evenodd": false },
        { "op": "fill", "path": [0, 0, 0, 1, 200, 0, 1, 200, 150, 1, 0, 150, 3],
          "paint": {"linear": [100, 0, 100, 150], "stops": [[0, "#0000ff"], [1, "#00ff00"]], "m": [1, 0, 0, 1, 0, 0]}, "alpha": 1, "evenodd": false },
        { "op": "unclip" },
        { "op": "stroke", "path": [0, 150, 75, 1, 200, 75], "paint": {"color": "rgb(0, 0, 0)"}, "alpha": 1,
          "line": {"width": 10, "cap": "butt", "join": "miter", "miter": 10, "dash": [], "dash_offset": 0} },
        { "op": "fill", "path": [0, 1e30], "paint": {"color": "#000000"}, "alpha": 1, "evenodd": false }
    ] });
    let mut node = serde_json::to_value(&deck.slides[0].nodes[4]).unwrap();
    node["content"]["chart"]["drawing"] = drawing;
    deck.slides[0].nodes[4] = serde_json::from_value(node).unwrap();
    let mut r = Renderer::new(FontLibrary::with_default_chain(&[]), &res);
    let img = decode(&r.render_png(&deck.slides[0], 1.0).unwrap());
    // The canvas is at (700, 300), twice as large as the drawing.
    assert_eq!(pixel(&img, 800, 450), [255, 0, 0, 255]);
    let (top, bottom) = (pixel(&img, 950, 305), pixel(&img, 950, 595));
    assert!(top[2] > 245 && top[1] < 10 && bottom[1] > 245 && bottom[2] < 10, "{top:?} {bottom:?}");
    assert_eq!(pixel(&img, 1050, 450), [0, 0, 0, 255]);
    assert_eq!(pixel(&img, 1050, 400), [255, 255, 255, 255]);
}

/// What a formula draws besides text: a bar on whole pixels, glyphs in place of the operator's
/// text, and an accent that has no line.
#[test]
fn formula_marks() {
    let style = serde_json::json!({"font-family": "Arial", "font-size": "40px", "color": "rgb(255, 0, 0)"});
    let node = |y: f64, math: serde_json::Value| {
        serde_json::json!({ "tag": "mo", "parent": 0, "rect": {"x": 100, "y": y, "w": 60, "h": 40}, "size": {"w": 60, "h": 40},
            "style": style, "math": math })
    };
    let json = serde_json::json!({ "version": 1, "slides": [{ "width": 1280, "height": 720, "nodes": [
        { "tag": "div", "rect": {"x": 0, "y": 0, "w": 1280, "h": 720}, "size": {"w": 1280, "h": 720}, "style": {}, "children": [1, 2] },
        node(100.0, serde_json::json!({"bar": {"x": 0, "y": 10.3, "w": 60, "h": 0.4}})),
        node(200.0, serde_json::json!({"accent": [0, 40], "symbol": "H"})),
    ] }] });
    let deck: DeckSnapshot = serde_json::from_value(json).unwrap();
    let mut r = Renderer::new(FontLibrary::with_default_chain(&[]), &NoResources);
    let img = decode(&r.render_png(&deck.slides[0], 1.0).unwrap());
    let rows: Vec<u32> = (100..140).filter(|&y| pixel(&img, 130, y) != [255; 4]).collect();
    assert_eq!(rows.len(), 1, "a thin bar is one pixel high: {rows:?}");
    assert_eq!(pixel(&img, 130, rows[0]), [255, 0, 0, 255]);
    if !r.render_pdf(&[PdfPage::Slide(&deck.slides[0])]).unwrap().windows(5).any(|w| w == b"/Font") {
        eprintln!("skipped: no fonts installed");
        return;
    }
    let inked = |y: std::ops::Range<u32>| y.flat_map(|y| (100..160).map(move |x| (x, y))).filter(|&(x, y)| pixel(&img, x, y) != [255; 4]).count();
    assert!(inked(205..240) > 100, "the accent stands on its baseline");
    assert_eq!(inked(242..260), 0);
}
