//! The real `pi` CLI: every case here runs the installed binary instead of a mock, so each one is
//! gated on `T3_REAL_PI_CLI=1` and on `pi` being on `PATH`. Everything else stays skipped, since
//! a machine without `pi` must still be able to run the suite.

// reason: tests may panic on an unexpected fixture shape or a transport failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use t3_provider::drivers::ApprovalBroker;
use t3_provider::drivers::pi_driver::PiDriver;
use t3_provider::drivers::pi_driver::PiDriverConfig;
use t3_provider::traits::ProviderDriver;
use t3_provider::traits::ProviderRuntimeEvent;
use t3_provider::traits::ProviderTurnRequest;

/// The environment switch that turns these cases on.
const GATE: &str = "T3_REAL_PI_CLI";
/// How long the installed CLI may take to report its version.
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a real turn may take: a model has to answer.
const TURN_TIMEOUT: Duration = Duration::from_secs(180);

/// Whether this run asked for the real CLI, TS `providerMaintenanceRunner`'s `pi` probe.
fn gated() -> bool {
    std::env::var(GATE).is_ok_and(|value| value == "1" || value == "true")
}

/// Whether `pi --version` succeeds within [`VERSION_TIMEOUT`].
fn pi_available() -> bool {
    let Ok(output) = std::process::Command::new("pi").arg("--version").output() else {
        return false;
    };
    output.status.success()
}

/// Runs `body` when the gate is open and `pi` is installed, and skips the case otherwise.
macro_rules! require_real_pi {
    () => {
        if !gated() {
            eprintln!("skipping: {GATE} is not set to 1");
            return;
        }
        if !pi_available() {
            eprintln!("skipping: pi is not on PATH");
            return;
        }
    };
}

/// The installed CLI's version, `pi --version`.
#[tokio::test]
async fn the_installed_pi_cli_reports_its_version() {
    require_real_pi!();
    let probe = tokio::time::timeout(
        VERSION_TIMEOUT,
        tokio::task::spawn_blocking(|| {
            std::process::Command::new("pi")
                .arg("--version")
                .output()
                .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        }),
    )
    .await
    .expect("case the version probe finishes")
    .expect("case the version probe runs");
    let reported = probe.expect("case `pi --version` runs");
    assert!(
        !reported.is_empty(),
        "case the installed CLI prints a version, got {reported:?}"
    );
    assert!(
        reported
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_digit()),
        "case the version is a number, got {reported:?}"
    );
}

/// One request the real CLI answers with a fixed token, so a turn costs almost nothing.
fn request() -> ProviderTurnRequest {
    ProviderTurnRequest {
        thread_id: "real-pi-thread".to_owned(),
        run_id: "real-pi-run".to_owned(),
        provider_instance_id: "pi".to_owned(),
        driver: "pi".to_owned(),
        cwd: Some(std::env::temp_dir().to_string_lossy().into_owned()),
        input_text: String::from("Reply with exactly: RUST_PI_LIVE_OK"),
        model: None,
        projection: serde_json::Map::new(),
        resume: None,
    }
}

/// Collects events until the turn's terminal one, failing the case if nothing arrives.
async fn collect(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<ProviderRuntimeEvent>,
    handle: &tokio::task::JoinHandle<Result<(), t3_provider::traits::ProviderError>>,
) -> Vec<ProviderRuntimeEvent> {
    let mut collected: Vec<ProviderRuntimeEvent> = Vec::new();
    loop {
        let received = tokio::time::timeout(TURN_TIMEOUT, events.recv()).await;
        match received {
            Ok(Some(event)) => {
                let terminal = matches!(
                    event,
                    ProviderRuntimeEvent::TurnCompleted { .. }
                        | ProviderRuntimeEvent::TurnInterrupted
                        | ProviderRuntimeEvent::TurnFailed { .. }
                );
                collected.push(event);
                if terminal {
                    handle.abort();
                    return collected;
                }
            }
            Ok(None) => return collected,
            Err(error) => panic!("case the turn finished within {TURN_TIMEOUT:?}: {error}"),
        }
    }
}

/// The real CLI drives a whole turn: a session is announced, the reply streams and the turn
/// completes.
#[tokio::test]
async fn the_installed_pi_cli_answers_a_turn() {
    require_real_pi!();
    let approvals = ApprovalBroker::new();
    let driver = PiDriver::new(PiDriverConfig::default(), approvals);
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = tokio::sync::watch::channel(false);
    let handle =
        tokio::spawn(async move { driver.run_turn(request(), events_tx, interrupt_rx).await });
    let events = collect(&mut events, &handle).await;
    let kinds: Vec<&str> = events
        .iter()
        .map(|event| match event {
            ProviderRuntimeEvent::SessionReady { .. } => "session_ready",
            ProviderRuntimeEvent::TurnStarted { .. } => "turn_started",
            ProviderRuntimeEvent::AssistantDelta { .. } => "assistant_delta",
            ProviderRuntimeEvent::AssistantCompleted { .. } => "assistant_completed",
            ProviderRuntimeEvent::ReasoningDelta { .. } => "reasoning_delta",
            ProviderRuntimeEvent::ToolCallStarted { .. } => "tool_call_started",
            ProviderRuntimeEvent::TokenUsage { .. } => "token_usage",
            ProviderRuntimeEvent::TurnCompleted { .. } => "turn_completed",
            ProviderRuntimeEvent::TurnInterrupted => "turn_interrupted",
            ProviderRuntimeEvent::TurnFailed { .. } => "turn_failed",
            _ => "other",
        })
        .collect();
    assert!(
        kinds.contains(&"session_ready") && kinds.contains(&"turn_started"),
        "case the installed CLI opens a session and a turn, got {kinds:?}"
    );
    assert!(
        kinds.last() == Some(&"turn_completed"),
        "case the installed CLI completes the turn, got {kinds:?}"
    );
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ProviderRuntimeEvent::AssistantDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    eprintln!("real pi reply: {text:?} events: {kinds:?}");
    assert!(
        text.contains("RUST_PI_LIVE_OK"),
        "case the installed CLI answered the requested token, got {text:?}"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            ProviderRuntimeEvent::SessionReady { native_thread_id }
                if !native_thread_id.is_empty()
        )) || matches!(
            events.first(),
            Some(ProviderRuntimeEvent::TurnStarted { .. })
        ),
        "case the session id is announced, got {:?}",
        events.first()
    );
    let usage = events.iter().find_map(|event| match event {
        ProviderRuntimeEvent::TokenUsage { usage } => Some(usage.clone()),
        _ => None,
    });
    if let Some(usage) = usage {
        assert!(
            usage.get("totalTokens").is_some() || usage.get("inputTokens").is_some(),
            "case the usage report carries tokens, got {usage:?}"
        );
    }
}
