//! Snapshot → mapper → writer → `pptx-inspect`, compared with export-core's
//! recorded `pptx-inspect` output. Shared by `tests/html_probes.rs` and
//! `examples/html_probe_compare.rs`.
//!
//! Geometry (`xfrm` x/y/w/h) may differ by up to [`TOLERANCE`] px (the
//! approved tolerance); everything else must be equal, except that a native
//! chart (`graphicFrame`) stands in for export-core's chart picture at the
//! same place (decision `export-native-charts`), and picture names after a
//! chart are compared without their counter.

#![allow(clippy::many_single_char_names)]

#![allow(dead_code)]

use std::io::Cursor;
use std::path::{Path, PathBuf};

use presenton_export::mapper::{MapOptions, map_deck};
use presenton_export::snapshot::DeckSnapshot;
use serde_json::Value;

pub const TOLERANCE: f64 = 0.5;

/// A 1×1 transparent PNG used for every raster request (pictures are
/// stretched, so the pixels do not change the normalised output).
const PLACEHOLDER_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01,
    0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0b, 0x49, 0x44, 0x41,
    0x54, 0x78, 0x9c, 0x63, 0x60, 0x00, 0x02, 0x00, 0x00, 0x05, 0x00, 0x01, 0x7a, 0x5e, 0xab, 0x3f, 0x00, 0x00, 0x00, 0x00,
    0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// Where the recorder's asset-server URLs are served from: (path prefix, directory).
pub struct Roots {
    pub roots: Vec<(String, PathBuf)>,
}

