//! The 27 members of the `OrchestrationV2TurnItem` union.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::base::{NonNegativeInt, SafeInt, TrimmedNonEmptyString};
use crate::datetime::DateTimeUtc;
use crate::forward_compat::TaggedUnion;
use crate::ids::{
    CheckpointId, CheckpointScopeId, ContextHandoffId, EnvironmentId, MessageId, NodeId, PlanId,
    ProjectId, ProviderDriverKind, ProviderInstanceId, ProviderThreadId, ProviderTurnId, RunId,
    RuntimeRequestId, ScheduledTaskId, ThreadId, TurnItemId,
};

use super::projections::{
    OrchestrationV2Actor, OrchestrationV2AgentFeedbackRequestStatus,
    OrchestrationV2ApprovalFullAccessOverride, OrchestrationV2AssistantMessagePhase,
    OrchestrationV2CreationSource, OrchestrationV2HandoffRequestStatus,
    OrchestrationV2HandoffStrategy, OrchestrationV2IdleCompaction,
    OrchestrationV2LinkRequestStatus, OrchestrationV2LiteralAlways, OrchestrationV2LiteralAsync,
    OrchestrationV2LiteralTrue, OrchestrationV2NotificationOutcome,
    OrchestrationV2ProviderRequestKind, OrchestrationV2SecretRequestDelivery,
    OrchestrationV2SecretRequestStatus, OrchestrationV2SubagentOrigin,
    OrchestrationV2SystemNoticeLevel, OrchestrationV2ToolActivitySurface,
    OrchestrationV2TurnItemStatus, OrchestrationV2UserInputResponseMode,
    OrchestrationV2UserMessageInputIntent,
};

/// Declares the member tag for a turn-item struct.
macro_rules! union_tag {
    ($tag_enum:ident, $tag:literal) => {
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
    };
}

/// The `notification` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: NotificationTag,
    /// The notification source, kept opaque.
    pub source: Map<String, Value>,
    /// The notification outcome.
    pub outcome: OrchestrationV2NotificationOutcome,
    /// The notification summary.
    pub summary: TrimmedNonEmptyString,
    /// The notification detail, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub detail: Option<String>,
    /// Whether the detail was truncated.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub detail_truncated: Option<bool>,
}

union_tag!(NotificationTag, "notification");

impl TaggedUnion for NotificationItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "notification"
    }
}

/// The `user_message` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMessageItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The actor that sent the message.
    pub created_by: OrchestrationV2Actor,
    /// The surface that sent the message.
    pub creation_source: OrchestrationV2CreationSource,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: UserMessageTag,
    /// The message id.
    pub message_id: MessageId,
    /// The scheduled task that produced the message, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub scheduled_task_id: Option<ScheduledTaskId>,
    /// The sender thread id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub sender_thread_id: Option<ThreadId>,
    /// The linked sender payload, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_sender: Option<Map<String, Value>>,
    /// The idle-compaction marker, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub idle_compaction: Option<OrchestrationV2IdleCompaction>,
    /// The workflow script marker, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow_script: Option<bool>,
    /// Whether the message opens a fresh context.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub fresh_context: Option<bool>,
    /// The input intent.
    pub input_intent: OrchestrationV2UserMessageInputIntent,
    /// The message text.
    pub text: String,
    /// Whether the text was omitted.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub text_omitted: Option<OrchestrationV2LiteralTrue>,
    /// The message context, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub context: Option<Map<String, Value>>,
    /// The message attachments.
    pub attachments: Vec<Map<String, Value>>,
    /// The model switch marker, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub model_switch: Option<Map<String, Value>>,
}

union_tag!(UserMessageTag, "user_message");

impl TaggedUnion for UserMessageItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "user_message"
    }
}

