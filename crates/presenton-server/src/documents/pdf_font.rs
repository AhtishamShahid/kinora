//! The font half of pdf.js 5.6.205's text extraction: `PartialEvaluator`
//! `loadFont` / `translateFont` / `extractDataStructures` / `extractWidths`,
//! the `Font` constructor's unicode adjustments and `charsToGlyphs`. Only what
//! changes extracted text is ported: glyph unicode, advance width, vertical
//! metrics and the unicode category flags `getTextContent` reads.
// JS-semantics port: exact float comparisons and the upstream short names are intentional.
#![allow(clippy::float_cmp, clippy::many_single_char_names, clippy::struct_excessive_bools, clippy::similar_names, clippy::too_many_lines)]

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use hayro_syntax::object::{Array, Dict, Name, Object, Stream};

use super::pdf_cmaps::{builtin_cmap, extend_cmap};
use super::pdf_fontfile as ff;
use super::pdf_tables::{self as t, Metrics};

const FLAG_FIXED_PITCH: i64 = 1;
const FLAG_SERIF: i64 = 2;
const FLAG_SYMBOLIC: i64 = 4;
const FLAG_NONSYMBOLIC: i64 = 32;

/// A glyph as `getTextContent` sees it.
#[derive(Debug)]
pub struct Glyph {
    pub original_char_code: u32,
    pub unicode: String,
    pub width: f64,
    pub vmetric: Option<[f64; 3]>,
    pub is_whitespace: bool,
    pub is_zero_width_diacritic: bool,
    pub is_invisible_format_mark: bool,
}

/// `getCharUnicodeCategory`: `/^(\s)|(\p{Mn})|(\p{Cf})$/u`, leftmost match wins.
fn unicode_category(s: &str) -> (bool, bool, bool) {
    use unicode_categories::UnicodeCategories;
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if i == 0 && super::js::is_space(c) {
            return (true, false, false);
        }
        if c.is_mark_nonspacing() {
            return (false, true, false);
        }
        if i + 1 == chars.len() && c.is_other_format() {
            return (false, false, true);
        }
    }
    (false, false, false)
}

/// `String.fromCharCode(code)` (16-bit truncation; a lone surrogate prints as U+FFFD).
pub(crate) fn from_char_code(code: u32) -> String {
    char::from_u32(code & 0xffff).unwrap_or('\u{fffd}').to_string()
}

fn glyph_unicode(name: &str) -> Option<u32> {
    t::GLYPHS_UNICODE.binary_search_by(|(k, _)| (*k).cmp(name)).ok().map(|i| t::GLYPHS_UNICODE[i].1)
}

/// `parseInt(s, 16)` restricted to what glyph names need (`None` for NaN).
fn parse_hex_prefix(s: &str) -> Option<i64> {
    let s = s.trim_start_matches(super::js::is_space);
    let (neg, s) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    let digits: String = s.chars().take_while(char::is_ascii_hexdigit).collect();
    if digits.is_empty() {
        return None;
    }
    let v = i64::from_str_radix(&digits[..digits.len().min(15)], 16).ok()?;
    Some(if neg { -v } else { v })
}

/// `getUnicodeForGlyph`.
pub(crate) fn unicode_for_glyph(name: &str) -> Option<u32> {
    if let Some(u) = glyph_unicode(name) {
        return Some(u);
    }
    let b = name.as_bytes();
    if b.first() != Some(&b'u') {
        return None;
    }
    let hex = if b.len() == 7 && b[1] == b'n' && b[2] == b'i' {
        &name[3..]
    } else if (5..=7).contains(&b.len()) {
        &name[1..]
    } else {
        return None;
    };
    if hex != hex.to_uppercase() {
        return None;
    }
    parse_hex_prefix(hex).and_then(|v| u32::try_from(v).ok())
}

/// `Number(str)` for the 2–3 character `Cxx` glyph-name suffixes.
fn js_number(s: &str) -> Option<f64> {
    let s = super::js::trim(s);
    if s.is_empty() {
        return Some(0.0);
    }
    for (p, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(rest) = s.strip_prefix(p) {
            #[allow(clippy::cast_precision_loss)]
            return u64::from_str_radix(rest, radix).ok().map(|v| v as f64);
        }
    }
    if s.chars().any(|c| c.is_ascii_alphabetic() && c != 'e' && c != 'E') {
        return None;
    }
    s.parse::<f64>().ok()
}

pub(crate) fn normalize_font_name(name: &str) -> String {
    name.chars().filter(|&c| !super::js::is_space(c)).map(|c| if c == ',' || c == '_' { '-' } else { c }).collect()
}

fn lookup<'a>(table: &'a [(&'static str, &'static str)], key: &str) -> Option<&'a str> {
    table.binary_search_by(|(k, _)| (*k).cmp(key)).ok().map(|i| table[i].1)
}

fn std_font(name: &str) -> Option<&'static str> {
    lookup(t::STD_FONT_MAP, name)
}

fn non_std_font(name: &str) -> Option<&'static str> {
    lookup(t::NON_STD_FONT_MAP, name)
}

fn is_symbols_font(name: &str) -> bool {
    t::SYMBOLS_FONTS.binary_search(&name).is_ok()
}

fn is_serif_name(name: &str) -> bool {
    let wo = name.split('-').next().unwrap_or("");
    t::SERIF_FONTS.binary_search(&wo).is_ok() || wo.to_lowercase().contains("serif")
}

/// `getBaseFontMetrics`: `(defaultWidth, monospace, widths by glyph name)`.
fn base_font_metrics(name: &str) -> (f64, bool, &'static [(&'static str, u16)]) {
    let n = normalize_font_name(name);
    let n = std_font(&n).map_or(n, str::to_owned);
    let pick = |k: &str| t::METRICS.binary_search_by(|(m, _)| (*m).cmp(k)).ok().map(|i| &t::METRICS[i].1);
    let m = pick(&n).or_else(|| pick(if is_serif_name(name) { "Times-Roman" } else { "Helvetica" }));
    match m {
        Some(Metrics::Fixed(w)) => (f64::from(*w), true, &[]),
        Some(Metrics::Widths(w)) => (0.0, false, w),
        None => (0.0, false, &[]),
    }
}

