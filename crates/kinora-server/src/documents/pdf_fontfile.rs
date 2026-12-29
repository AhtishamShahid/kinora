//! What pdf.js reads from an embedded font program that changes extracted
//! text: the program's `FontMatrix` (widths are rescaled by `adjustWidths`),
//! its builtin encoding (`adjustType1ToUnicode`) and, for Type1 programs, the
//! charstring advance widths filling gaps in `/Widths`
//! (`Type1Parser.extractFontProgram`). Ports of `Type1Parser`,
//! `Type1CharString` (stack effects only), `CFFParser` (header, INDEX, top
//! DICT, charset, encoding) and `CFFFont._createBuiltInEncoding`.
// JS-semantics port: out-of-range reads behave like JS `undefined` → 0.
#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_possible_wrap, clippy::float_cmp)]

use std::collections::BTreeMap;

use super::pdf_tables as t;

/// A font program's builtin encoding.
#[derive(Debug, Clone)]
pub enum Builtin {
    /// A named encoding (`/Encoding StandardEncoding def`).
    Named(String),
    /// Code → glyph name (a sparse JS array).
    Custom(BTreeMap<u32, String>),
}

impl Builtin {
    /// `builtInEncoding.indexOf(glyph)`.
    #[must_use]
    pub fn index_of(&self, glyph: &str) -> Option<u32> {
        match self {
            Self::Named(n) => {
                let enc = encoding_by_name(n)?;
                enc.iter().position(|g| *g == glyph).and_then(|i| u32::try_from(i).ok())
            }
            Self::Custom(m) => m.iter().find(|(_, g)| g.as_str() == glyph).map(|(k, _)| *k),
        }
    }
}

pub(super) fn encoding_by_name(name: &str) -> Option<&'static [&'static str; 256]> {
    Some(match name {
        "ExpertEncoding" => &t::EXPERT_ENCODING,
        "MacExpertEncoding" => &t::MAC_EXPERT_ENCODING,
        "MacRomanEncoding" => &t::MAC_ROMAN_ENCODING,
        "StandardEncoding" => &t::STANDARD_ENCODING,
        "SymbolSetEncoding" => &t::SYMBOL_SET_ENCODING,
        "WinAnsiEncoding" => &t::WIN_ANSI_ENCODING,
        "ZapfDingbatsEncoding" => &t::ZAPF_DINGBATS_ENCODING,
        _ => return None,
    })
}

/// What a parsed font program contributes.
#[derive(Debug, Default)]
pub struct Program {
    pub builtin: Option<Builtin>,
    pub font_matrix: Option<Vec<f64>>,
    /// `(glyph name, charstring width)` in charstring order (Type1 only).
    pub charstring_widths: Vec<(String, f64)>,
}

/// How pdf.js treats the embedded file (`getFontFileType` + `checkAndRepair`).
pub enum Kind<'a> {
    Type1,
    Cff(&'a [u8]),
    /// A TrueType/OpenType program kept as such (`adjustTrueTypeToUnicode`
    /// for simple fonts); a `CFF ` table still sets the font matrix.
    TrueType { cff: Option<&'a [u8]> },
    Unknown,
}

fn be16(d: &[u8], o: usize) -> u32 {
    u32::from(d.get(o).copied().unwrap_or(0)) << 8 | u32::from(d.get(o + 1).copied().unwrap_or(0))
}

fn be32(d: &[u8], o: usize) -> usize {
    (be16(d, o) << 16 | be16(d, o + 2)) as usize
}

/// Classifies the font file like `getFontFileType`, then picks the program
/// `checkAndRepair` really converts for OpenType files.
#[must_use]
pub fn classify(file: &[u8], composite: bool) -> Kind<'_> {
    let head = &file[..file.len().min(4)];
    let is_tt = head == [0, 1, 0, 0] || head == b"true" || head == b"ttcf";
    let is_otf = head == b"OTTO";
    if is_tt || is_otf {
        let tables = sfnt_tables(file);
        let get = |tag: &[u8; 4]| tables.iter().find(|(t, _)| t == tag).and_then(|(_, r)| file.get(r.clone()));
        let Some(cff) = get(b"CFF ") else { return Kind::TrueType { cff: None } };
        let complete = [b"head", b"hhea", b"maxp", b"post"].iter().all(|t| get(t).is_some());
        if (is_otf && !composite) || !complete {
            return Kind::Cff(cff);
        }
        return Kind::TrueType { cff: Some(cff) };
    }
    if head.starts_with(b"%!") || head.starts_with(&[0x80, 0x01]) {
        return Kind::Type1;
    }
    if head.len() == 4 && head[0] >= 1 && (1..=4).contains(&head[3]) {
        return Kind::Cff(file);
    }
    Kind::Unknown
}

