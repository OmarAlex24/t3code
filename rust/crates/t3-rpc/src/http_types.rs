//! Core environment HTTP types: `packages/contracts/src/environmentHttp.ts` error bodies,
//! query structs and route table, plus the desktop readiness route constants from
//! `packages/shared/src/desktopReadinessProof.ts`.

use serde::{Deserialize, Serialize};
use t3_contracts::auth::AuthEnvironmentScope;
use t3_contracts::js::js_length;
use t3_contracts::{DpopFailureReason, TrimmedNonEmptyString};

/// Why the environment rejected a request before it reached a handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EnvironmentRequestInvalidReason {
    /// `invalid_scope`
    #[serde(rename = "invalid_scope")]
    InvalidScope,
    /// `scope_not_granted`
    #[serde(rename = "scope_not_granted")]
    ScopeNotGranted,
    /// `invalid_command`
    #[serde(rename = "invalid_command")]
    InvalidCommand,
    /// `invalid_history_cursor`
    #[serde(rename = "invalid_history_cursor")]
    InvalidHistoryCursor,
    /// `thread_transcript_too_large`
    #[serde(rename = "thread_transcript_too_large")]
    ThreadTranscriptTooLarge,
    /// `invalid_audio`
    #[serde(rename = "invalid_audio")]
    InvalidAudio,
    /// `speech_unavailable`
    #[serde(rename = "speech_unavailable")]
    SpeechUnavailable,
    /// `speech_busy`
    #[serde(rename = "speech_busy")]
    SpeechBusy,
}

/// Why the environment rejected a client's credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EnvironmentAuthInvalidReason {
    /// `missing_credential`
    #[serde(rename = "missing_credential")]
    MissingCredential,
    /// `invalid_credential`
    #[serde(rename = "invalid_credential")]
    InvalidCredential,
}

/// Why the environment refused an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EnvironmentOperationForbiddenReason {
    /// `current_session_revoke_not_allowed`
    #[serde(rename = "current_session_revoke_not_allowed")]
    CurrentSessionRevokeNotAllowed,
}

/// Why the environment failed to answer a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EnvironmentInternalErrorReason {
    /// `bootstrap_validation_failed`
    #[serde(rename = "bootstrap_validation_failed")]
    BootstrapValidationFailed,
    /// `browser_session_issuance_failed`
    #[serde(rename = "browser_session_issuance_failed")]
    BrowserSessionIssuanceFailed,
    /// `browser_session_cookie_failed`
    #[serde(rename = "browser_session_cookie_failed")]
    BrowserSessionCookieFailed,
    /// `access_token_issuance_failed`
    #[serde(rename = "access_token_issuance_failed")]
    AccessTokenIssuanceFailed,
    /// `websocket_ticket_issuance_failed`
    #[serde(rename = "websocket_ticket_issuance_failed")]
    WebSocketTicketIssuanceFailed,
    /// `pairing_credential_issuance_failed`
    #[serde(rename = "pairing_credential_issuance_failed")]
    PairingCredentialIssuanceFailed,
    /// `pairing_links_load_failed`
    #[serde(rename = "pairing_links_load_failed")]
    PairingLinksLoadFailed,
    /// `pairing_link_revoke_failed`
    #[serde(rename = "pairing_link_revoke_failed")]
    PairingLinkRevokeFailed,
    /// `client_sessions_load_failed`
    #[serde(rename = "client_sessions_load_failed")]
    ClientSessionsLoadFailed,
    /// `client_session_revoke_failed`
    #[serde(rename = "client_session_revoke_failed")]
    ClientSessionRevokeFailed,
    /// `connect_device_approve_failed`
    #[serde(rename = "connect_device_approve_failed")]
    ConnectDeviceApproveFailed,
    /// `connect_device_revoke_failed`
    #[serde(rename = "connect_device_revoke_failed")]
    ConnectDeviceRevokeFailed,
    /// `project_snapshot_failed`
    #[serde(rename = "project_snapshot_failed")]
    ProjectSnapshotFailed,
    /// `project_mutation_failed`
    #[serde(rename = "project_mutation_failed")]
    ProjectMutationFailed,
    /// `orchestration_snapshot_failed`
    #[serde(rename = "orchestration_snapshot_failed")]
    OrchestrationSnapshotFailed,
    /// `orchestration_thread_snapshot_failed`
    #[serde(rename = "orchestration_thread_snapshot_failed")]
    OrchestrationThreadSnapshotFailed,
    /// `orchestration_thread_bounded_snapshot_failed`
    #[serde(rename = "orchestration_thread_bounded_snapshot_failed")]
    OrchestrationThreadBoundedSnapshotFailed,
    /// `orchestration_thread_history_failed`
    #[serde(rename = "orchestration_thread_history_failed")]
    OrchestrationThreadHistoryFailed,
    /// `internal_error`
    #[serde(rename = "internal_error")]
    InternalError,
}

