//! The `acpRegistry` driver family and the `pi` driver against the `support/acp_pi_mock.mjs`
//! fixture: event mapping, session setup and resume, approvals, interrupt, and crash handling.

// reason: tests may panic on an unexpected fixture shape or a transport failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use t3_provider::drivers::{
    ApprovalBroker, ApprovalDecision,
    acp_driver::{AcpAgentKind, AcpDriver, AcpDriverConfig},
    pi_driver::{PiDriver, PiDriverConfig},
};
use t3_provider::traits::{ProviderDriver, ProviderRuntimeEvent, ProviderTurnRequest};

fn mock() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("support")
        .join("acp_pi_mock.mjs")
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
            eprintln!("skipping: node is not available");
            return;
        }
    };
}

fn request(input: &str, resume: Option<&str>) -> ProviderTurnRequest {
    ProviderTurnRequest {
        thread_id: "thread-1".to_owned(),
        run_id: "run-1".to_owned(),
        provider_instance_id: "devReplay".to_owned(),
        driver: "acpRegistry".to_owned(),
        cwd: Some(std::env::temp_dir().to_string_lossy().into_owned()),
        input_text: input.to_owned(),
        model: None,
        projection: serde_json::Map::new(),
        resume: resume.map(str::to_owned),
    }
}

fn is_terminal(event: &ProviderRuntimeEvent) -> bool {
    matches!(
        event,
        ProviderRuntimeEvent::TurnCompleted { .. }
            | ProviderRuntimeEvent::TurnInterrupted
            | ProviderRuntimeEvent::TurnFailed { .. }
    )
}

async fn recv_event(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<ProviderRuntimeEvent>,
) -> ProviderRuntimeEvent {
    tokio::time::timeout(Duration::from_secs(10), events.recv())
        .await
        .expect("an event arrives within 10s")
        .expect("the sender stays alive until the terminal event")
}

/// Collects events until the terminal one, then asserts nothing else arrives and the turn task
/// returns `Ok(())`.
async fn collect_until_terminal(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<ProviderRuntimeEvent>,
    handle: tokio::task::JoinHandle<Result<(), t3_provider::traits::ProviderError>>,
) -> Vec<ProviderRuntimeEvent> {
    let mut collected = Vec::new();
    loop {
        let event = recv_event(events).await;
        let terminal = is_terminal(&event);
        collected.push(event);
        if terminal {
            break;
        }
    }
    // Exactly one terminal event: no further event may follow it (a closed channel is fine).
    let trailing = tokio::time::timeout(Duration::from_millis(250), events.recv()).await;
    if let Ok(Some(event)) = trailing {
        panic!("events must stop at the terminal one, got {event:?}");
    }
    let result = handle.await.expect("the turn task joins");
    assert!(result.is_ok(), "run_turn returns Ok, got {result:?}");
    collected
}

fn find(
    events: &[ProviderRuntimeEvent],
    predicate: impl Fn(&ProviderRuntimeEvent) -> bool,
) -> Option<&ProviderRuntimeEvent> {
    events.iter().find(|event| predicate(event))
}

fn assistant_text(events: &[ProviderRuntimeEvent]) -> String {
    let mut text = String::new();
    for event in events {
        if let ProviderRuntimeEvent::AssistantDelta { text: chunk, .. } = event {
            text.push_str(chunk);
        }
    }
    text
}

fn reasoning_text(events: &[ProviderRuntimeEvent]) -> String {
    let mut text = String::new();
    for event in events {
        if let ProviderRuntimeEvent::ReasoningDelta { text: chunk, .. } = event {
            text.push_str(chunk);
        }
    }
    text
}

async fn wait_for_trace(trace_path: &Path, needle: &str) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let contents = std::fs::read_to_string(trace_path).unwrap_or_default();
        if contents.contains(needle) {
            return contents;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the trace never contained {needle:?}; it reads: {contents}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn trace_file() -> tempfile::NamedTempFile {
    tempfile::NamedTempFile::new().expect("a temp trace file")
}

fn pi_transcript() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../apps/server/src/orchestration-v2/testkit/fixtures/provider_thread_resume/pi_transcript.ndjson"
    ))
}

/// The `text_delta` and `thinking_delta` streams the recorded transcript plays in its first
/// turn (everything up to the first `agent_end`), concatenated.
fn transcript_first_turn_deltas() -> (String, String) {
    let contents =
        std::fs::read_to_string(pi_transcript()).expect("the pi transcript fixture exists");
    let mut assistant = String::new();
    let mut reasoning = String::new();
    let mut checked = 0usize;
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let record: Value = serde_json::from_str(line).expect("transcript lines are JSON");
        if record.get("type").and_then(Value::as_str) != Some("emit_inbound") {
            continue;
        }
        let frame = &record["frame"];
        match frame.get("type").and_then(Value::as_str) {
            Some("agent_end") => break,
            Some("message_update") => {
                let event = &frame["assistantMessageEvent"];
                let delta = event
                    .get("delta")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                match event.get("type").and_then(Value::as_str) {
                    Some("text_delta") => assistant.push_str(delta),
                    Some("thinking_delta") => reasoning.push_str(delta),
                    _ => {}
                }
                checked += 1;
            }
            _ => {}
        }
    }
    assert!(
        checked > 0,
        "the transcript's first turn carries message_update frames"
    );
    (assistant, reasoning)
}

fn acp_config(trace: &Path, mode: &str) -> AcpDriverConfig {
    AcpDriverConfig {
        agent: AcpAgentKind::AcpRegistry,
        program: "node".to_owned(),
        args: vec![mock().to_string_lossy().into_owned()],
        env: vec![
            ("T3_MOCK_MODE".to_owned(), mode.to_owned()),
            (
                "T3_MOCK_TRACE".to_owned(),
                trace.to_string_lossy().into_owned(),
            ),
        ],
    }
}

