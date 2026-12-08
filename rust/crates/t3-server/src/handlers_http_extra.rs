//! The remaining HTTP routes of the environment API: MCP OAuth discovery and the MCP sign-in flow
//! (`/.well-known/oauth-*`, `/oauth/mcp/*`), T3 Connect (`/api/connect/*`) and voice
//! (`/api/voice/*`).
//!
//! This port runs no relay runtime and no local voice runtime, so those routes validate their
//! request and then report that nothing is linked, installed or reachable. The OAuth flow itself is
//! complete and runs from in-memory stores.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use t3_contracts::auth::AuthEnvironmentScope;
use t3_contracts::js::{js_length, js_trim};
use t3_rpc::auth::AuthSession;
use url::Url;

use crate::http::{
    authenticated, bad_request, credential_headers, internal_error, json_response, now_ms,
    require_json, scope_required,
};

/// The OAuth scopes an MCP client session can hold, TS `MCP_OAUTH_SCOPES`.
const MCP_OAUTH_SCOPES: [&str; 2] = ["orchestration:read", "orchestration:operate"];
/// TS `AUTHORIZATION_CODE_TTL_MS`: a minted authorization code lives for one minute.
const AUTHORIZATION_CODE_TTL_MS: i64 = 60_000;
/// The largest number of registered clients the store keeps; the oldest is evicted first.
const MAX_STORED_CLIENTS: usize = 256;
/// TS `MAX_REDIRECT_URIS`.
const MAX_REDIRECT_URIS: usize = 10;
/// The longest single redirect URI a client may register, in bytes.
const MAX_REDIRECT_URI_BYTES: usize = 2048;
/// The longest `Host` header an issuer can be built from, in bytes.
const MAX_HOST_BYTES: usize = 255;
/// TS `MAX_CLIENT_NAME_LENGTH`, in UTF-16 units.
const MAX_CLIENT_NAME_UNITS: usize = 100;
/// TS `DEFAULT_CLIENT_NAME`.
const DEFAULT_CLIENT_NAME: &str = "MCP client";
/// The longest ordinary string field any of these routes accepts, in UTF-16 units.
const MAX_STRING_UNITS: usize = 4096;
/// The longest credential-shaped string field, in UTF-16 units.
const MAX_KEY_UNITS: usize = 512;
/// TS `CODE_CHALLENGE_PATTERN`: a base64url SHA-256 digest, unpadded.
const CODE_CHALLENGE_LENGTH: usize = 43;
/// TS `CODE_VERIFIER_PATTERN` bounds, in ASCII characters.
const MIN_CODE_VERIFIER_UNITS: usize = 43;
const MAX_CODE_VERIFIER_UNITS: usize = 128;
/// The longest `gpu:<device>` selector TS `SpeechAcceleration` allows.
const MAX_ACCELERATION_UNITS: usize = 500;
/// TS `SpeechModelUnloadTimeout`.
const MODEL_UNLOAD_TIMEOUTS: [&str; 7] = [
    "never",
    "immediately",
    "min_2",
    "min_5",
    "min_10",
    "min_15",
    "hour_1",
];
/// The cloud speech providers TS `CloudSpeechProvider` allows.
const CLOUD_SPEECH_PROVIDERS: [&str; 3] = ["openai", "xai", "openrouter"];
/// The message the voice routes answer with once the credential and scope check out.
const VOICE_UNAVAILABLE_MESSAGE: &str = "Voice transcription is not available on this server.";
/// The base64url alphabet without padding, like `t3_shared`'s base64url codec.
const BASE64_URL_NOPAD: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    base64::engine::general_purpose::NO_PAD,
);

/// What the in-memory stores of these routes can run into.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum HttpExtraError {
    /// Another handler panicked while holding one of the stores, so its state is unreadable.
    #[error("the in-memory store is poisoned")]
    StorePoisoned,
    /// The random source refused, so no client id, code or CSRF token could be minted.
    #[error("the random source failed")]
    Random,
}

/// What these routes share: the server context, the auth store, the RPC state and the in-memory
/// OAuth, Connect and voice stores.
#[derive(Clone)]
struct ExtraState {
    rpc: t3_rpc::ws::RpcState,
    oauth: Arc<Mutex<OAuthStore>>,
    connect: Arc<Mutex<ConnectStore>>,
    voice: Arc<Mutex<VoiceStore>>,
}

/// One registered OAuth client.
#[derive(Clone)]
struct RegisteredClient {
    client_id: String,
    name: String,
    redirect_uris: Vec<String>,
}

/// One minted, single-use authorization code.
#[derive(Clone)]
struct PendingCode {
    client_id: String,
    redirect_uri: String,
    resource: String,
    code_challenge: String,
    access: ClientAccess,
    expires_at_ms: i64,
}

/// The in-memory OAuth state: registered clients, pending codes and CSRF tokens.
#[derive(Default)]
struct OAuthStore {
    clients: VecDeque<RegisteredClient>,
    codes: HashMap<String, PendingCode>,
    csrf: HashMap<String, String>,
}

/// The stored T3 Connect preferences.
#[derive(Clone, Default)]
struct ConnectStore {
    publish_agent_activity: bool,
    hold_webhooks_while_offline: bool,
    live_activities_enabled: bool,
}

/// The stored cloud speech keys; deliberately not `Debug`, so a key can never reach a log.
#[derive(Default)]
struct VoiceKeys {
    openai: Option<String>,
    xai: Option<String>,
    openrouter: Option<String>,
}

impl VoiceKeys {
    /// Whether the named provider holds a key.
    fn configured(&self, provider: &str) -> bool {
        match provider {
            "openai" => self.openai.is_some(),
            "xai" => self.xai.is_some(),
            _ => self.openrouter.is_some(),
        }
    }

    /// Stores or clears the named provider's key.
    fn set(&mut self, provider: &str, key: Option<String>) {
        match provider {
            "openai" => self.openai = key,
            "xai" => self.xai = key,
            _ => self.openrouter = key,
        }
    }
}

/// The in-memory voice state.
#[derive(Default)]
struct VoiceStore {
    keys: VoiceKeys,
    acceleration: String,
    model_unload_timeout: String,
    selected_model: Option<String>,
}

/// TS `AuthMcpClientAccess`: the level an approval hands a client.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClientAccess {
    /// `read-only`
    ReadOnly,
    /// `approval-required`
    ApprovalRequired,
    /// `auto-accept-edits`
    AutoAcceptEdits,
    /// `auto`
    Auto,
    /// `full-access`
    FullAccess,
}

/// The access levels in TS `AuthMcpClientAccess` order, with their wire text.
const CLIENT_ACCESS_LEVELS: [(ClientAccess, &str); 5] = [
    (ClientAccess::ReadOnly, "read-only"),
    (ClientAccess::ApprovalRequired, "approval-required"),
    (ClientAccess::AutoAcceptEdits, "auto-accept-edits"),
    (ClientAccess::Auto, "auto"),
    (ClientAccess::FullAccess, "full-access"),
];

/// The RFC 7591 client registration payload; its field names are snake_case on the wire.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientRegistration {
    /// The name the client declares.
    client_name: Option<String>,
    /// The software id; only a peer link's id carries meaning.
    software_id: Option<String>,
    /// The redirect URIs the client registered.
    redirect_uris: Vec<String>,
    /// The token endpoint auth method; every client here is public with PKCE.
    token_endpoint_auth_method: Option<String>,
}

/// `AuthMcpAuthorizationRequest`; every field is optional because the server validates them.
#[derive(Default, Deserialize)]
#[serde(default)]
struct AuthorizationRequest {
    /// The OAuth response type, always `code` here.
    response_type: Option<String>,
    /// The client that started the sign-in.
    client_id: Option<String>,
    /// Where the agent waits for the result.
    redirect_uri: Option<String>,
    /// The PKCE challenge.
    code_challenge: Option<String>,
    /// The PKCE method, always `S256` here.
    code_challenge_method: Option<String>,
    /// The client's own state value.
    state: Option<String>,
    /// The RFC 8707 resource indicator.
    resource: Option<String>,
    /// The requested OAuth scopes; informational only.
    scope: Option<String>,
}

/// `AuthMcpApprovalDecisionRequest`, narrowed to the decisions a session can make.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionPayload {
    /// The authorization request the page shows.
    authorization: AuthorizationRequest,
    /// The approver's decision.
    decision: DecisionBody,
}

/// The decision itself: a session decision or a pairing code, or a denial.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DecisionBody {
    /// The discriminator, `_tag` on the wire: `deny`, `pairing-code` or `browser-session`.
    #[serde(rename = "_tag")]
    tag: String,
    /// The access level the decision grants.
    access: Option<String>,
    /// The approval code a pairing decision carries.
    code: Option<String>,
    /// The CSRF token the approval page was handed.
    csrf_token: Option<String>,
}

/// `RelayLinkProofRequest`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LinkProofPayload {
    /// The challenge the linking environment signs.
    challenge: String,
    /// The relay the proof names.
    relay_issuer: String,
    /// The managed endpoint the proof covers.
    endpoint: Value,
    /// The origin the endpoint is reached from.
    origin: Value,
}

/// `RelayEnvironmentConfigRequest`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RelayConfigPayload {
    /// The relay's base URL.
    relay_url: String,
    /// The relay's issuer.
    relay_issuer: Option<String>,
    /// The cloud user the environment links for.
    cloud_user_id: String,
    /// The credential the relay handed out.
    environment_credential: String,
    /// The mint public key.
    cloud_mint_public_key: String,
    /// The managed endpoint runtime configuration.
    endpoint_runtime: Option<Value>,
}

/// `EnvironmentCloudPreferencesRequest`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PreferencesPayload {
    /// Whether to publish agent activity over the tunnel.
    publish_agent_activity: bool,
    /// Whether to hold webhooks while offline.
    hold_webhooks_while_offline: Option<bool>,
}

/// The live-activity preference payload.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LiveActivityPayload {
    /// Whether live activities are on.
    live_activities_enabled: bool,
}

/// The `setCloudKey` payload; a `null` or blank key clears the stored one.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloudKeyPayload {
    /// The API key, or `null` to clear it.
    key: Option<String>,
}

/// `EnvironmentSpeechAccelerationRequest`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccelerationPayload {
    /// `auto`, `cpu` or a `gpu:<device>` selector.
    acceleration: String,
}

/// `EnvironmentSpeechModelUnloadTimeoutRequest`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnloadTimeoutPayload {
    /// How long a loaded model stays in memory.
    timeout: String,
}

/// `EnvironmentSpeechModelRequest`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ModelRequest {
    /// The model the request names.
    model_id: String,
}

/// `EnvironmentSpeechModelLinkRequest`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ModelLinkRequest {
    /// The path on this machine a model is linked from.
    path: String,
}

