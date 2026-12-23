//! Builds `presenton_scene::html::deck_document` pages for presentation JSON files (as
//! `/api/export-presentation-data/{id}` returns them).
//!
//! `cargo run -p presenton-scene --example deck-document -- <page-origin> <in.json> <out.html> [<in.json> <out.html> ...]`
//! Prints one JSON line per deck with its slide kinds and chart counts.

use presenton_scene::html::{AssetEnv, DeckOptions, deck_document};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (origin, pairs) = args
        .split_first()
        .expect("usage: <page-origin> (<in.json> <out.html>)...");
    let opts = DeckOptions {
        assets: AssetEnv::Browser {
            page_origin: origin.clone(),
            configured_fastapi_url: None,
        },
        chart_script_url: "/vendor/chart-4.5.1.umd.min.js".into(),
        chart_datalabels_script_url: "/vendor/chartjs-plugin-datalabels-2.2.0.min.js".into(),
        tailwind_script_url: "/vendor/tailwindcss-browser-4.3.3.js".into(),
    };
    for pair in pairs.chunks(2) {
        let presentation: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&pair[0]).expect("read input"))
                .expect("json");
        let deck = deck_document(&presentation, &opts);
        std::fs::write(&pair[1], &deck.html).expect("write output");
        let slides: Vec<String> = deck
            .slides
            .iter()
            .map(|s| format!("{:?}:{}", s.kind, s.charts.len()))
            .collect();
        println!("{} {} {}", pair[1], deck.html.len(), slides.join(","));
    }
}
