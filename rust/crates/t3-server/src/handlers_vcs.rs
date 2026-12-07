//! `vcs.*` RPCs over `t3_git::vcs` (lane F3-03).

use std::sync::Arc;

use t3_rpc::server::RpcRouter;

use crate::handlers::ServerContext;

/// Adds this module's methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, _ctx: &Arc<ServerContext>) -> RpcRouter {
    router
}
