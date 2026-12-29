//! Chart.js configuration (`chartConfig` and helpers of `template-v2-json-to-html.ts`, plus
//! `markdownToPlainChartText` / `singleSeriesBarsUseCategoryColors` of `chart-data.ts`).

// The value builders return `Option` so they slot into `obj([...])`, where `None` is an
// absent (undefined) property.
#![allow(clippy::unnecessary_wraps)]

use std::sync::LazyLock;

use serde_json::{Map, Value};

use super::fonts::JS_SPACE;
use super::js;
use super::util::{Rec, arr, clamp, has_own, nn, rbool, rec, rnum, rstr, rstr_value};

pub const DEFAULT_CHART_COLORS: [&str; 8] = [
    "#7F22FE", "#155DFC", "#F59E0B", "#12B76A", "#EF4444", "#06B6D4", "#8B5CF6", "#64748B",
];
const CHART_FONT_FAMILY: &str = "Manrope, Arial, sans-serif";

/// Build a JSON object from `(key, value)` pairs, skipping `None` (JS `undefined`).
#[must_use]
pub fn obj<I: IntoIterator<Item = (&'static str, Option<Value>)>>(entries: I) -> Value {
    let mut m = Map::new();
    for (k, v) in entries {
        if let Some(v) = v {
            m.insert(k.to_owned(), v);
        }
    }
    Value::Object(m)
}

fn s(v: &str) -> Option<Value> {
    Some(Value::String(v.to_owned()))
}

fn n(v: f64) -> Option<Value> {
    Some(js::num(v))
}

fn b(v: bool) -> Option<Value> {
    Some(Value::Bool(v))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartKind {
    Bar,
    Bubble,
    HorizontalBar,
    HorizontalStackedBar,
    StackedBar,
    Line,
    Area,
    Pie,
    Donut,
    PolarArea,
    Radar,
    Scatter,
}

impl ChartKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bar => "bar",
            Self::Bubble => "bubble",
            Self::HorizontalBar => "horizontal_bar",
            Self::HorizontalStackedBar => "horizontal_stacked_bar",
            Self::StackedBar => "stacked_bar",
            Self::Line => "line",
            Self::Area => "area",
            Self::Pie => "pie",
            Self::Donut => "donut",
            Self::PolarArea => "polar_area",
            Self::Radar => "radar",
            Self::Scatter => "scatter",
        }
    }

    fn js_type(self) -> &'static str {
        match self {
            Self::Donut => "doughnut",
            Self::Area => "line",
            Self::PolarArea => "polarArea",
            Self::HorizontalBar | Self::StackedBar | Self::HorizontalStackedBar | Self::Bar => {
                "bar"
            }
            other => other.as_str(),
        }
    }

    fn pie_like(self) -> bool {
        matches!(self, Self::Pie | Self::Donut)
    }

    fn bar(self) -> bool {
        matches!(
            self,
            Self::Bar | Self::HorizontalBar | Self::StackedBar | Self::HorizontalStackedBar
        )
    }

    fn horizontal(self) -> bool {
        matches!(self, Self::HorizontalBar | Self::HorizontalStackedBar)
    }

    fn stacked(self) -> bool {
        matches!(self, Self::StackedBar | Self::HorizontalStackedBar)
    }
}

fn normalize_chart_kind_value(value: Option<&str>) -> String {
    let Some(v) = value else { return String::new() };
    let t = js::trim(v);
    // /([a-z0-9])([A-Z])/g -> "$1_$2"
    let chars: Vec<char> = t.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        out.push(c);
        if (c.is_ascii_lowercase() || c.is_ascii_digit())
            && i + 1 < chars.len()
            && chars[i + 1].is_ascii_uppercase()
        {
            out.push('_');
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        i += 1;
    }
    let lower = out.to_lowercase();
    // /[\s-]+/g -> "_", then /_+/g -> "_"
    let mut res = String::new();
    for c in lower.chars() {
        let c = if c == '-' || js::is_js_space(c) {
            '_'
        } else {
            c
        };
        if c == '_' && res.ends_with('_') {
            continue;
        }
        res.push(c);
    }
    res
}

/// `chartKindFromValue`.
#[must_use]
pub fn chart_kind_from_value(value: Option<&str>) -> ChartKind {
    match normalize_chart_kind_value(value).as_str() {
        "bubble" => ChartKind::Bubble,
        "horizontal_bar" | "bar_horizontal" => ChartKind::HorizontalBar,
        "horizontal_stacked_bar" | "stacked_horizontal_bar" => ChartKind::HorizontalStackedBar,
        "stacked_bar" | "bar_stacked" | "stacked" | "stacked_column" => ChartKind::StackedBar,
        "line" => ChartKind::Line,
        "area" => ChartKind::Area,
        "pie" => ChartKind::Pie,
        "donut" | "doughnut" => ChartKind::Donut,
        "polar" | "polar_area" => ChartKind::PolarArea,
        "radar" => ChartKind::Radar,
        "scatter" => ChartKind::Scatter,
        _ => ChartKind::Bar,
    }
}

