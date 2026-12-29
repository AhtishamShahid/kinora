//! Typed port of the template-v2 pydantic models
//! (`templates/v2/models/elements.py` and the layout half of
//! `templates/v2/models/layouts.py`).
//!
//! Deserializing reproduces pydantic v2 validation in lax mode: unknown keys are
//! dropped (except where the Python model forbids or keeps them), numbers and
//! booleans are coerced the way pydantic coerces them, and every
//! `field_validator` / `model_validator` is ported. Serializing reproduces
//! `model_dump(mode="json", exclude_none=True)`: `None` fields are omitted,
//! defaulted fields are present, `float` fields print as floats and `int`
//! fields as ints.
//!
//! Types with a ported validator use `#[serde(remote = "Self")]`, which also
//! generates *inherent* `deserialize`/`serialize` fns that skip validation:
//! call `<T as Deserialize>::deserialize` (or `serde_json::from_value::<T>`),
//! never the path form `T::deserialize`, on those types.
//!
//! The LLM-pipeline models of `layouts.py` (semantic manifests, visual
//! replacements, flexible plans, text capacity) are not ported here.

use std::collections::HashSet;
use std::fmt::Display;

use serde::de::Error as _;
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// `SlideLayouts.model_validate(v).model_dump(mode="json", exclude_none=True)`.
pub fn normalize_slide_layouts(v: &Value) -> Result<Value, String> {
    normalize::<SlideLayouts>(v)
}

/// `SlideLayout.model_validate(v).model_dump(mode="json", exclude_none=True)`.
pub fn normalize_slide_layout(v: &Value) -> Result<Value, String> {
    normalize::<SlideLayout>(v)
}

/// `RawSlideLayout.model_validate(v).model_dump(mode="json", exclude_none=True)`.
pub fn normalize_raw_slide_layout(v: &Value) -> Result<Value, String> {
    normalize::<RawSlideLayout>(v)
}

/// `Component.model_validate(v).model_dump(mode="json", exclude_none=True)`.
pub fn normalize_component(v: &Value) -> Result<Value, String> {
    normalize::<Component>(v)
}

/// `MergedComponents.model_validate(v).model_dump(mode="json", exclude_none=True)`.
pub fn normalize_merged_components(v: &Value) -> Result<Value, String> {
    normalize::<MergedComponents>(v)
}

fn normalize<T: for<'de> Deserialize<'de> + Serialize>(v: &Value) -> Result<Value, String> {
    // serde would also accept a positional array for a struct; pydantic does not.
    if !v.is_object() {
        return Err("Input should be a valid dictionary or instance of the model".to_owned());
    }
    let model = T::deserialize(v).map_err(|e| e.to_string())?;
    serde_json::to_value(&model).map_err(|e| e.to_string())
}

/// Implements `Deserialize` (derived body + `validate`, i.e. the pydantic
/// constraints and `model_validator`s) and `Serialize` (derived body) for types
/// declared with `#[serde(remote = "Self")]`.
macro_rules! validated {
    ($($ty:ident),+ $(,)?) => {$(
        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let mut value = $ty::deserialize(deserializer)?;
                value.validate().map_err(D::Error::custom)?;
                Ok(value)
            }
        }

        impl Serialize for $ty {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                $ty::serialize(self, serializer)
            }
        }
    )+};
}

/// Errors with `message` when `ids` contains a duplicate.
fn ensure_unique<'a>(ids: impl IntoIterator<Item = &'a str>, message: &str) -> Result<(), String> {
    let mut seen = HashSet::new();
    if ids.into_iter().all(|id| seen.insert(id)) {
        Ok(())
    } else {
        Err(message.to_owned())
    }
}

fn ensure_min_len<T>(items: &[T], min: usize, field: &str) -> Result<(), String> {
    if items.len() < min {
        let noun = if min == 1 { "item" } else { "items" };
        return Err(format!(
            "{field}: List should have at least {min} {noun} after validation, not {}",
            items.len()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

/// Python `HorizontalAlignment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HorizontalAlignment {
    Left,
    Center,
    Right,
    Justify,
}

/// Python `VerticalAlignment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VerticalAlignment {
    Top,
    Middle,
    Bottom,
}

/// Python `LayoutAlignment`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutAlignment {
    FlexStart,
    FlexEnd,
    Center,
    Stretch,
}

/// Python `Marker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Marker {
    Bullet,
    Number,
    None,
}

/// Python `FlexDirection`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlexDirection {
    Row,
    Column,
}

/// Python `ImageFit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFit {
    Contain,
    Cover,
    Fill,
}

/// Python `IconType` (elements.py).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IconType {
    Bold,
    Duotone,
    Fill,
    Light,
    Regular,
    Thin,
}

/// Python `ChartType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartType {
    Bar,
    HorizontalBar,
    Line,
    Area,
    Pie,
    Donut,
    StackedBar,
    HorizontalStackedBar,
    Scatter,
    Radar,
    PolarArea,
}

/// Python `DataLabelPosition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DataLabelPosition {
    Base,
    Mid,
    Top,
    Outside,
}

/// Python `LegendPosition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LegendPosition {
    Left,
    Right,
    Top,
    Bottom,
}

/// Python `StrokeMarker.type` literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrokeMarkerType {
    Arrow,
    Diamond,
    Open,
    Oval,
    Stealth,
    Triangle,
}

/// Python `StrokeMarker.length` / `.width` literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StrokeMarkerSize {
    Sm,
    Med,
    Lg,
}

/// Python `Stroke.line_cap` literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

/// Python `Stroke.line_join` literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineJoin {
    Bevel,
    Miter,
    Round,
}

