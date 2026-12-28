//! Clips, lines, drawings and tables by a few pixels each.

#![allow(clippy::unwrap_used)]

use presenton_export::snapshot::DeckSnapshot;
use presenton_render::{FontLibrary, NoResources, PdfPage, Renderer};
use serde_json::{Value, json};

const WHITE: [u8; 3] = [255, 255, 255];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// Where the fallback fonts are on systems that do not have them installed.
fn font_dirs() -> Vec<std::path::PathBuf> {
    std::env::var_os("PRESENTON_FONT_DIRS").map(|dirs| std::env::split_paths(&dirs).collect()).unwrap_or_default()
}

/// `nodes` on a white page; their parents are given with one added for the page.
fn paint(nodes: &[Value]) -> tiny_skia::Pixmap {
    let parent = |n: &Value| n["parent"].as_u64().unwrap_or(0);
    let of = |i: u64| -> Vec<u64> { (1u64..).zip(nodes).filter(|(_, n)| parent(n) == i).map(|(k, _)| k).collect() };
    let mut all = vec![json!({ "tag": "div", "rect": {"x": 0, "y": 0, "w": 400, "h": 300}, "size": {"w": 400, "h": 300},
        "style": {"background-color": "rgb(255, 255, 255)"}, "children": of(0) })];
    for (k, n) in (1u64..).zip(nodes) {
        let mut n = n.clone();
        n["parent"] = parent(&n).into();
        if n.get("children").is_none() {
            n["children"] = of(k).into();
        }
        all.push(n);
    }
    let deck: DeckSnapshot =
        serde_json::from_value(json!({ "version": 1, "slides": [{ "width": 400, "height": 300, "nodes": all }] })).unwrap();
    let mut r = Renderer::new(FontLibrary::with_default_chain(&font_dirs()), &NoResources);
    assert!(r.render_pdf(&[PdfPage::Slide(&deck.slides[0])]).unwrap().starts_with(b"%PDF-"));
    tiny_skia::Pixmap::decode_png(&r.render_png(&deck.slides[0], 1.0).unwrap()).unwrap()
}

fn node(parent: u64, [x, y, w, h]: [f64; 4], style: &Value) -> Value {
    json!({ "tag": "div", "parent": parent, "rect": {"x": x, "y": y, "w": w, "h": h}, "size": {"w": w, "h": h}, "style": style })
}

/// A 100×100 box at (100, 100).
fn square(style: &Value) -> tiny_skia::Pixmap {
    paint(&[node(0, [100.0, 100.0, 100.0, 100.0], style)])
}

/// A 100×100 drawing at (100, 100).
fn drawing(inside: &str) -> tiny_skia::Pixmap {
    let mut n = node(0, [100.0, 100.0, 100.0, 100.0], &json!({"overflow-x": "hidden", "overflow-y": "hidden"}));
    n["content"] = json!({"kind": "svg", "markup": format!("<svg viewBox=\"0 0 100 100\">{inside}</svg>")});
    paint(&[n])
}

#[track_caller]
fn assert_pixel(p: &tiny_skia::Pixmap, x: u32, y: u32, want: [u8; 3]) {
    let c = p.pixel(x, y).unwrap();
    let got = [c.red(), c.green(), c.blue()];
    assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 6), "({x}, {y}): {got:?} instead of {want:?}");
}

