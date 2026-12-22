//! `/api/v1/ppt/images`: uploads, the asset library, stock search,
//! provider tests and generation (`api/v1/ppt/endpoints/images.py`).

use std::collections::HashMap;
use std::io::Write;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query as AxQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use base64::Engine;
use serde_json::{Map, Value, json};

use crate::app_data::owned_dir;
use crate::auth::principal::Owner;
use crate::error::{ApiError, ApiResult};
use crate::image_generation::{self, GeneratedImage, ImageError, ImageGenerator, ImagePrompt, ImageSettings, Provider};
use crate::images::{self, ALLOWED_UPLOAD_EXTENSIONS, ImageAsset, ImageCheck};
use crate::runtime_config::REDACTED_SECRET_PLACEHOLDER;
use crate::state::AppState;
use crate::validate::{Fields, Form, JsonBody, Query, path_uuid};

pub fn router() -> axum::Router<AppState> {
    axum::Router::new()
        .route("/api/v1/ppt/images/upload", post(upload))
        .route("/api/v1/ppt/images/uploaded", get(uploaded))
        .route("/api/v1/ppt/images/generated", get(generated))
        .route("/api/v1/ppt/images/{id}", delete(remove))
        .route("/api/v1/ppt/images/search", get(search))
        .route("/api/v1/ppt/images/generate", get(generate))
        .route("/api/v1/ppt/images/test", post(test_provider))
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

/// `_normalize_stock_provider`.
fn stock_provider(provider: Option<&str>, settings: &ImageSettings) -> ApiResult<&'static str> {
    let p = provider.unwrap_or("").trim().to_lowercase();
    match p.as_str() {
        "pixels" | "pixel" | "pexel" | "pexels" => Ok("pexels"),
        "pixabay" => Ok("pixabay"),
        "" => Ok(if settings.provider() == Ok(Some(Provider::Pixabay)) { "pixabay" } else { "pexels" }),
        _ => Err(ApiError::http(400, "provider must be either 'pexels' or 'pixabay'")),
    }
}

/// `_resolve_stock_api_key`.
fn stock_api_key(request: Option<&str>, configured: Option<String>) -> String {
    let req = request.unwrap_or("").trim();
    let req = if req == REDACTED_SECRET_PLACEHOLDER { "" } else { req };
    if req.is_empty() { configured.unwrap_or_default().trim().to_owned() } else { req.to_owned() }
}

async fn search(
    State(state): State<AppState>,
    owner: Owner,
    headers: HeaderMap,
    AxQuery(raw): AxQuery<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let mut q = Query::new(&raw);
    let query = q.str("query");
    if query.is_none() {
        q.error("query", "Field required", "missing");
    }
    let limit = q.int("limit", 12, Some(1), Some(30));
    let provider = q.str("provider");
    let strict = q.bool("strict_api_key").unwrap_or(false);
    q.finish()?;
    let query = query.unwrap_or_default();
    let header_key = headers.get("x-provider-api-key").and_then(|v| v.to_str().ok());
    let generator = ImageGenerator::from_settings(&state, owner).await?;
    let name = stock_provider(provider.as_deref(), generator.settings())?;
    let (key_name, label) = if name == "pexels" { ("PEXELS_API_KEY", "Pexels") } else { ("PIXABAY_API_KEY", "Pixabay") };
    let api_key = stock_api_key(header_key, generator.settings().get(key_name));
    if strict && api_key.is_empty() {
        return Err(ApiError::http(401, format!("{label} API key is required")));
    }
    let urls = if name == "pexels" {
        if strict {
            let nonce = format!("__presenton_auth_check_{}", uuid::Uuid::new_v4().simple());
            generator.pexels(&nonce, Some(&api_key), 1).await?;
        }
        generator.pexels(&query, Some(&api_key), limit).await?
    } else {
        generator.pixabay(&query, Some(&api_key), limit).await?
    };
    // `limit <= 1` returns a single (possibly empty) URL upstream.
    let urls: Vec<String> = urls.into_iter().filter(|u| !u.is_empty()).collect();
    Ok(Json(json!(urls)))
}

