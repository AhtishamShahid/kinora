//! Call sites for work this module does not own. Each is one clearly marked
//! function so the owner can wire it without touching the pipelines.
//! The stubs stay `async`: the real implementations await.
#![allow(clippy::unused_async)]

use serde_json::Value;

use super::{GenError, GenResult};
use crate::auth::principal::Owner;
use crate::state::AppState;

// ------------------------------------------------------------------ export

/// `PresentationAndPath`: where an export was written.
#[derive(Debug, Clone)]
pub struct ExportedFile {
    pub presentation_id: uuid::Uuid,
    pub path: String,
}

/// `utils/export_utils.export_presentation`: render and store the export
/// (`crate::export`). The cookie the old stack handed its export runtime is
/// not needed: the deck is read in-process with the caller's owner scope.
pub async fn export_presentation(
    state: &AppState,
    owner: Owner,
    presentation_id: uuid::Uuid,
    title: &str,
    export_as: &str,
    _cookie_header: Option<&str>,
) -> GenResult<ExportedFile> {
    let path = crate::export::export_presentation(state, owner, presentation_id, title, export_as).await.map_err(GenError::Http)?;
    Ok(ExportedFile { presentation_id, path: path.display().to_string() })
}

// ------------------------------------------------------------------ mem0

/// What a `MEM0_PRESENTATION_MEMORY_SERVICE` call site does.
#[derive(Debug, Clone, Copy)]
pub enum Memory<'a> {
    /// `store_generation_context(presentation_id, system, user, documents, content, instructions)`.
    StoreGenerationContext {
        system: Option<&'a str>,
        user: Option<&'a str>,
        documents: Option<&'a str>,
        content: &'a str,
        instructions: Option<&'a str>,
    },
    /// `store_generated_outlines(presentation_id, outlines)`.
    StoreOutlines(&'a Value),
    /// `retrieve_context(presentation_id, prompt)`.
    RetrieveContext(&'a str),
    /// `store_slide_edit(presentation_id, index, prompt, content)`.
    StoreSlideEdit { index: i64, prompt: &'a str, content: &'a Value },
}

/// HOOK(mem0): every `MEM0_PRESENTATION_MEMORY_SERVICE` call of the
/// generation pipelines. mem0 is disabled in every supported configuration
/// so far (`MEM0_ENABLED=false`): stores do nothing and retrieval answers
/// `""`, which is what upstream's disabled service does.
pub async fn memory(_presentation_id: uuid::Uuid, op: Memory<'_>) -> String {
    match op {
        Memory::StoreGenerationContext { .. } | Memory::StoreOutlines(_) | Memory::RetrieveContext(_) | Memory::StoreSlideEdit { .. } => String::new(),
    }
}

// ------------------------------------------------------------------ documents

/// `DocumentsLoader(file_paths, language).load_documents()`.
pub async fn load_documents(state: &AppState, owner: Owner, paths: &[String], language: Option<&str>) -> GenResult<Vec<String>> {
    Ok(crate::documents::load_documents(state, owner, paths, language).await?)
}
