//! Environment auth for the RPC transport: desktop bootstrap exchange, persisted signed session
//! tokens, WebSocket tickets and per-call scope checks (lanes F1-09A and F2-05).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use serde_json::{Map, Value, json};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use t3_contracts::DateTimeUtc;
use t3_contracts::assets::AssetResource;
use t3_contracts::auth::{
    AUTH_ADMINISTRATIVE_CLIENT_SCOPES, AuthEnvironmentScope, AuthWebSocketTicketUse,
    ServerAuthSessionMethod, auth_scope_required_response,
};
use t3_contracts::permissions::client_rpc_required_scopes;
use t3_contracts::rpc_scopes::{PAYLOAD_DEPENDENT_RPC_METHODS, RPC_REQUIRED_SCOPES};
use t3_shared::crypto::base64url::{decode_lenient, encode};
use t3_shared::crypto::desktop_bootstrap_token::is_valid_desktop_bootstrap_token;

/// The desktop bootstrap session TTL: 30 days in milliseconds.
pub const SESSION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// How many invalidation events the broadcast channel keeps for late subscribers.
const INVALIDATION_CHANNEL_CAPACITY: usize = 64;
/// The WebSocket ticket TTL: 5 minutes in milliseconds.
const WS_TICKET_TTL_MS: i64 = 5 * 60 * 1000;
/// The subject every desktop bootstrap exchange produces.
const DESKTOP_BOOTSTRAP_SUBJECT: &str = "desktop-bootstrap";
/// The subject MCP client sessions carry; they are accepted only by the MCP endpoint.
pub const MCP_CLIENT_SUBJECT: &str = "mcp-client";
/// The signing key length the TS `PayloadSigner` uses.
const SIGNING_KEY_BYTES: usize = 32;
/// The pairing code alphabet: 32 characters without `I`, `O`, `0` or `1`.
pub const PAIRING_CODE_ALPHABET: &str = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
/// The pairing code length in characters, TS `PAIRING_CODE_LENGTH`.
pub const PAIRING_CODE_LENGTH: usize = 12;
/// The default pairing credential TTL: 5 minutes in milliseconds.
pub const PAIRING_CREDENTIAL_TTL_MS: i64 = 5 * 60 * 1000;
/// The subject the CLI and the pairing routes mint one-time credentials for.
pub const ONE_TIME_TOKEN_SUBJECT: &str = "one-time-token";
/// The subject prefix of agent approval and peer-link codes; pairing listings hide them.
pub const MCP_APPROVAL_SUBJECT_PREFIX: &str = "mcp-approval:";
/// The session cookie name the browser routes set and read.
pub const SESSION_COOKIE_NAME: &str = "t3_session";
/// The Electron renderer origins TS `DESKTOP_RENDERER_ORIGINS` trusts with the session cookie.
pub const DESKTOP_RENDERER_ORIGINS: [&str; 2] = ["t3code://app", "t3code-dev://app"];

/// How this server names its browser session cookie and which origins may present it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserPolicy {
    /// TS `resolveSessionCookieName`.
    pub cookie_name: String,
    /// TS `resolveLegacySessionCookieName`: the bare name a remote web server still reads.
    pub legacy_cookie_name: Option<String>,
    /// Origins besides this server's own host that may send the cookie (TS `trustedBrowserOrigins`).
    pub trusted_origins: Vec<String>,
}

impl Default for BrowserPolicy {
    fn default() -> Self {
        Self {
            cookie_name: SESSION_COOKIE_NAME.to_owned(),
            legacy_cookie_name: None,
            trusted_origins: DESKTOP_RENDERER_ORIGINS.map(str::to_owned).to_vec(),
        }
    }
}

/// What TS `resolveSessionCookieName` and `resolveLegacySessionCookieName` read.
#[derive(Debug, Clone, Copy)]
pub struct CookieNameInput<'a> {
    /// A desktop launch (TS `mode === "desktop"`).
    pub desktop: bool,
    /// The listening port.
    pub port: u16,
    /// The bind host; `None` is TS `undefined` (127.0.0.1).
    pub host: Option<&'a str>,
    /// TS `instanceKey`: the state directory.
    pub instance_key: &'a str,
    /// The persisted environment id.
    pub environment_id: &'a str,
    /// A dev-server launch (TS `devUrl !== undefined`).
    pub development: bool,
}

/// TS `loopbackBindAddress(host) === undefined`: the server may listen beyond this machine.
#[must_use]
pub fn is_remote_reachable_host(host: Option<&str>) -> bool {
    let Some(host) = host else {
        return false;
    };
    let lower = host.trim().to_ascii_lowercase();
    let address = lower
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(&lower);
    if address == "localhost" || address == "::1" {
        return false;
    }
    let is_ipv4_loopback =
        address.parse::<std::net::Ipv4Addr>().is_ok() && address.starts_with("127.");
    !is_ipv4_loopback
}

/// TS `resolveSessionCookieName`: cookies span ports, so servers sharing a hostname get
/// separate names.
#[must_use]
pub fn resolve_session_cookie_name(input: &CookieNameInput<'_>) -> String {
    use sha2::Digest as _;
    if input.desktop {
        return format!("{SESSION_COOKIE_NAME}_{}", input.port);
    }
    let remote = !input.development && is_remote_reachable_host(input.host);
    let key = if remote {
        input.environment_id
    } else {
        input.instance_key
    };
    let digest = Sha256::digest(key.as_bytes());
    let hash = digest
        .iter()
        .take(6)
        .fold(String::with_capacity(12), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        });
    if remote {
        format!("{SESSION_COOKIE_NAME}_{hash}")
    } else {
        format!("{SESSION_COOKIE_NAME}_{}_{hash}", input.port)
    }
}

/// TS `resolveLegacySessionCookieName`.
#[must_use]
pub fn resolve_legacy_session_cookie_name(input: &CookieNameInput<'_>) -> Option<String> {
    (!input.desktop && !input.development && is_remote_reachable_host(input.host))
        .then(|| SESSION_COOKIE_NAME.to_owned())
}

/// TS `firstHeaderValue`: the first comma-separated value, trimmed and lowercased.
fn first_header_value(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    let first = headers
        .get(name)?
        .to_str()
        .ok()?
        .split(',')
        .next()?
        .trim()
        .to_ascii_lowercase();
    (!first.is_empty()).then_some(first)
}

/// WHATWG `new URL(origin).host`, lowercased: the authority without userinfo and without the
/// scheme's default port; `None` when the text is not an absolute URL.
fn origin_host(origin: &str) -> Option<String> {
    let (scheme, rest) = origin.split_once("://")?;
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|char| char.is_ascii_alphanumeric() || matches!(char, '+' | '-' | '.'))
    {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host)
        .to_ascii_lowercase();
    let default_port = match scheme.to_ascii_lowercase().as_str() {
        "http" | "ws" => Some(":80"),
        "https" | "wss" => Some(":443"),
        _ => None,
    };
    Some(match default_port {
        Some(port) => host.strip_suffix(port).map_or(host.clone(), str::to_owned),
        None => host,
    })
}

/// TS `isBrowserOriginAllowed`: a missing `Origin` allows same-origin reads and non-browser
/// clients; otherwise require `Sec-Fetch-Site: same-origin`, a trusted app origin, or an origin
/// whose host is this server's `Host` or `X-Forwarded-Host`.
#[must_use]
pub fn is_browser_origin_allowed(
    headers: &axum::http::HeaderMap,
    trusted_origins: &[String],
) -> bool {
    let Some(origin) = headers.get("origin") else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if headers
        .get("sec-fetch-site")
        .and_then(|value| value.to_str().ok())
        == Some("same-origin")
    {
        return true;
    }
    if trusted_origins.iter().any(|trusted| trusted == origin) {
        return true;
    }
    let Some(host) = origin_host(origin).filter(|host| !host.is_empty()) else {
        return false;
    };
    Some(&host) == first_header_value(headers, "host").as_ref()
        || Some(&host) == first_header_value(headers, "x-forwarded-host").as_ref()
}

/// Failures of the credential and ticket flows.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AuthError {
    /// The presented credential or ticket is unknown, malformed or expired.
    #[error("invalid credential")]
    InvalidCredential,
    /// Every requested scope was dropped because it is not granted.
    #[error("requested scope is not granted")]
    ScopeNotGranted,
    /// A credential or ticket could not be encoded or decoded.
    #[error("cannot encode credential: {0}")]
    Encoding(String),
    /// The operating system random source failed, so no credential could be minted.
    #[error("cannot read the system random source: {0}")]
    Random(String),
    /// The session repository refused the read or write.
    #[error(transparent)]
    Storage(#[from] SessionRepositoryError),
}

/// Failures of the session and pairing-link repository.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SessionRepositoryError {
    /// The repository could not serve the request.
    #[error("session storage failed: {0}")]
    Storage(String),
}

/// Failures of the per-call scope check, mirroring TS `requiredScopesForRpcCall`.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AuthorizationError {
    /// The method scopes from its payload; this server does not serve it yet.
    #[error("RPC method {0} is not served by this server yet")]
    Unsupported(String),
    /// The payload does not decode as the method's input schema.
    #[error("invalid payload for RPC method {0}")]
    InvalidPayload(String),
    /// The method is not a known RPC tag.
    #[error("unknown request tag: {0}")]
    UnknownMethod(String),
}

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

/// One persisted `auth_sessions` row the store reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSessionRecord {
    /// The `session_id`.
    pub session_id: String,
    /// The `subject`.
    pub subject: String,
    /// The granted scopes.
    pub scopes: Vec<AuthEnvironmentScope>,
    /// How the session authenticates.
    pub method: ServerAuthSessionMethod,
    /// When the row was issued, in Unix milliseconds.
    pub issued_at_ms: i64,
    /// When the session expires, in Unix milliseconds.
    pub expires_at_ms: i64,
    /// The last connection, in Unix milliseconds.
    pub last_connected_at_ms: Option<i64>,
    /// When the row was revoked, in Unix milliseconds.
    pub revoked_at_ms: Option<i64>,
    /// The DPoP proof key thumbprint bound to the session.
    pub proof_key_thumbprint: Option<String>,
}

/// One persisted `auth_pairing_links` row the store reads and writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthPairingLinkRecord {
    /// The `id`.
    pub id: String,
    /// The one-time credential.
    pub credential: String,
    /// The `method`.
    pub method: String,
    /// The granted scopes.
    pub scopes: Vec<AuthEnvironmentScope>,
    /// The `subject`.
    pub subject: String,
    /// The `label`.
    pub label: Option<String>,
    /// The `proof_key_thumbprint`.
    pub proof_key_thumbprint: Option<String>,
    /// When the row was created, in Unix milliseconds.
    pub created_at_ms: i64,
    /// When the link expires, in Unix milliseconds.
    pub expires_at_ms: i64,
    /// When the link was consumed, in Unix milliseconds.
    pub consumed_at_ms: Option<i64>,
    /// When the link was revoked, in Unix milliseconds.
    pub revoked_at_ms: Option<i64>,
}

/// The desktop bootstrap credentials this server accepts at `/oauth/token`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthConfig {
    /// A fixed desktop bootstrap token (older desktops send only this).
    pub desktop_bootstrap_token: Option<String>,
    /// The rotating desktop bootstrap secret; tokens derive from it per 12-hour window.
    pub desktop_bootstrap_secret: Option<String>,
}

/// The result of a successful bootstrap exchange.
#[derive(Debug, Clone, PartialEq)]
pub struct IssuedAccessToken {
    /// The minted bearer token.
    pub access_token: String,
    /// Seconds until the token expires.
    pub expires_in_seconds: i64,
    /// The granted scopes, in the order the client requested them (or the grant order).
    pub scopes: Vec<AuthEnvironmentScope>,
    /// The session the token authenticates.
    pub session: Arc<AuthSession>,
}

/// A verified bearer token: its session and how it authenticated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedSession {
    /// The session the token authenticates.
    pub session: Arc<AuthSession>,
    /// How the session authenticates, as its row records it.
    pub method: ServerAuthSessionMethod,
    /// The signed `plk: 1` claim: a peer link's own session, never inferred from its label.
    pub peer_link: bool,
}

/// The result of a successful WebSocket ticket issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedWsTicket {
    /// The signed ticket value.
    pub ticket: String,
    /// When the ticket expires, as a JS ISO string.
    pub expires_at: String,
}

/// The session and pairing-link persistence an [`AuthStore`] runs its SQL through.
pub trait SessionRepository: Send + Sync + std::fmt::Debug {
    /// Inserts a session row.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the write fails.
    fn create_session(&self, record: &AuthSessionRecord) -> Result<(), SessionRepositoryError>;

    /// Reads the row `session_id` names.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the read fails.
    fn get_session(
        &self,
        session_id: &str,
    ) -> Result<Option<AuthSessionRecord>, SessionRepositoryError>;

    /// Reads every live and unexpired row at `now_ms`.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the read fails.
    fn list_active_sessions(
        &self,
        now_ms: i64,
    ) -> Result<Vec<AuthSessionRecord>, SessionRepositoryError>;

    /// Revokes one live row; false when nothing was revoked.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the write fails.
    fn revoke_session(
        &self,
        session_id: &str,
        revoked_at_ms: i64,
    ) -> Result<bool, SessionRepositoryError>;

    /// Revokes every live row but `current_session_id` and returns the revoked ids.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the write fails.
    fn revoke_all_except_session(
        &self,
        current_session_id: &str,
        revoked_at_ms: i64,
    ) -> Result<Vec<String>, SessionRepositoryError>;

