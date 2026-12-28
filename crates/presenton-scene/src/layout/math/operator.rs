//! `<mo>`: its properties, which elements count as operators, and operators drawn large.

use read_fonts::tables::math::{MathConstant, StretchAxis};

use super::super::engine::{Engine, LU_MAX, Lu, lu, to_px};
use super::super::sizing::{Contents, Inner};
use super::super::text;
use super::metrics::Metrics;
use super::operators::{self, Form};
use super::{Marks, contents, display_style, is_anonymous, length, single, stretch, text_of};

/// What stretchy operators in a box have to cover, if anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stretch {
    #[default]
    None,
    Block { ascent: Lu, descent: Lu },
    Inline(Lu),
}

/// Properties of an operator, or of the core of an embellished one.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)] // the operator properties of the specification
pub struct Operator {
    pub stretchy: bool,
    pub symmetric: bool,
    pub large: bool,
    pub movable_limits: bool,
    pub vertical: bool,
    pub lspace: Lu,
    pub rspace: Lu,
}

/// Properties of the `<mo>` element `i`.
pub fn of(e: &mut Engine<'_>, i: usize) -> Option<Operator> {
    let el = e.math_element(i).filter(|el| el.tag == "mo")?;
    let text = text_of(e, i).unwrap_or_default();
    let explicit = match el.attr("form").map(str::to_ascii_lowercase).as_deref() {
        Some("prefix") => Some(Form::Prefix),
        Some("infix") => Some(Form::Infix),
        Some("postfix") => Some(Form::Postfix),
        _ => None,
    };
    let form = explicit.unwrap_or_else(|| {
        let parent = e.dom.nodes[i].parent;
        let siblings: Vec<usize> = parent.map(|p| e.dom.element_children(p).collect()).unwrap_or_default();
        match (siblings.first() == Some(&i), siblings.last() == Some(&i)) {
            (true, false) => Form::Prefix,
            (false, true) => Form::Postfix,
            _ => Form::Infix,
        }
    });
    let d = operators::defaults(&text, form, explicit.is_some());
    let flag = |name: &str, default: bool| match el.attr(name) {
        Some(v) if v.eq_ignore_ascii_case("true") => true,
        Some(v) if v.eq_ignore_ascii_case("false") => false,
        _ => default,
    };
    let (stretchy, symmetric) = (flag("stretchy", d.stretchy), flag("symmetric", d.symmetric));
    let (large, movable_limits) = (flag("largeop", d.large), flag("movablelimits", d.movable_limits));
    let size = e.styles[i].as_ref().map_or(0.0, |s| s.font_size);
    let mut spaces = [("lspace", d.lspace), ("rspace", d.rspace)].map(|(name, units)| {
        let default = lu((f64::from(units) / 18.0 * f64::from(size.round())) as f32);
        length(e, i, name, default).unwrap_or(default).max(0)
    });
    if e.styles[i].is_none() {
        spaces = [0, 0];
    }
    Some(Operator { stretchy, symmetric, large, movable_limits, vertical: operators::is_vertical(single(&text)), lspace: spaces[0], rspace: spaces[1] })
}

/// Elements that only group their children.
fn groups(e: &Engine<'_>, i: usize) -> bool {
    match e.math_element(i) {
        Some(el) => !matches!(
            el.tag.as_str(),
            "mi" | "mo" | "mn" | "ms" | "mtext" | "mspace" | "msub" | "msup" | "msubsup" | "munder" | "mover" | "munderover"
                | "mmultiscripts" | "mfrac" | "msqrt" | "mroot" | "mtable" | "mtr" | "mtd" | "annotation" | "annotation-xml"
        ),
        None => is_anonymous(e, i),
    }
}

fn is_space_like(e: &Engine<'_>, i: usize) -> bool {
    let tag = e.math_element(i).map(|el| el.tag.as_str());
    matches!(tag, Some("mtext" | "mspace")) || groups(e, i) && e.math_children(i).into_iter().all(|c| is_space_like(e, c))
}

/// The `<mo>` that makes `i` an (embellished) operator.
fn core_element(e: &Engine<'_>, i: usize) -> Option<usize> {
    match e.math_element(i).map(|el| el.tag.as_str()) {
        Some("mo") => return Some(i),
        Some("msub" | "msup" | "msubsup" | "munder" | "mover" | "munderover" | "mmultiscripts" | "mfrac") => {
            return core_element(e, *e.math_children(i).first()?);
        }
        _ if !groups(e, i) => return None,
        _ => {}
    }
    let mut core = None;
    for c in e.math_children(i) {
        if !is_space_like(e, c) {
            if core.is_some() {
                return None;
            }
            core = Some(core_element(e, c)?);
        }
    }
    core
}