/// The routes this module serves; merged into `http::app`.
pub fn routes(rpc: t3_rpc::ws::RpcState) -> axum::Router {
    let state = ExtraState {
        rpc,
        oauth: Arc::new(Mutex::new(OAuthStore::default())),
        connect: Arc::new(Mutex::new(ConnectStore::default())),
        voice: Arc::new(Mutex::new(VoiceStore::default())),
    };
    axum::Router::new()
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(mcp_protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server),
        )
        .route("/oauth/mcp/register", post(register))
        .route("/oauth/mcp/authorize", get(authorize))
        .route("/oauth/mcp/approval", post(approval))
        .route("/oauth/mcp/decision", post(decision))
        .route("/oauth/mcp/token", post(token))
        .route("/oauth/mcp/revoke", post(revoke))
        .route("/api/connect/link-proof", post(connect_link_proof))
        .route("/api/connect/relay-config", post(connect_relay_config))
        .route("/api/connect/link-state", get(connect_link_state))
        .route("/api/connect/reachability", post(connect_reachability))
        .route("/api/connect/unlink", post(connect_unlink))
        .route("/api/connect/preferences", post(connect_preferences))
        .route(
            "/api/connect/live-activity-preference",
            post(connect_live_activity_preference),
        )
        .route("/api/voice/status", get(voice_status_route))
        .route("/api/voice/models", get(voice_models_route))
        .route("/api/voice/cloud/keys", get(voice_cloud_keys))
        .route(
            "/api/voice/cloud/openrouter/models",
            get(voice_cloud_models),
        )
        .route("/api/voice/cloud/{provider}/key", post(voice_set_cloud_key))
        .route(
            "/api/voice/cloud/{provider}/transcribe",
            post(voice_cloud_transcribe),
        )
        .route("/api/voice/acceleration", post(voice_acceleration))
        .route(
            "/api/voice/model-unload-timeout",
            post(voice_model_unload_timeout),
        )
        .route("/api/voice/models/prepare", post(voice_prepare_model))
        .route("/api/voice/models/unload", post(voice_unload_model))
        .route("/api/voice/models/download", post(voice_download_model))
        .route("/api/voice/models/select", post(voice_select_model))
        .route("/api/voice/models/cancel", post(voice_cancel_model))
        .route("/api/voice/models/remove", post(voice_remove_model))
        .route("/api/voice/models/link", post(voice_link_models))
        .route("/api/voice/transcribe", post(voice_transcribe))
        .route("/api/voice/post-process", post(voice_post_process))
        .with_state(state)
}

/// A response that carries no cacheable credential material, on every return path.
fn no_store(mut response: Response) -> Response {
    credential_headers(&mut response);
    response
}

/// A JSON body at `status`, with the no-store headers.
fn status_json(status: StatusCode, body: Value) -> Response {
    no_store((status, Json(body)).into_response())
}

/// A redirect to `location`, with the no-store and referrer headers.
fn redirect_to(location: String) -> Response {
    let mut response = (StatusCode::FOUND, [(header::LOCATION, location)], "").into_response();
    response
        .headers_mut()
        .insert(header::REFERRER_POLICY, no_referrer());
    no_store(response)
}

/// The `Referrer-Policy` the OAuth pages send, so no credential rides in a referrer.
fn no_referrer() -> header::HeaderValue {
    header::HeaderValue::from_static("no-referrer")
}

/// The scope error for a scope the session lacks.
fn forbidden_scope(scope: AuthEnvironmentScope) -> Response {
    no_store(scope_required(scope))
}

/// The credential failure the shared authenticator produced.
fn unauthorized(response: Response) -> Response {
    no_store(response)
}

/// A bad request in the environment error shape.
fn refuse(message: &str) -> Response {
    no_store(bad_request(message))
}

/// An `AuthMcpApprovalError`, the error the approval page and decision route answer with.
fn approval_error(message: &str) -> Response {
    status_json(
        StatusCode::BAD_REQUEST,
        json!({ "_tag": "AuthMcpApprovalError", "message": message }),
    )
}

/// An OAuth error body, like `AuthMcpRegistrationError` and `AuthMcpTokenError`.
fn oauth_error(error: &str, description: &str) -> Response {
    status_json(
        StatusCode::BAD_REQUEST,
        json!({ "error": error, "error_description": description }),
    )
}

/// The 503 the voice routes answer with once nothing can transcribe.
fn voice_unavailable() -> Response {
    status_json(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({ "error": "voice_unavailable", "message": VOICE_UNAVAILABLE_MESSAGE }),
    )
}

/// The 503 the Connect routes answer with; this port runs no relay.
fn connect_unavailable() -> Response {
    status_json(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "error": "connect_unavailable",
            "message": "T3 Connect is not available on this server."
        }),
    )
}

/// Random hex of `bytes` random bytes: 32 hex characters at 16 bytes.
///
/// # Errors
/// [`HttpExtraError::Random`] when the random source fails.
fn random_hex(bytes: usize) -> Result<String, HttpExtraError> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).map_err(|_| HttpExtraError::Random)?;
    let mut hex = String::with_capacity(buffer.len() * 2);
    for byte in buffer {
        hex.push(char::from_digit(u32::from(byte >> 4), 16).ok_or(HttpExtraError::Random)?);
        hex.push(char::from_digit(u32::from(byte & 0x0f), 16).ok_or(HttpExtraError::Random)?);
    }
    Ok(hex)
}

/// The UTF-16 length of `value`, like `String.prototype.length`.
fn utf16_units(value: &str) -> usize {
    js_length(value)
}

/// Whether any of `values` is longer than `limit` UTF-16 units.
fn any_too_long<'a, I: Iterator<Item = &'a str>>(mut values: I, limit: usize) -> bool {
    values.any(|value| utf16_units(value) > limit)
}

/// `value` truncated to `limit` UTF-16 units, like JS `String.prototype.slice(0, limit)`.
fn truncate_utf16(value: &str, limit: usize) -> String {
    let mut used = 0usize;
    for (index, character) in value.char_indices() {
        let width = character.len_utf16();
        if used + width > limit {
            return value[..index].to_owned();
        }
        used += width;
    }
    value.to_owned()
}

/// Whether any character of `value` is a control character other than a tab.
fn has_control_char(value: &str) -> bool {
    value
        .chars()
        .any(|character| character.is_control() && character != '\t')
}

/// The auth check plus the scope check, like the TS `guard` helpers.
async fn guard(
    state: &ExtraState,
    scope: AuthEnvironmentScope,
    headers: &HeaderMap,
) -> Result<Arc<AuthSession>, Response> {
    let (session, _method) = match authenticated(&state.rpc.auth, headers.clone()).await {
        Ok(authenticated) => authenticated,
        Err(response) => return Err(unauthorized(response)),
    };
    if !session.scopes.contains(&scope) {
        return Err(forbidden_scope(scope));
    }
    Ok(session)
}

/// The content type check plus the JSON decode, refusing an oversized string field.
fn json_body<T: DeserializeOwned>(
    headers: &HeaderMap,
    body: &str,
    strings: impl FnOnce(&T) -> Vec<&str>,
) -> Result<T, Response> {
    require_json(headers).map_err(unauthorized)?;
    let payload: T = serde_json::from_str(body).map_err(|_| refuse("the request body"))?;
    if any_too_long(strings(&payload).into_iter(), MAX_STRING_UNITS) {
        return Err(refuse("a string field is too long"));
    }
    Ok(payload)
}

/// The `application/x-www-form-urlencoded` body as fields.
fn form_fields(body: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect()
}

/// TS `requestUrls`' issuer: `http://` plus the `Host` header, refused when it is not usable.
fn issuer(headers: &HeaderMap) -> Result<String, Response> {
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return Err(refuse("the request carries no Host header"));
    };
    if host.len() > MAX_HOST_BYTES
        || host.chars().any(|character| {
            character.is_whitespace()
                || character.is_control()
                || matches!(character, '/' | '@' | '?' | '#' | '\\')
        })
    {
        return Err(refuse("the Host header cannot name an issuer"));
    }
    Ok(format!("http://{host}"))
}

/// TS `protectedResourceMetadata`.
fn protected_resource_metadata(issuer: &str) -> Value {
    json!({
        "resource": format!("{issuer}/mcp"),
        "authorization_servers": [issuer],
        "scopes_supported": MCP_OAUTH_SCOPES,
        "bearer_methods_supported": ["header"],
        "resource_name": "T3 Code",
    })
}

/// TS `authorizationServerMetadata`.
fn authorization_server_metadata(issuer: &str) -> Value {
    json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth/mcp/authorize"),
        "token_endpoint": format!("{issuer}/oauth/mcp/token"),
        "registration_endpoint": format!("{issuer}/oauth/mcp/register"),
        "revocation_endpoint": format!("{issuer}/oauth/mcp/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": MCP_OAUTH_SCOPES,
        "authorization_response_iss_parameter_supported": true,
    })
}

/// `GET /.well-known/oauth-protected-resource`.
async fn protected_resource(headers: HeaderMap) -> Response {
    let Ok(issuer) = issuer(&headers) else {
        return refuse("the Host header cannot name an issuer");
    };
    status_json(StatusCode::OK, protected_resource_metadata(&issuer))
}

/// `GET /.well-known/oauth-protected-resource/mcp`: the same document under the `/mcp` path.
async fn mcp_protected_resource(headers: HeaderMap) -> Response {
    protected_resource(headers).await
}

/// `GET /.well-known/oauth-authorization-server`.
async fn authorization_server(headers: HeaderMap) -> Response {
    let Ok(issuer) = issuer(&headers) else {
        return refuse("the Host header cannot name an issuer");
    };
    status_json(StatusCode::OK, authorization_server_metadata(&issuer))
}

/// `POST /oauth/mcp/register`: RFC 7591 registration of a public PKCE client.
async fn register(State(state): State<ExtraState>, body: String) -> Response {
    let payload: ClientRegistration = match serde_json::from_str(&body) {
        Ok(payload) => payload,
        Err(_) => {
            return oauth_error(
                "invalid_client_metadata",
                "Invalid client metadata: the payload is not a client registration.",
            );
        }
    };
    if any_too_long(
        [
            payload.client_name.as_deref(),
            payload.software_id.as_deref(),
            payload.token_endpoint_auth_method.as_deref(),
        ]
        .into_iter()
        .flatten(),
        MAX_STRING_UNITS,
    ) {
        return oauth_error(
            "invalid_client_metadata",
            "Invalid client metadata: a field is too long.",
        );
    }
    let declared = payload
        .client_name
        .as_deref()
        .map(js_trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(DEFAULT_CLIENT_NAME);
    let name = truncate_utf16(declared, MAX_CLIENT_NAME_UNITS);
    if payload.redirect_uris.is_empty() || payload.redirect_uris.len() > MAX_REDIRECT_URIS {
        return oauth_error(
            "invalid_redirect_uri",
            "Register between 1 and 10 redirect URIs.",
        );
    }
    if !payload
        .redirect_uris
        .iter()
        .all(|uri| parse_redirect_uri(uri).is_some())
    {
        return oauth_error(
            "invalid_redirect_uri",
            "Redirect URIs must be https, or http on localhost, 127.0.0.1 or [::1].",
        );
    }
    let Ok(client_id) = random_hex(16) else {
        return no_store(internal_error());
    };
    let Ok(mut store) = state.oauth.lock() else {
        return no_store(internal_error());
    };
    while store.clients.len() >= MAX_STORED_CLIENTS {
        store.clients.pop_front();
    }
    store.clients.push_back(RegisteredClient {
        client_id: client_id.clone(),
        name: name.clone(),
        redirect_uris: payload.redirect_uris.clone(),
    });
    status_json(
        StatusCode::CREATED,
        json!({
            "client_id": client_id,
            "client_name": name,
            "redirect_uris": payload.redirect_uris,
            "grant_types": ["authorization_code"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
        }),
    )
}

/// One registered redirect URI, or `None` when it is not a redirect this server accepts.
fn parse_redirect_uri(raw: &str) -> Option<Url> {
    if raw.len() > MAX_REDIRECT_URI_BYTES || raw.contains('#') || has_control_char(raw) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    let allowed = match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "::1")),
        _ => false,
    };
    if !allowed || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    Some(url)
}

