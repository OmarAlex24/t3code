//! Ported from `packages/contracts/src/auth.ts` (Wave 1B lane F1-05).

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::base::{SafeInt, TrimmedNonEmptyString};
use crate::forward_compat::optional_key;
use crate::js::JsNumber;
use crate::{AuthSessionId, ClientSurface, ClientWebDeployment, DateTimeUtc};

/// Server authentication policy advertised by the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerAuthPolicy {
    /// `desktop-managed-local`
    #[serde(rename = "desktop-managed-local")]
    DesktopManagedLocal,
    /// `loopback-browser`
    #[serde(rename = "loopback-browser")]
    LoopbackBrowser,
    /// `remote-reachable`
    #[serde(rename = "remote-reachable")]
    RemoteReachable,
    /// `unsafe-no-auth`
    #[serde(rename = "unsafe-no-auth")]
    UnsafeNoAuth,
}

/// How a client bootstraps its first credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerAuthBootstrapMethod {
    /// `desktop-bootstrap`
    #[serde(rename = "desktop-bootstrap")]
    DesktopBootstrap,
    /// `one-time-token`
    #[serde(rename = "one-time-token")]
    OneTimeToken,
}

/// How an authenticated request carries its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerAuthSessionMethod {
    /// `browser-session-cookie`
    #[serde(rename = "browser-session-cookie")]
    BrowserSessionCookie,
    /// `bearer-access-token`
    #[serde(rename = "bearer-access-token")]
    BearerAccessToken,
    /// `dpop-access-token`
    #[serde(rename = "dpop-access-token")]
    DpopAccessToken,
}

/// The `AuthEnvironmentMaintainScope` literal `"environment:maintain"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnvironmentMaintainScope {
    /// `environment:maintain`
    #[serde(rename = "environment:maintain")]
    EnvironmentMaintain,
}

/// Every scope an environment credential can carry, in TS declaration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthEnvironmentScope {
    /// `orchestration:read`
    #[serde(rename = "orchestration:read")]
    OrchestrationRead,
    /// `orchestration:operate`
    #[serde(rename = "orchestration:operate")]
    OrchestrationOperate,
    /// `settings:write`
    #[serde(rename = "settings:write")]
    SettingsWrite,
    /// `providers:manage`
    #[serde(rename = "providers:manage")]
    ProvidersManage,
    /// `environment:maintain`
    #[serde(rename = "environment:maintain")]
    EnvironmentMaintain,
    /// `preview:operate`
    #[serde(rename = "preview:operate")]
    PreviewOperate,
    /// `diagnostics:read`
    #[serde(rename = "diagnostics:read")]
    DiagnosticsRead,
    /// `terminal:read`
    #[serde(rename = "terminal:read")]
    TerminalRead,
    /// `terminal:operate`
    #[serde(rename = "terminal:operate")]
    TerminalOperate,
    /// `filesystem:read`
    #[serde(rename = "filesystem:read")]
    FilesystemRead,
    /// `filesystem:write`
    #[serde(rename = "filesystem:write")]
    FilesystemWrite,
    /// `review:write`, retained for decoding existing credentials; grants no current RPC access.
    #[serde(rename = "review:write")]
    ReviewWrite,
    /// `source-control:write`
    #[serde(rename = "source-control:write")]
    SourceControlWrite,
    /// `access:read`
    #[serde(rename = "access:read")]
    AccessRead,
    /// `access:write`
    #[serde(rename = "access:write")]
    AccessWrite,
    /// `relay:read`
    #[serde(rename = "relay:read")]
    RelayRead,
    /// `relay:write`
    #[serde(rename = "relay:write")]
    RelayWrite,
    /// `relay:configure`
    #[serde(rename = "relay:configure")]
    RelayConfigure,
}