fn pi_config(trace: &Path, mode: &str) -> PiDriverConfig {
    PiDriverConfig {
        program: mock().to_string_lossy().into_owned(),
        args: Vec::new(),
        env: vec![
            ("T3_MOCK_MODE".to_owned(), mode.to_owned()),
            (
                "T3_MOCK_TRACE".to_owned(),
                trace.to_string_lossy().into_owned(),
            ),
        ],
    }
}

fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)
        .expect("the mock fixture exists")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("the mock becomes executable");
}

// ---------------------------------------------------------------------------
// ACP
// ---------------------------------------------------------------------------

#[tokio::test]
async fn acp_registry_happy_path_maps_every_update_kind() {
    require_node!();
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = AcpDriver::new(acp_config(trace.path(), "acp-happy"), approvals);
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("hello", None), events_tx, interrupt_rx)
            .await
    });

    let events = collect_until_terminal(&mut events, handle).await;

    let kinds: Vec<&str> = events
        .iter()
        .map(|event| match event {
            ProviderRuntimeEvent::SessionReady { .. } => "session_ready",
            ProviderRuntimeEvent::TurnStarted { .. } => "turn_started",
            ProviderRuntimeEvent::AssistantDelta { .. } => "assistant_delta",
            ProviderRuntimeEvent::AssistantCompleted { .. } => "assistant_completed",
            ProviderRuntimeEvent::ReasoningDelta { .. } => "reasoning_delta",
            ProviderRuntimeEvent::ToolCallStarted { .. } => "tool_call_started",
            ProviderRuntimeEvent::ToolCallCompleted { .. } => "tool_call_completed",
            ProviderRuntimeEvent::PlanUpdated { .. } => "plan_updated",
            ProviderRuntimeEvent::TokenUsage { .. } => "token_usage",
            ProviderRuntimeEvent::ApprovalRequested { .. } => "approval_requested",
            ProviderRuntimeEvent::ApprovalResolved { .. } => "approval_resolved",
            ProviderRuntimeEvent::TurnCompleted { .. } => "turn_completed",
            ProviderRuntimeEvent::TurnInterrupted => "turn_interrupted",
            ProviderRuntimeEvent::TurnFailed { .. } => "turn_failed",
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "session_ready",
            "turn_started",
            "reasoning_delta",
            "assistant_delta",
            "tool_call_started",
            "tool_call_completed",
            "plan_updated",
            "token_usage",
            "assistant_delta",
            "assistant_completed",
            "turn_completed",
        ]
    );

    assert!(matches!(
        &events[0],
        ProviderRuntimeEvent::SessionReady { native_thread_id }
            if native_thread_id == "acp-session-1"
    ));
    assert!(matches!(
        &events[1],
        ProviderRuntimeEvent::TurnStarted { native_turn_id }
            if native_turn_id == "acp-session-1:turn:run-1"
    ));
    assert_eq!(assistant_text(&events), "hi there");
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::ToolCallStarted { item_key, title, .. }
            if item_key == "tc1" && title == "bash")
        })
        .is_some()
    );
    assert!(find(&events, |event| {
        matches!(event, ProviderRuntimeEvent::ToolCallCompleted { item_key, output, success: true }
            if item_key == "tc1" && output.as_str() == Some("out"))
    }).is_some());
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnCompleted { stop_reason }
            if stop_reason == "end_turn")
        })
        .is_some()
    );
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TokenUsage { usage }
            if usage.get("input") == Some(&Value::from(3)))
        })
        .is_some()
    );
    let _ = interrupt_tx;
}

#[tokio::test]
async fn acp_resume_loads_the_session_and_reports_its_id() {
    require_node!();
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = AcpDriver::new(acp_config(trace.path(), "acp-resume"), approvals);
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("hello", Some("resume-9")), events_tx, interrupt_rx)
            .await
    });

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(matches!(
        &events[0],
        ProviderRuntimeEvent::SessionReady { native_thread_id }
            if native_thread_id == "resume-9"
    ));
    let trace_contents = wait_for_trace(trace.path(), "session/load").await;
    let load: Vec<Value> = trace_contents
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|frame| frame.get("method").and_then(Value::as_str) == Some("session/load"))
        .collect();
    assert_eq!(load.len(), 1, "the driver sends exactly one session/load");
    assert_eq!(
        load[0]["params"]["sessionId"],
        Value::from("resume-9"),
        "session/load resumes the id the thread carries"
    );
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnCompleted { stop_reason }
            if stop_reason == "end_turn")
        })
        .is_some()
    );
}

#[tokio::test]
async fn acp_permission_accept_selects_the_allow_once_option() {
    require_node!();
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = AcpDriver::new(
        acp_config(trace.path(), "acp-permission"),
        approvals.clone(),
    );
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("delete everything", None), events_tx, interrupt_rx)
            .await
    });

    // The agent awaits the permission; answer it once the request event surfaces.
    let request_id = loop {
        if let ProviderRuntimeEvent::ApprovalRequested {
            request_id,
            kind,
            title,
            ..
        } = recv_event(&mut events).await
        {
            assert_eq!(kind, "permission");
            assert_eq!(title, "Run command");
            break request_id;
        }
    };
    assert!(approvals.resolve("thread-1", &request_id, ApprovalDecision::Accept));

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::ApprovalResolved { request_id: id, decision }
            if id == &request_id && *decision == ApprovalDecision::Accept)
        })
        .is_some()
    );
    assert_eq!(assistant_text(&events), "allowed");
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnCompleted { .. })
        })
        .is_some()
    );
    let trace_contents = wait_for_trace(trace.path(), "perm-1").await;
    let answer: Vec<Value> = trace_contents
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|frame| frame.get("id") == Some(&Value::from("perm-1")))
        .collect();
    assert_eq!(
        answer.len(),
        1,
        "the mock saw exactly one permission answer; trace: {trace_contents}"
    );
    assert_eq!(
        answer[0]["result"]["outcome"]["optionId"],
        Value::from("once"),
        "Accept selects the allow_once option"
    );
}

