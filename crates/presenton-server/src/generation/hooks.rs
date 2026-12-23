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
/// generation pipelines, served by [`crate::memory`] (stores answer `""`;
/// with memory off, retrieval answers `""` too, as upstream's disabled service).
pub async fn memory(presentation_id: uuid::Uuid, op: Memory<'_>) -> String {
    let mem = crate::memory::global();
    match op {
        Memory::StoreGenerationContext { system, user, documents, content, instructions } => {
            mem.store_generation_context(presentation_id, system, user, documents, Some(content), instructions).await;
            String::new()
        }
        Memory::StoreOutlines(outlines) => {
            mem.store_generated_outlines(presentation_id, (!outlines.is_null()).then_some(outlines)).await;
            String::new()
        }
        Memory::RetrieveContext(query) => mem.retrieve_context(presentation_id, query).await,
        Memory::StoreSlideEdit { index, prompt, content } => {
            mem.store_slide_edit(presentation_id, Some(index), prompt, content).await;
            String::new()
        }
    }
}

/// The `message_content_to_text` of the outline call's system and user
/// messages (`get_outline_messages`), as upstream stores them in memory.
#[must_use]
pub fn outline_prompts(params: &super::outline::OutlineParams) -> (Option<String>, Option<String>) {
    let messages = params.messages();
    let text = |m: Option<&presenton_llm::Message>| match m? {
        presenton_llm::Message::System { content } => Some(content.clone()).filter(|c| !c.is_empty()),
        presenton_llm::Message::User { content } => crate::llm::utils::message_content_to_text(content),
        _ => None,
    };
    (text(messages.first()), text(messages.get(1)))
}

// ------------------------------------------------------------------ documents

/// `DocumentsLoader(file_paths, language).load_documents()`.
pub async fn load_documents(state: &AppState, owner: Owner, paths: &[String], language: Option<&str>) -> GenResult<Vec<String>> {
    Ok(crate::documents::load_documents(state, owner, paths, language).await?)
}
