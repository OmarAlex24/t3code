//! Ported from `packages/contracts/src/environment.ts` (Wave 1B lane F1-05).

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::base::{GitRefName, PositiveInt, SafeInt, TrimmedNonEmptyString};
use crate::forward_compat::deserialize_bool_with_decoding_default;
use crate::forward_compat::{forward_compatible_optional, optional_key};
use crate::{EnvironmentId, ProjectId, ThreadId};

/// The orchestration protocol version this build speaks.
pub const ORCHESTRATION_PROTOCOL_VERSION: i64 = 2;

/// The orchestration protocol version as query text.
pub const ORCHESTRATION_PROTOCOL_VERSION_TEXT: &str = "2";

/// The query parameter carrying the protocol version.
pub const ORCHESTRATION_PROTOCOL_QUERY_PARAM: &str = "orchestrationProtocol";

/// The header carrying the protocol version.
pub const ORCHESTRATION_PROTOCOL_HEADER: &str = "x-t3-orchestration-protocol";

/// Wire shapes a client understands, comma-separated; a client that omits one gets the older shape.
pub const CLIENT_CAPABILITIES_QUERY_PARAM: &str = "clientCapabilities";

/// Secret fields may hold a secret provider reference instead of a string.
pub const SETTINGS_SECRET_REFERENCES_CAPABILITY: &str = "settingsSecretReferences";

/// Usage limit sources may be of kind "http", not only "cliproxy".
pub const HTTP_USAGE_LIMIT_SOURCES_CAPABILITY: &str = "httpUsageLimitSources";

/// The operating system an environment runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecutionEnvironmentPlatformOs {
    /// `darwin`
    #[serde(rename = "darwin")]
    Darwin,
    /// `linux`
    #[serde(rename = "linux")]
    Linux,
    /// `windows`
    #[serde(rename = "windows")]
    Windows,
    /// `unknown`
    #[serde(rename = "unknown")]
    Unknown,
}

/// The CPU architecture an environment runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecutionEnvironmentPlatformArch {
    /// `arm64`
    #[serde(rename = "arm64")]
    Arm64,
    /// `x64`
    #[serde(rename = "x64")]
    X64,
    /// `other`
    #[serde(rename = "other")]
    Other,
}

/// The kind of machine an environment runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EnvironmentMachineKind {
    /// `server`
    #[serde(rename = "server")]
    Server,
    /// `cloud`
    #[serde(rename = "cloud")]
    Cloud,
    /// `linux`
    #[serde(rename = "linux")]
    Linux,
    /// `desktop`
    #[serde(rename = "desktop")]
    Desktop,
    /// `laptop`
    #[serde(rename = "laptop")]
    Laptop,
    /// `mac-mini`
    #[serde(rename = "mac-mini")]
    MacMini,
    /// `mac-studio`
    #[serde(rename = "mac-studio")]
    MacStudio,
}

/// Where a thread's worktree runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThreadEnvMode {
    /// `local`
    #[serde(rename = "local")]
    Local,
    /// `worktree`
    #[serde(rename = "worktree")]
    Worktree,
}

/// How worktree creation initializes submodules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum WorktreeSubmodules {
    /// `recursive`
    #[serde(rename = "recursive")]
    Recursive,
    /// `top-level`
    #[serde(rename = "top-level")]
    TopLevel,
    /// `none`
    #[serde(rename = "none")]
    None,
}

/// How a server updates itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerSelfUpdateMethod {
    /// `boot-service`
    #[serde(rename = "boot-service")]
    BootService,
    /// `respawn`
    #[serde(rename = "respawn")]
    Respawn,
    /// `desktop-app`
    #[serde(rename = "desktop-app")]
    DesktopApp,
}

/// What a server can do to update itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerSelfUpdateCapability {
    /// `boot-service`
    #[serde(rename = "boot-service")]
    BootService,
    /// `respawn`
    #[serde(rename = "respawn")]
    Respawn,
    /// `desktop-managed`
    #[serde(rename = "desktop-managed")]
    DesktopManaged,
}

/// The platform an environment runs on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionEnvironmentPlatform {
    /// The operating system.
    pub os: ExecutionEnvironmentPlatformOs,
    /// The CPU architecture.
    pub arch: ExecutionEnvironmentPlatformArch,
    /// The machine kind; newer kinds decode as absent.
    #[serde(
        default,
        with = "forward_compatible_optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub machine: Option<EnvironmentMachineKind>,
}

