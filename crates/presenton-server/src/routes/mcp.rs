//! `/mcp`: the MCP Streamable HTTP endpoint (see [`crate::mcp`]).

use axum::Router;
use axum::routing::any;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/mcp", any(crate::mcp::handle))
        .route("/mcp/", any(crate::mcp::redirect))
}
