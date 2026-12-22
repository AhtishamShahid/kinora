//! Python's `html.unescape` and `html.parser.HTMLParser` (CPython 3.11.18,
//! the old stack's runtime) for the generation helpers that depend on their
//! exact behaviour: Smart slide checks and web search text cleaning.
//!
//! The entity tables come from `html.entities.html5`, `html._invalid_charrefs`
//! and `html._invalid_codepoints` (`tools/generation/gen_html_entities.py`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

struct Tables {
    html5: HashMap<String, String>,
    invalid_charrefs: HashMap<u32, String>,
    invalid_codepoints: HashSet<u32>,
}

fn decode_cps(s: &str) -> String {
    s.split('+').filter(|p| !p.is_empty()).filter_map(|h| u32::from_str_radix(h, 16).ok().and_then(char::from_u32)).collect()
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let mut t = Tables { html5: HashMap::new(), invalid_charrefs: HashMap::new(), invalid_codepoints: HashSet::new() };
    for line in include_str!("html_entities.txt").lines() {
        let mut parts = line.split('\t');
        match (parts.next(), parts.next(), parts.next()) {
            (Some("e"), Some(name), Some(cps)) => {
                t.html5.insert(name.to_owned(), decode_cps(cps));
            }
            (Some("r"), Some(num), cps) => {
                if let Ok(n) = num.parse() {
                    t.invalid_charrefs.insert(n, decode_cps(cps.unwrap_or("")));
                }
            }
            (Some("c"), Some(num), _) => {
                if let Ok(n) = num.parse() {
                    t.invalid_codepoints.insert(n);
                }
            }
            _ => {}
        }
    }
    t
});

static CHARREF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&(#[0-9]+;?|#[xX][0-9a-fA-F]+;?|[^\t\n\x0c <&#;]{1,32};?)").unwrap_or_else(|e| panic!("{e}")));

/// `int(digits, radix)` clamped: anything past U+10FFFF behaves the same.
fn parse_num(digits: &str, radix: u32) -> u64 {
    let mut n: u64 = 0;
    for c in digits.chars() {
        n = n.saturating_mul(u64::from(radix)).saturating_add(u64::from(c.to_digit(radix).unwrap_or(0)));
        if n > 0x0011_0000 {
            return 0x0011_0000;
        }
    }
    n
}

fn replace_charref(s: &str) -> String {
    let t = &*TABLES;
    if let Some(rest) = s.strip_prefix('#') {
        let num = match rest.strip_prefix(['x', 'X']) {
            Some(hex) => parse_num(hex.trim_end_matches(';'), 16),
            None => parse_num(rest.trim_end_matches(';'), 10),
        };
        let num32 = u32::try_from(num).unwrap_or(u32::MAX);
        if let Some(r) = t.invalid_charrefs.get(&num32) {
            return r.clone();
        }
        if (0xD800..=0xDFFF).contains(&num) || num > 0x0010_FFFF {
            return "\u{FFFD}".into();
        }
        if t.invalid_codepoints.contains(&num32) {
            return String::new();
        }
        return char::from_u32(num32).map(String::from).unwrap_or_default();
    }
    if let Some(v) = t.html5.get(s) {
        return v.clone();
    }
    // The longest matching name, as the standard defines it.
    let idx: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    for x in (2..idx.len()).rev() {
        if let Some(v) = t.html5.get(&s[..idx[x]]) {
            return format!("{v}{}", &s[idx[x]..]);
        }
    }
    format!("&{s}")
}

/// `html.unescape`.
#[must_use]
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    CHARREF.replace_all(s, |c: &regex::Captures<'_>| replace_charref(&c[1])).into_owned()
}

/// Python's `str.isspace` for one character (what `str.split()` splits on).
#[must_use]
pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// `str.split()` without arguments.
pub fn py_split(s: &str) -> impl Iterator<Item = &str> {
    s.split(is_py_space).filter(|p| !p.is_empty())
}

/// `" ".join(s.split())`.
#[must_use]
pub fn collapse_ws(s: &str) -> String {
    py_split(s).collect::<Vec<_>>().join(" ")
}

/// `str.strip()`.
#[must_use]
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

// ------------------------------------------------------------------ HTMLParser

/// What `HTMLParser` reports (the handlers the callers override).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    StartTag(String, Vec<(String, Option<String>)>),
    StartEndTag(String, Vec<(String, Option<String>)>),
    EndTag(String),
    Data(String),
    Comment(String),
    Decl(String),
    Pi(String),
    UnknownDecl(String),
}

fn fre(p: &str) -> fancy_regex::Regex {
    fancy_regex::Regex::new(p).unwrap_or_else(|e| panic!("invalid regex {p}: {e}"))
}

