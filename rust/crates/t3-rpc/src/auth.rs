//! Environment auth for the RPC transport: desktop bootstrap exchange, bearer sessions and
//! WebSocket tickets, plus per-call scope checks (lane F1-09A).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use hmac::{Hmac, Mac};
use serde_json::{Map, Value, json};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use t3_contracts::DateTimeUtc;
use t3_contracts::auth::{
    AUTH_ADMINISTRATIVE_CLIENT_SCOPES, AuthEnvironmentScope, AuthWebSocketTicketUse,
    auth_scope_required_response,
};
use t3_contracts::permissions::client_rpc_required_scopes;
use t3_contracts::rpc_scopes::{PAYLOAD_DEPENDENT_RPC_METHODS, RPC_REQUIRED_SCOPES};
use t3_shared::crypto::base64url::{decode_canonical, encode};
use t3_shared::crypto::desktop_bootstrap_token::is_valid_desktop_bootstrap_token;

/// The desktop bootstrap session TTL: 30 days in milliseconds.
pub const SESSION_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// How many invalidation events the broadcast channel keeps for late subscribers.
const INVALIDATION_CHANNEL_CAPACITY: usize = 64;
/// The WebSocket ticket TTL: 5 minutes in milliseconds.
const WS_TICKET_TTL_MS: i64 = 5 * 60 * 1000;
/// The subject every desktop bootstrap exchange produces.
const DESKTOP_BOOTSTRAP_SUBJECT: &str = "desktop-bootstrap";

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

/// The result of a successful WebSocket ticket issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedWsTicket {
    /// The signed ticket value.
    pub ticket: String,
    /// When the ticket expires, as a JS ISO string.
    pub expires_at: String,
}

/// Fills 32 bytes from the OS random source; auth never falls back to a weak source.
fn random_bytes() -> Result<[u8; 32], AuthError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| AuthError::Random(error.to_string()))?;
    Ok(bytes)
}

fn hmac_sha256(key: &[u8; 32], message: &[u8]) -> Result<[u8; 32], AuthError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| AuthError::Encoding("bad key".to_owned()))?;
    mac.update(message);
    Ok(mac.finalize().into_bytes().into())
}

/// In-memory session and WebSocket ticket store.
#[derive(Debug)]
pub struct AuthStore {
    config: AuthConfig,
    /// Sessions keyed by their access token, like the TS `authSessions` table.
    sessions: Mutex<HashMap<String, Arc<AuthSession>>>,
    /// The HMAC key signing WebSocket tickets.
    ticket_key: [u8; 32],
    /// Announces every removed session id, like the TS `SessionStore` change stream.
    invalidations: tokio::sync::broadcast::Sender<String>,
}

