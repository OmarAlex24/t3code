//! OrchestrationV2 projections (Wave 1B lane F1-06).

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::base::{
    ContractError, GitRefName, NonNegativeInt, PositiveInt, TrimmedNonEmptyString, WireString,
};
use crate::datetime::DateTimeUtc;
use crate::forward_compat::TaggedUnion;
use crate::ids::{
    CheckpointId, CheckpointScopeId, CommandId, MessageId, NodeId, ProjectId, ProviderThreadId,
    ProviderTurnId, RunAttemptId, RunId, ScheduledTaskId, ThreadId, TurnItemId,
};

/// `Schema.Literals(["user", "agent", "system"])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2Actor {
    /// The `user` literal.
    #[serde(rename = "user")]
    User,
    /// The `agent` literal.
    #[serde(rename = "agent")]
    Agent,
    /// The `system` literal.
    #[serde(rename = "system")]
    System,
}

/// `Schema.Literals(["web", "mobile", "mcp", "provider", "server"])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2CreationSource {
    /// The `web` literal.
    #[serde(rename = "web")]
    Web,
    /// The `mobile` literal.
    #[serde(rename = "mobile")]
    Mobile,
    /// The `mcp` literal.
    #[serde(rename = "mcp")]
    Mcp,
    /// The `provider` literal.
    #[serde(rename = "provider")]
    Provider,
    /// The `server` literal.
    #[serde(rename = "server")]
    Server,
}

/// `ThreadEnvMode` from `packages/contracts/src/environment.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2ThreadEnvMode {
    /// The `local` literal.
    #[serde(rename = "local")]
    Local,
    /// The `worktree` literal.
    #[serde(rename = "worktree")]
    Worktree,
}

/// `RuntimeMode` from `packages/contracts/src/providerPolicy.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2RuntimeMode {
    /// The `approval-required` literal.
    #[serde(rename = "approval-required")]
    ApprovalRequired,
    /// The `auto-accept-edits` literal.
    #[serde(rename = "auto-accept-edits")]
    AutoAcceptEdits,
    /// The `auto` literal.
    #[serde(rename = "auto")]
    Auto,
    /// The `full-access` literal.
    #[serde(rename = "full-access")]
    FullAccess,
}

/// `ProviderInteractionMode` from `packages/contracts/src/providerPolicy.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2ProviderInteractionMode {
    /// The `default` literal.
    #[serde(rename = "default")]
    Default,
    /// The `plan` literal.
    #[serde(rename = "plan")]
    Plan,
}

/// `ToolActivitySurface` from `packages/contracts/src/providerRuntime.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2ToolActivitySurface {
    /// The `browser` literal.
    #[serde(rename = "browser")]
    Browser,
    /// The `computer` literal.
    #[serde(rename = "computer")]
    Computer,
}

/// `Schema.Literals(["beforeCacheExpires", "onReturn"])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2IdleCompaction {
    /// The `beforeCacheExpires` literal.
    #[serde(rename = "beforeCacheExpires")]
    BeforeCacheExpires,
    /// The `onReturn` literal.
    #[serde(rename = "onReturn")]
    OnReturn,
}

/// The `role` literal union of `OrchestrationV2ConversationMessage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2MessageRole {
    /// The `user` literal.
    #[serde(rename = "user")]
    User,
    /// The `assistant` literal.
    #[serde(rename = "assistant")]
    Assistant,
    /// The `system` literal.
    #[serde(rename = "system")]
    System,
}

/// `Schema.Literals(["turn_start", "queued_turn", "steer", "promoted_queued_to_steer"])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2UserMessageInputIntent {
    /// The `turn_start` literal.
    #[serde(rename = "turn_start")]
    TurnStart,
    /// The `queued_turn` literal.
    #[serde(rename = "queued_turn")]
    QueuedTurn,
    /// The `steer` literal.
    #[serde(rename = "steer")]
    Steer,
    /// The `promoted_queued_to_steer` literal.
    #[serde(rename = "promoted_queued_to_steer")]
    PromotedQueuedToSteer,
}

/// The private `AssistantMessagePhase` literal union.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2AssistantMessagePhase {
    /// The `commentary` literal.
    #[serde(rename = "commentary")]
    Commentary,
    /// The `partial_answer` literal.
    #[serde(rename = "partial_answer")]
    PartialAnswer,
    /// The `final_answer` literal.
    #[serde(rename = "final_answer")]
    FinalAnswer,
}

/// The `deliveryIntent` literal union of `message.dispatch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2DeliveryIntent {
    /// The `auto` literal.
    #[serde(rename = "auto")]
    Auto,
    /// The `steer` literal.
    #[serde(rename = "steer")]
    Steer,
    /// The `restart` literal.
    #[serde(rename = "restart")]
    Restart,
}

/// `Schema.Literals(["native", "v1_import"])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2ThreadHistoryOrigin {
    /// The `native` literal.
    #[serde(rename = "native")]
    Native,
    /// The `v1_import` literal.
    #[serde(rename = "v1_import")]
    V1Import,
}

/// `Schema.Literals(["preparing", "queued", "starting", "running", "waiting", "completed", "interrupted", "failed", "cancelled", "rolled_back"])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2RunStatus {
    /// The `preparing` literal.
    #[serde(rename = "preparing")]
    Preparing,
    /// The `queued` literal.
    #[serde(rename = "queued")]
    Queued,
    /// The `starting` literal.
    #[serde(rename = "starting")]
    Starting,
    /// The `running` literal.
    #[serde(rename = "running")]
    Running,
    /// The `waiting` literal.
    #[serde(rename = "waiting")]
    Waiting,
    /// The `completed` literal.
    #[serde(rename = "completed")]
    Completed,
    /// The `interrupted` literal.
    #[serde(rename = "interrupted")]
    Interrupted,
    /// The `failed` literal.
    #[serde(rename = "failed")]
    Failed,
    /// The `cancelled` literal.
    #[serde(rename = "cancelled")]
    Cancelled,
    /// The `rolled_back` literal.
    #[serde(rename = "rolled_back")]
    RolledBack,
}

