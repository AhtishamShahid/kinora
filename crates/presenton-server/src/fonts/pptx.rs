//! The PPTX font check (`POST /api/v1/ppt/fonts/check`): a port of
//! `check_fonts_in_pptx_handler` (`templates/fonts_and_slides_preview.py`)
//! and the helpers it calls in `templates/pptx_font_utils.py`, minus the
//! uploaded-font database lookup, which the caller performs between
//! [`analyze_pptx`] and [`check_response`].

// Part-name checks mirror upstream's case-sensitive `str.endswith`.
#![allow(clippy::case_sensitive_file_extension_comparisons)]

use std::collections::HashMap;
use std::io::{Cursor, Read};

use serde_json::{Value, json};
use zip::ZipArchive;

use super::catalog::resolve_font_asset_url;
use super::names::{
    extract_weight_from_name, font_variant_display_name, is_truthy_ooxml_flag, matching_font_detail_index,
    normalize_compact, normalize_font_family_name, normalize_font_variants, py_strip, variant_name,
};
use super::sfnt::{FontDetail, font_details_from_bytes};
use super::xml::{self, Element, Ns};

/// `MAX_FONT_CHECK_UPLOAD_SIZE_BYTES` (uploads of this size or more are rejected).
pub const MAX_FONT_CHECK_UPLOAD_SIZE_BYTES: u64 = 100 * 1024 * 1024;
pub const FONT_CHECK_UPLOAD_SIZE_ERROR: &str = "File size must be less than 100MB.";
pub const INVALID_PPTX_UPLOAD_ERROR: &str = "The uploaded PowerPoint file is corrupted or unsupported.";
pub const INVALID_FILE_TYPE_ERROR: &str = "Invalid file type. Expected PPTX file";
/// URL upstream assigns to fonts matched by an embedded `.fntdata` font.
pub const EMBEDDED_FONT_PLACEHOLDER_URL: &str = "https://example.com/just-a-placeholder-url.ttf";

/// An `HTTPException` raised by the check, with its exact status and detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("{status}: {detail}")]
pub struct FontCheckError {
    pub status: u16,
    pub detail: &'static str,
}

/// The upload's filename must end in `.pptx` (case-insensitive).
pub fn check_upload_filename(filename: &str) -> Result<(), FontCheckError> {
    if filename.to_lowercase().ends_with(".pptx") {
        Ok(())
    } else {
        Err(FontCheckError { status: 400, detail: INVALID_FILE_TYPE_ERROR })
    }
}

/// `_raise_if_font_check_upload_too_large`.
pub fn check_upload_size(size: u64) -> Result<(), FontCheckError> {
    if size >= MAX_FONT_CHECK_UPLOAD_SIZE_BYTES {
        Err(FontCheckError { status: 413, detail: FONT_CHECK_UPLOAD_SIZE_ERROR })
    } else {
        Ok(())
    }
}

/// One `(font_name, url, variants)` availability triple.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontAvailability {
    pub name: String,
    pub url: Option<String>,
    pub variants: Vec<&'static str>,
}

/// Everything the check needs from the PPTX itself.
#[derive(Debug, Clone, Default)]
pub struct PptxFontAnalysis {
    /// `extract_used_font_variants_from_pptx`: raw font name -> variants, in
    /// discovery order.
    pub font_variants: Vec<(String, Vec<&'static str>)>,
    /// Fonts matched by an embedded font or the packaged catalog.
    pub available: Vec<FontAvailability>,
    /// Fonts to look up among uploaded fonts (names are normalised families).
    pub unavailable: Vec<FontAvailability>,
}

impl PptxFontAnalysis {
    /// The names upstream passes to `get_font_uploads_for_names_by_variant`
    /// (empty when no lookup happens).
    #[must_use]
    pub fn upload_lookup_names(&self) -> Vec<&str> {
        self.unavailable.iter().map(|f| f.name.as_str()).collect()
    }

    /// `_original_names_by_normalized_variant`.
    fn original_names(&self) -> HashMap<(String, &'static str), &str> {
        let mut originals = HashMap::new();
        for (original, variants) in &self.font_variants {
            let normalized = normalize_font_family_name(original);
            if normalized.is_empty() {
                continue;
            }
            for variant in normalize_font_variants(variants.iter().copied()) {
                originals.entry((normalized.clone(), variant)).or_insert(original.as_str());
            }
        }
        originals
    }
}

/// First half of `get_font_uploads_for_names_by_variant`: normalised family
/// (the value matched against `font_uploads.normalized_family_name`) ->
/// requested names, both in first-seen order.
#[must_use]
pub fn upload_lookup_groups<S: AsRef<str>>(font_names: &[S]) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for name in font_names {
        let name = name.as_ref();
        let normalized = normalize_font_family_name(name);
        if normalized.is_empty() {
            continue;
        }
        let index = groups.iter().position(|(n, _)| *n == normalized).unwrap_or_else(|| {
            groups.push((normalized, Vec::new()));
            groups.len() - 1
        });
        let originals = &mut groups[index].1;
        if !originals.iter().any(|o| o == name) {
            originals.push(name.to_owned());
        }
    }
    groups
}

