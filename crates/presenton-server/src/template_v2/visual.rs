//! The visual-data pass of `templates/v2/certified_generation.py`: detect
//! chart/table/list/infographic regions drawn as shapes or images and
//! replace them with editable elements.

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::case_sensitive_file_extension_comparisons, clippy::implicit_hasher, clippy::items_after_statements, clippy::needless_pass_by_value)]

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::certified::{Bounds, element_at_path, element_at_path_mut, element_bounds, merge_bounds, strip_decorative_fields};

type Res<T> = Result<T, String>;

const VISUAL_DATA_REGION_TYPES: &[&str] = &["container", "group", "image"];

/// `model_dump(exclude_none=True)` of a full dump: drop `null` fields.
fn exclude_none(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().filter(|(_, c)| !c.is_null()).map(|(k, c)| (k.clone(), exclude_none(c))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(exclude_none).collect()),
        other => other.clone(),
    }
}

fn content_preview(element: &Value) -> Value {
    // `_element_content_preview` (shared with the semantic pass).
    let truthy = |k: &str| element.get(k).filter(|v| super::pyutil::py_truthy(v)).map(super::pyutil::py_str);
    let s = match element.get("type").and_then(Value::as_str) {
        Some("text") => element
            .get("runs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|r| r.is_object())
            .map(|r| ["text", "latex"].iter().find_map(|k| r.get(*k).filter(|v| super::pyutil::py_truthy(v)).map(super::pyutil::py_str)).unwrap_or_default())
            .collect::<String>(),
        Some("text-list") => super::pyutil::dumps_unicode(element.get("items").unwrap_or(&json!([]))),
        Some("image") => truthy("prompt").or_else(|| truthy("data")).unwrap_or_default(),
        Some("chart") => truthy("title").or_else(|| truthy("chart_type")).unwrap_or_default(),
        _ => return Value::Null,
    };
    json!(s.chars().take(240).collect::<String>())
}

fn candidates(elements: &[Value]) -> Vec<Value> {
    fn visit(element: &Value, path: String, out: &mut Vec<Value>) {
        if !element.is_object() {
            return;
        }
        let t = element.get("type").and_then(Value::as_str);
        if let (Some(t), Some(b)) = (t, element_bounds(element))
            && VISUAL_DATA_REGION_TYPES.contains(&t)
            && !(t == "image" && element.get("is_icon") == Some(&Value::Bool(true)))
            && b.width >= 24.0
            && b.height >= 12.0
        {
            out.push(json!({
                "path": path,
                "type": t,
                "name": element.get("name").cloned().unwrap_or(Value::Null),
                "position": {"x": b.x, "y": b.y},
                "size": {"width": b.width, "height": b.height},
                "content_preview": content_preview(element),
            }));
        }
        if let Some(c) = element.get("child").filter(|c| c.is_object()) {
            visit(c, format!("{path}.child"), out);
        }
        if let Some(children) = element.get("children").and_then(Value::as_array) {
            for (i, c) in children.iter().enumerate() {
                visit(c, format!("{path}.children.{i}"), out);
            }
        }
    }
    let mut out = Vec::new();
    for (i, e) in elements.iter().enumerate() {
        visit(e, format!("elements.{i}"), &mut out);
    }
    out
}

/// `_visual_data_generation_payload`.
#[must_use]
pub fn visual_data_generation_payload(source_layout: &Value) -> (Value, HashSet<String>) {
    let elements = source_layout["elements"].as_array().cloned().unwrap_or_default();
    let candidates = candidates(&elements);
    let paths = candidates.iter().filter_map(|c| c["path"].as_str().map(str::to_owned)).collect();
    (
        json!({
            "source_layout": {"id": source_layout["id"], "description": source_layout["description"]},
            "indexed_elements": elements.iter().enumerate().map(|(i, e)| json!({"source_index": i, "element": strip_decorative_fields(e)})).collect::<Vec<_>>(),
            "visual_region_candidates": candidates,
        }),
        paths,
    )
}

fn top_level_index(path: &str) -> Option<usize> {
    let rest = path.strip_prefix("elements.")?;
    (!rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())).then(|| rest.parse().ok()).flatten()
}

fn data_path_ext(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(|s| s.split('?').next().unwrap_or("").to_lowercase())
}

