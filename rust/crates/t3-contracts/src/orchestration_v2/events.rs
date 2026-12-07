//! The 50 members of the `OrchestrationV2DomainEvent` union.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::base::TrimmedNonEmptyString;
use crate::datetime::DateTimeUtc;
use crate::forward_compat::{NullableOptional, TaggedUnion};
use crate::ids::{
    CheckpointId, ContextHandoffId, EventId, NodeId, ProviderDriverKind, ProviderInstanceId,
    ProviderSessionId, ProviderThreadId, ProviderTurnId, RawEventId, RunId, ThreadId,
};

use super::projections::{
    OrchestrationV2AppThread, OrchestrationV2ConversationMessage,
    OrchestrationV2ProviderSessionStatus, OrchestrationV2ProviderThreadStatus,
    OrchestrationV2ProviderTurn, OrchestrationV2Run,
};
use super::snapshots::OrchestrationV2Checkpoint;
use super::turn_items::OrchestrationV2TurnItem;

/// The `OrchestrationV2EventBase` envelope shared by every domain event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainEventEnvelope {
    /// The event id.
    pub id: EventId,
    /// The thread that emitted the event.
    pub thread_id: ThreadId,
    /// The run that emitted the event; absent stays absent, `null` stays `null`.
    #[serde(default, skip_serializing_if = "NullableOptional::is_absent")]
    pub run_id: NullableOptional<RunId>,
    /// The node that emitted the event; absent stays absent, `null` stays `null`.
    #[serde(default, skip_serializing_if = "NullableOptional::is_absent")]
    pub node_id: NullableOptional<NodeId>,
    /// The provider driver kind; absent stays absent, `null` stays `null`.
    #[serde(default, skip_serializing_if = "NullableOptional::is_absent")]
    pub driver: NullableOptional<ProviderDriverKind>,
    /// The provider instance id; absent stays absent, `null` stays `null`.
    #[serde(default, skip_serializing_if = "NullableOptional::is_absent")]
    pub provider_instance_id: NullableOptional<ProviderInstanceId>,
    /// The raw event id; absent stays absent, `null` stays `null`.
    #[serde(default, skip_serializing_if = "NullableOptional::is_absent")]
    pub raw_event_id: NullableOptional<RawEventId>,
    /// The instant the event occurred.
    pub occurred_at: DateTimeUtc,
}

/// One entry of a provider session's `extensionStatuses`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ExtensionStatus {
    /// The extension key.
    pub key: String,
    /// The extension text.
    pub text: TrimmedNonEmptyString,
}

/// The `OrchestrationV2ProviderSession` payload of `provider-session.attached` and
/// `provider-session.updated`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ProviderSession {
    /// The provider session id.
    pub id: ProviderSessionId,
    /// The provider driver kind.
    pub driver: ProviderDriverKind,
    /// The provider instance id.
    pub provider_instance_id: ProviderInstanceId,
    /// The session status.
    pub status: OrchestrationV2ProviderSessionStatus,
    /// The session working directory.
    pub cwd: TrimmedNonEmptyString,
    /// The session model, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub model: Option<TrimmedNonEmptyString>,
    /// The provider capabilities, kept opaque.
    pub capabilities: Map<String, Value>,
    /// The extension statuses; absent reads as empty.
    #[serde(default)]
    pub extension_statuses: Vec<OrchestrationV2ExtensionStatus>,
    /// The startup phase, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub startup_phase: Option<TrimmedNonEmptyString>,
    /// The startup-phase thread id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub startup_phase_thread_id: Option<ThreadId>,
    /// The creation instant.
    pub created_at: DateTimeUtc,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The last error text, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub last_error: Option<String>,
}

/// The `forkedFrom` record of an `OrchestrationV2ProviderThread`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ProviderThreadForkedFrom {
    /// The provider thread forked from.
    pub provider_thread_id: ProviderThreadId,
    /// The provider turn forked from, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The checkpoint forked from, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub checkpoint_id: Option<CheckpointId>,
}