/// The `assistant_message` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessageItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: AssistantMessageTag,
    /// The assistant phase, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub phase: Option<OrchestrationV2AssistantMessagePhase>,
    /// The delivery intent, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub delivery: Option<OrchestrationV2LiteralAsync>,
    /// The message id.
    pub message_id: MessageId,
    /// The message text.
    pub text: String,
    /// Whether the text was omitted.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub text_omitted: Option<OrchestrationV2LiteralTrue>,
    /// The message attachments, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub attachments: Option<Vec<Map<String, Value>>>,
    /// Whether the message is still streaming.
    pub streaming: bool,
}

union_tag!(AssistantMessageTag, "assistant_message");

impl TaggedUnion for AssistantMessageItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "assistant_message"
    }
}

/// The `reasoning` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ReasoningTag,
    /// The reasoning text.
    pub text: String,
    /// Whether the reasoning is still streaming.
    pub streaming: bool,
}

union_tag!(ReasoningTag, "reasoning");

impl TaggedUnion for ReasoningItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "reasoning"
    }
}

/// The `proposed_plan` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedPlanItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ProposedPlanTag,
    /// The plan id.
    pub plan_id: PlanId,
    /// The plan markdown.
    pub markdown: String,
    /// Whether the plan is still streaming.
    pub streaming: bool,
}

union_tag!(ProposedPlanTag, "proposed_plan");

impl TaggedUnion for ProposedPlanItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "proposed_plan"
    }
}

/// The `todo_list` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoListItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: TodoListTag,
    /// The plan id.
    pub plan_id: PlanId,
    /// The todo steps, kept opaque.
    pub steps: Vec<Value>,
    /// The todo explanation, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub explanation: Option<String>,
}

union_tag!(TodoListTag, "todo_list");

impl TaggedUnion for TodoListItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "todo_list"
    }
}

/// The `user_input_request` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserInputRequestItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: UserInputRequestTag,
    /// The runtime request id.
    pub request_id: RuntimeRequestId,
    /// The questions, kept opaque.
    pub questions: Vec<Value>,
    /// The answered payload, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub question_answer: Option<Map<String, Value>>,
    /// The response mode, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub response_mode: Option<OrchestrationV2UserInputResponseMode>,
}

union_tag!(UserInputRequestTag, "user_input_request");

impl TaggedUnion for UserInputRequestItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "user_input_request"
    }
}

/// The `file_change` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: FileChangeTag,
    /// The changed file name.
    pub file_name: TrimmedNonEmptyString,
    /// The added line count, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub additions: Option<NonNegativeInt>,
    /// The deleted line count, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deletions: Option<NonNegativeInt>,
    /// The unified diff, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub diff_str: Option<String>,
    /// The pre-change text, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub old_str: Option<String>,
    /// The post-change text, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub new_str: Option<String>,
    /// The structured changes, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub changes: Option<Vec<Value>>,
}

union_tag!(FileChangeTag, "file_change");

impl TaggedUnion for FileChangeItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "file_change"
    }
}

/// The `command_execution` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandExecutionItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: CommandExecutionTag,
    /// The command input.
    pub input: String,
    /// The command output, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub output: Option<String>,
    /// Whether the output was omitted.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_omitted: Option<bool>,
    /// Whether the output indicates failure.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_indicates_failure: Option<bool>,
    /// The process exit code, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub exit_code: Option<SafeInt>,
    /// Whether the command is a monitor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub monitor: Option<bool>,
    /// The completion wake marker, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub completion_wake: Option<OrchestrationV2LiteralAlways>,
}

union_tag!(CommandExecutionTag, "command_execution");

impl TaggedUnion for CommandExecutionItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "command_execution"
    }
}

/// The `file_search` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: FileSearchTag,
    /// The search pattern, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub pattern: Option<String>,
    /// The search results, kept opaque.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub results: Option<Vec<Value>>,
}

union_tag!(FileSearchTag, "file_search");

impl TaggedUnion for FileSearchItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "file_search"
    }
}

