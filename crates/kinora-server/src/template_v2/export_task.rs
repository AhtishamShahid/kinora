//! `services/export_task_service.py`, without the Node export runtime: the
//! template pipeline's PPTX-to-JSON conversion is the native reader
//! (`kinora_pptx::reader`) and its JSON-to-image slide previews are
//! rendered natively (`kinora-scene` layout + `kinora-render` raster,
//! approved deviation `export-preview-raster`). The orchestration around
//! them (asset localisation, output scoping, permissions) is ported as is.
//!
//! The runtime's environment variables (`EXPORT_PACKAGE_ROOT`,
//! `LITEPARSE_NODE_BINARY`, `PUPPETEER_TMP_DIR`, `PUPPETEER_CACHE_DIR`) are
//! accepted and ignored; nothing here starts a process.

// Line-by-line port of the upstream Python module: its control flow and
// naming are kept so the two can be compared side by side.
#![allow(clippy::single_match_else, clippy::unnecessary_wraps)]

use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{Map, Value, json};

use crate::auth::principal::Owner;
use crate::error::ApiError;
use crate::state::AppState;

type Res<T> = Result<T, ApiError>;

fn http(status: u16, detail: impl Into<String>) -> ApiError {
    ApiError::http(status, detail)
}

/// `tempfile.mkdtemp(prefix=..., dir=...)`, removed when dropped
/// (`shutil.rmtree(temp_dir, ignore_errors=True)`).
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn create(parent: &Path, prefix: &str) -> std::io::Result<Self> {
        std::fs::create_dir_all(parent)?;
        loop {
            let name = format!("{prefix}{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            let path = parent.join(name);
            match std::fs::create_dir(&path) {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt as _;
                        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
                    }
                    return Ok(Self(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `finalize_export_permissions` (group and mode bits of generated files).
pub fn finalize_permissions(path: &Path, recursive: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let set = |p: &Path| {
            if let Ok(meta) = std::fs::symlink_metadata(p) {
                if meta.file_type().is_symlink() {
                    return;
                }
                let mode = if meta.is_dir() { 0o750 | (meta.permissions().mode() & 0o3000) } else { 0o640 };
                let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode));
            }
        };
        set(path);
        if recursive && path.is_dir() {
            for entry in walk(path) {
                set(&entry);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, recursive);
    }
}

#[cfg(unix)]
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() && !p.is_symlink() {
                out.extend(walk(&p));
            }
            out.push(p);
        }
    }
    out
}

fn mime_for(path: &Path) -> String {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" | "jpe" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/vnd.microsoft.icon",
        "tif" | "tiff" => "image/tiff",
        "avif" => "image/avif",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
    .to_owned()
}

/// `_localize_json_image_assets`.
fn localize_image_assets(state: &AppState, owner: Owner, value: &Value, cache: &mut std::collections::HashMap<PathBuf, String>) -> Value {
    match value {
        Value::Array(a) => Value::Array(a.iter().map(|v| localize_image_assets(state, owner, v, cache)).collect()),
        Value::Object(m) => {
            let mut localized: Map<String, Value> = m.iter().map(|(k, v)| (k.clone(), localize_image_assets(state, owner, v, cache))).collect();
            if localized.get("type").and_then(Value::as_str) != Some("image") {
                return Value::Object(localized);
            }
            let Some(source) = localized.get("data").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned) else {
                return Value::Object(localized);
            };
            let candidate = if source.starts_with("http://") || source.starts_with("https://") {
                let rest = source.split_once("://").map_or("", |(_, r)| r);
                let raw = rest.find('/').map_or("", |i| &rest[i..]);
                percent_encoding::percent_decode_str(raw.split(['?', '#']).next().unwrap_or("")).decode_utf8_lossy().into_owned()
            } else if !source.contains("://") && (source.starts_with("/app_data/") || source.starts_with("/static/")) {
                source.clone()
            } else {
                return Value::Object(localized);
            };
            if !(candidate.starts_with("/app_data/") || candidate.starts_with("/static/")) {
                return Value::Object(localized);
            }
            let Some(resolved) = super::llm::resolve_app_path_to_filesystem(state, owner, &candidate) else {
                return Value::Object(localized);
            };
            let uri = if let Some(u) = cache.get(&resolved) {
                u.clone()
            } else {
                let Ok(data) = std::fs::read(&resolved) else {
                    return Value::Object(localized);
                };
                let u = format!("data:{};base64,{}", mime_for(&resolved), base64::engine::general_purpose::STANDARD.encode(data));
                cache.insert(resolved, u.clone());
                u
            };
            localized.insert("data".into(), Value::String(uri));
            Value::Object(localized)
        }
        other => other.clone(),
    }
}