#[tokio::test]
async fn acp_permission_decline_selects_the_reject_option() {
    require_node!();
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = AcpDriver::new(
        acp_config(trace.path(), "acp-permission"),
        approvals.clone(),
    );
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("delete everything", None), events_tx, interrupt_rx)
            .await
    });

    let request_id = loop {
        if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } =
            recv_event(&mut events).await
        {
            break request_id;
        }
    };
    assert!(approvals.resolve("thread-1", &request_id, ApprovalDecision::Decline));

    let events = collect_until_terminal(&mut events, handle).await;

    assert_eq!(assistant_text(&events), "denied");
    let trace_contents = wait_for_trace(trace.path(), "perm-1").await;
    let answer: Vec<Value> = trace_contents
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|frame| frame.get("id") == Some(&Value::from("perm-1")))
        .collect();
    assert_eq!(
        answer[0]["result"]["outcome"]["optionId"],
        Value::from("no"),
        "Decline selects the reject_once option"
    );
}

#[tokio::test]
async fn acp_interrupt_cancels_the_prompt_and_reports_interrupted() {
    require_node!();
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = AcpDriver::new(acp_config(trace.path(), "acp-interrupt"), approvals);
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("slow task", None), events_tx, interrupt_rx)
            .await
    });

    // Wait until the mock streams its first chunk, then interrupt.
    let mut saw_delta = false;
    while !saw_delta {
        let event = recv_event(&mut events).await;
        match event {
            ProviderRuntimeEvent::SessionReady { .. }
            | ProviderRuntimeEvent::TurnStarted { .. } => {}
            ProviderRuntimeEvent::AssistantDelta { .. } => saw_delta = true,
            other => panic!("unexpected event before the interrupt: {other:?}"),
        }
    }
    wait_for_trace(trace.path(), "acp-prompt-started").await;
    interrupt_tx
        .send(true)
        .expect("the watch receiver is alive");

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnInterrupted)
        })
        .is_some()
    );
    assert!(
        find(&events, |event| {
            matches!(
                event,
                ProviderRuntimeEvent::TurnCompleted { .. }
                    | ProviderRuntimeEvent::TurnFailed { .. }
            )
        })
        .is_none()
    );
    let trace_contents = wait_for_trace(trace.path(), "session/cancel").await;
    assert!(
        trace_contents.contains("session/cancel"),
        "the driver sent session/cancel: {trace_contents}"
    );
}

#[tokio::test]
async fn acp_interrupt_while_permission_is_pending_replies_cancelled() {
    require_node!();
    tokio::time::timeout(Duration::from_secs(60), async {
        let trace = trace_file();
        let approvals = ApprovalBroker::new();
        let driver = AcpDriver::new(
            acp_config(trace.path(), "acp-permission"),
            approvals.clone(),
        );
        let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
        let handle = tokio::spawn(async move {
            driver
                .run_turn(request("delete everything", None), events_tx, interrupt_rx)
                .await
        });

        let request_id = loop {
            if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } =
                recv_event(&mut events).await
            {
                break request_id;
            }
        };
        // Let the driver register the pending permission before the interrupt lands.
        tokio::time::sleep(Duration::from_millis(100)).await;
        interrupt_tx
            .send(true)
            .expect("the watch receiver is alive");

        let events = collect_until_terminal(&mut events, handle).await;

        assert!(
            find(&events, |event| {
                matches!(event, ProviderRuntimeEvent::TurnInterrupted)
            })
            .is_some()
        );
        assert!(
            find(&events, |event| {
                matches!(
                    event,
                    ProviderRuntimeEvent::TurnCompleted { .. }
                        | ProviderRuntimeEvent::TurnFailed { .. }
                )
            })
            .is_none()
        );
        assert!(
            find(&events, |event| {
                matches!(event, ProviderRuntimeEvent::ApprovalResolved { request_id: id, decision }
                    if id == &request_id && *decision == ApprovalDecision::Cancel)
            })
            .is_some(),
            "the interrupt resolves the pending permission with Cancel"
        );
        assert!(
            approvals.pending_ids().is_empty(),
            "the broker keeps no pending ids, got {:?}",
            approvals.pending_ids()
        );

        let trace_contents = wait_for_trace(trace.path(), "session/cancel").await;
        let frames: Vec<Value> = trace_contents
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect();
        let answers: Vec<&Value> = frames
            .iter()
            .filter(|frame| {
                frame.get("id") == Some(&Value::from("perm-1")) && frame.get("method").is_none()
            })
            .collect();
        assert_eq!(
            answers.len(),
            1,
            "the mock saw exactly one permission answer; trace: {trace_contents}"
        );
        assert_eq!(
            answers[0].get("result"),
            Some(&json!({ "outcome": { "outcome": "cancelled" } })),
            "the interrupt answers the pending permission with cancelled"
        );
        assert!(
            frames
                .iter()
                .any(|frame| { frame.get("method") == Some(&Value::from("session/cancel")) }),
            "the driver sent session/cancel: {trace_contents}"
        );
    })
    .await
    .expect("the test finishes within 60s");
}

