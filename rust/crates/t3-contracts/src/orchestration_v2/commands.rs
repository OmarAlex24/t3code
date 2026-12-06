//! OrchestrationV2 commands (Wave 1B lane F1-06).

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::base::{GitRefName, NonNegativeInt, TrimmedNonEmptyString};
use crate::forward_compat::TaggedUnion;
use crate::ids::{CommandId, GuestMessageId, MessageId, ProjectId, RunId, ThreadId};

use super::projections::{
    OrchestrationV2Actor, OrchestrationV2CreationSource, OrchestrationV2DeliveryIntent,
    OrchestrationV2IdleCompaction, OrchestrationV2LiteralTrue,
    OrchestrationV2ProviderInteractionMode, OrchestrationV2RuntimeMode,
};

macro_rules! command_tag {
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

command_tag!(ThreadCreateTag, "thread.create");
command_tag!(ThreadArchiveTag, "thread.archive");
command_tag!(ThreadUnarchiveTag, "thread.unarchive");
command_tag!(ThreadDeleteTag, "thread.delete");
command_tag!(MessageDispatchTag, "message.dispatch");
command_tag!(RunInterruptTag, "run.interrupt");

/// The `thread.create` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCreateCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadCreateTag,
    /// The actor that issued the command.
    pub created_by: OrchestrationV2Actor,
    /// The surface that issued the command.
    pub creation_source: OrchestrationV2CreationSource,
    /// The command id.
    pub command_id: CommandId,
    /// The thread to create.
    pub thread_id: ThreadId,
    /// The project that holds the thread.
    pub project_id: ProjectId,
    /// The thread title.
    pub title: TrimmedNonEmptyString,
    /// Set once someone renames the project.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub title_renamed: Option<Option<bool>>,
    /// The requested model selection.
    pub model_selection: Map<String, Value>,
    /// The runtime mode.
    pub runtime_mode: OrchestrationV2RuntimeMode,
    /// The interaction mode.
    pub interaction_mode: OrchestrationV2ProviderInteractionMode,
    /// The git branch.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub branch: Option<GitRefName>,
    /// The worktree path.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub worktree_path: Option<TrimmedNonEmptyString>,
    /// MCP servers and skills this thread switches on or off.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_overrides: Option<Option<Map<String, Value>>>,
    /// Only the server sets this; a client's thread.create never carries one.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub link_origin: Option<Option<Map<String, Value>>>,
    /// Only the server sets this, with `linkOrigin`, for a linked environment's delegated task.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub delegated_from: Option<Option<Map<String, Value>>>,
    /// Only the server sets this, for a thread that is a workflow run's agent step.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow_run: Option<Option<Map<String, Value>>>,
    /// The imported native thread, when the command imports one.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub imported_native_thread: Option<Option<Map<String, Value>>>,
    /// The initial message that commits with the thread.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub initial_message: Option<Option<Map<String, Value>>>,
}

/// The `thread.archive` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadArchiveCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadArchiveTag,
    /// The command id.
    pub command_id: CommandId,
    /// The thread to archive.
    pub thread_id: ThreadId,
}

/// The `thread.unarchive` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadUnarchiveCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadUnarchiveTag,
    /// The command id.
    pub command_id: CommandId,
    /// The thread to unarchive.
    pub thread_id: ThreadId,
}

/// The `thread.delete` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDeleteCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: ThreadDeleteTag,
    /// The command id.
    pub command_id: CommandId,
    /// The thread to delete.
    pub thread_id: ThreadId,
    /// Delete only a thread with no runs and no messages; otherwise succeed without a change.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub only_if_unused: Option<Option<bool>>,
}

