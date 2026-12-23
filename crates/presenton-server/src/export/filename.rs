//! Export file names.
//!
//! The title passes through three stages, as in the old stack:
//!
//! 1. the caller's sanitiser: FastAPI's `pathvalidate.sanitize_filename` +
//!    `utils/filename_utils.safe_export_basename` ([`fastapi_basename`]), or
//!    Next.js' `sanitizeFilename` ([`next_sanitize_filename`]);
//! 2. the export runtime's own naming ([`runtime_stem`]): white-space runs
//!    become `-`, everything but ASCII letters, digits and `-` is dropped, an
//!    empty result is `presentation` (recorded black-box, see
//!    `tools/export/probe-names.mjs` and `fixtures/filenames.json`);
//! 3. `<stem>_<uuid4>.<ext>` ([`export_file_name`]).

use std::fmt::Write as _;

use md5::Digest as _;

/// `MAX_EXPORT_BASENAME_BYTES`.
const MAX_EXPORT_BASENAME_BYTES: usize = 200;

/// pathvalidate's default `max_len`.
const PATHVALIDATE_MAX_LEN: usize = 255;

/// Reserved names of pathvalidate's `universal` platform (upper case).
const RESERVED: &[&str] = &[
    "AUX", "CLOCK$", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "COM\u{b9}", "COM\u{b2}", "COM\u{b3}", "CON",
    "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT\u{b9}", "LPT\u{b2}", "LPT\u{b3}", "NUL", "PRN",
];

/// The longest prefix of `s` of at most `max` UTF-8 bytes that ends on a
/// character boundary (Python `encode()[:max].decode(errors="ignore")`).
fn truncate_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// `str.isspace()` for the characters that survive sanitising.
fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `pathvalidate.sanitize_filename(value)` with its defaults (universal
/// platform, `max_len=255`, null value → `""`, reserved name → trailing `_`).
#[must_use]
pub fn sanitize_filename(value: &str) -> String {
    if value.trim_matches(py_space).is_empty() {
        return String::new();
    }
    let cleaned: String = value.chars().filter(|&c| !(c < ' ' || c == '\x7f' || "/\\:*?\"<>|".contains(c))).collect();
    let mut s = truncate_bytes(&cleaned, PATHVALIDATE_MAX_LEN).to_owned();
    // FileNameValidator.validate: the first failing check decides the fix.
    if s.trim_matches(py_space).is_empty() {
        return String::new();
    }
    let root = if s == "." || s == ".." || s.starts_with("...") {
        s.clone()
    } else {
        s.split('.').next().unwrap_or_default().to_owned()
    };
    let reserved = |n: &str| RESERVED.contains(&n.to_uppercase().as_str());
    if reserved(&root) || reserved(&s) {
        if !root.is_empty() {
            s = s.replace(&root, &format!("{root}_"));
        }
        return s;
    }
    if s == "." || s == ".." {
        return s;
    }
    if s.ends_with([' ', '.']) || s.starts_with(' ') {
        let trimmed = s.trim_matches(' ');
        let trimmed = if trimmed == "." || trimmed == ".." { trimmed } else { trimmed.trim_end_matches([' ', '.']) };
        return trimmed.to_owned();
    }
    s
}

/// `safe_export_basename(name)`.
#[must_use]
pub fn safe_export_basename(name: &str) -> String {
    let name = name.trim_matches(py_space);
    let name = if name.is_empty() { "presentation" } else { name };
    if name.len() <= MAX_EXPORT_BASENAME_BYTES {
        return name.to_owned();
    }
    let digest = md5::Md5::digest(name.as_bytes());
    let suffix: String = digest.iter().take(4).fold(String::new(), |mut acc, b| {
        let _ = write!(acc, "{b:02x}");
        acc
    });
    let budget = MAX_EXPORT_BASENAME_BYTES - suffix.len() - 1;
    let truncated = truncate_bytes(name, budget).trim_end_matches(py_space);
    if truncated.is_empty() { suffix } else { format!("{truncated}_{suffix}") }
}

/// FastAPI's title pipeline: `safe_export_basename(sanitize_filename(name))`.
#[must_use]
pub fn fastapi_basename(title: &str) -> String {
    safe_export_basename(&sanitize_filename(title))
}

/// Next.js `sanitizeFilename(input)` (`replacement = ''`).
#[must_use]
pub fn next_sanitize_filename(input: &str) -> String {
    let s = input.replace('\0', "").replace("..", "");
    let s: String = s.chars().filter(|&c| !("?<>\\:*|\"".contains(c) || c < ' ' || ('\u{80}'..='\u{9f}').contains(&c))).collect();
    let windows_reserved = |seg: &str| {
        let l = seg.to_ascii_lowercase();
        matches!(l.as_str(), "con" | "prn" | "aux" | "nul")
            || ((l.starts_with("com") || l.starts_with("lpt")) && l.len() == 4 && l.as_bytes()[3].is_ascii_digit())
    };
    let segments: Vec<String> = s
        .split('/')
        .map(|seg| {
            let mut seg = if !seg.is_empty() && seg.chars().all(|c| c == '.') { String::new() } else { seg.to_owned() };
            if windows_reserved(&seg) {
                seg.clear();
            }
            seg.trim_end_matches(['.', ' ']).replace("..", "")
        })
        .collect();
    let mut s = segments.join("/").replace("..", "");
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    if s.is_empty() { "file".to_owned() } else { s }
}

/// JavaScript `\s`.
fn js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// The export runtime's file stem for a (pre-sanitised) title.
#[must_use]
pub fn runtime_stem(title: &str) -> String {
    let mut out = String::new();
    let mut in_space = false;
    for c in title.trim_matches(js_space).chars() {
        if js_space(c) {
            if !in_space {
                out.push('-');
            }
            in_space = true;
            continue;
        }
        in_space = false;
        if c.is_ascii_alphanumeric() || c == '-' {
            out.push(c);
        }
    }
    if out.is_empty() { "presentation".to_owned() } else { out }
}

/// `<stem>_<uuid4>.<ext>`.
#[must_use]
pub fn export_file_name(title: &str, ext: &str) -> String {
    format!("{}_{}.{ext}", runtime_stem(title), uuid::Uuid::new_v4())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_upstream_fixtures() {
        let fx: serde_json::Value = serde_json::from_str(include_str!("fixtures/filenames.json")).expect("fixture");
        for case in fx["fastapi"].as_array().expect("fastapi") {
            let title = case["title"].as_str().expect("title");
            assert_eq!(fastapi_basename(title.trim()), case["basename"].as_str().expect("basename"), "{title:?}");
        }
        for case in fx["runtime"].as_array().expect("runtime") {
            let title = case["title"].as_str().expect("title");
            assert_eq!(runtime_stem(title), case["stem"].as_str().expect("stem"), "{title:?}");
        }
    }

    #[test]
    fn golden_names() {
        assert_eq!(runtime_stem(&fastapi_basename("Coffee 2026")), "Coffee-2026");
        assert_eq!(runtime_stem(&next_sanitize_filename("Coffee 2026")), "Coffee-2026");
        assert_eq!(next_sanitize_filename(""), "file");
        assert_eq!(next_sanitize_filename("a/../b"), "a/b");
        assert_eq!(next_sanitize_filename("con"), "file");
        let name = export_file_name("Table of Contents", "pdf");
        let rest = name.strip_prefix("Table-of-Contents_").and_then(|r| r.strip_suffix(".pdf"));
        assert!(rest.is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()), "{name}");
    }
}