fn is_rgb_prefix(c: &str) -> bool {
    let l = c.get(..5).map(str::to_ascii_lowercase);
    let l4 = c.get(..4).map(str::to_ascii_lowercase);
    l.as_deref() == Some("rgba(") || l4.as_deref() == Some("rgb(")
}

/// `withHash` (chart flavour).
#[must_use]
pub fn with_hash(value: Option<&str>) -> Option<String> {
    let v = value.filter(|v| !v.is_empty())?;
    let c = js::trim(v);
    if c.is_empty() {
        return None;
    }
    Some(if c.starts_with('#') || is_rgb_prefix(c) {
        c.to_owned()
    } else {
        format!("#{c}")
    })
}

fn is_hex_color(c: &str) -> bool {
    let Some(h) = c.strip_prefix('#') else {
        return false;
    };
    (h.len() == 3 || h.len() == 6) && h.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `safeChartColor`.
#[must_use]
pub fn safe_chart_color(value: Option<&str>, fallback: &str) -> String {
    let color = with_hash(value).unwrap_or_else(|| fallback.to_owned());
    if is_hex_color(&color) || is_rgb_prefix(&color) {
        color
    } else {
        fallback.to_owned()
    }
}

/// `normalizeChartColor` (renderer flavour).
#[must_use]
pub fn normalize_chart_color(value: Option<&str>) -> Option<String> {
    let v = value.filter(|v| !v.is_empty())?;
    Some(safe_chart_color(Some(v), DEFAULT_CHART_COLORS[0]))
}

/// `withAlpha`.
#[must_use]
pub fn with_alpha(color: &str, alpha: f64) -> String {
    let normalized = safe_chart_color(Some(color), DEFAULT_CHART_COLORS[0]);
    if let Some(hex) = normalized
        .strip_prefix('#')
        .filter(|_| is_hex_color(&normalized))
    {
        let raw: String = if hex.len() == 3 {
            hex.chars().flat_map(|c| [c, c]).collect()
        } else {
            hex.to_owned()
        };
        let int = u32::from_str_radix(&raw, 16).unwrap_or(0);
        return format!(
            "rgba({}, {}, {}, {})",
            (int >> 16) & 255,
            (int >> 8) & 255,
            int & 255,
            js::num_to_string(alpha)
        );
    }
    if is_rgb_prefix(&normalized) && normalized.ends_with(')') {
        let open = normalized.find('(').unwrap_or(0);
        let inner = &normalized[open + 1..normalized.len() - 1];
        if !inner.is_empty() && !inner.contains(')') {
            let channels: Vec<&str> = inner.split(',').take(3).map(js::trim).collect();
            return format!(
                "rgba({}, {})",
                channels.join(", "),
                js::num_to_string(alpha)
            );
        }
    }
    normalized
}

/// `chartValue`.
#[must_use]
pub fn chart_value(value: Option<&Value>) -> f64 {
    if let Some(d) = rnum(value) {
        return d;
    }
    let r = rec(value);
    rnum(r.get("value"))
        .or_else(|| rnum(r.get("y")))
        .or_else(|| rnum(r.get("data")))
        .unwrap_or(0.0)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChartPoint {
    pub x: f64,
    pub y: f64,
    pub r: Option<f64>,
}

#[allow(clippy::cast_precision_loss)]
fn chart_point(value: Option<&Value>, index: usize) -> ChartPoint {
    let r = rec(value);
    ChartPoint {
        x: rnum(r.get("x")).unwrap_or(index as f64 + 1.0),
        y: chart_value(value),
        r: rnum(nn(r.get("r"), r.get("radius"))),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub name: String,
    pub points: Vec<ChartPoint>,
    pub values: Vec<f64>,
}

/// `NormalizedChartData`.
#[derive(Debug, Clone, PartialEq)]
pub struct ChartData {
    pub categories: Vec<String>,
    pub colors: Vec<String>,
    pub series: Vec<Series>,
}

fn empty_series() -> Series {
    Series {
        name: "Series 1".into(),
        points: vec![ChartPoint {
            x: 1.0,
            y: 0.0,
            r: None,
        }],
        values: vec![0.0],
    }
}

fn read_color_array(value: Option<&Value>) -> Vec<String> {
    arr(value)
        .iter()
        .filter_map(|c| normalize_chart_color(rstr(Some(c))))
        .collect()
}

/// `normalizeChartData`.
#[allow(clippy::cast_precision_loss, clippy::too_many_lines)]
#[must_use]
pub fn normalize_chart_data(item: &Rec, kind: ChartKind) -> ChartData {
    struct P {
        label: String,
        value: f64,
        point: ChartPoint,
        color: Option<String>,
    }
    let points: Vec<P> = arr(item.get("data"))
        .iter()
        .enumerate()
        .map(|(i, raw)| {
            let pr = rec(Some(raw));
            let pv = Value::Object(pr.clone());
            P {
                label: rstr(pr.get("label"))
                    .map_or_else(|| format!("Value {}", i + 1), str::to_owned),
                value: chart_value(Some(&pv)),
                point: chart_point(Some(&pv), i),
                color: normalize_chart_color(rstr(pr.get("color"))),
            }
        })
        .collect();
    let mut series: Vec<Series> = arr(item.get("series"))
        .iter()
        .enumerate()
        .map(|(i, raw)| {
            let sr = rec(Some(raw));
            let raw_values = arr(nn(sr.get("values"), sr.get("data")));
            Series {
                name: rstr(sr.get("name"))
                    .map_or_else(|| format!("Series {}", i + 1), str::to_owned),
                points: raw_values
                    .iter()
                    .enumerate()
                    .map(|(k, v)| chart_point(Some(v), k))
                    .collect(),
                values: raw_values.iter().map(|v| chart_value(Some(v))).collect(),
            }
        })
        .filter(|s| !s.values.is_empty())
        .collect();
    if series.is_empty() && !points.is_empty() {
        series.push(Series {
            name: rstr(item.get("title")).unwrap_or("Series 1").to_owned(),
            points: points.iter().map(|p| p.point).collect(),
            values: points.iter().map(|p| p.value).collect(),
        });
    }
    if series.is_empty() {
        series.push(empty_series());
    }
    if kind.pie_like() && series.len() > 1 {
        series.truncate(1);
    }
    let max_len = js::min(
        24.0,
        js::max_of(
            std::iter::once(1.0)
                .chain(series.iter().map(|s| s.values.len() as f64))
                .chain(std::iter::once(points.len() as f64)),
        ),
    );
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let max_len = max_len as usize;
    let category_values = arr(item.get("categories"));
    let categories: Vec<String> = (0..max_len)
        .map(|i| {
            let v = if category_values.is_empty() {
                points
                    .get(i)
                    .map(|p| rstr_value(Some(&Value::String(p.label.clone()))))
            } else {
                Some(rstr_value(category_values.get(i)))
            }
            .unwrap_or_default();
            if v.is_empty() {
                format!("Value {}", i + 1)
            } else {
                v
            }
        })
        .collect();
    let colors = read_color_array(item.get("colors"));
    let legacy = if colors.is_empty() {
        read_color_array(nn(item.get("seriesColors"), item.get("series_colors")))
    } else {
        Vec::new()
    };
    let point_colors: Vec<String> = points.iter().filter_map(|p| p.color.clone()).collect();
    let colors = if !colors.is_empty() {
        colors
    } else if !legacy.is_empty() {
        legacy
    } else if !point_colors.is_empty() {
        point_colors
    } else {
        vec![
            normalize_chart_color(rstr(item.get("color")))
                .unwrap_or_else(|| DEFAULT_CHART_COLORS[0].to_owned()),
        ]
    };
    let len = categories.len();
    let series = series
        .into_iter()
        .map(|s| Series {
            name: s.name,
            points: (0..len)
                .map(|i| {
                    s.points.get(i).copied().unwrap_or(ChartPoint {
                        x: i as f64 + 1.0,
                        y: s.values.get(i).copied().unwrap_or(0.0),
                        r: None,
                    })
                })
                .collect(),
            values: (0..len)
                .map(|i| s.values.get(i).copied().unwrap_or(0.0))
                .collect(),
        })
        .collect();
    ChartData {
        categories,
        colors,
        series,
    }
}

fn category_colors(series: &Series, colors: &[String]) -> Vec<String> {
    (0..series.values.len())
        .map(|i| {
            if colors.is_empty() {
                DEFAULT_CHART_COLORS[i % 8].to_owned()
            } else {
                colors[i % colors.len()].clone()
            }
        })
        .collect()
}

fn series_color(colors: &[String], index: usize) -> String {
    if colors.is_empty() {
        DEFAULT_CHART_COLORS[index % 8].to_owned()
    } else {
        colors[index % colors.len()].clone()
    }
}

/// `chart-data.ts` `normalizeChartColor(color, "")`.
fn chart_data_normalize_color(color: &str) -> String {
    let t = js::trim(color);
    let v = t.strip_prefix('#').unwrap_or(t);
    if v.len() == 6 && v.bytes().all(|b| b.is_ascii_hexdigit()) {
        return v.to_uppercase();
    }
    if v.len() == 3 && v.bytes().all(|b| b.is_ascii_hexdigit()) {
        return v
            .chars()
            .flat_map(|c| [c, c])
            .collect::<String>()
            .to_uppercase();
    }
    String::new()
}

fn single_series_bars_use_category_colors(
    is_bar: bool,
    series_count: usize,
    bar_colors: &[String],
) -> bool {
    if !is_bar || series_count != 1 {
        return false;
    }
    let mut set: Vec<String> = Vec::new();
    for c in bar_colors {
        let n = chart_data_normalize_color(c);
        if !set.contains(&n) {
            set.push(n);
        }
    }
    set.len() > 1
}

fn str_array(v: &[String]) -> Option<Value> {
    Some(Value::Array(
        v.iter().map(|s| Value::String(s.clone())).collect(),
    ))
}

fn num_array(v: &[f64]) -> Option<Value> {
    Some(Value::Array(v.iter().map(|x| js::num(*x)).collect()))
}

#[allow(clippy::too_many_lines)]
fn chart_datasets(kind: ChartKind, data: &ChartData) -> Vec<Value> {
    if kind.pie_like() {
        let Some(series) = data.series.first() else {
            return Vec::new();
        };
        return vec![obj([
            ("label", s(&series.name)),
            (
                "data",
                num_array(
                    &series
                        .values
                        .iter()
                        .map(|v| js::max(0.0, *v))
                        .collect::<Vec<_>>(),
                ),
            ),
            (
                "backgroundColor",
                str_array(
                    &(0..series.values.len())
                        .map(|i| series_color(&data.colors, i))
                        .collect::<Vec<_>>(),
                ),
            ),
            ("borderColor", s("#FFFFFF")),
            ("borderWidth", n(1.0)),
            ("hoverOffset", n(0.0)),
        ])];
    }
    if kind == ChartKind::PolarArea {
        let fallback = [empty_series()];
        let list: &[Series] = if data.series.is_empty() {
            &fallback
        } else {
            &data.series
        };
        return list
            .iter()
            .enumerate()
            .map(|(i, si)| {
                let colors = if data.series.len() == 1 {
                    category_colors(si, &data.colors)
                } else {
                    si.values
                        .iter()
                        .map(|_| series_color(&data.colors, i))
                        .collect()
                };
                obj([
                    ("label", s(&si.name)),
                    ("data", num_array(&si.values)),
                    (
                        "backgroundColor",
                        str_array(
                            &colors
                                .iter()
                                .map(|c| with_alpha(c, 0.78))
                                .collect::<Vec<_>>(),
                        ),
                    ),
                    ("borderColor", str_array(&colors)),
                    ("borderWidth", n(1.0)),
                ])
            })
            .collect();
    }
    if matches!(kind, ChartKind::Scatter | ChartKind::Bubble) {
        return data
            .series
            .iter()
            .enumerate()
            .map(|(i, si)| {
                let colors = if data.series.len() == 1 {
                    category_colors(si, &data.colors)
                } else {
                    vec![series_color(&data.colors, i)]
                };
                let points: Vec<Value> = si
                    .points
                    .iter()
                    .map(|p| {
                        if kind == ChartKind::Bubble {
                            obj([("x", n(p.x)), ("y", n(p.y)), ("r", n(p.r.unwrap_or(6.0)))])
                        } else {
                            obj([("x", n(p.x)), ("y", n(p.y))])
                        }
                    })
                    .collect();
                obj([
                    ("label", s(&si.name)),
                    ("data", Some(Value::Array(points))),
                    (
                        "backgroundColor",
                        str_array(
                            &colors
                                .iter()
                                .map(|c| with_alpha(c, 0.78))
                                .collect::<Vec<_>>(),
                        ),
                    ),
                    ("borderColor", str_array(&colors)),
                    ("borderWidth", n(2.0)),
                    (
                        "pointRadius",
                        if kind == ChartKind::Scatter {
                            n(4.0)
                        } else {
                            None
                        },
                    ),
                    ("pointHoverRadius", n(4.0)),
                ])
            })
            .collect();
    }
    let line_like = matches!(kind, ChartKind::Line | ChartKind::Area);
    data.series
        .iter()
        .enumerate()
        .map(|(i, si)| {
            let color = series_color(&data.colors, i);
            let per_category = (data.series.len() == 1 && !data.colors.is_empty())
                .then(|| category_colors(si, &data.colors));
            let bar = kind.bar();
            let stacked = kind.stacked();
            let background = if kind == ChartKind::Area {
                s(&with_alpha(&color, 0.24))
            } else if line_like {
                s(&color)
            } else {
                per_category
                    .as_ref()
                    .map_or_else(|| s(&color), |p| str_array(p))
            };
            obj([
                ("label", s(&si.name)),
                ("data", num_array(&si.values)),
                ("backgroundColor", background),
                ("borderColor", s(&color)),
                ("borderWidth", n(if line_like { 3.0 } else { 0.0 })),
                ("borderRadius", if bar && stacked { n(7.0) } else { None }),
                (
                    "borderSkipped",
                    if bar {
                        if stacked { s("start") } else { b(false) }
                    } else {
                        None
                    },
                ),
                ("fill", b(kind == ChartKind::Area)),
                ("maxBarThickness", n(62.0)),
                (
                    "kinoraBarRadius",
                    if bar && !stacked {
                        Some(obj([
                            ("horizontal", b(kind.horizontal())),
                            ("radius", n(7.0)),
                        ]))
                    } else {
                        None
                    },
                ),
                (
                    "pointBackgroundColor",
                    per_category
                        .as_ref()
                        .map_or_else(|| s(&color), |p| str_array(p)),
                ),
                ("pointBorderColor", s("#FFFFFF")),
                ("pointBorderWidth", n(if line_like { 1.5 } else { 0.0 })),
                ("pointRadius", n(if line_like { 3.5 } else { 0.0 })),
                ("tension", n(if line_like { 0.35 } else { 0.0 })),
            ])
        })
        .collect()
}

fn font(size: f64, weight: Option<Value>) -> Option<Value> {
    Some(obj([
        ("family", s(CHART_FONT_FAMILY)),
        ("size", n(size)),
        ("weight", weight),
    ]))
}

#[allow(clippy::struct_excessive_bools)] // mirrors the element's axis flags
struct ScaleOpts<'a> {
    axis_color: &'a str,
    kind: ChartKind,
    font_size: f64,
    grid_color: &'a str,
    x_axis: bool,
    x_axis_grid: bool,
    x_axis_title: &'a str,
    y_axis: bool,
    y_axis_grid: bool,
    y_axis_title: &'a str,
}

fn alpha_or_zero(color: &str, on: bool, a: f64) -> Option<Value> {
    s(&with_alpha(color, if on { a } else { 0.0 }))
}

#[allow(clippy::too_many_lines)]
fn chart_scales(o: &ScaleOpts<'_>) -> Option<Value> {
    if o.kind.pie_like() || o.kind == ChartKind::PolarArea {
        return None;
    }
    let fs = o.font_size;
    if o.kind == ChartKind::Radar {
        return Some(obj([(
            "r",
            Some(obj([
                (
                    "angleLines",
                    Some(obj([
                        ("color", alpha_or_zero(o.grid_color, o.x_axis_grid, 0.35)),
                        ("display", b(o.x_axis_grid)),
                    ])),
                ),
                ("beginAtZero", b(true)),
                (
                    "grid",
                    Some(obj([
                        ("color", alpha_or_zero(o.grid_color, o.y_axis_grid, 0.35)),
                        ("display", b(o.y_axis_grid)),
                    ])),
                ),
                (
                    "pointLabels",
                    Some(obj([
                        ("color", s(o.axis_color)),
                        ("display", b(o.x_axis)),
                        ("font", font(fs, n(600.0))),
                    ])),
                ),
                (
                    "ticks",
                    Some(obj([
                        ("backdropColor", s("transparent")),
                        ("color", s(o.axis_color)),
                        ("display", b(o.y_axis)),
                        (
                            "font",
                            Some(obj([
                                ("family", s(CHART_FONT_FAMILY)),
                                ("size", n(js::max(8.0, fs - 1.0))),
                            ])),
                        ),
                        ("kinoraFormat", b(true)),
                    ])),
                ),
            ])),
        )]));
    }
    let horizontal = o.kind.horizontal();
    let stacked = o.kind.stacked();
    let show_category_grid = if horizontal {
        o.x_axis_grid
    } else {
        o.y_axis_grid
    };
    let show_linear_grid = if horizontal {
        o.y_axis_grid
    } else {
        o.x_axis_grid
    };
    let show_category_axis = if horizontal { o.y_axis } else { o.x_axis };
    let show_linear_axis = if horizontal { o.x_axis } else { o.y_axis };
    let cat_title = if horizontal {
        o.y_axis_title
    } else {
        o.x_axis_title
    };
    let lin_title = if horizontal {
        o.x_axis_title
    } else {
        o.y_axis_title
    };
    let category_axis = obj([
        ("display", b(show_category_axis || show_category_grid)),
        (
            "border",
            Some(obj([
                ("color", s(o.axis_color)),
                ("display", b(show_category_axis)),
            ])),
        ),
        (
            "grid",
            Some(obj([
                (
                    "color",
                    alpha_or_zero(o.grid_color, show_category_grid, 0.25),
                ),
                ("display", b(show_category_grid)),
                ("drawTicks", b(show_category_axis)),
            ])),
        ),
        ("stacked", b(stacked)),
        (
            "ticks",
            Some(obj([
                ("color", s(o.axis_color)),
                ("display", b(show_category_axis)),
                ("font", font(fs, n(600.0))),
                ("maxRotation", n(0.0)),
                ("autoSkip", b(true)),
            ])),
        ),
        (
            "title",
            Some(obj([
                ("color", s(o.axis_color)),
                ("display", b(show_category_axis && !cat_title.is_empty())),
                ("font", font(fs, n(700.0))),
                ("text", s(cat_title)),
            ])),
        ),
        ("type", s("category")),
    ]);
    let linear_ticks = |display: bool| {
        obj([
            ("color", s(o.axis_color)),
            ("display", b(display)),
            ("font", font(js::max(8.0, fs - 2.0), n(600.0))),
            ("kinoraFormat", b(true)),
        ])
    };
    let linear = |display: bool,
                  border_display: bool,
                  grid: Value,
                  ticks_display: bool,
                  title_display: bool,
                  title: &str| {
        obj([
            ("beginAtZero", b(true)),
            ("display", b(display)),
            (
                "border",
                Some(obj([
                    ("color", s(o.axis_color)),
                    ("display", b(border_display)),
                ])),
            ),
            ("grace", s("8%")),
            ("grid", Some(grid)),
            ("stacked", b(stacked)),
            ("ticks", Some(linear_ticks(ticks_display))),
            (
                "title",
                Some(obj([
                    ("color", s(o.axis_color)),
                    ("display", b(title_display)),
                    ("font", font(fs, n(700.0))),
                    ("text", s(title)),
                ])),
            ),
            ("type", s("linear")),
        ])
    };
    let grid = |on: bool, ticks: bool| {
        obj([
            ("color", alpha_or_zero(o.grid_color, on, 0.35)),
            ("display", b(on)),
            ("drawTicks", b(ticks)),
        ])
    };
    if matches!(o.kind, ChartKind::Scatter | ChartKind::Bubble) {
        return Some(obj([
            (
                "x",
                Some(linear(
                    o.x_axis || o.y_axis_grid,
                    o.x_axis,
                    grid(o.y_axis_grid, o.x_axis),
                    o.x_axis,
                    o.x_axis && !o.x_axis_title.is_empty(),
                    o.x_axis_title,
                )),
            ),
            (
                "y",
                Some(linear(
                    o.y_axis || o.x_axis_grid,
                    o.y_axis,
                    grid(o.x_axis_grid, o.y_axis),
                    o.y_axis,
                    o.y_axis && !o.y_axis_title.is_empty(),
                    o.y_axis_title,
                )),
            ),
        ]));
    }
    let linear_axis = linear(
        show_linear_axis || show_linear_grid,
        show_linear_axis,
        grid(show_linear_grid, show_linear_axis),
        show_linear_axis,
        show_linear_axis && !lin_title.is_empty(),
        lin_title,
    );
    Some(if horizontal {
        obj([("x", Some(linear_axis)), ("y", Some(category_axis))])
    } else {
        obj([("x", Some(category_axis)), ("y", Some(linear_axis))])
    })
}

fn read_optional_boolean(v: Option<&Value>, fallback: bool) -> bool {
    match v {
        None | Some(Value::Null) => fallback,
        other => rbool(other),
    }
}

fn read_data_label_position(v: Option<&Value>) -> Option<&'static str> {
    match v {
        Some(Value::Bool(true)) => Some("top"),
        Some(Value::Bool(false) | Value::Null) | None => None,
        other => match rstr(other) {
            Some("base") => Some("base"),
            Some("mid") => Some("mid"),
            Some("top") => Some("top"),
            Some("outside") => Some("outside"),
            _ => None,
        },
    }
}

fn legend_position(v: Option<&Value>) -> &'static str {
    match rstr(v) {
        Some("left") => "left",
        Some("right") => "right",
        Some("top") => "top",
        _ => "bottom",
    }
}