/// A scope a credential can be granted: every environment scope except `review:write`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthGrantScope {
    /// `orchestration:read`
    #[serde(rename = "orchestration:read")]
    OrchestrationRead,
    /// `orchestration:operate`
    #[serde(rename = "orchestration:operate")]
    OrchestrationOperate,
    /// `settings:write`
    #[serde(rename = "settings:write")]
    SettingsWrite,
    /// `providers:manage`
    #[serde(rename = "providers:manage")]
    ProvidersManage,
    /// `environment:maintain`
    #[serde(rename = "environment:maintain")]
    EnvironmentMaintain,
    /// `preview:operate`
    #[serde(rename = "preview:operate")]
    PreviewOperate,
    /// `diagnostics:read`
    #[serde(rename = "diagnostics:read")]
    DiagnosticsRead,
    /// `terminal:read`
    #[serde(rename = "terminal:read")]
    TerminalRead,
    /// `terminal:operate`
    #[serde(rename = "terminal:operate")]
    TerminalOperate,
    /// `filesystem:read`
    #[serde(rename = "filesystem:read")]
    FilesystemRead,
    /// `filesystem:write`
    #[serde(rename = "filesystem:write")]
    FilesystemWrite,
    /// `source-control:write`
    #[serde(rename = "source-control:write")]
    SourceControlWrite,
    /// `access:read`
    #[serde(rename = "access:read")]
    AccessRead,
    /// `access:write`
    #[serde(rename = "access:write")]
    AccessWrite,
    /// `relay:read`
    #[serde(rename = "relay:read")]
    RelayRead,
    /// `relay:write`
    #[serde(rename = "relay:write")]
    RelayWrite,
    /// `relay:configure`
    #[serde(rename = "relay:configure")]
    RelayConfigure,
}

/// The device type a client reports about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthClientMetadataDeviceType {
    /// `desktop`
    #[serde(rename = "desktop")]
    Desktop,
    /// `mobile`
    #[serde(rename = "mobile")]
    Mobile,
    /// `tablet`
    #[serde(rename = "tablet")]
    Tablet,
    /// `bot`
    #[serde(rename = "bot")]
    Bot,
    /// `unknown`
    #[serde(rename = "unknown")]
    Unknown,
}

/// What a WebSocket ticket authorizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthWebSocketTicketUse {
    /// `rpc`
    #[serde(rename = "rpc")]
    Rpc,
    /// `media`
    #[serde(rename = "media")]
    Media,
}

/// `AuthMcpClientAccess` from `packages/contracts/src/auth.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthMcpClientAccess {
    /// `read-only`
    #[serde(rename = "read-only")]
    ReadOnly,
    /// `approval-required`
    #[serde(rename = "approval-required")]
    ApprovalRequired,
    /// `auto-accept-edits`
    #[serde(rename = "auto-accept-edits")]
    AutoAcceptEdits,
    /// `auto`
    #[serde(rename = "auto")]
    Auto,
    /// `full-access`
    #[serde(rename = "full-access")]
    FullAccess,
}

/// The scopes an agent session gets for an access level, per the TS `mcpClientScopes`.
#[must_use]
pub fn mcp_client_scopes(access: AuthMcpClientAccess) -> Vec<AuthEnvironmentScope> {
    match access {
        AuthMcpClientAccess::ReadOnly => vec![AuthEnvironmentScope::OrchestrationRead],
        AuthMcpClientAccess::FullAccess => vec![
            AuthEnvironmentScope::OrchestrationRead,
            AuthEnvironmentScope::OrchestrationOperate,
            AuthEnvironmentScope::SettingsWrite,
            AuthEnvironmentScope::SourceControlWrite,
        ],
        AuthMcpClientAccess::ApprovalRequired
        | AuthMcpClientAccess::AutoAcceptEdits
        | AuthMcpClientAccess::Auto => vec![
            AuthEnvironmentScope::OrchestrationRead,
            AuthEnvironmentScope::OrchestrationOperate,
        ],
    }
}

/// `AuthTokenExchangeGrantType` from `packages/contracts/src/auth.ts`.
pub const AUTH_TOKEN_EXCHANGE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";

/// `AuthAccessTokenType` from `packages/contracts/src/auth.ts`.
pub const AUTH_ACCESS_TOKEN_TYPE: &str = "urn:ietf:params:oauth:token-type:access_token";

