//! `/api/v1/ppt/fonts`: shared font uploads and the PPTX font check.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, State};
use axum::routing::{delete, get, post};
use serde_json::{Value, json};

use crate::error::{ApiError, ApiResult};
use crate::font_uploads::{self as uploads, FontUpload, split_name};
use crate::fonts;
use crate::state::AppState;
use crate::validate::Form;

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/fonts/upload", post(upload))
        .route("/api/v1/ppt/fonts/list", get(list))
        .route("/api/v1/ppt/fonts/uploaded", get(uploaded))
        .route("/api/v1/ppt/fonts/check", post(check))
        .route("/api/v1/ppt/fonts/delete/{filename}", delete(remove))
}

/// Keep in sync with the slide editor's upload guard.
const MAX_FONT_UPLOAD_BYTES: usize = 10 * 1024 * 1024;

/// An `HTTPException(500, "<what>: <error>")` (upstream's broad excepts).
fn failed(what: &str, e: &dyn std::fmt::Display) -> ApiError {
    tracing::warn!("{what}: {e}");
    ApiError::http(500, format!("{what}: {e}"))
}

/// `_font_display_name` (Python `or`: empty strings fall through).
fn display_name(f: &FontUpload) -> String {
    [&f.family_name, &f.full_name]
        .into_iter()
        .flatten()
        .chain(std::iter::once(&f.normalized_family_name))
        .find(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| split_name(&f.filename).0.to_owned())
}

/// `_font_original_name`: drop the `_<8 chars>` suffix added on upload.
fn original_name(filename: &str) -> String {
    let (stem, ext) = split_name(filename);
    let stem = match stem.rsplit_once('_') {
        Some((head, tail)) if tail.chars().count() == 8 => head,
        _ => stem,
    };
    format!("{stem}{ext}")
}