fn chart_target_is_covered_by_later_raster(target: &Value, path: &str, source: &[Value]) -> bool {
    let Some(index) = top_level_index(path) else { return false };
    if target.get("type").and_then(Value::as_str) != Some("image") || !data_path_ext(target.get("data")).is_some_and(|d| d.ends_with(".svg")) {
        return false;
    }
    let Some(tb) = element_bounds(target) else { return false };
    let area = tb.width * tb.height;
    if area <= 0.0 {
        return false;
    }
    for sibling in source.iter().skip(index + 1) {
        let raster = data_path_ext(sibling.get("data")).is_some_and(|d| [".png", ".jpg", ".jpeg", ".webp"].iter().any(|e| d.ends_with(e)));
        if sibling.get("type").and_then(Value::as_str) != Some("image") || !raster {
            continue;
        }
        let Some(sb) = element_bounds(sibling) else { continue };
        let ow = ((tb.x + tb.width).min(sb.x + sb.width) - tb.x.max(sb.x)).max(0.0);
        let oh = ((tb.y + tb.height).min(sb.y + sb.height) - tb.y.max(sb.y)).max(0.0);
        if ow * oh / area >= 0.8 {
            return true;
        }
    }
    false
}

fn contains(outer: Bounds, inner: Bounds) -> bool {
    let t = 0.5;
    outer.x <= inner.x + t && outer.y <= inner.y + t && outer.x + outer.width + t >= inner.x + inner.width && outer.y + outer.height + t >= inner.y + inner.height
}

/// `_validate_visual_data_replacement_plan`.
pub fn validate_visual_data_replacement_plan(plan: &Value, candidate_paths: &HashSet<String>, source: &[Value]) -> Res<()> {
    for r in plan["replacements"].as_array().into_iter().flatten() {
        let path = r["path"].as_str().unwrap_or("");
        if !candidate_paths.contains(path) {
            return Err(format!("visual data replacement references unknown candidate {path}"));
        }
        let target = element_at_path(source, path)?;
        let bounds = element_bounds(target).filter(|b| b.width > 0.0 && b.height > 0.0).ok_or_else(|| format!("visual data replacement has no usable bounds: {path}"))?;
        let mut consumed = Vec::new();
        for cp in r["consumed_paths"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if top_level_index(cp).is_none() {
                return Err(format!("visual replacement consumed_paths must reference top-level source elements: {cp}"));
            }
            if let Some(b) = element_bounds(element_at_path(source, cp)?) {
                consumed.push(Some(b));
            }
        }
        let region = merge_bounds(std::iter::once(Some(bounds)).chain(consumed)).ok_or_else(|| format!("visual replacement has no combined source bounds: {path}"))?;
        let kind = r["kind"].as_str().unwrap_or("");
        if kind == "chart" && chart_target_is_covered_by_later_raster(target, path, source) {
            return Err(format!("chart replacement targets a background surface covered by a later raster image: {path}"));
        }
        let rb = if kind == "text-list" {
            bounds
        } else {
            let rb = Bounds { x: super::certified::num(&r["position"]["x"]).unwrap_or(f64::NAN), y: super::certified::num(&r["position"]["y"]).unwrap_or(f64::NAN), width: super::certified::num(&r["size"]["width"]).unwrap_or(f64::NAN), height: super::certified::num(&r["size"]["height"]).unwrap_or(f64::NAN) };
            if ![rb.x, rb.y, rb.width, rb.height].iter().all(|v| v.is_finite()) {
                return Err("replacement bounds must contain only finite numbers".into());
            }
            if rb.width <= 0.0 || rb.height <= 0.0 {
                return Err(format!("visual data replacement must have positive size: {path}"));
            }
            if !contains(region, rb) {
                return Err(format!("visual data replacement bounds must stay inside candidate and consumed source region: {path}"));
            }
            rb
        };
        if kind == "infographic" && r["data"]["type"] != "metric" && target.get("type").and_then(Value::as_str) != Some("image") {
            return Err(format!("complete infographic replacements must target one image: {path}"));
        }
        if kind == "infographic" {
            renderer_infographic_data(&r["data"])?;
        }
        if kind == "chart" && (rb.width < 80.0 || rb.height < 60.0) {
            return Err(format!("chart replacement must be at least 80x60 px: {path}"));
        }
    }
    Ok(())
}

