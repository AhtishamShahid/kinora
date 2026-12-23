//! Chart.js canvases become native charts (decision `export-native-charts`):
//! their data, series, type and colours come from the captured chart config.

use presenton_export::{DeckSnapshot, MapOptions, map_deck};
use serde_json::{Value, json};

fn charts(probe: &str) -> Vec<Value> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../goldens/pptx/html-probes/").to_owned() + probe;
    let deck: DeckSnapshot = serde_json::from_str(&std::fs::read_to_string(path).expect("snapshot")).expect("schema");
    let mapped = map_deck(&deck, &MapOptions::default());
    mapped.presentation().expect("valid model");
    mapped.model["slides"][0]["shapes"]
        .as_array()
        .expect("shapes")
        .iter()
        .filter(|s| s["shape_type"] == "chart")
        .cloned()
        .collect()
}

fn pick(c: &Value) -> Value {
    json!({ "type": c["type"], "categories": c["categories"], "datasets": c["datasets"] })
}

#[test]
fn chart_types_probe_maps_data_series_and_colours() {
    let c = charts("chart-types.snapshot.json");
    assert!(c.len() >= 6, "expected the probe's charts, got {}", c.len());
    assert_eq!(
        pick(&c[0]),
        json!({ "type": "bar", "categories": ["A", "B", "C"], "datasets": [
            { "name": "S1", "values": [1.0, 2.0, 3.0], "color": "#7C3AED", "border_width": 0.0 },
            { "name": "S2", "values": [3.0, 2.0, 1.0], "color": "#06B6D4", "border_width": 0.0 }
        ]})
    );
    assert_eq!(
        pick(&c[1]),
        json!({ "type": "line", "categories": ["Q1", "Q2", "Q3", "Q4"], "datasets": [
            { "name": "Rev", "values": [10.0, 15.0, 12.0, 20.0], "color": "#F97316", "smooth": true, "border_width": 1.0 }
        ]})
    );
    assert_eq!(c[2]["type"], "pie");
    assert_eq!(c[2]["datasets"][0]["values"], json!([30.0, 50.0, 20.0]));
    assert_eq!(c[2]["datasets"][0]["point_colors"], json!(["#EC4899", "#22C55E", "#EAB308"]));
    let types: Vec<&str> = c.iter().filter_map(|x| x["type"].as_str()).collect();
    for t in ["doughnut", "horizontalBar", "radar"] {
        assert!(types.contains(&t), "missing {t} in {types:?}");
    }
}

#[test]
fn charts_can_be_rasterised_instead() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../goldens/pptx/html-probes/chart-types.snapshot.json");
    let deck: DeckSnapshot = serde_json::from_str(&std::fs::read_to_string(path).expect("snapshot")).expect("schema");
    let mapped = map_deck(&deck, &MapOptions { native_charts: false });
    assert!(mapped.model["slides"][0]["shapes"].as_array().expect("shapes").iter().all(|s| s["shape_type"] != "chart"));
    assert!(!mapped.rasters.is_empty());
}
