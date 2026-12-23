//! The `jsonschema` (Draft 2020-12) check of `_validate_slide_content`:
//! errors sorted by their instance path (stable), formatted
//! `"a.0.b: message"` (`"$"` for the root), at most ten.
//! The keyword engine is `generation/schema.rs`, whose own caller formats
//! and orders the errors differently.

use serde_json::Value;

use crate::generation::schema::{Guide, JsonPath, schema_errors};

const MAX_SCHEMA_ERRORS: usize = 10;

/// `_validate_slide_content`: `content` must already have its runtime
/// fields stripped.
#[must_use]
pub fn slide_content_errors(schema: &Value, content: &Value) -> Vec<String> {
    let mut errors = schema_errors(schema, content);
    // Python sorts by the error's path deque (lexicographic, stable).
    errors.sort_by(|a, b| cmp_path(&a.0, &b.0));
    errors
        .into_iter()
        .take(MAX_SCHEMA_ERRORS)
        .map(|(p, m)| {
            let loc = p
                .iter()
                .map(|g| match g {
                    Guide::Key(k) => k.clone(),
                    Guide::Index(i) => i.to_string(),
                })
                .collect::<Vec<_>>()
                .join(".");
            format!("{}: {m}", if loc.is_empty() { "$" } else { &loc })
        })
        .collect()
}

fn cmp_path(a: &JsonPath, b: &JsonPath) -> std::cmp::Ordering {
    for (x, y) in a.iter().zip(b) {
        let o = match (x, y) {
            (Guide::Key(p), Guide::Key(q)) => p.chars().cmp(q.chars()),
            (Guide::Index(p), Guide::Index(q)) => p.cmp(q),
            (Guide::Index(_), Guide::Key(_)) => std::cmp::Ordering::Less,
            (Guide::Key(_), Guide::Index(_)) => std::cmp::Ordering::Greater,
        };
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}
