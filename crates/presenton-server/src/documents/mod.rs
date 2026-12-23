//! Uploaded-document text extraction: upstream `services/documents_loader.py`
//! with LiteParse (`@llamaindex/liteparse` 1.5.2) re-implemented natively.
//! See `API.md` for the contract other modules rely on.
// JS-semantics port: exact float comparisons and the upstream short names are intentional.
#![allow(clippy::many_single_char_names)]

pub mod convert;
pub mod grid;
pub mod image;
pub mod js;
pub mod ocr;
pub mod ocr_language;
pub mod office;
pub mod pdf;
pub mod pdf_cmaps;
pub mod pdf_font;
pub mod pdf_fontfile;
pub mod pdf_tables;
pub mod pdf_text;

use std::path::Path;

use crate::auth::principal::Owner;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::temp_files;

/// Why a document could not be turned into text (mapped to upstream's HTTP errors).
#[derive(Debug, thiserror::Error)]
pub enum DocumentError {
    /// `HTTPException(400, detail)`: unreadable file, legacy office format.
    #[error("{0}")]
    BadRequest(String),
    /// `HTTPException(404, "File <path> not found")`.
    #[error("{0}")]
    NotFound(String),
    /// `HTTPException(500, "Failed to parse document <name>: <reason>")`.
    #[error("{0}")]
    Failed(String),
    /// An unhandled exception upstream (plain 500), e.g. a `.txt` that is not UTF-8.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

impl From<DocumentError> for ApiError {
    fn from(e: DocumentError) -> Self {
        match e {
            DocumentError::BadRequest(m) => ApiError::http(400, m),
            DocumentError::NotFound(m) => ApiError::http(404, m),
            DocumentError::Failed(m) => ApiError::http(500, m),
            DocumentError::Internal(e) => ApiError::Internal(e),
        }
    }
}

const PDF: &[&str] = &[".pdf"];
const TEXT: &[&str] = &[".txt"];
const OFFICE: &[&str] = &[
    ".doc", ".docx", ".docm", ".odt", ".rtf", ".ppt", ".pptx", ".pptm", ".odp", ".xls", ".xlsx", ".xlsm", ".ods", ".csv", ".tsv",
];
const IMAGE: &[&str] = &[".jpg", ".jpeg", ".png", ".gif", ".bmp", ".tiff", ".tif", ".webp"];

/// Python `str.isspace` for one character.
#[must_use]
pub(crate) fn py_isspace(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// Python `str.strip()`.
#[must_use]
pub(crate) fn py_strip(s: &str) -> &str {
    s.trim_matches(py_isspace)
}

/// Python text-mode reading (`newline=None`): `\r\n` and `\r` become `\n`.
#[must_use]
pub(crate) fn universal_newlines(s: &str) -> String {
    if !s.contains('\r') {
        return s.to_owned();
    }
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// `DocumentsLoader(file_paths, language).load_documents(temp_dir)` →
/// `.documents`: one text per path, in order. Paths are resolved inside the
/// owner's temp directory first (400/404 like `resolve_existing_temp_paths`).
pub async fn load_documents(state: &AppState, owner: Owner, file_paths: &[String], language: Option<&str>) -> ApiResult<Vec<String>> {
    let paths = temp_files::resolve_existing(&state.config.temp_dir, owner, file_paths)?;
    let ocr_language = ocr_language::presentation_language_to_ocr_code(language);
    let docs = tokio::task::spawn_blocking(move || {
        paths.iter().map(|p| extract_text(Path::new(p), &ocr_language)).collect::<Result<Vec<_>, _>>()
    })
    .await
    .map_err(|e| ApiError::Internal(e.into()))??;
    Ok(docs)
}

/// One document's text, as `DocumentsLoader.load_documents` computes it
/// (already passed through [`clean_extracted_document_text`]).
pub fn extract_text(path: &Path, ocr_language: &str) -> Result<String, DocumentError> {
    if !path.exists() {
        return Err(DocumentError::NotFound(format!("File {} not found", path.display())));
    }
    let ext = office::suffix_lower(path);
    let ext = ext.as_str();
    let doc = if PDF.contains(&ext) {
        let bytes = std::fs::read(path).map_err(|e| failed(path, &e.to_string()))?;
        let dpi = if pdf::is_scanned(&bytes) { 300 } else { liteparse_dpi() };
        liteparse_pdf_bytes(path, &bytes, dpi, ocr_language)?
    } else if TEXT.contains(&ext) {
        let bytes = std::fs::read(path).map_err(|e| DocumentError::Internal(e.into()))?;
        let text = String::from_utf8(bytes).map_err(|e| DocumentError::Internal(e.into()))?;
        universal_newlines(&text)
    } else if OFFICE.contains(&ext) {
        office::extract_office_document_text(path).map_err(|e| DocumentError::BadRequest(e.0))?
    } else if IMAGE.contains(&ext) {
        load_image(path, ocr_language)?
    } else {
        liteparse_other(path, ocr_language)?
    };
    Ok(clean_extracted_document_text(&doc))
}

/// `LiteParseService.dpi`: `LITEPARSE_DPI` clamped to 72..=600 (default 120).
fn liteparse_dpi() -> u32 {
    std::env::var("LITEPARSE_DPI")
        .ok()
        .and_then(|v| py_strip(&v).parse::<i64>().ok())
        .map_or(120, |d| u32::try_from(d.clamp(72, 600)).unwrap_or(120))
}

/// The OCR language the LiteParse runner ends up with: `LITEPARSE_OCR_LANGUAGE`
/// wins over the CLI value; commas become `+`.
fn runner_ocr_language(cli: &str) -> String {
    let env = std::env::var("LITEPARSE_OCR_LANGUAGE").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let raw = env.unwrap_or_else(|| cli.trim().to_owned());
    let raw = if raw.is_empty() { "eng".to_owned() } else { raw };
    if !raw.contains(',') {
        return raw;
    }
    raw.split(',').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("+")
}

fn failed(path: &Path, reason: &str) -> DocumentError {
    DocumentError::Failed(format!("Failed to parse document {}: {reason}", office::basename(path)))
}

/// What the Python side reads back from the runner's stdout (text mode).
fn runner_text(text: &str) -> String {
    universal_newlines(text.trim_start_matches('\u{feff}'))
}

fn liteparse_pdf_bytes(path: &Path, bytes: &[u8], dpi: u32, ocr_language: &str) -> Result<String, DocumentError> {
    let opts = pdf::PdfOptions { dpi, ocr_language: runner_ocr_language(ocr_language) };
    match pdf::parse_pdf(bytes, &opts) {
        Ok(text) => Ok(runner_text(&text)),
        // `_is_unreadable_pdf`: pdfplumber cannot open it, or it has no pages.
        Err(pdf::PdfError::Unreadable(_)) => Err(DocumentError::BadRequest(office::unreadable_document_message(path))),
        Err(e) => Err(failed(path, &e.to_string())),
    }
}

/// `load_image`: Pillow → `<stem>.png` → LiteParse, which had ImageMagick
/// turn the PNG into a one-page PDF at 150 ppi and OCRed it at 300 dpi. No
/// PDF is made any more: [`image_pages_text`] builds the page it described.
fn load_image(path: &Path, ocr_language: &str) -> Result<String, DocumentError> {
    let bytes = std::fs::read(path).map_err(|e| failed(path, &e.to_string()))?;
    let Some(rgb) = image::decode_like_pillow(&bytes) else {
        return Err(DocumentError::BadRequest(office::unreadable_document_message(path)));
    };
    drop(bytes);
    let (w, h) = (rgb.width, rgb.height);
    let raster = pdf::Raster { width: usize::try_from(w).unwrap_or(0), height: usize::try_from(h).unwrap_or(0), rgb: rgb.data, alpha: None };
    let frame = image::ImFrame { raster, page: (w, h), offset: (0, 0) };
    Ok(image_pages_text(&[frame], 300, ocr_language))
}

/// LiteParse's text for the PDF `convert <file> -density 150 -units
/// PixelsPerInch <pdf>` makes of these images, one page each: the page is
/// the image's canvas at 150 ppi, the image is drawn at 150 ppi at its
/// offset (taken as points, as ImageMagick writes it), nothing else.
/// ImageMagick prints the sizes with C's `%g`.
fn image_pages_text(frames: &[image::ImFrame], dpi: u32, ocr_language: &str) -> String {
    let pages: Vec<pdf::ImagePage<'_>> = frames
        .iter()
        .map(|f| {
            let side = |px: usize| imagemagick_pt(u32::try_from(px).unwrap_or(u32::MAX));
            pdf::ImagePage {
                image: &f.raster,
                size: (imagemagick_pt(f.page.0), imagemagick_pt(f.page.1)),
                matrix: [side(f.raster.width), 0.0, 0.0, side(f.raster.height), f64::from(f.offset.0), f64::from(f.offset.1)],
            }
        })
        .collect();
    let opts = pdf::PdfOptions { dpi, ocr_language: runner_ocr_language(ocr_language) };
    runner_text(&pdf::parse_image_pages(&pages, &opts))
}

/// `%g` of `72 * px / 150` (six significant digits), as the PDF reader
/// parses it back.
fn imagemagick_pt(px: u32) -> f64 {
    let v = 72.0 * f64::from(px) / 150.0;
    format!("{v:.5e}").parse().unwrap_or(v)
}

/// LiteParse on a file `convertToPdf` hands to LibreOffice.
fn liteparse_office(path: &Path, ocr_language: &str) -> Result<String, DocumentError> {
    let dir = convert::TempDir::new().map_err(|e| failed(path, &format!("Conversion failed: {e}")))?;
    let pdf = convert::office_to_pdf(path, &dir.0).map_err(|e| failed(path, &format!("Conversion failed: {e}")))?;
    let bytes = std::fs::read(&pdf).map_err(|e| failed(path, &e.to_string()))?;
    liteparse_pdf_bytes(path, &bytes, liteparse_dpi(), ocr_language)
}

/// Any other extension: LiteParse's `convertToPdf` (a file with no
/// extension is sniffed first, like `file-type`). Images it gave to
/// ImageMagick are decoded natively the way ImageMagick reads them;
/// `.svg` keeps the error upstream answers without Ghostscript.
fn liteparse_other(path: &Path, ocr_language: &str) -> Result<String, DocumentError> {
    let bytes = std::fs::read(path).map_err(|e| failed(path, &format!("Conversion failed: {e}")))?;
    let ext = office::suffix_lower(path);
    let ext = if ext.is_empty() { sniff_extension(&bytes).unwrap_or_default() } else { ext };
    match ext.as_str() {
        ".pdf" => liteparse_pdf_bytes(path, &bytes, liteparse_dpi(), ocr_language),
        e if LIBREOFFICE.contains(&e) => liteparse_office(path, ocr_language),
        ".svg" => Err(failed(path, &format!("Conversion failed: {}", convert::SVG_UNSUPPORTED))),
        e if IMAGE.contains(&e) => match image::decode_like_imagemagick(&bytes) {
            Some(frames) => {
                drop(bytes);
                Ok(image_pages_text(&frames, liteparse_dpi(), ocr_language))
            }
            None => Err(failed(path, &format!("Conversion failed: {}", convert::image_undecodable(&ext)))),
        },
        _ => Ok(runner_text(&String::from_utf8_lossy(&bytes))),
    }
}

/// LiteParse's office and spreadsheet extensions (LibreOffice).
const LIBREOFFICE: &[&str] = &[
    ".doc", ".docx", ".docm", ".dot", ".dotm", ".dotx", ".odt", ".ott", ".ppt", ".pptx", ".pptm", ".pot", ".potm", ".potx", ".odp",
    ".otp", ".rtf", ".pages", ".key", ".xls", ".xlsx", ".xlsm", ".xlsb", ".ods", ".ots", ".csv", ".tsv", ".numbers",
];

/// `file-type`'s magic-number detection, for the formats LiteParse acts on
/// (others read as text either way).
fn sniff_extension(b: &[u8]) -> Option<String> {
    let ext = if b.starts_with(b"BM") {
        ".bmp"
    } else if b.starts_with(b"GIF") {
        ".gif"
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        ".jpg"
    } else if b.starts_with(b"%PDF") {
        ".pdf"
    } else if b.starts_with(b"{\\rtf") {
        ".rtf"
    } else if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        ".png"
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        ".webp"
    } else if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") {
        ".tif"
    } else if b.starts_with(b"PK\x03\x04") {
        return sniff_zip(b);
    } else {
        return None;
    };
    Some(ext.to_owned())
}

/// `file-type`'s ZIP handling: the first `mimetype` (OpenDocument) or
/// `[Content_Types].xml` (OOXML main part) entry decides.
fn sniff_zip(b: &[u8]) -> Option<String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(b)).ok()?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).ok()?;
        let name = entry.name().to_owned();
        if name != "mimetype" && name != "[Content_Types].xml" {
            continue;
        }
        let mut text = String::new();
        std::io::Read::read_to_string(&mut entry, &mut text).ok()?;
        let mime = if name == "mimetype" {
            text.trim().to_lowercase()
        } else {
            let end = text.find(".main+xml\"")?;
            let head = &text[..end];
            head[head.rfind('"').map_or(0, |q| q + 1)..].to_lowercase()
        };
        let ext = match mime.as_str() {
            "application/vnd.oasis.opendocument.text" => ".odt",
            "application/vnd.oasis.opendocument.text-template" => ".ott",
            "application/vnd.oasis.opendocument.spreadsheet" => ".ods",
            "application/vnd.oasis.opendocument.spreadsheet-template" => ".ots",
            "application/vnd.oasis.opendocument.presentation" => ".odp",
            "application/vnd.oasis.opendocument.presentation-template" => ".otp",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => ".xlsx",
            "application/vnd.ms-excel.sheet.macroenabled" => ".xlsm",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => ".docx",
            "application/vnd.ms-word.document.macroenabled" => ".docm",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.template" => ".dotx",
            "application/vnd.ms-word.template.macroenabledtemplate" => ".dotm",
            "application/vnd.openxmlformats-officedocument.presentationml.template" => ".potx",
            "application/vnd.ms-powerpoint.template.macroenabled" => ".potm",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation" => ".pptx",
            "application/vnd.ms-powerpoint.presentation.macroenabled" => ".pptm",
            _ => return None,
        };
        return Some(ext.to_owned());
    }
    None
}

