//! Kinora server: the HTTP API, static assets and MCP in one process.

pub mod app_data;
pub mod async_tasks;
pub mod auth;
pub mod bootstrap;
pub mod chat;
pub mod child_process;
pub mod codex;
pub mod community;
pub mod config;
pub mod db;
pub mod documents;
pub mod error;
pub mod export;
pub mod font_uploads;
pub mod fonts;
pub mod foreign;
pub mod generation;
pub mod icons;
pub mod image_generation;
pub mod images;
pub mod llm;
pub mod mcp;
pub mod memory;
pub mod migrations;
pub mod outbound;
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
pub mod upstream;
pub mod user_config;
pub mod users;
pub mod validate;

/// Python semantics (strings, truthiness, `repr`) and `json.dumps` text.
pub use kinora_llm::{py, pyjson};

use std::net::SocketAddr;

use anyhow::{Context, Result};
use axum::Router;
use tokio::net::TcpListener;

use crate::config::Config;
use crate::state::{AppState, Inner};

/// Prepare the data directory and open it. `env` is where [`bootstrap`] reads the environment.
pub async fn start(config: Config, env: impl Fn(&str) -> Option<String>) -> Result<AppState> {
    let user_config_path = config.user_config_path.clone().unwrap_or_else(|| config.app_data_dir.join("userConfig.json"));
    bootstrap::run(&config.app_data_dir, &user_config_path, &env)?;
    // The desktop app has no accounts, and the environment may be another program's.
    let login = if config.desktop { auth::admin::Login::default() } else { auth::admin::Login::of(&env) };
    let state = open(config, login).await?;
    bootstrap::warn_about_ignored(&provider_settings::raw(&state.db).await?, &env);
    Ok(state)
}

/// Answer requests on `listener` until `shutdown` completes.
pub async fn serve(listener: TcpListener, app: Router, shutdown: impl Future<Output = ()> + Send + 'static) -> std::io::Result<()> {
    axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).with_graceful_shutdown(shutdown).await
}

/// Open storage and build the application state.
pub async fn build_state(config: Config) -> Result<AppState> {
    open(config, auth::admin::Login::default()).await
}

/// [`build_state`] with the administrator's login of the environment.
pub async fn open(config: Config, login: auth::admin::Login) -> Result<AppState> {
    std::fs::create_dir_all(&config.app_data_dir)
        .with_context(|| format!("creating {}", config.app_data_dir.display()))?;
    memory::init(&config.app_data_dir);
    export::native::set_font_dirs(config.font_dirs.clone().unwrap_or_default().0);
    let db = db::connect(&config.database_url()).await?;
    let user_config_path = config.user_config_path.clone().unwrap_or_else(|| config.app_data_dir.join("userConfig.json"));
    if let Some(admin) = auth::admin::prepare(&db, &user_config_path, login).await? {
        let _ = config.admin.set(admin);
    }
    let secret_path = user_config_path.clone();
    let auth_secret = tokio::task::spawn_blocking(move || auth::get_or_create_secret(&secret_path)).await??;
    async_tasks::fail_interrupted(&db).await?;
    provider_settings::migrate_from_file(&db, &user_config_path).await?;
    provider_settings::leave_former_service(&db, &user_config_path).await?;
    templates::import_defaults(&db, &config.templates_dir, &config.app_data_dir).await?;
    let http = reqwest::Client::builder().build()?;
    // The desktop app is used by who owns the machine.
    let foreign = foreign::Client::new(&if config.desktop { vec!["*".to_owned()] } else { config.private_hosts.clone() })?;
    let icons = icons::IconFinder::new(&config.icon_store, &config.icon_model_dir);
    Ok(AppState::new(Inner { config, db, auth_secret, user_config_path, http, foreign, icons }))
}
