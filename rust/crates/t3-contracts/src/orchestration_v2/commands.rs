//! The 59 members of the `OrchestrationV2Command` union.

use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::base::{GitRefName, IsoDateTime, NonNegativeInt, PositiveInt, TrimmedNonEmptyString};
use crate::datetime::DateTimeUtc;
use crate::forward_compat::TaggedUnion;
use crate::ids::{
    CheckpointId, CheckpointScopeId, CommandId, GuestMessageId, MessageId, NodeId, ProjectId,
    ProviderSessionId, RunId, RuntimeRequestId, ScheduledTaskId, ThreadId,
};

use super::projections::{
    IssueTrackerKind, OrchestrationV2Actor, OrchestrationV2ApprovalDecision,
    OrchestrationV2CreationSource, OrchestrationV2DeliveryIntent, OrchestrationV2IdleCompaction,
    OrchestrationV2LiteralTrue, OrchestrationV2ProviderInteractionMode,
    OrchestrationV2PullRequestWatchUntil, OrchestrationV2RuntimeMode,
    OrchestrationV2ThreadIssueLinkSource, OrchestrationV2ThreadPullRequestLinkSource,
    OrchestrationV2UserReason, ThreadTag,
};

/// Declares a command's member tag and its `TaggedUnion` membership.
macro_rules! command_member {
    ($name:ident, $tag_enum:ident, $tag:literal) => {
        /// The member tag; only that literal decodes.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $tag_enum {
            /// The single member tag.
            #[serde(rename = $tag)]
            Tag,
        }

        impl TaggedUnion for $name {
            const TAG_KEY: &'static str = "type";

            fn is_known_tag(tag: &str) -> bool {
                tag == $tag
            }
        }
    };
}

/// The `phase` literal of `prepared-run.progress`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2PreparedRunPhase {
    /// The `worktree` literal.
    #[serde(rename = "worktree")]
    Worktree,
    /// The `setup` literal.
    #[serde(rename = "setup")]
    Setup,
}

/// The `completionWake` literal of delegated-task commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2CompletionWake {
    /// The `always` literal.
    #[serde(rename = "always")]
    Always,
    /// The `settled_only` literal.
    #[serde(rename = "settled_only")]
    SettledOnly,
}

/// The `thread.stop` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStopCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadStopCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The stop reason, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<String>,
    /// Whether to also stop delegated tasks.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub stop_delegated_tasks: Option<bool>,
}

command_member!(ThreadStopCommand, ThreadStopCommandTag, "thread.stop");

/// The `thread.create` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCreateCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadCreateCommandTag,
    /// The actor that created the thread.
    pub created_by: OrchestrationV2Actor,
    /// The surface that created the thread.
    pub creation_source: OrchestrationV2CreationSource,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The project that holds the thread.
    pub project_id: ProjectId,
    /// The thread title.
    pub title: TrimmedNonEmptyString,
    /// Set once someone renames the thread.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub title_renamed: Option<bool>,
    /// The requested model selection.
    pub model_selection: Map<String, Value>,
    /// The runtime mode.
    pub runtime_mode: OrchestrationV2RuntimeMode,
    /// The interaction mode.
    pub interaction_mode: OrchestrationV2ProviderInteractionMode,
    /// The git branch, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub branch: Option<GitRefName>,
    /// The worktree path, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub worktree_path: Option<TrimmedNonEmptyString>,
    /// Tool overrides, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_overrides: Option<Map<String, Value>>,
    /// The link origin, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub link_origin: Option<Map<String, Value>>,
    /// The delegated origin, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub delegated_from: Option<Map<String, Value>>,
    /// The workflow run origin, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow_run: Option<Map<String, Value>>,
    /// The imported native thread, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub imported_native_thread: Option<Map<String, Value>>,
    /// The initial message, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub initial_message: Option<Map<String, Value>>,
}

command_member!(ThreadCreateCommand, ThreadCreateCommandTag, "thread.create");

/// The `thread.archive` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadArchiveCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadArchiveCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
}

command_member!(
    ThreadArchiveCommand,
    ThreadArchiveCommandTag,
    "thread.archive"
);

/// The `thread.guest-share.close` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadGuestShareCloseCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadGuestShareCloseCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
}

command_member!(
    ThreadGuestShareCloseCommand,
    ThreadGuestShareCloseCommandTag,
    "thread.guest-share.close"
);

/// The `thread.guest-message.dismiss` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadGuestMessageDismissCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadGuestMessageDismissCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The guest message to dismiss.
    pub guest_message_id: GuestMessageId,
}

command_member!(
    ThreadGuestMessageDismissCommand,
    ThreadGuestMessageDismissCommandTag,
    "thread.guest-message.dismiss"
);

/// The `thread.unarchive` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUnarchiveCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadUnarchiveCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
}

command_member!(
    ThreadUnarchiveCommand,
    ThreadUnarchiveCommandTag,
    "thread.unarchive"
);

/// The `thread.delete` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDeleteCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadDeleteCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// Delete only an unused thread.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub only_if_unused: Option<bool>,
}

command_member!(ThreadDeleteCommand, ThreadDeleteCommandTag, "thread.delete");

/// The `thread.settle` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSettleCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadSettleCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The expected latest run, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_latest_run_id: Option<RunId>,
    /// The settled instant, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub settled_at: Option<DateTimeUtc>,
}

command_member!(ThreadSettleCommand, ThreadSettleCommandTag, "thread.settle");

/// The `thread.auto-settle` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadAutoSettleCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadAutoSettleCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The snapshot instant.
    pub snapshot_at: DateTimeUtc,
    /// The settled instant, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub settled_at: Option<DateTimeUtc>,
}

command_member!(
    ThreadAutoSettleCommand,
    ThreadAutoSettleCommandTag,
    "thread.auto-settle"
);

/// The `thread.unsettle` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUnsettleCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadUnsettleCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The reason the thread unsettles.
    pub reason: OrchestrationV2UserReason,
    /// The instant to restore, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub restore_unsettled_at: Option<Option<IsoDateTime>>,
}

command_member!(
    ThreadUnsettleCommand,
    ThreadUnsettleCommandTag,
    "thread.unsettle"
);

/// The `thread.snooze` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSnoozeCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadSnoozeCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The instant the snooze ends.
    pub snoozed_until: IsoDateTime,
}

