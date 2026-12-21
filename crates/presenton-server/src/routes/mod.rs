//! HTTP routes, grouped like the old routers.

pub mod admin;
pub mod auth;
pub mod ppt;
pub mod tasks;
pub mod templates;

use axum::Router;
use axum::middleware;

use crate::state::AppState;

/// The full application router.
pub fn app(state: AppState) -> Router {
    Router::new()
        .merge(auth::router())
        .merge(admin::router())
        .merge(ppt::router())
        .merge(tasks::router())
        .merge(templates::router())
        .layer(middleware::from_fn_with_state(state.clone(), crate::auth::principal::gate))
        .with_state(state)
}
