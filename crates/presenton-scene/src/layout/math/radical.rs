//! `<msqrt>` and `<mroot>`: the root sign, the line over its contents, and the degree.

use read_fonts::tables::math::{MathConstant as C, StretchAxis};

use super::super::engine::{Engine, Lu, lu, to_px};
use super::super::sizing::{Contents, Inner};
use super::metrics::Metrics;
use super::{Marks, Stretch, child, contents, display_style, operator, put, stretch};

pub const SURD: char = '\u{221a}';

/// Space before and after the degree.
fn kerns(e: &Engine<'_>, m: &Metrics) -> (Lu, Lu) {
    let unit = m.whole() as f32 / 18.0;
    (m.length(e, C::RadicalKernBeforeDegree, 5.0 * unit), m.length(e, C::RadicalKernAfterDegree, -10.0 * unit))
}

pub fn layout(e: &mut Engine<'_>, i: usize, inner: &Inner) -> Contents {
    let kids = e.math_children(i);
    let base = kids.first().map(|&c| child(e, c, inner, Stretch::None));
    let has_index = e.math_element(i).is_some_and(|el| el.tag == "mroot");
    let index = kids.get(1).filter(|_| has_index).map(|&c| child(e, c, inner, Stretch::None));
    let b = base.unwrap_or_default();
    let m = Metrics::of(e, i);
    let rule = m.length(e, C::RadicalRuleThickness, m.rule);
    let gap = if display_style(e, i) {
        m.length(e, C::RadicalDisplayStyleVerticalGap, m.rule + m.x_height / 4.0)
    } else {
        m.length(e, C::RadicalVerticalGap, 5.0 * m.rule / 4.0)
    };
    let above = m.length(e, C::RadicalExtraAscender, to_px(rule) as f32);
    let raise = lu(m.constant(e, C::RadicalDegreeBottomRaisePercent, 0.6));

    // Where the sign starts: behind the degree, which hangs over it.
    let lead = index.map_or((0, 0), |x| {
        let (before, after) = kerns(e, &m);
        (before.max(0), after.max(-x.w))
    });
    let sign_x = index.map_or(0, |x| x.w) + lead.0 + lead.1;
    let target = to_px(b.ascent + b.descent + gap + rule) as f32;
    let surd = stretch::shape(e, &m, SURD, StretchAxis::Vertical, target);
    let sign_h = surd.as_ref().map_or(0, |s| lu(s.ascent + s.descent));
    let advance = surd.as_ref().map_or(0, |s| lu(s.advance));

    let radical = b.ascent + gap + rule + above;
    let mut ascent = radical;
    let mut descent = b.descent.max(sign_h + above - ascent);
    // `LayoutUnit` product.
    let bottom = raise * sign_h / 64;
    if let Some(x) = index {
        ascent = ascent.max(bottom + x.h - descent);
        descent = descent.max(descent - bottom + x.h);
    }
    if let Some(base) = &base {
        put(e, base, inner, sign_x + advance, ascent - base.ascent);
    }
    if let Some(x) = &index {
        put(e, x, inner, lead.0, ascent + descent - bottom - x.h);
    }
    if let Some(surd) = surd {
        marks(e, i, inner, &surd, sign_x, ascent - gap - b.ascent, (rule > 0).then_some([sign_x + advance, ascent - gap - b.ascent, b.w, rule]));
    }
    contents(inner, ascent, descent)
}

fn marks(e: &mut Engine<'_>, i: usize, inner: &Inner, surd: &stretch::Shape, x: Lu, top: Lu, bar: Option<[Lu; 4]>) {
    let (ox, oy) = inner.origin;
    let glyphs = surd.at(ox + x, oy + top + lu(surd.ascent));
    let bar = bar.map(|[x, y, w, h]| [ox + x, oy + y, w, h]);
    e.math_marks.insert(i, Marks { bar, glyphs, ..Marks::default() });
}

pub fn intrinsic(e: &mut Engine<'_>, i: usize) -> (Lu, Lu) {
    let kids = e.math_children(i);
    let m = Metrics::of(e, i);
    let has_index = e.math_element(i).is_some_and(|el| el.tag == "mroot");
    let (mut min, mut max) = kids.first().map_or((0, 0), |&c| e.outer_widths(c));
    if let Some(&c) = kids.get(1).filter(|_| has_index) {
        let (before, after) = kerns(e, &m);
        let (a, b) = e.outer_widths(c);
        min += before.max(0) + a + after.max(-a);
        max += before.max(0) + b + after.max(-b);
    }
    let sign = operator::vertical_width(e, &m, SURD);
    (min + sign, max + sign)
}

