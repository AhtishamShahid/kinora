//! Small Python string semantics the ported code relies on.

use serde_json::Value;

/// `str.casefold()` (lowercase plus the common full foldings).
#[must_use]
pub fn casefold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'ß' | 'ẞ' => out.push_str("ss"),
            'ς' => out.push('σ'),
            c => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// `s[:n]` in characters.
#[must_use]
pub fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `len(s)` in characters.
#[must_use]
pub fn py_len(s: &str) -> usize {
    s.chars().count()
}

/// `json.dumps(value)` (Python separators, `ensure_ascii=True`).
#[must_use]
pub fn dumps(v: &Value) -> String {
    presenton_llm::pyjson::dumps(v)
}

/// `json.dumps(value, ensure_ascii=False)`.
#[must_use]
pub fn dumps_unicode(v: &Value) -> String {
    presenton_llm::pyjson::dumps_unicode(v)
}

/// The current local time as `strftime(fmt)` would print it.
#[must_use]
pub fn now_local(fmt: &str) -> String {
    chrono::Local::now().format(fmt).to_string()
}