static MD_RES: LazyLock<Vec<(fancy_regex::Regex, &'static str)>> = LazyLock::new(|| {
    let w = "[A-Za-z0-9_]";
    let r = |p: &str| fancy_regex::Regex::new(p).expect("regex");
    vec![
        (r(r"!\[([^\]]*)\]\([^)]*\)"), "$1"),
        (r(r"\[([^\]]+)\]\([^)]*\)"), "$1"),
        (r(r"`([^`\n]+)`"), "$1"),
        (r(r"~~([^~\n]+)~~"), "$1"),
        (
            r(r"(^|[^A-Za-z0-9_])(\*\*|__)([^*\n_]+)\2(?=$|[^A-Za-z0-9_])"),
            "$1$3",
        ),
        (
            r(&format!(
                r"(^|[^A-Za-z0-9_])([*_])([^*\n_]+)\2(?=$|[^{}])",
                &w[1..w.len() - 1]
            )),
            "$1$3",
        ),
        (r(r"\\([\\`*_\[\]{}()#+\-.!>])"), "$1"),
        (r(r"(?m)[ \t]+$"), ""),
    ]
});

static MD_LINE_RES: LazyLock<[regex::Regex; 3]> = LazyLock::new(|| {
    [
        regex::Regex::new(&format!(r"^{JS_SPACE}{{0,3}}#{{1,6}}{JS_SPACE}+")).expect("regex"),
        regex::Regex::new(&format!(r"^{JS_SPACE}{{0,3}}>{JS_SPACE}?")).expect("regex"),
        regex::Regex::new(&format!(r"^{JS_SPACE}*[-+*]{JS_SPACE}+")).expect("regex"),
    ]
});

