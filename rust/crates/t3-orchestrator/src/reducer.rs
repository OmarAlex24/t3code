//! The pure OrchestrationV2 command reducer: `(state, command, context) -> events | error` (lane F2-03).
//!
//! TS has no standalone reducer: `Orchestrator.ts` reads the projection, plans events and effects
//! and commits them in one service. This module ports the planning half. Everything impure stays
//! with the caller: the clock (`ReducerContext::now`), the id allocator (`event_ids`,
//! `effect_ids`) and the provider registry (`provider_drivers`, `workspace_cwd`).

mod dispatch;
mod project;
mod runtime_request;
mod thread;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::{Map, Value};

pub use project::{ProjectCommandError, ProjectState, decide_project};

/// The projection a thread command reads.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThreadState {
    /// The `OrchestrationV2ThreadProjection` wire object; `None` when the thread does not exist.
    pub thread: Option<Map<String, Value>>,
}

/// What the reducer reads from outside the projection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReducerContext {
    /// The instant the command is planned at (ISO 8601, `...Z`).
    pub now: String,
    /// Event ids the allocator produced, taken in emit order.
    pub event_ids: Vec<String>,
    /// Effect ids the allocator produced, taken in enqueue order.
    pub effect_ids: Vec<String>,
    /// Provider instance id -> driver kind, from the adapter registry.
    pub provider_drivers: BTreeMap<String, String>,
    /// The workspace a thread without a worktree runs in (RuntimePolicy's `cwd`).
    pub workspace_cwd: Option<String>,
}

/// The events and outbox effects one command commits.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Decision {
    /// `OrchestrationV2DomainEvent` wire objects, in commit order.
    pub events: Vec<Value>,
    /// Outbox rows `{ id, commandId, threadId, type, request, availableAt }`, in enqueue order.
    pub effects: Vec<Value>,
}

/// Why a thread command is rejected; tags and texts match `Orchestrator.ts`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OrchestratorError {
    /// `OrchestratorThreadAlreadyExistsError`.
    #[error("Thread {thread_id} already exists. Use a new thread id.")]
    ThreadAlreadyExists {
        /// The rejected command.
        command_id: String,
        /// The thread that already exists.
        thread_id: String,
    },
    /// `OrchestratorDispatchError`; `cause` is the text the rejected receipt stores.
    #[error("Failed to dispatch orchestration command {command_type} ({command_id}).")]
    Dispatch {
        /// The rejected command.
        command_id: String,
        /// The command's `type`.
        command_type: String,
        /// Why it was rejected.
        cause: String,
    },
    /// `OrchestratorProjectionError` for a thread with no projection.
    #[error("Failed to load orchestration projection for thread {thread_id}.")]
    Projection {
        /// The missing thread.
        thread_id: String,
    },
    /// A command this port does not plan yet; the caller must not commit anything for it.
    #[error("The Rust reducer does not plan {command_type} yet ({detail}).")]
    Unsupported {
        /// The command's `type`.
        command_type: String,
        /// Which part is missing.
        detail: String,
    },
    /// The command or projection JSON is not the shape the contracts promise.
    #[error("Invalid reducer input: {0}")]
    InvalidInput(String),
    /// The context ran out of allocated ids or provider data.
    #[error("Reducer context is missing {0}")]
    MissingContext(String),
}

impl OrchestratorError {
    /// The TS `_tag` (Rust-only failures get their own tags).
    pub fn tag(&self) -> &'static str {
        match self {
            Self::ThreadAlreadyExists { .. } => "OrchestratorThreadAlreadyExistsError",
            Self::Dispatch { .. } => "OrchestratorDispatchError",
            Self::Projection { .. } => "OrchestratorProjectionError",
            Self::Unsupported { .. } => "OrchestratorReducerUnsupportedError",
            Self::InvalidInput(_) => "OrchestratorReducerInputError",
            Self::MissingContext(_) => "OrchestratorReducerContextError",
        }
    }

    /// The TS `message` getter.
    pub fn message(&self) -> String {
        self.to_string()
    }

    /// The text the rejected command receipt stores in `error`.
    pub fn receipt_error(&self) -> String {
        match self {
            Self::Dispatch { cause, .. } => cause.clone(),
            Self::Projection { thread_id } => {
                format!("No orchestration projection exists for thread {thread_id}.")
            }
            other => other.message(),
        }
    }
}

