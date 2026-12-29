//! Slides made to end the program or to keep it busy for ever, laid out on a thread with the stack
//! that tokio's have.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use kinora_scene::html::{AssetEnv, DeckOptions, deck_document};
use kinora_scene::layout::{LayoutOptions, Resources, layout_deck_document, layout_smart_deck_document, smart_request};
use kinora_smart::{Limits, resolve};
use serde_json::{Value, json};

/// Every picture is this one.
struct Picture(String);

impl Resources for Picture {
    fn fetch(&self, _: &str) -> Option<Arc<Vec<u8>>> {
        Some(Arc::new(self.0.clone().into_bytes()))
    }
    fn system_font(&self, _: &str) -> Option<Arc<Vec<u8>>> {
        None
    }
}

/// What `work` returns, if it does within a minute (debug builds are slow).
fn finishes<T: Send + 'static>(what: &str, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::Builder::new().stack_size(2 << 20).spawn(move || send.send(work())).expect("thread");
    receive.recv_timeout(Duration::from_mins(1)).unwrap_or_else(|e| panic!("{}: {e}", what.chars().take(200).collect::<String>()))
}

fn deck(slide: &Value, version: &str) -> String {
    let options = DeckOptions {
        assets: AssetEnv::Browser { page_origin: "http://kinora.export".into(), configured_fastapi_url: None },
        chart_script_url: String::new(),
        chart_datalabels_script_url: String::new(),
        tailwind_script_url: String::new(),
    };
    deck_document(&json!({"version": version, "title": "t", "slides": [slide]}), &options).html
}

/// The number of nodes of a template slide.
fn standard(element: &Value) -> usize {
    let html = deck(&json!({"index": 0, "layout": "x", "ui": {"elements": [element]}}), "v2-standard");
    let laid_out = layout_deck_document(&html, &Picture("<svg/>".into()), &LayoutOptions::default());
    laid_out.snapshot.slides.first().map_or(0, |s| s.nodes.len())
}

/// The number of nodes of a Smart slide.
fn smart(html: &str, picture: &str) -> usize {
    let html = deck(&json!({"index": 0, "layout": "smart", "id": "0", "html_content": html}), "v2-smart");
    let request = smart_request(&html).expect("request");
    let Ok(resolved) = resolve(&request, &Limits::default()) else { return 0 };
    let laid_out = layout_smart_deck_document(&html, &resolved, &Picture(picture.to_owned()), &LayoutOptions::default());
    laid_out.snapshot.slides.first().map_or(0, |s| s.nodes.len())
}

fn smart_finishes(html: String) -> usize {
    finishes(&html.clone(), move || smart(&html, "<svg/>"))
}

#[test]
fn values_repeated_or_nested() {
    const N: usize = 5_000;
    let nested = |open: &str, inner: &str| format!("{}{inner}{}", open.repeat(N), ")".repeat(N));
    for html in [
        format!("<section><svg><rect fill=\"{}\" width=\"5\" height=\"5\"/></svg></section>", "url(#a) ".repeat(N)),
        format!("<section><div style=\"transform:{}\">x</div></section>", "rotate(calc(1deg * 1)) ".repeat(N)),
        format!("<section><style>{}{{color:red}}</style><p>a</p></section>", nested(":not(", "p")),
        format!("<section><div style=\"transform:translate({},0);width:{}\">x</div></section>", nested("calc(1px + ", "1px"), nested("calc(1px + ", "1px")),
        format!("<section><style>{}i{{color:red}}</style>{}</section>", "i+".repeat(500), "<i></i>".repeat(502)),
        format!("<section><div style=\"--a:{};width:var(--a)\">x</div></section>", nested("var(--b,", "1px")),
        format!("<section><div style=\"background:{}\">x</div></section>", nested("color-mix(in srgb, red, ", "blue")),
        format!("<section><style>{}p{{color:red}}{}</style><p>a</p></section>", "@media all{".repeat(N), "}".repeat(N)),
        format!("<section><style>{}p{{color:red}}{}</style><p>a</p></section>", "p{&:is(".repeat(N), ")}".repeat(N)),
    ] {
        assert!(smart_finishes(html.clone()) > 0);
        both_finish(&html);
    }
}