    /// Revokes the live rows of `subject` and `method` and returns the revoked ids.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the write fails.
    fn revoke_active_sessions_for_subject(
        &self,
        subject: &str,
        method: ServerAuthSessionMethod,
        revoked_at_ms: i64,
    ) -> Result<Vec<String>, SessionRepositoryError>;

    /// Inserts a pairing link row.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the write fails.
    fn create_pairing_link(
        &self,
        link: &AuthPairingLinkRecord,
    ) -> Result<(), SessionRepositoryError>;

    /// Spends the link `credential` names when it is live and unspent.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the write fails.
    fn consume_pairing_link(
        &self,
        credential: &str,
        now_ms: i64,
    ) -> Result<Option<AuthPairingLinkRecord>, SessionRepositoryError>;

    /// Reads every unspent, unrevoked and unexpired link at `now_ms`.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the read fails.
    fn list_active_pairing_links(
        &self,
        now_ms: i64,
    ) -> Result<Vec<AuthPairingLinkRecord>, SessionRepositoryError>;

    /// Revokes one unspent link; false when nothing was revoked.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the write fails.
    fn revoke_pairing_link(
        &self,
        id: &str,
        revoked_at_ms: i64,
    ) -> Result<bool, SessionRepositoryError>;

    /// Revokes the connect device `proof_key_thumbprint` names: its unspent links, the device
    /// row and every session bound to the key; returns `(device_removed, revoked_session_ids)`.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when a write fails.
    fn revoke_connect_device(
        &self,
        proof_key_thumbprint: &str,
        now_ms: i64,
    ) -> Result<(bool, Vec<String>), SessionRepositoryError>;

    /// Revokes every connect device but `keep_proof_key_thumbprint`: their unspent links and
    /// device rows; returns how many device rows were removed.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when a write fails.
    fn revoke_connect_devices_except(
        &self,
        keep_proof_key_thumbprint: Option<&str>,
        now_ms: i64,
    ) -> Result<usize, SessionRepositoryError>;

    /// Stamps the live `session_id` row's last connection.
    ///
    /// # Errors
    /// [`SessionRepositoryError::Storage`] when the write fails.
    fn mark_connected(&self, session_id: &str, now_ms: i64) -> Result<(), SessionRepositoryError>;
}

/// The in-memory repository [`AuthStore::new`] uses, so tests need no SQLite.
#[derive(Debug, Default)]
pub struct MemorySessionRepository {
    sessions: Mutex<HashMap<String, AuthSessionRecord>>,
    links: Mutex<HashMap<String, AuthPairingLinkRecord>>,
}

impl MemorySessionRepository {
    /// An empty repository.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl SessionRepository for MemorySessionRepository {
    fn create_session(&self, record: &AuthSessionRecord) -> Result<(), SessionRepositoryError> {
        let mut sessions = self.sessions.lock().map_err(|_| {
            SessionRepositoryError::Storage("the session map is poisoned".to_owned())
        })?;
        if sessions.contains_key(&record.session_id) {
            return Err(SessionRepositoryError::Storage(format!(
                "session {} already exists",
                record.session_id
            )));
        }
        sessions.insert(record.session_id.clone(), record.clone());
        Ok(())
    }

    fn get_session(
        &self,
        session_id: &str,
    ) -> Result<Option<AuthSessionRecord>, SessionRepositoryError> {
        let sessions = self.sessions.lock().map_err(|_| {
            SessionRepositoryError::Storage("the session map is poisoned".to_owned())
        })?;
        Ok(sessions.get(session_id).cloned())
    }

    fn list_active_sessions(
        &self,
        now_ms: i64,
    ) -> Result<Vec<AuthSessionRecord>, SessionRepositoryError> {
        let sessions = self.sessions.lock().map_err(|_| {
            SessionRepositoryError::Storage("the session map is poisoned".to_owned())
        })?;
        let mut rows: Vec<AuthSessionRecord> = sessions
            .values()
            .filter(|record| record.revoked_at_ms.is_none() && record.expires_at_ms > now_ms)
            .cloned()
            .collect();
        rows.sort_by(|left, right| {
            right
                .issued_at_ms
                .cmp(&left.issued_at_ms)
                .then_with(|| right.session_id.cmp(&left.session_id))
        });
        Ok(rows)
    }

    fn revoke_session(
        &self,
        session_id: &str,
        revoked_at_ms: i64,
    ) -> Result<bool, SessionRepositoryError> {
        let mut sessions = self.sessions.lock().map_err(|_| {
            SessionRepositoryError::Storage("the session map is poisoned".to_owned())
        })?;
        let Some(record) = sessions.get_mut(session_id) else {
            return Ok(false);
        };
        if record.revoked_at_ms.is_some() {
            return Ok(false);
        }
        record.revoked_at_ms = Some(revoked_at_ms);
        Ok(true)
    }

    fn revoke_all_except_session(
        &self,
        current_session_id: &str,
        revoked_at_ms: i64,
    ) -> Result<Vec<String>, SessionRepositoryError> {
        let mut sessions = self.sessions.lock().map_err(|_| {
            SessionRepositoryError::Storage("the session map is poisoned".to_owned())
        })?;
        let mut revoked = Vec::new();
        for (session_id, record) in sessions.iter_mut() {
            if *session_id != current_session_id && record.revoked_at_ms.is_none() {
                record.revoked_at_ms = Some(revoked_at_ms);
                revoked.push(session_id.clone());
            }
        }
        Ok(revoked)
    }

    fn revoke_active_sessions_for_subject(
        &self,
        subject: &str,
        method: ServerAuthSessionMethod,
        revoked_at_ms: i64,
    ) -> Result<Vec<String>, SessionRepositoryError> {
        let mut sessions = self.sessions.lock().map_err(|_| {
            SessionRepositoryError::Storage("the session map is poisoned".to_owned())
        })?;
        let mut revoked = Vec::new();
        for (session_id, record) in sessions.iter_mut() {
            if record.subject == subject
                && record.method == method
                && record.revoked_at_ms.is_none()
                && record.expires_at_ms > revoked_at_ms
            {
                record.revoked_at_ms = Some(revoked_at_ms);
                revoked.push(session_id.clone());
            }
        }
        Ok(revoked)
    }

    fn create_pairing_link(
        &self,
        link: &AuthPairingLinkRecord,
    ) -> Result<(), SessionRepositoryError> {
        let mut links = self.links.lock().map_err(|_| {
            SessionRepositoryError::Storage("the pairing link map is poisoned".to_owned())
        })?;
        if links.contains_key(&link.id) {
            return Err(SessionRepositoryError::Storage(format!(
                "pairing link {} already exists",
                link.id
            )));
        }
        links.insert(link.id.clone(), link.clone());
        Ok(())
    }

    fn consume_pairing_link(
        &self,
        credential: &str,
        now_ms: i64,
    ) -> Result<Option<AuthPairingLinkRecord>, SessionRepositoryError> {
        let mut links = self.links.lock().map_err(|_| {
            SessionRepositoryError::Storage("the pairing link map is poisoned".to_owned())
        })?;
        // The credential comparison stays constant-time so a wrong guess leaks no prefix.
        let matched = links
            .values()
            .filter(|link| link.revoked_at_ms.is_none())
            .find(|link| bool::from(link.credential.as_bytes().ct_eq(credential.as_bytes())));
        let Some(matched_id) = matched.map(|link| link.id.clone()) else {
            return Ok(None);
        };
        let Some(link) = links.get_mut(&matched_id) else {
            return Ok(None);
        };
        if link.consumed_at_ms.is_some() || link.expires_at_ms <= now_ms {
            return Ok(None);
        }
        link.consumed_at_ms = Some(now_ms);
        Ok(Some(link.clone()))
    }

    fn list_active_pairing_links(
        &self,
        now_ms: i64,
    ) -> Result<Vec<AuthPairingLinkRecord>, SessionRepositoryError> {
        let links = self.links.lock().map_err(|_| {
            SessionRepositoryError::Storage("the pairing link map is poisoned".to_owned())
        })?;
        let mut rows: Vec<AuthPairingLinkRecord> = links
            .values()
            .filter(|link| {
                link.revoked_at_ms.is_none()
                    && link.consumed_at_ms.is_none()
                    && link.expires_at_ms > now_ms
            })
            .cloned()
            .collect();
        rows.sort_by(|left, right| {
            right
                .created_at_ms
                .cmp(&left.created_at_ms)
                .then_with(|| right.id.cmp(&left.id))
        });
        Ok(rows)
    }

    fn revoke_pairing_link(
        &self,
        id: &str,
        revoked_at_ms: i64,
    ) -> Result<bool, SessionRepositoryError> {
        let mut links = self.links.lock().map_err(|_| {
            SessionRepositoryError::Storage("the pairing link map is poisoned".to_owned())
        })?;
        let Some(link) = links.get_mut(id) else {
            return Ok(false);
        };
        if link.revoked_at_ms.is_some() || link.consumed_at_ms.is_some() {
            return Ok(false);
        }
        link.revoked_at_ms = Some(revoked_at_ms);
        Ok(true)
    }

    fn revoke_connect_device(
        &self,
        proof_key_thumbprint: &str,
        now_ms: i64,
    ) -> Result<(bool, Vec<String>), SessionRepositoryError> {
        let mut sessions = self.sessions.lock().map_err(|_| {
            SessionRepositoryError::Storage("the session map is poisoned".to_owned())
        })?;
        let mut revoked = Vec::new();
        for (session_id, record) in sessions.iter_mut() {
            if record.revoked_at_ms.is_none()
                && record.proof_key_thumbprint.as_deref() == Some(proof_key_thumbprint)
            {
                record.revoked_at_ms = Some(now_ms);
                revoked.push(session_id.clone());
            }
        }
        Ok((false, revoked))
    }

    fn revoke_connect_devices_except(
        &self,
        _keep_proof_key_thumbprint: Option<&str>,
        _now_ms: i64,
    ) -> Result<usize, SessionRepositoryError> {
        Ok(0)
    }

    fn mark_connected(&self, session_id: &str, now_ms: i64) -> Result<(), SessionRepositoryError> {
        let mut sessions = self.sessions.lock().map_err(|_| {
            SessionRepositoryError::Storage("the session map is poisoned".to_owned())
        })?;
        if let Some(record) = sessions.get_mut(session_id)
            && record.revoked_at_ms.is_none()
        {
            record.last_connected_at_ms = Some(now_ms);
        }
        Ok(())
    }
}

/// Fills 32 bytes from the OS random source; auth never falls back to a weak source.
fn random_bytes() -> Result<[u8; 32], AuthError> {
    let mut bytes = [0u8; SIGNING_KEY_BYTES];
    getrandom::fill(&mut bytes).map_err(|error| AuthError::Random(error.to_string()))?;
    Ok(bytes)
}

fn hmac_sha256(key: &[u8; 32], message: &[u8]) -> Result<[u8; 32], AuthError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| AuthError::Encoding("bad key".to_owned()))?;
    mac.update(message);
    Ok(mac.finalize().into_bytes().into())
}

/// A lowercase, hyphenated UUID v4, the form TS `crypto.randomUUID` prints.
fn uuid_v4() -> Result<String, AuthError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| AuthError::Random(error.to_string()))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(hex, "{byte:02x}").map_err(|error| AuthError::Encoding(error.to_string()))?;
    }
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// A `PAIRING_CODE_LENGTH`-character code over `PAIRING_CODE_ALPHABET`, drawn with rejection
/// sampling so every character stays equally likely.
fn pairing_code() -> Result<String, AuthError> {
    let alphabet = PAIRING_CODE_ALPHABET.as_bytes();
    // Bytes at or above this bound would bias the remainder, so they are redrawn.
    let limit = 256usize - (256usize % alphabet.len());
    let mut code = String::with_capacity(PAIRING_CODE_LENGTH);
    let mut buffer = [0u8; 16];
    while code.len() < PAIRING_CODE_LENGTH {
        getrandom::fill(&mut buffer).map_err(|error| AuthError::Random(error.to_string()))?;
        for byte in buffer {
            if usize::from(byte) >= limit {
                continue;
            }
            code.push(char::from(alphabet[usize::from(byte) % alphabet.len()]));
            if code.len() == PAIRING_CODE_LENGTH {
                break;
            }
        }
    }
    Ok(code)
}

/// The current Unix time in milliseconds; `0` before the epoch.
fn wall_clock_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_millis()).unwrap_or(0))
}

/// In-memory session and WebSocket ticket store.
#[derive(Debug)]
pub struct AuthStore {
    config: AuthConfig,
    /// The HMAC key signing session tokens and WebSocket tickets, TS `server-signing-key`.
    signing_key: [u8; 32],
    repository: Arc<dyn SessionRepository>,
    /// Announces every removed session id, like the TS `SessionStore` change stream.
    invalidations: tokio::sync::broadcast::Sender<String>,
    /// The browser cookie name and the origins allowed to present it.
    browser: BrowserPolicy,
}

fn scope_value(scope: AuthEnvironmentScope) -> String {
    serde_json::to_value(scope)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn session_method_text(method: ServerAuthSessionMethod) -> &'static str {
    match method {
        ServerAuthSessionMethod::BrowserSessionCookie => "browser-session-cookie",
        ServerAuthSessionMethod::BearerAccessToken => "bearer-access-token",
        ServerAuthSessionMethod::DpopAccessToken => "dpop-access-token",
    }
}