/// `AuthEnvironmentBootstrapTokenType` from `packages/contracts/src/auth.ts`.
pub const AUTH_ENVIRONMENT_BOOTSTRAP_TOKEN_TYPE: &str =
    "urn:t3:params:oauth:token-type:environment-bootstrap";

/// Scopes a standard client credential carries, in TS declaration order.
pub const AUTH_STANDARD_CLIENT_SCOPES: &[AuthEnvironmentScope] = &[
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::ProvidersManage,
    AuthEnvironmentScope::EnvironmentMaintain,
    AuthEnvironmentScope::PreviewOperate,
    AuthEnvironmentScope::DiagnosticsRead,
    AuthEnvironmentScope::TerminalRead,
    AuthEnvironmentScope::TerminalOperate,
    AuthEnvironmentScope::SourceControlWrite,
    AuthEnvironmentScope::FilesystemRead,
    AuthEnvironmentScope::FilesystemWrite,
    AuthEnvironmentScope::RelayRead,
    AuthEnvironmentScope::AccessRead,
    AuthEnvironmentScope::AccessWrite,
    AuthEnvironmentScope::RelayWrite,
];

/// Scopes an administrative client credential carries, in TS declaration order.
pub const AUTH_ADMINISTRATIVE_CLIENT_SCOPES: &[AuthEnvironmentScope] = &[
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::SettingsWrite,
    AuthEnvironmentScope::ProvidersManage,
    AuthEnvironmentScope::EnvironmentMaintain,
    AuthEnvironmentScope::PreviewOperate,
    AuthEnvironmentScope::DiagnosticsRead,
    AuthEnvironmentScope::TerminalRead,
    AuthEnvironmentScope::TerminalOperate,
    AuthEnvironmentScope::SourceControlWrite,
    AuthEnvironmentScope::FilesystemRead,
    AuthEnvironmentScope::FilesystemWrite,
    AuthEnvironmentScope::RelayRead,
    AuthEnvironmentScope::AccessRead,
    AuthEnvironmentScope::AccessWrite,
    AuthEnvironmentScope::RelayWrite,
    AuthEnvironmentScope::RelayConfigure,
];

/// The legacy scopes an older client understands, from the TS `legacyScopes` set.
const LEGACY_SCOPES: &[AuthEnvironmentScope] = &[
    AuthEnvironmentScope::OrchestrationRead,
    AuthEnvironmentScope::OrchestrationOperate,
    AuthEnvironmentScope::TerminalOperate,
    AuthEnvironmentScope::ReviewWrite,
    AuthEnvironmentScope::AccessRead,
    AuthEnvironmentScope::AccessWrite,
    AuthEnvironmentScope::RelayRead,
    AuthEnvironmentScope::RelayWrite,
];

/// The legacy scope a modern scope expands to for old clients, from the TS `legacyParents` map.
fn legacy_parent(scope: AuthEnvironmentScope) -> Option<AuthEnvironmentScope> {
    match scope {
        AuthEnvironmentScope::FilesystemRead | AuthEnvironmentScope::DiagnosticsRead => {
            Some(AuthEnvironmentScope::OrchestrationRead)
        }
        AuthEnvironmentScope::SettingsWrite
        | AuthEnvironmentScope::ProvidersManage
        | AuthEnvironmentScope::EnvironmentMaintain
        | AuthEnvironmentScope::PreviewOperate
        | AuthEnvironmentScope::SourceControlWrite
        | AuthEnvironmentScope::FilesystemWrite => Some(AuthEnvironmentScope::OrchestrationOperate),
        AuthEnvironmentScope::TerminalRead => Some(AuthEnvironmentScope::TerminalOperate),
        _ => None,
    }
}

/// The `{ scopes, permissions }` pair `authScopeResponse` returns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthScopeResponse {
    /// The legacy scopes held, in input order.
    pub scopes: Vec<AuthEnvironmentScope>,
    /// Every granted scope, in input order.
    pub permissions: Vec<AuthEnvironmentScope>,
}

/// The `{ requiredScope, requiredPermission }` pair `authScopeRequiredResponse` returns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthScopeRequiredResponse {
    /// The scope an older client can express for the denial.
    pub required_scope: AuthEnvironmentScope,
    /// The scope the server actually required.
    pub required_permission: AuthEnvironmentScope,
}

