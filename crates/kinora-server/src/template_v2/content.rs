//! Port of `templates/v2/content.py`: helpers for applying generated content
//! to Template V2 element structures.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::schema::get_repeated_top_level_group_schema_name;

static MARKDOWN_INLINE_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"!\[([^\]]*)\]\([^)]*\)",
        r"\[([^\]]+)\]\([^)]*\)",
        r"`([^`]+)`",
        r"~~([^~]+)~~",
        r"\*\*\*([^*]+)\*\*\*",
        r"___([^_]+)___",
        r"\*\*([^*]+)\*\*",
        r"__([^_]+)__",
        r"\*([^*]+)\*",
    ]
    .iter()
    .map(|p| Regex::new(p).expect("static regex"))
    .collect()
});

/// Python `\w` (Unicode word character).
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `re.sub(r"(?<!\w)_([^_]+)_(?!\w)", r"\1", value)` (the regex crate has
/// no look-around).
fn strip_underscore_emphasis(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '_' && (i == 0 || !is_word(chars[i - 1])) {
            // `[^_]+` then the closing `_`.
            let mut j = i + 1;
            while j < chars.len() && chars[j] != '_' {
                j += 1;
            }
            if j > i + 1 && j < chars.len() && (j + 1 == chars.len() || !is_word(chars[j + 1])) {
                out.extend(&chars[i + 1..j]);
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// `infographic_markdown_to_plain_text(value)`: removes inline Markdown from
/// generated infographic labels recursively.
#[must_use]
pub fn infographic_markdown_to_plain_text(value: &Value) -> Value {
    match value {
        Value::String(s) => {
            let mut text = s.clone();
            for pattern in MARKDOWN_INLINE_PATTERNS.iter() {
                text = pattern.replace_all(&text, "${1}").into_owned();
            }
            Value::String(strip_underscore_emphasis(&text))
        }
        Value::Array(items) => Value::Array(items.iter().map(infographic_markdown_to_plain_text).collect()),
        Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), infographic_markdown_to_plain_text(v))).collect()),
        other => other.clone(),
    }
}

/// `repeated_child_source_index(index, template_count=, content_count=,
/// center_when_reduced=)`.
#[must_use]
pub fn repeated_child_source_index(index: i64, template_count: i64, content_count: i64, center_when_reduced: bool) -> i64 {
    if center_when_reduced && content_count < template_count {
        let start = (template_count - content_count).div_euclid(2);
        return start + index;
    }
    index.min(template_count - 1)
}

/// `hydrate_repeated_top_level_groups(elements, content, apply_item=)`: maps
/// one generated array item to each complete positioned group. `apply_item`
/// gets a deep copy of the source group and the item value.
pub fn hydrate_repeated_top_level_groups(
    elements: &[Value],
    content: &Value,
    mut apply_item: impl FnMut(Value, &Value) -> Option<Value>,
) -> Option<Vec<Value>> {
    let content = content.as_object()?;
    let field_name = get_repeated_top_level_group_schema_name(elements)?;
    let values = content.get(&field_name)?.as_array()?;
    if elements.is_empty() {
        return None;
    }
    let template_count = i64::try_from(elements.len()).unwrap_or(i64::MAX);
    let content_count = i64::try_from(values.len()).unwrap_or(i64::MAX);
    let mut hydrated = Vec::with_capacity(values.len());
    for (index, value) in values.iter().enumerate() {
        let source_index = repeated_child_source_index(i64::try_from(index).unwrap_or(i64::MAX), template_count, content_count, true);
        // Python indexes with a possibly negative int (wraps from the end).
        let idx = if source_index < 0 { template_count + source_index } else { source_index };
        let source = elements.get(usize::try_from(idx).ok()?)?;
        if !source.is_object() {
            return None;
        }
        hydrated.push(apply_item(source.clone(), value)?);
    }
    Some(hydrated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strips_markdown() {
        let v = json!({"a": ["**bold** and _it_ and snake_case_name", "[x](http://y) `c` ~~s~~"]});
        assert_eq!(infographic_markdown_to_plain_text(&v), json!({"a": ["bold and it and snake_case_name", "x c s"]}));
    }

    #[test]
    fn centered_index() {
        assert_eq!(repeated_child_source_index(0, 5, 3, true), 1);
        assert_eq!(repeated_child_source_index(4, 3, 5, true), 2);
    }
}
