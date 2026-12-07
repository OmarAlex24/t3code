//! The `acpRegistry` driver family: the shared ACP turn protocol (`initialize` -> `session/new` or `session/load` -> `session/prompt`, `session/update` streaming, `session/request_permission`, `session/cancel`) over [`crate::acp::AcpConnection`], for the `antigravity`, `fx`, `kiro` and `acpRegistry` drivers.
//!
//! SCAFFOLD: the public API below is frozen by the coordinator; the lane fills in the body.

use tokio::sync::{mpsc, watch};

use crate::drivers::ApprovalBroker;
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// Which ACP agent family a config drives; each maps to its TS driver kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpAgentKind {
    /// `apps/server/src/provider/acp/AntigravityProtocol.ts`.
    Antigravity,
    /// `packages/provider-fx`.
    Fx,
    /// `packages/provider-kiro`.
    Kiro,
    /// `packages/provider-acp-registry` (also serves `Replay (dev)` over ACP).
    AcpRegistry,
}

impl AcpAgentKind {
    /// The TS `ProviderDriverKind` slug.
    #[must_use]
    pub fn driver_kind(self) -> &'static str {
        match self {
            Self::Antigravity => "antigravity",
            Self::Fx => "fx",
            Self::Kiro => "kiro",
            Self::AcpRegistry => "acpRegistry",
        }
    }
}
/// How to launch and talk to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpDriverConfig {
    /// The agent family.
    pub agent: AcpAgentKind,
    /// The executable to spawn.
    pub program: String,
    /// Extra arguments, before the ones the driver adds.
    pub args: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
}

impl Default for AcpDriverConfig {
    fn default() -> Self {
        Self {
            agent: AcpAgentKind::AcpRegistry,
            program: String::new(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// The driver.
#[derive(Debug, Clone)]
pub struct AcpDriver {
    config: AcpDriverConfig,
    approvals: ApprovalBroker,
}

impl AcpDriver {
    /// A driver that launches per `config` and routes approval requests through `approvals`.
    #[must_use]
    pub fn new(config: AcpDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &AcpDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers permission requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }
}

impl ProviderDriver for AcpDriver {
    fn kind(&self) -> &str {
        self.config.agent.driver_kind()
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let _ = (request, events, interrupt);
        Err(ProviderError::Transport(
            "acpRegistry driver is not implemented yet".to_owned(),
        ))
    }
}
