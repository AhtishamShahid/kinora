//! Native, editable charts: `ppt/charts/chartN.xml` plus an embedded workbook
//! holding the same data.

use std::fmt::Write as _;
use std::io::{Cursor, Write};

use serde_json::Value;

use crate::dml::{emu, esc, int, solid_fill, srgb};
use crate::model::{Chart, ChartDataset};

/// Series colours used when a dataset has none.
pub const PALETTE: [&str; 8] = [
    "#7C3AED", "#06B6D4", "#F97316", "#EC4899", "#22C55E", "#EAB308", "#3B82F6", "#A855F7",
];

const TEXT_COLOR: &str = "#475569";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Bar { horizontal: bool },
    Line,
    Area,
    Pie,
    Doughnut,
    Scatter,
    Bubble,
    Radar,
}

impl Kind {
    fn of(name: &str) -> Self {
        match name {
            "horizontalBar" => Kind::Bar { horizontal: true },
            "line" => Kind::Line,
            "area" => Kind::Area,
            "pie" => Kind::Pie,
            "doughnut" => Kind::Doughnut,
            "scatter" => Kind::Scatter,
            "bubble" => Kind::Bubble,
            "radar" => Kind::Radar,
            // `bar`, `polarArea` and unknown names.
            _ => Kind::Bar { horizontal: false },
        }
    }

    fn xy(self) -> bool {
        matches!(self, Kind::Scatter | Kind::Bubble)
    }

    fn round(self) -> bool {
        matches!(self, Kind::Pie | Kind::Doughnut)
    }

    /// Series drawn as lines (outline only, markers).
    fn lines(self) -> bool {
        matches!(self, Kind::Line | Kind::Scatter | Kind::Radar)
    }
}

/// Excel column name for a 0-based index.
fn col(mut i: usize) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b'A' + u8::try_from(i % 26).unwrap_or(0));
        if i < 26 {
            break;
        }
        i = i / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

fn fmt_num(v: f64) -> String {
    if v.is_finite() {
        format!("{v}")
    } else {
        "0".into()
    }
}

fn cat_label(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Worksheet layout: which column holds what for each series.
struct Layout {
    categories: Vec<String>,
    rows: usize,
    /// Per series: (name column, x column, y column, size column).
    series: Vec<(usize, Option<usize>, usize, Option<usize>)>,
}

fn layout(c: &Chart, kind: Kind) -> Layout {
    let rows = c
        .datasets
        .iter()
        .map(|d| d.values.len())
        .max()
        .unwrap_or(0)
        .max(c.categories.as_ref().map_or(0, Vec::len));
    let categories: Vec<String> = (0..rows)
        .map(|i| {
            c.categories
                .as_ref()
                .and_then(|cs| cs.get(i))
                .map_or_else(|| (i + 1).to_string(), cat_label)
        })
        .collect();
    let mut next = 1;
    let series = c
        .datasets
        .iter()
        .map(|_| {
            if kind.xy() {
                let x = next;
                let y = next + 1;
                let size = (kind == Kind::Bubble).then_some(next + 2);
                next += if size.is_some() { 3 } else { 2 };
                (y, Some(x), y, size)
            } else {
                let y = next;
                next += 1;
                (y, None, y, None)
            }
        })
        .collect();
    Layout {
        categories,
        rows,
        series,
    }
}

fn values(d: &ChartDataset, rows: usize) -> Vec<f64> {
    (0..rows)
        .map(|i| d.values.get(i).copied().flatten().unwrap_or(0.0))
        .collect()
}

fn x_values(d: &ChartDataset, rows: usize) -> Vec<f64> {
    #[allow(clippy::cast_precision_loss)]
    (0..rows)
        .map(|i| {
            d.x_values
                .as_ref()
                .and_then(|x| x.get(i).copied().flatten())
                .unwrap_or((i + 1) as f64)
        })
        .collect()
}

fn sizes(d: &ChartDataset, rows: usize) -> Vec<f64> {
    (0..rows)
        .map(|i| {
            d.bubble_sizes
                .as_ref()
                .and_then(|x| x.get(i).copied().flatten())
                .unwrap_or(1.0)
        })
        .collect()
}

fn series_name(d: &ChartDataset, i: usize) -> String {
    d.name
        .clone()
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| format!("Series {}", i + 1))
}

