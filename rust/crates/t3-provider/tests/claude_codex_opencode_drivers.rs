//! The Claude Code, Codex, and OpenCode drivers against the scripted/replay mock agent and a
//! local axum OpenCode server: full turns, approvals through the broker, interrupts, crashes,
//! transcript replays, SSE parsing over the wire, and stream reconnection.

// reason: tests may panic on an unexpected fixture shape or a transport failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};

use t3_provider::drivers::claude_driver::{ClaudeDriver, ClaudeDriverConfig};
use t3_provider::drivers::codex_driver::{CodexDriver, CodexDriverConfig};
use t3_provider::drivers::opencode_driver::{OpenCodeDriver, OpenCodeDriverConfig};
use t3_provider::drivers::{ApprovalBroker, ApprovalDecision};
use t3_provider::traits::{ProviderDriver, ProviderRuntimeEvent, ProviderTurnRequest};

fn mock_agent() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("support")
        .join("claude_codex_mock.mjs")
}

/// The drivers prepend their real binary's subcommand/flags (`claude -p ...`, `codex app-server`)
/// before `config.args`, so the tests spawn a tiny wrapper that execs the mock with the original
/// arguments; the mock skips everything before its mode argument.
fn mock_wrapper(dir: &Path) -> PathBuf {
    let wrapper = dir.join("mock_wrapper.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexec node \"{}\" \"$@\"\n",
            mock_agent().to_string_lossy()
        ),
    )
    .expect("wrapper writes");
    let _ = std::fs::set_permissions(
        &wrapper,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    );
    wrapper
}

fn fixture(scenario: &str, file: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("apps")
        .join("server")
        .join("src")
        .join("orchestration-v2")
        .join("testkit")
        .join("fixtures")
        .join(scenario)
        .join(file)
}

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

macro_rules! require_node {
    () => {
        if !node_available() {
            eprintln!("skipping: node is not on PATH");
            return;
        }
    };
}

fn request(input_text: &str) -> ProviderTurnRequest {
    ProviderTurnRequest {
        thread_id: "thread-1".to_owned(),
        run_id: "run-1".to_owned(),
        provider_instance_id: "test".to_owned(),
        driver: "driver".to_owned(),
        cwd: None,
        input_text: input_text.to_owned(),
        model: None,
        projection: Map::new(),
        resume: None,
    }
}

fn write_script(dir: &Path, name: &str, entries: &[Value], log_name: &str) -> (PathBuf, PathBuf) {
    let script = dir.join(name);
    let mut body = String::new();
    for entry in entries {
        body.push_str(&entry.to_string());
        body.push('\n');
    }
    std::fs::write(&script, body).expect("script writes");
    (script, dir.join(log_name))
}

fn write_replay(dir: &Path, name: &str, frames: &[Value], log_name: &str) -> (PathBuf, PathBuf) {
    let script = dir.join(name);
    let mut body = String::new();
    for frame in frames {
        body.push_str(&frame.to_string());
        body.push('\n');
    }
    std::fs::write(&script, body).expect("replay writes");
    (script, dir.join(log_name))
}

/// Runs one turn and collects events until the terminal event; the optional approval is resolved
/// when the matching `ApprovalRequested` arrives.
async fn run_case(
    driver: impl ProviderDriver + 'static,
    broker: &ApprovalBroker,
    request: ProviderTurnRequest,
    interrupt: bool,
    resolve: Option<(&str, ApprovalDecision)>,
) -> Vec<ProviderRuntimeEvent> {
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<ProviderRuntimeEvent>();
    let (interrupt_tx, interrupt_rx) = watch::channel(false);
    if interrupt {
        interrupt_tx.send(true).expect("interrupt sends");
    }
    let handle =
        tokio::spawn(async move { driver.run_turn(request, events_tx, interrupt_rx).await });
    let mut events = Vec::new();
    let deadline = tokio::time::sleep(Duration::from_secs(30));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            event = events_rx.recv() => {
                let Some(event) = event else { break };
                if let (Some((wanted_id, decision)), ProviderRuntimeEvent::ApprovalRequested { request_id, .. }) = (&resolve, &event)
                    && wanted_id == request_id {
                        broker.resolve(request_id, *decision);
                    }
                let terminal = matches!(
                    event,
                    ProviderRuntimeEvent::TurnCompleted { .. }
                        | ProviderRuntimeEvent::TurnInterrupted
                        | ProviderRuntimeEvent::TurnFailed { .. }
                );
                events.push(event);
                if terminal {
                    break;
                }
            }
            () = &mut deadline => panic!("the turn did not settle within 30s"),
        }
    }
    drop(interrupt_tx);
    let result = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("run_turn finishes within 5s")
        .expect("the task joins");
    assert!(result.is_ok(), "run_turn returns Ok, got {result:?}");
    events
}

