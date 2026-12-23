//! Presenton server: the HTTP API, static assets and MCP in one process.

pub mod app_data;
pub mod async_tasks;
pub mod auth;
pub mod bootstrap;
pub mod chat;
pub mod codex;
pub mod community;
pub mod config;
pub mod db;
pub mod documents;
pub mod error;
pub mod export;
pub mod font_uploads;
pub mod fonts;
pub mod generation;
pub mod icons;
pub mod image_generation;
pub mod images;
pub mod llm;
pub mod mcp;
pub mod memory;
pub mod migrations;
pub mod outbound;
pub mod presenton_cloud;
pub mod presentations;
pub mod provider_settings;
pub mod public_urls;
pub mod routes;
pub mod runtime_config;
pub mod state;
pub mod temp_files;
pub mod template_layouts;
pub mod template_schema;
pub mod template_v2;
pub mod templates;
pub mod time;
pub mod ui_proxy;
pub mod user_config;
pub mod users;
pub mod validate;

/// Python semantics (strings, truthiness, `repr`) and `json.dumps` text.
pub use presenton_llm::{py, pyjson};

use anyhow::{Context, Result};

use crate::config::Config;
use crate::state::{AppState, Inner};

/// Open storage and build the application state.
pub async fn build_state(config: Config) -> Result<AppState> {
    std::fs::create_dir_all(&config.app_data_dir)
        .with_context(|| format!("creating {}", config.app_data_dir.display()))?;
    let db = db::connect(&config.database_url()).await?;
    let user_config_path = config.user_config_path.clone().unwrap_or_else(|| config.app_data_dir.join("userConfig.json"));
    let secret_path = user_config_path.clone();
    let auth_secret = tokio::task::spawn_blocking(move || auth::get_or_create_secret(&secret_path)).await??;
    async_tasks::fail_interrupted(&db).await?;
    provider_settings::migrate_from_file(&db, &user_config_path).await?;
    templates::import_defaults(&db, &config.templates_dir, &config.app_data_dir).await?;
    let http = reqwest::Client::builder().build()?;
    let icons = icons::IconFinder::new(&config.icon_store, &config.icon_model_dir);
    Ok(AppState::new(Inner { config, db, auth_secret, user_config_path, http, icons }))
}
