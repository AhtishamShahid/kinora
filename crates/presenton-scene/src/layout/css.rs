//! CSS parsing, selector matching and the cascade, for the subset the deck document uses
//! (host CSS = Tailwind preflight + app utilities, `PDF_PRINT_STYLE`, `@font-face` rules,
//! the slide `<style>` and inline styles).
//!
//! Selectors that cannot match a static, non-interactive document (`:hover`, `:focus`,
//! unknown pseudo-classes, `::placeholder`, ...) never match. `@media` is evaluated against
//! the layout viewport; `@supports` is taken as true; `@container`, `@keyframes` and other
//! at-rules are dropped.

use std::collections::HashMap;

use super::dom::{Dom, NodeData};

/// A declaration (longhand, custom property, or shorthand pending `var()` substitution).
#[derive(Debug, Clone)]
pub struct Decl {
    pub name: String,
    pub value: String,
    pub important: bool,
}

#[derive(Debug, Clone)]
pub struct FontFace {
    pub family: String,
    pub src: Vec<String>,
    pub weight: (f32, f32),
    pub italic: bool,
}

#[derive(Debug, Default)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    pub font_faces: Vec<FontFace>,
}

#[derive(Debug)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub decls: Vec<Decl>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PseudoElement {
    Before,
    After,
    Other,
}

#[derive(Debug, Clone)]
pub struct Selector {
    /// Compounds from right to left; `combinators[i]` joins `compounds[i]` to `compounds[i+1]`.
    pub compounds: Vec<Compound>,
    pub combinators: Vec<Combinator>,
    pub specificity: (u32, u32, u32),
    pub pseudo: Option<PseudoElement>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    Adjacent,
    Sibling,
}

#[derive(Debug, Clone, Default)]
pub struct Compound {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSel>,
    pub pseudos: Vec<PseudoClass>,
    /// Contains something this engine treats as never matching.
    pub never: bool,
}

#[derive(Debug, Clone)]
pub struct AttrSel {
    pub name: String,
    pub op: Option<(char, String, bool)>,
}

#[derive(Debug, Clone)]
pub enum PseudoClass {
    Root,
    FirstChild,
    LastChild,
    OnlyChild,
    Empty,
    NthChild(i32, i32),
    NthLastChild(i32, i32),
    Not(Vec<Selector>),
    Is(Vec<Selector>),
}

/// Viewport used for `@media` and viewport units.
#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

// ---------------------------------------------------------------------------------------------
// Parsing

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(p) = rest.find("/*") {
        out.push_str(&rest[..p]);
        rest = rest[p + 2..].find("*/").map_or("", |e| &rest[p + 2 + e + 2..]);
    }
    out.push_str(rest);
    out
}