/// What validating an authorization request produced.
enum AuthorizationOutcome {
    /// The request cannot be shown at all, so it is reported and never redirected.
    Page(&'static str),
    /// The request goes back to the agent through its own redirect URI.
    Redirect(String, String),
    /// The request is valid and may be approved.
    Valid(Authorization),
}

/// A validated authorization request plus the client it names.
#[derive(Clone)]
struct Authorization {
    client_id: String,
    client_name: String,
    redirect_uri: String,
    code_challenge: String,
    state: Option<String>,
    resource: String,
}

/// TS `validateAuthorization`: the client, the redirect and the PKCE parameters.
fn validate_authorization(
    store: &OAuthStore,
    issuer: &str,
    request: &AuthorizationRequest,
) -> AuthorizationOutcome {
    let Some(client_id) = request.client_id.as_deref() else {
        return AuthorizationOutcome::Page(
            "This sign-in link names an unknown app. Start the sign-in again from it.",
        );
    };
    let Some(client) = store
        .clients
        .iter()
        .find(|client| client.client_id == client_id)
    else {
        return AuthorizationOutcome::Page(
            "This sign-in link names an unknown app. Start the sign-in again from it.",
        );
    };
    let Some(redirect_uri) = request.redirect_uri.as_deref() else {
        return AuthorizationOutcome::Page(
            "This sign-in link sends you to an address the app did not register.",
        );
    };
    if !client
        .redirect_uris
        .iter()
        .any(|uri| redirect_matches(uri, redirect_uri))
    {
        return AuthorizationOutcome::Page(
            "This sign-in link sends you to an address the app did not register.",
        );
    }
    if request.response_type.as_deref() != Some("code") {
        return AuthorizationOutcome::Redirect(
            "unsupported_response_type".to_owned(),
            "Only response_type=code is supported.".to_owned(),
        );
    }
    let Some(code_challenge) = request.code_challenge.as_deref() else {
        return AuthorizationOutcome::Redirect(
            "invalid_request".to_owned(),
            "PKCE with code_challenge_method=S256 is required.".to_owned(),
        );
    };
    if request.code_challenge_method.as_deref() != Some("S256")
        || !is_code_challenge(code_challenge)
    {
        return AuthorizationOutcome::Redirect(
            "invalid_request".to_owned(),
            "PKCE with code_challenge_method=S256 is required.".to_owned(),
        );
    }
    let resource = format!("{issuer}/mcp");
    if let Some(presented) = request.resource.as_deref()
        && !same_resource(&resource, presented)
    {
        return AuthorizationOutcome::Redirect(
            "invalid_target".to_owned(),
            format!("This server only issues tokens for {resource}."),
        );
    }
    AuthorizationOutcome::Valid(Authorization {
        client_id: client.client_id.clone(),
        client_name: client.name.clone(),
        redirect_uri: redirect_uri.to_owned(),
        code_challenge: code_challenge.to_owned(),
        state: request.state.clone(),
        resource,
    })
}

/// TS `CODE_CHALLENGE_PATTERN`: 43 unreserved base64url characters.
fn is_code_challenge(value: &str) -> bool {
    value.len() == CODE_CHALLENGE_LENGTH
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
}

/// TS `CODE_VERIFIER_PATTERN`: 43 to 128 unreserved characters.
fn is_code_verifier(value: &str) -> bool {
    (MIN_CODE_VERIFIER_UNITS..=MAX_CODE_VERIFIER_UNITS).contains(&value.len())
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '.' | '_' | '~')
        })
}

/// TS `redirectMatches`: loopback redirects match on everything but the port.
fn redirect_matches(registered: &str, presented: &str) -> bool {
    let (Some(left), Some(right)) = (Url::parse(registered).ok(), Url::parse(presented).ok())
    else {
        return false;
    };
    if left.scheme() == "https" || right.scheme() == "https" {
        return left.as_str() == right.as_str();
    }
    left.host_str() == right.host_str()
        && left.path() == right.path()
        && left.query().unwrap_or_default() == right.query().unwrap_or_default()
}

/// TS `sameResource`: the presented resource indicator is this environment's MCP resource.
fn same_resource(resource: &str, presented: &str) -> bool {
    if presented.contains('#') {
        return false;
    }
    let Ok(url) = Url::parse(presented) else {
        return false;
    };
    let port = url
        .port()
        .map_or_else(String::new, |port| format!(":{port}"));
    let origin = format!(
        "{}://{}{port}",
        url.scheme(),
        url.host_str().unwrap_or_default()
    );
    format!("{origin}{}", url.path().trim_end_matches('/')) == resource
}

/// TS `redirectWith`: the query parameters set on the client's redirect URI.
fn redirect_with(redirect_uri: &str, params: &[(&str, Option<&str>)]) -> Option<String> {
    let mut url = Url::parse(redirect_uri).ok()?;
    for (name, value) in params {
        if let Some(value) = value {
            url.query_pairs_mut().append_pair(name, value);
        }
    }
    Some(url.to_string())
}

/// TS `redirectForError`, as a 302 the agent follows back to its own app.
fn error_redirect(
    request: &AuthorizationRequest,
    issuer: &str,
    error: &str,
    description: &str,
) -> Option<Response> {
    redirect_with(
        request.redirect_uri.as_deref()?,
        &[
            ("error", Some(error)),
            ("error_description", Some(description)),
            ("state", request.state.as_deref()),
            ("iss", Some(issuer)),
        ],
    )
    .map(redirect_to)
}

/// The 400 HTML page TS `renderErrorPage` answers with; a page error never redirects.
fn page_error(description: &str) -> Response {
    let mut response = (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        format!(
            "<!doctype html><html><head><title>T3 Code</title></head>\
             <body><p>{}</p></body></html>",
            html_escape(description)
        ),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::REFERRER_POLICY, no_referrer());
    no_store(response)
}

/// The handful of characters an HTML text node must escape.
fn html_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// `GET /oauth/mcp/authorize`: sends the agent to this environment's approval page.
async fn authorize(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    uri: Uri,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let request = AuthorizationRequest {
        response_type: params.get("response_type").cloned(),
        client_id: params.get("client_id").cloned(),
        redirect_uri: params.get("redirect_uri").cloned(),
        code_challenge: params.get("code_challenge").cloned(),
        code_challenge_method: params.get("code_challenge_method").cloned(),
        state: params.get("state").cloned(),
        resource: params.get("resource").cloned(),
        scope: params.get("scope").cloned(),
    };
    let issuer = match issuer(&headers) {
        Ok(issuer) => issuer,
        Err(response) => return response,
    };
    let Ok(store) = state.oauth.lock() else {
        return no_store(internal_error());
    };
    match validate_authorization(&store, &issuer, &request) {
        AuthorizationOutcome::Page(description) => page_error(description),
        AuthorizationOutcome::Redirect(error, description) => {
            match error_redirect(&request, &issuer, error.as_str(), description.as_str()) {
                Some(redirect) => redirect,
                None => page_error(&description),
            }
        }
        AuthorizationOutcome::Valid(_) => {
            let Ok(mut page) = Url::parse(&format!("{issuer}/connect-agent")) else {
                return page_error("This sign-in link cannot be resolved.");
            };
            if let Some(query) = uri.query() {
                for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
                    page.query_pairs_mut().append_pair(&name, &value);
                }
            }
            redirect_to(page.to_string())
        }
    }
}

/// `POST /oauth/mcp/approval`: what the approval page shows about a pending sign-in.
async fn approval(State(state): State<ExtraState>, headers: HeaderMap, body: String) -> Response {
    if let Err(response) = require_json(&headers) {
        return unauthorized(response);
    }
    let request: AuthorizationRequest = match serde_json::from_str(&body) {
        Ok(request) => request,
        Err(_) => return approval_error("The request could not be read."),
    };
    let issuer = match issuer(&headers) {
        Ok(issuer) => issuer,
        Err(response) => return response,
    };
    let authorization = {
        let Ok(store) = state.oauth.lock() else {
            return no_store(internal_error());
        };
        match validate_authorization(&store, &issuer, &request) {
            AuthorizationOutcome::Page(description) => return approval_error(description),
            AuthorizationOutcome::Redirect(error, description) => {
                return match error_redirect(&request, &issuer, &error, &description) {
                    Some(redirect) => redirect,
                    None => approval_error(&description),
                };
            }
            AuthorizationOutcome::Valid(authorization) => authorization,
        }
    };
    // The hosted app signs in with its own credential; an anonymous page still learns the details.
    let session = match authenticated(&state.rpc.auth, headers.clone()).await {
        Ok((session, _method))
            if session.scopes.contains(&AuthEnvironmentScope::AccessWrite)
                && session
                    .scopes
                    .contains(&AuthEnvironmentScope::OrchestrationRead) =>
        {
            Some(session)
        }
        _ => None,
    };
    let Some(redirect_url) = Url::parse(&authorization.redirect_uri).ok() else {
        return approval_error("The redirect URI could not be read.");
    };
    let environment_host = Url::parse(&issuer).map_or_else(
        |_| issuer.clone(),
        |url| url.host_str().unwrap_or_default().to_owned(),
    );
    let mut response = json!({
        "clientName": authorization.client_name,
        "redirectHost": redirect_url.host_str().unwrap_or_default(),
        "environmentHost": environment_host,
    });
    if let Some(session) = session {
        let Ok(csrf_token) = random_hex(32) else {
            return no_store(internal_error());
        };
        let one_click_access: Vec<&str> = CLIENT_ACCESS_LEVELS
            .iter()
            .filter(|(access, _)| qualifies(*access, &session.scopes))
            .map(|(_, label)| *label)
            .collect();
        match state.oauth.lock() {
            Ok(mut store) => {
                store
                    .csrf
                    .insert(session.session_id.clone(), csrf_token.clone());
            }
            Err(_) => return no_store(internal_error()),
        }
        if let Some(object) = response.as_object_mut() {
            object.insert("csrfToken".to_owned(), json!(csrf_token));
            object.insert("oneClickAccess".to_owned(), json!(one_click_access));
        }
    }
    status_json(StatusCode::OK, response)
}

/// TS `mcpClientScopes` narrowed to the two scopes an MCP client session can hold.
fn access_scopes(access: ClientAccess) -> &'static [AuthEnvironmentScope] {
    match access {
        ClientAccess::ReadOnly => &[AuthEnvironmentScope::OrchestrationRead],
        ClientAccess::FullAccess => &[
            AuthEnvironmentScope::OrchestrationRead,
            AuthEnvironmentScope::OrchestrationOperate,
            AuthEnvironmentScope::SettingsWrite,
            AuthEnvironmentScope::SourceControlWrite,
        ],
        ClientAccess::ApprovalRequired | ClientAccess::AutoAcceptEdits | ClientAccess::Auto => &[
            AuthEnvironmentScope::OrchestrationRead,
            AuthEnvironmentScope::OrchestrationOperate,
        ],
    }
}

