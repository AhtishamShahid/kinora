//! Port of `templates/v2/schema.py`: editable content JSON schemas derived
//! from component-based Template V2 layouts.
//!
//! Everything works on `serde_json::Value` (with `preserve_order`), so key
//! order follows the Python dict insertion order exactly.

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::format_collect, clippy::cast_possible_wrap, clippy::if_same_then_else, clippy::too_many_lines)]

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::pyutil::{py_eq, py_len, py_strip_is_empty};

const CONTENT_TYPES: [&str; 6] = ["text", "image", "text-list", "table", "chart", "infographic"];
const CHART_TYPE_VALUES: [&str; 12] = [
    "area",
    "bar",
    "bubble",
    "donut",
    "horizontal_bar",
    "horizontal_stacked_bar",
    "line",
    "pie",
    "polar_area",
    "radar",
    "scatter",
    "stacked_bar",
];
const JSON_SCHEMA_URI: &str = "https://json-schema.org/draft/2020-12/schema";
const COMPONENT_SCHEMA_METADATA_KEYS: [&str; 5] = ["$schema", "title", "description", "x-element-type", "x-element-path"];
const TABLE_CELL_HORIZONTAL_PADDING: f64 = 12.0;
const TABLE_CELL_VERTICAL_PADDING: f64 = 6.0;
const TABLE_DEFAULT_FONT_SIZE: f64 = 14.0;
const TABLE_TEXT_CAPACITY_SAFETY_FACTOR: f64 = 0.85;

/// `utils.infographic_catalog.INFOGRAPHIC_BY_TYPE` keys.
pub const INFOGRAPHIC_TYPES: [&str; 27] = [
    "progress_bar",
    "gauge",
    "gantt",
    "timeline",
    "roadmap",
    "milestone_timeline",
    "staircase",
    "supply_chain",
    "stair_step_blocks",
    "maturity_model",
    "pillar_framework",
    "transformation_hub",
    "diagonal_circles",
    "risk_matrix",
    "chevron_process",
    "radial_cycle",
    "conversion_funnel",
    "vertical_funnel",
    "pyramid",
    "segmented_wheel",
    "customer_journey",
    "before_after",
    "impact_effort_matrix",
    "comparison_matrix",
    "org_chart",
    "decision_tree",
    "mind_map",
];

type Node = (String, Value);

fn is_content_type(t: Option<&str>) -> bool {
    t.is_some_and(|t| CONTENT_TYPES.contains(&t))
}

fn is_editable_element(element: &Map<String, Value>) -> bool {
    element.get("decorative") == Some(&Value::Bool(false))
}

fn get<'a>(m: &'a Map<String, Value>, k: &str) -> &'a Value {
    m.get(k).unwrap_or(&Value::Null)
}

/// Python `isinstance(v, (int, float)) and not isinstance(v, bool)`.
fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn positive_number(v: &Value) -> Option<f64> {
    number(v).filter(|n| *n > 0.0)
}

fn nonnegative_number(v: &Value) -> Option<f64> {
    number(v).filter(|n| *n >= 0.0)
}

/// Python `isinstance(v, int) and not isinstance(v, bool)`.
fn strict_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) if !n.is_f64() => n.as_i64(),
        _ => None,
    }
}

fn py_floor(v: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let r = v.floor() as i64;
    r
}

fn table_text_limits(element: &Map<String, Value>) -> ((Value, Value), (Value, Value)) {
    let none = || (Value::Null, Value::Null);
    let Some(size) = get(element, "size").as_object() else { return (none(), none()) };
    let (Some(width), Some(height)) = (positive_number(get(size, "width")), positive_number(get(size, "height"))) else {
        return (none(), none());
    };
    let empty = Vec::new();
    let columns: Vec<&Map<String, Value>> =
        get(element, "columns").as_array().unwrap_or(&empty).iter().filter_map(Value::as_object).collect();
    let rows: Vec<&Vec<Value>> = get(element, "rows").as_array().unwrap_or(&empty).iter().filter_map(Value::as_array).collect();
    let body_cells: Vec<&Map<String, Value>> = rows.iter().flat_map(|r| r.iter().filter_map(Value::as_object)).collect();

    let column_count = strict_int(get(element, "max_columns")).unwrap_or(columns.len() as i64).max(1);
    let row_count = strict_int(get(element, "max_rows")).unwrap_or(rows.len() as i64).max(0);
    #[allow(clippy::cast_precision_loss)]
    let cell_width = (width / column_count as f64 - 2.0 * TABLE_CELL_HORIZONTAL_PADDING).max(1.0);
    #[allow(clippy::cast_precision_loss)]
    let cell_height = (height / (row_count + 1) as f64 - 2.0 * TABLE_CELL_VERTICAL_PADDING).max(1.0);
    let header = table_section_text_limits(&columns, cell_width, cell_height, None);
    let body = table_section_text_limits(&body_cells, cell_width, cell_height, Some(&columns));
    ((json!(header.0), json!(header.1)), (json!(body.0), json!(body.1)))
}

