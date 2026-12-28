//! Native layout of deck documents into `BoxSnapshot` JSON (the browser-free counterpart of
//! `tools/scene-layout/browser-snapshot.mjs`).
//!
//! ```text
//! cargo run --release -p presenton-scene --example layout-snapshot -- \
//!     --upstream <upstream src> --templates <templates dir> --in <dir of NAME.html> --out <dir>
//! ```
//!
//! Resources are served from the same directories the browser oracle routes
//! `http://presenton.export/...` to; system fonts come from `/usr/share/fonts`
//! (`--fonts` names another directory).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use presenton_render::{FontLibrary, Renderer};
use presenton_scene::layout::{LayoutOptions, Resources, layout_deck_document, layout_smart_deck_document, smart_request};

struct Fs {
    routes: Vec<(String, PathBuf)>,
    fonts: HashMap<String, PathBuf>,
}

fn index_fonts(dir: &Path, out: &mut HashMap<String, PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            index_fonts(&p, out);
        } else if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
            out.entry(n.to_owned()).or_insert(p);
        }
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Resources for Fs {
    fn fetch(&self, url: &str) -> Option<Arc<Vec<u8>>> {
        let path = url.strip_prefix("http://presenton.export")?;
        let path = path.split(['?', '#']).next()?;
        let path = percent_decode(path);
        for (prefix, dir) in &self.routes {
            if let Some(rest) = path.strip_prefix(prefix.as_str()) {
                if rest.contains("..") {
                    return None;
                }
                return std::fs::read(dir.join(rest)).ok().map(Arc::new);
            }
        }
        None
    }

    fn system_font(&self, file: &str) -> Option<Arc<Vec<u8>>> {
        std::fs::read(self.fonts.get(file)?).ok().map(Arc::new)
    }
}

impl presenton_render::Resources for Fs {
    fn fetch(&self, url: &str) -> Option<Vec<u8>> {
        let absolute = if url.starts_with('/') { format!("http://presenton.export{url}") } else { url.to_owned() };
        Resources::fetch(self, &absolute).map(|b| b.as_ref().clone())
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let get = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let upstream = PathBuf::from(get("--upstream").expect("--upstream"));
    let templates = PathBuf::from(get("--templates").expect("--templates"));
    let input = PathBuf::from(get("--in").expect("--in"));
    let out = PathBuf::from(get("--out").expect("--out"));
    let only: Option<Vec<String>> = get("--only").map(|s| s.split(',').map(str::to_owned).collect());
    std::fs::create_dir_all(&out).expect("out dir");
    let mut fonts = HashMap::new();
    index_fonts(Path::new(&get("--fonts").unwrap_or_else(|| "/usr/share/fonts".into())), &mut fonts);
    let fs = Fs {
        routes: vec![
            ("/app_data/templates/".into(), templates),
            ("/static/".into(), upstream.join("servers/fastapi/static")),
            ("/vendor/".into(), upstream.join("servers/nextjs/public/vendor")),
            ("/".into(), upstream.join("servers/nextjs/public")),
        ],
        fonts,
    };
    let mut names: Vec<PathBuf> = std::fs::read_dir(&input)
        .expect("in dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "html"))
        .collect();
    names.sort();
    for p in names {
        let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_owned();
        if only.as_ref().is_some_and(|o| !o.contains(&name)) {
            continue;
        }
        let html = std::fs::read_to_string(&p).expect("read deck");
        let t = Instant::now();
        let opts = LayoutOptions::default();
        let r = match smart_request(&html) {
            // Smart slides: classes and scripts resolved in this process.
            Some(request) => {
                let mut library = FontLibrary::with_default_chain(&[]);
                library.add_css(&html);
                let mut renderer = Renderer::new(library, &fs);
                #[allow(clippy::cast_possible_truncation)]
                let mut measure = |q: &presenton_smart::Question| Some(f64::from(renderer.text_width(&q.text, &q.family, q.size as f32, q.weight as f32, q.italic)));
                let smart = presenton_smart::resolve_measured(&request, &presenton_smart::Limits::default(), &mut measure).expect("Smart slides");
                layout_smart_deck_document(&html, &smart, &fs, &opts)
            }
            None => layout_deck_document(&html, &fs, &opts),
        };
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let gaps: Vec<String> = r.coverage.iter().filter(|c| !c.gaps.is_empty()).map(|c| format!("{}:{:?}", c.position, c.gaps)).collect();
        eprintln!("{name}: {} slides, {ms:.0} ms, gaps {gaps:?}", r.snapshot.slides.len());
        std::fs::write(out.join(format!("{name}.json")), serde_json::to_vec(&r.snapshot).expect("json")).expect("write");
    }
}