fn picture(svg: &str) -> Value {
    json!({"type": "svg", "position": {"x": 0, "y": 0}, "size": {"width": 100, "height": 100}, "svg": svg})
}

/// The number of nodes of a template slide with `svg` in it; a Smart slide with it is laid out too.
fn both_finish(svg: &str) -> usize {
    smart_finishes(format!("<section>{svg}</section>"));
    let element = picture(svg);
    finishes(svg, move || standard(&element))
}

#[test]
fn deep_elements() {
    for (open, close) in [
        ("<div>", "</div>"),
        ("<div class=\"flex w-full h-full\" style=\"display:flex;width:100%;height:100%\">", "</div>"),
        ("<div style=\"display:grid;position:absolute;inset:0\">", "</div>"),
        ("<span>", "</span>"),
        ("<svg><g>", "</g></svg>"),
        ("<table><tr><td>", "</td></tr></table>"),
        ("<ul><li>", "</li></ul>"),
        ("<math><mrow>", "</mrow></math>"),
        ("<b><style>a{}</style>", ""),
    ] {
        for times in [90, 1_000] {
            assert!(both_finish(&format!("{}x{}", open.repeat(times), close.repeat(times))) > 0, "{open}");
        }
    }
    assert!(both_finish(&"<i></i>".repeat(5_000)) > 5_000);
}

#[test]
fn nested_and_repeated_items() {
    let text = || json!({"type": "text", "text": "a"});
    let mut elements = Vec::new();
    for kind in ["flex", "grid"] {
        let (mut nested, mut repeated) = (text(), text());
        for _ in 0..50 {
            nested = json!({"type": kind, "children": [nested]});
        }
        for _ in 0..6 {
            repeated = json!({"type": kind, "count": 10, "item": repeated});
        }
        elements.extend([nested, repeated]);
        for n in [1e15, 1e300] {
            elements.push(json!({"type": kind, "count": n, "item": text(), "columns": 3}));
            for sizes in [json!({"columns": n}), json!({"rows": n}), json!({"columns": n, "rows": n})] {
                let mut grid = sizes.as_object().cloned().expect("sizes");
                grid.insert("type".into(), kind.into());
                grid.insert("children".into(), json!([text(), {"type": "text", "text": "b", "rowSpan": n, "columnSpan": n}, text()]));
                elements.push(Value::Object(grid));
            }
        }
    }
    elements.push(json!({"type": "table", "rows": [vec!["a"; 20_000], ["b"], ["c"], ["d"]]}));
    let mut boxes = json!({"type": "flex", "children": [text()]});
    for _ in 0..50 {
        boxes = json!({"type": "container", "child": boxes});
    }
    elements.push(boxes);
    for element in elements {
        for element in [element.clone(), json!({"type": "flex", "children": [element]})] {
            let what = element.to_string();
            let nodes = finishes(&what, move || {
                let mut element = element;
                element["position"] = json!({"x": 0, "y": 0});
                standard(&element)
            });
            assert!(nodes > 0 && nodes < 100_000, "{nodes} nodes: {}", what.chars().take(200).collect::<String>());
        }
    }
}

