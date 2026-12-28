//! Port of `lib/svg-color.ts` `transformSvgMarkup`: new paint for an SVG icon, by the query
//! parameters of `/api/update-svg`.

use std::fmt::Write as _;
use std::ops::Range;
use std::sync::LazyLock;

use regex::{Captures, Regex};

use super::js;
use super::svg_color::{KEYS, normalize};

/// Characters of a value without quotes.
const BARE: &str = "[^\\s\"'=<>`]";
/// JavaScript's `.`.
const ANY: &str = "[^\\n\\r\\x{2028}\\x{2029}]";

// Places in `PATTERNS`, and of the parameters in `KEYS`.
const COLOR: usize = 0;
const STROKE: usize = 1;
const FILL: usize = 2;
const STROKE_WIDTH: usize = 3;
const OPACITY: usize = 4;
const STROKE_OPACITY: usize = 5;
const FILL_OPACITY: usize = 6;
const STROKE_LINECAP: usize = 7;
const STROKE_LINEJOIN: usize = 8;

/// The first value of each parameter that says how to paint.
#[derive(Debug, Default)]
pub struct Paint([Option<String>; KEYS.len()]);

impl Paint {
    /// `get` returns a query parameter. Values that are not paint are ignored.
    pub fn from_query(get: impl Fn(&str) -> Option<String>) -> Self {
        let hyphenated = |key: &str| key.chars().flat_map(|c| c.is_ascii_uppercase().then_some('-').into_iter().chain([c.to_ascii_lowercase()])).collect::<String>();
        Self(std::array::from_fn(|i| normalize(i, get(KEYS[i]).or_else(|| get(&hyphenated(KEYS[i]))).as_deref())))
    }

    /// `svg` painted anew.
    #[must_use]
    pub fn apply(&self, svg: &str) -> String {
        let [color, stroke, fill, stroke_width, opacity, stroke_opacity, fill_opacity, linecap, linejoin] = self.0.each_ref().map(Option::as_deref);
        let mut out = svg.to_owned();
        let mut set = |property: usize, value: Option<&str>, keep: fn(&str) -> bool, root: bool| {
            if let Some(value) = value {
                let patterns = &PATTERNS[property];
                out = replace_value(&out, patterns, value, keep);
                if root {
                    out = upsert_root(&out, patterns, value);
                }
            }
        };
        let any: fn(&str) -> bool = |_| false;
        set(COLOR, color.or(fill).or(stroke), any, true);
        set(STROKE, color, keeps_paint, false);
        set(FILL, color, keeps_paint, true);
        set(STROKE, stroke, keeps_paint, false);
        set(FILL, fill, keeps_paint, true);
        set(STROKE_WIDTH, stroke_width, any, false);
        set(OPACITY, opacity, any, true);
        set(STROKE_OPACITY, stroke_opacity, any, false);
        set(FILL_OPACITY, fill_opacity, any, true);
        set(STROKE_LINECAP, linecap, any, false);
        set(STROKE_LINEJOIN, linejoin, any, false);
        out
    }
}

/// `shouldPreservePaintValueForExplicitColor`.
fn keeps_paint(value: &str) -> bool {
    let value = js::trim(value).to_lowercase();
    matches!(value.as_str(), "none" | "context-fill" | "context-stroke" | "inherit" | "transparent") || value.starts_with("url(")
}

fn escape_attribute(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('\'', "&apos;").replace('<', "&lt;").replace('>', "&gt;")
}

fn escape_style(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '<' | '>' | '"' | '\'') {
            let _ = write!(out, "\\{:x} ", u32::from(c));
        } else {
            out.push(c);
        }
    }
    out
}

/// `mapSvgSections`: `transform` everything but comments, told whether it is in a CDATA section.
fn map_sections(input: &str, mut transform: impl FnMut(&str, bool) -> String) -> String {
    let mut out = String::with_capacity(input.len());
    let (mut cursor, mut start) = (0, 0);
    while let Some(marker) = input[cursor..].find("<!").map(|i| i + cursor) {
        let rest = &input[marker..];
        let (comment, open, close) = if rest.starts_with("<!--") {
            (true, 4, "-->")
        } else if rest.starts_with("<![CDATA[") {
            (false, 9, "]]>")
        } else {
            cursor = marker + 2;
            continue;
        };
        let Some(end) = rest[open..].find(close).map(|i| marker + open + i + 3) else { break };
        out.push_str(&transform(&input[start..marker], false));
        let section = &input[marker..end];
        if comment {
            out.push_str(section);
        } else {
            out.push_str(&transform(section, true));
        }
        (cursor, start) = (end, end);
    }
    out.push_str(&transform(&input[start..], false));
    out
}

/// Where a property's values are.
struct Patterns {
    name: &'static str,
    /// In an attribute: in double quotes, in single quotes, bare.
    attribute: [Regex; 3],
    /// In a style, with the white space around.
    style: Regex,
}

