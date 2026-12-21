//! Font file metadata: a port of `get_font_details`,
//! `extract_font_from_eot` and `extract_font_name_from_file` from
//! `templates/pptx_font_utils.py`.
//!
//! Upstream reads fonts with fontTools' `TTFont`; this module reads the few
//! tables it uses (`name`, `OS/2`, `head`, `hhea`, `maxp`) straight from the
//! sfnt/WOFF table directory and reproduces fontTools' error strings for the
//! failures that matter (bad signature, collections, WOFF2 without brotli,
//! undecodable tables).

use std::io::Read;
use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

use super::mac_encodings;
use super::names::py_strip;

/// Detailed information about a font file (pydantic `FontDetail`; the field
/// order is the model's, so serialising gives `model_dump()` order).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FontDetail {
    pub file: String,
    pub size_bytes: u64,
    pub error: Option<String>,
    pub eot_extraction_error: Option<String>,
    pub family_name: Option<String>,
    pub subfamily_name: Option<String>,
    pub unique_id: Option<String>,
    pub full_name: Option<String>,
    pub version: Option<String>,
    pub postscript_name: Option<String>,
    pub trademark: Option<String>,
    pub manufacturer: Option<String>,
    pub designer: Option<String>,
    pub description: Option<String>,
    pub vendor_url: Option<String>,
    pub designer_url: Option<String>,
    pub license: Option<String>,
    pub license_url: Option<String>,
    pub weight_class: Option<u16>,
    pub width_class: Option<u16>,
    pub cap_height: Option<i16>,
    pub x_height: Option<i16>,
    pub ascent: Option<u16>,
    pub descent: Option<u16>,
    pub units_per_em: Option<u16>,
    pub created: Option<u64>,
    pub modified: Option<u64>,
    pub ascender: Option<i16>,
    pub descender: Option<i16>,
    pub line_gap: Option<i16>,
    pub num_glyphs: Option<u32>,
    pub format: Option<String>,
}

impl FontDetail {
    /// `_font_detail_to_extras`: every non-null field except the ones stored
    /// in their own `font_uploads` columns.
    #[must_use]
    pub fn extras(&self) -> Map<String, Value> {
        const OWN_COLUMNS: [&str; 9] = [
            "file",
            "size_bytes",
            "family_name",
            "subfamily_name",
            "full_name",
            "postscript_name",
            "weight_class",
            "width_class",
            "format",
        ];
        match serde_json::to_value(self) {
            Ok(Value::Object(map)) => {
                map.into_iter().filter(|(k, v)| !v.is_null() && !OWN_COLUMNS.contains(&k.as_str())).collect()
            }
            _ => Map::new(),
        }
    }

    fn set_name(&mut self, name_id: u16, value: String) {
        let slot = match name_id {
            1 => &mut self.family_name,
            2 => &mut self.subfamily_name,
            3 => &mut self.unique_id,
            4 => &mut self.full_name,
            5 => &mut self.version,
            6 => &mut self.postscript_name,
            7 => &mut self.trademark,
            8 => &mut self.manufacturer,
            9 => &mut self.designer,
            10 => &mut self.description,
            11 => &mut self.vendor_url,
            12 => &mut self.designer_url,
            13 => &mut self.license,
            14 => &mut self.license_url,
            _ => return,
        };
        *slot = Some(value);
    }
}

const SFNT_SIGNATURES: [&[u8]; 4] = [b"OTTO", b"ttcf", b"\x00\x01\x00\x00", b"true"];

/// `_SFNT_FORMATS` lookup of `_normalize_font_format`.
fn format_name(tag: [u8; 4]) -> Option<String> {
    let known = match &tag {
        b"\x00\x01\x00\x00" | b"true" => "TrueType",
        b"typ1" => "PostScript Type 1",
        b"OTTO" => "OpenType CFF",
        b"ttcf" => "TrueType Collection",
        b"wOFF" => "WOFF",
        b"wOF2" => "WOFF2",
        _ => {
            let raw: String = tag.iter().map(|&b| char::from(b)).collect();
            let cleaned = clean_metadata_string(&raw);
            return if cleaned.is_empty() { None } else { Some(cleaned) };
        }
    };
    Some(known.to_owned())
}

