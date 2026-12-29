//! Template V2: port of upstream `templates/v2/*`, the template preview /
//! creation pipeline (`templates/fonts_and_slides_preview.py`,
//! `api/v1/ppt/endpoints/template.py`) and the bits of
//! `templates/default_templates.py` generation needs. See `API.md`.

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::single_match_else)]

pub mod certified;
pub mod content;
pub mod export_task;
pub mod llm;
pub mod pptx_edit;
pub mod preview;
pub mod prompted;
pub mod pyval;
pub mod schema;
pub mod theme;
pub mod visual;

use std::path::Path;

use serde_json::Value;

use crate::py::{py_len, py_strip};




/// `len(s)` for arithmetic with other Python ints.
fn char_len(s: &str) -> i64 {
    i64::try_from(py_len(s)).unwrap_or(i64::MAX)
}

/// `resolve_default_template_id(template_name, templates_root)`: the
/// persisted Template V2 id of a bundled template's public name.
#[must_use]
pub fn resolve_default_template_id(template_name: &str, templates_root: &Path) -> Option<String> {
    if template_name.is_empty() || matches!(template_name, "." | "..") || template_name.contains('/') || template_name.contains('\\') {
        return None;
    }
    let path = templates_root.join(template_name).join("template.json");
    if !path.is_file() {
        return None;
    }
    let raw: Value = match std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()) {
        Some(v) => v,
        None => {
            tracing::warn!("Unable to read bundled template metadata for {template_name}");
            return None;
        }
    };
    let raw = raw.as_object()?;
    let Some(id) = raw.get("id").and_then(Value::as_str).map(py_strip).filter(|s| !s.is_empty()) else {
        return Some(template_name.to_owned());
    };
    if id.contains('/') || id.contains('\\') {
        tracing::warn!("Ignoring invalid bundled template ID for {template_name}: {id}");
        return None;
    }
    Some(id.to_owned())
}
