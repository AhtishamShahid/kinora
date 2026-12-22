//! HOOK(documents): the chat's `DocumentsLoader` calls.
//!
//! Upstream loads chat attachments and a deck's source files with
//! `DocumentsLoader([path], language).load_documents()`. The documents
//! module (`crate::documents::load_documents`) is being ported separately;
//! until it is registered this bridge resolves the path exactly like
//! `TEMP_FILE_SERVICE.resolve_existing_temp_paths` (same 400/404 errors)
//! and reads the file as UTF-8 text, which is what the loader does for
//! `.txt` and other pass-through text files. Swap the body for
//! `crate::documents::load_documents(state, owner, &[path], language)`.

use crate::auth::principal::Owner;
use crate::error::ApiError;
use crate::state::AppState;

/// The parsed text of one document, or the error the loader raised.
pub async fn load_document_api(state: &AppState, owner: Owner, path: &str, _language: Option<&str>) -> Result<String, ApiError> {
    let resolved = crate::temp_files::resolve(&state.config.temp_dir, owner, path, true)?;
    let bytes = tokio::fs::read(&resolved).await.map_err(|e| ApiError::Internal(e.into()))?;
    String::from_utf8(bytes).map_err(|_| {
        let name = resolved.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        ApiError::http(500, format!("Failed to parse document {name}: unsupported in this build"))
    })
}

/// [`load_document_api`] with the error as `str(exc)`.
pub async fn load_document(state: &AppState, owner: Owner, path: &str, language: Option<&str>) -> Result<String, String> {
    load_document_api(state, owner, path, language).await.map_err(|e| match e {
        ApiError::Http { detail, .. } => detail.as_str().map_or_else(|| detail.to_string(), str::to_owned),
        other => other.to_string(),
    })
}
