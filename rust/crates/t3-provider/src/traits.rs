//! The driver-neutral provider runtime surface: what a turn asks for, what a running turn
//! reports, and where its committed events go. Mirrors `ProviderAdapter.ts` /
//! `ProviderOrchestrationAdapterInfrastructure.ts` at the boundary the EffectWorker sees.

use std::future::Future;

use serde_json::{Map, Value};
use tokio::sync::{mpsc, watch};

/// Failures of a provider turn, session or transport.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum ProviderError {
    /// The effect request or the thread projection lacks a field the turn needs.
    #[error("Provider turn request is invalid: {0}")]
    InvalidRequest(String),
    /// No driver serves the requested provider instance.
    #[error("Provider instance {0} is not available")]
    UnknownInstance(String),
    /// An interrupt found no running turn (the EffectWorker treats this text as non-retryable).
    #[error("Provider turn is not active")]
    TurnNotActive,
    /// The driver's process or transport failed.
    #[error("Provider transport failed: {0}")]
    Transport(String),
    /// The runtime event sink refused a commit.
    #[error("Provider events could not be committed: {0}")]
    Commit(String),
}

/// One `provider-turn.start` the EffectWorker hands a driver.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderTurnRequest {
    /// The app thread id.
    pub thread_id: String,
    /// The run the turn belongs to.
    pub run_id: String,
    /// The provider instance id, for example `devReplay`.
    pub provider_instance_id: String,
    /// The driver kind, for example `acpRegistry`.
    pub driver: String,
    /// The workspace the turn runs in, when the thread has one.
    pub cwd: Option<String>,
    /// The user message text that started the run.
    pub input_text: String,
    /// The selected model, when the thread carries one.
    pub model: Option<String>,
    /// The thread projection the turn was planned from (`load_thread_projection`).
    pub projection: Map<String, Value>,
    /// The provider-native session or thread id to resume, when the thread already has one.
    pub resume: Option<String>,
}

/// What a running turn reports, before it becomes OrchestrationV2 domain events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderRuntimeEvent {
    /// The provider session is ready; `native_thread_id` is the provider's own thread handle.
    SessionReady {
        /// The provider-native thread or session id.
        native_thread_id: String,
    },
    /// The provider accepted the turn.
    TurnStarted {
        /// The provider-native turn id.
        native_turn_id: String,
    },
    /// A chunk of assistant text for the item `item_key`.
    AssistantDelta {
        /// Stable per-turn key of the assistant message item.
        item_key: String,
        /// The text chunk.
        text: String,
    },
    /// The assistant message item finished.
    AssistantCompleted {
        /// Stable per-turn key of the assistant message item.
        item_key: String,
    },
    /// A tool call started.
    ToolCallStarted {
        /// Stable per-turn key of the tool item.
        item_key: String,
        /// The tool title shown in the timeline.
        title: String,
        /// The tool input, as the provider reported it.
        input: Value,
        /// The ACP tool kind (`execute`, `edit`, `delete`, `move`, `read`, `search`, `fetch`,
        /// `think`, `other`) when the driver knows one; `None` projects a `dynamic_tool`.
        kind: Option<String>,
    },
    /// A tool call finished.
    ToolCallCompleted {
        /// Stable per-turn key of the tool item.
        item_key: String,
        /// The tool output, as the provider reported it.
        output: Value,
        /// False when the tool failed.
        success: bool,
    },
    /// A chunk of reasoning ("thinking") text for the item `item_key`.
    ReasoningDelta {
        /// Stable per-turn key of the reasoning item.
        item_key: String,
        /// The text chunk.
        text: String,
    },
    /// The provider's plan for the turn changed; `entries` is the provider's plan list.
    PlanUpdated {
        /// The plan entries as the provider reported them.
        entries: Value,
    },
    /// Token usage the provider reported for the turn so far.
    TokenUsage {
        /// The usage object as the provider reported it (input, output, cached, total, ...).
        usage: Value,
    },
    /// The provider asks the user to approve an action; resolve it through the turn's
    /// [`crate::drivers::ApprovalBroker`] with the same `request_id`.
    ApprovalRequested {
        /// The broker key the reply must name.
        request_id: String,
        /// What is being approved, for example `command`, `file-change` or `permission`.
        kind: String,
        /// A short title for the approval prompt.
        title: String,
        /// The provider's request details.
        detail: Value,
    },
    /// An approval was answered (or cancelled by an interrupt).
    ApprovalResolved {
        /// The broker key of the request.
        request_id: String,
        /// The decision that was sent to the provider.
        decision: crate::drivers::ApprovalDecision,
    },
    /// The turn ended normally.
    TurnCompleted {
        /// The provider's stop reason, for example `end_turn`.
        stop_reason: String,
    },
    /// The turn stopped because the client interrupted it.
    TurnInterrupted,
    /// The turn failed.
    TurnFailed {
        /// The provider's failure text.
        message: String,
    },
}

/// A driver: runs one turn, streaming runtime events until a terminal event.
pub trait ProviderDriver: Send + Sync {
    /// The driver kind this value serves, for example `acpRegistry`.
    fn kind(&self) -> &str;

    /// Runs `request`, sending events to `events` in order and ending with exactly one of
    /// `TurnCompleted`, `TurnInterrupted` or `TurnFailed`. A `true` on `interrupt` asks the turn
    /// to stop cooperatively.
    fn run_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::UnboundedSender<ProviderRuntimeEvent>,
        interrupt: watch::Receiver<bool>,
    ) -> impl Future<Output = Result<(), ProviderError>> + Send;
}

/// Where provider-side domain events go: the server commits them through the EventSink under its
/// dispatch lock and publishes the thread's shell delta.
pub trait RuntimeEventSink: Send + Sync {
    /// Commits `events` (OrchestrationV2 `DomainEvent` wire JSON, no command receipt) for
    /// `thread_id`, then publishes the thread's shell delta.
    fn commit(
        &self,
        thread_id: &str,
        events: Vec<Value>,
    ) -> impl Future<Output = Result<(), ProviderError>> + Send;

    /// The turn of `thread_id` settled: the sink may start the next queued run.
    fn turn_settled(&self, _thread_id: &str) -> impl Future<Output = ()> + Send {
        std::future::ready(())
    }
}
