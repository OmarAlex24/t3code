//! The `pi` driver family: the `pi` NDJSON/RPC subprocess protocol (`packages/provider-pi`).
//!
//! SCAFFOLD: the public API below is frozen by the coordinator; the lane fills in the body.

use tokio::sync::{mpsc, watch};

use crate::drivers::ApprovalBroker;
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// How to launch and talk to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PiDriverConfig {
    /// The executable to spawn.
    pub program: String,
    /// Extra arguments, before the ones the driver adds.
    pub args: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
}

impl Default for PiDriverConfig {
    fn default() -> Self {
        Self {
            program: "pi".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// The driver.
#[derive(Debug, Clone)]
pub struct PiDriver {
    config: PiDriverConfig,
    approvals: ApprovalBroker,
}

impl PiDriver {
    /// A driver that launches per `config` and routes approval requests through `approvals`.
    #[must_use]
    pub fn new(config: PiDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &PiDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers permission requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }
}

impl ProviderDriver for PiDriver {
    fn kind(&self) -> &'static str {
        "pi"
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let _ = (request, events, interrupt);
        Err(ProviderError::Transport(
            "pi driver is not implemented yet".to_owned(),
        ))
    }
}
