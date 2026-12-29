//! Image assets (`imageasset`): uploads and generated images under
//! `<app_data>/images[/users/<owner>]`.

use std::path::Path;

use chrono::NaiveDateTime;
use serde_json::{Value, json};
use sqlx::Row;

use crate::auth::principal::Owner;
use crate::db::{Db, uuid_db, uuid_from_db};
use crate::public_urls;
use crate::time;

#[derive(Debug, Clone)]
pub struct ImageAsset {
    pub id: uuid::Uuid,
    pub created_at: NaiveDateTime,
    pub is_uploaded: bool,
    pub path: String,
    pub extras: Option<Value>,
    pub owner_id: Option<uuid::Uuid>,
}

impl ImageAsset {
    #[must_use]
    pub fn new(owner: Owner, path: String, is_uploaded: bool, extras: Option<Value>) -> Self {
        Self { id: uuid::Uuid::new_v4(), created_at: time::now(), is_uploaded, path, extras, owner_id: owner.0 }
    }

    fn from_row(r: &sqlx::sqlite::SqliteRow) -> Option<Self> {
        let extras: Option<String> = r.try_get("extras").ok()?;
        Some(Self {
            id: uuid_from_db(&r.try_get::<String, _>("id").ok()?)?,
            created_at: time::from_db(&r.try_get::<String, _>("created_at").ok()?)?,
            is_uploaded: r.try_get("is_uploaded").ok()?,
            path: r.try_get("path").ok()?,
            extras: extras.and_then(|e| serde_json::from_str(&e).ok()).filter(|v: &Value| !v.is_null()),
            owner_id: r.try_get::<Option<String>, _>("owner_id").ok()?.as_deref().and_then(uuid_from_db),
        })
    }

    /// `_image_asset_api_dict`.
    #[must_use]
    pub fn api(&self, app_data: &Path) -> Value {
        json!({
            "id": self.id.hyphenated().to_string(),
            "created_at": time::isoformat(self.created_at),
            "is_uploaded": self.is_uploaded,
            "path": self.path,
            "extras": self.extras,
            "file_url": app_data_url(&self.path, app_data),
        })
    }
}

/// `filesystem_image_path_to_app_data_url`: a file under `<app_data>/images`
/// as its `/app_data/images/...` URL; anything else unchanged.
#[must_use]
pub fn app_data_url(path_or_url: &str, app_data: &Path) -> String {
    let s = path_or_url.trim();
    if ["http://", "https://", "data:", "blob:"].iter().any(|p| s.starts_with(p)) {
        return s.to_owned();
    }
    if s.starts_with("/app_data/") || s.starts_with("/static/") {
        return public_urls::asset_url(s);
    }
    let root = crate::temp_files::abspath(&app_data.join("images"));
    let abs = crate::temp_files::abspath(Path::new(s));
    match abs.strip_prefix(&root) {
        Ok(rel) if !rel.as_os_str().is_empty() => {
            let rel: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            public_urls::asset_url(&format!("/app_data/images/{}", rel.join("/")))
        }
        _ => s.to_owned(),
    }
}

pub async fn insert(db: impl sqlx::SqliteExecutor<'_>, a: &ImageAsset) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO imageasset (id, created_at, is_uploaded, path, extras, owner_id) VALUES (?, ?, ?, ?, ?, ?)")
        .bind(uuid_db(a.id))
        .bind(time::to_db(a.created_at))
        .bind(a.is_uploaded)
        .bind(&a.path)
        .bind(a.extras.as_ref().map(Value::to_string))
        .bind(a.owner_id.map(uuid_db))
        .execute(db)
        .await?;
    Ok(())
}

/// Uploaded or generated images, newest first.
pub async fn list(db: &Db, owner: Owner, uploaded: bool) -> sqlx::Result<Vec<ImageAsset>> {
    let rows = sqlx::query(
        "SELECT * FROM imageasset WHERE is_uploaded = ? AND (? IS NULL OR owner_id = ?) ORDER BY created_at DESC",
    )
    .bind(uploaded)
    .bind(owner.db())
    .bind(owner.db())
    .fetch_all(db)
    .await?;
    Ok(rows.iter().filter_map(ImageAsset::from_row).collect())
}

pub async fn get(db: &Db, owner: Owner, id: uuid::Uuid) -> sqlx::Result<Option<ImageAsset>> {
    let row = sqlx::query("SELECT * FROM imageasset WHERE id = ? AND (? IS NULL OR owner_id = ?)")
        .bind(uuid_db(id))
        .bind(owner.db())
        .bind(owner.db())
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().and_then(ImageAsset::from_row))
}

pub async fn delete(db: &Db, id: uuid::Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM imageasset WHERE id = ?").bind(uuid_db(id)).execute(db).await?;
    Ok(())
}

pub const ALLOWED_UPLOAD_EXTENSIONS: &[&str] = &[".avif", ".bmp", ".gif", ".jpeg", ".jpg", ".png", ".tif", ".tiff", ".webp"];

/// Why an upload is not an acceptable image.
#[derive(Debug, PartialEq, Eq)]
pub enum ImageCheck {
    Invalid,
    Unsupported,
}

/// Pillow's `Image.open(...).format` check, from the file header: one of
/// AVIF, BMP, GIF, JPEG, PNG, TIFF, WEBP.
pub fn check_image(data: &[u8]) -> Result<(), ImageCheck> {
    use imagesize::{Compression, ImageType};
    let kind = imagesize::image_type(data).map_err(|_| ImageCheck::Invalid)?;
    imagesize::blob_size(data).map_err(|_| ImageCheck::Invalid)?;
    match kind {
        ImageType::Bmp
        | ImageType::Gif
        | ImageType::Jpeg
        | ImageType::Png
        | ImageType::Tiff
        | ImageType::Webp
        | ImageType::Heif(Compression::Av1) => Ok(()),
        _ => Err(ImageCheck::Unsupported),
    }
}