/// The session slice `sessionGrantsScope` and `sessionHasLegacyPermissions` read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionGrantInput {
    /// Whether the session is authenticated at all.
    pub authenticated: bool,
    /// Scopes the session holds; absent on sessions without an explicit scope list.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub scopes: Option<Vec<AuthEnvironmentScope>>,
    /// Permissions the session holds; present only when the server sent them.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub permissions: Option<Vec<AuthEnvironmentScope>>,
    /// Auth details a session may carry.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub auth: Option<SessionAuthInput>,
}

/// The `auth` slice of [`SessionGrantInput`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionAuthInput {
    /// Set when the session authorizes self-updates with its own scope.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_update_scope: Option<String>,
}

/// Filters `scopes` to the legacy ones and reports every granted scope as `permissions`.
#[must_use]
pub fn auth_scope_response(scopes: &[AuthEnvironmentScope]) -> AuthScopeResponse {
    AuthScopeResponse {
        scopes: scopes
            .iter()
            .copied()
            .filter(|scope| LEGACY_SCOPES.contains(scope))
            .collect(),
        permissions: scopes.to_vec(),
    }
}

/// Maps a required scope to the scope an older client can express for the denial.
#[must_use]
pub fn auth_scope_required_response(required: AuthEnvironmentScope) -> AuthScopeRequiredResponse {
    let required_scope = if required == AuthEnvironmentScope::RelayConfigure {
        AuthEnvironmentScope::RelayWrite
    } else {
        legacy_parent(required).unwrap_or(required)
    };
    AuthScopeRequiredResponse {
        required_scope,
        required_permission: required,
    }
}

/// Whether `session` grants `scope`, following the TS `sessionGrantsScope` rules.
#[must_use]
pub fn session_grants_scope(session: &SessionGrantInput, scope: AuthEnvironmentScope) -> bool {
    if !session.authenticated {
        return false;
    }
    if let Some(permissions) = &session.permissions {
        return permissions.contains(&scope);
    }
    if session
        .scopes
        .as_ref()
        .is_some_and(|scopes| scopes.contains(&scope))
    {
        return true;
    }
    if session
        .auth
        .as_ref()
        .is_some_and(|auth| auth.server_update_scope.is_some())
    {
        return false;
    }
    match legacy_parent(scope) {
        Some(parent) => session
            .scopes
            .as_ref()
            .is_some_and(|scopes| scopes.contains(&parent)),
        None => false,
    }
}

/// Whether `session` holds only legacy scopes that include a legacy parent, per the TS rule.
#[must_use]
pub fn session_has_legacy_permissions(session: &SessionGrantInput) -> bool {
    let Some(permissions) = &session.permissions else {
        return false;
    };
    session.authenticated
        && permissions
            .iter()
            .all(|scope| LEGACY_SCOPES.contains(scope))
        && [
            AuthEnvironmentScope::OrchestrationRead,
            AuthEnvironmentScope::OrchestrationOperate,
            AuthEnvironmentScope::TerminalOperate,
        ]
        .iter()
        .any(|parent| permissions.contains(parent))
}

/// The authentication policy and methods a server advertises.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerAuthDescriptor {
    /// The server's authentication policy.
    pub policy: ServerAuthPolicy,
    /// The bootstrap methods the server accepts.
    pub bootstrap_methods: Vec<ServerAuthBootstrapMethod>,
    /// The session methods the server accepts.
    pub session_methods: Vec<ServerAuthSessionMethod>,
    /// The name of the browser session cookie.
    pub session_cookie_name: TrimmedNonEmptyString,
    /// Older servers omit this and authorize self-updates with `orchestration:operate`.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_update_scope: Option<EnvironmentMaintainScope>,
}

/// The credential a browser session request carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthBrowserSessionRequest {
    /// The pairing credential presented by the browser.
    pub credential: TrimmedNonEmptyString,
}