/// The `OrchestrationV2ProviderThread` payload of `provider-thread.updated`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ProviderThread {
    /// The provider thread id.
    pub id: ProviderThreadId,
    /// The provider driver kind.
    pub driver: ProviderDriverKind,
    /// The provider instance id.
    pub provider_instance_id: ProviderInstanceId,
    /// The provider session id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_session_id: Option<ProviderSessionId>,
    /// The app thread id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub app_thread_id: Option<ThreadId>,
    /// The owner node id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub owner_node_id: Option<NodeId>,
    /// The native thread ref, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_thread_ref: Option<Map<String, Value>>,
    /// The native conversation head ref, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_conversation_head_ref: Option<Map<String, Value>>,
    /// The provider thread status.
    pub status: OrchestrationV2ProviderThreadStatus,
    /// The first run ordinal, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub first_run_ordinal: Option<crate::base::PositiveInt>,
    /// The last run ordinal, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub last_run_ordinal: Option<crate::base::PositiveInt>,
    /// The context handoff ids.
    pub handoff_ids: Vec<ContextHandoffId>,
    /// The fork origin, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub forked_from: Option<OrchestrationV2ProviderThreadForkedFrom>,
    /// The pending background tasks; absent or `null` reads as empty.
    #[serde(default, deserialize_with = "pending_background_tasks")]
    pub pending_background_tasks: Vec<Map<String, Value>>,
    /// The context usage snapshot; absent reads as `null`.
    #[serde(default)]
    pub context_usage: Option<Map<String, Value>>,
    /// The native metadata; absent reads as `null`.
    #[serde(default)]
    pub native_metadata: Option<Map<String, Value>>,
    /// The goal; absent reads as `null`.
    #[serde(default)]
    pub goal: Option<Map<String, Value>>,
    /// The creation instant.
    pub created_at: DateTimeUtc,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
}

/// The `pendingBackgroundTasks` array: absent and `null` both decode to the empty list.
fn pending_background_tasks<'de, D>(deserializer: D) -> Result<Vec<Map<String, Value>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec<Map<String, Value>>>::deserialize(deserializer)?.unwrap_or_default())
}

/// Declares one `OrchestrationV2DomainEvent` member: envelope, tag, and payload.
macro_rules! domain_event_member {
    ($name:ident, $tag:literal, $tag_enum:ident, $payload:ty) => {
        #[doc = concat!("The `", $tag, "` member of `OrchestrationV2DomainEvent`.")]
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name {
            /// The event envelope.
            #[serde(flatten)]
            pub envelope: DomainEventEnvelope,
            /// The member tag.
            #[serde(rename = "type")]
            pub kind: $tag_enum,
            /// The event payload.
            pub payload: $payload,
        }

        /// The member tag.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub struct $tag_enum;

        impl serde::ser::Serialize for $tag_enum {
            fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                serializer.serialize_str($tag)
            }
        }

        impl<'de> serde::de::Deserialize<'de> for $tag_enum {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                use serde::de::Error as _;
                let tag = <String as serde::Deserialize>::deserialize(deserializer)?;
                if tag != $tag {
                    return Err(D::Error::custom("expected member tag"));
                }
                Ok(Self)
            }
        }

        impl TaggedUnion for $name {
            const TAG_KEY: &'static str = "type";

            fn is_known_tag(tag: &str) -> bool {
                tag == $tag
            }
        }
    };
}

domain_event_member!(
    ThreadCreatedEvent,
    "thread.created",
    ThreadCreatedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadArchivedEvent,
    "thread.archived",
    ThreadArchivedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadUnarchivedEvent,
    "thread.unarchived",
    ThreadUnarchivedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadDeletedEvent,
    "thread.deleted",
    ThreadDeletedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadSettledEvent,
    "thread.settled",
    ThreadSettledTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadUnsettledEvent,
    "thread.unsettled",
    ThreadUnsettledTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadSnoozedEvent,
    "thread.snoozed",
    ThreadSnoozedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadUnsnoozedEvent,
    "thread.unsnoozed",
    ThreadUnsnoozedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadPinnedEvent,
    "thread.pinned",
    ThreadPinnedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadAutoSettleSetEvent,
    "thread.auto-settle-set",
    ThreadAutoSettleSetTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadUnpinnedEvent,
    "thread.unpinned",
    ThreadUnpinnedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadPinReorderedEvent,
    "thread.pin-reordered",
    ThreadPinReorderedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadActiveReorderedEvent,
    "thread.active-reordered",
    ThreadActiveReorderedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadTagsUpdatedEvent,
    "thread.tags-updated",
    ThreadTagsUpdatedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadToolOverridesUpdatedEvent,
    "thread.tool-overrides-updated",
    ThreadToolOverridesUpdatedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadVisitedEvent,
    "thread.visited",
    ThreadVisitedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadMarkedUnreadEvent,
    "thread.marked-unread",
    ThreadMarkedUnreadTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadMetadataUpdatedEvent,
    "thread.metadata-updated",
    ThreadMetadataUpdatedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadPullRequestSyncedEvent,
    "thread.pull-request-synced",
    ThreadPullRequestSyncedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadIssueSyncedEvent,
    "thread.issue-synced",
    ThreadIssueSyncedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadRuntimeModeUpdatedEvent,
    "thread.runtime-mode-updated",
    ThreadRuntimeModeUpdatedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadInteractionModeUpdatedEvent,
    "thread.interaction-mode-updated",
    ThreadInteractionModeUpdatedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadModelSelectionUpdatedEvent,
    "thread.model-selection-updated",
    ThreadModelSelectionUpdatedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadProviderSwitchedEvent,
    "thread.provider-switched",
    ThreadProviderSwitchedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadGuestShareUpdatedEvent,
    "thread.guest-share-updated",
    ThreadGuestShareUpdatedTag,
    OrchestrationV2AppThread
);