/// Python `VectorShape`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VectorShape {
    Polygon,
    Ellipse,
}

/// Python `VectorMarker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VectorMarker {
    None,
    Arrow,
    Stealth,
    Triangle,
    Circle,
    Square,
    Diamond,
}

/// Python `InfographicType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InfographicType {
    ProgressBar,
    Gauge,
    Gantt,
    Timeline,
    Roadmap,
    MilestoneTimeline,
    Staircase,
    SupplyChain,
    StairStepBlocks,
    MaturityModel,
    PillarFramework,
    TransformationHub,
    DiagonalCircles,
    RiskMatrix,
    ChevronProcess,
    RadialCycle,
    ConversionFunnel,
    VerticalFunnel,
    Pyramid,
    SegmentedWheel,
    CustomerJourney,
    BeforeAfter,
    ImpactEffortMatrix,
    ComparisonMatrix,
    OrgChart,
    DecisionTree,
    MindMap,
}

/// Python `StructuralInfographicType` literal: every [`InfographicType`]
/// except the two meters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StructuralInfographicType {
    Gantt,
    Timeline,
    Roadmap,
    MilestoneTimeline,
    Staircase,
    SupplyChain,
    StairStepBlocks,
    MaturityModel,
    PillarFramework,
    TransformationHub,
    DiagonalCircles,
    RiskMatrix,
    ChevronProcess,
    RadialCycle,
    ConversionFunnel,
    VerticalFunnel,
    Pyramid,
    SegmentedWheel,
    CustomerJourney,
    BeforeAfter,
    ImpactEffortMatrix,
    ComparisonMatrix,
    OrgChart,
    DecisionTree,
    MindMap,
}

impl StructuralInfographicType {
    /// The wire name (`"gantt"`, `"mind_map"`, ...).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gantt => "gantt",
            Self::Timeline => "timeline",
            Self::Roadmap => "roadmap",
            Self::MilestoneTimeline => "milestone_timeline",
            Self::Staircase => "staircase",
            Self::SupplyChain => "supply_chain",
            Self::StairStepBlocks => "stair_step_blocks",
            Self::MaturityModel => "maturity_model",
            Self::PillarFramework => "pillar_framework",
            Self::TransformationHub => "transformation_hub",
            Self::DiagonalCircles => "diagonal_circles",
            Self::RiskMatrix => "risk_matrix",
            Self::ChevronProcess => "chevron_process",
            Self::RadialCycle => "radial_cycle",
            Self::ConversionFunnel => "conversion_funnel",
            Self::VerticalFunnel => "vertical_funnel",
            Self::Pyramid => "pyramid",
            Self::SegmentedWheel => "segmented_wheel",
            Self::CustomerJourney => "customer_journey",
            Self::BeforeAfter => "before_after",
            Self::ImpactEffortMatrix => "impact_effort_matrix",
            Self::ComparisonMatrix => "comparison_matrix",
            Self::OrgChart => "org_chart",
            Self::DecisionTree => "decision_tree",
            Self::MindMap => "mind_map",
        }
    }
}

/// Single-value literal `"latex"` (Python `LatexTextRun.type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LatexRunType {
    #[default]
    #[serde(rename = "latex")]
    Latex,
}

/// Single-value literal `"smooth"` (Python `VectorCurve.type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VectorCurveType {
    #[default]
    #[serde(rename = "smooth")]
    Smooth,
}

/// Single-value literal `"progress_bar"` (Python `ProgressBarInfographicData.type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProgressBarType {
    #[default]
    #[serde(rename = "progress_bar")]
    ProgressBar,
}

/// Single-value literal `"gauge"` (Python `GaugeInfographicData.type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GaugeType {
    #[default]
    #[serde(rename = "gauge")]
    Gauge,
}

// ---------------------------------------------------------------------------
// Primitive models
// ---------------------------------------------------------------------------

/// Python `Position`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Position {
    #[serde(deserialize_with = "lax::f64")]
    pub x: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub y: f64,
}

/// Python `Size`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Size {
    #[serde(deserialize_with = "lax::f64")]
    pub width: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub height: f64,
}

/// Python `Padding`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Padding {
    #[serde(deserialize_with = "lax::f64")]
    pub top: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub right: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub bottom: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub left: f64,
}

/// Python `Alignment`.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Alignment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizontal: Option<HorizontalAlignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical: Option<VerticalAlignment>,
}

/// Python `Font`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Font {
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub size: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub bold: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub italic: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub underline: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub line_height: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub letter_spacing: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub ellipsis: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub opacity: Option<f64>,
}

/// Python `Fill`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub color: String,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub opacity: Option<f64>,
}

/// Python `StrokeMarker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StrokeMarker {
    #[serde(rename = "type")]
    pub kind: StrokeMarkerType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<StrokeMarkerSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<StrokeMarkerSize>,
}

/// Python `Stroke`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    pub color: String,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub opacity: Option<f64>,
    #[serde(deserialize_with = "lax::f64")]
    pub width: f64,
    #[serde(
        default,
        deserialize_with = "lax::opt_vec_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub dash: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_cap: Option<LineCap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_join: Option<LineJoin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_marker: Option<StrokeMarker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_marker: Option<StrokeMarker>,
}

/// Python `BorderRadius`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BorderRadius {
    #[serde(deserialize_with = "lax::f64")]
    pub tl: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub tr: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub bl: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub br: f64,
}

/// Python `Shadow`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shadow {
    pub color: String,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub blur: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub opacity: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub offset_x: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub offset_y: Option<f64>,
}

