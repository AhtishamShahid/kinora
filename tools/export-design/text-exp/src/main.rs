//! Experiment E3 (docs/export-design.md): does a pure-Rust text stack (parley =
//! harfrust shaping + ICU line breaking) wrap Template V2 text like Chromium?
//!
//! Input: the cases `measure-layout.mjs` + the extraction step dumped (one text box,
//! one custom font, uniform style): text, font file, weight, size, letter spacing,
//! absolute line height, content width, and Chromium's line count / single-line width.
//! Output: agreement statistics on stdout, mismatches as JSON lines on stderr.
//!
//! Usage: cargo run --release -- <text-cases.json>
use std::collections::HashMap;

use parley::fontique::Blob;
use parley::{
    FontContext, FontFamily, FontStyle, FontWeight, Layout, LayoutContext, LineHeight, StyleProperty,
};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    id: String,
    text: String,
    font: String,
    weight: f32,
    italic: bool,
    size: f32,
    ls: f32,
    lh: f32,
    width: f32,
    align: String,
    lines: usize,
    ink: f32,
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: text-exp <cases.json>");
    let cases: Vec<Case> = serde_json::from_slice(&std::fs::read(path).expect("read")).expect("json");
    let mut fcx = FontContext::new();
    let mut lcx: LayoutContext<()> = LayoutContext::new();
    let mut families: HashMap<String, String> = HashMap::new();

    let (mut same, mut more, mut fewer) = (0usize, 0usize, 0usize);
    let mut width_err: Vec<f32> = Vec::new();
    let start = std::time::Instant::now();
    for c in &cases {
        let family = families
            .entry(c.font.clone())
            .or_insert_with(|| {
                let data = std::fs::read(&c.font).expect("font file");
                // One family per file, as the @font-face alias in the HTML does (e.g. "Poppins Bold"
                // has only Poppins-Bold.ttf); registering under the internal family name would
                // let weight matching pick a sibling face.
                let alias = format!("exp-{}", families_len(&c.font));
                let ov = parley::fontique::FontInfoOverride { family_name: Some(&alias), ..Default::default() };
                fcx.collection.register_fonts(Blob::new(std::sync::Arc::new(data)), Some(ov));
                alias
            })
            .clone();
        let mut b = lcx.ranged_builder(&mut fcx, &c.text, 1.0, true);
        b.push_default(StyleProperty::FontFamily(FontFamily::named(&family)));
        b.push_default(StyleProperty::FontSize(c.size));
        b.push_default(StyleProperty::FontWeight(FontWeight::new(c.weight)));
        if c.italic {
            b.push_default(StyleProperty::FontStyle(FontStyle::Italic));
        }
        b.push_default(StyleProperty::LetterSpacing(c.ls));
        b.push_default(StyleProperty::LineHeight(LineHeight::Absolute(c.lh)));
        let mut layout: Layout<()> = b.build(&c.text);
        layout.break_all_lines(Some(c.width));
        let lines = layout.lines().count();
        match lines.cmp(&c.lines) {
            std::cmp::Ordering::Equal => same += 1,
            std::cmp::Ordering::Greater => more += 1,
            std::cmp::Ordering::Less => fewer += 1,
        }
        if lines != c.lines {
            eprintln!(
                "{}",
                serde_json::json!({"id": c.id, "text": c.text, "chrome": c.lines, "parley": lines, "width": c.width, "size": c.size})
            );
        }
        if c.lines == 1 && lines == 1 && c.align == "left" {
            // Chromium's ink width is the text node's client-rect right edge (advance incl. letter spacing).
            let w = layout.lines().next().map_or(0.0, |l| l.metrics().advance);
            width_err.push(w - c.ink);
            eprintln!("{}", serde_json::json!({"kind": "width", "id": c.id, "font": c.font, "err": w - c.ink, "ls": c.ls, "weight": c.weight, "text": c.text}));
        }
    }
    let n = cases.len();
    width_err.sort_by(f32::total_cmp);
    let pct = |p: f32| width_err[((width_err.len() as f32 - 1.0) * p) as usize];
    let abs: Vec<f32> = width_err.iter().map(|e| e.abs()).collect();
    println!("cases {n}; line count identical {same} ({:.2}%), parley more lines {more}, fewer {fewer}", same as f32 * 100.0 / n as f32);
    println!(
        "single-line width parley-chrome over {} left-aligned cases: p1 {:.3} p50 {:.3} p99 {:.3}; |err|<=0.1px {:.1}%, <=0.5px {:.1}%, <=1px {:.1}%",
        width_err.len(),
        pct(0.01),
        pct(0.5),
        pct(0.99),
        abs.iter().filter(|e| **e <= 0.1).count() as f32 * 100.0 / abs.len() as f32,
        abs.iter().filter(|e| **e <= 0.5).count() as f32 * 100.0 / abs.len() as f32,
        abs.iter().filter(|e| **e <= 1.0).count() as f32 * 100.0 / abs.len() as f32,
    );
    println!("time {:?} for {n} layouts", start.elapsed());
}

fn families_len(path: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    format!("{:x}", h.finish())
}
