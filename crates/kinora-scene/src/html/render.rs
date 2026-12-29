//! Port of the element renderers of `lib/template-v2-json-to-html.ts`.

// Markup is built the way upstream builds it (`items.map(...).join("")`).
#![allow(clippy::format_collect)]

use std::cell::RefCell;
use std::fmt::Write as _;

use serde_json::{Map, Value};

use super::chart::{chart_config, normalize_chart_color};
use super::flow::{FlowBox, FlowDeps, Size, intrinsic_flow_size, layout_flow_children};
use super::fonts::{local_font_options_from_unknown, render_local_font_face_css};
use super::js;
use super::text::{
    TextMeasure, TextRun, display_text, normalize_math_latex, normalize_raw_text_markdown_runs,
    raw_font, raw_text_content, split_lines,
};
use super::util::{
    Rec, arr, clamp, color_with_opacity, css_alignment, css_number, css_url, empty,
    escape_css_color, escape_css_font, escape_html, escape_style_text, has_own, horizontal_align,
    merge, nn, normalize_css_color, raw_str, rbool, rec, rec_nn, rnum, rstr, rstr_value,
    text_align, vertical_align, with,
};
use super::{AssetEnv, ChartSpec};

pub const TEXT_AUTOFIT_ATTR: &str = "data-kinora-text-autofit";
const AUTOFIT_SCRIPT: &str = include_str!("assets/autofit-script.html");
pub const CHART_SCRIPTS: &str = include_str!("assets/chart-scripts.html");
pub const MATH_CSS: &str = "\n.kinora-math{line-height:normal;overflow:visible}\n.kinora-math>.katex{color:inherit;font:inherit;line-height:inherit;white-space:nowrap}\n.kinora-math>.katex>math{color:inherit;font-size:1em;margin:0;overflow:visible}\n";

const ELEMENT_TYPES: [&str; 14] = [
    "text",
    "container",
    "image",
    "text-list",
    "table",
    "vector",
    "svg",
    "chart",
    "infographic",
    "flex",
    "grid",
    "group",
    "list-view",
    "grid-view",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Absolute,
    Flow,
}

/// `Box`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxF {
    pub x: f64,
    pub y: f64,
    pub width: Option<f64>,
    pub height: Option<f64>,
}

/// Renders KaTeX MathML for a LaTeX run (`renderMathHtml(latex, { displayMode, output: "mathml" })`).
pub type MathRender<'a> = &'a dyn Fn(&str, bool) -> String;

pub struct Ctx<'a> {
    pub measure: TextMeasure<'a>,
    pub math: Option<MathRender<'a>>,
    pub charts: RefCell<Vec<ChartSpec>>,
}

impl FlowDeps for Ctx<'_> {
    fn element_box(&self, element: &Rec) -> FlowBox {
        let b = read_box(element, None);
        let fallback = self.html_element_size(element, None);
        FlowBox {
            x: b.x,
            y: b.y,
            width: b.width.unwrap_or(fallback.width),
            height: b.height.unwrap_or(fallback.height),
        }
    }

    fn element_size(&self, element: &Rec, fallback: Option<Size>) -> Size {
        self.html_element_size(element, fallback)
    }

    fn is_manual_positioned(&self, element: &Rec) -> bool {
        element.get(crate::upstream::MANUAL_POSITION) == Some(&Value::Bool(true))
    }

    fn measure(&self) -> TextMeasure<'_> {
        self.measure
    }
}

// ---- payload ----

pub struct Payload {
    pub items: Vec<Rec>,
    pub width: f64,
    pub height: f64,
    pub background: String,
}

