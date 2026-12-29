//! Shared application state.

use std::path::PathBuf;
use std::sync::Arc;

use crate::config::Config;
use crate::db::Db;

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

pub struct Inner {
    pub config: Config,
    pub db: Db,
    /// `AUTH_SECRET_KEY`: signs sessions and keys the API-key cipher.
    pub auth_secret: String,
    pub user_config_path: PathBuf,
    /// Outbound HTTP (provider APIs, GitHub); one connection pool.
    pub http: reqwest::Client,
    /// Requests to addresses that users and decks give.
    pub foreign: crate::foreign::Client,
    /// Semantic icon search (model loaded on demand).
    pub icons: crate::icons::IconFinder,
}

impl std::ops::Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    #[must_use]
    pub fn new(inner: Inner) -> Self {
        Self(Arc::new(inner))
    }
}