/// `(tag, byte range)` of the table directory (the first font of a collection).
fn sfnt_tables(file: &[u8]) -> Vec<([u8; 4], std::ops::Range<usize>)> {
    let base = if file.starts_with(b"ttcf") { be32(file, 12) } else { 0 };
    let n = be16(file, base + 4) as usize;
    (0..n)
        .filter_map(|i| {
            let rec = base + 12 + i * 16;
            let tag: [u8; 4] = file.get(rec..rec + 4)?.try_into().ok()?;
            let (off, len) = (be32(file, rec + 8), be32(file, rec + 12));
            Some((tag, off..off + len))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Type1

const EEXEC_KEY: u32 = 55665;
const CHARSTRING_KEY: u32 = 4330;

fn is_hex(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

fn is_ws(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n')
}

fn decrypt(data: &[u8], key: u32, discard: usize) -> Vec<u8> {
    if discard >= data.len() {
        return Vec::new();
    }
    let mut r = key;
    for &b in &data[..discard] {
        r = ((u32::from(b) + r) * 52845 + 22719) & 0xffff;
    }
    data[discard..]
        .iter()
        .map(|&v| {
            let out = v ^ (r >> 8) as u8;
            r = ((u32::from(v) + r) * 52845 + 22719) & 0xffff;
            out
        })
        .collect()
}

fn decrypt_ascii(data: &[u8], key: u32, discard: usize) -> Vec<u8> {
    let mut r = key;
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut i = 0;
    while i < data.len() {
        let d1 = data[i];
        if !is_hex(d1) {
            i += 1;
            continue;
        }
        i += 1;
        while i < data.len() && !is_hex(data[i]) {
            i += 1;
        }
        if i < data.len() {
            let v = u8::from_str_radix(&format!("{}{}", char::from(d1), char::from(data[i])), 16).unwrap_or(0);
            out.push(v ^ (r >> 8) as u8);
            r = ((u32::from(v) + r) * 52845 + 22719) & 0xffff;
        }
        i += 1;
    }
    if discard >= out.len() { Vec::new() } else { out.split_off(discard) }
}

/// `Type1Parser`'s tokenizer; `p` is the index of `currentChar`.
struct Tokens<'a> {
    d: &'a [u8],
    p: usize,
}

fn special(c: u8) -> bool {
    matches!(c, b'/' | b'[' | b']' | b'{' | b'}' | b'(' | b')')
}

impl Tokens<'_> {
    fn token(&mut self) -> Option<String> {
        let mut comment = false;
        loop {
            let &c = self.d.get(self.p)?;
            if comment {
                if c == b'\n' || c == b'\r' {
                    comment = false;
                }
            } else if c == b'%' {
                comment = true;
            } else if !is_ws(c) {
                break;
            }
            self.p += 1;
        }
        let c = self.d[self.p];
        self.p += 1;
        if special(c) {
            return Some(char::from(c).to_string());
        }
        let mut s = String::from(char::from(c));
        while let Some(&c) = self.d.get(self.p) {
            if is_ws(c) || special(c) {
                break;
            }
            s.push(char::from(c));
            self.p += 1;
        }
        Some(s)
    }

    fn int(&mut self) -> i64 {
        i64::from(super::js::parse_int(&self.token().unwrap_or_default()) as i32)
    }

    fn number(&mut self) -> f64 {
        super::js::parse_float(&self.token().unwrap_or_default())
    }

    fn number_array(&mut self) -> Vec<f64> {
        self.token();
        let mut out = Vec::new();
        while let Some(tok) = self.token() {
            if tok == "]" || tok == "}" {
                break;
            }
            out.push(super::js::parse_float(&tok));
        }
        out
    }

    /// `stream.getBytes(n)` right after the token that ended at `p`.
    fn bytes(&mut self, n: usize) -> &[u8] {
        let start = (self.p + 1).min(self.d.len());
        let end = (start + n).min(self.d.len());
        self.p = end;
        &self.d[start..end]
    }
}

/// `Type1Font`: header (`/Encoding`, `/FontMatrix`), then the eexec part's
/// charstring widths. `None` where pdf.js throws (no eexec data).
#[must_use]
pub fn type1(file: &[u8]) -> Option<Program> {
    let (header, rest) = if file.starts_with(&[0x80, 0x01]) && file.len() >= 6 {
        let len = u32::from_le_bytes([file[2], file[3], file[4], file[5]]) as usize;
        let end = (6 + len).min(file.len());
        let rest = file.get(end + 6..).unwrap_or(&[]);
        (&file[6..end], rest)
    } else {
        let mut end = file.len();
        if let Some(i) = file.windows(5).position(|w| w == b"eexec") {
            end = i + 5;
            while end < file.len() && is_ws(file[end]) {
                end += 1;
            }
        }
        (&file[..end], &file[end..])
    };
    let mut prog = Program::default();
    let mut tk = Tokens { d: header, p: 0 };
    while let Some(tok) = tk.token() {
        if tok != "/" {
            continue;
        }
        match tk.token().as_deref() {
            Some("FontMatrix") => prog.font_matrix = Some(tk.number_array()),
            Some("Encoding") => {
                let Some(arg) = tk.token() else { break };
                if arg.is_empty() || !arg.bytes().all(|b| b.is_ascii_digit()) {
                    prog.builtin = encoding_by_name(&arg).map(|_| Builtin::Named(arg));
                    continue;
                }
                let size = super::js::parse_int(&arg) as i64;
                let mut map = BTreeMap::new();
                tk.token();
                for _ in 0..size {
                    let Some(mut tok) = tk.token() else { break };
                    while tok != "dup" && tok != "def" {
                        match tk.token() {
                            Some(t) => tok = t,
                            // `extractFontHeader` returns without setting the encoding.
                            None => return eexec(rest, prog),
                        }
                    }
                    if tok == "def" {
                        break;
                    }
                    let index = tk.int();
                    tk.token();
                    let glyph = tk.token().unwrap_or_default();
                    if let Ok(i) = u32::try_from(index) {
                        map.insert(i, glyph);
                    }
                    tk.token();
                }
                prog.builtin = Some(Builtin::Custom(map));
            }
            _ => {}
        }
    }
    eexec(rest, prog)
}

fn eexec(data: &[u8], mut prog: Program) -> Option<Program> {
    if data.is_empty() {
        return None;
    }
    let binary = !((is_hex(data[0]) || is_ws(data[0])) && data.len() >= 8 && data[1..8].iter().all(|&b| is_hex(b)));
    let plain = if binary { decrypt(data, EEXEC_KEY, 4) } else { decrypt_ascii(data, EEXEC_KEY, 4) };
    let mut tk = Tokens { d: &plain, p: 0 };
    let mut len_iv: f64 = 4.0;
    let mut subrs: BTreeMap<i64, Vec<u8>> = BTreeMap::new();
    let mut charstrings: Vec<(String, Vec<u8>)> = Vec::new();
    let decode = |bytes: &[u8], len_iv: f64| if len_iv == -1.0 { bytes.to_vec() } else { decrypt(bytes, CHARSTRING_KEY, len_iv.max(0.0).ceil() as usize) };
    while let Some(tok) = tk.token() {
        if tok != "/" {
            continue;
        }
        match tk.token().as_deref() {
            Some("CharStrings") => {
                for _ in 0..4 {
                    tk.token();
                }
                while let Some(tok) = tk.token() {
                    if tok == "end" {
                        break;
                    }
                    if tok != "/" {
                        continue;
                    }
                    let glyph = tk.token().unwrap_or_default();
                    let length = tk.int();
                    tk.token();
                    let raw = if length > 0 { tk.bytes(length as usize).to_vec() } else { Vec::new() };
                    let encoded = decode(&raw, len_iv);
                    match tk.token().as_deref() {
                        Some("noaccess") => {
                            tk.token();
                        }
                        Some("/") => tk.p -= 1,
                        _ => {}
                    }
                    charstrings.push((glyph, encoded));
                }
            }
            Some("Subrs") => {
                tk.int();
                tk.token();
                while tk.token().as_deref() == Some("dup") {
                    let index = tk.int();
                    let length = tk.int();
                    tk.token();
                    let raw = if length > 0 { tk.bytes(length as usize).to_vec() } else { Vec::new() };
                    let encoded = decode(&raw, len_iv);
                    if tk.token().as_deref() == Some("noaccess") {
                        tk.token();
                    }
                    subrs.insert(index, encoded);
                }
            }
            Some("lenIV") => len_iv = tk.number(),
            Some("BlueValues" | "OtherBlues" | "FamilyBlues" | "FamilyOtherBlues" | "StemSnapH" | "StemSnapV" | "StdHW" | "StdVW") => {
                tk.number_array();
            }
            Some("BlueShift" | "BlueFuzz" | "BlueScale" | "LanguageGroup" | "ExpansionFactor" | "ForceBold") => {
                tk.token();
            }
            _ => {}
        }
    }
    for (glyph, encoded) in charstrings {
        let mut cs = CharString::default();
        cs.run(&encoded, &subrs, 0);
        prog.charstring_widths.push((glyph, cs.width));
    }
    Some(prog)
}

/// `Type1CharString.convert`, tracking only the stack, `width` and `flexing`.
#[derive(Default)]
struct CharString {
    width: f64,
    stack: Vec<f64>,
    flexing: bool,
}

impl CharString {
    /// Returns `true` on error (`convert`'s `error`).
    fn take(&mut self, n: usize) -> bool {
        if n > self.stack.len() {
            return true;
        }
        self.stack.clear();
        false
    }

    /// pdf.js `Type1CharString.convert`; the arms follow its `switch`.
    #[allow(clippy::too_many_lines, clippy::match_same_arms)]
    fn run(&mut self, enc: &[u8], subrs: &BTreeMap<i64, Vec<u8>>, depth: usize) -> bool {
        if depth > 64 {
            return true;
        }
        let at = |i: usize| f64::from(enc.get(i).copied().unwrap_or(0));
        let mut i = 0;
        while i < enc.len() {
            let mut v = u32::from(enc[i]);
            if v < 32 {
                if v == 12 {
                    i += 1;
                    v = (v << 8) + u32::from(enc.get(i).copied().unwrap_or(0));
                }
                let error = match v {
                    1 | 3 | 9 | 0xc00 | 0xc01 | 0xc02 | 0xc21 => {
                        self.stack.clear();
                        false
                    }
                    4 if self.flexing => {
                        if let Some(dy) = self.stack.pop() {
                            self.stack.extend([0.0, dy]);
                            false
                        } else {
                            true
                        }
                    }
                    4 | 6 | 7 => self.take(1),
                    5 => self.take(2),
                    8 => self.take(6),
                    10 => match self.stack.pop() {
                        Some(n) => match subrs.get(&(n as i64)) {
                            Some(s) if n.fract() == 0.0 => self.run(s, subrs, depth + 1),
                            _ => true,
                        },
                        None => true,
                    },
                    11 => return false,
                    13 => {
                        if self.stack.len() < 2 {
                            true
                        } else {
                            let wx = self.stack.pop().unwrap_or(0.0);
                            self.stack.pop();
                            self.width = wx;
                            self.stack.clear();
                            false
                        }
                    }
                    14 | 0xc11 => false,
                    21 if self.flexing => false,
                    21 => self.take(2),
                    22 if self.flexing => {
                        self.stack.push(0.0);
                        false
                    }
                    22 => self.take(1),
                    30 | 31 => self.take(4),
                    // seac with SEAC_ANALYSIS_ENABLED: `executeCommand(0, endchar)`.
                    0xc06 => {
                        self.stack.clear();
                        false
                    }
                    0xc07 => {
                        if self.stack.len() < 4 {
                            true
                        } else {
                            self.stack.pop();
                            self.width = self.stack.pop().unwrap_or(0.0);
                            self.stack.clear();
                            false
                        }
                    }
                    0xc0c => {
                        if self.stack.len() < 2 {
                            true
                        } else {
                            let b = self.stack.pop().unwrap_or(0.0);
                            let a = self.stack.pop().unwrap_or(0.0);
                            self.stack.push(a / b);
                            false
                        }
                    }
                    0xc10 => {
                        if self.stack.len() < 2 {
                            true
                        } else {
                            let subr = self.stack.pop().unwrap_or(0.0);
                            let args = self.stack.pop().unwrap_or(0.0);
                            if subr == 0.0 && args == 3.0 {
                                let n = self.stack.len().saturating_sub(17);
                                let mut f: Vec<f64> = self.stack.split_off(n);
                                f.resize(17, f64::NAN);
                                self.stack.extend([f[2] + f[0], f[3] + f[1]]);
                                self.stack.extend_from_slice(&f[4..15]);
                                // `executeCommand(13, flex, keepStack)` drops the 13 arguments.
                                let error = self.stack.len() < 13;
                                if !error {
                                    let k = self.stack.len() - 13;
                                    self.stack.truncate(k);
                                }
                                self.flexing = false;
                                self.stack.extend([f[15], f[16]]);
                                error
                            } else {
                                if subr == 1.0 && args == 0.0 {
                                    self.flexing = true;
                                }
                                false
                            }
                        }
                    }
                    _ => false,
                };
                if error {
                    return true;
                }
            } else if v <= 246 {
                self.stack.push(f64::from(v) - 139.0);
            } else if v <= 250 {
                i += 1;
                self.stack.push((f64::from(v) - 247.0) * 256.0 + at(i) + 108.0);
            } else if v <= 254 {
                i += 1;
                self.stack.push(-((f64::from(v) - 251.0) * 256.0) - at(i) - 108.0);
            } else {
                let b: Vec<u8> = (1..=4).map(|k| enc.get(i + k).copied().unwrap_or(0)).collect();
                i += 4;
                self.stack.push(f64::from(i32::from_be_bytes([b[0], b[1], b[2], b[3]])));
            }
            i += 1;
        }
        false
    }
}

// ---------------------------------------------------------------------------
// CFF

struct Cff<'a> {
    b: &'a [u8],
}

impl Cff<'_> {
    fn byte(&self, p: usize) -> u32 {
        u32::from(self.b.get(p).copied().unwrap_or(0))
    }

    /// `parseIndex`: the objects' byte ranges and the end position.
    fn index(&self, mut pos: usize) -> (Vec<std::ops::Range<usize>>, usize) {
        let count = (self.byte(pos) << 8 | self.byte(pos + 1)) as usize;
        pos += 2;
        if count == 0 {
            return (Vec::new(), pos);
        }
        let off_size = self.byte(pos) as usize;
        pos += 1;
        let start = pos + (count + 1) * off_size - 1;
        let mut offsets = Vec::with_capacity(count + 1);
        for _ in 0..=count {
            let mut o = 0usize;
            for _ in 0..off_size {
                o = (o << 8) + self.byte(pos) as usize;
                pos += 1;
            }
            offsets.push(start + o);
        }
        let end = offsets[count];
        (offsets.windows(2).map(|w| w[0]..w[1].max(w[0])).collect(), end)
    }

    fn slice(&self, r: &std::ops::Range<usize>) -> &[u8] {
        let s = r.start.min(self.b.len());
        &self.b[s..r.end.min(self.b.len())]
    }
}