/// Why the environment could not find what a request named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EnvironmentResourceNotFoundReason {
    /// `thread_not_found`
    #[serde(rename = "thread_not_found")]
    ThreadNotFound,
}

/// The `_tag` discriminator of [`EnvironmentRequestInvalidError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestInvalidTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentRequestInvalidError")]
    Tag,
}

/// The `code` discriminator of [`EnvironmentRequestInvalidError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequestInvalidCode {
    /// The only valid code.
    #[serde(rename = "invalid_request")]
    InvalidRequest,
}

/// The environment rejected the request before it reached a handler (HTTP 400).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentRequestInvalidError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: RequestInvalidTag,
    /// The error code.
    pub code: RequestInvalidCode,
    /// Why the request was invalid.
    pub reason: EnvironmentRequestInvalidReason,
    /// The correlation trace id.
    pub trace_id: TrimmedNonEmptyString,
}

/// The `_tag` discriminator of [`EnvironmentAuthInvalidError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthInvalidTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentAuthInvalidError")]
    Tag,
}

/// The `code` discriminator of [`EnvironmentAuthInvalidError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthInvalidCode {
    /// The only valid code.
    #[serde(rename = "auth_invalid")]
    AuthInvalid,
}

/// The environment rejected this client's credentials (HTTP 401).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentAuthInvalidError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: AuthInvalidTag,
    /// The error code.
    pub code: AuthInvalidCode,
    /// Why the credentials were rejected.
    pub reason: EnvironmentAuthInvalidReason,
    /// The DPoP failure, when proof validation failed.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub dpop_failure_reason: Option<DpopFailureReason>,
    /// The correlation trace id.
    pub trace_id: TrimmedNonEmptyString,
}

/// The `_tag` discriminator of [`EnvironmentScopeRequiredError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeRequiredTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentScopeRequiredError")]
    Tag,
}

/// The `code` discriminator of [`EnvironmentScopeRequiredError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScopeRequiredCode {
    /// The only valid code.
    #[serde(rename = "insufficient_scope")]
    InsufficientScope,
}

/// This request needs a scope the client does not have (HTTP 403).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentScopeRequiredError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: ScopeRequiredTag,
    /// The error code.
    pub code: ScopeRequiredCode,
    /// The scope the request needs.
    pub required_scope: AuthEnvironmentScope,
    /// The permission name shown to the user instead of the scope, when set.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub required_permission: Option<String>,
    /// The correlation trace id.
    pub trace_id: TrimmedNonEmptyString,
}

/// The `_tag` discriminator of [`EnvironmentConnectApprovalPendingError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectApprovalPendingTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentConnectApprovalPendingError")]
    Tag,
}

/// The `code` discriminator of [`EnvironmentConnectApprovalPendingError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConnectApprovalPendingCode {
    /// The only valid code.
    #[serde(rename = "connect_approval_pending")]
    ConnectApprovalPending,
}

/// The host requires approval for this T3 Connect device and nobody has given it yet (HTTP 403).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentConnectApprovalPendingError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: ConnectApprovalPendingTag,
    /// The error code.
    pub code: ConnectApprovalPendingCode,
    /// The correlation trace id.
    pub trace_id: TrimmedNonEmptyString,
}

/// The `_tag` discriminator of [`EnvironmentOperationForbiddenError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationForbiddenTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentOperationForbiddenError")]
    Tag,
}

