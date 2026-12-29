//! CSS parsing, selector matching and the cascade, for the subset the deck document uses
//! (host CSS = Tailwind preflight + app utilities, `PDF_PRINT_STYLE`, `@font-face` rules,
//! the slide `<style>` and inline styles).
//!
//! Selectors that cannot match a static, non-interactive document (`:hover`, `:focus`,
//! unknown pseudo-classes, `::placeholder`, ...) never match. `@media` is evaluated against
//! the layout viewport and `@supports` against what Chromium supports; nested rules, `@layer`
//! order, `@scope` (root and proximity, no limit) and `@property` follow the specifications,
//! as Tailwind CSS 4 output needs them. `@container`, `@keyframes` and other at-rules are
//! dropped.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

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
    /// `@property` registrations by name.
    pub registered: HashMap<String, Registered>,
    /// Cascade layer names in order of appearance.
    layers: Vec<String>,
}

/// An `@property` rule.
#[derive(Debug, Clone)]
pub struct Registered {
    pub inherits: bool,
    pub initial: Option<String>,
    /// Its syntax is not `*`: it has a type, and no value can be empty.
    pub typed: bool,
}

#[derive(Debug)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub decls: Vec<Decl>,
    /// Root selectors of the enclosing `@scope`.
    pub scope: Option<Arc<Vec<Selector>>>,
    /// Position of the rule's layer in the sheet; [`UNLAYERED`] outside layers.
    pub layer: u16,
    /// Inside `@container`, whose conditions are not evaluated.
    pub container: bool,
}

