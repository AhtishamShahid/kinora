//! Presenton server: the HTTP API, static assets and MCP in one process.

pub mod app_data;
pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod provider_settings;
pub mod routes;
pub mod state;
pub mod time;
pub mod user_config;
pub mod users;
pub mod validate;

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
    provider_settings::migrate_from_file(&db, &user_config_path).await?;
    Ok(AppState::new(Inner { config, db, auth_secret, user_config_path }))
}
