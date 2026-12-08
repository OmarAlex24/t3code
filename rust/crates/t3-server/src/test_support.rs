//! A fresh, migrated server context for handler tests.

use std::sync::Arc;

use serde_json::Value;
use t3_contracts::EnvironmentId;
use t3_contracts::base::WireString;
use t3_rpc::auth::AuthSession;
use t3_rpc::server::{RpcFailure, RpcHandler, RpcRequestContext, RpcRouter, ValueStream};
use t3_sqlite::pool::SqlitePool;

use crate::handlers::{ConfigInputs, ServerContext, build_server_config};

/// A server context over a new, fully migrated `statev2.sqlite` inside `home`.
pub(crate) fn test_context(home: &std::path::Path) -> Arc<ServerContext> {
    let path = home.join("statev2.sqlite");
    let mut conn = rusqlite::Connection::open(&path).expect("open the database");
    t3_sqlite::migrations::run_all(&mut conn).expect("migrate the database");
    drop(conn);
    let pool = Arc::new(SqlitePool::open(&path, 2).expect("open pool"));
    let config = build_server_config(&ConfigInputs {
        environment_id: EnvironmentId::decode("env-1").expect("environment id"),
        host: "127.0.0.1".to_owned(),
        desktop: true,
        cwd: home.display().to_string(),
        keybindings_config_path: home.join("keybindings.json"),
        logs_dir: home.join("logs"),
        database_migration: Some(131),
    })
    .expect("server config");
    Arc::new(ServerContext {
        pool,
        config,
        paths: crate::bootstrap::derive_server_paths(home),
        desktop_readiness_secret: None,
        shell_bus: Arc::new(crate::shell_bus::ShellBus::new()),
        terminals: Arc::new(t3_pty::manager::TerminalManager::new()),
        effects_available: Arc::new(tokio::sync::Notify::new()),
        asset_signing_key: Arc::new(std::sync::OnceLock::new()),
        preview_state: Arc::new(crate::handlers_preview::PreviewState::default()),
        device_state: Arc::new(crate::handlers_device::DeviceState::default()),
        guest_signing_key: Arc::new(std::sync::OnceLock::new()),
        peer_http: Arc::new(crate::handlers_peer_links::PeerHttp::default()),
        web_dist: None,
    })
}

/// A request context for an authenticated session with no scopes (handlers never read them).
pub(crate) fn request_context(payload: Value) -> RpcRequestContext {
    RpcRequestContext {
        session: Arc::new(AuthSession {
            session_id: "session-1".to_owned(),
            subject: "desktop-bootstrap".to_owned(),
            scopes: Vec::new(),
            expires_at_ms: 0,
        }),
        payload,
        headers: Vec::new(),
    }
}

/// Calls the unary `method` with `payload`; the router validates the payload like the transport.
pub(crate) async fn call(
    router: &RpcRouter,
    method: &str,
    payload: Value,
) -> Result<Value, RpcFailure> {
    router
        .validate(method, &payload)
        .map_err(|reason| RpcFailure::Die(Value::String(reason)))?;
    match router.get(method).expect("handler") {
        RpcHandler::Unary(handler) => handler(request_context(payload)).await,
        RpcHandler::Stream(_) => panic!("{method} is not unary"),
    }
}

/// Opens the streaming `method` with `payload`.
pub(crate) fn open_stream(router: &RpcRouter, method: &str, payload: Value) -> ValueStream {
    match router.get(method).expect("handler") {
        RpcHandler::Stream(handler) => handler(request_context(payload)),
        RpcHandler::Unary(_) => panic!("{method} is not a stream"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_fresh_context_builds_the_router() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = super::test_context(dir.path());
        let router = crate::handlers::rpc_router(&ctx);
        assert!(router.methods().contains(&"server.getConfig"));
    }

    #[tokio::test]
    async fn call_validates_then_runs_the_handler() {
        let dir = tempfile::tempdir().expect("tempdir");
        let router = crate::handlers::rpc_router(&super::test_context(dir.path()));
        let probe = super::call(&router, "server.probe", serde_json::json!({}))
            .await
            .expect("probe answers");
        assert!(probe.get("serverTime").is_some(), "case probe {probe}");
        assert!(
            super::call(&router, "server.probe", serde_json::json!("nope"))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn open_stream_answers_the_config_snapshot_first() {
        use futures_util::StreamExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let router = crate::handlers::rpc_router(&super::test_context(dir.path()));
        let mut stream =
            super::open_stream(&router, "subscribeServerConfig", serde_json::json!({}));
        let first = stream.next().await.expect("an item").expect("a snapshot");
        assert_eq!(first["type"], "snapshot", "case {first}");
    }
}