fn assistant_text(events: &[ProviderRuntimeEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ProviderRuntimeEvent::AssistantDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn log_lines(log_path: &Path) -> Vec<Value> {
    let content = std::fs::read_to_string(log_path).unwrap_or_default();
    content
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn stdin_frames(log: &[Value]) -> Vec<String> {
    log.iter()
        .filter(|entry| entry.get("kind").and_then(Value::as_str) == Some("stdin"))
        .filter_map(|entry| entry.get("line").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

// ---------------------------------------------------------------------------
// Claude: scripted mock
// ---------------------------------------------------------------------------

fn claude_driver(
    wrapper: &Path,
    script: &Path,
    log: &Path,
    broker: ApprovalBroker,
) -> ClaudeDriver {
    ClaudeDriver::new(
        ClaudeDriverConfig {
            program: wrapper.to_string_lossy().into_owned(),
            args: vec![
                mock_agent().to_string_lossy().into_owned(),
                "scripted".to_owned(),
                script.to_string_lossy().into_owned(),
                log.to_string_lossy().into_owned(),
            ],
            env: Vec::new(),
        },
        broker,
    )
}

#[tokio::test]
async fn claude_scripted_full_turn() {
    require_node!();
    let dir = tempfile::tempdir().expect("tempdir");
    let script_entries = vec![json!({
        "on": "stdin",
        "match": "\"type\":\"user\"",
        "emit": [
            {"type": "system", "subtype": "init", "session_id": "sess-claude-1", "model": "claude-sonnet-4-6"},
            {"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_1", "role": "assistant"}}},
            {"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Hello from "}}},
            {"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "thinking_delta", "thinking": "pondering"}}},
            {"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "claude"}}},
            {"type": "result", "subtype": "success", "is_error": false, "session_id": "sess-claude-1",
             "usage": {"input_tokens": 3, "cache_read_input_tokens": 10, "cache_creation_input_tokens": 5,
                        "output_tokens": 20, "output_tokens_details": {"thinking_tokens": 4}}}
        ]
    })];
    let (script, log) = write_script(
        dir.path(),
        "claude_full.jsonl",
        &script_entries,
        "claude_full.log",
    );
    let broker = ApprovalBroker::new();
    let driver = ClaudeDriver::new(
        ClaudeDriverConfig {
            program: mock_wrapper(dir.path()).to_string_lossy().into_owned(),
            args: vec![
                mock_agent().to_string_lossy().into_owned(),
                "scripted".to_owned(),
                script.to_string_lossy().into_owned(),
                log.to_string_lossy().into_owned(),
            ],
            env: Vec::new(),
        },
        broker.clone(),
    );
    let events = run_case(driver, &broker, request("hi"), false, None).await;
    assert!(!events.is_empty(), "claude full turn produced no events");
    assert!(matches!(
        &events[0],
        ProviderRuntimeEvent::SessionReady { native_thread_id } if native_thread_id == "sess-claude-1"
    ));
    assert!(events
        .iter()
        .any(|event| matches!(event, ProviderRuntimeEvent::TurnStarted { native_turn_id } if native_turn_id == "msg_1")));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ReasoningDelta { text, .. } if text == "pondering"
    )));
    assert_eq!(assistant_text(&events), "Hello from claude");
    assert!(
        events.iter().any(|event| match event {
            ProviderRuntimeEvent::TokenUsage { usage } => {
                usage.get("inputTokens").and_then(Value::as_f64) == Some(18.0)
            }
            _ => false,
        }),
        "claude usage mismatch: {events:?}"
    );
    assert!(events
        .iter()
        .any(|event| matches!(event, ProviderRuntimeEvent::AssistantCompleted { item_key } if item_key == "msg_1")));
    assert!(events
        .iter()
        .any(|event| matches!(event, ProviderRuntimeEvent::TurnCompleted { stop_reason } if stop_reason == "success")));
    let stdin = stdin_frames(&log_lines(&log));
    assert!(
        stdin
            .iter()
            .any(|line| line.contains("\"type\":\"user\"") && line.contains("hi")),
        "the driver wrote the user message: {stdin:?}"
    );
}