/// `_clean_font_metadata_string`: drop control characters except tab/newlines, strip.
fn clean_metadata_string(value: &str) -> String {
    let kept: String = value.chars().filter(|&c| c == '\t' || c == '\n' || c == '\r' || u32::from(c) >= 32).collect();
    py_strip(&kept).to_owned()
}

fn be_u16(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn be_i16(data: &[u8], at: usize) -> Option<i16> {
    data.get(at..at + 2).map(|b| i16::from_be_bytes([b[0], b[1]]))
}

fn be_u32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn be_u64(data: &[u8], at: usize) -> Option<u64> {
    data.get(at..at + 8).map(|b| u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

fn tag_at(data: &[u8], at: usize) -> Option<[u8; 4]> {
    data.get(at..at + 4).map(|b| [b[0], b[1], b[2], b[3]])
}

struct TableEntry {
    tag: [u8; 4],
    offset: usize,
    length: usize,
    /// WOFF only: the decompressed length.
    orig_length: Option<usize>,
}

/// An opened font: fontTools' `SFNTReader` table directory.
struct Font<'a> {
    data: &'a [u8],
    sfnt_version: [u8; 4],
    tables: Vec<TableEntry>,
}

/// Error raised by fontTools, as `str(exc)`.
type PyErr = String;

fn struct_error(size: usize) -> PyErr {
    format!("unpack requires a buffer of {size} bytes")
}

impl<'a> Font<'a> {
    /// `TTFont(path)` (font number -1).
    fn open(data: &'a [u8]) -> Result<Self, PyErr> {
        let head = data.get(..4).unwrap_or(data);
        if head == b"wOF2" {
            // Upstream does not install brotli, so fontTools' WOFF2 reader fails.
            return Err("No module named brotli".to_owned());
        }
        if head == b"ttcf" {
            if data.len() < 12 {
                return Err("Not a Font Collection (not enough data)".to_owned());
            }
            let version = be_u32(data, 4).unwrap_or(0);
            if version != 0x0001_0000 && version != 0x0002_0000 {
                return Err(format!("unrecognized TTC version 0x{version:08x}"));
            }
            let num_fonts = be_u32(data, 8).unwrap_or(0);
            let needed = usize::try_from(num_fonts).unwrap_or(usize::MAX).saturating_mul(4);
            if data.len() - 12 < needed {
                return Err(struct_error(needed));
            }
            return Err(format!("specify a font number between 0 and {} (inclusive)", i64::from(num_fonts) - 1));
        }
        let woff = head == b"wOFF";
        let (dir_size, entry_size) = if woff { (44, 20) } else { (12, 16) };
        if data.len() < dir_size {
            return Err(if woff {
                "Not a WOFF font (not enough data)".to_owned()
            } else {
                "Not a TrueType or OpenType font (not enough data)".to_owned()
            });
        }
        let sfnt_version = tag_at(data, if woff { 4 } else { 0 }).unwrap_or_default();
        if !matches!(&sfnt_version, b"\x00\x01\x00\x00" | b"OTTO" | b"true") {
            return Err("Not a TrueType or OpenType font (bad sfntVersion)".to_owned());
        }
        let num_tables = usize::from(be_u16(data, if woff { 12 } else { 4 }).unwrap_or(0));
        let mut tables: Vec<TableEntry> = Vec::with_capacity(num_tables);
        for i in 0..num_tables {
            let at = dir_size + i * entry_size;
            if data.len() < at + entry_size {
                return Err(struct_error(entry_size));
            }
            let field = |n: usize| be_u32(data, at + n).map_or(0, |v| v as usize);
            let entry = if woff {
                TableEntry {
                    tag: tag_at(data, at).unwrap_or_default(),
                    offset: field(4),
                    length: field(8),
                    orig_length: Some(field(12)),
                }
            } else {
                TableEntry {
                    tag: tag_at(data, at).unwrap_or_default(),
                    offset: field(8),
                    length: field(12),
                    orig_length: None,
                }
            };
            // A dict keyed by tag: the last duplicate wins.
            tables.retain(|t| t.tag != entry.tag);
            tables.push(entry);
        }
        let font = Font { data, sfnt_version, tables };
        if woff {
            font.check_woff_metadata()?;
        }
        Ok(font)
    }

    /// `WOFFFlavorData.__init__`: the metadata block is inflated eagerly.
    fn check_woff_metadata(&self) -> Result<(), PyErr> {
        let meta_offset = be_u32(self.data, 24).unwrap_or(0) as usize;
        let meta_length = be_u32(self.data, 28).unwrap_or(0) as usize;
        let meta_orig = be_u32(self.data, 32).unwrap_or(0) as usize;
        if meta_length != 0 {
            let raw = self.data.get(meta_offset..meta_offset.saturating_add(meta_length)).ok_or_else(String::new)?;
            let inflated = inflate_zlib(raw)?;
            if inflated.len() != meta_orig {
                return Err(String::new());
            }
        }
        let priv_offset = be_u32(self.data, 36).unwrap_or(0) as usize;
        let priv_length = be_u32(self.data, 40).unwrap_or(0) as usize;
        if priv_length != 0 && self.data.get(priv_offset..priv_offset.saturating_add(priv_length)).is_none() {
            return Err(String::new());
        }
        Ok(())
    }

    fn has(&self, tag: [u8; 4]) -> bool {
        self.tables.iter().any(|t| t.tag == tag)
    }

    /// `reader[tag]`: the raw (decompressed) table bytes; `None` when absent.
    /// Truncated tables fail fontTools' bare `assert` (empty message).
    fn table(&self, tag: [u8; 4]) -> Result<Option<std::borrow::Cow<'a, [u8]>>, PyErr> {
        let Some(entry) = self.tables.iter().find(|t| t.tag == tag) else {
            return Ok(None);
        };
        let raw = if entry.length == 0 {
            &[][..]
        } else {
            self.data.get(entry.offset..entry.offset.saturating_add(entry.length)).ok_or_else(String::new)?
        };
        match entry.orig_length {
            Some(orig) if orig != entry.length => {
                if entry.length > orig {
                    return Err(String::new());
                }
                let inflated = inflate_zlib(raw)?;
                if inflated.len() != orig {
                    return Err(String::new());
                }
                Ok(Some(std::borrow::Cow::Owned(inflated)))
            }
            _ => Ok(Some(std::borrow::Cow::Borrowed(raw))),
        }
    }
}

fn inflate_zlib(raw: &[u8]) -> Result<Vec<u8>, PyErr> {
    let mut out = Vec::new();
    flate2::read::ZlibDecoder::new(raw)
        .read_to_end(&mut out)
        .map_err(|e| format!("Error -3 while decompressing data: {e}"))?;
    Ok(out)
}

/// One decoded `name` record.
struct NameRecord {
    platform_id: u16,
    lang_id: u16,
    name_id: u16,
    /// `record.toUnicode()`; `None` when fontTools would raise.
    text: Option<String>,
}

/// `table__n_a_m_e.decompile`; `None` when decompiling fails.
fn parse_name_table(data: &[u8]) -> Option<Vec<NameRecord>> {
    let count = usize::from(be_u16(data, 2)?);
    let string_offset = usize::from(be_u16(data, 4)?);
    let string_data = data.get(string_offset..).unwrap_or(&[]);
    let mut records = Vec::with_capacity(count);
    for i in 0..count {
        let at = 6 + i * 12;
        if data.len() < at + 12 {
            continue;
        }
        let field = |n: usize| be_u16(data, at + n).unwrap_or(0);
        let (platform_id, enc_id, lang_id, name_id) = (field(0), field(2), field(4), field(6));
        let (length, offset) = (usize::from(field(8)), usize::from(field(10)));
        let Some(bytes) = string_data.get(offset..offset + length) else {
            continue;
        };
        records.push(NameRecord {
            platform_id,
            lang_id,
            name_id,
            text: to_unicode(platform_id, enc_id, lang_id, bytes),
        });
    }
    Some(records)
}

/// fontTools `getEncoding(platformID, platEncID, langID, default="ascii")`.
fn encoding_for(platform_id: u16, enc_id: u16, lang_id: u16) -> &'static str {
    match (platform_id, enc_id) {
        (0, 0..=6) | (2, 1) | (3, 0 | 1 | 10) => "utf_16_be",
        (1, 0) => match lang_id {
            15 => "mac_iceland",
            17 => "mac_turkish",
            18 => "mac_croatian",
            24..=28 | 36 | 38..=40 => "mac_latin2",
            37 => "mac_romanian",
            _ => "mac_roman",
        },
        (1, 1) => "x_mac_japanese_ttx",
        (1, 2) => "x_mac_trad_chinese_ttx",
        (1, 3) => "x_mac_korean_ttx",
        (1, 6) => "mac_greek",
        (1, 7) => "mac_cyrillic",
        (1, 25) => "x_mac_simp_chinese_ttx",
        (1, 29) => "mac_latin2",
        (1, 35) => "mac_turkish",
        (1, 37) => "mac_iceland",
        (2, 2) => "latin1",
        (3, 2) => "shift_jis",
        (3, 3) => "gb2312",
        (3, 4) => "big5",
        (3, 5) => "euc_kr",
        (3, 6) => "johab",
        _ => "ascii",
    }
}