/// The `web_search` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: WebSearchTag,
    /// The search patterns, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub patterns: Option<Vec<String>>,
    /// The search results, kept opaque.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub results: Option<Vec<Value>>,
}

union_tag!(WebSearchTag, "web_search");

impl TaggedUnion for WebSearchItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "web_search"
    }
}

/// The `approval_request` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequestItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ApprovalRequestTag,
    /// The runtime request id.
    pub request_id: RuntimeRequestId,
    /// The request kind.
    pub request_kind: OrchestrationV2ProviderRequestKind,
    /// The approval prompt, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub prompt: Option<String>,
    /// The approval reason, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<String>,
    /// The full-access override, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub full_access_override: Option<OrchestrationV2ApprovalFullAccessOverride>,
    /// The app name for the approval, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub app_name: Option<String>,
    /// The push hooks, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub push_hooks: Option<Map<String, Value>>,
    /// The approval options, kept opaque.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub options: Option<Vec<Value>>,
}

union_tag!(ApprovalRequestTag, "approval_request");

impl TaggedUnion for ApprovalRequestItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "approval_request"
    }
}

/// The `checkpoint` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: CheckpointTag,
    /// The checkpoint id.
    pub checkpoint_id: CheckpointId,
    /// The checkpoint scope id.
    pub scope_id: CheckpointScopeId,
    /// The checkpoint files.
    pub files: Vec<super::snapshots::OrchestrationV2CheckpointFileSummary>,
    /// Same as the files of checkpoint `checkpointId`, as totals.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub files_total: Option<Map<String, Value>>,
    /// Whether the files were omitted.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub files_omitted: Option<OrchestrationV2LiteralTrue>,
}

union_tag!(CheckpointTag, "checkpoint");

impl TaggedUnion for CheckpointItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "checkpoint"
    }
}

/// The `run_interrupt_request` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInterruptRequestItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: RunInterruptRequestTag,
    /// The interrupt message.
    pub message: String,
    /// The unresponsive instant, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub unresponsive_at: Option<DateTimeUtc>,
}

union_tag!(RunInterruptRequestTag, "run_interrupt_request");

impl TaggedUnion for RunInterruptRequestItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "run_interrupt_request"
    }
}

/// The `run_interrupt_result` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInterruptResultItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: RunInterruptResultTag,
    /// The interrupt message.
    pub message: String,
}

union_tag!(RunInterruptResultTag, "run_interrupt_result");

impl TaggedUnion for RunInterruptResultItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "run_interrupt_result"
    }
}

/// The `system_notice` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemNoticeItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: SystemNoticeTag,
    /// The notice message.
    pub message: String,
    /// The notice level, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub level: Option<OrchestrationV2SystemNoticeLevel>,
    /// The MCP sign-in payload, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub mcp_sign_in: Option<Map<String, Value>>,
}

union_tag!(SystemNoticeTag, "system_notice");

impl TaggedUnion for SystemNoticeItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "system_notice"
    }
}

/// The `error` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ErrorTag,
    /// The failure payload.
    pub failure: Map<String, Value>,
    /// The retry detail, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub retry: Option<Map<String, Value>>,
}

union_tag!(ErrorTag, "error");

impl TaggedUnion for ErrorItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "error"
    }
}

/// The `compaction` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: CompactionTag,
    /// The provider driver kind, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub driver: Option<ProviderDriverKind>,
    /// The compaction summary, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub summary: Option<String>,
    /// The token count before compaction, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub before_token_count: Option<NonNegativeInt>,
    /// The token count after compaction, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub after_token_count: Option<NonNegativeInt>,
}

union_tag!(CompactionTag, "compaction");

impl TaggedUnion for CompactionItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "compaction"
    }
}