fn float_param(q: &mut Query<'_>, raw: &HashMap<String, String>, name: &str) -> Option<f64> {
    let v = raw.get(name)?;
    let t = v.trim();
    let parsed = match t.to_lowercase().as_str() {
        "inf" | "+inf" | "infinity" | "+infinity" => Some(f64::INFINITY),
        "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
        "nan" => Some(f64::NAN),
        _ => t.parse::<f64>().ok(),
    };
    if parsed.is_none() {
        q.error(name, "Input should be a valid number, unable to parse string as a number", "float_parsing");
    }
    parsed
}

async fn generate(State(state): State<AppState>, owner: Owner, AxQuery(raw): AxQuery<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let mut q = Query::new(&raw);
    let prompt = q.str("prompt");
    if prompt.is_none() {
        q.error("prompt", "Field required", "missing");
    }
    let width = float_param(&mut q, &raw, "width");
    let height = float_param(&mut q, &raw, "height");
    q.finish()?;
    let bad = |v: Option<f64>| v.is_some_and(|v| !v.is_finite() || v <= 0.0);
    if width.is_none() != height.is_none() || bad(width) || bad(height) {
        return Err(ApiError::http(422, "width and height must both be positive"));
    }
    let prompt = ImagePrompt { prompt: prompt.unwrap_or_default(), theme_prompt: None, target_width: width, target_height: height };
    let generator = ImageGenerator::from_settings(&state, owner).await?;
    let app_data = &state.config.app_data_dir;
    match generator.generate(&prompt).await? {
        GeneratedImage::Url(url) => Ok(Json(json!(images::app_data_url(url.trim(), app_data)))),
        GeneratedImage::Asset(asset) => {
            images::insert(&state.db, &asset).await?;
            Ok(Json(json!(images::app_data_url(&asset.path, app_data))))
        }
    }
}

const TEST_STRING_FIELDS: &[&str] = &[
    "OPENAI_API_KEY",
    "GOOGLE_API_KEY",
    "PEXELS_API_KEY",
    "PIXABAY_API_KEY",
    "COMFYUI_URL",
    "COMFYUI_WORKFLOW",
    "OPEN_WEBUI_IMAGE_URL",
    "OPEN_WEBUI_IMAGE_API_KEY",
    "OPENAI_COMPAT_IMAGE_BASE_URL",
    "OPENAI_COMPAT_IMAGE_API_KEY",
    "OPENAI_COMPAT_IMAGE_MODEL",
    "OPENAI_COMPAT_IMAGE_SIZE",
];

/// `ImageProviderTestConfig` (extra fields forbidden), dumped with defaults.
fn test_config(body: Map<String, Value>) -> ApiResult<Map<String, Value>> {
    let body = crate::provider_settings::migrate_legacy_image_config(body);
    let mut f = Fields::new(&body);
    let mut out = Map::new();
    let provider = if body.contains_key("IMAGE_PROVIDER") {
        f.choice("IMAGE_PROVIDER", image_generation::PROVIDER_VALUES, "enum", "")
    } else {
        f.push("IMAGE_PROVIDER", "Field required", "missing");
        None
    };
    out.insert("IMAGE_PROVIDER".into(), json!(provider));
    for name in TEST_STRING_FIELDS {
        out.insert((*name).into(), json!(f.string(name).optional().get().unwrap_or_default()));
    }
    let q2 = f.choice("GPT_IMAGE_2_QUALITY", &["low", "medium", "high"], "literal_error", "medium");
    let q25 = f.choice("GPT_IMAGE_2_5_QUALITY", &["low", "medium", "high", "xhigh", "max", "auto"], "literal_error", "medium");
    out.insert("GPT_IMAGE_2_QUALITY".into(), json!(q2));
    out.insert("GPT_IMAGE_2_5_QUALITY".into(), json!(q25));
    for key in body.keys() {
        if !out.contains_key(key) {
            f.push(key, "Extra inputs are not permitted", "extra_forbidden");
        }
    }
    f.finish()?;
    Ok(out)
}