fn table_section_text_limits(
    cells: &[&Map<String, Value>],
    cell_width: f64,
    cell_height: f64,
    fallback: Option<&[&Map<String, Value>]>,
) -> (i64, i64) {
    let typography_cells = if cells.is_empty() { fallback.unwrap_or(&[]) } else { cells };
    let (glyph_width, line_height) = table_cell_typography(typography_cells);
    let characters_per_line = py_floor(cell_width / glyph_width).max(1);
    let line_count = py_floor(cell_height / line_height + 0.15).max(1);
    #[allow(clippy::cast_precision_loss)]
    let estimated_maximum = py_floor((characters_per_line * line_count) as f64 * TABLE_TEXT_CAPACITY_SAFETY_FACTOR).max(1);
    let texts: Vec<String> = cells.iter().map(|c| table_cell_text(c)).collect();
    let observed_maximum = texts.iter().map(|t| py_len(t)).max().unwrap_or(0);
    let minimum = i64::from(!texts.is_empty() && texts.iter().all(|t| !py_strip_is_empty(t)));
    (minimum, estimated_maximum.max(observed_maximum))
}

fn table_cell_typography(cells: &[&Map<String, Value>]) -> (f64, f64) {
    let mut fonts: Vec<&Map<String, Value>> = Vec::new();
    for cell in cells {
        if let Some(font) = get(cell, "font").as_object() {
            fonts.push(font);
        }
        if let Some(runs) = get(cell, "runs").as_array() {
            for run in runs.iter().filter_map(Value::as_object) {
                if let Some(font) = get(run, "font").as_object() {
                    fonts.push(font);
                }
            }
        }
    }
    let empty = Map::new();
    if fonts.is_empty() {
        fonts.push(&empty);
    }
    let mut glyph = f64::NEG_INFINITY;
    let mut line = f64::NEG_INFINITY;
    for font in fonts {
        let font_size = positive_number(get(font, "size")).unwrap_or(TABLE_DEFAULT_FONT_SIZE);
        let width_factor = if get(font, "bold") == &Value::Bool(true) { 0.62 } else { 0.58 };
        let letter_spacing = nonnegative_number(get(font, "letter_spacing")).unwrap_or(0.0);
        glyph = glyph.max(font_size * width_factor + letter_spacing);
        let lh = match positive_number(get(font, "line_height")) {
            None => font_size * 1.2,
            Some(raw) if raw > 2.0 => raw,
            Some(raw) => font_size * raw,
        };
        line = line.max(lh);
    }
    (glyph, line)
}

/// `str(run.get("text") or run.get("latex") or "")` joined over the runs.
fn table_cell_text(cell: &Map<String, Value>) -> String {
    let mut out = String::new();
    if let Some(runs) = get(cell, "runs").as_array() {
        for run in runs.iter().filter_map(Value::as_object) {
            let pick = [get(run, "text"), get(run, "latex")].into_iter().find(|v| super::pyutil::py_truthy(v));
            if let Some(v) = pick {
                out.push_str(&super::pyutil::py_str(v));
            }
        }
    }
    out
}

/// `get_component_schema(component)`. `Err` mirrors Python's `ValueError`.
pub fn get_component_schema(component: &Value) -> Result<Option<Value>, String> {
    let Some(component_data) = component.as_object() else {
        return Err("component must be a Component or JSON object".to_owned());
    };
    let Some(elements) = get(component_data, "elements").as_array() else {
        return Err("component must contain an elements array".to_owned());
    };
    let properties = component_schema_properties(elements);
    if properties.is_empty() {
        return Ok(None);
    }
    let title = component_data.get("id").cloned().unwrap_or_else(|| json!("component_content"));
    let required: Vec<Value> = properties.keys().map(|k| json!(k)).collect();
    let mut schema = Map::new();
    schema.insert("$schema".into(), json!(JSON_SCHEMA_URI));
    schema.insert("type".into(), json!("object"));
    schema.insert("title".into(), title);
    schema.insert("description".into(), get(component_data, "description").clone());
    schema.insert("additionalProperties".into(), json!(false));
    schema.insert("properties".into(), Value::Object(properties));
    schema.insert("required".into(), Value::Array(required));
    hoist_nested_schema_definitions(Value::Object(schema)).map(Some)
}

