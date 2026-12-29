//! Children side by side on a common baseline: `<mrow>`, `<math>` and everything without a
//! layout of its own.

use super::super::engine::{Engine, Lu};
use super::super::sizing::{Contents, Inner};
use super::operator::{self, Stretch};
use super::{Child, child, contents, measured, put};

fn is_root(e: &Engine<'_>, i: usize) -> bool {
    e.math_element(i).is_some_and(|el| el.tag == "math")
}

/// Space around operators; none inside of what is an operator as a whole.
fn spacing(e: &mut Engine<'_>, spaced: bool, c: usize) -> (Lu, Lu) {
    let operator = if spaced { operator::core(e, c) } else { None };
    operator.map_or((0, 0), |o| (o.lspace, o.rspace))
}

fn is_spaced(e: &mut Engine<'_>, i: usize) -> bool {
    is_root(e, i) || operator::core(e, i).is_none()
}

/// How far vertical operators have to reach: as far as the other children do.
fn targets(e: &mut Engine<'_>, kids: &[(usize, bool)], inner: &Inner) -> Stretch {
    let all = kids.iter().all(|k| k.1);
    let (mut ascent, mut descent) = (0, 0);
    for &(c, _) in kids.iter().filter(|k| all || !k.1) {
        let stretch = if all { Stretch::Block { ascent: 0, descent: 0 } } else { Stretch::None };
        let c = measured(e, c, inner, stretch);
        ascent = ascent.max(c.ascent);
        descent = descent.max(c.descent);
    }
    Stretch::Block { ascent, descent }
}

pub fn layout(e: &mut Engine<'_>, i: usize, inner: &Inner, stretch: Stretch) -> Contents {
    let spaced = is_spaced(e, i);
    let vertical = |e: &mut Engine<'_>, c: usize| operator::core(e, c).is_some_and(|o| o.stretchy && o.vertical);
    let kids: Vec<(usize, bool)> = e.math_children(i).into_iter().map(|c| (c, vertical(e, c))).collect();
    let target = if stretch == Stretch::None { targets(e, &kids, inner) } else { stretch };
    let mut placed: Vec<(Child, Lu)> = Vec::with_capacity(kids.len());
    let (mut x, mut width, mut ascent, mut descent) = (0, 0, 0, 0);
    for (c, vertical) in kids {
        let wanted = match target {
            Stretch::Block { .. } if vertical => target,
            Stretch::Inline(_) if operator::core(e, c).is_some_and(|o| o.stretchy && !o.vertical) => target,
            _ => Stretch::None,
        };
        let laid = child(e, c, inner, wanted);
        let (before, after) = spacing(e, spaced, c);
        placed.push((laid, x + before));
        x += before + laid.w + after;
        width = width.max(x);
        ascent = ascent.max(laid.ascent);
        descent = descent.max(laid.descent);
    }
    let centred = is_root(e, i) && e.styles[i].as_ref().is_some_and(|s| s.display() == "block math");
    let left = if centred { ((inner.w - width) / 2).max(0) } else { 0 };
    for (c, x) in &placed {
        put(e, c, inner, left + x, ascent - c.ascent);
    }
    contents(inner, ascent, descent)
}

pub fn intrinsic(e: &mut Engine<'_>, i: usize) -> (Lu, Lu) {
    let spaced = is_spaced(e, i);
    let (mut min, mut max) = (0, 0);
    for c in e.math_children(i) {
        let (a, b) = e.outer_widths(c);
        let (before, after) = spacing(e, spaced, c);
        min += a + before + after;
        max += b + before + after;
    }
    (min.max(0), max.max(0))
}