domain_event_member!(
    ThreadPullRequestLinkUpdatedEvent, "thread.pull-request-link-updated", ThreadPullRequestLinkUpdatedTag, Map<String, Value>
);

domain_event_member!(
    ThreadVisitRecordedEvent, "thread.visit-recorded", ThreadVisitRecordedTag, Map<String, Value>
);

domain_event_member!(
    RunCreatedEvent,
    "run.created",
    RunCreatedTag,
    OrchestrationV2Run
);

domain_event_member!(
    RunUpdatedEvent,
    "run.updated",
    RunUpdatedTag,
    OrchestrationV2Run
);

domain_event_member!(
    RunBackgroundWorkCancelledEvent, "run.background-work-cancelled", RunBackgroundWorkCancelledTag, Map<String, Value>
);

domain_event_member!(
    RunOutputSubmittedEvent, "run.output-submitted", RunOutputSubmittedTag, Map<String, Value>
);

domain_event_member!(
    RunAttemptCreatedEvent, "run-attempt.created", RunAttemptCreatedTag, Map<String, Value>
);

domain_event_member!(
    RunAttemptUpdatedEvent, "run-attempt.updated", RunAttemptUpdatedTag, Map<String, Value>
);

domain_event_member!(
    NodeUpdatedEvent, "node.updated", NodeUpdatedTag, Map<String, Value>
);

domain_event_member!(
    SubagentUpdatedEvent, "subagent.updated", SubagentUpdatedTag, Map<String, Value>
);

domain_event_member!(
    ProviderSessionAttachedEvent,
    "provider-session.attached",
    ProviderSessionAttachedTag,
    OrchestrationV2ProviderSession
);

domain_event_member!(
    ProviderSessionUpdatedEvent,
    "provider-session.updated",
    ProviderSessionUpdatedTag,
    OrchestrationV2ProviderSession
);

domain_event_member!(
    ProviderSessionDetachedEvent, "provider-session.detached", ProviderSessionDetachedTag, Map<String, Value>
);

domain_event_member!(
    ProviderThreadUpdatedEvent,
    "provider-thread.updated",
    ProviderThreadUpdatedTag,
    OrchestrationV2ProviderThread
);

domain_event_member!(
    ProviderTurnUpdatedEvent,
    "provider-turn.updated",
    ProviderTurnUpdatedTag,
    OrchestrationV2ProviderTurn
);

domain_event_member!(
    RuntimeRequestUpdatedEvent, "runtime-request.updated", RuntimeRequestUpdatedTag, Map<String, Value>
);

domain_event_member!(
    MessageUpdatedEvent,
    "message.updated",
    MessageUpdatedTag,
    OrchestrationV2ConversationMessage
);

domain_event_member!(
    TurnItemUpdatedEvent,
    "turn-item.updated",
    TurnItemUpdatedTag,
    OrchestrationV2TurnItem
);

domain_event_member!(
    PlanUpdatedEvent, "plan.updated", PlanUpdatedTag, Map<String, Value>
);

domain_event_member!(
    CheckpointScopeCreatedEvent, "checkpoint-scope.created", CheckpointScopeCreatedTag, Map<String, Value>
);

domain_event_member!(
    CheckpointCapturedEvent,
    "checkpoint.captured",
    CheckpointCapturedTag,
    OrchestrationV2Checkpoint
);

domain_event_member!(
    CheckpointRollbackRequestedEvent, "checkpoint.rollback-requested", CheckpointRollbackRequestedTag, Map<String, Value>
);

domain_event_member!(
    ContextHandoffUpdatedEvent, "context-handoff.updated", ContextHandoffUpdatedTag, Map<String, Value>
);

domain_event_member!(
    ContextTransferCreatedEvent, "context-transfer.created", ContextTransferCreatedTag, Map<String, Value>
);

domain_event_member!(
    ContextTransferUpdatedEvent, "context-transfer.updated", ContextTransferUpdatedTag, Map<String, Value>
);

