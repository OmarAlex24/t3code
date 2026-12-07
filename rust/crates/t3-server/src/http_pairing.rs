//! Browser pairing and session cookie routes (`apps/server/src/auth/http.ts`):
//! `POST /api/auth/browser-session`, `POST /api/auth/pairing-token` and
//! `POST /api/auth/pairing-links/revoke`.
//!
//! SCAFFOLD: `routes` is merged by `http::app`; the lane fills it in.

use std::sync::Arc;

use crate::handlers::ServerContext;

/// The pairing and browser-session routes.
pub fn routes(ctx: Arc<ServerContext>, rpc: t3_rpc::ws::RpcState) -> axum::Router {
    let _ = (ctx, rpc);
    axum::Router::new()
}
