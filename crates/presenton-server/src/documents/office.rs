//! `services/office_document_service.py`: plain-text extraction from
//! OOXML / OpenDocument packages (no LibreOffice), with ElementTree semantics.

use std::io::Read;
use std::path::Path;

use quick_xml::events::Event;
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;

use super::py_strip;

/// `OfficeDocumentError` (its message is the HTTP 400 detail).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct OfficeDocumentError(pub String);

const DOCX: &[&str] = &[".docx", ".docm"];
const PPTX: &[&str] = &[".pptx", ".pptm"];
const XLSX: &[&str] = &[".xlsx", ".xlsm"];
const ODF: &[&str] = &[".odt", ".odp", ".ods"];
const TEXT: &[&str] = &[".csv", ".tsv"];

/// `os.path.splitext(path)[1].lower()` (`Path.suffix`): a leading dot alone is no suffix.
#[must_use]
pub fn suffix_lower(path: &Path) -> String {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return String::new();
    };
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => name[i..].to_lowercase(),
        // `Path("a.").suffix` is "" (a trailing dot is no suffix).
        _ => String::new(),
    }
}

#[must_use]
pub fn basename(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn file_type_label(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".pdf" => "PDF",
        ".docx" | ".docm" => "Word document",
        ".pptx" | ".pptm" => "PowerPoint presentation",
        ".xlsx" | ".xlsm" => "Excel spreadsheet",
        ".odt" => "OpenDocument text file",
        ".odp" => "OpenDocument presentation",
        ".ods" => "OpenDocument spreadsheet",
        ".jpg" | ".jpeg" => "JPEG image",
        ".png" => "PNG image",
        ".gif" => "GIF image",
        ".bmp" => "BMP image",
        ".tif" | ".tiff" => "TIFF image",
        ".webp" => "WebP image",
        _ => return None,
    })
}

/// `unreadable_document_message`.
#[must_use]
pub fn unreadable_document_message(path: &Path) -> String {
    let ext = suffix_lower(path);
    let label = match file_type_label(&ext) {
        Some(l) => l.to_owned(),
        None if ext.is_empty() => "document".to_owned(),
        None => format!("{ext} file"),
    };
    format!("Couldn't read {}: the file is damaged or isn't a valid {label}.", basename(path))
}

/// `extract_office_document_text`.
pub fn extract_office_document_text(path: &Path) -> Result<String, OfficeDocumentError> {
    let ext = suffix_lower(path);
    if TEXT.contains(&ext.as_str()) {
        let bytes = std::fs::read(path).map_err(|e| OfficeDocumentError(e.to_string()))?;
        return Ok(super::universal_newlines(&String::from_utf8_lossy(&bytes)));
    }
    let legacy = match ext.as_str() {
        ".doc" => Some(("an old Word .doc file", ".docx")),
        ".ppt" => Some(("an old PowerPoint .ppt file", ".pptx")),
        ".xls" => Some(("an old Excel .xls file", ".xlsx")),
        ".rtf" => Some(("an RTF file", ".docx")),
        _ => None,
    };
    if let Some((description, modern)) = legacy {
        return Err(OfficeDocumentError(format!(
            "{} is {description}, which isn't supported. Save it as {modern} (or PDF) and upload it again.",
            basename(path)
        )));
    }
    let kind = if DOCX.contains(&ext.as_str()) {
        Kind::Docx
    } else if PPTX.contains(&ext.as_str()) {
        Kind::Pptx
    } else if XLSX.contains(&ext.as_str()) {
        Kind::Xlsx
    } else if ODF.contains(&ext.as_str()) {
        Kind::Odf
    } else {
        // Upstream opens the zip first, then falls through to this error.
        let damaged = std::fs::File::open(path).ok().and_then(|f| zip::ZipArchive::new(f).ok()).is_none();
        if damaged {
            return Err(OfficeDocumentError(unreadable_document_message(path)));
        }
        return Err(OfficeDocumentError(format!("Unsupported office document format: {ext}")));
    };
    let damaged = || OfficeDocumentError(unreadable_document_message(path));
    let file = std::fs::File::open(path).map_err(|e| OfficeDocumentError(e.to_string()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| damaged())?;
    extract(&mut archive, kind).ok_or_else(damaged)
}

#[derive(Clone, Copy)]
enum Kind {
    Docx,
    Pptx,
    Xlsx,
    Odf,
}

fn extract<R: std::io::Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>, kind: Kind) -> Option<String> {
    match kind {
        Kind::Docx => {
            let root = read_xml(archive, "word/document.xml")?;
            let mut paragraphs = Vec::new();
            root.walk(&mut |el| {
                if &*el.local == "p" {
                    let text = text_nodes(el).join(" ");
                    if !text.is_empty() {
                        paragraphs.push(text);
                    }
                }
            });
            Some(paragraphs.join("\n"))
        }
        Kind::Pptx => {
            let members = sorted_members(archive, "ppt/slides/slide");
            let mut slides = Vec::new();
            for member in members {
                let root = read_xml(archive, &member)?;
                let text = text_nodes(&root).join(" ");
                if !text.is_empty() {
                    slides.push(text);
                }
            }
            Some(slides.join("\n\n"))
        }
        Kind::Xlsx => extract_xlsx(archive),
        Kind::Odf => {
            let root = read_xml(archive, "content.xml")?;
            let mut values = Vec::new();
            root.walk(&mut |el| {
                if matches!(&*el.local, "p" | "h") {
                    let mut parts = Vec::new();
                    el.itertext(&mut |t| {
                        let t = py_strip(t);
                        if !t.is_empty() {
                            parts.push(t.to_owned());
                        }
                    });
                    let value = parts.join(" ");
                    if !value.is_empty() {
                        values.push(value);
                    }
                }
            });
            Some(values.join("\n"))
        }
    }
}