/// The command types this reducer plans; every other kind is rejected before `threadId` is read.
const PLANNED_THREAD_COMMANDS: &[&str] = &[
    "thread.create",
    "message.dispatch",
    "queued-run.cancel",
    "run.interrupt",
    "thread.visit",
    "thread.archive",
    "thread.unarchive",
    "thread.delete",
    "thread.settle",
    "thread.unsettle",
    "thread.snooze",
    "thread.unsnooze",
    "thread.auto-settle.set",
    "thread.pin",
    "thread.unpin",
    "thread.tag.set",
    "thread.mark-unread",
    "thread.metadata.update",
    "thread.runtime-mode.set",
    "thread.interaction-mode.set",
    "runtime-request.respond",
];

/// Plans one thread command against its projection.
pub fn decide(
    state: &ThreadState,
    command: &Value,
    ctx: &ReducerContext,
) -> Result<Decision, OrchestratorError> {
    let command = command
        .as_object()
        .ok_or_else(|| OrchestratorError::InvalidInput("the command is not an object".into()))?;
    let kind = str_field(command, "type")?;
    // TS rejects an unplanned kind before it reads the command's thread fields, so an
    // unsupported command never fails on a missing `threadId` or a missing projection.
    if !PLANNED_THREAD_COMMANDS.contains(&kind) {
        return Err(OrchestratorError::Unsupported {
            command_type: kind.to_owned(),
            detail: "no planner".into(),
        });
    }
    let mut plan = Plan::new(ctx);
    if kind == "thread.create" {
        thread::create(&mut plan, state, command)?;
        return plan.finish();
    }
    let thread_id = str_field(command, "threadId")?;
    let Some(projection) = state.thread.as_ref() else {
        return Err(OrchestratorError::Projection {
            thread_id: thread_id.to_owned(),
        });
    };
    let app_thread = object_field(projection, "thread")?;
    if !app_thread.get("deletedAt").is_none_or(Value::is_null) {
        return Err(dispatch_error(
            command,
            format!("Thread {thread_id} is deleted."),
        ));
    }
    match kind {
        "message.dispatch" => dispatch::message_dispatch(&mut plan, projection, command)?,
        "queued-run.cancel" => dispatch::queued_run_cancel(&mut plan, projection, command)?,
        "run.interrupt" => dispatch::run_interrupt(&mut plan, projection, command)?,
        "runtime-request.respond" => runtime_request::respond(&mut plan, projection, command)?,
        _ => thread::metadata(&mut plan, projection, app_thread, command, kind)?,
    }
    plan.finish()
}

/// Runs that hold the thread while one is live: nothing queued starts beside them.
const ACTIVE_RUN_STATUSES: &[&str] = &["preparing", "starting", "running", "waiting"];

/// Plans the start of the thread's next queued run (`Orchestrator.startNextQueuedRun`), called
/// when a run settles.
///
/// `Ok(None)` when the thread is missing, archived, deleted, holds an active run or has no run
/// queued without a hold.
pub fn start_next_queued_run(
    state: &ThreadState,
    ctx: &ReducerContext,
) -> Result<Option<Decision>, OrchestratorError> {
    let Some(projection) = state.thread.as_ref() else {
        return Ok(None);
    };
    let Some(thread) = projection.get("thread").and_then(Value::as_object) else {
        return Ok(None);
    };
    let held = |key: &str| thread.get(key).is_some_and(|value| !value.is_null());
    if held("archivedAt") || held("deletedAt") {
        return Ok(None);
    }
    let runs: Vec<&Map<String, Value>> = projection
        .get("runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect();
    if runs.iter().any(|run| {
        run.get("status")
            .and_then(Value::as_str)
            .is_some_and(|status| ACTIVE_RUN_STATUSES.contains(&status))
    }) {
        return Ok(None);
    }
    // The lowest queue position starts first; a tie keeps the lower ordinal.
    let Some(run) = runs
        .iter()
        .filter(|run| run.get("status").and_then(Value::as_str) == Some("queued"))
        .filter(|run| run.get("queueHeld").and_then(Value::as_bool) != Some(true))
        .min_by_key(|run| {
            (
                run.get("queuePosition")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX),
                run.get("ordinal")
                    .and_then(Value::as_i64)
                    .unwrap_or(i64::MAX),
            )
        })
    else {
        return Ok(None);
    };
    let Some(thread_id) = thread.get("id").and_then(Value::as_str) else {
        return Ok(None);
    };
    let mut plan = Plan::new(ctx);
    dispatch::start_queued_run(&mut plan, projection, thread_id, run)?;
    plan.finish().map(Some)
}

