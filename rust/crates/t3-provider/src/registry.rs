//! Provider instances this server serves, keyed by instance id, and the driver each one runs.

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::sync::{mpsc, watch};

use crate::drivers::ApprovalBroker;
use crate::drivers::acp_driver::{AcpAgentKind, AcpDriver, AcpDriverConfig};
use crate::drivers::claude_driver::{ClaudeDriver, ClaudeDriverConfig};
use crate::drivers::codex_driver::{CodexDriver, CodexDriverConfig};
use crate::drivers::cursor_driver::CursorDriver;
use crate::drivers::grok_driver::GrokDriver;
use crate::drivers::muse_driver::{MuseDriver, MuseDriverConfig};
use crate::drivers::opencode_driver::{OpenCodeDriver, OpenCodeDriverConfig};
use crate::drivers::pi_driver::{PiDriver, PiDriverConfig};
use crate::replay::ReplayDriver;
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// The `Replay (dev)` instance id (`ProviderInstanceRegistryHydration.ts`).
pub const DEV_REPLAY_INSTANCE_ID: &str = "devReplay";

/// The driver kind TS gives the `Replay (dev)` instance.
pub const DEV_REPLAY_DRIVER: &str = "acpRegistry";

/// Built-in drivers with a default instance, whose id is the driver kind
/// (`defaultInstanceIdForDriver`, `BUILT_IN_DRIVERS`). `acpRegistry` has no default instance in
/// TS, and the retired `grok` kind only serves instances an older `settings.json` still names.
pub const DEFAULT_INSTANCE_DRIVERS: [&str; 9] = [
    "codex",
    "claudeAgent",
    "cursor",
    "fx",
    "opencode",
    "antigravity",
    "kiro",
    "pi",
    "muse",
];

/// The instance-id to driver-kind map the reducer's `ReducerContext::provider_drivers` reads:
/// `Replay (dev)` plus one default instance per built-in driver.
#[must_use]
pub fn provider_drivers() -> BTreeMap<String, String> {
    let mut drivers = BTreeMap::from([(
        DEV_REPLAY_INSTANCE_ID.to_owned(),
        DEV_REPLAY_DRIVER.to_owned(),
    )]);
    for kind in DEFAULT_INSTANCE_DRIVERS {
        drivers.insert(kind.to_owned(), kind.to_owned());
    }
    drivers
}

/// One concrete driver, so the bridge can run any instance through a single value.
#[derive(Debug, Clone)]
pub enum DriverHandle {
    /// `Replay (dev)`, in process.
    Replay(ReplayDriver),
    /// An ACP agent: antigravity, fx, kiro or an ACP registry agent.
    Acp(AcpDriver),
    /// The `pi` RPC subprocess.
    Pi(PiDriver),
    /// Claude Code's stream-json subprocess.
    Claude(ClaudeDriver),
    /// `codex app-server`.
    Codex(CodexDriver),
    /// The OpenCode HTTP server.
    OpenCode(OpenCodeDriver),
    /// The Grok Build SDK worker (`t3 __cursor-sdk-worker`).
    Cursor(CursorDriver),
    /// `muse serve` (MSP).
    Muse(MuseDriver),
    /// The retired `grok` kind, whose turns fail with the TS retirement message.
    Grok(GrokDriver),
}

impl DriverHandle {
    /// The driver serving `instance_id`, with the `Replay (dev)` chunk delay when given; `None`
    /// for an instance this server does not serve.
    #[must_use]
    pub fn for_instance(
        instance_id: &str,
        approvals: &ApprovalBroker,
        replay_chunk_delay: Option<Duration>,
    ) -> Option<Self> {
        let approvals = approvals.clone();
        let acp = |agent| {
            Self::Acp(AcpDriver::new(
                AcpDriverConfig {
                    agent,
                    ..AcpDriverConfig::default()
                },
                approvals.clone(),
            ))
        };
        Some(match instance_id {
            DEV_REPLAY_INSTANCE_ID => Self::Replay(match replay_chunk_delay {
                Some(delay) => ReplayDriver::new().with_chunk_delay(delay),
                None => ReplayDriver::new(),
            }),
            "codex" => Self::Codex(CodexDriver::new(CodexDriverConfig::default(), approvals)),
            "claudeAgent" => {
                Self::Claude(ClaudeDriver::new(ClaudeDriverConfig::default(), approvals))
            }
            "opencode" => Self::OpenCode(OpenCodeDriver::new(
                OpenCodeDriverConfig::default(),
                approvals,
            )),
            "pi" => Self::Pi(PiDriver::new(PiDriverConfig::default(), approvals)),
            "cursor" => Self::Cursor(CursorDriver::default()),
            "muse" => Self::Muse(MuseDriver::new(MuseDriverConfig::default(), approvals)),
            "grok" => Self::Grok(GrokDriver::new()),
            "antigravity" => acp(AcpAgentKind::Antigravity),
            "fx" => acp(AcpAgentKind::Fx),
            "kiro" => acp(AcpAgentKind::Kiro),
            _ => return None,
        })
    }
}

impl ProviderDriver for DriverHandle {
    fn kind(&self) -> &str {
        match self {
            Self::Replay(driver) => driver.kind(),
            Self::Acp(driver) => driver.kind(),
            Self::Pi(driver) => driver.kind(),
            Self::Claude(driver) => driver.kind(),
            Self::Codex(driver) => driver.kind(),
            Self::OpenCode(driver) => driver.kind(),
            Self::Cursor(driver) => driver.kind(),
            Self::Muse(driver) => driver.kind(),
            Self::Grok(driver) => driver.kind(),
        }
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        match self {
            Self::Replay(driver) => driver.run_turn(request, events, interrupt).await,
            Self::Acp(driver) => driver.run_turn(request, events, interrupt).await,
            Self::Pi(driver) => driver.run_turn(request, events, interrupt).await,
            Self::Claude(driver) => driver.run_turn(request, events, interrupt).await,
            Self::Codex(driver) => driver.run_turn(request, events, interrupt).await,
            Self::OpenCode(driver) => driver.run_turn(request, events, interrupt).await,
            Self::Cursor(driver) => driver.run_turn(request, events, interrupt).await,
            Self::Muse(driver) => driver.run_turn(request, events, interrupt).await,
            Self::Grok(driver) => driver.run_turn(request, events, interrupt).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_registered_instance_has_a_driver_of_its_kind() {
        let approvals = ApprovalBroker::new();
        for (instance, kind) in provider_drivers() {
            let driver = DriverHandle::for_instance(&instance, &approvals, None)
                .unwrap_or_else(|| panic!("instance {instance} has no driver"));
            assert_eq!(driver.kind(), kind, "instance {instance}");
        }
        let grok = DriverHandle::for_instance("grok", &approvals, None)
            .unwrap_or_else(|| panic!("the retired grok kind has no driver"));
        assert_eq!(grok.kind(), "grok");
        assert!(!provider_drivers().contains_key("grok"));
        assert!(DriverHandle::for_instance("acpRegistry", &approvals, None).is_none());
    }
}
