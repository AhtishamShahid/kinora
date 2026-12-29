//! Charts (`c:chart` graphic frames): type, series data, axes and legend.

use serde_json::{Map, Value, json};

use super::color;
use super::num::json as jnum;
use super::shape::{Frame, name_of, pos, size};
use super::xml::Node;
use super::{Converter, SlideCtx, put};

const PALETTE: &[&str] = &["#2563EB", "#F97316", "#0EA5E9", "#10B981", "#EC4899", "#FACC15"];

const PLOTS: &[&str] = &[
    "c:barChart",
    "c:bar3DChart",
    "c:lineChart",
    "c:line3DChart",
    "c:areaChart",
    "c:area3DChart",
    "c:pieChart",
    "c:pie3DChart",
    "c:ofPieChart",
    "c:doughnutChart",
    "c:radarChart",
    "c:scatterChart",
    "c:bubbleChart",
];

fn rich_text(n: &Node) -> Option<String> {
    let mut ts = Vec::new();
    n.find_all("a:t", &mut ts);
    if ts.is_empty() {
        let mut vs = Vec::new();
        n.find_all("c:v", &mut vs);
        return vs.first().map(|v| v.text.clone());
    }
    Some(ts.iter().map(|t| t.text.as_str()).collect())
}

fn cache_points(n: Option<&Node>) -> Vec<(usize, String)> {
    let Some(n) = n else { return Vec::new() };
    let cache = n.find("c:strCache").or_else(|| n.find("c:numCache")).or_else(|| n.find("c:strLit")).or_else(|| n.find("c:numLit"));
    let Some(cache) = cache else { return Vec::new() };
    let count = cache.child("c:ptCount").and_then(|c| c.attr_i64("val")).map(|v| usize::try_from(v).unwrap_or(0));
    let pts: Vec<(usize, String)> = cache.children_named("c:pt").map(|p| (p.attr_i64("idx").and_then(|i| usize::try_from(i).ok()).unwrap_or(0), p.child("c:v").map(|v| v.text.clone()).unwrap_or_default())).collect();
    let Some(count) = count else { return pts };
    // Points may be left out of the file, but one that has a few does not get to ask for millions.
    let count = count.min(1000 + 10 * pts.len());
    let mut full: Vec<_> = (0..count).map(|i| (i, String::new())).collect();
    // The first point with a number counts.
    for (i, v) in pts.into_iter().rev() {
        if let Some(slot) = full.get_mut(i) {
            slot.1 = v;
        }
    }
    full
}

fn series_color(ser: &Node, ctx: &SlideCtx<'_>) -> Option<String> {
    let solid = |n: Option<&Node>| n.and_then(|s| s.child("a:solidFill")).and_then(color::color_child).and_then(|c| color::resolve(c, ctx.color_ctx())).map(|c| c.hex);
    let sp = ser.child("c:spPr");
    solid(sp)
        .or_else(|| solid(sp.and_then(|s| s.child("a:ln"))))
        .or_else(|| solid(ser.at(&["c:marker", "c:spPr"])))
        .or_else(|| ser.children_named("c:dPt").find_map(|d| solid(d.child("c:spPr"))))
}

/// A `CT_Boolean` child: present without `val` means true.
fn flag(n: Option<&Node>) -> bool {
    n.is_some_and(|n| n.attr_bool("val").unwrap_or(true))
}

