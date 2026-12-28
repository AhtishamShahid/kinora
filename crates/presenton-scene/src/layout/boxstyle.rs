//! The parts of a computed [`Style`] that box layout reads, parsed once per restyle.
//!
//! Lengths of a box are kept in the axes of the formatting context it takes part in: for the
//! children of a vertical container `width` is the vertical extent, `margin_left` the margin on
//! the line-start (top) side, and so on. Layout only ever sees horizontal boxes;
//! [`super::vertical`] turns the finished geometry around.

use super::css::{split_top, split_ws};
use super::engine::{Lu, lu, to_px};
use super::style::{Style, len_pct};

/// A `<length-percentage>`: `px + pct% of the reference`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LenPct {
    pub px: f32,
    pub pct: f32,
}

impl LenPct {
    /// The used length; `None` when it is a percentage of something indefinite.
    pub fn resolve(self, base: Option<Lu>) -> Option<Lu> {
        if self.pct == 0.0 {
            return Some(lu(self.px));
        }
        base.map(|b| self.of(b))
    }

    pub fn of(self, base: Lu) -> Lu {
        if self.pct == 0.0 { lu(self.px) } else { lu(self.px) + lu(self.pct / 100.0 * to_px(base) as f32) }
    }
}

/// `width`, `min-width`, `flex-basis`, …
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Length {
    /// `auto`, or `none` for the maximum sizes.
    #[default]
    Auto,
    Len(LenPct),
    /// `clamp()` where percentages meet lengths.
    Clamp(LenPct, LenPct, LenPct),
    MinContent,
    MaxContent,
    FitContent,
    /// `stretch`, `-webkit-fill-available`.
    Stretch,
}

impl Length {
    pub fn is_auto(self) -> bool {
        self == Self::Auto
    }

    /// A length or percentage resolved against `base`.
    pub fn resolve(self, base: Option<Lu>) -> Option<Lu> {
        match self {
            Self::Len(l) => l.resolve(base),
            Self::Clamp(low, value, high) => base.map(|b| value.of(b).min(high.of(b)).max(low.of(b))),
            _ => None,
        }
    }