/// Python `ChartSeries`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSeries {
    pub name: String,
    #[serde(deserialize_with = "lax::vec_f64")]
    pub values: Vec<f64>,
}

// ---------------------------------------------------------------------------
// Text runs
// ---------------------------------------------------------------------------

/// Python `TextRun`. Its `type` key, when present, must be `"text"` and is
/// then dropped (the model has no such field).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextRun {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<Font>,
}

/// Python `LatexTextRun`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct LatexTextRun {
    #[serde(rename = "type")]
    pub kind: LatexRunType,
    pub latex: String,
    #[serde(default, deserialize_with = "lax::bool")]
    pub display_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<Font>,
}

impl LatexTextRun {
    fn validate(&mut self) -> Result<(), String> {
        let chars = self.latex.chars().count();
        if chars == 0 {
            return Err("latex: String should have at least 1 character".to_owned());
        }
        if chars > 4000 {
            return Err("latex: String should have at most 4000 characters".to_owned());
        }
        Ok(())
    }
}

/// Python `TextRunValue = Union[TextRun, LatexTextRun]` (smart-mode union).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum TextRunValue {
    Text(TextRun),
    Latex(LatexTextRun),
}

impl<'de> Deserialize<'de> for TextRunValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        // `TextRun` rejects any `type` other than missing/null/"text" and
        // `LatexTextRun` requires `type == "latex"`, so the two never overlap.
        match value.get("type") {
            None | Some(Value::Null) => TextRun::deserialize(&value).map(Self::Text),
            Some(Value::String(t)) if t == "text" => TextRun::deserialize(&value).map(Self::Text),
            Some(Value::String(t)) if t == "latex" => {
                <LatexTextRun as Deserialize>::deserialize(&value).map(Self::Latex)
            }
            Some(_) => return Err(D::Error::custom("Text runs may only use type='text'")),
        }
        .map_err(D::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// Elements
// ---------------------------------------------------------------------------

/// Python `Text`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Text {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<Font>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alignment: Option<Alignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
    pub runs: Vec<TextRunValue>,
    #[serde(deserialize_with = "lax::bool")]
    pub decorative: bool,
    pub name: String,
    #[serde(deserialize_with = "lax::i64")]
    pub max_length: i64,
    #[serde(deserialize_with = "lax::i64")]
    pub min_length: i64,
}

/// Python `Container` (Konva Group with one child).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Container {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alignment: Option<Alignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_radius: Option<BorderRadius>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub padding: Option<Padding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child: Option<Box<SlideElement>>,
}

/// Python `Image` (Konva Image).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Image {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub opacity: Option<f64>,
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fit: Option<ImageFit>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub focus_x: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub focus_y: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub crop_scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_radius: Option<BorderRadius>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(deserialize_with = "lax::bool")]
    pub decorative: bool,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(deserialize_with = "lax::bool")]
    pub is_icon: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_type: Option<IconType>,
}

/// Python `TextList` (Konva Group).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextList {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<Font>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<Marker>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub gap: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub marker_gap: Option<f64>,
    pub items: Vec<Vec<TextRunValue>>,
    #[serde(deserialize_with = "lax::bool")]
    pub decorative: bool,
    pub name: String,
    #[serde(deserialize_with = "lax::i64")]
    pub max_items: i64,
    #[serde(deserialize_with = "lax::i64")]
    pub min_items: i64,
    #[serde(deserialize_with = "lax::i64")]
    pub max_item_length: i64,
    #[serde(deserialize_with = "lax::i64")]
    pub min_item_length: i64,
}

/// Python `TableCellBorders`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct TableCellBorders {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<Stroke>,
}

/// Python `TableCell`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableCell {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<Font>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alignment: Option<HorizontalAlignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub borders: Option<TableCellBorders>,
    pub runs: Vec<TextRunValue>,
}

/// Python `Table`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Table {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    pub columns: Vec<TableCell>,
    pub rows: Vec<Vec<TableCell>>,
    #[serde(deserialize_with = "lax::bool")]
    pub decorative: bool,
    pub name: String,
    #[serde(deserialize_with = "lax::i64")]
    pub max_columns: i64,
    #[serde(deserialize_with = "lax::i64")]
    pub min_columns: i64,
    #[serde(deserialize_with = "lax::i64")]
    pub max_rows: i64,
    #[serde(deserialize_with = "lax::i64")]
    pub min_rows: i64,
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "serde `default` must return the field type"
)]
fn default_curve_segments() -> Option<i64> {
    Some(16)
}

/// Python `VectorCurve`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct VectorCurve {
    #[serde(rename = "type")]
    pub kind: VectorCurveType,
    /// `Field(ge=0, le=1)`.
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub tension: Option<f64>,
    /// `Field(default=16, ge=1, le=96)`; an explicit `null` stays `None`.
    #[serde(
        default = "default_curve_segments",
        deserialize_with = "lax::opt_i64",
        skip_serializing_if = "Option::is_none"
    )]
    pub segments: Option<i64>,
}

impl VectorCurve {
    fn validate(&mut self) -> Result<(), String> {
        if let Some(tension) = self.tension {
            check_range("tension", tension, 0.0, 1.0)?;
        }
        if let Some(segments) = self.segments
            && !(1..=96).contains(&segments)
        {
            let bound = if segments < 1 {
                "greater than or equal to 1"
            } else {
                "less than or equal to 96"
            };
            return Err(format!("segments: Input should be {bound}"));
        }
        Ok(())
    }
}