fn is_ascii_text(b: u32) -> bool {
    (0x20..=0x7E).contains(&b) || b == 0x09 || b == 0x0A || b == 0x0D
}

/// `NameRecord.toUnicode()` including its UTF-16 repair heuristics.
/// Multi-byte CJK codecs are only decoded for pure-ASCII strings (others
/// return `None`, as if the decode had failed).
fn to_unicode(platform_id: u16, enc_id: u16, lang_id: u16, bytes: &[u8]) -> Option<String> {
    let encoding = encoding_for(platform_id, enc_id, lang_id);
    let mut owned: Vec<u8>;
    let mut string: &[u8] = bytes;
    if encoding == "utf_16_be" && string.len() % 2 == 1 {
        if string.last() == Some(&0) {
            string = &string[..string.len() - 1];
        } else if string.iter().enumerate().all(|(i, &b)| if i % 2 == 1 { b == 0 } else { is_ascii_text(u32::from(b)) })
        {
            owned = Vec::with_capacity(string.len() + 1);
            owned.push(0);
            owned.extend_from_slice(string);
            string = &owned;
        } else if string[0] == 0 && string[1..].iter().all(|&b| is_ascii_text(u32::from(b))) {
            owned = string[1..].iter().flat_map(|&b| [0, b]).collect();
            string = &owned;
        }
    }
    let decoded: String = match encoding {
        "utf_16_be" => {
            if string.len() % 2 == 1 {
                return None;
            }
            let units = string.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]));
            char::decode_utf16(units).collect::<Result<String, _>>().ok()?
        }
        "latin1" => string.iter().map(|&b| char::from(b)).collect(),
        "ascii"
        | "x_mac_japanese_ttx"
        | "x_mac_trad_chinese_ttx"
        | "x_mac_korean_ttx"
        | "x_mac_simp_chinese_ttx"
        | "shift_jis"
        | "gb2312"
        | "big5"
        | "euc_kr"
        | "johab" => {
            if !string.is_ascii() {
                return None;
            }
            string.iter().map(|&b| char::from(b)).collect()
        }
        mac => mac_encodings::decode(mac, string)?,
    };
    // A decoded string that still looks like UTF-16BE ASCII was double-encoded.
    if decoded.chars().enumerate().all(|(i, c)| if i % 2 == 0 { c == '\0' } else { is_ascii_text(u32::from(c)) }) {
        return Some(decoded.chars().skip(1).step_by(2).collect());
    }
    Some(decoded)
}

