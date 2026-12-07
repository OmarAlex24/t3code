//! The workspace shell on Rune's headless runtime (no GPU): geometry from the web client's CSS
//! and the intents each control sends to the runtime thread.

use rune::{Env, Runtime, TextEdit};
use serde_json::{Value, json};
use t3_client_runtime::StoreHandle;
use t3_client_runtime::store::ConnectionStatus;
use t3_client_runtime::wire::ShellStreamItem;
use t3_ui_rune::app::{App, Link, UiCommand, root};
use tokio::sync::mpsc;

const NOW: i64 = 1_796_649_600_000;

fn sample(schema: &str, name: &str) -> Value {
    let golden = t3_parity_harness::load_golden_json("contracts/orchestration_v2.json");
    golden["schemas"][schema]["samples"]
        .as_array()
        .and_then(|samples| samples.iter().find(|sample| sample["name"] == name))
        .map(|sample| sample["output"].clone())
        .expect("a golden sample")
}

fn thread(id: &str, title: &str, status: &str) -> Value {
    let mut thread = sample("OrchestrationV2ThreadShell", "composedA");
    for (key, value) in [
        ("id", json!(id)),
        ("projectId", json!("p1")),
        ("title", json!(title)),
        ("status", json!(status)),
        (
            "lineage",
            json!({ "parentThreadId": null, "rootThreadId": id }),
        ),
        ("branch", json!("t3/share-links")),
        ("worktreePath", Value::Null),
        ("settledOverride", Value::Null),
        ("settledAt", Value::Null),
        ("archivedAt", Value::Null),
        ("deletedAt", Value::Null),
        ("createdAt", json!("2026-12-07T13:00:00.000Z")),
        ("updatedAt", json!("2026-12-07T13:10:00.000Z")),
    ] {
        thread[key] = value;
    }
    if status == "running" {
        thread["activeRunId"] = json!(format!("run-{id}"));
    }
    thread
}

fn store() -> StoreHandle {
    store_with(ConnectionStatus::Live)
}

fn store_with(connection: ConnectionStatus) -> StoreHandle {
    let mut project = sample("OrchestrationProjectShell", "sample0");
    project["id"] = json!("p1");
    project["title"] = json!("postplan");
    project["workspaceRoot"] = json!("/w/postplan");
    project["createdAt"] = json!("2026-12-07T09:00:00.000Z");
    project["updatedAt"] = json!("2026-12-07T09:00:00.000Z");
    let snapshot = ShellStreamItem::decode(&json!({
        "kind": "snapshot",
        "snapshot": {
            "schemaVersion": 1,
            "snapshotSequence": 3,
            "threads": [
                thread("t1", "Add expiring draft share links", "idle"),
                thread("t2", "Require login for uploads", "running"),
            ],
            "archivedThreads": [],
            "projects": [project],
        }
    }))
    .expect("a snapshot");
    let store = StoreHandle::new();
    store.update(|state| {
        state.apply_shell_item(snapshot);
        state.set_connection(connection);
    });
    store
}

fn shell(size: (f32, f32)) -> (Runtime<App>, mpsc::UnboundedReceiver<UiCommand>) {
    shell_over(store(), size)
}

fn shell_over(
    store: StoreHandle,
    size: (f32, f32),
) -> (Runtime<App>, mpsc::UnboundedReceiver<UiCommand>) {
    let (commands, received) = mpsc::unbounded_channel();
    let link = Link {
        commands,
        waker: std::sync::Arc::default(),
    };
    let mut runtime = Runtime::new(
        App::new(store, Some(link), NOW),
        root,
        size,
        Env::new(true, 2.0),
    );
    runtime.frame(0.0);
    (runtime, received)
}

/// Runs a second of frames so layout springs land.
fn settle(runtime: &mut Runtime<App>) {
    for _ in 0..60 {
        runtime.frame(1.0 / 60.0);
    }
}

fn rect(runtime: &Runtime<App>, key: &str) -> [f32; 4] {
    runtime
        .presented(key)
        .unwrap_or_else(|| panic!("{key} is on screen"))
        .0
}

#[test]
fn the_shell_lays_out_like_the_web_client() {
    let (mut runtime, _) = shell((1440.0, 900.0));
    let sidebar = rect(&runtime, "sidebar");
    assert_eq!(
        (sidebar[2], sidebar[3]),
        (256.0, 900.0),
        "a 16rem, full-height sidebar"
    );
    let header = rect(&runtime, "header");
    assert_eq!(
        (header[0], header[3]),
        (256.0, 52.0),
        "a 52pt topbar beside it"
    );
    assert!(
        runtime.presented("terminal").is_none(),
        "the drawer starts closed"
    );
    runtime.click("thread/t1");
    settle(&mut runtime);
    let composer = rect(&runtime, "composer");
    assert!(
        composer[2] <= 736.0,
        "the chat column is at most 46rem: {composer:?}"
    );
    let workspace_centre = 256.0 + (1440.0 - 256.0) / 2.0;
    let composer_centre = composer[0] + composer[2] / 2.0;
    assert!(
        (composer_centre - workspace_centre).abs() < 1.0,
        "centred: {composer:?}"
    );
    assert!(
        composer[1] + composer[3] <= 900.0 - 19.0,
        "the composer floats 20pt above the bottom: {composer:?}"
    );
}

