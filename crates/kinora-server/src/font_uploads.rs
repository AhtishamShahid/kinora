//! Uploaded fonts (`font_uploads`): shared by all users, files under
//! `<app_data>/fonts/`. Port of the table side of `utils/font_uploads.py`.

use std::path::{Path, PathBuf};

use chrono::NaiveDateTime;
use serde_json::{Map, Value, json};
use sqlx::Row;

use crate::db::{Db, uuid_db, uuid_from_db};
use crate::time;

#[derive(Debug, Clone, PartialEq)]
pub struct FontUpload {
    pub id: uuid::Uuid,
    pub created_at: NaiveDateTime,
    pub filename: String,
    pub path: String,
    pub normalized_family_name: String,
    pub family_name: Option<String>,
    pub subfamily_name: Option<String>,
    pub full_name: Option<String>,
    pub postscript_name: Option<String>,
    pub weight_class: Option<i64>,
    pub width_class: Option<i64>,
    pub format: Option<String>,
    pub size_bytes: i64,
    pub extras: Option<Map<String, Value>>,
}

impl FontUpload {
    fn from_row(r: &sqlx::sqlite::SqliteRow) -> Option<Self> {
        let extras: Option<String> = r.try_get("extras").ok()?;
        Some(Self {
            id: uuid_from_db(&r.try_get::<String, _>("id").ok()?)?,
            created_at: time::from_db(&r.try_get::<String, _>("created_at").ok()?)?,
            filename: r.try_get("filename").ok()?,
            path: r.try_get("path").ok()?,
            normalized_family_name: r.try_get("normalized_family_name").ok()?,
            family_name: r.try_get("family_name").ok()?,
            subfamily_name: r.try_get("subfamily_name").ok()?,
            full_name: r.try_get("full_name").ok()?,
            postscript_name: r.try_get("postscript_name").ok()?,
            weight_class: r.try_get("weight_class").ok()?,
            width_class: r.try_get("width_class").ok()?,
            format: r.try_get("format").ok()?,
            size_bytes: r.try_get("size_bytes").ok()?,
            extras: extras.and_then(|e| match serde_json::from_str(&e) {
                Ok(Value::Object(m)) => Some(m),
                _ => None,
            }),
        })
    }

    /// `_font_upload_filesystem_path`: stored paths may be relative to app data.
    #[must_use]
    pub fn file(&self, app_data: &Path) -> PathBuf {
        let p = Path::new(&self.path);
        if p.is_absolute() { p.to_path_buf() } else { app_data.join(p) }
    }

    /// `get_font_upload_url`.
    #[must_use]
    pub fn url(&self, app_data: &Path) -> String {
        path_to_url(&self.file(app_data), app_data)
    }

    /// `FontUploadInfo`.
    #[must_use]
    pub fn info(&self, app_data: &Path) -> Value {
        json!({
            "id": self.id.hyphenated().to_string(),
            "filename": self.filename,
            "path": self.path,
            "family_name": self.family_name,
            "subfamily_name": self.subfamily_name,
            "full_name": self.full_name,
            "postscript_name": self.postscript_name,
            "normalized_family_name": self.normalized_family_name,
            "weight_class": self.weight_class,
            "width_class": self.width_class,
            "format": self.format,
            "size_bytes": self.size_bytes,
            "url": self.url(app_data),
        })
    }
}

/// `_font_path_to_url`: a file under app data as `/app_data/...`, else the path.
#[must_use]
pub fn path_to_url(path: &Path, app_data: &Path) -> String {
    let abs = crate::temp_files::abspath(path);
    let root = crate::temp_files::abspath(app_data);
    match abs.strip_prefix(&root) {
        Ok(rel) => {
            let rel: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            crate::public_urls::asset_url(&format!("/app_data/{}", rel.join("/")))
        }
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

pub async fn insert(db: &Db, f: &FontUpload) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO font_uploads (id, created_at, filename, path, normalized_family_name, family_name, subfamily_name, \
         full_name, postscript_name, weight_class, width_class, format, size_bytes, extras) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(uuid_db(f.id))
    .bind(time::to_db(f.created_at))
    .bind(&f.filename)
    .bind(&f.path)
    .bind(&f.normalized_family_name)
    .bind(&f.family_name)
    .bind(&f.subfamily_name)
    .bind(&f.full_name)
    .bind(&f.postscript_name)
    .bind(f.weight_class)
    .bind(f.width_class)
    .bind(&f.format)
    .bind(f.size_bytes)
    .bind(f.extras.as_ref().map(|m| Value::Object(m.clone()).to_string()))
    .execute(db)
    .await?;
    Ok(())
}

/// All uploads, newest first.
pub async fn list(db: &Db) -> sqlx::Result<Vec<FontUpload>> {
    let rows = sqlx::query("SELECT * FROM font_uploads ORDER BY created_at DESC").fetch_all(db).await?;
    Ok(rows.iter().filter_map(FontUpload::from_row).collect())
}

/// Stored paths (for the on-disk backfill).
pub async fn paths(db: &Db) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT path FROM font_uploads").fetch_all(db).await
}