#[tokio::test]
async fn claude_scripted_permission_via_can_use_tool() {
    require_node!();
    let dir = tempfile::tempdir().expect("tempdir");
    let script_entries = vec![
        json!({
            "on": "stdin",
            "match": "\"type\":\"user\"",
            "emit": [
                {"type": "system", "subtype": "init", "session_id": "sess-claude-2"},
                {"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_1"}}},
                {"type": "control_request", "request_id": "req-tool-1",
                 "request": {"subtype": "can_use_tool", "tool_name": "Bash", "tool_use_id": "tu_1",
                              "input": {"command": "ls"}}}
            ]
        }),
        json!({
            "on": "stdin",
            "match": "control_response",
            "emit": [
                {"type": "user", "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "tu_1", "content": "file.txt", "is_error": false}]}},
                {"type": "result", "subtype": "success", "is_error": false, "session_id": "sess-claude-2", "usage": {}}
            ]
        }),
    ];
    let (script, log) = write_script(
        dir.path(),
        "claude_permission.jsonl",
        &script_entries,
        "claude_permission.log",
    );
    let broker = ApprovalBroker::new();
    let wrapper = mock_wrapper(dir.path());
    let driver = claude_driver(&wrapper, &script, &log, broker.clone());
    let events = run_case(
        driver,
        &broker,
        request("run ls"),
        false,
        Some(("req-tool-1", ApprovalDecision::Accept)),
    )
    .await;
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ApprovalRequested { request_id, kind, title, .. }
            if request_id == "req-tool-1" && kind == "tool" && title == "Bash"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ApprovalResolved { request_id, decision }
            if request_id == "req-tool-1" && *decision == ApprovalDecision::Accept
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ToolCallCompleted { item_key, success, .. }
            if item_key == "tu_1" && *success
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderRuntimeEvent::TurnCompleted { .. }))
    );
    let stdin = stdin_frames(&log_lines(&log));
    let reply = stdin
        .iter()
        .find(|line| line.contains("control_response"))
        .expect("the driver answered the permission request");
    let reply: Value = serde_json::from_str(reply).expect("reply parses");
    assert_eq!(
        reply
            .pointer("/response/response/behavior")
            .and_then(Value::as_str),
        Some("allow")
    );
    assert_eq!(
        reply
            .pointer("/response/response/toolUseID")
            .and_then(Value::as_str),
        Some("tu_1")
    );
    assert_eq!(
        reply
            .pointer("/response/request_id")
            .and_then(Value::as_str),
        Some("req-tool-1")
    );
}

#[tokio::test]
async fn claude_scripted_interrupt() {
    require_node!();
    let dir = tempfile::tempdir().expect("tempdir");
    let script_entries = vec![
        json!({
            "on": "stdin",
            "match": "\"type\":\"user\"",
            "emit": [
                {"type": "system", "subtype": "init", "session_id": "sess-claude-3"},
                {"type": "stream_event", "event": {"type": "message_start", "message": {"id": "msg_1"}}},
                {"type": "stream_event", "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "working"}}}
            ]
        }),
        json!({
            "on": "stdin",
            "match": "\"subtype\":\"interrupt\"",
            "emit": [
                {"type": "result", "subtype": "success", "is_error": false, "session_id": "sess-claude-3", "usage": {}}
            ]
        }),
    ];
    let (script, log) = write_script(
        dir.path(),
        "claude_interrupt.jsonl",
        &script_entries,
        "claude_interrupt.log",
    );
    let wrapper = mock_wrapper(dir.path());
    let broker = ApprovalBroker::new();
    let driver = claude_driver(&wrapper, &script, &log, broker.clone());
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<ProviderRuntimeEvent>();
    let (interrupt_tx, interrupt_rx) = watch::channel(false);
    let request = request("keep working");
    let handle =
        tokio::spawn(async move { driver.run_turn(request, events_tx, interrupt_rx).await });
    // Let the child start, then interrupt.
    tokio::time::sleep(Duration::from_millis(300)).await;
    interrupt_tx.send(true).expect("interrupt sends");
    drop(interrupt_tx);
    let mut events = Vec::new();
    let deadline = tokio::time::sleep(Duration::from_secs(30));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            event = events_rx.recv() => {
                let Some(event) = event else { break };
                let terminal = matches!(
                    event,
                    ProviderRuntimeEvent::TurnCompleted { .. }
                        | ProviderRuntimeEvent::TurnInterrupted
                        | ProviderRuntimeEvent::TurnFailed { .. }
                );
                events.push(event);
                if terminal {
                    break;
                }
            }
            () = &mut deadline => panic!("the interrupted turn did not settle within 30s"),
        }
    }
    let result = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("run_turn finishes within 5s")
        .expect("the task joins");
    assert!(result.is_ok());
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderRuntimeEvent::TurnInterrupted)),
        "the interrupted turn ended with {events:?}"
    );
    assert!(events
        .iter()
        .any(|event| matches!(event, ProviderRuntimeEvent::AssistantDelta { text, .. } if text == "working")));
    let stdin = stdin_frames(&log_lines(&log));
    assert!(
        stdin
            .iter()
            .any(|line| line.contains("\"subtype\":\"interrupt\""))
    );
}

#[tokio::test]
async fn claude_scripted_crash_fails_the_turn() {
    require_node!();
    let dir = tempfile::tempdir().expect("tempdir");
    let script_entries = vec![json!({
        "on": "start",
        "emit": {"type": "system", "subtype": "init", "session_id": "sess-claude-4"},
        "stderr": "claude exploded: auth failure",
        "exitAfter": true
    })];
    let (script, log) = write_script(
        dir.path(),
        "claude_crash.jsonl",
        &script_entries,
        "claude_crash.log",
    );
    let wrapper = mock_wrapper(dir.path());
    let broker = ApprovalBroker::new();
    let driver = claude_driver(&wrapper, &script, &log, broker.clone());
    let events = run_case(driver, &broker, request("hi"), false, None).await;
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::SessionReady { native_thread_id } if native_thread_id == "sess-claude-4"
    )));
    assert!(
        events.iter().any(|event| match event {
            ProviderRuntimeEvent::TurnFailed { message } => message.contains("claude exploded"),
            _ => false,
        }),
        "the crash produced {events:?}"
    );
}

