//! LLM glue between the server and `presenton-llm`: configuration
//! resolution, provider error mapping, model discovery and the shared
//! helpers of the LLM call sites (ports of `utils/llm_config.py`,
//! `utils/llm_provider.py`, `services/configured_llm.py`,
//! `utils/llm_client_error_handler.py`, `utils/provider_errors.py`,
//! `utils/provider_error_messages.py`, `utils/model_availability.py`,
//! `utils/available_models.py`, `utils/get_dynamic_models.py`,
//! `utils/ollama.py`, `constants/supported_ollama_models.py` and
//! `utils/llm_utils.py`).
//!
//! Every outbound request goes through [`crate::outbound::url`].

pub mod available_models;
pub mod config;
pub mod configured;
pub mod dynamic_models;
pub mod env;
pub mod errors;
pub mod model_availability;
pub mod ollama;
pub mod provider;
pub mod urls;
pub mod utils;

pub use configured::{ResolvedLlm, resolve_configured_llm};
pub use env::LlmEnv;
pub use errors::{LlmCallError, LlmHttpError, ProviderHttpError, handle_llm_client_exceptions, normalize_provider_error};
