//! `deck_document` structure checks (the pixel comparison against upstream's `/pdf-maker`
//! page is `tools/scene/compare-deck.mjs`).

use presenton_scene::html::{AssetEnv, DeckOptions, DeckSlideKind, deck_document, host_css};
use serde_json::{Value, json};

fn opts() -> DeckOptions {
    DeckOptions {
        assets: AssetEnv::Browser {
            page_origin: "http://127.0.0.1:5001".into(),
            configured_fastapi_url: None,
        },
        chart_script_url: "/vendor/chart.js".into(),
        chart_datalabels_script_url: "/vendor/datalabels.js".into(),
        tailwind_script_url: "/vendor/tailwind.js".into(),
    }
}

fn text_ui(text: &str) -> Value {
    json!({ "elements": [{ "type": "text", "position": { "x": 10, "y": 10 }, "size": { "width": 300, "height": 40 }, "text": text }] })
}

fn chart_ui() -> Value {
    json!({ "elements": [{ "type": "chart", "id": "c1", "position": { "x": 0, "y": 0 }, "size": { "width": 400, "height": 300 },
        "chart_type": "bar", "categories": ["A", "B"], "series": [{ "name": "S", "values": [1, 2] }] }] })
}

#[test]
fn page_contract() {
    let presentation = json!({
        "version": "v2-standard",
        "title": "Deck <1>",
        "fonts": { "Inter": "/app_data/fonts/Inter.ttf" },
        "theme": { "colors": { "primary": "ABCDEF" }, "fonts": { "textFont": { "name": "Lora", "url": "/app_data/fonts/Lora.ttf" } } },
        "slides": [
            { "index": 0, "layout": "a", "layout_group": "g", "speaker_note": "say \"hi\" & <go>", "ui": text_ui("Hello") },
            { "index": 1, "layout": "smart", "id": "abc", "html_content": "  <p>x</p><script>1</script> " },
            { "index": 2, "layout": "blank", "ui": {} },
            { "index": 3, "layout": "c", "ui": chart_ui(), "speaker_note": null },
        ],
    });
    let deck = deck_document(&presentation, &opts());
    let html = &deck.html;
    assert!(html.starts_with("<!DOCTYPE html><html lang=\"en\" dir=\"ltr\">"));
    assert!(html.contains("<title>Deck &lt;1&gt;</title>"));
    assert!(html.contains(host_css()));
    assert!(html.contains("<body class=\"antialiased\"><div class=\"m-0 flex flex-col overflow-visible p-0\"><div id=\"presentation-slides-wrapper\" dir=\"ltr\""));
    assert!(html.contains("--primary-color: #abcdef; --background-color: #ffffff;"));
    assert!(
        html.contains("font-family: &quot;Lora&quot;; --heading-font-family: &quot;Lora&quot;")
    );
    assert!(
        html.contains("<style data-local-font-family=\"Inter\" data-font-source=\"template\">")
    );
    assert!(html.contains("<style data-local-font-family=\"Lora\" data-font-source=\"template\">"));
    assert!(html.contains("<div id=\"slide-0\" data-speaker-note=\"say &quot;hi&quot; &amp; &lt;go&gt;\" class=\"main-slide relative flex items-center justify-center\"><div data-layout=\"a\" data-group=\"g\" class=\"slide-export-inner group font-syne\">"));
    assert!(html.contains("<div id=\"slide-3\" data-speaker-note=\"\""));
    assert!(html.contains("data-smart-slide-instance=\"pdf-smart-abc\""));
    // Smart HTML is injected at runtime (scripts inert), never parsed as page markup.
    assert!(!html.contains("<p>x</p><script>1</script>"));
    assert!(html.contains(
        "\"html\":\"\\u003cp\\u003ex\\u003c/p\\u003e\\u003cscript\\u003e1\\u003c/script\\u003e\""
    ));
    assert!(html.contains("\"tailwind\":\"/vendor/tailwind.js\""));
    assert!(html.contains("data-template-v2-konva-surface"));
    assert!(
        !html.contains("data-presenton-katex"),
        "no KaTeX runtime without math"
    );
    let kinds: Vec<DeckSlideKind> = deck.slides.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            DeckSlideKind::TemplateV2,
            DeckSlideKind::Smart,
            DeckSlideKind::Other,
            DeckSlideKind::TemplateV2
        ]
    );
    assert_eq!(deck.slides[0].speaker_note, "say \"hi\" & <go>");
    assert_eq!(deck.slides[3].index, Some(3));
    assert_eq!(deck.slides[3].charts.len(), 1);
    assert_eq!(deck.slides[3].charts[0].element_id.as_deref(), Some("c1"));
    assert!(html.contains("data-presenton-chart"));
}

#[test]
fn no_theme_no_tailwind_math_runtime() {
    let presentation = json!({
        "version": "v2-standard",
        "theme": { "colors": { "primary": "not-a-color" } },
        "slides": [{ "index": 0, "layout": "a", "ui": { "elements": [{ "type": "text", "position": { "x": 0, "y": 0 },
            "size": { "width": 300, "height": 60 }, "runs": [{ "type": "latex", "latex": "x^2" }] }] } }],
    });
    let deck = deck_document(&presentation, &opts());
    assert!(
        deck.html.contains(
            "class=\"relative m-0 flex w-full flex-col items-start overflow-visible p-0\">"
        )
    );
    assert!(!deck.html.contains("--primary-color"));
    assert!(deck.html.contains("\"tailwind\":null"));
    assert!(deck.html.contains("data-presenton-math=\"true\""));
    assert!(deck.html.contains("<script data-presenton-katex=\"true\">"));
}

#[test]
fn empty_presentation() {
    let deck = deck_document(&json!({}), &opts());
    assert!(deck.slides.is_empty());
    assert!(deck.html.contains("presentation-slides-wrapper"));
}
