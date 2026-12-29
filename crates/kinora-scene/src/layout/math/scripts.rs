//! `<msub>`, `<msup>` and `<msubsup>`, and limits set beside their operator.

use read_fonts::tables::math::MathConstant as C;

use super::super::engine::{Engine, Lu};
use super::super::sizing::{Contents, Inner};
use super::metrics::Metrics;
use super::{Child, Script, Stretch, child, contents, put};

/// Constants for the baselines of scripts.
struct Shifts {
    down: Lu,
    up: Lu,
    drop_below: Lu,
    drop_above: Lu,
    gap: Lu,
    bottom_min: Lu,
    top_max: Lu,
    bottom_max: Lu,
}

impl Shifts {
    fn of(e: &Engine<'_>, m: &Metrics, cramped: bool) -> Self {
        let x = m.x_height;
        let up = if cramped { C::SuperscriptShiftUpCramped } else { C::SuperscriptShiftUp };
        Self {
            down: m.length(e, C::SubscriptShiftDown, x / 3.0),
            up: m.length(e, up, x),
            drop_below: m.length(e, C::SubscriptBaselineDropMin, x / 2.0),
            drop_above: m.length(e, C::SuperscriptBaselineDropMax, x / 2.0),
            gap: m.length(e, C::SubSuperscriptGapMin, (m.whole() / 5) as f32),
            bottom_min: m.length(e, C::SuperscriptBottomMin, x / 4.0),
            top_max: m.length(e, C::SubscriptTopMax, 4.0 * x / 5.0),
            bottom_max: m.length(e, C::SuperscriptBottomMaxWithSubscript, 4.0 * x / 5.0),
        }
    }

    /// How far the scripts move down and up from the baseline of `base`.
    fn resolve(&self, base: &Child, sub: Option<&Child>, sup: Option<&Child>) -> (Lu, Lu) {
        let mut down = sub.map_or(0, |s| self.down.max(base.descent + self.drop_below).max(s.ascent - self.top_max));
        let mut up = sup.map_or(0, |s| self.up.max(base.ascent - self.drop_above).max(self.bottom_min + s.descent));
        if let (Some(sub), Some(sup)) = (sub, sup) {
            let mut missing = self.gap - ((down - sub.ascent) + (up - sup.descent));
            if missing > 0 {
                // First push the superscript up, then the subscript down.
                let raise = (self.bottom_max - (up - sup.descent)).clamp(0, missing);
                up += raise;
                missing -= raise;
                down += missing;
            }
        }
        (down, up)
    }
}

fn space_after(e: &Engine<'_>, m: &Metrics) -> Lu {
    m.length(e, C::SpaceAfterScript, (m.whole() / 5) as f32)
}

pub fn layout(e: &mut Engine<'_>, i: usize, script: Script, inner: &Inner) -> Contents {
    let kids: Vec<Child> = e.math_children(i).into_iter().map(|c| child(e, c, inner, Stretch::None)).collect();
    let Some(base) = kids.first().copied() else { return Contents::default() };
    let (sub, sup) = match script {
        Script::Below => (kids.get(1).copied(), None),
        Script::Above => (None, kids.get(1).copied()),
        Script::Both => (kids.get(1).copied(), kids.get(2).copied()),
    };
    let m = Metrics::of(e, i);
    let cramped = e.styles[i].as_ref().is_some_and(|s| s.get("math-shift") == "compact");
    let (down, up) = Shifts::of(e, &m, cramped).resolve(&base, sub.as_ref(), sup.as_ref());
    let ascent = base.ascent.max(sup.map_or(0, |s| s.ascent + up)).max(0);
    let descent = base.descent.max(sub.map_or(0, |s| s.descent + down)).max(0);
    put(e, &base, inner, 0, ascent - base.ascent);
    if let Some(sub) = sub {
        let lean = e.math_marks.get(&base.el).map_or(0, |m| m.italic).min(base.w);
        put(e, &sub, inner, (base.w - lean).max(0), ascent + down - sub.ascent);
    }
    if let Some(sup) = sup {
        put(e, &sup, inner, base.w, ascent - up - sup.ascent);
    }
    contents(inner, ascent, descent)
}

pub fn intrinsic(e: &mut Engine<'_>, i: usize) -> (Lu, Lu) {
    let kids = e.math_children(i);
    let mut widths = kids.iter().map(|&c| e.outer_widths(c)).collect::<Vec<_>>().into_iter();
    let base = widths.next().unwrap_or_default();
    let scripts = widths.fold((0, 0), |(min, max), (a, b)| (min.max(a), max.max(b)));
    let m = Metrics::of(e, i);
    let space = space_after(e, &m);
    (base.0 + scripts.0 + space, base.1 + scripts.1 + space)
}