command_member!(ThreadSnoozeCommand, ThreadSnoozeCommandTag, "thread.snooze");

/// The `thread.unsnooze` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUnsnoozeCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadUnsnoozeCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The reason the thread unsnoozes.
    pub reason: OrchestrationV2UserReason,
}

command_member!(
    ThreadUnsnoozeCommand,
    ThreadUnsnoozeCommandTag,
    "thread.unsnooze"
);

/// The `thread.auto-settle.set` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadAutoSettleSetCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadAutoSettleSetCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// Whether auto-settle is enabled.
    pub enabled: bool,
}

command_member!(
    ThreadAutoSettleSetCommand,
    ThreadAutoSettleSetCommandTag,
    "thread.auto-settle.set"
);

/// The `thread.pin` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPinCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadPinCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The pin order key, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub order_key: Option<TrimmedNonEmptyString>,
}

command_member!(ThreadPinCommand, ThreadPinCommandTag, "thread.pin");

/// The `thread.unpin` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUnpinCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadUnpinCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
}

command_member!(ThreadUnpinCommand, ThreadUnpinCommandTag, "thread.unpin");

/// The `thread.tag.set` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadTagSetCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadTagSetCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The tag to set.
    pub tag: ThreadTag,
    /// Whether the tag is set.
    pub tagged: bool,
}

command_member!(
    ThreadTagSetCommand,
    ThreadTagSetCommandTag,
    "thread.tag.set"
);

/// The `thread.tool-overrides.set` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadToolOverridesSetCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadToolOverridesSetCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The replacement tool overrides.
    pub tool_overrides: Map<String, Value>,
}

command_member!(
    ThreadToolOverridesSetCommand,
    ThreadToolOverridesSetCommandTag,
    "thread.tool-overrides.set"
);

/// The `thread.pin.reorder` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPinReorderCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadPinReorderCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The new pin order key.
    pub order_key: TrimmedNonEmptyString,
}

command_member!(
    ThreadPinReorderCommand,
    ThreadPinReorderCommandTag,
    "thread.pin.reorder"
);

/// The `thread.active.reorder` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadActiveReorderCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadActiveReorderCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The new active order key.
    pub order_key: TrimmedNonEmptyString,
}

command_member!(
    ThreadActiveReorderCommand,
    ThreadActiveReorderCommandTag,
    "thread.active.reorder"
);

/// The `thread.visit` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadVisitCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadVisitCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The visit instant.
    pub visited_at: IsoDateTime,
    /// Whether the thread was opened.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub opened: Option<bool>,
    /// The search query, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub search_query: Option<String>,
}

command_member!(ThreadVisitCommand, ThreadVisitCommandTag, "thread.visit");

/// The `thread.mark-unread` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMarkUnreadCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadMarkUnreadCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
}

command_member!(
    ThreadMarkUnreadCommand,
    ThreadMarkUnreadCommandTag,
    "thread.mark-unread"
);

/// The `thread.metadata.update` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMetadataUpdateCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadMetadataUpdateCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The new title, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<TrimmedNonEmptyString>,
    /// Regenerate the title.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub regenerate_title: Option<bool>,
    /// The new branch, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub branch: Option<Option<GitRefName>>,
    /// The new worktree path, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub worktree_path: Option<Option<TrimmedNonEmptyString>>,
    /// The expected worktree path, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_worktree_path: Option<Option<TrimmedNonEmptyString>>,
    /// The expected branch, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_branch: Option<Option<GitRefName>>,
    /// The queued continuation, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub continuation: Option<Map<String, Value>>,
    /// Require an empty thread.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_empty: Option<bool>,
    /// The limit recovery update, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit_recovery: Option<Option<Map<String, Value>>>,
    /// The linked pull request, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_pull_request: Option<Option<Map<String, Value>>>,
}

command_member!(
    ThreadMetadataUpdateCommand,
    ThreadMetadataUpdateCommandTag,
    "thread.metadata.update"
);

/// The `thread.pull-request.link` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPullRequestLinkCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadPullRequestLinkCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The pull request host.
    pub host: TrimmedNonEmptyString,
    /// The repository name.
    pub repository: TrimmedNonEmptyString,
    /// The pull request number.
    pub number: PositiveInt,
    /// The pull request URL.
    pub url: TrimmedNonEmptyString,
    /// The link source.
    pub source: OrchestrationV2ThreadPullRequestLinkSource,
    /// The repository web URL, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub repository_web_url: Option<TrimmedNonEmptyString>,
}

command_member!(
    ThreadPullRequestLinkCommand,
    ThreadPullRequestLinkCommandTag,
    "thread.pull-request.link"
);

/// The `thread.pull-request.unlink` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPullRequestUnlinkCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadPullRequestUnlinkCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The pull request host.
    pub host: TrimmedNonEmptyString,
    /// The repository name.
    pub repository: TrimmedNonEmptyString,
    /// The pull request number.
    pub number: PositiveInt,
}

command_member!(
    ThreadPullRequestUnlinkCommand,
    ThreadPullRequestUnlinkCommandTag,
    "thread.pull-request.unlink"
);

/// The `thread.pull-request-link.sync` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPullRequestLinkSyncCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadPullRequestLinkSyncCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The pull request host.
    pub host: TrimmedNonEmptyString,
    /// The repository name.
    pub repository: TrimmedNonEmptyString,
    /// The pull request number.
    pub number: PositiveInt,
    /// The host URL, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<TrimmedNonEmptyString>,
    /// The pull request snapshot.
    pub snapshot: Map<String, Value>,
    /// The stack snapshot, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub stack: Option<Map<String, Value>>,
}

command_member!(
    ThreadPullRequestLinkSyncCommand,
    ThreadPullRequestLinkSyncCommandTag,
    "thread.pull-request-link.sync"
);

/// The `thread.issue.link` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadIssueLinkCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadIssueLinkCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The issue tracker.
    pub tracker: IssueTrackerKind,
    /// The tracker host.
    pub host: TrimmedNonEmptyString,
    /// The tracker scope.
    pub scope: TrimmedNonEmptyString,
    /// The issue key.
    pub key: TrimmedNonEmptyString,
    /// The project that holds the thread.
    pub project_id: ProjectId,
    /// The issue URL.
    pub url: TrimmedNonEmptyString,
    /// The issue display key.
    pub display_key: TrimmedNonEmptyString,
    /// The issue title.
    pub title: TrimmedNonEmptyString,
    /// The link source.
    pub source: OrchestrationV2ThreadIssueLinkSource,
}