impl Roots {
    fn resolve(&self, url: &str) -> Option<PathBuf> {
        let path = url.split_once("://").map_or(url, |(_, r)| r.split_once('/').map_or("", |(_, p)| p));
        let path = format!("/{}", percent_decode(path.split(['?', '#']).next().unwrap_or("")));
        self.roots
            .iter()
            .filter_map(|(prefix, dir)| path.strip_prefix(prefix.as_str()).map(|rel| dir.join(rel)))
            .find(|p| p.is_file())
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len() + 1
            && let Some(h) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(h, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Map a snapshot and return our normalised `pptx-inspect` JSON.
pub fn ours(snapshot: &Path, roots: &Roots, work: &Path) -> Result<Value, String> {
    let text = std::fs::read_to_string(snapshot).map_err(|e| e.to_string())?;
    let deck: DeckSnapshot = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let mapped = map_deck(&deck, &MapOptions::default());
    if std::env::var_os("HTML_PROBE_RASTERS").is_some() {
        for r in &mapped.rasters {
            eprintln!("raster s{} n{} {:?} unfaded={} {:?}", r.slide, r.node, r.mode, r.unfaded, r.clip);
        }
    }
    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let placeholder = work.join("placeholder.png");
    std::fs::write(&placeholder, PLACEHOLDER_PNG).map_err(|e| e.to_string())?;
    let raster = move |_: &presenton_export::RasterRequest| Some(placeholder.clone());
    let url = |u: &str| roots.resolve(u);
    let out = mapped.write(Cursor::new(Vec::new()), work, &raster, &url).map_err(|e| e.to_string())?;
    let mut v = pptx_inspect::inspect(Cursor::new(out.into_inner())).map_err(|e| e.to_string())?;
    if let Value::Object(m) = &mut v {
        m.remove("parts");
    }
    Ok(v)
}

/// Differences between our output and export-core's (empty when equal).
pub fn diff(ours: &Value, theirs: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let (a, b) = (slides(ours), slides(theirs));
    if a.len() != b.len() {
        out.push(format!("slide count {} != {}", a.len(), b.len()));
    }
    for (k, (sa, sb)) in a.iter().zip(b.iter()).enumerate() {
        for key in ["background", "notes", "layout"] {
            if sa.get(key) != sb.get(key) {
                out.push(format!("s{k}.{key}: {} != {}", short(sa.get(key)), short(sb.get(key))));
            }
        }
        let (ha, hb) = (shapes(sa), shapes(sb));
        let mut chart_seen = false;
        let n = ha.len().max(hb.len());
        for i in 0..n {
            match (ha.get(i), hb.get(i)) {
                (Some(x), Some(y)) => {
                    if x.get("kind").and_then(Value::as_str) == Some("graphicFrame") && y.get("kind").and_then(Value::as_str) == Some("pic") {
                        chart_seen = true;
                        if !xfrm_close(x.get("xfrm"), y.get("xfrm")) {
                            out.push(format!("s{k}#{i} chart xfrm {} != {}", short(x.get("xfrm")), short(y.get("xfrm"))));
                        }
                        continue;
                    }
                    shape_diff(&format!("s{k}#{i}"), x, y, chart_seen, &mut out);
                }
                (Some(x), None) => out.push(format!("s{k}#{i} extra {}", label(x))),
                (None, Some(y)) => out.push(format!("s{k}#{i} missing {}", label(y))),
                (None, None) => {}
            }
        }
    }
    out
}

fn slides(v: &Value) -> Vec<Value> {
    v.get("slides").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn shapes(v: &Value) -> Vec<Value> {
    v.get("shapes").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn label(v: &Value) -> String {
    let name = v.get("name").and_then(Value::as_str).unwrap_or("?");
    let text: String = v
        .pointer("/text/paragraphs")
        .and_then(Value::as_array)
        .map(|ps| {
            ps.iter()
                .flat_map(|p| p.get("runs").and_then(Value::as_array).cloned().unwrap_or_default())
                .filter_map(|r| r.get("t").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    format!("{name} {} {:?}", short(v.get("xfrm")), text.chars().take(40).collect::<String>())
}

fn short(v: Option<&Value>) -> String {
    let s = v.map_or_else(|| "-".to_owned(), Value::to_string);
    if s.len() > 300 { format!("{}…", &s[..s.char_indices().nth(300).map_or(s.len(), |c| c.0)]) } else { s }
}

fn xfrm_close(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (Some(Value::Object(x)), Some(Value::Object(y))) => {
            let keys: std::collections::BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            keys.into_iter().all(|k| match (x.get(k), y.get(k)) {
                (Some(Value::Number(p)), Some(Value::Number(q))) if matches!(k.as_str(), "x" | "y" | "w" | "h") => {
                    (p.as_f64().unwrap_or(0.0) - q.as_f64().unwrap_or(0.0)).abs() <= TOLERANCE + 1e-9
                }
                (p, q) => p == q,
            })
        }
        (a, b) => a == b,
    }
}

fn strip_counter(s: &str) -> String {
    s.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned()
}

fn shape_diff(at: &str, x: &Value, y: &Value, chart_seen: bool, out: &mut Vec<String>) {
    let (Value::Object(a), Value::Object(b)) = (x, y) else {
        if x != y {
            out.push(format!("{at}: {} != {}", short(Some(x)), short(Some(y))));
        }
        return;
    };
    let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    let name = b.get("name").and_then(Value::as_str).unwrap_or("?");
    for k in keys {
        let (p, q) = (a.get(k), b.get(k));
        let equal = match k.as_str() {
            "xfrm" => xfrm_close(p, q),
            "name" if chart_seen => {
                p.and_then(Value::as_str).map(strip_counter) == q.and_then(Value::as_str).map(strip_counter)
            }
            _ => p == q,
        };
        if !equal {
            if k == "text"
                && let (Some(p), Some(q)) = (p, q)
            {
                let mut d = Vec::new();
                deep(&mut d, "text", p, q);
                for line in d.into_iter().take(4) {
                    out.push(format!("{at} [{name}] {line}"));
                }
                continue;
            }
            out.push(format!("{at} [{name}] {k}: ours {} theirs {}", short(p), short(q)));
        }
    }
}

/// Leaf-level differences between two JSON values.
fn deep(out: &mut Vec<String>, path: &str, a: &Value, b: &Value) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let keys: std::collections::BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for k in keys {
                match (x.get(k), y.get(k)) {
                    (Some(p), Some(q)) => deep(out, &format!("{path}.{k}"), p, q),
                    (p, q) => out.push(format!("{path}.{k}: ours {} theirs {}", short(p), short(q))),
                }
            }
        }
        (Value::Array(x), Value::Array(y)) if x.len() == y.len() => {
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                deep(out, &format!("{path}[{i}]"), p, q);
            }
        }
        _ if a != b => out.push(format!("{path}: ours {} theirs {}", short(Some(a)), short(Some(b)))),
        _ => {}
    }
}
