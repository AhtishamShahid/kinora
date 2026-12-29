//! Port of the infographic renderers of `lib/template-v2-json-to-html.ts`.
//!
//! Numbers interpolated directly into template literals upstream are written
//! with `n()` (JS `String(number)`), those passed through `cssNumber` with `c()`.

// Markup is built the way upstream builds it (`items.map(...).join("")`), and midpoints are
// `(a + b) / 2` as in JS (`f64::midpoint` differs near `f64::MAX`, where JS gives Infinity).
#![allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    clippy::similar_names,
    clippy::format_collect,
    clippy::manual_midpoint
)]

use std::collections::HashMap;
use std::f64::consts::PI;
use std::fmt::Write as _;

use serde_json::{Map, Value};

use super::chart::{DEFAULT_CHART_COLORS, normalize_chart_color, with_hash};
use super::flow::Size;
use super::js;
use super::render::{
    Mode, black_or_white_text_color, frame_style, frame_style_from_box, read_box, transform_style,
};
use super::svg_color::build_svg_update_url;
use super::util::{
    Rec, arr, clamp, css_number as c, escape_css_color as ec, escape_html as e, nn, rbool, rec,
    rnum, rstr, with,
};

fn n(x: f64) -> String {
    js::num_to_string(x)
}

/// `escapeAttribute(escapeCssColor(x))`.
fn ea(x: &str) -> String {
    e(&ec(x))
}

fn cos(x: f64) -> f64 {
    libm::cos(x)
}

fn sin(x: f64) -> f64 {
    libm::sin(x)
}

#[allow(clippy::unnecessary_wraps)] // slots into optional size arguments
fn size(width: f64, height: f64) -> Option<Size> {
    Some(Size { width, height })
}

fn pad2(i: usize) -> String {
    format!("{i:02}")
}

fn s<'a>(entry: &'a Rec, key: &str) -> Option<&'a str> {
    rstr(entry.get(key))
}

fn eh(entry: &Rec, key: &str, fallback: &str) -> String {
    e(s(entry, key).unwrap_or(fallback))
}

fn entry(pairs: &[(&str, Value)]) -> Rec {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn heading(h: &str) -> Rec {
    entry(&[("heading", Value::String(h.to_owned()))])
}

/// `infographicData`.
fn data(item: &Rec) -> &Rec {
    let d = rec(item.get("data"));
    if d.is_empty() { item } else { d }
}

/// `readArray(data.items).map(readRecord).slice(0, max)`.
fn items(data: &Rec, max: usize) -> Vec<Rec> {
    arr(data.get("items"))
        .iter()
        .take(max)
        .map(|v| rec(Some(v)).clone())
        .collect()
}

fn or_default(entries: Vec<Rec>, defaults: Vec<Rec>) -> Vec<Rec> {
    if entries.is_empty() {
        defaults
    } else {
        entries
    }
}

fn palette(item: &Rec) -> Vec<String> {
    let colors: Vec<String> = arr(item.get("colors"))
        .iter()
        .skip(1)
        .filter_map(|c| normalize_chart_color(rstr(Some(c))))
        .collect();
    if colors.is_empty() {
        ["#2563EB", "#7C3AED", "#0EA5E9", "#10B981"]
            .map(str::to_owned)
            .to_vec()
    } else {
        colors
    }
}

fn base_color(item: &Rec) -> String {
    let colors = arr(item.get("colors"));
    normalize_chart_color(rstr(colors.first()))
        .or_else(|| normalize_chart_color(rstr(nn(item.get("baseColor"), item.get("base_color")))))
        .unwrap_or_else(|| "#E5E7EB".to_owned())
}

fn highlight_color(item: &Rec) -> String {
    let colors = arr(item.get("colors"));
    let fill = rec(item.get("fill"));
    normalize_chart_color(rstr(colors.get(1)))
        .or_else(|| {
            normalize_chart_color(rstr(nn(
                nn(
                    nn(item.get("highlightColor"), item.get("highlight_color")),
                    item.get("color"),
                ),
                fill.get("color"),
            )))
        })
        .unwrap_or_else(|| DEFAULT_CHART_COLORS[0].to_owned())
}

fn is_dark(color: &str) -> bool {
    let hex = color.strip_prefix('#').unwrap_or(color);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let p = |r: std::ops::Range<usize>| f64::from(u8::from_str_radix(&hex[r], 16).unwrap_or(0));
    (p(0..2) * 299.0 + p(2..4) * 587.0 + p(4..6) * 114.0) / 1000.0 < 150.0
}

fn custom_text_color(item: &Rec) -> Option<String> {
    with_hash(rstr(item.get("text_color"))).map(|color| ec(&color))
}

fn text_color(item: &Rec, fallback: &str) -> String {
    custom_text_color(item).unwrap_or_else(|| fallback.to_owned())
}

struct Common {
    colors: Vec<String>,
    dark: bool,
    custom: Option<String>,
}

impl Common {
    fn new(item: &Rec) -> Self {
        Self {
            colors: palette(item),
            dark: is_dark(&base_color(item)),
            custom: custom_text_color(item),
        }
    }

    fn color(&self, i: usize) -> &str {
        &self.colors[i % self.colors.len()]
    }

    fn text(&self, light: &str, dark: &str) -> String {
        self.custom
            .clone()
            .unwrap_or_else(|| (if self.dark { dark } else { light }).to_owned())
    }
}

/// `infographicIconImage`.
fn icon_image(
    icon: Option<&Value>,
    legacy: Option<&Value>,
    override_color: Option<&str>,
    size_percent: f64,
) -> String {
    let record = match icon {
        Some(Value::Object(m)) => Some(m),
        _ => None,
    };
    let url = match icon {
        Some(Value::String(v)) => js::trim(v).to_owned(),
        _ => match record.and_then(|r| r.get("url")) {
            Some(Value::String(u)) => js::trim(u).to_owned(),
            _ => String::new(),
        },
    };
    if url.is_empty() {
        return String::new();
    }
    let color = match record.and_then(|r| r.get("color")) {
        Some(Value::String(c)) if !js::trim(c).is_empty() => c.clone(),
        _ => match legacy {
            Some(Value::String(c)) if !js::trim(c).is_empty() => c.clone(),
            _ => "FFFFFF".to_owned(),
        },
    };
    let color = with_hash(override_color.map(js::trim).filter(|v| !v.is_empty()))
        .or_else(|| with_hash(Some(&color)))
        .unwrap_or_else(|| "#FFFFFF".to_owned());
    let source = build_svg_update_url(&url, "http://localhost", Some(&color)).unwrap_or(url);
    format!(
        "<img alt=\"\" src=\"{}\" style=\"position:relative;display:block;width:{}%;height:{}%;object-fit:contain\">",
        e(&source),
        c(size_percent),
        c(size_percent)
    )
}

fn icon(entry: &Rec) -> String {
    icon_image(entry.get("icon"), entry.get("color"), None, 48.0)
}

fn offset_value(item: &Rec) -> (f64, f64) {
    let o = rec(item.get(crate::upstream::OFFSET));
    (
        rnum(o.get("x")).unwrap_or(0.0),
        rnum(o.get("y")).unwrap_or(0.0),
    )
}

fn html_item(item: &Rec, content: &str) -> String {
    let (x, y) = offset_value(item);
    if x == 0.0 && y == 0.0 {
        return content.to_owned();
    }
    format!(
        "<div data-kinora-infographic-item=\"true\" style=\"position:absolute;inset:0;transform:translate({}px,{}px)\">{content}</div>",
        c(x),
        c(y)
    )
}

fn item_transform_style(item: &Rec) -> String {
    let (x, y) = offset_value(item);
    if x == 0.0 && y == 0.0 {
        String::new()
    } else {
        format!("transform:translate({}px,{}px);", c(x), c(y))
    }
}

fn wrap(item: &Rec, mode: Mode, w: f64, h: f64, extra: &str, inner: &str) -> String {
    format!(
        "<div style=\"{}{}{extra}\">{inner}</div>",
        frame_style(item, mode, size(w, h)),
        transform_style(item)
    )
}

fn infographic_kind(value: Option<&str>) -> &str {
    const KINDS: [&str; 26] = [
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
    match value {
        Some(v) if KINDS.contains(&v) => v,
        _ => "progress_bar",
    }
}

type Renderer = fn(&Rec, Mode) -> String;

fn fixed_renderer(kind: &str) -> Option<(f64, f64, Renderer)> {
    Some(match kind {
        "gantt" => (720.0, 300.0, gantt),
        "timeline" => (720.0, 260.0, timeline),
        "roadmap" => (720.0, 252.0, roadmap),
        "milestone_timeline" => (720.0, 260.0, milestone_timeline),
        "staircase" => (720.0, 340.0, staircase),
        "supply_chain" => (720.0, 300.0, supply_chain),
        "stair_step_blocks" => (720.0, 350.0, stair_step_blocks),
        "maturity_model" => (720.0, 390.0, maturity_model),
        "pillar_framework" => (720.0, 380.0, pillar_framework),
        "transformation_hub" => (720.0, 300.0, transformation_hub),
        "diagonal_circles" => (720.0, 430.0, diagonal_circles),
        "risk_matrix" => (720.0, 370.0, risk_matrix),
        "chevron_process" => (720.0, 360.0, chevron_process),
        "radial_cycle" => (560.0, 520.0, radial_cycle),
        "conversion_funnel" => (720.0, 320.0, conversion_funnel),
        "vertical_funnel" => (720.0, 480.0, vertical_funnel),
        "pyramid" => (720.0, 400.0, pyramid),
        "segmented_wheel" => (720.0, 460.0, segmented_wheel),
        "customer_journey" => (720.0, 420.0, customer_journey),
        "before_after" => (720.0, 460.0, before_after),
        "impact_effort_matrix" => (720.0, 420.0, impact_effort),
        "comparison_matrix" => (720.0, 340.0, comparison_matrix),
        "mind_map" => (720.0, 380.0, mind_map),
        "org_chart" => (720.0, 360.0, org_chart),
        "decision_tree" => (720.0, 360.0, decision_tree),
        _ => return None,
    })
}

/// `renderInfographic`.
#[must_use]
pub fn render_infographic(item: &Rec, mode: Mode) -> String {
    let d = rec(item.get("data"));
    let kind = infographic_kind(rstr(nn(
        nn(d.get("type"), item.get("infographicType")),
        item.get("infographic_type"),
    )));
    if kind == "gauge" {
        return gauge(item, mode);
    }
    if let Some((w, h, renderer)) = fixed_renderer(kind) {
        return render_scaled(item, mode, w, h, renderer);
    }
    progress_bar(item, mode)
}

fn render_scaled(item: &Rec, mode: Mode, dw: f64, dh: f64, renderer: Renderer) -> String {
    let b = read_box(item, size(dw, dh));
    let width = b.width.unwrap_or(dw);
    let height = b.height.unwrap_or(dh);
    let scale = js::min(width / dw, height / dh);
    let rw = dw * scale;
    let rh = dh * scale;
    let ox = (width - rw) / 2.0;
    let oy = (height - rh) / 2.0;
    let position = with(
        rec(item.get("position")),
        [("x", js::num(0.0)), ("y", js::num(0.0))],
    );
    let sz = with(
        rec(item.get("size")),
        [("width", js::num(dw)), ("height", js::num(dh))],
    );
    let normalized = with(
        item,
        [
            ("position", Value::Object(position)),
            ("size", Value::Object(sz)),
            ("rotation", js::num(0.0)),
            ("flip_h", Value::Bool(false)),
            ("flipH", Value::Bool(false)),
            ("flip_v", Value::Bool(false)),
            ("flipV", Value::Bool(false)),
        ],
    );
    format!(
        "<div style=\"{}{}overflow:hidden\"><div data-kinora-infographic-surface=\"true\" style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;transform:scale({});transform-origin:0 0\">{}</div></div>",
        frame_style_from_box(b, mode),
        transform_style(item),
        c(ox),
        c(oy),
        c(dw),
        c(dh),
        c(scale),
        renderer(&normalized, Mode::Absolute)
    )
}

fn metrics(item: &Rec) -> (f64, String) {
    let d = data(item);
    let raw_min = rnum(nn(d.get("min_value"), d.get("minValue"))).unwrap_or(0.0);
    let raw_max = rnum(nn(d.get("max_value"), d.get("maxValue"))).unwrap_or(100.0);
    let min = js::min(raw_min, raw_max);
    let max = js::max(raw_min, raw_max);
    let value = clamp(rnum(d.get("value")).unwrap_or(min), min, max);
    #[allow(clippy::float_cmp)]
    let ratio = if max == min {
        0.0
    } else {
        (value - min) / (max - min)
    };
    let rounded = js::round(value * 100.0) / 100.0;
    let label = if rounded == 0.0 && rounded.is_sign_negative() {
        "0".to_owned()
    } else {
        n(rounded)
    };
    (ratio, label)
}

fn progress_bar(item: &Rec, mode: Mode) -> String {
    let (ratio, label) = metrics(item);
    let highlight = highlight_color(item);
    let base = base_color(item);
    let b = read_box(item, size(180.0, 40.0));
    let h = b.height.unwrap_or(40.0);
    let tc = text_color(item, &highlight);
    let label = if h >= 28.0 {
        format!(
            "<div style=\"color:{};font-size:{}px;font-weight:700;line-height:1;text-align:right\">{}</div>",
            ec(&tc),
            c(js::max(10.0, js::min(16.0, js::round(h * 0.3)))),
            e(&label)
        )
    } else {
        String::new()
    };
    format!(
        "<div style=\"{}{}display:flex;flex-direction:column;gap:6px;justify-content:center;overflow:hidden\"><div style=\"position:relative;width:100%;height:{}px;border-radius:999px;background:{};overflow:hidden\"><div style=\"height:100%;width:{}%;border-radius:inherit;background:{}\"></div></div>{label}</div>",
        frame_style(item, mode, size(180.0, 40.0)),
        transform_style(item),
        c(js::max(6.0, js::min(18.0, js::round(h * 0.35)))),
        ec(&base),
        c(ratio * 100.0),
        ec(&highlight)
    )
}

fn gauge_point(cx: f64, cy: f64, r: f64, deg: f64) -> (f64, f64) {
    let rad = (deg * PI) / 180.0;
    (cx + r * cos(rad), cy + r * sin(rad))
}

fn gauge(item: &Rec, mode: Mode) -> String {
    let (ratio, _) = metrics(item);
    let highlight = highlight_color(item);
    let base = base_color(item);
    let progress = if ratio > 0.0 {
        let (sx, sy) = gauge_point(60.0, 60.0, 48.0, 180.0);
        let (ex, ey) = gauge_point(60.0, 60.0, 48.0, 180.0 + clamp(ratio, 0.0, 1.0) * 180.0);
        let d = format!(
            "M {} {} A {} {} 0 0 1 {} {}",
            c(sx),
            c(sy),
            c(48.0),
            c(48.0),
            c(ex),
            c(ey)
        );
        format!(
            "<path d=\"{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"12\" stroke-linecap=\"round\"/>",
            e(&d),
            ea(&highlight)
        )
    } else {
        String::new()
    };
    format!(
        "<div style=\"{}{}overflow:hidden\"><svg width=\"100%\" height=\"100%\" viewBox=\"0 0 120 72\" preserveAspectRatio=\"xMidYMid meet\" style=\"display:block\"><path d=\"M 12 60 A 48 48 0 0 1 108 60\" fill=\"none\" stroke=\"{}\" stroke-width=\"12\" stroke-linecap=\"round\"/>{progress}</svg></div>",
        frame_style(item, mode, size(160.0, 96.0)),
        transform_style(item),
        ea(&base)
    )
}

fn gantt(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let columns: Vec<Rec> = arr(d.get("columns"))
        .iter()
        .map(|v| rec(Some(v)).clone())
        .collect();
    let rows: Vec<Rec> = arr(d.get("rows"))
        .iter()
        .map(|v| rec(Some(v)).clone())
        .collect();
    let columns = or_default(
        columns,
        vec![entry(&[("label", Value::String("Phase".into()))])],
    );
    let rows = or_default(
        rows,
        vec![entry(&[
            ("label", Value::String("Workstream".into())),
            ("items", Value::Array(vec![])),
        ])],
    );
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let tc = text_color(item, if dark { "#F3F4F6" } else { "#111111" });
    let grid_color = if dark {
        "rgba(217,222,232,.78)"
    } else {
        "#D1D5DB"
    };
    let cl = columns.len() as f64;
    let header: String = columns
        .iter()
        .map(|col| {
            format!(
                "<div style=\"display:flex;align-items:center;justify-content:center;padding:4px;font-size:13px;color:{tc}\">{}</div>",
                eh(col, "label", "Phase")
            )
        })
        .collect();
    let body: String = rows
        .iter()
        .enumerate()
        .map(|(ri, row)| {
            let tasks: String = arr(row.get("items"))
                .iter()
                .enumerate()
                .map(|(ti, task)| {
                    let task = rec(Some(task));
                    let start = rec(task.get("start"));
                    let end = rec(task.get("end"));
                    let su = clamp(rnum(start.get("column")).unwrap_or(0.0) + rnum(start.get("offset")).unwrap_or(0.0), 0.0, cl);
                    let eu = clamp(rnum(end.get("column")).unwrap_or(su) + rnum(end.get("offset")).unwrap_or(0.0), su + 0.05, cl);
                    format!(
                        "<div style=\"position:absolute;left:{}%;width:{}%;top:14%;bottom:14%;border:1px solid {grid_color};background:{}\"></div>",
                        c((su / cl) * 100.0),
                        c(((eu - su) / cl) * 100.0),
                        ec(&colors[(ri + ti) % colors.len()])
                    )
                })
                .collect();
            let grid: String = (0..columns.len())
                .map(|i| {
                    format!(
                        "<div style=\"position:absolute;left:{}%;top:0;bottom:0;border-left:1px solid {grid_color}\"></div>",
                        c((i as f64 / cl) * 100.0)
                    )
                })
                .collect();
            format!(
                "<div style=\"display:grid;grid-template-columns:22% 78%;min-height:0;{}\"><div style=\"display:flex;align-items:center;padding-right:10px;font-size:12px;color:{tc}\">{}</div><div style=\"position:relative;border-right:1px solid {grid_color}\">{grid}{tasks}</div></div>",
                item_transform_style(row),
                e(s(row, "label").map_or_else(|| format!("Workstream {}", ri + 1), str::to_owned).as_str())
            )
        })
        .collect();
    format!(
        "<div style=\"{}{}box-sizing:border-box;overflow:hidden;{}font-family:Arial,Helvetica,sans-serif\"><div style=\"display:grid;height:12%;grid-template-columns:22% repeat({},1fr)\"><div style=\"display:flex;align-items:center;font-size:13px;font-weight:700;color:{tc}\">Process</div>{header}</div><div style=\"display:grid;height:88%;grid-template-rows:repeat({},minmax(0,1fr))\">{body}</div></div>",
        frame_style(item, mode, size(720.0, 300.0)),
        transform_style(item),
        if dark { "padding:6.5% 7% 2%;" } else { "" },
        columns.len(),
        rows.len()
    )
}

fn fmt_or(entry: &Rec, key: &str, fallback: impl FnOnce() -> String) -> String {
    e(&s(entry, key).map_or_else(fallback, str::to_owned))
}

fn timeline(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = or_default(
        arr(d.get("items"))
            .iter()
            .map(|v| rec(Some(v)).clone())
            .collect(),
        vec![heading("Milestone")],
    );
    let k = Common::new(item);
    let tc = k.text("#111111", "#F0F1F4");
    let muted = k.text("#222222", "#E1E4EA");
    let len = entries.len();
    let cards: String = entries
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let connector = if i < len - 1 {
                format!(
                    "<div style=\"position:absolute;left:calc(50% + 47px);right:calc(-50% + 47px);top:112px;height:3px;background:{}\"></div>",
                    ec(k.color(i + 1))
                )
            } else {
                String::new()
            };
            format!(
                "<div style=\"position:relative;display:flex;min-width:0;flex:1;flex-direction:column;align-items:center;text-align:center;{}\">{connector}<div style=\"height:54px;display:flex;align-items:flex-end;padding-bottom:8px;font-size:15px;font-weight:700;color:{tc}\">{}</div><div style=\"z-index:1;display:grid;width:90px;height:90px;box-sizing:border-box;place-items:center;border:3px solid {};border-radius:999px\"><div style=\"display:grid;width:72px;height:72px;place-items:center;border-radius:999px;background:{};color:#fff\">{}</div></div><div style=\"padding:12px 6px 0;font-size:15px;font-weight:700;color:{tc}\">{}</div><div style=\"padding:5px 8px 0;font-size:10px;line-height:1.25;color:{muted}\">{}</div></div>",
                item_transform_style(en),
                fmt_or(en, "label", || pad2(i + 1)),
                ec(k.color(i)),
                ec(k.color(i)),
                icon(en),
                fmt_or(en, "heading", || format!("Step {}", i + 1)),
                eh(en, "description", "")
            )
        })
        .collect();
    wrap(
        item,
        mode,
        720.0,
        260.0,
        &format!(
            "box-sizing:border-box;display:flex;align-items:center;overflow:hidden;{}font-family:Arial,Helvetica,sans-serif",
            if k.dark {
                "padding:4% 5%;"
            } else {
                "padding:0 2%;"
            }
        ),
        &format!(
            "<div style=\"position:relative;display:flex;width:100%;align-items:flex-start\">{cards}</div>"
        ),
    )
}

