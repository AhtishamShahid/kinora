//! `ChartSnapshot` for `<canvas data-presenton-chart>` without running Chart.js: the
//! configuration after the deck runtime's hydration (`renderTemplateCharts`), and per-element
//! styles resolved the way Chart.js 4 resolves them for the options the renderer emits.
//! Chart.js-computed values (`scales` bounds, merged defaults inside `options`) are not
//! reproduced; the PPTX mapper does not read them.

use presenton_export::snapshot::ChartSnapshot;
use serde_json::{Map, Value, json};

use super::dom::Element;
use super::snapshot::plain;

fn obj(v: &mut Value) -> Option<&mut Map<String, Value>> {
    v.as_object_mut()
}

/// The hydrated configuration (`renderTemplateCharts`).
#[must_use]
pub fn hydrate(mut config: Value) -> Value {
    let mut options = config.get("options").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
    if let Some(o) = obj(&mut options) {
        // Chart.js always materialises `options.scales`.
        o.entry("scales").or_insert_with(|| json!({}));
        o.insert("animation".into(), json!(false));
        o.insert("responsive".into(), json!(false));
        o.insert("maintainAspectRatio".into(), json!(false));
        if let Some(scales) = o.get_mut("scales").and_then(Value::as_object_mut) {
            for scale in scales.values_mut() {
                if let Some(t) = scale.get_mut("ticks").and_then(Value::as_object_mut)
                    && t.remove("presentonFormat").is_some_and(|v| truthy(&v))
                {
                    t.insert("callback".into(), json!("function"));
                }
                if let Some(t) = scale.get_mut("r").and_then(|r| r.get_mut("ticks")).and_then(Value::as_object_mut)
                    && t.remove("presentonFormat").is_some_and(|v| truthy(&v))
                {
                    t.insert("callback".into(), json!("function"));
                }
            }
        }
        if let Some(dl) = o.get_mut("plugins").and_then(|p| p.get_mut("datalabels")).and_then(Value::as_object_mut)
            && !dl.is_empty()
        {
            dl.insert("formatter".into(), json!("function"));
            dl.remove("presentonOutsideColor");
            dl.remove("presentonPosition");
        }
    }
    if let Some(c) = obj(&mut config) {
        c.insert("options".into(), options);
    }
    if let Some(ds) = config.pointer_mut("/data/datasets").and_then(Value::as_array_mut) {
        for d in ds {
            if let Some(m) = d.as_object_mut()
                && m.get("presentonBarRadius").is_some_and(|v| v.as_object().is_some_and(|o| !o.is_empty()))
            {
                m.insert("borderRadius".into(), json!("function"));
                m.remove("presentonBarRadius");
            }
        }
    }
    config
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn per_element(v: Option<&Value>, n: usize, default: &Value) -> Vec<Value> {
    (0..n)
        .map(|k| match v {
            Some(Value::Array(a)) if !a.is_empty() => a[k % a.len()].clone(),
            Some(Value::Array(_)) | None => default.clone(),
            Some(x) => x.clone(),
        })
        .collect()
}

/// Snapshot of a chart canvas, `None` when the canvas carries no configuration.
#[must_use]
pub fn snapshot(el: &Element) -> Option<ChartSnapshot> {
    let config: Value = serde_json::from_str(el.attr("data-chart-config")?).ok()?;
    let config = hydrate(config);
    let kind = config.get("type").and_then(Value::as_str).unwrap_or("").to_owned();
    let labels = config.pointer("/data/labels").and_then(Value::as_array).cloned().unwrap_or_default();
    let datasets = config.pointer("/data/datasets").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut resolved = Vec::new();
    for d in &datasets {
        let ty = d.get("type").and_then(Value::as_str).unwrap_or(&kind).to_owned();
        let n = d.get("data").and_then(Value::as_array).map_or(0, Vec::len);
        let point_like = matches!(ty.as_str(), "line" | "radar" | "scatter" | "bubble");
        let arc_like = matches!(ty.as_str(), "pie" | "doughnut" | "polarArea");
        let pick = |point_key: &str, key: &str| d.get(point_key).filter(|_| point_like).or_else(|| d.get(key));
        let default_color = json!("rgba(0,0,0,0.1)");
        let bg = per_element(pick("pointBackgroundColor", "backgroundColor"), n, &default_color);
        let bc = per_element(pick("pointBorderColor", "borderColor"), n, &if arc_like { json!("#fff") } else { default_color.clone() });
        let bw_default = if point_like { json!(1) } else if arc_like { json!(2) } else { json!(0) };
        let bw = per_element(pick("pointBorderWidth", "borderWidth"), n, &bw_default);
        let dataset = if matches!(ty.as_str(), "line" | "radar") {
            json!({
                "backgroundColor": d.get("backgroundColor").cloned().unwrap_or(json!("rgba(0,0,0,0.1)")),
                "borderColor": d.get("borderColor").cloned().unwrap_or(json!("rgba(0,0,0,0.1)")),
                "borderWidth": d.get("borderWidth").cloned().unwrap_or(json!(3)),
                "fill": d.get("fill").cloned().unwrap_or(json!(false)),
                "tension": d.get("tension").cloned().unwrap_or(json!(0)),
            })
        } else {
            Value::Null
        };
        resolved.push(json!({
            "type": ty,
            "visible": !d.get("hidden").is_some_and(truthy),
            "backgroundColor": bg,
            "borderColor": bc,
            "borderWidth": bw,
            "dataset": dataset,
        }));
    }
    Some(ChartSnapshot {
        kind,
        labels: labels.iter().map(plain).collect(),
        datasets: datasets.iter().map(plain).collect(),
        options: plain(config.get("options").unwrap_or(&Value::Null)),
        resolved,
        scales: Value::Null,
    })
}
