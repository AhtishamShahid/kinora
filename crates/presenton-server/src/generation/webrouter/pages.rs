//! What WebRouter reads off an extracted page and a URL, whichever backend
//! fetched it: the bounded snippet (`snippet.py`), a markdown page's title
//! (`_title_markdown.py`, `_extract_title.py`), the pages that are not the
//! page asked for (`_error_pages.py`) and which requested URL an echoed URL
//! answers (`_url_match.py`).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;

use super::Kind;
use crate::generation::pyhtml::{collapse_ws, is_py_space, unescape};

/// `SNIPPET_LIMIT`.
const SNIPPET_LIMIT: usize = 500;

/// `as_snippet(text)`: at most 500 characters, cut at whitespace, ellipsis included.
#[must_use]
pub fn as_snippet(text: &str) -> String {
    if text.chars().count() <= SNIPPET_LIMIT {
        return text.to_owned();
    }
    let head: String = text.chars().take(SNIPPET_LIMIT - 1).collect();
    // `re.search(r"\s\S*\Z", head)`: the last whitespace character.
    let cut = head.char_indices().filter(|(_, c)| is_py_space(*c)).map(|(i, _)| i).next_back();
    let kept = match cut {
        Some(i) if i > 0 => &head[..i],
        _ => head.as_str(),
    };
    format!("{}\u{2026}", kept.trim_end_matches(is_py_space))
}

/// `str.splitlines()`.
#[must_use]
pub fn splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if matches!(c, '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            out.push(&s[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' && it.peek().is_some_and(|(_, n)| *n == '\n') {
                it.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

// ------------------------------------------------------------------ markdown title

static FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}(?:(?:[-+*]|\d{1,9}[.)])[ \t]+)*(`{3,}|~{3,})(.*)$").expect("regex"));
static CLOSING_FENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}(`{3,}|~{3,})(.*)$").expect("regex"));
static H1: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}#[ \t]+(.*)$").expect("regex"));
static ATX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}#{1,6}(?:[ \t]|$)").expect("regex"));
static SETEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^ {0,3}=+[ \t]*$").expect("regex"));
static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r##"(?s)\\([!"#$%&'()*+,\-./:;<=>?@\[\\\]^_`{|}~])|`+|\*+|_+|!?\[|\]\(|[()]|[^\\`*_!\[\]()]+|."##).expect("regex")
});
const MAX_TITLE: usize = 1000;

/// `_title_markdown.page_title`: the first H1 outside a code fence, inline formatting removed.
#[must_use]
pub fn markdown_h1(content: &str) -> String {
    let mut fence = String::new();
    let mut previous: &str = "";
    for line in splitlines(content) {
        let marker = if fence.is_empty() { FENCE.captures(line) } else { CLOSING_FENCE.captures(line) };
        if !fence.is_empty() {
            if let Some(m) = &marker {
                let run = &m[1];
                if run.chars().next() == fence.chars().next() && run.len() >= fence.len() && py_strip(&m[2]).is_empty() {
                    fence.clear();
                }
            }
            continue;
        }
        if let Some(m) = &marker
            && (!m[1].starts_with('`') || !m[2].contains('`'))
        {
            m[1].clone_into(&mut fence);
            previous = "";
            continue;
        }
        if let Some(h) = H1.captures(line) {
            let mut text = py_strip(h.get(1).map_or("", |g| g.as_str()));
            let unmarked = text.trim_end_matches('#');
            if unmarked != text && (unmarked.is_empty() || unmarked.ends_with([' ', '\t'])) {
                text = unmarked.trim_end_matches(is_py_space);
            }
            if text.chars().count() <= MAX_TITLE {
                let title = inline(text);
                let title = py_strip(&title);
                if !title.is_empty() {
                    return title.to_owned();
                }
            }
            previous = "";
            continue;
        }
        if SETEXT.is_match(line) && !py_strip(previous).is_empty() && !previous.starts_with("    ") && !previous.starts_with('\t') {
            let text = py_strip(previous);
            if text.chars().count() <= MAX_TITLE {
                let title = inline(text);
                let title = py_strip(&title);
                if !title.is_empty() {
                    return title.to_owned();
                }
            }
            previous = "";
            continue;
        }
        previous = if ATX.is_match(line) { "" } else { line };
    }
    String::new()
}

