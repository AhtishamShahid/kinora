//! Kinora began as a rewrite of Presenton. What still has that name is here: names in databases and
//! settings, which must stay readable, and addresses of Presenton's.

pub use kinora_scene::upstream::MANUAL_POSITION;

/// The value of `LLM` that chose its service.
pub const SERVICE_PROVIDER: &str = "presenton";
/// The table that held the account there. Only migrations know it.
pub const SERVICE_TABLE: &str = "presenton_cloud_provider";
/// The public gallery, asked only where `KINORA_COMMUNITY_ENABLED` is set.
pub const COMMUNITY_API_URL: &str = "https://api.presenton.ai/api/v3/community/presentations";
/// Where nine icons of the bundled templates point to; `icons::bundled` has them.
pub const ICON_HOST: &str = "https://presenton-public-eu.s3.eu-central-1.amazonaws.com/";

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