/// `head.created`/`modified` as fontTools normalises them.
fn head_timestamp(raw: u64) -> u64 {
    let mut value = raw;
    if value > 0xFFFF_FFFF {
        value &= 0xFFFF_FFFF;
    }
    if value < 0x7C25_9DC0 {
        value += 0x7C25_9DC0;
    }
    value
}

/// The body of `get_font_details` after the font is open; `Err` carries the
/// message that ends up in `error` (fields set before it are kept).
fn read_font_details(font: &Font<'_>, details: &mut FontDetail) -> Result<(), PyErr> {
    if let Some(data) = font.table(*b"name")? {
        let records = parse_name_table(&data).ok_or_else(|| struct_error(6))?;
        let mut names: Vec<(u16, String)> = Vec::new();
        for record in records {
            let seen = names.iter().any(|(id, _)| *id == record.name_id);
            if !(record.platform_id == 1 || record.platform_id == 3 || !seen) {
                continue;
            }
            let Some(text) = record.text.filter(|t| !t.is_empty()) else {
                continue;
            };
            let cleaned = clean_metadata_string(&text);
            if cleaned.is_empty() {
                continue;
            }
            if let Some(slot) = names.iter_mut().find(|(id, _)| *id == record.name_id) {
                slot.1 = cleaned;
            } else {
                names.push((record.name_id, cleaned));
            }
        }
        for (name_id, value) in names {
            details.set_name(name_id, value);
        }
    }

    if let Some(data) = font.table(*b"OS/2")? {
        let version = be_u16(&data, 0).unwrap_or(0);
        if data.len() < 78 {
            return Err(struct_error(78));
        }
        let addition = match version {
            0 => 0,
            1 => 8,
            2..=4 => 18,
            5 => 22,
            _ => return Err(format!("unknown format for OS/2 table: version {version}")),
        };
        if data.len() < 78 + addition {
            return Err(struct_error(addition));
        }
        details.weight_class = be_u16(&data, 4);
        details.width_class = be_u16(&data, 6);
        if version >= 2 {
            details.x_height = be_i16(&data, 86);
            details.cap_height = be_i16(&data, 88);
        }
        details.ascent = be_u16(&data, 74);
        details.descent = be_u16(&data, 76);
    }

    if let Some(data) = font.table(*b"head")? {
        if data.len() < 54 {
            return Err(struct_error(54));
        }
        if data.len() != 54 && data[54..] != [0, 0] {
            return Err(String::new());
        }
        details.units_per_em = be_u16(&data, 18);
        details.created = be_u64(&data, 20).map(head_timestamp);
        details.modified = be_u64(&data, 28).map(head_timestamp);
    }

    if let Some(data) = font.table(*b"hhea")? {
        if data.len() != 36 {
            return Err(struct_error(36));
        }
        details.ascender = be_i16(&data, 4);
        details.descender = be_i16(&data, 6);
        details.line_gap = be_i16(&data, 8);
    }

    if font.has(*b"cmap") {
        details.num_glyphs = Some(glyph_count(font)?);
    }

    details.format = format_name(font.sfnt_version);
    Ok(())
}