fn width_by_glyph(widths: &[(&'static str, u16)], name: &str) -> Option<f64> {
    widths.binary_search_by(|(k, _)| (*k).cmp(name)).ok().map(|i| f64::from(widths[i].1)).filter(|w| *w != 0.0)
}

fn encoding_by_name(name: &str) -> Option<&'static [&'static str; 256]> {
    Some(match name {
        "WinAnsiEncoding" => &t::WIN_ANSI_ENCODING,
        "StandardEncoding" => &t::STANDARD_ENCODING,
        "MacRomanEncoding" => &t::MAC_ROMAN_ENCODING,
        "SymbolSetEncoding" => &t::SYMBOL_SET_ENCODING,
        "ZapfDingbatsEncoding" => &t::ZAPF_DINGBATS_ENCODING,
        "MacExpertEncoding" => &t::MAC_EXPERT_ENCODING,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// CMaps

/// A PostScript token from a CMap stream (pdf.js `Lexer.getObj`).
#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(Vec<u8>),
    Name(String),
    Cmd(String),
}

struct Lexer<'a> {
    d: &'a [u8],
    p: usize,
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c' | 0)
}

fn is_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn hex_val(b: u8) -> Option<u8> {
    char::from(b).to_digit(16).and_then(|v| u8::try_from(v).ok())
}

impl Lexer<'_> {
    fn next(&mut self) -> Option<Tok> {
        loop {
            let &b = self.d.get(self.p)?;
            if is_ws(b) {
                self.p += 1;
            } else if b == b'%' {
                while self.p < self.d.len() && !matches!(self.d[self.p], b'\r' | b'\n') {
                    self.p += 1;
                }
            } else {
                break;
            }
        }
        let b = self.d[self.p];
        self.p += 1;
        Some(match b {
            b'[' | b']' | b'{' | b'}' => Tok::Cmd(char::from(b).to_string()),
            b'<' if self.d.get(self.p) == Some(&b'<') => {
                self.p += 1;
                Tok::Cmd("<<".into())
            }
            b'>' if self.d.get(self.p) == Some(&b'>') => {
                self.p += 1;
                Tok::Cmd(">>".into())
            }
            b'<' => {
                let mut out = Vec::new();
                let mut hi: Option<u8> = None;
                while let Some(&c) = self.d.get(self.p) {
                    self.p += 1;
                    if c == b'>' {
                        break;
                    }
                    if let Some(v) = hex_val(c) {
                        if let Some(h) = hi.take() {
                            out.push(h << 4 | v);
                        } else {
                            hi = Some(v);
                        }
                    }
                }
                if let Some(h) = hi {
                    out.push(h << 4);
                }
                Tok::Str(out)
            }
            b'(' => {
                let mut out = Vec::new();
                let mut depth = 1;
                while let Some(&c) = self.d.get(self.p) {
                    self.p += 1;
                    match c {
                        b'(' => {
                            depth += 1;
                            out.push(c);
                        }
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                            out.push(c);
                        }
                        b'\\' => {
                            let Some(&e) = self.d.get(self.p) else { break };
                            self.p += 1;
                            match e {
                                b'n' => out.push(b'\n'),
                                b'r' => out.push(b'\r'),
                                b't' => out.push(b'\t'),
                                b'b' => out.push(8),
                                b'f' => out.push(12),
                                b'\r' => {
                                    if self.d.get(self.p) == Some(&b'\n') {
                                        self.p += 1;
                                    }
                                }
                                b'\n' => {}
                                b'0'..=b'7' => {
                                    let mut v = u32::from(e - b'0');
                                    for _ in 0..2 {
                                        match self.d.get(self.p) {
                                            Some(&o @ b'0'..=b'7') => {
                                                v = v * 8 + u32::from(o - b'0');
                                                self.p += 1;
                                            }
                                            _ => break,
                                        }
                                    }
                                    out.push((v & 0xff) as u8);
                                }
                                _ => out.push(e),
                            }
                        }
                        _ => out.push(c),
                    }
                }
                Tok::Str(out)
            }
            b'/' => {
                let mut out = Vec::new();
                while let Some(&c) = self.d.get(self.p) {
                    if is_ws(c) || is_delim(c) {
                        break;
                    }
                    self.p += 1;
                    if c == b'#'
                        && let (Some(h), Some(l)) = (self.d.get(self.p).copied().and_then(hex_val), self.d.get(self.p + 1).copied().and_then(hex_val))
                    {
                        out.push(h << 4 | l);
                        self.p += 2;
                    } else {
                        out.push(c);
                    }
                }
                Tok::Name(out.iter().map(|&c| char::from(c)).collect())
            }
            _ => {
                let start = self.p - 1;
                while let Some(&c) = self.d.get(self.p) {
                    if is_ws(c) || is_delim(c) {
                        break;
                    }
                    self.p += 1;
                }
                let word = String::from_utf8_lossy(&self.d[start..self.p]).into_owned();
                if matches!(b, b'0'..=b'9' | b'+' | b'-' | b'.')
                    && let Ok(v) = word.parse::<f64>()
                {
                    Tok::Num(v)
                } else {
                    Tok::Cmd(word)
                }
            }
        })
    }
}

/// A CMap value: a CID (`cidchar`/`cidrange`) or a byte string (`bfchar`/`bfrange`).
#[derive(Debug, Clone, PartialEq)]
pub enum CVal {
    Cid(u32),
    Str(Vec<u8>),
}

/// pdf.js `CMap` / `IdentityCMap`.
#[derive(Debug, Default)]
pub struct CMap {
    pub(super) ranges: [Vec<(u32, u32)>; 4],
    pub(super) map: BTreeMap<u32, CVal>,
    pub(super) identity: bool,
    /// Created by `createBuiltInCMap` (a predefined CMap, not an embedded stream).
    pub(super) builtin: bool,
    pub vertical: bool,
}

const MAX_MAP_RANGE: u32 = (1 << 24) - 1;

fn str_to_int(s: &[u8]) -> u32 {
    s.iter().fold(0u32, |a, &b| a.wrapping_shl(8) | u32::from(b))
}

impl CMap {
    pub(super) fn identity(vertical: bool) -> Self {
        let mut c = Self { identity: true, vertical, ..Self::default() };
        c.ranges[1].push((0, 0xffff));
        c
    }

    fn lookup(&self, code: u32) -> Option<CVal> {
        if self.identity {
            return (code <= 0xffff).then_some(CVal::Cid(code));
        }
        self.map.get(&code).cloned()
    }

    /// `readCharCode`: bytes past the end read as 0 (JS `NaN | 0`).
    fn read_char_code(&self, s: &[u8], offset: usize) -> (u32, usize) {
        let mut c: u32 = 0;
        for (n, ranges) in self.ranges.iter().enumerate() {
            c = c.wrapping_shl(8) | u32::from(s.get(offset + n).copied().unwrap_or(0));
            if ranges.iter().any(|&(lo, hi)| c >= lo && c <= hi) {
                return (c, n + 1);
            }
        }
        (0, 1)
    }

    /// `CMapFactory.create` over an embedded stream (`parseCMap`, then
    /// `extendCMap` for `usecmap`); `None` where pdf.js throws.
    fn parse(data: &[u8]) -> Option<Self> {
        let mut cmap = Self::default();
        let mut name = String::new();
        let mut lx = Lexer { d: data, p: 0 };
        let mut use_cmap: Option<String> = None;
        let mut previous: Option<String> = None;
        while let Some(tok) = lx.next() {
            match tok {
                Tok::Name(n) => {
                    if n == "WMode" {
                        if let Some(Tok::Num(v)) = lx.next() {
                            cmap.vertical = v != 0.0;
                        }
                    } else if n == "CMapName"
                        && let Some(Tok::Name(v)) = lx.next()
                    {
                        name = v;
                    }
                    previous = Some(n);
                }
                Tok::Cmd(c) => match c.as_str() {
                    "endcmap" => break,
                    "usecmap" => use_cmap.clone_from(&previous),
                    "begincodespacerange" => cmap.parse_codespace(&mut lx),
                    "beginbfchar" | "begincidchar" => cmap.parse_char(&mut lx, c == "begincidchar"),
                    "beginbfrange" => cmap.parse_bf_range(&mut lx),
                    "begincidrange" => cmap.parse_cid_range(&mut lx),
                    _ => {}
                },
                _ => {}
            }
        }
        if let Some(u) = use_cmap {
            cmap = extend_cmap(cmap, &u)?;
        }
        // `isIdentityCMap`: a complete Identity-H/V map becomes the built-in one.
        if (name == "Identity-H" || name == "Identity-V")
            && cmap.map.len() == 0x10000
            && cmap.map.iter().all(|(k, v)| *v == CVal::Cid(*k))
        {
            return builtin_cmap(&name);
        }
        Some(cmap)
    }

    fn parse_codespace(&mut self, lx: &mut Lexer<'_>) {
        while let Some(tok) = lx.next() {
            let Tok::Str(lo) = tok else { return };
            let Some(Tok::Str(hi)) = lx.next() else { return };
            if (1..=4).contains(&hi.len()) {
                self.ranges[hi.len() - 1].push((str_to_int(&lo), str_to_int(&hi)));
            }
        }
    }