/// `OrchestrationV2ShellThreadStatus`: `idle` plus every run status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2ShellThreadStatus {
    /// The `idle` literal.
    #[serde(rename = "idle")]
    Idle,
    /// The `preparing` literal.
    #[serde(rename = "preparing")]
    Preparing,
    /// The `queued` literal.
    #[serde(rename = "queued")]
    Queued,
    /// The `starting` literal.
    #[serde(rename = "starting")]
    Starting,
    /// The `running` literal.
    #[serde(rename = "running")]
    Running,
    /// The `waiting` literal.
    #[serde(rename = "waiting")]
    Waiting,
    /// The `completed` literal.
    #[serde(rename = "completed")]
    Completed,
    /// The `interrupted` literal.
    #[serde(rename = "interrupted")]
    Interrupted,
    /// The `failed` literal.
    #[serde(rename = "failed")]
    Failed,
    /// The `cancelled` literal.
    #[serde(rename = "cancelled")]
    Cancelled,
    /// The `rolled_back` literal.
    #[serde(rename = "rolled_back")]
    RolledBack,
}

/// The `activityRunStatus` literal union of `OrchestrationV2ThreadShell`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2ActivityRunStatus {
    /// The `preparing` literal.
    #[serde(rename = "preparing")]
    Preparing,
    /// The `starting` literal.
    #[serde(rename = "starting")]
    Starting,
    /// The `running` literal.
    #[serde(rename = "running")]
    Running,
    /// The `waiting` literal.
    #[serde(rename = "waiting")]
    Waiting,
}

/// `Schema.Literals(["pending", "running", "completed", "interrupted", "failed", "cancelled"])` of `OrchestrationV2ProviderTurn`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2ProviderTurnStatus {
    /// The `pending` literal.
    #[serde(rename = "pending")]
    Pending,
    /// The `running` literal.
    #[serde(rename = "running")]
    Running,
    /// The `completed` literal.
    #[serde(rename = "completed")]
    Completed,
    /// The `interrupted` literal.
    #[serde(rename = "interrupted")]
    Interrupted,
    /// The `failed` literal.
    #[serde(rename = "failed")]
    Failed,
    /// The `cancelled` literal.
    #[serde(rename = "cancelled")]
    Cancelled,
}

/// `Schema.Literals(["idle", "pending", "running", "waiting", "completed", "failed", "cancelled", "interrupted"])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2TurnItemStatus {
    /// The `idle` literal.
    #[serde(rename = "idle")]
    Idle,
    /// The `pending` literal.
    #[serde(rename = "pending")]
    Pending,
    /// The `running` literal.
    #[serde(rename = "running")]
    Running,
    /// The `waiting` literal.
    #[serde(rename = "waiting")]
    Waiting,
    /// The `completed` literal.
    #[serde(rename = "completed")]
    Completed,
    /// The `failed` literal.
    #[serde(rename = "failed")]
    Failed,
    /// The `cancelled` literal.
    #[serde(rename = "cancelled")]
    Cancelled,
    /// The `interrupted` literal.
    #[serde(rename = "interrupted")]
    Interrupted,
}

/// `Schema.Literals(["ready", "missing", "error", "stale"])` of `OrchestrationV2Checkpoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2CheckpointStatus {
    /// The `ready` literal.
    #[serde(rename = "ready")]
    Ready,
    /// The `missing` literal.
    #[serde(rename = "missing")]
    Missing,
    /// The `error` literal.
    #[serde(rename = "error")]
    Error,
    /// The `stale` literal.
    #[serde(rename = "stale")]
    Stale,
}

/// `Schema.Literals(["usage_limit", "provider_error", "transport_error", "permission_error", "validation_error", "unknown"])`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2ProviderFailureClass {
    /// The `usage_limit` literal.
    #[serde(rename = "usage_limit")]
    UsageLimit,
    /// The `provider_error` literal.
    #[serde(rename = "provider_error")]
    ProviderError,
    /// The `transport_error` literal.
    #[serde(rename = "transport_error")]
    TransportError,
    /// The `permission_error` literal.
    #[serde(rename = "permission_error")]
    PermissionError,
    /// The `validation_error` literal.
    #[serde(rename = "validation_error")]
    ValidationError,
    /// The `unknown` literal.
    #[serde(rename = "unknown")]
    Unknown,
}

/// `Schema.Literals(["settled", "active"])` of the `settledOverride` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2SettledOverride {
    /// The `settled` literal.
    #[serde(rename = "settled")]
    Settled,
    /// The `active` literal.
    #[serde(rename = "active")]
    Active,
}

/// `Schema.Literal(true)`: only `true` decodes; encodes as `true`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OrchestrationV2LiteralTrue;

impl Serialize for OrchestrationV2LiteralTrue {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_bool(true)
    }
}

impl<'de> Deserialize<'de> for OrchestrationV2LiteralTrue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        if bool::deserialize(deserializer)? {
            Ok(Self)
        } else {
            Err(D::Error::custom("expected true"))
        }
    }
}

/// `Schema.Literal("async")` of the `delivery` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrchestrationV2LiteralAsync {
    /// The `async` literal.
    #[serde(rename = "async")]
    Async,
}

macro_rules! provider_slug {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        pub struct $name(String);

        impl $name {
            /// Decodes a raw string: trim JS whitespace, then the slug checks (max 64 chars, `[a-zA-Z][a-zA-Z0-9_-]*`).
            fn decode_slug(raw: &str) -> Result<Self, ContractError> {
                let trimmed = <TrimmedNonEmptyString as WireString>::decode(raw)?;
                let value = trimmed.as_str();
                let valid = !value.is_empty()
                    && value.len() <= 64
                    && value.as_bytes()[0].is_ascii_alphabetic()
                    && value
                        .as_bytes()
                        .iter()
                        .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte == b'-');
                if valid {
                    Ok($name(value.to_string()))
                } else {
                    Err(ContractError::UnknownLiteral(value.to_string()))
                }
            }
        }

        impl AsRef<str> for $name {
            /// The wrapped string value.
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                let raw = String::deserialize(deserializer).map_err(D::Error::custom)?;
                Self::decode_slug(&raw).map_err(D::Error::custom)
            }
        }
    };
}

provider_slug!(ProviderInstanceId);
provider_slug!(ProviderDriverKind);