command_member!(
    ThreadIssueLinkCommand,
    ThreadIssueLinkCommandTag,
    "thread.issue.link"
);

/// The `thread.issue.unlink` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadIssueUnlinkCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadIssueUnlinkCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The issue tracker.
    pub tracker: IssueTrackerKind,
    /// The tracker host.
    pub host: TrimmedNonEmptyString,
    /// The tracker scope.
    pub scope: TrimmedNonEmptyString,
    /// The issue key.
    pub key: TrimmedNonEmptyString,
}

command_member!(
    ThreadIssueUnlinkCommand,
    ThreadIssueUnlinkCommandTag,
    "thread.issue.unlink"
);

/// The `thread.pull-request.watch` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPullRequestWatchCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadPullRequestWatchCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The pull request host.
    pub host: TrimmedNonEmptyString,
    /// The repository name.
    pub repository: TrimmedNonEmptyString,
    /// The pull request number.
    pub number: PositiveInt,
    /// Whether to watch.
    pub watching: bool,
    /// The watch horizon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub until: Option<OrchestrationV2PullRequestWatchUntil>,
    /// Whether checks were pending.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub checks_pending: Option<bool>,
    /// The expected ended watch, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_ended_watch: Option<Option<IsoDateTime>>,
    /// The watch link, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub link: Option<Map<String, Value>>,
}

command_member!(
    ThreadPullRequestWatchCommand,
    ThreadPullRequestWatchCommandTag,
    "thread.pull-request.watch"
);

/// The `thread.pull-request.sync` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPullRequestSyncCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadPullRequestSyncCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The project that holds the thread.
    pub project_id: ProjectId,
    /// The snapshot sequence.
    pub snapshot_sequence: NonNegativeInt,
    /// The expected sync state.
    pub expected: Map<String, Value>,
    /// The branch pull request, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub branch_pull_request: Option<Map<String, Value>>,
    /// The linked pull request, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_pull_request: Option<Map<String, Value>>,
}

command_member!(
    ThreadPullRequestSyncCommand,
    ThreadPullRequestSyncCommandTag,
    "thread.pull-request.sync"
);

/// The `thread.title.regeneration.complete` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadTitleRegenerationCompleteCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadTitleRegenerationCompleteCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The regeneration request id.
    pub request_id: CommandId,
    /// The regenerated title, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<TrimmedNonEmptyString>,
    /// The regeneration outcome, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub outcome: Option<Map<String, Value>>,
}

command_member!(
    ThreadTitleRegenerationCompleteCommand,
    ThreadTitleRegenerationCompleteCommandTag,
    "thread.title.regeneration.complete"
);

/// The `thread.runtime-mode.set` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRuntimeModeSetCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadRuntimeModeSetCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The runtime mode.
    pub runtime_mode: OrchestrationV2RuntimeMode,
}

command_member!(
    ThreadRuntimeModeSetCommand,
    ThreadRuntimeModeSetCommandTag,
    "thread.runtime-mode.set"
);

/// The `thread.interaction-mode.set` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadInteractionModeSetCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadInteractionModeSetCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The interaction mode.
    pub interaction_mode: OrchestrationV2ProviderInteractionMode,
}

command_member!(
    ThreadInteractionModeSetCommand,
    ThreadInteractionModeSetCommandTag,
    "thread.interaction-mode.set"
);

/// The `thread.model-selection.set` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadModelSelectionSetCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadModelSelectionSetCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The requested model selection.
    pub model_selection: Map<String, Value>,
}

command_member!(
    ThreadModelSelectionSetCommand,
    ThreadModelSelectionSetCommandTag,
    "thread.model-selection.set"
);

/// The `provider-session.detach` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSessionDetachCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ProviderSessionDetachCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The provider session to detach.
    pub provider_session_id: ProviderSessionId,
    /// The detach reason, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<String>,
}

command_member!(
    ProviderSessionDetachCommand,
    ProviderSessionDetachCommandTag,
    "provider-session.detach"
);

/// The `message.dispatch` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageDispatchCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: MessageDispatchCommandTag,
    /// The notification payload, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub notification: Option<Map<String, Value>>,
    /// The guest message to send, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub guest_message_id: Option<GuestMessageId>,
    /// The actor that created the message.
    pub created_by: OrchestrationV2Actor,
    /// The surface that created the message.
    pub creation_source: OrchestrationV2CreationSource,
    /// The scheduled task, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub scheduled_task_id: Option<ScheduledTaskId>,
    /// The sender thread, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub sender_thread_id: Option<ThreadId>,
    /// The linked sender, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_sender: Option<Map<String, Value>>,
    /// The idle compaction, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub idle_compaction: Option<OrchestrationV2IdleCompaction>,
    /// Start a fresh provider session.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub fresh_context: Option<bool>,
    /// The output schema, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_schema: Option<Map<String, Value>>,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The message id.
    pub message_id: MessageId,
    /// The message text.
    pub text: String,
    /// The message context, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub context: Option<Map<String, Value>>,
    /// The message attachments.
    pub attachments: Vec<Value>,
    /// The title seed, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub title_seed: Option<TrimmedNonEmptyString>,
    /// The requested model selection, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub model_selection: Option<Map<String, Value>>,
    /// The source plan reference, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_plan_ref: Option<Map<String, Value>>,
    /// The run this restart continues, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub restart_continuation_of_run_id: Option<RunId>,
    /// The usage-limit continuation run, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_limit_continuation_of_run_id: Option<RunId>,
    /// The manual continuation run, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub manual_continuation_of_run_id: Option<RunId>,
    /// The run this steer follows up, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub steer_follow_up_of_run_id: Option<RunId>,
    /// The ordinal this steer follows up, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub steer_follow_up_after_run_ordinal: Option<NonNegativeInt>,
    /// The usage-limit recovery request, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_limit_recovery_request_id: Option<CommandId>,
    /// The delivery intent, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub delivery_intent: Option<OrchestrationV2DeliveryIntent>,
    /// Explicit queueing, when set.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub explicit_queue: Option<OrchestrationV2LiteralTrue>,
    /// The delegated completion, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub delegated_completion: Option<Map<String, Value>>,
    /// The dispatch mode.
    pub dispatch_mode: Map<String, Value>,
}

