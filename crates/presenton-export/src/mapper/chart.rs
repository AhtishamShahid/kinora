//! Chart.js canvases → native PPTX charts (decision `export-native-charts`).
//!
//! export-core draws charts as pictures; Presenton exports them as editable
//! charts instead. The data, series, type and colours come from the chart
//! configuration `snapshot.js` captured through `Chart.getChart`.

use serde_json::{Map, Value, json};

use super::{SlideMapper, css};
use crate::snapshot::ChartSnapshot;

fn color(v: &Value) -> Option<css::Rgba> {
    v.as_str().and_then(css::color)
}

/// First colour of a resolved option (a value or an array of them).
fn first_color(v: &Value) -> Option<css::Rgba> {
    match v {
        Value::Array(a) => a.iter().find_map(color),
        other => color(other),
    }
}

fn colors(v: &Value) -> Vec<css::Rgba> {
    match v {
        Value::Array(a) => a.iter().filter_map(color).collect(),
        other => color(other).into_iter().collect(),
    }
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty() && s != "false",
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        Some(Value::Object(_)) => true,
        _ => false,
    }
}

/// PPTX chart kind for a Chart.js type (per dataset; `fill` turns a line into an area).
fn kind(t: &str, horizontal: bool, fill: bool) -> &'static str {
    match t {
        "bar" if horizontal => "horizontalBar",
        "line" if fill => "area",
        "line" => "line",
        "pie" | "polarArea" => "pie",
        "doughnut" => "doughnut",
        "radar" => "radar",
        "scatter" => "scatter",
        "bubble" => "bubble",
        _ => "bar",
    }
}

fn opacity(c: css::Rgba) -> Option<f64> {
    (c.a < 1.0).then_some(c.a)
}

