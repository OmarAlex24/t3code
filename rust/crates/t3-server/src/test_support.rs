//! A fresh, migrated server context for handler tests.

use std::sync::Arc;

use t3_contracts::EnvironmentId;
use t3_contracts::base::WireString;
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
    })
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
}
