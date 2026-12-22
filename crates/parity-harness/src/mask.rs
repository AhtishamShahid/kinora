//! Masking of volatile values so snapshots from two stacks are comparable.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

static RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}", "<uuid>"),
        (r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:?\d{2})?", "<ts>"),
        (r"sk-presenton-[A-Za-z0-9_.\-]+", "<api-key>"),
        (r"eyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+", "<jwt>"),
        (r"webhook-[0-9a-f]+", "webhook-<id>"),
        (r"task-[0-9a-f]{16,}", "task-<id>"),
        (r"\b[0-9a-f]{32}\b", "<hex32>"),
        (r"^[0-9a-f]{16}$", "<hex16>"),
        // Uploaded fonts get a random 8-hex suffix before the extension.
        (r"_[0-9a-f]{8}(\.(?:ttf|otf|woff2?|eot|ttc|fntdata))\b", "_<hex8>$1"),
        // Template layout ids from PPTX import carry a random 4-digit suffix.
        (r"\bslide_(\d+)_\d{4}\b", "slide_${1}_<n>"),
    ]
    .into_iter()
    .map(|(re, rep)| (Regex::new(re).expect("static regex"), rep))
    .collect()
});

/// Timing measurements, which differ on every run.
const METRIC_KEYS: &[&str] = &["duration_seconds", "tokens_per_second"];

#[must_use]
pub fn mask_str(s: &str) -> String {
    let mut out = s.to_owned();
    for (re, rep) in RULES.iter() {
        out = re.replace_all(&out, *rep).into_owned();
    }
    out
}

#[must_use]
pub fn mask(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(mask_str(s)),
        Value::Array(a) => Value::Array(a.iter().map(mask).collect()),
        Value::Object(o) => {
            // Key order is not semantically meaningful in JSON; sort for stable snapshots.
            let mut entries: Vec<(String, Value)> = o
                .iter()
                .map(|(k, x)| {
                    let v = if METRIC_KEYS.contains(&k.as_str()) { Value::String("<metric>".into()) } else { mask(x) };
                    (mask_str(k), v)
                })
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().collect())
        }
        other => other.clone(),
    }
}

/// Remove the value at a JSON pointer. A `*` segment applies to every array element.
pub fn drop_pointer(v: &mut Value, ptr: &str) {
    let segs: Vec<&str> = ptr.trim_start_matches('/').split('/').collect();
    drop_segs(v, &segs);
}

fn drop_segs(v: &mut Value, segs: &[&str]) {
    let Some((first, rest)) = segs.split_first() else { return };
    if *first == "*" {
        if let Value::Array(a) = v {
            for x in a {
                drop_segs(x, rest);
            }
        }
        return;
    }
    if rest.is_empty() {
        match v {
            Value::Object(o) => {
                o.remove(*first);
            }
            Value::Array(a) => {
                if let Ok(i) = first.parse::<usize>()
                    && i < a.len()
                {
                    a[i] = Value::Null;
                }
            }
            _ => {}
        }
        return;
    }
    let child = match v {
        Value::Object(o) => o.get_mut(*first),
        Value::Array(a) => first.parse::<usize>().ok().and_then(|i| a.get_mut(i)),
        _ => None,
    };
    if let Some(c) = child {
        drop_segs(c, rest);
    }
}

/// MCP tool results carry the API response twice: as `structuredContent`
/// and serialised in `content[].text`. The text keeps the API's key order,
/// which for async-task payloads depends on timing in the old stack (the
/// queued payload is built by merging dicts). For `POST /mcp` snapshot steps
/// only, a text that parses to exactly the step's `structuredContent`
/// (compared as JSON, key order ignored) is rewritten with sorted keys.
/// Texts that differ in any value, and every other step, are left alone.
/// Returns whether anything changed.
pub fn normalize_mcp_text(snapshot: &mut Value) -> bool {
    let mut changed = false;
    let Some(steps) = snapshot.as_array_mut() else { return false };
    for step in steps {
        if step["method"] != "POST" || step["path"] != "/mcp" {
            continue;
        }
        let Some(events) = step.get_mut("body").and_then(Value::as_array_mut) else { continue };
        for event in events {
            let Some(result) = event.get_mut("result").and_then(Value::as_object_mut) else { continue };
            let Some(structured) = result.get("structuredContent").cloned() else { continue };
            let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) else { continue };
            for item in content {
                let Some(text) = item.get("text").and_then(Value::as_str) else { continue };
                let Ok(parsed) = serde_json::from_str::<Value>(text) else { continue };
                if !parsed.is_object() || parsed != structured {
                    continue;
                }
                let canonical = sorted(&parsed).to_string();
                if canonical != text {
                    item["text"] = Value::String(canonical);
                    changed = true;
                }
            }
        }
    }
    changed
}

fn sorted(v: &Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
        Value::Object(o) => {
            let mut entries: Vec<(String, Value)> = o.iter().map(|(k, x)| (k.clone(), sorted(x))).collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(entries.into_iter().collect())
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn mcp_text_normalisation_is_narrow() {
        let step = |path: &str, text: &str| {
            json!([{"step": 0, "method": "POST", "path": path, "status": 200, "body": [{"result": {
                "content": [{"text": text, "type": "text"}], "isError": false,
                "structuredContent": {"a": 1, "b": {"c": null, "d": "x"}}}}]}])
        };
        let mut reordered = step("/mcp", r#"{"b":{"d":"x","c":null},"a":1}"#);
        assert!(normalize_mcp_text(&mut reordered));
        assert_eq!(reordered[0]["body"][0]["result"]["content"][0]["text"], r#"{"a":1,"b":{"c":null,"d":"x"}}"#);
        // A different value, or another route, is not touched.
        for (path, text) in [("/mcp", r#"{"b":{"d":"y","c":null},"a":1}"#), ("/api/x", r#"{"b":{"d":"x","c":null},"a":1}"#)] {
            let mut v = step(path, text);
            assert!(!normalize_mcp_text(&mut v));
            assert_eq!(v[0]["body"][0]["result"]["content"][0]["text"], text);
        }
    }

    #[test]
    fn masks_and_drops() {
        let mut v = json!({ "id": "f14a3f3d-5dd6-4da2-8f4e-fbe9f12d0b81", "t": "2026-12-21T12:00:00.123Z",
            "rows": [{ "x": 1, "y": 2 }, { "x": 3, "y": 4 }] });
        drop_pointer(&mut v, "/rows/*/y");
        // Keys come out sorted: id, rows, t.
        assert_eq!(mask(&v).to_string(), r#"{"id":"<uuid>","rows":[{"x":1},{"x":3}],"t":"<ts>"}"#);
        assert_eq!(mask_str("cc6dc095ba9763fc"), "<hex16>");
    }
}
