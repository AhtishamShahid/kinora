//! The pptx-to-json reader reproduces the recorded black-box outputs exactly.
//!
//! Corpus: `tests/reader/corpus/*.pptx`; goldens: `tests/reader/goldens/*.json`
//! (recorded by `tools/goldens/pptx-to-json/record.mjs`). `READER_ONLY=a,b`
//! limits the decks; `READER_CORPUS` / `READER_GOLDENS` point elsewhere.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest as _, Sha256};

fn dir(var: &str, default: &str) -> PathBuf {
    std::env::var(var).map_or_else(|_| Path::new(env!("CARGO_MANIFEST_DIR")).join(default), PathBuf::from)
}

/// First differing JSON pointer between two values (key order matters).
fn first_diff(a: &Value, b: &Value, path: &str) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let xk: Vec<&String> = x.keys().collect();
            let yk: Vec<&String> = y.keys().collect();
            if xk != yk {
                return Some(format!("{path}: keys {xk:?} != {yk:?}"));
            }
            x.iter().find_map(|(k, v)| first_diff(v, &y[k], &format!("{path}/{k}")))
        }
        (Value::Array(x), Value::Array(y)) => {
            if x.len() != y.len() {
                return Some(format!("{path}: length {} != {}", x.len(), y.len()));
            }
            x.iter().zip(y).enumerate().find_map(|(i, (v, w))| first_diff(v, w, &format!("{path}/{i}")))
        }
        _ if a == b => None,
        _ => Some(format!("{path}: {a} != {b}")),
    }
}

fn element_at<'a>(v: &'a Value, pointer: &str) -> Option<&'a Value> {
    // .../layouts/N/elements/M
    let parts: Vec<&str> = pointer.split('/').collect();
    let i = parts.iter().position(|p| *p == "elements")?;
    v.pointer(&parts[..(i + 2).min(parts.len())].join("/"))
}

#[test]
fn corpus_matches_goldens() {
    let corpus = dir("READER_CORPUS", "tests/reader/corpus");
    let goldens = dir("READER_GOLDENS", "tests/reader/goldens");
    let only: Vec<String> = std::env::var("READER_ONLY").map(|s| s.split(',').filter(|x| !x.is_empty()).map(str::to_owned).collect()).unwrap_or_default();
    let mut names: Vec<PathBuf> = std::fs::read_dir(&goldens).expect("goldens dir").flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    names.sort();
    let mut failures = Vec::new();
    let mut checked = 0;
    for g in names {
        let name = g.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if !only.is_empty() && !only.contains(&name) {
            continue;
        }
        checked += 1;
        let golden: Value = serde_json::from_slice(&std::fs::read(&g).expect("golden")).expect("golden json");
        let file = std::fs::File::open(corpus.join(format!("{name}.pptx"))).expect("corpus deck");
        let conv = match presenton_pptx::reader::convert(std::io::BufReader::new(file)) {
            Ok(c) => c,
            Err(e) => {
                failures.push(format!("{name}: conversion failed: {e}"));
                continue;
            }
        };
        if let Ok(dump) = std::env::var("READER_DUMP") {
            let d = Path::new(&dump).join(&name);
            std::fs::create_dir_all(d.join("images")).ok();
            std::fs::create_dir_all(d.join("fonts")).ok();
            for (rel, data) in &conv.files {
                std::fs::write(d.join(rel), data).ok();
            }
            std::fs::write(d.join("presentation.json"), conv.json_text()).ok();
        }
        let expected = &golden["presentation"];
        // Key order and number formatting: compare the serialised documents.
        let want = serde_json::to_string_pretty(expected).expect("ser") + "\n";
        if conv.json_text() != want {
            let d = first_diff(&conv.document, expected, "").unwrap_or_else(|| "formatting".into());
            let ours = element_at(&conv.document, &d).map(Value::to_string).unwrap_or_default();
            let theirs = element_at(expected, &d).map(Value::to_string).unwrap_or_default();
            failures.push(format!("{name}: {d}\n   ours:   {}\n   theirs: {}", trunc(&ours), trunc(&theirs)));
        }
        let files = golden["files"].as_object().cloned().unwrap_or_default();
        let ours: Vec<&String> = conv.files.keys().collect();
        let theirs: Vec<&String> = files.keys().collect();
        if ours != theirs {
            failures.push(format!("{name}: files {ours:?} != {theirs:?}"));
            continue;
        }
        for (rel, data) in &conv.files {
            let want = &files[rel];
            let sha = Sha256::digest(data).iter().fold(String::new(), |mut s, b| {
                let _ = write!(s, "{b:02x}");
                s
            });
            if want["sha256"].as_str() != Some(sha.as_str()) {
                let detail = want["text"].as_str().map(|t| format!("\n   ours:   {}\n   theirs: {}", trunc(&String::from_utf8_lossy(data)), trunc(t))).unwrap_or_default();
                failures.push(format!("{name}: {rel} differs{detail}"));
            }
        }
    }
    assert!(checked > 0, "no goldens checked");
    assert!(failures.is_empty(), "{} of {checked} decks differ:\n{}", failures.len(), failures.join("\n"));
}

fn trunc(s: &str) -> String {
    if s.chars().count() > 1500 { s.chars().take(1500).collect::<String>() + "..." } else { s.to_owned() }
}