struct Tok<'a> {
    text: &'a str,
    escaped: Option<&'a str>,
    start: usize,
    end: usize,
}

fn inline(text: &str) -> String {
    let tokens: Vec<Tok<'_>> = TOKEN
        .captures_iter(text)
        .map(|c| {
            let m = c.get(0).expect("match");
            Tok { text: m.as_str(), escaped: c.get(1).map(|g| g.as_str()), start: m.start(), end: m.end() }
        })
        .collect();
    let (code, links) = pairs(&tokens);
    let mut parts: Vec<String> = Vec::new();
    let mut brackets: Vec<usize> = Vec::new();
    let mut emphasis: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut index = 0;
    while index < tokens.len() {
        let tok = &tokens[index];
        if let Some(&closing) = code.get(&index) {
            parts.push(text[tok.end..tokens[closing].start].to_owned());
            index = closing + 1;
            continue;
        }
        if tok.text == "[" || tok.text == "![" {
            brackets.push(parts.len());
        } else if tok.text == "](" && !brackets.is_empty() && links.contains_key(&index) {
            let at = brackets.pop().expect("bracket");
            parts[at].clear();
            index = links[&index] + 1;
            continue;
        }
        if tok.text.starts_with(['*', '_']) {
            let before = text[..tok.start].chars().next_back().unwrap_or(' ');
            let after = text[tok.end..].chars().next().unwrap_or(' ');
            let stack = emphasis.entry(tok.text).or_default();
            let intraword = tok.text.starts_with('_') && before.is_alphanumeric() && after.is_alphanumeric();
            if !stack.is_empty() && !is_py_space(before) && !intraword {
                let at = stack.pop().expect("stack");
                parts[at].clear();
            } else {
                if !is_py_space(after) && !intraword {
                    stack.push(parts.len());
                }
                parts.push(tok.text.to_owned());
            }
        } else {
            parts.push(tok.escaped.unwrap_or(tok.text).to_owned());
        }
        index += 1;
    }
    parts.concat()
}

fn pairs(tokens: &[Tok<'_>]) -> (HashMap<usize, usize>, HashMap<usize, usize>) {
    let mut code = HashMap::new();
    let mut next_code: HashMap<&str, usize> = HashMap::new();
    for (index, tok) in tokens.iter().enumerate().rev() {
        if tok.text.starts_with('`') {
            if let Some(&n) = next_code.get(tok.text) {
                code.insert(index, n);
            }
            next_code.insert(tok.text, index);
        }
    }
    let mut links = HashMap::new();
    let mut parens = Vec::new();
    for (index, tok) in tokens.iter().enumerate() {
        if tok.text == "(" || tok.text == "](" {
            parens.push(index);
        } else if tok.text == ")"
            && let Some(open) = parens.pop()
        {
            links.insert(open, index);
        }
    }
    (code, links)
}

/// `_extract_title._clean`: entities decoded, whitespace runs one space.
#[must_use]
pub fn clean_title(text: &str) -> String {
    collapse_ws(&unescape(text))
}

/// `page_title(document)` for a markdown document.
#[must_use]
pub fn markdown_title(content: &str) -> String {
    clean_title(&markdown_h1(content))
}

// ------------------------------------------------------------------ urlsplit

/// `urllib.parse.urlsplit` (Python 3.11), for the URLs WebRouter reads.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Split {
    pub scheme: String,
    pub netloc: String,
    pub path: String,
    pub query: String,
    pub fragment: String,
}

#[must_use]
pub fn urlsplit(url: &str) -> Split {
    let url: String = url.trim_start_matches(|c: char| c <= ' ').chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let mut rest = url.as_str();
    let mut scheme = String::new();
    if let Some(i) = rest.find(':') {
        let cand = &rest[..i];
        if cand.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && cand.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            scheme = cand.to_ascii_lowercase();
            rest = &rest[i + 1..];
        }
    }
    let mut netloc = String::new();
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        after[..end].clone_into(&mut netloc);
        rest = &after[end..];
    }
    let (rest, fragment) = rest.split_once('#').map_or((rest, ""), |(a, b)| (a, b));
    let (path, query) = rest.split_once('?').map_or((rest, ""), |(a, b)| (a, b));
    Split { scheme, netloc, path: path.to_owned(), query: query.to_owned(), fragment: fragment.to_owned() }
}

