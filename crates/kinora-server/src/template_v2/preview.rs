//! `templates/fonts_and_slides_preview.py` (`upload_fonts_and_preview_handler`
//! and what it calls): replace fonts in an uploaded PPTX, render one PNG per
//! slide through the export runtime and persist both under
//! `uploads/template-previews/<session>/`.

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::map_unwrap_or, clippy::assigning_clones)]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use base64::Engine as _;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::export_task::{self, TempDir};
use super::pptx_edit;
use crate::auth::principal::Owner;
use crate::error::ApiError;
use crate::font_uploads::{self, FontUpload};
use crate::fonts::{self, FontDetail};
use crate::py::{py_casefold, py_strip};
use crate::state::AppState;

type Res<T> = Result<T, ApiError>;

pub const MAX_TEMPLATE_PREVIEW_SLIDES: usize = 50;
const PREVIEW_INLINE_FONT_MAX_BYTES: u64 = 1024 * 1024;
const MAX_FONT_UPLOAD_BYTES: usize = 10 * 1024 * 1024;
const PREVIEW_DEFAULT_FASTAPI_INTERNAL_URL: &str = "http://127.0.0.1:8000";

fn http(status: u16, detail: impl Into<String>) -> ApiError {
    ApiError::http(status, detail)
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    ApiError::Internal(anyhow::anyhow!("{e}"))
}

/// An uploaded file (`UploadFile`).
#[derive(Debug, Clone)]
pub struct Upload {
    pub filename: String,
    pub data: axum::body::Bytes,
}

/// The handler's form fields.
#[derive(Debug, Clone, Default)]
pub struct PreviewRequest {
    pub pptx: Option<Upload>,
    pub font_files: Vec<Upload>,
    pub original_font_names: Vec<String>,
    pub google_font_original_names: Vec<String>,
    pub google_font_replacement_names: Vec<String>,
    pub google_font_names: Vec<String>,
    pub google_font_urls: Vec<String>,
}

/// Insertion-ordered string map (a Python `dict[str, str]`).
#[derive(Debug, Clone, Default)]
pub struct StrMap(pub Vec<(String, String)>);

impl StrMap {
    pub fn set(&mut self, k: &str, v: &str) {
        if let Some(e) = self.0.iter_mut().find(|(key, _)| key == k) {
            v.clone_into(&mut e.1);
        } else {
            self.0.push((k.to_owned(), v.to_owned()));
        }
    }

    #[must_use]
    pub fn get(&self, k: &str) -> Option<&str> {
        self.0.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
    }

    #[must_use]
    pub fn contains(&self, k: &str) -> bool {
        self.get(k).is_some()
    }

    #[must_use]
    pub fn to_json(&self) -> Map<String, Value> {
        self.0.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect()
    }
}

type VariantMapping = HashMap<String, StrMap>;

fn variant_set(m: &mut VariantMapping, name: &str, variant: &str, value: &str) {
    m.entry(name.to_owned()).or_default().set(variant, value);
}

/// `_selected_google_font_maps`: (selected fonts, original -> replacement).
pub fn selected_google_font_maps(req: &PreviewRequest) -> Res<(StrMap, StrMap)> {
    let replacement_names = if req.google_font_replacement_names.is_empty() { &req.google_font_names } else { &req.google_font_replacement_names };
    let (n_orig, n_repl, n_urls) = (req.google_font_original_names.len(), replacement_names.len(), req.google_font_urls.len());
    if (n_repl > 0 && n_urls == 0) || (n_urls > 0 && n_repl == 0) {
        return Err(http(400, "Both Google font replacement names and URLs must be provided together"));
    }
    if n_repl != n_urls {
        return Err(http(400, "Number of Google font replacement names must match number of Google font URLs"));
    }
    if n_orig > 0 && n_orig != n_repl {
        return Err(http(400, "Number of Google font original names must match number of Google font replacements"));
    }
    let mut selected = StrMap::default();
    let mut replacements = StrMap::default();
    if n_orig > 0 {
        for ((o, r), u) in req.google_font_original_names.iter().zip(replacement_names).zip(&req.google_font_urls) {
            let (o, r, u) = (py_strip(o), py_strip(r), py_strip(u));
            if o.is_empty() || r.is_empty() || u.is_empty() {
                continue;
            }
            selected.set(r, u);
            replacements.set(o, r);
        }
        return Ok((selected, replacements));
    }
    for (r, u) in replacement_names.iter().zip(&req.google_font_urls) {
        let (r, u) = (py_strip(r), py_strip(u));
        if !r.is_empty() && !u.is_empty() {
            selected.set(r, u);
        }
    }
    Ok((selected, replacements))
}

/// The font-count checks of the synchronous handler.
pub fn check_font_counts(req: &PreviewRequest) -> Res<()> {
    let (files, names) = (req.font_files.len(), req.original_font_names.len());
    if (files > 0 && names == 0) || (names > 0 && files == 0) {
        return Err(http(400, "Both font_files and original_font_names must be provided together"));
    }
    if files != names {
        return Err(http(400, "Number of font files must match number of original font names"));
    }
    Ok(())
}

/// `_font_detail_variant`.
fn detail_variant(d: &FontDetail, filename: &str) -> &'static str {
    fonts::font_upload_variant(d.subfamily_name.as_deref(), d.full_name.as_deref(), d.postscript_name.as_deref(), Some(filename), d.weight_class.map(i64::from))
}

/// `_font_variant_family_name`.
fn variant_family_name(name: &str, variant: &str) -> String {
    if variant == "regular" { name.to_owned() } else { fonts::font_variant_display_name(name, variant) }
}

/// `_font_name_has_explicit_variant`.
fn has_explicit_variant(name: &str) -> bool {
    !name.is_empty() && fonts::normalize_font_family_name(name) != py_strip(name)
}

fn non_empty(v: Option<&String>) -> Option<&str> {
    v.map(String::as_str).filter(|s| !s.is_empty())
}

fn splitext_stem(name: &str) -> &str {
    font_uploads::split_name(name).0
}

fn basename(p: &str) -> &str {
    p.rsplit(crate::temp_files::is_path_syntax).next().unwrap_or(p)
}