    fn parse_char(&mut self, lx: &mut Lexer<'_>, cid: bool) {
        while let Some(tok) = lx.next() {
            let Tok::Str(src) = tok else { return };
            match lx.next() {
                Some(Tok::Str(dst)) if !cid => {
                    self.map.insert(str_to_int(&src), CVal::Str(dst));
                }
                Some(Tok::Num(n)) if cid && n.fract() == 0.0 && n >= 0.0 => {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    self.map.insert(str_to_int(&src), CVal::Cid(n as u32));
                }
                _ => return,
            }
        }
    }

    fn parse_bf_range(&mut self, lx: &mut Lexer<'_>) {
        while let Some(tok) = lx.next() {
            let Tok::Str(lo) = tok else { return };
            let Some(Tok::Str(hi)) = lx.next() else { return };
            let (mut low, high) = (str_to_int(&lo), str_to_int(&hi));
            match lx.next() {
                Some(Tok::Str(mut dst)) => {
                    if high.wrapping_sub(low) > MAX_MAP_RANGE || dst.is_empty() {
                        continue;
                    }
                    let last = dst.len() - 1;
                    while low <= high {
                        self.map.insert(low, CVal::Str(dst.clone()));
                        low += 1;
                        if dst[last] == 0xff {
                            if last >= 1 {
                                dst[last - 1] = dst[last - 1].wrapping_add(1);
                                dst[last] = 0;
                            } else {
                                dst = vec![0];
                            }
                        } else {
                            dst[last] += 1;
                        }
                    }
                }
                Some(Tok::Num(n)) if n.fract() == 0.0 => {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let mut dst = from_char_code(n as u32).encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
                    // `String.fromCharCode(n)` is a one-character JS string: one byte.
                    dst = vec![*dst.last().unwrap_or(&0)];
                    while low <= high && high - low <= MAX_MAP_RANGE {
                        self.map.insert(low, CVal::Str(dst.clone()));
                        low += 1;
                        dst[0] = dst[0].wrapping_add(1);
                    }
                }
                Some(Tok::Cmd(c)) if c == "[" => {
                    let mut items = Vec::new();
                    while let Some(tok) = lx.next() {
                        if tok == Tok::Cmd("]".into()) {
                            break;
                        }
                        items.push(tok);
                    }
                    for item in items {
                        if low > high {
                            break;
                        }
                        if let Tok::Str(s) = item {
                            self.map.insert(low, CVal::Str(s));
                        }
                        low += 1;
                    }
                }
                _ => return,
            }
        }
    }

    fn parse_cid_range(&mut self, lx: &mut Lexer<'_>) {
        while let Some(tok) = lx.next() {
            let Tok::Str(lo) = tok else { return };
            let Some(Tok::Str(hi)) = lx.next() else { return };
            let Some(Tok::Num(n)) = lx.next() else { return };
            let (mut low, high) = (str_to_int(&lo), str_to_int(&hi));
            if high.wrapping_sub(low) > MAX_MAP_RANGE {
                continue;
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let mut dst = n as u32;
            while low <= high {
                self.map.insert(low, CVal::Cid(dst));
                low += 1;
                dst += 1;
            }
        }
    }
}


// ---------------------------------------------------------------------------
// ToUnicode

#[derive(Debug, Clone)]
pub enum ToUnicode {
    Map(BTreeMap<u32, String>),
    Identity { first: u32, last: u32 },
}

impl ToUnicode {
    fn get(&self, c: u32) -> Option<String> {
        match self {
            Self::Map(m) => m.get(&c).cloned(),
            Self::Identity { first, last } => (*first <= c && c <= *last).then(|| from_char_code(c)),
        }
    }

    fn has(&self, c: u32) -> bool {
        match self {
            Self::Map(m) => m.contains_key(&c),
            Self::Identity { first, last } => *first <= c && c <= *last,
        }
    }

    fn non_empty(&self) -> bool {
        match self {
            Self::Map(m) => !m.is_empty(),
            Self::Identity { first, last } => last + 1 > *first,
        }
    }

    fn amend(&mut self, other: BTreeMap<u32, String>) {
        if let Self::Map(m) = self {
            m.extend(other);
        }
    }