fn extract_xlsx<R: std::io::Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>) -> Option<String> {
    let shared: Vec<String> = if archive.file_names().any(|n| n == "xl/sharedStrings.xml") {
        let root = read_xml(archive, "xl/sharedStrings.xml")?;
        let mut out = Vec::new();
        root.walk(&mut |el| {
            if &*el.local == "si" {
                out.push(text_nodes(el).join(" "));
            }
        });
        out
    } else {
        Vec::new()
    };
    let mut sheets = Vec::new();
    for member in sorted_members(archive, "xl/worksheets/sheet") {
        let root = read_xml(archive, &member)?;
        let mut rows = Vec::new();
        root.walk(&mut |row| {
            if &*row.local != "row" {
                return;
            }
            let mut values = Vec::new();
            for cell in row.children.iter().filter(|c| &*c.local == "c") {
                let cell_type = cell.attr("t");
                let value = if cell_type == Some("inlineStr") {
                    text_nodes(cell).join(" ")
                } else {
                    let raw = cell.children.iter().find(|e| &*e.local == "v").map(|v| py_strip(&v.text).to_owned()).unwrap_or_default();
                    if cell_type == Some("s") && py_isdigit(&raw) {
                        match py_int(&raw).and_then(|i| shared.get(i)) {
                            Some(s) => s.clone(),
                            None => raw,
                        }
                    } else {
                        raw
                    }
                };
                if !value.is_empty() {
                    values.push(value);
                }
            }
            if !values.is_empty() {
                rows.push(values.join("\t"));
            }
        });
        if !rows.is_empty() {
            sheets.push(rows.join("\n"));
        }
    }
    Some(sheets.join("\n\n"))
}

/// `str.isdigit()`: non-empty, every character a Unicode decimal digit.
fn py_isdigit(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || unicode_decimal(c).is_some())
}

/// `int(s)` for an `isdigit()` string (ASCII or other Unicode decimal digits).
fn py_int(s: &str) -> Option<usize> {
    let mut n: usize = 0;
    for c in s.chars() {
        let d = c.to_digit(10).or_else(|| unicode_decimal(c))?;
        n = n.checked_mul(10)?.checked_add(d as usize)?;
    }
    Some(n)
}

/// The value of a non-ASCII Unicode decimal digit (`Nd`): digits come in
/// contiguous blocks of ten starting at a code point ending in 0 or 6.
fn unicode_decimal(c: char) -> Option<u32> {
    const ZEROS: &[u32] = &[
        0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66, 0xDE6, 0xE50, 0xED0, 0xF20,
        0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90, 0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0,
        0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10,
    ];
    let cp = c as u32;
    ZEROS.iter().find(|&&z| cp >= z && cp < z + 10).map(|z| cp - z)
}

/// Members matching `<prefix>\d+\.xml`, in `_natural_key` order.
fn sorted_members<R: std::io::Read + std::io::Seek>(archive: &zip::ZipArchive<R>, prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = archive
        .file_names()
        .filter(|n| {
            n.strip_prefix(prefix)
                .and_then(|rest| rest.strip_suffix(".xml"))
                .is_some_and(|num| !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()))
        })
        .map(str::to_owned)
        .collect();
    names.sort_by_key(|n| natural_key(n));
    names.dedup();
    names
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum KeyPart {
    Num(u128),
    Text(String),
}

fn natural_key(s: &str) -> Vec<KeyPart> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut digits = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            if digits.is_empty() {
                out.push(KeyPart::Text(std::mem::take(&mut text).to_lowercase()));
            }
            digits.push(c);
        } else {
            if !digits.is_empty() {
                out.push(KeyPart::Num(digits.parse().unwrap_or(u128::MAX)));
                digits.clear();
            }
            text.push(c);
        }
    }
    if digits.is_empty() {
        out.push(KeyPart::Text(text.to_lowercase()));
    } else {
        out.push(KeyPart::Num(digits.parse().unwrap_or(u128::MAX)));
        out.push(KeyPart::Text(String::new()));
    }
    out
}

