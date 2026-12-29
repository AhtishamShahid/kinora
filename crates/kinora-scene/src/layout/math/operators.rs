//! The operator dictionary of MathML Core (appendix B): default spacing and behaviour of an
//! `<mo>` by its text and position. The tables are Blink's (`mathml_operator_dictionary.cc`,
//! `character.cc`; BSD, see NOTICE), which generates them from the specification's data.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Infix,
    Prefix,
    Postfix,
}

/// Defaults of an operator; spaces in 1/18 em.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // the operator properties of the specification
pub struct Defaults {
    pub lspace: u8,
    pub rspace: u8,
    pub stretchy: bool,
    pub symmetric: bool,
    pub large: bool,
    pub movable_limits: bool,
}

const PLAIN: Defaults = Defaults { lspace: 5, rspace: 5, stretchy: false, symmetric: false, large: false, movable_limits: false };

const fn spaced(lspace: u8, rspace: u8) -> Defaults {
    Defaults { lspace, rspace, ..PLAIN }
}

/// Operators of two ASCII characters, sorted; they take the keys from U+0320.
const TWO_CHARS: &[&str] = &[
    "!!", "!=", "&&", "**", "*=", "++", "+=", "--", "-=", "->",
    "//", "/=", ":=", "<=", "<>", "==", ">=", "||",
];

/// Category (top 4 bits, form included) and key of the first character, and how many follow it
/// in the same category. Keys of U+2000 to U+2BFF are moved to U+0400.
#[rustfmt::skip]
const ENTRIES: &[(u16, u16)] = &[
    (0x8025, 0), (0x802a, 0), (0x402b, 0), (0x402d, 0), (0x802e, 0), (0x402f, 0), (0x803f, 1), (0xc05c, 0), (0x805e, 0),
    (0xc05f, 0), (0x40b1, 0), (0x80b7, 0), (0x80d7, 0), (0x40f7, 0), (0x4322, 0), (0x8323, 0), (0x832e, 0), (0x8422, 0),
    (0x8443, 0), (0x4444, 0), (0xc461, 3), (0x0590, 5), (0x059a, 15), (0x05aa, 4), (0x05b0, 5), (0x05b9, 0), (0x05bc, 15),
    (0x05cc, 9), (0x05da, 15), (0x05ea, 6), (0x05f3, 12), (0xc606, 0), (0x4612, 4), (0x8617, 2), (0x4627, 3), (0x4636, 0),
    (0x4638, 0), (0x8640, 0), (0x468c, 2), (0x4693, 3), (0x8697, 0), (0x4698, 0), (0x8699, 2), (0x469d, 2), (0x86a0, 1),
    (0x86ba, 0), (0x46bb, 2), (0x86c4, 3), (0x86c9, 3), (0x46ce, 1), (0x46d2, 1), (0x8705, 1), (0x0b94, 0), (0x4b95, 2),
    (0x0b99, 0), (0x0b9b, 6), (0x0ba5, 1), (0x0ba8, 7), (0x0bb1, 0), (0x0bb3, 0), (0x0bb5, 0), (0x0bb8, 0), (0x0bba, 4),
    (0x8bcb, 0), (0x8bcd, 0), (0x0bf0, 1), (0x0bf4, 11), (0x0d00, 15), (0x0d10, 15), (0x0d20, 0), (0x0d34, 3), (0x0d42, 15),
    (0x0d52, 15), (0x0d62, 15), (0x0d72, 3), (0x0d7c, 3), (0x4db8, 0), (0x4dbc, 0), (0x4dc4, 1), (0x8dc6, 2), (0x8dd4, 3),
    (0x8de2, 0), (0x4df5, 6), (0x8e1d, 1), (0x4e1f, 15), (0x8e2f, 8), (0x4e38, 2), (0x8e3b, 2), (0x4e3e, 0), (0x8e3f, 0),
    (0x4e40, 15), (0x8e50, 0), (0x4e51, 15), (0x4e61, 2), (0x8e64, 1), (0x4edb, 0), (0x8edc, 1), (0x4ef6, 0), (0x4efb, 0),
    (0x4efd, 0), (0x8efe, 0), (0x0f04, 3), (0x0f0c, 5), (0x0f30, 14), (0x0f40, 12), (0x0f60, 5), (0x0f6a, 3), (0x0f70, 3),
    (0x0f7a, 3), (0x0f80, 7), (0x0f95, 0), (0x0fa0, 15), (0x0fb8, 0), (0x1021, 0), (0x5028, 0), (0x102b, 0), (0x102d, 0),
    (0x505b, 0), (0x507b, 1), (0x10ac, 0), (0x10b1, 0), (0x1331, 0), (0x5416, 0), (0x1418, 0), (0x141c, 0), (0x1600, 1),
    (0x1603, 1), (0x1607, 0), (0xd60f, 2), (0x1612, 1), (0x161f, 3), (0x962b, 8), (0x1634, 1), (0x163c, 0), (0x16be, 1),
    (0xd6c0, 3), (0x5708, 0), (0x570a, 0), (0x1710, 0), (0x1719, 0), (0x5729, 0), (0x5b72, 0), (0x1b95, 1), (0x1bc0, 0),
    (0x5be6, 0), (0x5be8, 0), (0x5bea, 0), (0x5bec, 0), (0x5bee, 0), (0x5d80, 0), (0x5d83, 0), (0x5d85, 0), (0x5d87, 0),
    (0x5d89, 0), (0x5d8b, 0), (0x5d8d, 0), (0x5d8f, 0), (0x5d91, 0), (0x5d93, 0), (0x5d95, 0), (0x5d97, 0), (0x5d99, 0),
    (0x1d9b, 15), (0x1dab, 4), (0x5dd8, 0), (0x5dda, 0), (0x5dfc, 0), (0xde00, 10), (0x9e0b, 15), (0x9e1b, 1), (0xde1d, 1),
    (0x1eec, 1), (0xdefc, 0), (0xdeff, 0), (0x2021, 1), (0x2025, 2), (0x6029, 0), (0x605d, 0), (0xa05e, 1), (0x2060, 0),
    (0x607c, 1), (0xa07e, 0), (0x20a8, 0), (0xa0af, 0), (0x20b0, 0), (0x20b2, 2), (0x20b8, 1), (0xa2c6, 1), (0xa2c9, 0),
    (0x22ca, 1), (0xa2cd, 0), (0x22d8, 2), (0xa2dc, 0), (0x22dd, 0), (0xa2f7, 0), (0xa302, 0), (0x2311, 0), (0x2320, 0),
    (0x2325, 0), (0x2327, 0), (0x2331, 0), (0x6416, 0), (0x2419, 2), (0x241d, 2), (0x2432, 5), (0xa43e, 0), (0x2457, 0),
    (0x24db, 1), (0x6709, 0), (0x670b, 0), (0xa722, 1), (0x672a, 0), (0xa7b4, 1), (0x27cd, 0), (0xa7dc, 5), (0x6b73, 0),
    (0x6be7, 0), (0x6be9, 0), (0x6beb, 0), (0x6bed, 0), (0x6bef, 0), (0x6d80, 0), (0x6d84, 0), (0x6d86, 0), (0x6d88, 0),
    (0x6d8a, 0), (0x6d8c, 0), (0x6d8e, 0), (0x6d90, 0), (0x6d92, 0), (0x6d94, 0), (0x6d96, 0), (0x6d98, 1), (0x6dd9, 0),
    (0x6ddb, 0), (0x6dfd, 0),
];