/// `Schema.optional(StoredThreadTags)`: absent stays absent; anything that is not an array of
/// strings decodes as `[]` (`catchDecoding`).
mod lenient_tags {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    /// Encodes the present value; absent stays absent via `skip_serializing_if`.
    #[allow(clippy::ref_option)] // serde `with` codegen passes `&Option<T>` directly.
    pub fn serialize<S>(value: &Option<Vec<String>>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        value.serialize(serializer)
    }

    /// Decodes arrays of strings; every other present value decodes as `[]`.
    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Value::deserialize(deserializer)?;
        let Value::Array(items) = &raw else {
            return Ok(Some(Vec::new()));
        };
        let mut tags = Vec::with_capacity(items.len());
        for item in items {
            match item.as_str() {
                Some(tag) => tags.push(tag.to_string()),
                None => return Ok(Some(Vec::new())),
            }
        }
        Ok(Some(tags))
    }
}

/// Serializes `f64` fields with `crate::js::JsNumber` output (integral values print without `.0`).
mod finite_js_number {
    use serde::{Serialize, Serializer};

    use crate::js::JsNumber;

    /// Encodes a finite number the way JS `JSON.stringify` prints it.
    #[allow(clippy::trivially_copy_pass_by_ref)] // serde `serialize_with` passes the field by reference.
    pub fn serialize<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        JsNumber(*value).serialize(serializer)
    }

    /// Encodes `Some(v)` as a JS number and `None` as JSON `null`.
    #[allow(clippy::ref_option)] // serde `serialize_with` on an `Option<f64>` field passes `&Option<f64>`.
    pub fn serialize_option<S>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(inner) => serialize(inner, serializer),
            None => serializer.serialize_none(),
        }
    }
}

/// The `picks` element of `OrchestrationV2ThreadOpens`: a lowercase palette query and its open time.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ThreadOpenPick {
    /// The palette query, at most 32 UTF-16 code units.
    pub query: String,
    /// The open instant in epoch milliseconds.
    #[serde(serialize_with = "finite_js_number::serialize")]
    pub at: f64,
}

impl<'de> Deserialize<'de> for OrchestrationV2ThreadOpenPick {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct PickWire {
            query: String,
            at: f64,
        }
        let wire = PickWire::deserialize(deserializer)?;
        if crate::js::js_length(&wire.query) > 32 {
            return Err(D::Error::custom(
                "query is longer than 32 UTF-16 code units",
            ));
        }
        if !wire.at.is_finite() {
            return Err(D::Error::custom("expected a finite number for `at`"));
        }
        Ok(Self {
            query: wire.query,
            at: wire.at,
        })
    }
}

/// `OrchestrationV2ThreadOpens` from `packages/contracts/src/orchestrationV2.ts`: open stats
/// that rank search results; unknown keys are dropped.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ThreadOpens {
    /// The latest open time for recency sorting, in epoch milliseconds.
    #[serde(serialize_with = "finite_js_number::serialize")]
    pub opened_at: f64,
    /// The halving anchor; the score halves every two weeks as of `scored_at ?? opened_at`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "finite_js_number::serialize_option"
    )]
    pub scored_at: Option<f64>,
    /// The open count, halved every two weeks, at least zero.
    #[serde(serialize_with = "finite_js_number::serialize")]
    pub score: f64,
    /// Lowercase palette queries, newest first, at most three.
    pub picks: Vec<OrchestrationV2ThreadOpenPick>,
}

impl<'de> Deserialize<'de> for OrchestrationV2ThreadOpens {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct OpensWire {
            opened_at: f64,
            #[serde(default)]
            scored_at: Option<Value>,
            score: f64,
            picks: Vec<OrchestrationV2ThreadOpenPick>,
        }
        let wire = OpensWire::deserialize(deserializer)?;
        if !wire.opened_at.is_finite() {
            return Err(D::Error::custom("expected a finite number for `openedAt`"));
        }
        let scored_at = match wire.scored_at {
            None => None,
            Some(Value::Null) => {
                return Err(D::Error::custom("expected a finite number for `scoredAt`"));
            }
            Some(raw) => {
                let value = serde_json::from_value::<f64>(raw)
                    .map_err(|_| D::Error::custom("expected a finite number for `scoredAt`"))?;
                if !value.is_finite() {
                    return Err(D::Error::custom("expected a finite number for `scoredAt`"));
                }
                Some(value)
            }
        };
        if !wire.score.is_finite() {
            return Err(D::Error::custom("expected a finite number for `score`"));
        }
        if wire.score < 0.0 {
            return Err(D::Error::custom("expected `score` >= 0"));
        }
        if wire.picks.len() > 3 {
            return Err(D::Error::custom("expected at most 3 `picks`"));
        }
        Ok(Self {
            opened_at: wire.opened_at,
            scored_at,
            score: wire.score,
            picks: wire.picks,
        })
    }
}

/// `Schema.optional(LenientThreadOpens)`: absent stays absent; `null`, a wrong type, and any
/// constraint violation decode as `null` (`catchDecoding`), valid objects decode in full.
mod lenient_opens {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    use super::OrchestrationV2ThreadOpens;

    /// Encodes the present value; absent stays absent via `skip_serializing_if`.
    #[allow(clippy::ref_option)] // serde `with` codegen passes `&Option<T>` directly.
    pub fn serialize<S>(
        value: &Option<Option<OrchestrationV2ThreadOpens>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        value.serialize(serializer)
    }

    /// Decodes valid opens; `null`, wrong types, and failed constraints decode as `null`.
    pub fn deserialize<'de, D>(
        deserializer: D,
    ) -> Result<Option<Option<OrchestrationV2ThreadOpens>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Value::deserialize(deserializer)?;
        Ok(Some(serde_json::from_value(raw).ok()))
    }
}

/// `Schema.optional(Array(T)).pipe(Schema.withDecodingDefault([]))` with passthrough elements:
/// missing and `null` decode as `[]`, arrays pass through, anything else fails.
mod lenient_default_array {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    /// Encodes every element.
    pub fn serialize<S>(values: &[Value], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        values.serialize(serializer)
    }