fn hoist_nested_schema_definitions(schema: Value) -> Result<Value, String> {
    fn visit(value: &mut Value, root: bool, defs: &mut Map<String, Value>) -> Result<(), String> {
        match value {
            Value::Array(items) => {
                for item in items {
                    visit(item, false, defs)?;
                }
                Ok(())
            }
            Value::Object(map) => {
                let definitions = match map.get("$defs") {
                    Some(Value::Object(d)) => Some(if root { d.clone() } else { d.clone() }),
                    _ => None,
                };
                if let Some(definitions) = definitions {
                    if !root {
                        map.shift_remove("$defs");
                    }
                    for (name, mut definition) in definitions {
                        if let Some(existing) = defs.get(&name)
                            && !py_eq(existing, &definition)
                        {
                            return Err(format!("conflicting JSON Schema definition: {name}"));
                        }
                        defs.insert(name.clone(), Value::Null);
                        visit(&mut definition, false, defs)?;
                        defs.insert(name, definition);
                    }
                }
                for (key, child) in map.iter_mut() {
                    if key != "$defs" {
                        visit(child, false, defs)?;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
    let mut normalized = schema;
    let mut defs = Map::new();
    visit(&mut normalized, true, &mut defs)?;
    if !defs.is_empty()
        && let Value::Object(map) = &mut normalized
    {
        map.insert("$defs".into(), Value::Object(defs));
    }
    Ok(normalized)
}

/// `get_repeated_top_level_group_schema_name(elements)`.
#[must_use]
pub fn get_repeated_top_level_group_schema_name(elements: &[Value]) -> Option<String> {
    component_repeated_top_level_group_node(elements, "elements").map(|n| n.0)
}

/// `get_template_schema(template_json)` (with the default
/// `source_file="template.json"`).
pub fn get_template_schema(template_json: &Value) -> Result<Value, String> {
    let Some(template_data) = template_json.as_object() else {
        return Err("template JSON must be a JSON object".to_owned());
    };
    let Some(layouts) = get(template_data, "layouts").as_array() else {
        return Err("template JSON must contain a layouts array".to_owned());
    };
    let mut generated = Vec::new();
    for (index, layout) in layouts.iter().enumerate() {
        if let Some(layout) = layout.as_object() {
            generated.push(template_layout_schema(layout, index + 1)?);
        }
    }
    Ok(json!({
        "source_file": "template.json",
        "layout_count": generated.len(),
        "layouts": generated,
    }))
}

fn template_layout_schema(layout: &Map<String, Value>, slide_index: usize) -> Result<Value, String> {
    let empty = Vec::new();
    let components = get(layout, "components").as_array().unwrap_or(&empty);
    let mut entries: Vec<(String, Value)> = Vec::new();
    for component in components {
        if !component.is_object() {
            continue;
        }
        let Some(schema) = get_component_schema(component)? else { continue };
        let Some(id) = component.get("id").and_then(Value::as_str) else {
            return Err("component must include a string id".to_owned());
        };
        entries.push((id.to_owned(), schema));
    }
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (id, _) in &entries {
        *counts.entry(id.as_str()).or_default() += 1;
    }
    let mut indexes: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut properties = Map::new();
    let mut required = Vec::new();
    for (id, schema) in &entries {
        let occurrence = indexes.entry(id.as_str()).or_default();
        let index = *occurrence;
        *occurrence += 1;
        let key = template_component_key(id, index, counts[id.as_str()], &properties);
        properties.insert(key.clone(), strip_component_schema_metadata(schema));
        required.push(json!(key));
    }
    let schema = if properties.is_empty() {
        Value::Null
    } else {
        let title = match layout.get("id") {
            Some(v) if super::pyutil::py_truthy(v) => v.clone(),
            _ => json!(format!("slide_{slide_index}")),
        };
        let mut m = Map::new();
        m.insert("$schema".into(), json!(JSON_SCHEMA_URI));
        m.insert("type".into(), json!("object"));
        m.insert("title".into(), title);
        m.insert("description".into(), get(layout, "description").clone());
        m.insert("additionalProperties".into(), json!(false));
        m.insert("properties".into(), Value::Object(properties));
        m.insert("required".into(), Value::Array(required));
        Value::Object(m)
    };
    Ok(json!({
        "slide": slide_index,
        "layout_id": get(layout, "id").clone(),
        "schema": schema,
    }))
}

fn strip_component_schema_metadata(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(strip_component_schema_metadata).collect()),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, nested) in map {
                if COMPONENT_SCHEMA_METADATA_KEYS.contains(&key.as_str()) {
                    continue;
                }
                if key == "properties"
                    && let Value::Object(props) = nested
                {
                    out.insert(
                        key.clone(),
                        Value::Object(props.iter().map(|(k, v)| (k.clone(), strip_component_schema_metadata(v))).collect()),
                    );
                    continue;
                }
                out.insert(key.clone(), strip_component_schema_metadata(nested));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn template_component_key(id: &str, occurrence_index: usize, occurrence_count: usize, properties: &Map<String, Value>) -> String {
    let key = if occurrence_count > 1 { format!("{id}_{occurrence_index}") } else { id.to_owned() };
    let mut suffix = 1;
    let mut unique = key.clone();
    while properties.contains_key(&unique) {
        unique = format!("{key}_{suffix}");
        suffix += 1;
    }
    unique
}

fn component_schema_properties(elements: &[Value]) -> Map<String, Value> {
    let mut properties = Map::new();
    for (name, schema) in component_schema_nodes_for_elements(elements, "elements") {
        add_property(&mut properties, &name, schema);
    }
    properties
}

fn component_schema_nodes_for_elements(elements: &[Value], path: &str) -> Vec<Node> {
    if let Some(node) = component_repeated_top_level_group_node(elements, path) {
        return vec![node];
    }
    let mut nodes = Vec::new();
    for (index, element) in elements.iter().enumerate() {
        if let Some(element) = element.as_object() {
            nodes.extend(component_schema_nodes_for_element(element, &format!("{path}.{index}")));
        }
    }
    nodes
}

fn element_name(element: &Map<String, Value>) -> Option<String> {
    let name = element.get("name")?.as_str()?;
    let stripped = super::pyutil::py_strip(name);
    (!stripped.is_empty()).then(|| stripped.to_owned())
}

fn component_schema_nodes_for_element(element: &Map<String, Value>, path: &str) -> Vec<Node> {
    let element_type = get(element, "type").as_str();
    let name = element_name(element);
    if is_content_type(element_type)
        && is_editable_element(element)
        && let Some(name) = &name
    {
        return vec![(name.clone(), component_content_field_schema(name, path, element))];
    }
    match element_type {
        Some("container") => {
            let child_nodes = match get(element, "child") {
                Value::Object(child) => component_schema_nodes_for_element(child, &format!("{path}.child")),
                _ => Vec::new(),
            };
            match name {
                Some(name) if !child_nodes.is_empty() => vec![(name, component_object_schema_from_nodes(&child_nodes))],
                _ => child_nodes,
            }
        }
        Some("flex" | "grid" | "group") => {
            let Some(children) = get(element, "children").as_array() else { return Vec::new() };
            let child_node_sets: Vec<Vec<Node>> = children
                .iter()
                .enumerate()
                .map(|(index, child)| match child {
                    Value::Object(child) => component_schema_nodes_for_element(child, &format!("{path}.children.{index}")),
                    _ => Vec::new(),
                })
                .collect();
            let child_nodes: Vec<Node> = child_node_sets.iter().flatten().cloned().collect();
            let Some(name) = name.filter(|_| !child_nodes.is_empty()) else { return child_nodes };
            if let Some((schema, _)) = component_repeated_children_schema_result(element, &child_node_sets) {
                return vec![(name, schema)];
            }
            vec![(name, component_object_schema_from_nodes(&child_nodes))]
        }
        _ => Vec::new(),
    }
}

fn component_repeated_top_level_group_node(elements: &[Value], path: &str) -> Option<Node> {
    let groups: Vec<&Map<String, Value>> = elements.iter().filter_map(Value::as_object).collect();
    if groups.len() != elements.len() || groups.is_empty() || groups.iter().any(|g| get(g, "type").as_str() != Some("group")) {
        return None;
    }
    let node_sets: Vec<Vec<Node>> =
        groups.iter().enumerate().map(|(i, g)| component_schema_nodes_for_element(g, &format!("{path}.{i}"))).collect();
    let mut pseudo = Map::new();
    pseudo.insert("type".into(), json!("group"));
    pseudo.insert("children".into(), Value::Array(elements.to_vec()));
    let (schema, strategy) = component_repeated_children_schema_result(&pseudo, &node_sets)?;
    let first = node_sets[0].first()?;
    let token = component_normalization_token_for_nodes(&node_sets[0], strategy);
    Some((component_strip_repeated_suffix(&first.0, token.as_deref()), schema))
}

fn component_object_schema_from_nodes(nodes: &[Node]) -> Value {
    let mut properties = Map::new();
    for (name, schema) in nodes {
        add_property(&mut properties, name, schema.clone());
    }
    let required: Vec<Value> = properties.keys().map(|k| json!(k)).collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": properties,
        "required": required,
    })
}

fn add_property(properties: &mut Map<String, Value>, name: &str, schema: Value) {
    let mut key = name.to_owned();
    let mut suffix = 2;
    while properties.contains_key(&key) {
        key = format!("{name}_{suffix}");
        suffix += 1;
    }
    properties.insert(key, schema);
}

/// `_can_expand_repeated_children`: `isinstance(max_children, (int, float))
/// and max_children > child_count` (bools count as ints in Python).
fn can_expand_repeated_children(element: &Map<String, Value>, child_count: usize) -> bool {
    #[allow(clippy::cast_precision_loss)]
    let count = child_count as f64;
    match get(element, "max_children") {
        Value::Number(n) => n.as_f64().is_some_and(|m| m > count),
        Value::Bool(b) => f64::from(u8::from(*b)) > count,
        _ => false,
    }
}

const STRATEGIES: [&str; 3] = ["numeric", "none", "prefix"];

fn component_repeated_children_schema_result(element: &Map<String, Value>, child_node_sets: &[Vec<Node>]) -> Option<(Value, &'static str)> {
    let populated: Vec<&Vec<Node>> = child_node_sets.iter().filter(|s| !s.is_empty()).collect();
    if populated.len() != child_node_sets.len() {
        return None;
    }
    if populated.len() < 2 && !can_expand_repeated_children(element, populated.len()) {
        return None;
    }
    let array = |item: Value| {
        let (min_items, max_items) = component_repeated_item_limits(element, child_node_sets.len());
        let mut m = Map::new();
        m.insert("type".into(), json!("array"));
        m.insert("minItems".into(), min_items);
        m.insert("maxItems".into(), max_items);
        m.insert("items".into(), item);
        without_none_values(&Value::Object(m))
    };
    for strategy in STRATEGIES {
        let normalized: Vec<Value> = populated.iter().map(|s| component_normalized_repeated_item_schema(s, strategy)).collect();
        if let Some(merged) = component_merge_repeated_schemas(&normalized) {
            return Some((array(merged), strategy));
        }
    }
    if component_repeated_root_names_match(&populated) {
        let flattened: Vec<Vec<Node>> = populated.iter().map(|s| component_flattened_content_nodes(s)).collect();
        for strategy in STRATEGIES {
            if !flattened.iter().all(|s| component_normalized_node_names_are_unique(s, strategy)) {
                continue;
            }
            let normalized: Vec<Value> = flattened.iter().map(|s| component_normalized_repeated_item_schema(s, strategy)).collect();
            if let Some(merged) = component_merge_repeated_schemas(&normalized) {
                return Some((array(merged), strategy));
            }
        }
    }
    None
}

fn component_flattened_content_nodes(nodes: &[Node]) -> Vec<Node> {
    fn visit(name: &str, schema: &Value, out: &mut Vec<Node>) {
        if schema.get("x-element-type").is_some_and(Value::is_string) {
            out.push((name.to_owned(), schema.clone()));
            return;
        }
        let Some(props) = schema.get("properties").and_then(Value::as_object) else { return };
        for (child_name, child) in props {
            if child.is_object() {
                visit(child_name, child, out);
            }
        }
    }
    let mut out = Vec::new();
    for (name, schema) in nodes {
        visit(name, schema, &mut out);
    }
    out
}

fn component_normalized_node_names_are_unique(nodes: &[Node], strategy: &str) -> bool {
    if nodes.is_empty() {
        return false;
    }
    let token = component_normalization_token_for_nodes(nodes, strategy);
    let names: Vec<String> = nodes.iter().map(|(n, _)| component_strip_repeated_suffix(n, token.as_deref())).collect();
    names.iter().collect::<HashSet<_>>().len() == names.len()
}

fn component_repeated_root_names_match(node_sets: &[&Vec<Node>]) -> bool {
    if node_sets.is_empty() || node_sets.iter().any(|s| s.len() != 1) {
        return false;
    }
    let names: Vec<&str> = node_sets.iter().map(|s| s[0].0.as_str()).collect();
    if names.iter().collect::<HashSet<_>>().len() == 1 {
        return true;
    }
    let normalized: HashSet<String> =
        names.iter().map(|n| component_strip_repeated_suffix(n, component_numeric_name_token(n).as_deref())).collect();
    normalized.len() == 1
}

fn component_repeated_item_limits(element: &Map<String, Value>, item_count: usize) -> (Value, Value) {
    if get(element, "type").as_str() != Some("group") {
        return (get(element, "min_children").clone(), get(element, "max_children").clone());
    }
    (json!(item_count / 2), json!(item_count))
}

fn component_normalized_repeated_item_schema(nodes: &[Node], strategy: &str) -> Value {
    let token = component_normalization_token_for_nodes(nodes, strategy);
    let item_schema = if nodes.len() == 1 && nodes[0].1.get("type").and_then(Value::as_str) == Some("object") {
        nodes[0].1.clone()
    } else {
        component_object_schema_from_nodes(nodes)
    };
    let mut normalized = component_normalize_schema_value(&item_schema, token.as_deref());
    if let Some(token) = &token
        && nodes.len() == 1
        && let Value::Object(m) = &mut normalized
        && m.get("title").is_some_and(Value::is_string)
    {
        m.insert("title".into(), json!(component_content_field_title(&component_strip_repeated_suffix(&nodes[0].0, Some(token)))));
    }
    normalized
}

fn component_normalization_token_for_nodes(nodes: &[Node], strategy: &str) -> Option<String> {
    if strategy == "none" {
        return None;
    }
    let tokens: Vec<String> = nodes
        .iter()
        .filter_map(|(name, _)| if strategy == "numeric" { component_numeric_name_token(name) } else { component_prefix_name_token(name) })
        .collect();
    let first = tokens.first()?;
    tokens.iter().all(|t| t == first).then(|| first.clone())
}

/// `re.compile(r"_\d+(?=_|$)").search(value)`. Backtracking never helps
/// (fewer digits leave a digit before the lookahead), so the first `_`
/// followed by digits and then `_`/end wins.
fn component_numeric_name_token(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] != b'_' {
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > i + 1 && (j == bytes.len() || bytes[j] == b'_') {
            return Some(value[i..j].to_owned());
        }
    }
    None
}

fn component_prefix_name_token(value: &str) -> Option<String> {
    let (token, _) = value.split_once('_')?;
    (!token.is_empty()).then(|| format!("{token}_"))
}

fn component_normalize_schema_value(value: &Value, suffix: Option<&str>) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(|i| component_normalize_schema_value(i, suffix)).collect()),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, nested) in map {
                if key == "x-element-path" {
                    continue;
                }
                if key == "properties"
                    && let Value::Object(props) = nested
                {
                    let mut properties = Map::new();
                    for (property_name, property_schema) in props {
                        let normalized_name = component_strip_repeated_suffix(property_name, suffix);
                        let mut normalized_schema = component_normalize_schema_value(property_schema, suffix);
                        if let Value::Object(m) = &mut normalized_schema
                            && m.contains_key("title")
                        {
                            m.insert("title".into(), json!(component_content_field_title(&normalized_name)));
                        }
                        properties.insert(normalized_name, normalized_schema);
                    }
                    out.insert(key.clone(), Value::Object(properties));
                    continue;
                }
                if key == "required"
                    && let Value::Array(items) = nested
                {
                    out.insert(
                        key.clone(),
                        Value::Array(items.iter().filter_map(Value::as_str).map(|s| json!(component_strip_repeated_suffix(s, suffix))).collect()),
                    );
                    continue;
                }
                out.insert(key.clone(), component_normalize_schema_value(nested, suffix));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn component_strip_repeated_suffix(value: &str, suffix: Option<&str>) -> String {
    match suffix {
        Some(s) if !s.is_empty() && value.contains(s) => value.replacen(s, "", 1),
        _ => value.to_owned(),
    }
}

fn component_merge_repeated_schemas(schemas: &[Value]) -> Option<Value> {
    let first = schemas.first()?;
    let first_cmp = component_comparable_repeated_schema(first, "");
    if schemas.iter().any(|s| !py_eq(&component_comparable_repeated_schema(s, ""), &first_cmp)) {
        return None;
    }
    Some(without_none_values(first))
}

fn component_comparable_repeated_schema(value: &Value, key: &str) -> Value {
    match value {
        Value::Array(items) => {
            let mapped: Vec<Value> = items.iter().map(|i| component_comparable_repeated_schema(i, "")).collect();
            if (key == "enum" || key == "required") && mapped.iter().all(Value::is_string) {
                let mut strings: Vec<&str> = mapped.iter().filter_map(Value::as_str).collect();
                // Python sorts str by code point; Rust's str ordering is byte
                // order of UTF-8, which is the same order.
                strings.sort_unstable();
                return Value::Array(strings.into_iter().map(|s| json!(s)).collect());
            }
            Value::Array(mapped)
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().filter(|k| k.as_str() != "x-element-path").collect();
            keys.sort_unstable();
            let mut out = Map::new();
            for k in keys {
                out.insert(k.clone(), component_comparable_repeated_schema(&map[k], k));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn component_content_field_schema(name: &str, path: &str, element: &Map<String, Value>) -> Value {
    let element_type = get(element, "type").clone();
    let schema: Value = match element_type.as_str() {
        Some("text") => json!({
            "type": "string",
            "minLength": get(element, "min_length"),
            "maxLength": get(element, "max_length"),
        }),
        Some("image") => {
            let key = component_image_prompt_key(element);
            let mut props = Map::new();
            props.insert(key.into(), json!({"type": "string", "description": component_image_prompt_description(element)}));
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": props,
                "required": [key],
            })
        }
        Some("text-list") => json!({
            "type": "array",
            "items": {
                "type": "string",
                "minLength": get(element, "min_item_length"),
                "maxLength": get(element, "max_item_length"),
            },
            "minItems": get(element, "min_items"),
            "maxItems": get(element, "max_items"),
        }),
        Some("table") => {
            let (header, body) = table_text_limits(element);
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "columns": {
                        "type": "array",
                        "items": {"type": "string", "minLength": header.0, "maxLength": header.1},
                        "minItems": get(element, "min_columns"),
                        "maxItems": get(element, "max_columns"),
                    },
                    "rows": {
                        "type": "array",
                        "items": {
                            "type": "array",
                            "items": {"type": "string", "minLength": body.0, "maxLength": body.1},
                            "minItems": get(element, "min_columns"),
                            "maxItems": get(element, "max_columns"),
                        },
                        "minItems": get(element, "min_rows"),
                        "maxItems": get(element, "max_rows"),
                    },
                },
                "required": ["columns", "rows"],
            })
        }
        Some("chart") => chart_content_schema(element),
        Some("infographic") => infographic_content_schema(element),
        _ => json!({}),
    };
    let Value::Object(mut out) = without_none_values(&schema) else { unreachable!("schema is an object") };
    out.insert("title".into(), json!(component_content_field_title(name)));
    out.insert("x-element-type".into(), element_type);
    out.insert("x-element-path".into(), json!(path));
    Value::Object(out)
}