static TAGFIND: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fre(r"([a-zA-Z][^\t\n\r\x0c />]*)(?:[\t\n\r\x0c ]|/(?!>))*"));
static ATTRFIND: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fre(concat!(
        r#"((?<=['"\t\n\r\x0c /])[^\t\n\r\x0c />][^\t\n\r\x0c /=>]*)"#,
        r#"([\t\n\r\x0c ]*=[\t\n\r\x0c ]*('[^']*'|"[^"]*"|(?!['"])[^>\t\n\r\x0c ]*))?"#,
        r"(?:[\t\n\r\x0c ]|/(?!>))*",
    ))
});
static LOCATETAGEND: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
    fre(concat!(
        r"[a-zA-Z][^\t\n\r\x0c />]*[\t\n\r\x0c /]*",
        r#"(?:(?<=['"\t\n\r\x0c /])[^\t\n\r\x0c />][^\t\n\r\x0c /=>]*"#,
        r#"(?:[\t\n\r\x0c ]*=[\t\n\r\x0c ]*(?:'[^']*'|"[^"]*"|(?!['"])[^>\t\n\r\x0c ]*))?"#,
        r"[\t\n\r\x0c /]*)*>?",
    ))
});
static COMMENTCLOSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"--!?>").unwrap_or_else(|e| panic!("{e}")));
static AMP_TERMINATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\t\n\r\x0c ;]").unwrap_or_else(|e| panic!("{e}")));

/// `pattern.match(text, pos)`: the captures of a match starting at `pos`
/// (look-behind still sees the text before `pos`).
fn match_at<'t>(re: &fancy_regex::Regex, text: &'t str, pos: usize) -> Option<fancy_regex::Captures<'t>> {
    let c = re.captures_from_pos(text, pos).ok().flatten()?;
    (c.get(0)?.start() == pos).then_some(c)
}

fn starts_with_letter(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
}

const CDATA_CONTENT_ELEMENTS: &[&str] = &["script", "style", "xmp", "iframe", "noembed", "noframes"];
const RCDATA_CONTENT_ELEMENTS: &[&str] = &["textarea", "title"];

/// `HTMLParser(convert_charrefs=True)` after one `feed()` (without
/// `close()`): the events, in order. Unfinished constructs at the end of
/// the input stay unreported, as in Python.
#[derive(Default)]
pub struct Parser {
    cdata_elem: Option<String>,
    escapable: bool,
    events: Vec<Event>,
}

impl Parser {
    /// Feed `data` once and return the events.
    #[must_use]
    pub fn feed(data: &str) -> Vec<Event> {
        let mut p = Self { cdata_elem: None, escapable: true, events: Vec::new() };
        p.goahead(data, false);
        p.events
    }

    /// `feed(data); close()`.
    #[must_use]
    pub fn feed_and_close(data: &str) -> Vec<Event> {
        let mut p = Self { cdata_elem: None, escapable: true, events: Vec::new() };
        let rest = p.goahead(data, false);
        p.goahead(&data[rest..], true);
        p.events
    }

    fn data(&mut self, s: &str, unescaped: bool) {
        let d = if unescaped { unescape(s) } else { s.to_owned() };
        self.events.push(Event::Data(d));
    }

    /// The position of the next `</elem` followed by a tag-name end, in CDATA mode.
    fn find_cdata_end(raw: &str, from: usize, elem: &str) -> Option<usize> {
        let lower = raw.as_bytes();
        let pat = format!("</{elem}");
        let mut i = from;
        while i + pat.len() <= raw.len() {
            let off = raw[i..].find('<')?;
            let at = i + off;
            if at + pat.len() <= raw.len()
                && lower[at..at + pat.len()].eq_ignore_ascii_case(pat.as_bytes())
                && matches!(lower.get(at + pat.len()), Some(b'\t' | b'\n' | b'\r' | b'\x0c' | b' ' | b'/' | b'>'))
            {
                return Some(at);
            }
            i = at + 1;
        }
        None
    }