#[tokio::test]
async fn acp_tolerates_invalid_utf8_on_stdout() {
    require_node!();
    tokio::time::timeout(Duration::from_secs(60), async {
        let trace = trace_file();
        let approvals = ApprovalBroker::new();
        let driver = AcpDriver::new(acp_config(trace.path(), "acp-bad-utf8"), approvals);
        let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
        let handle = tokio::spawn(async move {
            driver
                .run_turn(request("hello", None), events_tx, interrupt_rx)
                .await
        });

        let events = collect_until_terminal(&mut events, handle).await;

        assert!(
            find(&events, |event| {
                matches!(event, ProviderRuntimeEvent::TurnCompleted { .. })
            })
            .is_some(),
            "the invalid UTF-8 line does not end the turn"
        );
        assert_eq!(
            assistant_text(&events),
            "firstsecond",
            "both chunks arrive around the invalid line"
        );
    })
    .await
    .expect("the test finishes within 60s");
}

#[tokio::test]
async fn acp_crash_reports_turn_failed() {
    require_node!();
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = AcpDriver::new(acp_config(trace.path(), "acp-crash"), approvals);
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("crash now", None), events_tx, interrupt_rx)
            .await
    });

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnFailed { message } if !message.is_empty())
        })
        .is_some()
    );
    assert!(
        find(&events, |event| {
            matches!(
                event,
                ProviderRuntimeEvent::TurnCompleted { .. } | ProviderRuntimeEvent::TurnInterrupted
            )
        })
        .is_none()
    );
}

// ---------------------------------------------------------------------------
// Pi
// ---------------------------------------------------------------------------

#[tokio::test]
async fn pi_happy_path_maps_deltas_tools_and_usage() {
    require_node!();
    make_executable(mock().as_path());
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = PiDriver::new(pi_config(trace.path(), "pi-happy"), approvals);
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("hello", None), events_tx, interrupt_rx)
            .await
    });

    let events = collect_until_terminal(&mut events, handle).await;

    let kinds: Vec<&str> = events
        .iter()
        .map(|event| match event {
            ProviderRuntimeEvent::SessionReady { .. } => "session_ready",
            ProviderRuntimeEvent::TurnStarted { .. } => "turn_started",
            ProviderRuntimeEvent::AssistantDelta { .. } => "assistant_delta",
            ProviderRuntimeEvent::AssistantCompleted { .. } => "assistant_completed",
            ProviderRuntimeEvent::ReasoningDelta { .. } => "reasoning_delta",
            ProviderRuntimeEvent::ToolCallStarted { .. } => "tool_call_started",
            ProviderRuntimeEvent::ToolCallCompleted { .. } => "tool_call_completed",
            ProviderRuntimeEvent::TokenUsage { .. } => "token_usage",
            ProviderRuntimeEvent::TurnCompleted { .. } => "turn_completed",
            _ => "other",
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            "session_ready",
            "turn_started",
            "reasoning_delta",
            "assistant_delta",
            "tool_call_started",
            "tool_call_completed",
            "assistant_delta",
            "token_usage",
            "assistant_completed",
            "turn_completed",
        ]
    );

    assert!(matches!(
        &events[0],
        ProviderRuntimeEvent::SessionReady { native_thread_id }
            if native_thread_id == "pi-session-1"
    ));
    assert_eq!(assistant_text(&events), "hello world");
    assert!(find(&events, |event| {
        matches!(event, ProviderRuntimeEvent::ReasoningDelta { text, .. } if text == "thinking ")
    }).is_some());
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::ToolCallStarted { item_key, title, .. }
            if item_key == "tc1" && title == "bash")
        })
        .is_some()
    );
    assert!(find(&events, |event| {
        matches!(event, ProviderRuntimeEvent::ToolCallCompleted { item_key, output, success: true }
            if item_key == "tc1" && output.as_str() == Some("out"))
    }).is_some());
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TokenUsage { usage }
            if usage.get("totalTokens") == Some(&Value::from(15)))
        })
        .is_some()
    );
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnCompleted { stop_reason }
            if stop_reason == "stop")
        })
        .is_some()
    );
    let trace_contents = wait_for_trace(trace.path(), "\"type\":\"prompt\"").await;
    assert!(
        trace_contents.contains("\"message\":\"hello\""),
        "the driver prompted with the request text: {trace_contents}"
    );
}

/// Every run gets its own native turn id: `"<session>:turn:<run id>"`, never a shared constant.
#[tokio::test]
async fn pi_every_run_names_its_own_native_turn_id() {
    require_node!();
    make_executable(mock().as_path());
    for run_id in ["run-42", "run-43"] {
        let trace = trace_file();
        let approvals = ApprovalBroker::new();
        let driver = PiDriver::new(pi_config(trace.path(), "pi-happy"), approvals);
        let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
        let mut turn_request = request("hello", None);
        run_id.clone_into(&mut turn_request.run_id);
        let handle =
            tokio::spawn(
                async move { driver.run_turn(turn_request, events_tx, interrupt_rx).await },
            );
        let events = collect_until_terminal(&mut events, handle).await;
        let expected = format!("pi-session-1:turn:{run_id}");
        let reported = events.iter().find_map(|event| match event {
            ProviderRuntimeEvent::TurnStarted { native_turn_id } => Some(native_turn_id.clone()),
            _ => None,
        });
        assert_eq!(
            reported.as_deref(),
            Some(expected.as_str()),
            "case {run_id}: the turn names its own native turn id"
        );
    }
}

#[tokio::test]
async fn pi_ui_request_confirm_accepts_and_completes() {
    require_node!();
    make_executable(mock().as_path());
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = PiDriver::new(pi_config(trace.path(), "pi-approval"), approvals.clone());
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("run bash", None), events_tx, interrupt_rx)
            .await
    });

    let request_id = loop {
        if let ProviderRuntimeEvent::ApprovalRequested {
            request_id,
            kind,
            title,
            ..
        } = recv_event(&mut events).await
        {
            assert_eq!(kind, "confirm");
            assert_eq!(title, "Allow bash?");
            break request_id;
        }
    };
    assert!(approvals.resolve("thread-1", &request_id, ApprovalDecision::Accept));

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::ApprovalResolved { request_id: id, decision }
            if id == &request_id && *decision == ApprovalDecision::Accept)
        })
        .is_some()
    );
    assert_eq!(assistant_text(&events), "allowed");
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnCompleted { stop_reason }
            if stop_reason == "stop")
        })
        .is_some()
    );
    let trace_contents = wait_for_trace(trace.path(), "extension_ui_response").await;
    assert!(
        trace_contents.contains("\"confirmed\":true"),
        "the driver confirmed the UI request: {trace_contents}"
    );
}

