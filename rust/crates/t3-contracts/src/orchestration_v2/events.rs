//! OrchestrationV2 events (Wave 1B lane F1-06).

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::datetime::DateTimeUtc;
use crate::forward_compat::TaggedUnion;
use crate::ids::{EventId, NodeId, RawEventId, RunId, ThreadId};

use super::projections::{
    OrchestrationV2AppThread, OrchestrationV2ConversationMessage, OrchestrationV2ProviderTurn,
    OrchestrationV2Run, OrchestrationV2TurnItem, ProviderDriverKind, ProviderInstanceId,
};
use super::snapshots::OrchestrationV2Checkpoint;

/// The `thread.created` member of `OrchestrationV2DomainEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCreatedEvent {
    /// The event id.
    pub id: EventId,
    /// The thread that holds the event.
    pub thread_id: ThreadId,
    /// The run the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub run_id: Option<Option<RunId>>,
    /// The node the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_id: Option<Option<NodeId>>,
    /// The provider driver kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub driver: Option<Option<ProviderDriverKind>>,
    /// The provider instance id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_instance_id: Option<Option<ProviderInstanceId>>,
    /// The raw event id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub raw_event_id: Option<Option<RawEventId>>,
    /// The instant the event occurred.
    pub occurred_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadCreatedTag,
    /// The created thread.
    pub payload: OrchestrationV2AppThread,
}

/// The `thread.archived` member of `OrchestrationV2DomainEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadArchivedEvent {
    /// The event id.
    pub id: EventId,
    /// The thread that holds the event.
    pub thread_id: ThreadId,
    /// The run the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub run_id: Option<Option<RunId>>,
    /// The node the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_id: Option<Option<NodeId>>,
    /// The provider driver kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub driver: Option<Option<ProviderDriverKind>>,
    /// The provider instance id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_instance_id: Option<Option<ProviderInstanceId>>,
    /// The raw event id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub raw_event_id: Option<Option<RawEventId>>,
    /// The instant the event occurred.
    pub occurred_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadArchivedTag,
    /// The archived thread.
    pub payload: OrchestrationV2AppThread,
}

/// The `run.created` member of `OrchestrationV2DomainEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCreatedEvent {
    /// The event id.
    pub id: EventId,
    /// The thread that holds the event.
    pub thread_id: ThreadId,
    /// The run the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub run_id: Option<Option<RunId>>,
    /// The node the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_id: Option<Option<NodeId>>,
    /// The provider driver kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub driver: Option<Option<ProviderDriverKind>>,
    /// The provider instance id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_instance_id: Option<Option<ProviderInstanceId>>,
    /// The raw event id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub raw_event_id: Option<Option<RawEventId>>,
    /// The instant the event occurred.
    pub occurred_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: RunCreatedTag,
    /// The created run.
    pub payload: OrchestrationV2Run,
}

/// The `run.updated` member of `OrchestrationV2DomainEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunUpdatedEvent {
    /// The event id.
    pub id: EventId,
    /// The thread that holds the event.
    pub thread_id: ThreadId,
    /// The run the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub run_id: Option<Option<RunId>>,
    /// The node the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_id: Option<Option<NodeId>>,
    /// The provider driver kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub driver: Option<Option<ProviderDriverKind>>,
    /// The provider instance id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_instance_id: Option<Option<ProviderInstanceId>>,
    /// The raw event id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub raw_event_id: Option<Option<RawEventId>>,
    /// The instant the event occurred.
    pub occurred_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: RunUpdatedTag,
    /// The updated run.
    pub payload: OrchestrationV2Run,
}

/// The `message.updated` member of `OrchestrationV2DomainEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageUpdatedEvent {
    /// The event id.
    pub id: EventId,
    /// The thread that holds the event.
    pub thread_id: ThreadId,
    /// The run the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub run_id: Option<Option<RunId>>,
    /// The node the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_id: Option<Option<NodeId>>,
    /// The provider driver kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub driver: Option<Option<ProviderDriverKind>>,
    /// The provider instance id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_instance_id: Option<Option<ProviderInstanceId>>,
    /// The raw event id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub raw_event_id: Option<Option<RawEventId>>,
    /// The instant the event occurred.
    pub occurred_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: MessageUpdatedTag,
    /// The updated message.
    pub payload: OrchestrationV2ConversationMessage,
}

/// The `provider-turn.updated` member of `OrchestrationV2DomainEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTurnUpdatedEvent {
    /// The event id.
    pub id: EventId,
    /// The thread that holds the event.
    pub thread_id: ThreadId,
    /// The run the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub run_id: Option<Option<RunId>>,
    /// The node the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_id: Option<Option<NodeId>>,
    /// The provider driver kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub driver: Option<Option<ProviderDriverKind>>,
    /// The provider instance id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_instance_id: Option<Option<ProviderInstanceId>>,
    /// The raw event id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub raw_event_id: Option<Option<RawEventId>>,
    /// The instant the event occurred.
    pub occurred_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ProviderTurnUpdatedTag,
    /// The updated provider turn.
    pub payload: OrchestrationV2ProviderTurn,
}

