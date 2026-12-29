//! The JSON presentation model accepted by `pptx-from-json` (`PptxPresentationModel`
//! in export-core's public `index.d.ts`). Every field is optional on the wire:
//! missing or `null` values take the defaults documented in
//! `docs/pptx-field-map.md`, and unknown fields are ignored.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// A whole deck.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Presentation {
    pub name: Option<String>,
    /// Shapes drawn on every slide, underneath the slide's own shapes.
    #[serde(deserialize_with = "shapes")]
    pub shapes: Vec<Shape>,
    #[serde(deserialize_with = "nullable")]
    pub slides: Vec<Slide>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Slide {
    pub background: Option<Fill>,
    #[serde(deserialize_with = "shapes")]
    pub shapes: Vec<Shape>,
    pub note: Option<String>,
}

/// One shape, dispatched on `shape_type`. Unknown shape types are dropped.
#[derive(Debug, Clone)]
pub enum Shape {
    TextBox(TextBox),
    AutoShape(AutoShape),
    Picture(PictureBox),
    Connector(Connector),
    Table(Table),
    Chart(Box<Chart>),
}

/// `null` reads as the type's default (export-core accepts nulls for most fields).
fn nullable<'de, D: Deserializer<'de>, T: Deserialize<'de> + Default>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

fn shapes<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Shape>, D::Error> {
    let raw: Option<Vec<Value>> = Option::deserialize(d)?;
    Ok(raw
        .unwrap_or_default()
        .into_iter()
        .filter_map(Shape::from_value)
        .collect())
}