/// `clean_extracted_document_text`: strip a stored LiteParse JSON wrapper.
#[must_use]
pub fn clean_extracted_document_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut t = text.to_owned();
    for _ in 0..4 {
        let next = clean_one_pass(&t);
        if next == t {
            return t;
        }
        t = next;
    }
    t
}

fn clean_one_pass(text: &str) -> String {
    let mut t = text.to_owned();
    for _ in 0..3 {
        let next = unwrap_json_line(&t);
        if next == t {
            break;
        }
        t = next;
    }
    let s = t.trim_start_matches(py_isspace);
    if s.starts_with('{')
        && let Some(m) = text_value_from_malformed_json(s)
    {
        return m;
    }
    t
}

fn unwrap_json_line(text: &str) -> String {
    let s = text.trim_start_matches(py_isspace);
    if !s.starts_with('{') {
        return text.to_owned();
    }
    let Ok(serde_json::Value::Object(payload)) = serde_json::from_str::<serde_json::Value>(s) else {
        return text.to_owned();
    };
    if payload.get("ok") == Some(&serde_json::Value::Bool(true))
        && payload.contains_key("filePath")
        && let Some(serde_json::Value::String(inner)) = payload.get("text")
    {
        return inner.clone();
    }
    text.to_owned()
}

fn text_value_from_malformed_json(s: &str) -> Option<String> {
    let chars: Vec<char> = s.chars().collect();
    let head: String = chars.iter().take(10_000).collect();
    if !(head.contains("ok") && head.contains("filePath")) {
        return None;
    }
    // re.search(r'"text"\s*:\s*"')
    let key: Vec<char> = "\"text\"".chars().collect();
    let mut start = None;
    let mut i = 0;
    while i + key.len() <= chars.len() {
        if chars[i..i + key.len()] == key[..] {
            let mut j = i + key.len();
            while j < chars.len() && py_regex_space(chars[j]) {
                j += 1;
            }
            if j < chars.len() && chars[j] == ':' {
                j += 1;
                while j < chars.len() && py_regex_space(chars[j]) {
                    j += 1;
                }
                if j < chars.len() && chars[j] == '"' {
                    start = Some(j + 1);
                    break;
                }
            }
        }
        i += 1;
    }
    Some(json_unescape_quoted_value(&chars, start?))
}

