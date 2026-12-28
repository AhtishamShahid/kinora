//! Smart slides through the native layout: the resolved style sheet takes effect, and markup
//! that would hurt the process leaves its slide to the browser.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use presenton_scene::html::{AssetEnv, DeckOptions, deck_document};
use presenton_scene::layout::{Gap, LayoutOptions, LayoutResult, Resources, layout_smart_deck_document, smart_request};
use presenton_smart::{Limits, resolve};
use serde_json::json;

struct Fonts;

impl Resources for Fonts {
    fn fetch(&self, _url: &str) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn system_font(&self, _file: &str) -> Option<Arc<Vec<u8>>> {
        None
    }
}

fn lay_out(slides: &[&str]) -> LayoutResult {
    let opts = DeckOptions {
        assets: AssetEnv::Browser { page_origin: "http://presenton.export".into(), configured_fastapi_url: None },
        chart_script_url: String::new(),
        chart_datalabels_script_url: String::new(),
        tailwind_script_url: String::new(),
    };
    let slides: Vec<_> = slides.iter().enumerate().map(|(i, h)| json!({ "index": i, "layout": "smart", "id": i.to_string(), "html_content": h })).collect();
    let html = deck_document(&json!({ "version": "v2-smart", "title": "t", "slides": slides }), &opts).html;
    let request = smart_request(&html).expect("Smart slides");
    let resolved = resolve(&request, &Limits::default()).expect("resolved");
    layout_smart_deck_document(&html, &resolved, &Fonts, &LayoutOptions::default())
}

fn gaps(r: &LayoutResult) -> Vec<bool> {
    r.coverage.iter().map(|c| c.gaps.iter().any(|g| matches!(g, Gap::SmartScript | Gap::TooLarge))).collect()
}

#[test]
fn styles_and_scripts() {
    let r = lay_out(&[
        "<section class=\"relative h-[720px] w-[1280px]\"><div id=\"a\" class=\"absolute left-1/2 top-4 h-10 w-40 -translate-x-1/2 rounded-full bg-sky-400/50 px-4\"></div>\
         <canvas id=\"c\" width=\"400\" height=\"200\"></canvas>\
         <script>new Chart(document.getElementById('c'), {type:'bar', data:{labels:['a'], datasets:[{data:[1]}]}, options:{responsive:false}})</script></section>",
        "<section><script>document.body.innerHTML = 'x'</script></section>",
    ]);
    assert_eq!(gaps(&r), [false, true]);
    assert!(r.coverage.iter().all(|c| c.gaps.contains(&Gap::Smart)));
    let find = |tag: &str, id: &str| r.snapshot.slides[0].nodes.iter().find(|n| n.tag == tag && n.attrs.get("id").is_some_and(|v| v == id)).expect("node");
    let a = find("div", "a");
    assert_eq!((a.size.w, a.size.h), (160.0, 40.0));
    assert_eq!(a.style("background-color"), "oklab(0.746 -0.0970448 -0.12721 / 0.5)");
    assert!(a.style("translate").starts_with("-50%"));
    assert_eq!(a.style("border-top-left-radius"), "3.35544e+07px");
    let chart = serde_json::to_value(find("canvas", "c")).expect("json");
    assert!(chart["content"]["chart"]["drawing"]["ops"].as_array().is_some_and(|ops| !ops.is_empty()));
}

/// Runs on a small stack, like tokio's blocking threads.
#[test]
fn hostile_markup() {
    let doubling: Vec<String> = (0..60).map(|i| format!("--a{i}:var(--a{0}) var(--a{0})", i + 1)).collect();
    let nested = |style: &str| format!("<div style=\"{style}\"><i>a</i>").repeat(58) + "x";
    let mut cases = vec![
        ("deep", "<div>".repeat(20_000), true),
        ("nested blocks", "<div>".repeat(55) + "x", false),
        ("tracks", "<div style=\"display:grid;grid-template-columns:repeat(1000000000,1fr)\"><p>a</p></div>".into(), false),
        ("lines", "<div style=\"display:grid\"><p style=\"grid-row:2000000000 / span 2000000000\">a</p></div>".into(), false),
        ("column", "<div style=\"display:grid;grid-template-columns:1fr 1fr\"><p style=\"grid-column-start:5\">a</p></div>".into(), false),
        ("text", "word ".repeat(100_000), true),
        ("bytes", "<p style=\"color:#\u{e9}\u{e9}\u{e9};width:\u{e9}px;transform:rotate(\u{e9})\" class=\"\u{e9}\">x</p>".into(), false),
        ("numbers", "<p style=\"width:calc(1px / 0);height:1e38px;font-size:1e30px;border:1e30px solid\">x</p>".into(), false),
        ("variables", format!("<p style=\"{};color:var(--a0)\">x</p>", doubling.join(";")), false),
        ("spans", format!("<table>{}</table>", "<tr>".to_owned() + &"<td colspan=1000 rowspan=65534>x".repeat(50)), false),
        ("columns", format!("<div style=\"column-count:1000000;column-width:0;height:1px\">{}</div>", "word ".repeat(2000)), false),
        ("floats", "<i style=\"float:left;width:7px;height:9px\">a</i> w ".repeat(3000), false),
        ("selectors", format!("<style>{0}b,{1}b{{color:red}}</style>{2}", "i~".repeat(12), "div ".repeat(12), "<i></i>".repeat(1500) + &"<div>".repeat(50) + "<b>x"), false),
        ("lengths", "<table style=\"width:1e30px;border-spacing:1e30px\"><tr><td style=\"padding:1e30px;writing-mode:vertical-rl\">a</table>".into(), false),
        ("list", "<ol start=\"-99999999999\" reversed>".to_owned() + &"<li value=\"2147483647\">x".repeat(500), false),
    ];
    for style in [
        "display:flex",
        "display:flex;flex-direction:column;flex:1",
        "display:grid;grid-template-columns:auto 1fr",
        "display:table",
        "display:inline-block",
        "display:inline",
        "float:left",
        "columns:2",
        "position:absolute;inset:0",
        "writing-mode:vertical-rl",
        "transform:rotate(1deg)",
    ] {
        cases.push((style, nested(style), false));
    }
    let run = move || {
        for (name, markup, browser) in cases {
            let started = Instant::now();
            let r = lay_out(&[&markup]);
            assert_eq!(gaps(&r), [browser], "{name}");
            assert!(started.elapsed() < Duration::from_secs(20), "{name}: {:?}", started.elapsed());
        }
    };
    std::thread::Builder::new().stack_size(2 << 20).spawn(run).expect("thread").join().expect("no panic");
}