/// `_actual_uploaded_font_name`.
fn actual_uploaded_font_name(d: &FontDetail, variant: &str, font_filename: &str) -> String {
    if variant == "regular"
        && let Some(f) = non_empty(d.family_name.as_ref())
    {
        let family = fonts::normalize_font_family_name(f);
        if !family.is_empty() {
            return family;
        }
    }
    if let Some(full) = non_empty(d.full_name.as_ref()) {
        return full.to_owned();
    }
    if let Some(f) = non_empty(d.family_name.as_ref()) {
        let family = fonts::normalize_font_family_name(f);
        return variant_family_name(if family.is_empty() { f } else { &family }, variant);
    }
    let filename_family = fonts::normalize_font_family_name(splitext_stem(basename(font_filename)));
    variant_family_name(if filename_family.is_empty() { font_filename } else { &filename_family }, variant)
}

/// `_direct_upload_replacement_font_name`.
fn direct_upload_replacement_font_name(original: &str, requested: &str, uploaded: &str, d: &FontDetail, font_filename: &str) -> String {
    let actual = actual_uploaded_font_name(d, uploaded, font_filename);
    let original_family = fonts::normalize_font_family_name(original);
    if original_family.is_empty() || !has_explicit_variant(original) || requested != uploaded {
        return actual;
    }
    let stem = splitext_stem(basename(font_filename)).to_owned();
    let candidates = [d.family_name.clone(), d.full_name.clone(), d.postscript_name.clone(), Some(stem)];
    for c in candidates {
        if fonts::normalize_font_family_name(c.as_deref().unwrap_or("")) == original_family {
            return variant_family_name(&original_family, requested);
        }
    }
    actual
}

/// `safe_font_filename`.
fn safe_font_filename(filename: &str) -> String {
    let name = basename(if filename.is_empty() { "font" } else { filename });
    name.replace('\\', "_")
}

fn read_details(path: &Path) -> FontDetail {
    fonts::font_details(path).unwrap_or_else(|e| FontDetail { file: path.to_string_lossy().into_owned(), error: Some(e.to_string()), ..FontDetail::default() })
}

/// `_build_modified_pptx_filename`.
fn modified_pptx_filename(original: &str) -> String {
    let safe = basename(py_strip(original));
    let (stem, ext) = font_uploads::split_name(safe);
    let cleaned = py_strip(stem);
    let lowered = py_casefold(cleaned);
    let mut base = cleaned.to_owned();
    for suffix in ["-modified", "_modified", " modified"] {
        if lowered.ends_with(suffix) {
            let cut = cleaned.chars().count() - suffix.chars().count();
            base = cleaned.chars().take(cut).collect::<String>().trim_end_matches([' ', '-', '_']).to_owned();
            break;
        }
    }
    let base = if !base.is_empty() {
        base
    } else if py_strip(stem).is_empty() {
        "presentation".to_owned()
    } else {
        py_strip(stem).to_owned()
    };
    format!("{base}-modified{}", if ext.is_empty() { ".pptx" } else { ext })
}

/// `os.path.relpath` between absolute normalized paths.
fn pathdiff(path: &Path, base: &Path) -> String {
    let p: Vec<_> = path.components().collect();
    let b: Vec<_> = base.components().collect();
    let common = p.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut parts: Vec<String> = std::iter::repeat_n("..".to_owned(), b.len() - common).collect();
    parts.extend(p[common..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned()));
    parts.join("/")
}

/// `_public_urls_for_local_paths`.
#[must_use]
pub fn public_url(state: &AppState, path: &Path) -> String {
    let abs = crate::temp_files::abspath(path);
    let root = crate::temp_files::abspath(&state.config.app_data_dir);
    crate::public_urls::asset_url(&format!("/app_data/{}", pathdiff(&abs, &root)))
}

/// The preview's result (`FontsUploadAndSlidesPreviewResponse`).
#[derive(Debug, Clone)]
pub struct PreviewResult {
    pub slide_image_urls: Vec<String>,
    pub modified_pptx_url: String,
    pub fonts: StrMap,
}

impl PreviewResult {
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "slide_image_urls": self.slide_image_urls,
            "pptx_url": self.modified_pptx_url,
            "modified_pptx_url": self.modified_pptx_url,
            "fonts": self.fonts.to_json(),
        })
    }
}

struct FixedFonts {
    raw_fonts: Vec<String>,
    embedded_urls: StrMap,
    font_mapping: StrMap,
    custom_font_files: Vec<(PathBuf, String)>,
    modified_pptx: PathBuf,
    font_paths_for_install: Vec<PathBuf>,
    font_upload_pairs: Vec<(PathBuf, PathBuf)>,
    font_variant_mapping: VariantMapping,
}

