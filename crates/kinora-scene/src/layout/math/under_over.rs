//! `<munder>`, `<mover>` and `<munderover>`: boxes centred below and above their base.

use read_fonts::tables::math::MathConstant as C;

use super::super::engine::{Engine, Lu};
use super::super::sizing::{Contents, Inner};
use super::metrics::Metrics;
use super::{Child, Script, Stretch, child, contents, measured, operator, put};

/// Distances around the base.
#[derive(Default)]
struct Gaps {
    /// Nothing asks for limits or stretching: the gaps of a bar, and room outside.
    bar: bool,
    under: Lu,
    over: Lu,
    under_shift: Lu,
    over_shift: Lu,
    below: Lu,
    above: Lu,
    accent_base: Lu,
}

impl Gaps {
    fn of(e: &Engine<'_>, m: &Metrics, base: Option<operator::Operator>) -> Self {
        let get = |which, fallback| m.length(e, which, fallback);
        match base {
            Some(o) if o.large => Self {
                under: get(C::LowerLimitGapMin, 0.0),
                over: get(C::UpperLimitGapMin, 0.0),
                under_shift: get(C::LowerLimitBaselineDropMin, 0.0),
                over_shift: get(C::UpperLimitBaselineRiseMin, 0.0),
                ..Self::default()
            },
            Some(o) if o.stretchy && !o.vertical => Self {
                under: get(C::StretchStackGapBelowMin, 0.0),
                over: get(C::StretchStackGapAboveMin, 0.0),
                under_shift: get(C::StretchStackBottomShiftDown, 0.0),
                over_shift: get(C::StretchStackTopShiftUp, 0.0),
                ..Self::default()
            },
            _ => Self {
                bar: true,
                under: get(C::UnderbarVerticalGap, 3.0 * m.rule),
                over: get(C::OverbarVerticalGap, 3.0 * m.rule),
                below: get(C::UnderbarExtraDescender, m.rule),
                above: get(C::OverbarExtraAscender, m.rule),
                accent_base: get(C::AccentBaseHeight, m.x_height / 2.0),
                ..Self::default()
            },
        }
    }
}

fn stretches_along(e: &mut Engine<'_>, c: usize) -> bool {
    operator::core(e, c).is_some_and(|o| o.stretchy && !o.vertical)
}

/// Width horizontal operators have to cover: the widest of the other children.
fn target(e: &mut Engine<'_>, kids: &[(usize, bool)], inner: &Inner, inherited: bool) -> Lu {
    let all = kids.iter().all(|k| k.1);
    let mut width = 0;
    for &(c, _) in kids.iter().skip(usize::from(all && inherited)).filter(|k| all || !k.1) {
        let stretch = if all { Stretch::Inline(0) } else { Stretch::None };
        width = width.max(measured(e, c, inner, stretch).w);
    }
    width
}

fn has(e: &Engine<'_>, i: usize, name: &str) -> bool {
    e.math_element(i).and_then(|el| el.attr(name)).is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

pub fn layout(e: &mut Engine<'_>, i: usize, script: Script, inner: &Inner, stretch: Stretch) -> Contents {
    let kids: Vec<(usize, bool)> = e.math_children(i).into_iter().map(|c| (c, stretches_along(e, c))).collect();
    let Some(&(base, _)) = kids.first() else { return Contents::default() };
    let base_operator = operator::core(e, base);
    let width = target(e, &kids, inner, stretch != Stretch::None);
    let laid: Vec<Child> = kids
        .iter()
        .enumerate()
        .map(|(k, &(c, along))| {
            let own = if along { Stretch::Inline(width) } else { Stretch::None };
            let wanted = match stretch {
                _ if k > 0 => own,
                Stretch::None => own,
                Stretch::Block { .. } if base_operator.is_some_and(|o| o.stretchy && o.vertical) => stretch,
                Stretch::Inline(_) if along => stretch,
                _ => Stretch::None,
            };
            child(e, c, inner, wanted)
        })
        .collect();
    let m = Metrics::of(e, i);
    let gaps = Gaps::of(e, &m, base_operator);
    let (base, under, over) = match script {
        Script::Below => (laid[0], laid.get(1), None),
        Script::Above => (laid[0], None, laid.get(1)),
        Script::Both => (laid[0], laid.get(1), laid.get(2)),
    };
    let centred = |c: &Child| (inner.w - c.w) / 2;
    let mut ascent = 0;
    if let Some(over) = over {
        ascent += gaps.above;
        put(e, over, inner, centred(over), ascent);
        ascent += if !gaps.bar {
            (over.h + gaps.over).max(over.ascent + gaps.over_shift)
        } else if has(e, i, "accent") {
            over.h + (gaps.accent_base - base.ascent).max(0)
        } else {
            over.h + gaps.over
        };
    }
    put(e, &base, inner, centred(&base), ascent);
    ascent = (ascent + base.ascent).max(0);
    let mut descent = base.descent;
    if let Some(under) = under {
        descent += if !gaps.bar {
            gaps.under.max(gaps.under_shift - under.ascent)
        } else if has(e, i, "accentunder") {
            0
        } else {
            gaps.under
        };
        put(e, under, inner, centred(under), ascent + descent);
        descent += under.h + gaps.below;
    }
    contents(inner, ascent, descent.max(0))
}