const ROADMAP_CURVE_X: [f64; 8] = [-0.12, 0.0, 0.2, 0.4, 0.6, 0.8, 1.0, 1.12];
const ROADMAP_CURVE_Y: [f64; 8] = [0.4, 0.34, 0.2, 0.47, 0.3, 0.38, 0.61, 0.49];
const ROADMAP_LABEL_X: [f64; 6] = [0.0, 0.2, 0.4, 0.6, 0.8, 1.0];
const ROADMAP_LABEL_Y: [f64; 6] = [0.52, 0.31, 0.57, 0.46, 0.58, 0.73];

fn catmull_rom_at(t: f64, positions: &[f64], values: &[f64]) -> f64 {
    let last = positions.len() - 1;
    let mut segment = last.saturating_sub(1);
    for index in 0..last {
        if t <= positions[index + 1] {
            segment = index;
            break;
        }
    }
    let start = positions[segment];
    let end = positions[segment + 1];
    #[allow(clippy::float_cmp)]
    let u = if end == start {
        0.0
    } else {
        js::max(0.0, js::min(1.0, (t - start) / (end - start)))
    };
    let p0 = values[segment.saturating_sub(1)];
    let p1 = values[segment];
    let p2 = values[segment + 1];
    let p3 = values[last.min(segment + 2)];
    let u2 = u * u;
    let u3 = u2 * u;
    0.5 * (2.0 * p1
        + (-p0 + p2) * u
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * u2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * u3)
}

fn roadmap(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = or_default(items(d, 8), vec![heading("Destination")]);
    let k = Common::new(item);
    let tc = k.text("#111111", "#F0F1F4");
    let start_ratio = (-33.0 - 51.84) / 616.32;
    let end_ratio = (720.0 + 33.0 - 51.84) / 616.32;
    let road: Vec<String> = (0..49)
        .map(|i| {
            let ratio = start_ratio + (f64::from(i) / 48.0) * (end_ratio - start_ratio);
            let x = 51.84 + ratio * 616.32;
            let y = catmull_rom_at(ratio, &ROADMAP_CURVE_X, &ROADMAP_CURVE_Y) * 252.0;
            format!("{} {} {}", if i == 0 { "M" } else { "L" }, c(x), c(y))
        })
        .collect();
    let road = road.join(" ");
    let len = entries.len();
    let content: String = entries
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let ratio = if len == 1 { 0.5 } else { i as f64 / (len - 1) as f64 };
            let x = 7.2 + ratio * 85.6;
            let road_y = catmull_rom_at(ratio, &ROADMAP_CURVE_X, &ROADMAP_CURVE_Y) * 100.0;
            let label_y = catmull_rom_at(ratio, &ROADMAP_LABEL_X, &ROADMAP_LABEL_Y) * 100.0;
            let color = k.color(i);
            html_item(
                en,
                &format!(
                    "<div style=\"position:absolute;left:{}%;top:calc({}% - 31px);width:24px;height:32px;transform:translateX(-50%)\"><div style=\"position:absolute;left:5px;top:15px;width:14px;height:14px;transform:rotate(45deg);background:{}\"></div><div style=\"position:absolute;left:1px;top:0;width:22px;height:22px;border:1px solid #D1D5DB;border-radius:999px;background:{};z-index:1\"><div style=\"position:absolute;left:5px;top:5px;width:10px;height:10px;border-radius:999px;background:linear-gradient(to bottom,#FFFFFF 0 50%,#D6D6D6 51% 100%)\"></div></div></div></div><div style=\"position:absolute;left:{}%;top:{}%;width:{}%;transform:translateX(-50%);text-align:center\"><div style=\"font-size:14px;font-weight:700;color:{}\">{}</div><div style=\"padding-top:4px;font-size:10px;line-height:1.2;color:{tc}\">{}</div></div>",
                    c(x),
                    c(road_y),
                    ec(color),
                    ec(color),
                    c(x),
                    c(label_y),
                    c(js::min(20.0, 98.0 / len as f64)),
                    k.custom.clone().unwrap_or_else(|| ec(color)),
                    fmt_or(en, "heading", || format!("Stop {}", i + 1)),
                    eh(en, "description", "")
                ),
            )
        })
        .collect();
    wrap(
        item,
        mode,
        720.0,
        252.0,
        "position:relative;overflow:hidden;font-family:Arial,Helvetica,sans-serif",
        &format!(
            "<svg width=\"100%\" height=\"100%\" viewBox=\"0 0 720 252\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0;display:block\"><path d=\"{road}\" fill=\"none\" stroke=\"#D1D1D1\" stroke-width=\"33\" stroke-linecap=\"butt\" stroke-linejoin=\"round\"/><path d=\"{road}\" fill=\"none\" stroke=\"#FFFFFF\" stroke-width=\"3\" stroke-dasharray=\"11 9\" stroke-linecap=\"butt\" stroke-linejoin=\"round\"/></svg>{content}"
        ),
    )
}