/// `templateV2RenderPayload`.
#[must_use]
pub fn render_payload(ui: &Value, assets: &AssetEnv) -> Option<Payload> {
    let record = rec(Some(ui));
    let items: Vec<Rec> = arr(record.get("elements"))
        .iter()
        .chain(arr(record.get("components")))
        .map(|item| match normalize_asset_urls(item, assets) {
            Value::Object(m) => m,
            _ => Map::new(),
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    let background = normalize_css_color(rstr(record.get("background")).unwrap_or("#FFFFFF"));
    Some(Payload {
        items,
        width: 1280.0,
        height: 720.0,
        background,
    })
}

/// `normalizeTemplateV2AssetUrls`.
fn normalize_asset_urls(value: &Value, assets: &AssetEnv) -> Value {
    match value {
        Value::Array(a) => {
            Value::Array(a.iter().map(|x| normalize_asset_urls(x, assets)).collect())
        }
        Value::Object(m) if !m.is_empty() => {
            let mut out: Rec = m
                .iter()
                .map(|(k, v)| (k.clone(), normalize_asset_urls(v, assets)))
                .collect();
            if rstr(out.get("type")) == Some("image")
                && let Some(source) = rstr(out.get("data")).map(str::to_owned)
            {
                out.insert("data".into(), Value::String(assets.resolve(&source)));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn has_chart_item(item: &Rec) -> bool {
    if is_component(item) {
        return arr(item.get("elements"))
            .iter()
            .any(|e| has_chart_item(rec(Some(e))));
    }
    if rstr(item.get("type")) == Some("chart") {
        return true;
    }
    if let Some(Value::Array(c)) = item.get("children") {
        return c.iter().any(|e| has_chart_item(rec(Some(e))));
    }
    if let Some(Value::Array(c)) = item.get("elements") {
        return c.iter().any(|e| has_chart_item(rec(Some(e))));
    }
    if let Some(child) = rec_nn(item.get("child")) {
        return has_chart_item(child);
    }
    rec_nn(item.get("item")).is_some_and(has_chart_item)
}

fn render_font_asset_tags(fonts: Option<&Value>) -> String {
    let css: String = local_font_options_from_unknown(fonts)
        .iter()
        .map(render_local_font_face_css)
        .collect();
    if css.is_empty() {
        String::new()
    } else {
        format!("<style>{}</style>", escape_style_text(&css))
    }
}

impl Ctx<'_> {
    fn render_slide_root(
        &self,
        items: &[Rec],
        width: f64,
        height: f64,
        background: &str,
    ) -> String {
        let content: String = items
            .iter()
            .map(|i| self.render_item(i, Mode::Absolute))
            .collect();
        format!(
            "<div class=\"relative overflow-hidden\" data-template-v2-html-slide=\"true\" style=\"box-sizing:border-box;position:relative;width:{}px;height:{}px;overflow:hidden;background:{background};font-family:Arial,Helvetica,sans-serif\">{content}</div>",
            css_number(width),
            css_number(height)
        )
    }

    /// `jsonToHtml`.
    #[must_use]
    pub fn json_to_html(&self, p: &Payload, fonts: Option<&Value>) -> String {
        let chart_scripts = if p.items.iter().any(has_chart_item) {
            CHART_SCRIPTS
        } else {
            ""
        };
        let font_tags = render_font_asset_tags(fonts);
        let bg = escape_css_color(&p.background);
        let root = self.render_slide_root(&p.items, p.width, p.height, &bg);
        let autofit = if root.contains(TEXT_AUTOFIT_ATTR) {
            AUTOFIT_SCRIPT
        } else {
            ""
        };
        format!(
            "<!doctype html>\n<html><head><meta charset=\"utf-8\">{font_tags}<style>\nhtml,body{{margin:0;width:100%;height:100%;overflow:hidden;background:{bg}}}\nbody{{font-family:Arial,Helvetica,sans-serif}}\n*,*::before,*::after{{box-sizing:border-box}}\n{MATH_CSS}\n</style></head><body>{root}{autofit}{chart_scripts}</body></html>"
        )
    }

    /// `jsonToHtmlFragment`.
    #[must_use]
    pub fn json_to_html_fragment(&self, p: &Payload, fonts: Option<&Value>) -> String {
        let bg = escape_css_color(&p.background);
        format!(
            "{}<style>{MATH_CSS}</style>{}",
            render_font_asset_tags(fonts),
            self.render_slide_root(&p.items, p.width, p.height, &bg)
        )
    }

    pub fn render_item(&self, item: &Rec, mode: Mode) -> String {
        if is_component(item) {
            let mut component = item.clone();
            component.shift_remove("size");
            component.insert("type".into(), Value::String("group".into()));
            component.insert(
                "children".into(),
                item.get("elements").cloned().unwrap_or(Value::Null),
            );
            return self.render_group(&component, mode);
        }
        match rstr(item.get("type")) {
            Some("vector") => render_polygon(item, mode),
            Some("svg") => render_svg(item, mode),
            Some("image") => render_image(item, mode),
            Some("text") => self.render_text(item, mode),
            Some("text-list") => self.render_text_list(item, mode),
            Some("table") => self.render_table(item, mode),
            Some("container") => self.render_container(item, mode),
            Some("flex" | "list-view") => self.render_flex(item, mode),
            Some("grid" | "grid-view") => self.render_grid(item, mode),
            Some("group") => self.render_group(item, mode),
            Some("chart") => self.render_chart(item, mode),
            Some("infographic") => super::infographic::render_infographic(item, mode),
            _ => {
                if matches!(item.get("children"), Some(Value::Array(_))) {
                    self.render_group(item, mode)
                } else if rec_nn(item.get("child")).is_some() {
                    self.render_container(item, mode)
                } else {
                    String::new()
                }
            }
        }
    }

    fn render_text(&self, item: &Rec, mode: Mode) -> String {
        let font = rec(item.get("font"));
        let alignment = rec(item.get("alignment"));
        let horizontal = rstr(alignment.get("horizontal"));
        let vertical = rstr(alignment.get("vertical"));
        let runs = normalized_runs_for_html(item, Some(&Value::Object(font.clone())));
        let run_html: String = runs
            .iter()
            .map(|r| self.render_text_run_html(r, &merge(font, r.font.as_ref().unwrap_or(empty()))))
            .collect();
        format!(
            "<div {TEXT_AUTOFIT_ATTR}=\"true\" style=\"{}{}{}{}display:flex;align-items:{};justify-content:{};{}{}text-align:{};\"><span style=\"display:block;width:100%\">{run_html}</span></div>",
            frame_style(item, mode, None),
            transform_style(item),
            font_style(font, false, false),
            text_shadow_style(item),
            vertical_align(vertical),
            horizontal_align(horizontal),
            line_height_style(font, Some(1.1)),
            text_overflow_style(),
            text_align(horizontal)
        )
    }

    fn render_text_list(&self, item: &Rec, mode: Mode) -> String {
        let marker = rstr(item.get("marker"));
        let tag = if marker == Some("number") { "ol" } else { "ul" };
        let font = rec(item.get("font"));
        let item_gap = js::max(0.0, rnum(item.get("gap")).unwrap_or(0.0));
        let raw_marker_gap = rnum(nn(item.get("marker_gap"), item.get("markerGap")));
        let marker_gap = raw_marker_gap.map(|g| js::max(0.0, g));
        let custom = marker != Some("none") && marker_gap.is_some();
        let font_value = Value::Object(font.clone());
        let entries: String = arr(item.get("items"))
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let runs = normalized_list_runs_for_html(entry, Some(&font_value));
                let html: String = runs.iter().map(|r| self.render_text_run_html(r, &merge(font, r.font.as_ref().unwrap_or(empty())))).collect();
                let gap_style = if index > 0 && item_gap > 0.0 { format!("margin-top:{}px;", css_number(item_gap)) } else { String::new() };
                if custom {
                    let marker_text = if marker == Some("number") { format!("{}.", index + 1) } else { "•".to_owned() };
                    return format!(
                        "<li style=\"{gap_style}display:grid;grid-template-columns:max-content minmax(0,1fr);column-gap:{}px;{}\"><span aria-hidden=\"true\">{marker_text}</span><span>{html}</span></li>",
                        css_number(marker_gap.unwrap_or(0.0)),
                        text_overflow_style()
                    );
                }
                format!("<li style=\"{gap_style}{}\">{html}</li>", text_overflow_style())
            })
            .collect();
        let hides = marker == Some("none") || custom;
        let list_style = format!(
            "margin:0;padding-left:{}px;{}",
            if hides { 0 } else { 24 },
            if hides { "list-style-type:none;" } else { "" }
        );
        format!(
            "<div style=\"{}{}{}{}\"><{tag} style=\"{list_style}\">{entries}</{tag}></div>",
            frame_style(item, mode, None),
            transform_style(item),
            font_style(font, true, false),
            text_overflow_style()
        )
    }

    fn render_table(&self, item: &Rec, mode: Mode) -> String {
        let rows = table_rows(item);
        if rows.is_empty() {
            return format!(
                "<div style=\"{}{}overflow:hidden\"></div>",
                frame_style(item, mode, None),
                transform_style(item)
            );
        }
        let row_count = rows.len().max(1);
        let col_count = rows.iter().map(Vec::len).max().unwrap_or(0).min(MAX_CELLS / row_count).max(1);
        let table_font = table_base_font(item);
        let empty_cell = Value::Object(Map::new());
        let mut cells = String::new();
        for (ri, row) in rows.iter().enumerate() {
            for ci in 0..col_count {
                let cell = match row.get(ci) {
                    None | Some(Value::Null) => &empty_cell,
                    Some(v) => v,
                };
                let header = ri == 0;
                let _ = write!(
                    cells,
                    "<div style=\"{}\">{}</div>",
                    table_cell_style(cell, header, &table_font),
                    self.cell_text(cell, &table_font, header)
                );
            }
        }
        format!(
            "<div style=\"{}{}display:grid;grid-template-columns:repeat({col_count},minmax(0,1fr));grid-template-rows:repeat({row_count},minmax(0,1fr));overflow:hidden\">{cells}</div>",
            frame_style(item, mode, None),
            transform_style(item)
        )
    }

    fn render_container(&self, item: &Rec, mode: Mode) -> String {
        let child = rec_nn(item.get("child"));
        let alignment = rec(item.get("alignment"));
        let style = format!(
            "{}{}{}display:flex;align-items:{};justify-content:{};{}",
            frame_style(item, mode, None),
            box_style(item),
            padding_style(rec(item.get("padding"))),
            vertical_align(rstr(alignment.get("vertical"))),
            horizontal_align(rstr(alignment.get("horizontal"))),
            container_overflow_style(item, child)
        );
        let child_mode = if child.is_some_and(|c| rec_nn(c.get("position")).is_some()) {
            Mode::Absolute
        } else {
            Mode::Flow
        };
        let rendered = match child {
            Some(c) if child_mode == Mode::Flow => {
                self.render_item(&with_container_content_size(item, c), child_mode)
            }
            Some(c) => self.render_item(c, child_mode),
            None => String::new(),
        };
        format!("<div style=\"{style}\">{rendered}</div>")
    }

    fn render_flex(&self, item: &Rec, mode: Mode) -> String {
        let row = rstr(item.get("direction")) == Some("row");
        let direction = if row { "row" } else { "column" };
        let gap = rnum(item.get("gap")).unwrap_or(0.0);
        let row_gap = rnum(nn(item.get("rowGap"), item.get("row_gap"))).unwrap_or(gap);
        let column_gap = rnum(nn(item.get("columnGap"), item.get("column_gap"))).unwrap_or(gap);
        let children_list = read_layout_children(item);
        let records: Vec<&Rec> = children_list.iter().map(|c| rec(Some(c))).collect();
        let parent_box = self.element_box(item);
        let laid = layout_flow_children(item, &records, parent_box, self);
        let children: String = laid
            .iter()
            .map(|l| match (l.layout_managed, l.box_) {
                (true, Some(b)) => {
                    let size = with(
                        rec(l.child.get("size")),
                        [("width", js::num(b.width)), ("height", js::num(b.height))],
                    );
                    let child = with(l.child, [("size", Value::Object(size))]);
                    self.render_item(&child, Mode::Flow)
                }
                _ => self.render_item(l.child, Mode::Flow),
            })
            .collect();
        let wrap = rbool(item.get("wrap"));
        let style = format!(
            "{}{}{}display:flex;flex-direction:{direction};flex-wrap:{};align-items:{};justify-content:{};gap:{}px;column-gap:{}px;row-gap:{}px;overflow:visible",
            flex_frame_style(item, mode, &records, row, wrap, column_gap, row_gap),
            box_style(item),
            padding_style(rec(item.get("padding"))),
            if wrap { "wrap" } else { "nowrap" },
            css_alignment(
                rstr(nn(item.get("alignItems"), item.get("align_items"))),
                "stretch"
            ),
            css_alignment(
                rstr(nn(item.get("justifyContent"), item.get("justify_content"))),
                "flex-start"
            ),
            css_number(gap),
            css_number(column_gap),
            css_number(row_gap)
        );
        format!("<div style=\"{style}\">{children}</div>")
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    fn render_grid(&self, item: &Rec, mode: Mode) -> String {
        let columns = js::max(1.0, rnum(item.get("columns")).unwrap_or(1.0).floor()).min(MAX_LINES);
        let gap = rnum(item.get("gap")).unwrap_or(0.0);
        let row_gap = rnum(nn(item.get("rowGap"), item.get("row_gap"))).unwrap_or(gap);
        let column_gap = rnum(nn(item.get("columnGap"), item.get("column_gap"))).unwrap_or(gap);
        let children_list = read_layout_children(item);
        let rendered_rows = js::max(1.0, (children_list.len() as f64 / columns).ceil());
        let rows = rnum(item.get("rows")).map(|r| js::max(1.0, r.floor()).min(MAX_LINES));
        let size = rec(item.get("size"));
        let explicit_height = rnum(size.get("height"));
        let explicit_width = rnum(size.get("width"));
        let children: String = children_list
            .iter()
            .map(|c| self.render_item(rec(Some(c)), Mode::Flow))
            .collect();
        let row_template = match rows {
            None => String::new(),
            Some(r) => match explicit_height {
                None => format!(
                    "grid-template-rows:repeat({},minmax(0,1fr));",
                    js::num_to_string(js::max(r, rendered_rows))
                ),
                Some(h) => {
                    let rh = js::max(1.0, (h - row_gap * (r - 1.0)) / r);
                    format!(
                        "grid-template-rows:repeat({},{}px);",
                        js::num_to_string(js::max(r, rendered_rows)),
                        css_number(rh)
                    )
                }
            },
        };
        let column_template = match explicit_width {
            None => format!("repeat({},minmax(0,1fr))", js::num_to_string(columns)),
            Some(w) => {
                let cw = js::max(1.0, (w - column_gap * (columns - 1.0)) / columns);
                format!(
                    "repeat({},{}px)",
                    js::num_to_string(columns),
                    css_number(cw)
                )
            }
        };
        let style = format!(
            "{}{}{}display:grid;grid-template-columns:{column_template};{row_template}align-items:{};justify-items:{};column-gap:{}px;row-gap:{}px;overflow:visible",
            frame_style(item, mode, None),
            box_style(item),
            padding_style(rec(item.get("padding"))),
            css_alignment(
                rstr(nn(item.get("alignItems"), item.get("align_items"))),
                "stretch"
            ),
            css_alignment(
                rstr(nn(item.get("justifyItems"), item.get("justify_items"))),
                "stretch"
            ),
            css_number(column_gap),
            css_number(row_gap)
        );
        format!("<div style=\"{style}\">{children}</div>")
    }

    fn render_group(&self, item: &Rec, mode: Mode) -> String {
        let children: Vec<&Rec> = arr(item.get("children"))
            .iter()
            .map(|c| rec(Some(c)))
            .collect();
        let content: String = children
            .iter()
            .map(|c| self.render_item(c, Mode::Absolute))
            .collect();
        format!(
            "<div style=\"{}{}overflow:visible\">{content}</div>",
            frame_style(item, mode, Some(children_bounds(&children))),
            box_style(item)
        )
    }

    fn render_chart(&self, item: &Rec, mode: Mode) -> String {
        let b = read_box(item, None);
        let width = js::max(1.0, b.width.unwrap_or(1.0));
        let height = js::max(1.0, b.height.unwrap_or(1.0));
        let (kind, data, config) = chart_config(item, height);
        let json = js::json(&config);
        self.charts.borrow_mut().push(ChartSpec {
            element_id: raw_str(item.get("id")).map(str::to_owned),
            kind,
            frame: (mode == Mode::Absolute).then_some([b.x, b.y, width, height]),
            size: [width, height],
            data,
            config,
        });
        format!(
            "<div style=\"{}{}overflow:hidden\"><canvas data-kinora-chart=\"true\" data-chart-config=\"{}\" width=\"{}\" height=\"{}\" style=\"display:block;width:100%;height:100%\"></canvas></div>",
            frame_style(item, mode, None),
            transform_style(item),
            escape_html(&json),
            css_number(js::round(width)),
            css_number(js::round(height))
        )
    }

    /// `htmlElementSize`.
    #[allow(clippy::cast_precision_loss)]
    pub fn html_element_size(&self, item: &Rec, fallback: Option<Size>) -> Size {
        let b = read_box(item, None);
        if let (Some(width), Some(height)) = (b.width, b.height) {
            return Size { width, height };
        }
        let ty = rstr(item.get("type"));
        if ty == Some("group") {
            let children: Vec<&Rec> = arr(item.get("children"))
                .iter()
                .map(|c| rec(Some(c)))
                .collect();
            return children_bounds(&children);
        }
        if ty == Some("container") {
            let padding = rec(item.get("padding"));
            let child = rec_nn(item.get("child"));
            let child_size = match child {
                Some(c) => Some(self.html_element_size(c, fallback)),
                None => fallback,
            };
            if let Some(cs) = child_size {
                let p = |k: &str| rnum(padding.get(k)).unwrap_or(0.0);
                return Size {
                    width: cs.width + p("left") + p("right"),
                    height: cs.height + p("top") + p("bottom"),
                };
            }
        }
        if ty == Some("text") {
            if let Some(f) = fallback {
                return f;
            }
            let font = raw_font(item);
            let text = display_text(&raw_text_content(item));
            let lines = split_lines(&text);
            let longest = lines.iter().map(|l| js::len16(l)).max().unwrap_or(0) as f64;
            let width = js::max(
                font.size,
                longest * font.size * if font.bold { 0.56 } else { 0.5 },
            );
            let avg = js::max(1.0, font.size * 0.5);
            let per_line = js::max(1.0, (width / avg).floor());
            let count: f64 = lines
                .iter()
                .map(|l| js::max(1.0, (js::len16(l) as f64 / per_line).ceil()))
                .sum();
            return Size {
                width,
                height: js::max(
                    font.size * font.line_height,
                    count * font.size * font.line_height,
                ),
            };
        }
        if matches!(ty, Some("flex" | "grid" | "list-view" | "grid-view")) {
            if let Some(f) = fallback {
                return f;
            }
            let children = read_layout_children(item);
            let records: Vec<&Rec> = children.iter().map(|c| rec(Some(c))).collect();
            return intrinsic_flow_size(item, &records, self);
        }
        fallback.unwrap_or(Size {
            width: b.width.unwrap_or(1.0),
            height: b.height.unwrap_or(1.0),
        })
    }

    fn render_text_run_html(&self, run: &HtmlRun, font: &Rec) -> String {
        let Some((latex_raw, display_mode)) = &run.latex else {
            return format!(
                "<span style=\"{}\">{}</span>",
                font_style(font, true, true),
                escape_html(&run.text)
            );
        };
        let latex = normalize_math_latex(Some(&Value::String(latex_raw.clone())));
        if latex.is_empty() {
            return String::new();
        }
        let display = if *display_mode {
            "block"
        } else {
            "inline-block"
        };
        let math = self
            .math
            .map(|m| m(&latex, *display_mode))
            .unwrap_or_default();
        format!(
            "<span class=\"kinora-math\" data-kinora-math=\"true\" data-screenshot=\"true\" data-screenshot-include-children=\"true\" aria-label=\"{}\" style=\"{}display:{display};vertical-align:middle;max-width:100%;line-height:normal;overflow:visible;\">{math}</span>",
            escape_html(&format!("Mathematical expression: {latex}")),
            font_style(font, false, true)
        )
    }

    fn cell_text(&self, cell_value: &Value, table_font: &Rec, header: bool) -> String {
        if matches!(cell_value, Value::String(_) | Value::Number(_)) {
            return escape_html(&rstr_value(Some(cell_value)));
        }
        let cell = rec(Some(cell_value));
        let fill = rec(nn(cell.get("color"), cell.get("fill")));
        let fill_color = rstr(fill.get("color")).map(normalize_css_color);
        let force_bold = header && !table_cell_has_explicit_bold(cell_value);
        let patch = |m: Rec| {
            if force_bold {
                with(&m, [("bold", Value::Bool(true))])
            } else {
                m
            }
        };
        let direct_runs: Vec<Value> = arr(cell.get("runs"))
            .iter()
            .map(|r| Value::Object(rec(Some(r)).clone()))
            .collect();
        let cell_font = rec(cell.get("font"));
        if !direct_runs.is_empty() {
            let text = if has_own(cell, "text") {
                cell.get("text").cloned()
            } else {
                Some(Value::String(joined_run_text(&direct_runs)))
            };
            let runs = normalize_runs_for_html(&direct_runs, text.as_ref(), cell.get("font"));
            return runs
                .iter()
                .map(|run| {
                    let f = patch(merge(
                        &merge(table_font, cell_font),
                        run.font.as_ref().unwrap_or(empty()),
                    ));
                    self.render_text_run_html(
                        run,
                        &readable_table_font(f, fill_color.as_deref(), header),
                    )
                })
                .collect();
        }
        let text = cell.get("text");
        if let Some(Value::String(t)) = text {
            let f = readable_table_font(
                patch(merge(table_font, cell_font)),
                fill_color.as_deref(),
                header,
            );
            return format!(
                "<span style=\"{}\">{}</span>",
                font_style(&f, true, true),
                escape_html(t)
            );
        }
        let text_record = rec(text);
        let text_runs = normalized_runs_for_html(text_record, text_record.get("font"));
        if !text_runs.is_empty() {
            let tf = rec(text_record.get("font"));
            return text_runs
                .iter()
                .map(|run| {
                    let f = patch(merge(
                        &merge(&merge(table_font, cell_font), tf),
                        run.font.as_ref().unwrap_or(empty()),
                    ));
                    self.render_text_run_html(
                        run,
                        &readable_table_font(f, fill_color.as_deref(), header),
                    )
                })
                .collect();
        }
        let f = readable_table_font(
            patch(merge(table_font, cell_font)),
            fill_color.as_deref(),
            header,
        );
        format!(
            "<span style=\"{}\">{}</span>",
            font_style(&f, true, true),
            escape_html(&rstr_value(text_record.get("text")))
        )
    }
}

/// A run as `normalizeRunsForHtml` returns it.
pub struct HtmlRun {
    pub text: String,
    /// `(latex, display_mode)` for LaTeX runs.
    pub latex: Option<(String, bool)>,
    pub font: Option<Rec>,
}

fn joined_run_text(runs: &[Value]) -> String {
    runs.iter()
        .map(|r| {
            let r = rec(Some(r));
            if rstr(r.get("type")) == Some("latex") {
                normalize_math_latex(r.get("latex"))
            } else {
                rstr_value(r.get("text"))
            }
        })
        .collect()
}

/// `normalizeRunsForHtml`.
fn normalize_runs_for_html(
    runs: &[Value],
    text: Option<&Value>,
    fallback_font: Option<&Value>,
) -> Vec<HtmlRun> {
    let mut element = Map::new();
    element.insert("type".into(), Value::String("text".into()));
    if let Some(f) = fallback_font {
        element.insert("font".into(), f.clone());
    }
    element.insert("text".into(), Value::String(rstr_value(text)));
    element.insert("runs".into(), Value::Array(runs.to_vec()));
    normalize_raw_text_markdown_runs(&element)
        .into_iter()
        .map(|run| match run {
            TextRun::Latex {
                latex,
                display_mode,
                font,
            } => HtmlRun {
                text: String::new(),
                latex: Some((latex, display_mode)),
                font,
            },
            TextRun::Text { text, font } => HtmlRun {
                text,
                latex: None,
                font,
            },
        })
        .collect()
}

/// `readRuns`.
fn read_runs(item: &Rec) -> Vec<Value> {
    let runs: Vec<Value> = arr(item.get("runs"))
        .iter()
        .map(|r| Value::Object(rec(Some(r)).clone()))
        .collect();
    if runs.is_empty() {
        let mut m = Map::new();
        m.insert("text".into(), Value::String(rstr_value(item.get("text"))));
        vec![Value::Object(m)]
    } else {
        runs
    }
}

/// `normalizedRunsForHtml`.
fn normalized_runs_for_html(item: &Rec, fallback_font: Option<&Value>) -> Vec<HtmlRun> {
    let runs = read_runs(item);
    let text = if has_own(item, "text") {
        item.get("text").cloned()
    } else {
        Some(Value::String(joined_run_text(&runs)))
    };
    normalize_runs_for_html(&runs, text.as_ref(), nn(item.get("font"), fallback_font))
}

/// `readListRuns`.
fn read_list_runs(value: &Value) -> Vec<Value> {
    if let Value::Array(a) = value {
        return a
            .iter()
            .map(|r| Value::Object(rec(Some(r)).clone()))
            .collect();
    }
    let record = rec(Some(value));
    let runs: Vec<Value> = arr(record.get("runs"))
        .iter()
        .map(|r| Value::Object(rec(Some(r)).clone()))
        .collect();
    if !runs.is_empty() {
        return runs;
    }
    if has_own(record, "text") {
        let mut m = Map::new();
        m.insert("text".into(), Value::String(rstr_value(record.get("text"))));
        if let Some(f) = record.get("font") {
            m.insert("font".into(), f.clone());
        }
        return vec![Value::Object(m)];
    }
    if matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
        let mut m = Map::new();
        m.insert("text".into(), Value::String(rstr_value(Some(value))));
        return vec![Value::Object(m)];
    }
    Vec::new()
}

/// `normalizedListRunsForHtml`.
fn normalized_list_runs_for_html(value: &Value, fallback_font: Option<&Value>) -> Vec<HtmlRun> {
    let runs = read_list_runs(value);
    let record = rec(Some(value));
    let text = if has_own(record, "text") {
        record.get("text").cloned()
    } else {
        Some(Value::String(joined_run_text(&runs)))
    };
    normalize_runs_for_html(&runs, text.as_ref(), nn(record.get("font"), fallback_font))
}

fn is_component(item: &Rec) -> bool {
    let ty = rstr(item.get("type"));
    matches!(item.get("elements"), Some(Value::Array(_)))
        && ty.is_none_or(|t| !ELEMENT_TYPES.contains(&t))
}

/// Elements that repeating an item may make in all, lists in lists included.
const MAX_REPEATED: usize = 500;

/// Columns and rows of a grid.
pub(super) const MAX_LINES: f64 = 200.0;

/// Cells of a table.
const MAX_CELLS: usize = 5_000;

/// The elements a value makes when its lists are repeated.
fn elements_made(v: &Value) -> usize {
    match v {
        Value::Array(a) => a.iter().map(elements_made).fold(0, usize::saturating_add),
        Value::Object(o) => {
            let inner = o.values().map(elements_made).fold(1, usize::saturating_add);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let count = if o.contains_key("item") { rnum(o.get("count")).unwrap_or(1.0).max(1.0) as usize } else { 1 };
            inner.saturating_mul(count)
        }
        _ => 0,
    }
}

fn read_layout_children(item: &Rec) -> Vec<Value> {
    let children = arr(item.get("children"));
    if !children.is_empty() {
        return children.to_vec();
    }
    let elements = arr(item.get("elements"));
    if !elements.is_empty() {
        return elements.to_vec();
    }
    let child = rec_nn(item.get("item"));
    let count = js::max(0.0, rnum(item.get("count")).unwrap_or(0.0).floor());
    match child {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some(c) if count > 0.0 => {
            let most = (MAX_REPEATED / c.values().map(elements_made).fold(1, usize::saturating_add)).max(1);
            vec![Value::Object(c.clone()); (count as usize).min(most)]
        }
        _ => Vec::new(),
    }
}

fn with_container_content_size(container: &Rec, child: &Rec) -> Rec {
    let size = rec(child.get("size"));
    if rnum(size.get("width")).is_some() {
        return child.clone();
    }
    let b = read_box(container, None);
    let Some(bw) = b.width else {
        return child.clone();
    };
    let padding = rec(container.get("padding"));
    let p = |k: &str| rnum(padding.get(k)).unwrap_or(0.0);
    let mut next = with(
        size,
        [("width", js::num(js::max(1.0, bw - p("left") - p("right"))))],
    );
    if rstr(child.get("type")) == Some("group")
        && rnum(size.get("height")).is_none()
        && let Some(bh) = b.height
    {
        next.insert(
            "height".into(),
            js::num(js::max(1.0, bh - p("top") - p("bottom"))),
        );
    }
    with(child, [("size", Value::Object(next))])
}

fn container_overflow_style(item: &Rec, child: Option<&Rec>) -> &'static str {
    match rstr(item.get("overflow")) {
        Some("hidden") => return "overflow:hidden",
        Some("visible") => return "overflow:visible",
        _ => {}
    }
    if rbool(item.get("clip")) {
        return "overflow:hidden";
    }
    let Some(child) = child.filter(|c| rstr(c.get("type")) == Some("image")) else {
        return "overflow:visible";
    };
    let has_clip = rstr(nn(child.get("clip_path"), child.get("clipPath"))).is_some();
    if rec_nn(child.get("position")).is_none() {
        return "overflow:visible";
    }
    if has_clip {
        return "overflow:hidden";
    }
    let cb = read_box(item, None);
    let ch = read_box(child, None);
    let (Some(cw), Some(chh)) = (cb.width, cb.height) else {
        return "overflow:visible";
    };
    let e = 0.01;
    let overflows = ch.x < -e
        || ch.y < -e
        || ch.width.is_some_and(|w| ch.x + w > cw + e)
        || ch.height.is_some_and(|h| ch.y + h > chh + e);
    if overflows {
        "overflow:hidden"
    } else {
        "overflow:visible"
    }
}

#[allow(clippy::too_many_arguments)]
fn flex_frame_style(
    item: &Rec,
    mode: Mode,
    children: &[&Rec],
    row: bool,
    wrap: bool,
    column_gap: f64,
    row_gap: f64,
) -> String {
    let b = read_box(item, None);
    let (ew, eh) = flex_expanded_size(item, b, children, row, wrap, column_gap, row_gap);
    let mut style = frame_style_from_box(b, mode);
    if let Some(w) = ew
        && b.width.is_none_or(|bw| w > bw)
    {
        let _ = write!(style, "width:{}px;", css_number(w));
    }
    if let Some(h) = eh
        && b.height.is_none_or(|bh| h > bh)
    {
        let _ = write!(style, "height:{}px;", css_number(h));
    }
    style
}

#[allow(clippy::cast_precision_loss)]
fn flex_expanded_size(
    item: &Rec,
    b: BoxF,
    children: &[&Rec],
    row: bool,
    wrap: bool,
    column_gap: f64,
    row_gap: f64,
) -> (Option<f64>, Option<f64>) {
    if children.is_empty() {
        return (None, None);
    }
    let padding = rec(item.get("padding"));
    let p = |k: &str| rnum(padding.get(k)).unwrap_or(0.0);
    let px = p("left") + p("right");
    let py = p("top") + p("bottom");
    let sizes: Vec<(f64, f64)> = children.iter().map(|c| flow_child_size(c)).collect();
    let n = sizes.len() as f64;
    if !wrap {
        if row {
            return (
                Some(
                    px + sizes.iter().fold(0.0, |s, z| s + z.0)
                        + column_gap * js::max(0.0, n - 1.0),
                ),
                None,
            );
        }
        return (
            None,
            Some(py + sizes.iter().fold(0.0, |s, z| s + z.1) + row_gap * js::max(0.0, n - 1.0)),
        );
    }
    let main_limit = if row {
        b.width.map(|w| js::max(1.0, w - px))
    } else {
        b.height.map(|h| js::max(1.0, h - py))
    };
    let Some(limit) = main_limit else {
        return (None, None);
    };
    let (main_gap, cross_gap) = if row {
        (column_gap, row_gap)
    } else {
        (row_gap, column_gap)
    };
    let mut lines: Vec<(f64, f64)> = Vec::new(); // (cross, main)
    for &(w, h) in &sizes {
        let (cm, cc) = if row { (w, h) } else { (h, w) };
        let need_new = match lines.last() {
            None => true,
            Some(&(_, main)) => main > 0.0 && main + main_gap + cm > limit,
        };
        if need_new {
            lines.push((0.0, 0.0));
        }
        let line = lines.last_mut().expect("line");
        line.1 += (if line.1 > 0.0 { main_gap } else { 0.0 }) + cm;
        line.0 = js::max(line.0, cc);
    }
    let required =
        lines.iter().fold(0.0, |s, l| s + l.0) + cross_gap * js::max(0.0, lines.len() as f64 - 1.0);
    if row {
        (None, Some(py + required))
    } else {
        (Some(px + required), None)
    }
}

fn flow_child_size(child: &Rec) -> (f64, f64) {
    let fallback = if matches!(child.get("children"), Some(Value::Array(_))) {
        let c: Vec<&Rec> = arr(child.get("children"))
            .iter()
            .map(|c| rec(Some(c)))
            .collect();
        Some(children_bounds(&c))
    } else {
        None
    };
    let b = read_box(child, fallback);
    (b.width.unwrap_or(1.0), b.height.unwrap_or(1.0))
}

// ---- shared style helpers ----

/// `frameStyle`.
#[must_use]
pub fn frame_style(item: &Rec, mode: Mode, fallback: Option<Size>) -> String {
    frame_style_from_box(read_box(item, fallback), mode)
}

/// `frameStyleFromBox`.
#[must_use]
pub fn frame_style_from_box(b: BoxF, mode: Mode) -> String {
    let mut s = format!(
        "box-sizing:border-box;min-height:0;min-width:0;position:{};",
        if mode == Mode::Absolute {
            "absolute"
        } else {
            "relative"
        }
    );
    if mode == Mode::Flow {
        s.push_str("flex-shrink:0;");
    } else {
        let _ = write!(s, "left:{}px;top:{}px;", css_number(b.x), css_number(b.y));
    }
    if let Some(w) = b.width {
        let _ = write!(s, "width:{}px;", css_number(w));
    }
    if let Some(h) = b.height {
        let _ = write!(s, "height:{}px;", css_number(h));
    }
    s
}

/// `readBox`.
#[must_use]
pub fn read_box(item: &Rec, fallback: Option<Size>) -> BoxF {
    if rstr(item.get("type")) == Some("vector") {
        let points = if vector_shape_ellipse(item) {
            polygon_source_points(item)
        } else {
            polygon_points(item)
        };
        return polygon_box(item, &points);
    }
    let position = rec(item.get("position"));
    let size = rec(item.get("size"));
    BoxF {
        x: rnum(position.get("x")).unwrap_or(0.0),
        y: rnum(position.get("y")).unwrap_or(0.0),
        width: rnum(size.get("width")).or(fallback.map(|f| f.width)),
        height: rnum(size.get("height")).or(fallback.map(|f| f.height)),
    }
}

fn children_bounds(children: &[&Rec]) -> Size {
    children.iter().fold(
        Size {
            width: 1.0,
            height: 1.0,
        },
        |acc, child| {
            let b = read_box(child, None);
            Size {
                width: js::max(acc.width, b.x + b.width.unwrap_or(1.0)),
                height: js::max(acc.height, b.y + b.height.unwrap_or(1.0)),
            }
        },
    )
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Point {
    x: f64,
    y: f64,
}

fn polygon_source_points(item: &Rec) -> Vec<Point> {
    arr(item.get("points"))
        .iter()
        .filter_map(|p| {
            let p = rec(Some(p));
            Some(Point {
                x: rnum(p.get("x"))?,
                y: rnum(p.get("y"))?,
            })
        })
        .collect()
}

fn vector_shape_ellipse(item: &Rec) -> bool {
    rstr(item.get("shape")) == Some("ellipse")
}

fn polygon_points(item: &Rec) -> Vec<Point> {
    let points = polygon_source_points(item);
    if rstr(item.get("type")) == Some("vector") && vector_shape_ellipse(item) {
        return points;
    }
    let closed = polygon_closed(item, &points);
    let rounded = if closed {
        rounded_polygon_points(&points, &corner_radii(item, points.len()))
    } else {
        points
    };
    match curve_settings(item) {
        Some((tension, segments)) => sample_smooth_curve(&rounded, closed, tension, segments),
        None => rounded,
    }
}

fn corner_radii(item: &Rec, count: usize) -> Vec<f64> {
    arr(nn(item.get("corner_radii"), item.get("cornerRadii")))
        .iter()
        .filter_map(|v| rnum(Some(v)))
        .take(count)
        .map(|v| js::max(0.0, v))
        .collect()
}

fn point_at(points: &[Point], index: isize) -> Point {
    #[allow(clippy::cast_possible_wrap)]
    let n = points.len() as isize;
    #[allow(clippy::cast_sign_loss)]
    points[(((index % n) + n) % n) as usize]
}

fn lerp(a: Point, b: Point, t: f64) -> Point {
    Point {
        x: a.x + (b.x - a.x) * t,
        y: a.y + (b.y - a.y) * t,
    }
}

/// V8's `Math.hypot` (max-scaled, Kahan-compensated).
fn hypot(a: f64, b: f64) -> f64 {
    let (a, b) = (a.abs(), b.abs());
    if a.is_infinite() || b.is_infinite() {
        return f64::INFINITY;
    }
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    let max = js::max(a, b);
    if max == 0.0 {
        return 0.0;
    }
    let mut sum = 0.0;
    let mut compensation = 0.0;
    for v in [a, b] {
        let n = v / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}

#[allow(clippy::cast_possible_wrap, clippy::cast_precision_loss)]
fn rounded_polygon_points(points: &[Point], radii: &[f64]) -> Vec<Point> {
    let segments = 8;
    if points.len() < 3 || radii.is_empty() {
        return points.to_vec();
    }
    let mut out = Vec::new();
    for (index, &point) in points.iter().enumerate() {
        let radius = radii.get(index).copied().unwrap_or(0.0);
        let prev = point_at(points, index as isize - 1);
        let next = point_at(points, index as isize + 1);
        let pd = hypot(point.x - prev.x, point.y - prev.y);
        let nd = hypot(point.x - next.x, point.y - next.y);
        let safe = js::min_of([radius, pd / 2.0, nd / 2.0]);
        if safe <= 0.0 || safe.is_nan() {
            if safe.is_nan() {
                // NaN fails `safeRadius <= 0` in JS: falls through to the rounding branch.
            } else {
                out.push(point);
                continue;
            }
        }
        let from = lerp(point, prev, safe / pd);
        let to = lerp(point, next, safe / nd);
        out.push(from);
        for step in 1..segments {
            let t = f64::from(step) / f64::from(segments);
            out.push(Point {
                x: (1.0 - t) * (1.0 - t) * from.x + 2.0 * (1.0 - t) * t * point.x + t * t * to.x,
                y: (1.0 - t) * (1.0 - t) * from.y + 2.0 * (1.0 - t) * t * point.y + t * t * to.y,
            });
        }
        out.push(to);
    }
    out
}

fn curve_settings(item: &Rec) -> Option<(f64, usize)> {
    let curve = rec_nn(item.get("curve"))?;
    let ty = rstr(curve.get("type")).map(|t| js::trim(t).to_lowercase());
    if ty.as_deref() != Some("smooth") {
        return None;
    }
    let tension = clamp(rnum(curve.get("tension")).unwrap_or(0.4), 0.0, 1.0);
    let segments = js::max(
        1.0,
        js::min(96.0, js::round(rnum(curve.get("segments")).unwrap_or(16.0))),
    );
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Some((tension, segments as usize))
}

fn hermite(s: Point, e: Point, st: Point, et: Point, t: f64) -> Point {
    let t2 = t * t;
    let t3 = t2 * t;
    let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
    let h10 = t3 - 2.0 * t2 + t;
    let h01 = -2.0 * t3 + 3.0 * t2;
    let h11 = t3 - t2;
    Point {
        x: h00 * s.x + h10 * st.x + h01 * e.x + h11 * et.x,
        y: h00 * s.y + h10 * st.y + h01 * e.y + h11 * et.y,
    }
}

#[allow(clippy::cast_possible_wrap, clippy::cast_precision_loss)]
fn sample_smooth_curve(
    points: &[Point],
    closed: bool,
    tension: f64,
    segments: usize,
) -> Vec<Point> {
    if points.len() < 3 || tension <= 0.0 {
        return points.to_vec();
    }
    let mut out = Vec::new();
    let count = if closed {
        points.len()
    } else {
        points.len() - 1
    };
    for index in 0..count {
        let i = index as isize;
        let p0 = if closed {
            point_at(points, i - 1)
        } else {
            points[index.saturating_sub(1)]
        };
        let p1 = point_at(points, i);
        let p2 = point_at(points, i + 1);
        let p3 = if closed {
            point_at(points, i + 2)
        } else {
            points[(points.len() - 1).min(index + 2)]
        };
        if index == 0 {
            out.push(p1);
        }
        let ts = tension * 0.5;
        let st = Point {
            x: (p2.x - p0.x) * ts,
            y: (p2.y - p0.y) * ts,
        };
        let et = Point {
            x: (p3.x - p1.x) * ts,
            y: (p3.y - p1.y) * ts,
        };
        for step in 1..=segments {
            out.push(hermite(p1, p2, st, et, step as f64 / segments as f64));
        }
    }
    out
}

fn polygon_closed(item: &Rec, points: &[Point]) -> bool {
    if rstr(item.get("type")) == Some("vector") && vector_shape_ellipse(item) {
        return true;
    }
    match item.get("closed") {
        Some(Value::Bool(false)) => false,
        Some(Value::String(s)) if s == "false" || s == "0" => false,
        Some(Value::Bool(true)) => true,
        Some(Value::String(s)) if s == "true" || s == "1" => true,
        _ => points.len() > 2,
    }
}

fn polygon_box(item: &Rec, points: &[Point]) -> BoxF {
    if points.is_empty() {
        return BoxF {
            x: 0.0,
            y: 0.0,
            width: Some(1.0),
            height: Some(1.0),
        };
    }
    let min_x = js::min_of(points.iter().map(|p| p.x));
    let min_y = js::min_of(points.iter().map(|p| p.y));
    let max_x = js::max_of(points.iter().map(|p| p.x));
    let max_y = js::max_of(points.iter().map(|p| p.y));
    let stroke = rec(item.get("stroke"));
    let sw = js::max(1.0, rnum(stroke.get("width")).unwrap_or(1.0));
    BoxF {
        x: min_x,
        y: min_y,
        width: Some(js::max_of([max_x - min_x, sw, 1.0])),
        height: Some(js::max_of([max_y - min_y, sw, 1.0])),
    }
}

/// `boxStyle`.
#[must_use]
pub fn box_style(item: &Rec) -> String {
    let fill = rec(item.get("fill"));
    let stroke = rec(item.get("stroke"));
    let shadow = rec(item.get("shadow"));
    let radius = rec(nn(item.get("borderRadius"), item.get("border_radius")));
    let mut s = transform_style(item);
    if let Some(fc) = rstr(fill.get("color")) {
        let _ = write!(
            s,
            "background-color:{};",
            escape_css_color(&color_with_opacity(fc, rnum(fill.get("opacity"))))
        );
    }
    let sc = rstr(stroke.get("color"));
    let sw = rnum(stroke.get("width"));
    if sc.is_some() || sw.is_some() {
        let _ = write!(
            s,
            "border:{}px solid {};",
            css_number(sw.unwrap_or(1.0)),
            escape_css_color(&color_with_opacity(
                sc.unwrap_or("transparent"),
                rnum(stroke.get("opacity"))
            ))
        );
    }
    let br = border_radius_style(radius);
    if !br.is_empty() {
        let _ = write!(s, "border-radius:{br};");
    }
    let sh = shadow_css_value(shadow);
    if !sh.is_empty() {
        let _ = write!(s, "box-shadow:{sh};");
    }
    if let Some(o) = rnum(item.get("opacity")) {
        let _ = write!(s, "opacity:{};", css_number(o));
    }
    s
}

fn text_shadow_style(item: &Rec) -> String {
    let v = shadow_css_value(rec(item.get("shadow")));
    if v.is_empty() {
        v
    } else {
        format!("text-shadow:{v};")
    }
}

fn shadow_css_value(shadow: &Rec) -> String {
    let opacity = if shadow.is_empty() {
        0.0
    } else {
        rnum(shadow.get("opacity")).unwrap_or(1.0)
    };
    if opacity <= 0.0 {
        return String::new();
    }
    format!(
        "{}px {}px {}px {}",
        css_number(rnum(nn(shadow.get("offsetX"), shadow.get("offset_x"))).unwrap_or(0.0)),
        css_number(rnum(nn(shadow.get("offsetY"), shadow.get("offset_y"))).unwrap_or(0.0)),
        css_number(rnum(shadow.get("blur")).unwrap_or(0.0)),
        escape_css_color(&color_with_opacity(
            rstr(shadow.get("color")).unwrap_or("#000000"),
            Some(opacity)
        ))
    )
}

/// `transformStyle`.
#[must_use]
pub fn transform_style(item: &Rec) -> String {
    let rotation = rnum(item.get("rotation")).filter(|r| *r != 0.0);
    let flip_h = rbool(nn(item.get("flip_h"), item.get("flipH")));
    let flip_v = rbool(nn(item.get("flip_v"), item.get("flipV")));
    if rotation.is_none() && !flip_h && !flip_v {
        return String::new();
    }
    let mut t = Vec::new();
    if let Some(r) = rotation {
        t.push(format!("rotate({}deg)", css_number(r)));
    }
    if flip_h {
        t.push("scaleX(-1)".to_owned());
    }
    if flip_v {
        t.push("scaleY(-1)".to_owned());
    }
    format!("transform:{};transform-origin:center;", t.join(" "))
}

/// `fontStyle(font, { includeLineHeight, includeTextDecoration })`.
#[must_use]
pub fn font_style(font: &Rec, include_line_height: bool, include_text_decoration: bool) -> String {
    let mut s = format!(
        "color:{};",
        escape_css_color(&color_with_opacity(
            rstr(font.get("color")).unwrap_or("#111827"),
            rnum(font.get("opacity"))
        ))
    );
    if let Some(f) = rstr(font.get("family")) {
        let _ = write!(s, "font-family:{};", escape_css_font(f));
    }
    if let Some(sz) = rnum(font.get("size")) {
        let _ = write!(s, "font-size:{}px;", css_number(sz));
    }
    if has_own(font, "italic") {
        s.push_str(if rbool(font.get("italic")) {
            "font-style:italic;"
        } else {
            "font-style:normal;"
        });
    }
    if has_own(font, "bold") {
        s.push_str(if rbool(font.get("bold")) {
            "font-weight:700;"
        } else {
            "font-weight:400;"
        });
    }
    if include_line_height {
        s.push_str(&line_height_style(font, None));
    }
    if let Some(ls) = rnum(nn(font.get("letterSpacing"), font.get("letter_spacing"))) {
        let _ = write!(s, "letter-spacing:{}px;", css_number(ls));
    }
    if include_text_decoration {
        s.push_str(text_decoration_style(font));
    }
    s
}

fn text_decoration_style(font: &Rec) -> &'static str {
    if has_own(font, "underline") {
        return if rbool(font.get("underline")) {
            "text-decoration:underline;"
        } else {
            "text-decoration:none;"
        };
    }
    let decorations: Vec<String> = [font.get("text_decoration"), font.get("textDecoration")]
        .into_iter()
        .filter_map(|v| rstr(v).map(str::to_lowercase))
        .collect();
    if decorations.iter().any(|d| d == "underline") {
        "text-decoration:underline;"
    } else if decorations.iter().any(|d| d == "none") {
        "text-decoration:none;"
    } else {
        ""
    }
}

fn line_height_style(font: &Rec, fallback: Option<f64>) -> String {
    match rnum(nn(font.get("lineHeight"), font.get("line_height"))).or(fallback) {
        Some(lh) => format!("line-height:{};", css_number(lh)),
        None => String::new(),
    }
}

fn table_rows(item: &Rec) -> Vec<Vec<Value>> {
    let columns = arr(item.get("columns"));
    let body: Vec<Vec<Value>> = arr(item.get("rows"))
        .iter()
        .map(|r| arr(Some(r)).to_vec())
        .collect();
    if columns.is_empty() {
        body
    } else {
        std::iter::once(columns.to_vec()).chain(body).collect()
    }
}

fn table_base_font(item: &Rec) -> Rec {
    let mut base = Map::new();
    base.insert("family".into(), Value::String("Arial".into()));
    base.insert("size".into(), js::num(18.0));
    base.insert("color".into(), Value::String("#111827".into()));
    base.insert("line_height".into(), js::num(1.15));
    base.insert("wrap".into(), Value::String("word".into()));
    merge(&base, rec(item.get("font")))
}

fn table_cell_font(cell_value: &Value, table_font: &Rec) -> Rec {
    if matches!(cell_value, Value::String(_) | Value::Number(_)) {
        return table_font.clone();
    }
    let cell = rec(Some(cell_value));
    let first_run = rec(arr(cell.get("runs")).first());
    let text = rec(cell.get("text"));
    let mut f = merge(table_font, rec(cell.get("font")));
    if !first_run.is_empty() {
        f = merge(&f, rec(first_run.get("font")));
    }
    if !text.is_empty() {
        f = merge(&f, rec(text.get("font")));
    }
    f
}

fn table_cell_has_explicit_bold(cell_value: &Value) -> bool {
    if matches!(cell_value, Value::String(_) | Value::Number(_)) {
        return false;
    }
    let cell = rec(Some(cell_value));
    let first_run = rec(arr(cell.get("runs")).first());
    let text = rec(cell.get("text"));
    has_own(rec(cell.get("font")), "bold")
        || has_own(rec(first_run.get("font")), "bold")
        || has_own(rec(text.get("font")), "bold")
}

fn table_cell_style(cell_value: &Value, header: bool, table_font: &Rec) -> String {
    let cell = rec(Some(cell_value));
    let cell_font = table_cell_font(cell_value, table_font);
    let alignment = rstr(cell.get("alignment"))
        .or_else(|| rstr(rec(cell.get("alignment")).get("horizontal")))
        .or_else(|| rstr(rec(rec(cell.get("text")).get("alignment")).get("horizontal")));
    let fill = rec(nn(cell.get("color"), cell.get("fill")));
    let stroke = rec(cell.get("stroke"));
    let borders = rec_nn(cell.get("borders"));
    let background =
        rstr(fill.get("color")).map_or_else(|| "transparent".to_owned(), normalize_css_color);
    let force_bold = header && !table_cell_has_explicit_bold(cell_value);
    let border_style = match borders {
        Some(b) => table_cell_borders_style(b),
        None => format!(
            "border:{}px solid {};",
            css_number(rnum(stroke.get("width")).unwrap_or(1.0)),
            escape_css_color(&color_with_opacity(
                rstr(stroke.get("color")).unwrap_or("#D1D5DB"),
                rnum(stroke.get("opacity"))
            ))
        ),
    };
    let mut s = format!(
        "{}display:flex;align-items:center;justify-content:{};{border_style}min-height:0;min-width:0;overflow:hidden;padding:4px 6px;text-align:{};vertical-align:middle;white-space:pre-wrap;word-break:break-word;",
        font_style(&cell_font, true, false),
        horizontal_align(alignment),
        text_align(alignment)
    );
    if force_bold && !rbool(cell_font.get("bold")) {
        s.push_str("font-weight:700;");
    }
    let _ = write!(s, "background:{};", escape_css_color(&background));
    s
}

fn table_cell_borders_style(borders: &Rec) -> String {
    ["top", "right", "bottom", "left"]
        .iter()
        .map(|side| {
            let stroke = rec(borders.get(*side));
            let width = js::max(0.0, rnum(stroke.get("width")).unwrap_or(0.0));
            let color = color_with_opacity(
                rstr(stroke.get("color")).unwrap_or("transparent"),
                rnum(stroke.get("opacity")),
            );
            let style = if arr(stroke.get("dash")).is_empty() {
                "solid"
            } else {
                "dashed"
            };
            format!(
                "border-{side}:{}px {style} {};",
                css_number(width),
                escape_css_color(&color)
            )
        })
        .collect()
}

fn text_overflow_style() -> &'static str {
    "overflow:visible;white-space:pre-wrap;overflow-wrap:anywhere;word-break:break-word;"
}

fn readable_table_font(font: Rec, fill: Option<&str>, header: bool) -> Rec {
    if header {
        return font;
    }
    let color = readable_table_text_color(rstr(font.get("color")), fill);
    with(&font, [("color", Value::String(color))])
}

fn readable_table_text_color(color: Option<&str>, fill: Option<&str>) -> String {
    let text = normalize_readable_color(color).unwrap_or_else(|| "#111827".to_owned());
    let (Some(tl), Some(fl)) = (color_luminance(Some(&text)), color_luminance(fill)) else {
        return text;
    };
    let lighter = js::max(tl, fl);
    let darker = js::min(tl, fl);
    if (lighter + 0.05) / (darker + 0.05) >= 3.0 {
        return text;
    }
    if fl > 0.5 {
        "#111827".to_owned()
    } else {
        "#FFFFFF".to_owned()
    }
}

/// `blackOrWhiteTextColor`.
#[must_use]
pub fn black_or_white_text_color(fill: &str) -> &'static str {
    let Some(l) = color_luminance(Some(fill)) else {
        return "#000000";
    };
    let black = (l + 0.05) / 0.05;
    let white = 1.05 / (l + 0.05);
    if white >= black { "#FFFFFF" } else { "#000000" }
}

fn color_luminance(color: Option<&str>) -> Option<f64> {
    let rgb = parse_rgb_color(color)?;
    let m = rgb.map(|c| {
        let n = c / 255.0;
        if n <= 0.03928 {
            n / 12.92
        } else {
            libm::pow((n + 0.055) / 1.055, 2.4)
        }
    });
    Some(0.2126 * m[0] + 0.7152 * m[1] + 0.0722 * m[2])
}

fn parse_rgb_color(color: Option<&str>) -> Option<[f64; 3]> {
    let value = normalize_readable_color(color)?;
    let hex = value.strip_prefix('#').unwrap_or(&value);
    let ok = |n: usize| hex.len() == n && hex.bytes().all(|b| b.is_ascii_hexdigit());
    let h = |s: &str| f64::from(u8::from_str_radix(s, 16).unwrap_or(0));
    if ok(3) {
        let c: Vec<String> = hex.chars().map(|c| format!("{c}{c}")).collect();
        return Some([h(&c[0]), h(&c[1]), h(&c[2])]);
    }
    if ok(6) {
        return Some([h(&hex[0..2]), h(&hex[2..4]), h(&hex[4..6])]);
    }
    // /^rgba?\(\s*([\d.]+)\s*,\s*([\d.]+)\s*,\s*([\d.]+)/i
    let lower = value.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))?;
    let rest_orig = &value[value.len() - rest.len()..];
    let mut chars = rest_orig;
    let mut out = [0.0; 3];
    for (i, slot) in out.iter_mut().enumerate() {
        chars = js::trim_start(chars);
        let end = chars
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(chars.len());
        if end == 0 {
            return None;
        }
        *slot = clamp(js::str_to_number(&chars[..end]), 0.0, 255.0);
        chars = &chars[end..];
        if i < 2 {
            chars = js::trim_start(chars);
            chars = chars.strip_prefix(',')?;
        }
    }
    Some(out)
}