#[test]
fn the_sidebar_folds_away_below_the_breakpoint_and_toggles_both_ways() {
    let (mut runtime, _) = shell((700.0, 600.0));
    assert!(runtime.presented("sidebar").is_none());
    runtime.click("header/sidebar");
    settle(&mut runtime);
    assert!(
        runtime.presented("sidebar").is_some(),
        "the toggle brings it back below the breakpoint"
    );
    assert!(runtime.presented("header/sidebar").is_none());
    runtime.click("sidebar/toggle");
    settle(&mut runtime);
    assert!(runtime.presented("sidebar").is_none(), "and hides it again");
    assert!(runtime.presented("header/sidebar").is_some());
}

#[test]
fn stop_interrupts_the_active_run_and_keeps_the_draft() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    runtime.click("thread/t2");
    runtime.frame(0.016);
    let _ = commands.try_recv();
    runtime.state.draft = TextEdit::new("Next: tighten the upload check");
    runtime.frame(0.016);
    assert!(runtime.state.vm.composer.running);
    runtime.click("composer/send");
    runtime.frame(0.016);
    assert_eq!(
        commands.try_recv().expect("a command"),
        UiCommand::Interrupt {
            thread_id: "t2".into(),
            run_id: "run-t2".into(),
        }
    );
    assert!(commands.try_recv().is_err(), "stop sends nothing else");
    assert_eq!(
        runtime.state.draft.text, "Next: tighten the upload check",
        "the draft survives a stop"
    );
}

#[test]
fn the_terminal_toggle_does_nothing_without_a_thread() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    runtime.click("header/terminal");
    settle(&mut runtime);
    assert!(!runtime.state.ui.terminal_open);
    assert!(runtime.presented("terminal").is_none());
    assert!(commands.try_recv().is_err());
}

#[test]
fn connection_trouble_shows_a_banner_and_live_hides_it() {
    let (runtime, _) = shell_over(
        store_with(ConnectionStatus::Offline("connect refused".into())),
        (1440.0, 900.0),
    );
    assert!(
        runtime.presented("connection").is_some(),
        "offline is visible"
    );
    assert!(
        runtime.presented("sidebar/empty").is_none(),
        "no empty-state claims while offline"
    );
    let (runtime, _) = shell_over(store_with(ConnectionStatus::Connecting), (1440.0, 900.0));
    assert!(
        runtime.presented("connection").is_some(),
        "connecting is visible"
    );
    let (runtime, _) = shell((1440.0, 900.0));
    assert!(runtime.presented("connection").is_none());
}

#[test]
fn opening_a_thread_selects_it_and_asks_for_its_projection() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    runtime.click("thread/t2");
    runtime.frame(0.016);
    assert_eq!(runtime.state.ui.selected_thread.as_deref(), Some("t2"));
    assert_eq!(
        commands.try_recv().expect("a command"),
        UiCommand::OpenThread {
            thread_id: "t2".into(),
            cwd: Some("/w/postplan".into()),
        }
    );
    let row = runtime
        .state
        .vm
        .sidebar
        .rows
        .iter()
        .find(|row| row.thread_id == "t2");
    assert!(row.is_some_and(|row| row.selected && row.meta == "Working"));
    assert!(
        runtime.state.vm.composer.running,
        "a running thread offers stop"
    );
}

#[test]
fn the_terminal_toggle_opens_and_closes_the_drawer() {
    let (mut runtime, mut commands) = shell((1280.0, 720.0));
    runtime.click("thread/t1");
    runtime.frame(0.016);
    let _ = commands.try_recv();
    runtime.click("header/terminal");
    settle(&mut runtime);
    let drawer = rect(&runtime, "terminal");
    assert_eq!(
        (drawer[3], drawer[1] + drawer[3]),
        (280.0, 720.0),
        "a 280pt drawer at the bottom"
    );
    assert_eq!(
        commands.try_recv().expect("a command"),
        UiCommand::OpenTerminal {
            thread_id: "t1".into(),
            cwd: "/w/postplan".into(),
        }
    );
    let composer = rect(&runtime, "composer");
    assert!(
        composer[1] + composer[3] <= drawer[1],
        "the composer stays above the drawer"
    );
    runtime.click("terminal/close");
    settle(&mut runtime);
    assert!(!runtime.state.ui.terminal_open);
    assert!(runtime.presented("terminal").is_none());
}

#[test]
fn send_dispatches_the_draft_and_clears_it() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    runtime.click("thread/t1");
    runtime.frame(0.016);
    let _ = commands.try_recv();
    runtime.state.draft = TextEdit::new("  Ship the share links  ");
    runtime.frame(0.016);
    runtime.click("composer/send");
    runtime.frame(0.016);
    assert_eq!(
        commands.try_recv().expect("a command"),
        UiCommand::Send {
            thread_id: "t1".into(),
            text: "Ship the share links".into(),
        }
    );
    assert_eq!(runtime.state.draft.text, "");
    runtime.click("composer/send");
    runtime.frame(0.016);
    assert!(commands.try_recv().is_err(), "an empty draft sends nothing");
}
