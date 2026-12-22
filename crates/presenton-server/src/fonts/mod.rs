//! Font metadata and the PPTX font check, ported from upstream
//! `templates/pptx_font_utils.py`, `templates/fonts_and_slides_preview.py`
//! (`check_fonts_in_pptx_handler`) and `utils/font_uploads.py`.
//!
//! * [`font_details`] reads a font file's names and metrics (`get_font_details`).
//! * [`normalize_font_family_name`], [`extract_font_name_from_file`] and
//!   [`font_upload_variant`] compute the `font_uploads` row values.
//! * [`analyze_pptx`] + [`check_response`] implement the font check; the
//!   uploaded-font database lookup happens in between, for
//!   [`PptxFontAnalysis::upload_lookup_names`] (see [`upload_lookup_groups`]
//!   and [`match_uploads_by_variant`]).

mod catalog;
mod mac_encodings;
mod names;
mod pptx;
mod sfnt;
mod xml;

pub use catalog::{resolve_font_asset_url, static_font_url, system_font_substitute};
pub use names::{
    casefold, extract_weight_from_name, family_key, font_upload_variant, font_variant_display_name,
    matching_font_detail_index, normalize_font_family_name, normalize_font_variants,
};
pub use pptx::{
    EMBEDDED_FONT_PLACEHOLDER_URL, FONT_CHECK_UPLOAD_SIZE_ERROR, FontAvailability, FontCheckError,
    INVALID_FILE_TYPE_ERROR, INVALID_PPTX_UPLOAD_ERROR, MAX_FONT_CHECK_UPLOAD_SIZE_BYTES, PptxFontAnalysis,
    PptxPreviewScan, analyze_pptx, check_response, font_name_style_variant, font_style_variant_from_flags, preview_scan, check_upload_filename, check_upload_size, match_uploads_by_variant,
    upload_lookup_groups,
};
pub use sfnt::{FontDetail, extract_font_from_eot, extract_font_name_from_file, font_details, font_details_from_bytes};

/// Family name and normalised family for a new `font_uploads` row, as
/// `_build_font_upload_from_path` derives them: `Err` carries the exact
/// 400 detail upstream raises. `display_name` is the upload's filename (or
/// path) used in those messages.
pub fn upload_family_names(
    detail: &FontDetail,
    path: &std::path::Path,
    display_name: &str,
) -> Result<(String, String), String> {
    if let Some(error) = detail.error.as_deref().filter(|e| !e.is_empty()) {
        return Err(format!("Failed to extract font info for '{display_name}': {error}"));
    }
    let family_name = detail.family_name.clone().unwrap_or_else(|| extract_font_name_from_file(path));
    let normalized = normalize_font_family_name(&family_name);
    if normalized.is_empty() {
        return Err(format!("Could not determine font family for '{display_name}'"));
    }
    Ok((family_name, normalized))
}