/// The `handoff` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: HandoffTag,
    /// The context handoff id.
    pub context_handoff_id: ContextHandoffId,
    /// The provider thread ids the handoff came from.
    pub from_provider_thread_ids: Vec<ProviderThreadId>,
    /// The provider thread id the handoff went to.
    pub to_provider_thread_id: ProviderThreadId,
    /// The provider instance ids the handoff came from.
    pub from_provider_instance_ids: Vec<ProviderInstanceId>,
    /// The provider instance id the handoff went to.
    pub to_provider_instance_id: ProviderInstanceId,
    /// The model selections before the handoff, kept opaque.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub from_model_selections: Option<Vec<Value>>,
    /// The model after the handoff, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub to_model: Option<String>,
    /// The handoff strategy.
    pub strategy: OrchestrationV2HandoffStrategy,
    /// The handoff summary, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub summary: Option<String>,
}

union_tag!(HandoffTag, "handoff");

impl TaggedUnion for HandoffItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "handoff"
    }
}

/// The `fork` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ForkTag,
    /// The fork source payload, kept opaque.
    pub source: Map<String, Value>,
    /// The target thread id.
    pub target_thread_id: ThreadId,
    /// The provider thread id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub provider_thread_id: Option<ProviderThreadId>,
}

union_tag!(ForkTag, "fork");

impl TaggedUnion for ForkItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "fork"
    }
}

/// The `thread_created` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCreatedItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadCreatedItemTag,
    /// The target thread id.
    pub target_thread_id: ThreadId,
    /// The target run id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub target_run_id: Option<RunId>,
    /// The target provider instance id.
    pub target_provider_instance_id: ProviderInstanceId,
    /// The target model.
    pub target_model: TrimmedNonEmptyString,
}

union_tag!(ThreadCreatedItemTag, "thread_created");

impl TaggedUnion for ThreadCreatedItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "thread_created"
    }
}

/// The `secret_request` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretRequestItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: SecretRequestTag,
    /// The secret label.
    pub label: TrimmedNonEmptyString,
    /// The secret reason.
    pub reason: String,
    /// The secret URL, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<String>,
    /// The secret placeholder, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub placeholder: Option<String>,
    /// The secret delivery, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub delivery: Option<OrchestrationV2SecretRequestDelivery>,
    /// The secret fields, kept opaque.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub fields: Option<Vec<Value>>,
    /// The secret status.
    pub secret_status: OrchestrationV2SecretRequestStatus,
}

union_tag!(SecretRequestTag, "secret_request");

impl TaggedUnion for SecretRequestItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "secret_request"
    }
}

/// The `link_request` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkRequestItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: LinkRequestTag,
    /// The link URL, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub url: Option<TrimmedNonEmptyString>,
    /// The link reason.
    pub reason: String,
    /// The requested environment id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub environment_id: Option<EnvironmentId>,
    /// The link label, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub label: Option<String>,
    /// The link hint, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub hint: Option<String>,
    /// The requested access payload, kept opaque.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub requested_access: Option<Map<String, Value>>,
    /// The link status.
    pub link_status: OrchestrationV2LinkRequestStatus,
    /// The linked environment id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_environment_id: Option<EnvironmentId>,
    /// The linked label, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_label: Option<String>,
    /// The linked access payload, kept opaque.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_access: Option<Map<String, Value>>,
    /// The failure text, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub failure: Option<String>,
}

union_tag!(LinkRequestTag, "link_request");

impl TaggedUnion for LinkRequestItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "link_request"
    }
}

/// The `feedback_request` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackRequestItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: FeedbackRequestTag,
    /// The feedback preview, kept opaque.
    pub preview: Map<String, Value>,
    /// The conversation trace, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub conversation_trace: Option<Map<String, Value>>,
    /// The feedback status.
    pub feedback_status: OrchestrationV2AgentFeedbackRequestStatus,
}

union_tag!(FeedbackRequestTag, "feedback_request");

impl TaggedUnion for FeedbackRequestItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "feedback_request"
    }
}