fn normalize_readable_color(color: Option<&str>) -> Option<String> {
    let c = color.filter(|c| !c.is_empty())?;
    let v = js::trim(c);
    if v.is_empty() {
        return None;
    }
    Some(if v.starts_with('#') || v.starts_with("rgb") {
        v.to_owned()
    } else {
        format!("#{v}")
    })
}

fn padding_style(p: &Rec) -> String {
    let g = |k: &str| css_number(rnum(p.get(k)).unwrap_or(0.0));
    format!(
        "padding:{}px {}px {}px {}px;",
        g("top"),
        g("right"),
        g("bottom"),
        g("left")
    )
}

fn border_radius_style(r: &Rec) -> String {
    let tl = rnum(r.get("tl")).unwrap_or(0.0);
    let tr = rnum(r.get("tr")).unwrap_or(tl);
    let br = rnum(r.get("br")).unwrap_or(tl);
    let bl = rnum(r.get("bl")).unwrap_or(tl);
    if tl != 0.0 || tr != 0.0 || br != 0.0 || bl != 0.0 {
        format!(
            "{}px {}px {}px {}px",
            css_number(tl),
            css_number(tr),
            css_number(br),
            css_number(bl)
        )
    } else {
        String::new()
    }
}

fn image_fit(v: Option<&Value>) -> &'static str {
    match v {
        Some(Value::String(s)) if s == "cover" => "cover",
        Some(Value::String(s)) if s == "fill" => "fill",
        _ => "contain",
    }
}