command_member!(
    MessageDispatchCommand,
    MessageDispatchCommandTag,
    "message.dispatch"
);

/// The `prepared-run.release` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedRunReleaseCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: PreparedRunReleaseCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The run this command targets.
    pub run_id: RunId,
}

command_member!(
    PreparedRunReleaseCommand,
    PreparedRunReleaseCommandTag,
    "prepared-run.release"
);

/// The `notification.delivery.accept` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationDeliveryAcceptCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: NotificationDeliveryAcceptCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The accepted message.
    pub message_id: MessageId,
}

command_member!(
    NotificationDeliveryAcceptCommand,
    NotificationDeliveryAcceptCommandTag,
    "notification.delivery.accept"
);

/// The `prepared-run.progress` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedRunProgressCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: PreparedRunProgressCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The run this command targets.
    pub run_id: RunId,
    /// The preparation phase.
    pub phase: OrchestrationV2PreparedRunPhase,
}

command_member!(
    PreparedRunProgressCommand,
    PreparedRunProgressCommandTag,
    "prepared-run.progress"
);

/// The `prepared-run.fail` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedRunFailCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: PreparedRunFailCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The run this command targets.
    pub run_id: RunId,
    /// The failure payload.
    pub failure: Map<String, Value>,
}

command_member!(
    PreparedRunFailCommand,
    PreparedRunFailCommandTag,
    "prepared-run.fail"
);

/// The `prepared-run.retry` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedRunRetryCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: PreparedRunRetryCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The run this command targets.
    pub run_id: RunId,
}

command_member!(
    PreparedRunRetryCommand,
    PreparedRunRetryCommandTag,
    "prepared-run.retry"
);

/// The `subagent.stop` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentStopCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: SubagentStopCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The run this command targets.
    pub run_id: RunId,
    /// The subagent node to stop.
    pub subagent_id: NodeId,
}

command_member!(SubagentStopCommand, SubagentStopCommandTag, "subagent.stop");

/// The `run.interrupt` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInterruptCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: RunInterruptCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The run this command targets.
    pub run_id: RunId,
    /// The interrupt reason, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<String>,
    /// Hold the queue while interrupting.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub hold_queue: Option<bool>,
}

command_member!(RunInterruptCommand, RunInterruptCommandTag, "run.interrupt");

/// The `queued-message.promote-to-steer` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessagePromoteToSteerCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: QueuedMessagePromoteToSteerCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The queued run to promote.
    pub queued_run_id: RunId,
    /// The run to steer onto.
    pub target_run_id: RunId,
}

command_member!(
    QueuedMessagePromoteToSteerCommand,
    QueuedMessagePromoteToSteerCommandTag,
    "queued-message.promote-to-steer"
);

/// The `queue.resume` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueResumeCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: QueueResumeCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
}

command_member!(QueueResumeCommand, QueueResumeCommandTag, "queue.resume");

/// The `queued-run.start` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRunStartCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: QueuedRunStartCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The run this command targets.
    pub run_id: RunId,
}

command_member!(
    QueuedRunStartCommand,
    QueuedRunStartCommandTag,
    "queued-run.start"
);

/// The `queued-run.reorder` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRunReorderCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: QueuedRunReorderCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The run this command targets.
    pub run_id: RunId,
    /// The run to move before, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub before_run_id: Option<RunId>,
}

command_member!(
    QueuedRunReorderCommand,
    QueuedRunReorderCommandTag,
    "queued-run.reorder"
);

/// The `queued-run.cancel` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRunCancelCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: QueuedRunCancelCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The run this command targets.
    pub run_id: RunId,
}

command_member!(
    QueuedRunCancelCommand,
    QueuedRunCancelCommandTag,
    "queued-run.cancel"
);

/// The `queued-run.edit` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedRunEditCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: QueuedRunEditCommandTag,
    /// The requested model selection, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub model_selection: Option<Map<String, Value>>,
    /// The message context, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub context: Option<Map<String, Value>>,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The run this command targets.
    pub run_id: RunId,
    /// The replacement text.
    pub text: String,
    /// The replacement attachments, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub attachments: Option<Vec<Value>>,
}

command_member!(
    QueuedRunEditCommand,
    QueuedRunEditCommandTag,
    "queued-run.edit"
);

/// The `runtime-request.respond` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeRequestRespondCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: RuntimeRequestRespondCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The request to answer.
    pub request_id: RuntimeRequestId,
    /// The approval decision, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub decision: Option<OrchestrationV2ApprovalDecision>,
    /// The feedback text, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub feedback: Option<String>,
    /// The answers, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub answers: Option<Map<String, Value>>,
    /// The attachments by question, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub attachments_by_question_id: Option<Map<String, Value>>,
}

command_member!(
    RuntimeRequestRespondCommand,
    RuntimeRequestRespondCommandTag,
    "runtime-request.respond"
);

/// The `thread.user-input.dismiss` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUserInputDismissCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadUserInputDismissCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The request to dismiss.
    pub request_id: RuntimeRequestId,
}

command_member!(
    ThreadUserInputDismissCommand,
    ThreadUserInputDismissCommandTag,
    "thread.user-input.dismiss"
);

/// The `checkpoint.rollback` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointRollbackCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: CheckpointRollbackCommandTag,
    /// Restore files too.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub restore_files: Option<bool>,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The checkpoint scope.
    pub scope_id: CheckpointScopeId,
    /// The checkpoint to roll back to.
    pub checkpoint_id: CheckpointId,
}

command_member!(
    CheckpointRollbackCommand,
    CheckpointRollbackCommandTag,
    "checkpoint.rollback"
);

/// The `thread.fork` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadForkCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadForkCommandTag,
    /// The actor that forked the thread.
    pub created_by: OrchestrationV2Actor,
    /// The surface that forked the thread.
    pub creation_source: OrchestrationV2CreationSource,
    /// The command id.
    pub command_id: CommandId,
    /// The thread to fork from.
    pub source_thread_id: ThreadId,
    /// The thread to fork into.
    pub target_thread_id: ThreadId,
    /// The fork source point.
    pub source_point: Map<String, Value>,
    /// The fork title, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<TrimmedNonEmptyString>,
    /// Whether the fork is a side chat.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub side_chat: Option<bool>,
    /// The fork instant, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_at: Option<DateTimeUtc>,
}