fn infographic_text_item_schema(hierarchy: bool) -> Value {
    let mut properties = json!({
        "heading": {"type": "string"},
        "description": {"type": "string"},
        "label": {"type": "string"},
        "focus": {"type": "string"},
        "icon": {
            "type": "object",
            "additionalProperties": false,
            "properties": {"url": {"type": "string"}, "color": {"type": "string"}},
            "required": ["url", "color"],
        },
    });
    if hierarchy {
        properties["id"] = json!({"type": "string"});
        properties["parent_id"] = json!({"type": ["string", "null"]});
    }
    let mut out = json!({"type": "object", "additionalProperties": false, "properties": properties});
    if hierarchy {
        out["required"] = json!(["id", "heading"]);
    }
    out
}

fn infographic_data_content_schema(infographic_type: &str) -> Value {
    let mut properties = Map::new();
    properties.insert("type".into(), json!({"type": "string", "const": infographic_type}));
    let mut required = vec![json!("type")];
    match infographic_type {
        "progress_bar" | "gauge" => {
            properties.insert("min_value".into(), json!({"type": "number"}));
            properties.insert("max_value".into(), json!({"type": "number"}));
            properties.insert("value".into(), json!({"type": "number"}));
            required.extend([json!("min_value"), json!("max_value"), json!("value")]);
        }
        "gantt" => {
            let position = json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "column": {"type": "integer", "minimum": 0},
                    "offset": {"type": "number", "minimum": 0, "maximum": 1},
                },
                "required": ["column", "offset"],
            });
            properties.insert(
                "columns".into(),
                json!({
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {"label": {"type": "string"}},
                        "required": ["label"],
                    },
                }),
            );
            properties.insert(
                "rows".into(),
                json!({
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "label": {"type": "string"},
                            "items": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "additionalProperties": false,
                                    "properties": {
                                        "name": {"type": "string"},
                                        "start": position,
                                        "end": position,
                                    },
                                    "required": ["name", "start", "end"],
                                },
                            },
                        },
                        "required": ["label", "items"],
                    },
                }),
            );
            required.extend([json!("columns"), json!("rows")]);
        }
        "comparison_matrix" => {
            let mut item_schema = infographic_text_item_schema(false);
            item_schema["properties"]["values"] = json!({"type": "array", "items": {"type": "string"}});
            item_schema["required"] = json!(["heading", "values"]);
            properties.insert("criteria".into(), json!({"type": "array", "minItems": 1, "items": {"type": "string"}}));
            properties.insert("items".into(), json!({"type": "array", "minItems": 1, "items": item_schema}));
            required.extend([json!("criteria"), json!("items")]);
        }
        _ => {
            let hierarchy = matches!(infographic_type, "org_chart" | "decision_tree");
            let mut item_schema = infographic_text_item_schema(hierarchy);
            if matches!(infographic_type, "conversion_funnel" | "vertical_funnel") {
                item_schema["properties"]["value"] = json!({"type": "number"});
                item_schema["required"] = json!(["value", "heading"]);
            }
            if infographic_type == "mind_map" {
                item_schema["properties"]["items"] = json!({"type": "array", "items": infographic_text_item_schema(false)});
            }
            let mut items = Map::new();
            items.insert("type".into(), json!("array"));
            items.insert("minItems".into(), json!(1));
            if matches!(infographic_type, "conversion_funnel" | "vertical_funnel") {
                items.insert("maxItems".into(), json!(8));
            }
            items.insert("items".into(), item_schema);
            properties.insert("items".into(), Value::Object(items));
            required.push(json!("items"));
            let extra: &[&str] = match infographic_type {
                "pillar_framework" => &["title"],
                "transformation_hub" | "risk_matrix" => &["center_label"],
                "before_after" => &["before_label", "after_label"],
                "impact_effort_matrix" => &["x_axis_label", "y_axis_label", "low_label", "high_label"],
                _ => &[],
            };
            for field in extra {
                properties.insert((*field).into(), json!({"type": "string"}));
                required.push(json!(field));
            }
            if infographic_type == "radial_cycle" {
                properties.insert("center_image".into(), json!({"type": ["string", "null"]}));
            }
            if infographic_type == "customer_journey" {
                properties.insert("start_color".into(), json!({"type": ["string", "null"]}));
            }
        }
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": properties,
        "required": required,
    })
}