    fn char_code_of(&self, v: &str) -> Option<u32> {
        match self {
            Self::Map(m) => m.iter().find(|(_, s)| s.as_str() == v).map(|(k, _)| *k),
            Self::Identity { first, last } => {
                let mut it = v.chars();
                let c = u32::from(it.next()?);
                (it.next().is_none() && *first <= c && c <= *last).then_some(c)
            }
        }
    }
}

/// UTF-16BE bytes → string, pdf.js `readToUnicode` style (odd length gets a leading NUL).
fn utf16be_token(token: &[u8]) -> String {
    let mut tok = token.to_vec();
    if !tok.len().is_multiple_of(2) {
        tok.insert(0, 0);
    }
    let mut out = String::new();
    let mut k = 0;
    while k + 1 < tok.len() {
        let w1 = u32::from(tok[k]) << 8 | u32::from(tok[k + 1]);
        if w1 & 0xf800 != 0xd800 {
            out.push(char::from_u32(w1).unwrap_or('\u{fffd}'));
            k += 2;
            continue;
        }
        k += 2;
        let w2 = u32::from(tok.get(k).copied().unwrap_or(0)) << 8 | u32::from(tok.get(k + 1).copied().unwrap_or(0));
        out.push(char::from_u32(((w1 & 0x3ff) << 10) + (w2 & 0x3ff) + 0x10000).unwrap_or('\u{fffd}'));
        k += 2;
    }
    out
}

fn is_numeric_to_unicode(obj: Option<&Object<'_>>) -> bool {
    let Some(Object::Name(n)) = obj else { return false };
    builtin_cmap(&name_str(n)).is_some_and(|c| !c.identity && c.map.values().any(|v| matches!(v, CVal::Cid(_))))
}

/// `readToUnicode`. A predefined CMap named here maps codes to CIDs (pdf.js
/// keeps the raw values); errors yield no map (`ignoreErrors`).
fn read_to_unicode(obj: Option<Object<'_>>) -> Option<ToUnicode> {
    match obj? {
        Object::Name(n) => {
            let cmap = builtin_cmap(&name_str(&n))?;
            if cmap.identity {
                return Some(ToUnicode::Identity { first: 0, last: 0xffff });
            }
            let map = cmap
                .map
                .into_iter()
                .filter_map(|(k, v)| {
                    let s = match v {
                        CVal::Cid(0) => return None,
                        CVal::Cid(n) => from_char_code(n),
                        CVal::Str(b) => b.iter().map(|&c| char::from(c)).collect(),
                    };
                    Some((k, s))
                })
                .collect();
            Some(ToUnicode::Map(map))
        }
        Object::Stream(s) => {
            let data = s.decoded().ok()?;
            let cmap = CMap::parse(&data)?;
            if cmap.identity {
                return Some(ToUnicode::Identity { first: 0, last: 0xffff });
            }
            let map = cmap
                .map
                .into_iter()
                .map(|(k, v)| {
                    let s = match v {
                        CVal::Cid(n) => char::from_u32(n).map(String::from).unwrap_or_default(),
                        CVal::Str(tok) => utf16be_token(&tok),
                    };
                    (k, s)
                })
                .collect();
            Some(ToUnicode::Map(map))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Font

#[derive(Debug)]
pub struct Font {
    pub name: String,
    pub error: bool,
    pub vertical: bool,
    pub is_type3: bool,
    pub font_matrix: [f64; 6],
    pub bbox: [f64; 4],
    cmap: Option<CMap>,
    to_unicode: ToUnicode,
    widths: HashMap<u32, f64>,
    default_width: f64,
    vmetrics: HashMap<u32, [f64; 3]>,
    default_vmetrics: Option<[f64; 3]>,
    missing_file: bool,
    is_type1: bool,
    differences: BTreeMap<u32, String>,
    default_encoding: Vec<String>,
    cache: std::cell::RefCell<HashMap<u32, Rc<Glyph>>>,
}

const FONT_IDENTITY_MATRIX: [f64; 6] = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];

/// Font loading inputs collected like pdf.js `properties`.
struct Props {
    type_: String,
    name: String,
    composite: bool,
    file: Option<Vec<u8>>,
    is_internal: bool,
    flags: i64,
    first_char: u32,
    last_char: u32,
    to_unicode_raw: Option<ToUnicode>,
    differences: BTreeMap<u32, String>,
    base_encoding_name: Option<String>,
    default_encoding: Vec<String>,
    has_encoding: bool,
    fallback_to_unicode: Option<BTreeMap<u32, String>>,
    has_included: bool,
    default_encoding_name: &'static str,
    widths: HashMap<u32, f64>,
    default_width: f64,
    vmetrics: HashMap<u32, [f64; 3]>,
    default_vmetrics: Option<[f64; 3]>,
    cmap: Option<CMap>,
    vertical: bool,
    cid_system_info: Option<(String, String)>,
    /// The Type0 `/Encoding` name (`properties.cidEncoding`).
    cid_encoding: String,
    /// The `/ToUnicode` is a predefined CMap mapping to CIDs (JS numbers).
    to_unicode_numeric: bool,
    /// The font dictionary's `/FontMatrix` (identity when absent).
    dict_font_matrix: [f64; 6],
}

fn enc_vec(e: &[&str; 256]) -> Vec<String> {
    e.iter().map(|s| (*s).to_owned()).collect()
}

fn name_str(n: &Name<'_>) -> String {
    n.as_ref().iter().map(|&b| char::from(b)).collect()
}

fn num(o: &Object<'_>) -> Option<f64> {
    match o {
        Object::Number(n) => Some(n.as_f64()),
        _ => None,
    }
}

fn int(o: &Object<'_>) -> Option<i64> {
    #[allow(clippy::cast_possible_truncation)]
    num(o).filter(|v| v.fract() == 0.0).map(|v| v as i64)
}

fn get_int(d: &Dict<'_>, k: &[u8]) -> Option<i64> {
    d.get::<Object<'_>>(k).as_ref().and_then(int)
}

fn get_num(d: &Dict<'_>, k: &[u8]) -> Option<f64> {
    d.get::<Object<'_>>(k).as_ref().and_then(num)
}

fn numbers(a: &Array<'_>) -> Vec<Option<f64>> {
    a.iter::<Object<'_>>().map(|o| num(&o)).collect()
}

pub(crate) fn matrix(d: &Dict<'_>, k: &[u8]) -> Option<[f64; 6]> {
    let a = d.get::<Array<'_>>(k)?;
    let v: Vec<f64> = numbers(&a).into_iter().collect::<Option<Vec<_>>>()?;
    <[f64; 6]>::try_from(v).ok()
}

impl Font {
    #[must_use]
    pub fn error() -> Self {
        Self {
            name: String::new(),
            error: true,
            vertical: false,
            is_type3: false,
            font_matrix: FONT_IDENTITY_MATRIX,
            bbox: [0.0; 4],
            cmap: None,
            to_unicode: ToUnicode::Map(BTreeMap::new()),
            widths: HashMap::new(),
            default_width: 0.0,
            vmetrics: HashMap::new(),
            default_vmetrics: None,
            missing_file: true,
            is_type1: false,
            differences: BTreeMap::new(),
            default_encoding: Vec::new(),
            cache: std::cell::RefCell::default(),
        }
    }

    /// The fallback dict pdf.js uses for a missing font resource.
    #[must_use]
    pub fn fallback() -> Self {
        let (dw, _, w) = base_font_metrics("Helvetica");
        let mut p = Props::new("FallbackType", "Helvetica");
        p.is_internal = true;
        p.file = Some(Vec::new());
        p.flags = FLAG_NONSYMBOLIC;
        p.base_encoding_name = Some("WinAnsiEncoding".into());
        p.default_encoding = enc_vec(&t::WIN_ANSI_ENCODING);
        p.default_encoding_name = "WinAnsiEncoding";
        p.has_encoding = true;
        build_to_unicode(&mut p);
        p.widths = char_code_to_width(w, &p);
        p.default_width = dw;
        Self::from_props(p, FONT_IDENTITY_MATRIX, [0.0; 4]).unwrap_or_else(Self::error)
    }

    /// `loadFont` + `translateFont` for a font dictionary (errors give an `ErrorFont`).
    #[must_use]
    pub fn load(base: &Dict<'_>) -> Self {
        Self::try_load(base).unwrap_or_else(Self::error)
    }

    fn try_load(base: &Dict<'_>) -> Option<Self> {
        let mut type_ = base.get::<Name<'_>>(b"Subtype").map(|n| name_str(&n))?;
        let mut dict = base.clone();
        let mut composite = false;
        if type_ == "Type0" {
            let df = base.get::<Object<'_>>(b"DescendantFonts")?;
            dict = match df {
                Object::Array(a) => a.iter::<Dict<'_>>().next()?,
                Object::Dict(d) => d,
                _ => return None,
            };
            type_ = dict.get::<Name<'_>>(b"Subtype").map(|n| name_str(&n))?;
            composite = true;
        }
        let first_char = get_int(&dict, b"FirstChar").and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
        let last_char = get_int(&dict, b"LastChar").and_then(|v| u32::try_from(v).ok()).unwrap_or(if composite { 0xffff } else { 0xff });
        let descriptor = dict.get::<Dict<'_>>(b"FontDescriptor");
        let to_unicode_obj = dict.get::<Object<'_>>(b"ToUnicode").or_else(|| base.get::<Object<'_>>(b"ToUnicode"));
        let is_type3 = type_ == "Type3";

        let Some(descriptor) = descriptor.or_else(|| is_type3.then(Dict::empty)) else {
            // A font without a descriptor: a standard 14 font (or a guess at one).
            let base_font = normalize_font_name(&dict.get::<Name<'_>>(b"BaseFont").map(|n| name_str(&n))?);
            let (dw, mono, mw) = base_font_metrics(&base_font);
            let wo = base_font.split('-').next().unwrap_or("").to_owned();
            let flags = (if is_serif_name(&wo) { FLAG_SERIF } else { 0 })
                | (if mono { FLAG_FIXED_PITCH } else { 0 })
                | (if is_symbols_font(&wo) { FLAG_SYMBOLIC } else { FLAG_NONSYMBOLIC });
            let mut p = Props::new(&type_, &base_font);
            p.flags = flags;
            p.first_char = first_char;
            p.last_char = last_char;
            p.to_unicode_numeric = is_numeric_to_unicode(to_unicode_obj.as_ref());
            p.to_unicode_raw = read_to_unicode(to_unicode_obj);
            p.default_width = dw;
            if std_font(&base_font).is_some() {
                p.is_internal = true;
                p.file = Some(Vec::new());
            }
            extract_data_structures(&dict, &mut p)?;
            p.widths = match dict.get::<Array<'_>>(b"Widths") {
                Some(a) => simple_widths(&a, first_char),
                None => char_code_to_width(mw, &p),
            };
            return Self::from_props(p, FONT_IDENTITY_MATRIX, [0.0; 4]);
        };

        let mut font_name = match descriptor.get::<Object<'_>>(b"FontName") {
            Some(Object::Name(n)) => Some(name_str(&n)),
            Some(Object::String(s)) => Some(s.as_bytes().iter().map(|&b| char::from(b)).collect()),
            _ => None,
        };
        let base_font = match dict.get::<Object<'_>>(b"BaseFont") {
            Some(Object::Name(n)) => Some(name_str(&n)),
            Some(Object::String(s)) => Some(s.as_bytes().iter().map(|&b| char::from(b)).collect()),
            _ => None,
        };
        if is_type3 {
            if font_name.is_none() {
                font_name = Some(type_.clone());
            }
        } else if font_name != base_font {
            if let (Some(f), Some(b)) = (&font_name, &base_font)
                && (b.starts_with(f.as_str()) || (!is_known_font_name(f) && is_known_font_name(b)))
            {
                font_name = None;
            }
            if font_name.is_none() {
                font_name.clone_from(&base_font);
            }
        }
        let font_name = font_name?;

        let file = [&b"FontFile"[..], b"FontFile2", b"FontFile3"]
            .iter()
            .find(|k| descriptor.contains_key(k))
            .and_then(|k| descriptor.get::<Stream<'_>>(k))
            .and_then(|s| s.decoded().ok().map(std::borrow::Cow::into_owned))
            .filter(|d| !d.is_empty());
        let mut p = Props::new(&type_, &font_name);
        p.composite = composite;
        p.first_char = first_char;
        p.last_char = last_char;
        p.to_unicode_numeric = is_numeric_to_unicode(to_unicode_obj.as_ref());
        p.to_unicode_raw = read_to_unicode(to_unicode_obj);
        p.flags = get_int(&descriptor, b"Flags").unwrap_or(0);
        if file.is_some() {
            p.file = file;
        } else if !is_type3 && std_font(&normalize_font_name(&font_name)).is_some() {
            p.is_internal = true;
            p.file = Some(Vec::new());
        }
        let font_matrix = matrix(&dict, b"FontMatrix").unwrap_or(FONT_IDENTITY_MATRIX);
        p.dict_font_matrix = font_matrix;
        let bbox = descriptor
            .get::<Array<'_>>(b"FontBBox")
            .or_else(|| dict.get::<Array<'_>>(b"FontBBox"))
            .and_then(|a| numbers(&a).into_iter().collect::<Option<Vec<_>>>())
            .and_then(|v| <[f64; 4]>::try_from(v).ok())
            .map_or([0.0; 4], |b| [b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3])]);
        if composite {
            let cmap = match base.get::<Object<'_>>(b"Encoding")? {
                Object::Name(n) => {
                    p.cid_encoding = name_str(&n);
                    builtin_cmap(&p.cid_encoding)?
                }
                Object::Stream(s) => CMap::parse(&s.decoded().ok()?)?,
                _ => return None,
            };
            p.vertical = cmap.vertical;
            p.cmap = Some(cmap);
            if let Some(info) = dict.get::<Dict<'_>>(b"CIDSystemInfo") {
                let s = |k: &[u8]| info.get::<hayro_syntax::object::String<'_>>(k).map(|s| s.as_bytes().iter().map(|&b| char::from(b)).collect::<String>()).unwrap_or_default();
                p.cid_system_info = Some((s(b"Registry"), s(b"Ordering")));
            }
        }
        extract_data_structures(&dict, &mut p)?;
        extract_widths(&dict, &descriptor, &mut p);
        Self::from_props(p, font_matrix, bbox)
    }

    /// The `Font` constructor's unicode adjustments.
    /// `None` where the constructor throws (the font becomes an `ErrorFont`).
    fn from_props(mut p: Props, mut font_matrix: [f64; 6], bbox: [f64; 4]) -> Option<Self> {
        let is_type3 = p.type_ == "Type3";
        let mut missing_file = false;
        if !is_type3 {
            match p.file.take() {
                None => missing_file = true,
                Some(file) if !p.is_internal => {
                    if let Some(m) = adjust_for_font_file(&file, &mut p) {
                        if let Ok(m) = <[f64; 6]>::try_from(&m[..m.len().min(6)]) {
                            font_matrix = m;
                        }
                    } else {
                        // The program failed to parse: `fallbackToSystemFont`.
                        missing_file = true;
                    }
                }
                Some(_) => {}
            }
            if !missing_file && font_matrix[0] != FONT_IDENTITY_MATRIX[0] {
                // `adjustWidths`.
                let scale = 0.001 / font_matrix[0];
                for w in p.widths.values_mut() {
                    *w *= scale;
                }
                p.default_width *= scale;
            }
            if missing_file {
                // `fallbackToSystemFont` iterates the toUnicode map with
                // `codePointAt`, which throws on the numeric values a
                // predefined-CMap `/ToUnicode` name produces.
                let n = normalize_font_name(&p.name);
                let mapped = std_font(&n).or_else(|| non_std_font(&n)).unwrap_or(&n).to_lowercase();
                if p.to_unicode_numeric && !mapped.contains("symbol") && !mapped.contains("dingbats") {
                    return None;
                }
                fallback_glyph_map(&mut p);
            }
            amend_fallback_to_unicode(&mut p);
        }
        let to_unicode = p.to_unicode_raw.take().unwrap_or(ToUnicode::Map(BTreeMap::new()));
        Some(Self {
            name: p.name,
            error: false,
            vertical: p.vertical,
            is_type3,
            font_matrix,
            bbox,
            cmap: p.cmap,
            to_unicode,
            widths: p.widths,
            default_width: p.default_width,
            vmetrics: p.vmetrics,
            default_vmetrics: p.default_vmetrics,
            missing_file,
            is_type1: p.type_ == "Type1",
            differences: p.differences,
            default_encoding: p.default_encoding,
            cache: std::cell::RefCell::default(),
        })
    }

    fn space_width(&self) -> f64 {
        for g in ["space", "minus", "one", "i", "I"] {
            let Some(u) = glyph_unicode(g) else { continue };
            let s = from_char_code(u);
            let mut code = 0;
            if let Some(cmap) = &self.cmap
                && let Some(v) = cmap.lookup(u)
            {
                code = cid_of(u, &v);
            }
            if code == 0 {
                code = self.to_unicode.char_code_of(&s).unwrap_or(0);
            }
            if code == 0 {
                code = u;
            }
            if let Some(&w) = self.widths.get(&code)
                && w != 0.0
            {
                return w;
            }
        }
        self.default_width
    }

    fn char_to_glyph(&self, code: u32) -> Rc<Glyph> {
        if let Some(g) = self.cache.borrow().get(&code) {
            return g.clone();
        }
        let mut width_code = code;
        if let Some(cmap) = &self.cmap
            && let Some(v) = cmap.lookup(code)
        {
            width_code = cid_of(code, &v);
        }
        let mut width = self.widths.get(&width_code).copied().unwrap_or(self.default_width);
        let vmetric = if self.vertical { self.vmetrics.get(&width_code).copied().or(self.default_vmetrics) } else { None };
        let mut unicode = self.to_unicode.get(code).filter(|s| !s.is_empty()).unwrap_or_else(|| from_char_code(code));
        if self.missing_file && self.is_type1 {
            let name = self
                .differences
                .get(&code)
                .filter(|s| !s.is_empty())
                .or_else(|| usize::try_from(code).ok().and_then(|i| self.default_encoding.get(i)));
            if name.is_some_and(String::is_empty) {
                if width == 0.0 {
                    width = self.space_width();
                }
                unicode = " ".into();
            }
        }
        let (ws, mn, cf) = unicode_category(&unicode);
        let g = Rc::new(Glyph {
            original_char_code: code,
            unicode,
            width,
            vmetric,
            is_whitespace: ws,
            is_zero_width_diacritic: mn,
            is_invisible_format_mark: cf,
        });
        self.cache.borrow_mut().insert(code, g.clone());
        g
    }

    /// `charsToGlyphs`.
    pub fn chars_to_glyphs(&self, chars: &[u8]) -> Vec<Rc<Glyph>> {
        if self.error {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(cmap) = &self.cmap {
            let mut i = 0;
            while i < chars.len() {
                let (code, len) = cmap.read_char_code(chars, i);
                i += len;
                out.push(self.char_to_glyph(code));
            }
        } else {
            out.extend(chars.iter().map(|&b| self.char_to_glyph(u32::from(b))));
        }
        out
    }
}