fn milestone_timeline(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = or_default(items(d, 9), vec![heading("2025")]);
    let k = Common::new(item);
    let tc = k.text("#111111", "#F0F1F4");
    let len = entries.len() as f64;
    let content: String = entries
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let x = 5.5 + ((i as f64 + 0.5) / len) * 89.0;
            let above = i % 2 == 1;
            let color = k.color(i);
            let bubble_text = black_or_white_text_color(color);
            let bubble_top = if above { 5.0 } else { 68.0 };
            let label_top = if above { 40.0 } else { 56.0 };
            let triangle_top = if above { 24.0 } else { -5.0 };
            html_item(
                en,
                &format!(
                    "<div style=\"position:absolute;left:{}%;top:50%;width:24px;height:24px;transform:translate(-50%,-50%);border:1px solid #E5E7EB;border-radius:999px;background:{}\"></div><div style=\"position:absolute;left:{}%;top:{}%;width:{}%;transform:translateX(-50%);text-align:center;font-size:15px;font-weight:700;color:{}\">{}</div><div style=\"position:absolute;left:{}%;top:{}%;width:{}%;min-width:84px;min-height:62px;box-sizing:border-box;transform:translateX(-50%);border:1px solid #E5E7EB;border-radius:15px;background:{};padding:10px 8px;text-align:center;font-size:10px;line-height:1.2;color:{bubble_text}\">{}<span style=\"position:absolute;left:50%;top:{}px;width:14px;height:14px;transform:translateX(-50%) rotate(45deg);background:{};{}\"></span></div>",
                    c(x),
                    ec(color),
                    c(x),
                    c(label_top),
                    c(js::min(14.0, 90.0 / len)),
                    k.custom.clone().unwrap_or_else(|| ec(color)),
                    fmt_or(en, "heading", || format!("Milestone {}", i + 1)),
                    c(x),
                    c(bubble_top),
                    c(js::min(18.0, 130.0 / len)),
                    ec(color),
                    eh(en, "description", ""),
                    c(triangle_top),
                    ec(color),
                    if above { "top:auto;bottom:-7px" } else { "" }
                ),
            )
        })
        .collect();
    wrap(
        item,
        mode,
        720.0,
        260.0,
        &format!(
            "position:relative;overflow:hidden;font-family:Arial,Helvetica,sans-serif;color:{tc}"
        ),
        &format!(
            "<div style=\"position:absolute;left:0;right:0;top:50%;height:5px;transform:translateY(-50%);background:#E5E7EB\"></div>{content}"
        ),
    )
}

fn staircase(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = or_default(items(d, 7), vec![heading("Step")]);
    let k = Common::new(item);
    let tc = k.text("#111111", "#F0F1F4");
    let len = entries.len();
    let side = 28.8;
    let iw = 662.4 / len as f64;
    let drop = if len > 1 {
        170.0 / (len - 1) as f64
    } else {
        0.0
    };
    let inset = iw * 0.14;
    let mut points = vec![format!("M {} 102", c(side))];
    for i in 0..len {
        let x = side + i as f64 * iw;
        let y = 102.0 + i as f64 * drop;
        let horizontal = x + iw * 0.88;
        let next_x = if i < len - 1 {
            side + (i + 1) as f64 * iw
        } else {
            js::min(713.0, x + iw * 1.02)
        };
        let next_y = if i < len - 1 {
            y + drop
        } else {
            y + drop * 0.58
        };
        points.push(format!("H {} L {} {}", c(horizontal), c(next_x), c(next_y)));
    }
    let gradient_id = format!(
        "staircase-gradient-{len}-{}",
        k.colors
            .iter()
            .map(|col| col
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .collect::<String>())
            .collect::<Vec<_>>()
            .join("-")
    );
    let stops: String = (0..len)
        .map(|i| {
            let offset = if len == 1 {
                0.0
            } else {
                i as f64 / (len - 1) as f64
            };
            format!(
                "<stop offset=\"{}%\" stop-color=\"{}\"/>",
                c(offset * 100.0),
                ea(k.color(i))
            )
        })
        .collect();
    let content: String = entries
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let x = side + i as f64 * iw;
            let y = 102.0 + i as f64 * drop;
            let color = k.color(i);
            html_item(
                en,
                &format!(
                    "<div style=\"position:absolute;left:{}px;top:{}px;display:grid;width:24px;height:24px;place-items:center;border-radius:999px;background:{}\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;font-size:13px;font-weight:700;color:{}\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;font-size:9.5px;line-height:1.2;color:{tc}\">{}</div>",
                    c(x + inset),
                    c(y - 53.0),
                    ec(color),
                    icon(en),
                    c(x + inset),
                    c(y - 21.0),
                    c(iw * 0.92),
                    k.custom.clone().unwrap_or_else(|| ec(color)),
                    fmt_or(en, "heading", || format!("Step {}", i + 1)),
                    c(x + inset + 1.0),
                    c(y + 10.0),
                    c(iw * 0.88),
                    eh(en, "description", "")
                ),
            )
        })
        .collect();
    wrap(
        item,
        mode,
        720.0,
        340.0,
        "position:relative;overflow:hidden;font-family:Arial,Helvetica,sans-serif",
        &format!(
            "<svg width=\"100%\" height=\"100%\" viewBox=\"0 0 720 340\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0;display:block\"><defs><linearGradient id=\"{gradient_id}\" x1=\"0%\" y1=\"0%\" x2=\"100%\" y2=\"0%\">{stops}</linearGradient></defs><path d=\"{}\" fill=\"none\" stroke=\"url(#{gradient_id})\" stroke-width=\"5\" stroke-linecap=\"square\" stroke-linejoin=\"miter\"/></svg>{content}",
            points.join(" ")
        ),
    )
}

fn supply_chain(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let safe = or_default(items(d, 7), vec![heading("Sourcing")]);
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let text = text_color(item, if dark { "#F0F1F4" } else { "#111111" });
    let line_color = if dark { "#E0E0E0" } else { "#D2D2D2" };
    let len = safe.len();
    let pad = if len > 1 { 720.0 * 0.13 } else { 720.0 * 0.5 };
    let gap = if len > 1 {
        (720.0 - pad * 2.0) / (len - 1) as f64
    } else {
        0.0
    };
    let cy = 300.0 * 0.49;
    let rx = if len > 1 {
        gap * 0.5
    } else {
        js::min(720.0, 300.0) * 0.16
    };
    let ry = js::min(rx, 300.0 * 0.22);
    let radius = js::min(rx, ry) * 0.78;
    let kk = 0.552_284_75;
    let wave: Vec<String> = (0..len)
        .map(|i| {
            let x = pad + i as f64 * gap;
            let direction = if i % 2 == 0 { -1.0 } else { 1.0 };
            let peak_y = cy + direction * ry;
            let left = x - rx;
            let right = x + rx;
            let first = format!(
                "{} {} C {} {} {} {} {} {}",
                n(left),
                n(cy),
                n(left),
                n(cy + direction * ry * kk),
                n(x - rx * kk),
                n(peak_y),
                n(x),
                n(peak_y)
            );
            let second = format!(
                "C {} {} {} {} {} {}",
                n(x + rx * kk),
                n(peak_y),
                n(right),
                n(cy + direction * ry * kk),
                n(right),
                n(cy)
            );
            format!("{} {first} {second}", if i == 0 { "M" } else { "L" })
        })
        .collect();
    let nodes: String = safe
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let x = pad + i as f64 * gap;
            let top = i % 2 == 1;
            let color = &colors[i % colors.len()];
            let diameter = radius * 2.0;
            let title_y = if top { cy - radius - 68.0 } else { cy + radius + 31.0 };
            html_item(
                en,
                &format!(
                    "<div style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;box-sizing:border-box;border:1.5px solid {line_color};border-radius:50%;display:grid;place-items:center;background:{}\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:110px;text-align:center;color:{};font:700 11px Arial\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:110px;text-align:center;white-space:pre-line;color:{};font:11px/1.15 Arial\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:60px;text-align:center;color:{};font:700 19px Arial\">{}</div>",
                    n(x - radius),
                    n(cy - radius),
                    n(diameter),
                    n(diameter),
                    ec(color),
                    icon(en),
                    n(x - 55.0),
                    n(title_y),
                    ec(&text),
                    eh(en, "heading", "Stage"),
                    n(x - 55.0),
                    n(title_y + 16.0),
                    ec(&text),
                    eh(en, "description", ""),
                    n(x - 30.0),
                    n(if top { cy - radius - 24.0 } else { cy + radius + 4.0 }),
                    ec(color),
                    fmt_or(en, "label", || pad2(i + 1))
                ),
            )
        })
        .collect();
    format!(
        "<div style=\"{}{}position:relative;overflow:hidden;font-family:Arial\"><svg viewBox=\"0 0 720 300\" width=\"100%\" height=\"100%\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0\"><path d=\"{}\" fill=\"none\" stroke=\"{line_color}\" stroke-width=\"3\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/></svg>{nodes}</div>",
        frame_style(item, mode, size(720.0, 300.0)),
        transform_style(item),
        wave.join(" ")
    )
}

fn stair_step_blocks(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let safe = or_default(items(d, 7), vec![heading("Foundation")]);
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let text = text_color(item, if dark { "#F0F1F4" } else { "#111111" });
    let len = safe.len();
    let w = 560.0 / len as f64;
    let block_height = 102.0;
    let top_padding = 8.0;
    let first_top = if len > 4 { 190.0 } else { 144.0 };
    let rise = if len > 1 {
        js::min(48.0, (first_top - top_padding) / (len - 1) as f64)
    } else {
        0.0
    };
    let content: String = safe
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let x = 80.0 + i as f64 * w;
            let y = first_top - i as f64 * rise;
            let color = &colors[i % colors.len()];
            let node_text = black_or_white_text_color(color);
            html_item(
                en,
                &format!(
                    "<div style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;background:{};box-sizing:border-box;{}\"><div style=\"padding:8px;color:{};font:700 20px Arial\">{}</div><div style=\"position:absolute;left:9px;bottom:34px;width:22px;height:22px;display:grid;place-items:center\">{}</div><div style=\"position:absolute;left:9px;bottom:6px;color:{};font:700 10px Arial\">{}</div></div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;color:{};font:11px/1.16 Arial\">{}</div>",
                    c(x),
                    c(y),
                    c(w + 1.0),
                    n(block_height),
                    ec(color),
                    if dark { "border:1px solid #d6d6d6;" } else { "" },
                    ec(node_text),
                    fmt_or(en, "label", || format!("Step {}", pad2(i + 1))),
                    icon(en),
                    ec(node_text),
                    eh(en, "heading", "Step"),
                    c(x + 9.0),
                    c(y + block_height + 7.0),
                    c(w - 14.0),
                    ec(&text),
                    eh(en, "description", "")
                ),
            )
        })
        .collect();
    format!(
        "<div style=\"{}{}position:relative;overflow:hidden\">{content}</div>",
        frame_style(item, mode, size(720.0, 350.0)),
        transform_style(item)
    )
}

fn maturity_model(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let safe = or_default(items(d, 7), vec![heading("Initial")]);
    let colors = palette(item);
    let len = safe.len();
    let content: String = safe
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let reverse = (len - 1 - i) as f64;
            let w = 446.0;
            let x = 22.0 + i as f64 * 65.0;
            let y = 31.0 + reverse * 65.0;
            let color = &colors[i % colors.len()];
            let nt = black_or_white_text_color(color);
            html_item(
                en,
                &format!(
                    "<div style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:56px;background:{};color:{}\"><div style=\"position:absolute;left:16px;top:0;width:24%;height:100%;display:flex;align-items:center;font:700 16px Arial\">{}</div><div style=\"position:absolute;left:29%;top:12px;height:32px;border-left:1px solid {}\"></div><div style=\"position:absolute;left:36%;top:7px;width:49%;height:42px;display:flex;align-items:center;font:12px/1.15 Arial\">{}</div><div style=\"position:absolute;right:9px;top:13px;width:30px;height:30px;display:grid;place-items:center\">{}</div></div>",
                    n(x),
                    n(y),
                    n(w),
                    ec(color),
                    ec(nt),
                    eh(en, "heading", "Level"),
                    ec(nt),
                    eh(en, "description", ""),
                    icon(en)
                ),
            )
        })
        .collect();
    format!(
        "<div style=\"{}{}position:relative;overflow:hidden\">{content}</div>",
        frame_style(item, mode, size(720.0, 390.0)),
        transform_style(item)
    )
}

fn pillar_framework(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let safe = or_default(items(d, 7), vec![heading("Customer")]);
    let colors = palette(item);
    let gap = 7.0;
    let len = safe.len() as f64;
    let w = (680.0 - gap * (len - 1.0)) / len;
    let roof_color = with_hash(rstr(d.get("card_color"))).unwrap_or_else(|| "#D6D6D6".to_owned());
    let roof_text = with_hash(rstr(d.get("background_text_color")))
        .or_else(|| with_hash(rstr(item.get("text_color"))))
        .unwrap_or_else(|| "#4D73BE".to_owned());
    let content: String = safe
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let x = 20.0 + i as f64 * (w + gap);
            let color = &colors[i % colors.len()];
            let nt = black_or_white_text_color(color);
            html_item(
                en,
                &format!(
                    "<div style=\"position:absolute;left:{x}px;top:131px;width:{w}px;height:34px;display:grid;place-items:center;background:{bg};color:{nt};font:700 14px Arial\">{h}</div><div style=\"position:absolute;left:{x}px;top:175px;width:{w}px;height:134px;background:{bg};color:{nt};text-align:center\"><div style=\"height:55px;display:grid;place-items:center\">{icon}</div><div style=\"padding:2px 8px;font:12px/1.18 Arial\">{desc}</div></div><div style=\"position:absolute;left:{x}px;top:320px;width:{w}px;height:36px;display:grid;place-items:center;background:{bg};color:{nt};font:11px Arial\">{focus}</div>",
                    x = n(x),
                    w = n(w),
                    bg = ec(color),
                    nt = ec(nt),
                    h = eh(en, "heading", "Pillar"),
                    icon = icon(en),
                    desc = eh(en, "description", ""),
                    focus = eh(en, "focus", "")
                ),
            )
        })
        .collect();
    format!(
        "<div style=\"{}{}position:relative;overflow:hidden;font-family:Arial\"><svg viewBox=\"0 0 720 380\" style=\"position:absolute;inset:0;width:100%;height:100%\"><path d=\"M20 125 L375 6 L710 125 Z\" fill=\"{}\"/></svg><div style=\"position:absolute;left:190px;top:82px;width:360px;text-align:center;color:{};font:700 18px Arial\">{}</div>{content}</div>",
        frame_style(item, mode, size(720.0, 380.0)),
        transform_style(item),
        ea(&roof_color),
        ec(&roof_text),
        e(rstr(d.get("title")).unwrap_or("Growth & Transformation Framework"))
    )
}