/// The `code` discriminator of [`EnvironmentOperationForbiddenError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationForbiddenCode {
    /// The only valid code.
    #[serde(rename = "operation_forbidden")]
    OperationForbidden,
}

/// The environment refused this operation (HTTP 403).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentOperationForbiddenError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: OperationForbiddenTag,
    /// The error code.
    pub code: OperationForbiddenCode,
    /// Why the operation was refused.
    pub reason: EnvironmentOperationForbiddenReason,
    /// The correlation trace id.
    pub trace_id: TrimmedNonEmptyString,
}

/// The `_tag` discriminator of [`EnvironmentInternalError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InternalErrorTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentInternalError")]
    Tag,
}

/// The `code` discriminator of [`EnvironmentInternalError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InternalErrorCode {
    /// The only valid code.
    #[serde(rename = "internal_error")]
    InternalError,
}

/// The environment failed to answer this request (HTTP 500).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentInternalError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: InternalErrorTag,
    /// The error code.
    pub code: InternalErrorCode,
    /// Why the environment failed.
    pub reason: EnvironmentInternalErrorReason,
    /// A reason safe to show the user, when the failure has one.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub detail: Option<String>,
    /// The correlation trace id.
    pub trace_id: TrimmedNonEmptyString,
}

/// The `_tag` discriminator of [`EnvironmentResourceNotFoundError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceNotFoundTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentResourceNotFoundError")]
    Tag,
}

/// The `code` discriminator of [`EnvironmentResourceNotFoundError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResourceNotFoundCode {
    /// The only valid code.
    #[serde(rename = "not_found")]
    NotFound,
}

/// The environment could not find what this request named (HTTP 404).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentResourceNotFoundError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: ResourceNotFoundTag,
    /// The error code.
    pub code: ResourceNotFoundCode,
    /// What was not found.
    pub reason: EnvironmentResourceNotFoundReason,
    /// The correlation trace id.
    pub trace_id: TrimmedNonEmptyString,
}

/// The `_tag` discriminator of [`EnvironmentHttpBadRequestError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HttpBadRequestTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentHttpBadRequestError")]
    Tag,
}

/// A generic bad request (HTTP 400).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentHttpBadRequestError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: HttpBadRequestTag,
    /// The human-readable message.
    pub message: String,
}

/// The `_tag` discriminator of [`EnvironmentHttpUnauthorizedError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HttpUnauthorizedTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentHttpUnauthorizedError")]
    Tag,
}

/// A generic unauthorized response (HTTP 401).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentHttpUnauthorizedError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: HttpUnauthorizedTag,
    /// The human-readable message.
    pub message: String,
}

/// The `_tag` discriminator of [`EnvironmentHttpForbiddenError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HttpForbiddenTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentHttpForbiddenError")]
    Tag,
}

/// A generic forbidden response (HTTP 403).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentHttpForbiddenError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: HttpForbiddenTag,
    /// The human-readable message.
    pub message: String,
}

/// The `_tag` discriminator of [`EnvironmentHttpConflictError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HttpConflictTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentHttpConflictError")]
    Tag,
}

/// A generic conflict response (HTTP 409).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentHttpConflictError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: HttpConflictTag,
    /// The human-readable message.
    pub message: String,
}

/// The `_tag` discriminator of [`EnvironmentHttpInternalServerError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HttpInternalServerTag {
    /// The only valid tag.
    #[serde(rename = "EnvironmentHttpInternalServerError")]
    Tag,
}

/// A generic internal server error (HTTP 500).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentHttpInternalServerError {
    /// The error tag.
    #[serde(rename = "_tag")]
    pub tag: HttpInternalServerTag,
    /// The human-readable message.
    pub message: String,
}

/// The union of environment errors every endpoint may answer with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnvironmentHttpCommonError {
    /// [`EnvironmentRequestInvalidError`].
    RequestInvalid(EnvironmentRequestInvalidError),
    /// [`EnvironmentAuthInvalidError`].
    AuthInvalid(EnvironmentAuthInvalidError),
    /// [`EnvironmentScopeRequiredError`].
    ScopeRequired(EnvironmentScopeRequiredError),
    /// [`EnvironmentOperationForbiddenError`].
    OperationForbidden(EnvironmentOperationForbiddenError),
    /// [`EnvironmentResourceNotFoundError`].
    ResourceNotFound(EnvironmentResourceNotFoundError),
    /// [`EnvironmentInternalError`].
    Internal(EnvironmentInternalError),
    /// [`EnvironmentConnectApprovalPendingError`].
    ConnectApprovalPending(EnvironmentConnectApprovalPendingError),
}