/// `upload_fonts_and_preview_handler` (fonts uploaded, slide images and
/// the PPTX persisted, at most [`MAX_TEMPLATE_PREVIEW_SLIDES`] slides).
pub async fn upload_fonts_and_preview(state: &AppState, owner: Owner, req: &PreviewRequest) -> Res<PreviewResult> {
    check_font_counts(req)?;
    let (selected_google, google_replacements) = selected_google_font_maps(req)?;
    let pptx = req.pptx.as_ref().ok_or_else(|| http(400, "Invalid file type. Expected PPTX file"))?;
    if !pptx.filename.to_lowercase().ends_with(".pptx") {
        return Err(http(400, "Invalid file type. Expected PPTX file"));
    }
    let slide_cap = MAX_TEMPLATE_PREVIEW_SLIDES;
    tracing::info!("[fonts-preview] Processing font upload and preview for {} fonts", req.font_files.len());
    let temp = TempDir::create(&std::env::temp_dir(), "tmp").map_err(internal)?;
    let temp_dir = temp.0.clone();
    let mut pptx_path = temp_dir.join("presentation.pptx");
    let mut pptx_bytes = pptx.data.to_vec();
    std::fs::write(&pptx_path, &pptx_bytes).map_err(internal)?;
    let invalid = || http(400, fonts::INVALID_PPTX_UPLOAD_ERROR);
    let bytes = pptx_bytes.clone();
    tokio::task::spawn_blocking(move || fonts::preview_scan(&bytes).map(|_| ())).await.map_err(internal)?.map_err(|_| invalid())?;
    let bytes = pptx_bytes.clone();
    let trimmed = tokio::task::spawn_blocking(move || pptx_edit::trim_pptx_to_max_slides(&bytes, slide_cap))
        .await
        .map_err(internal)?
        .map_err(|_| http(400, "Failed to prepare PPTX slide preview. The file may be corrupted or unsupported."))?;
    if let Some(t) = trimmed {
        pptx_path = temp_dir.join(format!("presentation-first-{slide_cap}.pptx"));
        std::fs::write(&pptx_path, &t).map_err(internal)?;
        pptx_bytes = t;
    }
    let bytes = pptx_bytes.clone();
    let scan = tokio::task::spawn_blocking(move || fonts::preview_scan(&bytes)).await.map_err(internal)?.map_err(|_| invalid())?;

    let session_id = uuid::Uuid::new_v4().hyphenated().to_string();
    let uploads = crate::app_data::owned_dir(&state.config.app_data_dir, "uploads", owner).map_err(internal)?;
    let session_dir = uploads.join("template-previews").join(&session_id);
    std::fs::create_dir_all(&session_dir).map_err(internal)?;

    let fixed = fix_fonts(state, req, &google_replacements, &temp_dir, &pptx_path, &pptx_bytes, &pptx.filename, &scan).await?;
    let mut replaced_names: Vec<String> = req.original_font_names.clone();
    replaced_names.extend(google_replacements.0.iter().map(|(k, _)| k.clone()));
    let mut fonts_map = build_upload_preview_font_urls(state, &fixed, &replaced_names);
    for (k, v) in &selected_google.0 {
        fonts_map.set(k, v);
    }

    let modified_bytes = std::fs::read(&fixed.modified_pptx).map_err(internal)?;
    let screenshots = render_pptx_slides_to_images(state, owner, &fixed.modified_pptx, &modified_bytes, &fixed.font_paths_for_install, slide_cap, &fonts_map).await?;
    if screenshots.is_empty() {
        return Err(http(500, "Failed to generate slide images"));
    }
    let mut slide_paths = Vec::new();
    for (i, png) in screenshots.iter().enumerate() {
        let dest = session_dir.join(format!("slide_{}.png", i + 1));
        std::fs::write(&dest, png).map_err(internal)?;
        export_task::finalize_permissions(&dest, false);
        slide_paths.push(dest);
    }
    let name = fixed.modified_pptx.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let pptx_dest = session_dir.join(name);
    std::fs::copy(&fixed.modified_pptx, &pptx_dest).map_err(internal)?;
    export_task::finalize_permissions(&pptx_dest, false);
    let result = PreviewResult {
        slide_image_urls: slide_paths.iter().map(|p| public_url(state, p)).collect(),
        modified_pptx_url: public_url(state, &pptx_dest),
        fonts: fonts_map,
    };
    tracing::info!("[fonts-preview] Upload and preview completed successfully with {} total fonts", result.fonts.0.len());
    drop(temp);
    Ok(result)
}

/// Where the part `name` of a deck is unpacked: always inside `dir`, as `ZipFile.extract` does it.
fn part_path(dir: &Path, name: &str) -> PathBuf {
    let parts = name.split(['/', '\\']).filter(|p| !matches!(*p, "" | "." | ".."));
    dir.join(parts.map(|p| p.replace(':', "_")).collect::<PathBuf>())
}