/// The `handoff_request` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffRequestItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: HandoffRequestTag,
    /// The environment id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub environment_id: Option<EnvironmentId>,
    /// The handoff label, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub label: Option<String>,
    /// The project id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_id: Option<ProjectId>,
    /// The continuation prompt, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub continuation_prompt: Option<String>,
    /// The handoff status.
    pub handoff_status: OrchestrationV2HandoffRequestStatus,
    /// The accepted environment id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub accepted_environment_id: Option<EnvironmentId>,
    /// The accepted label, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub accepted_label: Option<String>,
}

union_tag!(HandoffRequestTag, "handoff_request");

impl TaggedUnion for HandoffRequestItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "handoff_request"
    }
}

/// The `subagent` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: SubagentTag,
    /// The subagent node id.
    pub subagent_id: NodeId,
    /// The subagent origin.
    pub origin: OrchestrationV2SubagentOrigin,
    /// The provider driver kind.
    pub driver: ProviderDriverKind,
    /// The provider instance id.
    pub provider_instance_id: ProviderInstanceId,
    /// The child thread id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub child_thread_id: Option<ThreadId>,
    /// The remote child payload, kept opaque.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote_child: Option<Map<String, Value>>,
    /// The subagent prompt.
    pub prompt: String,
    /// The subagent progress, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub progress: Option<String>,
    /// The subagent result, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub result: Option<String>,
    /// Whether the prompt was omitted.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub prompt_omitted: Option<OrchestrationV2LiteralTrue>,
    /// Whether the result was omitted.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub result_omitted: Option<OrchestrationV2LiteralTrue>,
}

union_tag!(SubagentTag, "subagent");

impl TaggedUnion for SubagentItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "subagent"
    }
}

/// The `dynamic_tool` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DynamicToolItem {
    /// The deferred-work cursor.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<String>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<OrchestrationV2ToolActivitySurface>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Map<String, Value>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Map<String, Value>>,
    /// The turn item id.
    pub id: TurnItemId,
    /// The thread that holds the item.
    pub thread_id: ThreadId,
    /// The run that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The provider thread that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The provider turn that produced the item, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_turn_id: Option<ProviderTurnId>,
    /// The native item reference, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_item_ref: Option<Map<String, Value>>,
    /// The parent item id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub parent_item_id: Option<TurnItemId>,
    /// The item ordinal within the node.
    pub ordinal: NonNegativeInt,
    /// The item status.
    pub status: OrchestrationV2TurnItemStatus,
    /// The item title, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub title: Option<String>,
    /// The item start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The item completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: DynamicToolTag,
    /// The tool name, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub tool_name: Option<TrimmedNonEmptyString>,
    /// The viewed image path, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub viewed_image_path: Option<TrimmedNonEmptyString>,
    /// The tool input, kept as a JSON value.
    pub input: Value,
    /// The tool output, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub output: Option<Value>,
    /// Whether the output was omitted.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_omitted: Option<bool>,
}

union_tag!(DynamicToolTag, "dynamic_tool");

impl TaggedUnion for DynamicToolItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        tag == "dynamic_tool"
    }
}

/// The member tags of `OrchestrationV2TurnItem`, in TS declaration order.
pub const TURN_ITEM_TAGS: [&str; 27] = [
    "notification",
    "user_message",
    "assistant_message",
    "reasoning",
    "proposed_plan",
    "todo_list",
    "user_input_request",
    "file_change",
    "command_execution",
    "file_search",
    "web_search",
    "approval_request",
    "checkpoint",
    "run_interrupt_request",
    "run_interrupt_result",
    "system_notice",
    "error",
    "compaction",
    "handoff",
    "fork",
    "thread_created",
    "secret_request",
    "link_request",
    "feedback_request",
    "handoff_request",
    "subagent",
    "dynamic_tool",
];