/// `parseDict`: `(operator, operands)` entries.
fn parse_dict(d: &[u8]) -> Vec<(u32, Vec<f64>)> {
    let at = |p: usize| u32::from(d.get(p).copied().unwrap_or(0));
    let mut entries = Vec::new();
    let mut ops = Vec::new();
    let mut pos = 0;
    while pos < d.len() {
        let mut b = at(pos);
        if b <= 21 {
            if b == 12 {
                pos += 1;
                b = b << 8 | at(pos);
            }
            entries.push((b, std::mem::take(&mut ops)));
            pos += 1;
            continue;
        }
        pos += 1;
        let v = match b {
            30 => {
                const LOOKUP: [&str; 15] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", ".", "E", "E-", "", "-"];
                let mut s = String::new();
                while pos < d.len() {
                    let x = at(pos);
                    pos += 1;
                    let (b1, b2) = ((x >> 4) as usize, (x & 15) as usize);
                    if b1 == 15 {
                        break;
                    }
                    s.push_str(if b1 == 13 { "null" } else { LOOKUP[b1] });
                    if b2 == 15 {
                        break;
                    }
                    s.push_str(if b2 == 13 { "null" } else { LOOKUP[b2] });
                }
                super::js::parse_float(&s)
            }
            28 => {
                pos += 2;
                f64::from(((at(pos - 2) << 8 | at(pos - 1)) as u16) as i16)
            }
            29 => {
                pos += 4;
                f64::from((at(pos - 4) << 24 | at(pos - 3) << 16 | at(pos - 2) << 8 | at(pos - 1)) as i32)
            }
            32..=246 => f64::from(b) - 139.0,
            247..=250 => {
                pos += 1;
                f64::from((b - 247) * 256 + at(pos - 1) + 108)
            }
            251..=254 => {
                pos += 1;
                -f64::from((b - 251) * 256) - f64::from(at(pos - 1)) - 108.0
            }
            _ => f64::NAN,
        };
        ops.push(v);
    }
    entries
}

