//! `BoxSnapshot`: the rendered state of an export deck, one entry per slide.
//!
//! This is the single intermediate between a layout engine and the PPTX
//! mapper (docs/export-design.md §5.1). It has two producers:
//!
//! * [`SNAPSHOT_JS`] (`assets/snapshot.js`), evaluated in Chromium on a page that
//!   follows the export DOM contract (`#presentation-slides-wrapper`, one child
//!   per slide, notes in `data-speaker-note`). It returns [`DeckSnapshot`] JSON.
//! * the native layout engine (`presenton-scene::layout`), which must produce the
//!   same values for the same document.
//!
//! # Conventions
//!
//! * Lengths are CSS px, relative to the slide's top-left corner (the slide root's
//!   border box), as `f64` with Chromium's precision (no rounding).
//! * `nodes` are the slide's elements in **document pre-order** (the root first).
//!   CSS paint order is left to the consumer: it has `position`, `z-index` and
//!   the tree. Elements with `display: none` (and their subtrees) are omitted.
//! * Styles are **computed values** serialised as Chromium's `getComputedStyle`
//!   does (`rgb(…)`/`rgba(…)`, `16px`, `matrix(…)`). Only the properties listed in
//!   [`STYLE_PROPERTIES`] are recorded, and a property is **omitted when it
//!   equals the listed default** (use [`Node::style`] to read with defaults).
//!   Inherited properties are recorded on every element whose value differs
//!   from the default, so a node can be read without walking ancestors.
//! * Geometry of transformed boxes: [`Node::rect`] is the axis-aligned bounding
//!   box of the border box after all transforms (`getBoundingClientRect`);
//!   [`Node::size`] is the untransformed border-box size and [`Node::matrix`]
//!   the accumulated linear part of the transforms of the node and its
//!   ancestors. For any affine transform the centre of `rect` is the image of
//!   the box centre, so `rect` centre + `size` + `matrix` determine the box.
//!
//! The schema is versioned by [`SCHEMA_VERSION`]; producers set `version`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Version written by producers into [`DeckSnapshot::version`].
pub const SCHEMA_VERSION: u32 = 1;

/// The in-browser walker. Evaluate it as an expression; it yields a function
/// `(options) => DeckSnapshot` (see `assets/snapshot.js` for the options):
///
/// ```text
/// Runtime.evaluate({ expression: `(${SNAPSHOT_JS})({})`, returnByValue: true })
/// ```
pub const SNAPSHOT_JS: &str = include_str!("../assets/snapshot.js");

/// The part of [`SNAPSHOT_JS`] that reads a live chart: function declarations of `plain` and
/// `chartOf(canvas)`, which give a [`ChartSnapshot`]. `None` if its section markers moved.
#[must_use]
pub fn chart_capture_js() -> Option<&'static str> {
    let (_, rest) = SNAPSHOT_JS.split_once("// ---- Chart.js capture")?;
    let (section, _) = rest.split_once("// ---- walk")?;
    section.split_once('\n').map(|(_, code)| code)
}

/// A whole deck.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeckSnapshot {
    pub version: u32,
    pub slides: Vec<SlideSnapshot>,
}

/// One slide: the subtree of one `#presentation-slides-wrapper` child.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SlideSnapshot {
    /// Border-box size of the slide root (normally 1280 × 720).
    pub width: f64,
    pub height: f64,
    /// Speaker note (`data-speaker-note` on the slide, else on its first
    /// annotated descendant). `None` when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Elements in document pre-order; `nodes[0]` is the slide root.
    pub nodes: Vec<Node>,
}

/// An axis-aligned rectangle in slide px.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    #[must_use]
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    #[must_use]
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    #[must_use]
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

/// Width and height in px.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Size {
    pub w: f64,
    pub h: f64,
}

/// Lines and glyphs of an element of a formula, from the corner of its untransformed box.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MathMarks {
    /// Fraction bar or line over a root. Its place is the middle of the line, and Chromium snaps
    /// it to whole pixels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bar: Option<Rect>,
    /// Text without a width, a combining accent for example, which has no line in the snapshot:
    /// the start of its baseline.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent: Option<(f64, f64)>,
    /// The accent, or the character the glyphs stand for. They replace the element's text.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub symbol: String,
    /// Glyphs of the element's first font: id, and place of the start of the baseline.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub glyphs: Vec<(u32, f64, f64)>,
}

