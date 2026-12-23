//! Differential-testing driver: renders `[{ui, fonts?, fragment?}]` cases with this crate and
//! writes `[{html}]` (the same shape as `tools/scene/reference.mjs render`).
//!
//! `cargo run -p presenton-scene --example scene-render -- <cases.json> <out.json>`

use presenton_scene::html::{
    RenderOptions, template_v2_ui_to_html, template_v2_ui_to_html_fragment,
};
use serde_json::{Value, json};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, cases, out] = args.as_slice() else {
        eprintln!("usage: scene-render <cases.json> <out.json>");
        std::process::exit(2);
    };
    let cases: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(cases).expect("read cases"))
            .expect("parse cases");
    let results: Vec<Value> = cases
        .iter()
        .map(|case| {
            let opts = RenderOptions {
                fonts: case.get("fonts"),
                ..RenderOptions::default()
            };
            let ui = case.get("ui").unwrap_or(&Value::Null);
            let html = if case.get("fragment").and_then(Value::as_bool) == Some(true) {
                template_v2_ui_to_html_fragment(ui, &opts)
            } else {
                template_v2_ui_to_html(ui, &opts)
            };
            json!({ "html": html })
        })
        .collect();
    std::fs::write(out, serde_json::to_string(&results).expect("json")).expect("write");
}
