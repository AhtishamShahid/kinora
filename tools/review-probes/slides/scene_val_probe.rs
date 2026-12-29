#![allow(clippy::all, clippy::pedantic, clippy::unwrap_used)]
use std::sync::Arc;
use kinora_scene::html::{AssetEnv, DeckOptions, deck_document};
use kinora_scene::layout::{LayoutOptions, Resources, layout_deck_document, layout_smart_deck_document, smart_request};
use kinora_smart::{Limits, resolve};
use serde_json::{Value, json};
struct R(&'static str);
impl Resources for R {
    fn fetch(&self, u: &str) -> Option<Arc<Vec<u8>>> { (u.starts_with("data:") || u.contains("pic")).then(|| Arc::new(self.0.as_bytes().to_vec())) }
    fn system_font(&self, _: &str) -> Option<Arc<Vec<u8>>> { None }
}
fn n(d: usize) -> usize { std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(d) }
fn on2mb(f: impl FnOnce() + Send + 'static) {
    let t = std::time::Instant::now();
    std::thread::Builder::new().stack_size(2 << 20).spawn(f).unwrap().join().unwrap();
    eprintln!("probe done in {:?}", t.elapsed());
}
fn deck(slide: Value, version: &str) -> String {
    let opts = DeckOptions { assets: AssetEnv::Browser { page_origin: "http://kinora.export".into(), configured_fastapi_url: None },
        chart_script_url: String::new(), chart_datalabels_script_url: String::new(), tailwind_script_url: String::new() };
    deck_document(&json!({"version": version, "title": "t", "slides": [slide]}), &opts).html
}
fn ui(el: Value) {
    on2mb(move || { let h = deck(json!({"index":0,"layout":"x","ui":{"elements":[el]}}), "v2-standard");
        eprintln!("html {} bytes", h.len());
        let r = layout_deck_document(&h, &R("<svg/>"), &LayoutOptions::default());
        eprintln!("slides {} nodes {}", r.snapshot.slides.len(), r.snapshot.slides.first().map_or(0, |s| s.nodes.len())); });
}
fn smart(html: String, pic: &'static str) {
    on2mb(move || {
        let h = deck(json!({"index":0,"layout":"smart","id":"0","html_content":html}), "v2-smart");
        let req = smart_request(&h).unwrap();
        match resolve(&req, &Limits::default()) {
            Ok(r) => { let l = layout_smart_deck_document(&h, &r, &R(pic), &LayoutOptions::default());
                eprintln!("nodes {} gaps {:?}", l.snapshot.slides.first().map_or(0, |s| s.nodes.len()), l.coverage.iter().map(|c| c.gaps.clone()).collect::<Vec<_>>()); }
            Err(e) => eprintln!("resolve {e:?}"),
        }
    });
}
fn css(style: String) { smart(format!("<section class=\"relative\"><div style='{style}'>x</div></section>"), "<svg/>"); }
#[test] #[ignore] fn list_count() { ui(json!({"type":"list-view","position":{"x":0,"y":0},"size":{"width":100,"height":100},"count": n(1_000_000_000_000_000) as f64,"item":{"type":"text","text":"a"}})); }
#[test] #[ignore] fn grid_columns() { ui(json!({"type":"grid-view","position":{"x":0,"y":0},"columns": n(1_000_000_000_000_000) as f64,"children":[{"type":"text","text":"a"}]})); }
#[test] #[ignore] fn grid_rows() { ui(json!({"type":"flex","position":{"x":0,"y":0},"children":[{"type":"grid","rows": n(1_000_000_000_000_000) as f64,"children":[{"type":"text","text":"a"}]}]})); }
#[test] #[ignore] fn grid_span() { ui(json!({"type":"grid","position":{"x":0,"y":0},"size":{"width":100,"height":100},"columns":2,"children":[{"type":"text","text":"a","rowSpan": n(1_000_000_000_000) as f64}]})); }
#[test] #[ignore] fn v2_svg_deep() { ui(json!({"type":"svg","position":{"x":0,"y":0},"size":{"width":100,"height":100},"svg":"<div>".repeat(n(20_000))})); }
#[test] #[ignore] fn md_long() { on2mb(|| { let s = format!("*{}", "a".repeat(n(1_500_000))); eprintln!("{}", kinora_scene::html::chart::markdown_to_plain_chart_text(&s).len()); }); }
#[test] #[ignore] fn md_plain() { on2mb(|| { let s = "a ".repeat(n(600_000)); eprintln!("{}", kinora_scene::html::chart::markdown_to_plain_chart_text(&s).len()); }); }
#[test] #[ignore] fn md_brackets() { on2mb(|| { let s = "*a_".repeat(n(200_000)); eprintln!("{}", kinora_scene::html::chart::markdown_to_plain_chart_text(&s).len()); }); }
#[test] #[ignore] fn img_quote() { smart("<section><img src=\"/pic.svg\"></section>".into(), "<svg width=\u{201c}10\u{201d}>"); }
#[test] #[ignore] fn img_viewbox() { smart("<section><img src=\"/pic.svg\"></section>".into(), "<svg viewBox=\u{201c}0 0 1 1\u{201d}>"); }
#[test] #[ignore] fn gradient() { css("background-image:linear-gradient(red,blue\u{ff09}".into()); }
#[test] #[ignore] fn gradient_open() { css("background-image:linear-gradient(".into()); }
#[test] #[ignore] fn nth_min() { smart("<section><style>p:nth-child(-n-2147483647){color:red}</style><p>a</p></section>".into(), ""); }
#[test] #[ignore] fn nth_big() { smart("<section><style>p:nth-last-of-type(2n-2147483648){color:red}</style><p>a</p></section>".into(), ""); }
#[test] #[ignore] fn mathml() { smart("<section><math><mstyle scriptlevel=\"+\u{e9}\"><mi>x</mi></mstyle></math></section>".into(), ""); }
#[test] #[ignore] fn fill_urls() { smart(format!("<section><svg><rect fill=\"{}\" width=\"5\" height=\"5\"/></svg></section>", "url(#a) ".repeat(n(20_000))), ""); }
#[test] #[ignore] fn angles() { css(format!("transform:{}", "rotate(calc(1deg * 1)) ".repeat(n(20_000)))); }
#[test] #[ignore] fn selector_nest() { let k = n(20_000); smart(format!("<section><style>{}p{}{{color:red}}</style><p>a</p></section>", ":not(".repeat(k), ")".repeat(k)), ""); }
fn v2(svg: String) { ui(json!({"type":"svg","position":{"x":0,"y":0},"size":{"width":100,"height":100},"svg":svg})); }
#[test] #[ignore] fn v2_selector_nest() { let k = n(20_000); v2(format!("<style>{}p{}{{color:red}}</style><p>a</p>", ":not(".repeat(k), ")".repeat(k))); }
#[test] #[ignore] fn v2_siblings() { let k = n(3_000); v2(format!("<style>{}i{{color:red}}</style>{}", "i+".repeat(k), "<i></i>".repeat(k + 2))); }
#[test] #[ignore] fn v2_calc() { let k = n(20_000); v2(format!("<div style=\"transform:translate({}1px{},0);width:9px;height:9px\">x</div>", "calc(1px + ".repeat(k), ")".repeat(k))); }
#[test] #[ignore] fn v2_calc_width() { let k = n(20_000); v2(format!("<div style=\"width:{}1px{};left:{}1px{};height:9px\">x</div>", "calc(1px + ".repeat(k), ")".repeat(k), "calc(1px + ".repeat(k), ")".repeat(k))); }
#[test] #[ignore] fn v2_fill() { v2(format!("<svg><rect fill=\"{}\" width=\"5\" height=\"5\"/></svg>", "url(#a) ".repeat(n(5_000)))); }
#[test] #[ignore] fn v2_g() { v2(format!("<svg>{}<rect width=\"5\" height=\"5\"/></svg>", "<g>".repeat(n(5_000)))); }
#[test] #[ignore] fn v2_mrow() { v2(format!("<math>{}<mi>x</mi></math>", "<mrow>".repeat(n(150)))); }
#[test] #[ignore] fn v2_colspan() { v2("<table><td colspan=99999999999999999999 rowspan=-1>x</table><ol start=9223372036854775807><li>a</ol><div style=\"display:grid;grid-column:span 0/-2147483648;grid-template-areas:'a'\"><p style=\"order:-2147483648;z-index:2147483648;column-count:0\">x</p></div>".into()); }
#[test] #[ignore] fn nested_flex() { let mut e = json!({"type":"text","text":"a"}); for _ in 0..n(50) { e = json!({"type":"flex","children":[e]}); } ui(e); }
#[test] #[ignore] fn nested_container() { let mut e = json!({"type":"flex","children":[{"type":"text","text":"a"}]}); for _ in 0..n(50) { e = json!({"type":"container","child":e}); } ui(e); }
#[test] #[ignore] fn nested_count() { let mut e = json!({"type":"text","text":"a"}); for _ in 0..n(6) { e = json!({"type":"flex","count":10,"item":e}); } ui(e); }
#[test] #[ignore] fn flex_grid_columns() { ui(json!({"type":"flex","position":{"x":0,"y":0},"children":[{"type":"grid","columns": n(1_000_000_000_000_000) as f64,"children":[{"type":"text","text":"a"}]}]})); }
#[test] #[ignore] fn flex_grid_span() { ui(json!({"type":"flex","position":{"x":0,"y":0},"children":[{"type":"grid","columns":2,"children":[{"type":"text","text":"a","rowSpan": n(1_000_000_000_000) as f64}]}]})); }
#[test] #[ignore] fn huge_markdown_title() { ui(json!({"type":"chart","chartType":"bar","position":{"x":0,"y":0},"size":{"width":100,"height":100},"title":"a ".repeat(n(300_000)),"data":[{"label":"a","value":1}]})); }