    /// `goahead(end)`; returns how much of `raw` was consumed.
    fn goahead(&mut self, raw: &str, end: bool) -> usize {
        let n = raw.len();
        let mut i = 0;
        while i < n {
            let j;
            if let Some(elem) = self.cdata_elem.clone() {
                // `plaintext`: `interesting = \Z`, so everything is data.
                let found = if elem == "plaintext" { Some(n) } else { Self::find_cdata_end(raw, i, &elem) };
                match found {
                    Some(m) => j = m,
                    None => break,
                }
            } else if let Some(off) = raw[i..].find('<') {
                j = i + off;
            } else {
                // A charref may be cut in half at the end: look for an '&'
                // in the last 34 characters with no terminator after it.
                let window_start = raw[i..].char_indices().rev().nth(33).map_or(i, |(o, _)| i + o);
                if let Some(amp) = raw[window_start..].rfind('&').map(|o| window_start + o)
                    && !AMP_TERMINATOR.is_match(&raw[amp..])
                {
                    break;
                }
                j = n;
            }
            if i < j {
                let unescaped = self.escapable;
                self.data(&raw[i..j], unescaped);
            }
            i = j;
            if i == n {
                break;
            }
            let rest = &raw[i..];
            if !rest.starts_with('<') {
                // Only '<' is interesting with convert_charrefs.
                break;
            }
            let k: Option<usize> = if starts_with_letter(&rest[1..]) {
                self.parse_starttag(raw, i)
            } else if rest.starts_with("</") {
                self.parse_endtag(raw, i)
            } else if rest.starts_with("<!--") {
                self.parse_comment(raw, i)
            } else if rest.starts_with("<?") {
                raw[i + 2..].find('>').map(|o| {
                    self.events.push(Event::Pi(raw[i + 2..i + 2 + o].to_owned()));
                    i + 2 + o + 1
                })
            } else if rest.starts_with("<!") {
                self.parse_html_declaration(raw, i)
            } else if i + 1 < n || end {
                self.events.push(Event::Data("<".into()));
                Some(i + 1)
            } else {
                break;
            };
            if let Some(k) = k {
                i = k;
            } else {
                if !end {
                    break;
                }
                self.close_unfinished(raw, i);
                i = n;
            }
        }
        if end && i < n {
            let unescaped = self.escapable;
            self.data(&raw[i..n], unescaped);
            i = n;
        }
        i
    }

    /// The `k < 0` branch of `goahead` at EOF.
    fn close_unfinished(&mut self, raw: &str, i: usize) {
        let rest = &raw[i..];
        let n = raw.len();
        if starts_with_letter(&rest[1..]) {
        } else if let Some(after) = rest.strip_prefix("</") {
            if i + 2 == n {
                self.events.push(Event::Data("</".into()));
            } else if !starts_with_letter(after) {
                self.events.push(Event::Comment(after.to_owned()));
            }
        } else if rest.starts_with("<!--") {
            let mut j = n;
            for suffix in ["--!", "--", "-"] {
                if raw[i + 4..].ends_with(suffix) {
                    j -= suffix.len();
                    break;
                }
            }
            self.events.push(Event::Comment(raw[i + 4..j.max(i + 4)].to_owned()));
        } else if rest.starts_with("<![CDATA[") {
            self.events.push(Event::UnknownDecl(rest[3..].to_owned()));
        } else if rest.len() >= 9 && rest.is_char_boundary(9) && rest[..9].eq_ignore_ascii_case("<!doctype") {
            self.events.push(Event::Decl(rest[2..].to_owned()));
        } else if let Some(after) = rest.strip_prefix("<!") {
            self.events.push(Event::Comment(after.to_owned()));
        } else if let Some(after) = rest.strip_prefix("<?") {
            self.events.push(Event::Pi(after.to_owned()));
        }
    }

    fn parse_html_declaration(&mut self, raw: &str, i: usize) -> Option<usize> {
        let rest = &raw[i..];
        if rest.starts_with("<!--") {
            return self.parse_comment(raw, i);
        }
        if rest.starts_with("<![CDATA[") {
            let j = raw[i + 9..].find("]]>")? + i + 9;
            self.events.push(Event::UnknownDecl(raw[i + 3..j].to_owned()));
            return Some(j + 3);
        }
        if rest.len() >= 9 && rest.is_char_boundary(9) && rest[..9].eq_ignore_ascii_case("<!doctype") {
            let gt = raw[i + 9..].find('>')? + i + 9;
            self.events.push(Event::Decl(raw[i + 2..gt].to_owned()));
            return Some(gt + 1);
        }
        if rest.starts_with("<![") {
            let j = raw[i + 3..].find('>')? + i + 3;
            if raw[..j].ends_with(']') {
                self.events.push(Event::UnknownDecl(raw[i + 3..j - 1].to_owned()));
            } else {
                self.events.push(Event::Comment(raw[i + 2..j].to_owned()));
            }
            return Some(j + 1);
        }
        self.parse_bogus_comment(raw, i)
    }

    fn parse_comment(&mut self, raw: &str, i: usize) -> Option<usize> {
        let (start, end) = if let Some(m) = COMMENTCLOSE.find_at(raw, i + 4) {
            (m.start(), m.end())
        } else {
            // commentabruptclose: `-?>` right after `<!--`.
            let r = &raw[i + 4..];
            if r.starts_with("->") {
                (i + 4, i + 6)
            } else if r.starts_with('>') {
                (i + 4, i + 5)
            } else {
                return None;
            }
        };
        self.events.push(Event::Comment(raw[i + 4..start].to_owned()));
        Some(end)
    }