/// Whether a session holding `scopes` may approve at this access level.
fn qualifies(access: ClientAccess, scopes: &[AuthEnvironmentScope]) -> bool {
    access_scopes(access)
        .iter()
        .all(|scope| scopes.contains(scope))
}

/// The access level a decision names, `read-only` when it names none.
fn decision_access(raw: Option<&str>) -> Result<ClientAccess, Response> {
    let Some(raw) = raw else {
        return Ok(ClientAccess::ReadOnly);
    };
    CLIENT_ACCESS_LEVELS
        .iter()
        .find(|(_, label)| *label == raw)
        .map(|(access, _)| *access)
        .ok_or_else(|| approval_error("The approval names an unknown access level."))
}

/// `POST /oauth/mcp/decision`: approves or denies a pending sign-in.
async fn decision(State(state): State<ExtraState>, headers: HeaderMap, body: String) -> Response {
    let session = match guard(&state, AuthEnvironmentScope::AccessWrite, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = require_json(&headers) {
        return unauthorized(response);
    }
    let payload: DecisionPayload = match serde_json::from_str(&body) {
        Ok(payload) => payload,
        Err(_) => return approval_error("The request could not be read."),
    };
    let issuer = match issuer(&headers) {
        Ok(issuer) => issuer,
        Err(response) => return response,
    };
    let Ok(store) = state.oauth.lock() else {
        return no_store(internal_error());
    };
    let authorization = match validate_authorization(&store, &issuer, &payload.authorization) {
        AuthorizationOutcome::Page(description) => return approval_error(description),
        AuthorizationOutcome::Redirect(error, description) => {
            return match error_redirect(&payload.authorization, &issuer, &error, &description) {
                Some(redirect) => redirect,
                None => approval_error(&description),
            };
        }
        AuthorizationOutcome::Valid(authorization) => authorization,
    };
    let Some(csrf) = payload.decision.csrf_token.as_deref() else {
        return approval_error("The approval carries no CSRF token.");
    };
    match store.csrf.get(&session.session_id) {
        Some(stored) if stored == csrf => {}
        _ => {
            return approval_error(
                "Your session cannot approve this request. Enter a pairing code instead.",
            );
        }
    }
    // `mint_code` takes the lock again.
    drop(store);
    match payload.decision.tag.as_str() {
        "deny" => match redirect_with(
            &authorization.redirect_uri,
            &[
                ("error", Some("access_denied")),
                ("state", authorization.state.as_deref()),
                ("iss", Some(&issuer)),
            ],
        ) {
            Some(location) => status_json(StatusCode::OK, json!({ "redirectTo": location })),
            None => approval_error("The redirect URI could not be read."),
        },
        "browser-session" => {
            let access = match decision_access(payload.decision.access.as_deref()) {
                Ok(access) => access,
                Err(response) => return response,
            };
            if !access_scopes(access)
                .iter()
                .all(|scope| session.scopes.contains(scope))
            {
                return approval_error(
                    "Your session cannot approve this request. Enter a pairing code instead.",
                );
            }
            mint_code(&state, &authorization, access, &issuer)
        }
        // This port keeps no approval-code store, so a pairing decision can never be checked.
        "pairing-code" => match payload
            .decision
            .code
            .as_deref()
            .filter(|code| is_approval_code(code))
        {
            Some(_) => approval_error("The code could not be checked. Try again."),
            None => approval_error("Enter the code your client shows, exactly as it appears."),
        },
        _ => approval_error("The decision is not one this server makes."),
    }
}

/// TS `MCP_APPROVAL_CODE_PATTERN`: an access prefix, then a twelve-character pairing code.
fn is_approval_code(value: &str) -> bool {
    let Some((prefix, rest)) = value.split_once('-') else {
        return false;
    };
    let prefixes = ["READ", "SUPERVISED", "EDITS", "AUTO", "FULL"];
    let letters = t3_rpc::auth::PAIRING_CODE_ALPHABET;
    prefixes
        .iter()
        .any(|known| known.eq_ignore_ascii_case(prefix))
        && rest.len() == 12
        && rest.chars().all(|character| letters.contains(character))
}

/// TS `McpOAuth.approve`'s last step: mint a single-use code and hand back the redirect.
fn mint_code(
    state: &ExtraState,
    authorization: &Authorization,
    access: ClientAccess,
    issuer: &str,
) -> Response {
    let Ok(code) = random_hex(16) else {
        return no_store(internal_error());
    };
    let now = now_ms();
    match state.oauth.lock() {
        Ok(mut store) => {
            store.codes.retain(|_, pending| pending.expires_at_ms > now);
            store.codes.insert(
                code.clone(),
                PendingCode {
                    client_id: authorization.client_id.clone(),
                    redirect_uri: authorization.redirect_uri.clone(),
                    resource: authorization.resource.clone(),
                    code_challenge: authorization.code_challenge.clone(),
                    access,
                    expires_at_ms: now + AUTHORIZATION_CODE_TTL_MS,
                },
            );
        }
        Err(_) => return no_store(internal_error()),
    }
    match redirect_with(
        &authorization.redirect_uri,
        &[
            ("code", Some(&code)),
            ("state", authorization.state.as_deref()),
            ("iss", Some(issuer)),
        ],
    ) {
        Some(location) => status_json(StatusCode::OK, json!({ "redirectTo": location })),
        None => approval_error("The redirect URI could not be read."),
    }
}

/// `POST /oauth/mcp/token`: trades a single-use authorization code for an MCP client session.
async fn token(State(state): State<ExtraState>, headers: HeaderMap, body: String) -> Response {
    let fields = form_fields(&body);
    let field = |name: &str| {
        fields
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    };
    if field("grant_type") != Some("authorization_code") {
        return oauth_error(
            "unsupported_grant_type",
            "Only authorization_code is supported.",
        );
    }
    let (Some(code), Some(redirect_uri), Some(client_id), Some(code_verifier)) = (
        field("code"),
        field("redirect_uri"),
        field("client_id"),
        field("code_verifier"),
    ) else {
        return oauth_error(
            "invalid_request",
            "code, redirect_uri, client_id and code_verifier are required.",
        );
    };
    let resource = match issuer(&headers) {
        Ok(issuer) => format!("{issuer}/mcp"),
        Err(response) => return response,
    };
    let pending = {
        let Ok(mut store) = state.oauth.lock() else {
            return no_store(internal_error());
        };
        if !store
            .clients
            .iter()
            .any(|client| client.client_id == client_id)
        {
            return oauth_error("invalid_client", "The client is unknown.");
        }
        // A presented code is spent even when a later check fails, RFC 6749 section 4.1.2.
        let now = now_ms();
        store.codes.retain(|_, pending| pending.expires_at_ms > now);
        match store.codes.remove(code) {
            Some(pending) => pending,
            None => {
                return oauth_error(
                    "invalid_grant",
                    "The authorization code is invalid or expired.",
                );
            }
        }
    };
    if !is_code_verifier(code_verifier)
        || pending.client_id != client_id
        || pending.redirect_uri != redirect_uri
        || pending.resource != resource
        || field("resource").is_some_and(|presented| !same_resource(&resource, presented))
        || BASE64_URL_NOPAD.encode(Sha256::digest(code_verifier.as_bytes()))
            != pending.code_challenge
    {
        return oauth_error(
            "invalid_grant",
            "The authorization code is invalid or expired.",
        );
    }
    let scopes = access_scopes(pending.access);
    let issued = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
        auth.issue_session(
            t3_rpc::auth::MCP_CLIENT_SUBJECT,
            scopes,
            t3_rpc::auth::SESSION_TTL_MS,
            None,
            now_ms(),
        )
    })
    .await;
    let Some(Ok(issued)) = issued else {
        return oauth_error("invalid_grant", "The session could not be issued.");
    };
    let scope = scopes
        .iter()
        .filter_map(|scope| serde_json::to_value(scope).ok())
        .filter_map(|scope| scope.as_str().map(str::to_owned))
        .collect::<Vec<_>>()
        .join(" ");
    status_json(
        StatusCode::OK,
        json!({
            "access_token": issued.access_token,
            "token_type": "Bearer",
            "expires_in": issued.expires_in_seconds,
            "scope": scope,
        }),
    )
}

/// `POST /oauth/mcp/revoke`: RFC 7009 revocation, which answers 200 even for an unknown token.
async fn revoke(State(state): State<ExtraState>, body: String) -> Response {
    let fields = form_fields(&body);
    if let Some(token) = fields
        .get("token")
        .map(String::as_str)
        .filter(|token| !token.is_empty())
    {
        let token = token.to_owned();
        let now = now_ms();
        let session = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
            auth.authenticate_mcp_bearer(&token, now)
                .map(|authenticated| authenticated.session.session_id.clone())
        })
        .await;
        if let Some(Ok(session_id)) = session {
            let _ = t3_rpc::ws::with_auth_blocking(&state.rpc.auth, move |auth| {
                auth.revoke_session_at(&session_id, now)
            })
            .await;
        }
    }
    json_response(json!({}))
}

/// Whether a host names this machine or an IP literal inside a range T3 Connect must not dial.
fn is_internal_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    let lower = lower.trim_end_matches('.');
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    let internal_v4 = |ip: std::net::Ipv4Addr| {
        let [first, second, ..] = ip.octets();
        ip.is_loopback()
            || ip.is_private()
            || ip.is_link_local()
            || ip.is_unspecified()
            || ip.is_broadcast()
            // 100.64.0.0/10, the shared carrier-grade NAT range.
            || (first == 100 && (second & 0xc0) == 64)
    };
    if let Ok(ip) = lower.parse::<std::net::Ipv4Addr>() {
        return internal_v4(ip);
    }
    let unbracketed = lower.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = unbracketed.parse::<std::net::Ipv6Addr>() {
        if let Some(mapped) = ip.to_ipv4_mapped() {
            return internal_v4(mapped);
        }
        return ip.is_loopback()
            || ip.is_unspecified()
            || ip.is_unique_local()
            || ip.is_unicast_link_local();
    }
    false
}

/// Whether `raw` is a public `https` relay URL this server may dial.
fn is_public_relay_url(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_STRING_UNITS || has_control_char(raw) || raw.contains('#')
    {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match url.host_str() {
        Some(host) => !is_internal_host(host),
        None => false,
    }
}

/// The stored Connect preferences as the TS link-state shape, which reports nothing linked.
fn link_state(
    publish_agent_activity: bool,
    hold_webhooks_while_offline: bool,
    linkable_here: bool,
) -> Value {
    json!({
        "linked": false,
        "linkRevoked": false,
        "cloudUserId": Value::Null,
        "relayUrl": Value::Null,
        "relayIssuer": Value::Null,
        "managedTunnelActive": false,
        "publishAgentActivity": publish_agent_activity,
        "holdWebhooksWhileOffline": hold_webhooks_while_offline,
        "linkableHere": linkable_here,
    })
}

/// The TS reachability result for a server with no tunnel configured.
fn unreachable_reachability() -> Value {
    json!({
        "status": "unreachable",
        "checkedAt": t3_contracts::DateTimeUtc::from_epoch_millis(now_ms())
            .map_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned(), t3_contracts::DateTimeUtc::to_iso_string),
        "cause": "not_linked",
        "reason": "The server has not set up a T3 Connect tunnel.",
        "hint": Value::Null,
        "fix": "Run `t3 connect`, then restart T3 Code so it applies the link.",
    })
}