/// Characters that stretch horizontally, sorted.
#[rustfmt::skip]
const HORIZONTAL: &[u16] = &[
    0x003d, 0x005e, 0x005f, 0x007e, 0x00af, 0x02c6, 0x02c7, 0x02c9, 0x02cd, 0x02dc, 0x02f7, 0x0302, 0x0332, 0x203e,
    0x20d0, 0x20d1, 0x20d6, 0x20d7, 0x20e1, 0x2190, 0x2192, 0x2194, 0x2198, 0x2199, 0x219c, 0x219d, 0x219e, 0x21a0,
    0x21a2, 0x21a3, 0x21a4, 0x21a6, 0x21a9, 0x21aa, 0x21ab, 0x21ac, 0x21ad, 0x21b4, 0x21b9, 0x21bc, 0x21bd, 0x21c0,
    0x21c1, 0x21c4, 0x21c6, 0x21c7, 0x21c9, 0x21cb, 0x21cc, 0x21d0, 0x21d2, 0x21d4, 0x21da, 0x21db, 0x21dc, 0x21dd,
    0x21e0, 0x21e2, 0x21e4, 0x21e5, 0x21e6, 0x21e8, 0x21f0, 0x21f6, 0x21fd, 0x21fe, 0x21ff, 0x23b4, 0x23b5, 0x23dc,
    0x23dd, 0x23de, 0x23df, 0x23e0, 0x23e1, 0x2500, 0x27f5, 0x27f6, 0x27f7, 0x27f8, 0x27f9, 0x27fa, 0x27fb, 0x27fc,
    0x27fd, 0x27fe, 0x27ff, 0x290c, 0x290d, 0x290e, 0x290f, 0x2910, 0x294e, 0x2950, 0x2952, 0x2953, 0x2956, 0x2957,
    0x295a, 0x295b, 0x295e, 0x295f, 0x2b45, 0x2b46, 0xfe35, 0xfe36, 0xfe37, 0xfe38,
];