impl Shape {
    /// Interpret one JSON shape; `None` for unknown or malformed shapes.
    #[must_use]
    pub fn from_value(v: Value) -> Option<Self> {
        let kind = v.get("shape_type")?.as_str()?.to_owned();
        let parsed = match kind.as_str() {
            "textbox" => serde_json::from_value(v).map(Shape::TextBox),
            "autoshape" => serde_json::from_value(v).map(Shape::AutoShape),
            "picture" => serde_json::from_value(v).map(Shape::Picture),
            "connector" => serde_json::from_value(v).map(Shape::Connector),
            "table" => serde_json::from_value(v).map(Shape::Table),
            "chart" => serde_json::from_value(v).map(|c| Shape::Chart(Box::new(c))),
            _ => return None,
        };
        parsed.ok()
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub struct Position {
    #[serde(deserialize_with = "nullable")]
    pub left: f64,
    #[serde(deserialize_with = "nullable")]
    pub top: f64,
    #[serde(deserialize_with = "nullable")]
    pub width: f64,
    #[serde(deserialize_with = "nullable")]
    pub height: f64,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(default)]
pub struct Spacing {
    #[serde(deserialize_with = "nullable")]
    pub top: f64,
    #[serde(deserialize_with = "nullable")]
    pub bottom: f64,
    #[serde(deserialize_with = "nullable")]
    pub left: f64,
    #[serde(deserialize_with = "nullable")]
    pub right: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GradientStop {
    #[serde(deserialize_with = "nullable")]
    pub position: f64,
    #[serde(deserialize_with = "nullable")]
    pub color: String,
    pub opacity: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Gradient {
    /// `"linear"` (default) or `"radial"`.
    pub kind: Option<String>,
    /// Radial centre in percent of the box.
    pub center: Option<[f64; 2]>,
    #[serde(deserialize_with = "nullable")]
    pub angle: f64,
    #[serde(deserialize_with = "nullable")]
    pub stops: Vec<GradientStop>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Fill {
    #[serde(deserialize_with = "nullable")]
    pub color: String,
    pub opacity: Option<f64>,
    pub gradient: Option<Gradient>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Stroke {
    #[serde(deserialize_with = "nullable")]
    pub color: String,
    #[serde(deserialize_with = "nullable")]
    pub thickness: f64,
    pub opacity: Option<f64>,
    pub dash: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Shadow {
    #[serde(deserialize_with = "nullable")]
    pub radius: f64,
    #[serde(deserialize_with = "nullable")]
    pub offset: f64,
    #[serde(deserialize_with = "nullable")]
    pub color: String,
    pub opacity: Option<f64>,
    #[serde(deserialize_with = "nullable")]
    pub angle: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Font {
    #[serde(deserialize_with = "nullable")]
    pub name: String,
    #[serde(deserialize_with = "nullable")]
    pub size: f64,
    pub font_weight: Option<f64>,
    pub italic: Option<bool>,
    #[serde(deserialize_with = "nullable")]
    pub color: String,
    pub opacity: Option<f64>,
    pub underline: Option<bool>,
    pub gradient: Option<Gradient>,
    pub underline_color: Option<String>,
    pub strike: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TextRun {
    #[serde(deserialize_with = "nullable")]
    pub text: String,
    pub font: Option<Font>,
    pub letter_spacing: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Bullet {
    /// `"default"` (a character bullet) or `"number"`.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub color: Option<String>,
    /// `a:buAutoNum` scheme, e.g. `alphaLcParenR`.
    pub format: Option<String>,
    pub char: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Paragraph {
    pub spacing: Option<Spacing>,
    /// Numeric enum: 1 left, 2 center, 3 right, 4 justify; anything else is left.
    pub alignment: Option<Value>,
    pub font: Option<Font>,
    /// Absolute line height in px.
    pub line_height: Option<f64>,
    pub letter_spacing: Option<f64>,
    pub level: Option<f64>,
    pub bullet: Option<Bullet>,
    pub text: Option<String>,
    pub text_runs: Option<Vec<TextRun>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TextBox {
    pub margin: Option<Spacing>,
    pub fill: Option<Fill>,
    pub stroke: Option<Stroke>,
    pub shadow: Option<Shadow>,
    #[serde(deserialize_with = "nullable")]
    pub position: Position,
    pub rotation: Option<f64>,
    pub text_wrap: Option<bool>,
    /// Numeric enum: 2 top, 3 middle, 4 bottom; anything else is top.
    pub vertical_alignment: Option<Value>,
    #[serde(deserialize_with = "nullable")]
    pub paragraphs: Vec<Paragraph>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AutoShape {
    /// Shape kind: `5` → `roundRect` (adj from `border_radius`), `9` → `ellipse`, anything else → `rect`.
    #[serde(rename = "type")]
    pub kind: Option<Value>,
    pub margin: Option<Spacing>,
    pub fill: Option<Fill>,
    pub stroke: Option<Stroke>,
    pub shadow: Option<Shadow>,
    #[serde(deserialize_with = "nullable")]
    pub position: Position,
    pub rotation: Option<f64>,
    pub text_wrap: Option<bool>,
    pub vertical_alignment: Option<Value>,
    pub border_radius: Option<f64>,
    /// Per-corner radii in px: top-left, top-right, bottom-right, bottom-left.
    pub corner_radii: Option<[f64; 4]>,
    pub paragraphs: Option<Vec<Paragraph>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ObjectFit {
    /// `cover` (default), `contain` or `fill`.
    pub fit: Option<String>,
    pub focus: Option<[Option<f64>; 2]>,
    pub position: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PictureSource {
    #[serde(deserialize_with = "nullable")]
    pub is_network: bool,
    #[serde(deserialize_with = "nullable")]
    pub path: String,
    pub svg_fallback_path: Option<String>,
    /// Replaces `currentColor` in an SVG source.
    pub svg_color: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PictureBox {
    #[serde(deserialize_with = "nullable")]
    pub position: Position,
    pub source_position: Option<Position>,
    pub rotation: Option<f64>,
    pub render_rotation: Option<f64>,
    pub transform_origin: Option<[f64; 2]>,
    pub margin: Option<Spacing>,
    pub clip: Option<bool>,
    pub opacity: Option<f64>,
    pub invert: Option<bool>,
    pub brightness: Option<f64>,
    pub border_radius: Option<Vec<f64>>,
    pub stroke: Option<Stroke>,
    pub shadow: Option<Shadow>,
    pub shape: Option<Value>,
    pub object_fit: Option<ObjectFit>,
    pub picture: PictureSource,
    pub clip_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Connector {
    #[serde(rename = "type")]
    pub kind: Option<Value>,
    #[serde(deserialize_with = "nullable")]
    pub position: Position,
    pub rotation: Option<f64>,
    #[serde(deserialize_with = "nullable")]
    pub thickness: f64,
    #[serde(deserialize_with = "nullable")]
    pub color: String,
    pub opacity: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BorderSide {
    pub color: Option<String>,
    pub thickness: Option<f64>,
    pub opacity: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Borders {
    pub top: Option<BorderSide>,
    pub right: Option<BorderSide>,
    pub bottom: Option<BorderSide>,
    pub left: Option<BorderSide>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TableCell {
    #[serde(deserialize_with = "nullable")]
    pub row: usize,
    #[serde(deserialize_with = "nullable")]
    pub col: usize,
    pub row_span: Option<usize>,
    pub col_span: Option<usize>,
    pub margin: Option<Spacing>,
    pub fill: Option<Fill>,
    pub borders: Option<Borders>,
    pub vertical_alignment: Option<Value>,
    #[serde(deserialize_with = "nullable")]
    pub paragraphs: Vec<Paragraph>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Table {
    #[serde(deserialize_with = "nullable")]
    pub position: Position,
    pub rotation: Option<f64>,
    #[serde(deserialize_with = "nullable")]
    pub rows: usize,
    #[serde(deserialize_with = "nullable")]
    pub cols: usize,
    pub row_heights: Option<Vec<f64>>,
    pub col_widths: Option<Vec<f64>>,
    #[serde(deserialize_with = "nullable")]
    pub cells: Vec<TableCell>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ChartDataset {
    pub name: Option<String>,
    pub chart_type: Option<String>,
    #[serde(deserialize_with = "nullable")]
    pub values: Vec<Option<f64>>,
    pub x_values: Option<Vec<Option<f64>>>,
    pub bubble_sizes: Option<Vec<Option<f64>>>,
    pub color: Option<String>,
    pub color_opacity: Option<f64>,
    pub fill_color: Option<String>,
    pub fill_opacity: Option<f64>,
    pub fill_gradient: Option<Gradient>,
    pub hidden_bar_offset: Option<bool>,
    pub hide_legend_entry: Option<bool>,
    pub point_colors: Option<Vec<String>>,
    pub point_opacities: Option<Vec<f64>>,
    pub point_border_colors: Option<Vec<String>>,
    pub point_border_opacities: Option<Vec<f64>>,
    pub border_width: Option<f64>,
    pub marker_size: Option<f64>,
    pub show_line: Option<bool>,
    pub show_markers: Option<bool>,
    pub smooth: Option<bool>,
    pub data_label_show_value: Option<bool>,
    pub data_label_show_percentage: Option<bool>,
    pub data_label_show_category_name: Option<bool>,
    pub data_label_show_series_name: Option<bool>,
    pub data_label_position: Option<String>,
    pub data_label_color: Option<String>,
    pub data_label_font_size: Option<f64>,
    pub data_label_texts: Option<Vec<Option<String>>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Chart {
    /// Chart.js chart type name (`bar`, `horizontalBar`, `line`, `area`, `pie`,
    /// `doughnut`, `scatter`, `bubble`, `radar`; anything else is a bar chart).
    #[serde(rename = "type")]
    #[serde(deserialize_with = "nullable")]
    pub kind: String,
    pub hole_size: Option<f64>,
    #[serde(deserialize_with = "nullable")]
    pub position: Position,
    pub rotation: Option<f64>,
    pub categories: Option<Vec<Value>>,
    #[serde(deserialize_with = "nullable")]
    pub datasets: Vec<ChartDataset>,
    pub title: Option<String>,
    pub title_color: Option<String>,
    pub show_legend: Option<bool>,
    pub legend_color: Option<String>,
    pub legend_position: Option<String>,
    pub background_color: Option<String>,
    pub transparent_background: Option<bool>,
    pub x_axis_title: Option<String>,
    pub x_axis_title_color: Option<String>,
    pub x_axis_label_color: Option<String>,
    pub x_axis_labels_visible: Option<bool>,
    pub x_axis_visible: Option<bool>,
    pub x_axis_major_gridlines: Option<bool>,
    pub y_axis_title: Option<String>,
    pub y_axis_title_color: Option<String>,
    pub y_axis_label_color: Option<String>,
    pub y_axis_labels_visible: Option<bool>,
    pub y_axis_visible: Option<bool>,
    pub y_axis_major_gridlines: Option<bool>,
    pub x_axis_min: Option<f64>,
    pub x_axis_max: Option<f64>,
    pub x_axis_major_unit: Option<f64>,
    pub y_axis_min: Option<f64>,
    pub y_axis_max: Option<f64>,
    pub y_axis_major_unit: Option<f64>,
    pub stacked: Option<bool>,
    pub bar_gap_width: Option<f64>,
}