/// `POST /api/connect/link-proof`: needs `relay:configure`, then reports no relay.
async fn connect_link_proof(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::RelayConfigure, &headers).await {
        return response;
    }
    let payload = match json_body::<LinkProofPayload>(&headers, &body, |payload| {
        vec![payload.challenge.as_str(), payload.relay_issuer.as_str()]
    }) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    if !payload.endpoint.is_object() {
        return refuse("the endpoint must be an object");
    }
    if !payload.origin.is_string() {
        return refuse("the origin must be a string");
    }
    connect_unavailable()
}

/// `POST /api/connect/relay-config`: validates the URLs, then reports no relay runtime.
async fn connect_relay_config(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::RelayConfigure, &headers).await {
        return response;
    }
    let payload = match json_body::<RelayConfigPayload>(&headers, &body, |payload| {
        let mut fields = vec![
            payload.relay_url.as_str(),
            payload.cloud_user_id.as_str(),
            payload.environment_credential.as_str(),
            payload.cloud_mint_public_key.as_str(),
        ];
        if let Some(relay_issuer) = payload.relay_issuer.as_deref() {
            fields.push(relay_issuer);
        }
        fields
    }) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    if payload
        .endpoint_runtime
        .as_ref()
        .is_some_and(|runtime| !runtime.is_object())
    {
        return refuse("the endpoint runtime configuration must be an object");
    }
    if !is_public_relay_url(&payload.relay_url) {
        return refuse("the relay URL must be a public https URL");
    }
    if payload
        .relay_issuer
        .as_deref()
        .is_some_and(|relay_issuer| !is_public_relay_url(relay_issuer))
    {
        return refuse("the relay issuer must be a public https URL");
    }
    connect_unavailable()
}

/// `GET /api/connect/link-state`: nothing is linked, and `linkableHere` needs two scopes.
async fn connect_link_state(State(state): State<ExtraState>, headers: HeaderMap) -> Response {
    let session = match guard(&state, AuthEnvironmentScope::RelayRead, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let Ok(store) = state.connect.lock() else {
        return no_store(internal_error());
    };
    let linkable_here = session
        .scopes
        .contains(&AuthEnvironmentScope::RelayConfigure)
        && session.scopes.contains(&AuthEnvironmentScope::RelayWrite);
    status_json(
        StatusCode::OK,
        link_state(
            store.publish_agent_activity,
            store.hold_webhooks_while_offline,
            linkable_here,
        ),
    )
}

/// `POST /api/connect/reachability`: no tunnel is configured, so the check reports that.
async fn connect_reachability(State(state): State<ExtraState>, headers: HeaderMap) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::RelayRead, &headers).await {
        return response;
    }
    status_json(StatusCode::OK, unreachable_reachability())
}

/// `POST /api/connect/unlink`: nothing was linked, so the result reports nothing removed.
async fn connect_unlink(State(state): State<ExtraState>, headers: HeaderMap) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::RelayWrite, &headers).await {
        return response;
    }
    status_json(
        StatusCode::OK,
        json!({ "ok": true, "endpointRuntimeStatus": Value::Null }),
    )
}

/// `POST /api/connect/preferences`: stores the preferences and echoes the link state.
async fn connect_preferences(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let session = match guard(&state, AuthEnvironmentScope::RelayWrite, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let payload = match json_body::<PreferencesPayload>(&headers, &body, |_| Vec::<&str>::new()) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    let Ok(mut store) = state.connect.lock() else {
        return no_store(internal_error());
    };
    store.publish_agent_activity = payload.publish_agent_activity;
    if let Some(hold) = payload.hold_webhooks_while_offline {
        store.hold_webhooks_while_offline = hold;
    }
    let linkable_here = session
        .scopes
        .contains(&AuthEnvironmentScope::RelayConfigure)
        && session.scopes.contains(&AuthEnvironmentScope::RelayWrite);
    status_json(
        StatusCode::OK,
        link_state(
            store.publish_agent_activity,
            store.hold_webhooks_while_offline,
            linkable_here,
        ),
    )
}

/// `POST /api/connect/live-activity-preference`: stores the preference and answers `{ok: true}`.
async fn connect_live_activity_preference(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::RelayWrite, &headers).await {
        return response;
    }
    let payload = match json_body::<LiveActivityPayload>(&headers, &body, |_| Vec::<&str>::new()) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    match state.connect.lock() {
        Ok(mut store) => {
            store.live_activities_enabled = payload.live_activities_enabled;
            status_json(StatusCode::OK, json!({ "ok": true }))
        }
        Err(_) => no_store(internal_error()),
    }
}

/// The voice status this port reports: no local model is installed or available.
fn voice_status() -> Value {
    json!({ "supported": false, "reason": VOICE_UNAVAILABLE_MESSAGE })
}

/// The empty voice catalog.
fn voice_models() -> Value {
    json!({ "models": [] })
}

/// `GET /api/voice/status`.
async fn voice_status_route(State(state): State<ExtraState>, headers: HeaderMap) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::OrchestrationOperate, &headers).await
    {
        return response;
    }
    status_json(StatusCode::OK, voice_status())
}

/// `GET /api/voice/models`.
async fn voice_models_route(State(state): State<ExtraState>, headers: HeaderMap) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::OrchestrationOperate, &headers).await
    {
        return response;
    }
    status_json(StatusCode::OK, voice_models())
}

/// The cloud providers whose keys this server holds, as the TS `CloudSpeechKeys` shape.
fn cloud_keys(store: &VoiceStore) -> Value {
    json!({
        "openai": store.keys.configured("openai"),
        "xai": store.keys.configured("xai"),
        "openrouter": store.keys.configured("openrouter"),
    })
}

/// `GET /api/voice/cloud/keys`: only whether each provider holds a key, never the key itself.
async fn voice_cloud_keys(State(state): State<ExtraState>, headers: HeaderMap) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::OrchestrationOperate, &headers).await
    {
        return response;
    }
    match state.voice.lock() {
        Ok(store) => status_json(StatusCode::OK, cloud_keys(&store)),
        Err(_) => no_store(internal_error()),
    }
}

/// `GET /api/voice/cloud/openrouter/models`: the empty catalog, with no outbound fetch.
async fn voice_cloud_models(State(state): State<ExtraState>, headers: HeaderMap) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::OrchestrationOperate, &headers).await
    {
        return response;
    }
    status_json(StatusCode::OK, voice_models())
}

/// One of the TS `CloudSpeechProvider` literals, `None` for anything else.
fn cloud_provider(raw: &str) -> Option<&'static str> {
    if utf16_units(raw) > MAX_KEY_UNITS || has_control_char(raw) {
        return None;
    }
    CLOUD_SPEECH_PROVIDERS
        .iter()
        .copied()
        .find(|provider| *provider == raw)
}

/// `POST /api/voice/cloud/{provider}/key`: stores or clears one provider's key.
async fn voice_set_cloud_key(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    Path(provider): Path<String>,
    body: String,
) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::SettingsWrite, &headers).await {
        return response;
    }
    let payload = match json_body::<CloudKeyPayload>(&headers, &body, |payload| {
        payload.key.iter().map(String::as_str).collect()
    }) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    let Some(provider) = cloud_provider(&provider) else {
        return refuse("the provider is not one of openai, xai or openrouter");
    };
    let key = payload
        .key
        .as_deref()
        .map(js_trim)
        .filter(|key| !key.is_empty());
    if let Some(key) = key
        && (utf16_units(key) > MAX_KEY_UNITS || has_control_char(key))
    {
        return refuse("the key is not usable");
    }
    match state.voice.lock() {
        Ok(mut store) => {
            store.keys.set(provider, key.map(str::to_owned));
            no_store((StatusCode::NO_CONTENT, "").into_response())
        }
        Err(_) => no_store(internal_error()),
    }
}

/// Whether an acceleration selector is one TS `SpeechAcceleration` allows.
fn is_acceleration(value: &str) -> bool {
    value == "auto"
        || value == "cpu"
        || (value.starts_with("gpu:")
            && value.len() > 4
            && utf16_units(value) <= MAX_ACCELERATION_UNITS)
}

/// `POST /api/voice/acceleration`: stores the selector and echoes the status.
async fn voice_acceleration(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::SettingsWrite, &headers).await {
        return response;
    }
    let payload = match json_body::<AccelerationPayload>(&headers, &body, |payload| {
        vec![&payload.acceleration]
    }) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    if !is_acceleration(&payload.acceleration) {
        return refuse("the acceleration must be auto, cpu or gpu:<device>");
    }
    match state.voice.lock() {
        Ok(mut store) => {
            store.acceleration.clone_from(&payload.acceleration);
            status_json(StatusCode::OK, voice_status())
        }
        Err(_) => no_store(internal_error()),
    }
}

/// `POST /api/voice/model-unload-timeout`: stores the timeout and echoes the status.
async fn voice_model_unload_timeout(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::SettingsWrite, &headers).await {
        return response;
    }
    let payload = match json_body::<UnloadTimeoutPayload>(&headers, &body, |payload| {
        vec![&payload.timeout]
    }) {
        Ok(payload) => payload,
        Err(response) => return response,
    };
    if !MODEL_UNLOAD_TIMEOUTS.contains(&payload.timeout.as_str()) {
        return refuse("the timeout is not one this server knows");
    }
    match state.voice.lock() {
        Ok(mut store) => {
            store.model_unload_timeout.clone_from(&payload.timeout);
            status_json(StatusCode::OK, voice_status())
        }
        Err(_) => no_store(internal_error()),
    }
}

/// `POST /api/voice/models/select`: stores the selection and echoes the catalog.
async fn voice_select_model(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::SettingsWrite, &headers).await {
        return response;
    }
    let payload =
        match json_body::<ModelRequest>(&headers, &body, |payload| vec![&payload.model_id]) {
            Ok(payload) => payload,
            Err(response) => return response,
        };
    if js_trim(&payload.model_id).is_empty() || utf16_units(&payload.model_id) > 160 {
        return refuse("the model id is not usable");
    }
    match state.voice.lock() {
        Ok(mut store) => {
            store.selected_model = Some(payload.model_id.clone());
            status_json(StatusCode::OK, voice_models())
        }
        Err(_) => no_store(internal_error()),
    }
}

/// A voice route that needs the credential, a scope and a JSON body, then reports no runtime.
async fn voice_guarded_unavailable(
    state: &ExtraState,
    scope: AuthEnvironmentScope,
    headers: &HeaderMap,
    body: &str,
) -> Response {
    if let Err(response) = guard(state, scope, headers).await {
        return response;
    }
    if let Err(response) = json_body::<Value>(headers, body, |payload: &Value| {
        payload.as_str().map_or_else(Vec::new, |text| vec![text])
    }) {
        return response;
    }
    voice_unavailable()
}

/// `POST /api/voice/models/prepare`.
async fn voice_prepare_model(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    voice_guarded_unavailable(
        &state,
        AuthEnvironmentScope::OrchestrationOperate,
        &headers,
        &body,
    )
    .await
}