impl EnvironmentHttpCommonError {
    /// The HTTP status the TS `httpApiStatus` annotates this error with.
    #[must_use]
    pub fn status_code(&self) -> u16 {
        match self {
            Self::RequestInvalid(_) => 400,
            Self::AuthInvalid(_) => 401,
            Self::ScopeRequired(_)
            | Self::OperationForbidden(_)
            | Self::ConnectApprovalPending(_) => 403,
            Self::ResourceNotFound(_) => 404,
            Self::Internal(_) => 500,
        }
    }
}

/// The union of generic HTTP errors carrying only a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum EnvironmentHttpGenericError {
    /// [`EnvironmentHttpBadRequestError`].
    BadRequest(EnvironmentHttpBadRequestError),
    /// [`EnvironmentHttpUnauthorizedError`].
    Unauthorized(EnvironmentHttpUnauthorizedError),
    /// [`EnvironmentHttpForbiddenError`].
    Forbidden(EnvironmentHttpForbiddenError),
    /// [`EnvironmentHttpConflictError`].
    Conflict(EnvironmentHttpConflictError),
    /// [`EnvironmentHttpInternalServerError`].
    InternalServerError(EnvironmentHttpInternalServerError),
}

impl EnvironmentHttpGenericError {
    /// The HTTP status the TS `httpApiStatus` annotates this error with.
    #[must_use]
    pub fn status_code(&self) -> u16 {
        match self {
            Self::BadRequest(_) => 400,
            Self::Unauthorized(_) => 401,
            Self::Forbidden(_) => 403,
            Self::Conflict(_) => 409,
            Self::InternalServerError(_) => 500,
        }
    }
}

/// The `view` literal of [`EnvironmentOrchestrationThreadHistoryQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThreadHistoryView {
    /// `conversation`
    #[serde(rename = "conversation")]
    Conversation,
    /// `activity`
    #[serde(rename = "activity")]
    Activity,
    /// `work`
    #[serde(rename = "work")]
    Work,
}

/// Query of `GET /api/orchestration/shell`; URL query values arrive as strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentOrchestrationShellSnapshotQuery {
    /// Omit idle subagent rows.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub omit_idle_subagents: Option<String>,
    /// Omit settled rows older than this marker.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub omit_older_settled: Option<String>,
    /// The cursor of rows the client holds; the server answers `resumable` when it can replay
    /// from it.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub resume_from: Option<String>,
}

/// Query of `GET /api/orchestration/threads/:threadId/bounded`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentOrchestrationThreadBoundedSnapshotQuery {
    /// Defer heavy work to a background job.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub defer_work: Option<String>,
    /// Compact turn items in the response.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub compact_turn_items: Option<String>,
    /// Dedupe message bodies across turns.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub dedupe_bodies: Option<String>,
    /// Compact entry ids in the response.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub compact_ids: Option<String>,
}

/// Query of `GET /api/orchestration/threads/:threadId/history`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentOrchestrationThreadHistoryQuery {
    /// The cursor of rows the client holds.
    pub cursor: TrimmedNonEmptyString,
    /// Page up to this entry id; may be explicitly `null`.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub through_entry_id: Option<Option<TrimmedNonEmptyString>>,
    /// The view to page through; may be explicitly `null`.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub view: Option<Option<ThreadHistoryView>>,
    /// Defer heavy work to a background job.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub defer_work: Option<String>,
    /// With `throughEntryId`: a target far back comes as the page around it, marked `detached`.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub detach: Option<String>,
    /// Compact entry ids in the response.
    #[serde(
        default,
        with = "t3_contracts::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub compact_ids: Option<String>,
}

/// One route of the environment HTTP API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    /// The endpoint name from the TS `HttpApiEndpoint.<method>` call.
    pub name: &'static str,
    /// The HTTP method.
    pub method: &'static str,
    /// The route path template.
    pub path: &'static str,
}