/// Unlayered declarations win over every layer.
const UNLAYERED: u16 = u16::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PseudoElement {
    Before,
    After,
    FirstLetter,
    /// Not laid out.
    FirstLine,
    Marker,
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
    Link,
    NthChild(i32, i32),
    NthLastChild(i32, i32),
    /// `an+b` among siblings of the same tag, from the start or the end.
    NthOfType(i32, i32),
    NthLastOfType(i32, i32),
    OnlyOfType,
    /// `:has()`: relative selectors with their leading combinator.
    Has(Arc<Vec<(Combinator, Selector)>>),
    Not(Arc<Vec<Selector>>),
    Is(Arc<Vec<Selector>>),
    /// `:where()`: `:is()` without specificity.
    Where(Arc<Vec<Selector>>),
    /// `:scope`.
    Scope,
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

/// Where a nested block of rules sits.
#[derive(Clone)]
struct Place {
    vp: Viewport,
    /// Selectors of the enclosing style rule, which `&` stands for.
    parents: Option<Arc<Vec<Selector>>>,
    scope: Option<Arc<Vec<Selector>>>,
    layer: Option<String>,
    /// Inside `@container`.
    container: bool,
    depth: u8,
}

/// Blocks nested deeper than this are dropped.
const MAX_NESTING: u8 = 16;

impl Stylesheet {
    /// Parse a stylesheet; `@media` is evaluated against `vp`.
    #[must_use]
    pub fn parse(css: &str, vp: Viewport) -> Self {
        let mut sheet = Stylesheet::default();
        let css = strip_comments(css);
        sheet.parse_block(&css, &Place { vp, parents: None, scope: None, layer: None, container: false, depth: 0 });
        sheet
    }

    /// Position of layer `name`, added at the end when it is new.
    fn layer(&mut self, name: &str) -> u16 {
        let at = self.layers.iter().position(|l| l == name).unwrap_or_else(|| {
            self.layers.push(name.to_owned());
            self.layers.len() - 1
        });
        u16::try_from(at).unwrap_or(UNLAYERED - 1).min(UNLAYERED - 1)
    }

    /// Add a rule of `place` for the declarations in `text`.
    fn push_rule(&mut self, selectors: &[Selector], text: &str, place: &Place) {
        let decls = parse_declarations(text);
        if decls.is_empty() || selectors.is_empty() {
            return;
        }
        let layer = place.layer.clone().map_or(UNLAYERED, |l| self.layer(&l));
        self.rules.push(Rule { selectors: selectors.to_vec(), decls, scope: place.scope.clone(), layer, container: place.container });
    }

    /// The contents of a style sheet, an at-rule or a style rule (then `place.parents` is set
    /// and declarations are allowed between the rules).
    fn parse_block(&mut self, css: &str, place: &Place) {
        if place.depth > MAX_NESTING {
            return;
        }
        let b = css.as_bytes();
        let mut i = 0;
        // Declarations since the last nested rule.
        let mut decls = String::new();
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
                if let Some(names) = prelude.strip_prefix("@layer") {
                    for name in names.split(',') {
                        self.layer(&layer_name(place.layer.as_deref(), name.trim()));
                    }
                } else if place.parents.is_some() && !prelude.starts_with('@') {
                    decls.push_str(prelude);
                    decls.push(';');
                }
                i = p + 1;
                continue;
            }
            let end = block_end(b, p + 1);
            let body = &css[(p + 1).min(css.len())..end.min(css.len())];
            i = end + 1;
            if let Some(parents) = &place.parents
                && !decls.is_empty()
            {
                self.push_rule(parents, &std::mem::take(&mut decls), place);
            }
            let inner = Place { depth: place.depth + 1, ..place.clone() };
            if let Some(at) = prelude.strip_prefix('@') {
                let (name, cond) = at.split_once(|c: char| c.is_ascii_whitespace() || c == '(').map_or((at, ""), |(n, _)| (n, &at[n.len()..]));
                self.at_rule(&name.to_ascii_lowercase(), cond, body, inner);
                continue;
            }
            let selectors: Vec<Selector> = split_top(prelude, b',')
                .iter()
                .filter_map(|s| parse_selector(&nested_selector(s.trim(), place), &nesting(place)))
                .collect();
            if !selectors.is_empty() {
                self.parse_block(body, &Place { parents: Some(Arc::new(selectors)), ..inner });
            }
        }
        if let Some(parents) = &place.parents {
            self.push_rule(parents, &decls, place);
        }
    }

    fn at_rule(&mut self, name: &str, cond: &str, body: &str, place: Place) {
        match name {
            "media" => {
                if media_matches(cond, place.vp) {
                    self.parse_block(body, &place);
                }
            }
            "supports" => {
                if supports(cond, 0) {
                    self.parse_block(body, &place);
                }
            }
            "layer" => {
                // An anonymous layer is one of its own.
                let own = if cond.trim().is_empty() { format!("\u{0}{}", self.layers.len()) } else { cond.trim().to_owned() };
                let name = layer_name(place.layer.as_deref(), &own);
                self.layer(&name);
                self.parse_block(body, &Place { layer: Some(name), ..place });
            }
            "scope" => {
                let root = cond.trim().strip_prefix('(').and_then(|c| c.split_once(')')).map_or("", |(root, _)| root);
                let roots: Vec<Selector> = split_top(root, b',').iter().filter_map(|s| parse_selector(s.trim(), &nesting(&place))).collect();
                if !roots.is_empty() {
                    self.parse_block(body, &Place { scope: Some(Arc::new(roots)), parents: None, ..place });
                }
            }
            "container" => self.parse_block(body, &Place { container: true, parents: place.parents.clone(), scope: place.scope.clone(), layer: place.layer.clone(), vp: place.vp, depth: place.depth }),
            "property" => {
                let mut registered = Registered { inherits: true, initial: None, typed: false };
                for d in parse_raw_declarations(body) {
                    match d.name.as_str() {
                        "syntax" => registered.typed = !d.value.contains('*'),
                        "inherits" => registered.inherits = d.value != "false",
                        "initial-value" => registered.initial = Some(d.value),
                        _ => {}
                    }
                }
                self.registered.insert(cond.trim().to_owned(), registered);
            }
            "font-face" => {
                if let Some(f) = parse_font_face(body) {
                    self.font_faces.push(f);
                }
            }
            _ => {}
        }
    }
}

fn layer_name(outer: Option<&str>, name: &str) -> String {
    outer.map_or_else(|| name.to_owned(), |o| format!("{o}.{name}"))
}

/// What `&` stands for at `place`.
fn nesting(place: &Place) -> PseudoClass {
    let scope = || {
        let compound = Compound { pseudos: vec![PseudoClass::Scope], ..Compound::default() };
        Selector { compounds: vec![compound], combinators: Vec::new(), specificity: (0, 1, 0), pseudo: None }
    };
    place.parents.as_ref().map_or_else(|| PseudoClass::Where(Arc::new(vec![scope()])), |p| PseudoClass::Is(Arc::clone(p)))
}