// ---------------------------------------------------------------------------
// Claude: real transcript replays
// ---------------------------------------------------------------------------

#[tokio::test]
async fn claude_replays_recorded_transcripts() {
    require_node!();
    let cases: Vec<(&str, &str)> = vec![
        ("claude_auto_mode", "auto mode fixture written"),
        (
            "claude_local_bash_task",
            "claude local bash task fixture complete",
        ),
    ];
    assert!(!cases.is_empty(), "the replay cases must not be empty");
    for (scenario, expected_text) in cases {
        let transcript = fixture(scenario, "claude_transcript.ndjson");
        assert!(
            transcript.exists(),
            "{scenario} transcript is missing at {}",
            transcript.display()
        );
        let dir = tempfile::tempdir().expect("tempdir");
        let log = dir.path().join(format!("{scenario}.log"));
        // The mock replays the real transcript file directly.
        let wrapper = mock_wrapper(dir.path());
        let driver = ClaudeDriver::new(
            ClaudeDriverConfig {
                program: wrapper.to_string_lossy().into_owned(),
                args: vec![
                    mock_agent().to_string_lossy().into_owned(),
                    "replay".to_owned(),
                    transcript.to_string_lossy().into_owned(),
                    log.to_string_lossy().into_owned(),
                ],
                env: Vec::new(),
            },
            ApprovalBroker::new(),
        );
        let mut request = request("replay the fixture");
        request.driver = "claudeAgent".to_owned();
        if scenario == "claude_auto_mode" {
            request.model = Some("claude-sonnet-4-6".to_owned());
        }
        let broker = ApprovalBroker::new();
        let events = run_case(driver, &broker, request, false, None).await;
        assert!(!events.is_empty(), "{scenario} replay produced no events");
        if scenario == "claude_auto_mode" {
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    ProviderRuntimeEvent::SessionReady { native_thread_id }
                        if native_thread_id == "13f21071-12f2-4599-a46e-bae1eebc6f29"
                )),
                "{scenario} session id: {events:?}"
            );
            assert_eq!(
                assistant_text(&events),
                expected_text,
                "{scenario} assistant text mismatch"
            );
            assert!(
                events.iter().any(|event| match event {
                    ProviderRuntimeEvent::TokenUsage { usage } => {
                        usage.get("inputTokens").and_then(Value::as_f64) == Some(57445.0)
                            && usage.get("reasoningTokens").and_then(Value::as_f64) == Some(55.0)
                    }
                    _ => false,
                }),
                "{scenario} usage mismatch"
            );
        } else {
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    ProviderRuntimeEvent::ToolCallStarted { item_key, title, .. }
                        if item_key == "toolu_01QHaWEM6vnYqxYPvpqv6Xq4" && title == "Bash"
                )),
                "{scenario} tool call missing"
            );
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    ProviderRuntimeEvent::ToolCallCompleted { item_key, success, .. }
                        if item_key == "toolu_01QHaWEM6vnYqxYPvpqv6Xq4" && *success
                )),
                "{scenario} tool completion missing"
            );
            let text = assistant_text(&events);
            assert!(
                text.contains("I'll run the typecheck command now."),
                "{scenario} text: {text}"
            );
            assert!(text.contains(expected_text), "{scenario} text: {text}");
        }
        assert!(
            events
                .iter()
                .any(|event| matches!(event, ProviderRuntimeEvent::TurnCompleted { .. })),
            "{scenario} did not complete: {events:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Codex: scripted mock
// ---------------------------------------------------------------------------

fn codex_driver(wrapper: &Path, script: &Path, log: &Path, broker: ApprovalBroker) -> CodexDriver {
    CodexDriver::new(
        CodexDriverConfig {
            program: wrapper.to_string_lossy().into_owned(),
            args: vec![
                mock_agent().to_string_lossy().into_owned(),
                "scripted".to_owned(),
                script.to_string_lossy().into_owned(),
                log.to_string_lossy().into_owned(),
            ],
            env: Vec::new(),
        },
        broker,
    )
}

fn codex_handshake_entries() -> Vec<Value> {
    vec![
        json!({"on": "request", "match": "initialize", "emit": {"id": "$reqId", "result": {"userAgent": "mock/0.0.0"}}}),
        json!({"on": "request", "match": "config/read", "emit": {"id": "$reqId", "result": {"config": {}, "origins": {}}}}),
        json!({"on": "request", "match": "thread/start", "emit": {"id": "$reqId", "result": {"thread": {"id": "th-1"}}}}),
        json!({"on": "request", "match": "thread/name/set", "emit": {"id": "$reqId", "result": {}}}),
        json!({"on": "request", "match": "config/read", "emit": {"id": "$reqId", "result": {"config": {}, "origins": {}}}}),
    ]
}

#[tokio::test]
async fn codex_scripted_full_turn() {
    require_node!();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut entries = codex_handshake_entries();
    entries.push(json!({
        "on": "request",
        "match": "turn/start",
        "emit": [
            {"id": "$reqId", "result": {"turn": {"id": "tn-1", "status": "inProgress"}}},
            {"method": "thread/started", "params": {"thread": {"id": "th-1"}}},
            {"method": "item/started", "params": {"item": {"type": "commandExecution", "id": "exec-1", "command": "echo hi", "status": "inProgress"}}},
            {"method": "item/agentMessage/delta", "params": {"threadId": "th-1", "turnId": "tn-1", "itemId": "msg-1", "delta": "Hello "}},
            {"method": "item/agentMessage/delta", "params": {"threadId": "th-1", "turnId": "tn-1", "itemId": "msg-1", "delta": "world"}},
            {"method": "item/completed", "params": {"item": {"type": "agentMessage", "id": "msg-1", "text": "Hello world"}}},
            {"method": "item/completed", "params": {"item": {"type": "commandExecution", "id": "exec-1", "status": "completed", "aggregatedOutput": "hi"}}},
            {"method": "thread/tokenUsage/updated", "params": {"tokenUsage": {"total": {"totalTokens": 42}}}},
            {"method": "turn/completed", "params": {"threadId": "th-1", "turn": {"id": "tn-1", "status": "completed"}}}
        ]
    }));
    let (script, log) = write_script(dir.path(), "codex_full.jsonl", &entries, "codex_full.log");
    let broker = ApprovalBroker::new();
    let wrapper = mock_wrapper(dir.path());
    let driver = codex_driver(&wrapper, &script, &log, broker.clone());
    let events = run_case(driver, &broker, request("say hello"), false, None).await;
    assert!(!events.is_empty(), "codex full turn produced no events");
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::SessionReady { native_thread_id } if native_thread_id == "th-1"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::TurnStarted { native_turn_id } if native_turn_id == "tn-1"
    )));
    assert_eq!(assistant_text(&events), "Hello world");
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ToolCallStarted { item_key, title, .. } if item_key == "exec-1" && title == "echo hi"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ToolCallCompleted { item_key, success, .. } if item_key == "exec-1" && *success
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::AssistantCompleted { item_key } if item_key == "msg-1"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::TokenUsage { usage } if usage.get("total").is_some()
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::TurnCompleted { stop_reason } if stop_reason == "completed"
    )));
}