/// `OrchestrationV2TurnItem`: every listed tag typed, unknown tags fail.
#[derive(Debug, Clone, PartialEq)]
pub enum OrchestrationV2TurnItem {
    /// The `notification` member.
    Notification(NotificationItem),
    /// The `user_message` member.
    UserMessage(UserMessageItem),
    /// The `assistant_message` member.
    AssistantMessage(AssistantMessageItem),
    /// The `reasoning` member.
    Reasoning(ReasoningItem),
    /// The `proposed_plan` member.
    ProposedPlan(ProposedPlanItem),
    /// The `todo_list` member.
    TodoList(TodoListItem),
    /// The `user_input_request` member.
    UserInputRequest(UserInputRequestItem),
    /// The `file_change` member.
    FileChange(FileChangeItem),
    /// The `command_execution` member.
    CommandExecution(CommandExecutionItem),
    /// The `file_search` member.
    FileSearch(FileSearchItem),
    /// The `web_search` member.
    WebSearch(WebSearchItem),
    /// The `approval_request` member.
    ApprovalRequest(ApprovalRequestItem),
    /// The `checkpoint` member.
    Checkpoint(CheckpointItem),
    /// The `run_interrupt_request` member.
    RunInterruptRequest(RunInterruptRequestItem),
    /// The `run_interrupt_result` member.
    RunInterruptResult(RunInterruptResultItem),
    /// The `system_notice` member.
    SystemNotice(SystemNoticeItem),
    /// The `error` member.
    Error(ErrorItem),
    /// The `compaction` member.
    Compaction(CompactionItem),
    /// The `handoff` member.
    Handoff(HandoffItem),
    /// The `fork` member.
    Fork(ForkItem),
    /// The `thread_created` member.
    ThreadCreated(ThreadCreatedItem),
    /// The `secret_request` member.
    SecretRequest(SecretRequestItem),
    /// The `link_request` member.
    LinkRequest(LinkRequestItem),
    /// The `feedback_request` member.
    FeedbackRequest(FeedbackRequestItem),
    /// The `handoff_request` member.
    HandoffRequest(HandoffRequestItem),
    /// The `subagent` member.
    Subagent(SubagentItem),
    /// The `dynamic_tool` member.
    DynamicTool(DynamicToolItem),
}

impl serde::ser::Serialize for OrchestrationV2TurnItem {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Notification(item) => item.serialize(serializer),
            Self::UserMessage(item) => item.serialize(serializer),
            Self::AssistantMessage(item) => item.serialize(serializer),
            Self::Reasoning(item) => item.serialize(serializer),
            Self::ProposedPlan(item) => item.serialize(serializer),
            Self::TodoList(item) => item.serialize(serializer),
            Self::UserInputRequest(item) => item.serialize(serializer),
            Self::FileChange(item) => item.serialize(serializer),
            Self::CommandExecution(item) => item.serialize(serializer),
            Self::FileSearch(item) => item.serialize(serializer),
            Self::WebSearch(item) => item.serialize(serializer),
            Self::ApprovalRequest(item) => item.serialize(serializer),
            Self::Checkpoint(item) => item.serialize(serializer),
            Self::RunInterruptRequest(item) => item.serialize(serializer),
            Self::RunInterruptResult(item) => item.serialize(serializer),
            Self::SystemNotice(item) => item.serialize(serializer),
            Self::Error(item) => item.serialize(serializer),
            Self::Compaction(item) => item.serialize(serializer),
            Self::Handoff(item) => item.serialize(serializer),
            Self::Fork(item) => item.serialize(serializer),
            Self::ThreadCreated(item) => item.serialize(serializer),
            Self::SecretRequest(item) => item.serialize(serializer),
            Self::LinkRequest(item) => item.serialize(serializer),
            Self::FeedbackRequest(item) => item.serialize(serializer),
            Self::HandoffRequest(item) => item.serialize(serializer),
            Self::Subagent(item) => item.serialize(serializer),
            Self::DynamicTool(item) => item.serialize(serializer),
        }
    }
}