/// Top DICT keys this port reads, with `CFFDict.setByKey` semantics.
#[derive(Default)]
struct TopDict {
    ros: bool,
    charset: Option<f64>,
    encoding: Option<f64>,
    char_strings: Option<f64>,
    font_matrix: Option<Vec<f64>>,
}

const TOP_DICT_KEYS: [u32; 35] = [
    0xc1e, 0xc14, 0, 1, 0xc00, 2, 3, 4, 0xc01, 0xc02, 0xc03, 0xc04, 0xc05, 0xc06, 0xc07, 13, 5, 0xc08, 14, 15, 16, 17, 18, 0xc15, 0xc16, 0xc17, 0xc1f, 0xc20, 0xc21,
    0xc22, 0xc23, 0xc25, 0xc24, 0xc26, 0xc26,
];

fn top_dict(entries: Vec<(u32, Vec<f64>)>) -> TopDict {
    let mut d = TopDict::default();
    for (key, value) in entries {
        if !TOP_DICT_KEYS.contains(&key) || value.is_empty() || value.iter().any(|v| v.is_nan()) {
            continue;
        }
        match key {
            0xc1e => d.ros = true,
            15 => d.charset = Some(value[0]),
            16 => d.encoding = Some(value[0]),
            17 => d.char_strings = Some(value[0]),
            0xc07 => d.font_matrix = Some(value),
            _ => {}
        }
    }
    d
}