fn check_range(field: &str, value: f64, min: f64, max: f64) -> Result<(), String> {
    if value < min {
        return Err(format!(
            "{field}: Input should be greater than or equal to {min}"
        ));
    }
    if value > max {
        return Err(format!(
            "{field}: Input should be less than or equal to {max}"
        ));
    }
    Ok(())
}

/// Python `Vector`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Vector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<VectorShape>,
    /// `Field(min_length=2)`.
    pub points: Vec<Position>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub closed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curve: Option<VectorCurve>,
    /// Each radius `Field(ge=0)`.
    #[serde(
        default,
        deserialize_with = "lax::opt_vec_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub corner_radii: Option<Vec<f64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_marker: Option<VectorMarker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_marker: Option<VectorMarker>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub opacity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<Fill>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stroke: Option<Stroke>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<Shadow>,
}

impl Vector {
    fn validate(&mut self) -> Result<(), String> {
        ensure_min_len(&self.points, 2, "points")?;
        if self.corner_radii.iter().flatten().any(|r| *r < 0.0) {
            return Err("corner_radii: Input should be greater than or equal to 0".to_owned());
        }
        Ok(())
    }
}

/// Python `Chart`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Chart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    pub chart_type: ChartType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legend_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colors: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub x_axis: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub y_axis: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x_axis_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_axis_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub axis_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub categories: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<Vec<ChartSeries>>,
    /// Legacy booleans and loosely-cased strings are coerced
    /// (`_coerce_legacy_data_labels`).
    #[serde(
        default,
        deserialize_with = "legacy_data_labels",
        skip_serializing_if = "Option::is_none"
    )]
    pub data_labels: Option<DataLabelPosition>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub legend: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legend_position: Option<LegendPosition>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub x_axis_grid: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub y_axis_grid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(deserialize_with = "lax::bool")]
    pub decorative: bool,
    pub name: String,
}

impl Chart {
    /// `_pie_and_donut_use_only_first_series` + `_size_must_be_visible_when_explicit`.
    fn validate(&mut self) -> Result<(), String> {
        if matches!(self.chart_type, ChartType::Pie | ChartType::Donut)
            && let Some(series) = &mut self.series
        {
            series.truncate(1);
        }
        if let Some(size) = self.size
            && (size.width < 80.0 || size.height < 60.0)
        {
            return Err("chart size must be at least 80x60 px".to_owned());
        }
        Ok(())
    }
}

/// Python `Chart._coerce_legacy_data_labels` (a `mode="before"` field validator).
fn legacy_data_labels<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<DataLabelPosition>, D::Error> {
    let invalid =
        || D::Error::custom("data_labels: Input should be 'base', 'mid', 'top' or 'outside'");
    match Value::deserialize(deserializer)? {
        Value::Bool(true) => Ok(Some(DataLabelPosition::Top)),
        Value::Bool(false) | Value::Null => Ok(None),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "base" => Ok(Some(DataLabelPosition::Base)),
            "mid" => Ok(Some(DataLabelPosition::Mid)),
            "top" => Ok(Some(DataLabelPosition::Top)),
            "outside" => Ok(Some(DataLabelPosition::Outside)),
            _ => Err(invalid()),
        },
        _ => Err(invalid()),
    }
}

// ---------------------------------------------------------------------------
// Infographics
// ---------------------------------------------------------------------------

/// Python `InfographicIcon` (`extra="forbid"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct InfographicIcon {
    /// `Field(min_length=1)`.
    pub url: String,
    /// `Field(default="FFFFFF", min_length=1, max_length=32)`.
    #[serde(default = "default_icon_color")]
    pub color: String,
}

fn default_icon_color() -> String {
    "FFFFFF".to_owned()
}

impl InfographicIcon {
    fn validate(&mut self) -> Result<(), String> {
        if self.url.is_empty() {
            return Err("url: String should have at least 1 character".to_owned());
        }
        match self.color.chars().count() {
            0 => Err("color: String should have at least 1 character".to_owned()),
            33.. => Err("color: String should have at most 32 characters".to_owned()),
            _ => Ok(()),
        }
    }
}

fn check_meter_range(min_value: f64, max_value: f64) -> Result<(), String> {
    if max_value <= min_value {
        return Err("max_value must be greater than min_value".to_owned());
    }
    Ok(())
}

/// Python `ProgressBarInfographicData` (`extra="forbid"`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct ProgressBarInfographicData {
    #[serde(rename = "type")]
    pub kind: ProgressBarType,
    #[serde(deserialize_with = "lax::f64")]
    pub max_value: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub min_value: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub value: f64,
}

impl ProgressBarInfographicData {
    fn validate(&mut self) -> Result<(), String> {
        check_meter_range(self.min_value, self.max_value)
    }
}

/// Python `GaugeInfographicData` (`extra="forbid"`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct GaugeInfographicData {
    #[serde(rename = "type")]
    pub kind: GaugeType,
    #[serde(deserialize_with = "lax::f64")]
    pub max_value: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub min_value: f64,
    #[serde(deserialize_with = "lax::f64")]
    pub value: f64,
}

impl GaugeInfographicData {
    fn validate(&mut self) -> Result<(), String> {
        check_meter_range(self.min_value, self.max_value)
    }
}

/// Python `StructuralInfographicData` (`extra="allow"`): the typed `type` plus
/// every other key verbatim, after `normalize_infographic_data` checked it.
#[derive(Debug, Clone, PartialEq)]
pub struct StructuralInfographicData {
    pub kind: StructuralInfographicType,
    /// All keys except `type`, in input order. Values are kept as given.
    pub extra: Map<String, Value>,
}