fn image_focus_value(item: &Rec) -> Option<String> {
    let focus = arr(item.get("focus"));
    let raw_x = nn(nn(item.get("focus_x"), item.get("focusX")), focus.first());
    let raw_y = nn(nn(item.get("focus_y"), item.get("focusY")), focus.get(1));
    if matches!(raw_x, None | Some(Value::Null)) && matches!(raw_y, None | Some(Value::Null)) {
        return None;
    }
    let fx = clamp(rnum(raw_x).unwrap_or(50.0), 0.0, 100.0);
    let fy = clamp(rnum(raw_y).unwrap_or(50.0), 0.0, 100.0);
    Some(format!("{}% {}%", css_number(fx), css_number(fy)))
}

fn clip_path_style(item: &Rec) -> String {
    match normalize_css_clip_path(rstr(nn(
        nn(item.get("clippath"), item.get("clipPath")),
        item.get("clip_path"),
    ))) {
        Some(v) => format!("clip-path:{v};-webkit-clip-path:{v};"),
        None => String::new(),
    }
}

fn normalize_css_clip_path(value: Option<&str>) -> Option<String> {
    let value = value?;
    // value.replace(/\s+/g, " ").trim()
    let mut n = String::new();
    let mut in_space = false;
    for c in value.chars() {
        if js::is_js_space(c) {
            if !in_space {
                n.push(' ');
            }
            in_space = true;
        } else {
            n.push(c);
            in_space = false;
        }
    }
    let mut n = js::trim(&n).to_owned();
    if n.is_empty() || n.to_lowercase() == "none" {
        return None;
    }
    let lower = n.to_ascii_lowercase();
    if lower.starts_with("path(\"") && n.ends_with("\")") && n.len() >= 8 {
        let inner = &n[6..n.len() - 2];
        if !inner.contains('"') {
            n = format!("path('{inner}')");
        }
    }
    if n.chars()
        .any(|c| matches!(c, '"' | ';' | '{' | '}' | '<' | '>' | '\\'))
    {
        return None;
    }
    if !n.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || js::is_js_space(c)
            || matches!(
                c,
                '.' | ',' | '%' | '(' | ')' | '+' | '-' | '_' | '\'' | ' '
            )
    }) {
        return None;
    }
    let lower = n.to_ascii_lowercase();
    let fname_end = lower.find('(')?;
    let fname = &lower[..fname_end];
    if fname.is_empty() || !fname.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
        return None;
    }
    if !["path", "polygon", "circle", "ellipse", "inset"].contains(&fname) || !n.ends_with(')') {
        return None;
    }
    if fname == "path" {
        let ok = lower.starts_with("path('")
            && n.ends_with("')")
            && n.len() >= 8
            && !n[6..n.len() - 2].contains('\'');
        if !ok {
            return None;
        }
    }
    Some(n)
}

