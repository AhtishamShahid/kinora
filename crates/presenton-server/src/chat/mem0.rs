//! MEM0 HOOK: the single place where chat reads or writes mem0 memory.
//!
//! Upstream stores chat turns (`CHAT_MEMORY_STORE`) and presentation context
//! (`MEM0_PRESENTATION_MEMORY_SERVICE`) in mem0 when `MEM0_ENABLED` is true.
//! The recordings and this port run with mem0 disabled, where every read
//! returns nothing and every write is a no-op. Porting mem0 means filling
//! in these functions; the callers already pass everything upstream passes.

use serde_json::Value;

/// `CHAT_MEMORY_STORE.load_history(presentation_id, conversation_id)`: the
/// legacy mem0 copy of a thread (`[(role, content)]`).
#[must_use]
pub fn chat_load_history(_presentation_id: uuid::Uuid, _conversation_id: uuid::Uuid) -> Vec<(String, String)> {
    Vec::new()
}

/// `CHAT_MEMORY_STORE.store_chat_turn(...)`.
pub fn chat_store_turn(_presentation_id: uuid::Uuid, _conversation_id: uuid::Uuid, _user: &str, _assistant: &str) {}

/// `CHAT_MEMORY_STORE.retrieve_context(...)`.
#[must_use]
pub fn chat_retrieve_context(_presentation_id: uuid::Uuid, _conversation_id: uuid::Uuid, _query: &str) -> String {
    String::new()
}

/// `MEM0_PRESENTATION_MEMORY_SERVICE.retrieve_context(presentation_id, query)`.
#[must_use]
pub fn presentation_retrieve_context(_presentation_id: uuid::Uuid, _query: &str) -> String {
    String::new()
}

/// `MEM0_PRESENTATION_MEMORY_SERVICE.store_generation_context(
/// extracted_document_text=...)` (chat attachments).
pub fn presentation_store_document_text(_presentation_id: uuid::Uuid, _text: &str) {}

/// `MEM0_PRESENTATION_MEMORY_SERVICE.store_slide_edit(...)`.
pub fn presentation_store_slide_edit(_presentation_id: uuid::Uuid, _slide_index: i64, _edit_prompt: &str, _content: &Value) {}

/// `MEM0_PRESENTATION_MEMORY_SERVICE.store_generated_outlines(...)`.
pub fn presentation_store_outlines(_presentation_id: uuid::Uuid, _outlines: &Value) {}
