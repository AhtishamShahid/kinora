//! Kinora began as a rewrite of Presenton. What still has that name is here: names in databases and
//! settings, which must stay readable, and Presenton's own service.

pub use kinora_scene::upstream::MANUAL_POSITION;

/// The service's identifier as a provider in the settings (`LLM`), and its name.
pub const CLOUD_PROVIDER: &str = "presenton";
pub const CLOUD_NAME: &str = "Presenton Cloud";
/// Who signs its tokens, and the address of its API.
pub const CLOUD_ISSUER: &str = "https://api.presenton.ai";
pub const CLOUD_CLIENT_ID: &str = "ptc_presenton_open_source";
pub const COMMUNITY_API_URL: &str = "https://api.presenton.ai/api/v3/community/presentations";
/// The table with the account, and what its encryption key is derived from.
pub const CLOUD_TABLE: &str = "presenton_cloud_provider";
pub const CLOUD_KEY_CONTEXT: &[u8] = b"presenton-oauth-credentials-v1:";

/// API keys made before the change of name.
pub const API_KEY_PREFIX: &str = "sk-presenton-";
/// The collection memories are filed under.
pub const MEMORY_COLLECTION: &str = "presenton_memories";

const VARIABLE_PREFIX: &str = "PRESENTON_";

/// Tells about environment variables that are set under their former names, which nothing reads.
pub fn warn_about_variables() {
    for (name, _) in std::env::vars_os() {
        if let Some(rest) = name.to_str().and_then(|n| n.strip_prefix(VARIABLE_PREFIX)) {
            tracing::warn!("{VARIABLE_PREFIX}{rest} is ignored: its name is KINORA_{rest} now");
        }
    }
}