/// `render_jsons_to_images`: one PNG per slide (`width`×`height`), rendered
/// natively from the slide JSON (Template V2 UI, as `pptx-to-json` writes it).
pub async fn render_jsons_to_images(state: &AppState, owner: Owner, data: &[Value], width: i64, height: i64, fonts: Option<&Map<String, Value>>) -> Res<Vec<Vec<u8>>> {
    if data.is_empty() {
        return Err(http(400, "At least one JSON slide is required"));
    }
    if width <= 0 || height <= 0 {
        return Err(http(400, "JSON-to-images dimensions must be positive"));
    }
    let (Ok(w), Ok(h)) = (u32::try_from(width), u32::try_from(height)) else {
        return Err(http(400, "JSON-to-images dimensions must be positive"));
    };
    let mut cache = std::collections::HashMap::new();
    let jsons: Vec<Value> = data.iter().map(|s| localize_image_assets(state, owner, s, &mut cache)).collect();
    drop(cache);
    let fonts = fonts.filter(|f| !f.is_empty()).cloned();
    let res = crate::export::native::NativeResources::new(state, owner);
    let started = std::time::Instant::now();
    let out = tokio::task::spawn_blocking(move || crate::export::native::render_ui_previews(&res, &jsons, w, h, fonts.as_ref()))
        .await
        .map_err(|e| http(500, format!("Failed to run export task: {e}")))?
        .map_err(|e| http(500, format!("Export task failed. {e}")))?;
    tracing::info!(slides = out.len(), ms = started.elapsed().as_millis(), "[export_runtime] JSON-to-images rendered natively");
    if out.len() != data.len() {
        return Err(http(500, "JSON-to-images export task produced invalid output"));
    }
    Ok(out)
}

/// `convert_pptx_to_json`: the `{"layouts": [...]}` document.
pub async fn convert_pptx_to_json(state: &AppState, owner: Owner, pptx_path: &Path) -> Res<Value> {
    if !pptx_path.is_file() {
        return Err(http(400, format!("PPTX not found: {}", pptx_path.display())));
    }
    // Native reader (formerly the Node runtime's `pptx-to-json` task): writes
    // `<app_data>/pptx-to-json/<uuid>/{presentation.json,fonts/,images/}`.
    let out_dir = state.config.app_data_dir.join("pptx-to-json").join(uuid::Uuid::new_v4().to_string());
    let source = pptx_path.to_path_buf();
    let out = tokio::task::spawn_blocking(move || kinora_pptx::reader::convert_file(&source, &out_dir))
        .await
        .map_err(|e| http(500, format!("Failed to run export task: {e}")))?
        .map_err(|e| http(500, format!("PPTX-to-JSON conversion failed: {e}")))?;
    let text = std::fs::read_to_string(&out).map_err(|e| http(500, format!("Failed to run export task: {e}")))?;
    let data: Value = serde_json::from_str(&text).map_err(|_| http(500, "PPTX-to-JSON export produced invalid JSON output"))?;
    let data = absolutize_conversion_asset_urls(state, &out, data, "pptx-to-json")?;
    let data = scope_conversion_artifacts(state, owner, &out, data, "pptx-to-json")?;
    // `PptxToJsonDocument(**output_data)`: `layouts: list[dict]`.
    let valid = data.get("layouts").and_then(Value::as_array).is_some_and(|l| l.iter().all(Value::is_object));
    if !valid {
        return Err(http(500, "PPTX-to-JSON export produced invalid output"));
    }
    Ok(json!({"layouts": data["layouts"]}))
}

