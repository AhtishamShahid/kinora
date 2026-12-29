//! Golden tests: every export-core probe in `goldens/pptx/probes` must
//! normalise (via `pptx-inspect`) to the same JSON when written by this crate,
//! and every generated package must be structurally sound.

#![allow(clippy::unwrap_used)]

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use kinora_pptx::{Options, Presentation, model::PictureSource};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Probe inputs reference the upstream `static/` assets by absolute path; the
/// ones the probes use are vendored in `goldens/pptx/assets`.
fn resolve(p: &PictureSource) -> Option<PathBuf> {
    let path = kinora_pptx::resolve_local(p)?;
    let s = path.to_string_lossy();
    match s.split_once("/static/") {
        Some((_, rest)) => Some(repo().join("goldens/pptx/assets").join(rest)),
        None => Some(path),
    }
}

fn write(input: &Path) -> Vec<u8> {
    let deck: Presentation =
        serde_json::from_str(&std::fs::read_to_string(input).unwrap()).unwrap();
    let opts = Options {
        resolve_picture: Some(&resolve),
        ..Options::default()
    };
    kinora_pptx::write_with(&deck, Cursor::new(Vec::new()), &opts)
        .unwrap()
        .into_inner()
}

fn probes() -> Vec<(String, PathBuf)> {
    let dir = repo().join("goldens/pptx/probes");
    let mut v: Vec<(String, PathBuf)> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| {
            let p = e.unwrap().path();
            let name = p
                .file_name()?
                .to_str()?
                .strip_suffix(".input.json")?
                .to_owned();
            Some((name, p))
        })
        .collect();
    v.sort();
    v
}

#[test]
fn probes_match_goldens() {
    let out_dir = std::env::var_os("PPTX_PROBE_OUT").map(PathBuf::from);
    let mut failed = Vec::new();
    let all = probes();
    assert!(all.len() >= 99, "probe corpus missing");
    for (name, input) in &all {
        let bytes = write(input);
        if let Some(d) = &out_dir {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join(format!("{name}.pptx")), &bytes).unwrap();
        }
        let mut got = pptx_inspect::inspect(Cursor::new(&bytes)).unwrap();
        got.as_object_mut().unwrap().remove("parts");
        let golden_path = input.with_file_name(format!("{name}.json"));
        let want: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(golden_path).unwrap()).unwrap();
        if got != want {
            if let Some(d) = &out_dir {
                std::fs::write(
                    d.join(format!("{name}.got.json")),
                    serde_json::to_string_pretty(&got).unwrap(),
                )
                .unwrap();
            }
            failed.push(name.clone());
        }
    }
    assert!(
        failed.is_empty(),
        "{} of {} probes differ: {failed:?}",
        failed.len(),
        all.len()
    );
}

