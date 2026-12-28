//! `text-transform: math-auto`: a single letter becomes its mathematical italic form.

/// The italic form of `c` (the letter itself when it has none).
#[must_use]
pub fn italic(c: char) -> char {
    let v = u32::from(c);
    let to = match v {
        0x68 => 0x210e,
        0x41..=0x5a => 0x1d434 + v - 0x41,
        0x61..=0x7a => 0x1d44e + v - 0x61,
        0x131 => 0x1d6a4,
        0x237 => 0x1d6a5,
        // U+03A2 is not a character.
        0x3a2 => v,
        0x391..=0x3a9 => 0x1d6e2 + v - 0x391,
        0x3b1..=0x3c9 => 0x1d6fc + v - 0x3b1,
        0x3f4 => 0x1d6f3,
        0x2207 => 0x1d6fb,
        0x2202 => 0x1d715,
        0x3f5 => 0x1d716,
        0x3d1 => 0x1d717,
        0x3f0 => 0x1d718,
        0x3d5 => 0x1d719,
        0x3f1 => 0x1d71a,
        0x3d6 => 0x1d71b,
        _ => v,
    };
    char::from_u32(to).unwrap_or(c)
}

#[cfg(test)]
mod tests {
    use super::italic;

    #[test]
    fn letters() {
        let got: String = "Azah\u{3b1}\u{3c9}\u{3a9}\u{2202}1+\u{3dc}".chars().map(italic).collect();
        assert_eq!(got, "\u{1d434}\u{1d467}\u{1d44e}\u{210e}\u{1d6fc}\u{1d714}\u{1d6fa}\u{1d715}1+\u{3dc}");
    }
}