/// `POST /api/voice/models/unload`.
async fn voice_unload_model(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    voice_guarded_unavailable(&state, AuthEnvironmentScope::SettingsWrite, &headers, &body).await
}

/// `POST /api/voice/models/download`.
async fn voice_download_model(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    voice_guarded_unavailable(&state, AuthEnvironmentScope::SettingsWrite, &headers, &body).await
}

/// `POST /api/voice/models/cancel`.
async fn voice_cancel_model(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    voice_guarded_unavailable(&state, AuthEnvironmentScope::SettingsWrite, &headers, &body).await
}

/// `POST /api/voice/models/remove`.
async fn voice_remove_model(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    voice_guarded_unavailable(&state, AuthEnvironmentScope::SettingsWrite, &headers, &body).await
}

/// `POST /api/voice/models/link`: linking reads a path on this machine, so it needs two scopes.
async fn voice_link_models(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if let Err(response) = guard(&state, AuthEnvironmentScope::SettingsWrite, &headers).await {
        return response;
    }
    if let Err(response) = guard(&state, AuthEnvironmentScope::FilesystemRead, &headers).await {
        return response;
    }
    if let Err(response) =
        json_body::<ModelLinkRequest>(&headers, &body, |payload| vec![&payload.path])
    {
        return response;
    }
    voice_unavailable()
}

/// `POST /api/voice/transcribe`.
async fn voice_transcribe(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    voice_guarded_unavailable(
        &state,
        AuthEnvironmentScope::OrchestrationOperate,
        &headers,
        &body,
    )
    .await
}

/// `POST /api/voice/post-process`.
async fn voice_post_process(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    voice_guarded_unavailable(
        &state,
        AuthEnvironmentScope::OrchestrationOperate,
        &headers,
        &body,
    )
    .await
}

