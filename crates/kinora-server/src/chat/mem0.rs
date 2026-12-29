//! MEM0 HOOK: the single place where chat reads or writes mem0 memory
//! (`CHAT_MEMORY_STORE` and `MEM0_PRESENTATION_MEMORY_SERVICE`), served by
//! [`crate::memory`]. With memory off every read returns nothing and every
//! write is a no-op, as upstream.

use serde_json::Value;

use crate::memory::global;

/// `CHAT_MEMORY_STORE.load_history(presentation_id, conversation_id)`: the
/// legacy mem0 copy of a thread (`[(role, content)]`).
pub async fn chat_load_history(presentation_id: uuid::Uuid, conversation_id: uuid::Uuid) -> Vec<(String, String)> {
    global().load_chat_history(presentation_id, conversation_id).await
}

/// `CHAT_MEMORY_STORE.store_chat_turn(...)`.
pub async fn chat_store_turn(presentation_id: uuid::Uuid, conversation_id: uuid::Uuid, user: &str, assistant: &str) {
    global().store_chat_turn(presentation_id, conversation_id, user, assistant).await;
}

/// `CHAT_MEMORY_STORE.retrieve_context(...)`.
pub async fn chat_retrieve_context(presentation_id: uuid::Uuid, conversation_id: uuid::Uuid, query: &str) -> String {
    global().retrieve_chat_context(presentation_id, conversation_id, query).await
}

/// `MEM0_PRESENTATION_MEMORY_SERVICE.retrieve_context(presentation_id, query)`.
pub async fn presentation_retrieve_context(presentation_id: uuid::Uuid, query: &str) -> String {
    global().retrieve_context(presentation_id, query).await
}

/// `MEM0_PRESENTATION_MEMORY_SERVICE.store_generation_context(
/// extracted_document_text=...)` (chat attachments).
pub async fn presentation_store_document_text(presentation_id: uuid::Uuid, text: &str) {
    global().store_generation_context(presentation_id, None, None, Some(text), None, None).await;
}

/// `MEM0_PRESENTATION_MEMORY_SERVICE.store_slide_edit(...)`.
pub async fn presentation_store_slide_edit(presentation_id: uuid::Uuid, slide_index: i64, edit_prompt: &str, content: &Value) {
    global().store_slide_edit(presentation_id, Some(slide_index), edit_prompt, content).await;
}

/// `MEM0_PRESENTATION_MEMORY_SERVICE.store_generated_outlines(...)`.
pub async fn presentation_store_outlines(presentation_id: uuid::Uuid, outlines: &Value) {
    global().store_generated_outlines(presentation_id, (!outlines.is_null()).then_some(outlines)).await;
}