    /// Decodes `null` or missing as `[]`; arrays pass through; other values fail.
    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<Value>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Value::deserialize(deserializer)?;
        match raw {
            Value::Null => Ok(Vec::new()),
            Value::Array(items) => Ok(items),
            _ => Err(<D::Error as serde::de::Error>::custom("expected an array")),
        }
    }
}

/// `Schema.optional(Array(ProviderInstanceId)).pipe(Schema.withDecodingDefault([]))`: missing and
/// `null` decode as `[]`, arrays decode each element strictly, anything else fails.
mod lenient_default_slug_array {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use serde_json::Value;

    use super::ProviderInstanceId;

    /// Encodes every element.
    pub fn serialize<S>(values: &[ProviderInstanceId], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        values.serialize(serializer)
    }

    /// Decodes `null` or missing as `[]`; arrays decode elements strictly; other values fail.
    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<ProviderInstanceId>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Value::deserialize(deserializer)?;
        match raw {
            Value::Null => Ok(Vec::new()),
            Value::Array(items) => items
                .iter()
                .map(|item| {
                    serde_json::from_value::<ProviderInstanceId>(item.clone())
                        .map_err(serde::de::Error::custom)
                })
                .collect(),
            _ => Err(serde::de::Error::custom("expected an array")),
        }
    }
}

/// `OrchestrationProjectShell` from `packages/contracts/src/orchestrationProject.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationProjectShell {
    /// The project id.
    pub id: ProjectId,
    /// The project title.
    pub title: TrimmedNonEmptyString,
    /// Set once someone renames the project.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub has_custom_title: Option<Option<bool>>,
    /// The workspace root folder.
    pub workspace_root: TrimmedNonEmptyString,
    /// The linked repository identity, when known.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub repository_identity: Option<Option<Map<String, Value>>>,
    /// The project's default model selection; `null` means the provider default.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub default_model_selection: Option<Map<String, Value>>,
    /// The default thread environment mode.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub default_thread_env_mode: Option<Option<OrchestrationV2ThreadEnvMode>>,
    /// Opt-in background sync of the checkout.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub auto_pull: Option<Option<bool>>,
    /// The favicon path override.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub favicon_path: Option<Option<TrimmedNonEmptyString>>,
    /// The received project icon.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_icon: Option<Option<Map<String, Value>>>,
    /// The project scripts.
    pub scripts: Vec<Value>,
    /// The tracked folders; absent means a single-folder project.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tracked_folders: Option<Option<Vec<Value>>>,
    /// When the project was pinned.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub pinned_at: Option<Option<String>>,
    /// When the project was archived.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub archived_at: Option<Option<String>>,
    /// The creation instant.
    pub created_at: String,
    /// The last update instant.
    pub updated_at: String,
}

/// `OrchestrationV2ConversationMessage` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ConversationMessage {
    /// The notification payload, when this message came from one.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub notification: Option<Option<Map<String, Value>>>,
    /// The actor that created the message.
    pub created_by: OrchestrationV2Actor,
    /// The surface that created the message.
    pub creation_source: OrchestrationV2CreationSource,
    /// The scheduled task that produced the message.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub scheduled_task_id: Option<Option<ScheduledTaskId>>,
    /// A message that named no model; it runs on the thread's selection at start.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub follows_thread_selection: Option<Option<OrchestrationV2LiteralTrue>>,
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
    /// The message is the script a provider-native workflow run executes, not prose.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow_script: Option<Option<bool>>,
    /// The message id.
    pub id: MessageId,
    /// The thread that holds the message.
    pub thread_id: ThreadId,
    /// The run the message belongs to, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_id: Option<RunId>,
    /// The node the message belongs to, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub node_id: Option<NodeId>,
    /// The message role.
    pub role: OrchestrationV2MessageRole,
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
    /// Whether the message is still streaming.
    pub streaming: bool,
    /// The creation instant.
    pub created_at: DateTimeUtc,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The delegated completion cohort, when this message completes one.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub delegated_completion: Option<Option<Map<String, Value>>>,
}

/// `OrchestrationV2ProviderTurn` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ProviderTurn {
    /// The provider turn id.
    pub id: ProviderTurnId,
    /// The provider thread that holds the turn.
    pub provider_thread_id: ProviderThreadId,
    /// The node the turn belongs to.
    pub node_id: NodeId,
    /// The run attempt that produced the turn, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub run_attempt_id: Option<RunAttemptId>,
    /// The native turn reference.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub native_turn_ref: Option<Map<String, Value>>,
    /// The native session that held this turn.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub native_thread_ref: Option<Option<Map<String, Value>>>,
    /// The turn ordinal within the attempt.
    pub ordinal: PositiveInt,
    /// The turn status.
    pub status: OrchestrationV2ProviderTurnStatus,
    /// The turn start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The turn completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The turn token usage.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub token_usage: Option<Option<Map<String, Value>>>,
    /// The per-turn token usage.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub turn_token_usage: Option<Option<Map<String, Value>>>,
    /// The model the provider reported running this turn's root agent.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub model: Option<Option<TrimmedNonEmptyString>>,
    /// True when the provider dropped this turn's request before persisting it to native history.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub prompt_dropped: Option<Option<OrchestrationV2LiteralTrue>>,
}