/// The `kind` literal of the package-runner [`ServerInstallation`] member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerInstallationPackageRunnerKind {
    /// `npx`
    #[serde(rename = "npx")]
    Npx,
    /// `pnpm-dlx`
    #[serde(rename = "pnpm-dlx")]
    PnpmDlx,
    /// `bunx`
    #[serde(rename = "bunx")]
    Bunx,
}

/// The `kind` literal of the global npm [`ServerInstallation`] member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerInstallationNpmGlobalKind {
    /// `npm-global`
    #[serde(rename = "npm-global")]
    NpmGlobal,
}

/// The `kind` literal of the launcher [`ServerInstallation`] member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ServerInstallationLauncherKind {
    /// `t3-launcher`
    #[serde(rename = "t3-launcher")]
    T3Launcher,
}

/// Not trimmed: a path that differs from the installed one would update the wrong home.
fn deserialize_installed_path<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let raw = String::deserialize(deserializer)?;
    if raw.is_empty() {
        return Err(D::Error::custom("expected a non-empty string"));
    }
    Ok(raw)
}

/// How the server was installed; the members are discriminated by `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerInstallation {
    /// A package runner install.
    PackageRunner {
        /// Always one of `npx`, `pnpm-dlx` or `bunx`.
        kind: ServerInstallationPackageRunnerKind,
    },
    /// A global npm install.
    NpmGlobal {
        /// Always `npm-global`.
        kind: ServerInstallationNpmGlobalKind,
        /// The npm global prefix.
        prefix: TrimmedNonEmptyString,
    },
    /// A launcher (script, or a legacy symlink) into a downloaded runtime.
    Launcher {
        /// Always `t3-launcher`.
        kind: ServerInstallationLauncherKind,
        /// The launcher path.
        #[serde(deserialize_with = "deserialize_installed_path")]
        launcher: String,
        /// The runtime base directory.
        #[serde(rename = "baseDir", deserialize_with = "deserialize_installed_path")]
        base_dir: String,
    },
}

/// The upload limits a server advertises for file attachments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileAttachmentsCapability {
    /// The largest upload, in bytes; at least 1.
    pub max_upload_bytes: PositiveInt,
}