    fn parse_bogus_comment(&mut self, raw: &str, i: usize) -> Option<usize> {
        let pos = raw[i + 2..].find('>')? + i + 2;
        self.events.push(Event::Comment(raw[i + 2..pos].to_owned()));
        Some(pos + 1)
    }

    fn check_for_whole_start_tag(raw: &str, from: usize) -> Option<usize> {
        let m = match_at(&LOCATETAGEND, raw, from)?;
        let j = m.get(0)?.end();
        raw[..j].ends_with('>').then_some(j)
    }

    fn parse_starttag(&mut self, raw: &str, i: usize) -> Option<usize> {
        let endpos = Self::check_for_whole_start_tag(raw, i + 1)?;
        let tm = match_at(&TAGFIND, raw, i + 1)?;
        let mut k = tm.get(0)?.end();
        let tag = tm.get(1)?.as_str().to_lowercase();
        let mut attrs = Vec::new();
        while k < endpos {
            let Some(m) = match_at(&ATTRFIND, raw, k) else { break };
            let name = m.get(1).map_or("", |x| x.as_str()).to_lowercase();
            let value = match (m.get(2), m.get(3)) {
                (Some(_), Some(v)) => {
                    let v = v.as_str();
                    let unquoted = if v.len() >= 2 && ((v.starts_with('\'') && v.ends_with('\'')) || (v.starts_with('"') && v.ends_with('"'))) {
                        &v[1..v.len() - 1]
                    } else if v == "'" || v == "\"" {
                        // `attrvalue[:1] == "'" == attrvalue[-1:]` holds for a lone quote.
                        ""
                    } else {
                        v
                    };
                    Some(if unquoted.is_empty() { String::new() } else { unescape(unquoted) })
                }
                _ => None,
            };
            attrs.push((name, value));
            let e = m.get(0).map_or(k, |x| x.end());
            if e == k {
                break;
            }
            k = e;
        }
        let end = py_strip(&raw[k..endpos]);
        if end != ">" && end != "/>" {
            self.events.push(Event::Data(raw[i..endpos].to_owned()));
            return Some(endpos);
        }
        if end.ends_with("/>") {
            self.events.push(Event::StartEndTag(tag, attrs));
        } else {
            let t = tag.clone();
            self.events.push(Event::StartTag(tag, attrs));
            if CDATA_CONTENT_ELEMENTS.contains(&t.as_str()) || t == "plaintext" {
                self.set_cdata_mode(&t, false);
            } else if RCDATA_CONTENT_ELEMENTS.contains(&t.as_str()) {
                self.set_cdata_mode(&t, true);
            }
        }
        Some(endpos)
    }

    fn set_cdata_mode(&mut self, elem: &str, escapable: bool) {
        self.cdata_elem = Some(elem.to_lowercase());
        self.escapable = escapable;
    }

    fn parse_endtag(&mut self, raw: &str, i: usize) -> Option<usize> {
        raw[i + 2..].find('>')?;
        if !starts_with_letter(&raw[i + 2..]) {
            if raw[i + 2..].starts_with('>') {
                return Some(i + 3);
            }
            return self.parse_bogus_comment(raw, i);
        }
        let m = match_at(&LOCATETAGEND, raw, i + 2)?;
        let j = m.get(0)?.end();
        if !raw[..j].ends_with('>') {
            return None;
        }
        let tag = match_at(&TAGFIND, raw, i + 2)?.get(1)?.as_str().to_lowercase();
        self.events.push(Event::EndTag(tag));
        self.cdata_elem = None;
        self.escapable = true;
        Some(j)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_matches_python_basics() {
        assert_eq!(unescape("&amp;&lt;&gt;&quot;&#39;"), "&<>\"'");
        assert_eq!(unescape("&ampfoo &notit; &#x110000; &#128; &#0;"), "&foo ¬it; \u{FFFD} \u{20AC} \u{FFFD}");
        assert_eq!(unescape("&unknown; &"), "&unknown; &");
    }

    #[test]
    fn parser_reports_tags_and_data() {
        let ev = Parser::feed("<p class='a' hidden>x &amp; y<br/></p><script>a<b</script>");
        assert_eq!(ev[0], Event::StartTag("p".into(), vec![("class".into(), Some("a".into())), ("hidden".into(), None)]));
        assert_eq!(ev[1], Event::Data("x & y".into()));
        assert_eq!(ev[2], Event::StartEndTag("br".into(), vec![]));
        assert_eq!(ev[5], Event::Data("a<b".into()));
    }
}