/// The member tags of `OrchestrationV2DomainEvent`, in TS declaration order.
pub const DOMAIN_EVENT_TAGS: [&str; 50] = [
    "thread.created",
    "thread.archived",
    "thread.unarchived",
    "thread.deleted",
    "thread.settled",
    "thread.unsettled",
    "thread.snoozed",
    "thread.unsnoozed",
    "thread.pinned",
    "thread.auto-settle-set",
    "thread.unpinned",
    "thread.pin-reordered",
    "thread.active-reordered",
    "thread.tags-updated",
    "thread.tool-overrides-updated",
    "thread.visited",
    "thread.marked-unread",
    "thread.metadata-updated",
    "thread.pull-request-synced",
    "thread.issue-synced",
    "thread.runtime-mode-updated",
    "thread.interaction-mode-updated",
    "thread.model-selection-updated",
    "thread.provider-switched",
    "thread.guest-share-updated",
    "thread.pull-request-link-updated",
    "thread.visit-recorded",
    "run.created",
    "run.updated",
    "run.background-work-cancelled",
    "run.output-submitted",
    "run-attempt.created",
    "run-attempt.updated",
    "node.updated",
    "subagent.updated",
    "provider-session.attached",
    "provider-session.updated",
    "provider-session.detached",
    "provider-thread.updated",
    "provider-turn.updated",
    "runtime-request.updated",
    "message.updated",
    "turn-item.updated",
    "plan.updated",
    "checkpoint-scope.created",
    "checkpoint.captured",
    "checkpoint.rollback-requested",
    "context-handoff.updated",
    "context-transfer.created",
    "context-transfer.updated",
];

/// `OrchestrationV2DomainEvent`: every listed tag typed, unknown tags fail.
#[derive(Debug, Clone, PartialEq)]
pub enum OrchestrationV2DomainEvent {
    /// The `thread.created` member.
    ThreadCreated(ThreadCreatedEvent),
    /// The `thread.archived` member.
    ThreadArchived(ThreadArchivedEvent),
    /// The `thread.unarchived` member.
    ThreadUnarchived(ThreadUnarchivedEvent),
    /// The `thread.deleted` member.
    ThreadDeleted(ThreadDeletedEvent),
    /// The `thread.settled` member.
    ThreadSettled(ThreadSettledEvent),
    /// The `thread.unsettled` member.
    ThreadUnsettled(ThreadUnsettledEvent),
    /// The `thread.snoozed` member.
    ThreadSnoozed(ThreadSnoozedEvent),
    /// The `thread.unsnoozed` member.
    ThreadUnsnoozed(ThreadUnsnoozedEvent),
    /// The `thread.pinned` member.
    ThreadPinned(ThreadPinnedEvent),
    /// The `thread.auto-settle-set` member.
    ThreadAutoSettleSet(ThreadAutoSettleSetEvent),
    /// The `thread.unpinned` member.
    ThreadUnpinned(ThreadUnpinnedEvent),
    /// The `thread.pin-reordered` member.
    ThreadPinReordered(ThreadPinReorderedEvent),
    /// The `thread.active-reordered` member.
    ThreadActiveReordered(ThreadActiveReorderedEvent),
    /// The `thread.tags-updated` member.
    ThreadTagsUpdated(ThreadTagsUpdatedEvent),
    /// The `thread.tool-overrides-updated` member.
    ThreadToolOverridesUpdated(ThreadToolOverridesUpdatedEvent),
    /// The `thread.visited` member.
    ThreadVisited(ThreadVisitedEvent),
    /// The `thread.marked-unread` member.
    ThreadMarkedUnread(ThreadMarkedUnreadEvent),
    /// The `thread.metadata-updated` member.
    ThreadMetadataUpdated(ThreadMetadataUpdatedEvent),
    /// The `thread.pull-request-synced` member.
    ThreadPullRequestSynced(ThreadPullRequestSyncedEvent),
    /// The `thread.issue-synced` member.
    ThreadIssueSynced(ThreadIssueSyncedEvent),
    /// The `thread.runtime-mode-updated` member.
    ThreadRuntimeModeUpdated(ThreadRuntimeModeUpdatedEvent),
    /// The `thread.interaction-mode-updated` member.
    ThreadInteractionModeUpdated(ThreadInteractionModeUpdatedEvent),
    /// The `thread.model-selection-updated` member.
    ThreadModelSelectionUpdated(ThreadModelSelectionUpdatedEvent),
    /// The `thread.provider-switched` member.
    ThreadProviderSwitched(ThreadProviderSwitchedEvent),
    /// The `thread.guest-share-updated` member.
    ThreadGuestShareUpdated(ThreadGuestShareUpdatedEvent),
    /// The `thread.pull-request-link-updated` member.
    ThreadPullRequestLinkUpdated(ThreadPullRequestLinkUpdatedEvent),
    /// The `thread.visit-recorded` member.
    ThreadVisitRecorded(ThreadVisitRecordedEvent),
    /// The `run.created` member.
    RunCreated(RunCreatedEvent),
    /// The `run.updated` member.
    RunUpdated(RunUpdatedEvent),
    /// The `run.background-work-cancelled` member.
    RunBackgroundWorkCancelled(RunBackgroundWorkCancelledEvent),
    /// The `run.output-submitted` member.
    RunOutputSubmitted(RunOutputSubmittedEvent),
    /// The `run-attempt.created` member.
    RunAttemptCreated(RunAttemptCreatedEvent),
    /// The `run-attempt.updated` member.
    RunAttemptUpdated(RunAttemptUpdatedEvent),
    /// The `node.updated` member.
    NodeUpdated(NodeUpdatedEvent),
    /// The `subagent.updated` member.
    SubagentUpdated(SubagentUpdatedEvent),
    /// The `provider-session.attached` member.
    ProviderSessionAttached(ProviderSessionAttachedEvent),
    /// The `provider-session.updated` member.
    ProviderSessionUpdated(ProviderSessionUpdatedEvent),
    /// The `provider-session.detached` member.
    ProviderSessionDetached(ProviderSessionDetachedEvent),
    /// The `provider-thread.updated` member.
    ProviderThreadUpdated(ProviderThreadUpdatedEvent),
    /// The `provider-turn.updated` member.
    ProviderTurnUpdated(ProviderTurnUpdatedEvent),
    /// The `runtime-request.updated` member.
    RuntimeRequestUpdated(RuntimeRequestUpdatedEvent),
    /// The `message.updated` member.
    MessageUpdated(MessageUpdatedEvent),
    /// The `turn-item.updated` member.
    TurnItemUpdated(TurnItemUpdatedEvent),
    /// The `plan.updated` member.
    PlanUpdated(PlanUpdatedEvent),
    /// The `checkpoint-scope.created` member.
    CheckpointScopeCreated(CheckpointScopeCreatedEvent),
    /// The `checkpoint.captured` member.
    CheckpointCaptured(CheckpointCapturedEvent),
    /// The `checkpoint.rollback-requested` member.
    CheckpointRollbackRequested(CheckpointRollbackRequestedEvent),
    /// The `context-handoff.updated` member.
    ContextHandoffUpdated(ContextHandoffUpdatedEvent),
    /// The `context-transfer.created` member.
    ContextTransferCreated(ContextTransferCreatedEvent),
    /// The `context-transfer.updated` member.
    ContextTransferUpdated(ContextTransferUpdatedEvent),
}