async fn upload(State(state): State<AppState>, form: Form) -> ApiResult<Json<Value>> {
    let part = form.required_file("font_file")?;
    let raw = part.filename.clone().unwrap_or_default();
    if raw.is_empty() {
        return Err(ApiError::http(400, "No file name provided"));
    }
    // `safe_font_filename`.
    let filename = raw.rsplit('/').next().unwrap_or_default().replace('\\', "_");
    let (stem, ext) = split_name(&filename);
    let ext = ext.to_lowercase();
    if !uploads::ALLOWED_EXTENSIONS.contains(&ext.as_str()) {
        return Err(ApiError::http(400, format!("Invalid font file type for '{filename}'")));
    }
    if part.data.len() > MAX_FONT_UPLOAD_BYTES {
        return Err(ApiError::http(413, "Font file exceeded max upload size of 10 MB"));
    }
    let app_data = state.config.app_data_dir.clone();
    let dir = uploads::fonts_dir(&app_data).map_err(|e| failed("Error uploading font", &e))?;
    let unique = format!("{stem}_{}{ext}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let dest = dir.join(&unique);
    let data = part.data.clone();
    let (path, name) = (dest.clone(), unique.clone());
    let built = tokio::task::spawn_blocking(move || {
        std::fs::write(&path, &data).map_err(|e| failed("Error uploading font", &e))?;
        uploads::build_from_path(&path, Some(&name)).map_err(|detail| ApiError::http(400, detail))
    })
    .await
    .map_err(|e| failed("Error uploading font", &e))?;
    let row = match built {
        Ok(row) => row,
        Err(e) => {
            let _ = std::fs::remove_file(&dest);
            return Err(e);
        }
    };
    if let Err(e) = uploads::insert(&state.db, &row).await {
        let _ = std::fs::remove_file(&dest);
        return Err(failed("Error uploading font", &e));
    }
    let name = display_name(&row);
    Ok(Json(json!({
        "success": true,
        "font_name": name,
        "font_url": row.url(&app_data),
        "font_path": row.path,
        "message": format!("Font '{name}' uploaded successfully"),
    })))
}

async fn all(state: &AppState, what: &str) -> ApiResult<Vec<FontUpload>> {
    uploads::backfill(&state.db, &state.config.app_data_dir).await.map_err(|e| failed(what, &e))?;
    uploads::list(&state.db).await.map_err(|e| failed(what, &e))
}

async fn list(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let app_data = &state.config.app_data_dir;
    let fonts: Vec<Value> = all(&state, "Error listing fonts")
        .await?
        .iter()
        .map(|f| {
            let ext = split_name(&f.filename).1.to_lowercase();
            json!({
                "id": f.id.hyphenated().to_string(),
                "filename": f.filename,
                "font_name": display_name(f),
                "original_name": original_name(&f.filename),
                "font_url": f.url(app_data),
                "font_path": f.path,
                "font_type": uploads::content_type(&ext).unwrap_or("unknown"),
                "file_size": f.size_bytes,
                "family_name": f.family_name,
                "subfamily_name": f.subfamily_name,
                "full_name": f.full_name,
                "postscript_name": f.postscript_name,
                "normalized_family_name": f.normalized_family_name,
                "weight_class": f.weight_class,
                "width_class": f.width_class,
                "format": f.format,
            })
        })
        .collect();
    let message = format!("Found {} font files", fonts.len());
    Ok(Json(json!({ "success": true, "fonts": fonts, "message": message })))
}

async fn uploaded(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let app_data = &state.config.app_data_dir;
    let fonts: Vec<Value> = all(&state, "Error getting uploaded fonts")
        .await?
        .iter()
        .map(|f| json!({ "id": f.id.hyphenated().to_string(), "name": display_name(f), "url": f.url(app_data) }))
        .collect();
    Ok(Json(json!({ "fonts": fonts })))
}

async fn remove(State(state): State<AppState>, Path(filename): Path<String>) -> ApiResult<Json<Value>> {
    const WHAT: &str = "Error deleting font";
    uploads::backfill(&state.db, &state.config.app_data_dir).await.map_err(|e| failed(WHAT, &e))?;
    let row = uploads::find(&state.db, &filename)
        .await
        .map_err(|e| failed(WHAT, &e))?
        .ok_or_else(|| ApiError::not_found("Font upload not found"))?;
    let file = row.file(&state.config.app_data_dir);
    if file.is_file() {
        tokio::fs::remove_file(&file).await.map_err(|e| failed(WHAT, &e))?;
    }
    uploads::delete(&state.db, row.id).await.map_err(|e| failed(WHAT, &e))?;
    Ok(Json(json!({ "success": true, "message": format!("Font '{}' deleted successfully", row.filename) })))
}

/// `check_fonts_in_pptx_handler`.
async fn check(State(state): State<AppState>, form: Form) -> ApiResult<Json<Value>> {
    let part = form.required_file("pptx_file")?;
    let as_error = |e: fonts::FontCheckError| ApiError::http(e.status, e.detail);
    fonts::check_upload_filename(part.filename.as_deref().unwrap_or_default()).map_err(as_error)?;
    fonts::check_upload_size(part.data.len() as u64).map_err(as_error)?;
    let data = part.data.clone();
    let analysis = tokio::task::spawn_blocking(move || fonts::analyze_pptx(&data))
        .await
        .map_err(|e| ApiError::Internal(e.into()))?
        .map_err(as_error)?;
    let names: Vec<String> = analysis.upload_lookup_names().into_iter().map(str::to_owned).collect();
    let mut uploaded: HashMap<String, HashMap<String, String>> = HashMap::new();
    if !names.is_empty() {
        let app_data = &state.config.app_data_dir;
        uploads::backfill(&state.db, app_data).await.map_err(ApiError::Internal)?;
        let families: Vec<String> = fonts::upload_lookup_groups(&names).into_iter().map(|(n, _)| n).collect();
        let rows = uploads::by_families(&state.db, &families).await?;
        uploaded = fonts::match_uploads_by_variant(
            &names,
            rows.iter().map(|f| {
                let variant = fonts::font_upload_variant(
                    f.subfamily_name.as_deref(),
                    f.full_name.as_deref(),
                    f.postscript_name.as_deref(),
                    Some(&f.filename),
                    f.weight_class,
                );
                (f.normalized_family_name.clone(), variant, f.url(app_data))
            }),
        );
    }
    Ok(Json(fonts::check_response(&analysis, &uploaded)))
}

#[cfg(test)]
mod tests {
    use super::original_name;

    #[test]
    fn strips_upload_suffix() {
        assert_eq!(original_name("ParityDisplay-Regular_1a2b3c4d.ttf"), "ParityDisplay-Regular.ttf");
        assert_eq!(original_name("Some_Font.ttf"), "Some_Font.ttf");
    }
}
