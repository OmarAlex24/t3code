//! The `codex` driver family: the `codex app-server` JSON-RPC stdio protocol (`CodexProvider.ts`, `Drivers/CodexDriver.ts`).
//!
//! SCAFFOLD: the public API below is frozen by the coordinator; the lane fills in the body.

use tokio::sync::{mpsc, watch};

use crate::drivers::ApprovalBroker;
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// How to launch and talk to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexDriverConfig {
    /// The executable to spawn.
    pub program: String,
    /// Extra arguments, before the ones the driver adds.
    pub args: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
}

impl Default for CodexDriverConfig {
    fn default() -> Self {
        Self {
            program: "codex".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// The driver.
#[derive(Debug, Clone)]
pub struct CodexDriver {
    config: CodexDriverConfig,
    approvals: ApprovalBroker,
}

impl CodexDriver {
    /// A driver that launches per `config` and routes approval requests through `approvals`.
    #[must_use]
    pub fn new(config: CodexDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &CodexDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers permission requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }
}

impl ProviderDriver for CodexDriver {
    fn kind(&self) -> &'static str {
        "codex"
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let _ = (request, events, interrupt);
        Err(ProviderError::Transport(
            "codex driver is not implemented yet".to_owned(),
        ))
    }
}