impl<'de> serde::Deserialize<'de> for OrchestrationV2TurnItem {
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
            "notification" => serde_json::from_value(Value::Object(map))
                .map(Self::Notification)
                .map_err(D::Error::custom),
            "user_message" => serde_json::from_value(Value::Object(map))
                .map(Self::UserMessage)
                .map_err(D::Error::custom),
            "assistant_message" => serde_json::from_value(Value::Object(map))
                .map(Self::AssistantMessage)
                .map_err(D::Error::custom),
            "reasoning" => serde_json::from_value(Value::Object(map))
                .map(Self::Reasoning)
                .map_err(D::Error::custom),
            "proposed_plan" => serde_json::from_value(Value::Object(map))
                .map(Self::ProposedPlan)
                .map_err(D::Error::custom),
            "todo_list" => serde_json::from_value(Value::Object(map))
                .map(Self::TodoList)
                .map_err(D::Error::custom),
            "user_input_request" => serde_json::from_value(Value::Object(map))
                .map(Self::UserInputRequest)
                .map_err(D::Error::custom),
            "file_change" => serde_json::from_value(Value::Object(map))
                .map(Self::FileChange)
                .map_err(D::Error::custom),
            "command_execution" => serde_json::from_value(Value::Object(map))
                .map(Self::CommandExecution)
                .map_err(D::Error::custom),
            "file_search" => serde_json::from_value(Value::Object(map))
                .map(Self::FileSearch)
                .map_err(D::Error::custom),
            "web_search" => serde_json::from_value(Value::Object(map))
                .map(Self::WebSearch)
                .map_err(D::Error::custom),
            "approval_request" => serde_json::from_value(Value::Object(map))
                .map(Self::ApprovalRequest)
                .map_err(D::Error::custom),
            "checkpoint" => serde_json::from_value(Value::Object(map))
                .map(Self::Checkpoint)
                .map_err(D::Error::custom),
            "run_interrupt_request" => serde_json::from_value(Value::Object(map))
                .map(Self::RunInterruptRequest)
                .map_err(D::Error::custom),
            "run_interrupt_result" => serde_json::from_value(Value::Object(map))
                .map(Self::RunInterruptResult)
                .map_err(D::Error::custom),
            "system_notice" => serde_json::from_value(Value::Object(map))
                .map(Self::SystemNotice)
                .map_err(D::Error::custom),
            "error" => serde_json::from_value(Value::Object(map))
                .map(Self::Error)
                .map_err(D::Error::custom),
            "compaction" => serde_json::from_value(Value::Object(map))
                .map(Self::Compaction)
                .map_err(D::Error::custom),
            "handoff" => serde_json::from_value(Value::Object(map))
                .map(Self::Handoff)
                .map_err(D::Error::custom),
            "fork" => serde_json::from_value(Value::Object(map))
                .map(Self::Fork)
                .map_err(D::Error::custom),
            "thread_created" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadCreated)
                .map_err(D::Error::custom),
            "secret_request" => serde_json::from_value(Value::Object(map))
                .map(Self::SecretRequest)
                .map_err(D::Error::custom),
            "link_request" => serde_json::from_value(Value::Object(map))
                .map(Self::LinkRequest)
                .map_err(D::Error::custom),
            "feedback_request" => serde_json::from_value(Value::Object(map))
                .map(Self::FeedbackRequest)
                .map_err(D::Error::custom),
            "handoff_request" => serde_json::from_value(Value::Object(map))
                .map(Self::HandoffRequest)
                .map_err(D::Error::custom),
            "subagent" => serde_json::from_value(Value::Object(map))
                .map(Self::Subagent)
                .map_err(D::Error::custom),
            "dynamic_tool" => serde_json::from_value(Value::Object(map))
                .map(Self::DynamicTool)
                .map_err(D::Error::custom),
            _ => Err(D::Error::custom(format!("unknown union member {tag:?}"))),
        }
    }
}

impl TaggedUnion for OrchestrationV2TurnItem {
    const TAG_KEY: &'static str = "type";

    fn is_known_tag(tag: &str) -> bool {
        TURN_ITEM_TAGS.contains(&tag)
    }
}