impl Split {
    /// `.hostname`: lower-cased, without user info, brackets or port; `None` when empty.
    #[must_use]
    pub fn hostname(&self) -> Option<String> {
        let hostinfo = self.netloc.rsplit_once('@').map_or(self.netloc.as_str(), |(_, h)| h);
        let host = if let Some((_, bracketed)) = hostinfo.split_once('[') {
            bracketed.split_once(']').map_or(bracketed, |(h, _)| h)
        } else {
            hostinfo.split_once(':').map_or(hostinfo, |(h, _)| h)
        };
        (!host.is_empty()).then(|| host.to_lowercase())
    }

    /// `urlunsplit`.
    #[must_use]
    pub fn unsplit(&self) -> String {
        let mut url = self.path.clone();
        if !self.netloc.is_empty() || (!self.scheme.is_empty() && USES_NETLOC.contains(&self.scheme.as_str()) && !url.starts_with("//")) {
            if !url.is_empty() && !url.starts_with('/') {
                url.insert(0, '/');
            }
            url = format!("//{}{url}", self.netloc);
        }
        if !self.scheme.is_empty() {
            url = format!("{}:{url}", self.scheme);
        }
        if !self.query.is_empty() {
            url = format!("{url}?{}", self.query);
        }
        if !self.fragment.is_empty() {
            url = format!("{url}#{}", self.fragment);
        }
        url
    }
}

const USES_NETLOC: [&str; 18] =
    ["", "ftp", "http", "gopher", "nntp", "telnet", "imap", "wais", "file", "mms", "https", "shttp", "snews", "prospero", "rtsp", "rtspu", "rsync", "svn"];

// ------------------------------------------------------------------ URL matching

/// `bare_url`: scheme and host lower-cased, no fragment, no trailing slash, encoded as a fetcher sends it.
#[must_use]
pub fn bare_url(url: &str) -> String {
    let defrag = if url.contains('#') {
        let mut s = urlsplit(url);
        s.fragment.clear();
        s.unsplit()
    } else {
        url.to_owned()
    };
    let parts = urlsplit(&defrag);
    let netloc = idna_netloc(&parts.netloc.to_lowercase());
    Split {
        scheme: parts.scheme.to_lowercase(),
        netloc,
        path: encoded(parts.path.trim_end_matches('/')),
        query: encoded(&parts.query),
        fragment: String::new(),
    }
    .unsplit()
}

fn idna_netloc(netloc: &str) -> String {
    if netloc.is_ascii() {
        return netloc.to_owned();
    }
    let (userinfo, at, hostport) = match netloc.rsplit_once('@') {
        Some((u, h)) => (u, "@", h),
        None => ("", "", netloc),
    };
    let (host, colon, port) = match hostport.split_once(':') {
        Some((h, p)) => (h, ":", p),
        None => (hostport, "", ""),
    };
    match idna::domain_to_ascii(host) {
        Ok(ascii) if !ascii.is_empty() => format!("{userinfo}{at}{ascii}{colon}{port}"),
        _ => netloc.to_owned(),
    }
}

/// `_encoded`: non-ASCII and non-printable characters percent-encoded as UTF-8, every escape upper-cased.
fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' && i + 2 < bytes.len() && bytes[i + 1].is_ascii_hexdigit() && bytes[i + 2].is_ascii_hexdigit() {
            out.push('%');
            out.push(char::from(bytes[i + 1].to_ascii_uppercase()));
            out.push(char::from(bytes[i + 2].to_ascii_uppercase()));
            i += 3;
            continue;
        }
        if (0x21..0x7f).contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
        i += 1;
    }
    out
}

/// `asked_for(url, urls)` with the bare forms built once.
pub struct Matcher<'a> {
    urls: &'a [String],
    index: Option<HashMap<String, Vec<&'a str>>>,
}

impl<'a> Matcher<'a> {
    #[must_use]
    pub fn new(urls: &'a [String]) -> Self {
        Self { urls, index: None }
    }