impl StructuralInfographicData {
    /// Validates a raw object the way the pydantic model does.
    pub fn from_value(value: Value) -> Result<Self, String> {
        let Value::Object(mut map) = value else {
            return Err(
                "Input should be a valid dictionary or instance of StructuralInfographicData"
                    .to_owned(),
            );
        };
        let kind = match map.get("type") {
            Some(t @ Value::String(_)) => {
                StructuralInfographicType::deserialize(t).map_err(|e| format!("type: {e}"))?
            }
            _ => return Err("type: Input should be a valid structural infographic type".to_owned()),
        };
        map.shift_remove("type");
        normalize_infographic_data(kind, &map)?;
        Ok(Self { kind, extra: map })
    }
}

impl Serialize for StructuralInfographicData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // `exclude_none` drops top-level extras that are `None`; nested ones stay.
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("type", &self.kind)?;
        for (key, value) in self.extra.iter().filter(|(_, v)| !v.is_null()) {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for StructuralInfographicData {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::from_value(Value::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

fn non_blank_str(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}

/// Python `isinstance(v, (int, float)) and not isinstance(v, bool)`.
fn is_number(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Number(_)))
}

/// Port of `utils.infographic_catalog.normalize_infographic_data` for the
/// structural types (`map` excludes `type`). Only checks; it never rewrites.
fn normalize_infographic_data(
    kind: StructuralInfographicType,
    map: &Map<String, Value>,
) -> Result<(), String> {
    use StructuralInfographicType as T;
    let name = kind.as_str();

    if kind == T::Gantt {
        let columns = map
            .get("columns")
            .and_then(Value::as_array)
            .filter(|c| !c.is_empty());
        let Some(columns) = columns else {
            return Err("gantt requires a non-empty columns array.".to_owned());
        };
        if !columns.iter().all(|c| non_blank_str(c.get("label"))) {
            return Err("Every gantt column must contain a non-empty label.".to_owned());
        }
        let rows = map
            .get("rows")
            .and_then(Value::as_array)
            .filter(|r| !r.is_empty());
        let Some(rows) = rows else {
            return Err("gantt requires a non-empty rows array.".to_owned());
        };
        if !rows.iter().all(|r| {
            r.get("label").is_some_and(Value::is_string)
                && r.get("items").is_some_and(Value::is_array)
        }) {
            return Err("Every gantt row must contain label and items fields.".to_owned());
        }
        return Ok(());
    }

    let items = map
        .get("items")
        .and_then(Value::as_array)
        .filter(|i| !i.is_empty());
    let Some(items) = items else {
        return Err(format!("{name} requires a non-empty items array."));
    };

    let required: &[&str] = match kind {
        T::PillarFramework => &["title"],
        T::TransformationHub | T::RiskMatrix => &["center_label"],
        T::BeforeAfter => &["before_label", "after_label"],
        T::ImpactEffortMatrix => &["x_axis_label", "y_axis_label", "low_label", "high_label"],
        _ => &[],
    };
    if let Some(field) = required.iter().find(|f| !non_blank_str(map.get(**f))) {
        return Err(format!("{name} requires a non-empty {field} string."));
    }

    if matches!(kind, T::RiskMatrix | T::ImpactEffortMatrix) && items.len() != 4 {
        return Err(format!("{name} requires exactly four items."));
    }
    if kind == T::BeforeAfter && (items.len() < 2 || items.len() % 2 != 0) {
        return Err("before_after requires an even number of at least two items.".to_owned());
    }
    if matches!(kind, T::ConversionFunnel | T::VerticalFunnel)
        && !items
            .iter()
            .all(|i| i.get("heading").is_some_and(Value::is_string) && is_number(i.get("value")))
    {
        return Err(format!(
            "Every {name} item requires a heading and numeric value."
        ));
    }
    if kind == T::ComparisonMatrix {
        let criteria = map
            .get("criteria")
            .and_then(Value::as_array)
            .filter(|c| !c.is_empty() && c.iter().all(|c| non_blank_str(Some(c))));
        let Some(criteria) = criteria else {
            return Err("comparison_matrix requires a non-empty criteria string array.".to_owned());
        };
        if !items.iter().all(|i| {
            i.get("heading").is_some_and(Value::is_string)
                && i.get("values")
                    .and_then(Value::as_array)
                    .is_some_and(|v| v.len() == criteria.len())
        }) {
            return Err(
                "Every comparison_matrix item needs one value for each criterion.".to_owned(),
            );
        }
    }
    if matches!(kind, T::OrgChart | T::DecisionTree) {
        let ids: Vec<&str> = items
            .iter()
            .filter_map(|i| i.get("id").and_then(Value::as_str))
            .collect();
        let known: HashSet<&str> = ids.iter().copied().collect();
        if ids.len() != items.len() || known.len() != ids.len() {
            return Err(format!("{name} requires a unique string id on every item."));
        }
        let dangling = items.iter().any(|i| match i.get("parent_id") {
            None | Some(Value::Null) => false,
            Some(Value::String(p)) => !known.contains(p.as_str()),
            Some(_) => true,
        });
        if dangling {
            return Err(format!(
                "Every {name} parent_id must reference another item id."
            ));
        }
    }
    Ok(())
}

/// Python `InfographicData`: a union discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum InfographicData {
    ProgressBar(ProgressBarInfographicData),
    Gauge(GaugeInfographicData),
    Structural(StructuralInfographicData),
}

