//! Presentation chat (`services/chat/*`): the tool-calling assistant that
//! reads and edits a deck, its conversation history and context budget.

pub mod py;
pub mod pydantic;
pub mod budget;
pub mod history;
pub mod mem0;
pub mod attachments;
pub mod memory;
pub mod prompts;
pub mod service;
pub mod slide_ui;
pub mod tools;
pub mod editor;
pub mod infographic;
pub mod jsonschema;
pub mod repairs;
pub mod template_content;
pub mod ui_edit;