/// Second half of `get_font_uploads_for_names_by_variant`. `rows` are the
/// uploads whose `normalized_family_name` is one of the groups' keys, newest
/// first, as `(normalized_family_name, variant, value)` with `variant` from
/// [`super::font_upload_variant`]. Returns requested name -> variant -> the
/// newest matching value.
#[must_use]
pub fn match_uploads_by_variant<S, T, I>(font_names: &[S], rows: I) -> HashMap<String, HashMap<String, T>>
where
    S: AsRef<str>,
    T: Clone,
    I: IntoIterator<Item = (String, &'static str, T)>,
{
    let groups = upload_lookup_groups(font_names);
    let mut matched: HashMap<String, HashMap<String, T>> = HashMap::new();
    for (normalized_family, variant, value) in rows {
        if variant == "unsupported" {
            continue;
        }
        let Some((_, originals)) = groups.iter().find(|(n, _)| *n == normalized_family) else {
            continue;
        };
        for original in originals {
            matched.entry(original.clone()).or_default().entry(variant.to_owned()).or_insert_with(|| value.clone());
        }
    }
    matched
}

/// Validate and scan an uploaded PPTX (everything in the handler before the
/// uploaded-font lookup). Call [`check_upload_filename`] (and
/// [`check_upload_size`] with any declared size) first, as upstream does.
pub fn analyze_pptx(bytes: &[u8]) -> Result<PptxFontAnalysis, FontCheckError> {
    check_upload_size(bytes.len() as u64)?;
    let mut archive = validate_pptx_package(bytes)?;
    let font_variants = extract_used_font_variants(&mut archive);
    let (available, unavailable) = available_and_unavailable_fonts(&mut archive, &font_variants);
    let font_variants = font_variants
        .into_iter()
        .map(|(name, bits)| (name, VARIANT_BITS.iter().filter(|(b, _)| bits & b != 0).map(|(_, v)| *v).collect()))
        .collect();
    Ok(PptxFontAnalysis { font_variants, available, unavailable })
}

/// The `FontCheckResponse` JSON. `uploaded` is the result of the
/// uploaded-font lookup for [`PptxFontAnalysis::upload_lookup_names`]:
/// requested name -> variant -> the upload's public URL
/// (`get_font_upload_url`).
#[must_use]
#[allow(clippy::implicit_hasher)]
pub fn check_response(analysis: &PptxFontAnalysis, uploaded: &HashMap<String, HashMap<String, String>>) -> Value {
    let originals = analysis.original_names();
    let original_for =
        |name: &str, variant: &'static str| originals.get(&(normalize_font_family_name(name), variant)).copied();
    let mut available: Vec<Value> = Vec::new();
    for font in &analysis.available {
        for variant in normalize_font_variants(font.variants.iter().copied()) {
            available.push(font_info_entry(
                &font.name,
                font.url.as_deref(),
                variant,
                original_for(&font.name, variant),
            ));
        }
    }
    let mut unavailable: Vec<Value> = Vec::new();
    for font in &analysis.unavailable {
        let uploads = uploaded.get(&font.name);
        for variant in normalize_font_variants(font.variants.iter().copied()) {
            let original = original_for(&font.name, variant);
            match uploads.and_then(|u| u.get(variant)) {
                Some(url) => available.push(font_info_entry(&font.name, Some(url), variant, original)),
                None => unavailable.push(font_info_entry(&font.name, font.url.as_deref(), variant, original)),
            }
        }
    }
    json!({ "available_fonts": available, "unavailable_fonts": unavailable })
}

/// `_font_info_entry` as `FontInfo` JSON.
fn font_info_entry(font_name: &str, url: Option<&str>, variant: &'static str, original_name: Option<&str>) -> Value {
    let normalized = normalize_font_family_name(font_name);
    let family_name = if normalized.is_empty() { font_name } else { normalized.as_str() };
    let original_name = original_name.filter(|o| !o.is_empty()).unwrap_or(font_name);
    json!({
        "name": font_variant_display_name(family_name, variant),
        "url": url,
        "original_name": original_name,
        "family_name": family_name,
        "variant": variant,
        "variants": [variant],
    })
}

type Archive<'a> = ZipArchive<Cursor<&'a [u8]>>;

/// `_validate_pptx_package`: a readable zip whose members all pass their
/// CRC, with `[Content_Types].xml`, `ppt/presentation.xml` and a slide.
fn validate_pptx_package(bytes: &[u8]) -> Result<Archive<'_>, FontCheckError> {
    const INVALID: FontCheckError = FontCheckError { status: 400, detail: INVALID_PPTX_UPLOAD_ERROR };
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| INVALID)?;
    let mut has_content_types = false;
    let mut has_presentation = false;
    let mut has_slide = false;
    for index in 0..archive.len() {
        let mut member = archive.by_index(index).map_err(|_| INVALID)?;
        std::io::copy(&mut member, &mut std::io::sink()).map_err(|_| INVALID)?;
        let name = member.name();
        has_content_types |= name == "[Content_Types].xml";
        has_presentation |= name == "ppt/presentation.xml";
        has_slide |= name.starts_with("ppt/slides/slide") && name.ends_with(".xml");
    }
    if has_content_types && has_presentation && has_slide { Ok(archive) } else { Err(INVALID) }
}