impl<'de> Deserialize<'de> for InfographicData {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let Some(tag) = value.get("type").and_then(Value::as_str) else {
            return Err(D::Error::custom(
                "data: Unable to extract tag using discriminator 'type'",
            ));
        };
        match tag {
            "progress_bar" => <ProgressBarInfographicData as Deserialize>::deserialize(&value)
                .map(Self::ProgressBar)
                .map_err(D::Error::custom),
            "gauge" => <GaugeInfographicData as Deserialize>::deserialize(&value)
                .map(Self::Gauge)
                .map_err(D::Error::custom),
            _ => StructuralInfographicData::from_value(value)
                .map(Self::Structural)
                .map_err(D::Error::custom),
        }
    }
}

/// Python `Infographic`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Infographic {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    pub data: InfographicData,
    /// `Field(default_factory=list)`: always serialized.
    #[serde(default)]
    pub colors: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_color: Option<String>,
    #[serde(deserialize_with = "lax::bool")]
    pub decorative: bool,
    pub name: String,
}

// ---------------------------------------------------------------------------
// Layout containers
// ---------------------------------------------------------------------------

/// Python `Flex`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flex {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    pub direction: FlexDirection,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub wrap: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align_items: Option<LayoutAlignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justify_content: Option<LayoutAlignment>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub gap: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub column_gap: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub row_gap: Option<f64>,
    pub children: Vec<SlideElement>,
    pub name: String,
    #[serde(deserialize_with = "lax::i64")]
    pub max_children: i64,
    #[serde(deserialize_with = "lax::i64")]
    pub min_children: i64,
}

/// Python `Grid`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grid {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    #[serde(deserialize_with = "lax::i64")]
    pub columns: i64,
    #[serde(
        default,
        deserialize_with = "lax::opt_i64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rows: Option<i64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub gap: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub column_gap: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub row_gap: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align_items: Option<LayoutAlignment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub justify_items: Option<LayoutAlignment>,
    pub children: Vec<SlideElement>,
    pub name: String,
    #[serde(deserialize_with = "lax::i64")]
    pub max_children: i64,
    #[serde(deserialize_with = "lax::i64")]
    pub min_children: i64,
}

/// Python `Group`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Position>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size>,
    #[serde(
        default,
        deserialize_with = "lax::opt_f64",
        skip_serializing_if = "Option::is_none"
    )]
    pub rotation: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_h: Option<bool>,
    #[serde(
        default,
        deserialize_with = "lax::opt_bool",
        skip_serializing_if = "Option::is_none"
    )]
    pub flip_v: Option<bool>,
    pub children: Vec<SlideElement>,
    pub name: String,
}

/// Python `SlideElement`: a union discriminated by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SlideElement {
    #[serde(rename = "text")]
    Text(Text),
    #[serde(rename = "container")]
    Container(Container),
    #[serde(rename = "image")]
    Image(Image),
    #[serde(rename = "text-list")]
    TextList(TextList),
    #[serde(rename = "table")]
    Table(Table),
    #[serde(rename = "vector")]
    Vector(Vector),
    #[serde(rename = "chart")]
    Chart(Chart),
    #[serde(rename = "infographic")]
    Infographic(Infographic),
    #[serde(rename = "flex")]
    Flex(Flex),
    #[serde(rename = "grid")]
    Grid(Grid),
    #[serde(rename = "group")]
    Group(Group),
}

// ---------------------------------------------------------------------------
// layouts.py
// ---------------------------------------------------------------------------

/// Python `LayoutGenerationOptions` (`extra="forbid", strict=True`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayoutGenerationOptions {
    #[serde(default = "yes")]
    pub text_growth: bool,
    #[serde(default = "yes")]
    pub visual_replacement: bool,
    #[serde(default = "yes")]
    pub flexible_grouping: bool,
}

impl Default for LayoutGenerationOptions {
    fn default() -> Self {
        Self {
            text_growth: true,
            visual_replacement: true,
            flexible_grouping: true,
        }
    }
}

fn yes() -> bool {
    true
}

/// Python `RawSlideLayout`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawSlideLayout {
    pub id: String,
    pub description: String,
    pub elements: Vec<SlideElement>,
}

/// Python `RawSlideLayouts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawSlideLayouts {
    pub layouts: Vec<RawSlideLayout>,
}

/// Python `Component`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct Component {
    pub id: String,
    pub description: String,
    pub position: Position,
    /// `Field(min_length=1)`.
    pub elements: Vec<SlideElement>,
}

impl Component {
    fn validate(&mut self) -> Result<(), String> {
        ensure_min_len(&self.elements, 1, "elements")
    }
}

/// Python `MergedComponent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct MergedComponent {
    pub id: String,
    pub description: String,
    /// `Field(min_length=1)`.
    pub variants: Vec<Component>,
}

impl MergedComponent {
    fn validate(&mut self) -> Result<(), String> {
        ensure_min_len(&self.variants, 1, "variants")
    }
}

/// Python `MergedComponents`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct MergedComponents {
    pub components: Vec<MergedComponent>,
}

impl MergedComponents {
    fn validate(&mut self) -> Result<(), String> {
        ensure_unique(
            self.components.iter().map(|c| c.id.as_str()),
            "merged component ids must be unique",
        )
    }
}

/// Python `SlideLayout`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SlideLayout {
    pub id: String,
    pub description: String,
    pub components: Vec<Component>,
}

impl SlideLayout {
    fn validate(&mut self) -> Result<(), String> {
        ensure_unique(
            self.components.iter().map(|c| c.id.as_str()),
            "component ids must be unique within a slide layout",
        )
    }
}

/// Python `SlideLayouts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct SlideLayouts {
    /// `Field(min_length=1)`.
    pub layouts: Vec<SlideLayout>,
}