impl serde::ser::Serialize for OrchestrationV2DomainEvent {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::ThreadCreated(item) => item.serialize(serializer),
            Self::ThreadArchived(item) => item.serialize(serializer),
            Self::ThreadUnarchived(item) => item.serialize(serializer),
            Self::ThreadDeleted(item) => item.serialize(serializer),
            Self::ThreadSettled(item) => item.serialize(serializer),
            Self::ThreadUnsettled(item) => item.serialize(serializer),
            Self::ThreadSnoozed(item) => item.serialize(serializer),
            Self::ThreadUnsnoozed(item) => item.serialize(serializer),
            Self::ThreadPinned(item) => item.serialize(serializer),
            Self::ThreadAutoSettleSet(item) => item.serialize(serializer),
            Self::ThreadUnpinned(item) => item.serialize(serializer),
            Self::ThreadPinReordered(item) => item.serialize(serializer),
            Self::ThreadActiveReordered(item) => item.serialize(serializer),
            Self::ThreadTagsUpdated(item) => item.serialize(serializer),
            Self::ThreadToolOverridesUpdated(item) => item.serialize(serializer),
            Self::ThreadVisited(item) => item.serialize(serializer),
            Self::ThreadMarkedUnread(item) => item.serialize(serializer),
            Self::ThreadMetadataUpdated(item) => item.serialize(serializer),
            Self::ThreadPullRequestSynced(item) => item.serialize(serializer),
            Self::ThreadIssueSynced(item) => item.serialize(serializer),
            Self::ThreadRuntimeModeUpdated(item) => item.serialize(serializer),
            Self::ThreadInteractionModeUpdated(item) => item.serialize(serializer),
            Self::ThreadModelSelectionUpdated(item) => item.serialize(serializer),
            Self::ThreadProviderSwitched(item) => item.serialize(serializer),
            Self::ThreadGuestShareUpdated(item) => item.serialize(serializer),
            Self::ThreadPullRequestLinkUpdated(item) => item.serialize(serializer),
            Self::ThreadVisitRecorded(item) => item.serialize(serializer),
            Self::RunCreated(item) => item.serialize(serializer),
            Self::RunUpdated(item) => item.serialize(serializer),
            Self::RunBackgroundWorkCancelled(item) => item.serialize(serializer),
            Self::RunOutputSubmitted(item) => item.serialize(serializer),
            Self::RunAttemptCreated(item) => item.serialize(serializer),
            Self::RunAttemptUpdated(item) => item.serialize(serializer),
            Self::NodeUpdated(item) => item.serialize(serializer),
            Self::SubagentUpdated(item) => item.serialize(serializer),
            Self::ProviderSessionAttached(item) => item.serialize(serializer),
            Self::ProviderSessionUpdated(item) => item.serialize(serializer),
            Self::ProviderSessionDetached(item) => item.serialize(serializer),
            Self::ProviderThreadUpdated(item) => item.serialize(serializer),
            Self::ProviderTurnUpdated(item) => item.serialize(serializer),
            Self::RuntimeRequestUpdated(item) => item.serialize(serializer),
            Self::MessageUpdated(item) => item.serialize(serializer),
            Self::TurnItemUpdated(item) => item.serialize(serializer),
            Self::PlanUpdated(item) => item.serialize(serializer),
            Self::CheckpointScopeCreated(item) => item.serialize(serializer),
            Self::CheckpointCaptured(item) => item.serialize(serializer),
            Self::CheckpointRollbackRequested(item) => item.serialize(serializer),
            Self::ContextHandoffUpdated(item) => item.serialize(serializer),
            Self::ContextTransferCreated(item) => item.serialize(serializer),
            Self::ContextTransferUpdated(item) => item.serialize(serializer),
        }
    }
}