const VARIANT_BITS: [(u8, &str); 4] = [(1, "regular"), (2, "bold"), (4, "italic"), (8, "bold_italic")];

fn variant_bit(variant: &str) -> u8 {
    VARIANT_BITS.iter().find(|(_, v)| *v == variant).map_or(0, |(b, _)| *b)
}

/// Font name -> variant bit set, in insertion order (a Python dict of sets).
#[derive(Default)]
struct FontVariants(Vec<(String, u8)>);

impl FontVariants {
    fn add(&mut self, name: &str, bits: u8) {
        if let Some(entry) = self.0.iter_mut().find(|(n, _)| n == name) {
            entry.1 |= bits;
        } else {
            self.0.push((name.to_owned(), bits));
        }
    }

    fn merge(&mut self, other: FontVariants) {
        for (name, bits) in other.0 {
            self.add(&name, bits);
        }
    }
}

#[derive(Default)]
struct ThemeFonts {
    major: Option<String>,
    minor: Option<String>,
}

fn read_bytes(archive: &mut Archive<'_>, path: &str) -> Option<Vec<u8>> {
    let mut file = archive.by_name(path).ok()?;
    let mut data = Vec::with_capacity(usize::try_from(file.size()).unwrap_or(0).min(64 << 20));
    file.read_to_end(&mut data).ok()?;
    Some(data)
}

/// `_read_zip_xml`.
fn read_xml(archive: &mut Archive<'_>, path: &str) -> Option<Element> {
    xml::parse(&read_bytes(archive, path)?)
}

/// `os.path.normpath` for relative POSIX paths.
fn normpath(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    match (absolute, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
    }
}