impl AuthStore {
    /// A store that accepts the given desktop bootstrap credentials, keeps its sessions in memory
    /// and signs them with a fresh random key.
    ///
    /// # Errors
    /// [`AuthError::Random`] when the operating system random source fails.
    pub fn new(config: AuthConfig) -> Result<Self, AuthError> {
        Ok(Self::with_repository(
            config,
            random_bytes()?,
            Arc::new(MemorySessionRepository::new()),
        ))
    }

    /// A store that accepts the given credentials, signs with `signing_key` and persists through
    /// `repository`, like the TS `SessionStore` over `statev2.sqlite`.
    #[must_use]
    pub fn with_key(mut self, signing_key: [u8; 32]) -> Self {
        self.signing_key = signing_key;
        self
    }

    #[must_use]
    pub fn with_repository(
        config: AuthConfig,
        signing_key: [u8; 32],
        repository: Arc<dyn SessionRepository>,
    ) -> Self {
        let (invalidations, _) = tokio::sync::broadcast::channel(INVALIDATION_CHANNEL_CAPACITY);
        Self {
            config,
            signing_key,
            repository,
            invalidations,
            browser: BrowserPolicy::default(),
        }
    }

    /// This store with the browser cookie name and trusted origins the server resolved.
    #[must_use]
    pub fn with_browser_policy(mut self, browser: BrowserPolicy) -> Self {
        self.browser = browser;
        self
    }

    /// The browser cookie name and the origins allowed to present it.
    #[must_use]
    pub fn browser_policy(&self) -> &BrowserPolicy {
        &self.browser
    }

    /// Subscribes to session removals, like the TS `SessionStore.awaitInvalidation` stream.
    #[must_use]
    pub fn subscribe_invalidations(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.invalidations.subscribe()
    }

    /// True while `session_id` names a live, unexpired row.
    #[must_use]
    pub fn is_session_active(&self, session_id: &str, now_ms: i64) -> bool {
        self.repository.get_session(session_id).is_ok_and(|record| {
            record.is_some_and(|record| {
                record.revoked_at_ms.is_none() && record.expires_at_ms > now_ms
            })
        })
    }

    /// Drops the `session_id` row and announces it afterwards; true when one was revoked.
    #[must_use]
    pub fn revoke_session(&self, session_id: &str) -> bool {
        self.revoke_session_at(session_id, wall_clock_ms())
            .unwrap_or(false)
    }

    /// Stamps `revoked_at` on the `session_id` row at `now_ms` and announces it; true when the
    /// row was live. A DPoP-bound row revokes its whole connect device instead.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository refuses the revoke.
    pub fn revoke_session_at(&self, session_id: &str, now_ms: i64) -> Result<bool, AuthError> {
        let proof_key = self
            .repository
            .get_session(session_id)?
            .and_then(|record| record.proof_key_thumbprint);
        if let Some(proof_key) = proof_key {
            let (device_removed, revoked) =
                self.repository.revoke_connect_device(&proof_key, now_ms)?;
            for revoked_session_id in &revoked {
                let _ = self.invalidations.send(revoked_session_id.clone());
            }
            return Ok(device_removed || !revoked.is_empty());
        }
        let revoked = self.repository.revoke_session(session_id, now_ms)?;
        if revoked {
            let _ = self.invalidations.send(session_id.to_owned());
        }
        Ok(revoked)
    }

    /// Revokes the `target_session_id` row for the caller `current_session_id`, following TS
    /// `revokeClientSession`: when both sessions share a connect device proof key, only the
    /// target row is revoked so the caller's own device survives.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository refuses the revoke.
    pub fn revoke_client_session(
        &self,
        current_session_id: &str,
        target_session_id: &str,
        now_ms: i64,
    ) -> Result<bool, AuthError> {
        let target = self.repository.get_session(target_session_id)?;
        let current = self.repository.get_session(current_session_id)?;
        let shares_device = target
            .as_ref()
            .and_then(|record| record.proof_key_thumbprint.as_deref())
            .is_some_and(|target_key| {
                current
                    .as_ref()
                    .and_then(|record| record.proof_key_thumbprint.as_deref())
                    == Some(target_key)
            });
        if shares_device {
            let revoked = self.repository.revoke_session(target_session_id, now_ms)?;
            if revoked {
                let _ = self.invalidations.send(target_session_id.to_owned());
            }
            return Ok(revoked);
        }
        self.revoke_session_at(target_session_id, now_ms)
    }

    /// Revokes every live session but `current_session_id` and announces each one; returns how
    /// many rows were revoked.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository refuses the revokes.
    pub fn revoke_other_sessions(
        &self,
        current_session_id: &str,
        now_ms: i64,
    ) -> Result<usize, AuthError> {
        let current = self.repository.get_session(current_session_id)?;
        self.repository.revoke_connect_devices_except(
            current
                .as_ref()
                .and_then(|record| record.proof_key_thumbprint.as_deref()),
            now_ms,
        )?;
        let revoked = self
            .repository
            .revoke_all_except_session(current_session_id, now_ms)?;
        for session_id in &revoked {
            let _ = self.invalidations.send(session_id.clone());
        }
        Ok(revoked.len())
    }

    /// Stamps the live `session_id` row's last connection, like a successful `/ws` upgrade.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository refuses the write.
    pub fn mark_connected(&self, session_id: &str, now_ms: i64) -> Result<(), AuthError> {
        Ok(self.repository.mark_connected(session_id, now_ms)?)
    }

    /// Every live, unexpired session row at `now_ms`, newest first.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository refuses the read.
    pub fn list_active_sessions(&self, now_ms: i64) -> Result<Vec<AuthSessionRecord>, AuthError> {
        Ok(self.repository.list_active_sessions(now_ms)?)
    }

    /// Every unspent, unrevoked and unexpired pairing link at `now_ms`.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository refuses the read.
    pub fn list_active_pairing_links(
        &self,
        now_ms: i64,
    ) -> Result<Vec<AuthPairingLinkRecord>, AuthError> {
        Ok(self.repository.list_active_pairing_links(now_ms)?)
    }

    /// Mints a pairing link row.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository refuses the write.
    pub fn create_pairing_link(&self, link: &AuthPairingLinkRecord) -> Result<(), AuthError> {
        Ok(self.repository.create_pairing_link(link)?)
    }

    /// Spends the link `credential` names at `now_ms`.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository refuses the write.
    pub fn consume_pairing_link(
        &self,
        credential: &str,
        now_ms: i64,
    ) -> Result<Option<AuthPairingLinkRecord>, AuthError> {
        Ok(self.repository.consume_pairing_link(credential, now_ms)?)
    }

    /// TS `EnvironmentAuth.revokeConnectDevice`: stops trusting a device key in one transaction
    /// (its unspent links, its device row, the sessions it holds) and announces each revoked
    /// session; true when a device row or a live session went.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository refuses the revoke.
    pub fn revoke_connect_device(
        &self,
        proof_key_thumbprint: &str,
        now_ms: i64,
    ) -> Result<bool, AuthError> {
        let (device_removed, revoked) = self
            .repository
            .revoke_connect_device(proof_key_thumbprint, now_ms)?;
        for session_id in &revoked {
            let _ = self.invalidations.send(session_id.clone());
        }
        Ok(device_removed || !revoked.is_empty())
    }

    /// Revokes the unspent pairing link `id` names.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository refuses the revoke.
    pub fn revoke_pairing_link(&self, id: &str, now_ms: i64) -> Result<bool, AuthError> {
        Ok(self.repository.revoke_pairing_link(id, now_ms)?)
    }

