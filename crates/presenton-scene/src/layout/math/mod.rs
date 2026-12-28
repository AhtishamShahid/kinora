//! Formulas: [MathML Core](https://w3c.github.io/mathml-core/) as Chromium lays it out. LaTeX
//! arrives here as KaTeX's MathML, so these boxes are all the maths there is on a slide.
//!
//! [`rules`] gives the elements their styles and [`super::boxes`] their boxes; each kind of box
//! then has a layout of its own. Fonts made for mathematics bring measurements and stretched
//! glyphs in their MATH table ([`metrics`], [`stretch`]); others get the fallbacks of the
//! specification. Bars and stretched glyphs are not text: layout leaves them in [`Marks`].

mod fraction;
mod metrics;
mod operator;
mod operators;
mod radical;
mod row;
mod rules;
mod scripts;
mod stretch;
mod token;
mod under_over;
mod verified;

pub use presenton_export::math::italic;
pub use metrics::{script_scale, script_sizes};
pub use operator::Stretch;
pub use rules::declarations;

use presenton_export::snapshot::{MathMarks, Rect};

use super::boxes::Role;
use super::dom::{Element, Namespace, NodeData};
use super::engine::{Engine, Gap, Lu, to_px};
use super::sizing::{Avail, Cb, Contents, Inner, Laid};
use metrics::Metrics;

/// What a formula's box shows besides the text in it, from its border box.
#[derive(Debug, Clone, Default)]
pub struct Marks {
    /// Fraction bar or line over a root: x, y, width, height before it snaps to pixels.
    pub bar: Option<[Lu; 4]>,
    /// Glyphs of the first font: id, and position on the baseline.
    pub glyphs: Vec<(u32, Lu, Lu)>,
    /// Start of the baseline of text without a width.
    pub accent: Option<(Lu, Lu)>,
    /// How far a slanted operator leans out.
    pub italic: Lu,
}

/// The marks of element `i`, for the snapshot.
pub fn marks(e: &Engine<'_>, i: usize) -> Option<MathMarks> {
    let m = e.math_marks.get(&i).filter(|m| m.bar.is_some() || m.accent.is_some() || !m.glyphs.is_empty())?;
    let symbol = if m.glyphs.is_empty() && m.accent.is_none() {
        String::new()
    } else if e.dom.element(i).is_some_and(|el| is_token(el)) {
        e.dom.own_text(i)
    } else {
        radical::SURD.to_string()
    };
    Some(MathMarks {
        bar: m.bar.map(|[x, y, w, h]| Rect { x: to_px(x), y: to_px(y), w: to_px(w), h: to_px(h) }),
        accent: m.accent.map(|(x, y)| (to_px(x), to_px(y))),
        symbol,
        glyphs: m.glyphs.iter().map(|&(id, x, y)| (id, to_px(x), to_px(y))).collect(),
    })
}

/// Which children a script element has besides its base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    Below,
    Above,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Characters.
    Token,
    /// A character that may be stretched.
    Operator(char),
    /// Something else in a token: laid out as HTML.
    Flow,
    Space,
    Fraction,
    Radical,
    Padded,
    Scripts(Script),
    UnderOver(Script),
    Row,
}

fn is_token(el: &Element) -> bool {
    matches!(el.tag.as_str(), "mi" | "mo" | "mn" | "ms" | "mtext")
}

impl Engine<'_> {
    fn math_element(&self, i: usize) -> Option<&Element> {
        self.dom.element(i).filter(|el| el.ns == Namespace::MathMl)
    }

    /// Boxes in a formula: no text outside tokens, and one row for the contents of `<msqrt>`,
    /// `<mpadded>` and `<mtd>`. Whether that is all there is to arrange in `i`.
    pub(super) fn arrange_math(&mut self, i: usize) -> bool {
        let display = if self.has_box(i) { self.bs[i].display } else { return false };
        let Some(el) = self.math_element(i) else { return display.is_math() };
        let (token, one_row) = (is_token(el), matches!(el.tag.as_str(), "msqrt" | "mpadded" | "mtd"));
        let spans = el.tag == "mtd" && ["rowspan", "columnspan"].iter().any(|a| el.attr(a).is_some_and(|v| v.trim() != "1"));
        let is_math = el.tag == "math";
        let known = if is_math { verified::formula(self, i) } else { !token || verified::token(self, i) };
        let Some(el) = self.math_element(i) else { return display.is_math() };
        // Neither is something KaTeX writes.
        if !known || spans || el.tag == "mmultiscripts" || display.is_math() != !matches!(el.tag.as_str(), "mtable" | "mtr" | "mtd") {
            self.note_gap(i, Gap::Math);
        }
        if token {
            return false;
        }
        let mut kids = std::mem::take(&mut self.kids[i]);
        kids.retain(|&c| !self.is_text(c));
        for &c in &kids {
            if self.has_box(c) && (!self.bs[c].in_flow() || self.bs[c].margin_px(0) != super::boxstyle::Edges::default()) {
                self.note_gap(c, Gap::Math);
            }
        }
        if one_row && !kids.is_empty() {
            kids = vec![self.anonymous(i, "block math", kids)];
        }
        self.kids[i] = kids;
        display.is_math() || one_row
    }

    /// Children of a formula's box.
    fn math_children(&self, i: usize) -> Vec<usize> {
        self.kids[i].iter().copied().filter(|&c| self.has_box(c) && self.bs[c].in_flow()).collect()
    }
}

