//! Tokens: a line of text whose box is as high as its ink.

use super::super::engine::{Engine, Lu, lu};
use super::super::sizing::{Contents, Inner};
use super::super::text;
use super::{Marks, contents, stretch, text_of};

/// How far the ink of `text` reaches above and below the baseline, in whole pixels per glyph.
fn ink(e: &mut Engine<'_>, i: usize, text: &str) -> (Lu, Lu) {
    let mut bounds: Option<(f32, f32)> = None;
    text::each_glyph(e, i, text, |font, glyph, size, raised| {
        if let Some(b) = stretch::bounds(font, glyph, size) {
            let (top, bottom) = (b.top + raised, b.bottom + raised);
            bounds = Some(bounds.map_or((top, bottom), |(t, d)| (t.max(top), d.min(bottom))));
        }
    });
    bounds.map_or((0, 0), |(top, bottom)| (lu(top), lu(-bottom)))
}

pub fn layout(e: &mut Engine<'_>, i: usize, inner: &Inner) -> Contents {
    let text = text_of(e, i).unwrap_or_default();
    let (ascent, descent) = ink(e, i, &text);
    // The line sits where its baseline meets the box's.
    let line = text::layout_ifc(e, i, inner);
    let baseline = line.first.map_or(0, |b| b - inner.origin.1);
    let moved = Inner { origin: (inner.origin.0, inner.origin.1 + ascent - baseline), ..*inner };
    text::layout_ifc(e, i, &moved);
    if inner.w == 0 && ascent + descent != 0 {
        let accent = Some((inner.origin.0, inner.origin.1 + ascent));
        e.math_marks.insert(i, Marks { accent, ..Marks::default() });
    }
    contents(inner, ascent, descent)
}