#[tokio::test]
async fn codex_scripted_approval() {
    require_node!();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut entries = codex_handshake_entries();
    entries.push(json!({
        "on": "request",
        "match": "turn/start",
        "emit": [
            {"id": "$reqId", "result": {"turn": {"id": "tn-1", "status": "inProgress"}}},
            {"id": 0, "method": "item/commandExecution/requestApproval",
             "params": {"threadId": "th-1", "turnId": "tn-1", "itemId": "exec-1", "command": "rm -rf /tmp/x"}}
        ]
    }));
    entries.push(json!({
        "on": "response",
        "match": "0",
        "emit": {"method": "turn/completed", "params": {"threadId": "th-1", "turn": {"id": "tn-1", "status": "completed"}}}
    }));
    let (script, log) = write_script(
        dir.path(),
        "codex_approval.jsonl",
        &entries,
        "codex_approval.log",
    );
    let broker = ApprovalBroker::new();
    let wrapper = mock_wrapper(dir.path());
    let driver = codex_driver(&wrapper, &script, &log, broker.clone());
    let events = run_case(
        driver,
        &broker,
        request("clean up"),
        false,
        Some(("0", ApprovalDecision::Accept)),
    )
    .await;
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ApprovalRequested { request_id, kind, title, .. }
            if request_id == "0" && kind == "command" && title == "rm -rf /tmp/x"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ApprovalResolved { request_id, decision }
            if request_id == "0" && *decision == ApprovalDecision::Accept
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderRuntimeEvent::TurnCompleted { .. }))
    );
    let stdin = stdin_frames(&log_lines(&log));
    let reply = stdin
        .iter()
        .find(|line| line.contains("\"id\":0"))
        .expect("the driver answered the approval");
    assert_eq!(
        serde_json::from_str::<Value>(reply).expect("reply parses")["result"]["decision"],
        json!("accept")
    );
}

#[tokio::test]
async fn codex_scripted_interrupt_sends_correct_ids() {
    require_node!();
    let dir = tempfile::tempdir().expect("tempdir");
    let mut entries = codex_handshake_entries();
    entries.push(json!({
        "on": "request",
        "match": "turn/start",
        "emit": {"id": "$reqId", "result": {"turn": {"id": "tn-9", "status": "inProgress"}}}
    }));
    entries.push(json!({
        "on": "request",
        "match": "turn/interrupt",
        "emit": [
            {"id": "$reqId", "result": {}},
            {"method": "turn/completed", "params": {"threadId": "th-1", "turn": {"id": "tn-9", "status": "interrupted"}}}
        ]
    }));
    let (script, log) = write_script(
        dir.path(),
        "codex_interrupt.jsonl",
        &entries,
        "codex_interrupt.log",
    );
    let broker = ApprovalBroker::new();
    let wrapper = mock_wrapper(dir.path());
    let driver = codex_driver(&wrapper, &script, &log, broker.clone());
    let events = run_case(driver, &broker, request("stop"), true, None).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderRuntimeEvent::TurnInterrupted)),
        "the interrupted codex turn ended with {events:?}"
    );
    let stdin = stdin_frames(&log_lines(&log));
    let interrupt = stdin
        .iter()
        .find(|line| line.contains("turn/interrupt"))
        .expect("the driver sent turn/interrupt");
    let interrupt: Value = serde_json::from_str(interrupt).expect("interrupt parses");
    assert_eq!(interrupt["params"]["threadId"], json!("th-1"));
    assert_eq!(interrupt["params"]["turnId"], json!("tn-9"));
}