fn transformation_hub(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let safe = or_default(items(d, 8), vec![heading("Strategy"), heading("Process")]);
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let center_color = with_hash(rstr(d.get("card_color"))).unwrap_or_else(|| "#D6D6D6".to_owned());
    let center_text = with_hash(rstr(d.get("background_text_color")))
        .or_else(|| with_hash(rstr(item.get("text_color"))))
        .unwrap_or_else(|| "#111111".to_owned());
    let len = safe.len();
    let left_count = len.div_ceil(2);
    let line_color = if dark { "#e0e0e0" } else { "#d2d2d2" };
    let mut lines = String::new();
    let boxes: String = safe
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let left = i < left_count;
            let rank = if left { i } else { i - left_count } as f64;
            let count = if left { left_count } else { len - left_count } as f64;
            let center_y = 52.5 + rank * (195.0 / js::max(1.0, count - 1.0));
            let x = if left { 11.0 } else { 511.0 };
            let y = center_y - 27.0;
            let elbow = if left { 297.0 } else { 423.0 };
            let tip = if left { 191.0 } else { 511.0 };
            let base = if left { 198.0 } else { 504.0 };
            let color = &colors[i % colors.len()];
            let nt = black_or_white_text_color(color);
            let (ox, oy) = offset_value(en);
            let _ = write!(
                lines,
                "<path d=\"M360 150 H{} V{} H{}\" fill=\"none\" stroke=\"{line_color}\" stroke-width=\"1.5\"/><polygon points=\"{},{} {},{} {},{}\" fill=\"{line_color}\"/>",
                n(elbow),
                n(center_y + oy),
                n(base + ox),
                n(tip + ox),
                n(center_y + oy),
                n(base + ox),
                n(center_y - 4.0 + oy),
                n(base + ox),
                n(center_y + 4.0 + oy)
            );
            html_item(
                en,
                &format!(
                    "<div style=\"position:absolute;left:{}px;top:{}px;width:180px;height:54px;box-sizing:border-box;border:1px solid {line_color};display:grid;place-items:center;background:{};color:{};font:700 15px Arial\">{}</div>",
                    n(x),
                    n(y),
                    ec(color),
                    ec(nt),
                    eh(en, "heading", "Capability")
                ),
            )
        })
        .collect();
    format!(
        "<div style=\"{}{}position:relative;overflow:hidden\"><svg viewBox=\"0 0 720 300\" style=\"position:absolute;inset:0;width:100%;height:100%\">{lines}</svg>{boxes}<div style=\"position:absolute;left:280.5px;top:70.5px;width:159px;height:159px;border-radius:50%;display:grid;place-items:center;background:{};color:{};text-align:center;font:700 20px/1.15 Arial;white-space:pre-line\">{}</div></div>",
        frame_style(item, mode, size(720.0, 300.0)),
        transform_style(item),
        ec(&center_color),
        ec(&center_text),
        e(rstr(d.get("center_label")).unwrap_or("Business Transformation"))
    )
}

fn diagonal_circles(item: &Rec, mode: Mode) -> String {
    struct L<'a> {
        anchor_x: f64,
        anchor_y: f64,
        arrow_base_x: f64,
        arrow_tip_x: f64,
        callout_left: bool,
        color: &'a str,
        elbow_y: f64,
        entry: &'a Rec,
        index: usize,
        text_x: f64,
        x: f64,
        y: f64,
    }
    let d = data(item);
    let safe = or_default(items(d, 7), vec![heading("Strategy")]);
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let text = text_color(item, if dark { "#f0f1f4" } else { "#111111" });
    let line_color = if dark { "#e0e0e0" } else { "#d2d2d2" };
    let r = 58.05;
    let arrow = 6.02;
    let text_w = 147.6;
    let layout: Vec<L<'_>> = safe
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let x = 154.8 + index as f64 * 90.0;
            let y = 301.0 - index as f64 * 50.74;
            let callout_left = index % 2 == 1;
            let anchor_x = x + if callout_left { -r * 0.64 } else { r * 0.3 };
            let anchor_y = y + if callout_left { -r * 0.77 } else { r * 0.954 };
            let elbow_y = y + if callout_left { -r * 1.28 } else { r * 1.22 };
            let direction = if callout_left { -1.0 } else { 1.0 };
            let arrow_tip_x = anchor_x + direction * r * 0.82;
            let arrow_base_x = arrow_tip_x - direction * arrow;
            let text_x = if callout_left {
                js::max(7.2, arrow_tip_x - arrow - 12.96 - text_w)
            } else {
                js::min(565.2, arrow_tip_x + arrow + 12.96)
            };
            L {
                anchor_x,
                anchor_y,
                arrow_base_x,
                arrow_tip_x,
                callout_left,
                color: &colors[index % colors.len()],
                elbow_y,
                entry,
                index,
                text_x,
                x,
                y,
            }
        })
        .collect();
    let circles: String = layout
        .iter()
        .map(|l| {
            format!(
                "<div style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;border-radius:50%;background:{};opacity:.88\"></div>",
                n(l.x - r),
                n(l.y - r),
                n(r * 2.0),
                n(r * 2.0),
                ec(l.color)
            )
        })
        .collect();
    let connectors: String = layout
        .iter()
        .map(|l| {
            format!(
                "<path d=\"M{} {} V{} H{}\" fill=\"none\" stroke=\"{line_color}\" stroke-width=\"1.5\"/><polygon points=\"{},{} {},{} {},{}\" fill=\"{line_color}\"/><circle cx=\"{}\" cy=\"{}\" r=\"3\" fill=\"{line_color}\"/>",
                n(l.anchor_x),
                n(l.anchor_y),
                n(l.elbow_y),
                n(l.arrow_base_x),
                n(l.arrow_tip_x),
                n(l.elbow_y),
                n(l.arrow_base_x),
                n(l.elbow_y - arrow * 0.65),
                n(l.arrow_base_x),
                n(l.elbow_y + arrow * 0.65),
                n(l.anchor_x),
                n(l.anchor_y)
            )
        })
        .collect();
    let annotations: String = layout
        .iter()
        .map(|l| {
            let nt = black_or_white_text_color(l.color);
            let number_left = if l.callout_left { l.x - r * 0.82 } else { l.x - r * 0.05 };
            let number_top = if l.callout_left { l.y - r * 0.78 } else { l.y + r * 0.51 };
            let icon_left = l.x + r * 0.62 - r * 0.34;
            let icon_top = l.y - r * 0.34 - r * 0.34;
            format!(
                "<div style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;text-align:center;color:{};font:700 19px Arial\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;display:grid;place-items:center\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;text-align:{};color:{}\"><div style=\"height:21.5px;color:{};font:700 12px Arial\">{}</div><div style=\"padding-top:8px;font:11px/1.15 Arial\">{}</div></div>",
                n(number_left),
                n(number_top),
                n(r * 0.7),
                n(r * 0.35),
                ec(nt),
                fmt_or(l.entry, "label", || pad2(l.index + 1)),
                n(icon_left),
                n(icon_top),
                n(r * 0.68),
                n(r * 0.68),
                icon(l.entry),
                n(l.text_x),
                n(l.elbow_y - 11.18),
                n(text_w),
                if l.callout_left { "right" } else { "left" },
                ec(&text),
                ec(l.color),
                eh(l.entry, "heading", "Pillar"),
                eh(l.entry, "description", "")
            )
        })
        .collect();
    format!(
        "<div style=\"{}{}position:relative;overflow:hidden\">{circles}<svg viewBox=\"0 0 720 430\" style=\"position:absolute;inset:0;width:100%;height:100%;overflow:visible\">{connectors}</svg>{annotations}</div>",
        frame_style(item, mode, size(720.0, 430.0)),
        transform_style(item)
    )
}

fn risk_matrix(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let raw = items(d, 4);
    let defaults = [
        heading("Identify"),
        heading("Prioritize"),
        heading("Assess"),
        heading("Respond"),
    ];
    let safe: Vec<Rec> = defaults
        .iter()
        .enumerate()
        .map(|(i, f)| raw.get(i).cloned().unwrap_or_else(|| f.clone()))
        .collect();
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let text = text_color(item, if dark { "#f0f1f4" } else { "#111111" });
    let q = 159.0;
    let (cx, cy) = (360.0, 185.0);
    let pos = [[194.5, 19.5], [366.5, 19.5], [194.5, 191.5], [366.5, 191.5]];
    let side_margin = 10.8;
    let arrow_gap = 13.0;
    let arrow_length = 28.8;
    let text_gap = 13.0;
    let arrow_half = 20.35;
    let mut arrows = String::new();
    let content: String = safe
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let [x, y] = pos[i];
            let left = i % 2 == 0;
            let color = &colors[i % colors.len()];
            let mid = y + q / 2.0;
            let block_edge = if left { x } else { x + q };
            let arrow_base = block_edge + if left { -arrow_gap } else { arrow_gap };
            let arrow_tip = arrow_base + if left { -arrow_length } else { arrow_length };
            let tx = if left { side_margin } else { arrow_tip + text_gap };
            let text_width = if left { js::max(86.4, arrow_tip - text_gap - side_margin) } else { js::max(86.4, 720.0 - side_margin - tx) };
            let _ = write!(
                arrows,
                "<polygon points=\"{},{} {},{} {},{}\" fill=\"{}\"/>",
                n(arrow_tip),
                n(mid),
                n(arrow_base),
                n(mid - arrow_half),
                n(arrow_base),
                n(mid + arrow_half),
                ec(color)
            );
            format!(
                "<div style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;border-radius:16px;display:grid;place-items:center;background:{}\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;text-align:{};color:{}\"><div style=\"height:{}px;color:{};font:700 12px Arial\">{}</div><div style=\"padding-top:{}px;font:11px/1.1 Arial\">{}</div></div>",
                n(x),
                n(y),
                n(q),
                n(q),
                ec(color),
                icon(en),
                n(tx),
                n(y + q * 0.27),
                n(text_width),
                if left { "right" } else { "left" },
                ec(&text),
                n(q * 0.11),
                ec(color),
                eh(en, "heading", "Activity"),
                n(q * 0.01),
                eh(en, "description", "")
            )
        })
        .collect();
    let label_src: Vec<u16> = rstr(d.get("center_label"))
        .unwrap_or("RISK")
        .encode_utf16()
        .collect();
    let mut label: Vec<u16> = label_src.into_iter().take(4).collect();
    while label.len() < 4 {
        label.push(u16::from(b' '));
    }
    let letters: String = label
        .iter()
        .map(|u| format!("<span>{}</span>", e(&String::from_utf16_lossy(&[*u]))))
        .collect();
    format!(
        "<div style=\"{}{}position:relative;overflow:hidden\"><svg viewBox=\"0 0 720 370\" style=\"position:absolute;inset:0;width:100%;height:100%\">{arrows}</svg>{content}<div style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;border-radius:16px;background:rgba(255,255,255,.34);display:grid;grid-template-columns:1fr 1fr;color:#fff;font:700 24px Arial;text-align:center;align-items:center\">{letters}</div></div>",
        frame_style(item, mode, size(720.0, 370.0)),
        transform_style(item),
        n(cx - q * 0.375),
        n(cy - q * 0.375),
        n(q * 0.75),
        n(q * 0.75)
    )
}