static PATTERNS: LazyLock<[Patterns; 9]> = LazyLock::new(|| {
    ["color", "stroke", "fill", "stroke-width", "opacity", "stroke-opacity", "fill-opacity", "stroke-linecap", "stroke-linejoin"].map(|name| Patterns {
        name,
        attribute: attribute_patterns(name),
        style: Regex::new(&format!("((?i-u:{name})\\s*:)([^;\"'}}]+)")).expect("regex"),
    })
});
static ROOT: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i-u:<svg)(?-u:\\b)([^>]*)>").expect("regex"));

fn attribute_patterns(name: &str) -> [Regex; 3] {
    [format!("(\\s(?i-u:{name})\\s*=\\s*\"){ANY}*?\""), format!("(\\s(?i-u:{name})\\s*=\\s*'){ANY}*?'"), format!("(\\s(?i-u:{name})\\s*=\\s*){BARE}+")]
        .map(|p| Regex::new(&p).expect("regex"))
}

/// The bare value's part of what the bare pattern matched, if a value ends there: before white
/// space, `>` or `/>`.
fn bare_value(input: &str, prefix_end: usize, end: usize) -> Option<Range<usize>> {
    let next = input[end..].chars().next()?;
    if next == '>' && end - prefix_end > 1 && input[..end].ends_with('/') {
        return Some(prefix_end..end - 1);
    }
    (next == '>' || next.is_whitespace()).then_some(prefix_end..end)
}

/// Replace what `pattern`'s matches in `input` select, all or the first; `None` if nothing did.
fn splice(input: &str, pattern: &Regex, all: bool, mut select: impl FnMut(&Captures<'_>) -> Option<(Range<usize>, String)>) -> Option<String> {
    let mut out = String::with_capacity(input.len());
    let (mut at, mut copied, mut found) = (0, 0, false);
    while let Some(captures) = pattern.captures_at(input, at) {
        // Without a value the next match may start right after this one's first character.
        let start = captures.get_match().start();
        at = start + input[start..].chars().next().map_or(1, char::len_utf8);
        if let Some((range, value)) = select(&captures) {
            out.push_str(&input[copied..range.start]);
            out.push_str(&value);
            copied = range.end;
            at = range.end;
            found = true;
            if !all {
                break;
            }
        }
    }
    out.push_str(&input[copied..]);
    found.then_some(out)
}

/// One of [`attribute_patterns`] applied to `input`.
fn replace_attribute(input: &str, pattern: &Regex, bare: bool, value: &str, keep: fn(&str) -> bool, all: bool) -> Option<String> {
    splice(input, pattern, all, |captures| {
        let (start, end) = (captures[1].len() + captures.get_match().start(), captures.get_match().end());
        let range = if bare { bare_value(input, start, end)? } else { start..end - 1 };
        let new = if keep(&input[range.clone()]) {
            input[range.clone()].to_owned()
        } else if bare {
            format!("\"{value}\"")
        } else {
            value.to_owned()
        };
        Some((range, new))
    })
}

/// `replaceSvgValue`: in attributes, then in styles.
fn replace_value(input: &str, patterns: &Patterns, value: &str, keep: fn(&str) -> bool) -> String {
    let escaped = |cdata| if cdata { escape_style(value) } else { escape_attribute(value) };
    let output = map_sections(input, |section, cdata| {
        let value = escaped(cdata);
        patterns.attribute.iter().enumerate().fold(section.to_owned(), |s, (i, p)| replace_attribute(&s, p, i == 2, &value, keep, true).unwrap_or(s))
    });
    map_sections(&output, |section, cdata| {
        let value = escaped(cdata);
        splice(section, &patterns.style, true, |captures| {
            let whole = captures.get(2)?;
            let text = whole.as_str();
            let trimmed = text.trim();
            // White space alone is a value of one character.
            let start = if trimmed.is_empty() { text.char_indices().next_back()?.0 } else { text.len() - text.trim_start().len() };
            let end = if trimmed.is_empty() { text.len() } else { start + trimmed.len() };
            let range = whole.start() + start..whole.start() + end;
            let old = &section[range.clone()];
            Some((range.clone(), if keep(old) { old.to_owned() } else { value.clone() }))
        })
        .unwrap_or_else(|| section.to_owned())
    })
}

/// `upsertRootAttribute`: on the first `<svg>`.
fn upsert_root(input: &str, patterns: &Patterns, value: &str) -> String {
    let value = escape_attribute(value);
    let Some(attributes) = ROOT.captures(input).and_then(|c| c.get(1)) else { return input.to_owned() };
    let old = attributes.as_str();
    let new = patterns
        .attribute
        .iter()
        .enumerate()
        .find_map(|(i, p)| replace_attribute(old, p, i == 2, &value, |_| false, false))
        .unwrap_or_else(|| format!("{old} {}=\"{value}\"", patterns.name));
    // The tag is written anew, in lower case.
    let tag = attributes.start() - "<svg".len();
    format!("{}<svg{new}{}", &input[..tag], &input[attributes.end()..])
}