    /// The credentials this store accepts.
    #[must_use]
    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    /// Exchanges a desktop bootstrap credential for a bearer access token, following TS
    /// `exchangeBootstrapCredentialForAccessToken`.
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] for an unknown credential, [`AuthError::ScopeNotGranted`]
    /// when no requested scope is granted and [`AuthError::Storage`] when the repository fails.
    pub fn exchange_bootstrap_token(
        &self,
        subject_token: &str,
        requested_scopes: Option<&[AuthEnvironmentScope]>,
        now_ms: i64,
    ) -> Result<IssuedAccessToken, AuthError> {
        let fixed_ok = self
            .config
            .desktop_bootstrap_token
            .as_deref()
            .is_some_and(|expected| expected.as_bytes().ct_eq(subject_token.as_bytes()).into());
        let derived_ok = self
            .config
            .desktop_bootstrap_secret
            .as_deref()
            .is_some_and(|secret| is_valid_desktop_bootstrap_token(secret, subject_token, now_ms));
        if !fixed_ok && !derived_ok {
            return self.exchange_pairing_credential(subject_token, requested_scopes, now_ms);
        }
        let scopes = match requested_scopes {
            None => AUTH_ADMINISTRATIVE_CLIENT_SCOPES.to_vec(),
            Some(requested) => {
                let mut granted = Vec::new();
                for &scope in requested {
                    if AUTH_ADMINISTRATIVE_CLIENT_SCOPES.contains(&scope)
                        && !granted.contains(&scope)
                    {
                        granted.push(scope);
                    }
                }
                if granted.is_empty() {
                    return Err(AuthError::ScopeNotGranted);
                }
                granted
            }
        };
        let expires_at_ms = now_ms + SESSION_TTL_MS;
        let record = AuthSessionRecord {
            session_id: uuid_v4()?,
            subject: DESKTOP_BOOTSTRAP_SUBJECT.to_owned(),
            scopes: scopes.clone(),
            method: ServerAuthSessionMethod::BearerAccessToken,
            issued_at_ms: now_ms,
            expires_at_ms,
            last_connected_at_ms: None,
            revoked_at_ms: None,
            proof_key_thumbprint: None,
        };
        // Like TS `replaceActiveForSubjectAndMethod`, a new exchange replaces the old tokens.
        let replaced = self.repository.revoke_active_sessions_for_subject(
            DESKTOP_BOOTSTRAP_SUBJECT,
            ServerAuthSessionMethod::BearerAccessToken,
            now_ms,
        )?;
        self.repository.create_session(&record)?;
        // Announce only once the row is written, so a listener re-reading sees the new state.
        for session_id in replaced {
            let _ = self.invalidations.send(session_id);
        }
        let claims = session_claims(
            &record.session_id,
            &record.subject,
            &record.scopes,
            record.method,
            record.issued_at_ms,
            record.expires_at_ms,
            record.proof_key_thumbprint.as_deref(),
        );
        let access_token = self.sign_claims(&claims)?;
        Ok(IssuedAccessToken {
            access_token,
            expires_in_seconds: SESSION_TTL_MS / 1000,
            scopes,
            session: Arc::new(session_of(&record)),
        })
    }

    /// TS `exchangeBootstrapCredentialForAccessToken` for a one-time pairing credential: the link
    /// is spent first, then the requested scopes narrow its grant into a bearer session.
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] for an unknown, spent, DPoP-bound or `mcp-client` link,
    /// [`AuthError::ScopeNotGranted`] when no requested scope is in the grant, and
    /// [`AuthError::Storage`] when the repository fails.
    fn exchange_pairing_credential(
        &self,
        credential: &str,
        requested_scopes: Option<&[AuthEnvironmentScope]>,
        now_ms: i64,
    ) -> Result<IssuedAccessToken, AuthError> {
        let grant = self
            .consume_pairing_link(credential, now_ms)?
            .ok_or(AuthError::InvalidCredential)?;
        // No DPoP proof verifier here, and MCP clients sign in through their own flow.
        if grant.subject == MCP_CLIENT_SUBJECT || grant.proof_key_thumbprint.is_some() {
            return Err(AuthError::InvalidCredential);
        }
        let scopes = match requested_scopes {
            None => grant.scopes.clone(),
            Some(requested) => {
                let mut granted = Vec::new();
                for &scope in requested {
                    if grant.scopes.contains(&scope) && !granted.contains(&scope) {
                        granted.push(scope);
                    }
                }
                granted
            }
        };
        if scopes.is_empty() {
            return Err(AuthError::ScopeNotGranted);
        }
        self.issue_session_record(
            &grant.subject,
            &scopes,
            ServerAuthSessionMethod::BearerAccessToken,
            SESSION_TTL_MS,
            now_ms,
            false,
        )
    }

    /// Mints a one-time pairing credential, following TS `PairingGrantStore.issueOneTimeToken`.
    ///
    /// # Errors
    /// [`AuthError::Random`] when the random source fails and [`AuthError::Storage`] when the
    /// repository refuses the write.
    pub fn issue_pairing_credential(
        &self,
        scopes: &[AuthEnvironmentScope],
        ttl_ms: i64,
        label: Option<String>,
        subject: &str,
        now_ms: i64,
    ) -> Result<AuthPairingLinkRecord, AuthError> {
        let link = AuthPairingLinkRecord {
            id: uuid_v4()?,
            credential: pairing_code()?,
            method: "one-time-token".to_owned(),
            scopes: scopes.to_vec(),
            subject: subject.to_owned(),
            label,
            proof_key_thumbprint: None,
            created_at_ms: now_ms,
            expires_at_ms: now_ms + ttl_ms,
            consumed_at_ms: None,
            revoked_at_ms: None,
        };
        self.create_pairing_link(&link)?;
        Ok(link)
    }

    /// Spends the pairing credential `credential` names and mints the browser-session cookie
    /// token for its grant, following TS `EnvironmentAuth.createBrowserSession`. MCP client
    /// subjects never become browser sessions.
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] when the link is unknown, spent, revoked, expired or
    /// carries the `mcp-client` subject, and [`AuthError::Storage`] when the repository fails.
    pub fn create_browser_session(
        &self,
        credential: &str,
        now_ms: i64,
    ) -> Result<IssuedAccessToken, AuthError> {
        let grant = self
            .consume_pairing_link(credential, now_ms)?
            .ok_or(AuthError::InvalidCredential)?;
        if grant.subject == MCP_CLIENT_SUBJECT {
            return Err(AuthError::InvalidCredential);
        }
        self.issue_session_record(
            &grant.subject,
            &grant.scopes,
            ServerAuthSessionMethod::BrowserSessionCookie,
            SESSION_TTL_MS,
            now_ms,
            false,
        )
    }

    /// Issues a bearer session for `subject` and `scopes`, following TS `EnvironmentAuth.issueSession`.
    /// The label names the client in listings this server does not persist, so it is not stored.
    ///
    /// # Errors
    /// [`AuthError::Random`] when the random source fails and [`AuthError::Storage`] when the
    /// repository fails.
    pub fn issue_session(
        &self,
        subject: &str,
        scopes: &[AuthEnvironmentScope],
        ttl_ms: i64,
        _label: Option<String>,
        now_ms: i64,
    ) -> Result<IssuedAccessToken, AuthError> {
        self.issue_session_record(
            subject,
            scopes,
            ServerAuthSessionMethod::BearerAccessToken,
            ttl_ms,
            now_ms,
            false,
        )
    }

    /// Issues the `mcp-client` bearer session a linked environment holds, signed with `plk: 1`
    /// so the link routes can tell it from any other agent session (TS `peerLink: true`).
    ///
    /// # Errors
    /// [`AuthError::Random`] when the random source fails and [`AuthError::Storage`] when the
    /// repository fails.
    pub fn issue_peer_link_session(
        &self,
        scopes: &[AuthEnvironmentScope],
        ttl_ms: i64,
        now_ms: i64,
    ) -> Result<IssuedAccessToken, AuthError> {
        self.issue_session_record(
            MCP_CLIENT_SUBJECT,
            scopes,
            ServerAuthSessionMethod::BearerAccessToken,
            ttl_ms,
            now_ms,
            true,
        )
    }

    /// Verifies a browser-session cookie token and returns its session plus the method its row
    /// records; the exact complement of the MCP rule, so `mcp-client` sessions fail closed here.
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] when the token is unknown or its session expired, and
    /// [`AuthError::Storage`] when the repository fails.
    pub fn authenticate_cookie(
        &self,
        token: &str,
        now_ms: i64,
    ) -> Result<AuthenticatedSession, AuthError> {
        self.authenticate_bearer_details(token, now_ms)
    }

    /// Writes a session row for `subject` and `scopes` and signs its token.
    ///
    /// # Errors
    /// [`AuthError::Random`] when the random source fails, [`AuthError::Encoding`] when the
    /// claims cannot be signed and [`AuthError::Storage`] when the repository fails.
    fn issue_session_record(
        &self,
        subject: &str,
        scopes: &[AuthEnvironmentScope],
        method: ServerAuthSessionMethod,
        ttl_ms: i64,
        now_ms: i64,
        peer_link: bool,
    ) -> Result<IssuedAccessToken, AuthError> {
        let record = AuthSessionRecord {
            session_id: uuid_v4()?,
            subject: subject.to_owned(),
            scopes: scopes.to_vec(),
            method,
            issued_at_ms: now_ms,
            expires_at_ms: now_ms + ttl_ms,
            last_connected_at_ms: None,
            revoked_at_ms: None,
            proof_key_thumbprint: None,
        };
        self.repository.create_session(&record)?;
        let mut claims = session_claims(
            &record.session_id,
            &record.subject,
            &record.scopes,
            record.method,
            record.issued_at_ms,
            record.expires_at_ms,
            record.proof_key_thumbprint.as_deref(),
        );
        if peer_link && let Some(claims) = claims.as_object_mut() {
            claims.insert("plk".to_owned(), json!(1));
        }
        let access_token = self.sign_claims(&claims)?;
        Ok(IssuedAccessToken {
            access_token,
            expires_in_seconds: ttl_ms / 1000,
            scopes: record.scopes.clone(),
            session: Arc::new(session_of(&record)),
        })
    }

    /// Verifies a bearer access token and returns its session.
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] when the token is unknown or its session expired, and
    /// [`AuthError::Storage`] when the repository fails.
    pub fn authenticate_bearer(
        &self,
        token: &str,
        now_ms: i64,
    ) -> Result<Arc<AuthSession>, AuthError> {
        Ok(self.authenticate_bearer_details(token, now_ms)?.session)
    }

    /// Verifies a bearer access token and returns its session plus the method its row records.
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] when the token is unknown or its session expired, and
    /// [`AuthError::Storage`] when the repository fails.
    pub fn authenticate_bearer_details(
        &self,
        token: &str,
        now_ms: i64,
    ) -> Result<AuthenticatedSession, AuthError> {
        let claims = self.verify_claims(token, "session", now_ms)?;
        let session_id = claim_str(&claims, "sid").ok_or(AuthError::InvalidCredential)?;
        let record = self
            .active_record(&session_id, now_ms)?
            .ok_or(AuthError::InvalidCredential)?;
        if rejects_outside_mcp_or_dpop(&record) {
            return Err(AuthError::InvalidCredential);
        }
        Ok(AuthenticatedSession {
            session: Arc::new(session_of(&record)),
            method: record.method,
            peer_link: false,
        })
    }

    /// Verifies a bearer token for the MCP endpoint: the exact complement of
    /// [`Self::authenticate_bearer_details`], it accepts only `mcp-client` sessions (and still
    /// fails closed on DPoP-bound credentials).
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] when the token is unknown, expired, DPoP-bound or not an
    /// `mcp-client` session, and [`AuthError::Storage`] when the repository fails.
    pub fn authenticate_mcp_bearer(
        &self,
        token: &str,
        now_ms: i64,
    ) -> Result<AuthenticatedSession, AuthError> {
        let claims = self.verify_claims(token, "session", now_ms)?;
        let session_id = claim_str(&claims, "sid").ok_or(AuthError::InvalidCredential)?;
        let record = self
            .active_record(&session_id, now_ms)?
            .ok_or(AuthError::InvalidCredential)?;
        if record.subject != MCP_CLIENT_SUBJECT
            || record.proof_key_thumbprint.is_some()
            || record.method != ServerAuthSessionMethod::BearerAccessToken
        {
            return Err(AuthError::InvalidCredential);
        }
        Ok(AuthenticatedSession {
            session: Arc::new(session_of(&record)),
            method: record.method,
            peer_link: claims.get("plk") == Some(&json!(1)),
        })
    }

    /// Issues a signed, reusable WebSocket ticket for a session.
    ///
    /// # Errors
    /// [`AuthError::Encoding`] when the expiry cannot be formatted as a JS date string.
    pub fn issue_ws_ticket(
        &self,
        session: &AuthSession,
        ticket_use: Option<AuthWebSocketTicketUse>,
        now_ms: i64,
    ) -> Result<IssuedWsTicket, AuthError> {
        let expires_at_ms = now_ms + WS_TICKET_TTL_MS;
        let claims = ws_claims(
            &session.session_id,
            ticket_use.map(ticket_use_audience),
            None,
            now_ms,
            expires_at_ms,
        );
        Ok(IssuedWsTicket {
            ticket: self.sign_claims(&claims)?,
            expires_at: DateTimeUtc::from_epoch_millis(expires_at_ms)
                .map_err(|error| AuthError::Encoding(error.to_string()))?
                .to_iso_string(),
        })
    }

    /// Verifies a WebSocket ticket and returns the session it names. Tickets are reusable until
    /// they expire, like the TS behaviour.
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] when the ticket is malformed, badly signed, expired,
    /// issued for another audience, or its session is gone or expired.
    pub fn verify_ws_ticket(
        &self,
        ticket: &str,
        ticket_use: AuthWebSocketTicketUse,
        now_ms: i64,
    ) -> Result<Arc<AuthSession>, AuthError> {
        let claims = self.verify_claims(ticket, "websocket", now_ms)?;
        if claims.contains_key("jkt") {
            return Err(AuthError::InvalidCredential);
        }
        if claim_str(&claims, "aud").is_some_and(|aud| aud != ticket_use_audience(ticket_use)) {
            return Err(AuthError::InvalidCredential);
        }
        let session_id = claim_str(&claims, "sid").ok_or(AuthError::InvalidCredential)?;
        let record = self
            .active_record(&session_id, now_ms)?
            .ok_or(AuthError::InvalidCredential)?;
        if rejects_outside_mcp_or_dpop(&record) {
            return Err(AuthError::InvalidCredential);
        }
        Ok(Arc::new(session_of(&record)))
    }

    /// The live, unexpired, unrevoked row `session_id` names.
    ///
    /// # Errors
    /// [`AuthError::Storage`] when the repository fails.
    fn active_record(
        &self,
        session_id: &str,
        now_ms: i64,
    ) -> Result<Option<AuthSessionRecord>, AuthError> {
        Ok(self
            .repository
            .get_session(session_id)?
            .filter(|record| record.revoked_at_ms.is_none() && record.expires_at_ms > now_ms))
    }

    /// Verifies a signed token of `kind` and returns its claims.
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] when the token is malformed, badly signed, of another kind
    /// or expired.
    fn verify_claims(
        &self,
        token: &str,
        kind: &str,
        now_ms: i64,
    ) -> Result<Map<String, Value>, AuthError> {
        let (encoded_claims, signature) = token
            .split_once('.')
            .filter(|(payload, signature)| !payload.is_empty() && !signature.is_empty())
            .ok_or(AuthError::InvalidCredential)?;
        if !self.verify_signature(encoded_claims, signature) {
            return Err(AuthError::InvalidCredential);
        }
        let Some(bytes) = decode_lenient(encoded_claims) else {
            return Err(AuthError::InvalidCredential);
        };
        let claims: Value =
            serde_json::from_slice(&bytes).map_err(|_| AuthError::InvalidCredential)?;
        let Some(claims) = claims.as_object() else {
            return Err(AuthError::InvalidCredential);
        };
        if !claim_int(claims, "v").is_some_and(|version| version == 1 || version == 2)
            || claims.get("kind") != Some(&json!(kind))
        {
            return Err(AuthError::InvalidCredential);
        }
        if claim_str(claims, "sid").is_none() {
            return Err(AuthError::InvalidCredential);
        }
        if claim_int(claims, "exp").is_none_or(|exp| exp <= now_ms) {
            return Err(AuthError::InvalidCredential);
        }
        Ok(claims.clone())
    }

    /// Signs `payload` like TS `PayloadSigner.sign`, unpadded base64url.
    #[must_use]
    pub fn sign_payload(&self, payload: &str) -> String {
        match hmac_sha256(&self.signing_key, payload.as_bytes()) {
            Ok(signature) => encode(&signature),
            Err(_) => String::new(),
        }
    }

    /// TS `PayloadSigner.verify`: false for a signature that does not base64url-decode.
    fn verify_signature(&self, payload: &str, signature: &str) -> bool {
        let Some(expected) = decode_lenient(signature) else {
            return false;
        };
        hmac_sha256(&self.signing_key, payload.as_bytes())
            .is_ok_and(|actual| bool::from(actual.as_slice().ct_eq(expected.as_slice())))
    }

    /// `base64url(JSON claims).HMAC(payload)`, the form `SessionStore.signClaims` produces.
    fn sign_claims(&self, claims: &Value) -> Result<String, AuthError> {
        let payload = serde_json::to_string(claims)
            .map_err(|error| AuthError::Encoding(error.to_string()))?;
        let encoded = encode(payload.as_bytes());
        let signature = encode(&hmac_sha256(&self.signing_key, encoded.as_bytes())?);
        Ok(format!("{encoded}.{signature}"))
    }
}

fn ticket_use_audience(ticket_use: AuthWebSocketTicketUse) -> &'static str {
    match ticket_use {
        AuthWebSocketTicketUse::Rpc => "rpc",
        AuthWebSocketTicketUse::Media => "media",
    }
}

/// True for credentials this server must fail closed on: MCP client sessions and any
/// DPoP-bound credential, whose proof this server cannot verify.
fn rejects_outside_mcp_or_dpop(record: &AuthSessionRecord) -> bool {
    record.subject == MCP_CLIENT_SUBJECT
        || record.proof_key_thumbprint.is_some()
        || record.method == ServerAuthSessionMethod::DpopAccessToken
}

/// The TS `SessionClaims` object, in the field order its schema declares.
fn session_claims(
    session_id: &str,
    subject: &str,
    scopes: &[AuthEnvironmentScope],
    method: ServerAuthSessionMethod,
    issued_at_ms: i64,
    expires_at_ms: i64,
    proof_key_thumbprint: Option<&str>,
) -> Value {
    let mut claims = Map::new();
    claims.insert("v".to_owned(), json!(1));
    claims.insert("kind".to_owned(), json!("session"));
    claims.insert("sid".to_owned(), json!(session_id));
    claims.insert("sub".to_owned(), json!(subject));
    claims.insert(
        "scopes".to_owned(),
        Value::Array(
            scopes
                .iter()
                .map(|scope| Value::String(scope_value(*scope)))
                .collect(),
        ),
    );
    claims.insert("method".to_owned(), json!(session_method_text(method)));
    if let Some(thumbprint) = proof_key_thumbprint {
        claims.insert("jkt".to_owned(), json!(thumbprint));
    }
    claims.insert("iat".to_owned(), json!(issued_at_ms));
    claims.insert("exp".to_owned(), json!(expires_at_ms));
    Value::Object(claims)
}