/// `upload_fonts_and_fix_fonts_in_pptx`.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn fix_fonts(
    state: &AppState,
    req: &PreviewRequest,
    google_replacements: &StrMap,
    temp_dir: &Path,
    pptx_path: &Path,
    pptx_bytes: &[u8],
    original_filename: &str,
    scan: &fonts::PptxPreviewScan,
) -> Res<FixedFonts> {
    let raw_fonts: Vec<String> = scan.font_variants.iter().map(|(n, _)| n.clone()).collect();
    // `extract_raw_fonts_and_embedded_details` extracts the parts to disk.
    let mut emb_details = Vec::new();
    let mut emb_paths = Vec::new();
    for (name, data, detail) in &scan.embedded {
        let path = part_path(temp_dir, name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(internal)?;
        }
        std::fs::write(&path, data).map_err(internal)?;
        emb_details.push(detail.clone());
        emb_paths.push(path);
    }
    let (mut embedded_urls, embedded_paths) = prepare_embedded_fonts(state, &raw_fonts, &emb_details, &emb_paths, temp_dir)?;

    // `_save_uploaded_fonts_to_temp`.
    let mut custom_font_files: Vec<(PathBuf, String)> = Vec::new();
    let mut font_mapping = StrMap::default();
    let mut variant_mapping = VariantMapping::new();
    for (i, (file, original)) in req.font_files.iter().zip(&req.original_font_names).enumerate() {
        let fallback = format!("font_{i}.ttf");
        let filename = safe_font_filename(if file.filename.is_empty() { &fallback } else { &file.filename });
        let font_path = temp_dir.join(&filename);
        if file.data.len() > MAX_FONT_UPLOAD_BYTES {
            return Err(http(413, "Font file exceeded max upload size of 10 MB"));
        }
        std::fs::write(&font_path, &file.data).map_err(internal)?;
        custom_font_files.push((font_path.clone(), original.clone()));
        let detail = read_details(&font_path);
        let uploaded_variant = detail_variant(&detail, &filename);
        let requested_variant = if has_explicit_variant(original) { fonts::font_name_style_variant(original) } else { uploaded_variant };
        let original_family = fonts::normalize_font_family_name(original);
        let actual = direct_upload_replacement_font_name(original, requested_variant, uploaded_variant, &detail, &filename);
        font_mapping.set(original, &actual);
        variant_set(&mut variant_mapping, original, requested_variant, &actual);
        if !original_family.is_empty() {
            variant_set(&mut variant_mapping, &original_family, requested_variant, &actual);
        }
        tracing::info!("[fonts-preview] Font mapping: {original} {requested_variant} -> {actual} ({filename})");
    }
    // `_add_google_font_replacements_to_mapping`.
    for (original, replacement) in &google_replacements.0 {
        let (original, replacement) = (py_strip(original), py_strip(replacement));
        if original.is_empty() || replacement.is_empty() || font_mapping.contains(original) {
            continue;
        }
        font_mapping.set(original, replacement);
        if has_explicit_variant(original) {
            let requested = fonts::font_name_style_variant(original);
            variant_set(&mut variant_mapping, original, requested, replacement);
            let family = fonts::normalize_font_family_name(original);
            if !family.is_empty() {
                variant_set(&mut variant_mapping, &family, requested, replacement);
            }
        }
    }

    let mut font_paths_for_install: Vec<PathBuf> = custom_font_files.iter().map(|(p, _)| p.clone()).collect();
    font_paths_for_install.extend(embedded_paths.0.iter().map(|(_, p)| PathBuf::from(p)));

    let variants_by_normalized = variants_by_normalized_name(scan);
    let explicit: Vec<&str> = req.original_font_names.iter().map(String::as_str).chain(google_replacements.0.iter().map(|(k, _)| k.as_str())).collect();
    let explicit_set: HashSet<&str> = explicit.iter().copied().filter(|n| !n.is_empty()).collect();
    let explicitly_replaced: HashSet<String> = explicit.iter().map(|n| fonts::normalize_font_family_name(n)).collect();
    let embedded_replaced: HashSet<&str> = embedded_paths.0.iter().map(|(k, _)| k.as_str()).collect();
    let normalized_embedded: HashSet<String> = embedded_replaced.iter().map(|n| fonts::normalize_font_family_name(n)).collect();
    let candidates: Vec<String> = raw_fonts
        .iter()
        .filter(|f| {
            let n = fonts::normalize_font_family_name(f);
            !explicit_set.contains(f.as_str()) && !explicitly_replaced.contains(&n) && !embedded_replaced.contains(f.as_str()) && !normalized_embedded.contains(&n)
        })
        .cloned()
        .collect();
    let uploaded = uploads_by_variant(state, &candidates).await?;
    if !uploaded.is_empty() {
        // `download_font_uploads` for the distinct matched uploads.
        let app_data = &state.config.app_data_dir;
        let mut downloaded: HashMap<uuid::Uuid, PathBuf> = HashMap::new();
        for (_, variants) in &uploaded {
            for (_, f) in variants {
                if downloaded.contains_key(&f.id) {
                    continue;
                }
                let src = f.file(app_data);
                if !src.is_file() {
                    continue;
                }
                let ext = font_uploads::split_name(&src.file_name().unwrap_or_default().to_string_lossy()).1.to_owned();
                let dest = temp_dir.join(format!("{}{ext}", f.id.hyphenated()));
                std::fs::copy(&src, &dest).map_err(internal)?;
                downloaded.insert(f.id, dest);
            }
        }
        let mut appended: HashSet<PathBuf> = HashSet::new();
        for original in &candidates {
            let required = variants_for(original, &variants_by_normalized);
            let empty = Vec::new();
            let uploaded_variants = uploaded.iter().find(|(n, _)| n == original).map_or(&empty, |(_, v)| v);
            let matched: Vec<&FontUpload> = required.iter().filter_map(|r| uploaded_variants.iter().find(|(v, _)| v == r).map(|(_, f)| f)).collect();
            if matched.is_empty() {
                continue;
            }
            for f in &matched {
                if let Some(p) = downloaded.get(&f.id)
                    && appended.insert(p.clone())
                {
                    font_paths_for_install.push(p.clone());
                }
            }
            if matched.len() != required.len() {
                continue;
            }
            let normalized_original = fonts::normalize_font_family_name(original);
            let family = if normalized_original.is_empty() { original.clone() } else { normalized_original.clone() };
            let mut replacement_names = StrMap::default();
            for (variant, f) in uploaded_variants {
                if !required.contains(&variant.as_str()) {
                    continue;
                }
                let name = variant_family_name(&family, variant);
                replacement_names.set(variant, &name);
                embedded_urls.set(&name, &font_uploads::path_to_url(&f.file(app_data), app_data));
            }
            for (v, n) in &replacement_names.0 {
                variant_set(&mut variant_mapping, original, v, n);
                if !normalized_original.is_empty() {
                    variant_set(&mut variant_mapping, &normalized_original, v, n);
                }
            }
            let actual = replacement_names.get("regular").map(str::to_owned).or_else(|| replacement_names.0.first().map(|(_, n)| n.clone())).unwrap_or_default();
            font_mapping.set(original, &actual);
        }
    }

    let modified_name = modified_pptx_filename(original_filename);
    let mut modified_pptx = temp_dir.join(&modified_name);
    if font_mapping.0.is_empty() {
        modified_pptx = pptx_path.to_path_buf();
    } else {
        let mapping = font_mapping.0.clone();
        let variants: HashMap<String, HashMap<String, String>> = variant_mapping.iter().map(|(k, v)| (k.clone(), v.0.iter().cloned().collect())).collect();
        let bytes = pptx_bytes.to_vec();
        let out = tokio::task::spawn_blocking(move || pptx_edit::replace_fonts_in_pptx(&bytes, &mapping, &variants)).await.map_err(internal)?.map_err(internal)?;
        std::fs::write(&modified_pptx, out).map_err(internal)?;
    }

    // `persist_font_file` for every uploaded replacement font.
    let mut font_upload_pairs = Vec::new();
    for (font_path, _) in &custom_font_files {
        let persisted = persist_font_file(state, font_path).await?;
        font_upload_pairs.push((persisted, font_path.clone()));
    }
    Ok(FixedFonts {
        raw_fonts,
        embedded_urls,
        font_mapping,
        custom_font_files,
        modified_pptx,
        font_paths_for_install,
        font_upload_pairs,
        font_variant_mapping: variant_mapping,
    })
}

/// `_font_variants_by_normalized_name`.
fn variants_by_normalized_name(scan: &fonts::PptxPreviewScan) -> HashMap<String, Vec<&'static str>> {
    let mut out: HashMap<String, Vec<&'static str>> = HashMap::new();
    for (name, variants) in &scan.font_variants {
        let n = fonts::normalize_font_family_name(name);
        if !n.is_empty() {
            let e = out.entry(n).or_default();
            for v in variants {
                if !e.contains(v) {
                    e.push(v);
                }
            }
        }
    }
    out
}