/// `maxp.numGlyphs` (`KeyError` when absent, decompile errors as raised).
fn maxp_num_glyphs(font: &Font<'_>) -> Result<u32, PyErr> {
    let maxp = font.table(*b"maxp")?.ok_or_else(|| "'maxp'".to_owned())?;
    if maxp.len() < 6 {
        return Err(struct_error(6));
    }
    let version = be_u32(&maxp, 0).unwrap_or(0);
    let expected = if version == 0x0000_5000 { 6 } else { 32 };
    if maxp.len() < expected {
        return Err(struct_error(26));
    }
    if maxp.len() != expected {
        return Err(String::new());
    }
    Ok(u32::from(be_u16(&maxp, 4).unwrap_or(0)))
}

/// `len(font.getGlyphSet())`: the outline table is decompiled first, then
/// the glyph set reads `hmtx`, then `len()` checks the glyph order.
fn glyph_count(font: &Font<'_>) -> Result<u32, PyErr> {
    let count = if font.has(*b"CFF ") || font.has(*b"CFF2") {
        let tag = if font.has(*b"CFF2") { *b"CFF2" } else { *b"CFF " };
        font.table(tag)?;
        maxp_num_glyphs(font)?
    } else if font.has(*b"glyf") {
        let glyf = font.table(*b"glyf")?.unwrap_or_default();
        let loca = font.table(*b"loca")?.ok_or_else(|| "'loca'".to_owned())?;
        let head = font.table(*b"head")?.ok_or_else(|| "'head'".to_owned())?;
        let long = be_i16(&head, 50).unwrap_or(0) != 0;
        let item = if long { 4 } else { 2 };
        if loca.len() % item != 0 {
            return Err("bytes length not a multiple of item size".to_owned());
        }
        maxp_num_glyphs(font)?;
        let locations: Vec<usize> = if long {
            loca.chunks_exact(4).map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]) as usize).collect()
        } else {
            loca.chunks_exact(2).map(|c| 2 * usize::from(u16::from_be_bytes([c[0], c[1]]))).collect()
        };
        let mut pos = *locations.first().ok_or_else(|| "array index out of range".to_owned())?;
        for &next in locations.iter().skip(1) {
            // `data[pos:nextPos]` must hold exactly `nextPos - pos` bytes.
            if next < pos || (next > pos && next > glyf.len()) {
                return Err("not enough 'glyf' table data".to_owned());
            }
            pos = next;
        }
        u32::try_from(locations.len() - 1).unwrap_or(u32::MAX)
    } else {
        return Err("Font contains no outlines".to_owned());
    };
    let hmtx = font.table(*b"hmtx")?.ok_or_else(|| "'hmtx'".to_owned())?;
    let glyphs = maxp_num_glyphs(font)?;
    let metrics = match font.table(*b"hhea")? {
        Some(hhea) => be_u16(&hhea, 34).map_or(glyphs, u32::from).min(glyphs),
        None => glyphs,
    };
    let table_size = 4 * metrics as usize + 2 * (glyphs - metrics) as usize;
    if hmtx.len() < table_size {
        return Err(format!("not enough 'hmtx' table data: expected {table_size} bytes, got {}", hmtx.len()));
    }
    // The glyph order has `maxp.numGlyphs` names; `len()` asserts it matches.
    if count == glyphs { Ok(count) } else { Err(String::new()) }
}

