//! `TurnProjector`: maps the `ProviderRuntimeEvent`s of one `ProviderTurnRequest` to the
//! OrchestrationV2 `DomainEvent` wire values the event sink commits, mirroring the
//! `golden/orchestration/transcript_replay.json` `simple/pi` commandId-null sequence
//! (sequence 10..=32): envelope key order, payload key order and the id grammar of
//! `IdAllocator.joinId` (JavaScript `encodeURIComponent` over every part).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::traits::{ProviderRuntimeEvent, ProviderTurnRequest};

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
fn encode_uri_component(input: &str) -> String {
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

/// Which envelope keys the golden sequence carries for an event.
#[derive(Clone, Copy)]
enum Envelope {
    /// `id, threadId, driver, providerInstanceId, occurredAt, type, payload`.
    Session,
    /// `id, threadId, providerInstanceId, occurredAt, type, payload` (the final thread update).
    ThreadFinal,
    /// `id, threadId, runId, nodeId, providerInstanceId, occurredAt, type, payload`.
    Run,
    /// `id, threadId, runId, nodeId, driver, providerInstanceId, occurredAt, type, payload`.
    Turn,
}

/// One streamed item the projector has opened.
#[derive(Debug, Clone)]
struct ItemState {
    /// The provider-native item id of the primary (assistant or tool) item.
    native_item_ref: String,
    /// The timeline ordinal of the primary item.
    ordinal: i64,
    /// The timeline ordinal of the item's reasoning half.
    reasoning_ordinal: i64,
    /// The accumulated assistant text.
    text: String,
    /// Whether the item emitted its domain events.
    opened: bool,
    /// Whether the item finished.
    finished: bool,
    /// A tool item's title and input, kept for the completion update.
    tool: Option<(String, Value)>,
    /// A tool item's ACP kind, kept for the completion update.
    tool_kind: Option<String>,
    /// Whether the item is a standalone reasoning item.
    is_reasoning: bool,
}

/// A runtime request the projector emitted as pending, kept until the driver resolves it.
#[derive(Debug, Clone)]
struct PendingApproval {
    /// The `runtime-request.updated` payload as emitted.
    payload: Value,
    /// The request's `node.updated` payload as emitted.
    node: Value,
    /// The approval's `turn-item.updated` payload as emitted.
    item: Value,
}

/// The payload inputs of one `turn-item.updated` event.
struct TurnItemSpec<'a> {
    /// The provider-native item id.
    native_id: &'a str,
    /// The item type, for example `assistant_message`.
    item_type: &'a str,
    /// The item status.
    status: &'a str,
    /// Whether the item finished.
    finished: bool,
    /// The message id, when the item carries one.
    message_id: Option<&'a str>,
    /// The timeline ordinal.
    ordinal: i64,
    /// The item text.
    text: &'a str,
}

/// Maps one turn's runtime events to domain events, mirroring `ProviderEventIngestor.ts` and
/// the `simple/pi` golden sequence.
///
/// The projection records the golden events patch live in the thread projection: the projector
/// clones them from `ProviderTurnRequest::projection` and changes only the fields the golden
/// payload changes. Event ids come from `alloc` and timestamps from `clock`; both are injected so
/// tests stay deterministic.
pub struct TurnProjector {
    request: ProviderTurnRequest,
    alloc: Box<dyn FnMut() -> String + Send>,
    clock: Arc<dyn Fn() -> String + Send + Sync>,
    run: Option<Map<String, Value>>,
    attempt: Option<Map<String, Value>>,
    root_node: Option<Map<String, Value>>,
    provider_thread: Option<Map<String, Value>>,
    session: Option<Map<String, Value>>,
    turn: Option<Map<String, Value>>,
    native_thread_id: Option<String>,
    started_modes: Value,
    items: HashMap<String, ItemState>,
    item_order: i64,
    /// The turn's single todo-list plan id, derived on the first `PlanUpdated`.
    plan_id: Option<String>,
    /// The todo-list turn item's ordinal, stable across plan updates.
    todo_ordinal: Option<i64>,
    /// Runtime requests the projector emitted as pending, by broker request id.
    pending_approvals: HashMap<String, PendingApproval>,
    terminal: bool,
}