/// `_variants_for_font_name`.
fn variants_for(name: &str, by_normalized: &HashMap<String, Vec<&'static str>>) -> Vec<&'static str> {
    fonts::normalize_font_variants(by_normalized.get(&fonts::normalize_font_family_name(name)).into_iter().flatten().copied())
}

/// Matched uploads per requested name, as `(variant, newest upload)` in
/// first-seen order.
type UploadsByVariant = Vec<(String, Vec<(String, FontUpload)>)>;

/// `get_font_uploads_for_names_by_variant`, keeping upstream's dict order.
async fn uploads_by_variant(state: &AppState, names: &[String]) -> Res<UploadsByVariant> {
    font_uploads::backfill(&state.db, &state.config.app_data_dir).await.map_err(ApiError::Internal)?;
    let groups = fonts::upload_lookup_groups(names);
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let families: Vec<String> = groups.iter().map(|(n, _)| n.clone()).collect();
    let rows = font_uploads::by_families(&state.db, &families).await?;
    let mut matched: UploadsByVariant = Vec::new();
    for f in rows {
        let variant = fonts::font_upload_variant(f.subfamily_name.as_deref(), f.full_name.as_deref(), f.postscript_name.as_deref(), Some(&f.filename), f.weight_class);
        if variant == "unsupported" {
            continue;
        }
        let Some((_, originals)) = groups.iter().find(|(n, _)| *n == f.normalized_family_name) else { continue };
        for original in originals {
            let i = matched.iter().position(|(n, _)| n == original).unwrap_or_else(|| {
                matched.push((original.clone(), Vec::new()));
                matched.len() - 1
            });
            if !matched[i].1.iter().any(|(v, _)| v == variant) {
                matched[i].1.push((variant.to_owned(), f.clone()));
            }
        }
    }
    Ok(matched)
}

/// `persist_font_file(src, basename(src))`: the persisted file's path.
async fn persist_font_file(state: &AppState, src: &Path) -> Res<PathBuf> {
    let source_filename = safe_font_filename(&src.file_name().unwrap_or_default().to_string_lossy());
    let (stem, ext) = font_uploads::split_name(&source_filename);
    let ext = ext.to_lowercase();
    if !font_uploads::ALLOWED_EXTENSIONS.contains(&ext.as_str()) {
        return Err(http(400, format!("Invalid font file type for '{source_filename}'")));
    }
    let size = std::fs::metadata(src).map_err(internal)?.len();
    if size > MAX_FONT_UPLOAD_BYTES as u64 {
        return Err(http(413, "Font file exceeded max upload size of 10 MB"));
    }
    let app_data = &state.config.app_data_dir;
    let dir = font_uploads::fonts_dir(app_data).map_err(internal)?;
    let unique = format!("{stem}_{}{ext}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let dest = dir.join(&unique);
    std::fs::copy(src, &dest).map_err(internal)?;
    let row = match font_uploads::build_from_path(&dest, Some(&unique)) {
        Ok(r) => r,
        Err(detail) => {
            let _ = std::fs::remove_file(&dest);
            return Err(http(400, detail));
        }
    };
    if let Err(e) = font_uploads::insert(&state.db, &row).await {
        let _ = std::fs::remove_file(&dest);
        return Err(e.into());
    }
    Ok(dest)
}

/// `_prepare_embedded_fonts`: (font name -> public URL, font name ->
/// converted path).
fn prepare_embedded_fonts(state: &AppState, raw_fonts: &[String], details: &[FontDetail], paths: &[PathBuf], temp_dir: &Path) -> Res<(StrMap, StrMap)> {
    let mut urls = StrMap::default();
    let mut converted_paths = StrMap::default();
    if raw_fonts.is_empty() || details.is_empty() {
        return Ok((urls, converted_paths));
    }
    let random_id = uuid::Uuid::new_v4().hyphenated().to_string();
    for font_name in raw_fonts {
        let Some(index) = fonts::matching_font_detail_index(font_name, details).filter(|i| *i < paths.len()) else { continue };
        let (detail, path) = (&details[index], &paths[index]);
        // `convert_eot_to_ttf`.
        let data = std::fs::read(path).map_err(internal)?;
        let font = fonts::extract_font_from_eot(&data).map_err(internal)?.to_vec();
        let ext = if font.starts_with(b"OTTO") {
            ".otf"
        } else if font.starts_with(b"ttcf") {
            ".ttc"
        } else {
            ".ttf"
        };
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let converted = temp_dir.join(format!("{stem}{ext}"));
        std::fs::write(&converted, &font).map_err(internal)?;
        let base = non_empty(detail.full_name.as_ref()).or(non_empty(detail.family_name.as_ref())).unwrap_or(font_name);
        let dir = state.config.app_data_dir.join("fonts").join("embedded").join(&random_id);
        std::fs::create_dir_all(&dir).map_err(internal)?;
        let dest = dir.join(format!("{}{ext}", base.replace(crate::temp_files::is_path_syntax, "_")));
        std::fs::copy(&converted, &dest).map_err(internal)?;
        urls.set(font_name, &public_url(state, &dest));
        converted_paths.set(font_name, &converted.to_string_lossy());
    }
    Ok((urls, converted_paths))
}

/// `_build_upload_preview_font_urls`.
fn build_upload_preview_font_urls(state: &AppState, fixed: &FixedFonts, original_font_names: &[String]) -> StrMap {
    let mut out = StrMap::default();
    for (name, url) in &fixed.embedded_urls.0 {
        let actual = fixed.font_mapping.get(name).unwrap_or(name);
        out.set(actual, url);
    }
    for ((persisted, _), (font_path, original)) in fixed.font_upload_pairs.iter().zip(&fixed.custom_font_files) {
        let url = public_url(state, persisted);
        let detail = read_details(font_path);
        let variant = detail_variant(&detail, &font_path.file_name().unwrap_or_default().to_string_lossy());
        let actual = fixed
            .font_variant_mapping
            .get(original)
            .and_then(|m| m.get(variant))
            .filter(|s| !s.is_empty())
            .or_else(|| fixed.font_mapping.get(original).filter(|s| !s.is_empty()))
            .map(str::to_owned)
            .or_else(|| non_empty(detail.full_name.as_ref()).map(str::to_owned))
            .or_else(|| non_empty(detail.family_name.as_ref()).map(str::to_owned))
            .unwrap_or_else(|| original.clone());
        out.set(&actual, &url);
    }
    let mut replaced: HashSet<String> = original_font_names.iter().map(|n| fonts::normalize_font_family_name(n)).collect();
    replaced.extend(fixed.font_mapping.0.iter().map(|(k, _)| k.clone()));
    replaced.extend(fixed.embedded_urls.0.iter().map(|(k, _)| k.clone()));
    let mut to_check: Vec<String> = fixed.raw_fonts.iter().filter(|f| !replaced.contains(*f)).map(|f| fonts::normalize_font_family_name(f)).filter(|f| !f.is_empty()).collect();
    to_check.sort();
    to_check.dedup();
    for font in to_check {
        if let Some(url) = fonts::resolve_font_asset_url(&font) {
            out.set(&font, url);
        }
    }
    out
}

// ---------------------------------------------------------------- render

/// `(normalized family, weight or None, style)`.
type FaceKey = (String, Option<i64>, &'static str);

/// `_normalized_css_font_family`.
fn normalized_css_family(v: &str) -> String {
    py_casefold(&v.replace('_', " ").split_whitespace().collect::<Vec<_>>().join(" "))
}

fn css_string(v: &str) -> String {
    v.replace('\\', "\\\\").replace('"', "\\\"")
}

fn css_url_value(v: &str) -> String {
    css_string(v).replace('\n', "")
}

fn weight_for_css(d: &FontDetail, variant: &str) -> i64 {
    d.weight_class.map_or(if variant.contains("bold") { 700 } else { 400 }, i64::from)
}

fn style_for_css(variant: &str) -> &'static str {
    if variant.contains("italic") { "italic" } else { "normal" }
}

/// `_preview_fastapi_internal_base_url`.
fn internal_base_url(state: &AppState) -> String {
    let configured = std::env::var("FAST_API_INTERNAL_URL").unwrap_or_default();
    let configured = configured.trim().trim_end_matches('/');
    if !configured.is_empty() {
        return configured.to_owned();
    }
    // Upstream defaults to the FastAPI process; here this server serves
    // `/app_data` itself.
    if state.config.listen.is_empty() { PREVIEW_DEFAULT_FASTAPI_INTERNAL_URL.to_owned() } else { format!("http://{}", state.config.listen) }
}

const QUOTE_SAFE: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'/').remove(b'_').remove(b'.').remove(b'-').remove(b'~');

fn app_data_http_url(state: &AppState, relative: &str) -> String {
    let quoted = percent_encoding::utf8_percent_encode(relative.trim_start_matches('/'), QUOTE_SAFE).to_string();
    format!("{}/app_data/{quoted}", internal_base_url(state))
}

/// `_preview_app_data_font_relative_path`.
fn app_data_font_relative_path(relative: &str) -> Option<String> {
    let normalized = relative.trim_matches('/');
    if normalized.is_empty() || normalized.contains('\0') || normalized.contains('\\') {
        return None;
    }
    let parts: Vec<String> = normalized.split('/').map(str::to_owned).collect();
    if parts.iter().any(|p| p.is_empty() || p == "." || p == "..") || !crate::app_data::is_public_font(&parts) {
        return None;
    }
    Some(normalized.to_owned())
}

/// `_preview_http_url_for_app_data_file`.
fn http_url_for_app_data_file(state: &AppState, font_path: &str) -> Option<String> {
    if font_path.is_empty() {
        return None;
    }
    let app_data = crate::temp_files::abspath(&state.config.app_data_dir);
    let lexical_path = crate::temp_files::abspath(Path::new(font_path));
    let resolved = crate::temp_files::canonicalize(font_path).unwrap_or_else(|_| lexical_path.clone());
    let lexical = pathdiff(&lexical_path, &app_data);
    let mut candidates: Vec<(&str, String)> = Vec::new();
    for root in ["fonts", "templates"] {
        let root_path = crate::temp_files::canonicalize(app_data.join(root)).unwrap_or_else(|_| app_data.join(root));
        if !resolved.starts_with(&root_path) {
            continue;
        }
        let relative = pathdiff(&resolved, &root_path);
        if relative.is_empty() || relative == "." || relative == ".." || relative.starts_with("../") {
            continue;
        }
        candidates.push((root, format!("{root}/{relative}")));
    }
    for (root, candidate) in &candidates {
        if lexical == *root || lexical.starts_with(&format!("{root}/")) {
            return app_data_font_relative_path(candidate).map(|r| app_data_http_url(state, &r));
        }
    }
    if candidates.len() == 1 {
        return app_data_font_relative_path(&candidates[0].1).map(|r| app_data_http_url(state, &r));
    }
    None
}

fn url_scheme(url: &str) -> Option<&str> {
    let (scheme, _) = url.split_once(':')?;
    (scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))).then_some(scheme)
}

