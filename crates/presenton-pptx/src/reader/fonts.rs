//! Embedded fonts (`p:embeddedFontLst`): extraction and `@font-face` CSS.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sha1::{Digest as _, Sha1};

use super::Part;
use super::pkg::Package;
use super::xml::Node;

struct Face {
    family: String,
    style: &'static str,
    rel: String,
    format: &'static str,
}

#[derive(Default)]
pub struct Embedded {
    faces: Vec<Face>,
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Embedded {
    pub fn families(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for f in &self.faces {
            if !out.contains(&f.family) {
                out.push(f.family.clone());
            }
        }
        out
    }

    pub fn css(&self) -> String {
        let mut s = String::new();
        for f in &self.faces {
            let (weight, style) = match f.style {
                "bold" => (700, "normal"),
                "italic" => (400, "italic"),
                "boldItalic" => (700, "italic"),
                _ => (400, "normal"),
            };
            let _ = write!(
                s,
                "@font-face{{font-family:'{}';font-weight:{weight};font-style:{style};font-display:swap;src:url('{}') format('{}');}}",
                f.family.replace('\'', "\\'"),
                f.rel,
                f.format
            );
        }
        s
    }
}

/// Extract the embedded fonts of a presentation.
pub fn extract(pkg: &Package, pres: &Node, part: &Part) -> Embedded {
    let mut out = Embedded::default();
    let Some(list) = pres.child("p:embeddedFontLst") else { return out };
    for ef in list.children_named("p:embeddedFont") {
        let Some(family) = ef.child("p:font").and_then(|f| f.attr("typeface")).filter(|f| !f.is_empty()) else { continue };
        for (tag, style) in [("p:regular", "regular"), ("p:bold", "bold"), ("p:italic", "italic"), ("p:boldItalic", "boldItalic")] {
            let Some(rid) = ef.child(tag).and_then(|n| n.attr("r:id")) else { continue };
            let Some(rel) = part.target(rid) else { continue };
            let Some(raw) = pkg.get(&rel.target) else { continue };
            let Some(font) = decode(raw) else { continue };
            let (ext, format) = if font.starts_with(b"OTTO") { ("otf", "opentype") } else { ("ttf", "truetype") };
            let hash = super::num::hex(&Sha1::digest(&font));
            let rel_path = format!("fonts/{}-{}-{}.{ext}", super::sanitize(family), style, &hash[..12]);
            out.files.insert(rel_path.clone(), font);
            out.faces.push(Face { family: family.to_owned(), style, rel: rel_path, format });
        }
    }
    out
}

fn is_sfnt(d: &[u8]) -> bool {
    d.len() >= 4 && (d[..4] == [0, 1, 0, 0] || &d[..4] == b"OTTO" || &d[..4] == b"true")
}

fn u32le(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u16le(d: &[u8], at: usize) -> Option<u16> {
    d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

/// A plain SFNT, or the font inside an (uncompressed) Embedded OpenType file.
fn decode(d: &[u8]) -> Option<Vec<u8>> {
    if is_sfnt(d) {
        return Some(d.to_vec());
    }
    // EOT header: EOTSize, FontDataSize, Version, Flags, PANOSE[10], Charset, Italic,
    // Weight(4), fsType(2), MagicNumber(2) = 0x504C at offset 34.
    if u16le(d, 34)? != 0x504C {
        return None;
    }
    let eot_size = (u32le(d, 0)? as usize).min(d.len());
    let data_size = u32le(d, 4)? as usize;
    let flags = u32le(d, 12)?;
    if flags & 0x4 != 0 {
        // MicroType Express compression is not supported.
        return None;
    }
    // FontData is the last structure of every EOT version.
    let mut font = d.get(eot_size.checked_sub(data_size)?..eot_size)?.to_vec();
    if flags & 0x1000_0000 != 0 {
        for b in &mut font {
            *b ^= 0x50;
        }
    }
    is_sfnt(&font).then_some(font)
}