/// The TS `WebSocketClaims` object, in the field order its schema declares.
fn ws_claims(
    session_id: &str,
    audience: Option<&str>,
    proof_key_thumbprint: Option<&str>,
    issued_at_ms: i64,
    expires_at_ms: i64,
) -> Value {
    let mut claims = Map::new();
    claims.insert("v".to_owned(), json!(1));
    claims.insert("kind".to_owned(), json!("websocket"));
    claims.insert("sid".to_owned(), json!(session_id));
    if let Some(audience) = audience {
        claims.insert("aud".to_owned(), json!(audience));
    }
    if let Some(thumbprint) = proof_key_thumbprint {
        claims.insert("jkt".to_owned(), json!(thumbprint));
    }
    claims.insert("iat".to_owned(), json!(issued_at_ms));
    claims.insert("exp".to_owned(), json!(expires_at_ms));
    Value::Object(claims)
}

fn session_of(record: &AuthSessionRecord) -> AuthSession {
    AuthSession {
        session_id: record.session_id.clone(),
        subject: record.subject.clone(),
        scopes: record.scopes.clone(),
        expires_at_ms: record.expires_at_ms,
    }
}

fn claim_str(claims: &Map<String, Value>, key: &str) -> Option<String> {
    claims.get(key)?.as_str().map(str::to_owned)
}

fn claim_int(claims: &Map<String, Value>, key: &str) -> Option<i64> {
    claims.get(key)?.as_i64()
}

#[cfg(test)]
mod golden_tests {
    use super::*;

    fn fixture() -> Value {
        t3_parity_harness::load_golden_json("auth/session_tokens.json")
    }

    fn fixture_key() -> [u8; 32] {
        let value = fixture();
        let hex = value["secretHex"].as_str().expect("the secret hex");
        let bytes: Vec<u8> = (0..hex.len() / 2)
            .map(|index| {
                u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).expect("a hex byte")
            })
            .collect();
        <[u8; 32]>::try_from(bytes).expect("a 32-byte key")
    }

    /// A store whose tokens the fixture's key signs, so the golden tokens can be reproduced.
    fn golden_store() -> AuthStore {
        AuthStore::new(AuthConfig::default())
            .expect("auth store")
            .with_key(fixture_key())
    }

    #[test]
    fn every_signing_signature_matches_the_fixture() {
        let store = golden_store();
        let value = fixture();
        let signatures = value["signatures"].as_array().expect("the signatures");
        assert!(!signatures.is_empty(), "case the fixture has signatures");
        for entry in signatures {
            let payload = entry["payload"].as_str().expect("the payload");
            let expected = entry["signature"].as_str().expect("the signature");
            assert_eq!(
                store.sign_payload(payload),
                expected,
                "case signature of {payload:?}"
            );
        }
    }

    #[test]
    fn every_verify_case_matches_the_fixture() {
        let store = golden_store();
        let value = fixture();
        let cases = value["verify"].as_array().expect("the verify cases");
        assert!(!cases.is_empty(), "case the fixture has verify cases");
        for entry in cases {
            let payload = entry["payload"].as_str().expect("the payload");
            let signature = entry["signature"].as_str().expect("the signature");
            let valid = entry["valid"].as_bool().expect("the verdict");
            assert_eq!(
                store.verify_signature(payload, signature),
                valid,
                "case verify of {payload:?} with {signature:?}"
            );
        }
    }

    #[test]
    fn every_session_token_is_reproduced_and_verified() {
        let store = golden_store();
        let value = fixture();
        let cases = value["sessionTokens"]
            .as_array()
            .expect("the session tokens");
        assert!(!cases.is_empty(), "case the fixture has session tokens");
        for entry in cases {
            let name = entry["name"].as_str().expect("the name");
            let claims = &entry["claims"];
            let expected = entry["token"].as_str().expect("the token");
            assert_eq!(
                store.sign_claims(claims),
                Ok(expected.to_owned()),
                "case {name}"
            );
            let verified = store
                .verify_claims(expected, "session", 1_767_225_600_000)
                .expect("the token verifies");
            assert_eq!(
                Value::Object(verified),
                *claims,
                "case {name} decodes back to its claims"
            );
        }
    }

    #[test]
    fn every_websocket_token_is_reproduced_and_verified() {
        let store = golden_store();
        let value = fixture();
        let cases = value["webSocketTokens"]
            .as_array()
            .expect("the websocket tokens");
        assert!(!cases.is_empty(), "case the fixture has websocket tokens");
        for entry in cases {
            let name = entry["name"].as_str().expect("the name");
            let claims = &entry["claims"];
            let expected = entry["token"].as_str().expect("the token");
            assert_eq!(
                store.sign_claims(claims),
                Ok(expected.to_owned()),
                "case {name}"
            );
            let verified = store
                .verify_claims(expected, "websocket", 1_767_225_600_000)
                .expect("the token verifies");
            assert_eq!(
                Value::Object(verified),
                *claims,
                "case {name} decodes back to its claims"
            );
        }
    }

    #[test]
    fn a_tampered_token_is_rejected() {
        let store = golden_store();
        let value = fixture();
        for entry in value["sessionTokens"]
            .as_array()
            .expect("the session tokens")
        {
            let name = entry["name"].as_str().expect("the name");
            let token = entry["token"].as_str().expect("the token");
            let (claims, signature) = token.split_once('.').expect("a token");
            assert_eq!(
                store.verify_claims(&format!("{claims}.{signature}x"), "session", 0),
                Err(AuthError::InvalidCredential),
                "case {name} with a tampered signature"
            );
            let mut tampered_claims = entry["claims"].clone();
            tampered_claims["exp"] = json!(0);
            assert_eq!(
                store.verify_claims(
                    &store.sign_claims(&tampered_claims).expect("sign"),
                    "session",
                    0
                ),
                Err(AuthError::InvalidCredential),
                "case {name} with an expired token"
            );
        }
    }
}
/// The scopes `method` requires for `payload`, following TS `requiredScopesForRpcCall`.
///
/// # Errors
/// [`AuthorizationError::Unsupported`] for payload-scoped methods this server does not serve,
/// [`AuthorizationError::InvalidPayload`] when the payload does not decode, and
/// [`AuthorizationError::UnknownMethod`] for an unknown tag.
pub fn required_scopes_for_call(
    method: &str,
    payload: &Value,
) -> Result<Vec<AuthEnvironmentScope>, AuthorizationError> {
    if let Some(scopes) = payload_dependent_scopes(method, payload)? {
        return Ok(scopes);
    }
    if PAYLOAD_DEPENDENT_RPC_METHODS
        .binary_search_by(|entry| (*entry).cmp(method))
        .is_ok()
    {
        return Err(AuthorizationError::Unsupported(method.to_owned()));
    }
    let guarded = client_rpc_required_scopes(method, Some(payload))
        .map_err(|error| AuthorizationError::InvalidPayload(error.to_string()))?;
    if !guarded.is_empty() {
        return Ok(guarded);
    }
    RPC_REQUIRED_SCOPES
        .binary_search_by(|(name, _)| (*name).cmp(method))
        .map(|index| vec![RPC_REQUIRED_SCOPES[index].1])
        .ok()
        .filter(|scopes| !scopes.is_empty())
        .ok_or_else(|| AuthorizationError::UnknownMethod(method.to_owned()))
}

/// TS `assets.createUrl`: a resource read from the filesystem needs `filesystem:read`.
fn asset_url_scopes(payload: &Value) -> Option<Vec<AuthEnvironmentScope>> {
    let resource = payload.get("resource")?;
    let resource = serde_json::from_value::<AssetResource>(resource.clone()).ok()?;
    Some(vec![if resource.reads_filesystem() {
        AuthEnvironmentScope::FilesystemRead
    } else {
        AuthEnvironmentScope::OrchestrationRead
    }])
}

/// TS `requiredScopesForServerSettingsPatch` (settings.ts): which authority a settings patch
/// exercises, in the TS order settings, providers, access, operate.
fn settings_patch_scopes(patch: &Map<String, Value>) -> Vec<AuthEnvironmentScope> {
    const ACCESS_KEYS: [&str; 2] = ["requireConnectDeviceApproval", "enablePreviewTunnel"];
    const PROVIDER_KEYS: [&str; 6] = [
        "providers",
        "providerInstances",
        "usageLimitSources",
        "textGenerators",
        "secretProviders",
        "mcpServers",
    ];
    let mut changes_settings = false;
    let mut changes_providers = false;
    let mut changes_access = false;
    for key in patch.keys() {
        if ACCESS_KEYS.contains(&key.as_str()) {
            changes_access = true;
        } else if PROVIDER_KEYS.contains(&key.as_str()) {
            changes_providers = true;
        } else {
            changes_settings = true;
        }
    }
    let entries = |key: &str| -> Vec<&Value> {
        patch
            .get(key)
            .and_then(Value::as_object)
            .map(|entries| entries.values().collect())
            .unwrap_or_default()
    };
    if patch.values().any(contains_secret_reference) {
        changes_providers = true;
    }
    if entries("secretProviders").into_iter().any(Value::is_null) {
        changes_settings = true;
    }
    let project_overrides = entries("projectSettingsOverrides");
    if project_overrides.iter().any(|entry| {
        entry
            .get("mcpServers")
            .and_then(Value::as_object)
            .is_some_and(|servers| {
                servers
                    .values()
                    .any(|server| server.get("transport").is_some())
            })
    }) {
        changes_providers = true;
    }
    let carries_project_scripts = patch.contains_key("defaultProjectScripts")
        || entries("projectScriptOverrides")
            .into_iter()
            .any(|scripts| !scripts.is_null())
        || project_overrides
            .iter()
            .any(|entry| entry.get("defaultProjectScripts").is_some());
    let mut scopes = Vec::new();
    if changes_settings || (!changes_providers && !changes_access) {
        scopes.push(AuthEnvironmentScope::SettingsWrite);
    }
    if changes_providers {
        scopes.push(AuthEnvironmentScope::ProvidersManage);
    }
    if changes_access {
        scopes.push(AuthEnvironmentScope::AccessWrite);
    }
    if carries_project_scripts {
        scopes.push(AuthEnvironmentScope::OrchestrationOperate);
    }
    scopes
}

/// `secrets.answerRequest`: a `reference` answer reads a secret the caller names, as a saved
/// reference does; `None` when the answer has no type.
fn secret_answer_scopes(payload: &Value) -> Option<Vec<AuthEnvironmentScope>> {
    let kind = payload
        .get("answer")
        .and_then(|answer| answer.get("type"))
        .and_then(Value::as_str)?;
    Some(if kind == "reference" {
        vec![
            AuthEnvironmentScope::OrchestrationOperate,
            AuthEnvironmentScope::ProvidersManage,
        ]
    } else {
        vec![AuthEnvironmentScope::OrchestrationOperate]
    })
}

/// The payload-dependent rules of TS `requiredScopesForRpcCall` this server serves; `None` for
/// every other method.
fn payload_dependent_scopes(
    method: &str,
    payload: &Value,
) -> Result<Option<Vec<AuthEnvironmentScope>>, AuthorizationError> {
    let invalid = || AuthorizationError::InvalidPayload(format!("invalid input for {method}"));
    match method {
        "server.updateSettings" => {
            let input = payload.as_object().ok_or_else(invalid)?;
            let patch = input
                .get("patch")
                .and_then(Value::as_object)
                .ok_or_else(invalid)?;
            let mut scopes = settings_patch_scopes(patch);
            // TS `optionalKey(ProviderInstanceMutation)`: omitted is fine, `null` never decodes.
            if input
                .get("providerInstanceMutation")
                .is_some_and(|mutation| !mutation.is_object())
            {
                return Err(invalid());
            }
            if input.contains_key("providerInstanceMutation") {
                if patch.is_empty() {
                    return Ok(Some(vec![AuthEnvironmentScope::ProvidersManage]));
                }
                if !scopes.contains(&AuthEnvironmentScope::ProvidersManage) {
                    scopes.push(AuthEnvironmentScope::ProvidersManage);
                }
            }
            Ok(Some(scopes))
        }
        "orchestration.dispatchCommand" => {
            let command = payload.as_object().ok_or_else(invalid)?;
            let kind = command
                .get("type")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            let guarded = client_rpc_required_scopes(method, Some(payload))
                .map_err(|error| AuthorizationError::InvalidPayload(error.to_string()))?;
            let mut scopes = if guarded.is_empty() {
                vec![AuthEnvironmentScope::OrchestrationOperate]
            } else {
                guarded
            };
            let text = |key: &str| command.get(key).and_then(Value::as_str);
            let no_attachments = |key: &str| {
                command
                    .get(key)
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty)
            };
            let signs_out = match kind {
                "message.dispatch" | "queued-run.edit" => {
                    no_attachments("attachments") && text("text").is_some_and(is_sign_out_prompt)
                }
                "delegated_task.request" => text("task").is_some_and(is_sign_out_prompt),
                _ => false,
            };
            if signs_out {
                scopes.push(AuthEnvironmentScope::ProvidersManage);
            }
            Ok(Some(scopes))
        }
        "device.list" | "device.easAccount" | "device.simlockIdentity" => {
            device_scopes(method, payload).map(Some).ok_or_else(invalid)
        }
        "orchestration.launchThread" => launch_thread_scopes(payload).map(Some).ok_or_else(invalid),
        "assets.createUrl" => asset_url_scopes(payload).map(Some).ok_or_else(invalid),
        "secrets.answerRequest" => secret_answer_scopes(payload).map(Some).ok_or_else(invalid),
        "server.listTextGeneratorModels" => text_generator_scopes(method, payload).map(Some),
        "projects.mutate" => {
            let mutation = payload.as_object().ok_or_else(invalid)?;
            let kind = mutation
                .get("type")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            if !matches!(kind, "project.create" | "project.update" | "project.delete") {
                return Err(invalid());
            }
            let scripts = mutation.get("scripts");
            if kind == "project.delete" || scripts.is_none() {
                return Ok(Some(vec![AuthEnvironmentScope::OrchestrationOperate]));
            }
            // TS requiredScopesForServerSettingsPatch({ defaultProjectScripts }), deduped behind
            // orchestration:operate.
            let mut scopes = vec![
                AuthEnvironmentScope::OrchestrationOperate,
                AuthEnvironmentScope::SettingsWrite,
            ];
            if scripts.is_some_and(contains_secret_reference) {
                scopes.push(AuthEnvironmentScope::ProvidersManage);
            }
            Ok(Some(scopes))
        }
        _ => Ok(None),
    }
}