/// `urlparse(url).path` (raw).
fn url_raw_path(url: &str) -> &str {
    let rest = match url_scheme(url) {
        Some(s) => &url[s.len() + 1..],
        None => url,
    };
    let rest = if let Some(r) = rest.strip_prefix("//") { r.find('/').map_or("", |i| &r[i..]) } else { rest };
    rest.split(['?', '#']).next().unwrap_or("")
}

/// `unquote(urlparse(url).path)`.
fn url_path(url: &str) -> String {
    percent_encoding::percent_decode_str(url_raw_path(url)).decode_utf8_lossy().into_owned()
}

/// `_preview_http_url_for_app_data_url`.
fn http_url_for_app_data_url(state: &AppState, url: &str) -> Option<String> {
    if url.is_empty() {
        return None;
    }
    let scheme = url_scheme(url).map(str::to_ascii_lowercase);
    let path = url_path(url);
    match scheme.as_deref() {
        Some("file") => return http_url_for_app_data_file(state, &path),
        Some("http" | "https") => {
            let parts = crate::app_data::normalized_parts(url).filter(|p| crate::app_data::is_public_font(p))?;
            return Some(app_data_http_url(state, &parts.join("/")));
        }
        Some(_) => return None,
        None => {}
    }
    if path.starts_with("/app_data/") {
        let parts = crate::app_data::normalized_parts(url).filter(|p| crate::app_data::is_public_font(p))?;
        return Some(app_data_http_url(state, &parts.join("/")));
    }
    if url.starts_with('/') {
        return http_url_for_app_data_file(state, url);
    }
    None
}

/// `resolve_app_path_to_filesystem`, including `/vendor/fonts/` (the
/// Next.js public directory).
fn resolve_asset(state: &AppState, owner: Owner, url: &str) -> Option<PathBuf> {
    let path = if url.starts_with("http") || url.starts_with("file:") { url_path(url) } else { py_strip(url).to_owned() };
    if let Some(rel) = path.strip_prefix("/vendor/fonts/") {
        let root = state.config.public_dir();
        let real = crate::temp_files::canonicalize(root.join("vendor/fonts").join(rel)).ok()?;
        let root = crate::temp_files::canonicalize(root).ok()?;
        return (real.starts_with(&root) && real.is_file()).then_some(real);
    }
    super::llm::resolve_app_path_to_filesystem(state, owner, url)
}

