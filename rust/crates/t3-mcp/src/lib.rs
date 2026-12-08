//! The T3 Code MCP endpoint: Streamable HTTP JSON-RPC 2.0 at `/mcp`
//! (`apps/server/src/mcp/McpHttpServer.ts`), its session registry and its read-only tools.
//!
//! SCAFFOLD: the public items in this file are frozen by the coordinator; the lane fills in
//! `http.rs`, `session.rs` and `tools.rs`.

pub mod http;
pub mod schedule;
pub mod session;
pub mod tools;
pub mod tools_extended;
pub mod tools_platform;
pub mod tools_preview_device;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use t3_sqlite::pool::SqlitePool;

pub use http::router;

/// The route the endpoint serves.
pub const MCP_PATH: &str = "/mcp";

/// The only auth subject `/mcp` accepts (`EnvironmentAuth.MCP_CLIENT_SUBJECT`).
pub const MCP_CLIENT_SUBJECT: &str = "mcp-client";

/// The session a verified MCP bearer token names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPrincipal {
    /// The auth session id.
    pub session_id: String,
    /// The auth subject; `/mcp` serves only [`MCP_CLIENT_SUBJECT`].
    pub subject: String,
    /// The granted scopes, as wire strings.
    pub scopes: Vec<String>,
}

/// Verifies bearer tokens for `/mcp`. The server's implementation accepts only `mcp-client`
/// sessions; the endpoint checks the subject again.
pub trait McpAuthenticator: Send + Sync {
    /// The principal of a valid token, or `None`.
    fn authenticate(&self, bearer_token: &str) -> Option<McpPrincipal>;
}

/// A boxed future returned by the object-safe orchestration bridge.
pub type OrchestratorFuture<'a> =
    Pin<Box<dyn Future<Output = Result<serde_json::Value, String>> + Send + 'a>>;

/// The live orchestration operations the write tools need. `t3-mcp` owns no event-sink types, so
/// the server injects this small bridge rather than the tools duplicating orchestration writes.
pub trait McpOrchestrator: Send + Sync {
    /// Launch one thread with the same input `orchestration.launchThread` accepts.
    fn launch_thread(&self, input: serde_json::Value) -> OrchestratorFuture<'_>;

    /// Dispatch one orchestration command.
    fn dispatch_command(&self, command: serde_json::Value) -> OrchestratorFuture<'_>;

    /// Interrupt the active run of `thread_id`.
    fn interrupt_thread<'a>(&'a self, thread_id: &'a str) -> OrchestratorFuture<'a>;
}

/// What the `/mcp` routes share.
#[derive(Clone)]
pub struct McpState {
    /// The state database the tools read.
    pub pool: Arc<SqlitePool>,
    /// The bearer verifier.
    pub auth: Arc<dyn McpAuthenticator>,
    /// Live `Mcp-Session-Id` sessions.
    pub sessions: Arc<session::McpSessionRegistry>,
    /// The `serverInfo.version` `initialize` reports.
    pub server_version: String,
    /// Live orchestration, absent only in read-only transport tests.
    pub orchestrator: Option<Arc<dyn McpOrchestrator>>,
    /// In-process state of the platform tools (`tools_platform.rs`).
    pub platform: Arc<tools_platform::PlatformState>,
    /// In-process state of the preview, device and HTML tools (`tools_preview_device.rs`).
    pub preview_device: Arc<tools_preview_device::PreviewDeviceState>,
}

impl McpState {
    /// A state with an empty session registry.
    #[must_use]
    pub fn new(
        pool: Arc<SqlitePool>,
        auth: Arc<dyn McpAuthenticator>,
        server_version: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            auth,
            sessions: Arc::new(session::McpSessionRegistry::new()),
            server_version: server_version.into(),
            orchestrator: None,
            platform: Arc::new(tools_platform::PlatformState::default()),
            preview_device: Arc::new(tools_preview_device::PreviewDeviceState::default()),
        }
    }

    /// Returns this state with the live orchestration bridge installed.
    #[must_use]
    pub fn with_orchestrator(mut self, orchestrator: Arc<dyn McpOrchestrator>) -> Self {
        self.orchestrator = Some(orchestrator);
        self
    }
}