/// `OrchestrationV2Run` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2Run {
    /// The run id.
    pub id: RunId,
    /// The thread that holds the run.
    pub thread_id: ThreadId,
    /// The run ordinal within the thread.
    pub ordinal: PositiveInt,
    /// The provider instance the run targets.
    pub provider_instance_id: ProviderInstanceId,
    /// The requested model selection.
    pub model_selection: Map<String, Value>,
    /// The provider thread the run uses, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub provider_thread_id: Option<ProviderThreadId>,
    /// The user message that started the run.
    pub user_message_id: MessageId,
    /// The root node of the run, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub root_node_id: Option<NodeId>,
    /// The active attempt of the run, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub active_attempt_id: Option<RunAttemptId>,
    /// The run status.
    pub status: OrchestrationV2RunStatus,
    /// The position in the queue, when queued.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub queue_position: Option<Option<PositiveInt>>,
    /// Whether the queue is held for this run.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub queue_held: Option<Option<bool>>,
    /// The sender asked for a separate turn; it is not an ordering barrier for a later auto send.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub explicit_queue: Option<Option<OrchestrationV2LiteralTrue>>,
    /// The run this steer waits for, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub steer_when_ready_run_id: Option<Option<RunId>>,
    /// The request instant.
    pub requested_at: DateTimeUtc,
    /// The start instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub started_at: Option<DateTimeUtc>,
    /// The completion instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub completed_at: Option<DateTimeUtc>,
    /// The checkpoint id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub checkpoint_id: Option<CheckpointId>,
    /// The context handoff id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub context_handoff_id: Option<crate::ids::ContextHandoffId>,
    /// The run this restart continues, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub restart_continuation_of_run_id: Option<Option<RunId>>,
    /// The run this manual continuation follows, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub manual_continuation_of_run_id: Option<Option<RunId>>,
    /// The run this usage-limit continuation follows, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_limit_continuation_of_run_id: Option<Option<RunId>>,
    /// The delegated task id, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub delegated_task_id: Option<Option<NodeId>>,
    /// The work start instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub work_started_at: Option<Option<DateTimeUtc>>,
    /// The background work cancelled when this run restarted.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub restart_cancelled_background_work: Option<Option<Vec<Value>>>,
    /// The source plan reference.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_plan_ref: Option<Option<Map<String, Value>>>,
    /// The delegated completion cohort.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub delegated_completion: Option<Option<Map<String, Value>>>,
    /// The workspace preparation strategy.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub workspace_preparation: Option<Option<Map<String, Value>>>,
    /// Starts a new provider conversation; earlier runs stay visible but never reach the provider.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub fresh_context: Option<Option<bool>>,
    /// The JSON Schema of the result this run was asked to return as data.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_schema: Option<Option<Map<String, Value>>>,
    /// The run output, written by its own event.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub output: Option<Option<Map<String, Value>>>,
}

/// `OrchestrationV2AppThread` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2AppThread {
    /// The actor that created the thread.
    pub created_by: OrchestrationV2Actor,
    /// The surface that created the thread.
    pub creation_source: OrchestrationV2CreationSource,
    /// The thread id.
    pub id: ThreadId,
    /// The project that holds the thread.
    pub project_id: ProjectId,
    /// The thread title.
    pub title: TrimmedNonEmptyString,
    /// The provider instance the thread targets.
    pub provider_instance_id: ProviderInstanceId,
    /// The thread's model selection.
    pub model_selection: Map<String, Value>,
    /// The thread's runtime mode.
    pub runtime_mode: OrchestrationV2RuntimeMode,
    /// The thread's interaction mode.
    pub interaction_mode: OrchestrationV2ProviderInteractionMode,
    /// The thread's git branch.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub branch: Option<GitRefName>,
    /// The thread's worktree path.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub worktree_path: Option<TrimmedNonEmptyString>,
    /// The linked pull request.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_pull_request: Option<Option<Map<String, Value>>>,
    /// The pull requests linked to the thread.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub pull_requests: Option<Option<Vec<Value>>>,
    /// The pull request linked to the branch.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub branch_pull_request: Option<Option<Map<String, Value>>>,
    /// Issues linked to this thread.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub issues: Option<Option<Vec<Value>>>,
    /// The active provider thread, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub active_provider_thread_id: Option<ProviderThreadId>,
    /// Where the thread's history comes from.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub history_origin: Option<Option<OrchestrationV2ThreadHistoryOrigin>>,
    /// The linked environment that started this work here.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub link_origin: Option<Option<Map<String, Value>>>,
    /// The delegated-from identity, when this thread is a delegated task.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub delegated_from: Option<Option<Map<String, Value>>>,
    /// The workflow run origin, when this thread is a workflow step.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow_run: Option<Option<Map<String, Value>>>,
    /// The thread handoff record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub handoff: Option<Option<Map<String, Value>>>,
    /// The thread lineage.
    pub lineage: Map<String, Value>,
    /// Where this thread forked from, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub forked_from: Option<Map<String, Value>>,
    /// The creation instant.
    pub created_at: DateTimeUtc,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The archive instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub archived_at: Option<DateTimeUtc>,
    /// The settled override; missing reads as `null`.
    #[serde(default, with = "crate::forward_compat::required_nullable")]
    pub settled_override: Option<OrchestrationV2SettledOverride>,
    /// The settled instant; missing reads as `null`.
    #[serde(default, with = "crate::forward_compat::required_nullable")]
    pub settled_at: Option<DateTimeUtc>,
    /// The unsettled instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub unsettled_at: Option<Option<DateTimeUtc>>,
    /// The snoozed-until instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub snoozed_until: Option<Option<DateTimeUtc>>,
    /// The snoozed instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub snoozed_at: Option<Option<DateTimeUtc>>,
    /// The last snooze wake instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_snooze_wake_at: Option<Option<DateTimeUtc>>,
    /// The limit recovery record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit_recovery: Option<Option<Map<String, Value>>>,
    /// The guest share record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub guest_share: Option<Option<Map<String, Value>>>,
    /// The pinned instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub pinned_at: Option<Option<DateTimeUtc>>,
    /// When auto-settle was disabled.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub auto_settle_disabled_at: Option<Option<DateTimeUtc>>,
    /// The pin order key.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub pin_order_key: Option<Option<TrimmedNonEmptyString>>,
    /// The active order key.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub active_order_key: Option<Option<TrimmedNonEmptyString>>,
    /// The thread tags; absent reads as empty.
    #[serde(
        default,
        with = "lenient_tags",
        skip_serializing_if = "Option::is_none"
    )]
    pub tags: Option<Vec<String>>,
    /// MCP servers and skills this thread switches on or off.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_overrides: Option<Option<Map<String, Value>>>,
    /// The last visit instant; missing reads as `null`.
    #[serde(default, with = "crate::forward_compat::required_nullable")]
    pub last_visited_at: Option<DateTimeUtc>,
    /// The visit opens record.
    #[serde(
        default,
        with = "lenient_opens",
        skip_serializing_if = "Option::is_none"
    )]
    pub opens: Option<Option<OrchestrationV2ThreadOpens>>,
    /// The title regeneration record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub title_regeneration: Option<Option<Map<String, Value>>>,
    /// The last title regeneration record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_title_regeneration: Option<Option<Map<String, Value>>>,
    /// Set by a rename or a naming launch until a generated title replaces it.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub title_renamed: Option<Option<bool>>,
    /// The rollback request id, when a rollback is pending.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub rollback_request_id: Option<Option<CommandId>>,
    /// The rollback failure record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub rollback_failure: Option<Option<Map<String, Value>>>,
    /// Repositories a completed rewind left as they were.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub rollback_unrestored: Option<Option<Map<String, Value>>>,
    /// The delete instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub deleted_at: Option<DateTimeUtc>,
}