/// Port of `extract_font_from_eot`: the sfnt inside an EOT (or `.fntdata`).
pub fn extract_font_from_eot(data: &[u8]) -> Result<&[u8], String> {
    if data.len() >= 8 {
        let eot_size = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let font_data_size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
        let font_start = i64::from(eot_size) - i64::from(font_data_size);
        let font_end = font_start + i64::from(font_data_size);
        let len = i64::try_from(data.len()).unwrap_or(i64::MAX);
        if font_data_size > 0 && 0 <= font_start && font_start < len && font_end <= len {
            #[allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]
            let embedded = &data[font_start as usize..font_end as usize];
            if SFNT_SIGNATURES.iter().any(|sig| embedded.starts_with(sig)) {
                return Ok(embedded);
            }
        }
    }
    SFNT_SIGNATURES
        .iter()
        .filter_map(|sig| data.windows(sig.len()).position(|w| w == *sig))
        .min()
        .map(|start| &data[start..])
        .ok_or_else(|| "Could not find embedded font signature (OTTO/ttcf/TTF) in EOT file".to_owned())
}

fn is_eot_name(file: &str) -> bool {
    let ext = Path::new(file).extension().map(|e| e.to_string_lossy().to_lowercase());
    matches!(ext.as_deref(), Some("fntdata" | "eot"))
}