#[allow(clippy::too_many_lines)] // one arm per member; mirrors the TS union size.
impl<'de> serde::Deserialize<'de> for OrchestrationV2DomainEvent {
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
            "thread.created" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadCreated)
                .map_err(D::Error::custom),
            "thread.archived" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadArchived)
                .map_err(D::Error::custom),
            "thread.unarchived" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadUnarchived)
                .map_err(D::Error::custom),
            "thread.deleted" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadDeleted)
                .map_err(D::Error::custom),
            "thread.settled" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadSettled)
                .map_err(D::Error::custom),
            "thread.unsettled" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadUnsettled)
                .map_err(D::Error::custom),
            "thread.snoozed" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadSnoozed)
                .map_err(D::Error::custom),
            "thread.unsnoozed" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadUnsnoozed)
                .map_err(D::Error::custom),
            "thread.pinned" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPinned)
                .map_err(D::Error::custom),
            "thread.auto-settle-set" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadAutoSettleSet)
                .map_err(D::Error::custom),
            "thread.unpinned" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadUnpinned)
                .map_err(D::Error::custom),
            "thread.pin-reordered" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPinReordered)
                .map_err(D::Error::custom),
            "thread.active-reordered" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadActiveReordered)
                .map_err(D::Error::custom),
            "thread.tags-updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadTagsUpdated)
                .map_err(D::Error::custom),
            "thread.tool-overrides-updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadToolOverridesUpdated)
                .map_err(D::Error::custom),
            "thread.visited" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadVisited)
                .map_err(D::Error::custom),
            "thread.marked-unread" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadMarkedUnread)
                .map_err(D::Error::custom),
            "thread.metadata-updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadMetadataUpdated)
                .map_err(D::Error::custom),
            "thread.pull-request-synced" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPullRequestSynced)
                .map_err(D::Error::custom),
            "thread.issue-synced" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadIssueSynced)
                .map_err(D::Error::custom),
            "thread.runtime-mode-updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadRuntimeModeUpdated)
                .map_err(D::Error::custom),
            "thread.interaction-mode-updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadInteractionModeUpdated)
                .map_err(D::Error::custom),
            "thread.model-selection-updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadModelSelectionUpdated)
                .map_err(D::Error::custom),
            "thread.provider-switched" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadProviderSwitched)
                .map_err(D::Error::custom),
            "thread.guest-share-updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadGuestShareUpdated)
                .map_err(D::Error::custom),
            "thread.pull-request-link-updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadPullRequestLinkUpdated)
                .map_err(D::Error::custom),
            "thread.visit-recorded" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadVisitRecorded)
                .map_err(D::Error::custom),
            "run.created" => serde_json::from_value(Value::Object(map))
                .map(Self::RunCreated)
                .map_err(D::Error::custom),
            "run.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::RunUpdated)
                .map_err(D::Error::custom),
            "run.background-work-cancelled" => serde_json::from_value(Value::Object(map))
                .map(Self::RunBackgroundWorkCancelled)
                .map_err(D::Error::custom),
            "run.output-submitted" => serde_json::from_value(Value::Object(map))
                .map(Self::RunOutputSubmitted)
                .map_err(D::Error::custom),
            "run-attempt.created" => serde_json::from_value(Value::Object(map))
                .map(Self::RunAttemptCreated)
                .map_err(D::Error::custom),
            "run-attempt.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::RunAttemptUpdated)
                .map_err(D::Error::custom),
            "node.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::NodeUpdated)
                .map_err(D::Error::custom),
            "subagent.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::SubagentUpdated)
                .map_err(D::Error::custom),
            "provider-session.attached" => serde_json::from_value(Value::Object(map))
                .map(Self::ProviderSessionAttached)
                .map_err(D::Error::custom),
            "provider-session.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ProviderSessionUpdated)
                .map_err(D::Error::custom),
            "provider-session.detached" => serde_json::from_value(Value::Object(map))
                .map(Self::ProviderSessionDetached)
                .map_err(D::Error::custom),
            "provider-thread.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ProviderThreadUpdated)
                .map_err(D::Error::custom),
            "provider-turn.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ProviderTurnUpdated)
                .map_err(D::Error::custom),
            "runtime-request.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::RuntimeRequestUpdated)
                .map_err(D::Error::custom),
            "message.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::MessageUpdated)
                .map_err(D::Error::custom),
            "turn-item.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::TurnItemUpdated)
                .map_err(D::Error::custom),
            "plan.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::PlanUpdated)
                .map_err(D::Error::custom),
            "checkpoint-scope.created" => serde_json::from_value(Value::Object(map))
                .map(Self::CheckpointScopeCreated)
                .map_err(D::Error::custom),
            "checkpoint.captured" => serde_json::from_value(Value::Object(map))
                .map(Self::CheckpointCaptured)
                .map_err(D::Error::custom),
            "checkpoint.rollback-requested" => serde_json::from_value(Value::Object(map))
                .map(Self::CheckpointRollbackRequested)
                .map_err(D::Error::custom),
            "context-handoff.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ContextHandoffUpdated)
                .map_err(D::Error::custom),
            "context-transfer.created" => serde_json::from_value(Value::Object(map))
                .map(Self::ContextTransferCreated)
                .map_err(D::Error::custom),
            "context-transfer.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ContextTransferUpdated)
                .map_err(D::Error::custom),
            _ => Err(D::Error::custom(format!("unknown union member {tag:?}"))),
        }
    }
}