fn chevron_process(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = or_default(items(d, 8), vec![heading("Stage")]);
    let k = Common::new(item);
    let body = k.text("#111111", "#F0F1F4");
    let side = 25.2;
    let content_width = 597.6;
    let step = content_width / (entries.len() as f64 + 0.34);
    let shapes: String = entries
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let x = side + i as f64 * step;
            let sw = step * 1.34;
            let color = k.color(i);
            let nt = black_or_white_text_color(color);
            let anchor_x = x + sw * 0.565;
            let above = i % 2 == 1;
            let dot_y = if above { 27.0 } else { 328.0 };
            let label_x = anchor_x + 8.64;
            let label_width = js::max(72.0, js::min(step * 1.45, 720.0 - label_x - 18.0));
            let label_y = if above { 22.0 } else { 284.0 };
            let label_color = k.custom.clone().unwrap_or_else(|| if k.dark { body.clone() } else { color.to_owned() });
            let points = [x, 115.2, x + sw * 0.68, 115.2, x + sw, 180.0, x + sw * 0.68, 244.8, x + sw * 0.04, 244.8, x + sw * 0.38, 180.0]
                .map(c)
                .join(" ");
            let line_start = if above { 164.0 } else { 187.0 };
            format!(
                "<polygon points=\"{points}\" fill=\"{}\"/><text x=\"{}\" y=\"188\" text-anchor=\"middle\" fill=\"{}\" font-family=\"Arial, Helvetica, sans-serif\" font-size=\"20\" font-weight=\"700\">{}</text><line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"#D1D1D1\" stroke-width=\"1.5\"/><circle cx=\"{}\" cy=\"{}\" r=\"4\" fill=\"{}\"/><foreignObject x=\"{}\" y=\"{}\" width=\"{}\" height=\"70\"><div xmlns=\"http://www.w3.org/1999/xhtml\" style=\"font-family:Arial,Helvetica,sans-serif;color:{}\"><div style=\"font-size:13px;font-weight:700;line-height:1.15;color:{}\">{}</div><div style=\"padding-top:6px;font-size:10px;line-height:1.2\">{}</div></div></foreignObject>",
                ea(color),
                c(anchor_x),
                ea(nt),
                fmt_or(en, "label", || pad2(i + 1)),
                c(anchor_x),
                n(line_start),
                c(anchor_x),
                n(dot_y),
                c(anchor_x),
                n(dot_y),
                ea(color),
                c(label_x),
                c(label_y),
                c(label_width),
                ec(&body),
                ec(&label_color),
                fmt_or(en, "heading", || format!("Stage {}", i + 1)),
                eh(en, "description", "")
            )
        })
        .collect();
    format!(
        "<div style=\"{}{}overflow:hidden\"><svg width=\"100%\" height=\"100%\" viewBox=\"0 0 720 360\" preserveAspectRatio=\"none\" style=\"display:block\">{shapes}</svg></div>",
        frame_style(item, mode, size(720.0, 360.0)),
        transform_style(item)
    )
}

fn radial_cycle(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = or_default(items(d, 8), vec![heading("Stage")]);
    let colors = palette(item);
    let (center_x, center_y, orbit_x, orbit_y) = (280.0, 260.0, 176.4, 163.8);
    let len = entries.len() as f64;
    let node_radius = if entries.len() >= 6 { 60.0 } else { 72.0 };
    let start_angle = 270.0 - 360.0 / len;
    let center_image = rstr(d.get("center_image"));
    let st = rec(d.get("center_image_settings"));
    let fit = if rstr(st.get("fit")) == Some("contain") {
        "contain"
    } else {
        "cover"
    };
    let fx = clamp(rnum(st.get("focus_x")).unwrap_or(50.0), 0.0, 100.0);
    let fy = clamp(rnum(st.get("focus_y")).unwrap_or(50.0), 0.0, 100.0);
    let scale = clamp(rnum(st.get("crop_scale")).unwrap_or(1.0), 0.1, 6.0);
    let flip_x = if rbool(st.get("flip_h")) { -1.0 } else { 1.0 };
    let flip_y = if rbool(st.get("flip_v")) { -1.0 } else { 1.0 };
    let opacity = clamp(rnum(st.get("opacity")).unwrap_or(1.0), 0.0, 1.0);
    let br = match st.get("border_radius") {
        Some(Value::Array(a)) => rnum(a.first()),
        other => rnum(other),
    };
    let radius = clamp(br.unwrap_or(999.0), 0.0, 999.0);
    let center = match center_image {
        Some(src) => format!(
            "<div style=\"position:absolute;left:50%;top:50%;width:156px;height:156px;transform:translate(-50%,-50%);border-radius:{}px;overflow:hidden\"><img alt=\"\" src=\"{}\" style=\"display:block;width:100%;height:100%;transform:scale({},{});object-fit:{fit};object-position:{}% {}%;opacity:{}\"></div>",
            c(radius),
            e(src),
            c(scale * flip_x),
            c(scale * flip_y),
            c(fx),
            c(fy),
            c(opacity)
        ),
        None => "<div style=\"position:absolute;left:50%;top:50%;width:156px;height:156px;transform:translate(-50%,-50%);border:1px solid #D1D5DB;border-radius:999px;background:#EEF1F5\"></div>".to_owned(),
    };
    let nodes: String = entries
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let angle = ((start_angle + i as f64 * (360.0 / len)) * PI) / 180.0;
            let x = center_x + cos(angle) * orbit_x;
            let y = center_y + sin(angle) * orbit_y;
            let color = &colors[i % colors.len()];
            let nt = black_or_white_text_color(color);
            html_item(
                en,
                &format!(
                    "<div style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;box-sizing:border-box;transform:translate(-50%,-50%);border:1.5px solid #D1D1D1;border-radius:999px;background:{};color:{};font-family:Arial,Helvetica,sans-serif;text-align:center\"><div style=\"position:absolute;left:50%;top:10%;display:grid;width:{}px;height:{}px;transform:translateX(-50%);place-items:center;border-radius:999px;background:#FFFFFF;color:#111111;font-size:{}px;font-weight:700\">{}</div><div style=\"position:absolute;left:9%;right:9%;top:46%;font-size:{}px;font-weight:700;line-height:1.1\">{}</div><div style=\"position:absolute;left:9%;right:9%;top:62%;font-size:{}px;line-height:1.15\">{}</div></div>",
                    c(x),
                    c(y),
                    c(node_radius * 2.0),
                    c(node_radius * 2.0),
                    ec(color),
                    ec(nt),
                    c(node_radius * 0.5),
                    c(node_radius * 0.5),
                    c(js::max(11.0, node_radius * 0.21)),
                    fmt_or(en, "label", || pad2(i + 1)),
                    c(js::max(10.0, node_radius * 0.16)),
                    fmt_or(en, "heading", || format!("Stage {}", i + 1)),
                    c(js::max(8.0, node_radius * 0.125)),
                    eh(en, "description", "")
                ),
            )
        })
        .collect();
    format!(
        "<div style=\"{}{}position:relative;overflow:hidden\"><svg width=\"100%\" height=\"100%\" viewBox=\"0 0 560 520\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0;display:block\"><ellipse cx=\"280\" cy=\"260\" rx=\"176.4\" ry=\"163.8\" fill=\"none\" stroke=\"#D1D1D1\" stroke-width=\"2\" stroke-dasharray=\"7 7\"/></svg>{center}{nodes}</div>",
        frame_style(item, mode, size(560.0, 520.0)),
        transform_style(item)
    )
}

fn funnel_boundary_ratio(value: f64) -> f64 {
    let normalized = (1.0 - libm::exp(-2.3 * clamp(value, 0.0, 1.0))) / (1.0 - libm::exp(-2.3));
    0.62 - normalized * 0.52
}

fn value_entry(v: f64, h: &str) -> Rec {
    entry(&[
        ("value", js::num(v)),
        ("heading", Value::String(h.to_owned())),
    ])
}

fn conversion_funnel(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = or_default(items(d, 8), vec![value_entry(50.0, "Stage")]);
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let tc = text_color(item, if dark { "#F0F1F4" } else { "#111111" });
    let len = entries.len();
    let cw = 720.0 / len as f64;
    let fills: String = (0..len)
        .map(|i| {
            let x0 = i as f64 * cw;
            let x1 = (i + 1) as f64 * cw;
            let mut points = vec![format!("{},0", c(x0)), format!("{},0", c(x1 + 0.5))];
            for p in 0..11 {
                let x = x1 - (f64::from(p) / 10.0) * cw;
                points.push(format!(
                    "{},{}",
                    c(x),
                    c(funnel_boundary_ratio(x / 720.0) * 320.0)
                ));
            }
            points.push(format!(
                "{},{}",
                c(x0),
                c(funnel_boundary_ratio(x0 / 720.0) * 320.0)
            ));
            format!(
                "<polygon points=\"{}\" fill=\"{}\"/>",
                points.join(" "),
                ea(&colors[i % colors.len()])
            )
        })
        .collect();
    let curve = (0..41)
        .map(|i| {
            let x = (f64::from(i) / 40.0) * 720.0;
            let y = funnel_boundary_ratio(x / 720.0) * 320.0;
            format!("{} {} {}", if i == 0 { "M" } else { "L" }, c(x), c(y))
        })
        .collect::<Vec<_>>()
        .join(" ");
    let separators: String = (1..len)
        .map(|i| {
            let x = i as f64 * cw;
            format!("<line x1=\"{}\" y1=\"0\" x2=\"{}\" y2=\"320\" stroke=\"#D1D1D1\" stroke-width=\"1.5\"/>", c(x), c(x))
        })
        .collect();
    let labels: String = entries
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let x = i as f64 * cw + cw * 0.13;
            let value = clamp(rnum(en.get("value")).unwrap_or(0.0), 0.0, 100.0);
            format!(
                "<div style=\"position:absolute;left:{}px;top:68%;width:{}px;color:{};font-family:Arial,Helvetica,sans-serif\"><div style=\"font-size:19px;font-weight:700\">{}%</div><div style=\"padding-top:7px;font-size:12px;font-weight:700\">{}</div><div style=\"padding-top:12px;font-size:11px;line-height:1.2\">{}</div></div>",
                c(x),
                c(cw * 0.78),
                ec(&tc),
                n(js::round(value)),
                fmt_or(en, "heading", || format!("Stage {}", i + 1)),
                eh(en, "description", "")
            )
        })
        .collect();
    wrap(
        item,
        mode,
        720.0,
        320.0,
        "position:relative;overflow:hidden",
        &format!(
            "<svg width=\"100%\" height=\"100%\" viewBox=\"0 0 720 320\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0;display:block\">{fills}<path d=\"{curve}\" fill=\"none\" stroke=\"{}\" stroke-width=\"6\" stroke-linejoin=\"round\"/>{separators}<rect x=\".75\" y=\".75\" width=\"718.5\" height=\"318.5\" fill=\"none\" stroke=\"#D1D1D1\" stroke-width=\"1.5\"/></svg>{labels}",
            ea(&colors[(len + 1) % colors.len()])
        ),
    )
}

fn vertical_funnel(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = or_default(items(d, 8), vec![value_entry(50.0, "Stage")]);
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let tc = text_color(item, if dark { "#F0F1F4" } else { "#111111" });
    let (top, bottom, center_x, max_w) = (38.0, 38.0, 360.0, 300.0);
    let len = entries.len();
    let stage_h = (480.0 - top - bottom) / len as f64;
    let value_at = |i: usize| {
        clamp(
            entries
                .get(i)
                .and_then(|e| rnum(e.get("value")))
                .unwrap_or(0.0),
            0.0,
            100.0,
        )
    };
    let width_at = |v: f64| js::max(4.0, (v / 100.0) * max_w);
    let guides: String = (0..len)
        .map(|i| {
            let y = top + i as f64 * stage_h;
            format!("<line x1=\"140\" y1=\"{}\" x2=\"615\" y2=\"{}\" stroke=\"#D1D5DB\" stroke-width=\"1\"/>", c(y), c(y))
        })
        .collect();
    let fills: String = (0..len)
        .map(|i| {
            let y0 = top + i as f64 * stage_h;
            let y1 = y0 + stage_h;
            let tw = width_at(value_at(i));
            let bw = width_at(value_at((i + 1).min(len - 1)));
            let points = [
                format!("{},{}", c(center_x - tw / 2.0), c(y0)),
                format!("{},{}", c(center_x + tw / 2.0), c(y0)),
                format!("{},{}", c(center_x + bw / 2.0), c(y1)),
                format!("{},{}", c(center_x - bw / 2.0), c(y1)),
            ]
            .join(" ");
            format!(
                "<polygon points=\"{points}\" fill=\"{}\"/>",
                ea(&colors[i % colors.len()])
            )
        })
        .collect();
    let labels: String = entries
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let y = top + i as f64 * stage_h;
            let value = value_at(i);
            format!(
                "<div style=\"position:absolute;left:18px;top:{}px;width:185px;color:{};font-family:Arial,Helvetica,sans-serif\"><div style=\"font-size:15px;font-weight:700;line-height:1.1\">{}</div><div style=\"padding-top:5px;font-size:10px;line-height:1.15\">{}</div></div><div style=\"position:absolute;left:628px;top:{}px;width:74px;color:{};font-family:Arial,Helvetica,sans-serif;font-size:15px;font-weight:700;line-height:1.1\">{}%</div>",
                c(y - 12.0),
                ec(&tc),
                fmt_or(en, "heading", || format!("Stage {}", i + 1)),
                eh(en, "description", ""),
                c(y - 12.0),
                ec(&tc),
                c(value)
            )
        })
        .collect();
    wrap(
        item,
        mode,
        720.0,
        480.0,
        "position:relative;overflow:hidden",
        &format!(
            "<svg width=\"100%\" height=\"100%\" viewBox=\"0 0 720 480\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0;display:block\">{guides}{fills}</svg>{labels}"
        ),
    )
}

struct Callout {
    line_start: f64,
    line_end: f64,
    line_y: f64,
    text_x: f64,
    text_width: f64,
    align: &'static str,
}