/// `_text_nodes`: stripped, non-empty `.text` of every element named `t`
/// (any namespace), `root` included, in document order.
fn text_nodes(root: &Node) -> Vec<String> {
    let mut out = Vec::new();
    root.walk(&mut |el| {
        if &*el.local == "t" {
            let v = py_strip(&el.text);
            if !v.is_empty() {
                out.push(v.to_owned());
            }
        }
    });
    out
}

/// An ElementTree element: local name, un-namespaced attributes, `.text`, `.tail`.
#[derive(Debug, Default)]
struct Node {
    local: Box<str>,
    attrs: Vec<(Box<str>, Box<str>)>,
    text: String,
    tail: String,
    children: Vec<Node>,
}

impl Node {
    /// `root.iter()`: self, then descendants in document order.
    fn walk<'a>(&'a self, f: &mut impl FnMut(&'a Node)) {
        f(self);
        for c in &self.children {
            c.walk(f);
        }
    }

    /// `itertext()`.
    fn itertext<'a>(&'a self, f: &mut impl FnMut(&'a str)) {
        if !self.text.is_empty() {
            f(&self.text);
        }
        for c in &self.children {
            c.itertext(f);
            if !c.tail.is_empty() {
                f(&c.tail);
            }
        }
    }

    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| &**k == name).map(|(_, v)| &**v)
    }
}

/// `_read_xml`: `None` for a missing member or XML expat would reject.
fn read_xml<R: std::io::Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>, member: &str) -> Option<Node> {
    let mut entry = archive.by_name(member).ok()?;
    let mut data = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0).min(64 << 20));
    entry.read_to_end(&mut data).ok()?;
    parse_xml(&data)
}

fn parse_xml(data: &[u8]) -> Option<Node> {
    let mut reader = NsReader::from_reader(data);
    let config = reader.config_mut();
    config.check_end_names = true;
    config.trim_text(false);
    let mut stack: Vec<Node> = Vec::new();
    let mut root: Option<Node> = None;
    loop {
        let (resolved, event) = reader.read_resolved_event().ok()?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                if root.is_some() {
                    return None;
                }
                if matches!(resolved, ResolveResult::Unknown(_)) {
                    return None; // unbound prefix
                }
                let local: Box<str> = std::str::from_utf8(start.local_name().into_inner()).ok()?.into();
                let mut attrs = Vec::new();
                for attr in start.attributes() {
                    let attr = attr.ok()?;
                    let key = attr.key.into_inner();
                    if key == b"xmlns" || key.starts_with(b"xmlns:") {
                        continue;
                    }
                    let (ns, attr_local) = reader.resolve_attribute(attr.key);
                    let value = attr.unescape_value().ok()?;
                    match ns {
                        ResolveResult::Unbound => {
                            attrs.push((std::str::from_utf8(attr_local.into_inner()).ok()?.into(), value.as_ref().into()));
                        }
                        ResolveResult::Bound(_) => {}
                        ResolveResult::Unknown(_) => return None,
                    }
                }
                let node = Node { local, attrs, ..Node::default() };
                if matches!(event, Event::Start(_)) {
                    stack.push(node);
                } else if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                } else {
                    root = Some(node);
                }
            }
            Event::End(_) => {
                let node = stack.pop()?;
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                } else {
                    root = Some(node);
                }
            }
            Event::Text(t) => {
                let text = t.unescape().ok()?;
                push_text(&mut stack, &text)?;
            }
            Event::CData(c) => {
                let text = std::str::from_utf8(&c).ok()?.to_owned();
                push_text(&mut stack, &text)?;
            }
            Event::Eof => break,
            Event::Decl(_) | Event::PI(_) | Event::Comment(_) | Event::DocType(_) => {}
        }
    }
    if !stack.is_empty() {
        return None;
    }
    root
}

fn push_text(stack: &mut [Node], text: &str) -> Option<()> {
    let Some(top) = stack.last_mut() else {
        // Character data outside the document element: whitespace only.
        return text.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n')).then_some(());
    };
    match top.children.last_mut() {
        Some(last) => last.tail.push_str(text),
        None => top.text.push_str(text),
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["ppt/slides/slide10.xml", "ppt/slides/slide2.xml", "ppt/slides/slide1.xml"];
        v.sort_by_key(|n| natural_key(n));
        assert_eq!(v, ["ppt/slides/slide1.xml", "ppt/slides/slide2.xml", "ppt/slides/slide10.xml"]);
    }

    #[test]
    fn element_text_and_tail() {
        let root = parse_xml(b"<a:p xmlns:a=\"x\"><a:t> hi <!-- c --> there </a:t>tail<a:t/></a:p>").expect("xml");
        assert_eq!(text_nodes(&root), vec!["hi  there".to_owned()]);
        assert!(parse_xml(b"<b:p>x</b:p>").is_none());
    }

    #[test]
    fn messages() {
        assert_eq!(
            unreadable_document_message(Path::new("/x/report.pdf")),
            "Couldn't read report.pdf: the file is damaged or isn't a valid PDF."
        );
        assert_eq!(unreadable_document_message(Path::new("/x/a.xyz")), "Couldn't read a.xyz: the file is damaged or isn't a valid .xyz file.");
    }
}