    /// The requested URL `url` stands for, when exactly one does.
    pub fn owner(&mut self, url: &str) -> Option<&'a str> {
        if let Some(u) = self.urls.iter().find(|u| *u == url) {
            return Some(u.as_str());
        }
        let urls = self.urls;
        let index = self.index.get_or_insert_with(|| {
            let mut index: HashMap<String, Vec<&'a str>> = HashMap::new();
            for u in urls {
                let entry = index.entry(bare_url(u)).or_default();
                if !entry.contains(&u.as_str()) {
                    entry.push(u.as_str());
                }
            }
            index
        });
        match index.get(&bare_url(url)) {
            Some(found) if found.len() == 1 => Some(found[0]),
            _ => None,
        }
    }
}

/// `asked_for(url, urls)`.
#[must_use]
pub fn asked_for<'a>(url: &str, urls: &'a [String]) -> Option<&'a str> {
    Matcher::new(urls).owner(url)
}

/// `owners(answered, urls, also_claimed)`.
#[must_use]
pub fn owners(answered: &[&str], urls: &[String], also_claimed: &[&str]) -> Vec<Option<String>> {
    let mut m = Matcher::new(urls);
    let mut matched: Vec<Option<String>> = answered.iter().map(|u| m.owner(u).map(str::to_owned)).collect();
    let mut claimed: HashSet<String> = HashSet::new();
    for u in answered.iter().chain(also_claimed) {
        if let Some(o) = m.owner(u) {
            claimed.insert(o.to_owned());
        }
    }
    let unclaimed: Vec<&String> = urls.iter().filter(|u| !claimed.contains(*u)).collect();
    if matched.iter().filter(|o| o.is_none()).count() == 1 && unclaimed.len() == 1 {
        let at = matched.iter().position(Option::is_none).expect("none");
        matched[at] = Some(unclaimed[0].clone());
    }
    matched
}

// ------------------------------------------------------------------ error pages and junk

const MSG_LOGIN_WALL: &str = "the backend got a sign-in page instead of the page";
const MSG_CHALLENGE: &str = "the backend got a bot challenge instead of the page";
pub const MSG_NEAR_EMPTY: &str =
    "the page has almost no text: it may be a shell its scripts fill in, or a placeholder rather than the page";
pub const MSG_TRACKER_PIXEL: &str = "the backend got a tracking pixel instead of the page";
pub const MSG_OFF_SITE: &str = "the backend landed on another site than the one asked for";

static CHALLENGE_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        "(?i)^\\s*(?:just a moment|attention required|access denied|security check|are you a robot|verify(?:ing)? you are (?:a )?human|one more step|pardon our interruption|captcha)\\b[\\s.\u{2026}!?]*(?:$|[|\\-\u{2013}\u{2014}:\u{b7}])",
    )
    .expect("regex")
});
static LOGIN_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("(?i)^\\s*(?:\\w+\\s+)?(?:sign in|sign-in|signin|log in|log-in|login|sign up)\\b[\\s.\u{2026}!?]*(?:$|[|\\-\u{2013}\u{2014}:\u{b7},])")
        .expect("regex")
});
static PIXEL_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        "(?i)\\b1\\s*[x\u{d7}]\\s*1(?:\\s*px)?\\s+(?:transparent\\s+)?(?:image|pixel|gif|png)\\b|\\b(?:tracking|tracker|transparent|spacer)\\s+(?:pixel|gif|image)\\b",
    )
    .expect("regex")
});
const CHALLENGE_MARKERS: [&str; 9] = [
    "checking your browser before accessing",
    "enable javascript and cookies to continue",
    "verify you are human",
    "verifying you are human",
    "complete the security check",
    "cf-browser-verification",
    "cf_chl_",
    "please solve the captcha",
    "press & hold to confirm you are",
];
const LOGIN_MARKERS: [&str; 7] = [
    "sign in to continue",
    "sign in to view",
    "log in to continue",
    "login to continue",
    "log in to view",
    "you need to sign in",
    "join to view",
];
const WALL_MAX_CHARS: usize = 3000;
const NEAR_EMPTY_CHARS: usize = 64;
const PIXEL_MAX_CHARS: usize = 200;
const SHORTENERS: [&str; 10] = ["t.co", "bit.ly", "goo.gl", "tinyurl.com", "ow.ly", "lnkd.in", "buff.ly", "is.gd", "cutt.ly", "rebrand.ly"];
const COUNTRY_SECOND_LEVELS: [&str; 10] = ["ac", "co", "com", "edu", "go", "gov", "ne", "net", "or", "org"];