impl SlideLayouts {
    fn validate(&mut self) -> Result<(), String> {
        ensure_min_len(&self.layouts, 1, "layouts")?;
        ensure_unique(
            self.layouts.iter().map(|l| l.id.as_str()),
            "slide layout ids must be unique",
        )
    }
}

validated!(
    LatexTextRun,
    VectorCurve,
    Vector,
    Chart,
    InfographicIcon,
    ProgressBarInfographicData,
    GaugeInfographicData,
    Component,
    MergedComponent,
    MergedComponents,
    SlideLayout,
    SlideLayouts,
);

// ---------------------------------------------------------------------------
// Lax scalar coercion
// ---------------------------------------------------------------------------

/// pydantic v2 lax-mode scalar coercion (`float`, `int`, `bool` fields).
mod lax {
    use super::{Deserialize, Deserializer, Display, Value};

    fn err<E: serde::de::Error>(expected: impl Display, got: &Value) -> E {
        E::custom(format_args!("Input should be {expected}, got {got}"))
    }

    fn to_f64<E: serde::de::Error>(value: &Value) -> Result<f64, E> {
        match value {
            Value::Number(n) => n.as_f64().ok_or_else(|| err("a valid number", value)),
            Value::Bool(b) => Ok(f64::from(u8::from(*b))),
            Value::String(s) => s.trim().parse().map_err(|_| err("a valid number", value)),
            _ => Err(err("a valid number", value)),
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the value is integral and range-checked"
    )]
    fn integral<E: serde::de::Error>(f: f64, value: &Value) -> Result<i64, E> {
        // 2^63 is exactly representable; `i64::MAX as f64` rounds up to it.
        const LIMIT: f64 = 9_223_372_036_854_775_808.0;
        if !f.is_finite() || f.fract() != 0.0 {
            return Err(err("a valid integer without a fractional part", value));
        }
        if !(-LIMIT..LIMIT).contains(&f) {
            return Err(err("an integer that fits in 64 bits", value));
        }
        Ok(f as i64)
    }

    fn to_i64<E: serde::de::Error>(value: &Value) -> Result<i64, E> {
        match value {
            Value::Number(n) => match n.as_i64() {
                Some(i) => Ok(i),
                None => integral(n.as_f64().unwrap_or(f64::NAN), value),
            },
            Value::Bool(b) => Ok(i64::from(*b)),
            Value::String(s) => {
                let s = s.trim();
                match s.parse() {
                    Ok(i) => Ok(i),
                    Err(_) => {
                        integral(s.parse().map_err(|_| err("a valid integer", value))?, value)
                    }
                }
            }
            _ => Err(err("a valid integer", value)),
        }
    }

    fn to_bool<E: serde::de::Error>(value: &Value) -> Result<bool, E> {
        match value {
            Value::Bool(b) => Ok(*b),
            Value::Number(n) => match n.as_f64() {
                Some(0.0) => Ok(false),
                Some(1.0) => Ok(true),
                _ => Err(err("a valid boolean", value)),
            },
            Value::String(s) => match s.to_ascii_lowercase().as_str() {
                "0" | "off" | "f" | "false" | "n" | "no" => Ok(false),
                "1" | "on" | "t" | "true" | "y" | "yes" => Ok(true),
                _ => Err(err("a valid boolean", value)),
            },
            _ => Err(err("a valid boolean", value)),
        }
    }

