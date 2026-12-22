//! BRIDGE(template_v2): the `templates/v2/*` functions generation calls.
//!
//! Thin wrappers over `crate::template_v2` (see its API.md).
//! `template_theme_for_presentation` is a local copy until
//! `template_v2::theme` lands.

use std::path::Path;

use serde_json::{Value, json};

use crate::template_v2::{content, schema};

/// `templates.v2.schema.get_template_schema`.
pub fn get_template_schema(payload: &Value) -> Result<Value, String> {
    schema::get_template_schema(payload)
}

/// `templates.v2.schema.get_repeated_top_level_group_schema_name`.
#[must_use]
pub fn get_repeated_top_level_group_schema_name(elements: &[Value]) -> Option<String> {
    schema::get_repeated_top_level_group_schema_name(elements)
}

/// `templates.v2.content.infographic_markdown_to_plain_text`.
#[must_use]
pub fn infographic_markdown_to_plain_text(v: &Value) -> Value {
    content::infographic_markdown_to_plain_text(v)
}

/// `templates.v2.content.repeated_child_source_index`.
#[must_use]
pub fn repeated_child_source_index(index: i64, template_count: i64, content_count: i64, center_when_reduced: bool) -> i64 {
    content::repeated_child_source_index(index, template_count, content_count, center_when_reduced)
}

/// `templates.v2.content.hydrate_repeated_top_level_groups`.
pub fn hydrate_repeated_top_level_groups(
    elements: &[Value],
    content_value: &Value,
    apply_item: impl FnMut(Value, &Value) -> Option<Value>,
) -> Option<Vec<Value>> {
    content::hydrate_repeated_top_level_groups(elements, content_value, apply_item)
}

/// `templates.v2.theme.template_theme_for_presentation` (local copy until
/// `template_v2::theme` lands).
#[must_use]
pub fn template_theme_for_presentation(id: &str, name: &str, description: Option<&str>, theme: Option<&Value>) -> Option<Value> {
    let theme = theme.filter(|t| t.is_object())?;
    Some(json!({
        "name": format!("{name} Theme"),
        "description": description.filter(|d| !d.is_empty()).unwrap_or("Theme generated from the template"),
        "data": theme,
        "source": "template",
        "template_id": id,
    }))
}

/// `templates.default_templates.resolve_default_template_id`.
#[must_use]
pub fn resolve_default_template_id(name: &str, root: &Path) -> Option<String> {
    crate::template_v2::resolve_default_template_id(name, root)
}