/// The result of exchanging a browser session credential.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthBrowserSessionResult {
    /// Always `true`; the literal `false` fails to decode.
    #[serde(deserialize_with = "deserialize_literal_true")]
    pub authenticated: bool,
    /// The scopes the session holds.
    pub scopes: Vec<AuthEnvironmentScope>,
    /// The permissions the session holds; older servers omit it.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_forward_compatible_array",
        skip_serializing_if = "Option::is_none"
    )]
    pub permissions: Option<Vec<AuthEnvironmentScope>>,
    /// How the session authenticates requests.
    pub session_method: ServerAuthSessionMethod,
    /// When the session expires.
    pub expires_at: DateTimeUtc,
}

/// What a client says about itself when it presents metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthClientPresentationMetadata {
    /// A user-chosen label.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub label: Option<TrimmedNonEmptyString>,
    /// The device type.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub device_type: Option<AuthClientMetadataDeviceType>,
    /// The operating system name.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub os: Option<TrimmedNonEmptyString>,
    /// The major OS version.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub os_major_version: Option<SafeInt>,
    /// The device model.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub device_model: Option<TrimmedNonEmptyString>,
    /// The client surface.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub surface: Option<ClientSurface>,
    /// The web deployment, when the client is a web app.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub web_deployment: Option<ClientWebDeployment>,
    /// The browser name.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub browser: Option<TrimmedNonEmptyString>,
    /// The client app version.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_version: Option<TrimmedNonEmptyString>,
}

/// The `grant_type` literal of [`AuthTokenExchangeRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TokenExchangeGrantType {
    /// The OAuth token-exchange grant URN.
    #[serde(rename = "urn:ietf:params:oauth:grant-type:token-exchange")]
    TokenExchange,
}

/// The `subject_token_type` literals of [`AuthTokenExchangeRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TokenExchangeSubjectTokenType {
    /// An environment bootstrap token.
    #[serde(rename = "urn:t3:params:oauth:token-type:environment-bootstrap")]
    EnvironmentBootstrap,
    /// An access token.
    #[serde(rename = "urn:ietf:params:oauth:token-type:access_token")]
    AccessToken,
}

/// The `requested_token_type` literal of [`AuthTokenExchangeRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TokenExchangeRequestedTokenType {
    /// An access token.
    #[serde(rename = "urn:ietf:params:oauth:token-type:access_token")]
    AccessToken,
}

/// The token-exchange request; the TS pipe to form-urlencoding is ignored on the JSON wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthTokenExchangeRequest {
    /// Always the OAuth token-exchange grant URN.
    pub grant_type: TokenExchangeGrantType,
    /// The token being exchanged.
    pub subject_token: TrimmedNonEmptyString,
    /// What the subject token is.
    pub subject_token_type: TokenExchangeSubjectTokenType,
    /// Always an access token.
    pub requested_token_type: TokenExchangeRequestedTokenType,
    /// The scopes requested, space separated.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub scope: Option<TrimmedNonEmptyString>,
    /// The client label.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub client_label: Option<TrimmedNonEmptyString>,
    /// The client device type.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub client_device_type: Option<AuthClientMetadataDeviceType>,
    /// The client operating system.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub client_os: Option<TrimmedNonEmptyString>,
}

/// The `issued_token_type` literal of [`AuthAccessTokenResult`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum IssuedTokenType {
    /// An access token.
    #[serde(rename = "urn:ietf:params:oauth:token-type:access_token")]
    AccessToken,
}

/// The `token_type` literals of [`AuthAccessTokenResult`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuthTokenType {
    /// `Bearer`
    #[serde(rename = "Bearer")]
    Bearer,
    /// `DPoP`
    #[serde(rename = "DPoP")]
    Dpop,
}

/// The result of a token exchange.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthAccessTokenResult {
    /// The minted access token.
    pub access_token: TrimmedNonEmptyString,
    /// Always an access token.
    pub issued_token_type: IssuedTokenType,
    /// How the token is presented.
    pub token_type: AuthTokenType,
    /// Seconds until the token expires.
    pub expires_in: JsNumber,
    /// The scopes the token carries, space separated.
    pub scope: TrimmedNonEmptyString,
}