/// `convertCidString`.
fn cid_of(code: u32, v: &CVal) -> u32 {
    match v {
        CVal::Cid(n) => *n,
        CVal::Str(s) => match s.len() {
            1 => u32::from(s[0]),
            2 => u32::from(s[0]) << 8 | u32::from(s[1]),
            _ => code,
        },
    }
}

fn is_known_font_name(name: &str) -> bool {
    let n = normalize_font_name(name);
    std_font(&n).is_some() || non_std_font(&n).is_some() || t::SERIF_FONTS.binary_search(&n.as_str()).is_ok() || is_symbols_font(&n)
}

impl Props {
    fn new(type_: &str, name: &str) -> Self {
        Self {
            type_: type_.to_owned(),
            name: name.to_owned(),
            composite: false,
            file: None,
            is_internal: false,
            flags: 0,
            first_char: 0,
            last_char: 0xff,
            to_unicode_raw: None,
            differences: BTreeMap::new(),
            base_encoding_name: None,
            default_encoding: enc_vec(&t::STANDARD_ENCODING),
            has_encoding: false,
            fallback_to_unicode: None,
            has_included: false,
            default_encoding_name: "StandardEncoding",
            widths: HashMap::new(),
            default_width: 0.0,
            vmetrics: HashMap::new(),
            default_vmetrics: None,
            cmap: None,
            vertical: false,
            cid_system_info: None,
            cid_encoding: String::new(),
            to_unicode_numeric: false,
            dict_font_matrix: FONT_IDENTITY_MATRIX,
        }
    }
}