impl TaggedUnion for OrchestrationV2DomainEvent {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        DOMAIN_EVENT_TAGS.contains(&tag)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value, json};

    use super::{DomainEventEnvelope, OrchestrationV2DomainEvent, OrchestrationV2ProviderThread};

    /// The envelope key order the TS codec writes: base fields, then `type`, then `payload`.
    fn visit_recorded() -> Value {
        json!({
            "id": "e1",
            "threadId": "t1",
            "occurredAt": "2026-01-01T00:00:00.000Z",
            "type": "thread.visit-recorded",
            "payload": { "lastVisitedAt": "2026-01-01T00:00:00.000Z" },
        })
    }

    #[test]
    fn optional_envelope_fields_keep_absent_null_and_value_apart() {
        let envelope = |extra: Value| {
            let mut base = visit_recorded();
            base.as_object_mut()
                .expect("object")
                .extend(extra.as_object().expect("patch object").clone());
            base
        };
        let cases: Vec<(&str, Value, &str, Option<Option<&str>>)> = vec![
            (
                "absent",
                visit_recorded(),
                r#"{"id":"e1","threadId":"t1","occurredAt":"2026-01-01T00:00:00.000Z","type":"thread.visit-recorded","payload":{"lastVisitedAt":"2026-01-01T00:00:00.000Z"}}"#,
                None,
            ),
            (
                "null",
                envelope(json!({ "runId": null })),
                r#"{"id":"e1","threadId":"t1","runId":null,"occurredAt":"2026-01-01T00:00:00.000Z","type":"thread.visit-recorded","payload":{"lastVisitedAt":"2026-01-01T00:00:00.000Z"}}"#,
                Some(None),
            ),
            (
                "value",
                envelope(json!({ "runId": "r1" })),
                r#"{"id":"e1","threadId":"t1","runId":"r1","occurredAt":"2026-01-01T00:00:00.000Z","type":"thread.visit-recorded","payload":{"lastVisitedAt":"2026-01-01T00:00:00.000Z"}}"#,
                Some(Some("r1")),
            ),
        ];
        let mut checked = 0;
        for (name, input, encoded, expected) in cases {
            let event: OrchestrationV2DomainEvent = serde_json::from_value(input)
                .unwrap_or_else(|error| panic!("case {name} decodes: {error}"));
            assert_eq!(
                serde_json::to_string(&event).expect("encodes"),
                encoded,
                "case {name} round-trips key-for-key"
            );
            let envelope = event_envelope(&event);
            assert_eq!(
                envelope.run_id.as_option().map(AsRef::as_ref),
                expected.flatten(),
                "case {name} decodes runId"
            );
            assert_eq!(
                envelope.run_id.is_absent(),
                expected.is_none(),
                "case {name} keeps absent apart from null"
            );
            assert!(
                envelope.node_id.is_absent()
                    && envelope.driver.is_absent()
                    && envelope.provider_instance_id.is_absent()
                    && envelope.raw_event_id.is_absent(),
                "case {name} leaves the other optional keys absent"
            );
            checked += 1;
        }
        assert_eq!(checked, 3, "case every runId shape was checked");
    }

    /// The envelope of any decoded event.
    fn event_envelope(event: &OrchestrationV2DomainEvent) -> &DomainEventEnvelope {
        match event {
            OrchestrationV2DomainEvent::ThreadVisitRecorded(event) => &event.envelope,
            other => panic!("case thread.visit-recorded, got {other:?}"),
        }
    }

    /// A provider thread payload with every required key.
    fn provider_thread() -> Value {
        json!({
            "id": "pt1",
            "driver": "claude",
            "providerInstanceId": "inst1",
            "providerSessionId": null,
            "appThreadId": null,
            "ownerNodeId": null,
            "nativeThreadRef": null,
            "nativeConversationHeadRef": null,
            "status": "idle",
            "firstRunOrdinal": null,
            "lastRunOrdinal": null,
            "handoffIds": [],
            "forkedFrom": null,
            "createdAt": "2026-01-01T00:00:00.000Z",
            "updatedAt": "2026-01-01T00:00:00.000Z",
        })
    }

    fn decode_provider_thread(payload: Value) -> Result<OrchestrationV2ProviderThread, String> {
        serde_json::from_value(payload).map_err(|error| error.to_string())
    }

    #[test]
    fn defaulted_provider_thread_fields_decode_and_encode_as_their_defaults() {
        let thread = decode_provider_thread(provider_thread()).expect("defaults decode");
        assert!(
            thread.pending_background_tasks.is_empty(),
            "case absent tasks"
        );
        assert!(thread.context_usage.is_none(), "case absent contextUsage");
        assert!(
            thread.native_metadata.is_none(),
            "case absent nativeMetadata"
        );
        assert!(thread.goal.is_none(), "case absent goal");

        let encoded = serde_json::to_value(&thread).expect("encodes");
        assert_eq!(
            encoded["pendingBackgroundTasks"],
            json!([]),
            "case tasks encode as an empty array"
        );
        assert_eq!(
            encoded["contextUsage"],
            Value::Null,
            "case contextUsage encodes null"
        );
        assert_eq!(
            encoded["nativeMetadata"],
            Value::Null,
            "case nativeMetadata encodes null"
        );
        assert_eq!(encoded["goal"], Value::Null, "case goal encodes null");

        let tasks = json!({ "pendingBackgroundTasks": null });
        let mut payload = provider_thread();
        payload.as_object_mut().expect("object").insert(
            "pendingBackgroundTasks".to_owned(),
            tasks["pendingBackgroundTasks"].clone(),
        );
        let thread = decode_provider_thread(payload).expect("null tasks decode");
        assert!(
            thread.pending_background_tasks.is_empty(),
            "case null tasks decode as empty"
        );
    }

    #[test]
    fn provider_thread_defaults_reject_the_wrong_shapes() {
        let cases: Vec<(&str, Value)> = vec![
            ("contextUsage number", json!({"contextUsage": 123})),
            ("goal string", json!({"goal": "bogus"})),
            ("nativeMetadata array", json!({"nativeMetadata": []})),
            (
                "tasks with a non-object element",
                json!({"pendingBackgroundTasks": [1]}),
            ),
        ];
        let mut checked = 0;
        for (name, patch) in cases {
            let mut payload = provider_thread();
            let object = payload.as_object_mut().expect("object");
            for (key, value) in patch.as_object().expect("patch object") {
                object.insert(key.clone(), value.clone());
            }
            assert!(
                decode_provider_thread(payload).is_err(),
                "case {name} is rejected"
            );
            checked += 1;
        }
        assert_eq!(checked, 4, "case every rejected shape was checked");
    }

    #[test]
    fn provider_thread_defaults_accept_objects() {
        let mut payload = provider_thread();
        payload
            .as_object_mut()
            .expect("object")
            .insert("nativeMetadata".to_owned(), json!({}));
        payload.as_object_mut().expect("object").insert(
            "pendingBackgroundTasks".to_owned(),
            json!([{ "kind": "command" }]),
        );
        payload
            .as_object_mut()
            .expect("object")
            .insert("contextUsage".to_owned(), json!({ "tokensUsed": 5 }));
        payload.as_object_mut().expect("object").insert(
            "goal".to_owned(),
            json!({ "tokensUsed": 5, "tokenBudget": null }),
        );
        let thread = decode_provider_thread(payload).expect("objects decode");
        assert_eq!(
            thread.native_metadata,
            Some(Map::new()),
            "case empty nativeMetadata"
        );
        assert_eq!(
            thread.pending_background_tasks.len(),
            1,
            "case one pending task"
        );
        assert_eq!(
            thread
                .context_usage
                .as_ref()
                .and_then(|value| value.get("tokensUsed")),
            Some(&json!(5)),
            "case contextUsage decodes"
        );
        assert!(thread.goal.is_some(), "case goal decodes");
    }
}