/// A WebSocket ticket and when it expires.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthWebSocketTicketResult {
    /// The ticket value.
    pub ticket: TrimmedNonEmptyString,
    /// When the ticket expires.
    pub expires_at: DateTimeUtc,
}

/// The ticket-use query of a media or RPC route.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuthWebSocketTicketParams {
    /// What the ticket authorizes; serde maps `r#use` to the `use` key.
    pub r#use: AuthWebSocketTicketUse,
}

/// The session state a client receives.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthSessionState {
    /// Whether the session is authenticated.
    pub authenticated: bool,
    /// The server's advertised authentication policy.
    pub auth: ServerAuthDescriptor,
    /// The scopes the session holds; older servers omit it.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub scopes: Option<Vec<AuthEnvironmentScope>>,
    /// The permissions the session holds; older servers omit it.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_forward_compatible_array",
        skip_serializing_if = "Option::is_none"
    )]
    pub permissions: Option<Vec<AuthEnvironmentScope>>,
    /// How the session authenticates requests.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub session_method: Option<ServerAuthSessionMethod>,
    /// This client's own session, so it can tell what it did from what another client did.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub session_id: Option<AuthSessionId>,
    /// When the session expires.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub expires_at: Option<DateTimeUtc>,
}

/// `Schema.Literal(true)`: only the JSON `true` decodes.
fn deserialize_literal_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::Bool(true) => Ok(true),
        _ => Err(D::Error::custom("expected true")),
    }
}

/// `Schema.optionalKey(ForwardCompatibleArray(T))`: the key may be absent; a present non-array
/// fails and elements that fail to decode are dropped.
pub fn deserialize_optional_forward_compatible_array<'de, T, D>(
    deserializer: D,
) -> Result<Option<Vec<T>>, D::Error>
where
    T: serde::de::DeserializeOwned,
    D: Deserializer<'de>,
{
    let raw = Value::deserialize(deserializer)?;
    let Some(items) = raw.as_array() else {
        return Err(D::Error::custom("expected an array"));
    };
    Ok(Some(
        items
            .iter()
            .cloned()
            .filter_map(|item| serde_json::from_value(item).ok())
            .collect(),
    ))
}

/// The default for a `withDecodingDefault(false)` boolean field.
#[must_use]
pub fn decoding_default_false() -> bool {
    false
}