/// Port of `get_font_details(path)`. Fails only when the file cannot be
/// stat'ed or read (upstream raises there too); every font problem is
/// reported in `error`.
pub fn font_details(path: &Path) -> std::io::Result<FontDetail> {
    let data = std::fs::read(path)?;
    Ok(font_details_from_bytes(&path.to_string_lossy(), &data))
}

/// `get_font_details` on in-memory bytes; `file` is reported as-is and its
/// extension selects the EOT path (`.eot`, `.fntdata`).
#[must_use]
pub fn font_details_from_bytes(file: &str, data: &[u8]) -> FontDetail {
    let mut details = FontDetail { file: file.to_owned(), size_bytes: data.len() as u64, ..FontDetail::default() };
    let mut font_bytes = data;
    if is_eot_name(file) {
        match extract_font_from_eot(data) {
            Ok(embedded) => font_bytes = embedded,
            Err(e) => details.eot_extraction_error = Some(e),
        }
    }
    let result = Font::open(font_bytes).and_then(|font| read_font_details(&font, &mut details));
    if let Err(e) = result {
        details.error = Some(e);
    }
    details
}

/// Port of `extract_font_name_from_file`: name ID 1/4/6 (English or
/// language 0), any name ID 1, else the file stem minus an `_xxxxxxxx`
/// upload suffix.
#[must_use]
pub fn extract_font_name_from_file(path: &Path) -> String {
    let filename = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    if let Ok(data) = std::fs::read(path)
        && let Some(name) = font_name_from_bytes(&data)
    {
        return name;
    }
    filename_font_name(&filename)
}

fn font_name_from_bytes(data: &[u8]) -> Option<String> {
    let font = Font::open(data).ok()?;
    let table = font.table(*b"name").ok()??;
    let records = parse_name_table(&table)?;
    let text = |r: &NameRecord| r.text.as_deref().map(|t| py_strip(t).to_owned());
    for name_id in [1, 4, 6] {
        for record in records.iter().filter(|r| r.name_id == name_id && (r.lang_id == 0x409 || r.lang_id == 0)) {
            // A decode error aborts the whole lookup upstream.
            let name = text(record)?;
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    for record in records.iter().filter(|r| r.name_id == 1) {
        let name = text(record)?;
        if !name.is_empty() {
            return Some(name);
        }
    }
    None
}

/// `os.path.splitext(name)[0]` for a bare file name.
fn py_splitext_stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if name[..dot].chars().any(|c| c != '.') => &name[..dot],
        _ => name,
    }
}

fn filename_font_name(filename: &str) -> String {
    let base_name = py_splitext_stem(filename).to_owned();
    if filename.contains('_') {
        let parts: Vec<&str> = filename.split('_').collect();
        let last = parts.last().copied().unwrap_or("");
        let suffix = last.split('.').next().unwrap_or("");
        if suffix.chars().count() == 8 && parts.len() > 1 {
            return parts[..parts.len() - 1].join("_");
        }
    }
    base_name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_fallbacks() {
        assert_eq!(filename_font_name("Foo_Bar_abcdef12.ttf"), "Foo_Bar");
        assert_eq!(filename_font_name("Foo_Bar.ttf"), "Foo_Bar");
        assert_eq!(filename_font_name("Foo.ttf"), "Foo");
        assert_eq!(filename_font_name("Foo"), "Foo");
    }

    #[test]
    fn bad_inputs() {
        let d = font_details_from_bytes("x.ttf", b"");
        assert_eq!(d.error.as_deref(), Some("Not a TrueType or OpenType font (not enough data)"));
        let d = font_details_from_bytes("x.woff2", b"wOF2aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert_eq!(d.error.as_deref(), Some("No module named brotli"));
        let d = font_details_from_bytes("x.eot", b"abc");
        assert_eq!(
            d.eot_extraction_error.as_deref(),
            Some("Could not find embedded font signature (OTTO/ttcf/TTF) in EOT file")
        );
        assert_eq!(d.error.as_deref(), Some("Not a TrueType or OpenType font (not enough data)"));
    }
}
