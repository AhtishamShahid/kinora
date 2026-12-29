//! SVG made to end the program, drawn on a thread with the stack that tokio's have.
#![allow(clippy::expect_used)]

use std::time::Duration;

use kinora_render::{Renderer, fonts::FontLibrary, resources::DirResources};
use serde_json::json;

fn drawn(content: &str) -> bool {
    let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 9 9\">{content}</svg>");
    let (send, receive) = std::sync::mpsc::channel();
    let draw = move || {
        let slide = serde_json::from_value(json!({"width": 1280, "height": 720, "root": 0, "nodes": [
            {"tag": "div", "rect": {"x": 0, "y": 0, "w": 1280, "h": 720}, "size": {"w": 1280, "h": 720}, "style": {}, "children": [1]},
            {"tag": "svg", "parent": 0, "rect": {"x": 0, "y": 0, "w": 100, "h": 100}, "size": {"w": 100, "h": 100}, "content": {"kind": "svg", "markup": svg}}
        ]}))
        .expect("slide");
        let resources = DirResources::new();
        send.send(Renderer::new(FontLibrary::default(), &resources).render_png(&slide, 1.0).is_ok())
    };
    std::thread::Builder::new().stack_size(2 << 20).spawn(draw).expect("thread");
    receive.recv_timeout(Duration::from_mins(1)).expect("ends")
}

#[test]
fn deep_elements() {
    for tag in ["g", "g opacity=\".9\"", "svg", "a", "g transform=\"scale(.9)\""] {
        for times in [1, 90, 1_000, 50_000] {
            let end = format!("</{}>", tag.split(' ').next().expect("name")).repeat(times);
            let drawn = drawn(&format!("{}<rect width=\"9\" height=\"9\"/>{end}", format!("<{tag}>").repeat(times)));
            // Too many layers are an error.
            assert!(drawn || tag.contains("opacity"), "{times} {tag}");
        }
    }
    for times in [1, 90, 1_000, 50_000] {
        assert!(drawn(&format!("<text>{}x{}</text>", "<tspan>".repeat(times), "</tspan>".repeat(times))), "{times} tspan");
    }
    assert!(drawn(&"<g>".repeat(50_000)));
}
