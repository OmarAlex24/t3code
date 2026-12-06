//! Environment auth for the RPC transport: desktop bootstrap exchange, bearer sessions and
//! WebSocket tickets, plus per-call scope checks (lane F1-09A).

use t3_contracts::auth::AuthEnvironmentScope;

/// An authenticated client session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSession {
    /// The session id.
    pub session_id: String,
    /// Who the session belongs to, e.g. `desktop-bootstrap`.
    pub subject: String,
    /// The scopes the session was granted.
    pub scopes: Vec<AuthEnvironmentScope>,
    /// When the session expires, in Unix milliseconds.
    pub expires_at_ms: i64,
}

/// The desktop bootstrap credentials this server accepts at `/oauth/token`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthConfig {
    /// A fixed desktop bootstrap token (older desktops send only this).
    pub desktop_bootstrap_token: Option<String>,
    /// The rotating desktop bootstrap secret; tokens derive from it per 12-hour window.
    pub desktop_bootstrap_secret: Option<String>,
}

/// In-memory session and WebSocket ticket store. Lane F1-09A adds its private state.
#[derive(Debug)]
pub struct AuthStore {
    config: AuthConfig,
}

impl AuthStore {
    /// A store that accepts the given desktop bootstrap credentials.
    pub fn new(config: AuthConfig) -> Self {
        Self { config }
    }

    /// The credentials this store accepts.
    pub fn config(&self) -> &AuthConfig {
        &self.config
    }
}