/// A nested rule's selector without `&` is relative to the parent rule.
fn nested_selector(s: &str, place: &Place) -> String {
    let relative = s.starts_with(['>', '+', '~']);
    if relative || (place.parents.is_some() && !s.contains('&')) { format!("& {s}") } else { s.to_owned() }
}

/// `@supports` conditions, answered for current Chromium: everything is supported except the
/// other engines' properties style sheets probe for.
fn supports(cond: &str, depth: u8) -> bool {
    const UNSUPPORTED: [&str; 4] = ["-moz-", "margin-trim", "-webkit-hyphens", "-ms-"];
    let cond = cond.trim();
    if depth > MAX_NESTING {
        return false;
    }
    let terms = split_ws(cond);
    if terms.first().is_some_and(|t| t.eq_ignore_ascii_case("not")) {
        return !supports(&terms[1..].join(" "), depth + 1);
    }
    if terms.iter().any(|t| t.eq_ignore_ascii_case("and")) {
        return terms.split(|t| t.eq_ignore_ascii_case("and")).all(|t| supports(&t.join(" "), depth + 1));
    }
    if terms.iter().any(|t| t.eq_ignore_ascii_case("or")) {
        return terms.split(|t| t.eq_ignore_ascii_case("or")).any(|t| supports(&t.join(" "), depth + 1));
    }
    let Some(inner) = cond.strip_prefix('(').and_then(|c| c.strip_suffix(')')) else {
        // `selector(…)`, `font-tech(…)`.
        return !cond.is_empty();
    };
    if inner.trim_start().starts_with('(') || inner.trim_start().to_ascii_lowercase().starts_with("not") {
        return supports(inner, depth + 1);
    }
    !UNSUPPORTED.iter().any(|u| inner.trim_start().to_ascii_lowercase().starts_with(u))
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

fn deepest_parenthesis(s: &str) -> usize {
    let (mut depth, mut deepest) = (0usize, 0);
    for b in s.bytes() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        deepest = deepest.max(depth);
    }
    deepest
}