fn series_color(d: &ChartDataset, i: usize) -> String {
    d.color
        .clone()
        .filter(|c| crate::dml::try_parse_color(c).is_some())
        .unwrap_or_else(|| PALETTE[i % PALETTE.len()].to_owned())
}

/// Text properties block with one colour (and an optional size in px).
fn tx_pr(out: &mut String, color: &str, size_px: Option<f64>) {
    out.push_str("<c:txPr><a:bodyPr/><a:lstStyle/><a:p><a:pPr><a:defRPr");
    if let Some(sz) = size_px {
        let _ = write!(out, r#" sz="{}""#, int(sz * 75.0).clamp(100, 400_000));
    }
    out.push('>');
    solid_fill(out, color, None);
    out.push_str(r#"</a:defRPr></a:pPr><a:endParaRPr lang="en-US"/></a:p></c:txPr>"#);
}

fn str_ref(out: &mut String, tag: &str, formula: &str, items: &[String]) {
    let _ = write!(
        out,
        "<c:{tag}><c:strRef><c:f>{formula}</c:f><c:strCache><c:ptCount val=\"{}\"/>",
        items.len()
    );
    for (i, v) in items.iter().enumerate() {
        let _ = write!(out, r#"<c:pt idx="{i}"><c:v>{}</c:v></c:pt>"#, esc(v));
    }
    let _ = write!(out, "</c:strCache></c:strRef></c:{tag}>");
}

fn num_ref(out: &mut String, tag: &str, formula: &str, items: &[f64]) {
    let _ = write!(
        out,
        "<c:{tag}><c:numRef><c:f>{formula}</c:f><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val=\"{}\"/>",
        items.len()
    );
    for (i, v) in items.iter().enumerate() {
        let _ = write!(out, r#"<c:pt idx="{i}"><c:v>{}</c:v></c:pt>"#, fmt_num(*v));
    }
    let _ = write!(out, "</c:numCache></c:numRef></c:{tag}>");
}

fn range(column: usize, rows: usize) -> String {
    let c = col(column);
    format!("Sheet1!${c}$2:${c}${}", rows + 1)
}

fn data_labels(out: &mut String, d: &ChartDataset, kind: Kind) {
    let texts = d
        .data_label_texts
        .as_ref()
        .filter(|t| t.iter().any(Option::is_some));
    let any = [
        d.data_label_show_value,
        d.data_label_show_percentage,
        d.data_label_show_category_name,
        d.data_label_show_series_name,
    ]
    .contains(&Some(true));
    if !any && texts.is_none() {
        return;
    }
    let color = d.data_label_color.as_deref().unwrap_or(TEXT_COLOR);
    let size = d.data_label_font_size;
    let pos = d
        .data_label_position
        .as_deref()
        .and_then(|p| label_position(kind, p));
    let flags = |out: &mut String, val: bool| {
        if let Some(p) = pos {
            let _ = write!(out, r#"<c:dLblPos val="{p}"/>"#);
        }
        let _ = write!(
            out,
            r#"<c:showLegendKey val="0"/><c:showVal val="{}"/><c:showCatName val="{}"/><c:showSerName val="{}"/><c:showPercent val="{}"/><c:showBubbleSize val="0"/>"#,
            u8::from(val),
            u8::from(d.data_label_show_category_name == Some(true)),
            u8::from(d.data_label_show_series_name == Some(true)),
            u8::from(d.data_label_show_percentage == Some(true) && kind.round()),
        );
    };
    out.push_str("<c:dLbls>");
    if let Some(texts) = texts {
        for (i, t) in texts.iter().enumerate() {
            let Some(t) = t else { continue };
            let _ = write!(
                out,
                r#"<c:dLbl><c:idx val="{i}"/><c:tx><c:rich><a:bodyPr/><a:lstStyle/><a:p><a:r>"#
            );
            out.push_str("<a:rPr lang=\"en-US\"");
            if let Some(sz) = size {
                let _ = write!(out, r#" sz="{}""#, int(sz * 75.0).clamp(100, 400_000));
            }
            out.push('>');
            solid_fill(out, color, None);
            let _ = write!(
                out,
                "</a:rPr><a:t>{}</a:t></a:r></a:p></c:rich></c:tx>",
                esc(t)
            );
            out.push_str("<c:spPr><a:noFill/><a:ln><a:noFill/></a:ln></c:spPr>");
            flags(out, true);
            out.push_str("</c:dLbl>");
        }
    }
    out.push_str("<c:spPr><a:noFill/><a:ln><a:noFill/></a:ln></c:spPr>");
    tx_pr(out, color, size);
    // Percentages are only meaningful (and only valid) on pie-like charts;
    // elsewhere fall back to showing the value.
    let val = d.data_label_show_value == Some(true)
        || (d.data_label_show_percentage == Some(true) && !kind.round());
    flags(out, val);
    out.push_str("</c:dLbls>");
}

fn label_position(kind: Kind, p: &str) -> Option<&'static str> {
    match kind {
        Kind::Bar { .. } => Some(match p {
            "outside" | "top" | "outEnd" => "outEnd",
            "base" | "inBase" => "inBase",
            "end" | "inEnd" => "inEnd",
            _ => "ctr",
        }),
        Kind::Line | Kind::Scatter => Some(match p {
            "outside" | "top" | "t" => "t",
            "bottom" | "base" | "b" => "b",
            "left" | "l" => "l",
            "right" | "r" => "r",
            _ => "ctr",
        }),
        Kind::Pie => Some(match p {
            "outside" | "outEnd" => "outEnd",
            "end" | "inEnd" => "inEnd",
            "best" | "bestFit" => "bestFit",
            _ => "ctr",
        }),
        _ => None,
    }
}

fn marker(out: &mut String, d: &ChartDataset, color: &str) {
    let show = d.show_markers.unwrap_or(true);
    let size = d.marker_size.map_or(8, |s| int(s * 2.0)).clamp(2, 72);
    let _ = write!(
        out,
        r#"<c:marker><c:symbol val="{}"/><c:size val="{size}"/><c:spPr>"#,
        if show { "circle" } else { "none" }
    );
    solid_fill(out, color, None);
    out.push_str(r#"<a:ln w="9525">"#);
    solid_fill(out, color, None);
    out.push_str("</a:ln></c:spPr></c:marker>");
}

#[allow(clippy::too_many_lines)]
fn series(out: &mut String, c: &Chart, kind: Kind, lay: &Layout) {
    for (i, d) in c.datasets.iter().enumerate() {
        let (name_col, x_col, y_col, size_col) = lay.series[i];
        let color = series_color(d, i);
        let _ = write!(out, r#"<c:ser><c:idx val="{i}"/><c:order val="{i}"/>"#);
        str_ref(
            out,
            "tx",
            &format!("Sheet1!${}$1", col(name_col)),
            &[series_name(d, i)],
        );
        // Series shape properties: area fill (not for line-like charts) and outline.
        out.push_str("<c:spPr>");
        if kind.lines() {
            out.push_str("<a:noFill/>");
        } else if let Some(g) = d.fill_gradient.as_ref().filter(|g| !g.stops.is_empty()) {
            crate::dml::grad_fill(out, g, d.fill_opacity.filter(|o| *o < 1.0));
        } else {
            solid_fill(
                out,
                d.fill_color.as_deref().unwrap_or(&color),
                d.fill_opacity,
            );
        }
        let width = d.border_width.unwrap_or(2.0).max(0.0);
        if (kind.lines() && d.show_line == Some(false)) || width == 0.0 {
            out.push_str("<a:ln><a:noFill/></a:ln>");
        } else {
            let _ = write!(out, r#"<a:ln w="{}">"#, emu(width));
            solid_fill(out, &color, d.color_opacity);
            out.push_str("</a:ln>");
        }
        out.push_str("</c:spPr>");
        if matches!(kind, Kind::Bar { .. } | Kind::Bubble) {
            out.push_str(r#"<c:invertIfNegative val="0"/>"#);
        }
        if kind.lines() {
            marker(out, d, &color);
        }
        if let Some(points) = &d.point_colors {
            for (p, pc) in points.iter().enumerate().take(lay.rows) {
                let op = d.point_opacities.as_ref().and_then(|o| o.get(p).copied());
                let _ = write!(out, r#"<c:dPt><c:idx val="{p}"/>"#);
                if matches!(kind, Kind::Bar { .. } | Kind::Bubble) {
                    out.push_str(r#"<c:invertIfNegative val="0"/>"#);
                }
                if kind.lines() {
                    let _ = write!(out, r"<c:marker><c:spPr>");
                    solid_fill(out, pc, op);
                    out.push_str("</c:spPr></c:marker>");
                }
                out.push_str("<c:bubble3D val=\"0\"/><c:spPr>");
                solid_fill(out, pc, op);
                match d.point_border_colors.as_ref().and_then(|b| b.get(p)) {
                    Some(bc) => {
                        let bop = d
                            .point_border_opacities
                            .as_ref()
                            .and_then(|o| o.get(p).copied());
                        let _ = write!(out, r#"<a:ln w="{}">"#, emu(width));
                        solid_fill(out, bc, bop);
                        out.push_str("</a:ln>");
                    }
                    None => out.push_str("<a:ln><a:noFill/></a:ln>"),
                }
                out.push_str("</c:spPr></c:dPt>");
            }
        }
        data_labels(out, d, kind);
        let ys = values(d, lay.rows);
        if kind.xy() {
            num_ref(
                out,
                "xVal",
                &range(x_col.unwrap_or(0), lay.rows),
                &x_values(d, lay.rows),
            );
            num_ref(out, "yVal", &range(y_col, lay.rows), &ys);
            if let Some(sc) = size_col {
                num_ref(out, "bubbleSize", &range(sc, lay.rows), &sizes(d, lay.rows));
                out.push_str(r#"<c:bubble3D val="0"/>"#);
            }
        } else {
            str_ref(out, "cat", &range(0, lay.rows), &lay.categories);
            num_ref(out, "val", &range(y_col, lay.rows), &ys);
        }
        if matches!(kind, Kind::Line | Kind::Scatter) && d.smooth == Some(true) {
            out.push_str(r#"<c:smooth val="1"/>"#);
        }
        out.push_str("</c:ser>");
    }
}

struct Axis<'a> {
    tag: &'a str,
    id: u32,
    cross: u32,
    pos: &'a str,
    gridlines: bool,
    visible: bool,
    labels: bool,
    color: &'a str,
    min: Option<f64>,
    max: Option<f64>,
    major: Option<f64>,
}

fn axis(out: &mut String, a: &Axis<'_>) {
    let _ = write!(
        out,
        r#"<c:{tag}><c:axId val="{}"/><c:scaling><c:orientation val="minMax"/>"#,
        a.id,
        tag = a.tag
    );
    if let Some(m) = a.max.filter(|v| v.is_finite()) {
        let _ = write!(out, r#"<c:max val="{}"/>"#, fmt_num(m));
    }
    if let Some(m) = a.min.filter(|v| v.is_finite()) {
        let _ = write!(out, r#"<c:min val="{}"/>"#, fmt_num(m));
    }
    let _ = write!(
        out,
        r#"</c:scaling><c:delete val="0"/><c:axPos val="{}"/>"#,
        a.pos
    );
    if a.gridlines {
        out.push_str(r#"<c:majorGridlines><c:spPr><a:ln w="9525"><a:solidFill>"#);
        srgb(out, a.color, Some(0.12));
        out.push_str("</a:solidFill></a:ln></c:spPr></c:majorGridlines>");
    }
    if a.tag == "valAx" {
        out.push_str(r#"<c:numFmt formatCode="General" sourceLinked="1"/>"#);
    }
    let _ = write!(
        out,
        r#"<c:majorTickMark val="none"/><c:minorTickMark val="none"/><c:tickLblPos val="{}"/>"#,
        if a.labels && a.visible {
            "nextTo"
        } else {
            "none"
        }
    );
    out.push_str("<c:spPr><a:noFill/>");
    if a.visible {
        out.push_str(r#"<a:ln w="9525"><a:solidFill>"#);
        srgb(out, a.color, Some(0.55));
        out.push_str("</a:solidFill></a:ln>");
    } else {
        out.push_str("<a:ln><a:noFill/></a:ln>");
    }
    out.push_str("</c:spPr>");
    tx_pr(out, a.color, None);
    let _ = write!(
        out,
        r#"<c:crossAx val="{}"/><c:crosses val="autoZero"/>"#,
        a.cross
    );
    if a.tag == "catAx" {
        out.push_str(r#"<c:auto val="1"/><c:lblAlgn val="ctr"/><c:lblOffset val="100"/><c:noMultiLvlLbl val="0"/>"#);
    } else {
        out.push_str(r#"<c:crossBetween val="between"/>"#);
        if let Some(u) = a.major.filter(|v| v.is_finite() && *v > 0.0) {
            let _ = write!(out, r#"<c:majorUnit val="{}"/>"#, fmt_num(u));
        }
    }
    let _ = write!(out, "</c:{}>", a.tag);
}

/// `chartN.xml` for a chart; the embedded workbook is relationship `rId1`.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn chart_xml(c: &Chart) -> String {
    let kind = Kind::of(&c.kind);
    let lay = layout(c, kind);
    let stacked = c.stacked == Some(true);
    let mut s = String::from(crate::package::DECL);
    s.push_str(r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">"#);
    s.push_str(r#"<c:date1904 val="0"/><c:lang val="en-US"/><c:roundedCorners val="0"/><c:chart>"#);
    match c.title.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(t) => {
            s.push_str(
                "<c:title><c:tx><c:rich><a:bodyPr/><a:lstStyle/><a:p><a:r><a:rPr lang=\"en-US\">",
            );
            solid_fill(&mut s, c.title_color.as_deref().unwrap_or(TEXT_COLOR), None);
            let _ = write!(
                s,
                r#"</a:rPr><a:t>{}</a:t></a:r></a:p></c:rich></c:tx><c:overlay val="0"/></c:title><c:autoTitleDeleted val="0"/>"#,
                esc(t)
            );
        }
        None => s.push_str(r#"<c:autoTitleDeleted val="1"/>"#),
    }
    s.push_str("<c:plotArea><c:layout/>");
    let grouping = if stacked { "stacked" } else { "standard" };
    match kind {
        Kind::Bar { horizontal } => {
            let _ = write!(
                s,
                r#"<c:barChart><c:barDir val="{}"/><c:grouping val="{}"/>"#,
                if horizontal { "bar" } else { "col" },
                if stacked { "stacked" } else { "clustered" }
            );
            series(&mut s, c, kind, &lay);
            if let Some(g) = c.bar_gap_width {
                let _ = write!(s, r#"<c:gapWidth val="{}"/>"#, int(g).clamp(0, 500));
            }
            if stacked {
                s.push_str(r#"<c:overlap val="100"/>"#);
            }
            s.push_str(r#"<c:axId val="10"/><c:axId val="20"/></c:barChart>"#);
        }
        Kind::Line => {
            let _ = write!(s, r#"<c:lineChart><c:grouping val="{grouping}"/>"#);
            series(&mut s, c, kind, &lay);
            s.push_str(r#"<c:marker val="1"/><c:axId val="10"/><c:axId val="20"/></c:lineChart>"#);
        }
        Kind::Area => {
            let _ = write!(s, r#"<c:areaChart><c:grouping val="{grouping}"/>"#);
            series(&mut s, c, kind, &lay);
            s.push_str(r#"<c:axId val="10"/><c:axId val="20"/></c:areaChart>"#);
        }
        Kind::Pie => {
            s.push_str(r#"<c:pieChart><c:varyColors val="1"/>"#);
            series(&mut s, c, kind, &lay);
            s.push_str("</c:pieChart>");
        }
        Kind::Doughnut => {
            s.push_str(r#"<c:doughnutChart><c:varyColors val="1"/>"#);
            series(&mut s, c, kind, &lay);
            let _ = write!(
                s,
                r#"<c:holeSize val="{}"/></c:doughnutChart>"#,
                c.hole_size.map_or(50, int).clamp(10, 90)
            );
        }
        Kind::Scatter => {
            s.push_str(r#"<c:scatterChart><c:scatterStyle val="line"/>"#);
            series(&mut s, c, kind, &lay);
            s.push_str(r#"<c:axId val="10"/><c:axId val="20"/></c:scatterChart>"#);
        }
        Kind::Bubble => {
            s.push_str(r#"<c:bubbleChart><c:varyColors val="1"/>"#);
            series(&mut s, c, kind, &lay);
            s.push_str(r#"<c:bubbleScale val="100"/><c:showNegBubbles val="0"/><c:axId val="10"/><c:axId val="20"/></c:bubbleChart>"#);
        }
        Kind::Radar => {
            s.push_str(r#"<c:radarChart><c:radarStyle val="marker"/>"#);
            series(&mut s, c, kind, &lay);
            s.push_str(r#"<c:axId val="10"/><c:axId val="20"/></c:radarChart>"#);
        }
    }
    if !kind.round() {
        let horizontal = kind == Kind::Bar { horizontal: true };
        let x_color = c.x_axis_label_color.as_deref().unwrap_or(TEXT_COLOR);
        let y_color = c.y_axis_label_color.as_deref().unwrap_or(TEXT_COLOR);
        let x = Axis {
            tag: if kind.xy() { "valAx" } else { "catAx" },
            id: 10,
            cross: 20,
            // Both value axes of XY charts keep `l`, as the reference output does.
            pos: if horizontal || kind.xy() { "l" } else { "b" },
            gridlines: c.x_axis_major_gridlines.unwrap_or(true),
            visible: c.x_axis_visible.unwrap_or(true),
            labels: c.x_axis_labels_visible.unwrap_or(true),
            color: x_color,
            min: c.x_axis_min.filter(|_| kind.xy()),
            max: c.x_axis_max.filter(|_| kind.xy()),
            major: c.x_axis_major_unit.filter(|_| kind.xy()),
        };
        let y = Axis {
            tag: "valAx",
            id: 20,
            cross: 10,
            pos: if horizontal { "b" } else { "l" },
            gridlines: c.y_axis_major_gridlines.unwrap_or(true),
            visible: c.y_axis_visible.unwrap_or(true),
            labels: c.y_axis_labels_visible.unwrap_or(true),
            color: y_color,
            min: c.y_axis_min,
            max: c.y_axis_max,
            major: c.y_axis_major_unit,
        };
        axis(&mut s, &x);
        axis(&mut s, &y);
    }
    let background = |s: &mut String| {
        s.push_str("<c:spPr>");
        if c.transparent_background == Some(true) {
            s.push_str("<a:noFill/>");
        } else {
            solid_fill(s, c.background_color.as_deref().unwrap_or("#FFFFFF"), None);
        }
        s.push_str("<a:ln><a:noFill/></a:ln></c:spPr>");
    };
    background(&mut s);
    s.push_str("</c:plotArea>");
    if c.show_legend != Some(false) {
        let pos = match c.legend_position.as_deref() {
            Some("top") => "t",
            Some("left") => "l",
            Some("right") => "r",
            _ => "b",
        };
        let _ = write!(s, r#"<c:legend><c:legendPos val="{pos}"/>"#);
        if !kind.round() {
            for (i, d) in c.datasets.iter().enumerate() {
                if d.hide_legend_entry == Some(true) {
                    let _ = write!(
                        s,
                        r#"<c:legendEntry><c:idx val="{i}"/><c:delete val="1"/></c:legendEntry>"#
                    );
                }
            }
        }
        s.push_str(r#"<c:overlay val="0"/><c:spPr><a:noFill/><a:ln><a:noFill/></a:ln></c:spPr>"#);
        tx_pr(
            &mut s,
            c.legend_color.as_deref().unwrap_or(TEXT_COLOR),
            None,
        );
        s.push_str("</c:legend>");
    }
    s.push_str(r#"<c:plotVisOnly val="1"/><c:dispBlanksAs val="gap"/></c:chart>"#);
    background(&mut s);
    tx_pr(&mut s, TEXT_COLOR, None);
    s.push_str(
        r#"<c:externalData r:id="rId1"><c:autoUpdate val="0"/></c:externalData></c:chartSpace>"#,
    );
    s
}

type Columns = (Vec<f64>, Option<Vec<f64>>, Option<Vec<f64>>);

/// The embedded workbook with the chart data (inline strings, one sheet).
pub fn workbook(c: &Chart) -> std::io::Result<Vec<u8>> {
    let kind = Kind::of(&c.kind);
    let lay = layout(c, kind);
    let mut sheet = String::from(crate::package::DECL);
    sheet.push_str(r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#);
    let cell_str = |s: &mut String, r: usize, ci: usize, v: &str| {
        let _ = write!(
            s,
            r#"<c r="{}{r}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
            col(ci),
            esc(v)
        );
    };
    let cell_num = |s: &mut String, r: usize, ci: usize, v: f64| {
        let _ = write!(s, r#"<c r="{}{r}"><v>{}</v></c>"#, col(ci), fmt_num(v));
    };
    // Header row.
    sheet.push_str(r#"<row r="1">"#);
    for (i, d) in c.datasets.iter().enumerate() {
        let (name_col, x_col, _, size_col) = lay.series[i];
        if let Some(x) = x_col {
            cell_str(&mut sheet, 1, x, "X");
        }
        cell_str(&mut sheet, 1, name_col, &series_name(d, i));
        if let Some(sc) = size_col {
            cell_str(&mut sheet, 1, sc, "Size");
        }
    }
    sheet.push_str("</row>");
    let cols: Vec<Columns> = c
        .datasets
        .iter()
        .map(|d| {
            (
                values(d, lay.rows),
                kind.xy().then(|| x_values(d, lay.rows)),
                (kind == Kind::Bubble).then(|| sizes(d, lay.rows)),
            )
        })
        .collect();
    for r in 0..lay.rows {
        let _ = write!(sheet, r#"<row r="{}">"#, r + 2);
        if !kind.xy() {
            cell_str(&mut sheet, r + 2, 0, &lay.categories[r]);
        }
        for (i, (ys, xs, ss)) in cols.iter().enumerate() {
            let (_, x_col, y_col, size_col) = lay.series[i];
            if let (Some(xc), Some(xs)) = (x_col, xs) {
                cell_num(&mut sheet, r + 2, xc, xs[r]);
            }
            cell_num(&mut sheet, r + 2, y_col, ys[r]);
            if let (Some(sc), Some(ss)) = (size_col, ss) {
                cell_num(&mut sheet, r + 2, sc, ss[r]);
            }
        }
        sheet.push_str("</row>");
    }
    sheet.push_str("</sheetData></worksheet>");

    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let decl = crate::package::DECL;
    let parts: [(&str, String); 5] = [
        (
            "[Content_Types].xml",
            format!(
                r#"{decl}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#
            ),
        ),
        (
            "_rels/.rels",
            format!(
                r#"{decl}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/workbook.xml",
            format!(
                r#"{decl}<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            format!(
                r#"{decl}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
            ),
        ),
        ("xl/worksheets/sheet1.xml", sheet),
    ];
    for (name, body) in parts {
        zip.start_file(name, opts).map_err(std::io::Error::other)?;
        zip.write_all(body.as_bytes())?;
    }
    Ok(zip.finish().map_err(std::io::Error::other)?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::col;

    #[test]
    fn columns() {
        assert_eq!(col(0), "A");
        assert_eq!(col(25), "Z");
        assert_eq!(col(26), "AA");
        assert_eq!(col(27), "AB");
    }
}