/// Python `re`'s `\s` for `str` patterns.
fn py_regex_space(c: char) -> bool {
    py_isspace(c)
}

fn json_unescape_quoted_value(s: &[char], content_start: usize) -> String {
    let mut out = String::new();
    let n = s.len();
    let mut i = content_start;
    while i < n {
        let c = s[i];
        if c == '\\' && i + 1 < n {
            let e = s[i + 1];
            match e {
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' if i + 5 < n => {
                    let hex: String = s[i + 2..i + 6].iter().collect();
                    match u32::from_str_radix(hex.trim(), 16) {
                        Ok(v) => out.push(char::from_u32(v).unwrap_or('\u{fffd}')),
                        Err(_) => out.extend(&s[i..i + 6]),
                    }
                    i += 6;
                    continue;
                }
                _ => out.push(e),
            }
            i += 2;
        } else if c == '"' {
            return out;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_stored_runner_json() {
        let line = r#"{"ok":true,"filePath":"/x.pdf","text":"Hello\nWorld","pageCount":1}"#;
        assert_eq!(clean_extracted_document_text(line), "Hello\nWorld");
        let truncated = r#"{"ok":true,"filePath":"/x.pdf","text":"Hel\"lo\u0041"#;
        assert_eq!(clean_extracted_document_text(truncated), "Hel\"loA");
        assert_eq!(clean_extracted_document_text("{not json"), "{not json");
        assert_eq!(clean_extracted_document_text("plain"), "plain");
    }

    #[test]
    fn newlines_and_language() {
        assert_eq!(universal_newlines("a\r\nb\rc\n"), "a\nb\nc\n");
        assert_eq!(runner_ocr_language(" deu, eng "), "deu+eng");
        assert_eq!(runner_ocr_language(""), "eng");
    }

    #[test]
    #[allow(clippy::float_cmp)]
    fn imagemagick_page_sizes() {
        // `%g` keeps six significant digits.
        assert_eq!(imagemagick_pt(361), 173.28);
        assert_eq!(imagemagick_pt(360), 172.8);
        assert_eq!(imagemagick_pt(20834), 10000.3);
        assert_eq!(imagemagick_pt(1), 0.48);
    }
}

