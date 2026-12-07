//! OrchestrationV2 snapshots (Wave 1B lane F1-06).

use serde::{Deserialize, Serialize};

pub use crate::base::NonEmptyString;

use crate::base::{NonNegativeInt, PositiveInt, TrimmedNonEmptyString};
use crate::datetime::DateTimeUtc;
use crate::ids::{
    CheckpointId, CheckpointRef, CheckpointScopeId, NodeId, ProjectId, RunId, ThreadId,
};

use super::projections::{
    OrchestrationProjectShell, OrchestrationV2AppThread, OrchestrationV2CheckpointStatus,
    OrchestrationV2ConversationMessage, OrchestrationV2ProviderTurn, OrchestrationV2Run,
    OrchestrationV2ThreadShell,
};
use super::turn_items::OrchestrationV2TurnItem;

/// `OrchestrationV2CheckpointFileSummary` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2CheckpointFileSummary {
    /// Exact, as git reports it: file names may start or end with whitespace.
    pub path: NonEmptyString,
    /// The file change kind.
    pub kind: TrimmedNonEmptyString,
    /// The number of added lines.
    pub additions: NonNegativeInt,
    /// The number of deleted lines.
    pub deletions: NonNegativeInt,
}

/// `OrchestrationV2Checkpoint` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2Checkpoint {
    /// The checkpoint id.
    pub id: CheckpointId,
    /// The thread that holds the checkpoint.
    pub thread_id: ThreadId,
    /// The checkpoint scope id.
    pub scope_id: CheckpointScopeId,
    /// The run that produced the checkpoint, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the checkpoint.
    pub node_id: NodeId,
    /// The parent checkpoint id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_checkpoint_id: Option<CheckpointId>,
    /// The ordinal within the scope.
    pub ordinal_within_scope: NonNegativeInt,
    /// The app run ordinal, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub app_run_ordinal: Option<PositiveInt>,
    /// The checkpoint ref.
    #[serde(rename = "ref")]
    pub ref_: CheckpointRef,
    /// The checkpoint status.
    pub status: OrchestrationV2CheckpointStatus,
    /// The checkpoint files.
    pub files: Vec<OrchestrationV2CheckpointFileSummary>,
    /// Sent only when the wire carries a prefix of `files`; the totals cover the full list.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub files_total: Option<serde_json::Map<String, serde_json::Value>>,
    /// The capture instant.
    pub captured_at: DateTimeUtc,
}

/// `OrchestrationV2OlderSettledCount` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2OlderSettledCount {
    /// The project that holds the settled threads.
    pub project_id: ProjectId,
    /// The number of older settled threads.
    pub count: NonNegativeInt,
}

/// `OrchestrationV2OlderSettledThreads` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2OlderSettledThreads {
    /// The cut instant.
    pub before: String,
    /// The snapshot's own sequence.
    pub as_of_sequence: NonNegativeInt,
    /// The per-project counts.
    pub counts: Vec<OrchestrationV2OlderSettledCount>,
}

/// `OrchestrationV2ThreadShellSnapshot` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ThreadShellSnapshot {
    /// The schema version.
    pub schema_version: PositiveInt,
    /// The snapshot sequence.
    pub snapshot_sequence: NonNegativeInt,
    /// The live thread shells.
    pub threads: Vec<OrchestrationV2ThreadShell>,
    /// The archived thread shells.
    pub archived_threads: Vec<OrchestrationV2ThreadShell>,
}

/// `OrchestrationV2ShellSnapshot` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ShellSnapshot {
    /// The schema version.
    pub schema_version: PositiveInt,
    /// The snapshot sequence.
    pub snapshot_sequence: NonNegativeInt,
    /// The live thread shells.
    pub threads: Vec<OrchestrationV2ThreadShell>,
    /// The archived thread shells.
    pub archived_threads: Vec<OrchestrationV2ThreadShell>,
    /// The project shells.
    pub projects: Vec<OrchestrationProjectShell>,
    /// The older-settled cut, when the snapshot leaves those threads out.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub older_settled: Option<OrchestrationV2OlderSettledThreads>,
}

/// `OrchestrationV2ThreadProjection` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ThreadProjection {
    /// The projected thread.
    pub thread: OrchestrationV2AppThread,
    /// The projected runs.
    pub runs: Vec<OrchestrationV2Run>,
    /// The projected run attempts.
    pub attempts: Vec<serde_json::Value>,
    /// The projected execution nodes.
    pub nodes: Vec<serde_json::Value>,
    /// The projected subagents.
    pub subagents: Vec<serde_json::Value>,
    /// The projected provider sessions.
    pub provider_sessions: Vec<serde_json::Value>,
    /// The projected provider threads.
    pub provider_threads: Vec<serde_json::Value>,
    /// The projected provider turns.
    pub provider_turns: Vec<OrchestrationV2ProviderTurn>,
    /// The projected runtime requests.
    pub runtime_requests: Vec<serde_json::Value>,
    /// The projected conversation messages.
    pub messages: Vec<OrchestrationV2ConversationMessage>,
    /// The projected plan artifacts.
    pub plans: Vec<serde_json::Value>,
    /// The projected turn items; unknown members are dropped on decode.
    #[serde(with = "crate::forward_compat::forward_compatible_union_array")]
    pub turn_items: Vec<OrchestrationV2TurnItem>,
    /// The projected checkpoint scopes.
    pub checkpoint_scopes: Vec<serde_json::Value>,
    /// The projected checkpoints.
    pub checkpoints: Vec<OrchestrationV2Checkpoint>,
    /// The projected context handoffs.
    pub context_handoffs: Vec<serde_json::Value>,
    /// The projected context transfers.
    pub context_transfers: Vec<serde_json::Value>,
    /// The projected visible turn items.
    pub visible_turn_items: Vec<serde_json::Value>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
}

/// `OrchestrationV2ThreadDetailSnapshot` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ThreadDetailSnapshot {
    /// The snapshot sequence.
    pub snapshot_sequence: NonNegativeInt,
    /// The projected thread detail.
    pub projection: OrchestrationV2ThreadProjection,
    /// With hasMoreHistory/cursor, this projection is a bounded window, not a complete timeline.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub history_cursor: Option<Option<TrimmedNonEmptyString>>,
    /// Whether more history exists past this window.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub has_more_history: Option<bool>,
    /// The latest local turn ordinal, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub latest_local_turn_ordinal: Option<Option<NonNegativeInt>>,
}