/// By file name or id (`delete_font_upload`'s lookup); first match.
pub async fn find(db: &Db, identifier: &str) -> sqlx::Result<Option<FontUpload>> {
    let id = uuid::Uuid::parse_str(identifier).ok().map(uuid_db);
    let row = sqlx::query("SELECT * FROM font_uploads WHERE filename = ? OR (? IS NOT NULL AND id = ?) LIMIT 1")
        .bind(identifier)
        .bind(&id)
        .bind(&id)
        .fetch_optional(db)
        .await?;
    Ok(row.as_ref().and_then(FontUpload::from_row))
}

/// Uploads whose normalized family is one of `names`, newest first.
pub async fn by_families(db: &Db, names: &[String]) -> sqlx::Result<Vec<FontUpload>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let marks = vec!["?"; names.len()].join(", ");
    let sql = format!("SELECT * FROM font_uploads WHERE normalized_family_name IN ({marks}) ORDER BY created_at DESC");
    let mut q = sqlx::query(&sql);
    for n in names {
        q = q.bind(n);
    }
    Ok(q.fetch_all(db).await?.iter().filter_map(FontUpload::from_row).collect())
}

pub async fn delete(db: &Db, id: uuid::Uuid) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM font_uploads WHERE id = ?").bind(uuid_db(id)).execute(db).await?;
    Ok(())
}

/// `get_fonts_directory`.
pub fn fonts_dir(app_data: &Path) -> std::io::Result<PathBuf> {
    let d = app_data.join("fonts");
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

pub const ALLOWED_EXTENSIONS: &[&str] = &[".eot", ".fntdata", ".otf", ".ttc", ".ttf", ".woff", ".woff2"];

/// `FONT_CONTENT_TYPES`.
#[must_use]
pub fn content_type(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".eot" => "application/vnd.ms-fontobject",
        ".fntdata" => "application/octet-stream",
        ".otf" => "font/otf",
        ".ttc" => "font/collection",
        ".ttf" => "font/ttf",
        ".woff" => "font/woff",
        ".woff2" => "font/woff2",
        _ => return None,
    })
}

/// `Path(name).suffix` / `.stem` (a leading dot alone is not a suffix).
#[must_use]
pub fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 && name[..i].chars().any(|c| c != '.') && i + 1 < name.len() => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// `_build_font_upload_from_path`: `Err` is the exact 400 detail.
pub fn build_from_path(path: &Path, filename: Option<&str>) -> Result<FontUpload, String> {
    let shown = filename.map_or_else(|| path.to_string_lossy().into_owned(), str::to_owned);
    let detail = crate::fonts::font_details(path).map_err(|e| format!("Failed to extract font info for '{shown}': {e}"))?;
    let (family, normalized) = crate::fonts::upload_family_names(&detail, path, &shown)?;
    let extras = detail.extras();
    Ok(FontUpload {
        id: uuid::Uuid::new_v4(),
        created_at: time::now(),
        filename: filename.map_or_else(
            || path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            str::to_owned,
        ),
        path: path.to_string_lossy().into_owned(),
        normalized_family_name: normalized,
        family_name: Some(detail.family_name.clone().unwrap_or(family)),
        subfamily_name: detail.subfamily_name,
        full_name: detail.full_name,
        postscript_name: detail.postscript_name,
        weight_class: detail.weight_class.map(i64::from),
        width_class: detail.width_class.map(i64::from),
        format: detail.format,
        size_bytes: i64::try_from(detail.size_bytes).unwrap_or(i64::MAX),
        extras: Some(extras),
    })
}

/// `backfill_font_uploads_from_disk`: register font files dropped into the
/// fonts directory by hand (or by an older version).
pub async fn backfill(db: &Db, app_data: &Path) -> anyhow::Result<()> {
    let dir = fonts_dir(app_data)?;
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter(|p| ALLOWED_EXTENSIONS.contains(&split_name(&p.file_name().unwrap_or_default().to_string_lossy()).1.to_lowercase().as_str()))
        .collect();
    if candidates.is_empty() {
        return Ok(());
    }
    candidates.sort();
    let existing = paths(db).await?;
    let existing_abs: Vec<PathBuf> =
        existing.iter().map(Path::new).filter(|p| p.is_absolute()).map(crate::temp_files::abspath).collect();
    for path in candidates {
        let as_str = path.to_string_lossy();
        if existing.iter().any(|e| *e == as_str) || existing_abs.contains(&crate::temp_files::abspath(&path)) {
            continue;
        }
        let p = path.clone();
        if let Ok(row) = tokio::task::spawn_blocking(move || build_from_path(&p, None)).await? {
            insert(db, &row).await?;
        }
    }
    Ok(())
}