#[tokio::test]
async fn codex_scripted_crash_fails_the_turn() {
    require_node!();
    let dir = tempfile::tempdir().expect("tempdir");
    let entries = vec![json!({
        "on": "request",
        "match": "initialize",
        "emit": {"id": "$reqId", "result": {"userAgent": "mock/0.0.0"}},
        "stderr": "codex exploded mid-handshake",
        "exitAfter": true
    })];
    let (script, log) = write_script(dir.path(), "codex_crash.jsonl", &entries, "codex_crash.log");
    let broker = ApprovalBroker::new();
    let wrapper = mock_wrapper(dir.path());
    let driver = codex_driver(&wrapper, &script, &log, broker.clone());
    let events = run_case(driver, &broker, request("hi"), false, None).await;
    assert!(
        events.iter().any(|event| match event {
            ProviderRuntimeEvent::TurnFailed { message } => message.contains("codex exploded"),
            _ => false,
        }),
        "the crash produced {events:?}"
    );
}

// ---------------------------------------------------------------------------
// Codex: real transcript replay
// ---------------------------------------------------------------------------

// reason: one long mock-server fixture; splitting it would fragment the scenario.
#[allow(clippy::too_many_lines)]
#[tokio::test]
async fn codex_replays_provider_thread_resume() {
    require_node!();
    let transcript = fixture("provider_thread_resume", "codex_transcript.ndjson");
    assert!(
        transcript.exists(),
        "codex transcript is missing at {}",
        transcript.display()
    );
    let lines: Vec<Value> = std::fs::read_to_string(&transcript)
        .expect("transcript reads")
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let exit = lines
        .iter()
        .position(|line| line.get("type").and_then(Value::as_str) == Some("runtime_exit"))
        .expect("the transcript has a runtime exit");
    let first_run = &lines[..exit];
    let second_run = std::iter::once(json!({"type": "transcript_start", "provider": "codex"}))
        .chain(lines[exit + 1..].iter().cloned())
        .collect::<Vec<_>>();
    assert!(
        !first_run.is_empty() && !second_run.is_empty(),
        "both replay portions are non-empty"
    );

    let dir = tempfile::tempdir().expect("tempdir");
    let (first_script, first_log) = write_replay(
        dir.path(),
        "codex_resume_run1.ndjson",
        first_run,
        "codex_resume_run1.log",
    );
    let (second_script, second_log) = write_replay(
        dir.path(),
        "codex_resume_run2.ndjson",
        &second_run,
        "codex_resume_run2.log",
    );

    // Run 1: no resume -> thread/start.
    let broker = ApprovalBroker::new();
    let wrapper = mock_wrapper(dir.path());
    let driver = CodexDriver::new(
        CodexDriverConfig {
            program: wrapper.to_string_lossy().into_owned(),
            args: vec![
                mock_agent().to_string_lossy().into_owned(),
                "replay".to_owned(),
                first_script.to_string_lossy().into_owned(),
                first_log.to_string_lossy().into_owned(),
            ],
            env: Vec::new(),
        },
        broker.clone(),
    );
    let events = run_case(driver, &broker, request("first turn"), false, None).await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            ProviderRuntimeEvent::SessionReady { native_thread_id }
                if native_thread_id == "01a0d5ef-62bd-7c20-861b-0528ff7d86bd"
        )),
        "run 1 session: {events:?}"
    );
    assert_eq!(
        assistant_text(&events),
        "provider thread resume fixture first turn complete",
        "run 1 assistant text"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderRuntimeEvent::TurnCompleted { .. }))
    );

    // Run 2: resume the same thread -> thread/resume.
    let broker = ApprovalBroker::new();
    let driver = CodexDriver::new(
        CodexDriverConfig {
            program: wrapper.to_string_lossy().into_owned(),
            args: vec![
                mock_agent().to_string_lossy().into_owned(),
                "replay".to_owned(),
                second_script.to_string_lossy().into_owned(),
                second_log.to_string_lossy().into_owned(),
            ],
            env: Vec::new(),
        },
        broker.clone(),
    );
    let mut request = request("second turn");
    request.resume = Some("01a0d5ef-62bd-7c20-861b-0528ff7d86bd".to_owned());
    let events = run_case(driver, &broker, request, false, None).await;
    let stdin = stdin_frames(&log_lines(&second_log));
    assert!(
        stdin.iter().any(|line| line.contains("\"thread/resume\"")),
        "run 2 did not send thread/resume: {stdin:?}"
    );
    let text = assistant_text(&events);
    assert!(
        text.contains("provider thread resume fixture second turn complete"),
        "run 2 assistant text: {text}"
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderRuntimeEvent::TurnCompleted { .. }))
    );
}