    fn parse(v: &str) -> Self {
        match v {
            "min-content" => Self::MinContent,
            "max-content" => Self::MaxContent,
            "fit-content" => Self::FitContent,
            "stretch" | "-webkit-fill-available" => Self::Stretch,
            _ if v.starts_with("clamp(") => {
                let args = split_top(v.trim_start_matches("clamp(").trim_end_matches(')'), b',');
                let mut args = args.iter().map(|a| len_pct(a.trim()).map(|(px, pct)| LenPct { px, pct }));
                match (args.next().flatten(), args.next().flatten(), args.next().flatten()) {
                    (Some(low), Some(value), Some(high)) => Self::Clamp(low, value, high),
                    _ => Self::Auto,
                }
            }
            _ => len_pct(v).map_or(Self::Auto, |(px, pct)| Self::Len(LenPct { px, pct })),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Display {
    None,
    Contents,
    Inline,
    InlineBlock,
    #[default]
    Block,
    ListItem,
    FlowRoot,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    Table,
    InlineTable,
    Caption,
    ColumnGroup,
    Column,
    RowGroup,
    Row,
    Cell,
    /// `inline math`.
    Math,
    /// `block math`.
    BlockMath,
}

impl Display {
    pub fn parse(v: &str) -> Self {
        match v {
            "none" => Self::None,
            "contents" => Self::Contents,
            "inline" => Self::Inline,
            "inline-block" => Self::InlineBlock,
            "list-item" => Self::ListItem,
            "flow-root" => Self::FlowRoot,
            "flex" | "-webkit-flex" => Self::Flex,
            "inline-flex" => Self::InlineFlex,
            "grid" => Self::Grid,
            "inline-grid" => Self::InlineGrid,
            "table" => Self::Table,
            "inline-table" => Self::InlineTable,
            "table-caption" => Self::Caption,
            "table-column-group" => Self::ColumnGroup,
            "table-column" => Self::Column,
            "table-row-group" | "table-header-group" | "table-footer-group" => Self::RowGroup,
            "table-row" => Self::Row,
            "table-cell" => Self::Cell,
            "math" | "inline math" => Self::Math,
            "block math" => Self::BlockMath,
            _ => Self::Block,
        }
    }

    pub fn is_inline_level(self) -> bool {
        matches!(self, Self::Inline | Self::InlineBlock | Self::InlineFlex | Self::InlineGrid | Self::InlineTable | Self::Math)
    }

    pub fn is_math(self) -> bool {
        matches!(self, Self::Math | Self::BlockMath)
    }

    pub fn is_flex(self) -> bool {
        matches!(self, Self::Flex | Self::InlineFlex)
    }

    pub fn is_grid(self) -> bool {
        matches!(self, Self::Grid | Self::InlineGrid)
    }

    pub fn is_table(self) -> bool {
        matches!(self, Self::Table | Self::InlineTable)
    }

    /// Row groups, rows, cells, columns and captions: boxes only a table can lay out.
    pub fn is_table_part(self) -> bool {
        matches!(self, Self::Caption | Self::ColumnGroup | Self::Column | Self::RowGroup | Self::Row | Self::Cell)
    }

    /// A block container: holds block-level boxes or lines.
    pub fn is_block_container(self) -> bool {
        matches!(self, Self::Block | Self::ListItem | Self::FlowRoot | Self::InlineBlock | Self::Cell | Self::Caption)
    }

    /// What a flex or grid item, a float or an absolutely positioned box computes to.
    pub fn blockified(v: &str) -> &str {
        match v {
            "inline" | "inline-block" | "table-row-group" | "table-header-group" | "table-footer-group" | "table-row"
            | "table-cell" | "table-column" | "table-column-group" | "table-caption" => "block",
            "inline-flex" => "flex",
            "inline-grid" => "grid",
            "inline-table" => "table",
            "math" | "inline math" => "block math",
            other => other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Position {
    #[default]
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Float {
    #[default]
    None,
    Left,
    Right,
}

/// How inline and block direction map to the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Flow {
    #[default]
    Horizontal,
    VerticalRl,
    VerticalLr,
}

impl Flow {
    pub fn is_vertical(self) -> bool {
        self != Self::Horizontal
    }

    pub fn of(s: &Style) -> Self {
        match s.get("writing-mode") {
            "vertical-rl" | "tb-rl" | "tb" | "sideways-rl" => Self::VerticalRl,
            "vertical-lr" | "sideways-lr" => Self::VerticalLr,
            _ => Self::Horizontal,
        }
    }
}

/// Alignment keywords shared by the `*-content`, `*-items` and `*-self` properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    Auto,
    #[default]
    Normal,
    Stretch,
    Start,
    End,
    FlexStart,
    FlexEnd,
    SelfStart,
    SelfEnd,
    Left,
    Right,
    Center,
    Baseline,
    LastBaseline,
    Between,
    Around,
    Evenly,
}

impl Align {
    /// The keyword, and whether it is `safe` (no overflow at the start side).
    fn parse(v: &str) -> (Self, bool) {
        let safe = v.starts_with("safe ");
        let v = v.trim_start_matches("safe ").trim_start_matches("unsafe ").trim_start_matches("legacy ");
        let a = match v {
            "auto" => Self::Auto,
            "stretch" => Self::Stretch,
            "start" => Self::Start,
            "end" => Self::End,
            "flex-start" => Self::FlexStart,
            "flex-end" => Self::FlexEnd,
            "self-start" => Self::SelfStart,
            "self-end" => Self::SelfEnd,
            "left" => Self::Left,
            "right" => Self::Right,
            "center" => Self::Center,
            "baseline" | "first baseline" => Self::Baseline,
            "last baseline" => Self::LastBaseline,
            "space-between" => Self::Between,
            "space-around" => Self::Around,
            "space-evenly" => Self::Evenly,
            _ => Self::Normal,
        };
        (a, safe)
    }

    pub fn is_stretch(self) -> bool {
        matches!(self, Self::Normal | Self::Stretch)
    }
}

/// An alignment value with its overflow keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Alignment {
    pub to: Align,
    pub safe: bool,
}

impl Alignment {
    fn of(s: &Style, prop: &str) -> Self {
        let (to, safe) = Align::parse(s.get(prop));
        Self { to, safe }
    }

    /// `align-self: auto` takes the container's `align-items`.
    pub fn or(self, items: Self) -> Self {
        if self.to == Align::Auto { items } else { self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FlexDirection {
    pub column: bool,
    pub reverse: bool,
}

/// Four sides, clockwise from the top.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sides<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

impl<T: Copy> Sides<T> {
    fn of(s: &Style, flow: Flow, props: [&str; 4], read: impl Fn(&Style, &str) -> T) -> Self {
        let [top, right, bottom, left] = props.map(|p| read(s, p));
        match flow {
            Flow::Horizontal => Self { top, right, bottom, left },
            Flow::VerticalRl => Self { top: right, right: bottom, bottom: left, left: top },
            Flow::VerticalLr => Self { top: left, right: bottom, bottom: right, left: top },
        }
    }
}

/// Used widths of four sides.
pub type Edges = Sides<Lu>;

impl Edges {
    pub fn h(&self) -> Lu {
        self.left + self.right
    }
    pub fn v(&self) -> Lu {
        self.top + self.bottom
    }
    pub fn plus(&self, o: &Self) -> Self {
        Self { top: self.top + o.top, right: self.right + o.right, bottom: self.bottom + o.bottom, left: self.left + o.left }
    }
}

/// `margin` and `inset` values: `None` is `auto`.
pub type AutoSides = Sides<Option<LenPct>>;

#[derive(Debug, Clone, Default)]
pub struct BoxStyle {
    pub display: Display,
    /// Inline-level before it was blockified.
    pub was_inline: bool,
    pub position: Position,
    pub float: Float,
    /// `clear`: left floats, right floats.
    pub clear: (bool, bool),
    /// Axes of the lengths here: the flow of the box's container.
    pub outer: Flow,
    /// The box's own flow, in which its contents are laid out.
    pub flow: Flow,
    pub rtl: bool,
    pub border_box: bool,
    pub width: Length,
    pub height: Length,
    pub min_width: Length,
    pub min_height: Length,
    pub max_width: Length,
    pub max_height: Length,
    /// `aspect-ratio`: width / height, and whether `auto` prefers a natural ratio.
    pub ratio: Option<(f32, bool)>,
    pub margin: AutoSides,
    pub padding: Sides<LenPct>,
    pub border: Edges,
    pub inset: AutoSides,
    /// Overflow other than `visible` in the inline and block direction of the container.
    pub clips: (bool, bool),
    /// `overflow` that makes a scroll container (not `clip`).
    pub scrolls: bool,
    /// Establishes a containing block for absolutely positioned descendants.
    pub contains_abs: bool,
    pub contains_fixed: bool,
    pub order: i32,
    pub flex_direction: FlexDirection,
    pub flex_wrap: bool,
    pub wrap_reverse: bool,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Option<Length>,
    pub align_items: Alignment,
    pub align_self: Alignment,
    pub align_content: Alignment,
    pub justify_content: Alignment,
    pub justify_items: Alignment,
    pub justify_self: Alignment,
    /// Between items of a line / between lines; percentages of the content box.
    pub column_gap: Option<LenPct>,
    pub row_gap: Option<LenPct>,
    /// `column-count` and `column-width`.
    pub columns: Option<(Option<u16>, Option<f32>)>,
    /// `white-space` that collapses spaces, keeps line breaks, forbids wrapping.
    pub collapse_spaces: bool,
    pub keep_newlines: bool,
    pub nowrap: bool,
    pub line_clamp: Option<u32>,
}

impl BoxStyle {
    #[allow(clippy::float_cmp)] // compared with exact defaults
    pub fn new(s: &Style, outer: Flow) -> Self {
        let len = |p: &str| Length::parse(s.get(p));
        let lp = |v: &str| len_pct(v).map(|(px, pct)| LenPct { px, pct });
        let num = |p: &str, d: f32| s.get(p).parse::<f32>().ok().filter(|n| n.is_finite()).unwrap_or(d);
        let swap = outer.is_vertical();
        let pair = |a: &str, b: &str| if swap { (len(b), len(a)) } else { (len(a), len(b)) };
        let (width, height) = pair("width", "height");
        let (min_width, min_height) = pair("min-width", "min-height");
        let (max_width, max_height) = pair("max-width", "max-height");
        let position = match s.get("position") {
            "relative" => Position::Relative,
            "absolute" => Position::Absolute,
            "fixed" => Position::Fixed,
            "sticky" | "-webkit-sticky" => Position::Sticky,
            _ => Position::Static,
        };
        let not = |p: &str, none: &str| !matches!(s.get(p), v if v == none || v.is_empty());
        let transformed = not("transform", "none")
            || not("translate", "none")
            || not("rotate", "none")
            || not("scale", "none")
            || not("filter", "none")
            || not("backdrop-filter", "none")
            || not("perspective", "none")
            || matches!(s.get("contain"), "layout" | "paint" | "strict" | "content")
            || s.get("will-change").contains("transform");
        let clip = |p: &str| s.get(p) != "visible";
        let (cx, cy) = (clip("overflow-x"), clip("overflow-y"));
        let ws = s.get("white-space");
        let ratio = {
            let v = s.get("aspect-ratio");
            let auto = split_ws(v).contains(&"auto");
            let text = v.replace("auto", "");
            let mut parts = text.split('/').map(|x| x.trim().parse::<f32>().ok());
            let (a, b) = (parts.next().flatten(), parts.next().map_or(Some(1.0), |x| x));
            a.zip(b).filter(|(a, b)| *a > 0.0 && *b > 0.0).map(|(a, b)| (if swap { b / a } else { a / b }, auto))
        };
        let direction = s.get("flex-direction");
        let display = Display::parse(s.display());
        let clamp = s.get("-webkit-line-clamp").parse::<u32>().ok().filter(|_| s.display().ends_with("-webkit-box") || s.get("line-clamp") != "none");
        let columns = {
            let count = s.get("column-count").parse::<u16>().ok().filter(|&n| n > 0);
            let width = s.px("column-width");
            (count.is_some() || width.is_some()).then_some((count, width))
        };
        Self {
            display,
            was_inline: display.is_inline_level(),
            position,
            float: match s.get("float") {
                "left" | "inline-start" => Float::Left,
                "right" | "inline-end" => Float::Right,
                _ => Float::None,
            },
            clear: match s.get("clear") {
                "left" | "inline-start" => (true, false),
                "right" | "inline-end" => (false, true),
                "both" => (true, true),
                _ => (false, false),
            },
            outer,
            flow: Flow::of(s),
            rtl: s.get("direction") == "rtl",
            border_box: s.get("box-sizing") == "border-box",
            width,
            height,
            min_width,
            min_height,
            max_width,
            max_height,
            ratio,
            margin: Sides::of(s, outer, ["margin-top", "margin-right", "margin-bottom", "margin-left"], |s, p| lp(s.get(p))),
            padding: Sides::of(s, outer, ["padding-top", "padding-right", "padding-bottom", "padding-left"], |s, p| {
                lp(s.get(p)).unwrap_or_default()
            }),
            border: Sides::of(
                s,
                outer,
                ["border-top-width", "border-right-width", "border-bottom-width", "border-left-width"],
                |s, p| lu(s.px(p).unwrap_or(0.0)),
            ),
            inset: Sides::of(s, outer, ["top", "right", "bottom", "left"], |s, p| lp(s.get(p))),
            clips: if swap { (cy, cx) } else { (cx, cy) },
            scrolls: ["overflow-x", "overflow-y"].iter().any(|p| !matches!(s.get(p), "visible" | "clip")),
            contains_abs: position != Position::Static || transformed,
            contains_fixed: transformed,
            order: s.get("order").parse().unwrap_or(0),
            flex_direction: FlexDirection { column: direction.starts_with("column"), reverse: direction.ends_with("reverse") },
            flex_wrap: s.get("flex-wrap") != "nowrap",
            wrap_reverse: s.get("flex-wrap") == "wrap-reverse",
            flex_grow: num("flex-grow", 0.0).max(0.0),
            flex_shrink: num("flex-shrink", 1.0).max(0.0),
            // `None` is `content`.
            flex_basis: match s.get("flex-basis") {
                "content" => None,
                v => Some(Length::parse(v)),
            },
            align_items: Alignment::of(s, "align-items"),
            align_self: Alignment::of(s, "align-self"),
            align_content: Alignment::of(s, "align-content"),
            justify_content: Alignment::of(s, "justify-content"),
            justify_items: Alignment::of(s, "justify-items"),
            justify_self: Alignment::of(s, "justify-self"),
            column_gap: lp(s.get("column-gap")),
            row_gap: lp(s.get("row-gap")),
            columns,
            collapse_spaces: matches!(ws, "normal" | "nowrap" | "pre-line" | ""),
            keep_newlines: matches!(ws, "pre" | "pre-wrap" | "pre-line" | "break-spaces"),
            nowrap: matches!(ws, "nowrap" | "pre"),
            line_clamp: clamp,
        }
    }

    pub fn is_abs(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }

    pub fn is_floating(&self) -> bool {
        self.float != Float::None && !self.is_abs()
    }

    /// Neither absolutely positioned nor floating.
    pub fn in_flow(&self) -> bool {
        !self.is_abs() && self.float == Float::None
    }

    pub fn orthogonal(&self) -> bool {
        self.outer.is_vertical() != self.flow.is_vertical()
    }

    pub fn padding_px(&self, cb_w: Lu) -> Edges {
        let p = &self.padding;
        Edges { top: p.top.of(cb_w).max(0), right: p.right.of(cb_w).max(0), bottom: p.bottom.of(cb_w).max(0), left: p.left.of(cb_w).max(0) }
    }

    /// Used margins (`auto` as 0).
    pub fn margin_px(&self, cb_w: Lu) -> Edges {
        let m = |v: Option<LenPct>| v.map_or(0, |v| v.of(cb_w));
        Edges { top: m(self.margin.top), right: m(self.margin.right), bottom: m(self.margin.bottom), left: m(self.margin.left) }
    }

    /// Padding and border.
    pub fn frame(&self, cb_w: Lu) -> Edges {
        self.padding_px(cb_w).plus(&self.border)
    }

    /// The gap between columns / rows of `size` (percentages of the content box).
    pub fn gaps(&self, w: Lu, h: Option<Lu>) -> (Lu, Lu) {
        let g = |v: Option<LenPct>, base: Option<Lu>| v.and_then(|v| v.resolve(base)).unwrap_or(0).max(0);
        (g(self.column_gap, Some(w)), g(self.row_gap, h))
    }
}
