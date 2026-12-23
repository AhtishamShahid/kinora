//! Results against what Chromium made of the same decks. The fixtures are
//! `NAME.request.json` (from `presenton-scene`'s `smart-request` example) with Chromium's
//! Tailwind style sheet (`NAME.css`) and the in-page walker's chart captures per slide
//! (`NAME.charts.json`). `chart-features` exercises Chart.js options that need the real
//! library: scriptable options, formatters, inline plugins, changed defaults.
#![allow(clippy::expect_used)]

use presenton_smart::{Limits, Request, resolve};
use serde_json::Value;

/// Numbers compare as numbers: JavaScript writes `3`, Rust `3.0`.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
        (Value::Object(a), Value::Object(b)) => a.len() == b.len() && a.iter().all(|(k, a)| b.get(k).is_some_and(|b| same(a, b))),
        _ => a == b,
    }
}

fn check(request: &str, css: &str, charts: &str) {
    let request: Request = serde_json::from_str(request).expect("request");
    let charts: Vec<Vec<Value>> = serde_json::from_str(charts).expect("charts");
    let out = resolve(&request, &Limits::default()).expect("resolved");
    assert!(out.css == css, "style sheet differs from Chromium's");
    assert_eq!(out.slides.len(), charts.len());
    for (i, (slide, expected)) in out.slides.iter().zip(&charts).enumerate() {
        assert_eq!(slide.gaps, Vec::<String>::new(), "slide {i}");
        assert_eq!(slide.canvases.len(), expected.len(), "slide {i}");
        for (canvas, expected) in slide.canvases.iter().zip(expected) {
            let mut chart = canvas.chart.clone();
            assert!(chart.drawing.take().is_some_and(|d| !d.ops.is_empty()), "slide {i}: nothing drawn");
            let chart = serde_json::to_value(&chart).expect("json");
            assert!(same(&chart, expected), "slide {i}:\n{chart}\n{expected}");
        }
    }
}

macro_rules! fixture {
    ($name:ident, $file:literal) => {
        #[test]
        fn $name() {
            check(
                include_str!(concat!("fixtures/", $file, ".request.json")),
                include_str!(concat!("fixtures/", $file, ".css")),
                include_str!(concat!("fixtures/", $file, ".charts.json")),
            );
        }
    };
}

fixture!(chart_features, "chart-features");
fixture!(survey, "reused-survey");
fixture!(arabic_solar, "arabic-solar");