impl TurnProjector {
    /// Builds a projector for `request`. `alloc` produces event ids in order; `clock` produces
    /// ISO-8601 timestamps.
    pub fn new(
        request: ProviderTurnRequest,
        alloc: Box<dyn FnMut() -> String + Send>,
        clock: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        let run = find_object(&request.projection, "runs", |record| {
            record.get("id").and_then(Value::as_str) == Some(request.run_id.as_str())
        });
        let attempt_id = run
            .as_ref()
            .and_then(|run| run.get("activeAttemptId"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let attempt = find_object(&request.projection, "attempts", |record| {
            attempt_id
                .as_deref()
                .is_some_and(|id| record.get("id").and_then(Value::as_str) == Some(id))
                || record.get("runId").and_then(Value::as_str) == Some(request.run_id.as_str())
        });
        let root_node_id = run
            .as_ref()
            .and_then(|run| run.get("rootNodeId"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let root_node = find_object(&request.projection, "nodes", |record| {
            root_node_id
                .as_deref()
                .is_some_and(|id| record.get("id").and_then(Value::as_str) == Some(id))
        });
        let provider_thread_id = run
            .as_ref()
            .and_then(|run| run.get("providerThreadId"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let provider_thread = find_object(&request.projection, "providerThreads", |record| {
            provider_thread_id
                .as_deref()
                .is_some_and(|id| record.get("id").and_then(Value::as_str) == Some(id))
        });
        let ordinal = run
            .as_ref()
            .and_then(|run| run.get("ordinal"))
            .and_then(Value::as_i64)
            .unwrap_or(1);
        let existing_items = request
            .projection
            .get("turnItems")
            .and_then(Value::as_array)
            .map_or(0, |rows| {
                rows.iter()
                    .filter(|record| {
                        record.get("runId").and_then(Value::as_str) == Some(request.run_id.as_str())
                    })
                    .count()
            });
        let thread = request.projection.get("thread").and_then(Value::as_object);
        let started_modes = match thread {
            Some(thread) => json!({
                "runtimeMode": thread.get("runtimeMode").cloned().unwrap_or(Value::Null),
                "interactionMode": thread.get("interactionMode").cloned().unwrap_or(Value::Null),
            }),
            None => Value::Null,
        };
        Self {
            request,
            alloc,
            clock,
            run,
            attempt,
            root_node,
            provider_thread,
            session: None,
            turn: None,
            native_thread_id: None,
            started_modes,
            items: HashMap::new(),
            item_order: ordinal * 1_000_000 + i64::try_from(existing_items).unwrap_or(0),
            plan_id: None,
            todo_ordinal: None,
            pending_approvals: HashMap::new(),
            terminal: false,
        }
    }

    /// Projects one runtime event into the domain events it commits, in golden order.
    pub fn project(&mut self, event: &ProviderRuntimeEvent) -> Vec<Value> {
        match event {
            ProviderRuntimeEvent::SessionReady { native_thread_id } => {
                self.session_ready(native_thread_id)
            }
            ProviderRuntimeEvent::TurnStarted { native_turn_id } => {
                self.turn_started(native_turn_id)
            }
            ProviderRuntimeEvent::AssistantDelta { item_key, text } => {
                self.assistant_delta(item_key, text)
            }
            ProviderRuntimeEvent::AssistantCompleted { item_key } => {
                self.assistant_completed(item_key)
            }
            ProviderRuntimeEvent::ToolCallStarted {
                item_key,
                title,
                input,
                kind,
            } => self.tool_call(
                item_key,
                title,
                Some(input),
                None,
                "running",
                false,
                kind.as_deref(),
            ),
            ProviderRuntimeEvent::ToolCallCompleted {
                item_key,
                output,
                success,
            } => {
                let status = if *success { "completed" } else { "failed" };
                self.tool_call(item_key, "", None, Some(output), status, true, None)
            }
            ProviderRuntimeEvent::ReasoningDelta { item_key, text } => {
                self.reasoning_delta(item_key, text)
            }
            ProviderRuntimeEvent::PlanUpdated { entries } => self.plan_updated(entries),
            ProviderRuntimeEvent::TokenUsage { usage } => self.token_usage(usage),
            ProviderRuntimeEvent::ApprovalRequested {
                request_id,
                kind,
                title,
                ..
            } => self.approval_requested(request_id, kind, title),
            ProviderRuntimeEvent::ApprovalResolved {
                request_id,
                decision,
            } => self.approval_resolved(request_id, *decision),
            ProviderRuntimeEvent::TurnCompleted { stop_reason } => {
                let _ = stop_reason;
                self.turn_completed()
            }
            ProviderRuntimeEvent::TurnInterrupted => self.turn_ended("interrupted", None),
            ProviderRuntimeEvent::TurnFailed { message } => self.turn_failed(message),
        }
    }

    fn now(&self) -> String {
        (self.clock)()
    }

    fn next_id(&mut self) -> String {
        (self.alloc)()
    }

    fn envelope(&mut self, kind: Envelope, event_type: &str, payload: Value) -> Value {
        let mut map = Map::new();
        map.insert("id".into(), Value::from(self.next_id()));
        map.insert(
            "threadId".into(),
            Value::from(self.request.thread_id.clone()),
        );
        match kind {
            Envelope::Session => {
                map.insert("driver".into(), Value::from(self.request.driver.clone()));
                map.insert(
                    "providerInstanceId".into(),
                    Value::from(self.request.provider_instance_id.clone()),
                );
            }
            Envelope::ThreadFinal => {
                map.insert(
                    "providerInstanceId".into(),
                    Value::from(self.request.provider_instance_id.clone()),
                );
            }
            Envelope::Run | Envelope::Turn => {
                map.insert("runId".into(), Value::from(self.request.run_id.clone()));
                map.insert(
                    "nodeId".into(),
                    self.root_node
                        .as_ref()
                        .and_then(|root| root.get("id"))
                        .cloned()
                        .unwrap_or(Value::Null),
                );
                if matches!(kind, Envelope::Turn) {
                    map.insert("driver".into(), Value::from(self.request.driver.clone()));
                }
                map.insert(
                    "providerInstanceId".into(),
                    Value::from(self.request.provider_instance_id.clone()),
                );
            }
        }
        map.insert("occurredAt".into(), Value::from(self.now()));
        map.insert("type".into(), Value::from(event_type.to_owned()));
        map.insert("payload".into(), payload);
        Value::Object(map)
    }

    fn native_ref(&self, native_id: &str, strength: &str) -> Value {
        json!({
            "driver": self.request.driver,
            "nativeId": native_id,
            "strength": strength,
        })
    }

    fn provider_thread_id(&self) -> Value {
        self.provider_thread
            .as_ref()
            .and_then(|provider_thread| provider_thread.get("id"))
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// The provider session id the projector stamps on `provider-thread.updated`, once built.
    #[must_use]
    pub fn provider_session_id(&self) -> Option<String> {
        self.session
            .as_ref()
            .and_then(|session| session.get("id"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    fn root_node_id(&self) -> Value {
        self.root_node
            .as_ref()
            .and_then(|root| root.get("id"))
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn session_payload(&self, status: &str, updated_at: &str) -> Value {
        let mut map = self.session.clone().unwrap_or_default();
        map.insert("status".into(), Value::from(status.to_owned()));
        map.insert("updatedAt".into(), Value::from(updated_at.to_owned()));
        Value::Object(map)
    }

    /// The run-attempt payload in the golden key order: the projection record's fields, plus
    /// `nativeThreadId` after `id` and `startedModes` after `completedAt`.
    fn attempt_payload(&self, status: &str, completed_at: Option<&str>) -> Value {
        let record = self.attempt.clone().unwrap_or_default();
        let get = |key: &str| record.get(key).cloned().unwrap_or(Value::Null);
        let mut map = Map::new();
        map.insert("id".into(), get("id"));
        map.insert(
            "nativeThreadId".into(),
            self.native_thread_id
                .as_ref()
                .map_or(Value::Null, |id| Value::from(id.clone())),
        );
        for key in [
            "runId",
            "attemptOrdinal",
            "rootNodeId",
            "providerInstanceId",
            "providerThreadId",
            "providerTurnId",
            "reason",
        ] {
            map.insert(key.into(), get(key));
        }
        map.insert("status".into(), Value::from(status.to_owned()));
        map.insert("startedAt".into(), get("startedAt"));
        map.insert(
            "completedAt".into(),
            completed_at.map_or(Value::Null, |at| Value::from(at.to_owned())),
        );
        map.insert("startedModes".into(), self.started_modes.clone());
        Value::Object(map)
    }

    fn session_ready(&mut self, native_thread_id: &str) -> Vec<Value> {
        let now = self.now();
        self.build_session_record();
        self.native_thread_id = Some(native_thread_id.to_owned());

        let mut events = Vec::new();
        events.push(self.envelope(
            Envelope::Session,
            "provider-session.attached",
            self.session_payload("ready", &now),
        ));
        events.push(self.envelope(
            Envelope::Session,
            "provider-session.updated",
            self.session_payload("ready", &now),
        ));

        // The provider thread already exists (the reducer planned it); attach the session.
        if let Some(provider_thread) = self.provider_thread.clone() {
            let mut thread = provider_thread;
            thread.insert(
                "providerSessionId".into(),
                self.session
                    .as_ref()
                    .and_then(|session| session.get("id"))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            thread.insert("status".into(), Value::from("active"));
            thread.insert(
                "nativeThreadRef".into(),
                self.native_ref(native_thread_id, "strong"),
            );
            thread.insert("updatedAt".into(), Value::from(now.clone()));
            // Later updates start from the attached thread, so its native ref carries forward.
            self.provider_thread = Some(thread.clone());
            events.push(self.envelope(
                Envelope::Session,
                "provider-thread.updated",
                Value::Object(thread),
            ));
        }

        if self.run.is_some() {
            let mut run = self.run.clone().unwrap_or_default();
            run.insert("status".into(), Value::from("running"));
            run.insert("startedAt".into(), Value::from(now.clone()));
            events.push(self.envelope(Envelope::Run, "run.updated", Value::Object(run)));
        }
        if self.attempt.is_some() {
            events.push(self.envelope(
                Envelope::Run,
                "run-attempt.updated",
                self.attempt_payload("running", None),
            ));
        }
        if let Some(root) = self.root_node.clone() {
            let mut root = root;
            root.insert("status".into(), Value::from("running"));
            root.insert("startedAt".into(), Value::from(now));
            events.push(self.envelope(Envelope::Run, "node.updated", Value::Object(root)));
        }
        events
    }

    /// Builds and stores the provider-session record; the record lives in `self.session`.
    fn build_session_record(&mut self) {
        let now = self.now();
        let suffix = self.next_id();
        let session_id = join_id(
            "provider-session",
            &[
                "provider-instance",
                &self.request.provider_instance_id,
                "thread",
                &self.request.thread_id,
                &suffix,
            ],
        );
        let mut session = Map::new();
        session.insert("id".into(), Value::from(session_id));
        session.insert("driver".into(), Value::from(self.request.driver.clone()));
        session.insert(
            "providerInstanceId".into(),
            Value::from(self.request.provider_instance_id.clone()),
        );
        session.insert("status".into(), Value::from("ready"));
        session.insert(
            "cwd".into(),
            match &self.request.cwd {
                Some(cwd) => Value::from(cwd.clone()),
                None => Value::Null,
            },
        );
        session.insert(
            "model".into(),
            match &self.request.model {
                Some(model) => Value::from(model.clone()),
                None => Value::Null,
            },
        );
        session.insert("capabilities".into(), acp_registry_capabilities());
        session.insert("extensionStatuses".into(), json!([]));
        session.insert("createdAt".into(), Value::from(now.clone()));
        session.insert("updatedAt".into(), Value::from(now));
        session.insert("lastError".into(), Value::Null);
        self.session = Some(session);
    }

    fn turn_started(&mut self, native_turn_id: &str) -> Vec<Value> {
        let now = self.now();
        let mut events = Vec::new();
        events.push(self.envelope(
            Envelope::Session,
            "provider-session.updated",
            self.session_payload("ready", &now),
        ));
        if let Some(session) = self.session.as_mut() {
            session.insert("status".into(), Value::from("running"));
            session.insert("updatedAt".into(), Value::from(now.clone()));
        }
        events.push(self.envelope(
            Envelope::Session,
            "provider-session.updated",
            self.session_payload("running", &now),
        ));

        let turn_id = join_id(
            "provider-turn",
            &[
                "provider",
                &self.request.driver,
                "native-turn",
                native_turn_id,
            ],
        );
        let native_thread_ref = match self.native_thread_id.as_deref() {
            Some(id) => self.native_ref(id, "strong"),
            None => Value::Null,
        };
        let mut turn = Map::new();
        turn.insert("id".into(), Value::from(turn_id));
        turn.insert("providerThreadId".into(), self.provider_thread_id());
        turn.insert("nodeId".into(), self.root_node_id());
        turn.insert(
            "runAttemptId".into(),
            self.attempt
                .as_ref()
                .and_then(|attempt| attempt.get("id"))
                .cloned()
                .unwrap_or(Value::Null),
        );
        turn.insert(
            "nativeTurnRef".into(),
            self.native_ref(native_turn_id, "weak"),
        );
        turn.insert("nativeThreadRef".into(), native_thread_ref);
        let ordinal = self
            .run
            .as_ref()
            .and_then(|run| run.get("ordinal"))
            .cloned()
            .unwrap_or(Value::from(1));
        turn.insert("ordinal".into(), ordinal);
        turn.insert("status".into(), Value::from("running"));
        turn.insert("startedAt".into(), Value::from(now.clone()));
        turn.insert("completedAt".into(), Value::Null);
        self.turn = Some(turn.clone());
        events.push(self.envelope(Envelope::Turn, "provider-turn.updated", Value::Object(turn)));

        if let Some(provider_thread) = self.provider_thread.clone() {
            let mut thread = provider_thread;
            thread.insert("status".into(), Value::from("active"));
            thread.insert("updatedAt".into(), Value::from(now.clone()));
            events.push(self.envelope(
                Envelope::Turn,
                "provider-thread.updated",
                Value::Object(thread),
            ));
        }

        let token_usage = json!({
            "usedTokens": 0,
            "maxTokens": Value::Null,
            "inputTokens": 0,
            "cachedInputTokens": 0,
            "outputTokens": 0,
            "updatedAt": now,
        });
        let mut turn = self.turn.clone().unwrap_or_default();
        turn.insert("tokenUsage".into(), token_usage);
        events.push(self.envelope(Envelope::Turn, "provider-turn.updated", Value::Object(turn)));
        events
    }

    /// The node/turn-item/message id triple of the provider-native item `native_id`.
    fn item_ids(&self, native_id: &str) -> (String, String, String) {
        let parts = [
            "provider",
            self.request.driver.as_str(),
            "native-item",
            native_id,
        ];
        (
            join_id("node", &parts),
            join_id("turn-item", &parts),
            join_id("message", &parts),
        )
    }

    /// Opens (or reuses) the item state for `item_key`; `None` before the turn started.
    fn open_item(&mut self, item_key: &str, reasoning: bool) -> Option<ItemState> {
        if let Some(state) = self.items.get(item_key) {
            return Some(state.clone());
        }
        let turn_id = self
            .turn
            .as_ref()
            .and_then(|turn| turn.get("id"))
            .and_then(Value::as_str)?
            .to_owned();
        let native_item_ref = format!("{turn_id}:{item_key}");
        // An assistant message owns two timeline slots: its reasoning half, then the message.
        self.item_order += 2;
        let state = ItemState {
            native_item_ref,
            ordinal: self.item_order,
            reasoning_ordinal: self.item_order - 1,
            text: String::new(),
            opened: false,
            finished: false,
            tool: None,
            tool_kind: None,
            is_reasoning: reasoning,
        };
        self.items.insert(item_key.to_owned(), state.clone());
        Some(state)
    }

    fn native_item_ref_payload(&self, native_id: &str) -> Value {
        self.native_ref(native_id, "strong")
    }

    /// Deltas accumulate the item's text; the item's node/turn-item pair is committed when the
    /// item completes, like the golden sequence, so deltas emit nothing on their own.
    fn assistant_delta(&mut self, item_key: &str, text: &str) -> Vec<Value> {
        // A non-reasoning item opening finalizes any streaming reasoning item.
        let events = self.flush_open_reasoning();
        if self.open_item(item_key, false).is_none() {
            return events;
        }
        if let Some(item) = self.items.get_mut(item_key) {
            item.text.push_str(text);
        }
        events
    }

    /// Emits the final `streaming: false` pair of every reasoning item still streaming.
    fn flush_open_reasoning(&mut self) -> Vec<Value> {
        let mut keys: Vec<String> = self
            .items
            .iter()
            .filter(|(_, item)| item.is_reasoning && item.opened && !item.finished)
            .map(|(key, _)| (*key).clone())
            .collect();
        keys.sort();
        let mut events = Vec::new();
        for key in keys {
            let Some(state) = self.items.get(key.as_str()).cloned() else {
                continue;
            };
            let now = self.now();
            events.push(self.envelope(
                Envelope::Turn,
                "node.updated",
                self.item_node_payload(
                    &state.native_item_ref,
                    "reasoning",
                    "completed",
                    &now,
                    true,
                ),
            ));
            events.push(self.envelope(
                Envelope::Turn,
                "turn-item.updated",
                self.reasoning_item_payload(&state, "completed", false),
            ));
            if let Some(item) = self.items.get_mut(key.as_str()) {
                item.finished = true;
            }
        }
        events
    }

    /// A reasoning delta streams its accumulated text as a `reasoning` turn item.
    fn reasoning_delta(&mut self, item_key: &str, text: &str) -> Vec<Value> {
        if self.open_item(item_key, true).is_none() {
            return Vec::new();
        }
        if let Some(item) = self.items.get_mut(item_key) {
            item.opened = true;
            item.text.push_str(text);
        }
        let Some(state) = self.items.get(item_key).cloned() else {
            return Vec::new();
        };
        let now = self.now();
        vec![
            self.envelope(
                Envelope::Turn,
                "node.updated",
                self.item_node_payload(&state.native_item_ref, "reasoning", "running", &now, false),
            ),
            self.envelope(
                Envelope::Turn,
                "turn-item.updated",
                self.reasoning_item_payload(&state, "running", true),
            ),
        ]
    }

    fn reasoning_item_payload(&self, state: &ItemState, status: &str, streaming: bool) -> Value {
        let mut item = self.turn_item_payload(&TurnItemSpec {
            native_id: &state.native_item_ref,
            item_type: "reasoning",
            status,
            finished: status == "completed",
            message_id: None,
            ordinal: state.ordinal,
            text: &state.text,
        });
        if let Some(map) = item.as_object_mut() {
            map.insert("streaming".into(), Value::Bool(streaming));
        }
        item
    }

    /// ACP plan entries become one `todo_list` plan artifact and turn item with a stable id.
    fn plan_updated(&mut self, entries: &Value) -> Vec<Value> {
        if self.turn.is_none() {
            return Vec::new();
        }
        let now = self.now();
        if self.plan_id.is_none() {
            self.plan_id = Some(join_id("plan", &["run", &self.request.run_id]));
        }
        let plan_id = self.plan_id.clone().unwrap_or_default();
        let steps = plan_steps(entries);
        if self.todo_ordinal.is_none() {
            self.item_order += 1;
            self.todo_ordinal = Some(self.item_order);
        }
        let ordinal = self.todo_ordinal.unwrap_or(self.item_order);
        let native_id = match self.turn_id_str() {
            Some(turn_id) => format!("{turn_id}:todo-list"),
            None => format!("todo-list:{}", self.request.run_id),
        };
        let node_payload = self.item_node_payload(&native_id, "todo_list", "running", &now, false);
        let mut item = self.turn_item_payload(&TurnItemSpec {
            native_id: &native_id,
            item_type: "todo_list",
            status: "running",
            finished: false,
            message_id: None,
            ordinal,
            text: "",
        });
        if let Some(map) = item.as_object_mut() {
            map.remove("text");
            map.remove("streaming");
            map.insert("planId".into(), Value::from(plan_id.clone()));
            map.insert("steps".into(), steps.clone());
        }
        let mut plan = Map::new();
        plan.insert("id".into(), Value::from(plan_id));
        plan.insert(
            "threadId".into(),
            Value::from(self.request.thread_id.clone()),
        );
        plan.insert("runId".into(), Value::from(self.request.run_id.clone()));
        plan.insert("nodeId".into(), self.root_node_id());
        plan.insert("status".into(), Value::from("active"));
        plan.insert("kind".into(), Value::from("todo_list"));
        plan.insert("steps".into(), steps);
        let mut plan_event = self.envelope(Envelope::Turn, "plan.updated", Value::Object(plan));
        if let Some(map) = plan_event.as_object_mut() {
            // The plan's envelope node is the todo-list node, like the golden sequence.
            map.insert(
                "nodeId".into(),
                node_payload.get("id").cloned().unwrap_or(Value::Null),
            );
        }
        vec![
            self.envelope(Envelope::Turn, "node.updated", node_payload),
            plan_event,
            self.envelope(Envelope::Turn, "turn-item.updated", item),
        ]
    }

    /// Provider token usage replaces the turn's `tokenUsage` and re-commits the turn record.
    fn token_usage(&mut self, usage: &Value) -> Vec<Value> {
        if self.turn.is_none() {
            return Vec::new();
        }
        let Some(token_usage) = build_token_usage(usage, &self.now()) else {
            return Vec::new();
        };
        if let Some(turn) = self.turn.as_mut() {
            turn.insert("tokenUsage".into(), token_usage);
        }
        let Some(turn) = self.turn.clone() else {
            return Vec::new();
        };
        vec![self.envelope(Envelope::Turn, "provider-turn.updated", Value::Object(turn))]
    }

    /// A provider approval opens its request node, the pending runtime request and the
    /// `approval_request` turn item, in that order.
    fn approval_requested(&mut self, request_id: &str, kind: &str, title: &str) -> Vec<Value> {
        if self.turn.is_none() {
            return Vec::new();
        }
        let now = self.now();
        let native_id = format!("approval:{request_id}");
        self.item_order += 1;
        let ordinal = self.item_order;
        let provider_session_id = self
            .session
            .as_ref()
            .and_then(|session| session.get("id"))
            .cloned()
            .unwrap_or(Value::Null);
        let request_kind = provider_request_kind(kind);
        let mut node =
            self.item_node_payload(&native_id, "approval_request", "waiting", &now, false);
        if let Some(map) = node.as_object_mut() {
            map.insert("runtimeRequestId".into(), Value::from(request_id));
        }
        let mut request = Map::new();
        request.insert("id".into(), Value::from(request_id));
        request.insert(
            "nodeId".into(),
            node.get("id").cloned().unwrap_or(Value::Null),
        );
        request.insert("providerTurnId".into(), self.turn_id());
        request.insert("nativeRequestRef".into(), Value::Null);
        request.insert("kind".into(), Value::from(request_kind));
        request.insert("status".into(), Value::from("pending"));
        request.insert(
            "responseCapability".into(),
            json!({ "type": "live", "providerSessionId": provider_session_id }),
        );
        request.insert("createdAt".into(), Value::from(now.clone()));
        request.insert("resolvedAt".into(), Value::Null);
        let request = Value::Object(request);
        let mut item = self.turn_item_payload(&TurnItemSpec {
            native_id: &native_id,
            item_type: "approval_request",
            status: "waiting",
            finished: false,
            message_id: None,
            ordinal,
            text: "",
        });
        if let Some(map) = item.as_object_mut() {
            map.remove("text");
            map.remove("streaming");
            map.insert("requestId".into(), Value::from(request_id));
            map.insert("requestKind".into(), Value::from(request_kind));
            if !t3_contracts::js::js_trim(title).is_empty() {
                map.insert("prompt".into(), Value::from(title));
            }
            map.insert(
                "options".into(),
                json!([
                    { "decision": "accept", "label": "Allow" },
                    { "decision": "decline", "label": "Deny" },
                    { "decision": "cancel", "label": "Cancel" },
                ]),
            );
        }
        self.pending_approvals.insert(
            request_id.to_owned(),
            PendingApproval {
                payload: request.clone(),
                node: node.clone(),
                item: item.clone(),
            },
        );
        vec![
            self.envelope(Envelope::Turn, "node.updated", node),
            self.envelope(Envelope::Turn, "runtime-request.updated", request),
            self.envelope(Envelope::Turn, "turn-item.updated", item),
        ]
    }

    /// A cancelled approval the projector still holds as pending settles `cancelled`; the reducer
    /// resolves accepted and declined requests itself, so those emit nothing here.
    fn approval_resolved(
        &mut self,
        request_id: &str,
        decision: crate::drivers::ApprovalDecision,
    ) -> Vec<Value> {
        if !matches!(decision, crate::drivers::ApprovalDecision::Cancel) {
            return Vec::new();
        }
        let Some(approval) = self.pending_approvals.remove(request_id) else {
            return Vec::new();
        };
        let now = self.now();
        let mut cancelled = approval.payload;
        if let Some(map) = cancelled.as_object_mut() {
            map.insert("status".into(), Value::from("cancelled"));
            map.insert("resolvedAt".into(), Value::from(now.clone()));
        }
        let mut node = approval.node;
        if let Some(map) = node.as_object_mut() {
            map.insert("status".into(), Value::from("cancelled"));
            map.insert("completedAt".into(), Value::from(now.clone()));
        }
        let mut item = approval.item;
        if let Some(map) = item.as_object_mut() {
            map.insert("status".into(), Value::from("cancelled"));
            map.insert("completedAt".into(), Value::from(now.clone()));
            map.insert("updatedAt".into(), Value::from(now));
        }
        vec![
            self.envelope(Envelope::Turn, "runtime-request.updated", cancelled),
            self.envelope(Envelope::Turn, "node.updated", node),
            self.envelope(Envelope::Turn, "turn-item.updated", item),
        ]
    }

    /// The completed assistant item commits its reasoning node/turn-item pair, its assistant
    /// node/turn-item pair and the `message.updated` record, in the golden sequence's order.
    fn assistant_completed(&mut self, item_key: &str) -> Vec<Value> {
        // A non-reasoning item opening finalizes any streaming reasoning item.
        let mut events = self.flush_open_reasoning();
        if self.open_item(item_key, false).is_none() {
            return events;
        }
        if let Some(item) = self.items.get_mut(item_key) {
            item.finished = true;
        }
        let Some(state) = self.items.get(item_key).cloned() else {
            return Vec::new();
        };
        let now = self.now();
        let assistant_ids = self.item_ids(&state.native_item_ref);
        let reasoning_native = format!("{}:reasoning", state.native_item_ref);
        events.extend([
            self.envelope(
                Envelope::Turn,
                "node.updated",
                self.item_node_payload(&reasoning_native, "reasoning", "completed", &now, true),
            ),
            self.envelope(
                Envelope::Turn,
                "turn-item.updated",
                self.turn_item_payload(&TurnItemSpec {
                    native_id: &reasoning_native,
                    item_type: "reasoning",
                    status: "completed",
                    finished: true,
                    message_id: None,
                    ordinal: state.reasoning_ordinal,
                    text: "",
                }),
            ),
            self.envelope(
                Envelope::Turn,
                "node.updated",
                self.item_node_payload(
                    &state.native_item_ref,
                    "assistant_message",
                    "completed",
                    &now,
                    true,
                ),
            ),
            self.envelope(
                Envelope::Turn,
                "turn-item.updated",
                self.turn_item_payload(&TurnItemSpec {
                    native_id: &state.native_item_ref,
                    item_type: "assistant_message",
                    status: "completed",
                    finished: true,
                    message_id: Some(&assistant_ids.2),
                    ordinal: state.ordinal,
                    text: &state.text,
                }),
            ),
        ]);
        let mut message = Map::new();
        message.insert("createdBy".into(), Value::from("agent"));
        message.insert("creationSource".into(), Value::from("provider"));
        message.insert("id".into(), Value::from(assistant_ids.2.clone()));
        message.insert(
            "threadId".into(),
            Value::from(self.request.thread_id.clone()),
        );
        message.insert("runId".into(), Value::from(self.request.run_id.clone()));
        message.insert("nodeId".into(), Value::from(assistant_ids.0.clone()));
        message.insert("role".into(), Value::from("assistant"));
        message.insert("text".into(), Value::from(state.text.clone()));
        message.insert("attachments".into(), json!([]));
        message.insert("streaming".into(), Value::Bool(false));
        message.insert("createdAt".into(), Value::from(now.clone()));
        message.insert("updatedAt".into(), Value::from(now));
        events.push(self.envelope(Envelope::Turn, "message.updated", Value::Object(message)));
        events
    }

    // Start and completion share one builder, as the item's fields come from both halves.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn tool_call(
        &mut self,
        item_key: &str,
        title: &str,
        input: Option<&Value>,
        output: Option<&Value>,
        status: &str,
        finished: bool,
        kind: Option<&str>,
    ) -> Vec<Value> {
        // A non-reasoning item opening finalizes any streaming reasoning item.
        let mut events = self.flush_open_reasoning();
        if self.open_item(item_key, false).is_none() {
            return events;
        }
        if let Some(item) = self.items.get_mut(item_key) {
            item.opened = true;
            // The completion carries no title or input: keep the ones the start reported.
            if item.tool.is_none() {
                item.tool = Some((title.to_owned(), input.cloned().unwrap_or(Value::Null)));
                item.tool_kind = kind.map(str::to_owned);
            }
        }
        let Some(state) = self.items.get(item_key).cloned() else {
            return events;
        };
        let (tool_title, tool_input) = state.tool.clone().unwrap_or_default();
        let now = self.now();
        events.push(self.envelope(
            Envelope::Turn,
            "node.updated",
            self.item_node_payload(&state.native_item_ref, "tool_call", status, &now, finished),
        ));
        // The ACP tool kind picks the turn item type; unknown kinds stay `dynamic_tool`.
        let item_type = match state.tool_kind.as_deref() {
            Some("execute") => "command_execution",
            Some("edit" | "delete" | "move") => "file_change",
            _ => "dynamic_tool",
        };
        let mut item = self.turn_item_payload(&TurnItemSpec {
            native_id: &state.native_item_ref,
            item_type,
            status,
            finished,
            message_id: None,
            ordinal: state.ordinal,
            text: &state.text,
        });
        if let Some(map) = item.as_object_mut() {
            map.remove("text");
            map.remove("streaming");
            match item_type {
                "command_execution" => {
                    map.insert(
                        "input".into(),
                        Value::from(command_input(&tool_input, &tool_title)),
                    );
                    if let Some(output) = output {
                        if let Some(text) = output_text(output) {
                            map.insert("output".into(), Value::from(text));
                        }
                        if let Some(code) = output.get("exitCode").and_then(Value::as_i64) {
                            map.insert("exitCode".into(), json!(code));
                        }
                    }
                }
                "file_change" => {
                    map.insert(
                        "fileName".into(),
                        Value::from(file_name(&tool_input, &tool_title)),
                    );
                    if let Some(new_str) = first_string(&tool_input, &["newText", "content"])
                        .or_else(|| {
                            output.and_then(|out| first_string(out, &["newText", "content"]))
                        })
                    {
                        map.insert("newStr".into(), Value::from(new_str));
                    }
                    if let Some(old_str) = first_string(&tool_input, &["oldText"])
                        .or_else(|| output.and_then(|out| first_string(out, &["oldText"])))
                    {
                        map.insert("oldStr".into(), Value::from(old_str));
                    }
                    if let Some(diff_str) = first_string(&tool_input, &["diff"])
                        .or_else(|| output.and_then(|out| first_string(out, &["diff"])))
                    {
                        map.insert("diffStr".into(), Value::from(diff_str));
                    }
                }
                _ => {
                    let tool_name = t3_contracts::js::js_trim(&tool_title);
                    map.insert(
                        "title".into(),
                        if tool_title.is_empty() {
                            Value::Null
                        } else {
                            Value::from(tool_title.clone())
                        },
                    );
                    map.insert(
                        "toolName".into(),
                        if tool_name.is_empty() {
                            Value::Null
                        } else {
                            Value::from(tool_name.to_owned())
                        },
                    );
                    map.insert("input".into(), tool_input);
                    if let Some(output) = output {
                        map.insert("output".into(), output.clone());
                    }
                }
            }
        }
        events.push(self.envelope(Envelope::Turn, "turn-item.updated", item));
        events
    }

    fn item_node_payload(
        &self,
        native_id: &str,
        kind: &str,
        status: &str,
        now: &str,
        finished: bool,
    ) -> Value {
        let (node_id, _item_id, _message_id) = self.item_ids(native_id);
        let mut map = Map::new();
        map.insert("id".into(), Value::from(node_id));
        map.insert(
            "threadId".into(),
            Value::from(self.request.thread_id.clone()),
        );
        map.insert("runId".into(), Value::from(self.request.run_id.clone()));
        map.insert("parentNodeId".into(), self.root_node_id());
        map.insert("rootNodeId".into(), self.root_node_id());
        map.insert("kind".into(), Value::from(kind.to_owned()));
        map.insert("status".into(), Value::from(status.to_owned()));
        map.insert("countsForRun".into(), Value::Bool(false));
        map.insert("providerThreadId".into(), self.provider_thread_id());
        map.insert("providerTurnId".into(), self.turn_id());
        map.insert(
            "nativeItemRef".into(),
            self.native_item_ref_payload(native_id),
        );
        map.insert("runtimeRequestId".into(), Value::Null);
        map.insert("checkpointScopeId".into(), Value::Null);
        map.insert("startedAt".into(), Value::from(now.to_owned()));
        map.insert(
            "completedAt".into(),
            if finished {
                Value::from(now.to_owned())
            } else {
                Value::Null
            },
        );
        Value::Object(map)
    }

    fn turn_item_payload(&self, spec: &TurnItemSpec<'_>) -> Value {
        let now = self.now();
        let (node_id, item_id, _message_id) = self.item_ids(spec.native_id);
        let mut map = Map::new();
        map.insert("id".into(), Value::from(item_id));
        map.insert(
            "threadId".into(),
            Value::from(self.request.thread_id.clone()),
        );
        map.insert("runId".into(), Value::from(self.request.run_id.clone()));
        map.insert("nodeId".into(), Value::from(node_id));
        map.insert("providerThreadId".into(), self.provider_thread_id());
        map.insert("providerTurnId".into(), self.turn_id());
        map.insert(
            "nativeItemRef".into(),
            self.native_item_ref_payload(spec.native_id),
        );
        map.insert("parentItemId".into(), Value::Null);
        map.insert("ordinal".into(), Value::from(spec.ordinal));
        map.insert("status".into(), Value::from(spec.status.to_owned()));
        map.insert("title".into(), Value::Null);
        map.insert("startedAt".into(), Value::from(now.clone()));
        map.insert(
            "completedAt".into(),
            if spec.finished {
                Value::from(now.clone())
            } else {
                Value::Null
            },
        );
        map.insert("updatedAt".into(), Value::from(now.clone()));
        map.insert("type".into(), Value::from(spec.item_type.to_owned()));
        if let Some(message_id) = spec.message_id {
            map.insert("messageId".into(), Value::from(message_id.to_owned()));
        }
        map.insert("text".into(), Value::from(spec.text.to_owned()));
        map.insert("streaming".into(), Value::Bool(false));
        Value::Object(map)
    }

    fn turn_id(&self) -> Value {
        self.turn
            .as_ref()
            .and_then(|turn| turn.get("id"))
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn turn_id_str(&self) -> Option<&str> {
        self.turn
            .as_ref()
            .and_then(|turn| turn.get("id"))
            .and_then(Value::as_str)
    }

    fn turn_completed(&mut self) -> Vec<Value> {
        if self.terminal {
            return Vec::new();
        }
        self.terminal = true;
        let now = self.now();
        // The turn end finalizes any reasoning item still streaming.
        let mut events = self.flush_open_reasoning();
        events.push(self.envelope(
            Envelope::Session,
            "provider-session.updated",
            self.session_payload("ready", &now),
        ));
        if let Some(turn) = self.turn.as_mut() {
            turn.insert("status".into(), Value::from("completed"));
            turn.insert("completedAt".into(), Value::from(now.clone()));
            // A reported token usage survives the turn's completion.
            if turn.get("tokenUsage").is_none_or(Value::is_null) {
                turn.insert(
                    "tokenUsage".into(),
                    json!({
                        "usedTokens": 0,
                        "maxTokens": Value::Null,
                        "inputTokens": 0,
                        "cachedInputTokens": 0,
                        "outputTokens": 0,
                        "updatedAt": now.clone(),
                    }),
                );
            }
            turn.insert(
                "model".into(),
                match &self.request.model {
                    Some(model) => Value::from(model.clone()),
                    None => Value::Null,
                },
            );
        }
        if let Some(turn) = self.turn.clone() {
            events.push(self.envelope(
                Envelope::Turn,
                "provider-turn.updated",
                Value::Object(turn),
            ));
        }
        if let Some(provider_thread) = self.provider_thread.clone() {
            let mut thread = provider_thread;
            thread.insert("status".into(), Value::from("active"));
            // acpRegistry has no conversation head: TS keeps `nativeConversationHeadRef` null.
            thread.insert("updatedAt".into(), Value::from(now.clone()));
            events.push(self.envelope(
                Envelope::Turn,
                "provider-thread.updated",
                Value::Object(thread),
            ));
        }
        if self.attempt.is_some() {
            events.push(self.envelope(
                Envelope::Run,
                "run-attempt.updated",
                self.attempt_payload("completed", Some(&now)),
            ));
        }
        if let Some(run) = self.run.clone() {
            let mut run = run;
            run.insert("status".into(), Value::from("completed"));
            run.insert("completedAt".into(), Value::from(now.clone()));
            events.push(self.envelope(Envelope::Run, "run.updated", Value::Object(run)));
        }
        if let Some(root) = self.root_node.clone() {
            let mut root = root;
            root.insert("status".into(), Value::from("completed"));
            root.insert("completedAt".into(), Value::from(now.clone()));
            events.push(self.envelope(Envelope::Run, "node.updated", Value::Object(root)));
        }
        if let Some(provider_thread) = self.provider_thread.clone() {
            let mut thread = provider_thread;
            thread.insert("status".into(), Value::from("idle"));
            thread.insert("updatedAt".into(), Value::from(now));
            events.push(self.envelope(
                Envelope::ThreadFinal,
                "provider-thread.updated",
                Value::Object(thread),
            ));
        }
        events
    }

    /// Ends a turn that failed: like [`TurnProjector::turn_ended`], but the signal item is the
    /// TS `makeProviderFailureTurnItem` shape (`type: "error"`, the real error text) instead of
    /// the interrupt's "Stopped by user".
    fn turn_failed(&mut self, message: &str) -> Vec<Value> {
        self.turn_ended("failed", Some(message))
    }

    /// Ends a turn that stopped or failed, mirroring the `turn_interrupt/acpRegistry` golden
    /// sequence: the provider turn, the provider thread, the run attempt, the interrupt-result
    /// signal item, the run, the root node and the idle provider thread.
    fn turn_ended(&mut self, status: &str, failure: Option<&str>) -> Vec<Value> {
        if self.terminal {
            return Vec::new();
        }
        self.terminal = true;
        let now = self.now();
        // The turn end finalizes any reasoning item still streaming.
        let mut events = self.flush_open_reasoning();
        if let Some(turn) = self.turn.as_mut() {
            turn.insert("status".into(), Value::from(status.to_owned()));
            turn.insert("completedAt".into(), Value::from(now.clone()));
            turn.insert(
                "turnTokenUsage".into(),
                json!({
                    "usageScope": "main_agent",
                    "hasSubagents": false,
                    "usageStatus": "unavailable",
                }),
            );
        }
        if let Some(turn) = self.turn.clone() {
            events.push(self.envelope(
                Envelope::Turn,
                "provider-turn.updated",
                Value::Object(turn),
            ));
        }
        if let Some(provider_thread) = self.provider_thread.clone() {
            let mut thread = provider_thread;
            thread.insert("status".into(), Value::from("active"));
            thread.insert("updatedAt".into(), Value::from(now.clone()));
            events.push(self.envelope(
                Envelope::Turn,
                "provider-thread.updated",
                Value::Object(thread),
            ));
        }
        if self.attempt.is_some() {
            events.push(self.envelope(
                Envelope::Run,
                "run-attempt.updated",
                self.attempt_payload(status, Some(&now)),
            ));
        }
        let signal_item = self.turn_end_signal_item(status, &now, failure);
        events.push(self.envelope(Envelope::Run, "turn-item.updated", signal_item));
        if let Some(run) = self.run.clone() {
            let mut run = run;
            run.insert("status".into(), Value::from(status.to_owned()));
            run.insert("completedAt".into(), Value::from(now.clone()));
            events.push(self.envelope(Envelope::Run, "run.updated", Value::Object(run)));
        }
        if let Some(root) = self.root_node.clone() {
            let mut root = root;
            root.insert("status".into(), Value::from(status.to_owned()));
            root.insert("completedAt".into(), Value::from(now.clone()));
            events.push(self.envelope(Envelope::Run, "node.updated", Value::Object(root)));
        }
        if let Some(provider_thread) = self.provider_thread.clone() {
            let mut thread = provider_thread;
            thread.insert("status".into(), Value::from("idle"));
            thread.insert("updatedAt".into(), Value::from(now));
            events.push(self.envelope(
                Envelope::ThreadFinal,
                "provider-thread.updated",
                Value::Object(thread),
            ));
        }
        events
    }

    /// Builds the terminal turn item: the interrupt's "Interrupted" signal or the provider
    /// failure item carrying `failure`.
    fn turn_end_signal_item(&mut self, status: &str, now: &str, failure: Option<&str>) -> Value {
        self.item_order += 1;
        let signal_item_id = join_id(
            "turn-item",
            &["run", &self.request.run_id, "signal", "interrupt-result"],
        );
        let signal_request_item_id = join_id(
            "turn-item",
            &["run", &self.request.run_id, "signal", "interrupt-request"],
        );
        match failure {
            None => {
                let mut signal = Map::new();
                signal.insert("id".into(), Value::from(signal_item_id));
                signal.insert(
                    "threadId".into(),
                    Value::from(self.request.thread_id.clone()),
                );
                signal.insert("runId".into(), Value::from(self.request.run_id.clone()));
                signal.insert("nodeId".into(), self.root_node_id());
                signal.insert("providerThreadId".into(), self.provider_thread_id());
                signal.insert("providerTurnId".into(), Value::Null);
                signal.insert("nativeItemRef".into(), Value::Null);
                signal.insert("parentItemId".into(), Value::from(signal_request_item_id));
                signal.insert("ordinal".into(), Value::from(self.item_order));
                signal.insert("status".into(), Value::from(status.to_owned()));
                signal.insert("title".into(), Value::from("Interrupted"));
                signal.insert("startedAt".into(), Value::from(now));
                signal.insert("completedAt".into(), Value::from(now));
                signal.insert("updatedAt".into(), Value::from(now));
                signal.insert("type".into(), Value::from("run_interrupt_result"));
                signal.insert("message".into(), Value::from("Stopped by user"));
                Value::Object(signal)
            }
            Some(message) => {
                let native_id = format!(
                    "terminal-failure:{}",
                    self.turn_id_str().unwrap_or_default()
                );
                let (_, item_id, _) = self.item_ids(&native_id);
                let mut signal = Map::new();
                signal.insert("id".into(), Value::from(item_id));
                signal.insert(
                    "threadId".into(),
                    Value::from(self.request.thread_id.clone()),
                );
                signal.insert("runId".into(), Value::from(self.request.run_id.clone()));
                signal.insert("nodeId".into(), self.root_node_id());
                signal.insert("providerThreadId".into(), self.provider_thread_id());
                signal.insert("providerTurnId".into(), Value::Null);
                signal.insert("nativeItemRef".into(), Value::Null);
                signal.insert("parentItemId".into(), Value::Null);
                signal.insert("ordinal".into(), Value::from(self.item_order));
                signal.insert("status".into(), Value::from("failed"));
                signal.insert("title".into(), Value::from("Provider error"));
                signal.insert("startedAt".into(), Value::from(now));
                signal.insert("completedAt".into(), Value::from(now));
                signal.insert("updatedAt".into(), Value::from(now));
                signal.insert("type".into(), Value::from("error"));
                signal.insert(
                    "failure".into(),
                    json!({ "class": "unknown", "message": message, "code": null, "retryable": null }),
                );
                Value::Object(signal)
            }
        }
    }
}

/// The first record of projection table `table` matching `predicate`, as an owned map.
fn find_object(
    projection: &Map<String, Value>,
    table: &str,
    predicate: impl Fn(&Value) -> bool,
) -> Option<Map<String, Value>> {
    projection
        .get(table)
        .and_then(Value::as_array)?
        .iter()
        .find(|record| predicate(record))
        .and_then(Value::as_object)
        .cloned()
}

/// The session capabilities TS reports for the `acpRegistry` driver, as recorded in the
/// `turn_interrupt/acpRegistry` golden run.
fn acp_registry_capabilities() -> Value {
    json!({
        "sessions": {
            "supportsMultipleProviderThreadsPerSession": false,
            "supportsModelSwitchInSession": true,
            "supportsProviderSwitchingViaHandoff": true,
            "supportsRuntimeModeSwitchInSession": false,
            "pendingRequestsSurviveRestart": false
        },
        "threads": {
            "canCreateEmptyThread": true,
            "canReadThreadSnapshot": true,
            "canRollbackThread": true,
            "canForkThread": false,
            "canForkFromTurn": false,
            "canForkFromSubagentThread": false,
            "exposesNativeThreadId": true
        },
        "turns": {
            "exposesNativeTurnId": false,
            "emitsTurnStarted": true,
            "emitsTurnCompleted": true,
            "supportsInterrupt": true,
            "supportsNativeResume": false,
            "supportsActiveSteering": false,
            "supportsSteeringByInterruptRestart": true,
            "supportsQueuedMessages": true,
            "terminalStatusQuality": "strong"
        },
        "streaming": {
            "streamsAssistantText": true,
            "streamsReasoning": true,
            "streamsToolOutput": true,
            "streamsPlanText": false,
            "emitsMessageCompleted": true
        },
        "tools": {
            "exposesToolItemIds": true,
            "emitsToolStarted": true,
            "emitsToolCompleted": true,
            "emitsToolOutput": true,
            "supportsMcpTools": true,
            "supportsDynamicToolCallbacks": false
        },
        "approvals": {
            "supportsCommandApproval": true,
            "supportsFileReadApproval": true,
            "supportsFileChangeApproval": true,
            "supportsApplyPatchApproval": false,
            "approvalsHaveNativeRequestIds": false,
            "approvalCallbacksAreLiveOnly": true,
            "approvalsCanOriginateFromSubagents": false
        },
        "planning": {
            "emitsPlanUpdated": true,
            "emitsTodoList": true,
            "emitsProposedPlan": false,
            "supportsStructuredQuestions": true,
            "planDeltasHaveItemIds": false
        },
        "subagents": {
            "supportsSubagents": false,
            "exposesSubagentThreadIds": false,
            "emitsSubagentLifecycle": false,
            "canWaitForSubagents": false,
            "canCloseSubagents": false,
            "canForkSubagentThread": false
        },
        "context": {
            "acceptsSystemContext": false,
            "acceptsDeveloperContext": false,
            "acceptsSyntheticUserContext": true,
            "canGenerateSummaries": true,
            "canConsumeHandoffSummaries": true,
            "supportsDeltaHandoff": true,
            "supportsFullThreadHandoff": true,
            "maxRecommendedHandoffChars": null
        },
        "checkpointing": {
            "appCanCheckpointFilesystem": true,
            "supportsNestedCheckpointScopes": true,
            "providerCanRollbackConversation": false,
            "providerRollbackReturnsSnapshot": true,
            "providerCanReadConversationSnapshot": true
        },
        "identity": {
            "nativeThreadIds": "strong",
            "nativeTurnIds": "weak",
            "nativeItemIds": "weak",
            "nativeRequestIds": "weak"
        },
        "runtimePolicy": {
            "enforcement": "client-boundary"
        }
    })
}

/// Maps one ACP plan entry array to the contract's `todo_list` plan steps.
fn plan_steps(entries: &Value) -> Value {
    let rows: &[Value] = entries.as_array().map_or(&[], Vec::as_slice);
    let steps: Vec<Value> = rows
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let text = entry.get("content").and_then(Value::as_str)?;
            let status = match entry.get("status").and_then(Value::as_str) {
                Some("completed") => "completed",
                Some("in_progress") => "running",
                _ => "pending",
            };
            Some(json!({
                "id": format!("step-{}", index + 1),
                "text": text,
                "status": status,
            }))
        })
        .collect();
    Value::Array(steps)
}

/// The provider's `ProviderRequestKind` for one driver-reported approval kind, accepting the ACP
/// tool-kind spelling too; anything else stays `permission`.
fn provider_request_kind(kind: &str) -> &'static str {
    match kind {
        "command" | "execute" => "command",
        "file-read" | "read" => "file-read",
        "file-change" | "edit" | "delete" | "move" => "file-change",
        "mcp-elicitation" => "mcp-elicitation",
        _ => "permission",
    }
}

/// The first non-negative integer the driver reported under any of `keys`, if any.
fn pick_counter(usage: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .filter_map(|key| usage.get(*key))
        .find_map(non_negative_int)
}

/// Builds the contract's `tokenUsage` object from a driver's usage keys; `None` when no positive
/// total can be derived, because the contract requires `usedTokens`.
fn build_token_usage(usage: &Value, now: &str) -> Option<Value> {
    let input = pick_counter(usage, &["inputTokens", "input"]);
    let output = pick_counter(usage, &["outputTokens", "output"]);
    let used = pick_counter(usage, &["totalTokens", "used"]).or(match (input, output) {
        (Some(input), Some(output)) => input.checked_add(output),
        _ => None,
    })?;
    let mut map = Map::new();
    map.insert("usedTokens".into(), json!(used));
    if let Some(max_tokens) = pick_counter(usage, &["maxTokens", "size"]) {
        map.insert("maxTokens".into(), json!(max_tokens));
    }
    if let Some(input) = input {
        map.insert("inputTokens".into(), json!(input));
    }
    if let Some(cached) = pick_counter(
        usage,
        &[
            "cachedInputTokens",
            "cacheRead",
            "cachedReadTokens",
            "cachedTokens",
        ],
    ) {
        map.insert("cachedInputTokens".into(), json!(cached));
    }
    if let Some(output) = output {
        map.insert("outputTokens".into(), json!(output));
    }
    if let Some(reasoning) = pick_counter(
        usage,
        &["reasoningOutputTokens", "thoughtTokens", "reasoningTokens"],
    ) {
        map.insert("reasoningOutputTokens".into(), json!(reasoning));
    }
    map.insert("updatedAt".into(), Value::from(now));
    Some(Value::Object(map))
}

/// Reads one usage field as a non-negative integer, accepting integer-valued floats.
fn non_negative_int(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        _ => None,
    }
}

/// The `command_execution` input string: the input `command` (joined with spaces when an array),
/// falling back to the tool title and then `"tool"`.
fn command_input(input: &Value, title: &str) -> String {
    let command = match input.get("command") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    };
    required_text(&command, title)
}

/// The `file_change` file name: the first input path field (or the first location's path),
/// falling back to the tool title and then `"tool"`.
fn file_name(input: &Value, title: &str) -> String {
    let path = ["path", "file_path", "filePath"]
        .iter()
        .filter_map(|key| input.get(*key))
        .find_map(Value::as_str)
        .or_else(|| {
            input
                .get("locations")
                .and_then(Value::as_array)
                .and_then(|locations| locations.first())
                .and_then(|location| location.get("path"))
                .and_then(Value::as_str)
        });
    required_text(path.unwrap_or_default(), title)
}

/// A required contract string: the first non-empty trimmed candidate wins, then `"tool"`.
fn required_text(primary: &str, title: &str) -> String {
    if !t3_contracts::js::js_trim(primary).is_empty() {
        return primary.to_owned();
    }
    if !t3_contracts::js::js_trim(title).is_empty() {
        return title.to_owned();
    }
    "tool".to_owned()
}

/// The string form of a tool output, when the provider reported one.
fn output_text(output: &Value) -> Option<String> {
    match output {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => serde_json::to_string(other).ok(),
    }
}

/// The first of `keys` holding a string, when any.
fn first_string(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| value.get(*key))
        .find_map(Value::as_str)
        .map(str::to_owned)
}
