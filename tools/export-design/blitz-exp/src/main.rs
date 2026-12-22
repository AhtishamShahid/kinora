//! Experiment E5 (docs/export-design.md): lay out the golden Template V2 HTML
//! (goldens/templates) with Blitz (Stylo + Taffy + Parley, no JavaScript) and compare
//! every element's border box with Chromium's (dumped by measure-layout.mjs).
//!
//! Fonts: the document's @font-face rules are registered into Parley under their CSS
//! family names (no network provider). Images keep their explicit CSS sizes.
//! Layouts where Chromium's autofit shrank text are skipped (autofit is JavaScript).
//!
//! Usage: cargo run --release -- <goldens/templates> <layout-dump-dir> <templates-dir> <nextjs-public-dir>
use std::path::{Path, PathBuf};
use std::sync::Arc;

use blitz_dom::{BaseDocument, DocumentConfig, FontContext, NodeId};
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use parley::fontique::{Blob, FontInfoOverride, FontStyle, FontWeight};
use serde_json::Value;

fn font_faces(html: &str, templates: &Path, public: &Path) -> Vec<(String, PathBuf, f32, bool)> {
    let mut out = Vec::new();
    for rule in html.split("@font-face{").skip(1) {
        let rule = &rule[..rule.find('}').unwrap_or(rule.len())];
        let get = |key: &str| {
            rule.split(';').find_map(|d| d.trim().strip_prefix(key).map(|v| v.trim().to_string()))
        };
        let Some(family) = get("font-family:") else { continue };
        let family = family.trim_matches(|c| c == '"' || c == '\'').to_string();
        let Some(src) = get("src:") else { continue };
        let Some(start) = src.find("url(") else { continue };
        let url = src[start + 4..].split(')').next().unwrap_or("").trim_matches(|c| c == '"' || c == '\'');
        let url = url.split("://").nth(1).map_or(url, |rest| &rest[rest.find('/').unwrap_or(0)..]);
        let file = if let Some(r) = url.strip_prefix("/app_data/templates/") {
            templates.join(r)
        } else if let Some(r) = url.strip_prefix('/') {
            public.join(r)
        } else {
            continue;
        };
        let weight = get("font-weight:").and_then(|w| w.split(' ').next().and_then(|w| w.parse().ok())).unwrap_or(400.0);
        let italic = get("font-style:").is_some_and(|s| s == "italic");
        out.push((family, file, weight, italic));
    }
    out
}

