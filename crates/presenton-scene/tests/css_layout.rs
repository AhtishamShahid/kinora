//! CSS features one by one against what Chromium made of them, recorded by
//! `tools/scene-layout/css-layout.py` in `fixtures/css-layout`. Needs no browser, but the fonts
//! the export image installs; without them there is nothing to compare.
#![allow(clippy::expect_used)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use presenton_export::snapshot::{Child, Node, Rect};
use presenton_scene::layout::{LayoutOptions, Resources, layout_deck_document};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    html: String,
    /// Not laid out like Chromium does, and marked so.
    gap: Option<String>,
    #[serde(default)]
    boxes: Vec<(String, f64, f64, f64, f64)>,
    #[serde(default)]
    text: Vec<(String, f64, f64, f64, f64)>,
    #[serde(default)]
    height: f64,
}

/// Fonts the cases are drawn in, by script.
const NEEDED: [&str; 9] = [
    "Inter-Regular.otf",
    "LiberationSans-Regular.ttf",
    "LiberationSerif-Regular.ttf",
    "DejaVuSans.ttf",
    "DejaVuSansMono.ttf",
    "wqy-zenhei.ttc",
    "FreeSans.ttf",
    "Loma.otf",
    "NotoColorEmoji.ttf",
];

struct Installed(HashMap<String, PathBuf>);

impl Installed {
    fn find() -> Self {
        fn walk(dir: &Path, out: &mut HashMap<String, PathBuf>) {
            for path in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
                if path.is_dir() {
                    walk(&path, out);
                } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    out.insert(name.to_owned(), path.clone());
                }
            }
        }
        let mut out = HashMap::new();
        let dirs = std::env::var_os("PRESENTON_FONT_DIRS").unwrap_or_else(|| "/usr/share/fonts".into());
        std::env::split_paths(&dirs).for_each(|dir| walk(&dir, &mut out));
        Self(out)
    }
}

impl Resources for Installed {
    fn fetch(&self, _url: &str) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn system_font(&self, file: &str) -> Option<Arc<Vec<u8>>> {
        std::fs::read(self.0.get(file)?).ok().map(Arc::new)
    }
}

fn near(got: &Rect, want: (f64, f64, f64, f64)) -> bool {
    [got.x - want.0, got.y - want.1, got.w - want.2, got.h - want.3].iter().all(|d| d.abs() <= 0.5)
}

fn differences(case: &Case, nodes: &[Node]) -> String {
    let mut out = String::new();
    if (nodes[0].rect.h - case.height).abs() > 0.5 {
        let _ = writeln!(out, "  height {} instead of {}", nodes[0].rect.h, case.height);
    }
    let boxes = &nodes[1..];
    if boxes.len() != case.boxes.len() {
        let _ = writeln!(out, "  {} boxes instead of {}", boxes.len(), case.boxes.len());
    }
    for (got, (tag, x, y, w, h)) in boxes.iter().zip(&case.boxes) {
        if got.tag != *tag || !near(&got.rect, (*x, *y, *w, *h)) {
            let _ = writeln!(out, "  {} {:?} instead of {tag} {:?}", got.tag, got.rect, (x, y, w, h));
        }
    }
    let texts = nodes.iter().flat_map(|n| &n.children).filter_map(|c| if let Child::Text(t) = c { Some(t) } else { None });
    let lines: Vec<_> = texts.flat_map(|t| &t.lines).collect();
    if lines.len() != case.text.len() {
        let _ = writeln!(out, "  {} fragments of text instead of {}", lines.len(), case.text.len());
    }
    for (got, (text, x, y, w, h)) in lines.iter().zip(&case.text) {
        if got.text != *text || !near(&got.rect, (*x, *y, *w, *h)) {
            let _ = writeln!(out, "  {:?} {:?} instead of {text:?} {:?}", got.text, got.rect, (x, y, w, h));
        }
    }
    out
}

#[test]
fn like_chromium() {
    let fonts = Installed::find();
    if let Some(missing) = NEEDED.iter().find(|f| !fonts.0.contains_key(**f)) {
        eprintln!("skipped: {missing} not installed");
        return;
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/css-layout");
    let mut wrong = String::new();
    let mut count = 0;
    for file in std::fs::read_dir(dir).expect("fixtures").flatten() {
        let cases: Vec<Case> = serde_json::from_slice(&std::fs::read(file.path()).expect("fixture")).expect("cases");
        let slides: String = cases.iter().fold(String::new(), |s, c| s + "<div class=s>" + &c.html + "</div>");
        let page = format!(
            "<!DOCTYPE html><html lang=en data-presenton-deck=ready><head><meta charset=utf-8><style>\
             body{{margin:0}}.s{{width:600px;min-height:20px;position:relative;font:16px/1.5 Inter;display:flow-root}}\
             </style></head><body><div id=presentation-slides-wrapper>{slides}</div></body></html>"
        );
        let result = layout_deck_document(&page, &fonts, &LayoutOptions::default());
        assert_eq!(result.snapshot.slides.len(), cases.len());
        for ((case, slide), coverage) in cases.iter().zip(&result.snapshot.slides).zip(&result.coverage) {
            let found = match &case.gap {
                Some(gap) if coverage.gaps.iter().any(|g| format!("{g:?}") == *gap) => String::new(),
                Some(gap) => format!("  no {gap} gap\n"),
                None if !coverage.native() => format!("  gaps {:?}\n", coverage.gaps),
                None => differences(case, &slide.nodes),
            };
            if !found.is_empty() {
                let _ = writeln!(wrong, "{:?}: {}\n{found}", file.file_name(), case.html);
            }
            count += 1;
        }
    }
    assert!(count > 400, "{count} cases");
    assert!(wrong.is_empty(), "{wrong}");
}