fn render_image(item: &Rec, mode: Mode) -> String {
    let Some(source) = rstr(item.get("data")) else {
        return String::new();
    };
    let color = normalize_chart_color(rstr(item.get("color")));
    let clip = clip_path_style(item);
    if let Some(color) = color.filter(|_| rbool(nn(item.get("isIcon"), item.get("is_icon")))) {
        let mask_url = css_url(source);
        let fit = image_fit(item.get("fit"));
        let mask_size = if fit == "fill" { "100% 100%" } else { fit };
        return format!(
            "<div style=\"{}{}color:{};background:currentColor;-webkit-mask:{mask_url} center/{mask_size} no-repeat;mask:{mask_url} center/{mask_size} no-repeat;{clip}\"></div>",
            frame_style(item, mode, None),
            box_style(item),
            escape_css_color(&color)
        );
    }
    let fit = image_fit(item.get("fit"));
    let focus = image_focus_value(item);
    let focus_style = focus
        .as_ref()
        .map(|f| format!("object-position:{f};"))
        .unwrap_or_default();
    let crop_scale =
        rnum(nn(item.get("crop_scale"), item.get("cropScale"))).map_or(1.0, |v| clamp(v, 1.0, 6.0));
    let crop = if crop_scale <= 1.0 {
        String::new()
    } else {
        format!(
            "transform:scale({});transform-origin:{};",
            css_number(crop_scale),
            focus.as_deref().unwrap_or("center")
        )
    };
    if !crop.is_empty() || !clip.is_empty() {
        let extra = if crop.is_empty() { String::new() } else { crop };
        return format!(
            "<div style=\"{}{}{clip}overflow:hidden;\"><img alt=\"\" src=\"{}\" style=\"display:block;max-width:none;max-height:none;height:100%;width:100%;object-fit:{fit};{focus_style}{extra}\"></div>",
            frame_style(item, mode, None),
            box_style(item),
            escape_html(source)
        );
    }
    format!(
        "<img alt=\"\" src=\"{}\" style=\"{}{}display:block;max-width:none;max-height:none;object-fit:{fit};{focus_style}{clip}\">",
        escape_html(source),
        frame_style(item, mode, None),
        box_style(item)
    )
}