/// Whether an operator stretches along the block axis.
pub fn is_vertical(c: Option<char>) -> bool {
    c.is_none_or(|c| {
        let c = u32::from(c);
        !matches!(c, 0x1eef0 | 0x1eef1) && u16::try_from(c).map_or(true, |c| HORIZONTAL.binary_search(&c).is_err())
    })
}

/// Entry for `text` in one form.
fn find(text: &str, form: Form) -> Option<Defaults> {
    let mut chars = text.chars();
    let first = u32::from(chars.next()?);
    let key = match (chars.next(), chars.next()) {
        // The range that stands for the two-character operators is not looked up.
        (None, _) if !(0x320..=0x3ff).contains(&first) => match first {
            0x1eef0 | 0x1eef1 => return (form == Form::Postfix).then_some(Defaults { stretchy: true, ..spaced(0, 0) }),
            _ => u16::try_from(first).ok()?,
        },
        (Some('\u{338}' | '\u{20d2}'), None) => u16::try_from(first).ok()?,
        (Some(_), None) => 0x320 + u16::try_from(TWO_CHARS.binary_search(&text).ok()?).ok()?,
        _ => return None,
    };
    match (form, key) {
        (Form::Infix, 0x7c | 0x223c) => return Some(PLAIN),
        (Form::Infix, 0x2c | 0x3a | 0x3b) => return Some(spaced(0, 3)),
        (Form::Prefix, 0x2145 | 0x2146 | 0x2202 | 0x221a..=0x221c) => return Some(spaced(3, 0)),
        _ => {}
    }
    let key = match key {
        0x2000..=0x2bff => key - 0x1c00,
        0..=0x3ff => key,
        _ => return None,
    } | match form {
        Form::Infix => 0,
        Form::Prefix => 0x1000,
        Form::Postfix => 0x2000,
    };
    let at = ENTRIES.partition_point(|e| e.0 & 0x3fff <= key).checked_sub(1)?;
    let (entry, more) = ENTRIES[at];
    if key > (entry & 0x3fff) + more {
        return None;
    }
    Some(match entry >> 12 {
        0x0 => Defaults { stretchy: true, ..PLAIN },
        0x4 => spaced(4, 4),
        0x8 => spaced(3, 3),
        0x5 | 0x6 => Defaults { stretchy: true, symmetric: true, ..spaced(0, 0) },
        0x9 => Defaults { symmetric: true, large: true, ..spaced(3, 3) },
        0xa => Defaults { stretchy: true, ..spaced(0, 0) },
        0xd => Defaults { symmetric: true, large: true, movable_limits: true, ..spaced(3, 3) },
        _ => spaced(0, 0),
    })
}

/// Defaults of the operator `text`. An operator without a `form` attribute falls back to the
/// other forms.
pub fn defaults(text: &str, form: Form, explicit: bool) -> Defaults {
    let others = [Form::Infix, Form::Postfix, Form::Prefix];
    let others = others.iter().copied().filter(|&f| !explicit && f != form);
    std::iter::once(form).chain(others).find_map(|f| find(text, f)).unwrap_or(PLAIN)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted() {
        assert!(ENTRIES.windows(2).all(|w| (w[0].0 & 0x3fff) + w[0].1 < w[1].0 & 0x3fff));
        assert!(HORIZONTAL.windows(2).all(|w| w[0] < w[1]));
        assert!(TWO_CHARS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn known_operators() {
        assert_eq!(defaults("+", Form::Infix, false), spaced(4, 4));
        assert_eq!(defaults("+", Form::Prefix, false), spaced(0, 0));
        assert_eq!(defaults("=", Form::Infix, false), PLAIN);
        assert_eq!(defaults(",", Form::Infix, false), spaced(0, 3));
        assert_eq!(defaults("->", Form::Infix, false), spaced(5, 5));
        // Only a prefix operator, found from any position.
        let paren = defaults("(", Form::Infix, false);
        assert!(paren.stretchy && paren.symmetric && paren.lspace == 0);
        assert_eq!(defaults("(", Form::Infix, true), PLAIN);
        let sum = defaults("\u{2211}", Form::Prefix, false);
        assert!(sum.large && sum.movable_limits && !sum.stretchy);
        assert!(defaults("\u{2192}", Form::Infix, false).stretchy);
        assert!(!is_vertical(Some('\u{2192}')));
        assert!(is_vertical(Some('(')) && is_vertical(None));
        for odd in ["", "abc", "\u{1d465}", "\u{ffff}", "\u{320}", "\u{10ffff}x"] {
            assert_eq!(defaults(odd, Form::Infix, false), PLAIN, "{odd:?}");
        }
    }
}
