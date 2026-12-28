//! `<mfrac>`: two boxes above each other, with a bar or without.

use read_fonts::tables::math::MathConstant as C;

use super::super::engine::{Engine, lu};
use super::super::sizing::{Contents, Inner};
use super::metrics::Metrics;
use super::{Marks, Stretch, child, contents, display_style, length, put};

pub fn layout(e: &mut Engine<'_>, i: usize, inner: &Inner) -> Contents {
    let kids = e.math_children(i);
    let (Some(&top), Some(&bottom)) = (kids.first(), kids.get(1)) else { return Contents::default() };
    let (num, den) = (child(e, top, inner, Stretch::None), child(e, bottom, inner, Stretch::None));
    let m = Metrics::of(e, i);
    let default = m.length(e, C::FractionRuleThickness, m.rule);
    let thickness = length(e, i, "linethickness", default).unwrap_or(default).max(0);
    let axis = m.axis(e);
    let display = display_style(e, i);
    let pick = |a, b| if display { a } else { b };
    // Distances of the two baselines from the fraction's.
    let (up, down) = if thickness == 0 {
        let gap = m.length(e, pick(C::StackDisplayStyleGapMin, C::StackGapMin), if display { 7.0 } else { 3.0 } * m.rule);
        let up = m.length(e, pick(C::StackTopDisplayStyleShiftUp, C::StackTopShiftUp), 0.0);
        let down = m.length(e, pick(C::StackBottomDisplayStyleShiftDown, C::StackBottomShiftDown), 0.0);
        let missing = (gap - (down - den.ascent + up - num.descent)).max(0);
        (up + missing / 2, down + missing - missing / 2)
    } else {
        let above = m.length(e, pick(C::FractionNumDisplayStyleGapMin, C::FractionNumeratorGapMin), if display { 3.0 } else { 1.0 } * m.rule);
        let below = lu(m.constant(e, pick(C::FractionDenomDisplayStyleGapMin, C::FractionDenominatorGapMin), super::super::engine::to_px(above) as f32));
        let up = m.length(e, pick(C::FractionNumeratorDisplayStyleShiftUp, C::FractionNumeratorShiftUp), 0.0);
        let down = m.length(e, pick(C::FractionDenominatorDisplayStyleShiftDown, C::FractionDenominatorShiftDown), 0.0);
        (up.max(axis + thickness / 2 + above + num.descent), down.max(thickness / 2 + below + den.ascent - axis))
    };
    let ascent = (up + num.ascent).max(den.ascent - down).max(0);
    let descent = (num.descent - up).max(down + den.descent).max(0);
    put(e, &num, inner, (inner.w - num.w) / 2, ascent - up - num.ascent);
    put(e, &den, inner, (inner.w - den.w) / 2, ascent + down - den.ascent);
    if thickness > 0 {
        let bar = [inner.origin.0, inner.origin.1 + ascent - axis, inner.w, thickness];
        e.math_marks.insert(i, Marks { bar: Some(bar), ..Marks::default() });
    }
    contents(inner, ascent, descent)
}