/// Properties of the operator `i` is as a whole.
pub fn core(e: &mut Engine<'_>, i: usize) -> Option<Operator> {
    let mo = core_element(e, i)?;
    of(e, mo)
}

/// Width of a glyph that stretches vertically: of the widest of its forms.
pub fn vertical_width(e: &Engine<'_>, m: &Metrics, c: char) -> Lu {
    let Some((font, glyph)) = m.font(e).zip(m.glyph(e, c)) else { return 0 };
    let forms = stretch::forms(font, glyph, StretchAxis::Vertical);
    forms.into_iter().chain([glyph]).map(|g| lu(stretch::advance(font, g, m.size))).max().unwrap_or(0)
}

fn large_size(e: &Engine<'_>, m: &Metrics) -> f32 {
    to_px(m.length(e, MathConstant::DisplayOperatorMinHeight, 0.0)) as f32
}

/// Content width of an operator that may be stretched.
pub fn width(e: &mut Engine<'_>, i: usize, c: char) -> Lu {
    let m = Metrics::of(e, i);
    let Some(o) = of(e, i) else { return 0 };
    let (axis, target) = match (o.stretchy, o.vertical) {
        (true, true) => return vertical_width(e, &m, c),
        (true, false) => (StretchAxis::Horizontal, 0.0),
        (false, _) => (StretchAxis::Vertical, large_size(e, &m)),
    };
    stretch::shape(e, &m, c, axis, target).map_or(0, |s| lu(s.advance))
}

/// Ascent and descent a vertical operator aims for, within its `minsize` and `maxsize`.
fn target(e: &mut Engine<'_>, i: usize, m: &Metrics, c: char, o: Operator, ascent: Lu, descent: Lu) -> (Lu, Lu) {
    let axis = m.axis(e);
    let (mut ascent, mut descent) = (ascent, descent);
    if o.symmetric {
        let half = (ascent - axis).max(descent + axis);
        (ascent, descent) = (half + axis, half - axis);
    }
    let glyph = m.font(e).zip(m.glyph(e, c)).and_then(|(font, g)| stretch::bounds(font.data(), g, m.size));
    let natural = glyph.map_or(0, |b| lu(b.top - b.bottom));
    let min = length(e, i, "minsize", natural).unwrap_or(natural).max(0);
    let max = length(e, i, "maxsize", natural).unwrap_or(LU_MAX).max(min);
    let size = ascent + descent;
    let scaled = |to: Lu| {
        let ascent = (ascent - axis).max(0) * to / size + axis;
        (ascent, to - ascent)
    };
    if size <= 0 {
        (min / 2 + axis, min - (min / 2 + axis))
    } else if size < min {
        scaled(min)
    } else if size > max {
        scaled(max)
    } else {
        (ascent, descent)
    }
}

/// Lay out an operator whose glyph may be stretched or large.
pub fn layout(e: &mut Engine<'_>, i: usize, c: char, inner: &Inner, wanted: Stretch) -> Contents {
    // Its text keeps a place at the top of the box, but what shows is the glyph.
    let w = text::ifc_intrinsic(e, i).1;
    text::layout_ifc(e, i, &Inner { w, ..*inner });
    let Some(o) = of(e, i) else { return Contents::default() };
    let m = Metrics::of(e, i);
    let mut aim = (0, 0);
    let (axis, size) = match (o.stretchy, o.vertical, wanted) {
        (true, true, Stretch::Block { ascent, descent }) => {
            aim = target(e, i, &m, c, o, ascent, descent);
            (StretchAxis::Vertical, to_px(aim.0 + aim.1) as f32)
        }
        (true, false, Stretch::Inline(width)) => (StretchAxis::Horizontal, to_px(width) as f32),
        (true, vertical, _) => (if vertical { StretchAxis::Vertical } else { StretchAxis::Horizontal }, 0.0),
        (false, vertical, _) => (if vertical { StretchAxis::Vertical } else { StretchAxis::Horizontal }, large_size(e, &m)),
    };
    let Some(shape) = stretch::shape(e, &m, c, axis, size) else { return Contents::default() };
    let whole = |v: f32| (f64::from(v) * 64.0).floor() as Lu;
    let (ascent, descent) = (whole(shape.ascent), whole(shape.descent));
    let shift = if o.stretchy && o.vertical {
        ((ascent - descent) - (aim.0 - aim.1)) / 2
    } else if o.large && o.symmetric {
        ((ascent - descent) - 2 * m.axis(e)) / 2
    } else {
        0
    };
    let x = (inner.w - lu(shape.advance)) / 2;
    let glyphs = shape.at(inner.origin.0 + x, inner.origin.1 + ascent);
    e.math_marks.insert(i, Marks { glyphs, italic: lu(shape.italic), ..Marks::default() });
    debug_assert!(o.stretchy || display_style(e, i));
    contents(inner, ascent - shift, descent + shift)
}