#[tokio::test]
async fn pi_interrupt_sends_abort_and_reports_interrupted() {
    require_node!();
    make_executable(mock().as_path());
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = PiDriver::new(pi_config(trace.path(), "pi-interrupt"), approvals);
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("slow task", None), events_tx, interrupt_rx)
            .await
    });

    // Wait until the mock has the prompt, then interrupt.
    let mut saw_started = false;
    while !saw_started {
        match recv_event(&mut events).await {
            ProviderRuntimeEvent::SessionReady { .. }
            | ProviderRuntimeEvent::TurnStarted { .. } => {
                saw_started = true;
            }
            other => panic!("unexpected event before the interrupt: {other:?}"),
        }
    }
    wait_for_trace(trace.path(), "pi-prompt-started").await;
    interrupt_tx
        .send(true)
        .expect("the watch receiver is alive");

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnInterrupted)
        })
        .is_some()
    );
    assert!(
        find(&events, |event| {
            matches!(
                event,
                ProviderRuntimeEvent::TurnCompleted { .. }
                    | ProviderRuntimeEvent::TurnFailed { .. }
            )
        })
        .is_none()
    );
    let trace_contents = wait_for_trace(trace.path(), "\"type\":\"abort\"").await;
    assert!(
        trace_contents.contains("\"type\":\"abort\""),
        "the driver sent abort: {trace_contents}"
    );
}

#[tokio::test]
async fn pi_crash_reports_turn_failed_with_the_stderr_tail() {
    require_node!();
    make_executable(mock().as_path());
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = PiDriver::new(pi_config(trace.path(), "pi-crash"), approvals);
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("crash now", None), events_tx, interrupt_rx)
            .await
    });

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(find(&events, |event| {
        matches!(event, ProviderRuntimeEvent::TurnFailed { message } if message.contains("mock pi crash"))
    }).is_some());
    assert!(
        find(&events, |event| {
            matches!(
                event,
                ProviderRuntimeEvent::TurnCompleted { .. } | ProviderRuntimeEvent::TurnInterrupted
            )
        })
        .is_none()
    );
}

#[tokio::test]
async fn pi_replays_the_recorded_provider_thread_resume_transcript() {
    require_node!();
    tokio::time::timeout(Duration::from_secs(60), async {
        make_executable(mock().as_path());
        let trace = trace_file();
        let approvals = ApprovalBroker::new();
        let mut config = pi_config(trace.path(), "pi-replay");
        config.env.push((
            "T3_MOCK_TRANSCRIPT".to_owned(),
            pi_transcript().to_string_lossy().into_owned(),
        ));
        let driver = PiDriver::new(config, approvals);
        let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
        let handle = tokio::spawn(async move {
            driver
                .run_turn(
                    request(
                        "Respond with exactly: provider thread resume fixture first turn complete",
                        None,
                    ),
                    events_tx,
                    interrupt_rx,
                )
                .await
        });

        let events = collect_until_terminal(&mut events, handle).await;
        let (expected_assistant, expected_reasoning) = transcript_first_turn_deltas();

        assert!(
            find(&events, |event| {
                matches!(event, ProviderRuntimeEvent::TurnCompleted { .. })
            })
            .is_some(),
            "the replayed transcript ends the turn with TurnCompleted"
        );
        assert_eq!(
            assistant_text(&events),
            expected_assistant,
            "the assistant deltas replay the transcript's text_delta stream"
        );
        let reasoning_events = events
            .iter()
            .filter(|event| matches!(event, ProviderRuntimeEvent::ReasoningDelta { .. }))
            .count();
        assert!(
            reasoning_events > 0,
            "the replay emitted at least one ReasoningDelta"
        );
        assert_eq!(
            reasoning_text(&events),
            expected_reasoning,
            "the reasoning deltas replay the transcript's thinking_delta stream"
        );
    })
    .await
    .expect("the test finishes within 60s");
}

fn pi_interrupt_mock() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("pi_interrupt_mock.mjs")
}

/// The Pi fixture mock under `tests/fixtures/`, which owns the interrupt and flag-injection
/// cases the shared `acp_pi_mock.mjs` does not model.
fn pi_interrupt_config(trace: &Path, mode: &str) -> PiDriverConfig {
    PiDriverConfig {
        program: pi_interrupt_mock().to_string_lossy().into_owned(),
        args: Vec::new(),
        env: vec![
            ("T3_MOCK_MODE".to_owned(), mode.to_owned()),
            (
                "T3_MOCK_TRACE".to_owned(),
                trace.to_string_lossy().into_owned(),
            ),
        ],
    }
}

#[tokio::test]
async fn pi_interrupt_kills_the_process_when_abort_is_ignored() {
    require_node!();
    make_executable(pi_interrupt_mock().as_path());
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = PiDriver::new(
        pi_interrupt_config(trace.path(), "pi-ignore-abort"),
        approvals,
    );
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("never answers", None), events_tx, interrupt_rx)
            .await
    });

    wait_for_trace(trace.path(), "pi-prompt-started").await;
    let started = tokio::time::Instant::now();
    interrupt_tx
        .send(true)
        .expect("the watch receiver is alive");

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnInterrupted)
        })
        .is_some(),
        "an ignored abort still ends the turn as interrupted: {events:?}"
    );
    assert!(
        find(&events, |event| {
            matches!(
                event,
                ProviderRuntimeEvent::TurnCompleted { .. }
                    | ProviderRuntimeEvent::TurnFailed { .. }
            )
        })
        .is_none(),
        "no failure or completion follows the interrupt: {events:?}"
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(1),
        "the driver waited out the interrupt grace period before killing, elapsed {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(8),
        "the unresponsive process is killed inside the grace period, elapsed {elapsed:?}"
    );
}