// ---------------------------------------------------------------------------
// OpenCode: local axum mock server
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct OcMockState {
    sessions: Arc<Mutex<Vec<Value>>>,
    prompts: Arc<Mutex<Vec<Value>>>,
    aborts: Arc<Mutex<Vec<Value>>>,
    permissions: Arc<Mutex<Vec<(String, Value)>>>,
    sse_bodies: Arc<Mutex<VecDeque<String>>>,
    sse_connections: Arc<AtomicUsize>,
    hold_second_stream: Arc<AtomicBool>,
}

impl OcMockState {
    fn queue_sse(&self, bodies: &[&str]) {
        let mut queue = self.sse_bodies.lock().expect("sse queue");
        for body in bodies {
            queue.push_back((*body).to_owned());
        }
    }
}

// reason: one long mock-server fixture; splitting it would fragment the scenario.
#[allow(clippy::too_many_lines)]
async fn start_opencode_mock(state: OcMockState) -> String {
    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    use axum::routing::{get, post};
    use axum::{Json, Router};

    let app = Router::new()
        .route(
            "/session",
            post({
                let state = state.clone();
                move |State(_): State<OcMockState>, Json(body): Json<Value>| {
                    let state = state.clone();
                    async move {
                        state.sessions.lock().expect("sessions").push(body);
                        Json(json!({"id": "ses_1"}))
                    }
                }
            }),
        )
        .route(
            "/event",
            get({
                let state = state.clone();
                move || {
                    let state = state.clone();
                    async move {
                        let connections = state.sse_connections.fetch_add(1, Ordering::SeqCst) + 1;
                        let body = state
                            .sse_bodies
                            .lock()
                            .expect("sse bodies")
                            .pop_front()
                            .unwrap_or_default();
                        if state.hold_second_stream.load(Ordering::SeqCst) && connections >= 2 {
                            // Hold the stream open until the abort lands (or two seconds pass).
                            for _ in 0..40 {
                                if !state.aborts.lock().expect("aborts").is_empty() {
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            body,
                        )
                    }
                }
            }),
        )
        .route(
            "/session/{id}/prompt_async",
            post({
                let state = state.clone();
                move |State(_): State<OcMockState>,
                      Path(id): Path<String>,
                      Json(body): Json<Value>| {
                    let state = state.clone();
                    async move {
                        let mut prompts = state.prompts.lock().expect("prompts");
                        prompts.push(body);
                        let _ = id;
                        Json(json!({"ok": true}))
                    }
                }
            }),
        )
        .route(
            "/session/{id}/abort",
            post({
                let state = state.clone();
                move |State(_): State<OcMockState>,
                      Path(id): Path<String>,
                      Json(body): Json<Value>| {
                    let state = state.clone();
                    async move {
                        let mut aborts = state.aborts.lock().expect("aborts");
                        aborts.push(body);
                        let _ = id;
                        Json(json!({"ok": true}))
                    }
                }
            }),
        )
        .route(
            "/session/{id}/permissions/{permission_id}",
            post({
                let state = state.clone();
                move |State(_): State<OcMockState>,
                      Path((id, permission_id)): Path<(String, String)>,
                      Json(body): Json<Value>| {
                    let state = state.clone();
                    async move {
                        let mut permissions = state.permissions.lock().expect("permissions");
                        permissions.push((permission_id, body));
                        let _ = id;
                        Json(json!({"ok": true}))
                    }
                }
            }),
        )
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the mock binds");
    let addr = listener.local_addr().expect("the mock reports its address");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("the mock serves");
    });
    format!("http://{addr}")
}

fn opencode_driver(base_url: &str, broker: ApprovalBroker) -> OpenCodeDriver {
    OpenCodeDriver::new(
        OpenCodeDriverConfig {
            program: "opencode".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
            base_url: Some(base_url.to_owned()),
        },
        broker,
    )
}