fn kind(e: &mut Engine<'_>, i: usize) -> Kind {
    let Some(el) = e.math_element(i) else { return Kind::Row };
    let tag = el.tag.as_str();
    let script = match tag {
        "msub" | "munder" => Script::Below,
        "msup" | "mover" => Script::Above,
        "msubsup" | "munderover" => Script::Both,
        "mi" | "mo" | "mn" | "ms" | "mtext" => return token_kind(e, i),
        "mspace" => return Kind::Space,
        "mpadded" => return Kind::Padded,
        "mfrac" => return if e.math_children(i).len() == 2 { Kind::Fraction } else { Kind::Row },
        "msqrt" => return Kind::Radical,
        "mroot" => return if e.math_children(i).len() == 2 { Kind::Radical } else { Kind::Row },
        _ => return Kind::Row,
    };
    let under_over = tag.starts_with("mu") || tag == "mover";
    let kids = e.math_children(i);
    if kids.len() != if script == Script::Both { 3 } else { 2 } {
        return Kind::Row;
    }
    // Limits of an operator in text move beside it.
    let beside = !display_style(e, i) && operator::core(e, kids[0]).is_some_and(|o| o.movable_limits);
    if under_over && !beside { Kind::UnderOver(script) } else { Kind::Scripts(script) }
}

fn token_kind(e: &mut Engine<'_>, i: usize) -> Kind {
    let Some(text) = text_of(e, i) else { return Kind::Flow };
    // White space alone makes no line.
    if e.kids[i].iter().all(|&c| e.whitespace_only(c, i)) {
        return Kind::Flow;
    }
    if let Some(o) = operator::of(e, i)
        && (o.stretchy || o.large && display_style(e, i))
        && let Some(c) = single(&text)
        && Metrics::of(e, i).glyph(e, c).is_some()
    {
        return Kind::Operator(c);
    }
    Kind::Token
}

/// The text of a token that holds nothing else.
fn text_of(e: &Engine<'_>, i: usize) -> Option<String> {
    let only_text = e.dom.nodes[i].children.iter().all(|&c| matches!(e.dom.nodes[c].data, NodeData::Text(_)));
    only_text.then(|| e.dom.own_text(i))
}

fn single(text: &str) -> Option<char> {
    let mut chars = text.chars();
    chars.next().filter(|_| chars.next().is_none())
}

fn display_style(e: &Engine<'_>, i: usize) -> bool {
    e.styles[i].as_ref().is_some_and(|s| s.get("math-style") == "normal")
}

/// Lay out the contents of a box of a formula.
pub fn layout(e: &mut Engine<'_>, i: usize, inner: &Inner, stretch: Stretch) -> Contents {
    e.math_marks.remove(&i);
    match kind(e, i) {
        Kind::Token => token::layout(e, i, inner),
        Kind::Operator(c) => operator::layout(e, i, c, inner, stretch),
        Kind::Flow => e.flow_contents(i, inner),
        Kind::Space => {
            let height = length(e, i, "height", 0).unwrap_or(0).max(0);
            Contents { first: Some(inner.origin.1 + height), ..Contents::default() }
        }
        Kind::Fraction => fraction::layout(e, i, inner),
        Kind::Radical => radical::layout(e, i, inner),
        Kind::Padded => padded(e, i, inner),
        Kind::Scripts(script) => scripts::layout(e, i, script, inner),
        Kind::UnderOver(script) => under_over::layout(e, i, script, inner, stretch),
        Kind::Row => row::layout(e, i, inner, stretch),
    }
}

/// (min-content, max-content) widths of the contents.
pub fn intrinsic(e: &mut Engine<'_>, i: usize) -> (Lu, Lu) {
    match kind(e, i) {
        Kind::Token => super::text::ifc_intrinsic(e, i),
        Kind::Operator(c) => {
            let w = operator::width(e, i, c);
            (w, w)
        }
        Kind::Flow => {
            if e.has_inline_content(i) { super::text::ifc_intrinsic(e, i) } else { e.block_widths(i) }
        }
        Kind::Space => (0, 0),
        Kind::Fraction | Kind::Padded | Kind::UnderOver(_) => widest(e, i),
        Kind::Radical => radical::intrinsic(e, i),
        Kind::Scripts(_) => scripts::intrinsic(e, i),
        Kind::Row => row::intrinsic(e, i),
    }
}

