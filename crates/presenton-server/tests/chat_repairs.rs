//! The chat insert repairs' user-message parsers and the infographic data
//! normalizer against upstream output (tools/chat/gen_repair_fixtures.py).

use presenton_server::chat::{infographic, repairs};
use serde_json::{Value, json};

fn fixture() -> Value {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/chat/repairs.json")).expect("fixture");
    serde_json::from_str(&text).expect("json")
}

#[test]
fn user_message_parsers_match_upstream() {
    let f = fixture();
    for case in f["messages"].as_array().expect("messages") {
        let message = case["message"].as_str().expect("message");
        let rows: Vec<Value> = repairs::chart_rows(message).into_iter().map(|(label, value)| json!({"label": label, "value": value})).collect();
        assert_eq!(Value::Array(rows), case["chart_rows"], "chart rows for {message:?}");
        let table = repairs::table_from_message(message).map_or(Value::Null, |(columns, rows)| json!({"columns": columns, "rows": rows}));
        assert_eq!(table, case["table"], "table for {message:?}");
        assert_eq!(repairs::chart_title(message), case["title"].as_str().expect("title"), "title for {message:?}");
    }
}

#[test]
fn infographic_normalizer_matches_upstream() {
    let f = fixture();
    for case in f["infographics"].as_array().expect("infographics") {
        let kind = case["type"].as_str().expect("type");
        let data = case["data"].as_object().expect("data");
        let got = match infographic::normalize_data(kind, data) {
            Ok(m) => json!({"ok": m}),
            Err(e) => json!({"error": e}),
        };
        assert_eq!(got, case["result"], "{kind} {data:?}");
    }
}