fn infographic_content_schema(element: &Map<String, Value>) -> Value {
    let infographic_type = get(element, "data").get("type").and_then(Value::as_str);
    if let Some(t) = infographic_type.filter(|t| INFOGRAPHIC_TYPES.contains(t)) {
        return json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {"data": infographic_data_content_schema(t)},
            "required": ["data"],
        });
    }
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "data": {
                "oneOf": [
                    infographic_data_content_schema("progress_bar"),
                    infographic_data_content_schema("gauge"),
                ],
            },
        },
        "required": ["data"],
    })
}

/// `_without_none_values`: drops `null` dict values recursively.
#[must_use]
pub fn without_none_values(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k.clone(), without_none_values(v))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(without_none_values).collect()),
        other => other.clone(),
    }
}

fn chart_content_schema(element: &Map<String, Value>) -> Value {
    let mut properties = Map::new();
    properties.insert("chart_type".into(), json!({"type": "string", "enum": CHART_TYPE_VALUES}));
    if let Some(title) = get(element, "title").as_str()
        && !py_strip_is_empty(title)
    {
        properties.insert("title".into(), json!({"type": "string"}));
    }
    properties.insert("categories".into(), json!({"type": "array", "items": {"type": "string"}, "maxItems": 24}));
    properties.insert(
        "series".into(),
        json!({
            "type": "array",
            "items": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "name": {"type": "string"},
                    "values": {"type": "array", "items": {"type": "number"}, "maxItems": 24},
                },
                "required": ["name", "values"],
            },
            "maxItems": 12,
        }),
    );
    let required: Vec<Value> = properties.keys().map(|k| json!(k)).collect();
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": properties,
        "required": required,
    })
}

