//! `POST /mcp`, `GET /mcp` and `DELETE /mcp`: auth, JSON-RPC 2.0 dispatch and session teardown.

use axum::http::StatusCode;
use axum::routing::any;

use crate::{MCP_PATH, McpState};

/// The `/mcp` router.
pub fn router(state: McpState) -> axum::Router {
    axum::Router::new()
        .route(MCP_PATH, any(|| async { StatusCode::NOT_IMPLEMENTED }))
        .with_state(state)
}