/// Device inspection is read-only, but host retry/tool mutation is operation-level; credential
/// checks are settings writes and secret-carrying checks also need provider authority.
fn device_scopes(method: &str, payload: &Value) -> Option<Vec<AuthEnvironmentScope>> {
    let input = payload.as_object()?;
    if method == "device.list" {
        let mutating = ["retryHostId", "updateTool"]
            .iter()
            .any(|key| input.get(*key).is_some_and(|value| !value.is_null()));
        return Some(vec![if mutating {
            AuthEnvironmentScope::OrchestrationOperate
        } else {
            AuthEnvironmentScope::OrchestrationRead
        }]);
    }
    Some(if contains_secret_reference(payload) {
        vec![
            AuthEnvironmentScope::SettingsWrite,
            AuthEnvironmentScope::ProvidersManage,
        ]
    } else {
        vec![AuthEnvironmentScope::SettingsWrite]
    })
}

/// `orchestration.launchThread`: `orchestration:operate`, plus `providers:manage` when the first
/// message is a provider sign-out prompt (TS `sendsProviderSignOutPrompt`); `None` for a non-object.
fn launch_thread_scopes(payload: &Value) -> Option<Vec<AuthEnvironmentScope>> {
    let input = payload.as_object()?;
    let mut scopes = vec![AuthEnvironmentScope::OrchestrationOperate];
    let signs_out = input
        .get("initialMessage")
        .and_then(Value::as_object)
        .is_some_and(|message| {
            message
                .get("attachments")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
                && message
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(is_sign_out_prompt)
        });
    if signs_out {
        scopes.push(AuthEnvironmentScope::ProvidersManage);
    }
    Some(scopes)
}

/// `server.listTextGeneratorModels` sends the credential it is given to a URL the caller names,
/// so a secret reference also needs what saving it would (TS `containsSecretReference`).
fn text_generator_scopes(
    method: &str,
    payload: &Value,
) -> Result<Vec<AuthEnvironmentScope>, AuthorizationError> {
    if !payload.is_object() {
        return Err(AuthorizationError::InvalidPayload(format!(
            "invalid input for {method}"
        )));
    }
    if contains_secret_reference(payload) {
        return Ok(vec![
            AuthEnvironmentScope::SettingsWrite,
            AuthEnvironmentScope::ProvidersManage,
        ]);
    }
    client_rpc_required_scopes(method, Some(payload))
        .map_err(|error| AuthorizationError::InvalidPayload(error.to_string()))
}

/// TS `isProviderSignOutPrompt` text check: `/logout`, trimmed, any case.
fn is_sign_out_prompt(text: &str) -> bool {
    t3_contracts::js::js_trim(text).to_lowercase() == "/logout"
}

/// True when `value` is a string that `TrimmedNonEmptyString` accepts: non-empty and already
/// trimmed of ECMAScript whitespace.
fn is_trimmed_non_empty_string(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty() && t3_contracts::js::js_trim(text) == text)
}

/// TS `containsSecretReference`: a `SecretReference` needs a non-empty, already-trimmed string
/// `provider` AND `reference`, matching its `TrimmedNonEmptyString` fields; nested values are
/// searched too.
fn contains_secret_reference(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            (is_trimmed_non_empty_string(map.get("provider"))
                && is_trimmed_non_empty_string(map.get("reference")))
                || map.values().any(contains_secret_reference)
        }
        Value::Array(items) => items.iter().any(contains_secret_reference),
        _ => false,
    }
}