fn dirname(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

/// `_get_relationships`: rel id -> (resolved path, type), in dict order.
fn relationships(archive: &mut Archive<'_>, path: &str) -> Vec<(String, String, String)> {
    let dir = dirname(path);
    let file = path.rsplit('/').next().unwrap_or(path);
    let rels_path = if dir.is_empty() { format!("_rels/{file}.rels") } else { format!("{dir}/_rels/{file}.rels") };
    let Some(root) = read_xml(archive, &rels_path) else {
        return Vec::new();
    };
    let mut rels: Vec<(String, String, String)> = Vec::new();
    for rel in root.findall(Ns::Rel, "Relationship") {
        let (Some(id), Some(kind), Some(target)) = (rel.get("Id"), rel.get("Type"), rel.get("Target")) else {
            continue;
        };
        if id.is_empty() || kind.is_empty() || target.is_empty() {
            continue;
        }
        let resolved = if let Some(stripped) = target.strip_prefix('/') {
            stripped.to_owned()
        } else if dir.is_empty() {
            normpath(target)
        } else {
            normpath(&format!("{dir}/{target}"))
        };
        if let Some(existing) = rels.iter_mut().find(|(i, _, _)| i == id) {
            existing.1 = resolved;
            kind.clone_into(&mut existing.2);
        } else {
            rels.push((id.to_owned(), resolved, kind.to_owned()));
        }
    }
    rels
}

fn load_theme_fonts(archive: &mut Archive<'_>) -> ThemeFonts {
    if read_xml(archive, "ppt/presentation.xml").is_none() {
        return ThemeFonts::default();
    }
    let rels = relationships(archive, "ppt/presentation.xml");
    let theme_path = rels
        .into_iter()
        .find(|(_, _, kind)| kind.contains("theme"))
        .map_or_else(|| "ppt/theme/theme1.xml".to_owned(), |(_, path, _)| path);
    let Some(theme) = read_xml(archive, &theme_path) else {
        return ThemeFonts::default();
    };
    let Some(scheme) = theme.find_descendant(Ns::A, "fontScheme") else {
        return ThemeFonts::default();
    };
    let typeface = |group: &str| {
        scheme
            .find(Ns::A, group)
            .and_then(|g| g.find(Ns::A, "latin"))
            .and_then(|l| l.get("typeface"))
            .filter(|t| !t.is_empty())
            .map(|t| py_strip(t).to_owned())
    };
    ThemeFonts { major: typeface("majorFont"), minor: typeface("minorFont") }
}

/// `_get_slide_paths`; `Err` mirrors the `int()` failure that makes upstream
/// return no fonts at all.
fn slide_paths(archive: &mut Archive<'_>) -> Result<Vec<String>, ()> {
    let presentation = read_xml(archive, "ppt/presentation.xml");
    let rels = relationships(archive, "ppt/presentation.xml");
    let Some(presentation) = presentation else {
        let mut paths: Vec<(i64, String)> = Vec::new();
        for name in archive.file_names() {
            if name.starts_with("ppt/slides/slide") && name.ends_with(".xml") {
                let base = name.rsplit('/').next().unwrap_or(name);
                let number = py_int(&base.replace("slide", "").replace(".xml", "")).ok_or(())?;
                paths.push((number, name.to_owned()));
            }
        }
        paths.sort_by_key(|(n, _)| *n);
        return Ok(paths.into_iter().map(|(_, p)| p).collect());
    };
    let Some(list) = presentation.find(Ns::P, "sldIdLst") else {
        return Ok(Vec::new());
    };
    Ok(list
        .findall(Ns::P, "sldId")
        .filter_map(|slide| {
            let id = slide.get_ns(Ns::R, "id").unwrap_or("");
            rels.iter().find(|(i, _, kind)| i == id && kind.contains("slide")).map(|(_, path, _)| path.clone())
        })
        .collect())
}

/// Python `int(str)` for decimal strings (whitespace, sign, `_` separators).
fn py_int(value: &str) -> Option<i64> {
    let trimmed = py_strip(value);
    let (negative, digits) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    if digits.is_empty() || digits.starts_with('_') || digits.ends_with('_') || digits.contains("__") {
        return None;
    }
    let mut number: i64 = 0;
    for c in digits.chars().filter(|&c| c != '_') {
        number = number.checked_mul(10)?.checked_add(i64::from(c.to_digit(10)?))?;
    }
    Some(if negative { -number } else { number })
}

const THEME_FONT_REFERENCES: [&str; 6] = ["+mn-lt", "+mj-lt", "+mn-ea", "+mj-ea", "+mn-cs", "+mj-cs"];

/// `_resolve_theme_typeface`.
fn resolve_theme_typeface(typeface: Option<&str>, theme: &ThemeFonts) -> Option<String> {
    let cleaned = py_strip(typeface?);
    if cleaned.is_empty() {
        return None;
    }
    let themed = |font: &Option<String>| font.as_deref().map(py_strip).filter(|f| !f.is_empty()).map(str::to_owned);
    if cleaned.starts_with("+mj") {
        return themed(&theme.major);
    }
    if cleaned.starts_with("+mn") {
        return themed(&theme.minor);
    }
    Some(cleaned.to_owned())
}

/// `_extract_typefaces_from_text_style_node`.
fn typefaces(node: &Element, theme: &ThemeFonts) -> Vec<String> {
    let latin = node.find(Ns::A, "latin").and_then(|l| resolve_theme_typeface(l.get("typeface"), theme));
    let tags: &[&str] = if latin.as_deref().is_some_and(|l| !THEME_FONT_REFERENCES.contains(&l)) {
        &["latin"]
    } else {
        &["latin", "ea", "cs"]
    };
    let mut fonts: Vec<String> = Vec::new();
    for tag in tags {
        let Some(elem) = node.find(Ns::A, tag) else {
            continue;
        };
        let Some(resolved) = resolve_theme_typeface(elem.get("typeface"), theme) else {
            continue;
        };
        if THEME_FONT_REFERENCES.contains(&resolved.as_str()) || fonts.contains(&resolved) {
            continue;
        }
        fonts.push(resolved);
    }
    fonts
}

/// `_font_style_variant(font_name, r_pr, default_rprs)`.
fn font_style_variant(font_name: &str, r_pr: Option<&Element>, defaults: &[&Element]) -> &'static str {
    let nodes = || r_pr.into_iter().chain(defaults.iter().copied());
    let mut bold = nodes().find_map(|n| n.get("b")).is_some_and(is_truthy_ooxml_flag);
    let mut italic = nodes().find_map(|n| n.get("i")).is_some_and(is_truthy_ooxml_flag);
    if extract_weight_from_name(font_name) == Some("bold") {
        bold = true;
    }
    let compact = normalize_compact(font_name);
    if compact.contains("italic") || compact.contains("oblique") {
        italic = true;
    }
    variant_name(bold, italic)
}