#[tokio::test]
async fn opencode_full_turn_with_permission() {
    let state = OcMockState::default();
    state.queue_sse(&[
        ": keep-alive\r\n\r\ndata: {\"type\":\"server.connected\",\"properties\":{}}\n\n",
        "data: {\"type\":\"message.part.delta\",\"properties\":{\"sessionID\":\"ses_1\",\"messageID\":\"msg_1\",\"partID\":\"part_1\",\"field\":\"text\",\"delta\":\"Hello\"}}\n\ndata: {\"type\":\"permission.asked\",\"properties\":{\"id\":\"perm_1\",\"sessionID\":\"ses_1\",\"permission\":\"shell\",\"title\":\"run ls\"}}\n\ndata: {\"type\":\"session.idle\",\"properties\":{}}\n\n",
    ]);
    let base_url = start_opencode_mock(state.clone()).await;
    let broker = ApprovalBroker::new();
    let driver = OpenCodeDriver::new(
        OpenCodeDriverConfig {
            program: "opencode".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
            base_url: Some(base_url),
        },
        broker.clone(),
    );
    let events = run_case(
        driver,
        &broker,
        request("list files"),
        false,
        Some(("perm_1", ApprovalDecision::Accept)),
    )
    .await;
    assert!(
        events.iter().any(|event| matches!(
            event,
            ProviderRuntimeEvent::SessionReady { native_thread_id } if native_thread_id == "ses_1"
        )),
        "session: {events:?}"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::TurnStarted { native_turn_id } if native_turn_id.starts_with("msg_")
    )));
    assert_eq!(assistant_text(&events), "Hello");
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ApprovalRequested { request_id, .. } if request_id == "perm_1"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ApprovalResolved { request_id, decision }
            if request_id == "perm_1" && *decision == ApprovalDecision::Accept
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderRuntimeEvent::TurnCompleted { .. })),
        "terminal: {events:?}"
    );
    let sessions = state.sessions.lock().expect("sessions");
    assert_eq!(sessions.len(), 1, "exactly one session create");
    assert_eq!(sessions[0], json!({}), "the session create body is empty");
    let prompts = state.prompts.lock().expect("prompts");
    assert_eq!(prompts.len(), 1, "exactly one prompt");
    assert_eq!(
        prompts[0].pointer("/parts/0/text").and_then(Value::as_str),
        Some("list files")
    );
    let permissions = state.permissions.lock().expect("permissions");
    assert_eq!(permissions.len(), 1, "exactly one permission reply");
    assert_eq!(permissions[0].0, "perm_1");
    assert_eq!(permissions[0].1, json!({"response": "once"}));
}

#[tokio::test]
async fn opencode_interrupt_posts_abort() {
    let state = OcMockState::default();
    state.hold_second_stream.store(true, Ordering::SeqCst);
    state.queue_sse(&[
        "data: {\"type\":\"server.connected\",\"properties\":{}}\n\n",
        "",
    ]);
    let base_url = start_opencode_mock(state.clone()).await;
    let broker = ApprovalBroker::new();
    let driver = opencode_driver(&base_url, broker.clone());
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<ProviderRuntimeEvent>();
    let (interrupt_tx, interrupt_rx) = watch::channel(false);
    let request = request("keep going");
    let handle =
        tokio::spawn(async move { driver.run_turn(request, events_tx, interrupt_rx).await });
    // Wait until the second SSE stream is open, then interrupt.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while state.sse_connections.load(Ordering::SeqCst) < 2 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the SSE stream never reconnected"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    interrupt_tx.send(true).expect("interrupt sends");
    drop(interrupt_tx);
    let mut events = Vec::new();
    let deadline = tokio::time::sleep(Duration::from_secs(30));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            event = events_rx.recv() => {
                let Some(event) = event else { break };
                let terminal = matches!(
                    event,
                    ProviderRuntimeEvent::TurnCompleted { .. }
                        | ProviderRuntimeEvent::TurnInterrupted
                        | ProviderRuntimeEvent::TurnFailed { .. }
                );
                events.push(event);
                if terminal {
                    break;
                }
            }
            () = &mut deadline => panic!("the interrupted opencode turn did not settle within 30s"),
        }
    }
    let result = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("run_turn finishes within 5s")
        .expect("the task joins");
    assert!(result.is_ok());
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderRuntimeEvent::TurnInterrupted)),
        "{events:?}"
    );
    let aborts = state.aborts.lock().expect("aborts");
    assert_eq!(aborts.len(), 1, "exactly one abort");
}

#[tokio::test]
async fn opencode_reconnects_the_stream_once() {
    let state = OcMockState::default();
    // First stream drops immediately; the second delivers the terminal event.
    state.queue_sse(&[
        "",
        "data: {\"type\":\"session.idle\",\"properties\":{}}\n\n",
    ]);
    let base_url = start_opencode_mock(state.clone()).await;
    let broker = ApprovalBroker::new();
    let driver = opencode_driver(&base_url, broker.clone());
    let events = run_case(driver, &broker, request("ping"), false, None).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderRuntimeEvent::TurnCompleted { .. })),
        "the reconnecting turn ended with {events:?}"
    );
    assert_eq!(
        state.sse_connections.load(Ordering::SeqCst),
        2,
        "the stream reconnected exactly once"
    );
}

#[tokio::test]
async fn opencode_fails_after_the_second_stream_drop() {
    let state = OcMockState::default();
    state.queue_sse(&["", ""]);
    let base_url = start_opencode_mock(state.clone()).await;
    let broker = ApprovalBroker::new();
    let driver = opencode_driver(&base_url, broker.clone());
    let events = run_case(driver, &broker, request("ping"), false, None).await;
    assert!(
        events.iter().any(|event| match event {
            ProviderRuntimeEvent::TurnFailed { message } =>
                message.contains("event stream dropped"),
            _ => false,
        }),
        "the double drop produced {events:?}"
    );
}
