//! Hyphens: `&shy;`, which takes a hyphen's room at the end of its line, and `hyphens: auto`,
//! which needs dictionaries this engine does not have.

use std::collections::HashMap;

use parley::layout::YieldData;
use parley::{BreakReason, Layout};

use super::engine::{Engine, Lu, lu_ceil, to_px};
use super::style::Style;

pub const SOFT_HYPHEN: char = '\u{ad}';

/// Lines whose soft hyphen had to move back, at most, in one paragraph.
const MOST_RETRIES: usize = 64;

/// Advance of the hyphen shown in the first font of `s`, in px.
pub fn advance(e: &mut Engine<'_>, s: &Style) -> f32 {
    let has = e.fonts.stack(&s.families(), s.font_weight(), s.italic()).first().copied().is_some_and(|f| e.fonts.faces[f].covers('\u{2010}'));
    let key = super::text::font_key(s);
    super::text::advance(&mut e.fonts, &mut e.lcx, &key, if has { "\u{2010}" } else { "-" }) * s.font_size
}

/// Lines of `layout` that end in a soft hyphen: line, offset of the hyphen.
pub fn broken_at(layout: &Layout<u32>, text: &str) -> Vec<(usize, usize)> {
    let n = layout.len();
    layout
        .lines()
        .enumerate()
        .take(n.saturating_sub(1))
        .filter(|(_, l)| !matches!(l.break_reason(), BreakReason::Explicit))
        .filter_map(|(k, l)| {
            let r = l.text_range();
            text.get(r.clone())?.ends_with(SOFT_HYPHEN).then(|| (k, r.end - SOFT_HYPHEN.len_utf8()))
        })
        .collect()
}

/// Break `text` at `width` so that the hyphens (`advance` by offset) fit on their lines too.
/// The first line has `indent` less room. Returns whether they do.
pub fn break_lines(layout: &mut Layout<u32>, text: &str, width: f32, indent: f32, advances: &HashMap<usize, f32>) -> bool {
    let mut less: HashMap<usize, f32> = HashMap::new();
    for _ in 0..MOST_RETRIES {
        let mut lines = layout.break_lines();
        lines.state_mut().set_layout_max_advance(f32::INFINITY);
        let mut k = 0;
        loop {
            let width = if k == 0 { width - indent } else { width };
            lines.state_mut().set_line_max_advance(width - less.get(&k).copied().unwrap_or(0.0));
            match lines.break_next() {
                Some(YieldData::LineBreak(_)) => k += 1,
                Some(YieldData::FloatedBox(_)) => {}
                Some(YieldData::MaxHeightExceeded(_)) | None => break,
            }
        }
        lines.finish();
        let over = broken_at(layout, text).into_iter().find_map(|(k, at)| {
            let hyphen = advances.get(&at).copied().unwrap_or(0.0);
            let width = if k == 0 { width - indent } else { width };
            let used = layout.get(k).map_or(0.0, |l| l.metrics().advance);
            (used + hyphen > width && !less.contains_key(&k)).then_some((k, hyphen))
        });
        let Some((k, hyphen)) = over else { return true };
        less.insert(k, hyphen);
    }
    false
}

/// Smallest width without overflow, hyphens included.
pub fn min_content(layout: &mut Layout<u32>, text: &str, advances: &HashMap<usize, f32>) -> Lu {
    layout.break_all_lines(Some(0.0));
    broken_at(layout, text).into_iter().map(|(k, at)| lu_ceil(layout.get(k).map_or(0.0, |l| l.metrics().advance) + advances.get(&at).copied().unwrap_or(0.0))).max().unwrap_or(0)
}

/// Whether `hyphens: auto` could have moved a part of `next`, the text after a line break, to the
/// line before, which has `free` left at font size `size`.
pub fn could_divide(next: &str, free: Lu, size: f32, lang: &str) -> bool {
    /// Two letters and a hyphen of the narrowest kind, in em.
    const LEAST: f64 = 0.7;
    let word = next.trim_start_matches(|c: char| !c.is_alphanumeric());
    let letters = word.chars().take_while(|c| c.is_alphabetic()).count();
    let english = lang.get(..2).is_some_and(|l| l.eq_ignore_ascii_case("en"));
    letters >= 5 && !(english && word.starts_with(char::is_uppercase)) && to_px(free) >= LEAST * f64::from(size)
}