/// `OrchestrationV2ThreadShell` from `packages/contracts/src/orchestrationV2.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestrationV2ThreadShell {
    /// The actor that created the thread.
    pub created_by: OrchestrationV2Actor,
    /// The surface that created the thread.
    pub creation_source: OrchestrationV2CreationSource,
    /// The thread id.
    pub id: ThreadId,
    /// The project that holds the thread.
    pub project_id: ProjectId,
    /// The thread title.
    pub title: String,
    /// The provider instance the thread targets.
    pub provider_instance_id: ProviderInstanceId,
    /// The thread's model selection.
    pub model_selection: Map<String, Value>,
    /// The thread's runtime mode.
    pub runtime_mode: OrchestrationV2RuntimeMode,
    /// The thread's interaction mode.
    pub interaction_mode: OrchestrationV2ProviderInteractionMode,
    /// The thread's git branch.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub branch: Option<GitRefName>,
    /// The thread's worktree path.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub worktree_path: Option<TrimmedNonEmptyString>,
    /// The linked pull request.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub linked_pull_request: Option<Option<Map<String, Value>>>,
    /// The pull requests linked to the thread.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub pull_requests: Option<Option<Vec<Value>>>,
    /// The pull request linked to the branch.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub branch_pull_request: Option<Option<Map<String, Value>>>,
    /// Issues linked to this thread.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub issues: Option<Option<Vec<Value>>>,
    /// The thread lineage.
    pub lineage: Map<String, Value>,
    /// Where this thread forked from, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub forked_from: Option<Map<String, Value>>,
    /// The active provider thread, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub active_provider_thread_id: Option<ProviderThreadId>,
    /// Where the thread's history comes from.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub history_origin: Option<Option<OrchestrationV2ThreadHistoryOrigin>>,
    /// The linked environment that started this work here.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub link_origin: Option<Option<Map<String, Value>>>,
    /// The delegated-from identity, when this thread is a delegated task.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub delegated_from: Option<Option<Map<String, Value>>>,
    /// The workflow run origin, when this thread is a workflow step.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow_run: Option<Option<Map<String, Value>>>,
    /// The thread handoff record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub handoff: Option<Option<Map<String, Value>>>,
    /// The latest run id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub latest_run_id: Option<RunId>,
    /// The latest run request instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub latest_run_requested_at: Option<Option<DateTimeUtc>>,
    /// The latest run start instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub latest_run_started_at: Option<Option<DateTimeUtc>>,
    /// The latest run completion instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub latest_run_completed_at: Option<Option<DateTimeUtc>>,
    /// Whether the latest run has a stop request.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub latest_run_stop_requested: Option<Option<bool>>,
    /// The latest run answers a background-work progress wake, like a Monitor line, not a terminal one.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub latest_run_background_wake: Option<Option<bool>>,
    /// The active run id, when any.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub active_run_id: Option<RunId>,
    /// The activity run start instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub activity_run_started_at: Option<Option<DateTimeUtc>>,
    /// The activity run status.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub activity_run_status: Option<Option<OrchestrationV2ActivityRunStatus>>,
    /// Whether the thread is blocked on a thread wait.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub blocked_on_thread_wait: Option<Option<bool>>,
    /// The shell status.
    pub status: OrchestrationV2ShellThreadStatus,
    /// The last error message.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_error: Option<Option<String>>,
    /// The last error class.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_error_class: Option<Option<OrchestrationV2ProviderFailureClass>>,
    /// The last error code.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_error_code: Option<Option<String>>,
    /// When the usage limit resets.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_limit_reset_at: Option<Option<String>>,
    /// The pending runtime request summary.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub pending_runtime_request: Option<Map<String, Value>>,
    /// Guest messages waiting for the owner to send or dismiss.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub pending_guest_message_count: Option<Option<NonNegativeInt>>,
    /// The latest visible message summary.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub latest_visible_message: Option<Map<String, Value>>,
    /// The latest user message instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub latest_user_message_at: Option<DateTimeUtc>,
    /// The latest user-authored message instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub latest_user_authored_message_at: Option<Option<DateTimeUtc>>,
    /// Whether the thread has an actionable proposed plan.
    pub has_actionable_proposed_plan: bool,
    /// The pending background tasks; missing reads as `[]`.
    #[serde(default, with = "lenient_default_array")]
    pub pending_background_tasks: Vec<Value>,
    /// Active subagents currently running on this thread.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub running_subagent_count: Option<Option<NonNegativeInt>>,
    /// The provider instance history; missing reads as `[]`.
    #[serde(default, with = "lenient_default_slug_array")]
    pub provider_instance_history: Vec<ProviderInstanceId>,
    /// The provider goal record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub goal: Option<Option<Map<String, Value>>>,
    /// The item count.
    pub item_count: NonNegativeInt,
    /// The visible item count.
    pub visible_item_count: NonNegativeInt,
    /// The creation instant.
    pub created_at: DateTimeUtc,
    /// The last update instant.
    pub updated_at: DateTimeUtc,
    /// The archive instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub archived_at: Option<DateTimeUtc>,
    /// The settled override.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub settled_override: Option<OrchestrationV2SettledOverride>,
    /// The settled instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub settled_at: Option<DateTimeUtc>,
    /// The unsettled instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub unsettled_at: Option<Option<DateTimeUtc>>,
    /// The snoozed-until instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub snoozed_until: Option<Option<DateTimeUtc>>,
    /// The snoozed instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub snoozed_at: Option<Option<DateTimeUtc>>,
    /// The limit recovery record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub limit_recovery: Option<Option<Map<String, Value>>>,
    /// The pinned instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub pinned_at: Option<Option<DateTimeUtc>>,
    /// When auto-settle was disabled.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub auto_settle_disabled_at: Option<Option<DateTimeUtc>>,
    /// The pin order key.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub pin_order_key: Option<Option<TrimmedNonEmptyString>>,
    /// The active order key.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub active_order_key: Option<Option<TrimmedNonEmptyString>>,
    /// The thread tags; absent reads as empty.
    #[serde(
        default,
        with = "lenient_tags",
        skip_serializing_if = "Option::is_none"
    )]
    pub tags: Option<Vec<String>>,
    /// MCP servers and skills this thread switches on or off.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_overrides: Option<Option<Map<String, Value>>>,
    /// The last visit instant.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_visited_at: Option<Option<DateTimeUtc>>,
    /// The visit opens record.
    #[serde(
        default,
        with = "lenient_opens",
        skip_serializing_if = "Option::is_none"
    )]
    pub opens: Option<Option<OrchestrationV2ThreadOpens>>,
    /// The title regeneration record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub title_regeneration: Option<Option<Map<String, Value>>>,
    /// The last title regeneration record.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_title_regeneration: Option<Option<Map<String, Value>>>,
    /// The delete instant.
    #[serde(with = "crate::forward_compat::required_nullable")]
    pub deleted_at: Option<DateTimeUtc>,
}