/// `nesting` is what `&` stands for.
fn parse_selector(s: &str, nesting: &PseudoClass) -> Option<Selector> {
    if s.is_empty() || s.len() > 10_000 || deepest_parenthesis(s) > usize::from(MAX_NESTING) {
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
            b'&' => {
                cur.pseudos.push(nesting.clone());
                i += 1;
            }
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
                    ("scope", None) => cur.pseudos.push(PseudoClass::Scope),
                    ("root", None) => cur.pseudos.push(PseudoClass::Root),
                    ("first-child", None) => cur.pseudos.push(PseudoClass::FirstChild),
                    ("last-child", None) => cur.pseudos.push(PseudoClass::LastChild),
                    ("only-child", None) => cur.pseudos.push(PseudoClass::OnlyChild),
                    ("link" | "any-link", None) => cur.pseudos.push(PseudoClass::Link),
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
                    ("first-of-type", None) => cur.pseudos.push(PseudoClass::NthOfType(0, 1)),
                    ("last-of-type", None) => cur.pseudos.push(PseudoClass::NthLastOfType(0, 1)),
                    ("only-of-type", None) => cur.pseudos.push(PseudoClass::OnlyOfType),
                    ("nth-of-type" | "nth-last-of-type", Some(a)) => match parse_nth(a) {
                        Some((x, y)) if name == "nth-of-type" => cur.pseudos.push(PseudoClass::NthOfType(x, y)),
                        Some((x, y)) => cur.pseudos.push(PseudoClass::NthLastOfType(x, y)),
                        None => cur.never = true,
                    },
                    ("has", Some(a)) => {
                        let list = split_top(a, b',').iter().filter_map(|x| relative_selector(x.trim(), nesting)).collect();
                        cur.pseudos.push(PseudoClass::Has(Arc::new(list)));
                    }
                    ("not", Some(a)) => {
                        let list: Vec<Selector> = split_top(a, b',').iter().filter_map(|x| parse_selector(x.trim(), nesting)).collect();
                        cur.pseudos.push(PseudoClass::Not(Arc::new(list)));
                    }
                    ("is" | "where" | "matches" | "-webkit-any", Some(a)) => {
                        let list: Vec<Selector> = split_top(a, b',').iter().filter_map(|x| parse_selector(x.trim(), nesting)).collect();
                        let list = Arc::new(list);
                        cur.pseudos.push(if name == "where" { PseudoClass::Where(list) } else { PseudoClass::Is(list) });
                    }
                    _ => {
                        if name == "first-letter" {
                            pseudo = Some(PseudoElement::FirstLetter);
                        } else if name == "first-line" {
                            pseudo = Some(PseudoElement::FirstLine);
                        } else if name == "marker" && double {
                            pseudo = Some(PseudoElement::Marker);
                        } else if double {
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

/// An argument of `:has()`.
fn relative_selector(s: &str, nesting: &PseudoClass) -> Option<(Combinator, Selector)> {
    if s.contains(":has(") {
        return None;
    }
    let (combinator, rest) = match s.as_bytes().first()? {
        b'>' => (Combinator::Child, &s[1..]),
        b'+' => (Combinator::Adjacent, &s[1..]),
        b'~' => (Combinator::Sibling, &s[1..]),
        _ => (Combinator::Descendant, s),
    };
    Some((combinator, parse_selector(rest.trim(), nesting)?))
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
        if c.id.is_some() {
            s.0 += 1;
        }
        s.1 += u32::try_from(c.classes.len()).unwrap_or(0);
        s.1 += u32::try_from(c.attrs.len()).unwrap_or(0);
        if c.tag.is_some() {
            s.2 += 1;
        }
        for p in &c.pseudos {
            match p {
                PseudoClass::Where(_) => {}
                PseudoClass::Not(list) | PseudoClass::Is(list) => {
                    let m = list.iter().map(|x| x.specificity).max().unwrap_or((0, 0, 0));
                    s.0 += m.0;
                    s.1 += m.1;
                    s.2 += m.2;
                }
                PseudoClass::Has(list) => {
                    let m = list.iter().map(|x| x.1.specificity).max().unwrap_or((0, 0, 0));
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

fn compound_matches(dom: &Dom, el_idx: usize, c: &Compound, scope: Option<usize>) -> bool {
    if c.never {
        return false;
    }
    let Some(el) = dom.element(el_idx) else {
        return false;
    };
    if let Some(tag) = &c.tag
        && !(if el.ns == super::dom::Namespace::Svg { el.tag == *tag } else { el.tag.eq_ignore_ascii_case(tag) })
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
            PseudoClass::Link => dom.element(el_idx).is_some_and(|el| matches!(el.tag.as_str(), "a" | "area") && el.attr("href").is_some()),
            PseudoClass::Empty => dom.nodes[el_idx].children.iter().all(|&ch| match &dom.nodes[ch].data {
                NodeData::Text(t) => t.is_empty(),
                _ => false,
            }),
            PseudoClass::NthChild(a, b) => nth(*a, *b, sibling_index(dom, el_idx).0),
            PseudoClass::NthLastChild(a, b) => {
                let (i, n) = sibling_index(dom, el_idx);
                nth(*a, *b, n - i + 1)
            }
            PseudoClass::NthOfType(a, b) => nth(*a, *b, type_index(dom, el_idx).0),
            PseudoClass::NthLastOfType(a, b) => {
                let (i, n) = type_index(dom, el_idx);
                nth(*a, *b, n - i + 1)
            }
            PseudoClass::OnlyOfType => type_index(dom, el_idx).1 == 1,
            PseudoClass::Has(list) => list.iter().any(|(c, s)| has_match(dom, el_idx, *c, s)),
            PseudoClass::Not(list) => !list.iter().any(|s| s.pseudo.is_none() && selector_matches(dom, el_idx, s, scope)),
            PseudoClass::Is(list) | PseudoClass::Where(list) => list.iter().any(|s| s.pseudo.is_none() && selector_matches(dom, el_idx, s, scope)),
            // Outside `@scope`, `:scope` is the document element.
            PseudoClass::Scope => scope.map_or_else(|| parent_element(dom, el_idx).is_none(), |s| s == el_idx),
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
    let d = i64::from(i) - i64::from(b);
    let a = i64::from(a);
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

/// Position among the siblings with the same tag, and their number.
fn type_index(dom: &Dom, el: usize) -> (i32, i32) {
    let (Some(p), Some(tag)) = (dom.nodes[el].parent, dom.element(el).map(|e| &e.tag)) else { return (1, 1) };
    let (mut idx, mut n) = (0, 0);
    for c in dom.element_children(p) {
        if dom.element(c).is_some_and(|e| e.tag == *tag) {
            n += 1;
            if c == el {
                idx = n;
            }
        }
    }
    (idx, n)
}

/// Whether `el` has a relative matching `sel`. As everywhere in a selector, compounds left of
/// the subject may match outside `el` here; slides do not depend on the difference.
fn has_match(dom: &Dom, el: usize, combinator: Combinator, sel: &Selector) -> bool {
    let hit = |c: usize| selector_matches(dom, c, sel, None);
    match combinator {
        Combinator::Child => dom.element_children(el).any(hit),
        Combinator::Descendant => dom.descendants(el).into_iter().any(hit),
        Combinator::Adjacent | Combinator::Sibling => {
            let Some(p) = dom.nodes[el].parent else { return false };
            let mut after = dom.element_children(p).skip_while(|&c| c != el).skip(1);
            if matches!(combinator, Combinator::Adjacent) { after.next().is_some_and(hit) } else { after.any(hit) }
        }
    }
}

fn parent_element(dom: &Dom, el: usize) -> Option<usize> {
    dom.nodes[el].parent.filter(|&p| dom.element(p).is_some())
}

/// The element siblings before `el`, nearest first.
fn elements_before(dom: &Dom, el: usize) -> impl Iterator<Item = usize> + '_ {
    let siblings = dom.nodes[el].parent.map_or(&[][..], |p| &dom.nodes[p].children);
    // Children are in the order they were parsed in, but for ones moved since.
    let at = siblings.binary_search(&el).ok().or_else(|| siblings.iter().position(|&c| c == el)).unwrap_or(0);
    siblings[..at].iter().rev().copied().filter(|&c| dom.element(c).is_some())
}

/// Whether `sel` (ignoring its pseudo-element) matches element `el`; `scope` is the root of
/// the `@scope` the rule is in.
#[must_use]
pub fn selector_matches(dom: &Dom, el: usize, sel: &Selector, scope: Option<usize>) -> bool {
    match_from(dom, el, sel, 0, scope) == Outcome::Match
}

/// The nearest scope root at or above `el`, and how many generations up it is.
fn scope_root(dom: &Dom, el: usize, roots: &[Selector]) -> Option<(usize, u32)> {
    let mut cur = Some(el);
    let mut hops = 0;
    while let Some(n) = cur {
        if roots.iter().any(|r| r.pseudo.is_none() && selector_matches(dom, n, r, None)) {
            return Some((n, hops));
        }
        cur = parent_element(dom, n);
        hops += 1;
    }
    None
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

/// How matching a selector went. The kinds of failure say which other elements are not worth
/// trying, which keeps long chains of combinators from multiplying the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Match,
    /// Not with this element.
    Here,
    /// Nor with any sibling before it.
    Siblings,
    /// Nor with any ancestor.
    Everywhere,
}

fn match_from(dom: &Dom, el: usize, sel: &Selector, k: usize, scope: Option<usize>) -> Outcome {
    // compounds are stored right to left: `k` = 0 is the subject.
    if !compound_matches(dom, el, &sel.compounds[k], scope) {
        return Outcome::Here;
    }
    if k + 1 == sel.compounds.len() {
        return Outcome::Match;
    }
    let next = |p: usize| match_from(dom, p, sel, k + 1, scope);
    match sel.combinators[k] {
        // Siblings have the same parent: what fails there fails for all of them.
        Combinator::Child => match parent_element(dom, el).map_or(Outcome::Everywhere, next) {
            Outcome::Here => Outcome::Siblings,
            r => r,
        },
        Combinator::Descendant => std::iter::successors(parent_element(dom, el), |&p| parent_element(dom, p))
            .map(next)
            .find(|r| matches!(r, Outcome::Match | Outcome::Everywhere))
            .unwrap_or(Outcome::Everywhere),
        Combinator::Adjacent => elements_before(dom, el).next().map_or(Outcome::Siblings, next),
        Combinator::Sibling => elements_before(dom, el).map(next).find(|r| *r != Outcome::Here).unwrap_or(Outcome::Siblings),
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
    /// Pseudo-elements some selector names.
    pseudos: HashSet<PseudoElement>,
}

/// An origin-ordered list of stylesheets.
#[derive(Debug, Default)]
pub struct Cascade<'a> {
    /// (sheet, is user-agent origin)
    pub sheets: Vec<(&'a Stylesheet, bool, Arc<RuleIndex>)>,
    /// A rule in `@container` was for an element looked at since this was last reset.
    pub container_hit: std::cell::Cell<bool>,
    /// `@property` registrations of all sheets (later sheets win).
    pub registered: HashMap<&'a str, &'a Registered>,
    /// Optional memo of match results, by element and pseudo-element: (key, sheet, rule,
    /// declaration). Valid while the DOM's structure and matched attributes are unchanged.
    pub memo: Option<std::cell::RefCell<MatchMemo>>,
}

/// Cascade sort key: origin and importance with the layer; specificity with the scope
/// proximity as its last component; order.
pub type CascadeKey = (u32, (u32, u32, u32, u32), usize);

/// First component of the [`CascadeKey`] of author declarations outside layers.
pub fn author_rank(important: bool) -> u32 {
    // Layers count the other way round for important declarations: unlayered ones lose.
    if important { 3 << 16 } else { (1 << 16) | u32::from(UNLAYERED) }
}

/// Memoised selector matching results (see [`Cascade::memo`]).
pub type MatchMemo = HashMap<(usize, Option<PseudoElement>), Vec<(CascadeKey, usize, usize, usize)>>;

/// Index keys (0 id, 1 class, 2 tag) of a compound's first `:is()`/`:where()` list when
/// every alternative is a single compound with such a key.
fn is_keys(c: &Compound) -> Option<Vec<(u8, String)>> {
    let list = c.pseudos.iter().find_map(|p| match p {
        PseudoClass::Is(l) | PseudoClass::Where(l) => Some(l),
        _ => None,
    })?;
    let mut keys = Vec::new();
    for sel in list.iter() {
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
            idx.pseudos.extend(sel.pseudo);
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
            } else if let Some(a) = last.attrs.first() {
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
    pub key: CascadeKey,
}

impl<'a> Cascade<'a> {
    #[cfg(test)]
    pub fn push(&mut self, sheet: &'a Stylesheet, user_agent: bool) {
        self.push_indexed(sheet, user_agent, Arc::new(index_sheet(sheet)));
    }

    /// Whether any rule is for this pseudo-element.
    #[must_use]
    pub fn names_pseudo(&self, pseudo: PseudoElement) -> bool {
        self.sheets.iter().any(|s| s.2.pseudos.contains(&pseudo))
    }

    /// Append a sheet with a prebuilt index (see [`index_sheet`]).
    pub fn push_indexed(&mut self, sheet: &'a Stylesheet, user_agent: bool, idx: Arc<RuleIndex>) {
        self.registered.extend(sheet.registered.iter().map(|(name, r)| (name.as_str(), r)));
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
        // Scope roots of `el` by `@scope` rule.
        let mut scopes: Vec<(Arc<Vec<Selector>>, Option<(usize, u32)>)> = Vec::new();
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
                if !ancestors_may_match(sel, bloom) {
                    continue;
                }
                let (scope, proximity) = match &rule.scope {
                    None => (None, 0),
                    Some(roots) => match scopes.iter().find(|(r, _)| Arc::ptr_eq(r, roots)) {
                        Some((_, None)) => continue,
                        Some((_, Some((root, hops)))) => (Some(*root), u32::MAX - hops),
                        None => {
                            let found = scope_root(dom, el, roots);
                            scopes.push((Arc::clone(roots), found));
                            let Some((root, hops)) = found else { continue };
                            (Some(root), u32::MAX - hops)
                        }
                    },
                };
                if !selector_matches(dom, el, sel, scope) {
                    continue;
                }
                // Highest specificity among the rule's matching selectors.
                let spec = (sel.specificity.0, sel.specificity.1, sel.specificity.2, proximity);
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
                if rule.container {
                    self.container_hit.set(true);
                    continue;
                }
                let base = order + ri * 1000 + sheet_no * 100_000_000;
                for (di, d) in rule.decls.iter().enumerate() {
                    let rank = match (d.important, *ua) {
                        (false, true) => 0,
                        (false, false) => (1 << 16) | u32::from(rule.layer),
                        (true, false) => (3 << 16) | u32::from(UNLAYERED - rule.layer),
                        (true, true) => 4 << 16,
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
        assert_eq!(red.key.1, (1, 1, 0, 0));
        let before = c.matched(&dom, span, Some(PseudoElement::Before));
        assert_eq!(before.len(), 1);
    }

    fn winner(css: &str, html: &str, prop: &str) -> Option<String> {
        let sheet = Stylesheet::parse(css, Viewport { width: 1280.0, height: 720.0 });
        let dom = parse(html);
        let el = dom.find(|e| e.attr("id") == Some("x")).expect("#x");
        let mut c = Cascade::default();
        c.push(&sheet, false);
        let mut m = c.matched(&dom, el, None);
        m.sort_by_key(|m| m.key);
        m.iter().rev().find(|m| m.decl.name == prop).map(|m| m.decl.value.clone())
    }

    #[test]
    fn nesting() {
        let html = "<div class=\"a on\"><p id=x class=\"b\">t</p></div>";
        let w = |css: &str| winner(css, html, "color");
        assert_eq!(w(".a { .b { color: red } }").as_deref(), Some("red"));
        assert_eq!(w(".b { .a & { color: red } }").as_deref(), Some("red"));
        assert_eq!(w(".a { &.on > .b { color: red } > .b { color: blue } }").as_deref(), Some("red"));
        assert_eq!(w(".b { color: red; @media (min-width: 640px) { color: blue } }").as_deref(), Some("blue"));
        assert_eq!(w(".b { color: red; @media (min-width: 6400px) { color: blue } }").as_deref(), Some("red"));
        assert_eq!(w(".b { @supports (color: color-mix(in lab, red, red)) { color: red } }").as_deref(), Some("red"));
        assert_eq!(w(".b { &:hover { color: red } }"), None);
        // Declarations after a nested rule still count, in order.
        assert_eq!(w(".b { color: red; @media all { color: blue } color: green }").as_deref(), Some("green"));
        assert_eq!(w(":where(.a > :not(:last-child)) { color: red }"), None);
        assert_eq!(w(".a { :where(& > :last-child) { color: red } }").as_deref(), Some("red"));
    }

    #[test]
    fn scope_and_layers() {
        let html = "<section data-s><div data-s><p id=x class=b>t</p></div></section><p class=b>u</p>";
        let w = |css: &str| winner(css, html, "color");
        assert_eq!(w("@scope ([data-s]) { .b { color: red } } .b { color: blue }").as_deref(), Some("red"));
        assert_eq!(w("@scope (section) { .b { color: red } } @scope ([data-s]) { .b { color: blue } } @scope (section) { .b { color: green } }").as_deref(), Some("blue"));
        assert_eq!(w("@scope (h1) { .b { color: red } }"), None);
        assert_eq!(w("@scope (div) { :scope > .b { color: red } & .b { color: blue } }").as_deref(), Some("red"));
        assert_eq!(w("@layer one, two; @layer two { p { color: red } } @layer one { #x { color: blue } }").as_deref(), Some("red"));
        assert_eq!(w("p { color: green } @layer one { #x { color: blue } }").as_deref(), Some("green"));
        assert_eq!(w("p { color: green !important } @layer one { p { color: blue !important } }").as_deref(), Some("blue"));
    }

    #[test]
    fn support_conditions() {
        assert!(supports("(color: color-mix(in lab, red, red))", 0));
        assert!(supports("(display: grid) and (not (margin-trim: inline))", 0));
        assert!(!supports("not (display: grid)", 0));
        // The probe of Tailwind's fallback for engines without `@property`.
        assert!(!supports("((-webkit-hyphens: none) and (not (margin-trim: inline))) or ((-moz-orient: inline) and (not (color:rgb(from red r g b))))", 0));
    }

    #[test]
    fn hostile_sheets_end() {
        let vp = Viewport { width: 1280.0, height: 720.0 };
        let deep = "a{".repeat(100_000);
        assert!(Stylesheet::parse(&deep, vp).rules.is_empty());
        for css in ["@", "@scope (", "@layer", "a{b:c;@", "&", "a{&{&{&", "@property", "}{", "a:not(", "\\", "a{\u{e9}:\\"] {
            let _ = Stylesheet::parse(css, vp);
        }
    }
}