/// `POST /api/voice/cloud/{provider}/transcribe`.
async fn voice_cloud_transcribe(
    State(state): State<ExtraState>,
    headers: HeaderMap,
    Path(provider): Path<String>,
    body: String,
) -> Response {
    if cloud_provider(&provider).is_none() {
        return refuse("the provider is not one of openai, xai or openrouter");
    }
    voice_guarded_unavailable(
        &state,
        AuthEnvironmentScope::OrchestrationOperate,
        &headers,
        &body,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Method;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::sync::Arc as StdArc;
    use t3_rpc::auth::{AuthConfig, AuthStore, SESSION_TTL_MS};
    use t3_rpc::ws::RpcState;
    use tower::ServiceExt as _;

    /// A router wired to the auth store it hands out credentials from.
    fn fixture() -> (axum::Router, StdArc<AuthStore>) {
        let auth = StdArc::new(AuthStore::new(AuthConfig::default()).expect("auth store"));
        let router = routes(RpcState {
            auth: auth.clone(),
            router: StdArc::new(t3_rpc::server::RpcRouter::new()),
        });
        (router, auth)
    }

    /// A bearer token for `scopes`, minted by the same store the router authenticates against.
    fn bearer(auth: &AuthStore, scopes: &[AuthEnvironmentScope]) -> String {
        auth.issue_session("test-session", scopes, SESSION_TTL_MS, None, now_ms())
            .expect("issued session")
            .access_token
    }

    /// Sends a request and hands back the status, the headers and the parsed body.
    async fn send(
        router: &axum::Router,
        method: Method,
        path: &str,
        token: Option<&str>,
        content_type: Option<&str>,
        body: Option<&str>,
    ) -> (StatusCode, HeaderMap, Value, String) {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "127.0.0.1:5000");
        if let Some(token) = token {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        if let Some(content_type) = content_type {
            builder = builder.header(header::CONTENT_TYPE, content_type);
        }
        let response = router
            .clone()
            .oneshot(
                builder
                    .body(Body::from(body.unwrap_or_default().to_owned()))
                    .expect("request"),
            )
            .await
            .expect("response");
        let status = response.status();
        let headers = response.headers().clone();
        let text = String::from_utf8_lossy(
            &response
                .into_body()
                .collect()
                .await
                .expect("body")
                .to_bytes(),
        )
        .into_owned();
        let parsed = serde_json::from_str(&text).unwrap_or(Value::Null);
        (status, headers, parsed, text)
    }

    /// A JSON request with an optional credential.
    async fn post_json(
        router: &axum::Router,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> (StatusCode, HeaderMap, Value, String) {
        send(
            router,
            Method::POST,
            path,
            token,
            Some("application/json"),
            Some(&body.to_string()),
        )
        .await
    }

    /// A GET request with an optional credential.
    async fn get_json(
        router: &axum::Router,
        path: &str,
        token: Option<&str>,
    ) -> (StatusCode, HeaderMap, Value) {
        let (status, headers, value, _) = send(router, Method::GET, path, token, None, None).await;
        (status, headers, value)
    }

    fn assert_no_store(headers: &HeaderMap, label: &str) {
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store"),
            "{label} must be no-store"
        );
        assert_eq!(
            headers
                .get(header::PRAGMA)
                .and_then(|value| value.to_str().ok()),
            Some("no-cache"),
            "{label} must carry no-cache"
        );
    }

    fn field(value: &Value, key: &str) -> String {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }

    /// Every well-known document describes this issuer, and nothing it may cache.
    #[tokio::test]
    async fn well_known_documents_describe_the_environment() {
        let (router, _auth) = fixture();
        let (status, headers, protected) =
            get_json(&router, "/.well-known/oauth-protected-resource", None).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "the protected resource must be readable"
        );
        assert_no_store(&headers, "the protected resource document");
        let servers = protected
            .get("authorization_servers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(servers.len(), 1, "the document must name one issuer");
        let issuer = servers[0]
            .as_str()
            .expect("the issuer must be a string")
            .to_owned();
        assert!(
            issuer.starts_with("http://"),
            "the issuer {issuer} is not an http issuer"
        );
        assert_eq!(
            field(&protected, "resource"),
            format!("{issuer}/mcp"),
            "the resource must be this environment's MCP endpoint"
        );
        assert_eq!(
            protected
                .get("scopes_supported")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(2),
            "the document must advertise the two MCP scopes"
        );
        assert_eq!(
            protected
                .get("bearer_methods_supported")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1),
            "the document must name one bearer method"
        );
        let (status, headers, mcp) =
            get_json(&router, "/.well-known/oauth-protected-resource/mcp", None).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "the MCP protected resource must be readable"
        );
        assert_no_store(&headers, "the MCP protected resource document");
        assert_eq!(
            mcp, protected,
            "the /mcp document must be the same document"
        );
        let (status, headers, metadata) =
            get_json(&router, "/.well-known/oauth-authorization-server", None).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "the authorization server must be readable"
        );
        assert_no_store(&headers, "the authorization server document");
        assert_eq!(
            field(&metadata, "issuer"),
            issuer,
            "both documents must name the same issuer"
        );
        for (key, suffix) in [
            ("authorization_endpoint", "authorize"),
            ("token_endpoint", "token"),
            ("registration_endpoint", "register"),
            ("revocation_endpoint", "revoke"),
        ] {
            assert_eq!(
                field(&metadata, key),
                format!("{issuer}/oauth/mcp/{suffix}"),
                "the {key} must be one this server serves"
            );
        }
        assert_eq!(
            metadata
                .get("code_challenge_methods_supported")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1),
            "the metadata must advertise S256 only"
        );
        assert_eq!(
            metadata
                .get("response_types_supported")
                .and_then(Value::as_array)
                .and_then(|types| types.first())
                .and_then(Value::as_str),
            Some("code"),
            "the metadata must advertise the code response type"
        );
    }

    /// A registration names an unsafe redirect URI, and is refused as RFC 7591 says.
    #[tokio::test]
    async fn registration_refuses_unsafe_redirect_uris() {
        let (router, _auth) = fixture();
        for redirect_uri in [
            "javascript:alert(1)",
            "data:text/plain,hello",
            "http://evil.example/cb",
            "file:///tmp/cb",
        ] {
            let (status, headers, value, _) = post_json(
                &router,
                "/oauth/mcp/register",
                None,
                json!({
                    "client_name": "Test client",
                    "redirect_uris": [redirect_uri],
                    "token_endpoint_auth_method": "none",
                }),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "registering {redirect_uri} must fail"
            );
            assert_no_store(&headers, "the registration error");
            assert_eq!(
                field(&value, "error"),
                "invalid_redirect_uri",
                "{redirect_uri} must be reported as an invalid redirect URI"
            );
        }
        let (status, _, value, _) = post_json(
            &router,
            "/oauth/mcp/register",
            None,
            json!({ "client_name": "Empty", "redirect_uris": [], "token_endpoint_auth_method": "none" }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "a client with no redirect URI must be refused"
        );
        assert_eq!(
            field(&value, "error"),
            "invalid_redirect_uri",
            "an empty redirect list must be reported"
        );
    }

    /// A loopback redirect URI registers, and the server hands back a client id.
    #[tokio::test]
    async fn registration_accepts_a_loopback_redirect_uri() {
        let (router, _auth) = fixture();
        let (status, headers, value, _) = post_json(
            &router,
            "/oauth/mcp/register",
            None,
            json!({
                "client_name": "  Loopback app  ",
                "redirect_uris": ["http://127.0.0.1:3000/cb"],
                "token_endpoint_auth_method": "none",
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "loopback registration must succeed"
        );
        assert_no_store(&headers, "the registration response");
        assert_eq!(
            value.get("client_id").and_then(Value::as_str).map(str::len),
            Some(32),
            "the client id must be 32 hex characters"
        );
        assert_eq!(
            field(&value, "client_name"),
            "Loopback app",
            "the client name must be trimmed"
        );
        assert_eq!(
            value
                .get("redirect_uris")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1),
            "the registration must echo its redirect URI"
        );
        assert_eq!(
            field(&value, "token_endpoint_auth_method"),
            "none",
            "every client here is public"
        );
    }

    /// A sign-in that cannot be shown answers with a page, never with a redirect.
    #[tokio::test]
    async fn authorize_refuses_an_unregistered_client() {
        let (router, _auth) = fixture();
        let (status, headers, _, body) = send(
            &router,
            Method::GET,
            "/oauth/mcp/authorize?response_type=code&client_id=unknown&redirect_uri=https://app.example/cb&code_challenge=abc&code_challenge_method=S256",
            None,
            None,
            None,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "an unknown client must not be redirected to"
        );
        assert_no_store(&headers, "the authorize error page");
        assert!(
            body.contains("unknown app"),
            "the page must explain the refusal, got {body}"
        );
        assert_eq!(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("text/html; charset=utf-8"),
            "a page error is a page, not a JSON body"
        );
    }

    /// The whole PKCE flow: a code is minted once and spent on the token exchange.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one end-to-end flow reads best as one test
    async fn the_pkce_flow_mints_a_single_use_code() {
        let (router, auth) = fixture();
        let redirect_uri = "http://127.0.0.1:43123/cb";
        let (status, _, registered, _) = post_json(
            &router,
            "/oauth/mcp/register",
            None,
            json!({
                "client_name": "Terminal",
                "redirect_uris": [redirect_uri],
                "token_endpoint_auth_method": "none",
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "the client must register");
        let client_id = field(&registered, "client_id");
        let verifier = "a".repeat(64);
        let challenge = BASE64_URL_NOPAD.encode(Sha256::digest(verifier.as_bytes()));
        let token = bearer(
            &auth,
            &[
                AuthEnvironmentScope::AccessWrite,
                AuthEnvironmentScope::OrchestrationRead,
                AuthEnvironmentScope::OrchestrationOperate,
            ],
        );
        let authorization = json!({
            "response_type": "code",
            "client_id": client_id,
            "redirect_uri": redirect_uri,
            "code_challenge": challenge,
            "code_challenge_method": "S256",
            "state": "state-1",
            "resource": "http://127.0.0.1:5000/mcp",
        });
        let (status, _, approval, _) = post_json(
            &router,
            "/oauth/mcp/approval",
            Some(&token),
            authorization.clone(),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "the approval must describe the sign-in"
        );
        assert_eq!(
            field(&approval, "clientName"),
            "Terminal",
            "the approval must name the client"
        );
        assert_eq!(
            field(&approval, "redirectHost"),
            "127.0.0.1",
            "the approval must name where the agent waits"
        );
        let csrf = field(&approval, "csrfToken");
        assert!(!csrf.is_empty(), "the approval must hand out a CSRF token");
        let one_click: Vec<String> = approval
            .get("oneClickAccess")
            .and_then(Value::as_array)
            .map(|access| {
                access
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            one_click.iter().any(|access| access == "auto-accept-edits"),
            "a session holding the operate scopes may approve edits, got {one_click:?}"
        );
        assert!(
            !one_click.iter().any(|access| access == "full-access"),
            "a session without the settings scopes cannot grant full access, got {one_click:?}"
        );
        let (status, _, decision, _) = post_json(
            &router,
            "/oauth/mcp/decision",
            Some(&token),
            json!({
                "authorization": authorization,
                "decision": {
                    "_tag": "browser-session",
                    "access": "auto-accept-edits",
                    "csrfToken": csrf,
                }
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "the approval must be recorded");
        let redirect = field(&decision, "redirectTo");
        let code = redirect
            .split("code=")
            .nth(1)
            .map(|rest| rest.split('&').next().unwrap_or_default())
            .unwrap_or_default()
            .to_owned();
        assert!(
            !code.is_empty(),
            "the decision must hand back a code, got {redirect}"
        );
        assert_eq!(
            code.len(),
            32,
            "the code must be 32 hex characters, got {code}"
        );
        assert!(
            redirect.contains("state=state-1"),
            "the redirect must carry the client state, got {redirect}"
        );
        let form = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("redirect_uri", redirect_uri),
                ("client_id", client_id.as_str()),
                ("code_verifier", verifier.as_str()),
            ])
            .finish();
        let (status, headers, issued, _) = send(
            &router,
            Method::POST,
            "/oauth/mcp/token",
            None,
            Some("application/x-www-form-urlencoded"),
            Some(&form),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "the code must buy a token");
        assert_no_store(&headers, "the token response");
        assert!(
            !field(&issued, "access_token").is_empty(),
            "the token response must carry a token"
        );
        assert_eq!(
            field(&issued, "token_type"),
            "Bearer",
            "the token response must name the token type"
        );
        assert_eq!(
            field(&issued, "scope"),
            "orchestration:read orchestration:operate",
            "auto-accept-edits holds the operate scopes"
        );
        let (status, headers, reused, _) = send(
            &router,
            Method::POST,
            "/oauth/mcp/token",
            None,
            Some("application/x-www-form-urlencoded"),
            Some(&form),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "a spent code must not buy a second token"
        );
        assert_no_store(&headers, "the reused code response");
        assert_eq!(
            field(&reused, "error"),
            "invalid_grant",
            "the reuse must be reported, got {reused}"
        );
        let wrong_form = format!(
            "grant_type=authorization_code&code={code}&redirect_uri={}&client_id={client_id}&code_verifier={}",
            url::form_urlencoded::byte_serialize(redirect_uri.as_bytes()).collect::<String>(),
            "b".repeat(64)
        );
        let (_, _, wrong_verifier, _) = send(
            &router,
            Method::POST,
            "/oauth/mcp/token",
            None,
            Some("application/x-www-form-urlencoded"),
            Some(&wrong_form),
        )
        .await;
        assert_eq!(
            field(&wrong_verifier, "error"),
            "invalid_grant",
            "a spent code stays spent whatever verifier comes with it"
        );
        let (status, _, unsupported, _) = post_json(
            &router,
            "/oauth/mcp/token",
            None,
            json!({ "grant_type": "password" }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "an unknown grant type must be refused"
        );
        assert_eq!(
            field(&unsupported, "error"),
            "unsupported_grant_type",
            "an unknown grant type must be named"
        );
    }

    /// A decision that carries no CSRF token, or a client nobody registered, is refused.
    #[tokio::test]
    async fn decision_requires_a_registered_client_and_a_csrf_token() {
        let (router, auth) = fixture();
        let token = bearer(&auth, &[AuthEnvironmentScope::AccessWrite]);
        let (status, headers, value, _) = post_json(
            &router,
            "/oauth/mcp/decision",
            Some(&token),
            json!({
                "authorization": {
                    "response_type": "code",
                    "client_id": "nobody",
                    "redirect_uri": "http://127.0.0.1:43123/cb",
                    "code_challenge": "x".repeat(CODE_CHALLENGE_LENGTH),
                    "code_challenge_method": "S256",
                },
                "decision": { "_tag": "browser-session", "access": "auto", "csrfToken": "forged" }
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "an unknown client cannot be approved"
        );
        assert_no_store(&headers, "the decision error");
        assert_eq!(
            value.get("_tag").and_then(Value::as_str),
            Some("AuthMcpApprovalError"),
            "the decision error must name its type"
        );
        let (status, _, value, _) = post_json(
            &router,
            "/oauth/mcp/decision",
            None,
            json!({
                "authorization": {},
                "decision": { "_tag": "browser-session", "access": "auto", "csrfToken": "x" }
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "an anonymous decision must be refused"
        );
        assert_no_store(&headers, "the anonymous decision");
        assert_eq!(
            value.get("code").and_then(Value::as_str),
            Some("auth_invalid"),
            "the anonymous decision must name the missing credential"
        );
    }

    /// Revocation answers 200 for an unknown token and for an empty request.
    #[tokio::test]
    async fn revocation_always_answers() {
        let (router, _auth) = fixture();
        for body in [
            json!({ "token": "not-a-token" }),
            json!({}),
            json!({ "token": "", "token_type_hint": "access_token" }),
        ] {
            let (status, headers, value, _) =
                post_json(&router, "/oauth/mcp/revoke", None, body).await;
            assert_eq!(status, StatusCode::OK, "revocation must always answer");
            assert_no_store(&headers, "the revocation response");
            assert_eq!(
                value,
                json!({}),
                "revocation must answer with an empty body"
            );
        }
    }

    /// Every Connect route needs a credential, and then a scope it does not carry.
    #[tokio::test]
    async fn connect_routes_need_a_credential_and_a_scope() {
        let (router, auth) = fixture();
        let cases = [
            (
                "/api/connect/link-proof",
                json!({
                    "challenge": "c".repeat(32),
                    "relayIssuer": "https://relay.example",
                    "endpoint": {},
                    "origin": "https://desktop.example",
                }),
            ),
            (
                "/api/connect/relay-config",
                json!({
                    "relayUrl": "https://relay.example",
                    "cloudUserId": "user-1",
                    "environmentCredential": "credential",
                    "cloudMintPublicKey": "public",
                }),
            ),
            (
                "/api/connect/preferences",
                json!({ "publishAgentActivity": true }),
            ),
            (
                "/api/connect/live-activity-preference",
                json!({ "liveActivitiesEnabled": true }),
            ),
        ];
        for (path, body) in cases {
            let (status, headers, _, _) = post_json(&router, path, None, body.clone()).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{path} must refuse an anonymous caller"
            );
            assert_no_store(&headers, path);
            let (status, headers, _, _) =
                post_json(&router, path, Some(&bearer(&auth, &[])), body).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{path} must refuse a credential without the relay scope"
            );
            assert_no_store(&headers, path);
        }
        let (status, headers, _) = get_json(&router, "/api/connect/link-state", None).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "the link state must refuse an anonymous caller"
        );
        assert_no_store(&headers, "the anonymous link state");
        let (status, headers, _) = get_json(
            &router,
            "/api/connect/link-state",
            Some(&bearer(&auth, &[])),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "the link state must refuse a credential without the relay scope"
        );
        assert_no_store(&headers, "the forbidden link state");
        let (status, _, value) = get_json(
            &router,
            "/api/connect/link-state",
            Some(&bearer(&auth, &[AuthEnvironmentScope::RelayRead])),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "the link state must be readable");
        assert_eq!(
            value.get("linked").and_then(Value::as_bool),
            Some(false),
            "nothing is linked on this server"
        );
        assert_eq!(
            value.get("linkableHere").and_then(Value::as_bool),
            Some(false),
            "a read-only credential cannot link"
        );
        assert_eq!(
            value.get("managedTunnelActive").and_then(Value::as_bool),
            Some(false),
            "no tunnel is active"
        );
    }

    /// The relay URL must be a public https URL, and the payload must not name unknown fields.
    #[tokio::test]
    async fn relay_config_refuses_a_private_relay_url() {
        let (router, auth) = fixture();
        let token = bearer(&auth, &[AuthEnvironmentScope::RelayConfigure]);
        for relay_url in ["http://127.0.0.1:8787", "https://10.0.0.5", "not-a-url"] {
            let (status, headers, _, _) = post_json(
                &router,
                "/api/connect/relay-config",
                Some(&token),
                json!({
                    "relayUrl": relay_url,
                    "cloudUserId": "user-1",
                    "environmentCredential": "credential",
                    "cloudMintPublicKey": "public",
                }),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "{relay_url} is not a relay this server may dial"
            );
            assert_no_store(&headers, "the relay-config refusal");
        }
        let (status, _, _, _) = post_json(
            &router,
            "/api/connect/relay-config",
            Some(&token),
            json!({
                "relayUrl": "https://relay.example",
                "cloudUserId": "user-1",
                "environmentCredential": "credential",
                "cloudMintPublicKey": "public",
                "unexpected": true,
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "an unknown field must be refused"
        );
        let (status, headers, _, _) = post_json(
            &router,
            "/api/connect/relay-config",
            Some(&token),
            json!({
                "relayUrl": "https://relay.example",
                "cloudUserId": "user-1",
                "environmentCredential": "c".repeat(MAX_STRING_UNITS + 1),
                "cloudMintPublicKey": "public",
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "an overlong credential must be refused"
        );
        assert_no_store(&headers, "the overlong credential");
    }

    /// Reachability reports the tunnel this server has not configured.
    #[tokio::test]
    async fn reachability_reports_no_tunnel() {
        let (router, auth) = fixture();
        let (status, headers, _, _) =
            post_json(&router, "/api/connect/reachability", None, json!({})).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "reachability must refuse an anonymous caller"
        );
        assert_no_store(&headers, "the anonymous reachability check");
        let (status, headers, value, _) = post_json(
            &router,
            "/api/connect/reachability",
            Some(&bearer(&auth, &[AuthEnvironmentScope::RelayRead])),
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "the reachability check must answer");
        assert_no_store(&headers, "the reachability result");
        assert_eq!(
            field(&value, "status"),
            "unreachable",
            "an unlinked server is unreachable"
        );
        assert_eq!(
            field(&value, "cause"),
            "not_linked",
            "the cause must name the missing link"
        );
        assert_eq!(
            field(&value, "reason"),
            "The server has not set up a T3 Connect tunnel.",
            "the reason must match TS ConnectReachability"
        );
        assert_eq!(
            field(&value, "fix"),
            "Run `t3 connect`, then restart T3 Code so it applies the link.",
            "the fix must match TS ConnectReachability"
        );
        assert!(
            value.get("checkedAt").and_then(Value::as_str).is_some(),
            "the result must say when it was checked"
        );
        let (status, _, value, _) = post_json(
            &router,
            "/api/connect/unlink",
            Some(&bearer(&auth, &[AuthEnvironmentScope::RelayWrite])),
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "unlinking must answer");
        assert_eq!(
            value.get("ok").and_then(Value::as_bool),
            Some(true),
            "unlinking must report success"
        );
    }

    /// The voice routes need a credential, and then the scope they check.
    #[tokio::test]
    async fn voice_routes_need_a_credential() {
        let (router, auth) = fixture();
        for path in ["/api/voice/status", "/api/voice/models"] {
            let (status, headers, _) = get_json(&router, path, None).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{path} must refuse an anonymous caller"
            );
            assert_no_store(&headers, path);
            let (status, _, _) = get_json(
                &router,
                path,
                Some(&bearer(&auth, &[AuthEnvironmentScope::RelayRead])),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{path} must refuse a credential without the voice scope"
            );
        }
        let (status, headers, value) = get_json(
            &router,
            "/api/voice/status",
            Some(&bearer(
                &auth,
                &[AuthEnvironmentScope::OrchestrationOperate],
            )),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "the voice status must be readable");
        assert_no_store(&headers, "the voice status");
        assert_eq!(
            value.get("supported").and_then(Value::as_bool),
            Some(false),
            "no local voice runtime is installed"
        );
        let (status, headers, value) = get_json(
            &router,
            "/api/voice/models",
            Some(&bearer(
                &auth,
                &[AuthEnvironmentScope::OrchestrationOperate],
            )),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "the catalog must be readable");
        assert_no_store(&headers, "the catalog");
        assert_eq!(
            value.get("models").and_then(Value::as_array).map(Vec::len),
            Some(0),
            "no model is installed"
        );
    }

    /// A stored key never comes back out, whatever route is asked.
    #[tokio::test]
    async fn cloud_keys_never_report_the_stored_key() {
        let (router, auth) = fixture();
        let settings = bearer(
            &auth,
            &[
                AuthEnvironmentScope::SettingsWrite,
                AuthEnvironmentScope::OrchestrationOperate,
            ],
        );
        let operate = bearer(&auth, &[AuthEnvironmentScope::OrchestrationOperate]);
        for provider in CLOUD_SPEECH_PROVIDERS {
            let (status, headers, _, _) = post_json(
                &router,
                &format!("/api/voice/cloud/{provider}/key"),
                Some(&settings),
                json!({ "key": format!("sk-{provider}-secret") }),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::NO_CONTENT,
                "storing the {provider} key must succeed"
            );
            assert_no_store(&headers, "the set-key response");
        }
        let (status, headers, value) =
            get_json(&router, "/api/voice/cloud/keys", Some(&operate)).await;
        assert_eq!(status, StatusCode::OK, "the key summary must be readable");
        assert_no_store(&headers, "the key summary");
        let summary = value.to_string();
        for provider in CLOUD_SPEECH_PROVIDERS {
            assert_eq!(
                value.get(provider).and_then(Value::as_bool),
                Some(true),
                "{provider} must report a stored key"
            );
            assert!(
                !summary.contains(&format!("sk-{provider}-secret")),
                "the key summary must not carry the {provider} key"
            );
        }
        let (status, _, _, _) = post_json(
            &router,
            "/api/voice/cloud/openai/key",
            Some(&settings),
            json!({ "key": "   " }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::NO_CONTENT,
            "a blank key must clear the stored one"
        );
        let (_, _, value) = get_json(&router, "/api/voice/cloud/keys", Some(&operate)).await;
        assert_eq!(
            value.get("openai").and_then(Value::as_bool),
            Some(false),
            "a blank key must clear the stored one"
        );
        let (status, _, _, _) = post_json(
            &router,
            "/api/voice/cloud/openai/key",
            Some(&bearer(
                &auth,
                &[AuthEnvironmentScope::OrchestrationOperate],
            )),
            json!({ "key": "sk-secret" }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "storing a key needs the settings scope"
        );
    }

    /// A provider that is not one of the three literals is refused before any store is touched.
    #[tokio::test]
    async fn an_unknown_voice_provider_is_refused() {
        let (router, auth) = fixture();
        let token = bearer(
            &auth,
            &[
                AuthEnvironmentScope::SettingsWrite,
                AuthEnvironmentScope::OrchestrationOperate,
            ],
        );
        for path in [
            "/api/voice/cloud/../x/key",
            "/api/voice/cloud/anthropic/key",
            "/api/voice/cloud/openai%2Fadmin/key",
        ] {
            let (status, headers, _, _) =
                post_json(&router, path, Some(&token), json!({ "key": "sk-secret" })).await;
            assert!(
                !status.is_success(),
                "{path} must not store a key under an unknown provider"
            );
            if path.ends_with("/anthropic/key") {
                assert_no_store(&headers, path);
            }
        }
        let (_, _, value) = get_json(&router, "/api/voice/cloud/keys", Some(&token)).await;
        assert_eq!(
            value,
            json!({ "openai": false, "xai": false, "openrouter": false }),
            "no key may be stored under an unknown provider"
        );
    }

    /// An oversized string field is refused before anything is stored.
    #[tokio::test]
    async fn oversized_fields_are_refused() {
        let (router, auth) = fixture();
        let token = bearer(
            &auth,
            &[
                AuthEnvironmentScope::SettingsWrite,
                AuthEnvironmentScope::OrchestrationOperate,
                AuthEnvironmentScope::FilesystemRead,
            ],
        );
        let (status, headers, _, _) = post_json(
            &router,
            "/api/voice/cloud/openai/key",
            Some(&token),
            json!({ "key": "a".repeat(MAX_KEY_UNITS + 1) }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "a key over 512 UTF-16 units must be refused"
        );
        assert_no_store(&headers, "the oversized key");
        let (status, _, _, _) = post_json(
            &router,
            "/api/voice/models/link",
            Some(&token),
            json!({ "path": "a".repeat(MAX_STRING_UNITS + 1) }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "a path over 4096 UTF-16 units must be refused"
        );
        let (_, _, value) = get_json(&router, "/api/voice/cloud/keys", Some(&token)).await;
        assert_eq!(
            value.get("openai").and_then(Value::as_bool),
            Some(false),
            "a refused key must not be stored"
        );
    }

    /// A body that names an unknown value is refused, and a voice route runs nothing.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one end-to-end flow reads best as one test
    async fn voice_settings_are_validated_then_unavailable() {
        let (router, auth) = fixture();
        let token = bearer(
            &auth,
            &[
                AuthEnvironmentScope::SettingsWrite,
                AuthEnvironmentScope::OrchestrationOperate,
            ],
        );
        let (status, headers, _, _) = post_json(
            &router,
            "/api/voice/acceleration",
            Some(&token),
            json!({ "acceleration": "auto" }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "a known acceleration must be stored"
        );
        assert_no_store(&headers, "the acceleration response");
        let (status, _, _, _) = post_json(
            &router,
            "/api/voice/acceleration",
            Some(&token),
            json!({ "acceleration": "cuda:0" }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "an unknown acceleration must be refused"
        );
        let (status, _, _, _) = post_json(
            &router,
            "/api/voice/model-unload-timeout",
            Some(&token),
            json!({ "timeout": "soon" }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "an unknown timeout must be refused"
        );
        let (status, _, _, _) = post_json(
            &router,
            "/api/voice/models/select",
            None,
            json!({ "modelId": "parakeet-tdt" }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "an anonymous caller must be refused before the body is read"
        );
        assert_no_store(&headers, "the anonymous model selection");
        for path in [
            "/api/voice/models/prepare",
            "/api/voice/models/unload",
            "/api/voice/models/download",
            "/api/voice/models/cancel",
            "/api/voice/models/remove",
            "/api/voice/transcribe",
            "/api/voice/post-process",
        ] {
            let (status, headers, value, _) = post_json(
                &router,
                path,
                Some(&token),
                if path.ends_with("/link") {
                    json!({ "path": "/tmp/models" })
                } else {
                    json!({ "modelId": "parakeet-tdt" })
                },
            )
            .await;
            assert_eq!(
                status,
                StatusCode::SERVICE_UNAVAILABLE,
                "{path} must report that nothing can run"
            );
            assert_no_store(&headers, path);
            assert_eq!(
                field(&value, "error"),
                "voice_unavailable",
                "{path} must name what is unavailable"
            );
        }
        let (status, headers, _, _) = post_json(
            &router,
            "/api/voice/cloud/openai/transcribe",
            Some(&token),
            json!({ "model": "whisper-1" }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "a cloud transcription cannot run"
        );
        assert_no_store(&headers, "the cloud transcription");
        let (status, headers, value) =
            get_json(&router, "/api/voice/cloud/openrouter/models", Some(&token)).await;
        assert_eq!(status, StatusCode::OK, "the cloud catalog must be readable");
        assert_no_store(&headers, "the cloud catalog");
        assert_eq!(
            value.get("models").and_then(Value::as_array).map(Vec::len),
            Some(0),
            "the cloud catalog is empty"
        );
    }

    /// The shared JS string helpers these routes lean on.
    #[test]
    fn the_js_string_helpers_match_the_port() {
        assert_eq!(
            utf16_units("a\u{1f600}b"),
            4,
            "an astral pair is two UTF-16 units"
        );
        assert_eq!(js_trim("  padded \t"), "padded", "trimming must follow JS");
        assert_eq!(
            truncate_utf16("a\u{1f600}bc", 3),
            "a\u{1f600}",
            "truncation must not split a surrogate pair"
        );
        assert!(has_control_char("a\u{0}"), "a NUL is a control character");
        assert!(!has_control_char("a\t"), "a tab is not a control character");
        assert!(is_code_challenge(&"a".repeat(CODE_CHALLENGE_LENGTH)));
        assert!(!is_code_challenge(&"a".repeat(CODE_CHALLENGE_LENGTH - 1)));
        assert!(is_code_verifier(&"a".repeat(MIN_CODE_VERIFIER_UNITS)));
        assert!(!is_code_verifier(&"a".repeat(MIN_CODE_VERIFIER_UNITS - 1)));
        assert!(is_public_relay_url("https://relay.example/tunnel"));
        assert!(!is_public_relay_url("http://relay.example"));
        assert!(!is_public_relay_url("https://127.0.0.1:8787"));
        assert!(!is_public_relay_url("https://[::1]:8787"));
        assert!(same_resource(
            "http://127.0.0.1:5000/mcp",
            "http://127.0.0.1:5000/mcp"
        ));
        assert!(!same_resource(
            "http://127.0.0.1:5000/mcp",
            "http://evil.example/mcp"
        ));
    }
}
