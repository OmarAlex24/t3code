//! `projects.*` workspace-file and `filesystem.*` RPCs (lane F3-04).

use std::sync::Arc;

use t3_rpc::server::RpcRouter;

use crate::handlers::ServerContext;

/// Adds this module's methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, _ctx: &Arc<ServerContext>) -> RpcRouter {
    router
}