fn scope_value(scope: AuthEnvironmentScope) -> String {
    serde_json::to_value(scope)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl AuthStore {
    /// A store that accepts the given desktop bootstrap credentials.
    ///
    /// # Errors
    /// [`AuthError::Random`] when the operating system random source fails.
    pub fn new(config: AuthConfig) -> Result<Self, AuthError> {
        let ticket_key = random_bytes()?;
        let (invalidations, _) = tokio::sync::broadcast::channel(INVALIDATION_CHANNEL_CAPACITY);
        Ok(Self {
            config,
            sessions: Mutex::new(HashMap::new()),
            ticket_key,
            invalidations,
        })
    }

    /// Subscribes to session removals, like the TS `SessionStore.awaitInvalidation` stream.
    #[must_use]
    pub fn subscribe_invalidations(&self) -> tokio::sync::broadcast::Receiver<String> {
        self.invalidations.subscribe()
    }

    /// True while `session_id` is present in the store and has not expired at `now_ms`.
    #[must_use]
    pub fn is_session_active(&self, session_id: &str, now_ms: i64) -> bool {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions
            .values()
            .any(|session| session.session_id == session_id && session.expires_at_ms > now_ms)
    }

    /// Drops every session with `session_id` and announces it afterwards; true when one was
    /// removed.
    pub fn revoke_session(&self, session_id: &str) -> bool {
        let removed = {
            let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            let before = sessions.len();
            sessions.retain(|_, session| session.session_id != session_id);
            sessions.len() != before
        };
        if removed {
            let _ = self.invalidations.send(session_id.to_owned());
        }
        removed
    }

    /// The credentials this store accepts.
    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    /// Exchanges a desktop bootstrap credential for a bearer access token, following TS
    /// `exchangeBootstrapCredentialForAccessToken`.
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] for an unknown credential and [`AuthError::ScopeNotGranted`]
    /// when no requested scope is granted.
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
            return Err(AuthError::InvalidCredential);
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
        let access_token = encode(&random_bytes()?);
        let session = Arc::new(AuthSession {
            session_id: encode(&random_bytes()?),
            subject: DESKTOP_BOOTSTRAP_SUBJECT.to_owned(),
            scopes: scopes.clone(),
            expires_at_ms: now_ms + SESSION_TTL_MS,
        });
        let removed = {
            let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            // Like TS `replaceActiveForSubjectAndMethod`, a new exchange replaces the old tokens.
            let removed: Vec<String> = sessions
                .iter()
                .filter(|(_, existing)| existing.subject == DESKTOP_BOOTSTRAP_SUBJECT)
                .map(|(_, existing)| existing.session_id.clone())
                .collect();
            sessions.retain(|_, existing| existing.subject != DESKTOP_BOOTSTRAP_SUBJECT);
            sessions.insert(access_token.clone(), Arc::clone(&session));
            removed
        };
        // Announce only once the map is updated, so a listener re-reading sees the new state.
        for session_id in removed {
            let _ = self.invalidations.send(session_id);
        }
        Ok(IssuedAccessToken {
            access_token,
            expires_in_seconds: SESSION_TTL_MS / 1000,
            scopes,
            session,
        })
    }

    /// Verifies a bearer access token and returns its session.
    ///
    /// # Errors
    /// [`AuthError::InvalidCredential`] when the token is unknown or its session expired.
    pub fn authenticate_bearer(
        &self,
        token: &str,
        now_ms: i64,
    ) -> Result<Arc<AuthSession>, AuthError> {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let session = sessions.get(token).ok_or(AuthError::InvalidCredential)?;
        if session.expires_at_ms <= now_ms {
            return Err(AuthError::InvalidCredential);
        }
        Ok(Arc::clone(session))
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
        let mut claims = Map::new();
        claims.insert("v".to_owned(), json!(1));
        claims.insert("kind".to_owned(), json!("websocket"));
        claims.insert("sid".to_owned(), json!(session.session_id));
        if let Some(ticket_use) = ticket_use {
            claims.insert("aud".to_owned(), json!(ticket_use_audience(ticket_use)));
        }
        claims.insert("iat".to_owned(), json!(now_ms));
        claims.insert("exp".to_owned(), json!(expires_at_ms));
        let claims_json = Value::Object(claims);
        let encoded_claims = encode(
            &serde_json::to_vec(&claims_json)
                .map_err(|error| AuthError::Encoding(error.to_string()))?,
        );
        let signature = encode(&hmac_sha256(&self.ticket_key, encoded_claims.as_bytes())?);
        Ok(IssuedWsTicket {
            ticket: format!("{encoded_claims}.{signature}"),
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
        let (encoded_claims, signature) = ticket
            .split_once('.')
            .filter(|(_, signature)| !signature.is_empty())
            .ok_or(AuthError::InvalidCredential)?;
        let claims_bytes = decode_canonical(encoded_claims).ok_or(AuthError::InvalidCredential)?;
        let signature_bytes = decode_canonical(signature).ok_or(AuthError::InvalidCredential)?;
        let expected = hmac_sha256(&self.ticket_key, encoded_claims.as_bytes())?;
        if !bool::from(expected.as_slice().ct_eq(&signature_bytes)) {
            return Err(AuthError::InvalidCredential);
        }
        let claims: Value =
            serde_json::from_slice(&claims_bytes).map_err(|_| AuthError::InvalidCredential)?;
        let Some(object) = claims.as_object() else {
            return Err(AuthError::InvalidCredential);
        };
        if object.get("v") != Some(&json!(1)) || object.get("kind") != Some(&json!("websocket")) {
            return Err(AuthError::InvalidCredential);
        }
        let Some(session_id) = object.get("sid").and_then(Value::as_str) else {
            return Err(AuthError::InvalidCredential);
        };
        let Some(expires_at_ms) = object.get("exp").and_then(Value::as_i64) else {
            return Err(AuthError::InvalidCredential);
        };
        if expires_at_ms <= now_ms {
            return Err(AuthError::InvalidCredential);
        }
        if let Some(aud) = object.get("aud")
            && aud.as_str() != Some(ticket_use_audience(ticket_use))
        {
            return Err(AuthError::InvalidCredential);
        }
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions
            .values()
            .find(|session| session.session_id == session_id && session.expires_at_ms > now_ms)
            .map(Arc::clone)
            .ok_or(AuthError::InvalidCredential)
    }
}

fn ticket_use_audience(ticket_use: AuthWebSocketTicketUse) -> &'static str {
    match ticket_use {
        AuthWebSocketTicketUse::Rpc => "rpc",
        AuthWebSocketTicketUse::Media => "media",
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

/// The payload-dependent rules of TS `requiredScopesForRpcCall` this server serves; `None` for
/// every other method.
fn payload_dependent_scopes(
    method: &str,
    payload: &Value,
) -> Result<Option<Vec<AuthEnvironmentScope>>, AuthorizationError> {
    let invalid = || AuthorizationError::InvalidPayload(format!("invalid input for {method}"));
    match method {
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

/// TS `isProviderSignOutPrompt` text check: `/logout`, trimmed, any case.
fn is_sign_out_prompt(text: &str) -> bool {
    t3_contracts::js::js_trim(text).to_lowercase() == "/logout"
}

/// TS `containsSecretReference`, matching a `SecretReference` by shape (string `provider` and
/// `reference`). Stricter TS brands could reject some; asking for more scope is the safe side.
fn contains_secret_reference(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            (map.get("provider").is_some_and(Value::is_string)
                && map.get("reference").is_some_and(Value::is_string))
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

    fn store() -> AuthStore {
        AuthStore::new(AuthConfig {
            desktop_bootstrap_token: Some("fixed-token".to_owned()),
            desktop_bootstrap_secret: Some("rotating-secret".to_owned()),
        })
        .expect("auth store")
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
            required_scopes_for_call("assets.createUrl", &json!({})),
            Err(AuthorizationError::Unsupported(
                "assets.createUrl".to_owned()
            ))
        );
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
}