/// Index of the matching `}` for the block starting after `start` (which is just past `{`).
fn block_end(s: &[u8], mut i: usize) -> usize {
    let mut depth = 1;
    let mut quote = 0u8;
    while i < s.len() {
        let c = s[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else if c == b'\\' {
            i += 1;
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
        i += 1;
    }
    s.len()
}

/// Find the next `{` or `;` at top level from `i`.
fn next_brace_or_semi(s: &[u8], mut i: usize) -> (usize, u8) {
    let mut quote = 0u8;
    let mut paren = 0i32;
    while i < s.len() {
        let c = s[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else if c == b'\\' {
            i += 1;
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'(' {
            paren += 1;
        } else if c == b')' {
            paren -= 1;
        } else if paren <= 0 && (c == b'{' || c == b';' || c == b'}') {
            return (i, c);
        }
        i += 1;
    }
    (s.len(), 0)
}

impl Stylesheet {
    /// Parse a stylesheet; `@media` is evaluated against `vp`.
    #[must_use]
    pub fn parse(css: &str, vp: Viewport) -> Self {
        let mut sheet = Stylesheet::default();
        let css = strip_comments(css);
        sheet.parse_block(&css, vp);
        sheet
    }

    fn parse_block(&mut self, css: &str, vp: Viewport) {
        let b = css.as_bytes();
        let mut i = 0;
        while i < b.len() {
            while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b';' || b[i] == b'}') {
                i += 1;
            }
            if i >= b.len() {
                break;
            }
            let (p, c) = next_brace_or_semi(b, i);
            let prelude = css[i..p].trim();
            if c != b'{' {
                i = p + 1;
                continue;
            }
            let end = block_end(b, p + 1);
            let body = &css[p + 1..end.min(css.len())];
            i = end + 1;
            if let Some(at) = prelude.strip_prefix('@') {
                let (name, cond) = at.split_once(|c: char| c.is_ascii_whitespace() || c == '(').map_or((at, ""), |(n, _)| (n, &at[n.len()..]));
                match name.to_ascii_lowercase().as_str() {
                    "media" => {
                        if media_matches(cond, vp) {
                            self.parse_block(body, vp);
                        }
                    }
                    "supports" => {
                        if !cond.trim_start().starts_with("not") {
                            self.parse_block(body, vp);
                        }
                    }
                    "layer" => self.parse_block(body, vp),
                    "font-face" => {
                        if let Some(f) = parse_font_face(body) {
                            self.font_faces.push(f);
                        }
                    }
                    _ => {}
                }
                continue;
            }
            let selectors: Vec<Selector> = split_top(prelude, b',')
                .iter()
                .filter_map(|s| parse_selector(s.trim()))
                .collect();
            if selectors.is_empty() {
                continue;
            }
            let decls = parse_declarations(body);
            if decls.is_empty() {
                continue;
            }
            self.rules.push(Rule { selectors, decls });
        }
    }
}

fn media_matches(cond: &str, vp: Viewport) -> bool {
    // Comma = or.
    split_top(cond, b',').iter().any(|q| {
        let q = q.trim().to_ascii_lowercase();
        let (negate, q) = q.strip_prefix("not ").map_or((false, q.as_str()), |r| (true, r));
        let q = q.strip_prefix("only ").unwrap_or(q);
        let mut ok = true;
        for part in q.split(" and ") {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let r = if let Some(feat) = part.strip_prefix('(').and_then(|p| p.strip_suffix(')')) {
                let (k, v) = feat.split_once(':').map_or((feat.trim(), ""), |(k, v)| (k.trim(), v.trim()));
                let px = v.strip_suffix("px").and_then(|n| n.trim().parse::<f32>().ok())
                    .or_else(|| v.strip_suffix("rem").or_else(|| v.strip_suffix("em")).and_then(|n| n.trim().parse::<f32>().ok()).map(|n| n * 16.0));
                match (k, px) {
                    ("min-width", Some(n)) => vp.width >= n,
                    ("max-width", Some(n)) => vp.width <= n,
                    ("min-height", Some(n)) => vp.height >= n,
                    ("max-height", Some(n)) => vp.height <= n,
                    ("width" | "height", _) => false,
                    ("hover", _) => v == "none",
                    ("pointer", _) => v == "none",
                    ("any-hover" | "any-pointer", _) => v == "none",
                    ("prefers-color-scheme", _) => v == "light",
                    ("prefers-reduced-motion", _) => v == "no-preference",
                    ("prefers-contrast", _) => v == "no-preference",
                    ("orientation", _) => (v == "landscape") == (vp.width >= vp.height),
                    _ => false,
                }
            } else {
                matches!(part, "all" | "screen")
            };
            ok &= r;
        }
        ok != negate
    })
}

fn parse_font_face(body: &str) -> Option<FontFace> {
    let mut family = None;
    let mut src = Vec::new();
    let mut weight = (400.0, 400.0);
    let mut italic = false;
    for d in parse_raw_declarations(body) {
        match d.name.as_str() {
            "font-family" => family = Some(unquote(d.value.trim()).to_owned()),
            "src" => {
                for part in split_top(&d.value, b',') {
                    if let Some(u) = css_url(part.trim()) {
                        src.push(u);
                    }
                }
            }
            "font-weight" => {
                let ws: Vec<f32> = d
                    .value
                    .split_ascii_whitespace()
                    .filter_map(|w| match w {
                        "normal" => Some(400.0),
                        "bold" => Some(700.0),
                        n => n.parse().ok(),
                    })
                    .collect();
                if let Some(&a) = ws.first() {
                    weight = (a, *ws.get(1).unwrap_or(&a));
                }
            }
            "font-style" => italic = d.value.trim() != "normal",
            _ => {}
        }
    }
    Some(FontFace {
        family: family?,
        src,
        weight,
        italic,
    })
}

/// `url(...)` contents.
#[must_use]
pub fn css_url(v: &str) -> Option<String> {
    let start = v.find("url(")? + 4;
    let rest = &v[start..];
    let rest = rest.trim_start();
    if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let end = rest[1..].find(q)? + 1;
        Some(css_unescape(&rest[1..end]))
    } else {
        let end = rest.find(')')?;
        Some(css_unescape(rest[..end].trim()))
    }
}

#[must_use]
pub fn unquote(s: &str) -> &str {
    let s = s.trim();
    if s.len() >= 2 && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\''))) {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// Resolve CSS backslash escapes.
#[must_use]
pub fn css_unescape(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6 && it.peek().is_some_and(char::is_ascii_hexdigit) {
            hex.push(it.next().expect("peeked"));
        }
        if hex.is_empty() {
            if let Some(n) = it.next() {
                out.push(n);
            }
        } else {
            out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}'));
            if it.peek() == Some(&' ') {
                it.next();
            }
        }
    }
    out
}

