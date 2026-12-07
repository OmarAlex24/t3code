//! Settings and provider config RPCs: `server.getSettings`, `server.updateSettings`,
//! `server.refreshProviders`, `server.updateProvider`, `server.upsertKeybinding`,
//! `server.removeKeybinding`, `server.getHostResources` and `server.listTextGeneratorModels`.
//!
//! SCAFFOLD: `register` is the hook `rpc_router` calls; the lane fills it in.

use std::sync::Arc;

use t3_rpc::server::RpcRouter;

use crate::handlers::ServerContext;

/// Adds the settings and provider RPCs to `router`.
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let _ = ctx;
    router
}