/// `_font_style_variant(font_name, None, [])`: the variant a font name
/// alone implies.
#[must_use]
pub fn font_name_style_variant(font_name: &str) -> &'static str {
    font_style_variant(font_name, None, &[])
}

/// `_font_style_variant` over nodes given by their `(b, i)` attributes, in
/// lookup order.
#[must_use]
pub fn font_style_variant_from_flags(font_name: &str, nodes: &[(Option<&str>, Option<&str>)]) -> &'static str {
    let mut bold = nodes.iter().find_map(|(b, _)| *b).is_some_and(is_truthy_ooxml_flag);
    let mut italic = nodes.iter().find_map(|(_, i)| *i).is_some_and(is_truthy_ooxml_flag);
    if extract_weight_from_name(font_name) == Some("bold") {
        bold = true;
    }
    let compact = normalize_compact(font_name);
    if compact.contains("italic") || compact.contains("oblique") {
        italic = true;
    }
    variant_name(bold, italic)
}

/// What the template slide preview reads from a PPTX
/// (`extract_raw_fonts_and_embedded_details` and
/// `extract_used_font_variants_from_pptx`).
#[derive(Debug, Default)]
pub struct PptxPreviewScan {
    /// Font name -> variants, in discovery order (its keys are upstream's
    /// `raw_fonts`).
    pub font_variants: Vec<(String, Vec<&'static str>)>,
    /// Embedded `ppt/fonts/*.fntdata` parts (only read when the deck uses
    /// fonts): part name, bytes and `get_font_details`.
    pub embedded: Vec<(String, Vec<u8>, FontDetail)>,
}

/// `_validate_pptx_package` + the preview's font scan.
pub fn preview_scan(bytes: &[u8]) -> Result<PptxPreviewScan, FontCheckError> {
    let mut archive = validate_pptx_package(bytes)?;
    let font_variants: Vec<(String, Vec<&'static str>)> = extract_used_font_variants(&mut archive)
        .into_iter()
        .map(|(name, bits)| (name, VARIANT_BITS.iter().filter(|(b, _)| bits & b != 0).map(|(_, v)| *v).collect()))
        .collect();
    let mut embedded = Vec::new();
    if !font_variants.is_empty() {
        let names: Vec<String> = archive
            .file_names()
            .filter(|n| n.starts_with("ppt/fonts/") && n.ends_with(".fntdata"))
            .map(str::to_owned)
            .collect();
        for name in names {
            if let Some(data) = read_bytes(&mut archive, &name) {
                let detail = font_details_from_bytes(&name, &data);
                embedded.push((name, data, detail));
            }
        }
    }
    Ok(PptxPreviewScan { font_variants, embedded })
}

/// `(ph type, idx)` of a placeholder shape.
type PlaceholderKey = (String, Option<String>);
/// Per placeholder: paragraph level -> inherited `defRPr` nodes.
type PlaceholderStyles<'x> = HashMap<PlaceholderKey, HashMap<i64, Vec<&'x Element>>>;

fn placeholder_key(shape: &Element) -> Option<PlaceholderKey> {
    let ph = shape.find(Ns::P, "nvSpPr")?.find(Ns::P, "nvPr")?.find(Ns::P, "ph")?;
    let kind = ph.get("type").filter(|t| !t.is_empty()).unwrap_or("body");
    Some((kind.to_owned(), ph.get("idx").map(str::to_owned)))
}

fn is_hidden(shape: &Element) -> bool {
    let container = shape
        .find(Ns::P, "nvSpPr")
        .or_else(|| shape.find(Ns::P, "nvPicPr"))
        .or_else(|| shape.find(Ns::P, "nvGraphicFramePr"));
    container
        .and_then(|c| c.find(Ns::P, "cNvPr"))
        .and_then(|c| c.get("hidden"))
        .is_some_and(|h| h == "1" || h == "true")
}

fn level_def_rprs(lst_style: &Element) -> impl Iterator<Item = (i64, &Element)> {
    (1..10_i64).filter_map(move |level| {
        let lvl = lst_style.find(Ns::A, &format!("lvl{level}pPr"))?;
        Some((level - 1, lvl.find(Ns::A, "defRPr")?))
    })
}

/// `_build_placeholder_text_style_map`.
fn placeholder_text_styles<'x>(layout: Option<&'x Element>, master: Option<&'x Element>) -> PlaceholderStyles<'x> {
    let mut style_map: PlaceholderStyles<'x> = HashMap::new();
    let mut tx_defaults: HashMap<&str, HashMap<i64, &'x Element>> = HashMap::new();
    if let Some(tx_styles) = master.and_then(|m| m.find(Ns::P, "txStyles")) {
        for (tag, key) in [("titleStyle", "title"), ("bodyStyle", "body"), ("otherStyle", "other")] {
            let Some(style) = tx_styles.find(Ns::P, tag) else {
                continue;
            };
            let per_level: HashMap<i64, &Element> = level_def_rprs(style).collect();
            if !per_level.is_empty() {
                tx_defaults.insert(key, per_level);
            }
        }
    }
    let empty = HashMap::new();
    for root in [master, layout].into_iter().flatten() {
        let Some(tree) = root.find_descendant(Ns::P, "spTree") else {
            continue;
        };
        for child in tree.children.iter().filter(|c| &*c.local == "sp") {
            let Some(key) = placeholder_key(child) else {
                continue;
            };
            let style_key = match key.0.as_str() {
                "title" | "ctrTitle" => "title",
                "body" => "body",
                _ => "other",
            };
            let base = tx_defaults.get(style_key).unwrap_or(&empty);
            let lst_style = child.find(Ns::P, "txBody").and_then(|t| t.find(Ns::A, "lstStyle"));
            let mut per_level: HashMap<i64, Vec<&Element>> = HashMap::new();
            for level in 0..9 {
                let mut defaults: Vec<&Element> = Vec::new();
                if let Some(def) = lst_style
                    .and_then(|l| l.find(Ns::A, &format!("lvl{}pPr", level + 1)))
                    .and_then(|l| l.find(Ns::A, "defRPr"))
                {
                    defaults.push(def);
                }
                if let Some(def) = base.get(&level) {
                    defaults.push(def);
                }
                if !defaults.is_empty() {
                    per_level.insert(level, defaults);
                }
            }
            if !per_level.is_empty() {
                style_map.insert(key, per_level);
            }
        }
    }
    style_map
}

/// `_extract_effective_run_font_variants`.
fn run_font_variants(r_pr: Option<&Element>, defaults: &[&Element], theme: &ThemeFonts) -> FontVariants {
    let mut out = FontVariants::default();
    if let Some(r_pr) = r_pr {
        let direct = typefaces(r_pr, theme);
        if !direct.is_empty() {
            for font in direct {
                out.add(&font, variant_bit(font_style_variant(&font, Some(r_pr), defaults)));
            }
            return out;
        }
    }
    for default in defaults {
        let inherited = typefaces(default, theme);
        if !inherited.is_empty() {
            for font in inherited {
                out.add(&font, variant_bit(font_style_variant(&font, r_pr, &[default])));
            }
            return out;
        }
    }
    out
}

/// `_collect_fonts_from_text_body`.
fn text_body_fonts(
    tx_body: &Element,
    placeholder_styles: Option<&PlaceholderStyles<'_>>,
    key: Option<&PlaceholderKey>,
    theme: &ThemeFonts,
) -> FontVariants {
    let mut fonts = FontVariants::default();
    let local_styles: HashMap<i64, &Element> =
        tx_body.find(Ns::A, "lstStyle").map(|l| level_def_rprs(l).collect()).unwrap_or_default();
    for paragraph in tx_body.findall(Ns::A, "p") {
        let level = paragraph.find(Ns::A, "pPr").and_then(|p| p.get("lvl")).map_or(0, |l| py_int(l).unwrap_or(0));
        let mut defaults: Vec<&Element> = local_styles.get(&level).copied().into_iter().collect();
        if let (Some(styles), Some(key)) = (placeholder_styles, key) {
            let style_map =
                styles.get(key).or_else(|| if key.0.is_empty() { None } else { styles.get(&(key.0.clone(), None)) });
            if let Some(map) = style_map.filter(|m| !m.is_empty())
                && let Some(inherited) = map.get(&level)
            {
                defaults.extend(inherited.iter().copied());
            }
        }
        for run in &paragraph.children {
            if !(run.is(Ns::A, "r") || run.is(Ns::A, "fld")) {
                continue;
            }
            if !run.find(Ns::A, "t").is_some_and(|t| t.has_text) {
                continue;
            }
            fonts.merge(run_font_variants(run.find(Ns::A, "rPr"), &defaults, theme));
        }
    }
    fonts
}

fn shape_nodes<'x>(parent: &'x Element, out: &mut Vec<&'x Element>) {
    for child in &parent.children {
        match &*child.local {
            "grpSp" => shape_nodes(child, out),
            "sp" | "graphicFrame" => out.push(child),
            _ => {}
        }
    }
}

/// `_collect_fonts_from_shape_tree`.
fn shape_tree_fonts(
    tree: &Element,
    theme: &ThemeFonts,
    skip_placeholders: bool,
    placeholder_styles: Option<&PlaceholderStyles<'_>>,
) -> FontVariants {
    let mut fonts = FontVariants::default();
    let mut shapes = Vec::new();
    shape_nodes(tree, &mut shapes);
    for shape in shapes {
        if is_hidden(shape) {
            continue;
        }
        if &*shape.local == "sp" {
            let key = placeholder_key(shape);
            if skip_placeholders && key.is_some() {
                continue;
            }
            let Some(tx_body) = shape.find(Ns::P, "txBody") else {
                continue;
            };
            fonts.merge(text_body_fonts(tx_body, placeholder_styles, key.as_ref(), theme));
            continue;
        }
        let mut bodies = Vec::new();
        shape.descendants(Ns::A, "txBody", &mut bodies);
        for tx_body in bodies {
            fonts.merge(text_body_fonts(tx_body, None, None, theme));
        }
    }
    fonts
}

/// `_extract_fonts_from_xml_root` (chart parts).
fn xml_root_fonts(root: &Element, theme: &ThemeFonts) -> Vec<String> {
    let mut fonts: Vec<String> = Vec::new();
    for tag in ["rPr", "defRPr", "endParaRPr"] {
        let mut nodes = Vec::new();
        root.descendants(Ns::A, tag, &mut nodes);
        for node in nodes {
            for font in typefaces(node, theme) {
                if !fonts.contains(&font) {
                    fonts.push(font);
                }
            }
        }
    }
    // Upstream returns a set (arbitrary order); sorting keeps this stable.
    fonts.sort();
    fonts
}

/// `extract_used_font_variants_from_pptx` (font name -> variant bits).
fn extract_used_font_variants(archive: &mut Archive<'_>) -> Vec<(String, u8)> {
    let theme = load_theme_fonts(archive);
    let mut raw = FontVariants::default();
    let Ok(slides) = slide_paths(archive) else {
        return Vec::new();
    };
    for slide_path in slides {
        let Some(slide) = read_xml(archive, &slide_path) else {
            continue;
        };
        let slide_rels = relationships(archive, &slide_path);
        let layout_path =
            slide_rels.into_iter().find(|(_, _, kind)| kind.contains("slideLayout")).map(|(_, path, _)| path);
        let layout = layout_path.as_deref().and_then(|p| read_xml(archive, p));
        let layout_rels = layout_path.as_deref().map(|p| relationships(archive, p)).unwrap_or_default();
        let master_path =
            layout_rels.into_iter().find(|(_, _, kind)| kind.contains("slideMaster")).map(|(_, path, _)| path);
        let master = master_path.as_deref().and_then(|p| read_xml(archive, p));
        let styles = placeholder_text_styles(layout.as_ref(), master.as_ref());

        for part in [master.as_ref(), layout.as_ref()].into_iter().flatten() {
            if let Some(tree) = part.find_descendant(Ns::P, "spTree") {
                raw.merge(shape_tree_fonts(tree, &theme, true, None));
            }
        }
        if let Some(tree) = slide.find_descendant(Ns::P, "spTree") {
            raw.merge(shape_tree_fonts(tree, &theme, false, Some(&styles)));
        }
    }
    let chart_names: Vec<String> = archive
        .file_names()
        .filter(|n| n.starts_with("ppt/charts/") && n.ends_with(".xml"))
        .map(str::to_owned)
        .collect();
    for name in chart_names {
        let Some(chart) = read_xml(archive, &name) else {
            continue;
        };
        for font in xml_root_fonts(&chart, &theme) {
            raw.add(&font, variant_bit("regular"));
        }
    }
    raw.0
}

/// `get_font_details` for every embedded `ppt/fonts/*.fntdata`.
fn embedded_font_details(archive: &mut Archive<'_>) -> Vec<FontDetail> {
    let names: Vec<String> = archive
        .file_names()
        .filter(|n| n.starts_with("ppt/fonts/") && n.ends_with(".fntdata"))
        .map(str::to_owned)
        .collect();
    names
        .into_iter()
        .filter_map(|name| read_bytes(archive, &name).map(|data| font_details_from_bytes(&name, &data)))
        .collect()
}

fn bits_to_variants(bits: u8) -> Vec<&'static str> {
    normalize_font_variants(VARIANT_BITS.iter().filter(|(b, _)| bits & b != 0).map(|(_, v)| *v))
}