/// The chart model for canvas node `i`, or `None` when the chart has no data.
#[allow(clippy::too_many_lines)] // one Chart.js config → one model, field by field
pub(crate) fn chart_model(m: &SlideMapper<'_>, i: usize, c: &ChartSnapshot) -> Option<Value> {
    if c.datasets.is_empty() {
        return None;
    }
    let n = m.node(i);
    let o = &c.options;
    let horizontal = o.get("indexAxis").and_then(Value::as_str) == Some("y");
    let base_fill = c.datasets.first().is_some_and(|d| truthy(d.get("fill")));
    let base = kind(&c.kind, horizontal, base_fill && c.kind == "line");
    let circular = matches!(base, "pie" | "doughnut");

    let mut datasets = Vec::new();
    for (k, d) in c.datasets.iter().enumerate() {
        let resolved = c.resolved.get(k).cloned().unwrap_or(Value::Null);
        if resolved.get("visible") == Some(&Value::Bool(false)) {
            continue;
        }
        let mut ds = Map::new();
        if let Some(l) = d.get("label").and_then(Value::as_str) {
            ds.insert("name".into(), json!(l));
        }
        let own_type = d.get("type").and_then(Value::as_str).unwrap_or(&c.kind);
        let fill = truthy(d.get("fill"));
        let dk = kind(own_type, horizontal, fill && own_type == "line");
        if dk != base {
            ds.insert("chart_type".into(), json!(dk));
        }
        let data = d.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut values = Vec::new();
        let mut xs = Vec::new();
        let mut rs = Vec::new();
        let mut xy = false;
        for p in &data {
            if let Value::Object(pt) = p {
                xy = true;
                values.push(pt.get("y").and_then(number));
                xs.push(pt.get("x").and_then(number));
                rs.push(pt.get("r").and_then(number));
            } else {
                values.push(number(p));
            }
        }
        ds.insert("values".into(), json!(values));
        if xy {
            ds.insert("x_values".into(), json!(xs));
            if dk == "bubble" {
                ds.insert("bubble_sizes".into(), json!(rs));
            }
        }
        let bg = resolved.get("backgroundColor").cloned().or_else(|| d.get("backgroundColor").cloned()).unwrap_or(Value::Null);
        let border = resolved.get("borderColor").cloned().or_else(|| d.get("borderColor").cloned()).unwrap_or(Value::Null);
        let line_like = matches!(dk, "line" | "radar" | "scatter");
        if circular || matches!(dk, "bar" | "horizontalBar") && matches!(&bg, Value::Array(a) if distinct(a)) {
            let cs = colors(&bg);
            ds.insert("point_colors".into(), json!(cs.iter().map(css::Rgba::hex).collect::<Vec<_>>()));
            ds.insert("point_opacities".into(), json!(cs.iter().map(|c| c.a).collect::<Vec<_>>()));
            if let Some(c0) = cs.first() {
                ds.insert("color".into(), json!(c0.hex()));
            }
        } else if line_like || dk == "area" {
            if let Some(c) = first_color(&border) {
                ds.insert("color".into(), json!(c.hex()));
                if let Some(a) = opacity(c) {
                    ds.insert("color_opacity".into(), json!(a));
                }
            }
            if (fill || dk == "area" || dk == "radar")
                && let Some(c) = first_color(&bg)
            {
                ds.insert("fill_color".into(), json!(c.hex()));
                if let Some(a) = opacity(c) {
                    ds.insert("fill_opacity".into(), json!(a));
                }
            }
            if let Some(t) = d.get("tension").and_then(number) {
                ds.insert("smooth".into(), json!(t > 0.0));
            }
        } else if let Some(c) = first_color(&bg) {
            ds.insert("color".into(), json!(c.hex()));
            if let Some(a) = opacity(c) {
                ds.insert("color_opacity".into(), json!(a));
            }
        }
        if let Some(w) = resolved.get("borderWidth").and_then(|v| match v {
            Value::Array(a) => a.first().and_then(number),
            other => number(other),
        }) {
            ds.insert("border_width".into(), json!(w));
        }
        datasets.push(Value::Object(ds));
    }

    let mut ch = Map::new();
    ch.insert("shape_type".into(), json!("chart"));
    ch.insert("type".into(), json!(base));
    ch.insert("position".into(), super::pos(n.rect));
    ch.insert("categories".into(), Value::Array(c.labels.clone()));
    ch.insert("datasets".into(), Value::Array(datasets));
    ch.insert("transparent_background".into(), json!(true));
    if base == "doughnut" {
        let cutout = o.get("cutout").and_then(|v| match v {
            Value::String(s) => s.trim_end_matches('%').trim().parse::<f64>().ok(),
            other => number(other),
        });
        ch.insert("hole_size".into(), json!(cutout.unwrap_or(50.0)));
    }
    let plugins = o.get("plugins").cloned().unwrap_or(Value::Null);
    let legend = plugins.get("legend");
    let show_legend = legend.and_then(|l| l.get("display")).and_then(Value::as_bool).unwrap_or(true);
    ch.insert("show_legend".into(), json!(show_legend));
    if let Some(p) = legend.and_then(|l| l.get("position")).and_then(Value::as_str) {
        ch.insert("legend_position".into(), json!(p));
    }
    if let Some(c) = legend.and_then(|l| l.pointer("/labels/color")).and_then(color) {
        ch.insert("legend_color".into(), json!(c.hex()));
    }
    if let Some(t) = plugins.get("title")
        && truthy(t.get("display"))
    {
        let text = match t.get("text") {
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        if !text.is_empty() {
            ch.insert("title".into(), json!(text));
        }
        if let Some(c) = t.get("color").and_then(color) {
            ch.insert("title_color".into(), json!(c.hex()));
        }
    }
    if !circular && base != "radar" {
        axes(&mut ch, o, horizontal);
    }
    Some(Value::Object(ch))
}

fn distinct(a: &[Value]) -> bool {
    a.iter().skip(1).any(|v| Some(v) != a.first())
}

/// Category (x) and value (y) axes from `options.scales`; for horizontal bars
/// the category axis is Chart.js's `y`.
fn axes(ch: &mut Map<String, Value>, o: &Value, horizontal: bool) {
    let scales = o.get("scales").cloned().unwrap_or(Value::Null);
    let (cat, val) = if horizontal { ("y", "x") } else { ("x", "y") };
    let mut stacked = false;
    for (id, prefix) in [(cat, "x_axis"), (val, "y_axis")] {
        let Some(s) = scales.get(id) else { continue };
        stacked |= truthy(s.get("stacked"));
        if let Some(d) = s.get("display").and_then(Value::as_bool) {
            ch.insert(format!("{prefix}_visible"), json!(d));
        }
        if let Some(g) = s.pointer("/grid/display").and_then(Value::as_bool) {
            ch.insert(format!("{prefix}_major_gridlines"), json!(g));
        }
        if let Some(t) = s.pointer("/ticks/display").and_then(Value::as_bool) {
            ch.insert(format!("{prefix}_labels_visible"), json!(t));
        }
        if let Some(c) = s.pointer("/ticks/color").and_then(color) {
            ch.insert(format!("{prefix}_label_color"), json!(c.hex()));
        }
        if let Some(t) = s.get("title")
            && truthy(t.get("display"))
            && let Some(text) = t.get("text").and_then(Value::as_str)
        {
            ch.insert(format!("{prefix}_title"), json!(text));
            if let Some(c) = t.get("color").and_then(color) {
                ch.insert(format!("{prefix}_title_color"), json!(c.hex()));
            }
        }
        for (k, key) in [("min", "min"), ("max", "max")] {
            if let Some(v) = s.get(k).and_then(number) {
                ch.insert(format!("{prefix}_{key}"), json!(v));
            }
        }
        if let Some(v) = s.pointer("/ticks/stepSize").and_then(number) {
            ch.insert(format!("{prefix}_major_unit"), json!(v));
        }
    }
    if stacked {
        ch.insert("stacked".into(), json!(true));
    }
}