/// `CFFStrings.get`.
fn cff_string(strings: &[String], sid: usize) -> Option<String> {
    let n = t::CFF_STANDARD_STRINGS.len();
    if sid < n {
        return Some(t::CFF_STANDARD_STRINGS[sid].to_owned());
    }
    if sid - n <= strings.len() {
        return strings.get(sid - n).cloned();
    }
    Some(t::CFF_STANDARD_STRINGS[0].to_owned())
}

fn pos_of(v: Option<f64>) -> usize {
    v.filter(|v| *v >= 0.0).map_or(0, |v| v as usize)
}

/// `CFFFont`'s parse + `_createBuiltInEncoding`; `None` where pdf.js throws.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn cff(file: &[u8]) -> Option<Program> {
    let shift = file.iter().position(|&b| b == 1)?;
    let c = Cff { b: &file[shift..] };
    let hdr_size = c.byte(2) as usize;
    let (_, name_end) = c.index(hdr_size);
    let (top, top_end) = c.index(name_end);
    let (strings_idx, _) = c.index(top_end);
    let strings: Vec<String> = strings_idx.iter().map(|r| c.slice(r).iter().map(|&b| char::from(b)).collect()).collect();
    let top = top_dict(top.first().map(|r| parse_dict(c.slice(r))).unwrap_or_default());
    let mut prog = Program { font_matrix: Some(top.font_matrix.clone().unwrap_or_else(|| vec![0.001, 0.0, 0.0, 0.001, 0.0, 0.0])), ..Program::default() };
    if top.ros {
        return Some(prog);
    }
    let (char_strings, _) = c.index(pos_of(top.char_strings));
    let count = char_strings.len();
    // parseCharsets
    let charset: Vec<Option<String>> = match pos_of(top.charset) {
        0 => t::ISO_ADOBE_CHARSET.iter().map(|s| Some((*s).to_owned())).collect(),
        1 => t::EXPERT_CHARSET.iter().map(|s| Some((*s).to_owned())).collect(),
        2 => t::EXPERT_SUBSET_CHARSET.iter().map(|s| Some((*s).to_owned())).collect(),
        mut pos => {
            let format = c.byte(pos);
            pos += 1;
            let mut cs = vec![Some(".notdef".to_owned())];
            let length = count.saturating_sub(1);
            match format {
                0 => {
                    for _ in 0..length {
                        cs.push(cff_string(&strings, (c.byte(pos) << 8 | c.byte(pos + 1)) as usize));
                        pos += 2;
                    }
                }
                1 | 2 => {
                    while cs.len() <= length {
                        let first = (c.byte(pos) << 8 | c.byte(pos + 1)) as usize;
                        let n = if format == 1 { c.byte(pos + 2) } else { c.byte(pos + 2) << 8 | c.byte(pos + 3) };
                        pos += if format == 1 { 3 } else { 4 };
                        if pos > c.b.len() + 4 {
                            break;
                        }
                        cs.extend((first..=first + n as usize).map(|id| cff_string(&strings, id)));
                    }
                }
                _ => return None,
            }
            cs
        }
    };
    // parseEncoding
    let mut encoding: BTreeMap<u32, i64> = BTreeMap::new();
    let index_of = |name: &Option<String>| charset.iter().position(|g| g == name).map_or(-1, |i| i as i64);
    match pos_of(top.encoding) {
        p @ (0 | 1) => {
            let base: &[&str; 256] = if p == 1 { &t::EXPERT_ENCODING } else { &t::STANDARD_ENCODING };
            for (i, g) in charset.iter().enumerate() {
                if let Some(idx) = g.as_deref().and_then(|g| base.iter().position(|b| *b == g)) {
                    encoding.insert(idx as u32, i as i64);
                }
            }
        }
        mut pos => {
            let format = c.byte(pos);
            pos += 1;
            match format & 0x7f {
                0 => {
                    let n = c.byte(pos);
                    pos += 1;
                    for i in 1..=n {
                        encoding.insert(c.byte(pos), i64::from(i));
                        pos += 1;
                    }
                }
                1 => {
                    let ranges = c.byte(pos);
                    pos += 1;
                    let mut gid = 1;
                    for _ in 0..ranges {
                        let (start, left) = (c.byte(pos), c.byte(pos + 1));
                        pos += 2;
                        for j in start..=start + left {
                            encoding.insert(j, gid);
                            gid += 1;
                        }
                    }
                }
                _ => return None,
            }
            if format & 0x80 != 0 {
                let n = c.byte(pos);
                pos += 1;
                for _ in 0..n {
                    let code = c.byte(pos);
                    let sid = (c.byte(pos + 1) << 8) + c.byte(pos + 2);
                    pos += 3;
                    encoding.insert(code, index_of(&cff_string(&strings, sid as usize)));
                }
            }
        }
    }
    let map: BTreeMap<u32, String> = encoding
        .into_iter()
        .filter_map(|(code, gid)| {
            let name = charset.get(usize::try_from(gid).ok()?)?.clone()?;
            (!name.is_empty()).then_some((code, name))
        })
        .collect();
    if !map.is_empty() {
        prog.builtin = Some(Builtin::Custom(map));
    }
    Some(prog)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charstring_width_from_hsbw() {
        // 50 600 hsbw endchar
        let mut cs = CharString::default();
        cs.run(&[50 + 139, 248, 0xec, 13, 14], &BTreeMap::new(), 0);
        assert_eq!(cs.width, 600.0);
    }

    #[test]
    fn eexec_round_trip() {
        let plain = b"abcd/lenIV 4 def";
        // encrypt
        let mut r = EEXEC_KEY;
        let enc: Vec<u8> = plain
            .iter()
            .map(|&p| {
                let c = p ^ (r >> 8) as u8;
                r = ((u32::from(c) + r) * 52845 + 22719) & 0xffff;
                c
            })
            .collect();
        assert_eq!(decrypt(&enc, EEXEC_KEY, 4), b"/lenIV 4 def");
    }
}