/// The environment HTTP API routes, in TS declaration order.
pub const ROUTES: &[Route] = &[
    Route {
        name: "descriptor",
        method: "GET",
        path: "/.well-known/t3/environment",
    },
    Route {
        name: "session",
        method: "GET",
        path: "/api/auth/session",
    },
    Route {
        name: "browserSession",
        method: "POST",
        path: "/api/auth/browser-session",
    },
    Route {
        name: "token",
        method: "POST",
        path: "/oauth/token",
    },
    Route {
        name: "webSocketTicket",
        method: "POST",
        path: "/api/auth/websocket-ticket",
    },
    Route {
        name: "webSocketTicketFor",
        method: "POST",
        path: "/api/auth/websocket-ticket/:use",
    },
    Route {
        name: "pairingCredential",
        method: "POST",
        path: "/api/auth/pairing-token",
    },
    Route {
        name: "revokePairingLink",
        method: "POST",
        path: "/api/auth/pairing-links/revoke",
    },
    Route {
        name: "revokeClient",
        method: "POST",
        path: "/api/auth/clients/revoke",
    },
    Route {
        name: "approveConnectDevice",
        method: "POST",
        path: "/api/auth/connect-devices/approve",
    },
    Route {
        name: "revokeConnectDevice",
        method: "POST",
        path: "/api/auth/connect-devices/revoke",
    },
    Route {
        name: "revokeOtherClients",
        method: "POST",
        path: "/api/auth/clients/revoke-others",
    },
    Route {
        name: "protectedResource",
        method: "GET",
        path: "/.well-known/oauth-protected-resource",
    },
    Route {
        name: "mcpProtectedResource",
        method: "GET",
        path: "/.well-known/oauth-protected-resource/mcp",
    },
    Route {
        name: "authorizationServer",
        method: "GET",
        path: "/.well-known/oauth-authorization-server",
    },
    Route {
        name: "register",
        method: "POST",
        path: "/oauth/mcp/register",
    },
    Route {
        name: "authorize",
        method: "GET",
        path: "/oauth/mcp/authorize",
    },
    Route {
        name: "approval",
        method: "POST",
        path: "/oauth/mcp/approval",
    },
    Route {
        name: "decision",
        method: "POST",
        path: "/oauth/mcp/decision",
    },
    Route {
        name: "token",
        method: "POST",
        path: "/oauth/mcp/token",
    },
    Route {
        name: "revoke",
        method: "POST",
        path: "/oauth/mcp/revoke",
    },
    Route {
        name: "shellSnapshot",
        method: "GET",
        path: "/api/orchestration/shell",
    },
    Route {
        name: "threadSnapshot",
        method: "GET",
        path: "/api/orchestration/threads/:threadId",
    },
    Route {
        name: "threadTranscript",
        method: "GET",
        path: "/api/orchestration/threads/:threadId/transcript",
    },
    Route {
        name: "threadBoundedSnapshot",
        method: "GET",
        path: "/api/orchestration/threads/:threadId/bounded",
    },
    Route {
        name: "threadHistoryPage",
        method: "GET",
        path: "/api/orchestration/threads/:threadId/history",
    },
    Route {
        name: "snapshot",
        method: "GET",
        path: "/api/projects",
    },
    Route {
        name: "mutate",
        method: "POST",
        path: "/api/projects/mutate",
    },
    Route {
        name: "diff",
        method: "POST",
        path: "/api/pull-requests/diff",
    },
    Route {
        name: "cloudKeys",
        method: "GET",
        path: "/api/voice/cloud/keys",
    },
    Route {
        name: "setCloudKey",
        method: "POST",
        path: "/api/voice/cloud/:provider/key",
    },
    Route {
        name: "cloudModels",
        method: "GET",
        path: "/api/voice/cloud/openrouter/models",
    },
    Route {
        name: "transcribeCloud",
        method: "POST",
        path: "/api/voice/cloud/:provider/transcribe",
    },
    Route {
        name: "status",
        method: "GET",
        path: "/api/voice/status",
    },
    Route {
        name: "prepareModel",
        method: "POST",
        path: "/api/voice/models/prepare",
    },
    Route {
        name: "unloadModel",
        method: "POST",
        path: "/api/voice/models/unload",
    },
    Route {
        name: "models",
        method: "GET",
        path: "/api/voice/models",
    },
    Route {
        name: "downloadModel",
        method: "POST",
        path: "/api/voice/models/download",
    },
    Route {
        name: "selectModel",
        method: "POST",
        path: "/api/voice/models/select",
    },
    Route {
        name: "cancelModelDownload",
        method: "POST",
        path: "/api/voice/models/cancel",
    },
    Route {
        name: "removeModel",
        method: "POST",
        path: "/api/voice/models/remove",
    },
    Route {
        name: "linkModels",
        method: "POST",
        path: "/api/voice/models/link",
    },
    Route {
        name: "updateAcceleration",
        method: "POST",
        path: "/api/voice/acceleration",
    },
    Route {
        name: "updateModelUnloadTimeout",
        method: "POST",
        path: "/api/voice/model-unload-timeout",
    },
    Route {
        name: "transcribe",
        method: "POST",
        path: "/api/voice/transcribe",
    },
    Route {
        name: "postProcess",
        method: "POST",
        path: "/api/voice/post-process",
    },
    Route {
        name: "linkProof",
        method: "POST",
        path: "/api/connect/link-proof",
    },
    Route {
        name: "relayConfig",
        method: "POST",
        path: "/api/connect/relay-config",
    },
    Route {
        name: "linkState",
        method: "GET",
        path: "/api/connect/link-state",
    },
    Route {
        name: "checkReachability",
        method: "POST",
        path: "/api/connect/reachability",
    },
    Route {
        name: "unlink",
        method: "POST",
        path: "/api/connect/unlink",
    },
    Route {
        name: "preferences",
        method: "POST",
        path: "/api/connect/preferences",
    },
    Route {
        name: "liveActivityPreference",
        method: "POST",
        path: "/api/connect/live-activity-preference",
    },
    Route {
        name: "health",
        method: "POST",
        path: "/api/t3-connect/health",
    },
    Route {
        name: "t3MintCredential",
        method: "POST",
        path: "/api/t3-connect/mint-credential",
    },
    Route {
        name: "clientPairing",
        method: "POST",
        path: "/api/peer-link/client-pairing",
    },
    Route {
        name: "webhookPost",
        method: "POST",
        path: "/api/hooks/:hookId/:token",
    },
    Route {
        name: "webhookPut",
        method: "PUT",
        path: "/api/hooks/:hookId/:token",
    },
    Route {
        name: "webhookPatch",
        method: "PATCH",
        path: "/api/hooks/:hookId/:token",
    },
    Route {
        name: "webhookGet",
        method: "GET",
        path: "/api/hooks/:hookId/:token",
    },
];