command_member!(ThreadForkCommand, ThreadForkCommandTag, "thread.fork");

/// The `thread.merge_back` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadMergeBackCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadMergeBackCommandTag,
    /// The actor that merged back.
    pub created_by: OrchestrationV2Actor,
    /// The surface that merged back.
    pub creation_source: OrchestrationV2CreationSource,
    /// The command id.
    pub command_id: CommandId,
    /// The thread to merge from.
    pub source_thread_id: ThreadId,
    /// The thread to merge into.
    pub target_thread_id: ThreadId,
    /// The fork source point.
    pub source_point: Map<String, Value>,
    /// The merge instant, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_at: Option<DateTimeUtc>,
}

command_member!(
    ThreadMergeBackCommand,
    ThreadMergeBackCommandTag,
    "thread.merge_back"
);

/// The `delegated_task.request` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegatedTaskRequestCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: DelegatedTaskRequestCommandTag,
    /// The actor that requested the task.
    pub created_by: OrchestrationV2Actor,
    /// The surface that requested the task.
    pub creation_source: OrchestrationV2CreationSource,
    /// The command id.
    pub command_id: CommandId,
    /// The parent thread.
    pub parent_thread_id: ThreadId,
    /// The parent run.
    pub parent_run_id: RunId,
    /// The parent node.
    pub parent_node_id: NodeId,
    /// The task text.
    pub task: TrimmedNonEmptyString,
    /// The task title, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<TrimmedNonEmptyString>,
    /// The requested model selection.
    pub model_selection: Map<String, Value>,
    /// The runtime mode.
    pub runtime_mode: OrchestrationV2RuntimeMode,
    /// The interaction mode.
    pub interaction_mode: OrchestrationV2ProviderInteractionMode,
    /// The workspace strategy, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub workspace_strategy: Option<Map<String, Value>>,
    /// The completion wake policy, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub completion_wake: Option<OrchestrationV2CompletionWake>,
    /// The request instant, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub created_at: Option<DateTimeUtc>,
}

command_member!(
    DelegatedTaskRequestCommand,
    DelegatedTaskRequestCommandTag,
    "delegated_task.request"
);

/// The `delegated_task.wake-policy` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegatedTaskWakePolicyCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: DelegatedTaskWakePolicyCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The parent thread.
    pub parent_thread_id: ThreadId,
    /// The task node.
    pub task_id: NodeId,
    /// The completion wake policy.
    pub completion_wake: OrchestrationV2CompletionWake,
}

command_member!(
    DelegatedTaskWakePolicyCommand,
    DelegatedTaskWakePolicyCommandTag,
    "delegated_task.wake-policy"
);

/// The `delegated_task.completion-delivery.acknowledge` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegatedTaskCompletionDeliveryAcknowledgeCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: DelegatedTaskCompletionDeliveryAcknowledgeCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The parent thread.
    pub parent_thread_id: ThreadId,
    /// The task node.
    pub task_id: NodeId,
    /// The observing run, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub observed_by_run_id: Option<RunId>,
}

command_member!(
    DelegatedTaskCompletionDeliveryAcknowledgeCommand,
    DelegatedTaskCompletionDeliveryAcknowledgeCommandTag,
    "delegated_task.completion-delivery.acknowledge"
);

/// The `delegated_task.completion-delivery.dispose` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegatedTaskCompletionDeliveryDisposeCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: DelegatedTaskCompletionDeliveryDisposeCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The parent thread.
    pub parent_thread_id: ThreadId,
    /// The task node.
    pub task_id: NodeId,
}

command_member!(
    DelegatedTaskCompletionDeliveryDisposeCommand,
    DelegatedTaskCompletionDeliveryDisposeCommandTag,
    "delegated_task.completion-delivery.dispose"
);

/// The `thread.created.record` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCreatedRecordCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadCreatedRecordCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The parent thread.
    pub parent_thread_id: ThreadId,
    /// The parent run.
    pub parent_run_id: RunId,
    /// The parent node.
    pub parent_node_id: NodeId,
    /// The created thread.
    pub target_thread_id: ThreadId,
    /// The created run, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub target_run_id: Option<RunId>,
}

command_member!(
    ThreadCreatedRecordCommand,
    ThreadCreatedRecordCommandTag,
    "thread.created.record"
);

/// The `provider.switch` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSwitchCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ProviderSwitchCommandTag,
    /// The command id.
    pub command_id: CommandId,
    /// The target thread.
    pub thread_id: ThreadId,
    /// The requested model selection.
    pub model_selection: Map<String, Value>,
}

command_member!(
    ProviderSwitchCommand,
    ProviderSwitchCommandTag,
    "provider.switch"
);

/// Every `type` tag of `OrchestrationV2Command`, in TS declaration order.
pub const COMMAND_TAGS: [&str; 59] = [
    "thread.stop",
    "thread.create",
    "thread.archive",
    "thread.guest-share.close",
    "thread.guest-message.dismiss",
    "thread.unarchive",
    "thread.delete",
    "thread.settle",
    "thread.auto-settle",
    "thread.unsettle",
    "thread.snooze",
    "thread.unsnooze",
    "thread.auto-settle.set",
    "thread.pin",
    "thread.unpin",
    "thread.tag.set",
    "thread.tool-overrides.set",
    "thread.pin.reorder",
    "thread.active.reorder",
    "thread.visit",
    "thread.mark-unread",
    "thread.metadata.update",
    "thread.pull-request.link",
    "thread.pull-request.unlink",
    "thread.pull-request-link.sync",
    "thread.issue.link",
    "thread.issue.unlink",
    "thread.pull-request.watch",
    "thread.pull-request.sync",
    "thread.title.regeneration.complete",
    "thread.runtime-mode.set",
    "thread.interaction-mode.set",
    "thread.model-selection.set",
    "provider-session.detach",
    "message.dispatch",
    "prepared-run.release",
    "notification.delivery.accept",
    "prepared-run.progress",
    "prepared-run.fail",
    "prepared-run.retry",
    "subagent.stop",
    "run.interrupt",
    "queued-message.promote-to-steer",
    "queue.resume",
    "queued-run.start",
    "queued-run.reorder",
    "queued-run.cancel",
    "queued-run.edit",
    "runtime-request.respond",
    "thread.user-input.dismiss",
    "checkpoint.rollback",
    "thread.fork",
    "thread.merge_back",
    "delegated_task.request",
    "delegated_task.wake-policy",
    "delegated_task.completion-delivery.acknowledge",
    "delegated_task.completion-delivery.dispose",
    "thread.created.record",
    "provider.switch",
];

