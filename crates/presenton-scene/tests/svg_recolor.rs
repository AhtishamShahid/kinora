//! Icons painted anew, against `transformSvgMarkup` of upstream's `lib/svg-color.ts`: markup,
//! parameters, result.
#![allow(clippy::expect_used)]

use presenton_scene::html::Paint;
use serde_json::{Map, Value};

#[test]
fn as_upstream() {
    let path = std::env::var("SVG_RECOLOR_CASES").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/svg-recolor.json").into());
    let cases: Vec<(String, Map<String, Value>, String)> = serde_json::from_slice(&std::fs::read(path).expect("cases")).expect("json");
    let differing: Vec<String> = cases
        .iter()
        .filter_map(|(svg, query, expected)| {
            let got = Paint::from_query(|key| query.get(key)?.as_str().map(str::to_owned)).apply(svg);
            (got != *expected).then(|| format!("{svg:?} {query:?}\n  got  {got:?}\n  want {expected:?}"))
        })
        .collect();
    assert!(differing.is_empty(), "{} of {} differ:\n{}", differing.len(), cases.len(), differing[..differing.len().min(5)].join("\n"));
}

#[test]
fn unfinished_sections_take_no_time() {
    for open in ["<!--", "<![CDATA["] {
        let svg = format!("<svg fill=\"#000\"/>{}", open.repeat(30_000));
        let started = std::time::Instant::now();
        let red = Paint::from_query(|key| (key == "color").then(|| "#FF0000".to_owned())).apply(&svg);
        assert!(red.contains("fill=\"#FF0000\""));
        assert!(started.elapsed().as_secs() < 5);
    }
}