pub fn chart(conv: &mut Converter<'_>, frame_node: &Node, data: &Node, f: &Frame, ctx: &SlideCtx<'_>) -> Option<Value> {
    let rid = data.child("c:chart").and_then(|c| c.attr("r:id"))?;
    let rel = ctx.part.target(rid)?;
    let doc = conv.pkg.xml(&rel.target)?;
    let chart = doc.child("c:chart")?;
    let plot_area = chart.child("c:plotArea")?;
    let plot = plot_area.children.iter().find(|c| PLOTS.contains(&c.name.as_str()))?;
    let bar_dir = plot.child("c:barDir").and_then(|n| n.attr("val")).unwrap_or("col");
    let grouping = plot.child("c:grouping").and_then(|n| n.attr("val")).unwrap_or("clustered");
    let stacked = matches!(grouping, "stacked" | "percentStacked");
    let chart_type = match plot.local() {
        "barChart" | "bar3DChart" => match (bar_dir, stacked) {
            ("bar", true) => "horizontal_stacked_bar",
            ("bar", false) => "horizontal_bar",
            (_, true) => "stacked_bar",
            _ => "bar",
        },
        "lineChart" | "line3DChart" => "line",
        "areaChart" | "area3DChart" => "area",
        "pieChart" | "pie3DChart" | "ofPieChart" => "pie",
        "doughnutChart" => "donut",
        "radarChart" => "radar",
        _ => "scatter",
    };
    let is_pie = matches!(chart_type, "pie" | "donut");
    let sers: Vec<&Node> = plot.children_named("c:ser").collect();
    let x_key = if matches!(plot.local(), "scatterChart" | "bubbleChart") { "c:xVal" } else { "c:cat" };
    let y_key = if matches!(plot.local(), "scatterChart" | "bubbleChart") { "c:yVal" } else { "c:val" };
    let categories: Vec<String> = sers.first().map(|s| cache_points(s.child(x_key)).into_iter().map(|(_, v)| v).collect()).unwrap_or_default();
    let mut colors = Vec::new();
    let mut series = Vec::new();
    for (i, s) in sers.iter().enumerate() {
        colors.push(series_color(s, ctx).unwrap_or_else(|| PALETTE[i % PALETTE.len()].to_owned()));
        let name = s.child("c:tx").and_then(rich_text).unwrap_or_default();
        let values: Vec<Value> = cache_points(s.child(y_key)).into_iter().map(|(_, v)| jnum(v.trim().parse::<f64>().unwrap_or(0.0))).collect();
        series.push(json!({"name": name, "values": values}));
    }
    let xy = x_key == "c:xVal";
    let cat_ax = if xy { plot_area.children_named("c:valAx").next() } else { plot_area.child("c:catAx").or_else(|| plot_area.child("c:dateAx")) };
    let val_ax = if xy { plot_area.children_named("c:valAx").nth(1) } else { plot_area.child("c:valAx") };
    let mut m = Map::new();
    put(&mut m, "type", "chart");
    put(&mut m, "position", pos(f));
    put(&mut m, "size", size(f));
    put(&mut m, "chart_type", chart_type);
    if let Some(t) = chart.child("c:title").and_then(|t| t.child("c:tx")).and_then(rich_text) {
        put(&mut m, "title", t);
    }
    put(&mut m, "colors", colors);
    put(&mut m, "x_axis", !is_pie);
    put(&mut m, "y_axis", !is_pie);
    put(&mut m, "x_axis_grid", !is_pie && cat_ax.is_some_and(|a| a.child("c:majorGridlines").is_some()));
    put(&mut m, "y_axis_grid", !is_pie && val_ax.is_some_and(|a| a.child("c:majorGridlines").is_some()));
    if !is_pie {
        if let Some(c) = [val_ax, cat_ax].into_iter().flatten().find_map(|a| a.at(&["c:majorGridlines", "c:spPr", "a:ln", "a:solidFill"])).and_then(color::color_child).and_then(|c| color::resolve(c, ctx.color_ctx())) {
            put(&mut m, "grid_color", c.hex);
        }
        let mut fills = Vec::new();
        if let Some(tx) = val_ax.and_then(|a| a.child("c:txPr")) {
            tx.find_all("a:solidFill", &mut fills);
        }
        if let Some(c) = fills.first().and_then(|f| color::color_child(f)).and_then(|c| color::resolve(c, ctx.color_ctx())) {
            put(&mut m, "axis_color", c.hex);
        }
        if let Some(t) = cat_ax.and_then(|a| a.child("c:title")).and_then(|t| t.child("c:tx")).and_then(rich_text) {
            put(&mut m, "x_axis_title", t);
        }
        if let Some(t) = val_ax.and_then(|a| a.child("c:title")).and_then(|t| t.child("c:tx")).and_then(rich_text) {
            put(&mut m, "y_axis_title", t);
        }
    }
    put(&mut m, "categories", categories);
    put(&mut m, "series", series);
    let dlbls = plot.child("c:dLbls").or_else(|| sers.first().and_then(|s| s.child("c:dLbls")));
    if let Some(d) = dlbls
        && flag(d.child("c:showVal"))
    {
        put(&mut m, "data_labels", "top");
    }
    let legend = chart.child("c:legend");
    put(&mut m, "legend", legend.is_some());
    if let Some(p) = legend.and_then(|l| l.child("c:legendPos")).and_then(|p| p.attr("val")) {
        put(
            &mut m,
            "legend_position",
            match p {
                "t" | "tr" => "top",
                "l" => "left",
                "b" => "bottom",
                _ => "right",
            },
        );
    }
    put(&mut m, "decorative", true);
    put(&mut m, "name", name_of(frame_node));
    Some(Value::Object(m))
}