#[tokio::test]
async fn pi_eof_after_an_interrupt_reports_interrupted_not_failed() {
    require_node!();
    make_executable(pi_interrupt_mock().as_path());
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = PiDriver::new(pi_interrupt_config(trace.path(), "pi-eof-abort"), approvals);
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("dies on abort", None), events_tx, interrupt_rx)
            .await
    });

    wait_for_trace(trace.path(), "pi-prompt-started").await;
    interrupt_tx
        .send(true)
        .expect("the watch receiver is alive");

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnInterrupted)
        })
        .is_some(),
        "stdout EOF after the interrupt is an interrupt, not a failure: {events:?}"
    );
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnFailed { .. })
        })
        .is_none(),
        "the turn does not report a failure: {events:?}"
    );
}

#[tokio::test]
async fn pi_dropping_the_interrupt_sender_does_not_cancel_the_turn() {
    require_node!();
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = PiDriver::new(pi_config(trace.path(), "pi-approval"), approvals.clone());
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("run bash", None), events_tx, interrupt_rx)
            .await
    });

    let request_id = loop {
        if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } =
            recv_event(&mut events).await
        {
            break request_id;
        }
    };
    // The interrupt sender goes away while the UI request is pending.
    drop(interrupt_tx);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        approvals.resolve("thread-1", &request_id, ApprovalDecision::Accept),
        "the pending approval is still answerable after the sender is dropped"
    );

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnCompleted { .. })
        })
        .is_some(),
        "the turn completes normally: {events:?}"
    );
    assert!(
        find(&events, |event| {
            matches!(
                event,
                ProviderRuntimeEvent::TurnInterrupted | ProviderRuntimeEvent::TurnFailed { .. }
            )
        })
        .is_none(),
        "a dropped sender is not a cancel: {events:?}"
    );
    assert_eq!(assistant_text(&events), "allowed");
}

type TurnHandle = tokio::task::JoinHandle<Result<(), t3_provider::traits::ProviderError>>;

/// Spawns one ACP turn that opens a permission request, so two turns can overlap.
fn spawn_acp_permission_turn(
    approvals: &ApprovalBroker,
    trace: &Path,
    thread_id: &str,
    run_id: &str,
) -> (
    TurnHandle,
    tokio::sync::mpsc::UnboundedReceiver<ProviderRuntimeEvent>,
    tokio::sync::watch::Sender<bool>,
) {
    let mut request = request("delete everything", None);
    thread_id.clone_into(&mut request.thread_id);
    run_id.clone_into(&mut request.run_id);
    let driver = AcpDriver::new(acp_config(trace, "acp-permission"), approvals.clone());
    let (events_tx, events) = tokio::sync::mpsc::unbounded_channel();
    let (interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle =
        tokio::spawn(async move { driver.run_turn(request, events_tx, interrupt_rx).await });
    (handle, events, interrupt_tx)
}

/// The mock asks for the fixed permission id `perm-1` on every turn: two threads may hold it at
/// the same time, and answering one turn must not settle the other's request.
#[tokio::test]
async fn acp_two_threads_pending_the_same_permission_id_do_not_collide() {
    require_node!();
    let approvals = ApprovalBroker::new();
    let trace_a = trace_file();
    let trace_b = trace_file();
    let (handle_a, mut events_a, _interrupt_a) =
        spawn_acp_permission_turn(&approvals, trace_a.path(), "thread-1", "run-a");
    let (handle_b, mut events_b, interrupt_b) =
        spawn_acp_permission_turn(&approvals, trace_b.path(), "thread-2", "run-b");

    let request_id = loop {
        if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } =
            recv_event(&mut events_a).await
        {
            break request_id;
        }
    };
    let other_id = loop {
        if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } =
            recv_event(&mut events_b).await
        {
            break request_id;
        }
    };
    assert_eq!(
        request_id, other_id,
        "the mock reuses its permission id across turns"
    );
    assert_eq!(
        approvals.pending_ids(),
        vec![
            format!("thread-1/{request_id}"),
            format!("thread-2/{other_id}"),
        ],
        "both threads hold the request at once"
    );

    assert!(
        approvals.resolve("thread-1", &request_id, ApprovalDecision::Accept),
        "thread-1's request is the one that resolves"
    );
    let events_a = collect_until_terminal(&mut events_a, handle_a).await;
    assert_eq!(
        assistant_text(&events_a),
        "allowed",
        "the answered turn completes: {events_a:?}"
    );

    // The other thread keeps waiting, and only its own interrupt clears it.
    assert_eq!(
        approvals.pending_ids(),
        vec![format!("thread-2/{other_id}")],
        "thread-2 still waits for its answer"
    );
    interrupt_b.send(true).expect("the watch receiver is alive");
    let events_b = collect_until_terminal(&mut events_b, handle_b).await;
    assert!(
        find(&events_b, |event| matches!(
            event,
            ProviderRuntimeEvent::TurnInterrupted
        ))
        .is_some(),
        "the interrupted turn reports the interrupt: {events_b:?}"
    );
    assert!(
        approvals.pending_ids().is_empty(),
        "the interrupt cancels the pending permission: {:?}",
        approvals.pending_ids()
    );
}