/// The `EnvironmentAuthorizationError` payload the server sends for a denied call.
#[must_use]
pub fn authorization_error(required: AuthEnvironmentScope) -> Value {
    let response = auth_scope_required_response(required);
    json!({
        "_tag": "EnvironmentAuthorizationError",
        "message": format!("The authenticated token is missing required scope: {}.", scope_value(required)),
        "requiredScope": response.required_scope,
        "requiredPermission": response.required_permission,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_contracts::auth::AUTH_STANDARD_CLIENT_SCOPES;

    fn store() -> AuthStore {
        AuthStore::new(AuthConfig {
            desktop_bootstrap_token: Some("fixed-token".to_owned()),
            desktop_bootstrap_secret: Some("rotating-secret".to_owned()),
        })
        .expect("auth store")
    }

    #[test]
    fn only_a_signed_plk_claim_marks_a_peer_link_session() {
        let store = store();
        let scopes = [AuthEnvironmentScope::OrchestrationRead];
        let link = store
            .issue_peer_link_session(&scopes, 60_000, 1_000)
            .expect("link");
        let agent = store
            .issue_session(MCP_CLIENT_SUBJECT, &scopes, 60_000, None, 1_000)
            .expect("agent");
        let verified = |token: &str| store.authenticate_mcp_bearer(token, 2_000).expect("mcp");
        assert!(verified(&link.access_token).peer_link);
        assert!(!verified(&agent.access_token).peer_link);
        // Re-signing is the only way to add the claim; an edited payload fails verification.
        let (payload, signature) = agent.access_token.split_once('.').expect("token");
        let mut claims: Value =
            serde_json::from_slice(&decode_lenient(payload).expect("payload")).expect("claims");
        claims["plk"] = json!(1);
        let forged = format!("{}.{signature}", encode(claims.to_string().as_bytes()));
        assert!(store.authenticate_mcp_bearer(&forged, 2_000).is_err());
        // An expired link session is refused like any other.
        assert!(
            store
                .authenticate_mcp_bearer(&link.access_token, 90_000)
                .is_err()
        );
    }

    #[test]
    fn revocation_removes_the_session_and_announces_it() {
        let store = store();
        let issued = store
            .exchange_bootstrap_token("fixed-token", None, 0)
            .expect("exchange");
        let mut invalidations = store.subscribe_invalidations();
        assert!(store.is_session_active(&issued.session.session_id, 0));
        assert!(store.revoke_session(&issued.session.session_id));
        assert!(!store.revoke_session(&issued.session.session_id));
        assert_eq!(
            invalidations.try_recv().expect("invalidation"),
            issued.session.session_id
        );
        assert!(!store.is_session_active(&issued.session.session_id, 0));
        assert_eq!(
            store.authenticate_bearer(&issued.access_token, 0),
            Err(AuthError::InvalidCredential)
        );
    }

    #[test]
    fn a_replacement_exchange_announces_the_old_session() {
        let store = store();
        let first = store
            .exchange_bootstrap_token("fixed-token", None, 0)
            .expect("first");
        let mut invalidations = store.subscribe_invalidations();
        store
            .exchange_bootstrap_token("fixed-token", None, 1)
            .expect("second");
        assert_eq!(
            invalidations.try_recv().expect("invalidation"),
            first.session.session_id
        );
        assert!(!store.is_session_active(&first.session.session_id, 1));
    }

    #[test]
    fn is_session_active_respects_expiry() {
        let store = store();
        let issued = store
            .exchange_bootstrap_token("fixed-token", None, 0)
            .expect("exchange");
        assert!(
            store.is_session_active(&issued.session.session_id, issued.session.expires_at_ms - 1)
        );
        assert!(!store.is_session_active(&issued.session.session_id, issued.session.expires_at_ms));
        assert!(!store.is_session_active("unknown", 0));
    }

    #[test]
    fn exchange_with_fixed_token_grants_administrative_scopes() {
        let store = store();
        let issued = store
            .exchange_bootstrap_token("fixed-token", None, 1_000)
            .expect("exchange");
        assert_eq!(issued.expires_in_seconds, SESSION_TTL_MS / 1000);
        assert_eq!(issued.scopes, AUTH_ADMINISTRATIVE_CLIENT_SCOPES);
        assert_eq!(issued.session.subject, "desktop-bootstrap");
        assert_eq!(issued.session.expires_at_ms, 1_000 + SESSION_TTL_MS);
        let session = store
            .authenticate_bearer(&issued.access_token, 1_001)
            .expect("bearer");
        assert_eq!(&*session, &*issued.session);
    }

    #[test]
    fn exchange_with_secret_derived_token() {
        let store = store();
        let token = t3_shared::crypto::desktop_bootstrap_token::current_desktop_bootstrap_token(
            "rotating-secret",
            43_200_000,
        )
        .expect("derived token");
        let issued = store
            .exchange_bootstrap_token(&token, None, 43_200_000)
            .expect("derived exchange");
        assert_eq!(issued.session.subject, "desktop-bootstrap");
    }

    #[test]
    fn exchange_narrows_scopes_in_requested_order_and_dedupes() {
        let store = store();
        let requested = [
            AuthEnvironmentScope::RelayRead,
            AuthEnvironmentScope::ReviewWrite,
            AuthEnvironmentScope::OrchestrationRead,
            AuthEnvironmentScope::RelayRead,
        ];
        let issued = store
            .exchange_bootstrap_token("fixed-token", Some(&requested), 0)
            .expect("exchange");
        assert_eq!(
            issued.scopes,
            [
                AuthEnvironmentScope::RelayRead,
                AuthEnvironmentScope::OrchestrationRead
            ]
        );
    }

    #[test]
    fn exchange_rejects_unknown_and_empty_scope_requests() {
        let store = store();
        assert_eq!(
            store.exchange_bootstrap_token(
                "fixed-token",
                Some([AuthEnvironmentScope::ReviewWrite].as_slice()),
                0
            ),
            Err(AuthError::ScopeNotGranted)
        );
        assert_eq!(
            store.exchange_bootstrap_token("wrong-token", None, 0),
            Err(AuthError::InvalidCredential)
        );
    }

    #[test]
    fn a_new_exchange_replaces_older_desktop_bootstrap_tokens() {
        let store = store();
        let first = store
            .exchange_bootstrap_token("fixed-token", None, 0)
            .expect("first");
        let second = store
            .exchange_bootstrap_token("fixed-token", None, 1)
            .expect("second");
        assert_eq!(
            store.authenticate_bearer(&first.access_token, 2),
            Err(AuthError::InvalidCredential)
        );
        assert!(store.authenticate_bearer(&second.access_token, 2).is_ok());
    }

    #[test]
    fn expired_bearer_tokens_are_rejected() {
        let store = store();
        let issued = store
            .exchange_bootstrap_token("fixed-token", None, 0)
            .expect("exchange");
        assert_eq!(
            store.authenticate_bearer(&issued.access_token, issued.session.expires_at_ms),
            Err(AuthError::InvalidCredential)
        );
        assert_eq!(
            store.authenticate_bearer("unknown", 0),
            Err(AuthError::InvalidCredential)
        );
    }

    #[test]
    fn tickets_round_trip_and_are_reusable() {
        let store = store();
        let issued = store
            .exchange_bootstrap_token("fixed-token", None, 1_000)
            .expect("exchange");
        let ticket = store
            .issue_ws_ticket(&issued.session, None, 1_000)
            .expect("issue");
        assert_eq!(
            ticket.expires_at,
            DateTimeUtc::from_epoch_millis(1_000 + WS_TICKET_TTL_MS)
                .expect("date")
                .to_iso_string()
        );
        let session = store
            .verify_ws_ticket(&ticket.ticket, AuthWebSocketTicketUse::Rpc, 2_000)
            .expect("verify");
        assert_eq!(&*session, &*issued.session);
        let session = store
            .verify_ws_ticket(&ticket.ticket, AuthWebSocketTicketUse::Rpc, 300_000)
            .expect("reuse");
        assert_eq!(&*session, &*issued.session);
    }

    #[test]
    fn ticket_audience_is_enforced() {
        let store = store();
        let issued = store
            .exchange_bootstrap_token("fixed-token", None, 0)
            .expect("exchange");
        let ticket = store
            .issue_ws_ticket(&issued.session, Some(AuthWebSocketTicketUse::Rpc), 0)
            .expect("issue");
        assert!(
            store
                .verify_ws_ticket(&ticket.ticket, AuthWebSocketTicketUse::Rpc, 1)
                .is_ok()
        );
        assert_eq!(
            store.verify_ws_ticket(&ticket.ticket, AuthWebSocketTicketUse::Media, 1),
            Err(AuthError::InvalidCredential)
        );
    }

    #[test]
    fn tampered_and_expired_tickets_are_rejected() {
        let store = store();
        let issued = store
            .exchange_bootstrap_token("fixed-token", None, 0)
            .expect("exchange");
        let ticket = store
            .issue_ws_ticket(&issued.session, None, 0)
            .expect("issue");
        assert_eq!(
            store.verify_ws_ticket(&ticket.ticket, AuthWebSocketTicketUse::Rpc, 300_001),
            Err(AuthError::InvalidCredential),
            "expired ticket"
        );
        let mut parts = ticket.ticket.splitn(2, '.');
        let (claims, signature) = (
            parts.next().expect("claims"),
            parts.next().expect("signature"),
        );
        let tampered = format!("{claims}.{signature}x");
        assert_eq!(
            store.verify_ws_ticket(&tampered, AuthWebSocketTicketUse::Rpc, 1),
            Err(AuthError::InvalidCredential),
            "tampered signature"
        );
        assert_eq!(
            store.verify_ws_ticket("garbage", AuthWebSocketTicketUse::Rpc, 1),
            Err(AuthError::InvalidCredential)
        );
    }

    #[test]
    fn required_scopes_cover_table_guarded_and_unknown_methods() {
        assert_eq!(
            required_scopes_for_call("server.runStorageCleanup", &json!({})).expect("scopes"),
            [AuthEnvironmentScope::SettingsWrite]
        );
        assert_eq!(
            required_scopes_for_call("agentSessions.scan", &json!(null)).expect("scopes"),
            [AuthEnvironmentScope::OrchestrationRead]
        );
        assert_eq!(
            required_scopes_for_call("guestShare.create", &json!({})).expect("scopes"),
            [
                AuthEnvironmentScope::AccessWrite,
                AuthEnvironmentScope::OrchestrationRead
            ]
        );
        assert_eq!(
            required_scopes_for_call("projects.mutate", &json!({})),
            Err(AuthorizationError::InvalidPayload(
                "invalid input for projects.mutate".to_owned()
            ))
        );
        assert_eq!(
            required_scopes_for_call("server.retryResourceTelemetry", &json!({})),
            Err(AuthorizationError::Unsupported(
                "server.retryResourceTelemetry".to_owned()
            ))
        );
        assert_eq!(
            required_scopes_for_call(
                "secrets.answerRequest",
                &json!({ "answer": { "type": "reference" } })
            ),
            Ok(vec![
                AuthEnvironmentScope::OrchestrationOperate,
                AuthEnvironmentScope::ProvidersManage
            ])
        );
        assert_eq!(
            required_scopes_for_call(
                "secrets.answerRequest",
                &json!({ "answer": { "type": "decline" } })
            ),
            Ok(vec![AuthEnvironmentScope::OrchestrationOperate])
        );
        let asset = |resource: Value| json!({ "resource": resource });
        assert_eq!(
            required_scopes_for_call(
                "assets.createUrl",
                &asset(json!({ "_tag": "attachment", "attachmentId": "a" }))
            ),
            Ok(vec![AuthEnvironmentScope::OrchestrationRead])
        );
        assert_eq!(
            required_scopes_for_call(
                "assets.createUrl",
                &asset(json!({ "_tag": "workspace-file", "threadId": "t", "path": "a" }))
            ),
            Ok(vec![AuthEnvironmentScope::FilesystemRead])
        );
        assert_eq!(
            required_scopes_for_call(
                "assets.createUrl",
                &asset(
                    json!({ "_tag": "native-app-icon", "app": { "_tag": "app-path", "path": "/A" } })
                )
            ),
            Ok(vec![AuthEnvironmentScope::FilesystemRead])
        );
        assert_eq!(
            required_scopes_for_call("assets.createUrl", &json!({})),
            Err(AuthorizationError::InvalidPayload(
                "invalid input for assets.createUrl".to_owned()
            ))
        );
        for resource in [
            json!({ "_tag": "not-a-resource" }),
            json!({ "_tag": "attachment" }),
            json!({ "_tag": "workspace-file", "threadId": "t" }),
            json!({ "_tag": "attachment", "attachmentId": "a", "mimeType": null }),
        ] {
            assert!(
                matches!(
                    required_scopes_for_call("assets.createUrl", &asset(resource.clone())),
                    Err(AuthorizationError::InvalidPayload(_))
                ),
                "case {resource}"
            );
        }
        assert_eq!(
            required_scopes_for_call("nope", &json!(null)),
            Err(AuthorizationError::UnknownMethod("nope".to_owned()))
        );
        assert!(matches!(
            required_scopes_for_call("git.preparePullRequestThread", &json!(null)),
            Err(AuthorizationError::InvalidPayload(_))
        ));
    }

    #[test]
    fn dispatch_and_project_mutation_scopes_follow_their_payloads() {
        use AuthEnvironmentScope::{OrchestrationOperate, ProvidersManage, SettingsWrite};
        let scopes = |method: &str, payload: Value| {
            required_scopes_for_call(method, &payload).expect("scopes")
        };
        let dispatch = |text: &str, attachments: Value| json!({ "type": "message.dispatch", "text": text, "attachments": attachments });
        let method = "orchestration.dispatchCommand";
        assert_eq!(
            scopes(method, dispatch("hi", json!([]))),
            [OrchestrationOperate]
        );
        assert_eq!(
            scopes(method, dispatch("  /LOGOUT ", json!([]))),
            [OrchestrationOperate, ProvidersManage]
        );
        assert_eq!(
            scopes(method, dispatch("/logout", json!([{ "type": "image" }]))),
            [OrchestrationOperate]
        );
        assert_eq!(
            scopes(
                method,
                json!({ "type": "queued-run.edit", "text": "/logout" })
            ),
            [OrchestrationOperate]
        );
        assert_eq!(
            scopes(
                method,
                json!({ "type": "queued-run.edit", "text": "/logout", "attachments": [] })
            ),
            [OrchestrationOperate, ProvidersManage]
        );
        assert_eq!(
            scopes(
                method,
                json!({ "type": "delegated_task.request", "task": "/logout" })
            ),
            [OrchestrationOperate, ProvidersManage]
        );
        assert_eq!(
            scopes(method, json!({ "type": "thread.archive" })),
            [OrchestrationOperate]
        );
        assert!(matches!(
            required_scopes_for_call(method, &json!({ "text": "no type" })),
            Err(AuthorizationError::InvalidPayload(_))
        ));
        let mutate = "projects.mutate";
        assert_eq!(
            scopes(
                mutate,
                json!({ "type": "project.update", "projectId": "p" })
            ),
            [OrchestrationOperate]
        );
        assert_eq!(
            scopes(mutate, json!({ "type": "project.delete", "scripts": [] })),
            [OrchestrationOperate]
        );
        assert_eq!(
            scopes(mutate, json!({ "type": "project.create", "scripts": [] })),
            [OrchestrationOperate, SettingsWrite]
        );
        assert_eq!(
            scopes(
                mutate,
                json!({ "type": "project.update", "scripts": [{ "env": { "provider": "op", "reference": "x" } }] })
            ),
            [OrchestrationOperate, SettingsWrite, ProvidersManage]
        );
        assert!(matches!(
            required_scopes_for_call(mutate, &json!({ "type": "project.rename" })),
            Err(AuthorizationError::InvalidPayload(_))
        ));
    }

    #[test]
    fn authorization_error_matches_the_ts_shape() {
        let error = authorization_error(AuthEnvironmentScope::SettingsWrite);
        assert_eq!(
            error,
            json!({
                "_tag": "EnvironmentAuthorizationError",
                "message": "The authenticated token is missing required scope: settings:write.",
                "requiredScope": "orchestration:operate",
                "requiredPermission": "settings:write",
            })
        );
    }

    /// Signs a session token for `record` the way `exchange_bootstrap_token` does.
    fn signed_session_token(store: &AuthStore, record: &AuthSessionRecord) -> String {
        let claims = session_claims(
            &record.session_id,
            &record.subject,
            &record.scopes,
            record.method,
            record.issued_at_ms,
            record.expires_at_ms,
            record.proof_key_thumbprint.as_deref(),
        );
        store.sign_claims(&claims).expect("sign the claims")
    }

    fn stored_record(
        session_id: &str,
        mutate: impl FnOnce(&mut AuthSessionRecord),
    ) -> AuthSessionRecord {
        let mut record = AuthSessionRecord {
            session_id: session_id.to_owned(),
            subject: "desktop-bootstrap".to_owned(),
            scopes: vec![AuthEnvironmentScope::OrchestrationRead],
            method: ServerAuthSessionMethod::BearerAccessToken,
            issued_at_ms: 0,
            expires_at_ms: 600_000,
            last_connected_at_ms: None,
            revoked_at_ms: None,
            proof_key_thumbprint: None,
        };
        mutate(&mut record);
        record
    }

    #[test]
    fn mcp_client_and_dpop_bound_credentials_fail_closed() {
        let repository = Arc::new(MemorySessionRepository::new());
        let store = AuthStore::with_repository(
            AuthConfig::default(),
            [9u8; 32],
            repository.clone() as Arc<dyn SessionRepository>,
        );
        let mcp = stored_record("mcp-1", |record| {
            record.subject = MCP_CLIENT_SUBJECT.to_owned();
        });
        let dpop = stored_record("dpop-1", |record| {
            record.method = ServerAuthSessionMethod::DpopAccessToken;
            record.proof_key_thumbprint = Some("jkt-1".to_owned());
        });
        for record in [&mcp, &dpop] {
            repository
                .create_session(record)
                .expect("create the session");
            let token = signed_session_token(&store, record);
            assert_eq!(
                store.authenticate_bearer(&token, 1_000),
                Err(AuthError::InvalidCredential),
                "case bearer for {}",
                record.session_id
            );
            let ticket = store
                .issue_ws_ticket(&session_of(record), None, 1_000)
                .expect("issue the ticket");
            assert_eq!(
                store.verify_ws_ticket(&ticket.ticket, AuthWebSocketTicketUse::Rpc, 2_000),
                Err(AuthError::InvalidCredential),
                "case ticket for {}",
                record.session_id
            );
        }
    }

    #[test]
    fn mcp_bearer_needs_a_bearer_access_token_row() {
        let repository = Arc::new(MemorySessionRepository::new());
        let store = AuthStore::with_repository(
            AuthConfig::default(),
            [9u8; 32],
            repository.clone() as Arc<dyn SessionRepository>,
        );
        let bearer = stored_record("mcp-bearer", |record| {
            record.subject = MCP_CLIENT_SUBJECT.to_owned();
        });
        let cookie = stored_record("mcp-cookie", |record| {
            record.subject = MCP_CLIENT_SUBJECT.to_owned();
            record.method = ServerAuthSessionMethod::BrowserSessionCookie;
        });
        for record in [&bearer, &cookie] {
            repository
                .create_session(record)
                .expect("create the session");
        }
        assert!(
            store
                .authenticate_mcp_bearer(&signed_session_token(&store, &bearer), 1_000)
                .is_ok(),
            "case a bearer row"
        );
        assert_eq!(
            store
                .authenticate_mcp_bearer(&signed_session_token(&store, &cookie), 1_000)
                .map(|_| ()),
            Err(AuthError::InvalidCredential),
            "case a browser-cookie row"
        );
    }

    #[test]
    fn oauth_token_redeems_a_pairing_credential_once() {
        let store = store();
        let link = store
            .issue_pairing_credential(
                &[
                    AuthEnvironmentScope::OrchestrationRead,
                    AuthEnvironmentScope::OrchestrationOperate,
                ],
                60_000,
                None,
                ONE_TIME_TOKEN_SUBJECT,
                0,
            )
            .expect("issue the link");
        let narrowed = store
            .exchange_bootstrap_token(
                &link.credential,
                Some(&[
                    AuthEnvironmentScope::OrchestrationRead,
                    AuthEnvironmentScope::TerminalOperate,
                ]),
                1,
            )
            .expect("the pairing credential exchanges");
        assert_eq!(
            narrowed.scopes,
            vec![AuthEnvironmentScope::OrchestrationRead]
        );
        assert_eq!(narrowed.session.subject, ONE_TIME_TOKEN_SUBJECT);
        assert!(store.authenticate_bearer(&narrowed.access_token, 2).is_ok());
        assert_eq!(
            store
                .exchange_bootstrap_token(&link.credential, None, 3)
                .map(|_| ()),
            Err(AuthError::InvalidCredential),
            "case the spent credential"
        );
    }

    #[test]
    fn a_null_provider_instance_mutation_never_decodes() {
        assert!(matches!(
            required_scopes_for_call(
                "server.updateSettings",
                &json!({"patch": {}, "providerInstanceMutation": null})
            ),
            Err(AuthorizationError::InvalidPayload(_))
        ));
        assert!(
            required_scopes_for_call(
                "server.updateSettings",
                &json!({"patch": {}, "providerInstanceMutation": {"operation": "remove", "instanceId": "x"}})
            )
            .is_ok_and(|scopes| scopes == vec![AuthEnvironmentScope::ProvidersManage])
        );
    }

    #[test]
    fn browser_origins_follow_the_ts_rule() {
        let headers = |pairs: &[(&'static str, &'static str)]| {
            let mut map = axum::http::HeaderMap::new();
            for (name, value) in pairs {
                map.insert(*name, axum::http::HeaderValue::from_static(value));
            }
            map
        };
        let trusted = BrowserPolicy::default().trusted_origins;
        for (case, pairs, expected) in [
            ("no origin", &[("host", "127.0.0.1:3773")][..], true),
            (
                "same host",
                &[
                    ("origin", "http://127.0.0.1:3773"),
                    ("host", "127.0.0.1:3773"),
                ][..],
                true,
            ),
            (
                "default port dropped",
                &[("origin", "https://t3.example"), ("host", "t3.example")][..],
                true,
            ),
            (
                "sec-fetch-site same-origin",
                &[
                    ("origin", "https://elsewhere.example"),
                    ("sec-fetch-site", "same-origin"),
                ][..],
                true,
            ),
            (
                "forwarded host",
                &[
                    ("origin", "https://box.tailnet.ts.net"),
                    ("host", "127.0.0.1:3773"),
                    ("x-forwarded-host", "box.tailnet.ts.net, proxy"),
                ][..],
                true,
            ),
            ("desktop renderer", &[("origin", "t3code://app")][..], true),
            (
                "cross site",
                &[
                    ("origin", "https://evil.example"),
                    ("sec-fetch-site", "cross-site"),
                    ("host", "127.0.0.1:3773"),
                ][..],
                false,
            ),
            (
                "same site other port",
                &[
                    ("origin", "http://127.0.0.1:5000"),
                    ("host", "127.0.0.1:3773"),
                ][..],
                false,
            ),
            (
                "opaque origin",
                &[("origin", "null"), ("host", "127.0.0.1:3773")][..],
                false,
            ),
        ] {
            assert_eq!(
                is_browser_origin_allowed(&headers(pairs), &trusted),
                expected,
                "case {case}"
            );
        }
    }

    #[test]
    fn session_cookie_names_follow_resolve_session_cookie_name() {
        use sha2::Digest as _;
        let hash = |key: &str| {
            Sha256::digest(key.as_bytes())
                .iter()
                .take(6)
                .fold(String::new(), |mut out, byte| {
                    let _ = write!(out, "{byte:02x}");
                    out
                })
        };
        let input = |desktop, host| CookieNameInput {
            desktop,
            port: 3773,
            host,
            instance_key: "/home/me/.t3/userdata",
            environment_id: "env-1",
            development: false,
        };
        assert_eq!(
            resolve_session_cookie_name(&input(true, Some("0.0.0.0"))),
            "t3_session_3773"
        );
        assert_eq!(
            resolve_session_cookie_name(&input(false, Some("127.0.0.1"))),
            format!("t3_session_3773_{}", hash("/home/me/.t3/userdata"))
        );
        assert_eq!(
            resolve_session_cookie_name(&input(false, Some("0.0.0.0"))),
            format!("t3_session_{}", hash("env-1"))
        );
        assert_eq!(
            resolve_legacy_session_cookie_name(&input(false, Some("localhost"))),
            None
        );
        assert_eq!(
            resolve_legacy_session_cookie_name(&input(false, Some("0.0.0.0"))).as_deref(),
            Some("t3_session")
        );
        assert!(!is_remote_reachable_host(None));
        assert!(!is_remote_reachable_host(Some("127.0.0.2")));
        assert!(!is_remote_reachable_host(Some("[::1]")));
        assert!(is_remote_reachable_host(Some("192.168.1.4")));
    }

    #[test]
    fn a_ticket_carrying_a_jkt_claim_is_rejected() {
        let repository = Arc::new(MemorySessionRepository::new());
        let store = AuthStore::with_repository(
            AuthConfig::default(),
            [9u8; 32],
            repository.clone() as Arc<dyn SessionRepository>,
        );
        let record = stored_record("normal-1", |_| {});
        repository
            .create_session(&record)
            .expect("create the session");
        let claims = ws_claims(&record.session_id, None, Some("jkt-1"), 0, 600_000);
        let token = store.sign_claims(&claims).expect("sign the claims");
        assert_eq!(
            store.verify_ws_ticket(&token, AuthWebSocketTicketUse::Rpc, 1_000),
            Err(AuthError::InvalidCredential),
            "case a jkt claim on a normal session"
        );
    }

    #[test]
    fn revoking_a_proof_bound_session_revokes_its_device_sessions() {
        let repository = Arc::new(MemorySessionRepository::new());
        let store = AuthStore::with_repository(
            AuthConfig::default(),
            [9u8; 32],
            repository.clone() as Arc<dyn SessionRepository>,
        );
        let bound = stored_record("bound-1", |record| {
            record.proof_key_thumbprint = Some("jkt-1".to_owned());
        });
        let sibling = stored_record("bound-2", |record| {
            record.proof_key_thumbprint = Some("jkt-1".to_owned());
        });
        let plain = stored_record("plain-1", |_| {});
        for record in [&bound, &sibling, &plain] {
            repository
                .create_session(record)
                .expect("create the session");
        }
        assert!(store.revoke_session_at("bound-1", 1_000).expect("revoke"));
        assert!(
            !store.is_session_active("bound-2", 1_001),
            "case the sibling session died with the device"
        );
        assert!(
            store.is_session_active("plain-1", 1_001),
            "case the unbound session survives"
        );
        // The caller's own device revokes only the target session, TS `revokeClientSession`.
        let caller = stored_record("bound-3", |record| {
            record.proof_key_thumbprint = Some("jkt-2".to_owned());
        });
        let target = stored_record("bound-4", |record| {
            record.proof_key_thumbprint = Some("jkt-2".to_owned());
        });
        let sibling = stored_record("bound-5", |record| {
            record.proof_key_thumbprint = Some("jkt-2".to_owned());
        });
        for record in [&caller, &target, &sibling] {
            repository
                .create_session(record)
                .expect("create the session");
        }
        assert!(
            store
                .revoke_client_session("bound-3", "bound-4", 2_000)
                .expect("revoke")
        );
        assert!(
            store.is_session_active("bound-3", 2_001),
            "case the caller's own session survives"
        );
        assert!(
            !store.is_session_active("bound-4", 2_001),
            "case the target session is revoked"
        );
        assert!(
            store.is_session_active("bound-5", 2_001),
            "case the shared-device sibling is not revoked"
        );
        // Without a shared device, the revoke still takes the whole device down.
        assert!(
            store
                .revoke_client_session("plain-1", "bound-5", 3_000)
                .expect("revoke")
        );
        assert!(
            !store.is_session_active("bound-5", 3_001),
            "case the device sessions die"
        );
    }

    #[test]
    fn empty_secret_references_do_not_require_providers_manage() {
        use AuthEnvironmentScope::{OrchestrationOperate, ProvidersManage, SettingsWrite};
        let empty = json!({
            "type": "project.update",
            "scripts": [{ "provider": "", "reference": "" }]
        });
        assert_eq!(
            required_scopes_for_call("projects.mutate", &empty).expect("scopes"),
            [OrchestrationOperate, SettingsWrite],
            "case empty provider and reference"
        );
        let untrimmed = json!({
            "type": "project.update",
            "scripts": [{ "provider": " op ", "reference": "x" }]
        });
        assert_eq!(
            required_scopes_for_call("projects.mutate", &untrimmed).expect("scopes"),
            [OrchestrationOperate, SettingsWrite],
            "case an untrimmed provider"
        );
        let valid = json!({
            "type": "project.update",
            "scripts": [{ "provider": "op", "reference": "x" }]
        });
        assert_eq!(
            required_scopes_for_call("projects.mutate", &valid).expect("scopes"),
            [OrchestrationOperate, SettingsWrite, ProvidersManage],
            "case a valid secret reference"
        );
    }

    #[test]
    fn pairing_credentials_are_12_characters_from_the_alphabet_and_single_use() {
        let store = store();
        let link = store
            .issue_pairing_credential(
                AUTH_ADMINISTRATIVE_CLIENT_SCOPES,
                PAIRING_CREDENTIAL_TTL_MS,
                Some("lab".to_owned()),
                ONE_TIME_TOKEN_SUBJECT,
                1_000,
            )
            .expect("the credential");
        assert_eq!(
            link.credential.len(),
            PAIRING_CODE_LENGTH,
            "case the code length for {}",
            link.credential
        );
        assert!(
            link.credential
                .chars()
                .all(|char| PAIRING_CODE_ALPHABET.contains(char)),
            "case the code alphabet for {}",
            link.credential
        );
        assert_eq!(link.method, "one-time-token", "case the stored method");
        assert_eq!(link.subject, ONE_TIME_TOKEN_SUBJECT, "case the subject");
        assert_eq!(link.label.as_deref(), Some("lab"), "case the label");
        assert_eq!(
            link.expires_at_ms,
            1_000 + PAIRING_CREDENTIAL_TTL_MS,
            "case the expiry for {}",
            link.id
        );
        let issued = store
            .create_browser_session(&link.credential, 1_001)
            .expect("the first consume");
        assert_eq!(
            issued.session.subject, ONE_TIME_TOKEN_SUBJECT,
            "case the session subject"
        );
        assert_eq!(
            issued.expires_in_seconds,
            SESSION_TTL_MS / 1000,
            "case the browser session TTL"
        );
        assert_eq!(
            store.create_browser_session(&link.credential, 1_002),
            Err(AuthError::InvalidCredential),
            "case the replay of {}",
            link.credential
        );
        assert_eq!(
            store.create_browser_session("unknown", 1_002),
            Err(AuthError::InvalidCredential),
            "case an unknown credential"
        );
    }

    #[test]
    fn an_expired_pairing_credential_is_refused() {
        let store = store();
        let link = store
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                1_000,
                None,
                ONE_TIME_TOKEN_SUBJECT,
                0,
            )
            .expect("the credential");
        assert_eq!(
            store.create_browser_session(&link.credential, 1_000),
            Err(AuthError::InvalidCredential),
            "case the expired consume of {}",
            link.credential
        );
    }

    #[test]
    fn mcp_client_subjects_never_become_browser_sessions() {
        let store = store();
        let link = store
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                PAIRING_CREDENTIAL_TTL_MS,
                None,
                MCP_CLIENT_SUBJECT,
                0,
            )
            .expect("the credential");
        assert_eq!(
            store.create_browser_session(&link.credential, 0),
            Err(AuthError::InvalidCredential),
            "case the mcp-client browser session"
        );
        // The refused consume spent the link anyway: a pairing credential is single-use.
        assert_eq!(
            store.create_browser_session(&link.credential, 1),
            Err(AuthError::InvalidCredential),
            "case the replay after the refusal"
        );
    }

    #[test]
    fn issued_sessions_authenticate_by_token_and_by_cookie() {
        let store = store();
        let issued = store
            .issue_session(
                "cli-issued-session",
                AUTH_STANDARD_CLIENT_SCOPES,
                60_000,
                Some("label".to_owned()),
                10_000,
            )
            .expect("the session");
        assert_eq!(
            issued.session.expires_at_ms,
            10_000 + 60_000,
            "case the expiry"
        );
        let authenticated = store
            .authenticate_cookie(&issued.access_token, 10_001)
            .expect("the cookie auth");
        assert_eq!(
            authenticated.method,
            ServerAuthSessionMethod::BearerAccessToken,
            "case the recorded method"
        );
        assert_eq!(
            authenticated.session.session_id, issued.session.session_id,
            "case the session id"
        );
        assert_eq!(
            store.authenticate_cookie(&issued.access_token, 70_000),
            Err(AuthError::InvalidCredential),
            "case the expired cookie"
        );
    }

    #[test]
    fn revoked_pairing_links_are_not_consumable() {
        let store = store();
        let link = store
            .issue_pairing_credential(
                AUTH_STANDARD_CLIENT_SCOPES,
                PAIRING_CREDENTIAL_TTL_MS,
                None,
                ONE_TIME_TOKEN_SUBJECT,
                0,
            )
            .expect("the credential");
        assert!(
            store.revoke_pairing_link(&link.id, 0).expect("the revoke"),
            "case the revoke succeeded"
        );
        assert_eq!(
            store.create_browser_session(&link.credential, 0),
            Err(AuthError::InvalidCredential),
            "case the revoked consume of {}",
            link.credential
        );
    }
    #[test]
    fn settings_updates_require_the_scopes_their_patch_exercises() {
        use AuthEnvironmentScope::{
            AccessWrite, OrchestrationOperate, ProvidersManage, SettingsWrite,
        };
        let scopes = |payload: Value| {
            required_scopes_for_call("server.updateSettings", &payload).expect("served")
        };
        assert_eq!(
            scopes(json!({ "patch": { "timestampFormat": "24-hour" } })),
            vec![SettingsWrite]
        );
        assert_eq!(scopes(json!({ "patch": {} })), vec![SettingsWrite]);
        assert_eq!(
            scopes(json!({ "patch": { "providerInstances": {} } })),
            vec![ProvidersManage]
        );
        assert_eq!(
            scopes(json!({ "patch": { "enablePreviewTunnel": true } })),
            vec![AccessWrite]
        );
        assert_eq!(
            scopes(
                json!({ "patch": { "timestampFormat": "locale", "textGenerators": {}, "requireConnectDeviceApproval": true } })
            ),
            vec![SettingsWrite, ProvidersManage, AccessWrite]
        );
        assert_eq!(
            scopes(
                json!({ "patch": { "observability": { "otlpHeaders": { "provider": "onepassword", "reference": "op://v/i/f" } } } })
            ),
            vec![SettingsWrite, ProvidersManage]
        );
        assert_eq!(
            scopes(json!({ "patch": { "defaultProjectScripts": [] } })),
            vec![SettingsWrite, OrchestrationOperate]
        );
        assert_eq!(
            scopes(json!({ "patch": {}, "providerInstanceMutation": { "operation": "remove" } })),
            vec![ProvidersManage]
        );
        assert_eq!(
            scopes(
                json!({ "patch": { "timestampFormat": "locale" }, "providerInstanceMutation": {} })
            ),
            vec![SettingsWrite, ProvidersManage]
        );
        assert!(required_scopes_for_call("server.updateSettings", &json!({ "patch": 1 })).is_err());
    }
}
