//! Call sites for work this module does not own. Each is one clearly marked
//! function so the owner can wire it without touching the pipelines.
//! The stubs stay `async`: the real implementations await.
#![allow(clippy::unused_async)]

use serde_json::Value;

use super::{GenError, GenResult};
use crate::auth::principal::Owner;
use crate::error::ApiError;
use crate::state::AppState;

// ------------------------------------------------------------------ export

/// `PresentationAndPath`: where an export was written.
#[derive(Debug, Clone)]
pub struct ExportedFile {
    pub presentation_id: uuid::Uuid,
    pub path: String,
}

/// HOOK(export, phase 3): `utils/export_utils.export_presentation`.
///
/// Not ported yet: PPTX/PDF export is phase 3. Until then every caller gets
/// the error the old stack answered when its export runtime was missing.
pub async fn export_presentation(
    _state: &AppState,
    _owner: Owner,
    _presentation_id: uuid::Uuid,
    _title: &str,
    _export_as: &str,
    _cookie_header: Option<&str>,
) -> GenResult<ExportedFile> {
    Err(GenError::Http(ApiError::http(500, "Presentation export is not available")))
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
