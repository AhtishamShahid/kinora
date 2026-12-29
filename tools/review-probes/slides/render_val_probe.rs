#![allow(clippy::all, clippy::pedantic, clippy::unwrap_used)]
use kinora_render::{Renderer, fonts::FontLibrary, resources::{DirResources, decode_data_url, url_path}};
fn n(d: usize) -> usize { std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(d) }
fn draw(svg: String) {
    let t = std::time::Instant::now();
    std::thread::Builder::new().stack_size(2 << 20).spawn(move || {
        let slide = serde_json::from_value(serde_json::json!({"width":1280,"height":720,"root":0,"nodes":[
          {"tag":"div","rect":{"x":0,"y":0,"w":1280,"h":720},"size":{"w":1280,"h":720},"style":{},"children":[1]},
          {"tag":"svg","parent":0,"rect":{"x":0,"y":0,"w":100,"h":100},"size":{"w":100,"h":100},"content":{"kind":"svg","markup":svg}}]})).unwrap();
        let res = DirResources::new();
        let mut r = Renderer::new(FontLibrary::default(), &res);
        eprintln!("{:?}", r.render_png(&slide, 1.0).map(|b| b.len()).map_err(|e| e.to_string()));
    }).unwrap().join().unwrap();
    eprintln!("probe done in {:?}", t.elapsed());
}
#[test] #[ignore] fn tspans() { let k = n(50_000); draw(format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><text>{}x{}</text></svg>", "<tspan>".repeat(k), "</tspan>".repeat(k))); }
#[test] #[ignore] fn groups() { let k = n(50_000); draw(format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{}<rect width=\"9\" height=\"9\"/>{}</svg>", "<g>".repeat(k), "</g>".repeat(k))); }
#[test] #[ignore] fn data_url() { eprintln!("{:?}", decode_data_url("data:image/svg+xml,<svg>50% \u{2013} x</svg>").map(|b| b.len())); }
#[test] #[ignore] fn path_url() { eprintln!("{:?}", url_path("/static/50%a\u{e9}x.png")); }