/// Slides that together use most of what CSS, SVG and MathML allow.
const SAMPLES: [&str; 5] = [
    "<section><style>p:nth-child(-2n+1):not(.a, #b)>i[title~=\"x\"]::before{content:\"\\201c\" counter(c)}@media (min-width:1px){p{color:red!important}}\
     @supports (display:grid){p{margin:0}}</style><p class=\"b\">a &amp; &#233; &hellip;<i title=\"x\">b</i></p></section>",
    "<section><div style=\"--v:3px;background:linear-gradient(to top left,red 10%,rgb(1 2 3/50%)),url('a.png') center/cover;transform:rotate(calc(90deg * -1)) translate(-50%,calc(1px + 2em));\
     width:clamp(1px,min(5vw,var(--v,2px)),9rem);color:color-mix(in oklab,oklch(0.5 0.1 20/.5),#12345678 30%);box-shadow:0 1px 2px #000\">x</div></section>",
    "<section><div style=\"display:grid;grid-template:'a b' 1fr/minmax(1px,1fr) repeat(2,auto);grid-column:span 2/-1;filter:blur(2px) brightness(1.5);clip-path:path('M0 0L1 1');\
     font:italic 700 12px/1.5 'Inter',serif;border:1px solid hsl(20deg 10% 20%);-webkit-mask-image:radial-gradient(circle at 50% 50%,#000,transparent)\">x</div></section>",
    "<section><svg viewBox=\"0 0 9 9\" width=\"9\"><path d=\"M0 0L1 1a1 1 0 0 1 2-3z\" fill=\"url(#g)\" transform=\"translate(1,2) scale(.5)\"/>\
     <text x=\"1\"><tspan dy=\"1em\">a</tspan></text></svg><img src=\"/a.svg\" style=\"object-fit:cover\"></section>",
    "<section><math><mstyle scriptlevel=\"+1\" mathsize=\"1.5em\"><mfrac linethickness=\"1px\"><mi mathvariant=\"normal\">x</mi><mo lspace=\"1em\" stretchy=\"true\">+</mo></mfrac>\
     <mpadded width=\"+1em\"><mn>1</mn></mpadded></mstyle></math><table><td colspan=\"2\" rowspan=\"0\">x</td></table></section>",
];

#[test]
fn a_wide_character_anywhere() {
    let picture = "<svg width=\"10px\" height='5' viewBox=\"0 0 1 1\"><path d=\"M0 0\"/></svg>";
    let mut inputs: Vec<(String, String)> = (0..picture.len()).map(|at| (SAMPLES[3].to_owned(), odd(picture, at))).collect();
    for sample in SAMPLES {
        inputs.extend((0..sample.len()).map(|at| (odd(sample, at), picture.to_owned())));
    }
    let next = Arc::new(std::sync::Mutex::new(inputs));
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let next = Arc::clone(&next);
            std::thread::spawn(move || {
                let mut failed = Vec::new();
                loop {
                    let Some((html, picture)) = next.lock().expect("inputs").pop() else { return failed };
                    if std::panic::catch_unwind(|| smart(&html, &picture)).is_err() {
                        failed.push((html, picture));
                    }
                }
            })
        })
        .collect();
    let failed: Vec<_> = workers.into_iter().flat_map(|w| w.join().expect("worker")).collect();
    assert!(failed.is_empty(), "{} fail, such as {:#?}", failed.len(), &failed[..failed.len().min(5)]);
}

/// `text` with a character of three bytes in place of the one at `at`.
fn odd(text: &str, at: usize) -> String {
    format!("{}\u{ff09}{}", &text[..at], &text[at + 1..])
}

#[test]
fn numbers_at_their_limits() {
    for html in [
        "<style>p:nth-child(-n-2147483647){color:red}p:nth-last-of-type(2n-2147483648){color:red}p:nth-child(-2147483648n+2147483647){color:red}</style><p>a</p>",
        "<table><td colspan=99999999999999999999 rowspan=-1>x</table><ol start=9223372036854775807><li>a</ol>",
        "<div style=\"display:grid;grid-column:span 0/-2147483648;grid-template-areas:'a'\"><p style=\"order:-2147483648;z-index:2147483648;column-count:0\">x</p></div>",
        "<div style=\"display:grid;grid-column:span 2147483647;grid-template-columns:repeat(2147483647,1px)\"><p style=\"grid-row:2147483647\">x</p></div>",
        "<div style=\"background-image:linear-gradient(\">x</div>",
        "<div style=\"background:linear-gradient(red,blue\u{ff09}\">x</div>",
    ] {
        assert!(smart_finishes(format!("<section>{html}</section>")) > 0, "{html}");
        both_finish(html);
    }
}