fn collect(doc: &BaseDocument, id: NodeId, out: &mut Vec<(String, [f64; 4])>) {
    let node = doc.get_node(id).expect("node");
    for &child in &node.children {
        let c = doc.get_node(child).expect("child");
        if let Some(el) = c.element_data() {
            let tag = el.name.local.to_string();
            if tag != "script" && tag != "style" {
                let r = doc.get_client_bounding_rect(child);
                let b = r.map_or([f64::NAN; 4], |r| [r.x, r.y, r.width, r.height]);
                out.push((tag, b));
            }
            collect(doc, child, out);
        }
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (goldens, dumps, templates, public) = (Path::new(&a[1]), Path::new(&a[2]), Path::new(&a[3]), Path::new(&a[4]));
    let (mut layouts, mut skipped_shrunk, mut count_mismatch) = (0, 0, 0);
    let (mut total, mut within05, mut within1, mut within_text05) = (0usize, 0usize, 0usize, 0usize);
    let mut text_total = 0usize;
    let mut per_layout_ok = 0;
    let mut worst: Vec<(f64, String)> = Vec::new();
    let mut per_tag: std::collections::BTreeMap<String, (usize, usize)> = std::collections::BTreeMap::new();
    let start = std::time::Instant::now();
    let mut entries: Vec<_> = std::fs::read_dir(dumps).expect("dumps").flatten().map(|e| e.path()).collect();
    entries.sort();
    for dump_path in entries {
        let name = dump_path.file_name().unwrap().to_string_lossy().to_string();
        if name == "summary.json" {
            continue;
        }
        let dump: Value = serde_json::from_slice(&std::fs::read(&dump_path).unwrap()).unwrap();
        if !dump["hashMatches"].as_bool().unwrap_or(false) {
            continue;
        }
        if dump["texts"].as_array().unwrap().iter().any(|t| !t["fitScale"].is_null()) {
            skipped_shrunk += 1;
            continue;
        }
        let file = dump["file"].as_str().unwrap().replace(".png", ".html");
        let html = std::fs::read_to_string(goldens.join(&file)).unwrap();
        let mut font_cx = FontContext::new();
        for (family, path, weight, italic) in font_faces(&html, templates, public) {
            let Ok(data) = std::fs::read(&path) else { continue };
            let ov = FontInfoOverride {
                family_name: Some(&family),
                weight: Some(FontWeight::new(weight)),
                style: Some(if italic { FontStyle::Italic } else { FontStyle::Normal }),
                ..Default::default()
            };
            font_cx.collection.register_fonts(Blob::new(Arc::new(data)), Some(ov));
        }
        let cfg = DocumentConfig {
            viewport: Some(Viewport::new(1280, 720, 1.0, ColorScheme::Light)),
            font_ctx: Some(font_cx),
            ..Default::default()
        };
        let mut doc = HtmlDocument::from_html(&html, cfg);
        doc.resolve_at_time_origin();
        let root = doc.query_selector("[data-template-v2-html-slide]").unwrap().expect("slide root");
        let mut boxes = Vec::new();
        collect(&doc, root, &mut boxes);
        let chrome = dump["elements"].as_array().unwrap();
        layouts += 1;
        if chrome.len() != boxes.len() {
            count_mismatch += 1;
            continue;
        }
        let mut layout_max = 0.0f64;
        for (i, (c, (tag, b))) in chrome.iter().zip(&boxes).enumerate() {
            let cb = [c["x"].as_f64().unwrap(), c["y"].as_f64().unwrap(), c["w"].as_f64().unwrap(), c["h"].as_f64().unwrap()];
            let err = (0..4).map(|k| (cb[k] - b[k]).abs()).fold(0.0, f64::max);
            let err = if err.is_nan() { 1e9 } else { err };
            total += 1;
            if err > 0.5 && (tag == "div" || tag == "span" || tag == "img") && std::env::var("DUMP").is_ok() {
                eprintln!("{}", serde_json::json!({"file": file, "i": i, "tag": tag, "chrome": cb, "blitz": b}));
            }
            let e = per_tag.entry(tag.clone()).or_default();
            e.0 += 1;
            e.1 += usize::from(err <= 0.5);
            within05 += usize::from(err <= 0.5);
            within1 += usize::from(err <= 1.0);
            if tag == "span" {
                text_total += 1;
                within_text05 += usize::from(err <= 0.5);
            }
            layout_max = layout_max.max(err);
        }
        if layout_max <= 1.0 {
            per_layout_ok += 1;
        }
        worst.push((layout_max, file));
    }
    worst.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("layouts laid out {layouts} (skipped: {skipped_shrunk} with autofit shrink); element-count mismatch {count_mismatch}");
    println!(
        "elements {total}: max-edge error <=0.5px {:.1}%, <=1px {:.1}%; text spans {text_total}: <=0.5px {:.1}%",
        within05 as f64 * 100.0 / total as f64,
        within1 as f64 * 100.0 / total as f64,
        within_text05 as f64 * 100.0 / text_total.max(1) as f64
    );
    println!("layouts with every element within 1px: {per_layout_ok} / {}", layouts - count_mismatch);
    println!("time {:?}", start.elapsed());
    for (t, (n, ok)) in &per_tag {
        println!("  tag {t:10} n={n:6} within0.5={:.1}%", *ok as f64 * 100.0 / *n as f64);
    }
    for (e, f) in worst.iter().take(8) {
        println!("  worst {e:.1}px {f}");
    }
}