/// `Schema.Boolean.pipe(Schema.withDecodingDefault(...))`: a missing or `null` value decodes to
/// the default; any other non-boolean fails.
pub fn deserialize_bool_with_decoding_default<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_descriptor(server_update_scope: &serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "policy": "loopback-browser",
            "bootstrapMethods": [],
            "sessionMethods": [],
            "sessionCookieName": "t3_session",
            "serverUpdateScope": server_update_scope,
        })
    }

    #[test]
    fn server_descriptor_update_scope_is_the_maintain_literal_only() {
        let ok = serde_json::from_value::<ServerAuthDescriptor>(server_descriptor(
            &serde_json::json!("environment:maintain"),
        ))
        .unwrap();
        assert_eq!(
            ok.server_update_scope,
            Some(EnvironmentMaintainScope::EnvironmentMaintain)
        );
        assert_eq!(
            serde_json::to_value(&ok).unwrap(),
            server_descriptor(&serde_json::json!("environment:maintain"))
        );
        let rejected = serde_json::from_value::<ServerAuthDescriptor>(server_descriptor(
            &serde_json::json!("orchestration:read"),
        ));
        assert!(rejected.is_err());
    }

    #[test]
    fn os_major_version_accepts_safe_integers_only() {
        fn metadata(version: &serde_json::Value) -> serde_json::Value {
            serde_json::json!({"osMajorVersion": version})
        }
        let ok: AuthClientPresentationMetadata =
            serde_json::from_value(metadata(&serde_json::json!(9_007_199_254_740_991i64))).unwrap();
        assert_eq!(
            ok.os_major_version.map(SafeInt::get),
            Some(9_007_199_254_740_991i64)
        );
        assert!(
            serde_json::from_value::<AuthClientPresentationMetadata>(metadata(&serde_json::json!(
                9_007_199_254_740_992i64
            )))
            .is_err()
        );
        let one: AuthClientPresentationMetadata =
            serde_json::from_value(metadata(&serde_json::json!(1.0))).unwrap();
        assert_eq!(one.os_major_version.map(SafeInt::get), Some(1));
        assert_eq!(
            serde_json::to_value(&one).unwrap(),
            serde_json::json!({"osMajorVersion": 1})
        );
        assert!(
            serde_json::from_value::<AuthClientPresentationMetadata>(metadata(&serde_json::json!(
                1.5
            )))
            .is_err()
        );
    }

    #[test]
    fn auth_scope_response_keeps_legacy_filter_and_full_permissions() {
        let scopes = [
            AuthEnvironmentScope::FilesystemRead,
            AuthEnvironmentScope::RelayConfigure,
            AuthEnvironmentScope::TerminalOperate,
        ];
        let response = auth_scope_response(&scopes);
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            serde_json::json!({
                "scopes": ["terminal:operate"],
                "permissions": [
                    "filesystem:read",
                    "relay:configure",
                    "terminal:operate"
                ],
            })
        );
    }

    #[test]
    fn auth_scope_required_response_maps_legacy_parents() {
        let response = auth_scope_required_response(AuthEnvironmentScope::FilesystemWrite);
        assert_eq!(
            serde_json::to_value(&response).unwrap(),
            serde_json::json!({
                "requiredScope": "orchestration:operate",
                "requiredPermission": "filesystem:write",
            })
        );
        let relay = auth_scope_required_response(AuthEnvironmentScope::RelayConfigure);
        assert_eq!(
            serde_json::to_value(&relay).unwrap(),
            serde_json::json!({
                "requiredScope": "relay:write",
                "requiredPermission": "relay:configure",
            })
        );
    }

    #[test]
    fn session_grants_scope_follows_permissions_then_scopes() {
        let session: SessionGrantInput =
            serde_json::from_value(serde_json::json!({"authenticated": true})).unwrap();
        assert!(!session_grants_scope(
            &session,
            AuthEnvironmentScope::OrchestrationRead
        ));

        let legacy: SessionGrantInput = serde_json::from_value(serde_json::json!({
            "authenticated": true,
            "scopes": ["orchestration:read"],
        }))
        .unwrap();
        assert!(session_grants_scope(
            &legacy,
            AuthEnvironmentScope::FilesystemRead
        ));
        assert!(!session_grants_scope(
            &legacy,
            AuthEnvironmentScope::SettingsWrite
        ));

        let updated: SessionGrantInput = serde_json::from_value(serde_json::json!({
            "authenticated": true,
            "scopes": ["orchestration:read"],
            "auth": {"serverUpdateScope": "environment:maintain"},
        }))
        .unwrap();
        assert!(!session_grants_scope(
            &updated,
            AuthEnvironmentScope::FilesystemRead
        ));

        let granted: SessionGrantInput = serde_json::from_value(serde_json::json!({
            "authenticated": true,
            "permissions": ["terminal:read"],
        }))
        .unwrap();
        assert!(session_grants_scope(
            &granted,
            AuthEnvironmentScope::TerminalRead
        ));
        assert!(!session_grants_scope(
            &granted,
            AuthEnvironmentScope::OrchestrationRead
        ));
    }

    #[test]
    fn session_has_legacy_permissions_needs_legacy_only_with_parent() {
        let legacy: SessionGrantInput = serde_json::from_value(serde_json::json!({
            "authenticated": true,
            "permissions": ["orchestration:read", "terminal:operate", "review:write"],
        }))
        .unwrap();
        assert!(session_has_legacy_permissions(&legacy));

        let modern: SessionGrantInput = serde_json::from_value(serde_json::json!({
            "authenticated": true,
            "permissions": ["orchestration:read", "settings:write"],
        }))
        .unwrap();
        assert!(!session_has_legacy_permissions(&modern));

        let empty: SessionGrantInput = serde_json::from_value(serde_json::json!({
            "authenticated": true,
        }))
        .unwrap();
        assert!(!session_has_legacy_permissions(&empty));
    }
}
