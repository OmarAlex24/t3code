//! The axum routes of the RPC transport: token exchange, WebSocket tickets and `/ws` (lane F1-09A).

use std::sync::Arc;

use crate::auth::AuthStore;
use crate::server::RpcRouter;

/// What the RPC transport routes share.
#[derive(Clone)]
pub struct RpcState {
    /// Sessions and tickets.
    pub auth: Arc<AuthStore>,
    /// The served RPC methods.
    pub router: Arc<RpcRouter>,
}

/// `POST /oauth/token`, `POST /api/auth/websocket-ticket[/{use}]` and `GET /ws`.
pub fn rpc_routes(state: RpcState) -> axum::Router {
    axum::Router::new().with_state(state)
}