fn pyramid_callout(placement: &str) -> Callout {
    let left = placement.starts_with("left");
    let line_y = match placement {
        "right-top" => 42.0,
        "left-middle" => 154.0,
        _ => 284.0,
    };
    let progress = (line_y - 20.0) / (376.0 - 20.0);
    let edge_x = if left {
        360.0 - progress * 180.0
    } else {
        360.0 + progress * 180.0
    };
    let line_end = edge_x + if left { -72.0 } else { 72.0 };
    let text_width = 129.6;
    Callout {
        line_start: edge_x,
        line_end,
        line_y,
        text_x: if left {
            edge_x - 90.0 - text_width
        } else {
            edge_x + 90.0
        },
        text_width,
        align: if left { "right" } else { "left" },
    }
}

fn pyramid(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = items(d, 4);
    let safe = if entries.len() >= 3 {
        entries
    } else {
        vec![
            heading("Foundation"),
            heading("Efficiency"),
            heading("Innovation"),
        ]
    };
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let custom = custom_text_color(item);
    let outside = custom
        .clone()
        .unwrap_or_else(|| (if dark { "#F0F1F4" } else { "#111111" }).to_owned());
    let (apex_x, apex_y, bottom_y, base_left, base_right, first_cut, second_cut) =
        (360.0, 20.0, 376.0, 180.0, 540.0, 140.0, 272.0);
    let left_at = |y: f64| apex_x - ((y - apex_y) / (bottom_y - apex_y)) * (apex_x - base_left);
    let right_at = |y: f64| apex_x + ((y - apex_y) / (bottom_y - apex_y)) * (base_right - apex_x);
    let mut shapes: Vec<(&Rec, Vec<f64>, f64, f64, &str)> = vec![
        (
            &safe[0],
            vec![
                apex_x,
                apex_y,
                right_at(first_cut),
                first_cut,
                left_at(first_cut),
                first_cut,
            ],
            apex_x,
            (apex_y + first_cut * 2.0) / 3.0,
            "right-top",
        ),
        (
            &safe[1],
            vec![
                left_at(first_cut),
                first_cut,
                right_at(first_cut),
                first_cut,
                right_at(second_cut),
                second_cut,
                left_at(second_cut),
                second_cut,
            ],
            apex_x,
            (first_cut + second_cut) / 2.0,
            "left-middle",
        ),
    ];
    if safe.len() >= 4 {
        shapes.push((
            &safe[2],
            vec![
                left_at(second_cut),
                second_cut,
                apex_x,
                second_cut,
                apex_x,
                bottom_y,
                base_left,
                bottom_y,
            ],
            (left_at(second_cut) + apex_x + base_left) / 3.0,
            (second_cut + bottom_y) / 2.0,
            "left-bottom",
        ));
        shapes.push((
            &safe[3],
            vec![
                apex_x,
                second_cut,
                right_at(second_cut),
                second_cut,
                base_right,
                bottom_y,
                apex_x,
                bottom_y,
            ],
            (right_at(second_cut) + apex_x + base_right) / 3.0,
            (second_cut + bottom_y) / 2.0,
            "right-bottom",
        ));
    } else {
        shapes.push((
            &safe[2],
            vec![
                left_at(second_cut),
                second_cut,
                right_at(second_cut),
                second_cut,
                base_right,
                bottom_y,
                base_left,
                bottom_y,
            ],
            apex_x,
            (second_cut + bottom_y) / 2.0,
            "right-bottom",
        ));
    }
    let polygons: String = shapes
        .iter()
        .enumerate()
        .map(|(i, sh)| {
            format!(
                "<polygon points=\"{}\" fill=\"{}\"/>",
                sh.1.iter().map(|v| c(*v)).collect::<Vec<_>>().join(" "),
                ea(&colors[i % colors.len()])
            )
        })
        .collect();
    let content: String = shapes
        .iter()
        .enumerate()
        .map(|(i, (en, _, x, y, placement))| {
            let color = &colors[i % colors.len()];
            let inside = black_or_white_text_color(color);
            let l = pyramid_callout(placement);
            let line_x = js::min(l.line_start, l.line_end);
            let title = fmt_or(en, "heading", || format!("Level {}", i + 1));
            format!(
                "<div style=\"position:absolute;left:{}px;top:{}px;display:grid;width:48px;height:48px;place-items:center\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:129.6px;text-align:center;color:{};font-family:Arial,Helvetica,sans-serif;font-size:14px;font-weight:700\">{title}</div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;border-top:1.25px solid #D1D1D1\"></div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;color:{};font-family:Arial,Helvetica,sans-serif;text-align:{}\"><div style=\"font-size:13px;font-weight:700;line-height:1.15\">{title}</div><div style=\"padding-top:7px;font-size:10.5px;line-height:1.2\">{}</div></div>",
                c(x - 24.0),
                c(y - 21.0),
                icon(en),
                c(x - 64.8),
                c(y + 22.0),
                ec(inside),
                c(line_x),
                c(l.line_y),
                c((l.line_end - l.line_start).abs()),
                c(l.text_x),
                c(l.line_y - 6.0),
                c(l.text_width),
                ec(&outside),
                l.align,
                eh(en, "description", "")
            )
        })
        .collect();
    wrap(
        item,
        mode,
        720.0,
        400.0,
        "position:relative;overflow:hidden",
        &format!(
            "<svg width=\"100%\" height=\"100%\" viewBox=\"0 0 720 400\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0;display:block\">{polygons}</svg>{content}"
        ),
    )
}

fn polar(cx: f64, cy: f64, r: f64, deg: f64) -> (f64, f64) {
    let a = (deg * PI) / 180.0;
    (cx + cos(a) * r, cy + sin(a) * r)
}

fn annular_sector_path(
    cx: f64,
    cy: f64,
    ir: f64,
    or: f64,
    start: f64,
    end: f64,
    corner: f64,
) -> String {
    let span = end - start;
    let oo = js::min((corner / or) * (180.0 / PI), span * 0.18);
    let io = js::min((corner / ir) * (180.0 / PI), span * 0.18);
    let os = polar(cx, cy, or, start + oo);
    let oe = polar(cx, cy, or, end - oo);
    let oce = polar(cx, cy, or, end);
    let oie = polar(cx, cy, or - corner, end);
    let ioe = polar(cx, cy, ir + corner, end);
    let ice = polar(cx, cy, ir, end);
    let ie = polar(cx, cy, ir, end - io);
    let is = polar(cx, cy, ir, start + io);
    let ics = polar(cx, cy, ir, start);
    let ios = polar(cx, cy, ir + corner, start);
    let ois = polar(cx, cy, or - corner, start);
    let ocs = polar(cx, cy, or, start);
    let large = i32::from(span > 180.0);
    [
        format!("M {} {}", n(os.0), n(os.1)),
        format!("A {} {} 0 {large} 1 {} {}", n(or), n(or), n(oe.0), n(oe.1)),
        format!("Q {} {} {} {}", n(oce.0), n(oce.1), n(oie.0), n(oie.1)),
        format!("L {} {}", n(ioe.0), n(ioe.1)),
        format!("Q {} {} {} {}", n(ice.0), n(ice.1), n(ie.0), n(ie.1)),
        format!("A {} {} 0 {large} 0 {} {}", n(ir), n(ir), n(is.0), n(is.1)),
        format!("Q {} {} {} {}", n(ics.0), n(ics.1), n(ios.0), n(ios.1)),
        format!("L {} {}", n(ois.0), n(ois.1)),
        format!("Q {} {} {} {}", n(ocs.0), n(ocs.1), n(os.0), n(os.1)),
        "Z".to_owned(),
    ]
    .join(" ")
}

fn segmented_wheel(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = items(d, 6);
    let safe = if entries.len() >= 3 {
        entries
    } else {
        vec![
            heading("Foundation"),
            heading("Efficiency"),
            heading("Growth"),
        ]
    };
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let custom = custom_text_color(item);
    let outside = custom
        .clone()
        .unwrap_or_else(|| (if dark { "#F0F1F4" } else { "#111111" }).to_owned());
    let (cx, cy) = (360.0, 218.5);
    let or = js::min(720.0 * 0.235, 460.0 * 0.33);
    let ir = or * 0.29;
    let len = safe.len();
    let step = 360.0 / len as f64;
    let gap = js::min(5.0, step * 0.08);
    let label_width = 147.6;
    let direction_of = |middle: f64| {
        let bias = libm::cos((middle * PI) / 180.0);
        if bias.abs() <= 0.08 {
            if len == 3 { 1.0 } else { -1.0 }
        } else if bias > 0.0 {
            1.0
        } else {
            -1.0
        }
    };
    let shapes: String = (0..len)
        .map(|i| {
            let middle = -90.0 + (i as f64 + 0.5) * step;
            let start = middle - step / 2.0 + gap / 2.0;
            let end = middle + step / 2.0 - gap / 2.0;
            let color = &colors[i % colors.len()];
            let anchor = polar(cx, cy, or + 2.0, middle);
            let elbow = polar(cx, cy, or + 460.0 * 0.055, middle);
            let end_x = elbow.0 + direction_of(middle) * 720.0 * 0.032;
            let connector = if dark { "#E5E7EB" } else { color.as_str() };
            format!(
                "<path d=\"{}\" fill=\"{}\"/><polyline points=\"{},{} {},{} {},{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"1.5\" stroke-linejoin=\"round\"/><circle cx=\"{}\" cy=\"{}\" r=\"4\" fill=\"{}\"/>",
                annular_sector_path(cx, cy, ir, or, start, end, js::max(5.0, or * 0.035)),
                ea(color),
                c(anchor.0),
                c(anchor.1),
                c(elbow.0),
                c(elbow.1),
                c(end_x),
                c(elbow.1),
                ea(connector),
                c(end_x),
                c(elbow.1),
                ea(connector)
            )
        })
        .collect();
    let content: String = safe
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let middle = -90.0 + (i as f64 + 0.5) * step;
            let color = &colors[i % colors.len()];
            let icon_point = polar(cx, cy, (ir + or) * 0.54, middle);
            let elbow = polar(cx, cy, or + 460.0 * 0.055, middle);
            let direction = direction_of(middle);
            let end_x = elbow.0 + direction * 720.0 * 0.032;
            let text_x = if direction > 0.0 { end_x + 10.08 } else { end_x - 10.08 - label_width };
            let align = if direction > 0.0 { "left" } else { "right" };
            let heading_color = custom.clone().unwrap_or_else(|| if dark { outside.clone() } else { color.clone() });
            format!(
                "<div style=\"position:absolute;left:{}px;top:{}px;display:grid;width:48px;height:48px;place-items:center\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;text-align:{align};font-family:Arial,Helvetica,sans-serif;color:{}\"><div style=\"font-size:14px;font-weight:700;line-height:1.15;color:{}\">{}</div><div style=\"padding-top:8px;font-size:11px;line-height:1.18\">{}</div></div>",
                c(icon_point.0 - 24.0),
                c(icon_point.1 - 24.0),
                icon(en),
                c(text_x),
                c(elbow.1 - 7.0),
                n(label_width),
                ec(&outside),
                ec(&heading_color),
                fmt_or(en, "heading", || format!("Segment {}", i + 1)),
                eh(en, "description", "")
            )
        })
        .collect();
    wrap(
        item,
        mode,
        720.0,
        460.0,
        "position:relative;overflow:hidden",
        &format!(
            "<svg width=\"100%\" height=\"100%\" viewBox=\"0 0 720 460\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0;display:block\">{shapes}</svg>{content}"
        ),
    )
}

fn js_sign_or_one(v: f64) -> f64 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        1.0
    }
}

fn rounded_orthogonal_path(points: &[(f64, f64)], radius: f64) -> String {
    let Some(first) = points.first() else {
        return String::new();
    };
    let mut commands = vec![format!("M {} {}", n(first.0), n(first.1))];
    for i in 1..points.len() {
        let (px, py) = points[i - 1];
        let (cx, cy) = points[i];
        if (cy - py).abs() < 0.01 {
            commands.push(format!("L {} {}", n(cx), n(cy)));
            continue;
        }
        let mx = (px + cx) / 2.0;
        let hd = js_sign_or_one(cx - px);
        let vd = js_sign_or_one(cy - py);
        let sr = js::min_of([radius, (cx - px).abs() / 4.0, (cy - py).abs() / 2.0]);
        commands.push(format!("L {} {}", n(mx - hd * sr), n(py)));
        commands.push(format!(
            "Q {} {} {} {}",
            n(mx),
            n(py),
            n(mx),
            n(py + vd * sr)
        ));
        commands.push(format!("L {} {}", n(mx), n(cy - vd * sr)));
        commands.push(format!(
            "Q {} {} {} {}",
            n(mx),
            n(cy),
            n(mx + hd * sr),
            n(cy)
        ));
        commands.push(format!("L {} {}", n(cx), n(cy)));
    }
    commands.join(" ")
}

