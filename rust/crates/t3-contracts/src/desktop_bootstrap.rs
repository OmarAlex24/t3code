//! Ported from `packages/contracts/src/desktopBootstrap.ts` (Wave 1B lane F1-05).

use serde::{Deserialize, Serialize};

use crate::base::{Port, PositiveInt, TrimmedNonEmptyString};
use crate::forward_compat::{optional_key, optional_nullable};

/// A supervisor must not restart a server refused by the state-directory owner.
pub const SERVER_EXIT_CODE_STATE_DIR_OWNED: i64 = 78;

/// A server the managed policy refused, so the desktop app blames the policy rather than the release.
pub const SERVER_EXIT_CODE_MANAGED_POLICY: i64 = 77;

/// Written to `<t3Home>/runtime` before update shutdown so the backend retains its managed tunnel.
pub const DESKTOP_UPDATE_RESTART_MARKER_FILE: &str = "desktop-update-restart";

/// The in-progress marker file name.
pub const DESKTOP_UPDATE_IN_PROGRESS_MARKER_FILE: &str = "desktop-update-in-progress";

/// How long the in-progress marker stays fresh, in milliseconds.
pub const DESKTOP_UPDATE_IN_PROGRESS_TTL_MS: i64 = 60_000;

/// How the desktop app hands its bootstrap stream to the backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DesktopBackendBootstrapDelivery {
    /// File descriptor 3.
    #[serde(rename = "fd3")]
    Fd3,
    /// Standard input.
    #[serde(rename = "stdin")]
    Stdin,
}

/// The bootstrap arguments the desktop app hands a backend it spawns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopBackendBootstrap {
    /// Always `desktop`.
    pub mode: DesktopBackendBootstrapMode,
    /// Whether the backend must not open a browser.
    pub no_browser: bool,
    /// The port the server listens on.
    pub port: Port,
    /// Omit in WSL to use the Linux home instead of the mapped Windows directory.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub t3_home: Option<Option<String>>,
    /// The address the server binds to.
    pub host: String,
    /// The bootstrap token the backend proves.
    pub desktop_bootstrap_token: String,
    /// Derives rotating tokens instead of trusting `desktopBootstrapToken` indefinitely.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub desktop_bootstrap_secret: Option<String>,
    /// Fresh per launch; a backend proves it holds this before it counts as ready.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub desktop_readiness_secret: Option<String>,
    /// Absent means the backend must hydrate PATH, as WSL and older desktops require.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub shell_environment_prepared: Option<bool>,
    /// Whether tailscale serve is enabled.
    pub tailscale_serve_enabled: bool,
    /// The tailscale serve port.
    pub tailscale_serve_port: Port,
    /// The OTLP traces endpoint.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_traces_url: Option<Option<String>>,
    /// The OTLP metrics endpoint.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_metrics_url: Option<Option<String>>,
    /// The OTLP logs endpoint.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_logs_url: Option<Option<String>>,
    /// The file descriptor for telemetry.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub desktop_telemetry_fd: Option<PositiveInt>,
    /// The control channel file descriptor for telemetry.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub desktop_telemetry_control_fd: Option<PositiveInt>,
    /// Whether the spawning desktop app can install updates when the server requests one.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub desktop_app_update: Option<bool>,
    /// The file descriptor for the browser.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub desktop_browser_fd: Option<PositiveInt>,
    /// The control channel file descriptor for the browser.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub desktop_browser_control_fd: Option<PositiveInt>,
    /// The resource monitor path.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub resource_monitor_path: Option<TrimmedNonEmptyString>,
}

/// The `mode` literal of [`DesktopBackendBootstrap`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DesktopBackendBootstrapMode {
    /// `desktop`
    #[serde(rename = "desktop")]
    Desktop,
}