/// `str.casefold()` for matching ASCII markers: lower-casing plus the full
/// foldings that produce ASCII letters.
#[must_use]
pub fn casefold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\u{df}' | '\u{1e9e}' => out.push_str("ss"),
            '\u{17f}' => out.push('s'),
            '\u{fb00}' => out.push_str("ff"),
            '\u{fb01}' => out.push_str("fi"),
            '\u{fb02}' => out.push_str("fl"),
            '\u{fb03}' => out.push_str("ffi"),
            '\u{fb04}' => out.push_str("ffl"),
            '\u{fb05}' | '\u{fb06}' => out.push_str("st"),
            c => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// The facts of a page the screens read.
pub struct PageFacts<'a> {
    pub url: &'a str,
    pub title: &'a str,
    pub content: &'a str,
    pub status_code: Option<i64>,
}

/// `not_the_page(document)` for a markdown document.
#[must_use]
pub fn not_the_page(doc: &PageFacts<'_>) -> Option<String> {
    if let Some(status) = doc.status_code
        && status >= 400
    {
        return Some(format!("the page came back with status {status}"));
    }
    let path = urlsplit(doc.url).path;
    if path == "/authwall" || path.starts_with("/authwall/") {
        return Some(MSG_LOGIN_WALL.into());
    }
    if doc.content.chars().count() >= WALL_MAX_CHARS {
        return None;
    }
    if CHALLENGE_TITLE.is_match(doc.title) {
        return Some(MSG_CHALLENGE.into());
    }
    if LOGIN_TITLE.is_match(doc.title) {
        return Some(MSG_LOGIN_WALL.into());
    }
    let text = casefold(doc.content);
    if CHALLENGE_MARKERS.iter().any(|m| text.contains(m)) {
        return Some(MSG_CHALLENGE.into());
    }
    if LOGIN_MARKERS.iter().any(|m| text.contains(m)) {
        return Some(MSG_LOGIN_WALL.into());
    }
    None
}

/// `_failure(document, reason, asked)`'s kind: the site's own "gone" is `target`, else `upstream`.
#[must_use]
pub fn error_page_kind(doc: &PageFacts<'_>, asked: Option<&str>) -> Kind {
    let redirected = asked.is_some_and(|a| bare_url(a) != bare_url(doc.url));
    if matches!(doc.status_code, Some(404 | 410)) && !redirected { Kind::Target } else { Kind::Upstream }
}

/// `junk(document, asked)`.
#[must_use]
pub fn junk(doc: &PageFacts<'_>, asked: Option<&str>) -> Vec<&'static str> {
    let text = py_strip(doc.content);
    let n = text.chars().count();
    let pixel = n < PIXEL_MAX_CHARS && PIXEL_TEXT.is_match(&format!("{}\n{text}", doc.title));
    let mut out = Vec::new();
    if 0 < n && n < NEAR_EMPTY_CHARS {
        out.push(MSG_NEAR_EMPTY);
    }
    if pixel {
        out.push(MSG_TRACKER_PIXEL);
    }
    if asked.is_some_and(|a| off_site(a, doc.url)) {
        out.push(MSG_OFF_SITE);
    }
    out
}

fn off_site(asked: &str, landed: &str) -> bool {
    let host = urlsplit(asked).hostname().unwrap_or_default();
    let shortener = SHORTENERS.contains(&host.strip_prefix("www.").unwrap_or(&host));
    let (a, l) = (site(asked), site(landed));
    !shortener && !a.is_empty() && !l.is_empty() && a != l
}

fn site(url: &str) -> String {
    let host = urlsplit(url).hostname().unwrap_or_default();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    let country = n > 2 && labels[n - 1].chars().count() == 2 && COUNTRY_SECOND_LEVELS.contains(&labels[n - 2]);
    if n > 1 { labels[if country { n - 3 } else { n - 2 }].to_owned() } else { labels[0].to_owned() }
}