fn customer_journey(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = items(d, 6);
    let safe = if entries.len() >= 4 {
        entries
    } else {
        vec![
            Map::new(),
            heading("Awareness"),
            heading("Consideration"),
            heading("Experience"),
        ]
    };
    let start_entry = &safe[0];
    let stages = &safe[1..];
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let custom = custom_text_color(item);
    let tc = custom
        .clone()
        .unwrap_or_else(|| (if dark { "#F0F1F4" } else { "#111111" }).to_owned());
    let start = (57.6, 268.8);
    let node_radius = js::min(720.0 * 0.063, 420.0 * 0.11);
    let (top_y, bottom_y, sx, ex) = (126.0, 277.2, 208.8, 604.8);
    let sl = stages.len();
    let stage_points: Vec<(f64, f64)> = (0..sl)
        .map(|i| {
            (
                if sl == 1 {
                    (sx + ex) / 2.0
                } else {
                    sx + (i as f64 / (sl - 1) as f64) * (ex - sx)
                },
                if i % 2 == 0 { top_y } else { bottom_y },
            )
        })
        .collect();
    let last = stage_points.last().copied().unwrap_or(start);
    let mut path_points = vec![start];
    path_points.extend(stage_points.iter().copied());
    path_points.push((691.2, last.1));
    let path = rounded_orthogonal_path(&path_points, js::max(10.0, 720.0 * 0.018));
    let path_color = if dark { "#E2E2E2" } else { "#D1D1D1" };
    let start_color = normalize_chart_color(rstr(d.get("start_color")))
        .or_else(|| (colors.len() >= 12).then(|| colors[colors.len() - 2].clone()))
        .unwrap_or_else(|| "#D6D6D6".to_owned());
    let start_content = format!(
        "<div style=\"position:absolute;left:{}px;top:{}px;display:grid;width:{}px;height:{}px;place-items:center;border-radius:999px;background:{}\">{}</div>",
        c(start.0 - node_radius * 1.08),
        c(start.1 - node_radius * 1.08),
        c(node_radius * 2.16),
        c(node_radius * 2.16),
        ec(&start_color),
        icon(start_entry)
    );
    let stage_content: String = stages
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let (px, py) = stage_points[i];
            let color = &colors[i % colors.len()];
            let above = i % 2 == 1;
            let text_width = 122.4;
            let heading_y = if above { py - node_radius - 84.0 } else { py + node_radius + 10.5 };
            let heading_color = custom.clone().unwrap_or_else(|| if dark { tc.clone() } else { color.clone() });
            format!(
                "<div style=\"position:absolute;left:{}px;top:{}px;display:grid;width:{}px;height:{}px;place-items:center;border-radius:999px;background:{}\">{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;text-align:center;font-family:Arial,Helvetica,sans-serif;color:{}\"><div style=\"font-size:14px;font-weight:700;line-height:1.15;color:{}\">{}</div><div style=\"padding-top:7px;font-size:11px;line-height:1.15\">{}</div></div>",
                c(px - node_radius),
                c(py - node_radius),
                c(node_radius * 2.0),
                c(node_radius * 2.0),
                ec(color),
                icon(en),
                c(px - text_width / 2.0),
                c(heading_y),
                n(text_width),
                ec(&tc),
                ec(&heading_color),
                fmt_or(en, "heading", || format!("Stage {}", i + 1)),
                eh(en, "description", "")
            )
        })
        .collect();
    wrap(
        item,
        mode,
        720.0,
        420.0,
        "position:relative;overflow:hidden",
        &format!(
            "<svg width=\"100%\" height=\"100%\" viewBox=\"0 0 720 420\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0;display:block\"><path d=\"{path}\" fill=\"none\" stroke=\"{}\" stroke-width=\"3\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/></svg>{start_content}{stage_content}",
            ea(path_color)
        ),
    )
}

fn before_after(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = items(d, 10);
    let even: Vec<Rec> = entries
        .iter()
        .take(entries.len() - entries.len() % 2)
        .cloned()
        .collect();
    let safe = if even.len() >= 2 {
        even
    } else {
        vec![heading("Before"), heading("After")]
    };
    let pairs = safe.len() / 2;
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let custom = custom_text_color(item);
    let tc = custom
        .clone()
        .unwrap_or_else(|| (if dark { "#F0F1F4" } else { "#111111" }).to_owned());
    let (line_top, line_bottom) = (82.8, 432.4);
    let node_radius = js::min(720.0 * 0.043, 460.0 * 0.075);
    let (row_top, row_bottom) = (142.6, 372.6);
    let row_y = |i: usize| {
        if pairs == 1 {
            (row_top + row_bottom) / 2.0
        } else {
            row_top + (i as f64 / (pairs - 1) as f64) * (row_bottom - row_top)
        }
    };
    let pill_color = &colors[3.min(colors.len() - 1)];
    let pill_fill = if dark { "#FFFFFF" } else { pill_color.as_str() };
    let pill_text = if dark { pill_color.as_str() } else { "#F0F1F4" };
    let dividers: String = (0..pairs.saturating_sub(1))
        .map(|i| {
            format!(
                "<div style=\"position:absolute;left:352px;top:{}px;width:16px;height:16px;border-radius:999px;background:#D1D1D1\"></div>",
                c((row_y(i) + row_y(i + 1)) / 2.0 - 8.0)
            )
        })
        .collect();
    let rows: String = (0..pairs)
        .map(|i| {
            let be = &safe[i * 2];
            let ae = &safe[i * 2 + 1];
            let y = row_y(i);
            let bc = &colors[i % colors.len()];
            let ac = &colors[(i + pairs) % colors.len()];
            let bhc = custom.clone().unwrap_or_else(|| if dark { tc.clone() } else { bc.clone() });
            let ahc = custom.clone().unwrap_or_else(|| if dark { tc.clone() } else { ac.clone() });
            format!(
                "<div style=\"position:absolute;left:{}px;top:{}px;display:grid;width:{}px;height:{}px;place-items:center;border-radius:999px;background:{}\">{}</div><div style=\"position:absolute;left:32.4px;top:{}px;width:194.4px;font-family:Arial,Helvetica,sans-serif;color:{}\"><div style=\"font-size:14px;font-weight:700;color:{}\">{}</div><div style=\"padding-top:8px;font-size:11px;line-height:1.15\">{}</div></div><div style=\"position:absolute;left:{}px;top:{}px;display:grid;width:{}px;height:{}px;place-items:center;border-radius:999px;background:{}\">{}</div><div style=\"position:absolute;left:493.2px;top:{}px;width:194.4px;text-align:right;font-family:Arial,Helvetica,sans-serif;color:{}\"><div style=\"font-size:14px;font-weight:700;color:{}\">{}</div><div style=\"padding-top:8px;font-size:11px;line-height:1.15\">{}</div></div>",
                c(280.8 - node_radius),
                c(y - node_radius),
                c(node_radius * 2.0),
                c(node_radius * 2.0),
                ec(bc),
                icon(be),
                c(y - 16.0),
                ec(&tc),
                ec(&bhc),
                fmt_or(be, "heading", || format!("Before {}", i + 1)),
                eh(be, "description", ""),
                c(439.2 - node_radius),
                c(y - node_radius),
                c(node_radius * 2.0),
                c(node_radius * 2.0),
                ec(ac),
                icon(ae),
                c(y - 16.0),
                ec(&tc),
                ec(&ahc),
                fmt_or(ae, "heading", || format!("After {}", i + 1)),
                eh(ae, "description", "")
            )
        })
        .collect();
    let pill = |left: &str, label: &str| {
        format!(
            "<div style=\"position:absolute;left:{left}px;top:18.4px;display:grid;width:100.8px;height:32.2px;place-items:center;border-radius:999px;background:{};color:{};font-family:Arial,Helvetica,sans-serif;font-size:16px;font-weight:700\">{}</div>",
            ec(pill_fill),
            ec(pill_text),
            e(label)
        )
    };
    wrap(
        item,
        mode,
        720.0,
        460.0,
        "position:relative;overflow:hidden",
        &format!(
            "{}{}<div style=\"position:absolute;left:359.25px;top:{}px;width:1.5px;height:{}px;background:#D1D1D1\"></div><div style=\"position:absolute;left:356px;top:{}px;width:8px;height:8px;border-radius:999px;background:#D1D1D1\"></div><div style=\"position:absolute;left:356px;top:{}px;width:8px;height:8px;border-radius:999px;background:#D1D1D1\"></div>{dividers}{rows}",
            pill("32.4", rstr(d.get("before_label")).unwrap_or("Before")),
            pill("586.8", rstr(d.get("after_label")).unwrap_or("After")),
            n(line_top),
            c(line_bottom - line_top),
            c(line_top - 4.0),
            c(line_bottom - 4.0)
        ),
    )
}

fn impact_effort(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let entries = items(d, 4);
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let tc = with_hash(rstr(item.get("text_color")))
        .unwrap_or_else(|| (if dark { "#F3F4F6" } else { "#111111" }).to_owned());
    let defaults = [
        "Quick Wins",
        "Strategic Priorities",
        "Deprioritize",
        "Fill-ins",
    ];
    let callout_width = 147.6;
    let callout_gap = 14.4;
    // (outerX, outerY, circleX, circleY, side, horizontalTop, verticalLeft)
    let positions = [
        (189.0, 40.0, 264.0, 122.0, -1.0, true, true),
        (402.0, 40.0, 441.0, 122.0, 1.0, true, false),
        (402.0, 276.0, 441.0, 319.0, 1.0, false, false),
        (189.0, 276.0, 264.0, 319.0, -1.0, false, true),
    ];
    let callouts: String = entries
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let p = positions[i];
            let left = p.4 < 0.0;
            let color = &colors[i % colors.len()];
            let top = if i < 2 { p.3 - 40.0 } else { p.3 - 4.0 };
            let cl = if left { p.0 - callout_gap - callout_width } else { p.0 + 113.0 + callout_gap };
            format!(
                "<div style=\"position:absolute;left:{}px;top:{}px;width:{}px;text-align:{};color:{}\"><div style=\"font-size:14px;font-weight:700;color:{}\">{}</div><div style=\"padding-top:7px;font-size:12px;line-height:1.2\">{}</div></div>",
                n(cl),
                n(top),
                n(callout_width),
                if left { "right" } else { "left" },
                ec(&tc),
                ec(color),
                eh(en, "heading", defaults[i]),
                eh(en, "description", "")
            )
        })
        .collect();
    let empty_entry = Map::new();
    let corners: String = positions
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let en = entries.get(i).unwrap_or(&empty_entry);
            let color = &colors[i % colors.len()];
            let nt = black_or_white_text_color(color);
            let (bw, bh, th) = (113.0, 125.0, 42.0);
            let hy = if p.5 { p.1 } else { p.1 + bh - th };
            let vx = if p.6 { p.0 } else { p.0 + bw - th };
            format!(
                "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{}\"/><rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{}\"/><circle cx=\"{}\" cy=\"{}\" r=\"20\" fill=\"{}\"/><text x=\"{}\" y=\"{}\" text-anchor=\"middle\" fill=\"{}\" font-size=\"17\" font-weight=\"700\">{}</text>",
                n(p.0),
                n(hy),
                n(bw),
                n(th),
                ec(color),
                n(vx),
                n(p.1),
                n(th),
                n(bh),
                ec(color),
                n(p.2),
                n(p.3),
                ec(color),
                n(p.2),
                n(p.3 + 7.0),
                ea(nt),
                fmt_or(en, "label", || pad2(i + 1))
            )
        })
        .collect();
    let lbl = |key: &str, fallback: &str| e(rstr(d.get(key)).unwrap_or(fallback));
    let t = ec(&tc);
    format!(
        "<div style=\"{}{}overflow:hidden;font-family:Arial,Helvetica,sans-serif\"><svg viewBox=\"0 0 720 420\" width=\"100%\" height=\"100%\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0\"><line x1=\"190\" y1=\"220\" x2=\"516\" y2=\"220\" stroke=\"#d1d1d1\" stroke-width=\"2\"/><line x1=\"353\" y1=\"40\" x2=\"353\" y2=\"401\" stroke=\"#d1d1d1\" stroke-width=\"2\"/><path d=\"M 190 220 l 12 -7 v 14 z M 516 220 l -12 -7 v 14 z M 353 40 l -7 12 h 14 z M 353 401 l -7 -12 h 14 z\" fill=\"#d1d1d1\"/><circle cx=\"353\" cy=\"220\" r=\"13\" fill=\"#d1d1d1\"/>{corners}</svg>{callouts}<div style=\"position:absolute;left:367px;top:225px;color:{t};font-size:12px\">{}</div><div style=\"position:absolute;left:323px;top:196px;transform:rotate(-90deg);color:{t};font-size:12px\">{}</div><div style=\"position:absolute;left:148px;top:212px;width:34px;text-align:right;color:{t};font-size:12px\">{}</div><div style=\"position:absolute;left:524px;top:212px;color:{t};font-size:12px\">{}</div><div style=\"position:absolute;left:333px;top:15px;width:40px;text-align:center;color:{t};font-size:12px\">{}</div><div style=\"position:absolute;left:333px;top:403px;width:40px;text-align:center;color:{t};font-size:12px\">{}</div></div>",
        frame_style(item, mode, size(720.0, 420.0)),
        transform_style(item),
        lbl("x_axis_label", "Impact"),
        lbl("y_axis_label", "Effort"),
        lbl("low_label", "Low"),
        lbl("high_label", "High"),
        lbl("high_label", "High"),
        lbl("low_label", "Low")
    )
}