/// The capabilities an environment advertises to clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionEnvironmentCapabilities {
    /// Whether the server reports repository identity; defaults to `false`.
    #[serde(
        default = "crate::forward_compat::decoding_default_false",
        deserialize_with = "deserialize_bool_with_decoding_default"
    )]
    pub repository_identity: bool,
    /// Whether connection probing is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub connection_probe: Option<bool>,
    /// A DPoP session from a pairing link renews at /oauth/token.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub access_token_renewal: Option<bool>,
    /// Whether attachment uploads are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub attachment_uploads: Option<bool>,
    /// Whether questions can carry attachments.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub question_attachments: Option<bool>,
    /// The file attachment limits.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub file_attachments: Option<FileAttachmentsCapability>,
    /// Whether pull requests are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub pull_requests: Option<bool>,
    /// Whether pull request checks are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub pull_request_checks: Option<bool>,
    /// Whether issues are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub issues: Option<bool>,
    /// Whether side chats are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub side_chats: Option<bool>,
    /// Whether VCS branch status is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub vcs_branch_status: Option<bool>,
    /// Whether inline message context is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub inline_message_context: Option<bool>,
    /// Whether worktree bootstrap is required.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub required_worktree_bootstrap: Option<bool>,
    /// Whether thread settlement is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_settlement: Option<bool>,
    /// Whether thread auto-settlement is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_auto_settlement: Option<bool>,
    /// Whether storage cleanup is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub storage_cleanup: Option<bool>,
    /// Whether a storage cleanup run is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub storage_cleanup_run: Option<bool>,
    /// Whether database storage is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub database_storage: Option<bool>,
    /// Whether the OTLP endpoint check is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_endpoint_check: Option<bool>,
    /// Whether the secret source check is served.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub secret_source_check: Option<bool>,
    /// Whether project worktree cleanup is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_worktree_cleanup: Option<bool>,
    /// Whether settled worktree cleanup is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub settled_worktree_cleanup: Option<bool>,
    /// Whether a worktrees directory is configured.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub worktrees_directory: Option<bool>,
    /// Whether fast worktree checkout is honored.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub fast_worktree_checkout: Option<bool>,
    /// Whether the thread auto-settlement scope is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_auto_settlement_scope: Option<bool>,
    /// Whether thread restart continuation is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_restart_continuation: Option<bool>,
    /// Whether project settings overrides are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_settings_overrides: Option<bool>,
    /// Whether project provider instance overrides are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_provider_instance_overrides: Option<bool>,
    /// Whether thread snooze is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_snooze: Option<bool>,
    /// Whether `orchestration.forceStopThread` is served.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_force_stop: Option<bool>,
    /// Whether `hostPressureUpdated` is sent to config subscribers.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub host_pressure: Option<bool>,
    /// Whether environment themes are sent.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub environment_themes: Option<bool>,
    /// Whether usage limit sources are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_limit_sources: Option<bool>,
    /// Whether provider workspace snapshots on demand are honored.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_workspace_snapshots_on_demand: Option<bool>,
    /// Whether model catalog refresh is honored.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub model_catalog_refresh: Option<bool>,
    /// Whether usage price overrides are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_price_overrides: Option<bool>,
    /// Whether usage model aliases are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_model_aliases: Option<bool>,
    /// Whether thread pinning is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_pinning: Option<bool>,
    /// Whether thread pin reordering is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_pin_reorder: Option<bool>,
    /// Whether thread active reordering is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_active_reorder: Option<bool>,
    /// Whether the thread auto-settle opt-out is honored.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_auto_settle_opt_out: Option<bool>,
    /// Whether a project can be created from scratch.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_project_from_scratch: Option<bool>,
    /// Whether thread title regeneration is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_title_regeneration: Option<bool>,
    /// Whether thread visited tracking is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_visited_tracking: Option<bool>,
    /// Whether thread pull request linking is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_pull_request_linking: Option<bool>,
    /// Whether the server resolves command context.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_resolved_command_context: Option<bool>,
    /// Whether thread stop is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_stop: Option<bool>,
    /// Whether a discovered local server can be stopped.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub local_server_stop: Option<bool>,
    /// Whether the preview tunnel setting is honored.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub preview_tunnel_setting: Option<bool>,
    /// Whether thread pull requests are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_pull_requests: Option<bool>,
    /// Whether thread pull request watching is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_pull_request_watch: Option<bool>,
    /// Whether pull request stack actions are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub pull_request_stack_actions: Option<bool>,
    /// How the server updates itself.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_self_update: Option<ServerSelfUpdateCapability>,
    /// Whether the server answers `server.getNpmRelease` with its configured registry.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub npm_release_lookup: Option<bool>,
    /// How the server was installed; unknown members decode as absent.
    #[serde(
        default,
        with = "forward_compatible_optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_installation: Option<ServerInstallation>,
    /// Whether server self-update progress is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_self_update_progress: Option<bool>,
    /// Whether server update staging is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_update_staging: Option<bool>,
    /// Whether server update thread continuation is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_update_thread_continuation: Option<bool>,
    /// Whether agent activity publishing is honored.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub agent_activity_publishing: Option<bool>,
    /// Whether project clone tracking is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_clone_tracking: Option<bool>,
    /// Whether project organization is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_organization: Option<bool>,
    /// Whether thread workspace moves are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_workspace_moves: Option<bool>,
    /// Whether the server answers `projects.listIgnoredFiles`.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub ignored_file_listing: Option<bool>,
    /// Whether `projects.listIgnoredFiles` honors `query`.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub ignored_file_search: Option<bool>,
    /// Whether the environment icon is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub environment_icon: Option<bool>,
    /// Whether the desktop app can update.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub desktop_app_update: Option<bool>,
    /// Whether the desktop app switches update tracks.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub desktop_app_channel_switch: Option<bool>,
    /// Whether command output streaming is advertised.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub command_output_streaming: Option<bool>,
    /// Whether a server browser is available.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_browser: Option<bool>,
    /// Whether peer links are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub peer_links: Option<bool>,
    /// Whether the MCP mode limit header is honored.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub mcp_mode_limit_header: Option<bool>,
    /// Whether the link fence is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub link_fence: Option<bool>,
    /// Whether link thread streams are served.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub link_thread_stream: Option<bool>,
    /// Whether a link can ask for a one-time pairing credential.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub link_client_pairing: Option<bool>,
    /// Whether the same route mints a pairing code for a link.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub link_pairing_for_link: Option<bool>,
    /// Whether `t3_thread_import` is accepted.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_import: Option<bool>,
    /// Whether MCP approval codes are minted.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub mcp_approval_codes: Option<bool>,
    /// Whether peer link pairing codes are minted.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub peer_link_pairing_codes: Option<bool>,
    /// Whether MCP hosted approval is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub mcp_hosted_approval: Option<bool>,
    /// Whether the server answers `server.prepareTriage`.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub triage: Option<bool>,
    /// Whether one-time schedules are accepted.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub one_time_schedules: Option<bool>,
    /// Whether `freshContext` on sends is honored.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub fresh_context: Option<bool>,
    /// Whether scheduled task thread modes are saved and run.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub scheduled_task_thread_modes: Option<bool>,
    /// Whether voice transcription is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub voice_transcription: Option<bool>,
    /// Whether cloud voice transcription is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub cloud_voice_transcription: Option<bool>,
    /// Whether shell thread families are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub shell_thread_families: Option<bool>,
    /// Whether shell older settled threads are supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub shell_older_settled: Option<bool>,
    /// Whether the HTML preview theme is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub html_preview_theme: Option<bool>,
    /// Whether linked thread refreshes are published.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_thread_refreshes: Option<bool>,
    /// Whether the `agentFeedback` setting is honored.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub agent_feedback: Option<bool>,
    /// Whether the server answers `issues.linkedThreads`.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub issue_linked_threads: Option<bool>,
    /// Whether multiple accounts per issue tracker are kept.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub issue_tracker_accounts: Option<bool>,
}