pub use t3_shared::crypto::desktop_readiness_proof::{
    DESKTOP_READINESS_CHALLENGE_MAX_LENGTH, DESKTOP_READINESS_CHALLENGE_PARAM,
    DESKTOP_READINESS_PROOF_PATH,
};

/// The desktop readiness route's status: 404 unless a secret is present and the challenge is
/// non-empty and at most [`DESKTOP_READINESS_CHALLENGE_MAX_LENGTH`] UTF-16 code units, else 200.
#[must_use]
pub fn desktop_readiness_status(secret_present: bool, challenge: Option<&str>) -> u16 {
    let ready = secret_present
        && challenge.is_some_and(|value| {
            !value.is_empty() && js_length(value) <= DESKTOP_READINESS_CHALLENGE_MAX_LENGTH
        });
    if ready { 200 } else { 404 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_error_status_codes() {
        let cases: Vec<(serde_json::Value, u16)> = vec![
            (
                serde_json::json!({
                    "_tag": "EnvironmentRequestInvalidError",
                    "code": "invalid_request",
                    "reason": "invalid_scope",
                    "traceId": "trace-1"
                }),
                400,
            ),
            (
                serde_json::json!({
                    "_tag": "EnvironmentAuthInvalidError",
                    "code": "auth_invalid",
                    "reason": "missing_credential",
                    "traceId": "trace-1"
                }),
                401,
            ),
            (
                serde_json::json!({
                    "_tag": "EnvironmentScopeRequiredError",
                    "code": "insufficient_scope",
                    "requiredScope": "orchestration:read",
                    "traceId": "trace-1"
                }),
                403,
            ),
            (
                serde_json::json!({
                    "_tag": "EnvironmentOperationForbiddenError",
                    "code": "operation_forbidden",
                    "reason": "current_session_revoke_not_allowed",
                    "traceId": "trace-1"
                }),
                403,
            ),
            (
                serde_json::json!({
                    "_tag": "EnvironmentResourceNotFoundError",
                    "code": "not_found",
                    "reason": "thread_not_found",
                    "traceId": "trace-1"
                }),
                404,
            ),
            (
                serde_json::json!({
                    "_tag": "EnvironmentInternalError",
                    "code": "internal_error",
                    "reason": "internal_error",
                    "traceId": "trace-1"
                }),
                500,
            ),
            (
                serde_json::json!({
                    "_tag": "EnvironmentConnectApprovalPendingError",
                    "code": "connect_approval_pending",
                    "traceId": "trace-1"
                }),
                403,
            ),
        ];
        let mut checked = 0;
        for (input, expected_status) in cases {
            let error: EnvironmentHttpCommonError =
                serde_json::from_value(input.clone()).expect("decode common error");
            assert_eq!(error.status_code(), expected_status, "case {input}");
            checked += 1;
        }
        assert_eq!(checked, 7);
    }

    #[test]
    fn common_error_rejects_unknown_tag() {
        let input = serde_json::json!({
            "_tag": "EnvironmentSomethingElseError",
            "code": "nope",
            "traceId": "trace-1"
        });
        assert!(
            serde_json::from_value::<EnvironmentHttpCommonError>(input.clone()).is_err(),
            "case {input}"
        );
    }

    #[test]
    fn generic_error_status_codes() {
        let cases: Vec<(&str, u16)> = vec![
            ("EnvironmentHttpBadRequestError", 400),
            ("EnvironmentHttpUnauthorizedError", 401),
            ("EnvironmentHttpForbiddenError", 403),
            ("EnvironmentHttpConflictError", 409),
            ("EnvironmentHttpInternalServerError", 500),
        ];
        let mut checked = 0;
        for (tag, expected_status) in cases {
            let input = serde_json::json!({"_tag": tag, "message": "boom"});
            let error: EnvironmentHttpGenericError =
                serde_json::from_value(input.clone()).expect("decode generic error");
            assert_eq!(error.status_code(), expected_status, "case {input}");
            checked += 1;
        }
        assert_eq!(checked, 5);
    }

    #[test]
    fn readiness_constants_match_ts() {
        assert_eq!(
            DESKTOP_READINESS_PROOF_PATH,
            "/.well-known/t3/desktop-readiness"
        );
        assert_eq!(DESKTOP_READINESS_CHALLENGE_PARAM, "challenge");
        assert_eq!(DESKTOP_READINESS_CHALLENGE_MAX_LENGTH, 128);
    }

    #[test]
    fn readiness_status_matches_utf16_rule() {
        assert_eq!(desktop_readiness_status(false, Some("abc")), 404);
        assert_eq!(desktop_readiness_status(true, None), 404);
        assert_eq!(desktop_readiness_status(true, Some("")), 404);
        assert_eq!(desktop_readiness_status(true, Some("abc")), 200);
        let max = "x".repeat(DESKTOP_READINESS_CHALLENGE_MAX_LENGTH);
        assert_eq!(desktop_readiness_status(true, Some(&max)), 200);
        let over = "x".repeat(DESKTOP_READINESS_CHALLENGE_MAX_LENGTH + 1);
        assert_eq!(desktop_readiness_status(true, Some(&over)), 404);
        let emoji_max = "😀".repeat(DESKTOP_READINESS_CHALLENGE_MAX_LENGTH / 2);
        assert_eq!(desktop_readiness_status(true, Some(&emoji_max)), 200);
        let emoji_over = format!("{emoji_max}x");
        assert_eq!(desktop_readiness_status(true, Some(&emoji_over)), 404);
    }
}