fn rewrite_strings(v: Value, f: &dyn Fn(&str) -> Option<String>) -> Value {
    match v {
        Value::String(s) => f(&s).map_or(Value::String(s), Value::String),
        Value::Array(a) => Value::Array(a.into_iter().map(|x| rewrite_strings(x, f)).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, x)| (k, rewrite_strings(x, f))).collect()),
        other => other,
    }
}

/// `_absolutize_conversion_asset_urls`.
fn absolutize_conversion_asset_urls(state: &AppState, output: &Path, data: Value, root_name: &str) -> Res<Value> {
    let artifact_dir = crate::temp_files::canonicalize(output.parent().unwrap_or(output)).unwrap_or_default();
    let session_id = artifact_dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let expected_root = crate::temp_files::canonicalize(state.config.app_data_dir.join(root_name)).unwrap_or_default();
    if artifact_dir.parent() != Some(expected_root.as_path()) || session_id == "users" {
        return Ok(data);
    }
    let source_url = format!("/app_data/{root_name}/{session_id}");
    Ok(rewrite_strings(data, &|value| {
        let normalized = value.replace('\\', "/");
        let path_value = normalized.split('#').next().unwrap_or("").split('?').next().unwrap_or("");
        if !(path_value.starts_with("images/") || path_value.starts_with("fonts/")) {
            return None;
        }
        let resolved = normalize_path(&artifact_dir.join(path_value));
        resolved.starts_with(&artifact_dir).then(|| format!("{source_url}/{normalized}"))
    }))
}

/// Lexical `os.path.normpath` (upstream's `realpath`; converter output holds
/// no symlinks).
fn normalize_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// `_scope_conversion_artifacts`: move per-owner conversions under
/// `<root>/users/<owner>/` and rewrite their paths and URLs.
fn scope_conversion_artifacts(state: &AppState, owner: Owner, output: &Path, data: Value, root_name: &str) -> Res<Value> {
    let Some(owner_id) = owner.0 else {
        finalize_permissions(output.parent().unwrap_or(output), true);
        return Ok(data);
    };
    let owner_id = owner_id.hyphenated().to_string();
    let source_dir = crate::temp_files::canonicalize(output.parent().unwrap_or(output)).unwrap_or_default();
    let session_id = source_dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let source_root = crate::temp_files::canonicalize(state.config.app_data_dir.join(root_name)).unwrap_or_else(|_| state.config.app_data_dir.join(root_name));
    let owner_root = source_root.join("users").join(&owner_id);
    let parent = source_dir.parent().map(Path::to_path_buf).unwrap_or_default();
    if (parent != source_root && parent != owner_root) || session_id == "users" {
        return Err(http(500, "Conversion task returned an output outside its asset directory"));
    }
    let target_dir = owner_root.join(&session_id);
    std::fs::create_dir_all(&owner_root).map_err(|e| http(500, format!("Failed to run export task: {e}")))?;
    if target_dir != source_dir {
        std::fs::rename(&source_dir, &target_dir).map_err(|e| http(500, format!("Failed to run export task: {e}")))?;
    }
    finalize_permissions(&target_dir, true);
    let (sd, td) = (source_dir.to_string_lossy().into_owned(), target_dir.to_string_lossy().into_owned());
    let source_url = format!("/app_data/{root_name}/{session_id}");
    let target_url = format!("/app_data/{root_name}/users/{owner_id}/{session_id}");
    Ok(rewrite_strings(data, &|v| {
        let r = v.replace(&sd, &td).replace(&source_url, &target_url);
        (r != v).then_some(r)
    }))
}
