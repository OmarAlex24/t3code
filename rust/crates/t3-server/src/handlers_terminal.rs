//! `terminal.*` RPCs over the `t3-pty` session manager (lane F3-02).

use std::sync::Arc;

use t3_rpc::server::RpcRouter;

use crate::handlers::ServerContext;

/// Adds this module's methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, _ctx: &Arc<ServerContext>) -> RpcRouter {
    router
}
