//! The `acpRegistry` driver family and the `pi` driver against the `support/acp_pi_mock.mjs`
//! fixture: event mapping, session setup and resume, approvals, interrupt, and crash handling.

// reason: tests may panic on an unexpected fixture shape or a transport failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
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
            if native_turn_id == "acp-session-1:turn:1"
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
    assert!(approvals.resolve(&request_id, ApprovalDecision::Accept));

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
    assert!(approvals.resolve(&request_id, ApprovalDecision::Decline));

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
    assert!(approvals.resolve(&request_id, ApprovalDecision::Accept));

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
async fn drivers_report_their_kinds() {
    require_node!();
    let approvals = ApprovalBroker::new();
    assert_eq!(
        AcpDriver::new(
            acp_config(Path::new("/dev/null"), "acp-happy"),
            approvals.clone()
        )
        .kind(),
        "acpRegistry"
    );
    assert_eq!(
        AcpDriver::new(
            AcpDriverConfig {
                agent: AcpAgentKind::Kiro,
                ..AcpDriverConfig::default()
            },
            approvals.clone()
        )
        .kind(),
        "kiro"
    );
    assert_eq!(
        PiDriver::new(PiDriverConfig::default(), approvals).kind(),
        "pi"
    );
}