/// `markdownToPlainChartText`.
#[must_use]
pub fn markdown_to_plain_chart_text(value: &str) -> String {
    let v = value.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<String> = v
        .split('\n')
        .map(|line| {
            let mut l = line.to_owned();
            for re in MD_LINE_RES.iter() {
                l = re.replace(&l, "").into_owned();
            }
            l
        })
        .collect();
    let mut s = lines.join("\n");
    for (re, rep) in MD_RES.iter() {
        // Text that is too much for a pattern stays as it is.
        if let Ok(new) = re.try_replacen(&s, 0, *rep) {
            s = new.into_owned();
        }
    }
    js::trim(&s).to_owned()
}

/// `chartConfig`.
#[allow(clippy::too_many_lines)]
#[must_use]
pub fn chart_config(item: &Rec, height: f64) -> (ChartKind, ChartData, Value) {
    let kind = chart_kind_from_value(rstr(nn(item.get("chartType"), item.get("chart_type"))));
    let data = normalize_chart_data(item, kind);
    let primary = safe_chart_color(rstr(item.get("color")), DEFAULT_CHART_COLORS[0]);
    let colors = if data.colors.is_empty() {
        vec![primary]
    } else {
        data.colors.clone()
    };
    let axis_color = safe_chart_color(
        rstr(nn(item.get("axisColor"), item.get("axis_color"))),
        "#98A2B3",
    );
    let grid_color = safe_chart_color(
        rstr(nn(item.get("gridColor"), item.get("grid_color"))),
        &axis_color,
    );
    let text_color = safe_chart_color(
        rstr(nn(
            nn(
                nn(item.get("textColor"), item.get("text_color")),
                item.get("labelColor"),
            ),
            item.get("label_color"),
        )),
        "#475467",
    );
    let title_color = safe_chart_color(
        rstr(nn(item.get("titleColor"), item.get("title_color"))),
        "#344054",
    );
    let legend_color = safe_chart_color(
        rstr(nn(item.get("legendColor"), item.get("legend_color"))),
        &text_color,
    );
    let title = markdown_to_plain_chart_text(rstr(item.get("title")).unwrap_or(""));
    let font_size = clamp(height * 0.033, 9.0, 18.0);
    let title_font_size = clamp(height * 0.044, 11.0, 26.0);
    let value_font_size = clamp(height * 0.029, 8.0, 15.0);
    let auto_show_legend = kind.pie_like()
        || data.series.len() > 1
        || data
            .series
            .first()
            .is_some_and(|s| !s.name.is_empty() && s.name != "Series 1");
    let bars_use_category_colors = single_series_bars_use_category_colors(
        kind.bar(),
        data.series.len(),
        &data
            .series
            .first()
            .map(|s| category_colors(s, &colors))
            .unwrap_or_default(),
    );
    let show_legend = !bars_use_category_colors
        && read_optional_boolean(
            nn(item.get("legend"), item.get("showLegend")),
            auto_show_legend,
        );
    let legend_pos = legend_position(nn(item.get("legend_position"), item.get("legendPosition")));
    let dlp = read_data_label_position(if has_own(item, "data_labels") {
        item.get("data_labels")
    } else {
        item.get("dataLabels")
    });
    let grid_any = item.get("grid");
    let x_axis_grid = read_optional_boolean(
        nn(nn(item.get("x_axis_grid"), item.get("xAxisGrid")), grid_any),
        true,
    );
    let y_axis_grid = read_optional_boolean(
        nn(nn(item.get("y_axis_grid"), item.get("yAxisGrid")), grid_any),
        true,
    );
    let x_axis = read_optional_boolean(nn(item.get("x_axis"), item.get("xAxis")), true);
    let y_axis = read_optional_boolean(nn(item.get("y_axis"), item.get("yAxis")), true);
    let x_axis_title = markdown_to_plain_chart_text(
        rstr(if has_own(item, "x_axis_title") {
            item.get("x_axis_title")
        } else {
            item.get("xAxisTitle")
        })
        .unwrap_or(""),
    );
    let y_axis_title = markdown_to_plain_chart_text(
        rstr(if has_own(item, "y_axis_title") {
            item.get("y_axis_title")
        } else {
            item.get("yAxisTitle")
        })
        .unwrap_or(""),
    );
    let datasets = chart_datasets(
        kind,
        &ChartData {
            colors: colors.clone(),
            ..data.clone()
        },
    );
    let pos = dlp.unwrap_or("top");
    let title_lines: Vec<String> = super::text::split_lines(&title)
        .into_iter()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    let padding = if kind.pie_like() {
        obj([
            ("top", n(16.0)),
            ("right", n(20.0)),
            ("bottom", n(12.0)),
            ("left", n(20.0)),
        ])
    } else {
        obj([
            ("top", n(12.0)),
            ("right", n(22.0)),
            ("bottom", n(8.0)),
            ("left", n(12.0)),
        ])
    };
    let mut options = obj([
        ("color", s(&text_color)),
        ("font", Some(obj([("family", s(CHART_FONT_FAMILY))]))),
        ("indexAxis", s(if kind.horizontal() { "y" } else { "x" })),
        ("layout", Some(obj([("padding", Some(padding))]))),
        ("responsive", b(false)),
        ("maintainAspectRatio", b(false)),
        ("animation", b(false)),
        ("normalized", b(true)),
        (
            "plugins",
            Some(obj([
                (
                    "legend",
                    Some(obj([
                        ("display", b(show_legend)),
                        ("position", s(legend_pos)),
                        (
                            "labels",
                            Some(obj([
                                ("boxWidth", n(js::max(8.0, font_size * 0.8))),
                                ("boxHeight", n(js::max(8.0, font_size * 0.8))),
                                ("color", s(&legend_color)),
                                ("font", font(font_size, n(600.0))),
                                ("padding", n(js::max(8.0, font_size))),
                                ("usePointStyle", b(true)),
                            ])),
                        ),
                    ])),
                ),
                (
                    "title",
                    Some(obj([
                        ("display", b(!title.is_empty())),
                        ("text", str_array(&title_lines)),
                        ("color", s(&title_color)),
                        ("font", font(title_font_size, s("700"))),
                        (
                            "padding",
                            Some(obj([
                                ("bottom", n(js::max(16.0, title_font_size * 0.8))),
                                ("top", n(0.0)),
                            ])),
                        ),
                    ])),
                ),
                ("tooltip", Some(obj([("enabled", b(false))]))),
                (
                    "datalabels",
                    Some(obj([
                        (
                            "align",
                            s(match pos {
                                "base" | "outside" => "end",
                                "top" => "start",
                                _ => "center",
                            }),
                        ),
                        (
                            "anchor",
                            s(match pos {
                                "base" => "start",
                                "mid" => "center",
                                _ => "end",
                            }),
                        ),
                        ("clamp", b(true)),
                        ("clip", b(false)),
                        ("color", s(&text_color)),
                        ("display", b(dlp.is_some())),
                        ("font", font(value_font_size, n(600.0))),
                        ("offset", n(if dlp == Some("outside") { 6.0 } else { 2.0 })),
                        ("kinoraOutsideColor", s(&text_color)),
                        ("kinoraPosition", s(pos)),
                    ])),
                ),
            ])),
        ),
    ]);
    if let Value::Object(m) = &mut options {
        match kind {
            ChartKind::Donut => {
                m.insert("cutout".into(), Value::String("58%".into()));
            }
            ChartKind::Pie => {
                m.insert("cutout".into(), Value::String("0%".into()));
            }
            _ => {
                if let Some(scales) = chart_scales(&ScaleOpts {
                    axis_color: &axis_color,
                    kind,
                    font_size,
                    grid_color: &grid_color,
                    x_axis,
                    x_axis_grid,
                    x_axis_title: &x_axis_title,
                    y_axis,
                    y_axis_grid,
                    y_axis_title: &y_axis_title,
                }) {
                    m.insert("scales".into(), scales);
                }
            }
        }
    }
    let config = obj([
        ("type", s(kind.js_type())),
        (
            "data",
            Some(obj([
                ("labels", str_array(&data.categories)),
                ("datasets", Some(Value::Array(datasets))),
            ])),
        ),
        ("options", Some(options)),
    ]);
    (kind, ChartData { colors, ..data }, config)
}