/// One rendered element.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Node {
    /// Lower-case local name (`div`, `span`, `img`, `svg`, `canvas`, …).
    pub tag: String,
    /// Index of the parent in [`SlideSnapshot::nodes`]; `None` for the root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<usize>,
    /// Selected attributes: `id`, `class`, `data-*` and, on replaced elements,
    /// `alt`. Omitted when empty.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: BTreeMap<String, String>,
    /// Transformed border-box AABB (`getBoundingClientRect`), slide-relative.
    pub rect: Rect,
    /// Untransformed border-box size.
    pub size: Size,
    /// Accumulated linear transform `[a, b, c, d]` (CSS `matrix(a, b, c, d, …)`
    /// order) of this node and its ancestors up to the slide root. `None` when
    /// it is the identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matrix: Option<[f64; 4]>,
    /// The boxes of an inline element on more than one line, in order, when it is painted; only
    /// the native layout knows them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fragments: Vec<Rect>,
    /// What an element of a formula shows besides text; only the native layout knows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub math: Option<MathMarks>,
    /// Computed styles that differ from [`STYLE_PROPERTIES`] defaults.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub style: BTreeMap<String, String>,
    /// The font family the text of this node renders in: the first family of
    /// `font-family` that is available (a loaded web font or a system font), as
    /// written (unquoted), or the generic keyword (`sans-serif`, …) when the list
    /// reaches one first. Absent when nothing in the list is available, and on
    /// leaf nodes without text or generated content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// Child elements and text nodes, in document order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Child>,
    /// Replaced or special content (image, SVG, canvas/chart).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Content>,
    /// Generated content (`::before` / `::after`) with non-`none` `content`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pseudo: Vec<Pseudo>,
}

impl Node {
    /// A computed style value, falling back to the [`STYLE_PROPERTIES`] default
    /// (`""` for properties that are not recorded).
    #[must_use]
    pub fn style(&self, name: &str) -> &str {
        if let Some(v) = self.style.get(name) {
            return v;
        }
        style_default(name)
    }

    /// Element children (indices into [`SlideSnapshot::nodes`]).
    pub fn element_children(&self) -> impl Iterator<Item = usize> + '_ {
        self.children.iter().filter_map(|c| match c {
            Child::Element(i) => Some(*i),
            Child::Text(_) => None,
        })
    }
}

/// A child of an element.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Child {
    /// Index of a child element in [`SlideSnapshot::nodes`].
    Element(usize),
    /// A non-empty text node.
    Text(TextNode),
}

/// A text node and how it was laid out.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextNode {
    /// The node's data, unmodified (before `white-space` collapsing and
    /// `text-transform`).
    pub text: String,
    /// One fragment per line box the node occupies, in order. Each holds the
    /// part of `text` on that line (source characters, collapsed spaces
    /// included) and its rect (the inline content area, AABB). Empty when the
    /// text renders nothing (e.g. collapsed white space).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<TextLine>,
}

/// The part of a text node on one line.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextLine {
    pub text: String,
    pub rect: Rect,
}

/// `::before` / `::after` generated content, and list markers.
///
/// Browsers do not tell where generated content is; the native layout fills in `rect`, `size`,
/// `matrix` and `lines` and adds the `marker`s.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pseudo {
    /// `before`, `after` or `marker`.
    pub which: String,
    /// Computed `content` value (e.g. `"\"•\""`, `counter(…)` resolved is not available); the
    /// text of a `marker`, empty when it is a symbol.
    pub content: String,
    /// Like [`Node::rect`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rect: Option<Rect>,
    /// Like [`Node::size`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    /// Like [`Node::matrix`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matrix: Option<[f64; 4]>,
    /// The generated text's fragments.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<TextLine>,
    /// Computed styles that differ from the defaults, like [`Node::style`].
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub style: BTreeMap<String, String>,
}

/// Replaced and special content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // schema type: kept unboxed for a plain serde shape
pub enum Content {
    /// `<img>`. `src` is `currentSrc` (absolute URL, or `data:`).
    Image {
        src: String,
        natural_width: f64,
        natural_height: f64,
    },
    /// Inline `<svg>`: serialised markup with every element's used paint
    /// properties (`fill`, `stroke`, `stroke-width`, `stroke-linecap`,
    /// `stroke-linejoin`, the opacities, …) written as attributes.
    Svg { markup: String },
    /// `<canvas>`. `chart` is the Chart.js chart (see [`ChartSnapshot`]) when the
    /// page's `Chart.getChart(canvas)` returns one; `data_url` is the bitmap
    /// (PNG) when the producer was asked for bitmaps.
    Canvas {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chart: Option<ChartSnapshot>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data_url: Option<String>,
    },
    /// `<video>` poster / `<iframe>` and other embedded content: geometry only.
    Embed { src: String },
}