/// Whether anything but white is in the columns and rows.
fn ink(p: &tiny_skia::Pixmap, xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> bool {
    ys.flat_map(|y| xs.clone().map(move |x| (x, y))).any(|(x, y)| p.pixel(x, y).is_some_and(|c| c.red() < 200 || c.green() < 200))
}

#[test]
fn clip_paths() {
    let clipped = |clip: &str| square(&json!({"background-color": "rgb(255, 0, 0)", "clip-path": clip}));
    let p = clipped("polygon(0% 0%, calc(100% - 50px) 0%, calc(50% + 0px) 100%, 0% 100%)");
    assert_pixel(&p, 120, 150, RED);
    assert_pixel(&p, 170, 150, WHITE);
    let p = clipped("inset(calc(10% + 10px) 0px 0px 0px)");
    assert_pixel(&p, 150, 110, WHITE);
    assert_pixel(&p, 150, 130, RED);
    let p = clipped("circle(calc(50% - 20px) at 50% 50%)");
    assert_pixel(&p, 150, 150, RED);
    assert_pixel(&p, 115, 150, WHITE);
    // Nothing known: not clipped, rather than gone.
    assert_pixel(&clipped("shape(from 0 0, line to 10px 10px)"), 150, 150, RED);
}

#[test]
fn outlines() {
    let p = square(&json!({"outline-style": "solid", "outline-width": "4px", "outline-color": "rgb(0, 0, 255)", "outline-offset": "10px"}));
    assert_pixel(&p, 88, 150, BLUE);
    assert_pixel(&p, 95, 150, WHITE);
    let p = square(&json!({"outline-style": "dashed", "outline-width": "4px", "outline-color": "rgb(0, 0, 255)", "outline-offset": "0px"}));
    let along: Vec<bool> = (100..200).map(|x| p.pixel(x, 98).unwrap().red() < 128).collect();
    assert!(along.windows(2).filter(|w| w[0] != w[1]).count() > 8, "no dashes");
}

#[test]
fn svg_paint() {
    let p = drawing(
        "<defs><pattern id=\"p\" width=\"20\" height=\"20\" patternUnits=\"userSpaceOnUse\"><rect width=\"10\" height=\"20\" fill=\"#f00\"/></pattern></defs>\
         <rect width=\"100\" height=\"100\" fill=\"url(#p)\"/>",
    );
    assert_pixel(&p, 105, 150, RED);
    assert_pixel(&p, 115, 150, WHITE);
    assert_pixel(&p, 185, 150, RED);
    let p = drawing(
        "<mask id=\"m\"><rect width=\"50\" height=\"100\" fill=\"#fff\"/></mask><rect width=\"100\" height=\"100\" fill=\"#00f\" mask=\"url(#m)\"/>",
    );
    assert_pixel(&p, 125, 150, BLUE);
    assert_pixel(&p, 175, 150, WHITE);
    let p = drawing(
        "<filter id=\"f\" x=\"-1\" y=\"-1\" width=\"5\" height=\"3\"><feDropShadow dx=\"40\" dy=\"0\" stdDeviation=\"0\" flood-color=\"#00f\"/></filter>\
         <rect x=\"10\" y=\"40\" width=\"20\" height=\"20\" fill=\"#f00\" filter=\"url(#f)\"/>",
    );
    assert_pixel(&p, 120, 150, RED);
    assert_pixel(&p, 160, 150, BLUE);
    let p = drawing("<g transform=\"scale(10 1)\"><path d=\"M5 0V100\" stroke=\"#f00\" stroke-width=\"4\" vector-effect=\"non-scaling-stroke\"/></g>");
    assert_pixel(&p, 150, 150, RED);
    assert_pixel(&p, 156, 150, WHITE);
}

#[test]
fn svg_text() {
    let text = |attrs: &str| drawing(&format!("<text x=\"50\" y=\"50\" font-family=\"Liberation Sans\" font-size=\"20\" {attrs}>HH</text>"));
    let p = text("");
    assert!(ink(&p, 150..182, 134..150) && !ink(&p, 100..150, 100..200) && !ink(&p, 100..200, 151..200));
    let p = text("text-anchor=\"end\"");
    assert!(ink(&p, 118..150, 134..150) && !ink(&p, 151..200, 100..200));
    let p = text("text-anchor=\"middle\" dominant-baseline=\"hanging\"");
    assert!(ink(&p, 134..150, 150..170) && ink(&p, 150..166, 150..170) && !ink(&p, 100..200, 100..149));
    // Markup in a text stays text, and one broken drawing leaves the others alone.
    assert!(!ink(&drawing("<text x=\"0\" y=\"50\"><unclosed"), 100..200, 100..200));
}

#[test]
fn no_files_in_drawings() {
    let p = drawing("<image href=\"/etc/hostname\" width=\"100\" height=\"100\"/><rect width=\"10\" height=\"10\" fill=\"#f00\"/>");
    assert_pixel(&p, 105, 105, RED);
    assert_pixel(&p, 150, 150, WHITE);
}

#[test]
fn rows_behind_their_own_cells() {
    let row = |color: &str| json!({"display": "table-row", "background-color": color, "background-image": "none"});
    let cell = json!({"display": "table-cell"});
    let p = paint(&[
        node(0, [0.0, 0.0, 200.0, 100.0], &json!({"display": "table-row-group"})),
        node(1, [0.0, 0.0, 200.0, 50.0], &row("rgb(255, 0, 0)")),
        node(1, [0.0, 50.0, 200.0, 50.0], &row("rgb(0, 0, 255)")),
        // Two rows high.
        node(2, [0.0, 0.0, 100.0, 100.0], &cell),
        node(2, [100.0, 0.0, 100.0, 50.0], &cell),
        node(3, [100.0, 50.0, 100.0, 50.0], &cell),
    ]);
    assert_pixel(&p, 50, 75, RED);
    assert_pixel(&p, 150, 25, RED);
    assert_pixel(&p, 150, 75, BLUE);
}

#[test]
fn collapsed_borders_on_the_edge() {
    let mut style = json!({"display": "table-cell", "border-collapse": "collapse"});
    for side in ["top", "right", "bottom", "left"] {
        style[format!("border-{side}-style")] = "solid".into();
        style[format!("border-{side}-width")] = "4px".into();
        style[format!("border-{side}-color")] = "rgb(0, 0, 255)".into();
    }
    let p = square(&style);
    assert_pixel(&p, 98, 150, BLUE);
    assert_pixel(&p, 101, 150, BLUE);
    assert_pixel(&p, 103, 150, WHITE);
}

/// `一` is a horizontal stroke; it stays one in vertical text and is turned in sideways text.
#[test]
fn ideographs_stand_upright() {
    let mut dirs = font_dirs();
    dirs.push("/usr/share/fonts/truetype/wqy".into());
    if !dirs.iter().any(|d| d.join("wqy-zenhei.ttc").exists()) {
        eprintln!("skipped: WenQuanYi Zen Hei not installed");
        return;
    }
    let extent = |orientation: &str| {
        let mut n = node(
            0,
            [100.0, 100.0, 46.0, 40.0],
            &json!({"writing-mode": "vertical-rl", "text-orientation": orientation, "font-family": "WenQuanYi Zen Hei", "font-size": "40px", "color": "rgb(0, 0, 0)"}),
        );
        n["children"] = json!([{"text": "一", "lines": [{"text": "一", "rect": {"x": 100, "y": 100, "w": 46, "h": 40}}]}]);
        let p = paint(&[n]);
        let marked = |x: u32, y: u32| ink(&p, x..x + 1, y..y + 1);
        let columns = (90..160).filter(|&x| (90..150).any(|y| marked(x, y))).count();
        let rows = (90..150).filter(|&y| (90..160).any(|x| marked(x, y))).count();
        (columns, rows)
    };
    let (columns, rows) = extent("mixed");
    assert!(columns > 25 && rows < 10, "{columns}×{rows}");
    let (columns, rows) = extent("sideways");
    assert!(columns < 10 && rows > 25, "{columns}×{rows}");
}
