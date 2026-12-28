//! What of a formula has been compared with Chromium. Anything else is a gap.

use presenton_export::emoji::emoji_runs;

use super::super::engine::Engine;
use super::metrics::{Metrics, table};
use super::text_of;

/// Characters Chromium takes from another font than we do: it composes some from their parts
/// (negated relations), and others come from fonts outside our fallback chain.
fn other_font(c: char) -> bool {
    matches!(
        u32::from(c),
        0x2011 | 0x208F | 0x212A | 0x212B | 0x219A | 0x219B | 0x21AE | 0x21CE | 0x2249 | 0x226E..=0x2271 | 0x23BE..=0x23CC | 0x2934 | 0x2935 | 0x29BF
    )
}

/// A token whose characters show as in Chromium.
pub fn token(e: &Engine<'_>, i: usize) -> bool {
    text_of(e, i).is_none_or(|text| !text.contains(other_font) && emoji_runs(&text).is_empty())
}

/// A formula in a font without a MATH table, as all fonts Chromium picks here are, that runs
/// from left to right.
pub fn formula(e: &mut Engine<'_>, i: usize) -> bool {
    let metrics = Metrics::of(e, i);
    let plain = metrics.font(e).is_none_or(|font| table(font).is_none());
    plain && e.styles[i].as_ref().is_none_or(|s| s.get("direction") != "rtl")
}
