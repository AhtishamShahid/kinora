//! Scenario decks: presenton-scene deck documents of the contract scenarios'
//! presentations, snapshotted in Chromium (`goldens/pptx/html-probes/scenarios`),
//! mapped and written, must give the PPTX the old stack exported in those
//! scenarios (`goldens/contract`), within the approved 0.5 px tolerance.

mod support;

use std::path::PathBuf;

use serde_json::Value;
use support::compare;

/// (scenario, export steps whose `GET` body holds the exported PPTX).
const CASES: &[(&str, &[u64])] = &[
    ("51-generate-ui-standard", &[16, 23]),
    ("52-generate-api-sync", &[2]),
    ("54-generate-smart", &[11]),
];

#[test]
fn scenario_decks_match_old_stack_exports() {
    let goldens = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../goldens"));
    let dir = goldens.join("pptx/html-probes/scenarios");
    let roots = compare::Roots {
        roots: vec![
            ("/static/".to_owned(), goldens.join("pptx/assets")),
            ("/app_data/templates/".to_owned(), dir.join("templates")),
        ],
    };
    let work = std::env::temp_dir().join(format!("scenario-decks-test-{}", std::process::id()));
    let mut failures = Vec::new();
    for (name, steps) in CASES {
        let contract: Vec<Value> = serde_json::from_str(
            &std::fs::read_to_string(goldens.join(format!("contract/{name}.json"))).expect("contract golden"),
        )
        .expect("json");
        let ours = compare::ours(&dir.join(format!("{name}.snapshot.json")), &roots, &work.join(name)).expect("map and write");
        for step in *steps {
            let body = contract
                .iter()
                .find(|s| s["step"].as_u64() == Some(*step))
                .map(|s| &s["body"]["pptx"])
                .expect("export step");
            let diff = compare::diff(&ours, body);
            if !diff.is_empty() {
                failures.push(format!("{name} step {step}:\n  {}", diff.join("\n  ")));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    assert!(failures.is_empty(), "scenario decks differ:\n{}", failures.join("\n"));
}