/// The same collision on the `pi` driver: `ui-1` is the mock's fixed request id, so two threads
/// overlap on it and each turn owns its own copy.
#[tokio::test]
async fn pi_two_threads_pending_the_same_ui_request_id_do_not_collide() {
    require_node!();
    make_executable(mock().as_path());
    let approvals = ApprovalBroker::new();
    let trace_a = trace_file();
    let trace_b = trace_file();
    let spawn = |trace: &Path, thread_id: &str, run_id: &str| {
        let mut request = request("run bash", None);
        request.thread_id = thread_id.to_owned();
        request.run_id = run_id.to_owned();
        let driver = PiDriver::new(pi_config(trace, "pi-approval"), approvals.clone());
        let (events_tx, events) = tokio::sync::mpsc::unbounded_channel();
        let (interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
        let handle =
            tokio::spawn(async move { driver.run_turn(request, events_tx, interrupt_rx).await });
        (handle, events, interrupt_tx)
    };
    let (handle_a, mut events_a, _interrupt_a) = spawn(trace_a.path(), "thread-1", "run-a");
    let (handle_b, mut events_b, _interrupt_b) = spawn(trace_b.path(), "thread-2", "run-b");

    let request_id = loop {
        if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } =
            recv_event(&mut events_a).await
        {
            break request_id;
        }
    };
    let other_id = loop {
        if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } =
            recv_event(&mut events_b).await
        {
            break request_id;
        }
    };
    assert_eq!(
        request_id, other_id,
        "the mock reuses its UI request id across turns"
    );
    assert_eq!(
        approvals.pending_ids(),
        vec![
            format!("thread-1/{request_id}"),
            format!("thread-2/{other_id}"),
        ],
        "both threads hold the request at once"
    );

    assert!(
        approvals.resolve("thread-2", &other_id, ApprovalDecision::Decline),
        "thread-2's request is the one that resolves"
    );
    let events_b = collect_until_terminal(&mut events_b, handle_b).await;
    assert!(
        find(&events_b, |event| {
            matches!(event, ProviderRuntimeEvent::ApprovalResolved { decision, .. }
            if *decision == ApprovalDecision::Decline)
        })
        .is_some(),
        "the declined request resolves for its own thread: {events_b:?}"
    );

    assert!(
        approvals.resolve("thread-1", &request_id, ApprovalDecision::Accept),
        "thread-1 keeps its own pending request"
    );
    let events_a = collect_until_terminal(&mut events_a, handle_a).await;
    assert_eq!(
        assistant_text(&events_a),
        "allowed",
        "the answered turn completes: {events_a:?}"
    );
    assert!(
        approvals.pending_ids().is_empty(),
        "nothing stays pending: {:?}",
        approvals.pending_ids()
    );
}

#[tokio::test]
async fn pi_overlapping_ui_requests_are_each_answered_in_any_order() {
    require_node!();
    make_executable(mock().as_path());
    let approvals = ApprovalBroker::new();
    let trace = trace_file();
    let driver = PiDriver::new(
        pi_config(trace.path(), "pi-approval-twice"),
        approvals.clone(),
    );
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let request = request("run bash", None);
    let thread_id = request.thread_id.clone();
    let handle =
        tokio::spawn(async move { driver.run_turn(request, events_tx, interrupt_rx).await });
    let mut requested = Vec::new();
    while requested.len() < 2 {
        if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } =
            recv_event(&mut events).await
        {
            requested.push(request_id);
        }
    }
    // The second request is answered first: the first must not be orphaned or starve it.
    assert!(approvals.resolve(&thread_id, &requested[1], ApprovalDecision::Accept));
    assert!(approvals.resolve(&thread_id, &requested[0], ApprovalDecision::Accept));
    let events = collect_until_terminal(&mut events, handle).await;
    assert_eq!(
        assistant_text(&events),
        "ui-2,ui-1",
        "both requests are answered, in the order the user answered them: {events:?}"
    );
    assert!(approvals.pending_ids().is_empty(), "nothing stays pending");
}

#[tokio::test]
async fn acp_dropping_the_interrupt_sender_does_not_cancel_the_turn() {
    require_node!();
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = AcpDriver::new(
        acp_config(trace.path(), "acp-permission"),
        approvals.clone(),
    );
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("delete everything", None), events_tx, interrupt_rx)
            .await
    });

    let request_id = loop {
        if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } =
            recv_event(&mut events).await
        {
            break request_id;
        }
    };
    drop(interrupt_tx);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        approvals.resolve("thread-1", &request_id, ApprovalDecision::Accept),
        "the pending permission is still answerable after the sender is dropped"
    );

    let events = collect_until_terminal(&mut events, handle).await;

    assert!(
        find(&events, |event| {
            matches!(
                event,
                ProviderRuntimeEvent::TurnCompleted { stop_reason }
                if stop_reason == "end_turn"
            )
        })
        .is_some(),
        "the turn completes normally: {events:?}"
    );
    assert!(
        find(&events, |event| {
            matches!(
                event,
                ProviderRuntimeEvent::TurnInterrupted | ProviderRuntimeEvent::TurnFailed { .. }
            )
        })
        .is_none(),
        "a dropped sender is not a cancel: {events:?}"
    );
    let trace_contents = std::fs::read_to_string(trace.path()).unwrap_or_default();
    assert!(
        !trace_contents.contains("session/cancel"),
        "the driver never sent session/cancel: {trace_contents}"
    );
}