/// `OrchestrationV2Command`: every listed tag typed, unknown tags fail.
#[allow(clippy::large_enum_variant)] // wire-format union; sizes mirror the TS member shapes.
#[derive(Debug, Clone, PartialEq)]
pub enum OrchestrationV2Command {
    /// The `thread.stop` member.
    ThreadStop(ThreadStopCommand),
    /// The `thread.create` member.
    ThreadCreate(ThreadCreateCommand),
    /// The `thread.archive` member.
    ThreadArchive(ThreadArchiveCommand),
    /// The `thread.guest-share.close` member.
    ThreadGuestShareClose(ThreadGuestShareCloseCommand),
    /// The `thread.guest-message.dismiss` member.
    ThreadGuestMessageDismiss(ThreadGuestMessageDismissCommand),
    /// The `thread.unarchive` member.
    ThreadUnarchive(ThreadUnarchiveCommand),
    /// The `thread.delete` member.
    ThreadDelete(ThreadDeleteCommand),
    /// The `thread.settle` member.
    ThreadSettle(ThreadSettleCommand),
    /// The `thread.auto-settle` member.
    ThreadAutoSettle(ThreadAutoSettleCommand),
    /// The `thread.unsettle` member.
    ThreadUnsettle(ThreadUnsettleCommand),
    /// The `thread.snooze` member.
    ThreadSnooze(ThreadSnoozeCommand),
    /// The `thread.unsnooze` member.
    ThreadUnsnooze(ThreadUnsnoozeCommand),
    /// The `thread.auto-settle.set` member.
    ThreadAutoSettleSet(ThreadAutoSettleSetCommand),
    /// The `thread.pin` member.
    ThreadPin(ThreadPinCommand),
    /// The `thread.unpin` member.
    ThreadUnpin(ThreadUnpinCommand),
    /// The `thread.tag.set` member.
    ThreadTagSet(ThreadTagSetCommand),
    /// The `thread.tool-overrides.set` member.
    ThreadToolOverridesSet(ThreadToolOverridesSetCommand),
    /// The `thread.pin.reorder` member.
    ThreadPinReorder(ThreadPinReorderCommand),
    /// The `thread.active.reorder` member.
    ThreadActiveReorder(ThreadActiveReorderCommand),
    /// The `thread.visit` member.
    ThreadVisit(ThreadVisitCommand),
    /// The `thread.mark-unread` member.
    ThreadMarkUnread(ThreadMarkUnreadCommand),
    /// The `thread.metadata.update` member.
    ThreadMetadataUpdate(ThreadMetadataUpdateCommand),
    /// The `thread.pull-request.link` member.
    ThreadPullRequestLink(ThreadPullRequestLinkCommand),
    /// The `thread.pull-request.unlink` member.
    ThreadPullRequestUnlink(ThreadPullRequestUnlinkCommand),
    /// The `thread.pull-request-link.sync` member.
    ThreadPullRequestLinkSync(ThreadPullRequestLinkSyncCommand),
    /// The `thread.issue.link` member.
    ThreadIssueLink(ThreadIssueLinkCommand),
    /// The `thread.issue.unlink` member.
    ThreadIssueUnlink(ThreadIssueUnlinkCommand),
    /// The `thread.pull-request.watch` member.
    ThreadPullRequestWatch(ThreadPullRequestWatchCommand),
    /// The `thread.pull-request.sync` member.
    ThreadPullRequestSync(ThreadPullRequestSyncCommand),
    /// The `thread.title.regeneration.complete` member.
    ThreadTitleRegenerationComplete(ThreadTitleRegenerationCompleteCommand),
    /// The `thread.runtime-mode.set` member.
    ThreadRuntimeModeSet(ThreadRuntimeModeSetCommand),
    /// The `thread.interaction-mode.set` member.
    ThreadInteractionModeSet(ThreadInteractionModeSetCommand),
    /// The `thread.model-selection.set` member.
    ThreadModelSelectionSet(ThreadModelSelectionSetCommand),
    /// The `provider-session.detach` member.
    ProviderSessionDetach(ProviderSessionDetachCommand),
    /// The `message.dispatch` member.
    MessageDispatch(MessageDispatchCommand),
    /// The `prepared-run.release` member.
    PreparedRunRelease(PreparedRunReleaseCommand),
    /// The `notification.delivery.accept` member.
    NotificationDeliveryAccept(NotificationDeliveryAcceptCommand),
    /// The `prepared-run.progress` member.
    PreparedRunProgress(PreparedRunProgressCommand),
    /// The `prepared-run.fail` member.
    PreparedRunFail(PreparedRunFailCommand),
    /// The `prepared-run.retry` member.
    PreparedRunRetry(PreparedRunRetryCommand),
    /// The `subagent.stop` member.
    SubagentStop(SubagentStopCommand),
    /// The `run.interrupt` member.
    RunInterrupt(RunInterruptCommand),
    /// The `queued-message.promote-to-steer` member.
    QueuedMessagePromoteToSteer(QueuedMessagePromoteToSteerCommand),
    /// The `queue.resume` member.
    QueueResume(QueueResumeCommand),
    /// The `queued-run.start` member.
    QueuedRunStart(QueuedRunStartCommand),
    /// The `queued-run.reorder` member.
    QueuedRunReorder(QueuedRunReorderCommand),
    /// The `queued-run.cancel` member.
    QueuedRunCancel(QueuedRunCancelCommand),
    /// The `queued-run.edit` member.
    QueuedRunEdit(QueuedRunEditCommand),
    /// The `runtime-request.respond` member.
    RuntimeRequestRespond(RuntimeRequestRespondCommand),
    /// The `thread.user-input.dismiss` member.
    ThreadUserInputDismiss(ThreadUserInputDismissCommand),
    /// The `checkpoint.rollback` member.
    CheckpointRollback(CheckpointRollbackCommand),
    /// The `thread.fork` member.
    ThreadFork(ThreadForkCommand),
    /// The `thread.merge_back` member.
    ThreadMergeBack(ThreadMergeBackCommand),
    /// The `delegated_task.request` member.
    DelegatedTaskRequest(DelegatedTaskRequestCommand),
    /// The `delegated_task.wake-policy` member.
    DelegatedTaskWakePolicy(DelegatedTaskWakePolicyCommand),
    /// The `delegated_task.completion-delivery.acknowledge` member.
    DelegatedTaskCompletionDeliveryAcknowledge(DelegatedTaskCompletionDeliveryAcknowledgeCommand),
    /// The `delegated_task.completion-delivery.dispose` member.
    DelegatedTaskCompletionDeliveryDispose(DelegatedTaskCompletionDeliveryDisposeCommand),
    /// The `thread.created.record` member.
    ThreadCreatedRecord(ThreadCreatedRecordCommand),
    /// The `provider.switch` member.
    ProviderSwitch(ProviderSwitchCommand),
}