/// Split at top-level occurrences of `sep` (outside parentheses, brackets and strings).
#[must_use]
pub fn split_top(s: &str, sep: u8) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote = 0u8;
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else if c == b'\\' {
            i += 1;
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'(' || c == b'[' {
            depth += 1;
        } else if c == b')' || c == b']' {
            depth -= 1;
        } else if c == sep && depth == 0 {
            out.push(&s[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

/// Split on top-level whitespace.
#[must_use]
pub fn split_ws(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote = 0u8;
    let mut start = None;
    for (i, &c) in b.iter().enumerate() {
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
            continue;
        }
        if c == b'"' || c == b'\'' {
            quote = c;
            start.get_or_insert(i);
            continue;
        }
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
        }
        if c.is_ascii_whitespace() && depth == 0 {
            if let Some(s0) = start.take() {
                out.push(&s[s0..i]);
            }
        } else {
            start.get_or_insert(i);
        }
    }
    if let Some(s0) = start {
        out.push(&s[s0..]);
    }
    out
}

fn parse_raw_declarations(body: &str) -> Vec<Decl> {
    let mut out = Vec::new();
    for part in split_top(body, b';') {
        let Some((name, value)) = part.split_once(':') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let name = if name.starts_with("--") {
            name.to_owned()
        } else {
            name.to_ascii_lowercase()
        };
        let mut value = value.trim();
        let mut important = false;
        if let Some(p) = value.to_ascii_lowercase().rfind("!important")
            && value[p + 10..].trim().is_empty() {
                important = true;
                value = value[..p].trim_end();
            }
        out.push(Decl {
            name,
            value: value.to_owned(),
            important,
        });
    }
    out
}

/// Parse a declaration block, expanding shorthands into longhands.
#[must_use]
pub fn parse_declarations(body: &str) -> Vec<Decl> {
    let mut out = Vec::new();
    for d in parse_raw_declarations(body) {
        super::shorthand::expand(&d, &mut out);
    }
    out
}

fn parse_selector(s: &str) -> Option<Selector> {
    if s.is_empty() {
        return None;
    }
    let mut compounds: Vec<Compound> = Vec::new();
    let mut combinators: Vec<Combinator> = Vec::new();
    let mut pseudo = None;
    let mut cur = Compound::default();
    let mut has_cur = false;
    let mut pending: Option<Combinator> = None;
    let b = s.as_bytes();
    let mut i = 0;
    let ident_end = |i: usize| -> usize {
        let mut j = i;
        while j < b.len() {
            let c = b[j];
            if c == b'\\' {
                j += 2;
                continue;
            }
            if c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80 {
                j += 1;
            } else {
                break;
            }
        }
        j.min(b.len())
    };
    while i < b.len() {
        let c = b[i];
        match c {
            b' ' | b'\t' | b'\n' | b'>' | b'+' | b'~' => {
                let mut comb = Combinator::Descendant;
                while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'>' | b'+' | b'~') {
                    match b[i] {
                        b'>' => comb = Combinator::Child,
                        b'+' => comb = Combinator::Adjacent,
                        b'~' => comb = Combinator::Sibling,
                        _ => {}
                    }
                    i += 1;
                }
                if has_cur {
                    compounds.push(std::mem::take(&mut cur));
                    has_cur = false;
                    pending = Some(comb);
                }
                continue;
            }
            _ => {}
        }
        if let Some(comb) = pending.take() {
            combinators.push(comb);
        }
        has_cur = true;
        match c {
            b'*' => i += 1,
            b'.' => {
                let e = ident_end(i + 1);
                cur.classes.push(css_unescape(&s[i + 1..e]));
                i = e;
            }
            b'#' => {
                let e = ident_end(i + 1);
                cur.id = Some(css_unescape(&s[i + 1..e]));
                i = e;
            }
            b'[' => {
                let end = s[i..].find(']').map_or(s.len(), |e| i + e);
                let inner = &s[i + 1..end];
                cur.attrs.push(parse_attr_sel(inner));
                i = end + 1;
            }
            b':' => {
                let double = b.get(i + 1) == Some(&b':');
                let start = if double { i + 2 } else { i + 1 };
                let e = ident_end(start);
                let name = s[start..e].to_ascii_lowercase();
                let mut arg = None;
                let mut next = e;
                if b.get(e) == Some(&b'(') {
                    let mut depth = 0;
                    let mut j = e;
                    while j < b.len() {
                        if b[j] == b'(' {
                            depth += 1;
                        } else if b[j] == b')' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        j += 1;
                    }
                    arg = Some(&s[e + 1..j.min(s.len())]);
                    next = j + 1;
                }
                i = next;
                match (name.as_str(), arg) {
                    ("before", None) => pseudo = Some(PseudoElement::Before),
                    ("after", None) => pseudo = Some(PseudoElement::After),
                    ("root", None) => cur.pseudos.push(PseudoClass::Root),
                    ("first-child", None) => cur.pseudos.push(PseudoClass::FirstChild),
                    ("last-child", None) => cur.pseudos.push(PseudoClass::LastChild),
                    ("only-child", None) => cur.pseudos.push(PseudoClass::OnlyChild),
                    ("empty", None) => cur.pseudos.push(PseudoClass::Empty),
                    ("nth-child", Some(a)) => {
                        if let Some((x, y)) = parse_nth(a) {
                            cur.pseudos.push(PseudoClass::NthChild(x, y));
                        } else {
                            cur.never = true;
                        }
                    }
                    ("nth-last-child", Some(a)) => {
                        if let Some((x, y)) = parse_nth(a) {
                            cur.pseudos.push(PseudoClass::NthLastChild(x, y));
                        } else {
                            cur.never = true;
                        }
                    }
                    ("not", Some(a)) => {
                        let list: Vec<Selector> = split_top(a, b',').iter().filter_map(|x| parse_selector(x.trim())).collect();
                        cur.pseudos.push(PseudoClass::Not(list));
                    }
                    ("is" | "where" | "matches" | "-webkit-any", Some(a)) => {
                        let list: Vec<Selector> = split_top(a, b',').iter().filter_map(|x| parse_selector(x.trim())).collect();
                        if name == "where" {
                            cur.pseudos.push(PseudoClass::Is(list));
                            // specificity handled below via marker
                            cur.attrs.push(AttrSel { name: "\u{0}where".into(), op: None });
                        } else {
                            cur.pseudos.push(PseudoClass::Is(list));
                        }
                    }
                    _ => {
                        if double || matches!(name.as_str(), "first-line" | "first-letter") {
                            pseudo = Some(PseudoElement::Other);
                        } else {
                            cur.never = true;
                        }
                    }
                }
            }
            _ => {
                let e = ident_end(i);
                if e == i {
                    return None;
                }
                let tag = css_unescape(&s[i..e]);
                cur.tag = Some(tag);
                i = e;
            }
        }
    }
    if has_cur {
        compounds.push(cur);
    }
    if compounds.is_empty() {
        return None;
    }
    compounds.reverse();
    combinators.reverse();
    let mut sel = Selector {
        compounds,
        combinators,
        specificity: (0, 0, 0),
        pseudo,
    };
    sel.specificity = specificity(&sel);
    Some(sel)
}

fn parse_attr_sel(inner: &str) -> AttrSel {
    let inner = inner.trim();
    for (pat, op) in [("~=", '~'), ("|=", '|'), ("^=", '^'), ("$=", '$'), ("*=", '*'), ("=", '=')] {
        if let Some(p) = inner.find(pat) {
            let name = inner[..p].trim().to_ascii_lowercase();
            let mut v = inner[p + pat.len()..].trim();
            let mut ci = false;
            if let Some(stripped) = v.strip_suffix(" i").or_else(|| v.strip_suffix(" I")) {
                ci = true;
                v = stripped.trim();
            } else if let Some(stripped) = v.strip_suffix(" s") {
                v = stripped.trim();
            }
            return AttrSel {
                name,
                op: Some((op, css_unescape(unquote(v)), ci)),
            };
        }
    }
    AttrSel {
        name: inner.to_ascii_lowercase(),
        op: None,
    }
}

fn parse_nth(a: &str) -> Option<(i32, i32)> {
    let a = a.trim().to_ascii_lowercase().replace(' ', "");
    match a.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    if let Some(p) = a.find('n') {
        let x = match &a[..p] {
            "" | "+" => 1,
            "-" => -1,
            n => n.parse().ok()?,
        };
        let y = if a[p + 1..].is_empty() { 0 } else { a[p + 1..].parse().ok()? };
        Some((x, y))
    } else {
        Some((0, a.parse().ok()?))
    }
}

fn specificity(sel: &Selector) -> (u32, u32, u32) {
    let mut s = (0, 0, 0);
    for c in &sel.compounds {
        let where_marker = c.attrs.iter().any(|a| a.name == "\u{0}where");
        if c.id.is_some() {
            s.0 += 1;
        }
        s.1 += u32::try_from(c.classes.len()).unwrap_or(0);
        s.1 += u32::try_from(c.attrs.iter().filter(|a| a.name != "\u{0}where").count()).unwrap_or(0);
        if c.tag.is_some() {
            s.2 += 1;
        }
        for p in &c.pseudos {
            match p {
                PseudoClass::Not(list) | PseudoClass::Is(list) => {
                    if matches!(p, PseudoClass::Is(_)) && where_marker {
                        continue;
                    }
                    let m = list.iter().map(|x| x.specificity).max().unwrap_or((0, 0, 0));
                    s.0 += m.0;
                    s.1 += m.1;
                    s.2 += m.2;
                }
                _ => s.1 += 1,
            }
        }
    }
    if sel.pseudo.is_some() {
        s.2 += 1;
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Matching

fn compound_matches(dom: &Dom, el_idx: usize, c: &Compound) -> bool {
    if c.never {
        return false;
    }
    let Some(el) = dom.element(el_idx) else {
        return false;
    };
    if let Some(tag) = &c.tag
        && !(if el.svg { el.tag == *tag } else { el.tag.eq_ignore_ascii_case(tag) })
    {
        return false;
    }
    if let Some(id) = &c.id
        && el.attr("id") != Some(id.as_str())
    {
        return false;
    }
    for class in &c.classes {
        if !el.has_class(class) {
            return false;
        }
    }
    for a in &c.attrs {
        if a.name == "\u{0}where" {
            continue;
        }
        let Some(v) = el.attr(&a.name) else {
            return false;
        };
        if let Some((op, want, ci)) = &a.op {
            let (v, want) = if *ci {
                (v.to_ascii_lowercase(), want.to_ascii_lowercase())
            } else {
                (v.to_owned(), want.clone())
            };
            let ok = match op {
                '=' => v == want,
                '~' => v.split_ascii_whitespace().any(|x| x == want),
                '|' => v == want || v.starts_with(&format!("{want}-")),
                '^' => !want.is_empty() && v.starts_with(&want),
                '$' => !want.is_empty() && v.ends_with(&want),
                '*' => !want.is_empty() && v.contains(&want),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
    }
    for p in &c.pseudos {
        let ok = match p {
            PseudoClass::Root => dom.nodes[el_idx].parent.is_some_and(|pa| matches!(dom.nodes[pa].data, NodeData::Document)),
            PseudoClass::FirstChild => sibling_index(dom, el_idx).0 == 1,
            PseudoClass::LastChild => {
                let (i, n) = sibling_index(dom, el_idx);
                i == n
            }
            PseudoClass::OnlyChild => sibling_index(dom, el_idx).1 == 1,
            PseudoClass::Empty => dom.nodes[el_idx].children.iter().all(|&ch| match &dom.nodes[ch].data {
                NodeData::Text(t) => t.is_empty(),
                _ => false,
            }),
            PseudoClass::NthChild(a, b) => nth(*a, *b, sibling_index(dom, el_idx).0),
            PseudoClass::NthLastChild(a, b) => {
                let (i, n) = sibling_index(dom, el_idx);
                nth(*a, *b, n - i + 1)
            }
            PseudoClass::Not(list) => !list.iter().any(|s| s.pseudo.is_none() && selector_matches(dom, el_idx, s)),
            PseudoClass::Is(list) => list.iter().any(|s| s.pseudo.is_none() && selector_matches(dom, el_idx, s)),
        };
        if !ok {
            return false;
        }
    }
    true
}

fn nth(a: i32, b: i32, i: i32) -> bool {
    if a == 0 {
        return i == b;
    }
    let d = i - b;
    d % a == 0 && d / a >= 0
}

fn sibling_index(dom: &Dom, el: usize) -> (i32, i32) {
    let Some(p) = dom.nodes[el].parent else {
        return (1, 1);
    };
    let mut idx = 0;
    let mut n = 0;
    for c in dom.element_children(p) {
        n += 1;
        if c == el {
            idx = n;
        }
    }
    (idx, n)
}

fn parent_element(dom: &Dom, el: usize) -> Option<usize> {
    dom.nodes[el].parent.filter(|&p| dom.element(p).is_some())
}

fn prev_element(dom: &Dom, el: usize) -> Option<usize> {
    let p = dom.nodes[el].parent?;
    let mut prev = None;
    for c in dom.element_children(p) {
        if c == el {
            return prev;
        }
        prev = Some(c);
    }
    None
}

/// Whether `sel` (ignoring its pseudo-element) matches element `el`.
#[must_use]
pub fn selector_matches(dom: &Dom, el: usize, sel: &Selector) -> bool {
    match_from(dom, el, sel, 0)
}

fn bloom_bit(kind: u8, key: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325 ^ u64::from(kind);
    for &b in key.as_bytes() {
        // Tags compare ASCII case-insensitively (SVG tags exactly, which this still admits).
        let b = if kind == 2 { b.to_ascii_lowercase() } else { b };
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    (1u64 << (h & 63)) | (1u64 << ((h >> 6) & 63))
}

/// Bloom filter of the ids, classes and tags of `el`'s ancestor elements.
fn ancestor_bloom(dom: &Dom, el: usize) -> u64 {
    let mut bits = 0;
    let mut cur = parent_element(dom, el);
    while let Some(p) = cur {
        let e = dom.element(p).expect("element");
        bits |= bloom_bit(2, &e.tag);
        if let Some(id) = e.attr("id") {
            bits |= bloom_bit(0, id);
        }
        if let Some(c) = e.attr("class") {
            for c in c.split_ascii_whitespace() {
                bits |= bloom_bit(1, c);
            }
        }
        cur = parent_element(dom, p);
    }
    bits
}

/// Fast reject: compounds joined to the subject by child/descendant combinators only must
/// match ancestors, so their id, classes and tag must all be in the ancestor bloom filter.
fn ancestors_may_match(sel: &Selector, bloom: u64) -> bool {
    for (k, comb) in sel.combinators.iter().enumerate() {
        if !matches!(comb, Combinator::Child | Combinator::Descendant) {
            break;
        }
        let c = &sel.compounds[k + 1];
        let mut need = 0;
        if let Some(t) = &c.tag {
            need |= bloom_bit(2, t);
        }
        if let Some(id) = &c.id {
            need |= bloom_bit(0, id);
        }
        for cl in &c.classes {
            need |= bloom_bit(1, cl);
        }
        if bloom & need != need {
            return false;
        }
    }
    true
}

fn match_from(dom: &Dom, el: usize, sel: &Selector, k: usize) -> bool {
    // compounds are stored right to left: `k` = 0 is the subject.
    if !compound_matches(dom, el, &sel.compounds[k]) {
        return false;
    }
    if k + 1 == sel.compounds.len() {
        return true;
    }
    match sel.combinators[k] {
        Combinator::Child => parent_element(dom, el).is_some_and(|p| match_from(dom, p, sel, k + 1)),
        Combinator::Descendant => {
            let mut cur = parent_element(dom, el);
            while let Some(p) = cur {
                if match_from(dom, p, sel, k + 1) {
                    return true;
                }
                cur = parent_element(dom, p);
            }
            false
        }
        Combinator::Adjacent => prev_element(dom, el).is_some_and(|p| match_from(dom, p, sel, k + 1)),
        Combinator::Sibling => {
            let mut cur = prev_element(dom, el);
            while let Some(p) = cur {
                if match_from(dom, p, sel, k + 1) {
                    return true;
                }
                cur = prev_element(dom, p);
            }
            false
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Cascade

/// Rules indexed by their rightmost compound's most selective key.
#[derive(Debug, Default)]
pub struct RuleIndex {
    by_id: HashMap<String, Vec<(usize, usize)>>,
    by_class: HashMap<String, Vec<(usize, usize)>>,
    by_tag: HashMap<String, Vec<(usize, usize)>>,
    by_attr: HashMap<String, Vec<(usize, usize)>>,
    universal: Vec<(usize, usize)>,
    /// Universal selectors of pseudo-elements (`::before`, ...).
    universal_pseudo: Vec<(usize, usize)>,
}

/// An origin-ordered list of stylesheets.
#[derive(Debug, Default)]
pub struct Cascade<'a> {
    /// (sheet, is user-agent origin)
    pub sheets: Vec<(&'a Stylesheet, bool, std::sync::Arc<RuleIndex>)>,
    /// Optional memo of match results, by element and pseudo-element: (key, sheet, rule,
    /// declaration). Valid while the DOM's structure and matched attributes are unchanged.
    pub memo: Option<std::cell::RefCell<MatchMemo>>,
}

/// Memoised selector matching results (see [`Cascade::memo`]).
pub type MatchMemo = HashMap<(usize, Option<PseudoElement>), Vec<((u8, (u32, u32, u32), usize), usize, usize, usize)>>;

/// Index keys (0 id, 1 class, 2 tag) of a compound's first `:is()`/`:where()` list when
/// every alternative is a single compound with such a key.
fn is_keys(c: &Compound) -> Option<Vec<(u8, String)>> {
    let list = c.pseudos.iter().find_map(|p| match p {
        PseudoClass::Is(l) => Some(l),
        _ => None,
    })?;
    let mut keys = Vec::new();
    for sel in list {
        if sel.compounds.len() != 1 || sel.pseudo.is_some() {
            return None;
        }
        let k = &sel.compounds[0];
        if let Some(id) = &k.id {
            keys.push((0, id.clone()));
        } else if let Some(cl) = k.classes.first() {
            keys.push((1, cl.clone()));
        } else if let Some(t) = &k.tag {
            keys.push((2, t.to_ascii_lowercase()));
        } else {
            return None;
        }
    }
    (!keys.is_empty()).then_some(keys)
}

#[must_use]
pub fn index_sheet(sheet: &Stylesheet) -> RuleIndex {
    let mut idx = RuleIndex::default();
    for (ri, rule) in sheet.rules.iter().enumerate() {
        for (si, sel) in rule.selectors.iter().enumerate() {
            let last = sel.compounds.first().expect("compound");
            if last.never {
                continue;
            }
            let entry = (ri, si);
            if let Some(id) = &last.id {
                idx.by_id.entry(id.clone()).or_default().push(entry);
            } else if let Some(c) = last.classes.first() {
                idx.by_class.entry(c.clone()).or_default().push(entry);
            } else if let Some(t) = &last.tag {
                idx.by_tag.entry(t.to_ascii_lowercase()).or_default().push(entry);
            } else if let Some(keys) = is_keys(last) {
                // `:is(p, li)` / `:where(...)` lists of simple selectors: index under each.
                for (kind, k) in keys {
                    let map = match kind {
                        0 => &mut idx.by_id,
                        1 => &mut idx.by_class,
                        _ => &mut idx.by_tag,
                    };
                    let v = map.entry(k).or_default();
                    if v.last() != Some(&entry) {
                        v.push(entry);
                    }
                }
            } else if let Some(a) = last.attrs.iter().find(|a| a.name != "\u{0}where") {
                idx.by_attr.entry(a.name.to_ascii_lowercase()).or_default().push(entry);
            } else if sel.pseudo.is_some() {
                idx.universal_pseudo.push(entry);
            } else {
                idx.universal.push(entry);
            }
        }
    }
    idx
}

/// A matched declaration with its cascade sort key.
#[derive(Debug, Clone)]
pub struct Matched<'a> {
    pub decl: &'a Decl,
    /// (important+origin rank, specificity, order)
    pub key: (u8, (u32, u32, u32), usize),
}

impl<'a> Cascade<'a> {
    #[cfg(test)]
    pub fn push(&mut self, sheet: &'a Stylesheet, user_agent: bool) {
        let idx = index_sheet(sheet);
        self.sheets.push((sheet, user_agent, std::sync::Arc::new(idx)));
    }

    /// Append a sheet with a prebuilt index (see [`index_sheet`]).
    pub fn push_indexed(&mut self, sheet: &'a Stylesheet, user_agent: bool, idx: std::sync::Arc<RuleIndex>) {
        self.sheets.push((sheet, user_agent, idx));
    }

    /// Declarations matching element `el` (or its pseudo-element), sorted ascending by
    /// cascade precedence (later wins). Inline style declarations are appended by the caller.
    #[must_use]
    pub fn matched(&self, dom: &Dom, el: usize, pseudo: Option<PseudoElement>) -> Vec<Matched<'a>> {
        let Some(memo) = &self.memo else {
            return self.match_uncached(dom, el, pseudo).into_iter().map(|(m, ..)| m).collect();
        };
        if let Some(v) = memo.borrow().get(&(el, pseudo)) {
            return v.iter().map(|&(key, sn, ri, di)| Matched { decl: &self.sheets[sn].0.rules[ri].decls[di], key }).collect();
        }
        let full = self.match_uncached(dom, el, pseudo);
        memo.borrow_mut().insert((el, pseudo), full.iter().map(|(m, sn, ri, di)| (m.key, *sn, *ri, *di)).collect());
        full.into_iter().map(|(m, ..)| m).collect()
    }

    fn match_uncached(&self, dom: &Dom, el: usize, pseudo: Option<PseudoElement>) -> Vec<(Matched<'a>, usize, usize, usize)> {
        let mut out: Vec<(Matched<'a>, usize, usize, usize)> = Vec::new();
        let Some(e) = dom.element(el) else {
            return out;
        };
        let mut order = 0usize;
        let bloom = ancestor_bloom(dom, el);
        for (sheet_no, (sheet, ua, idx)) in self.sheets.iter().enumerate() {
            let mut cands: Vec<(usize, usize)> = Vec::new();
            if let Some(id) = e.attr("id")
                && let Some(v) = idx.by_id.get(id)
            {
                cands.extend(v);
            }
            if let Some(class) = e.attr("class") {
                for c in class.split_ascii_whitespace() {
                    if let Some(v) = idx.by_class.get(c) {
                        cands.extend(v);
                    }
                }
            }
            if let Some(v) = idx.by_tag.get(&e.tag.to_ascii_lowercase()) {
                cands.extend(v);
            }
            for (name, _) in &e.attrs {
                if let Some(v) = idx.by_attr.get(name.as_str()) {
                    cands.extend(v);
                }
            }
            cands.extend(&idx.universal);
            if pseudo.is_some() {
                cands.extend(&idx.universal_pseudo);
            }
            // Each selector sits in one bucket, so candidates are unique except for repeated
            // class or attribute names; a duplicate only repeats declarations (harmless for
            // the cascade). Selectors of one rule matched out of order are pushed twice, and
            // the copy with the higher specificity sorts later, as max specificity would.
            if cands.len() < 64 {
                cands.sort_unstable();
                cands.dedup();
            }
            let mut last_rule = usize::MAX;
            for (ri, si) in cands {
                let rule = &sheet.rules[ri];
                let sel = &rule.selectors[si];
                if sel.pseudo != pseudo {
                    continue;
                }
                if ri == last_rule {
                    // Another selector of the same rule already matched with higher or equal
                    // specificity handled below; keep the max specificity.
                }
                if !ancestors_may_match(sel, bloom) || !selector_matches(dom, el, sel) {
                    continue;
                }
                // Highest specificity among the rule's matching selectors.
                let spec = sel.specificity;
                if ri == last_rule {
                    // Update the specificity of already pushed decls of this rule.
                    for (m, ..) in out.iter_mut().rev().take(rule.decls.len()) {
                        if m.key.1 < spec {
                            m.key.1 = spec;
                        }
                    }
                    continue;
                }
                last_rule = ri;
                let base = order + ri * 1000 + sheet_no * 100_000_000;
                for (di, d) in rule.decls.iter().enumerate() {
                    let rank = match (d.important, *ua) {
                        (false, true) => 0,
                        (false, false) => 1,
                        (true, false) => 3,
                        (true, true) => 4,
                    };
                    out.push((Matched { decl: d, key: (rank, spec, base + di) }, sheet_no, ri, di));
                }
            }
            order += 1;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::dom::parse;

    #[test]
    fn selectors_and_specificity() {
        let vp = Viewport { width: 1280.0, height: 720.0 };
        let sheet = Stylesheet::parse(
            "*,:before,:after{box-sizing:border-box}.w-\\[1280px\\]{width:1280px}#a>.b{color:red}@media (min-width:640px){.sm\\:x{color:blue}}@media print{.p{color:green}}.c:hover{color:red}div:where(.b){margin:0}",
            vp,
        );
        let dom = parse("<div id=a><span class=\"b w-[1280px] sm:x p c\">x</span></div>");
        let span = dom.find(|e| e.tag == "span").expect("span");
        let mut c = Cascade::default();
        c.push(&sheet, false);
        let m = c.matched(&dom, span, None);
        let names: Vec<_> = m.iter().map(|m| (m.decl.name.as_str(), m.decl.value.as_str())).collect();
        assert!(names.contains(&("box-sizing", "border-box")));
        assert!(names.contains(&("width", "1280px")));
        assert!(names.contains(&("color", "red")));
        assert!(names.contains(&("color", "blue")));
        assert!(!names.contains(&("color", "green")));
        assert_eq!(m.iter().filter(|m| m.decl.value == "red").count(), 1);
        let red = m.iter().find(|m| m.decl.value == "red").expect("red");
        assert_eq!(red.key.1, (1, 1, 0));
        let before = c.matched(&dom, span, Some(PseudoElement::Before));
        assert_eq!(before.len(), 1);
    }
}
