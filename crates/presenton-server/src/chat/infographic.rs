//! `utils/infographic_catalog.py`: the native infographic catalog
//! (`data/infographic_catalog.json`, exported by
//! `tools/chat/dump_infographic_catalog.py`) and its data contract checks.

use std::collections::HashSet;
use std::sync::LazyLock;

use serde_json::{Map, Value};

use crate::chat::py;

static CATALOG: LazyLock<Vec<Value>> =
    LazyLock::new(|| serde_json::from_str(include_str!("data/infographic_catalog.json")).unwrap_or_default());

/// `INFOGRAPHIC_CATALOG` in order.
#[must_use]
pub fn catalog() -> &'static [Value] {
    &CATALOG
}

/// `INFOGRAPHIC_BY_TYPE[t]`.
#[must_use]
pub fn by_type(t: &str) -> Option<&'static Value> {
    CATALOG.iter().find(|e| e.get("type").and_then(Value::as_str) == Some(t))
}

/// The catalog types joined like `", ".join(INFOGRAPHIC_BY_TYPE)`.
#[must_use]
pub fn supported_types() -> String {
    CATALOG.iter().filter_map(|e| e.get("type").and_then(Value::as_str)).collect::<Vec<_>>().join(", ")
}

/// `search_infographic_catalog`.
#[must_use]
pub fn search(infographic_type: Option<&str>, query: Option<&str>) -> Vec<Value> {
    if let Some(t) = infographic_type {
        return by_type(t).cloned().into_iter().collect();
    }
    let q = crate::generation::text::casefold(py::strip(query.unwrap_or("")));
    CATALOG
        .iter()
        .filter(|e| {
            if q.is_empty() {
                return true;
            }
            let hay = ["type", "name", "category", "best_for"]
                .iter()
                .map(|k| e.get(*k).map(crate::llm::utils::py_str).unwrap_or_default())
                .collect::<Vec<_>>()
                .join(" ");
            crate::generation::text::casefold(&hay).contains(&q)
        })
        .cloned()
        .collect()
}

/// `infographic_default_size`.
#[must_use]
pub fn default_size(t: &str) -> Value {
    by_type(t).and_then(|e| e.get("default_size")).cloned().unwrap_or(Value::Null)
}

fn is_num(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Number(_)))
}

fn non_blank_str(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::String(s)) if !py::strip(s).is_empty())
}

/// `normalize_infographic_data`.
pub fn normalize_data(infographic_type: &str, data: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut normalized = data.clone();
    match normalized.get("type") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s == infographic_type => {}
        Some(_) => return Err("data.type must match infographicType when it is supplied.".into()),
    }
    normalized.insert("type".into(), Value::String(infographic_type.to_owned()));

    if matches!(infographic_type, "progress_bar" | "gauge") {
        let values: Vec<Option<&Value>> = ["min_value", "max_value", "value"].iter().map(|k| normalized.get(*k)).collect();
        if !values.iter().all(|v| is_num(*v)) {
            return Err(format!("{infographic_type} requires numeric min_value, max_value, and value."));
        }
        let f: Vec<f64> = values.iter().map(|v| v.and_then(Value::as_f64).unwrap_or(0.0)).collect();
        if f[1] <= f[0] {
            return Err("max_value must be greater than min_value.".into());
        }
        if f[2] < f[0] || f[2] > f[1] {
            return Err("value must be between min_value and max_value.".into());
        }
        return Ok(normalized);
    }

    if infographic_type == "gantt" {
        let columns = normalized.get("columns").and_then(Value::as_array).filter(|c| !c.is_empty());
        let Some(columns) = columns else { return Err("gantt requires a non-empty columns array.".into()) };
        if !columns.iter().all(|c| c.as_object().is_some_and(|c| non_blank_str(c.get("label")))) {
            return Err("Every gantt column must contain a non-empty label.".into());
        }
        let Some(rows) = normalized.get("rows").and_then(Value::as_array).filter(|r| !r.is_empty()) else {
            return Err("gantt requires a non-empty rows array.".into());
        };
        if !rows.iter().all(|r| r.get("label").is_some_and(Value::is_string) && r.get("items").is_some_and(Value::is_array)) {
            return Err("Every gantt row must contain label and items fields.".into());
        }
        return Ok(normalized);
    }

    let Some(items) = normalized.get("items").and_then(Value::as_array).filter(|i| !i.is_empty()) else {
        return Err(format!("{infographic_type} requires a non-empty items array."));
    };
    let required: &[&str] = match infographic_type {
        "pillar_framework" => &["title"],
        "transformation_hub" | "risk_matrix" => &["center_label"],
        "before_after" => &["before_label", "after_label"],
        "impact_effort_matrix" => &["x_axis_label", "y_axis_label", "low_label", "high_label"],
        _ => &[],
    };
    for field in required {
        if !non_blank_str(normalized.get(*field)) {
            return Err(format!("{infographic_type} requires a non-empty {field} string."));
        }
    }
    if matches!(infographic_type, "risk_matrix" | "impact_effort_matrix") && items.len() != 4 {
        return Err(format!("{infographic_type} requires exactly four items."));
    }
    if infographic_type == "before_after" && (items.len() < 2 || items.len() % 2 != 0) {
        return Err("before_after requires an even number of at least two items.".into());
    }
    if matches!(infographic_type, "conversion_funnel" | "vertical_funnel")
        && !items.iter().all(|i| i.get("heading").is_some_and(Value::is_string) && is_num(i.get("value")))
    {
        return Err(format!("Every {infographic_type} item requires a heading and numeric value."));
    }
    if infographic_type == "comparison_matrix" {
        let criteria = normalized.get("criteria").and_then(Value::as_array).filter(|c| !c.is_empty());
        let Some(criteria) = criteria.filter(|c| c.iter().all(|x| non_blank_str(Some(x)))) else {
            return Err("comparison_matrix requires a non-empty criteria string array.".into());
        };
        if !items.iter().all(|i| {
            i.get("heading").is_some_and(Value::is_string) && i.get("values").and_then(Value::as_array).is_some_and(|v| v.len() == criteria.len())
        }) {
            return Err("Every comparison_matrix item needs one value for each criterion.".into());
        }
    }
    if matches!(infographic_type, "org_chart" | "decision_tree") {
        let ids: Vec<&str> = items.iter().filter_map(|i| i.get("id").and_then(Value::as_str)).collect();
        let known: HashSet<&str> = ids.iter().copied().collect();
        if ids.len() != items.len() || known.len() != ids.len() {
            return Err(format!("{infographic_type} requires a unique string id on every item."));
        }
        let bad = items.iter().any(|i| match i.get("parent_id") {
            None | Some(Value::Null) => false,
            Some(Value::String(p)) => !known.contains(p.as_str()),
            Some(_) => true,
        });
        if bad {
            return Err(format!("Every {infographic_type} parent_id must reference another item id."));
        }
    }
    Ok(normalized)
}
