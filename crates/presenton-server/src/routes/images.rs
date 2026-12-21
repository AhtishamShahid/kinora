//! `/api/v1/ppt/images`: uploads and the asset library. Search, provider
//! tests and generation arrive with the image providers (phase 2).

use std::io::Write;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde_json::Value;

use crate::app_data::owned_dir;
use crate::auth::principal::Owner;
use crate::error::{ApiError, ApiResult};
use crate::images::{self, ALLOWED_UPLOAD_EXTENSIONS, ImageAsset, ImageCheck};
use crate::state::AppState;
use crate::validate::{Form, path_uuid};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/images/upload", post(upload))
        .route("/api/v1/ppt/images/uploaded", get(uploaded))
        .route("/api/v1/ppt/images/generated", get(generated))
        .route("/api/v1/ppt/images/{id}", delete(remove))
}

fn extension(filename: &str) -> String {
    // `os.path.splitext`: a leading dot alone is not an extension.
    let name = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    match name.trim_start_matches('.').rfind('.') {
        Some(_) => name[name.rfind('.').unwrap_or(0)..].to_lowercase(),
        None => String::new(),
    }
}

async fn upload(State(state): State<AppState>, owner: Owner, form: Form) -> ApiResult<Json<Value>> {
    let file = form.required_file("file")?;
    let ext = extension(file.filename.as_deref().unwrap_or_default());
    if !ALLOWED_UPLOAD_EXTENSIONS.contains(&ext.as_str()) {
        return Err(ApiError::http(
            400,
            format!("Invalid image file type. Accepted types: {}", ALLOWED_UPLOAD_EXTENSIONS.join(", ")),
        ));
    }
    if file.data.is_empty() {
        return Err(ApiError::http(400, "Uploaded image file is empty"));
    }
    match images::check_image(&file.data) {
        Ok(()) => {}
        Err(ImageCheck::Unsupported) => return Err(ApiError::http(400, "Uploaded image format is not supported")),
        Err(ImageCheck::Invalid) => return Err(ApiError::http(400, "Uploaded file is not a valid image")),
    }
    let app_data = state.config.app_data_dir.clone();
    let dir = owned_dir(&app_data, "images", owner).map_err(|e| ApiError::Internal(e.into()))?;
    let path = dir.join(format!("{}{ext}", uuid::Uuid::new_v4().hyphenated()));
    let data = file.data.clone();
    let written = path.clone();
    tokio::task::spawn_blocking(move || {
        std::fs::OpenOptions::new().write(true).create_new(true).open(&written)?.write_all(&data)
    })
    .await
    .map_err(|e| ApiError::Internal(e.into()))?
    .map_err(|e| ApiError::Internal(e.into()))?;
    let asset = ImageAsset::new(owner, path.to_string_lossy().into_owned(), true, None);
    images::insert(&state.db, &asset).await?;
    Ok(Json(asset.api(&app_data)))
}

async fn listing(state: &AppState, owner: Owner, uploaded: bool) -> ApiResult<Json<Value>> {
    let list = images::list(&state.db, owner, uploaded).await?;
    Ok(Json(list.iter().map(|a| a.api(&state.config.app_data_dir)).collect()))
}

async fn uploaded(State(state): State<AppState>, owner: Owner) -> ApiResult<Json<Value>> {
    listing(&state, owner, true).await
}

async fn generated(State(state): State<AppState>, owner: Owner) -> ApiResult<Json<Value>> {
    listing(&state, owner, false).await
}

/// A missing image is a 404 (deviation `image-delete-missing-500`: upstream's broad
/// `except` turned it into a 500); other failures stay `HTTPException(500)`.
async fn remove(State(state): State<AppState>, owner: Owner, Path(id): Path<String>) -> ApiResult<Response> {
    let id = path_uuid("id", &id)?;
    let fail = |e: &dyn std::fmt::Display| {
        tracing::warn!("Failed to delete image: {e}");
        ApiError::http(500, format!("Failed to delete image: {e}"))
    };
    let asset = images::get(&state.db, owner, id).await.map_err(|e| fail(&e))?.ok_or_else(|| ApiError::not_found("Image not found"))?;
    tokio::fs::remove_file(&asset.path).await.map_err(|e| fail(&e))?;
    images::delete(&state.db, id).await.map_err(|e| fail(&e))?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests {
    use super::extension;

    #[test]
    fn splitext() {
        assert_eq!(extension("a.JPG"), ".jpg");
        assert_eq!(extension(".png"), "");
        assert_eq!(extension("dir/x.tar.gz"), ".gz");
        assert_eq!(extension("noext"), "");
    }
}