fn pick(item: &Value, keys: &[&str]) -> Value {
    Value::Object(item.as_object().map(|m| m.iter().filter(|(k, _)| keys.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default())
}

fn omit(item: &Value, keys: &[&str]) -> Value {
    Value::Object(item.as_object().map(|m| m.iter().filter(|(k, _)| !keys.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default())
}

fn graph_to_mind_map_items(items: &[Value]) -> Res<Vec<Value>> {
    let mut order: Vec<String> = Vec::new();
    let mut nodes: Map<String, Value> = Map::new();
    let mut parents: Vec<(String, Option<String>)> = Vec::new();
    for item in items {
        let mut data = exclude_none(item);
        let obj = data.as_object_mut().ok_or("invalid graph item")?;
        let id = obj.shift_remove("id").map(|v| super::pyutil::py_str(&v)).unwrap_or_default();
        let parent = obj.shift_remove("parent_id").and_then(|v| v.as_str().map(str::to_owned));
        if let Some(Value::Object(icon)) = obj.get("icon").cloned() {
            obj.insert("icon".into(), icon.get("url").cloned().unwrap_or(Value::Null));
        }
        obj.insert("items".into(), json!([]));
        if !nodes.contains_key(&id) {
            order.push(id.clone());
        }
        nodes.insert(id.clone(), data);
        parents.retain(|(p, _)| *p != id);
        parents.push((id, parent));
    }
    // Attach children bottom-up so nested nodes are complete when moved.
    let parent_of = |id: &str| parents.iter().find(|(p, _)| p == id).and_then(|(_, p)| p.clone());
    for id in &order {
        if let Some(p) = parent_of(id)
            && !nodes.contains_key(&p)
        {
            return Err(format!("mind map node {} has unknown parent", crate::llm::utils::py_repr(&json!(id))));
        }
    }
    fn build(id: &str, nodes: &Map<String, Value>, order: &[String], parent_of: &dyn Fn(&str) -> Option<String>) -> Value {
        let mut node = nodes[id].clone();
        let children: Vec<Value> = order.iter().filter(|c| parent_of(c).as_deref() == Some(id)).map(|c| build(c, nodes, order, parent_of)).collect();
        node["items"] = Value::Array(children);
        node
    }
    let roots: Vec<Value> = order.iter().filter(|id| parent_of(id).is_none()).map(|id| build(id, &nodes, &order, &parent_of)).collect();
    if roots.is_empty() {
        return Err("mind map must contain a root node".into());
    }
    Ok(roots)
}

/// `_renderer_infographic_data`.
fn renderer_infographic_data(data: &Value) -> Res<Value> {
    let mut payload = exclude_none(data);
    let obj = payload.as_object_mut().ok_or("invalid infographic data")?;
    let structure = obj.shift_remove("type").and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
    let variant = obj.shift_remove("variant").unwrap_or(Value::Null);
    let v = variant.as_str().unwrap_or("");
    let mut out = Map::new();
    out.insert("type".into(), variant.clone());
    match structure.as_str() {
        "metric" => out.extend(obj.clone()),
        "collection" => {
            let items = obj.shift_remove("items").and_then(|i| i.as_array().cloned()).unwrap_or_default();
            let rendered: Vec<Value> = if matches!(v, "conversion_funnel" | "vertical_funnel") {
                items.iter().map(|i| pick(i, &["value", "heading", "description"])).collect()
            } else {
                items.iter().map(|i| omit(i, &["value", "values", "id", "parent_id"])).collect()
            };
            let allowed: &[&str] = match v {
                "pillar_framework" => &["title"],
                "transformation_hub" => &["center_label"],
                "radial_cycle" => &["center_image"],
                "before_after" => &["before_label", "after_label"],
                _ => &[],
            };
            out.extend(obj.iter().filter(|(k, _)| allowed.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())));
            out.insert("items".into(), Value::Array(rendered));
        }
        "graph" => {
            let items = data["items"].as_array().cloned().unwrap_or_default();
            let rendered = if v == "mind_map" { graph_to_mind_map_items(&items)? } else { items.iter().map(|i| pick(&exclude_none(i), &["id", "parent_id", "heading", "description"])).collect() };
            out.insert("items".into(), Value::Array(rendered));
        }
        "matrix" => {
            let items = obj.shift_remove("items").and_then(|i| i.as_array().cloned()).unwrap_or_default();
            if v == "gantt" {
                out.insert("columns".into(), Value::Array(obj.get("columns").and_then(Value::as_array).into_iter().flatten().map(|l| json!({"label": l})).collect()));
                out.insert("rows".into(), obj.get("rows").cloned().unwrap_or(json!([])));
            } else if v == "comparison_matrix" {
                out.insert("criteria".into(), obj.get("criteria").cloned().unwrap_or(json!([])));
                out.insert("items".into(), Value::Array(items.iter().map(|i| pick(i, &["icon", "heading", "values"])).collect()));
            } else {
                let allowed: &[&str] = if v == "risk_matrix" { &["center_label"] } else { &["x_axis_label", "y_axis_label", "low_label", "high_label"] };
                out.extend(obj.iter().filter(|(k, _)| allowed.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())));
                out.insert("items".into(), Value::Array(items.iter().map(|i| pick(i, &["icon", "heading", "description", "focus"])).collect()));
            }
        }
        other => return Err(format!("unsupported visual infographic structure: {other}")),
    }
    let typed: crate::template_schema::InfographicData = serde_json::from_value(Value::Object(out)).map_err(|e| e.to_string())?;
    serde_json::to_value(typed).map_err(|e| e.to_string())
}

fn table_cell_element(cell: &Value) -> Value {
    let mut out = Map::new();
    let obj = cell.as_object().cloned().unwrap_or_default();
    for (k, v) in &obj {
        if k != "text" && !v.is_null() {
            out.insert(k.clone(), v.clone());
        }
    }
    let mut run = json!({"text": obj.get("text").cloned().unwrap_or(Value::Null)});
    if let Some(font @ Value::Object(_)) = obj.get("font") {
        run["font"] = font.clone();
    }
    out.insert("runs".into(), json!([run]));
    Value::Object(out)
}

fn replacement_element(target: &Value, r: &Value) -> Res<Value> {
    let path = r["path"].as_str().unwrap_or("");
    let tb = element_bounds(target).ok_or_else(|| format!("replacement target has no bounds: {path}"))?;
    let kind = r["kind"].as_str().unwrap_or("");
    let (position, size) = if kind == "text-list" {
        (json!({"x": tb.x, "y": tb.y}), json!({"width": tb.width, "height": tb.height}))
    } else {
        (r["position"].clone(), r["size"].clone())
    };
    let mut out = Map::new();
    out.insert("type".into(), json!(kind));
    out.insert("position".into(), position);
    out.insert("size".into(), size);
    let name = target.get("name").filter(|n| super::pyutil::py_truthy(n)).map_or_else(|| kind.to_owned(), super::pyutil::py_str);
    out.insert("name".into(), json!(name));
    out.insert("decorative".into(), json!(false));
    if let Some(rot) = target.get("rotation").and_then(super::certified::num) {
        out.insert("rotation".into(), json!(rot));
    }
    let mut data = r.as_object().cloned().unwrap_or_default();
    for k in ["kind", "path", "consumed_paths", "position", "size"] {
        data.shift_remove(k);
    }
    match kind {
        "chart" => out.extend(data),
        "table" => {
            let columns: Vec<Value> = data.get("columns").and_then(Value::as_array).into_iter().flatten().map(table_cell_element).collect();
            let rows: Vec<Value> = data.get("rows").and_then(Value::as_array).into_iter().flatten().map(|row| Value::Array(row.as_array().into_iter().flatten().map(table_cell_element).collect())).collect();
            let (c, n) = (columns.len(), rows.len());
            out.insert("columns".into(), Value::Array(columns));
            out.insert("rows".into(), Value::Array(rows));
            out.insert("min_columns".into(), json!(c.div_ceil(2)));
            out.insert("max_columns".into(), json!(c));
            out.insert("min_rows".into(), json!(n.div_ceil(2)));
            out.insert("max_rows".into(), json!(n));
        }
        "text-list" => {
            let items: Vec<String> = data.shift_remove("items").and_then(|i| i.as_array().cloned()).unwrap_or_default().iter().map(super::pyutil::py_str).collect();
            let max_len = items.iter().map(|i| super::pyutil::py_len(i)).max().unwrap_or(0).max(1);
            out.extend(data);
            let count = items.len();
            out.insert("items".into(), Value::Array(items.into_iter().map(|t| json!([{"text": t}])).collect()));
            out.insert("min_items".into(), json!(count.div_ceil(2)));
            out.insert("max_items".into(), json!(count));
            out.insert("min_item_length".into(), json!((max_len + 1) / 2));
            out.insert("max_item_length".into(), json!(max_len));
        }
        "infographic" => {
            data.insert("data".into(), renderer_infographic_data(&r["data"])?);
            out.extend(data);
        }
        other => return Err(format!("unsupported visual data replacement kind: {other}")),
    }
    Ok(Value::Object(out))
}

/// `_apply_visual_data_replacement_plan`: the new `RawSlideLayout` dump.
pub fn apply_visual_data_replacement_plan(source_layout: &Value, plan: &Value) -> Res<Value> {
    let mut data = source_layout.clone();
    let mut elements = data["elements"].as_array().cloned().unwrap_or_default();
    for r in plan["replacements"].as_array().into_iter().flatten() {
        for cp in r["consumed_paths"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let index = top_level_index(cp).ok_or_else(|| format!("visual replacement consumed_paths must reference top-level source elements: {cp}"))?;
            *elements.get_mut(index).ok_or("list index out of range")? = json!({"type": "group", "children": [], "name": "consumed_visual_source"});
        }
        let path = r["path"].as_str().unwrap_or("");
        let converted = replacement_element(element_at_path(&elements, path)?, r)?;
        *element_at_path_mut(&mut elements, path)? = converted;
    }
    data["elements"] = Value::Array(elements);
    // `RawSlideLayout.model_validate(...)` then `model_dump(exclude_none=True)`.
    let layouts = crate::template_schema::normalize_raw_slide_layout(&data)?;
    Ok(layouts)
}