/// The `turn-item.updated` member of `OrchestrationV2DomainEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnItemUpdatedEvent {
    /// The event id.
    pub id: EventId,
    /// The thread that holds the event.
    pub thread_id: ThreadId,
    /// The run the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub run_id: Option<Option<RunId>>,
    /// The node the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_id: Option<Option<NodeId>>,
    /// The provider driver kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub driver: Option<Option<ProviderDriverKind>>,
    /// The provider instance id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_instance_id: Option<Option<ProviderInstanceId>>,
    /// The raw event id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub raw_event_id: Option<Option<RawEventId>>,
    /// The instant the event occurred.
    pub occurred_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: TurnItemUpdatedTag,
    /// The updated turn item.
    pub payload: OrchestrationV2TurnItem,
}

/// The `checkpoint.captured` member of `OrchestrationV2DomainEvent`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointCapturedEvent {
    /// The event id.
    pub id: EventId,
    /// The thread that holds the event.
    pub thread_id: ThreadId,
    /// The run the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub run_id: Option<Option<RunId>>,
    /// The node the event belongs to, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub node_id: Option<Option<NodeId>>,
    /// The provider driver kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub driver: Option<Option<ProviderDriverKind>>,
    /// The provider instance id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_instance_id: Option<Option<ProviderInstanceId>>,
    /// The raw event id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub raw_event_id: Option<Option<RawEventId>>,
    /// The instant the event occurred.
    pub occurred_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: CheckpointCapturedTag,
    /// The captured checkpoint.
    pub payload: OrchestrationV2Checkpoint,
}

macro_rules! event_tag {
    ($name:ident, $tag:literal) => {
        #[doc = concat!("The `", $tag, "` member tag; only that literal decodes.")]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            /// The single member tag.
            #[serde(rename = $tag)]
            Tag,
        }
    };
}

event_tag!(ThreadCreatedTag, "thread.created");
event_tag!(ThreadArchivedTag, "thread.archived");
event_tag!(RunCreatedTag, "run.created");
event_tag!(RunUpdatedTag, "run.updated");
event_tag!(MessageUpdatedTag, "message.updated");
event_tag!(ProviderTurnUpdatedTag, "provider-turn.updated");
event_tag!(TurnItemUpdatedTag, "turn-item.updated");
event_tag!(CheckpointCapturedTag, "checkpoint.captured");

/// Every `type` tag of `OrchestrationV2DomainEvent` in TS declaration order.
pub const DOMAIN_EVENT_TAGS: &[&str] = &[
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

/// `OrchestrationV2DomainEvent`: the typed members plus every other listed tag kept opaque.
#[derive(Debug, Clone, PartialEq)]
pub enum OrchestrationV2DomainEvent {
    /// The `thread.created` member.
    ThreadCreated(ThreadCreatedEvent),
    /// The `thread.archived` member.
    ThreadArchived(ThreadArchivedEvent),
    /// The `run.created` member.
    RunCreated(RunCreatedEvent),
    /// The `run.updated` member.
    RunUpdated(RunUpdatedEvent),
    /// The `message.updated` member.
    MessageUpdated(MessageUpdatedEvent),
    /// The `provider-turn.updated` member.
    ProviderTurnUpdated(ProviderTurnUpdatedEvent),
    /// The `turn-item.updated` member.
    TurnItemUpdated(TurnItemUpdatedEvent),
    /// The `checkpoint.captured` member.
    CheckpointCaptured(CheckpointCapturedEvent),
    /// A known tag this build does not type, kept as the raw object.
    Other(Map<String, Value>),
}

impl Serialize for OrchestrationV2DomainEvent {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::ThreadCreated(item) => item.serialize(serializer),
            Self::ThreadArchived(item) => item.serialize(serializer),
            Self::RunCreated(item) => item.serialize(serializer),
            Self::RunUpdated(item) => item.serialize(serializer),
            Self::MessageUpdated(item) => item.serialize(serializer),
            Self::ProviderTurnUpdated(item) => item.serialize(serializer),
            Self::TurnItemUpdated(item) => item.serialize(serializer),
            Self::CheckpointCaptured(item) => item.serialize(serializer),
            Self::Other(map) => map.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for OrchestrationV2DomainEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        use serde::de::Error as _;
        let Value::Object(map) = Value::deserialize(deserializer)? else {
            return Err(D::Error::custom("expected an object with a string `type`"));
        };
        let tag = map
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| D::Error::custom("expected a string `type`"))?
            .to_string();
        match tag.as_str() {
            "thread.created" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadCreated)
                .map_err(D::Error::custom),
            "thread.archived" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadArchived)
                .map_err(D::Error::custom),
            "run.created" => serde_json::from_value(Value::Object(map))
                .map(Self::RunCreated)
                .map_err(D::Error::custom),
            "run.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::RunUpdated)
                .map_err(D::Error::custom),
            "message.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::MessageUpdated)
                .map_err(D::Error::custom),
            "provider-turn.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::ProviderTurnUpdated)
                .map_err(D::Error::custom),
            "turn-item.updated" => serde_json::from_value(Value::Object(map))
                .map(Self::TurnItemUpdated)
                .map_err(D::Error::custom),
            "checkpoint.captured" => serde_json::from_value(Value::Object(map))
                .map(Self::CheckpointCaptured)
                .map_err(D::Error::custom),
            _ if DOMAIN_EVENT_TAGS.contains(&tag.as_str()) => Ok(Self::Other(map)),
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