fn comparison_matrix(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let criteria: Vec<String> = arr(d.get("criteria"))
        .iter()
        .map(|v| rstr(Some(v)).unwrap_or("").to_owned())
        .collect();
    let criteria = if criteria.is_empty() {
        vec!["Criterion".to_owned()]
    } else {
        criteria
    };
    let entries = items(d, 6);
    let colors = palette(item);
    let card = with_hash(rstr(d.get("card_color"))).unwrap_or_else(|| "#E4E4E7".to_owned());
    let bg_text =
        with_hash(rstr(d.get("background_text_color"))).unwrap_or_else(|| "#111111".to_owned());
    let cl = criteria.len();
    let criteria_rows: String = criteria
        .iter()
        .map(|cr| format!("<div style=\"display:grid;place-items:center;border-top:1px solid #d1d5db;font-size:12px\">{}</div>", e(cr)))
        .collect();
    let columns: String = entries
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let values: Vec<String> = arr(en.get("values")).iter().map(|v| rstr(Some(v)).unwrap_or("").to_owned()).collect();
            let color = &colors[i % colors.len()];
            let ct = black_or_white_text_color(color);
            let cells: String = (0..cl)
                .map(|vi| {
                    format!(
                        "<div style=\"display:grid;place-items:center;border-top:1px solid rgba(255,255,255,.35);font-size:12px\">{}</div>",
                        e(values.get(vi).map_or("", String::as_str))
                    )
                })
                .collect();
            format!(
                "<div style=\"position:relative;display:grid;grid-template-rows:110px repeat({cl},1fr);background:{};color:{}\"><div style=\"display:grid;place-items:center;padding:20px 8px 8px;text-align:center;font-size:14px;font-weight:700\"><span style=\"position:absolute;top:-24px;display:grid;width:54px;height:54px;place-items:center;border-radius:50%;background:{};border:3px solid {}\">{}</span>{}</div>{cells}</div>",
                ec(color),
                ec(ct),
                ec(&card),
                ec(color),
                icon_image(en.get("icon"), en.get("color"), Some(&bg_text), 48.0),
                fmt_or(en, "heading", || format!("Option {}", i + 1))
            )
        })
        .collect();
    format!(
        "<div style=\"{}{}overflow:hidden;padding:54px 22px 28px;box-sizing:border-box;font-family:Arial,Helvetica,sans-serif\"><div style=\"display:grid;height:258px;grid-template-columns:130px repeat({},1fr);gap:4px\"><div style=\"display:grid;grid-template-rows:110px repeat({cl},1fr);background:{};color:{}\"><div style=\"display:grid;place-items:center;font-size:14px;font-weight:700\">Criteria</div>{criteria_rows}</div>{columns}</div></div>",
        frame_style(item, mode, size(720.0, 340.0)),
        transform_style(item),
        entries.len().max(1),
        ec(&card),
        ec(&bg_text)
    )
}

fn org_chart(item: &Rec, mode: Mode) -> String {
    hierarchy(item, mode, false)
}

fn decision_tree(item: &Rec, mode: Mode) -> String {
    hierarchy(item, mode, true)
}

fn hierarchy(item: &Rec, mode: Mode, decision: bool) -> String {
    let d = data(item);
    let raw = items(d, 18);
    let entries = if raw.is_empty() {
        vec![entry(&[
            ("id", Value::String("root".into())),
            ("parent_id", Value::Null),
            (
                "heading",
                Value::String((if decision { "Decision" } else { "Leader" }).into()),
            ),
        ])]
    } else {
        raw
    };
    let colors = palette(item);
    let dark = is_dark(&base_color(item));
    let ids: Vec<String> = entries
        .iter()
        .enumerate()
        .map(|(i, en)| s(en, "id").map_or_else(|| format!("node-{i}"), str::to_owned))
        .collect();
    let mut by_id: HashMap<&str, usize> = HashMap::new();
    for (i, id) in ids.iter().enumerate() {
        by_id.insert(id.as_str(), i);
    }
    let parent_of = |en: &Rec| by_id.get(s(en, "parent_id").unwrap_or("")).copied();
    let mut depths = vec![0usize; entries.len()];
    for (index, en) in entries.iter().enumerate() {
        let mut parent = s(en, "parent_id");
        let mut seen = vec![index];
        while let Some(p) = parent {
            let Some(&pi) = by_id.get(p) else { break };
            if seen.contains(&pi) {
                break;
            }
            seen.push(pi);
            depths[index] += 1;
            parent = s(&entries[pi], "parent_id");
        }
    }
    let max_depth = depths.iter().copied().max().unwrap_or(0);
    let mut counts: HashMap<usize, usize> = HashMap::new();
    for dd in &depths {
        *counts.entry(*dd).or_insert(0) += 1;
    }
    let max_level_count = counts.values().copied().fold(1, usize::max);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
    for (index, en) in entries.iter().enumerate() {
        if let Some(pi) = parent_of(en)
            && pi != index
        {
            children[pi].push(index);
        }
    }
    let mut positions: Vec<(f64, f64)> = (0..entries.len())
        .map(|index| {
            let same: Vec<usize> = (0..entries.len())
                .filter(|j| depths[*j] == depths[index])
                .collect();
            let order = same.iter().position(|j| *j == index).unwrap_or(0);
            (
                ((order + 1) as f64 / (same.len() + 1) as f64) * 720.0,
                44.0 + (depths[index] as f64 / max_depth.max(1) as f64) * 272.0,
            )
        })
        .collect();
    if decision {
        let root = entries
            .iter()
            .position(|en| parent_of(en).is_none())
            .unwrap_or(0);
        positions[root] = (360.0, 180.0);
        let anchors = [(202.0, 97.0), (202.0, 263.0), (518.0, 97.0), (518.0, 263.0)];
        for (co, &ci) in children[root].iter().take(anchors.len()).enumerate() {
            let (x, y) = anchors[co];
            positions[ci] = (x, y);
            let leaves = &children[ci];
            for (lo, &li) in leaves.iter().enumerate() {
                positions[li] = (
                    if x < 360.0 { 58.0 } else { 662.0 },
                    y + (lo as f64 - (leaves.len() as f64 - 1.0) / 2.0) * 62.0,
                );
            }
        }
    }
    let box_w = 720.0 * js::min(0.19, 0.76 / js::max(2.0, max_level_count as f64));
    let box_h = 360.0 * 0.14;
    let connectors: String = entries
        .iter()
        .enumerate()
        .map(|(index, en)| {
            let Some(pi) = parent_of(en) else {
                return String::new();
            };
            let p = positions[pi];
            let cur = positions[index];
            if decision {
                return format!(
                    "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"/>",
                    n(p.0),
                    n(p.1),
                    n(cur.0),
                    n(cur.1)
                );
            }
            let my = (p.1 + cur.1) / 2.0;
            format!(
                "<path d=\"M {} {} V {} H {} V {}\"/>",
                n(p.0),
                n(p.1 + box_h / 2.0),
                n(my),
                n(cur.0),
                n(cur.1 - box_h / 2.0)
            )
        })
        .collect();
    let nodes: String = entries
        .iter()
        .enumerate()
        .map(|(index, en)| {
            let (x, y) = positions[index];
            let depth = depths[index];
            let color = &colors[depth.min(colors.len() - 1)];
            let nt = black_or_white_text_color(color);
            let radius = match depth {
                0 => 58.0,
                1 => 44.0,
                _ => 28.0,
            };
            if decision {
                format!(
                    "<div style=\"position:absolute;left:{}px;top:{}px;display:grid;width:{}px;height:{}px;place-items:center;border-radius:50%;background:{};color:{};text-align:center;font-size:{}px;font-weight:{};padding:8px;box-sizing:border-box\">{}</div>",
                    n(x - radius),
                    n(y - radius),
                    n(radius * 2.0),
                    n(radius * 2.0),
                    ec(color),
                    ec(nt),
                    if depth == 2 { 9 } else { 11 },
                    if depth == 2 { 400 } else { 700 },
                    eh(en, "heading", "")
                )
            } else {
                format!(
                    "<div style=\"position:absolute;left:{}px;top:{}px;width:{}px;height:{}px;background:{};color:{};text-align:center;padding:7px 8px;box-sizing:border-box\"><div style=\"font-size:14px;font-weight:700\">{}</div><div style=\"padding-top:3px;font-size:12px\">{}</div></div>",
                    n(x - box_w / 2.0),
                    n(y - box_h / 2.0),
                    n(box_w),
                    n(box_h),
                    ec(color),
                    ec(nt),
                    eh(en, "heading", ""),
                    eh(en, "description", "")
                )
            }
        })
        .collect();
    format!(
        "<div style=\"{}{}overflow:hidden;font-family:Arial,Helvetica,sans-serif\"><svg viewBox=\"0 0 720 360\" width=\"100%\" height=\"100%\" preserveAspectRatio=\"none\" style=\"position:absolute;inset:0;fill:none;stroke:{};stroke-width:2\">{connectors}</svg>{nodes}</div>",
        frame_style(item, mode, size(720.0, 360.0)),
        transform_style(item),
        if dark { "#e4e4e7" } else { "#d1d1d1" }
    )
}

fn mind_map_layout(count: usize, width: f64, height: f64) -> (f64, Vec<(f64, f64)>) {
    let cx = width / 2.0;
    let cy = height / 2.0;
    let radius = js::max(
        28.0,
        js::min(width * 0.105, height * if count >= 5 { 0.19 } else { 0.22 }),
    );
    let positions = match count {
        1 => vec![(cx, cy - radius * 0.25)],
        2 => vec![(cx - radius * 0.78, cy), (cx + radius * 0.78, cy)],
        3 => vec![
            (cx - radius * 0.78, cy - radius * 0.58),
            (cx, cy + radius * 0.72),
            (cx + radius * 0.78, cy - radius * 0.58),
        ],
        4 => vec![
            (cx - radius * 0.78, cy - radius * 0.7),
            (cx - radius * 0.78, cy + radius * 0.7),
            (cx + radius * 0.78, cy - radius * 0.7),
            (cx + radius * 0.78, cy + radius * 0.7),
        ],
        _ => {
            let left = count.div_ceil(2);
            let right = count - left;
            let step = radius * 1.45;
            let column = |cc: usize, x: f64| {
                (0..cc).map(move |i| (x, cy - (step * (cc as f64 - 1.0)) / 2.0 + i as f64 * step))
            };
            column(left, cx - radius * 0.78)
                .chain(column(right, cx + radius * 0.78))
                .collect()
        }
    };
    (radius, positions)
}

struct TextBox {
    x: f64,
    y: f64,
    width: f64,
    heading_height: f64,
    description_height: f64,
    middle: bool,
}

fn mind_map_text_box(p: (f64, f64), radius: f64, width: f64, height: f64) -> TextBox {
    let hh = js::max(22.0, height * 0.075);
    let dh = js::max(30.0, height * 0.12);
    let tw = js::max(100.0, js::min(width * 0.27, p.0 - radius - 16.0));
    let bottom_center = p.1 + radius > height * 0.82 && (p.0 - width / 2.0).abs() < radius * 0.5;
    if bottom_center {
        return TextBox {
            x: width / 2.0 - tw / 2.0,
            y: js::min(height - hh - dh, p.1 + radius + 10.0),
            width: tw,
            heading_height: hh,
            description_height: dh,
            middle: true,
        };
    }
    let is_left = p.0 < width / 2.0;
    TextBox {
        x: if is_left { 0.0 } else { width - tw },
        y: clamp(p.1 - (hh + dh) / 2.0, 0.0, height - hh - dh),
        width: tw,
        heading_height: hh,
        description_height: dh,
        middle: false,
    }
}

fn mind_map(item: &Rec, mode: Mode) -> String {
    let d = data(item);
    let top: Vec<Rec> = arr(d.get("items"))
        .iter()
        .map(|v| rec(Some(v)).clone())
        .collect();
    let nested: Vec<Rec> = arr(top.first().and_then(|t| t.get("items")))
        .iter()
        .map(|v| rec(Some(v)).clone())
        .collect();
    let entries: Vec<Rec> = (if top.len() == 1 && !nested.is_empty() {
        nested
    } else {
        top
    })
    .into_iter()
    .take(8)
    .collect();
    let safe = or_default(entries, vec![heading("Core idea")]);
    let k = Common::new(item);
    let tc = k.text("#111111", "#F0F1F4");
    let muted = k.text("#222222", "#E1E4EA");
    let (radius, positions) = mind_map_layout(safe.len(), 720.0, 380.0);
    let content: String = safe
        .iter()
        .enumerate()
        .map(|(i, en)| {
            let p = positions[i];
            let tb = mind_map_text_box(p, radius, 720.0, 380.0);
            let align = if tb.middle { "center" } else { "flex-end" };
            format!(
                "<div style=\"position:absolute;left:{}px;top:{}px;display:grid;width:{}px;height:{}px;place-items:center;border-radius:999px;overflow:hidden\"><span style=\"position:absolute;inset:0;border-radius:inherit;background:{};opacity:.88\"></span>{}</div><div style=\"position:absolute;left:{}px;top:{}px;width:{}px;text-align:center;color:{}\"><div style=\"display:flex;align-items:{align};justify-content:center;height:{}px;overflow:hidden;font-size:17px;font-weight:700;line-height:1.1\">{}</div><div style=\"height:{}px;overflow:hidden;font-size:12px;line-height:1.2;color:{}\">{}</div></div>",
                c(p.0 - radius),
                c(p.1 - radius),
                c(radius * 2.0),
                c(radius * 2.0),
                ec(k.color(i)),
                icon_image(en.get("icon"), en.get("color"), None, 21.0),
                c(tb.x),
                c(tb.y),
                c(tb.width),
                ec(&tc),
                c(tb.heading_height),
                fmt_or(en, "heading", || format!("Idea {}", i + 1)),
                c(tb.description_height),
                ec(&muted),
                eh(en, "description", "")
            )
        })
        .collect();
    wrap(
        item,
        mode,
        720.0,
        380.0,
        "overflow:hidden;font-family:Arial,Helvetica,sans-serif",
        &format!("<div style=\"position:absolute;inset:0\">{content}</div>"),
    )
}