fn simple_widths(a: &Array<'_>, first: u32) -> HashMap<u32, f64> {
    let mut out = HashMap::new();
    for (j, w) in (first..).zip(numbers(a)) {
        if let Some(w) = w {
            out.insert(j, w);
        }
    }
    out
}

/// `buildCharCodeToWidth`.
fn char_code_to_width(widths: &[(&'static str, u16)], p: &Props) -> HashMap<u32, f64> {
    let mut out = HashMap::new();
    for code in 0..256u32 {
        if let Some(w) = p.differences.get(&code).and_then(|n| width_by_glyph(widths, n)) {
            out.insert(code, w);
            continue;
        }
        if let Some(w) = p.default_encoding.get(code as usize).and_then(|n| width_by_glyph(widths, n)) {
            out.insert(code, w);
        }
    }
    out
}

/// GBK names of Chinese fonts `extractDataStructures` turns into composite fonts.
const CHINESE_FONT_NAMES: [&[u8]; 10] = [
    b"\xCB\xCE\xCC\xE5",
    b"\xBA\xDA\xCC\xE5",
    b"\xBF\xAC\xCC\xE5",
    b"\xB7\xC2\xCB\xCE",
    b"\xBF\xAC\xCC\xE5_GB2312",
    b"\xB7\xC2\xCB\xCE_GB2312",
    b"\xC1\xA5\xCA\xE9",
    b"\xD0\xC2\xCB\xCE",
    b"\xB7\xC2\xCB\xCE\xCC\xE5",
    b"\xD0\xA1\xB1\xEA\xCB\xCE",
];

/// `extractDataStructures` (+ `buildToUnicode`); `None` where pdf.js throws.
fn extract_data_structures(dict: &Dict<'_>, p: &mut Props) -> Option<()> {
    let mut differences = BTreeMap::new();
    let mut base_encoding_name: Option<String> = None;
    if dict.contains_key(b"Encoding") {
        match dict.get::<Object<'_>>(b"Encoding") {
            Some(Object::Dict(enc)) => {
                base_encoding_name = enc.get::<Name<'_>>(b"BaseEncoding").map(|n| name_str(&n));
                if let Some(diff) = enc.get::<Array<'_>>(b"Differences") {
                    let mut index: i64 = 0;
                    for entry in diff.iter::<Object<'_>>() {
                        match entry {
                            Object::Number(n) => {
                                #[allow(clippy::cast_possible_truncation)]
                                {
                                    index = n.as_f64() as i64;
                                }
                            }
                            Object::Name(n) => {
                                if let Ok(i) = u32::try_from(index) {
                                    differences.insert(i, name_str(&n));
                                }
                                index += 1;
                            }
                            _ => break,
                        }
                    }
                }
            }
            Some(Object::Name(n)) => base_encoding_name = Some(name_str(&n)),
            _ => {}
        }
        if !matches!(base_encoding_name.as_deref(), Some("MacRomanEncoding" | "MacExpertEncoding" | "WinAnsiEncoding")) {
            base_encoding_name = None;
        }
    }
    let non_embedded = p.file.is_none() || p.is_internal;
    let is_symbols_name = is_symbols_font(&p.name);
    if base_encoding_name.is_some() && non_embedded && is_symbols_name {
        base_encoding_name = None;
    }
    if base_encoding_name.as_deref() == Some("WinAnsiEncoding") && non_embedded && p.name.chars().next().is_some_and(|c| u32::from(c) >= 0xb7) {
        let latin1: Option<Vec<u8>> = p.name.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect();
        if latin1.is_some_and(|n| CHINESE_FONT_NAMES.contains(&n.as_slice())) {
            base_encoding_name = None;
            p.composite = true;
            let cmap = builtin_cmap("GBK-EUC-H")?;
            p.vertical = cmap.vertical;
            p.cmap = Some(cmap);
            p.cid_system_info = Some(("Adobe".into(), "GB1".into()));
        }
    }
    if let Some(name) = &base_encoding_name {
        p.default_encoding = enc_vec(encoding_by_name(name).unwrap_or(&t::STANDARD_ENCODING));
        p.default_encoding_name = match name.as_str() {
            "MacRomanEncoding" => "MacRomanEncoding",
            "MacExpertEncoding" => "MacExpertEncoding",
            _ => "WinAnsiEncoding",
        };
    } else {
        let mut symbolic = p.flags & FLAG_SYMBOLIC != 0;
        let nonsymbolic = p.flags & FLAG_NONSYMBOLIC != 0;
        if p.type_ == "TrueType" && symbolic && nonsymbolic && !differences.is_empty() {
            p.flags &= !FLAG_SYMBOLIC;
            symbolic = false;
        }
        let mut enc = "StandardEncoding";
        if p.type_ == "TrueType" && !nonsymbolic {
            enc = "WinAnsiEncoding";
        }
        if symbolic || is_symbols_name {
            enc = "MacRomanEncoding";
            if non_embedded {
                let lower = p.name.to_lowercase();
                if lower.contains("symbol") {
                    enc = "SymbolSetEncoding";
                } else if lower.contains("dingbats") {
                    enc = "ZapfDingbatsEncoding";
                } else if lower.contains("wingdings") {
                    enc = "WinAnsiEncoding";
                }
            }
        }
        p.default_encoding = enc_vec(encoding_by_name(enc).unwrap_or(&t::STANDARD_ENCODING));
        p.default_encoding_name = enc;
    }
    p.has_encoding = base_encoding_name.is_some() || !differences.is_empty();
    p.differences = differences;
    p.base_encoding_name = base_encoding_name;
    build_to_unicode(p)
}