/// Events and effects under construction, plus the id cursors they consume.
pub(crate) struct Plan<'a> {
    pub(crate) ctx: &'a ReducerContext,
    events: Vec<Value>,
    effects: Vec<Value>,
}

impl<'a> Plan<'a> {
    fn new(ctx: &'a ReducerContext) -> Self {
        Self {
            ctx,
            events: Vec::new(),
            effects: Vec::new(),
        }
    }

    pub(crate) fn now(&self) -> &str {
        &self.ctx.now
    }

    /// Appends an event; the envelope keys follow `OrchestrationV2EventBase` order.
    pub(crate) fn emit(
        &mut self,
        envelope: &Envelope<'_>,
        kind: &str,
        payload: Value,
    ) -> Result<(), OrchestratorError> {
        let id = self
            .ctx
            .event_ids
            .get(self.events.len())
            .ok_or_else(|| {
                OrchestratorError::MissingContext(format!("event id #{}", self.events.len() + 1))
            })?
            .clone();
        let mut event = Map::new();
        event.insert("id".into(), Value::String(id));
        event.insert("threadId".into(), envelope.thread_id.into());
        for (key, value) in [
            ("runId", envelope.run_id),
            ("nodeId", envelope.node_id),
            ("driver", envelope.driver),
            ("providerInstanceId", envelope.provider_instance_id),
        ] {
            if let Some(value) = value {
                event.insert(key.into(), value.into());
            }
        }
        event.insert("occurredAt".into(), self.ctx.now.clone().into());
        event.insert("type".into(), kind.into());
        event.insert("payload".into(), payload);
        self.events.push(Value::Object(event));
        Ok(())
    }

    /// Appends an outbox effect available now under the TS-derived `id`.
    pub(crate) fn enqueue_with_id(
        &mut self,
        id: String,
        command_id: &str,
        thread_id: &str,
        request: Map<String, Value>,
    ) -> Result<(), OrchestratorError> {
        let kind = request
            .get("type")
            .cloned()
            .ok_or_else(|| OrchestratorError::InvalidInput("an effect without a type".into()))?;
        let mut effect = Map::new();
        effect.insert("id".into(), id.into());
        effect.insert("commandId".into(), command_id.into());
        effect.insert("threadId".into(), thread_id.into());
        effect.insert("type".into(), kind);
        effect.insert("request".into(), Value::Object(request));
        effect.insert("availableAt".into(), self.ctx.now.clone().into());
        self.effects.push(Value::Object(effect));
        Ok(())
    }

    /// Appends an outbox effect available now.
    pub(crate) fn enqueue(
        &mut self,
        command_id: &str,
        thread_id: &str,
        request: Map<String, Value>,
    ) -> Result<(), OrchestratorError> {
        let id = self
            .ctx
            .effect_ids
            .get(self.effects.len())
            .ok_or_else(|| {
                OrchestratorError::MissingContext(format!("effect id #{}", self.effects.len() + 1))
            })?
            .clone();
        let kind = request
            .get("type")
            .cloned()
            .ok_or_else(|| OrchestratorError::InvalidInput("an effect without a type".into()))?;
        let mut effect = Map::new();
        effect.insert("id".into(), id.into());
        effect.insert("commandId".into(), command_id.into());
        effect.insert("threadId".into(), thread_id.into());
        effect.insert("type".into(), kind);
        effect.insert("request".into(), Value::Object(request));
        effect.insert("availableAt".into(), self.ctx.now.clone().into());
        self.effects.push(Value::Object(effect));
        Ok(())
    }