/// `_preview_url_font_details`.
fn url_font_details(state: &AppState, owner: Owner, url: &str) -> Option<FontDetail> {
    let resolved = resolve_asset(state, owner, url)?;
    let d = fonts::font_details(&resolved).ok()?;
    d.error.is_none().then_some(d)
}

static ITALIC_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)^(.+?)[\s_-]*(?:italic|oblique)$").expect("regex"));
static WEIGHT_RES: LazyLock<Vec<(Regex, i64)>> = LazyLock::new(|| {
    [
        (r"(?:extra|ultra|super)[\s_-]*black|extra[\s_-]*heavy", 950),
        (r"(?:extra|ultra)[\s_-]*bold", 800),
        (r"(?:semi|demi)[\s_-]*bold|demi", 600),
        (r"(?:extra|ultra)[\s_-]*light", 200),
        (r"(?:extra|ultra)[\s_-]*thin|thin|hairline", 100),
        (r"black|heavy", 900),
        (r"bold", 700),
        (r"medium", 500),
        (r"light", 300),
        (r"regular|normal|book", 400),
    ]
    .into_iter()
    .map(|(p, w)| (Regex::new(&format!(r"(?is)^(.+?)[\s_-]+(?:{p})$")).expect("regex"), w))
    .collect()
});
static TRAILING_SEP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s_-]+$").expect("regex"));

/// `_preview_split_font_variant_name`.
fn split_font_variant_name(font_name: &str) -> (String, Option<i64>, &'static str, String) {
    let mut name = py_strip(font_name).to_owned();
    let mut italic = false;
    if let Some(c) = ITALIC_RE.captures(&name)
        && !py_strip(&c[1]).is_empty()
    {
        name = TRAILING_SEP.replace(&c[1], "").into_owned();
        italic = true;
    }
    let upright = name.clone();
    let mut weight = None;
    for (re, w) in WEIGHT_RES.iter() {
        if let Some(c) = re.captures(&name)
            && !py_strip(&c[1]).is_empty()
        {
            name = c[1].to_owned();
            weight = Some(*w);
            break;
        }
    }
    (py_strip(&name).to_owned(), weight, if italic { "italic" } else { "normal" }, upright)
}

/// `_preview_inline_font_face_coverage`.
fn inline_font_face_coverage(family: &str) -> Vec<FaceKey> {
    let full = py_strip(family);
    if full.is_empty() {
        return Vec::new();
    }
    let (base, weight, style, upright) = split_font_variant_name(full);
    if weight.is_none() && style == "normal" {
        return vec![(normalized_css_family(full), Some(400), style)];
    }
    let mut out = vec![(normalized_css_family(full), None, style), (normalized_css_family(&base), Some(weight.unwrap_or(400)), style)];
    if style == "italic" && weight.is_some() && upright != base {
        out.push((normalized_css_family(&upright), None, style));
    }
    out
}

fn is_face_covered(family: &str, weight: i64, style: &str, covered: &HashSet<FaceKey>) -> bool {
    let n = normalized_css_family(family);
    covered.iter().any(|(f, w, s)| *f == n && *s == style && (*w == Some(weight) || w.is_none()))
}

fn font_face_rule(family: &str, url: &str, weight: i64, style: &str) -> String {
    format!("@font-face {{ font-family: \"{}\"; src: url(\"{url}\"); font-weight: {weight}; font-style: {style}; font-display: block; }}", css_string(family))
}

/// `_preview_font_css_and_inline_fonts`: URL-served CSS, covered faces and
/// the fonts left to inline.
fn preview_font_css_and_inline_fonts(state: &AppState, owner: Owner, preview_fonts: &StrMap) -> (String, HashSet<FaceKey>, StrMap) {
    let mut rules = Vec::new();
    let mut covered: HashSet<FaceKey> = HashSet::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for (family, url) in &preview_fonts.0 {
        let (family, url) = (py_strip(family), py_strip(url));
        if family.is_empty() || url.is_empty() {
            continue;
        }
        let Some(http_url) = http_url_for_app_data_url(state, url) else { continue };
        let (names, weight, style): (Vec<String>, i64, &str) = if let Some(d) = url_font_details(state, owner, url) {
            let variant = detail_variant(&d, basename(&http_url));
            let mut names = vec![family.to_owned()];
            names.extend([d.family_name.clone(), d.full_name.clone(), d.postscript_name.clone()].into_iter().flatten());
            names.push(actual_uploaded_font_name(&d, variant, &http_url));
            (names, weight_for_css(&d, variant), style_for_css(variant))
        } else {
            let variant = fonts::font_name_style_variant(family);
            (vec![family.to_owned()], if variant.contains("bold") { 700 } else { 400 }, style_for_css(variant))
        };
        let mut names: Vec<String> = names.into_iter().filter(|n| !n.is_empty()).collect();
        names.sort();
        names.dedup();
        for name in names {
            if !seen.insert((name.clone(), http_url.clone())) {
                continue;
            }
            covered.insert((normalized_css_family(&name), Some(weight), style));
            rules.push(font_face_rule(&name, &css_url_value(&http_url), weight, style));
        }
    }
    let mut inline = StrMap::default();
    for (family, url) in &preview_fonts.0 {
        let (family, url) = (py_strip(family), py_strip(url));
        if family.is_empty() || url.is_empty() || http_url_for_app_data_url(state, url).is_some() {
            continue;
        }
        let resolved = resolve_asset(state, owner, url).or_else(|| {
            let candidate = url_path(url);
            (candidate.starts_with('/') && Path::new(&candidate).is_file()).then(|| PathBuf::from(candidate))
        });
        if let Some(r) = resolved {
            let size = std::fs::metadata(&r).map(|m| m.len()).unwrap_or(0);
            if size > PREVIEW_INLINE_FONT_MAX_BYTES {
                tracing::warn!("Skipping inline preview font {family:?}: {size} bytes exceeds the {PREVIEW_INLINE_FONT_MAX_BYTES} byte inline limit and no HTTP URL is available for it");
                continue;
            }
        }
        inline.set(family, url);
        covered.extend(inline_font_face_coverage(family));
    }
    (rules.join("\n"), covered, inline)
}