fn render_svg(item: &Rec, mode: Mode) -> String {
    let svg = rstr_value(item.get("svg"));
    if svg.is_empty() {
        return String::new();
    }
    format!(
        "<div style=\"{}{}overflow:hidden\">{svg}</div>",
        frame_style(item, mode, None),
        transform_style(item)
    )
}

fn vector_marker(value: Option<&Value>) -> Option<&'static str> {
    let record = rec(value);
    let marker = rstr(record.get("type")).or_else(|| rstr(value));
    match marker {
        Some("oval" | "circle") => Some("circle"),
        Some("open" | "arrow") => Some("arrow"),
        Some("stealth") => Some("stealth"),
        Some("triangle") => Some("triangle"),
        Some("square") => Some("square"),
        Some("diamond") => Some("diamond"),
        _ => None,
    }
}

fn vector_marker_hash(value: &str) -> String {
    let mut hash: u32 = 2_166_136_261;
    for unit in value.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(16_777_619);
    }
    radix36(hash)
}

fn radix36(mut v: u32) -> String {
    if v == 0 {
        return "0".to_owned();
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while v > 0 {
        out.push(digits[(v % 36) as usize]);
        v /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn vector_marker_dimension(value: Option<&Value>, stroke_width: f64, fallback: f64) -> f64 {
    let scale = match rstr(value) {
        Some("lg") => 5.0,
        Some("med") => 3.0,
        Some("sm") => 2.0,
        _ => return fallback,
    };
    js::max(stroke_width, stroke_width * scale)
}

fn vector_marker_definition(
    id: &str,
    marker: &str,
    color: &str,
    stroke_width: f64,
    settings: Option<&Value>,
) -> String {
    let r = rec(settings);
    let default_size = js::max(11.0, js::min(28.0, 8.0 + stroke_width * 2.5));
    let length = vector_marker_dimension(r.get("length"), stroke_width, default_size);
    let width = vector_marker_dimension(r.get("width"), stroke_width, default_size);
    let c = escape_html(color);
    let content = match marker {
        "arrow" => format!(
            "<path d=\"M1 -5 L11 0 L1 5\" fill=\"none\" stroke=\"{c}\" stroke-width=\"1.5\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>"
        ),
        "stealth" => format!(
            "<path d=\"M11 0 L1 -5 L4.5 0 L1 5 Z\" fill=\"{c}\" stroke=\"{c}\" stroke-width=\"1\"/>"
        ),
        "triangle" => format!(
            "<path d=\"M11 0 L1 -5 L1 5 Z\" fill=\"{c}\" stroke=\"{c}\" stroke-width=\"1\"/>"
        ),
        "circle" => format!(
            "<circle cx=\"6\" cy=\"0\" r=\"4\" fill=\"{c}\" stroke=\"{c}\" stroke-width=\"1\"/>"
        ),
        "square" => format!(
            "<rect x=\"2\" y=\"-4\" width=\"8\" height=\"8\" fill=\"{c}\" stroke=\"{c}\" stroke-width=\"1\"/>"
        ),
        _ => format!(
            "<path d=\"M11 0 L6 -5 L1 0 L6 5 Z\" fill=\"{c}\" stroke=\"{c}\" stroke-width=\"1\"/>"
        ),
    };
    let ref_x = if matches!(marker, "circle" | "square" | "diamond") {
        6
    } else {
        11
    };
    format!(
        "<marker id=\"{id}\" viewBox=\"0 -6 12 12\" refX=\"{ref_x}\" refY=\"0\" markerWidth=\"{}\" markerHeight=\"{}\" markerUnits=\"userSpaceOnUse\" orient=\"auto-start-reverse\" overflow=\"visible\">{content}</marker>",
        css_number(length),
        css_number(width)
    )
}

fn stroke_attributes(stroke: &Rec) -> String {
    let dash = arr(stroke.get("dash"))
        .iter()
        .filter_map(|v| rnum(Some(v)))
        .map(js::num_to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let cap = rstr(nn(stroke.get("line_cap"), stroke.get("lineCap")));
    let join = rstr(nn(stroke.get("line_join"), stroke.get("lineJoin")));
    let mut s = String::new();
    if !dash.is_empty() {
        let _ = write!(s, " stroke-dasharray=\"{dash}\"");
    }
    if let Some(c) = cap {
        let _ = write!(s, " stroke-linecap=\"{}\"", escape_html(c));
    }
    if let Some(j) = join {
        let _ = write!(s, " stroke-linejoin=\"{}\"", escape_html(j));
    }
    s
}

#[allow(clippy::too_many_lines)]
fn render_polygon(item: &Rec, mode: Mode) -> String {
    if rstr(item.get("type")) == Some("vector") && vector_shape_ellipse(item) {
        return render_ellipse_vector(item, mode);
    }
    let points = polygon_points(item);
    if points.len() < 2 {
        return String::new();
    }
    let b = polygon_box(item, &points);
    let closed = polygon_closed(item, &points);
    let stroke = rec(item.get("stroke"));
    let fill = rec(item.get("fill"));
    let fill_color = if closed {
        color_with_opacity(
            rstr(fill.get("color")).unwrap_or(""),
            rnum(fill.get("opacity")),
        )
    } else {
        String::new()
    };
    let stroke_width = js::max(0.0, rnum(stroke.get("width")).unwrap_or(1.0));
    let stroke_color = color_with_opacity(
        rstr(stroke.get("color")).unwrap_or(if closed { "" } else { "#000000" }),
        rnum(stroke.get("opacity")),
    );
    let has_stroke = !stroke_color.is_empty() && stroke_width > 0.0;
    if fill_color.is_empty() && !has_stroke {
        return String::new();
    }
    let point_string = points
        .iter()
        .map(|p| format!("{},{}", css_number(p.x - b.x), css_number(p.y - b.y)))
        .collect::<Vec<_>>()
        .join(" ");
    let attrs = stroke_attributes(stroke);
    let start_value = nn(item.get("start_marker"), stroke.get("start_marker"));
    let end_value = nn(item.get("end_marker"), stroke.get("end_marker"));
    let start_marker = if closed {
        None
    } else {
        vector_marker(start_value)
    };
    let end_marker = if closed {
        None
    } else {
        vector_marker(end_value)
    };
    let marker_str = |m: Option<&str>| m.unwrap_or("null").to_owned();
    let prefix = format!(
        "vector-marker-{}",
        vector_marker_hash(&format!(
            "{point_string}|{stroke_color}|{}|{}|{}|{}|{}",
            js::num_to_string(stroke_width),
            marker_str(start_marker),
            marker_str(end_marker),
            js::stringify(start_value),
            js::stringify(end_value)
        ))
    );
    let start_id = format!("{prefix}-start");
    let end_id = format!("{prefix}-end");
    let defs = if has_stroke {
        format!(
            "{}{}",
            start_marker
                .map(|m| vector_marker_definition(
                    &start_id,
                    m,
                    &stroke_color,
                    stroke_width,
                    start_value
                ))
                .unwrap_or_default(),
            end_marker
                .map(|m| vector_marker_definition(
                    &end_id,
                    m,
                    &stroke_color,
                    stroke_width,
                    end_value
                ))
                .unwrap_or_default()
        )
    } else {
        String::new()
    };
    let marker_attrs = if has_stroke {
        format!(
            "{}{}",
            if start_marker.is_some() {
                format!(" marker-start=\"url(#{start_id})\"")
            } else {
                String::new()
            },
            if end_marker.is_some() {
                format!(" marker-end=\"url(#{end_id})\"")
            } else {
                String::new()
            }
        )
    } else {
        String::new()
    };
    let stroke_part = if has_stroke {
        format!(
            " stroke=\"{}\" stroke-width=\"{}\"",
            escape_html(&stroke_color),
            css_number(stroke_width)
        )
    } else {
        String::new()
    };
    let shape = if closed {
        format!(
            "<polygon points=\"{}\"{}{stroke_part}{attrs}/>",
            escape_html(&point_string),
            if fill_color.is_empty() {
                " fill=\"none\"".to_owned()
            } else {
                format!(" fill=\"{}\"", escape_html(&fill_color))
            }
        )
    } else {
        format!(
            "<polyline points=\"{}\" fill=\"none\"{stroke_part}{attrs}{marker_attrs}/>",
            escape_html(&point_string)
        )
    };
    format!(
        "<div style=\"{}{}overflow:visible\"><svg width=\"100%\" height=\"100%\" viewBox=\"0 0 {} {}\" preserveAspectRatio=\"none\" style=\"display:block;overflow:visible\">{}{shape}</svg></div>",
        frame_style_from_box(b, mode),
        transform_style(item),
        css_number(b.width.unwrap_or(1.0)),
        css_number(b.height.unwrap_or(1.0)),
        if defs.is_empty() {
            String::new()
        } else {
            format!("<defs>{defs}</defs>")
        }
    )
}

fn render_ellipse_vector(item: &Rec, mode: Mode) -> String {
    let points = polygon_source_points(item);
    if points.len() < 2 {
        return String::new();
    }
    let b = polygon_box(item, &points);
    let stroke = rec(item.get("stroke"));
    let fill = rec(item.get("fill"));
    let fill_color = color_with_opacity(
        rstr(fill.get("color")).unwrap_or(""),
        rnum(fill.get("opacity")),
    );
    let stroke_width = js::max(0.0, rnum(stroke.get("width")).unwrap_or(1.0));
    let stroke_color = color_with_opacity(
        rstr(stroke.get("color")).unwrap_or(""),
        rnum(stroke.get("opacity")),
    );
    let has_stroke = !stroke_color.is_empty() && stroke_width > 0.0;
    if fill_color.is_empty() && !has_stroke {
        return String::new();
    }
    let attrs = stroke_attributes(stroke);
    let w = b.width.unwrap_or(1.0);
    let h = b.height.unwrap_or(1.0);
    let shape = format!(
        "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\"{}{}{attrs}/>",
        css_number(w / 2.0),
        css_number(h / 2.0),
        css_number(w / 2.0),
        css_number(h / 2.0),
        if fill_color.is_empty() {
            " fill=\"none\"".to_owned()
        } else {
            format!(" fill=\"{}\"", escape_html(&fill_color))
        },
        if has_stroke {
            format!(
                " stroke=\"{}\" stroke-width=\"{}\"",
                escape_html(&stroke_color),
                css_number(stroke_width)
            )
        } else {
            String::new()
        }
    );
    format!(
        "<div style=\"{}{}overflow:visible\"><svg width=\"100%\" height=\"100%\" viewBox=\"0 0 {} {}\" preserveAspectRatio=\"none\" style=\"display:block;overflow:visible\">{shape}</svg></div>",
        frame_style_from_box(b, mode),
        transform_style(item),
        css_number(w),
        css_number(h)
    )
}