/// A Chart.js chart, captured from the live instance so it can become a
/// native PPTX chart. Values are copied from `chart.config` / `chart.data`
/// after Chart.js resolved them; functions and DOM references are dropped
/// (functions become the string `"function"`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChartSnapshot {
    /// `chart.config.type` (`bar`, `line`, `pie`, `doughnut`, `radar`,
    /// `polarArea`, `scatter`, `bubble`).
    #[serde(rename = "type")]
    pub kind: String,
    /// `chart.data.labels`.
    pub labels: Vec<Value>,
    /// `chart.data.datasets` (plain JSON copy; scriptable options resolved per
    /// dataset where Chart.js exposes them).
    pub datasets: Vec<Value>,
    /// `chart.options` (plain JSON copy: `indexAxis`, `scales`, `plugins`, …).
    pub options: Value,
    /// Resolved per-dataset styles from the chart's metadata controllers:
    /// `backgroundColor`, `borderColor`, `borderWidth` arrays as drawn.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resolved: Vec<Value>,
    /// Scales as laid out: `{id: {type, axis, position, min, max, display, stacked}}`.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub scales: Value,
    /// What the chart draws, in canvas pixels: only for charts that ran natively
    /// (`presenton-smart`); a browser snapshot has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drawing: Option<CanvasDrawing>,
}

/// The drawing calls of one canvas of `width` × `height` pixels, in order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasDrawing {
    pub width: f32,
    pub height: f32,
    pub ops: Vec<CanvasOp>,
}

/// One recorded canvas drawing call. Paths are flat: `0 x y` move, `1 x y` line,
/// `2 x1 y1 x2 y2 x y` cubic, `3` close.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum CanvasOp {
    Fill { path: Vec<f32>, paint: CanvasPaint, alpha: f32, evenodd: bool },
    Stroke { path: Vec<f32>, paint: CanvasPaint, alpha: f32, line: CanvasLine },
    Text(Box<CanvasText>),
    /// Intersect the clip until the matching [`CanvasOp::Unclip`].
    Clip { path: Vec<f32>, evenodd: bool },
    Unclip,
}

/// A fill or stroke style: a CSS colour, or a gradient whose geometry `m` maps to the canvas.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CanvasPaint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// `x0 y0 x1 y1`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linear: Option<[f32; 4]>,
    /// `x0 y0 r0 x1 y1 r1`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radial: Option<[f32; 6]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stops: Vec<(f32, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub m: Option<[f32; 6]>,
}

/// Stroke geometry in canvas pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasLine {
    pub width: f32,
    /// `butt`, `round`, `square`.
    pub cap: String,
    /// `miter`, `round`, `bevel`.
    pub join: String,
    pub miter: f32,
    pub dash: Vec<f32>,
    pub dash_offset: f32,
}

/// `fillText`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasText {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub m: [f32; 6],
    pub font: CanvasFont,
    /// `left`, `center`, `right`.
    pub align: String,
    /// A canvas `textBaseline`.
    pub baseline: String,
    pub paint: CanvasPaint,
    pub alpha: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanvasFont {
    pub family: String,
    pub size: f32,
    pub weight: f32,
    pub italic: bool,
}

