//! How characters stand in vertical text (`text-orientation: mixed`), after UAX 50.

/// The orientation of a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stance {
    /// As in horizontal text.
    Upright,
    /// Upright in a glyph of its own for vertical text, sideways in fonts without one.
    Substituted,
    /// Turned a quarter with the line.
    Sideways,
}

#[must_use]
pub fn stance(c: char) -> Stance {
    match u32::from(c) {
        0x3008..=0x3011 | 0x3014..=0x301f | 0x3030 | 0x30a0 | 0x30fc | 0xff08 | 0xff09 | 0xff1a | 0xff1b | 0xff3b | 0xff3d | 0xff3f | 0xff5b..=0xff60 | 0xffe3 => Stance::Substituted,
        0x1100..=0x11ff | 0x2e80..=0xa4cf | 0xa960..=0xa97f | 0xac00..=0xd7ff | 0xf900..=0xfaff | 0xfe10..=0xfe1f | 0xfe30..=0xfe48 | 0xff01..=0xff60 | 0xffe0..=0xffe7 | 0x1f000..=0x3ffff => Stance::Upright,
        _ => Stance::Sideways,
    }
}
