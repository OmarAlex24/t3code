//! The `claudeAgent` driver family: Claude Code's `--output-format stream-json --input-format stream-json` NDJSON protocol (`ClaudeProvider.ts`, `Drivers/ClaudeDriver.ts`).
//!
//! SCAFFOLD: the public API below is frozen by the coordinator; the lane fills in the body.

use tokio::sync::{mpsc, watch};

use crate::drivers::ApprovalBroker;
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// How to launch and talk to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeDriverConfig {
    /// The executable to spawn.
    pub program: String,
    /// Extra arguments, before the ones the driver adds.
    pub args: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
}

impl Default for ClaudeDriverConfig {
    fn default() -> Self {
        Self {
            program: "claude".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// The driver.
#[derive(Debug, Clone)]
pub struct ClaudeDriver {
    config: ClaudeDriverConfig,
    approvals: ApprovalBroker,
}

impl ClaudeDriver {
    /// A driver that launches per `config` and routes approval requests through `approvals`.
    #[must_use]
    pub fn new(config: ClaudeDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &ClaudeDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers permission requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }
}

impl ProviderDriver for ClaudeDriver {
    fn kind(&self) -> &'static str {
        "claudeAgent"
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let _ = (request, events, interrupt);
        Err(ProviderError::Transport(
            "claudeAgent driver is not implemented yet".to_owned(),
        ))
    }
}