/// `get_available_and_unavailable_fonts_for_pptx`.
fn available_and_unavailable_fonts(
    archive: &mut Archive<'_>,
    font_variants: &[(String, u8)],
) -> (Vec<FontAvailability>, Vec<FontAvailability>) {
    if font_variants.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let embedded = embedded_font_details(archive);

    let mut requested: Vec<(String, &'static str)> = Vec::new();
    for (name, bits) in font_variants {
        let normalized = normalize_font_family_name(name);
        if normalized.is_empty() {
            continue;
        }
        for variant in bits_to_variants(*bits) {
            if !requested.iter().any(|(n, v)| *n == normalized && *v == variant) {
                requested.push((normalized.clone(), variant));
            }
        }
    }

    // (normalized, variant) -> original font name; later names overwrite.
    let mut found: Vec<((String, &'static str), String)> = Vec::new();
    for (name, bits) in font_variants {
        if matching_font_detail_index(name, &embedded).is_none() {
            continue;
        }
        let normalized = normalize_font_family_name(name);
        if normalized.is_empty() {
            continue;
        }
        for variant in bits_to_variants(*bits) {
            let key = (normalized.clone(), variant);
            if let Some(entry) = found.iter_mut().find(|(k, _)| *k == key) {
                entry.1.clone_from(name);
            } else {
                found.push((key, name.clone()));
            }
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));

    let mut to_check: Vec<(String, u8)> = Vec::new();
    for (normalized, variant) in requested {
        if found.iter().any(|((n, v), _)| *n == normalized && *v == variant) {
            continue;
        }
        if let Some(entry) = to_check.iter_mut().find(|(n, _)| *n == normalized) {
            entry.1 |= variant_bit(variant);
        } else {
            to_check.push((normalized, variant_bit(variant)));
        }
    }
    to_check.sort_by(|a, b| a.0.cmp(&b.0));

    let mut available: Vec<FontAvailability> = found
        .into_iter()
        .map(|((_, variant), name)| FontAvailability {
            name,
            url: Some(EMBEDDED_FONT_PLACEHOLDER_URL.to_owned()),
            variants: vec![variant],
        })
        .collect();
    let mut unavailable = Vec::new();
    for (font, bits) in to_check {
        let variants = bits_to_variants(bits);
        match resolve_font_asset_url(&font) {
            Some(url) => available.push(FontAvailability { name: font, url: Some(url.to_owned()), variants }),
            None => unavailable.push(FontAvailability { name: font, url: None, variants }),
        }
    }
    (available, unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_helpers() {
        assert_eq!(normpath("ppt/slides/../slideLayouts/slideLayout1.xml"), "ppt/slideLayouts/slideLayout1.xml");
        assert_eq!(normpath("ppt/../../x.xml"), "../x.xml");
        assert_eq!(py_int(" 1_0 "), Some(10));
        assert_eq!(py_int("x"), None);
    }

    #[test]
    fn upload_matching() {
        let names = ["Parity Display", "Parity Display Bold"];
        let groups = upload_lookup_groups(&names);
        assert_eq!(
            groups,
            vec![("Parity Display".to_owned(), vec!["Parity Display".to_owned(), "Parity Display Bold".to_owned()])]
        );
        let rows = vec![
            ("Parity Display".to_owned(), "regular", "/new.ttf"),
            ("Parity Display".to_owned(), "regular", "/old.ttf"),
            ("Parity Display".to_owned(), "unsupported", "/x.ttf"),
        ];
        let matched = match_uploads_by_variant(&names, rows);
        assert_eq!(matched["Parity Display Bold"]["regular"], "/new.ttf");
        assert_eq!(matched.len(), 2);
    }

    #[test]
    fn rejects_bad_uploads() {
        assert_eq!(check_upload_filename("deck.PPTX"), Ok(()));
        assert_eq!(
            check_upload_filename("deck.ppt"),
            Err(FontCheckError { status: 400, detail: INVALID_FILE_TYPE_ERROR })
        );
        assert_eq!(
            check_upload_size(MAX_FONT_CHECK_UPLOAD_SIZE_BYTES),
            Err(FontCheckError { status: 413, detail: FONT_CHECK_UPLOAD_SIZE_ERROR })
        );
        assert_eq!(
            analyze_pptx(b"not a zip").map(|_| ()),
            Err(FontCheckError { status: 400, detail: INVALID_PPTX_UPLOAD_ERROR })
        );
    }
}
