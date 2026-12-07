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
            } => self.tool_call(item_key, title, Some(input), None, "running", false),
            ProviderRuntimeEvent::ToolCallCompleted {
                item_key,
                output,
                success,
            } => {
                let status = if *success { "completed" } else { "failed" };
                self.tool_call(item_key, "", None, Some(output), status, true)
            }
            ProviderRuntimeEvent::TurnCompleted { stop_reason } => {
                let _ = stop_reason;
                self.turn_completed()
            }
            ProviderRuntimeEvent::TurnInterrupted => self.turn_ended("interrupted"),
            // Reasoning, plan, usage and approval events have no domain projection yet.
            ProviderRuntimeEvent::ReasoningDelta { .. }
            | ProviderRuntimeEvent::PlanUpdated { .. }
            | ProviderRuntimeEvent::TokenUsage { .. }
            | ProviderRuntimeEvent::ApprovalRequested { .. }
            | ProviderRuntimeEvent::ApprovalResolved { .. } => Vec::new(),
            ProviderRuntimeEvent::TurnFailed { message } => {
                let _ = message;
                self.turn_ended("failed")
            }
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
    fn open_item(&mut self, item_key: &str) -> Option<ItemState> {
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
        if self.open_item(item_key).is_none() {
            return Vec::new();
        }
        if let Some(item) = self.items.get_mut(item_key) {
            item.text.push_str(text);
        }
        Vec::new()
    }

    /// The completed assistant item commits its reasoning node/turn-item pair, its assistant
    /// node/turn-item pair and the `message.updated` record, in the golden sequence's order.
    fn assistant_completed(&mut self, item_key: &str) -> Vec<Value> {
        if self.open_item(item_key).is_none() {
            return Vec::new();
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
        let mut events = vec![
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
        ];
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

    fn tool_call(
        &mut self,
        item_key: &str,
        title: &str,
        input: Option<&Value>,
        output: Option<&Value>,
        status: &str,
        finished: bool,
    ) -> Vec<Value> {
        if self.open_item(item_key).is_none() {
            return Vec::new();
        }
        if let Some(item) = self.items.get_mut(item_key) {
            item.opened = true;
            // The completion carries no title or input: keep the ones the start reported.
            if item.tool.is_none() {
                item.tool = Some((title.to_owned(), input.cloned().unwrap_or(Value::Null)));
            }
        }
        let Some(state) = self.items.get(item_key).cloned() else {
            return Vec::new();
        };
        let (tool_title, tool_input) = state.tool.clone().unwrap_or_default();
        let now = self.now();
        let mut events = vec![self.envelope(
            Envelope::Turn,
            "node.updated",
            self.item_node_payload(&state.native_item_ref, "tool_call", status, &now, finished),
        )];
        // A provider tool without a dedicated TS item maps to `dynamic_tool`.
        let mut item = self.turn_item_payload(&TurnItemSpec {
            native_id: &state.native_item_ref,
            item_type: "dynamic_tool",
            status,
            finished,
            message_id: None,
            ordinal: state.ordinal,
            text: &state.text,
        });
        if let Some(map) = item.as_object_mut() {
            map.remove("text");
            map.remove("streaming");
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

    fn turn_completed(&mut self) -> Vec<Value> {
        if self.terminal {
            return Vec::new();
        }
        self.terminal = true;
        let now = self.now();
        let mut events = Vec::new();
        events.push(self.envelope(
            Envelope::Session,
            "provider-session.updated",
            self.session_payload("ready", &now),
        ));
        if let Some(turn) = self.turn.as_mut() {
            turn.insert("status".into(), Value::from("completed"));
            turn.insert("completedAt".into(), Value::from(now.clone()));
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

    /// Ends a turn that stopped or failed, mirroring the `turn_interrupt/acpRegistry` golden
    /// sequence: the provider turn, the provider thread, the run attempt, the interrupt-result
    /// signal item, the run, the root node and the idle provider thread.
    fn turn_ended(&mut self, status: &str) -> Vec<Value> {
        if self.terminal {
            return Vec::new();
        }
        self.terminal = true;
        let now = self.now();
        let mut events = Vec::new();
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
        self.item_order += 1;
        let signal_item_id = join_id(
            "turn-item",
            &["run", &self.request.run_id, "signal", "interrupt-result"],
        );
        let signal_request_item_id = join_id(
            "turn-item",
            &["run", &self.request.run_id, "signal", "interrupt-request"],
        );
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
        signal.insert("startedAt".into(), Value::from(now.clone()));
        signal.insert("completedAt".into(), Value::from(now.clone()));
        signal.insert("updatedAt".into(), Value::from(now.clone()));
        signal.insert("type".into(), Value::from("run_interrupt_result"));
        signal.insert("message".into(), Value::from("Stopped by user"));
        events.push(self.envelope(Envelope::Run, "turn-item.updated", Value::Object(signal)));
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
