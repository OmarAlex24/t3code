//! The `opencode` driver family: the OpenCode HTTP REST + SSE protocol (`packages/provider-opencode`).
//!
//! SCAFFOLD: the public API below is frozen by the coordinator; the lane fills in the body.

use tokio::sync::{mpsc, watch};

use crate::drivers::ApprovalBroker;
use crate::traits::{ProviderDriver, ProviderError, ProviderRuntimeEvent, ProviderTurnRequest};

/// How to launch and talk to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeDriverConfig {
    /// The executable to spawn.
    pub program: String,
    /// Extra arguments, before the ones the driver adds.
    pub args: Vec<String>,
    /// Extra environment variables for the child.
    pub env: Vec<(String, String)>,
}

impl Default for OpenCodeDriverConfig {
    fn default() -> Self {
        Self {
            program: "opencode".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
        }
    }
}

/// The driver.
#[derive(Debug, Clone)]
pub struct OpenCodeDriver {
    config: OpenCodeDriverConfig,
    approvals: ApprovalBroker,
}

impl OpenCodeDriver {
    /// A driver that launches per `config` and routes approval requests through `approvals`.
    #[must_use]
    pub fn new(config: OpenCodeDriverConfig, approvals: ApprovalBroker) -> Self {
        Self { config, approvals }
    }

    /// The launch config.
    #[must_use]
    pub fn config(&self) -> &OpenCodeDriverConfig {
        &self.config
    }

    /// The approval broker the driver registers permission requests with.
    #[must_use]
    pub fn approvals(&self) -> &ApprovalBroker {
        &self.approvals
    }
}

impl ProviderDriver for OpenCodeDriver {
    fn kind(&self) -> &'static str {
        "opencode"
    }

    async fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> Result<(), ProviderError> {
        let _ = (request, events, interrupt);
        Err(ProviderError::Transport(
            "opencode driver is not implemented yet".to_owned(),
        ))
    }
}
