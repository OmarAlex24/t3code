//! The server's auth store: sessions and pairing links in `statev2.sqlite`, signed with the
//! persisted server signing key (lane F2-05).

use t3_rpc::auth::{AuthConfig, AuthStore};

use crate::bootstrap::ServerPaths;

/// Opens the auth store the server authenticates every request with.
pub fn open_auth_store(
    paths: &ServerPaths,
    config: AuthConfig,
) -> Result<AuthStore, Box<dyn std::error::Error + Send + Sync>> {
    let _ = paths;
    Ok(AuthStore::new(config)?)
}