#[tokio::test]
async fn pi_tool_execution_end_without_is_error_reports_success() {
    require_node!();
    make_executable(pi_interrupt_mock().as_path());
    let trace = trace_file();
    let approvals = ApprovalBroker::new();
    let driver = PiDriver::new(
        pi_interrupt_config(trace.path(), "pi-tool-without-iserror"),
        approvals,
    );
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move {
        driver
            .run_turn(request("list files", None), events_tx, interrupt_rx)
            .await
    });

    let events = collect_until_terminal(&mut events, handle).await;

    let cases = [
        ("tc-plain", true, "an omitted isError is a success"),
        ("tc-false", true, "isError false is a success"),
        ("tc-error", false, "isError true is a failure"),
    ];
    let mut checked = 0usize;
    for (item_key, expected, name) in cases {
        let completed = events.iter().find_map(|event| match event {
            ProviderRuntimeEvent::ToolCallCompleted {
                item_key: key,
                success,
                ..
            } if key == item_key => Some(*success),
            _ => None,
        });
        assert_eq!(
            completed,
            Some(expected),
            "{name} (case {item_key}, events {events:?})"
        );
        checked += 1;
    }
    assert_eq!(checked, cases.len(), "every tool case was checked");
    assert!(
        find(&events, |event| {
            matches!(event, ProviderRuntimeEvent::TurnCompleted { .. })
        })
        .is_some(),
        "the turn still completes: {events:?}"
    );
}

#[tokio::test]
async fn pi_rejects_launch_inputs_that_look_like_cli_flags() {
    require_node!();
    let approvals = ApprovalBroker::new();
    let cases = [
        ("model", Some("--dangerously-x".to_owned()), None),
        ("resume", None, Some("-x".to_owned())),
        ("model", Some(String::new()), None),
        ("resume", None, Some(String::new())),
    ];
    let mut checked = 0usize;
    for (field, model, resume) in &cases {
        let trace = trace_file();
        let driver = PiDriver::new(
            pi_interrupt_config(trace.path(), "pi-ignore-abort"),
            approvals.clone(),
        );
        let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
        let mut turn = request("hello", resume.as_deref());
        turn.model = model.clone();
        let Err(error) = driver.run_turn(turn, events_tx, interrupt_rx).await else {
            panic!("{field} like a flag must be rejected");
        };
        assert!(
            matches!(error, t3_provider::traits::ProviderError::InvalidRequest(_)),
            "the {field} case is a typed InvalidRequest, got {error:?}"
        );
        assert!(
            events.try_recv().is_err(),
            "nothing is emitted for the {field} case"
        );
        let trace_contents = std::fs::read_to_string(trace.path()).unwrap_or_default();
        assert!(
            trace_contents.is_empty(),
            "the {field} case never spawns the child, trace: {trace_contents}"
        );
        checked += 1;
    }
    assert_eq!(
        checked,
        cases.len(),
        "every flag-injection case was checked"
    );
}

#[tokio::test]
async fn drivers_report_their_kinds() {
    require_node!();
    let approvals = ApprovalBroker::new();
    let registry_driver = AcpDriver::new(
        acp_config(Path::new("/dev/null"), "acp-happy"),
        approvals.clone(),
    );
    assert_eq!(registry_driver.kind(), "acpRegistry");
    assert_eq!(
        registry_driver.native_metadata(),
        json!({ "itemIdentityVersion": 2 })
    );
    let kiro_driver = AcpDriver::new(
        AcpDriverConfig {
            agent: AcpAgentKind::Kiro,
            ..AcpDriverConfig::default()
        },
        approvals.clone(),
    );
    assert_eq!(kiro_driver.kind(), "kiro");
    assert_eq!(kiro_driver.native_metadata(), json!({}));
    let antigravity_driver = AcpDriver::new(
        AcpDriverConfig {
            agent: AcpAgentKind::Antigravity,
            ..AcpDriverConfig::default()
        },
        approvals.clone(),
    );
    assert_eq!(antigravity_driver.native_metadata(), json!({}));
    let fx_driver = AcpDriver::new(
        AcpDriverConfig {
            agent: AcpAgentKind::Fx,
            ..AcpDriverConfig::default()
        },
        approvals.clone(),
    );
    assert_eq!(fx_driver.native_metadata(), json!({}));
    assert_eq!(
        PiDriver::new(PiDriverConfig::default(), approvals).kind(),
        "pi"
    );
}

/// The real TS `Replay (dev)` ACP agent (`apps/server/scripts/dev-replay-agent.ts`) runs its
/// showcase turn to completion: a `full-access` thread answers its edit permission at once with
/// the `allow_once` option, like `clientPolicy.ts`, so nothing waits on the broker.
#[tokio::test]
async fn acp_drives_the_ts_dev_replay_agent_in_full_access() {
    require_node!();
    let agent = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../apps/server/scripts/dev-replay-agent.ts");
    let approvals = ApprovalBroker::new();
    let driver = AcpDriver::new(
        AcpDriverConfig {
            agent: AcpAgentKind::AcpRegistry,
            program: "node".to_owned(),
            args: vec![agent.to_string_lossy().into_owned()],
            env: Vec::new(),
        },
        approvals.clone(),
    );
    let mut turn = request("Show me what you can do", None);
    turn.projection.insert(
        "thread".to_owned(),
        json!({ "runtimeMode": "full-access", "interactionMode": "default" }),
    );
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle = tokio::spawn(async move { driver.run_turn(turn, events_tx, interrupt_rx).await });
    let collected = tokio::time::timeout(
        Duration::from_secs(60),
        collect_until_terminal(&mut events, handle),
    )
    .await
    .expect("the showcase turn finishes within 60s");
    assert!(
        matches!(
            collected.last(),
            Some(ProviderRuntimeEvent::TurnCompleted { .. })
        ),
        "the turn completes: {:?}",
        collected.last()
    );
    assert!(
        find(&collected, |event| matches!(
            event,
            ProviderRuntimeEvent::ApprovalRequested { .. }
        ))
        .is_none(),
        "full-access never asks"
    );
    assert!(
        !assistant_text(&collected).is_empty(),
        "the agent streamed assistant text"
    );
    assert!(
        find(&collected, |event| matches!(
            event,
            ProviderRuntimeEvent::ToolCallStarted { .. }
        ))
        .is_some(),
        "the showcase edit ran as a tool call"
    );
    assert!(approvals.pending_ids().is_empty());
}