/// Recorded computed-style properties and their defaults (a property is only
/// written when it differs from its default). `assets/snapshot.js` holds the
/// same table; a test keeps them equal.
pub const STYLE_PROPERTIES: &[(&str, &str)] = &[
    ("display", "block"),
    ("position", "static"),
    ("visibility", "visible"),
    ("opacity", "1"),
    ("overflow-x", "visible"),
    ("overflow-y", "visible"),
    ("z-index", "auto"),
    ("transform", "none"),
    ("rotate", "none"),
    ("scale", "none"),
    ("translate", "none"),
    ("box-sizing", "content-box"),
    ("background-color", "rgba(0, 0, 0, 0)"),
    ("background-image", "none"),
    ("background-size", "auto"),
    ("background-position", "0% 0%"),
    ("background-repeat", "repeat"),
    ("background-clip", "border-box"),
    ("border-top-width", "0px"),
    ("border-right-width", "0px"),
    ("border-bottom-width", "0px"),
    ("border-left-width", "0px"),
    ("border-top-style", "none"),
    ("border-right-style", "none"),
    ("border-bottom-style", "none"),
    ("border-left-style", "none"),
    ("border-top-color", "rgb(0, 0, 0)"),
    ("border-right-color", "rgb(0, 0, 0)"),
    ("border-bottom-color", "rgb(0, 0, 0)"),
    ("border-left-color", "rgb(0, 0, 0)"),
    ("border-top-left-radius", "0px"),
    ("border-top-right-radius", "0px"),
    ("border-bottom-right-radius", "0px"),
    ("border-bottom-left-radius", "0px"),
    ("box-shadow", "none"),
    ("outline-style", "none"),
    ("outline-width", "3px"),
    ("outline-color", "rgb(0, 0, 0)"),
    ("margin-top", "0px"),
    ("margin-right", "0px"),
    ("margin-bottom", "0px"),
    ("margin-left", "0px"),
    ("padding-top", "0px"),
    ("padding-right", "0px"),
    ("padding-bottom", "0px"),
    ("padding-left", "0px"),
    ("filter", "none"),
    ("mask-image", "none"),
    ("clip-path", "none"),
    ("mix-blend-mode", "normal"),
    ("object-fit", "fill"),
    ("object-position", "50% 50%"),
    ("color", "rgb(0, 0, 0)"),
    ("font-family", ""),
    ("font-size", "16px"),
    ("font-weight", "400"),
    ("font-style", "normal"),
    ("line-height", "normal"),
    ("letter-spacing", "normal"),
    ("word-spacing", "0px"),
    ("text-align", "start"),
    ("text-indent", "0px"),
    ("text-transform", "none"),
    ("text-decoration-line", "none"),
    ("text-decoration-color", "rgb(0, 0, 0)"),
    ("text-decoration-style", "solid"),
    ("text-shadow", "none"),
    ("-webkit-text-fill-color", "rgb(0, 0, 0)"),
    ("-webkit-background-clip", "border-box"),
    ("-webkit-text-stroke-width", "0px"),
    ("white-space", "normal"),
    ("vertical-align", "baseline"),
    ("direction", "ltr"),
    ("writing-mode", "horizontal-tb"),
    ("list-style-type", "disc"),
    ("list-style-position", "outside"),
    ("flex-direction", "row"),
    ("justify-content", "normal"),
    ("align-items", "normal"),
    ("justify-items", "normal"),
    ("float", "none"),
];

/// Not a property: where `line-clamp` puts an ellipsis into an element's own texts. For each text
/// child the number of lines up to the limit, and after a `/` the width of the last one where an
/// ellipsis follows it. Written by native layout only.
pub const LINE_CLAMP: &str = "-presenton-line-clamp";

/// Not a property either: the lines between the columns of a multi-column box, as the middle, top
/// and height of each in px in its border box, separated by commas.
pub const COLUMN_RULES: &str = "-presenton-column-rules";

/// Default of a recorded style property; `""` when the property is not recorded.
#[must_use]
pub fn style_default(name: &str) -> &'static str {
    STYLE_PROPERTIES
        .iter()
        .find(|(k, _)| *k == name)
        .map_or("", |(_, v)| v)
}

/// Parse a snapshot produced by [`SNAPSHOT_JS`].
pub fn from_json(json: &str) -> serde_json::Result<DeckSnapshot> {
    serde_json::from_str(json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_style_table_matches() {
        let js = SNAPSHOT_JS;
        let start = js.find("/*STYLE_PROPERTIES*/").expect("marker") + "/*STYLE_PROPERTIES*/".len();
        let end = js[start..].find("/*END*/").expect("end marker") + start;
        let table: Vec<(String, String)> = serde_json::from_str(js[start..end].trim()).expect("json table");
        let rust: Vec<(String, String)> =
            STYLE_PROPERTIES.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        assert_eq!(table, rust);
    }

    #[test]
    fn round_trip() {
        let json = r#"{"version":1,"slides":[{"width":1280,"height":720,"note":"n","nodes":[
            {"tag":"div","rect":{"x":0,"y":0,"w":1280,"h":720},"size":{"w":1280,"h":720},
             "children":[1,{"text":"Hi","lines":[{"text":"Hi","rect":{"x":1,"y":2,"w":3,"h":4}}]}]},
            {"tag":"canvas","parent":0,"rect":{"x":0,"y":0,"w":10,"h":10},"size":{"w":10,"h":10},
             "content":{"kind":"canvas","chart":{"type":"bar","labels":["a"],"datasets":[{"data":[1]}],"options":{}}}}]}]}"#;
        let deck = from_json(json).expect("parse");
        assert_eq!(deck.slides[0].nodes[0].children.len(), 2);
        assert_eq!(deck.slides[0].nodes[1].style("display"), "block");
        let again = from_json(&serde_json::to_string(&deck).expect("ser")).expect("reparse");
        assert_eq!(deck, again);
    }
}
