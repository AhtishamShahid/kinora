//! Presentation export (PPTX / PDF): the port of FastAPI's
//! `utils/export_utils.export_presentation` + `services/export_task_service`
//! and of the Next.js `/api/export-presentation` route's export, without
//! Node or export-core.
//!
//! * [`export_presentation`]: FastAPI's entry point (`/presentation/{id}/export`,
//!   `export_as` of generate / edit / derive / async tasks / MCP).
//! * [`export_for_next`]: the Next.js route's export.
//! * Files land in `<APP_DATA>/exports/users/<owner>/` (`exports/` in
//!   single-user mode) as `<stem>_<uuid4>.<ext>` ([`filename`]).

pub mod browser;
pub mod exporter;
pub mod filename;
pub mod native;
pub mod smart;

use std::path::{Path, PathBuf};

use serde_json::Value;

pub use exporter::{ExportError, Exporter, Format};

use crate::auth::principal::Owner;
use crate::error::ApiError;
use crate::presentations as pres;
use crate::state::AppState;

/// The presentation as `/api/export-presentation-data/{id}` serves it.
pub async fn presentation_json(state: &AppState, owner: Owner, id: uuid::Uuid) -> Result<Option<Value>, ApiError> {
    let Some(p) = pres::get(&state.db, owner, id).await? else { return Ok(None) };
    let slides = pres::slides(&state.db, owner, p.id).await?;
    Ok(Some(p.with_slides(&slides)))
}

/// `<APP_DATA>/exports[/users/<owner>]`.
fn exports_dir(state: &AppState, owner: Option<uuid::Uuid>) -> std::io::Result<PathBuf> {
    let app_data = crate::temp_files::abspath(&state.config.app_data_dir);
    crate::app_data::owned_dir(&app_data, "exports", Owner(owner))
}

/// Write `bytes` as `dir/name` (via a temporary sibling, so a reader never
/// sees a partial file), readable by the file server.
async fn write_export(dir: &Path, name: &str, bytes: Vec<u8>) -> std::io::Result<PathBuf> {
    let path = dir.join(name);
    let tmp = dir.join(format!(".{name}.partial"));
    tokio::fs::write(&tmp, bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).await?;
    }
    tokio::fs::rename(&tmp, &path).await?;
    Ok(path)
}

/// Render and store an export. `stem_source` is the already sanitised title
/// the export runtime names the file after.
async fn export_to_file(state: &AppState, owner: Owner, presentation: &Value, format: Format, stem_source: &str) -> Result<PathBuf, String> {
    let name = filename::export_file_name(stem_source, format.ext());
    let dir = exports_dir(state, owner.0).map_err(|e| format!("Failed to prepare the exports directory: {e}"))?;
    let bytes = Exporter::new(state, owner).render(presentation, format).await.map_err(|e| e.to_string())?;
    write_export(&dir, &name, bytes).await.map_err(|e| format!("Failed to write the export: {e}"))
}

/// `export_presentation(presentation_id, title, export_as, cookie_header)`.
/// Returns the absolute path of the written file (`PresentationAndPath.path`).
pub async fn export_presentation(state: &AppState, owner: Owner, id: uuid::Uuid, title: &str, export_as: &str) -> Result<PathBuf, ApiError> {
    let format = Format::parse(export_as).ok_or_else(|| ApiError::http(400, format!("Unsupported export format: {export_as}")))?;
    let name = title.trim();
    let name = if name.is_empty() { uuid::Uuid::new_v4().to_string() } else { name.to_owned() };
    let basename = filename::fastapi_basename(&name);
    // The old runtime loaded the deck through the API with the caller's
    // cookie; a deck it cannot see rendered as the page's error state.
    let presentation = presentation_json(state, owner, id).await?.ok_or_else(|| ApiError::http(500, "Export task failed. Presentation not found"))?;
    export_to_file(state, owner, &presentation, format, &basename).await.map_err(|e| ApiError::http(500, format!("Export task failed. {e}")))
}

/// The Next.js route's export: `title` through `sanitizeFilename`, the file in
/// the caller's export directory. Errors are the route's `error` message.
pub async fn export_for_next(state: &AppState, user: Option<uuid::Uuid>, id: &str, title: Option<&str>, format: Format) -> Result<PathBuf, String> {
    let owner = if state.config.disable_auth { Owner(None) } else { Owner(user) };
    let (presentation, stem) = load_for_next(state, owner, id, title, format).await?;
    export_to_file(state, owner, &presentation, format, &stem).await
}

/// The desktop app's export: the same document without a copy in the export directory, with its
/// file name. Only without login, where every deck is the user's.
pub async fn export_for_desktop(state: &AppState, id: &str, title: &str, format: Format) -> Result<(String, Vec<u8>), String> {
    if !state.config.disable_auth {
        return Err("Not available with login".to_owned());
    }
    let owner = Owner(None);
    let (presentation, stem) = load_for_next(state, owner, id, Some(title), format).await?;
    let bytes = Exporter::new(state, owner).render(&presentation, format).await.map_err(|e| e.to_string())?;
    let stem = if stem.is_empty() { "presentation" } else { &stem };
    Ok((format!("{stem}.{}", format.ext()), bytes))
}

/// The presentation and its file name without extension.
async fn load_for_next(state: &AppState, owner: Owner, id: &str, title: Option<&str>, format: Format) -> Result<(Value, String), String> {
    let stem = filename::next_sanitize_filename(title.unwrap_or("presentation"));
    let presentation = match crate::validate::parse_uuid(id).ok() {
        Some(uuid) => presentation_json(state, owner, uuid).await.map_err(|_| "Failed to load presentation".to_owned())?,
        None => None,
    };
    let presentation = presentation.ok_or_else(|| "Presentation not found".to_owned())?;
    // The old runtime wrote `<stem>_<uuid>.<ext>` and failed on names longer
    // than the file system allows (Next.js does not shorten titles).
    let runtime_name_len = filename::runtime_stem(&stem).len() + 1 + 36 + 1 + format.ext().len();
    if runtime_name_len > 255 {
        return Err("ENAMETOOLONG: name too long".to_owned());
    }
    Ok((presentation, stem))
}