/// Every XML part parses, every part has a content type, every Override names
/// an existing part, and every internal relationship target exists.
#[test]
fn packages_are_well_formed() {
    for (name, input) in probes() {
        let bytes = write(&input);
        let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let names: Vec<String> = zip.file_names().map(str::to_owned).collect();
        let set: HashSet<&str> = names.iter().map(String::as_str).collect();
        assert_eq!(set.len(), names.len(), "{name}: duplicate parts");
        let mut parts: HashMap<String, Vec<u8>> = HashMap::new();
        for n in &names {
            let mut buf = Vec::new();
            zip.by_name(n).unwrap().read_to_end(&mut buf).unwrap();
            parts.insert(n.clone(), buf);
        }
        for (n, body) in &parts {
            if [".xml", ".rels", ".svg"]
                .iter()
                .any(|e| n.to_ascii_lowercase().ends_with(e))
            {
                let text =
                    std::str::from_utf8(body).unwrap_or_else(|_| panic!("{name}: {n} not UTF-8"));
                let mut r = quick_xml::Reader::from_str(text);
                let mut depth = 0i64;
                loop {
                    match r.read_event() {
                        Ok(quick_xml::events::Event::Start(_)) => depth += 1,
                        Ok(quick_xml::events::Event::End(_)) => depth -= 1,
                        Ok(quick_xml::events::Event::Eof) => break,
                        Ok(_) => {}
                        Err(e) => panic!("{name}: {n}: {e}"),
                    }
                }
                assert_eq!(depth, 0, "{name}: {n} unbalanced");
            }
        }
        let ct =
            pptx_inspect::xml::parse(std::str::from_utf8(&parts["[Content_Types].xml"]).unwrap())
                .unwrap();
        let defaults: HashSet<String> = ct
            .children_named("Default")
            .filter_map(|d| d.attr("Extension"))
            .map(str::to_ascii_lowercase)
            .collect();
        let overrides: HashSet<String> = ct
            .children_named("Override")
            .filter_map(|d| d.attr("PartName"))
            .map(|p| p.trim_start_matches('/').to_owned())
            .collect();
        for o in &overrides {
            assert!(
                set.contains(o.as_str()),
                "{name}: override for missing part {o}"
            );
        }
        for n in &names {
            if n == "[Content_Types].xml" {
                continue;
            }
            let ext = n.rsplit('.').next().unwrap().to_ascii_lowercase();
            assert!(
                overrides.contains(n) || defaults.contains(&ext),
                "{name}: no content type for {n}"
            );
        }
        for n in names
            .iter()
            .filter(|n| n.to_ascii_lowercase().ends_with(".rels"))
        {
            let base = n.replace("_rels/", "").trim_end_matches(".rels").to_owned();
            let dir = base.rsplit_once('/').map_or("", |(d, _)| d);
            let rels = pptx_inspect::xml::parse(std::str::from_utf8(&parts[n]).unwrap()).unwrap();
            let mut ids = HashSet::new();
            for r in rels.children_named("Relationship") {
                assert!(
                    ids.insert(r.attr("Id").unwrap().to_owned()),
                    "{name}: duplicate rel id in {n}"
                );
                let target = r.attr("Target").unwrap();
                let mut segs: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
                for s in target.split('/') {
                    match s {
                        ".." => {
                            segs.pop();
                        }
                        "." | "" => {}
                        s => segs.push(s),
                    }
                }
                let resolved = segs.join("/");
                assert!(
                    set.contains(resolved.as_str()),
                    "{name}: {n} -> missing {resolved}"
                );
            }
        }
    }
}

/// Nulls and unknown fields are tolerated; unknown shape types are dropped.
#[test]
fn lenient_input() {
    let json = r#"{"name": null, "extra": 1, "slides": [{"note": null, "shapes": [
        {"shape_type": "textbox", "position": {"left": 0, "top": 0, "width": 10, "height": 10}, "paragraphs": null, "fill": null, "zzz": true},
        {"shape_type": "hologram"},
        {"shape_type": "chart", "type": "line", "position": {"left": 0, "top": 0, "width": 100, "height": 100},
         "datasets": [{"values": [1, null, 3]}], "categories": null}
    ]}]}"#;
    let deck: Presentation = serde_json::from_str(json).unwrap();
    assert_eq!(deck.slides[0].shapes.len(), 2);
    let bytes = kinora_pptx::write(&deck, Cursor::new(Vec::new())).unwrap().into_inner();
    let v = pptx_inspect::inspect(Cursor::new(bytes)).unwrap();
    assert_eq!(v["slides"][0]["shapes"].as_array().unwrap().len(), 2);
}

/// Characters that XML cannot carry, in every text of every probe.
#[test]
fn forbidden_characters_are_left_out() {
    fn mark(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, v) in m.iter_mut() {
                    match v {
                        serde_json::Value::String(s) if matches!(k.as_str(), "text" | "title" | "name" | "note" | "label") => {
                            s.push_str("\u{1}\u{fffe}\u{ffff}\u{fffd}\u{1f600}");
                        }
                        v => mark(v),
                    }
                }
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(mark),
            _ => {}
        }
    }
    let mut kept = 0;
    for (name, input) in probes() {
        let mut deck = serde_json::from_str(&std::fs::read_to_string(input).unwrap()).unwrap();
        mark(&mut deck);
        let deck: Presentation = serde_json::from_value(deck).unwrap();
        let opts = Options { resolve_picture: Some(&resolve), ..Options::default() };
        let bytes = kinora_pptx::write_with(&deck, Cursor::new(Vec::new()), &opts).unwrap().into_inner();
        let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        for i in 0..zip.len() {
            let mut part = zip.by_index(i).unwrap();
            if Path::new(part.name()).extension().is_none_or(|e| e != "xml") {
                continue;
            }
            let mut text = String::new();
            part.read_to_string(&mut text).unwrap();
            assert!(!text.contains(['\u{1}', '\u{fffe}', '\u{ffff}']), "{name}: {}", part.name());
            kept += text.matches("\u{fffd}\u{1f600}").count();
        }
    }
    assert!(kept > 50, "the texts are in the files: {kept}");
}