    pub fn f64<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        to_f64(&Value::deserialize(d)?)
    }

    pub fn opt_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
        match Value::deserialize(d)? {
            Value::Null => Ok(None),
            v => to_f64(&v).map(Some),
        }
    }

    pub fn i64<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
        to_i64(&Value::deserialize(d)?)
    }

    pub fn opt_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
        match Value::deserialize(d)? {
            Value::Null => Ok(None),
            v => to_i64(&v).map(Some),
        }
    }

    pub fn bool<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
        to_bool(&Value::deserialize(d)?)
    }

    pub fn opt_bool<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
        match Value::deserialize(d)? {
            Value::Null => Ok(None),
            v => to_bool(&v).map(Some),
        }
    }

    fn list<E: serde::de::Error>(value: &Value) -> Result<Vec<f64>, E> {
        match value {
            Value::Array(items) => items.iter().map(to_f64).collect(),
            _ => Err(err("a valid list", value)),
        }
    }

    pub fn vec_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<f64>, D::Error> {
        list(&Value::deserialize(d)?)
    }

    pub fn opt_vec_f64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<f64>>, D::Error> {
        match Value::deserialize(d)? {
            Value::Null => Ok(None),
            v => list(&v).map(Some),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    const FIXTURES: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/template_schema"
    );

    /// A gzipped JSON fixture.
    fn read_json(path: &Path) -> Value {
        let file =
            std::fs::File::open(path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        serde_json::from_reader(flate2::read::GzDecoder::new(std::io::BufReader::new(file)))
            .unwrap_or_else(|e| panic!("parsing {}: {e}", path.display()))
    }

    #[test]
    fn template_schema_matches_python_for_default_templates() {
        let mut ids: Vec<String> = std::fs::read_dir(FIXTURES)
            .expect("fixture dir")
            .filter_map(|e| {
                e.ok()?
                    .file_name()
                    .to_str()?
                    .strip_suffix(".input.json.gz")
                    .map(str::to_owned)
            })
            .collect();
        ids.sort();
        assert_eq!(
            ids.len(),
            16,
            "expected 16 default templates, found {ids:?}"
        );
        for id in &ids {
            let input = read_json(&Path::new(FIXTURES).join(format!("{id}.input.json.gz")));
            let expected = read_json(&Path::new(FIXTURES).join(format!("{id}.expected.json.gz")));
            let layouts = normalize_slide_layouts(&input["layouts"])
                .unwrap_or_else(|e| panic!("{id} layouts: {e}"));
            let merged = normalize_merged_components(&input["merged_components"])
                .unwrap_or_else(|e| panic!("{id} merged_components: {e}"));
            assert!(layouts == expected["layouts"], "{id}: layouts differ");
            assert!(
                merged == expected["merged_components"],
                "{id}: merged_components differ"
            );
        }
    }

    fn chart(extra: &Value) -> Value {
        let mut base =
            json!({"type": "chart", "chart_type": "pie", "decorative": false, "name": "c"});
        base.as_object_mut()
            .expect("object")
            .extend(extra.as_object().expect("object").clone());
        base
    }

    fn element(v: &Value) -> Result<Value, String> {
        let el = SlideElement::deserialize(v).map_err(|e| e.to_string())?;
        serde_json::to_value(el).map_err(|e| e.to_string())
    }

    #[test]
    fn template_schema_chart_validators() {
        let out = element(&chart(&json!({
            "data_labels": " TOP ",
            "series": [{"name": "a", "values": [1, "2"]}, {"name": "b", "values": []}],
            "legend": "yes",
            "junk": 1,
        })))
        .expect("valid chart");
        assert_eq!(
            out,
            json!({"type": "chart", "chart_type": "pie", "series": [{"name": "a", "values": [1.0, 2.0]}],
                   "data_labels": "top", "legend": true, "decorative": false, "name": "c"})
        );
        assert_eq!(
            element(&chart(&json!({"data_labels": true}))).expect("ok")["data_labels"],
            "top"
        );
        assert!(
            element(&chart(&json!({"data_labels": false})))
                .expect("ok")
                .get("data_labels")
                .is_none()
        );
        assert!(element(&chart(&json!({"data_labels": "nope"}))).is_err());
        assert!(element(&chart(&json!({"size": {"width": 79, "height": 100}}))).is_err());
    }

    #[test]
    fn template_schema_runs_and_numbers() {
        let text = json!({"type": "text", "runs": [{"type": "text", "text": "a"}, {"type": "latex", "latex": "x"}],
                          "decorative": 0, "name": "t", "max_length": 5.0, "min_length": "2"});
        assert_eq!(
            element(&text).expect("valid text"),
            json!({"type": "text", "runs": [{"text": "a"}, {"type": "latex", "latex": "x", "display_mode": false}],
                   "decorative": false, "name": "t", "max_length": 5, "min_length": 2})
        );
        let bad_run = json!({"type": "text", "runs": [{"type": "image", "text": "a"}],
                             "decorative": false, "name": "t", "max_length": 5, "min_length": 2});
        assert!(element(&bad_run).is_err());
        let fractional = json!({"type": "text", "runs": [], "decorative": false, "name": "t", "max_length": 5.5, "min_length": 2});
        assert!(element(&fractional).is_err());
    }

    #[test]
    fn template_schema_vectors_and_infographics() {
        let vector = json!({"type": "vector", "points": [{"x": 0, "y": 0}, {"x": 1, "y": 1}], "curve": {"type": "smooth"}});
        assert_eq!(
            element(&vector).expect("valid")["curve"],
            json!({"type": "smooth", "segments": 16})
        );
        let null_segments = json!({"type": "vector", "points": [{"x": 0, "y": 0}, {"x": 1, "y": 1}],
                                   "curve": {"type": "smooth", "segments": null}});
        assert_eq!(
            element(&null_segments).expect("valid")["curve"],
            json!({"type": "smooth"})
        );
        assert!(element(&json!({"type": "vector", "points": [{"x": 0, "y": 0}]})).is_err());

        let info = |data: Value| json!({"type": "infographic", "data": data, "decorative": false, "name": "i"});
        let gauge = element(&info(
            json!({"type": "gauge", "min_value": 0, "max_value": 10, "value": 3}),
        ))
        .expect("gauge");
        assert_eq!(
            gauge["data"],
            json!({"type": "gauge", "max_value": 10.0, "min_value": 0.0, "value": 3.0})
        );
        assert_eq!(gauge["colors"], json!([]));
        assert!(
            element(&info(
                json!({"type": "gauge", "min_value": 5, "max_value": 1, "value": 3})
            ))
            .is_err()
        );
        assert!(
            element(&info(
                json!({"type": "gauge", "min_value": 0, "max_value": 1, "value": 0, "x": 1})
            ))
            .is_err()
        );
        let timeline = element(&info(
            json!({"items": [{"heading": "a", "n": null}], "type": "timeline", "gone": null}),
        ))
        .expect("timeline");
        assert_eq!(
            timeline["data"],
            json!({"type": "timeline", "items": [{"heading": "a", "n": null}]})
        );
        assert!(element(&info(json!({"type": "timeline", "items": []}))).is_err());
        assert!(element(&info(json!({"type": "risk_matrix", "items": [1, 2, 3, 4]}))).is_err());
    }

    #[test]
    fn template_schema_layout_validators() {
        assert!(normalize_slide_layouts(&json!({"layouts": []})).is_err());
        let layout = json!({"id": "a", "description": "d", "components": []});
        assert!(normalize_slide_layouts(&json!({"layouts": [layout, layout]})).is_err());
        assert!(normalize_merged_components(&json!([])).is_err());
        assert_eq!(
            normalize_merged_components(&json!({"components": [], "x": 1})),
            Ok(json!({"components": []}))
        );
    }
}