    fn finish(self) -> Result<Decision, OrchestratorError> {
        if self.events.len() != self.ctx.event_ids.len() {
            return Err(OrchestratorError::MissingContext(format!(
                "a matching id count: planned {} events for {} ids",
                self.events.len(),
                self.ctx.event_ids.len()
            )));
        }
        Ok(Decision {
            events: self.events,
            effects: self.effects,
        })
    }
}

/// The optional envelope fields of one event.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Envelope<'a> {
    pub(crate) thread_id: &'a str,
    pub(crate) run_id: Option<&'a str>,
    pub(crate) node_id: Option<&'a str>,
    pub(crate) driver: Option<&'a str>,
    pub(crate) provider_instance_id: Option<&'a str>,
}

/// `IdAllocator.joinId`: the prefix, then every part `encodeURIComponent`-ed, joined by `:`.
pub(crate) fn join_id(prefix: &str, parts: &[&str]) -> String {
    let mut id = prefix.to_owned();
    for part in parts {
        id.push(':');
        id.push_str(&encode_uri_component(part));
    }
    id
}

/// JavaScript `encodeURIComponent` over UTF-8.
pub(crate) fn encode_uri_component(input: &str) -> String {
    const UNRESERVED: &[u8] = b"-_.!~*'()";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || UNRESERVED.contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Reorders `map` to a schema's field order; keys the order does not name keep their place at the end.
pub(crate) fn ordered(map: Map<String, Value>, order: &[&str]) -> Map<String, Value> {
    let mut source = map;
    let mut out = Map::new();
    for key in order {
        if let Some(value) = source.shift_remove(*key) {
            out.insert((*key).to_owned(), value);
        }
    }
    out.extend(source);
    out
}

pub(crate) fn dispatch_error(command: &Map<String, Value>, cause: String) -> OrchestratorError {
    OrchestratorError::Dispatch {
        command_id: command
            .get("commandId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        command_type: command
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        cause,
    }
}

pub(crate) fn str_field<'a>(
    map: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a str, OrchestratorError> {
    map.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| OrchestratorError::InvalidInput(format!("`{key}` is not a string")))
}

pub(crate) fn object_field<'a>(
    map: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a Map<String, Value>, OrchestratorError> {
    map.get(key)
        .and_then(Value::as_object)
        .ok_or_else(|| OrchestratorError::InvalidInput(format!("`{key}` is not an object")))
}

pub(crate) fn array_field<'a>(
    map: &'a Map<String, Value>,
    key: &str,
) -> Result<&'a [Value], OrchestratorError> {
    map.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| OrchestratorError::InvalidInput(format!("`{key}` is not an array")))
}

/// An ISO instant minus `millis`, the way `DateTime.subtract` re-formats it.
pub(crate) fn iso_minus_millis(iso: &str, millis: i64) -> Result<String, OrchestratorError> {
    let parsed = t3_contracts::datetime::DateTimeUtc::parse(iso)
        .map_err(|_| OrchestratorError::InvalidInput(format!("`{iso}` is not an ISO instant")))?;
    let shifted =
        t3_contracts::datetime::DateTimeUtc::from_epoch_millis(parsed.epoch_millis() - millis)
            .map_err(|_| OrchestratorError::InvalidInput(format!("`{iso}` minus {millis}ms")))?;
    Ok(shifted.to_string())
}