/// `buildToUnicode`.
fn build_to_unicode(p: &mut Props) -> Option<()> {
    p.has_included = p.to_unicode_raw.as_ref().is_some_and(ToUnicode::non_empty);
    if p.has_included {
        if !p.composite && p.has_encoding {
            p.fallback_to_unicode = Some(simple_font_to_unicode(p, false));
        }
        return Some(());
    }
    if !p.composite {
        p.to_unicode_raw = Some(ToUnicode::Map(simple_font_to_unicode(p, false)));
        return Some(());
    }
    let cmap = p.cmap.as_ref()?;
    let adobe_cjk = p.cid_system_info.as_ref().is_some_and(|(r, o)| r == "Adobe" && matches!(o.as_str(), "GB1" | "CNS1" | "Japan1" | "Korea1"));
    if (cmap.builtin && !cmap.identity) || adobe_cjk {
        // A missing CIDSystemInfo makes pdf.js throw here.
        let (registry, ordering) = p.cid_system_info.as_ref()?;
        let ucs2 = builtin_cmap(&format!("{registry}-{ordering}-UCS2"))?;
        let mut map = BTreeMap::new();
        let mut add = |code: u32, cid: u32| -> Option<()> {
            if cid > 0xffff {
                return None;
            }
            match ucs2.lookup(cid) {
                Some(CVal::Str(b)) if !b.is_empty() => {
                    let units: Vec<u16> = b.chunks(2).map(|c| u16::from(c[0]) << 8 | u16::from(c.get(1).copied().unwrap_or(0))).collect();
                    map.insert(code, String::from_utf16_lossy(&units));
                }
                Some(CVal::Cid(_)) => {
                    map.insert(code, String::new());
                }
                _ => {}
            }
            Some(())
        };
        if cmap.identity {
            for code in 0..=0xffff {
                add(code, code)?;
            }
        } else {
            for (&code, v) in &cmap.map {
                // A byte-string value never matches a numeric CID key.
                if let CVal::Cid(cid) = v {
                    add(code, *cid)?;
                }
            }
        }
        p.to_unicode_raw = Some(ToUnicode::Map(map));
        return Some(());
    }
    p.to_unicode_raw = Some(ToUnicode::Identity { first: p.first_char, last: p.last_char });
    Some(())
}

/// `_simpleFontToUnicode`.
fn simple_font_to_unicode(p: &Props, force_glyphs: bool) -> BTreeMap<u32, String> {
    let mut encoding: BTreeMap<u32, String> = p.default_encoding.iter().enumerate().map(|(i, s)| (u32::try_from(i).unwrap_or(0), s.clone())).collect();
    for (code, name) in &p.differences {
        if name != ".notdef" {
            encoding.insert(*code, name.clone());
        }
    }
    let mut out = BTreeMap::new();
    for (&code, name) in &encoding {
        if name.is_empty() {
            continue;
        }
        if let Some(u) = glyph_unicode(name) {
            out.insert(code, from_char_code(u));
            continue;
        }
        let mut value: f64 = 0.0;
        let len = name.chars().count();
        #[allow(clippy::cast_precision_loss)]
        match name.as_bytes()[0] {
            b'G' if len == 3 => value = parse_hex_prefix(&name[1..]).map_or(f64::NAN, |v| v as f64),
            b'g' if len == 5 => value = parse_hex_prefix(&name[1..]).map_or(f64::NAN, |v| v as f64),
            b'C' | b'c' if (3..=4).contains(&len) => {
                let s = &name[1..];
                if force_glyphs {
                    value = parse_hex_prefix(s).map_or(f64::NAN, |v| v as f64);
                } else {
                    value = js_number(s).unwrap_or(f64::NAN);
                    if value.is_nan() && parse_hex_prefix(s).is_some() {
                        return simple_font_to_unicode(p, true);
                    }
                }
            }
            b'u' => {
                if let Some(u) = unicode_for_glyph(name) {
                    value = f64::from(u);
                }
            }
            _ => {
                if matches!(name.as_str(), "f_h" | "f_t" | "T_h") {
                    out.insert(code, name.replace('_', ""));
                    continue;
                }
            }
        }
        if value > 0.0 && value <= f64::from(0x0010_ffff) && value.fract() == 0.0 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let v = value as u32;
            if let Some(base) = p.base_encoding_name.as_deref().and_then(encoding_by_name)
                && v == code
                && let Some(gn) = base.get(code as usize).filter(|g| !g.is_empty())
            {
                out.insert(code, from_char_code(glyph_unicode(gn).unwrap_or(0)));
                continue;
            }
            out.insert(code, char::from_u32(v).map_or_else(|| "\u{fffd}".into(), String::from));
        }
    }
    out
}

/// `extractWidths`.
fn extract_widths(dict: &Dict<'_>, descriptor: &Dict<'_>, p: &mut Props) {
    let mut widths = HashMap::new();
    let mut default_width = 0.0;
    if p.composite {
        default_width = get_num(dict, b"DW").map_or(1000.0, f64::ceil);
        if let Some(w) = dict.get::<Array<'_>>(b"W") {
            let items: Vec<Object<'_>> = w.iter::<Object<'_>>().collect();
            let mut i = 0;
            while i < items.len() {
                let Some(start) = int(&items[i]) else { break };
                i += 1;
                let Some(code) = items.get(i) else { break };
                match code {
                    Object::Array(a) => {
                        for (s, v) in (start..).zip(numbers(a)) {
                            if let (Some(v), Ok(k)) = (v, u32::try_from(s)) {
                                widths.insert(k, v);
                            }
                        }
                    }
                    o if int(o).is_some() => {
                        let end = int(o).unwrap_or(0);
                        i += 1;
                        let Some(v) = items.get(i).and_then(num) else {
                            i += 1;
                            continue;
                        };
                        if end - start <= i64::from(MAX_MAP_RANGE) {
                            for j in start..=end {
                                if let Ok(k) = u32::try_from(j) {
                                    widths.insert(k, v);
                                }
                            }
                        }
                    }
                    _ => break,
                }
                i += 1;
            }
        }
        if p.vertical {
            let dw2 = dict.get::<Array<'_>>(b"DW2").map(|a| numbers(&a)).filter(|v| v.len() == 2 && v.iter().all(Option::is_some));
            let vm = dw2.map_or([880.0, -1000.0], |v| [v[0].unwrap_or(0.0), v[1].unwrap_or(0.0)]);
            p.default_vmetrics = Some([vm[1], default_width * 0.5, vm[0]]);
            if let Some(w2) = dict.get::<Array<'_>>(b"W2") {
                let items: Vec<Object<'_>> = w2.iter::<Object<'_>>().collect();
                let mut i = 0;
                while i < items.len() {
                    let Some(start) = int(&items[i]) else { break };
                    i += 1;
                    match items.get(i) {
                        Some(Object::Array(a)) => {
                            let v = numbers(a);
                            for (s, chunk) in (start..).zip(v.chunks(3)) {
                                if let [Some(a), Some(b), Some(c)] = chunk
                                    && let Ok(k) = u32::try_from(s)
                                {
                                    p.vmetrics.insert(k, [*a, *b, *c]);
                                }
                            }
                        }
                        Some(o) if int(o).is_some() => {
                            let end = int(o).unwrap_or(0);
                            let vals: Vec<Option<f64>> = (1..=3).map(|k| items.get(i + k).and_then(num)).collect();
                            i += 3;
                            if let [Some(a), Some(b), Some(c)] = vals[..] {
                                for j in start..=end.min(start + i64::from(MAX_MAP_RANGE)) {
                                    if let Ok(k) = u32::try_from(j) {
                                        p.vmetrics.insert(k, [a, b, c]);
                                    }
                                }
                            }
                        }
                        _ => break,
                    }
                    i += 1;
                }
            }
        }
    } else if let Some(a) = dict.get::<Array<'_>>(b"Widths") {
        widths = simple_widths(&a, p.first_char);
        default_width = get_num(descriptor, b"MissingWidth").unwrap_or(0.0);
    } else if let Some(n) = dict.get::<Name<'_>>(b"BaseFont") {
        let (dw, _, mw) = base_font_metrics(&name_str(&n));
        widths = char_code_to_width(mw, p);
        default_width = dw;
    }
    p.widths = widths;
    p.default_width = default_width;
}

/// `amendFallbackToUnicode`.
fn amend_fallback_to_unicode(p: &mut Props) {
    let Some(fb) = p.fallback_to_unicode.take() else { return };
    let Some(tu) = p.to_unicode_raw.as_mut() else { return };
    if matches!(tu, ToUnicode::Identity { .. }) {
        return;
    }
    let add: BTreeMap<u32, String> = fb.into_iter().filter(|(k, _)| !tu.has(*k)).collect();
    tu.amend(add);
}