impl Serialize for OrchestrationV2Command {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::ThreadStop(item) => item.serialize(serializer),
            Self::ThreadCreate(item) => item.serialize(serializer),
            Self::ThreadArchive(item) => item.serialize(serializer),
            Self::ThreadGuestShareClose(item) => item.serialize(serializer),
            Self::ThreadGuestMessageDismiss(item) => item.serialize(serializer),
            Self::ThreadUnarchive(item) => item.serialize(serializer),
            Self::ThreadDelete(item) => item.serialize(serializer),
            Self::ThreadSettle(item) => item.serialize(serializer),
            Self::ThreadAutoSettle(item) => item.serialize(serializer),
            Self::ThreadUnsettle(item) => item.serialize(serializer),
            Self::ThreadSnooze(item) => item.serialize(serializer),
            Self::ThreadUnsnooze(item) => item.serialize(serializer),
            Self::ThreadAutoSettleSet(item) => item.serialize(serializer),
            Self::ThreadPin(item) => item.serialize(serializer),
            Self::ThreadUnpin(item) => item.serialize(serializer),
            Self::ThreadTagSet(item) => item.serialize(serializer),
            Self::ThreadToolOverridesSet(item) => item.serialize(serializer),
            Self::ThreadPinReorder(item) => item.serialize(serializer),
            Self::ThreadActiveReorder(item) => item.serialize(serializer),
            Self::ThreadVisit(item) => item.serialize(serializer),
            Self::ThreadMarkUnread(item) => item.serialize(serializer),
            Self::ThreadMetadataUpdate(item) => item.serialize(serializer),
            Self::ThreadPullRequestLink(item) => item.serialize(serializer),
            Self::ThreadPullRequestUnlink(item) => item.serialize(serializer),
            Self::ThreadPullRequestLinkSync(item) => item.serialize(serializer),
            Self::ThreadIssueLink(item) => item.serialize(serializer),
            Self::ThreadIssueUnlink(item) => item.serialize(serializer),
            Self::ThreadPullRequestWatch(item) => item.serialize(serializer),
            Self::ThreadPullRequestSync(item) => item.serialize(serializer),
            Self::ThreadTitleRegenerationComplete(item) => item.serialize(serializer),
            Self::ThreadRuntimeModeSet(item) => item.serialize(serializer),
            Self::ThreadInteractionModeSet(item) => item.serialize(serializer),
            Self::ThreadModelSelectionSet(item) => item.serialize(serializer),
            Self::ProviderSessionDetach(item) => item.serialize(serializer),
            Self::MessageDispatch(item) => item.serialize(serializer),
            Self::PreparedRunRelease(item) => item.serialize(serializer),
            Self::NotificationDeliveryAccept(item) => item.serialize(serializer),
            Self::PreparedRunProgress(item) => item.serialize(serializer),
            Self::PreparedRunFail(item) => item.serialize(serializer),
            Self::PreparedRunRetry(item) => item.serialize(serializer),
            Self::SubagentStop(item) => item.serialize(serializer),
            Self::RunInterrupt(item) => item.serialize(serializer),
            Self::QueuedMessagePromoteToSteer(item) => item.serialize(serializer),
            Self::QueueResume(item) => item.serialize(serializer),
            Self::QueuedRunStart(item) => item.serialize(serializer),
            Self::QueuedRunReorder(item) => item.serialize(serializer),
            Self::QueuedRunCancel(item) => item.serialize(serializer),
            Self::QueuedRunEdit(item) => item.serialize(serializer),
            Self::RuntimeRequestRespond(item) => item.serialize(serializer),
            Self::ThreadUserInputDismiss(item) => item.serialize(serializer),
            Self::CheckpointRollback(item) => item.serialize(serializer),
            Self::ThreadFork(item) => item.serialize(serializer),
            Self::ThreadMergeBack(item) => item.serialize(serializer),
            Self::DelegatedTaskRequest(item) => item.serialize(serializer),
            Self::DelegatedTaskWakePolicy(item) => item.serialize(serializer),
            Self::DelegatedTaskCompletionDeliveryAcknowledge(item) => item.serialize(serializer),
            Self::DelegatedTaskCompletionDeliveryDispose(item) => item.serialize(serializer),
            Self::ThreadCreatedRecord(item) => item.serialize(serializer),
            Self::ProviderSwitch(item) => item.serialize(serializer),
        }
    }
}