/// The `message.dispatch` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageDispatchCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: MessageDispatchTag,
    /// The notification payload, when this dispatch delivers one.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub notification: Option<Option<Map<String, Value>>>,
    /// Sends this pending guest message; the server uses the guest's text, not `text`.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub guest_message_id: Option<Option<GuestMessageId>>,
    /// The actor that issued the command.
    pub created_by: OrchestrationV2Actor,
    /// The surface that issued the command.
    pub creation_source: OrchestrationV2CreationSource,
    /// The scheduled task that produced the message.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub scheduled_task_id: Option<Option<crate::ids::ScheduledTaskId>>,
    /// The thread that sent this message on behalf of the user.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub sender_thread_id: Option<Option<ThreadId>>,
    /// The linked sender identity, when known.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_sender: Option<Option<Map<String, Value>>>,
    /// The idle compaction that produced the message.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub idle_compaction: Option<Option<OrchestrationV2IdleCompaction>>,
    /// Start a new provider session without the thread's earlier context. Never steers.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub fresh_context: Option<Option<bool>>,
    /// Asks the run for a result as data matching this JSON Schema. Never steers.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_schema: Option<Option<Map<String, Value>>>,
    /// The command id.
    pub command_id: CommandId,
    /// The thread that holds the message.
    pub thread_id: ThreadId,
    /// The message id.
    pub message_id: MessageId,
    /// The message text.
    pub text: String,
    /// The message context.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub context: Option<Option<Map<String, Value>>>,
    /// The message attachments.
    pub attachments: Vec<Value>,
    /// The title seed, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub title_seed: Option<Option<TrimmedNonEmptyString>>,
    /// The requested model selection.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub model_selection: Option<Option<Map<String, Value>>>,
    /// The source plan reference, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_plan_ref: Option<Option<Map<String, Value>>>,
    /// The run this restart continues, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub restart_continuation_of_run_id: Option<Option<RunId>>,
    /// The run this usage-limit continuation follows, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_limit_continuation_of_run_id: Option<Option<RunId>>,
    /// The run this manual continuation follows, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub manual_continuation_of_run_id: Option<Option<RunId>>,
    /// The run this steer follows up, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub steer_follow_up_of_run_id: Option<Option<RunId>>,
    /// The ordinal of the run this steer follows up.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub steer_follow_up_after_run_ordinal: Option<Option<NonNegativeInt>>,
    /// The usage-limit recovery request id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_limit_recovery_request_id: Option<Option<CommandId>>,
    /// The delivery intent.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub delivery_intent: Option<Option<OrchestrationV2DeliveryIntent>>,
    /// The sender asked for a separate turn; it is not an ordering barrier for a later auto send.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub explicit_queue: Option<Option<OrchestrationV2LiteralTrue>>,
    /// The delegated completion cohort.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub delegated_completion: Option<Option<Map<String, Value>>>,
    /// The dispatch mode.
    pub dispatch_mode: Map<String, Value>,
}

/// The `run.interrupt` member of `OrchestrationV2Command`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInterruptCommand {
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: RunInterruptTag,
    /// The command id.
    pub command_id: CommandId,
    /// The thread that holds the run.
    pub thread_id: ThreadId,
    /// The run to interrupt.
    pub run_id: RunId,
    /// The interrupt reason, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<Option<String>>,
    /// Hold the queue while interrupting.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub hold_queue: Option<Option<bool>>,
}

/// Every `type` tag of `OrchestrationV2Command` in TS declaration order.
pub const COMMAND_TAGS: &[&str] = &[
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

/// `OrchestrationV2Command`: the typed members plus every other listed tag kept opaque.
#[allow(clippy::large_enum_variant)] // wire-format union; sizes mirror the TS member shapes.
#[derive(Debug, Clone, PartialEq)]
pub enum OrchestrationV2Command {
    /// The `thread.create` member.
    ThreadCreate(ThreadCreateCommand),
    /// The `thread.archive` member.
    ThreadArchive(ThreadArchiveCommand),
    /// The `thread.unarchive` member.
    ThreadUnarchive(ThreadUnarchiveCommand),
    /// The `thread.delete` member.
    ThreadDelete(ThreadDeleteCommand),
    /// The `message.dispatch` member.
    MessageDispatch(MessageDispatchCommand),
    /// The `run.interrupt` member.
    RunInterrupt(RunInterruptCommand),
    /// A known tag this build does not type, kept as the raw object.
    Other(Map<String, Value>),
}

impl Serialize for OrchestrationV2Command {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::ThreadCreate(item) => item.serialize(serializer),
            Self::ThreadArchive(item) => item.serialize(serializer),
            Self::ThreadUnarchive(item) => item.serialize(serializer),
            Self::ThreadDelete(item) => item.serialize(serializer),
            Self::MessageDispatch(item) => item.serialize(serializer),
            Self::RunInterrupt(item) => item.serialize(serializer),
            Self::Other(map) => map.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for OrchestrationV2Command {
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
            "thread.create" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadCreate)
                .map_err(D::Error::custom),
            "thread.archive" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadArchive)
                .map_err(D::Error::custom),
            "thread.unarchive" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadUnarchive)
                .map_err(D::Error::custom),
            "thread.delete" => serde_json::from_value(Value::Object(map))
                .map(Self::ThreadDelete)
                .map_err(D::Error::custom),
            "message.dispatch" => serde_json::from_value(Value::Object(map))
                .map(Self::MessageDispatch)
                .map_err(D::Error::custom),
            "run.interrupt" => serde_json::from_value(Value::Object(map))
                .map(Self::RunInterrupt)
                .map_err(D::Error::custom),
            _ if COMMAND_TAGS.contains(&tag.as_str()) => Ok(Self::Other(map)),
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
