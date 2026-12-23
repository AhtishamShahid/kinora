//! LLM provider clients for Presenton.
//!
//! A Rust port of the public behaviour of the `llmai` Python package
//! (version 0.3.17, Apache-2.0; see NOTICE) that Presenton's backend uses:
//! provider configs, `generate` (blocking and streaming), tool calls,
//! structured output, reasoning controls, generation defaults and model
//! capabilities, the bundled model catalog, live model listing and error
//! classification. Requests are content-equivalent to what llmai and the
//! provider SDKs send.

pub mod client;
pub mod error;
pub mod generation;
pub mod http;
pub mod models;
pub mod providers;
pub mod py;
pub mod pyjson;
pub mod schema;
pub mod types;

pub use client::{ApiType, Client, EventStream, GenerateRequest, ProviderConfig, VertexCredentials};
pub use error::{Cause, ErrorKind, LlmError};
pub use generation::{
    Effort, GenerationDefaults, HistoryMode, ModelCapabilities, PreparedGeneration, Profile, ReasoningConfig,
    ReasoningEffort, Summary, TraceMode, ValidationMode,
};
pub use types::{
    AssistantMessage, ContentPart, LlmTool, Message, Output, ReasoningItem, Response, ResponseFormat, StreamEvent,
    Tool, ToolCall, ToolChoice, ToolChoiceMode, Usage,
};