/// `Path(p).resolve().as_uri()`.
fn file_uri(path: &Path) -> String {
    let resolved = crate::temp_files::canonicalize(path).unwrap_or_else(|_| crate::temp_files::abspath(path));
    format!("file://{}", percent_encoding::utf8_percent_encode(&resolved.to_string_lossy(), QUOTE_SAFE))
}

/// `_font_face_css_for_local_fonts`.
fn local_font_css(state: &AppState, paths: &[PathBuf], covered: &HashSet<FaceKey>) -> String {
    let mut rules = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let d = read_details(path);
        if d.error.is_some() {
            continue;
        }
        let filename = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut variant = detail_variant(&d, &filename);
        if variant == "unsupported" {
            variant = "regular";
        }
        let (weight, style) = (weight_for_css(&d, variant), style_for_css(variant));
        let mut names: Vec<String> = [d.family_name.clone(), d.full_name.clone(), d.postscript_name.clone(), Some(actual_uploaded_font_name(&d, variant, &path.to_string_lossy()))]
            .into_iter()
            .flatten()
            .filter(|n| !n.is_empty() && !is_face_covered(n, weight, style, covered))
            .collect();
        if names.is_empty() {
            continue;
        }
        let url = if let Some(u) = http_url_for_app_data_file(state, &path.to_string_lossy()) {
            u
        } else {
            let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            if size > PREVIEW_INLINE_FONT_MAX_BYTES {
                tracing::warn!("Skipping inline preview font {filename:?}: {size} bytes exceeds the {PREVIEW_INLINE_FONT_MAX_BYTES} byte inline limit and no HTTP URL is available for it");
                continue;
            }
            file_uri(path)
        };
        names.sort();
        names.dedup();
        for name in names {
            if seen.insert((name.clone(), url.clone())) {
                rules.push(font_face_rule(&name, &url, weight, style));
            }
        }
    }
    rules.join("\n")
}

/// `_preview_asset_url_to_data_uri` (no relative root or trusted files).
fn asset_url_to_data_uri(state: &AppState, owner: Owner, url: &str) -> String {
    const ROOTS: [&str; 3] = ["/app_data/", "/static/", "/vendor/fonts/"];
    if url.is_empty() {
        return url.to_owned();
    }
    let scheme = url_scheme(url).map(str::to_ascii_lowercase);
    let mut fallback = url.to_owned();
    let candidate = match scheme.as_deref() {
        Some("http" | "https") => {
            let raw = url_raw_path(url);
            if !ROOTS.iter().any(|r| raw.starts_with(r)) {
                return url.to_owned();
            }
            percent_encoding::percent_decode_str(raw).decode_utf8_lossy().into_owned()
        }
        Some("file") => url_path(url),
        _ if ROOTS.iter().any(|r| url.starts_with(r)) => {
            if !url.starts_with("/vendor/fonts/") {
                fallback = crate::public_urls::asset_url(url);
            }
            url.to_owned()
        }
        _ => return url.to_owned(),
    };
    let Some(resolved) = resolve_asset(state, owner, &candidate) else { return fallback };
    let Ok(data) = std::fs::read(&resolved) else { return fallback };
    let lead: Vec<u8> = data.iter().skip_while(|b| b.is_ascii_whitespace()).take(512).map(u8::to_ascii_lowercase).collect();
    let is_svg = lead.starts_with(b"<svg") || (lead.starts_with(b"<?xml") && lead.windows(4).any(|w| w == b"<svg"));
    let ext = resolved.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let mime = if is_svg {
        "image/svg+xml"
    } else {
        match ext.as_str() {
            "ttf" => "font/ttf",
            "otf" => "font/otf",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "css" => "text/css",
            _ => "application/octet-stream",
        }
    };
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data))
}

/// `render_pptx_slides_to_images`.
async fn render_pptx_slides_to_images(state: &AppState, owner: Owner, pptx_path: &Path, pptx_bytes: &[u8], install: &[PathBuf], max_slides: usize, preview_fonts: &StrMap) -> Res<Vec<Vec<u8>>> {
    let (url_css, covered, inline) = preview_font_css_and_inline_fonts(state, owner, preview_fonts);
    let local_css = if install.is_empty() { String::new() } else { local_font_css(state, install, &covered) };
    let document = export_task::convert_pptx_to_json(state, owner, pptx_path).await?;
    let layouts = document["layouts"].as_array().cloned().unwrap_or_default();
    if layouts.is_empty() {
        return Err(http(500, "PPTX-to-JSON returned no slides"));
    }
    let layouts: Vec<Value> = layouts.into_iter().take(max_slides).collect();
    let (width, height) = pptx_edit::preview_dimensions(pptx_bytes);
    let mut fonts_payload = Map::new();
    for (family, url) in &inline.0 {
        fonts_payload.insert(family.clone(), Value::String(asset_url_to_data_uri(state, owner, url)));
    }
    let css: Vec<&str> = [url_css.as_str(), local_css.as_str()].into_iter().filter(|c| !c.is_empty()).collect();
    if !css.is_empty() {
        fonts_payload.insert("css".into(), Value::String(css.join("\n")));
    }
    let images = export_task::render_jsons_to_images(state, owner, &layouts, width, height, Some(&fonts_payload)).await?;
    if images.len() != layouts.len() {
        return Err(http(500, format!("PPTX preview renderer returned an unexpected slide count: expected {}, got {}", layouts.len(), images.len())));
    }
    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_stay_in_their_folder() {
        let dir = Path::new("/tmp/x");
        for name in ["ppt/fonts/a.fntdata", "ppt/fonts/../../../ppt/./fonts//a.fntdata", "ppt\\..\\fonts/a.fntdata"] {
            let path = part_path(dir, name);
            assert!(path.starts_with(dir) && path.ends_with("fonts/a.fntdata") && !path.to_string_lossy().contains(".."), "{path:?}");
        }
    }

    #[test]
    fn modified_filenames() {
        assert_eq!(modified_pptx_filename("deck.pptx"), "deck-modified.pptx");
        assert_eq!(modified_pptx_filename("deck-Modified.pptx"), "deck-modified.pptx");
        assert_eq!(modified_pptx_filename(""), "presentation-modified.pptx");
    }

    #[test]
    fn variant_name_split() {
        assert_eq!(split_font_variant_name("Lora Bold Italic"), ("Lora".into(), Some(700), "italic", "Lora Bold".into()));
        assert_eq!(inline_font_face_coverage("Calibri"), vec![("calibri".into(), Some(400), "normal")]);
    }
}