/// The identity of the environment a resource belongs to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionEnvironmentDescriptor {
    /// The environment id.
    pub environment_id: EnvironmentId,
    /// The user-chosen environment label.
    pub label: TrimmedNonEmptyString,
    /// The platform the environment runs on.
    pub platform: ExecutionEnvironmentPlatform,
    /// The server version.
    pub server_version: TrimmedNonEmptyString,
    /// The orchestration protocol version; older servers omit it.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub orchestration_protocol_version: Option<SafeInt>,
    /// The highest migration this server's database holds; older servers omit it.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub database_migration: Option<SafeInt>,
    /// The capabilities the environment advertises.
    pub capabilities: ExecutionEnvironmentCapabilities,
}

/// How a repository's identity was located.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryIdentityLocator {
    /// Always `git-remote`.
    pub source: RepositoryIdentityLocatorSource,
    /// The git remote name.
    pub remote_name: GitRefName,
    /// The remote URL.
    pub remote_url: TrimmedNonEmptyString,
}

/// The `source` literal of [`RepositoryIdentityLocator`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RepositoryIdentityLocatorSource {
    /// `git-remote`
    #[serde(rename = "git-remote")]
    GitRemote,
}

/// Where a repository originated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryOrigin {
    /// The canonical key of the origin.
    pub canonical_key: TrimmedNonEmptyString,
    /// The remote URL.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote_url: Option<TrimmedNonEmptyString>,
    /// The display name.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub display_name: Option<TrimmedNonEmptyString>,
}

/// `SourceControlProviderKind` from `packages/contracts/src/sourceControl.ts`: a trimmed,
/// non-empty string of at most 64 UTF-16 units matching `^[a-z][a-z0-9-]*$`.
fn deserialize_source_control_provider<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let raw = String::deserialize(deserializer)?;
    let trimmed = crate::js::js_trim(&raw);
    if trimmed.is_empty() {
        return Err(D::Error::custom("expected a non-empty string"));
    }
    if crate::js::js_length(trimmed) > 64 {
        return Err(D::Error::custom("expected at most 64 characters"));
    }
    let bytes = trimmed.as_bytes();
    let valid = bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
    if !valid {
        return Err(D::Error::custom("expected a source control provider kind"));
    }
    Ok(trimmed.to_string())
}

/// The identity of a repository an environment works in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryIdentity {
    /// The canonical key of the repository.
    pub canonical_key: TrimmedNonEmptyString,
    /// How the identity was located.
    pub locator: RepositoryIdentityLocator,
    /// The web URL.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub web_url: Option<TrimmedNonEmptyString>,
    /// Work tree root, or the git dir for a bare repository.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub root_path: Option<TrimmedNonEmptyString>,
    /// The display name.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub display_name: Option<TrimmedNonEmptyString>,
    /// The source control provider kind.
    #[serde(
        default,
        deserialize_with = "deserialize_optional_source_control_provider",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider: Option<String>,
    /// The repository owner.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub owner: Option<TrimmedNonEmptyString>,
    /// The repository name.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<TrimmedNonEmptyString>,
    /// Where the repository originated.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub origin: Option<RepositoryOrigin>,
}