/// The `user_message` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserMessageItem {
    /// Wire-only cursor for collapsed work; persisted items keep their complete history.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<Option<String>>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<Option<OrchestrationV2ToolActivitySurface>>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Option<Map<String, Value>>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Option<Map<String, Value>>>,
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
    /// The actor that authored the message.
    pub created_by: OrchestrationV2Actor,
    /// The surface that authored the message.
    pub creation_source: OrchestrationV2CreationSource,
    /// The member tag.
    #[serde(rename = "type")]
    pub kind: UserMessageTag,
    /// The message id.
    pub message_id: MessageId,
    /// The scheduled task that produced the message.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub scheduled_task_id: Option<Option<ScheduledTaskId>>,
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
    /// The message is the script a provider-native workflow run executes, not prose.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow_script: Option<Option<bool>>,
    /// Starts a new provider conversation without the thread's earlier context.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub fresh_context: Option<Option<bool>>,
    /// The input intent of the message.
    pub input_intent: OrchestrationV2UserMessageInputIntent,
    /// The message text.
    pub text: String,
    /// Same as the text of message `messageId`.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub text_omitted: Option<OrchestrationV2LiteralTrue>,
    /// The message context.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub context: Option<Option<Map<String, Value>>>,
    /// The message attachments.
    pub attachments: Vec<Value>,
    /// The model switch, when this message switched models.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub model_switch: Option<Option<Map<String, Value>>>,
}

/// The `assistant_message` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessageItem {
    /// Wire-only cursor for collapsed work; persisted items keep their complete history.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<Option<String>>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<Option<OrchestrationV2ToolActivitySurface>>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Option<Map<String, Value>>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Option<Map<String, Value>>>,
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
    /// The assistant message phase.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub phase: Option<Option<OrchestrationV2AssistantMessagePhase>>,
    /// The provider sent this mid-turn, apart from the turn's answer.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub delivery: Option<Option<OrchestrationV2LiteralAsync>>,
    /// The message id.
    pub message_id: MessageId,
    /// The message text.
    pub text: String,
    /// Same as the text of message `messageId`.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub text_omitted: Option<OrchestrationV2LiteralTrue>,
    /// The message attachments.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub attachments: Option<Option<Vec<Value>>>,
    /// Whether the message is still streaming.
    pub streaming: bool,
}

/// The `reasoning` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningItem {
    /// Wire-only cursor for collapsed work; persisted items keep their complete history.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<Option<String>>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<Option<OrchestrationV2ToolActivitySurface>>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Option<Map<String, Value>>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Option<Map<String, Value>>>,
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

/// The `checkpoint` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointItem {
    /// Wire-only cursor for collapsed work; persisted items keep their complete history.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<Option<String>>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<Option<OrchestrationV2ToolActivitySurface>>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Option<Map<String, Value>>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Option<Map<String, Value>>>,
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
    /// Sent only when the wire carries a prefix of `files`; the totals cover the full list.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub files_total: Option<Map<String, Value>>,
    /// Same as the files of checkpoint `checkpointId`.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub files_omitted: Option<OrchestrationV2LiteralTrue>,
}

/// The `error` member of `OrchestrationV2TurnItem`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorItem {
    /// Wire-only cursor for collapsed work; persisted items keep their complete history.
    #[serde(
        default,
        with = "crate::forward_compat::optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub deferred_work: Option<Map<String, Value>>,
    /// The tool's non-execution kind, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_non_execution_kind: Option<Option<String>>,
    /// The tool activity surface, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_surface: Option<Option<OrchestrationV2ToolActivitySurface>>,
    /// The tool icon, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_icon: Option<Option<Map<String, Value>>>,
    /// The tool source, when any.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub tool_source: Option<Option<Map<String, Value>>>,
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
    /// The provider failure record.
    pub failure: Map<String, Value>,
    /// The retry record, when the error is retryable.
    #[serde(
        default,
        with = "crate::forward_compat::optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub retry: Option<Option<Map<String, Value>>>,
}