#[allow(clippy::too_many_lines)] // one arm per member; mirrors the TS union size.
impl<'de> Deserialize<'de> for OrchestrationV2Command {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::Error as _;
        let Value::Object(map) = Value::deserialize(deserializer)? else {
            return Err(D::Error::custom("expected an object with a string `type`"));
        };
        let tag = map
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| D::Error::custom("expected a string `type`"))?;
        match tag {
            "thread.stop" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadStop)
                .map_err(D::Error::custom),
            "thread.create" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadCreate)
                .map_err(D::Error::custom),
            "thread.archive" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadArchive)
                .map_err(D::Error::custom),
            "thread.guest-share.close" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadGuestShareClose)
                .map_err(D::Error::custom),
            "thread.guest-message.dismiss" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadGuestMessageDismiss)
                .map_err(D::Error::custom),
            "thread.unarchive" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadUnarchive)
                .map_err(D::Error::custom),
            "thread.delete" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadDelete)
                .map_err(D::Error::custom),
            "thread.settle" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadSettle)
                .map_err(D::Error::custom),
            "thread.auto-settle" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadAutoSettle)
                .map_err(D::Error::custom),
            "thread.unsettle" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadUnsettle)
                .map_err(D::Error::custom),
            "thread.snooze" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadSnooze)
                .map_err(D::Error::custom),
            "thread.unsnooze" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadUnsnooze)
                .map_err(D::Error::custom),
            "thread.auto-settle.set" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadAutoSettleSet)
                .map_err(D::Error::custom),
            "thread.pin" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPin)
                .map_err(D::Error::custom),
            "thread.unpin" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadUnpin)
                .map_err(D::Error::custom),
            "thread.tag.set" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadTagSet)
                .map_err(D::Error::custom),
            "thread.tool-overrides.set" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadToolOverridesSet)
                .map_err(D::Error::custom),
            "thread.pin.reorder" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPinReorder)
                .map_err(D::Error::custom),
            "thread.active.reorder" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadActiveReorder)
                .map_err(D::Error::custom),
            "thread.visit" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadVisit)
                .map_err(D::Error::custom),
            "thread.mark-unread" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadMarkUnread)
                .map_err(D::Error::custom),
            "thread.metadata.update" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadMetadataUpdate)
                .map_err(D::Error::custom),
            "thread.pull-request.link" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPullRequestLink)
                .map_err(D::Error::custom),
            "thread.pull-request.unlink" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPullRequestUnlink)
                .map_err(D::Error::custom),
            "thread.pull-request-link.sync" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPullRequestLinkSync)
                .map_err(D::Error::custom),
            "thread.issue.link" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadIssueLink)
                .map_err(D::Error::custom),
            "thread.issue.unlink" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadIssueUnlink)
                .map_err(D::Error::custom),
            "thread.pull-request.watch" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPullRequestWatch)
                .map_err(D::Error::custom),
            "thread.pull-request.sync" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPullRequestSync)
                .map_err(D::Error::custom),
            "thread.title.regeneration.complete" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadTitleRegenerationComplete)
                .map_err(D::Error::custom),
            "thread.runtime-mode.set" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadRuntimeModeSet)
                .map_err(D::Error::custom),
            "thread.interaction-mode.set" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadInteractionModeSet)
                .map_err(D::Error::custom),
            "thread.model-selection.set" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadModelSelectionSet)
                .map_err(D::Error::custom),
            "provider-session.detach" => serde_json::from_value(Value::Object(map))
                .map(Self::ProviderSessionDetach)
                .map_err(D::Error::custom),
            "message.dispatch" => serde_json::from_value(Value::Object(map))
                .map(Self::MessageDispatch)
                .map_err(D::Error::custom),
            "prepared-run.release" => serde_json::from_value(Value::Object(map))
                .map(Self::PreparedRunRelease)
                .map_err(D::Error::custom),
            "notification.delivery.accept" => serde_json::from_value(Value::Object(map))
                .map(Self::NotificationDeliveryAccept)
                .map_err(D::Error::custom),
            "prepared-run.progress" => serde_json::from_value(Value::Object(map))
                .map(Self::PreparedRunProgress)
                .map_err(D::Error::custom),
            "prepared-run.fail" => serde_json::from_value(Value::Object(map))
                .map(Self::PreparedRunFail)
                .map_err(D::Error::custom),
            "prepared-run.retry" => serde_json::from_value(Value::Object(map))
                .map(Self::PreparedRunRetry)
                .map_err(D::Error::custom),
            "subagent.stop" => serde_json::from_value(Value::Object(map))
                .map(Self::SubagentStop)
                .map_err(D::Error::custom),
            "run.interrupt" => serde_json::from_value(Value::Object(map))
                .map(Self::RunInterrupt)
                .map_err(D::Error::custom),
            "queued-message.promote-to-steer" => serde_json::from_value(Value::Object(map))
                .map(Self::QueuedMessagePromoteToSteer)
                .map_err(D::Error::custom),
            "queue.resume" => serde_json::from_value(Value::Object(map))
                .map(Self::QueueResume)
                .map_err(D::Error::custom),
            "queued-run.start" => serde_json::from_value(Value::Object(map))
                .map(Self::QueuedRunStart)
                .map_err(D::Error::custom),
            "queued-run.reorder" => serde_json::from_value(Value::Object(map))
                .map(Self::QueuedRunReorder)
                .map_err(D::Error::custom),
            "queued-run.cancel" => serde_json::from_value(Value::Object(map))
                .map(Self::QueuedRunCancel)
                .map_err(D::Error::custom),
            "queued-run.edit" => serde_json::from_value(Value::Object(map))
                .map(Self::QueuedRunEdit)
                .map_err(D::Error::custom),
            "runtime-request.respond" => serde_json::from_value(Value::Object(map))
                .map(Self::RuntimeRequestRespond)
                .map_err(D::Error::custom),
            "thread.user-input.dismiss" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadUserInputDismiss)
                .map_err(D::Error::custom),
            "checkpoint.rollback" => serde_json::from_value(Value::Object(map))
                .map(Self::CheckpointRollback)
                .map_err(D::Error::custom),
            "thread.fork" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadFork)
                .map_err(D::Error::custom),
            "thread.merge_back" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadMergeBack)
                .map_err(D::Error::custom),
            "delegated_task.request" => serde_json::from_value(Value::Object(map))
                .map(Self::DelegatedTaskRequest)
                .map_err(D::Error::custom),
            "delegated_task.wake-policy" => serde_json::from_value(Value::Object(map))
                .map(Self::DelegatedTaskWakePolicy)
                .map_err(D::Error::custom),
            "delegated_task.completion-delivery.acknowledge" => {
                serde_json::from_value(Value::Object(map))
                    .map(Self::DelegatedTaskCompletionDeliveryAcknowledge)
                    .map_err(D::Error::custom)
            }
            "delegated_task.completion-delivery.dispose" => {
                serde_json::from_value(Value::Object(map))
                    .map(Self::DelegatedTaskCompletionDeliveryDispose)
                    .map_err(D::Error::custom)
            }
            "thread.created.record" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadCreatedRecord)
                .map_err(D::Error::custom),
            "provider.switch" => serde_json::from_value(Value::Object(map))
                .map(Self::ProviderSwitch)
                .map_err(D::Error::custom),
            _ => Err(D::Error::custom(format!("unknown union member {tag:?}"))),
        }
    }
}

impl TaggedUnion for OrchestrationV2Command {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        COMMAND_TAGS.contains(&tag)
    }
}