/// `Schema.optionalKey` over the validating [`deserialize_source_control_provider`].
fn deserialize_optional_source_control_provider<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Some(deserialize_source_control_provider(deserializer)?))
}

/// A project reference scoped to one environment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedProjectRef {
    /// The environment id.
    pub environment_id: EnvironmentId,
    /// The project id.
    pub project_id: ProjectId,
}

/// A thread reference scoped to one environment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopedThreadRef {
    /// The environment id.
    pub environment_id: EnvironmentId,
    /// The thread id.
    pub thread_id: ThreadId,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_migration_accepts_safe_integers_only() {
        fn descriptor(migration: &serde_json::Value) -> serde_json::Value {
            serde_json::json!({
                "environmentId": "env",
                "label": "L",
                "platform": {"os": "unknown", "arch": "other"},
                "serverVersion": "1",
                "databaseMigration": migration,
                "capabilities": {},
            })
        }
        let ok: ExecutionEnvironmentDescriptor =
            serde_json::from_value(descriptor(&serde_json::json!(9_007_199_254_740_991i64)))
                .unwrap();
        assert_eq!(
            ok.database_migration.map(SafeInt::get),
            Some(9_007_199_254_740_991i64)
        );
        assert!(
            serde_json::from_value::<ExecutionEnvironmentDescriptor>(descriptor(
                &serde_json::json!(9_007_199_254_740_992i64)
            ))
            .is_err()
        );
        assert!(
            serde_json::from_value::<ExecutionEnvironmentDescriptor>(descriptor(
                &serde_json::json!(1.5)
            ))
            .is_err()
        );
    }

    #[test]
    fn max_upload_bytes_rejects_zero_and_accepts_one() {
        fn capability(bytes: &serde_json::Value) -> FileAttachmentsCapability {
            serde_json::from_value(serde_json::json!({"maxUploadBytes": bytes})).unwrap()
        }
        let one = serde_json::from_value::<FileAttachmentsCapability>(
            serde_json::json!({"maxUploadBytes": 1}),
        );
        assert_eq!(one.unwrap().max_upload_bytes.get(), 1);
        let zero = serde_json::from_value::<FileAttachmentsCapability>(
            serde_json::json!({"maxUploadBytes": 0}),
        );
        assert!(zero.is_err());
        assert_eq!(capability(&serde_json::json!(1)).max_upload_bytes.get(), 1);
    }

    #[test]
    fn server_installation_members_discriminate_on_kind() {
        let install: ServerInstallation =
            serde_json::from_value(serde_json::json!({"kind": "npx", "prefix": "/x"})).unwrap();
        assert_eq!(
            serde_json::to_value(&install).unwrap(),
            serde_json::json!({"kind": "npx"})
        );
        let npm_global: ServerInstallation = serde_json::from_value(
            serde_json::json!({"kind": "npm-global", "prefix": " /usr/local "}),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&npm_global).unwrap(),
            serde_json::json!({"kind": "npm-global", "prefix": "/usr/local"})
        );
        assert!(
            serde_json::from_value::<ServerInstallation>(
                serde_json::json!({"kind": "npm-global", "prefix": " "})
            )
            .is_err()
        );
        assert!(
            serde_json::from_value::<ServerInstallation>(serde_json::json!({"kind": "brew"}))
                .is_err()
        );
    }

    #[test]
    fn source_control_provider_kind_validates_pattern_and_length() {
        assert_eq!(
            decode_provider("  github  ").as_deref(),
            Some("github"),
            "trimmed value is what serializes"
        );
        assert_eq!(decode_provider(&"a".repeat(64)), Some("a".repeat(64)));
        assert_eq!(decode_provider(&"a".repeat(65)), None);
        assert_eq!(decode_provider("Git-Hub"), None);
        assert_eq!(decode_provider("-github"), None);
        assert_eq!(decode_provider(""), None);
    }

    fn decode_provider(raw: &str) -> Option<String> {
        serde_json::from_value::<ProviderHolder>(serde_json::json!({
            "canonicalKey": "k",
            "locator": {"source": "git-remote", "remoteName": "origin", "remoteUrl": "u"},
            "provider": raw,
        }))
        .ok()
        .map(|holder: ProviderHolder| holder.provider.unwrap_or_default())
    }

    #[derive(Debug, Deserialize)]
    struct ProviderHolder {
        #[serde(deserialize_with = "deserialize_optional_source_control_provider")]
        provider: Option<String>,
    }
}