/// Milliseconds since the epoch of an ISO instant.
pub(crate) fn epoch_millis(iso: &str) -> Result<i64, OrchestratorError> {
    t3_contracts::datetime::DateTimeUtc::parse(iso)
        .map(t3_contracts::datetime::DateTimeUtc::epoch_millis)
        .map_err(|_| OrchestratorError::InvalidInput(format!("`{iso}` is not an ISO instant")))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Decision, encode_uri_component, iso_minus_millis, join_id, start_next_queued_run};
    use crate::reducer::{ReducerContext, ThreadState};

    fn queue_context() -> ReducerContext {
        ReducerContext {
            now: "2026-01-01T00:01:00.000Z".to_owned(),
            event_ids: vec!["event:1".to_owned(), "event:2".to_owned()],
            effect_ids: vec!["effect:1".to_owned()],
            provider_drivers: std::collections::BTreeMap::default(),
            workspace_cwd: Some("/workspace".to_owned()),
        }
    }

    fn run(id: &str, ordinal: i64, status: &str, position: Option<i64>) -> serde_json::Value {
        json!({
            "id": id,
            "threadId": "t1",
            "ordinal": ordinal,
            "providerInstanceId": "devReplay",
            "modelSelection": { "instanceId": "devReplay", "model": "m" },
            "providerThreadId": format!("provider-thread:{id}"),
            "userMessageId": format!("message:{id}"),
            "rootNodeId": format!("node:run:{id}:root"),
            "activeAttemptId": format!("run-attempt:{id}"),
            "status": status,
            "queuePosition": position,
        })
    }

    fn queue_state(runs: &serde_json::Value) -> ThreadState {
        let projection = json!({
            "thread": { "id": "t1", "archivedAt": null, "deletedAt": null },
            "runs": runs,
            "messages": [
                {
                    "id": "message:r1",
                    "threadId": "t1",
                    "role": "user",
                    "text": "first",
                    "attachments": [],
                    "createdBy": "user",
                    "creationSource": "web",
                },
                {
                    "id": "message:r3",
                    "threadId": "t1",
                    "role": "user",
                    "text": "second",
                    "attachments": [],
                    "createdBy": "user",
                    "creationSource": "web",
                },
                {
                    "id": "message:r2",
                    "threadId": "t1",
                    "role": "user",
                    "text": "second",
                    "attachments": [],
                    "createdBy": "user",
                    "creationSource": "web",
                },
            ],
            "attempts": [],
            "nodes": [],
            "turnItems": [],
        });
        ThreadState {
            thread: projection.as_object().cloned(),
        }
    }

    #[test]
    fn a_live_run_starts_nothing_queued() {
        assert_eq!(
            start_next_queued_run(&queue_state(&json!([])), &queue_context(),)
                .expect("an empty queue plans nothing"),
            None
        );
        let running = queue_state(&json!([run("r1", 1, "running", None)]));
        assert_eq!(
            start_next_queued_run(&running, &queue_context()).expect("an active run plans nothing"),
            None
        );
        let missing = ThreadState::default();
        assert_eq!(
            start_next_queued_run(&missing, &queue_context()).expect("no thread plans nothing"),
            None
        );
        let held = queue_state(&json!([
            run("r1", 1, "completed", None),
            { "id": "r2", "status": "queued", "queueHeld": true, "ordinal": 2, "queuePosition": 1 },
        ]));
        assert_eq!(
            start_next_queued_run(&held, &queue_context()).expect("a held run plans nothing"),
            None
        );
    }

    #[test]
    fn the_lowest_queue_position_starts_next() {
        let state = queue_state(&json!([
            run("r1", 1, "completed", None),
            run("r2", 2, "queued", Some(2)),
            run("r3", 3, "queued", Some(1)),
        ]));
        let decision: Decision = start_next_queued_run(&state, &queue_context())
            .expect("the queued run starts")
            .expect("a decision");
        assert_eq!(decision.events.len(), 2, "case {decision:?}");
        assert_eq!(decision.effects.len(), 1, "case {decision:?}");
        assert_eq!(decision.events[0]["type"], json!("run.updated"));
        assert_eq!(decision.events[0]["payload"]["id"], json!("r3"));
        assert_eq!(decision.events[0]["payload"]["status"], json!("starting"));
        assert_eq!(decision.events[0]["payload"]["queuePosition"], json!(null));
        assert_eq!(
            decision.events[1]["payload"]["id"],
            json!(join_id("turn-item", &["message", "message:r3"])),
            "case {decision:?}"
        );
        assert_eq!(decision.events[1]["payload"]["type"], json!("user_message"));
        assert_eq!(decision.events[1]["payload"]["ordinal"], json!(3_000_001));
        assert_eq!(decision.effects[0]["id"], json!("effect:1"));
        assert_eq!(
            decision.effects[0]["commandId"],
            json!("command:system:start-queued:r3")
        );
        assert_eq!(
            decision.effects[0]["request"],
            json!({ "type": "provider-turn.start", "runId": "r3" })
        );
    }

    fn interrupt_state(run_status: &str, session: &serde_json::Value) -> ThreadState {
        let mut running = run("r1", 1, run_status, None);
        running["startedAt"] = json!("2026-01-01T00:00:30.000Z");
        let projection = json!({
            "thread": { "id": "t1", "archivedAt": null, "deletedAt": null },
            "runs": [running],
            "attempts": [{ "id": "run-attempt:r1", "runId": "r1", "status": "running" }],
            "nodes": [{ "id": "node:run:r1:root", "runId": "r1", "status": "running" }],
            "providerThreads": [{ "id": "provider-thread:r1", "providerSessionId": session }],
            "providerTurns": [{
                "id": "provider-turn:1",
                "providerThreadId": "provider-thread:r1",
                "runAttemptId": "run-attempt:r1",
                "status": if run_status == "running" { "running" } else { "completed" },
            }],
            "turnItems": [{ "id": "item-1", "runId": "r1", "ordinal": 1_000_003 }],
        });
        ThreadState {
            thread: projection.as_object().cloned(),
        }
    }

    fn interrupt_context() -> ReducerContext {
        ReducerContext {
            event_ids: vec!["event:1".to_owned()],
            ..queue_context()
        }
    }

    fn dispatch_cause(error: &super::OrchestratorError) -> String {
        match error {
            super::OrchestratorError::Dispatch { cause, .. } => cause.clone(),
            other => format!("not a dispatch error: {other:?}"),
        }
    }

    fn interrupt_command() -> serde_json::Value {
        json!({ "type": "run.interrupt", "commandId": "cmd-stop", "threadId": "t1", "runId": "r1" })
    }

    #[test]
    fn interrupting_a_running_turn_asks_the_provider() {
        let decision = super::decide(
            &interrupt_state("running", &json!("provider-session:1")),
            &interrupt_command(),
            &interrupt_context(),
        )
        .expect("a running turn is interruptible");
        assert_eq!(decision.events.len(), 1, "case {decision:?}");
        let item = &decision.events[0]["payload"];
        assert_eq!(decision.events[0]["type"], json!("turn-item.updated"));
        assert_eq!(item["type"], json!("run_interrupt_request"));
        assert_eq!(item["providerTurnId"], json!("provider-turn:1"));
        assert_eq!(item["ordinal"], json!(1_000_004));
        assert_eq!(item["message"], json!("Stopped by user"));
        assert_eq!(decision.effects.len(), 1, "case {decision:?}");
        assert_eq!(
            decision.effects[0]["id"],
            json!("effect:cmd-stop:provider-turn.interrupt:provider-turn:1")
        );
        assert_eq!(
            serde_json::to_string(&decision.effects[0]["request"]).expect("json"),
            r#"{"type":"provider-turn.interrupt","providerSessionId":"provider-session:1","providerThreadId":"provider-thread:r1","providerTurnId":"provider-turn:1"}"#
        );
    }

    #[test]
    fn a_started_run_without_a_session_or_turn_is_refused() {
        let no_session = super::decide(
            &interrupt_state("running", &json!(null)),
            &interrupt_command(),
            &interrupt_context(),
        )
        .expect_err("no provider session");
        assert_eq!(
            dispatch_cause(&no_session),
            "Provider thread provider-thread:r1 has no active provider session."
        );
        let settled = super::decide(
            &interrupt_state("completed", &json!("provider-session:1")),
            &interrupt_command(),
            &interrupt_context(),
        )
        .expect_err("a settled run");
        assert_eq!(dispatch_cause(&settled), "Run r1 is not interruptible.");
    }

    #[test]
    fn join_id_encodes_each_part() {
        assert_eq!(
            join_id("node", &["run", "run:thread:t:ordinal:1", "root"]),
            "node:run:run%3Athread%3At%3Aordinal%3A1:root"
        );
        assert_eq!(encode_uri_component("a b/é"), "a%20b%2F%C3%A9");
        assert_eq!(encode_uri_component("-_.!~*'()"), "-_.!~*'()");
    }

    #[test]
    fn subtracting_a_millisecond_crosses_the_second() {
        assert_eq!(
            iso_minus_millis("2026-01-01T00:00:40.000Z", 1).unwrap(),
            "2026-01-01T00:00:39.999Z"
        );
    }
}
