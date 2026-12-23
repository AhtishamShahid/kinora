//! Python `str` predicates (`isspace`, `isalpha`, ...) on `char`s, as
//! spaCy's lexical attributes and mem0 call them.

use unicode_categories::UnicodeCategories;

/// `str.isspace` for one character: Unicode whitespace plus U+001C–U+001F.
#[must_use]
pub fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.isalpha` for one character (categories L*).
#[must_use]
pub fn py_isalpha_char(c: char) -> bool {
    c.is_letter()
}

/// `str.isdigit` for one character: decimal digits and the other
/// characters with a digit value (superscripts, circled digits, ...).
#[must_use]
pub fn py_isdigit_char(c: char) -> bool {
    c.is_number_decimal_digit()
        || matches!(c,
            '\u{b2}' | '\u{b3}' | '\u{b9}' | '\u{2070}' | '\u{2074}'..='\u{2079}' | '\u{2080}'..='\u{2089}'
            | '\u{2460}'..='\u{2468}' | '\u{2474}'..='\u{247c}' | '\u{2488}'..='\u{2490}' | '\u{24ea}'
            | '\u{24f5}'..='\u{24fd}' | '\u{24ff}' | '\u{2776}'..='\u{277e}' | '\u{2780}'..='\u{2788}'
            | '\u{278a}'..='\u{2792}' | '\u{1369}'..='\u{1371}' | '\u{19da}')
}

/// `str.isalnum` for one character.
#[must_use]
pub fn py_isalnum_char(c: char) -> bool {
    c.is_letter() || c.is_number()
}

/// `str.isalnum`: non-empty and every character alphanumeric.
#[must_use]
pub fn py_isalnum(s: &str) -> bool {
    !s.is_empty() && s.chars().all(py_isalnum_char)
}

/// `str.isalpha`.
#[must_use]
pub fn py_isalpha(s: &str) -> bool {
    !s.is_empty() && s.chars().all(py_isalpha_char)
}

/// `str.isspace`.
#[must_use]
pub fn py_isspace_str(s: &str) -> bool {
    !s.is_empty() && s.chars().all(py_isspace)
}

/// spaCy `is_punct`: every character in a P* category (true for "").
#[must_use]
pub fn is_punct(s: &str) -> bool {
    s.chars().all(UnicodeCategories::is_punctuation)
}

/// spaCy `word_shape`.
#[must_use]
pub fn word_shape(text: &str) -> String {
    if text.chars().count() >= 100 {
        return "LONG".to_owned();
    }
    let mut shape = String::new();
    let mut last = None;
    let mut seq = 0;
    for c in text.chars() {
        let shape_char = if py_isalpha_char(c) {
            if c.is_uppercase() { 'X' } else { 'x' }
        } else if py_isdigit_char(c) {
            'd'
        } else {
            c
        };
        if Some(shape_char) == last {
            seq += 1;
        } else {
            seq = 0;
            last = Some(shape_char);
        }
        if seq < 4 {
            shape.push(shape_char);
        }
    }
    shape
}

/// `string[:n]` in code points.
#[must_use]
pub fn first_chars(s: &str, n: usize) -> &str {
    s.char_indices().nth(n).map_or(s, |(i, _)| &s[..i])
}

/// `string[-n:]` in code points.
#[must_use]
pub fn last_chars(s: &str, n: usize) -> &str {
    let count = s.chars().count();
    if count <= n {
        return s;
    }
    s.char_indices().nth(count - n).map_or(s, |(i, _)| &s[i..])
}
