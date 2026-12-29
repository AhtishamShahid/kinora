//! Runtime configuration, read once at startup from the same environment
//! variables the old stack used.

use std::path::{Path, PathBuf};

use clap::Parser;

/// Where data goes when nothing says otherwise.
pub const DEFAULT_DATA_DIR: &str = "/tmp/kinora";

#[derive(Debug, Clone, Parser)]
#[command(name = "kinora", version, about = "Kinora server")]
pub struct Config {
    /// Address to listen on.
    #[arg(long, env = "KINORA_LISTEN", default_value = "127.0.0.1:5001")]
    pub listen: String,

    /// Root for user data: database, exports, uploads, fonts, templates.
    #[arg(long, env = "APP_DATA_DIRECTORY", default_value = DEFAULT_DATA_DIR)]
    pub app_data_dir: PathBuf,

    /// Scratch space for uploads being processed.
    #[arg(long, env = "TEMP_DIRECTORY", default_value = DEFAULT_DATA_DIR)]
    pub temp_dir: PathBuf,

    /// Legacy/compatibility settings file (`userConfig.json`).
    #[arg(long, env = "USER_CONFIG_PATH")]
    pub user_config_path: Option<PathBuf>,

    /// Address of the database, `sqlite:///path/to/file.db`: only `SQLite` is supported.
    /// Defaults to `<app data>/fastapi.db`.
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    pub database_url: Option<String>,

    /// The administrator's account, once there is one.
    #[arg(skip)]
    pub admin: std::sync::Arc<std::sync::OnceLock<uuid::Uuid>>,

    /// Single-user mode without login (desktop).
    #[arg(long, env = "DISABLE_AUTH", value_parser = parse_truthy, default_value = "false")]
    pub disable_auth: bool,

    /// Names the server is reached by besides `localhost` and IP addresses, separated by commas;
    /// `*` for any. Only asked for without login (`auth::guard`).
    #[arg(long, env = "KINORA_ALLOWED_HOSTS", value_delimiter = ',')]
    pub allowed_hosts: Vec<String>,

    /// Hosts on this machine or a private network that pictures and webhooks may use, separated by
    /// commas; `*` for all (`foreign`).
    #[arg(long, env = "KINORA_PRIVATE_HOSTS", value_delimiter = ',')]
    pub private_hosts: Vec<String>,

    /// Bundled default templates (`<name>/template.json` + `static/`).
    #[arg(long, env = "KINORA_TEMPLATES_DIR", default_value = "templates")]
    pub templates_dir: PathBuf,

    /// Bundled static assets served at `/static`.
    #[arg(long, env = "KINORA_STATIC_DIR", default_value = "static")]
    pub static_dir: PathBuf,

    /// Icon search vector store (`data/icons/icons-vectorstore.bin`).
    #[arg(long, env = "KINORA_ICON_STORE", default_value = "data/icons/icons-vectorstore.bin")]
    pub icon_store: PathBuf,

    /// The icon search model (all-MiniLM-L6-v2): its directory or a
    /// fastembed cache holding it. Loaded on the first search.
    #[arg(long, env = "KINORA_FASTEMBED_ICON_CACHE_DIR", default_value = "fastembed_cache")]
    pub icon_model_dir: PathBuf,

    /// The web UI's public files (`/vendor/fonts` and other assets decks refer to); defaults to
    /// `servers/nextjs/public` next to the static directory (`servers/fastapi/static`).
    #[arg(long, env = "KINORA_NEXTJS_PUBLIC_DIR")]
    pub public_dir: Option<PathBuf>,

    /// The built web UI (`ui/dist`). Without it only the API is served.
    #[arg(long, env = "KINORA_UI_DIR")]
    pub ui_dir: Option<PathBuf>,

    /// Directories searched for the fixed fallback fonts before the system's, separated like `PATH`.
    #[arg(long, env = "KINORA_FONT_DIRS", value_parser = parse_dirs)]
    pub font_dirs: Option<Dirs>,

    /// Running inside the desktop app: no MCP server, sign-in callbacks on the loopback address only.
    #[arg(long, env = "KINORA_ELECTRON", value_parser = parse_truthy, default_value = "false")]
    pub desktop: bool,
}

/// Directories separated like `PATH`: by `:`, on Windows by `;`.
#[derive(Debug, Clone, Default)]
pub struct Dirs(pub Vec<PathBuf>);

#[allow(clippy::unnecessary_wraps)]
fn parse_dirs(s: &str) -> Result<Dirs, String> {
    Ok(Dirs(std::env::split_paths(s).filter(|d| !d.to_string_lossy().trim().is_empty()).collect()))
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
            // `%` and `?` mean something in a URL.
            let path = self.app_data_dir.join("fastapi.db").display().to_string().replace('%', "%25").replace('?', "%3F");
            format!("sqlite://{path}")
        })
    }

    #[must_use]
    pub fn public_dir(&self) -> PathBuf {
        if let Some(dir) = self.public_dir.as_deref().and_then(Path::to_str).map(str::trim).filter(|d| !d.is_empty()) {
            return dir.into();
        }
        let static_dir = crate::temp_files::abspath(&self.static_dir);
        static_dir.parent().and_then(Path::parent).map_or_else(|| "nextjs/public".into(), |servers| servers.join("nextjs").join("public"))
    }
}
