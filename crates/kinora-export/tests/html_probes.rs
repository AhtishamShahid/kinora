//! Every HTML probe in `goldens/pptx/html-probes`: the recorded snapshot,
//! mapped and written, must give export-core's `pptx-inspect` output (within
//! the approved 0.5 px geometry tolerance). Known differences are listed in
//! `KNOWN` with the reason; they are documented in `docs/html-pptx-map.md`.

mod support;

use std::path::PathBuf;

use support::compare;

/// Probes that differ on purpose or by a documented limitation.
const KNOWN: &[(&str, &str)] = &[
    ("img-fit-position", "object-position in px: export-core rasterises, we crop natively by percentage"),
    ("text-blocks", "loose text beside a block child: box height is the text's line box, export-core adds 2 px"),
    ("text-empty", "export-core writes the literal markup of an element whose inline children are empty"),
];

#[test]
fn html_probes_match_export_core() {
    let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../goldens/pptx"));
    let dir = root.join("html-probes");
    let roots = compare::Roots {
        roots: vec![
            ("/static/".to_owned(), root.join("assets")),
            ("/static/".to_owned(), dir.join("static")),
        ],
    };
    let work = std::env::temp_dir().join(format!("html-probes-test-{}", std::process::id()));
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("probe dir")
        .filter_map(|e| e.ok()?.file_name().to_str()?.strip_suffix(".snapshot.json").map(str::to_owned))
        .collect();
    names.sort();
    assert!(names.len() >= 50, "probe corpus missing ({} probes)", names.len());
    let mut failures = Vec::new();
    let mut known_hits = 0;
    for name in &names {
        let theirs: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(format!("{name}.json"))).expect("recorded json")).expect("json");
        let ours = compare::ours(&dir.join(format!("{name}.snapshot.json")), &roots, &work.join(name)).expect("map and write");
        let diff = compare::diff(&ours, &theirs);
        match (diff.is_empty(), KNOWN.iter().any(|(k, _)| k == name)) {
            (true, _) => {}
            (false, true) => known_hits += 1,
            (false, false) => failures.push(format!("{name}:\n  {}", diff.join("\n  "))),
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    assert!(failures.is_empty(), "{} probe(s) differ from export-core:\n{}", failures.len(), failures.join("\n"));
    assert!(known_hits <= KNOWN.len());
}