fn required_fields(provider: &str) -> &'static [&'static str] {
    match provider {
        "pexels" => &["PEXELS_API_KEY"],
        "pixabay" => &["PIXABAY_API_KEY"],
        "gpt-image-2" | "gpt-image-2.5-flare" | "gpt-image-2.5-sunburst" => &["OPENAI_API_KEY"],
        "gemini_flash" | "nanobanana_pro" => &["GOOGLE_API_KEY"],
        "comfyui" => &["COMFYUI_URL", "COMFYUI_WORKFLOW"],
        "open_webui" => &["OPEN_WEBUI_IMAGE_URL"],
        "openai_compatible" => &["OPENAI_COMPAT_IMAGE_BASE_URL", "OPENAI_COMPAT_IMAGE_API_KEY", "OPENAI_COMPAT_IMAGE_MODEL"],
        _ => &[],
    }
}

/// `POST /images/test`: generate one sample image with the submitted
/// (unsaved) settings; it never enters the asset library.
async fn test_provider(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult<Json<Value>> {
    let mut settings = test_config(body)?;
    for (key, value) in &mut settings {
        if key.ends_with("_API_KEY") && value.as_str() == Some(REDACTED_SECRET_PLACEHOLDER) {
            *value = json!(std::env::var(key).unwrap_or_default());
        }
    }
    let provider = settings["IMAGE_PROVIDER"].as_str().unwrap_or_default().to_owned();
    for field in required_fields(&provider) {
        if settings[*field].as_str().unwrap_or_default().trim().is_empty() {
            return Err(ApiError::http(400, format!("{field} is required")));
        }
    }
    if provider == "comfyui" {
        let ok = serde_json::from_str::<Value>(settings["COMFYUI_WORKFLOW"].as_str().unwrap_or_default())
            .is_ok_and(|w| w.as_object().is_some_and(|o| !o.is_empty()));
        if !ok {
            return Err(ApiError::http(400, "Enter a valid ComfyUI workflow JSON object"));
        }
    }
    let dir = tempfile_dir(&state.config.temp_dir).map_err(|e| ApiError::Internal(e.into()))?;
    let generator = ImageGenerator::new(state.http.clone(), dir.0.clone(), Owner(None), ImageSettings::explicit(settings));
    let sample = async {
        if provider == "pexels" {
            let nonce = format!("__presenton_auth_check_{}", uuid::Uuid::new_v4().simple());
            generator.pexels(&nonce, None, 1).await?;
        }
        generator.generate(&ImagePrompt { prompt: "A mountain lake on a sunny day".into(), ..ImagePrompt::default() }).await
    };
    let image = match tokio::time::timeout(Duration::from_secs(180), sample).await {
        Err(_) => {
            return Err(ApiError::http(
                504,
                "The image test timed out after 3 minutes. Check that your provider is reachable and try again.",
            ));
        }
        Ok(r) => r?,
    };
    let no_image = || ApiError::http(502, "The provider did not return an image. Check its configuration and try again.");
    let image_url = match image {
        GeneratedImage::Asset(asset) => {
            let data = tokio::fs::read(&asset.path).await.map_err(|e| ApiError::Internal(e.into()))?;
            let Some(mime) = image_generation::sniff_mime(&data) else {
                return Err(ImageError::from_failure_message("cannot identify image file").into());
            };
            format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&data))
        }
        GeneratedImage::Url(url)
            if (url.starts_with("https://") || url.starts_with("http://")) && !url.contains(image_generation::PLACEHOLDER_PATH) =>
        {
            url
        }
        GeneratedImage::Url(_) => return Err(no_image()),
    };
    Ok(Json(json!({ "image_url": image_url })))
}

/// A `TemporaryDirectory(prefix="presenton-image-test-")`, removed on drop.
struct TempDir(std::path::PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tempfile_dir(base: &std::path::Path) -> std::io::Result<TempDir> {
    let dir = base.join(format!("presenton-image-test-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir)?;
    Ok(TempDir(dir))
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