/// `_component_content_field_title`.
#[must_use]
pub fn component_content_field_title(name: &str) -> String {
    let joined = name.split('_').filter(|p| !p.is_empty()).map(super::pyutil::py_capitalize).collect::<Vec<_>>().join(" ");
    if joined.is_empty() { name.to_owned() } else { joined }
}

fn component_image_prompt_key(element: &Map<String, Value>) -> &'static str {
    if get(element, "is_icon") == &Value::Bool(true) { "icon_query" } else { "image_prompt" }
}

fn component_image_prompt_description(element: &Map<String, Value>) -> &'static str {
    if get(element, "is_icon") == &Value::Bool(true) {
        "Search query for the replacement icon."
    } else {
        "Prompt for the replacement image."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_token() {
        assert_eq!(component_numeric_name_token("card_1_title").as_deref(), Some("_1"));
        assert_eq!(component_numeric_name_token("card_12").as_deref(), Some("_12"));
        assert_eq!(component_numeric_name_token("card_1a_2").as_deref(), Some("_2"));
        assert_eq!(component_numeric_name_token("card"), None);
        assert_eq!(component_prefix_name_token("left_title").as_deref(), Some("left_"));
        assert_eq!(component_prefix_name_token("_x"), None);
    }

    #[test]
    fn titles() {
        assert_eq!(component_content_field_title("card_title"), "Card Title");
        assert_eq!(component_content_field_title("__"), "__");
    }

    /// Bundled templates (set `PRESENTON_TEMPLATES_DIR` / `TEMPLATES_DIR` to the
    /// upstream `templates/`): same schema bytes as Python.
    #[test]
    fn bundled_templates_match_python() {
        use sha2::Digest as _;
        let Some(root) = std::env::var_os("TEMPLATES_DIR").or_else(|| std::env::var_os("PRESENTON_TEMPLATES_DIR")) else {
            return;
        };
        let expected: Value = serde_json::from_str(include_str!("../../tests/fixtures/template_v2_schema_hashes.json")).expect("fixture");
        for (name, want) in expected.as_object().expect("object") {
            let path = std::path::Path::new(&root).join(name).join("template.json");
            let data: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("template")).expect("json");
            let schema = get_template_schema(&json!({"layouts": data["layouts"]})).expect("schema");
            let digest = sha2::Sha256::digest(super::super::pyutil::dumps(&schema).as_bytes());
            let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(hex, want["schema_sha256"].as_str().expect("hash"), "{name}");
            let groups: Vec<Value> = data["layouts"]
                .as_array()
                .expect("layouts")
                .iter()
                .flat_map(|l| l["components"].as_array().cloned().unwrap_or_default())
                .map(|c| json!(get_repeated_top_level_group_schema_name(c["elements"].as_array().map_or(&[][..], Vec::as_slice))))
                .collect();
            assert_eq!(Value::Array(groups), want["groups"], "{name}");
        }
    }
}
