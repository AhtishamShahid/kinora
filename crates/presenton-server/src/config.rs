//! Runtime configuration, read once at startup from the same environment
//! variables the old stack used.

use std::path::PathBuf;

use clap::Parser;

#[derive(Debug, Clone, Parser)]
#[command(name = "presenton", version, about = "Presenton server")]
pub struct Config {
    /// Address to listen on.
    #[arg(long, env = "PRESENTON_LISTEN", default_value = "127.0.0.1:5001")]
    pub listen: String,

    /// Root for user data: database, exports, uploads, fonts, templates.
    #[arg(long, env = "APP_DATA_DIRECTORY", default_value = "/tmp/presenton")]
    pub app_data_dir: PathBuf,

    /// Scratch space for uploads being processed.
    #[arg(long, env = "TEMP_DIRECTORY", default_value = "/tmp/presenton")]
    pub temp_dir: PathBuf,

    /// Legacy/compatibility settings file (`userConfig.json`).
    #[arg(long, env = "USER_CONFIG_PATH")]
    pub user_config_path: Option<PathBuf>,

    /// Database URL; defaults to SQLite at `<app data>/fastapi.db`.
    #[arg(long, env = "DATABASE_URL")]
    pub database_url: Option<String>,

    /// Single-user mode without login (desktop).
    #[arg(long, env = "DISABLE_AUTH", value_parser = parse_truthy, default_value = "false")]
    pub disable_auth: bool,

    /// Bundled default templates (`<name>/template.json` + `static/`).
    #[arg(long, env = "PRESENTON_TEMPLATES_DIR", default_value = "templates")]
    pub templates_dir: PathBuf,

    /// Bundled static assets served at `/static`.
    #[arg(long, env = "PRESENTON_STATIC_DIR", default_value = "static")]
    pub static_dir: PathBuf,

    /// Icon search vector store (`data/icons/icons-vectorstore.bin`).
    #[arg(long, env = "PRESENTON_ICON_STORE", default_value = "data/icons/icons-vectorstore.bin")]
    pub icon_store: PathBuf,

    /// The icon search model (all-MiniLM-L6-v2): its directory or a
    /// fastembed cache holding it. Loaded on the first search.
    #[arg(long, env = "PRESENTON_FASTEMBED_ICON_CACHE_DIR", default_value = "fastembed_cache")]
    pub icon_model_dir: PathBuf,
}

/// The old stack's `_is_truthy`: true/1/yes/on, case-insensitive.
#[allow(clippy::unnecessary_wraps)]
fn parse_truthy(s: &str) -> Result<bool, String> {
    Ok(is_truthy(s))
}

#[must_use]
pub fn is_truthy(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on")
}

impl Config {
    #[must_use]
    pub fn database_url(&self) -> String {
        self.database_url.clone().unwrap_or_else(|| {
            format!("sqlite://{}", self.app_data_dir.join("fastapi.db").display())
        })
    }
}
