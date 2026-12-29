//! `%41` → `A`.

/// The bytes `s` stands for. What only looks like an escape stays as it is.
#[must_use]
pub fn decode(s: &str) -> Vec<u8> {
    let digit = |b: &u8| char::from(*b).to_digit(16).and_then(|d| u8::try_from(d).ok());
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if let (b'%', [high, low, after @ ..]) = (first, tail)
            && let (Some(high), Some(low)) = (digit(high), digit(low))
        {
            out.push(high * 16 + low);
            rest = after;
        } else {
            out.push(first);
            rest = tail;
        }
    }
    out
}

/// [`decode`] as text.
#[must_use]
pub fn decode_text(s: &str) -> String {
    String::from_utf8_lossy(&decode(s)).into_owned()
}

#[cfg(test)]
mod tests {
    use super::decode_text;

    #[test]
    fn escapes_and_what_looks_like_them() {
        for (escaped, text) in [("a%20b%C3%A9", "a bé"), ("%41", "A"), ("100%", "100%"), ("%4", "%4"), ("%+5", "%+5"), ("%é", "%é"), ("%a…", "%a…"), ("%%41", "%A"), ("", "")] {
            assert_eq!(decode_text(escaped), text, "{escaped}");
        }
    }
}