macro_rules! union_tag {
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

union_tag!(UserMessageTag, "user_message");
union_tag!(AssistantMessageTag, "assistant_message");
union_tag!(ReasoningTag, "reasoning");
union_tag!(CheckpointTag, "checkpoint");
union_tag!(ErrorTag, "error");

/// Every `type` tag of `OrchestrationV2TurnItem` in TS declaration order.
pub const TURN_ITEM_TAGS: &[&str] = &[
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

/// `OrchestrationV2TurnItem`: the typed members plus every other listed tag kept opaque.
#[derive(Debug, Clone, PartialEq)]
pub enum OrchestrationV2TurnItem {
    /// The `user_message` member.
    UserMessage(UserMessageItem),
    /// The `assistant_message` member.
    AssistantMessage(AssistantMessageItem),
    /// The `reasoning` member.
    Reasoning(ReasoningItem),
    /// The `checkpoint` member.
    Checkpoint(CheckpointItem),
    /// The `error` member.
    Error(ErrorItem),
    /// A known tag this build does not type, kept as the raw object.
    Other(Map<String, Value>),
}

impl Serialize for OrchestrationV2TurnItem {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::UserMessage(item) => item.serialize(serializer),
            Self::AssistantMessage(item) => item.serialize(serializer),
            Self::Reasoning(item) => item.serialize(serializer),
            Self::Checkpoint(item) => item.serialize(serializer),
            Self::Error(item) => item.serialize(serializer),
            Self::Other(map) => map.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for OrchestrationV2TurnItem {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let Value::Object(map) = Value::deserialize(deserializer)? else {
            return Err(D::Error::custom("expected an object with a string `type`"));
        };
        let tag = map
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| D::Error::custom("expected a string `type`"))?
            .to_string();
        match tag.as_str() {
            "user_message" => serde_json::from_value(Value::Object(map))
                .map(Self::UserMessage)
                .map_err(D::Error::custom),
            "assistant_message" => serde_json::from_value(Value::Object(map))
                .map(Self::AssistantMessage)
                .map_err(D::Error::custom),
            "reasoning" => serde_json::from_value(Value::Object(map))
                .map(Self::Reasoning)
                .map_err(D::Error::custom),
            "checkpoint" => serde_json::from_value(Value::Object(map))
                .map(Self::Checkpoint)
                .map_err(D::Error::custom),
            "error" => serde_json::from_value(Value::Object(map))
                .map(Self::Error)
                .map_err(D::Error::custom),
            _ if TURN_ITEM_TAGS.contains(&tag.as_str()) => Ok(Self::Other(map)),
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

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{
        OrchestrationV2ThreadOpenPick, OrchestrationV2ThreadOpens, OrchestrationV2TurnItem,
    };
    use crate::orchestration_v2::snapshots::OrchestrationV2ThreadProjection;

    /// Probe applying the same lenient codec as the thread `opens` fields.
    #[derive(serde::Deserialize, serde::Serialize)]
    struct OpensProbe {
        #[serde(
            default,
            with = "super::lenient_opens",
            skip_serializing_if = "Option::is_none"
        )]
        opens: Option<Option<OrchestrationV2ThreadOpens>>,
    }

    fn opens_of(input: &Value) -> Option<Option<OrchestrationV2ThreadOpens>> {
        serde_json::from_value::<OpensProbe>(json!({ "opens": input }))
            .expect("probe decodes")
            .opens
    }

    #[test]
    fn invalid_opens_degrade_to_null() {
        let cases: Vec<(&str, Value)> = vec![
            ("null", Value::Null),
            ("wrong type", json!("x")),
            (
                "negative score",
                json!({"openedAt": 1, "score": -1, "picks": []}),
            ),
            (
                "four picks",
                json!({"openedAt": 1, "score": 0, "picks": [
                    {"query": "a", "at": 1},
                    {"query": "b", "at": 2},
                    {"query": "c", "at": 3},
                    {"query": "d", "at": 4}
                ]}),
            ),
            (
                "33-unit query",
                json!({"openedAt": 1, "score": 0, "picks": [
                    {"query": format!("{}a", "\u{1F600}".repeat(16)), "at": 1}
                ]}),
            ),
            (
                "non-numeric openedAt",
                json!({"openedAt": "x", "score": 0, "picks": []}),
            ),
        ];
        for (name, input) in cases {
            assert_eq!(opens_of(&input), Some(None), "case {name}");
        }
    }

    #[test]
    fn valid_opens_round_trip_and_drop_unknown_keys() {
        let probe: OpensProbe = serde_json::from_value(json!({"opens": {
            "openedAt": 1.0,
            "scoredAt": 2.5,
            "score": 3,
            "picks": [{"query": "ab", "at": 4}],
            "extra": "dropped"
        }}))
        .expect("valid opens decode");
        let opens = probe
            .opens
            .as_ref()
            .and_then(Option::as_ref)
            .expect("decodes");
        assert_eq!(
            opens,
            &OrchestrationV2ThreadOpens {
                opened_at: 1.0,
                scored_at: Some(2.5),
                score: 3.0,
                picks: vec![OrchestrationV2ThreadOpenPick {
                    query: "ab".to_string(),
                    at: 4.0,
                }],
            }
        );
        let out = serde_json::to_value(&probe).expect("encodes");
        assert_eq!(
            out,
            json!({"opens": {"openedAt": 1, "scoredAt": 2.5, "score": 3, "picks": [
                {"query": "ab", "at": 4}
            ]}}),
            "unknown key dropped and 1.0 prints as 1"
        );
    }

    #[test]
    fn projection_turn_items_drop_unknown_tags() {
        let golden = t3_parity_harness::load_golden_json("contracts/orchestration_v2.json");
        let sample = &golden["schemas"]["OrchestrationV2ThreadProjection"]["samples"][1];
        let mut input = sample["input"].as_object().expect("input object").clone();
        let items = input["turnItems"].as_array().expect("turnItems array");
        let known = items.len();
        assert!(known > 0, "fixture sample carries known turn items");
        let mut items = items.clone();
        items.push(json!({"type": "future_item", "x": 1}));
        input.insert("turnItems".to_string(), Value::Array(items));
        let projection: OrchestrationV2ThreadProjection =
            serde_json::from_value(Value::Object(input)).expect("projection decodes");
        assert_eq!(
            projection.turn_items.len(),
            known,
            "unknown-tag item dropped while the {known} known items decode"
        );
        assert!(
            projection
                .turn_items
                .iter()
                .all(|item| !matches!(item, OrchestrationV2TurnItem::Other(map)
                if map.get("type").and_then(Value::as_str) == Some("future_item")))
        );
    }
}