/// What the embedded font program changes (`Font` constructor by file
/// type): a Type1/CFF builtin encoding (`adjustType1ToUnicode`), Type1
/// charstring widths, TrueType Windows name records
/// (`adjustTrueTypeToUnicode`). Returns the program's font matrix (the
/// dictionary's when it has none); `None` when pdf.js fails to load the
/// program and falls back to a system font.
fn adjust_for_font_file(file: &[u8], p: &mut Props) -> Option<Vec<f64>> {
    let mut matrix = None;
    match ff::classify(file, p.composite) {
        ff::Kind::Type1 => apply_program(p, ff::type1(file)?, &mut matrix),
        ff::Kind::Cff(data) => apply_program(p, ff::cff(data)?, &mut matrix),
        ff::Kind::TrueType { cff } => {
            if let Some(m) = cff.and_then(ff::cff).and_then(|prog| prog.font_matrix) {
                matrix = Some(m);
            }
            if !p.composite && !p.has_included {
                adjust_truetype_to_unicode(file, p);
            }
        }
        ff::Kind::Unknown => {}
    }
    Some(matrix.unwrap_or_else(|| p.dict_font_matrix.to_vec()))
}

fn apply_program(p: &mut Props, prog: ff::Program, matrix: &mut Option<Vec<f64>>) {
    if prog.font_matrix.is_some() {
        matrix.clone_from(&prog.font_matrix);
    }
    let Some(builtin) = prog.builtin else { return };
    for (glyph, width) in prog.charstring_widths {
        if let Some(i) = builtin.index_of(&glyph)
            && !p.widths.contains_key(&i)
            && i >= p.first_char
            && i <= p.last_char
        {
            p.widths.insert(i, width);
        }
    }
    adjust_type1_to_unicode(p, &builtin);
}

/// `fallbackToSystemFont`'s toUnicode rebuild for non-embedded
/// `CIDFontType2` fonts with an `Identity-*` encoding whose name maps to a
/// standard font (the `CIDToGIDMap` refinement is not ported).
fn fallback_glyph_map(p: &mut Props) {
    if p.type_ != "CIDFontType2" || !p.cid_encoding.starts_with("Identity-") {
        return;
    }
    let n = normalize_font_name(&p.name);
    let mapped = non_std_font(&n).is_some_and(|m| std_font(m).is_some());
    if std_font(&n).is_none() && !mapped {
        return;
    }
    let lower = p.name.to_lowercase();
    let mut map: BTreeMap<u32, String> = t::STD_GLYPH_MAP.iter().map(|&(c, u)| (c, from_char_code(u))).collect();
    let supplement = if lower.contains("arialblack") || lower.contains("arial-black") {
        t::ARIAL_BLACK_GLYPH_MAP
    } else if lower.contains("calibri") {
        t::CALIBRI_GLYPH_MAP
    } else {
        &[]
    };
    map.extend(supplement.iter().map(|&(c, u)| (c, from_char_code(u))));
    if let Some(ToUnicode::Map(tu)) = &p.to_unicode_raw {
        map.extend(tu.iter().map(|(k, v)| (*k, v.clone())));
    }
    p.to_unicode_raw = Some(ToUnicode::Map(map));
}

fn adjust_type1_to_unicode(p: &mut Props, builtin: &ff::Builtin) {
    if p.has_included || matches!(p.to_unicode_raw, Some(ToUnicode::Identity { .. })) {
        return;
    }
    let enc: BTreeMap<u32, String> = match builtin {
        ff::Builtin::Named(name) => {
            let Some(e) = encoding_by_name(name) else { return };
            if name == p.default_encoding_name {
                return;
            }
            e.iter().enumerate().map(|(i, s)| (u32::try_from(i).unwrap_or(0), (*s).to_owned())).collect()
        }
        ff::Builtin::Custom(m) => m.clone(),
    };
    let mut add = BTreeMap::new();
    for (code, name) in enc {
        if p.has_encoding && (p.base_encoding_name.is_some() || p.differences.contains_key(&code)) {
            continue;
        }
        if let Some(u) = unicode_for_glyph(&name) {
            add.insert(code, from_char_code(u));
        }
    }
    if !add.is_empty()
        && let Some(tu) = p.to_unicode_raw.as_mut()
    {
        tu.amend(add);
    }
}

/// `adjustTrueTypeToUnicode` (runs for symbolic TrueType fonts without encodings).
fn adjust_truetype_to_unicode(file: &[u8], p: &mut Props) {
    if p.has_encoding || p.flags & FLAG_SYMBOLIC == 0 || p.default_encoding_name == "WinAnsiEncoding" {
        return;
    }
    if matches!(p.to_unicode_raw, Some(ToUnicode::Identity { .. })) {
        return;
    }
    let records = truetype_name_records(file);
    if records.is_empty() || !records.iter().all(|&(pl, en, la)| pl == 3 && en == 1 && la == 0x409) {
        return;
    }
    let add: BTreeMap<u32, String> = t::WIN_ANSI_ENCODING
        .iter()
        .enumerate()
        .filter(|(_, g)| !g.is_empty())
        .filter_map(|(i, g)| Some((u32::try_from(i).ok()?, from_char_code(glyph_unicode(g)?))))
        .collect();
    if let Some(tu) = p.to_unicode_raw.as_mut() {
        tu.amend(add);
    }
}

/// `(platform, encoding, language)` of the Mac/Windows records in the `name` table.
fn truetype_name_records(f: &[u8]) -> Vec<(u16, u16, u16)> {
    let u16_at = |o: usize| f.get(o..o + 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let u32_at = |o: usize| f.get(o..o + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let mut out = Vec::new();
    let Some(num_tables) = u16_at(4) else { return out };
    for i in 0..usize::from(num_tables) {
        let rec = 12 + i * 16;
        if f.get(rec..rec + 4) != Some(b"name") {
            continue;
        }
        let (Some(off), Some(len)) = (u32_at(rec + 8), u32_at(rec + 12)) else { break };
        if u16_at(off) != Some(0) || len < 6 {
            break;
        }
        let count = u16_at(off + 2).unwrap_or(0);
        let end = off + len;
        let mut pos = off + 6;
        for _ in 0..count {
            if pos + 12 > end {
                break;
            }
            let (Some(pl), Some(en), Some(la)) = (u16_at(pos), u16_at(pos + 2), u16_at(pos + 4)) else { break };
            if (pl == 1 && en == 0 && la == 0) || (pl == 3 && en == 1 && la == 0x409) {
                out.push((pl, en, la));
            }
            pos += 12;
        }
        break;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_follow_leftmost_match() {
        assert_eq!(unicode_category(" "), (true, false, false));
        assert_eq!(unicode_category("a\u{301}"), (false, true, false));
        assert_eq!(unicode_category("\u{200b}"), (false, false, true));
        assert_eq!(unicode_category("a"), (false, false, false));
    }

    #[test]
    fn bfrange_increments_last_byte() {
        let cm = CMap::parse(b"1 begincodespacerange <00> <ff> endcodespacerange 1 beginbfrange <41> <43> <0041> endbfrange").expect("cmap");
        assert_eq!(cm.lookup(0x42), Some(CVal::Str(vec![0, 0x42])));
        assert_eq!(utf16be_token(&[0, 0x43]), "C");
    }

    #[test]
    fn glyph_names() {
        assert_eq!(unicode_for_glyph("uni0041"), Some(0x41));
        assert_eq!(unicode_for_glyph("A"), Some(0x41));
        assert_eq!(unicode_for_glyph("u1F600"), Some(0x1f600));
        assert_eq!(unicode_for_glyph("uni00e9"), None);
    }
}