fn widest(e: &mut Engine<'_>, i: usize) -> (Lu, Lu) {
    e.math_children(i).into_iter().fold((0, 0), |(min, max), c| {
        let (a, b) = e.outer_widths(c);
        (min.max(a), max.max(b))
    })
}

/// A child that has been laid out: how far it reaches from its baseline.
#[derive(Debug, Clone, Copy, Default)]
struct Child {
    el: usize,
    w: Lu,
    h: Lu,
    ascent: Lu,
    descent: Lu,
}

impl Child {
    fn new(el: usize, laid: &Laid) -> Self {
        let ascent = laid.first.unwrap_or(laid.h);
        Self { el, w: laid.w, h: laid.h, ascent, descent: laid.h - ascent }
    }
}

fn space(inner: &Inner, stretch: Stretch) -> Avail {
    Avail { cb_w: inner.w, shrink: true, stretch, ..Avail::default() }
}

fn child(e: &mut Engine<'_>, el: usize, inner: &Inner, stretch: Stretch) -> Child {
    let laid = e.layout(el, space(inner, stretch));
    Child::new(el, &laid)
}

fn measured(e: &mut Engine<'_>, el: usize, inner: &Inner, stretch: Stretch) -> Child {
    let laid = e.measure(el, space(inner, stretch));
    Child::new(el, &laid)
}

/// Place a child from the corner of the content box.
fn put(e: &mut Engine<'_>, c: &Child, inner: &Inner, x: Lu, y: Lu) {
    e.place(c.el, inner.origin.0 + x, inner.origin.1 + y, Cb { w: inner.w, h: None });
}

/// Contents `ascent` above and `descent` below the baseline.
fn contents(inner: &Inner, ascent: Lu, descent: Lu) -> Contents {
    let baseline = Some(inner.origin.1 + ascent);
    Contents { h: ascent + descent, first: baseline, last: baseline, ..Contents::default() }
}

/// An attribute with a length, percentages of `base`.
fn length(e: &mut Engine<'_>, i: usize, name: &str, base: Lu) -> Option<Lu> {
    use super::engine::lu;
    let value = e.math_element(i)?.attr(name)?.trim().to_owned();
    let (number, unit) = rules::split(&value)?;
    if unit == "%" {
        return Some(lu(to_px(base) as f32 * number / 100.0));
    }
    let metrics = Metrics::of(e, i);
    let (font_size, vp) = (metrics.font_size, e.vp);
    let cx = super::style::LenCtx { font_size, root_font_size: 16.0, vw: vp.width, vh: vp.height, ch: 0.5, ex: metrics.x_height / font_size.max(f32::MIN_POSITIVE) };
    if unit.eq_ignore_ascii_case("ch") {
        e.note_gap(i, Gap::Math);
    }
    super::style::compute_length(&value, cx).and_then(|v| super::style::parse_px(&v)).map(lu)
}

/// `<mpadded>`: a row given another size and place.
fn padded(e: &mut Engine<'_>, i: usize, inner: &Inner) -> Contents {
    let content = e.math_children(i).first().map(|&c| child(e, c, inner, Stretch::None)).unwrap_or_default();
    let mut positive = |name: &str| {
        // Percentages are not lengths here.
        let percent = e.math_element(i).and_then(|el| el.attr(name)).is_some_and(|v| v.trim().ends_with('%'));
        length(e, i, name, 0).filter(|&v| !percent && v >= 0)
    };
    let (ascent, descent) = (positive("height").unwrap_or(content.ascent), positive("depth").unwrap_or(content.descent));
    let lspace = positive("lspace").unwrap_or(0);
    let voffset = length(e, i, "voffset", 0).unwrap_or(0);
    if content.el != 0 {
        put(e, &content, inner, lspace, ascent - content.ascent - voffset);
    }
    contents(inner, ascent, descent)
}

/// Where the baseline of a matrix is: its middle is on the axis of the formula.
pub fn table_baseline(e: &mut Engine<'_>, table: usize, height: Lu) -> Option<Lu> {
    e.math_element(table).filter(|el| el.tag == "mtable")?;
    Some(height / 2 + { let m = Metrics::of(e, table); m.axis(e) })
}

/// Boxes made for the contents of an element.
fn is_anonymous(e: &Engine<'_>, i: usize) -> bool {
    matches!(e.role[i], Role::Anonymous(_))
}
