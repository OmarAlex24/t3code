//! The workspace shell on Rune's headless runtime (no GPU): geometry from the web client's CSS
//! and the intents each control sends to the runtime thread.

use rune::{Chrome, Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use serde_json::{Value, json};
use t3_client_runtime::StoreHandle;
use t3_client_runtime::commands::{
    ApprovalDecision, DispatchMode, ModelSelection, RuntimeMode, RuntimeResponse,
};
use t3_client_runtime::store::{ConnectionStatus, SettingsSave, VcsOutcome};
use t3_client_runtime::utility_rpc::UtilityRequest;
use t3_client_runtime::view_model::keybindings::KeybindingRow;
use t3_client_runtime::wire::{
    ServerSettings, ShellStreamItem, TerminalStreamEvent, VcsStatusSummary,
};
use t3_ui_rune::app::{App, GitOp, Link, Overlay, Panel, StopPhase, UiCommand};
use t3_ui_rune::bridge::Target;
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
        // The golden sample has a guest message waiting, which no snooze can hold back.
        ("pendingGuestMessageCount", json!(0)),
        ("blockedOnThreadWait", json!(false)),
        ("latestRunStopRequested", json!(false)),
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
    store_titled("postplan", connection)
}

fn store_titled(title: &str, connection: ConnectionStatus) -> StoreHandle {
    let mut project = sample("OrchestrationProjectShell", "sample0");
    project["id"] = json!("p1");
    project["title"] = json!(title);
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
        favicons: None,
        attachment_images: None,
    };
    let mut runtime = t3_ui_rune::app()
        .init(move || App::new(store, Some(link), NOW))
        .headless_runtime(size, Env::new(true, 2.0));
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
    let card = rect(&runtime, "thread-details");
    let beside = rect(&runtime, "composer");
    assert!(
        runtime.presented("thread-details/inline").is_some()
            && beside[0] + beside[2] <= card[0] - 32.0 + 0.5,
        "a wide window opens the thread with its details card inline, the lane clear of it: \
         {beside:?} {card:?}"
    );
    runtime.click("header/details");
    settle(&mut runtime);
    assert!(runtime.presented("thread-details").is_none());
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
    runtime.update(|app, tx| {
        app.settings_ui
            .device
            .set("chatWidth", json!("wide"), &json!("comfortable"));
        tx.animated();
    });
    settle(&mut runtime);
    let wide = rect(&runtime, "composer");
    assert!(
        (wide[2] - (1440.0 - 256.0 - 48.0)).abs() < 1.0,
        "Appearance → Chat width: Wide (72rem) lets it fill this workspace: {wide:?}"
    );
}

/// What Rune's `--chrome` check flags: text, icons and controls within 4 pt of the macOS
/// traffic lights where a full-size-content window draws them.
fn under_traffic_lights(runtime: &Runtime<App>) -> Vec<String> {
    let lights = Chrome::DEFAULT
        .traffic_light_rects()
        .expect("a full-size-content window has traffic lights");
    let [close, _, zoom] = lights;
    let zone = [
        close[0] - 4.0,
        close[1] - 4.0,
        zoom[0] + zoom[2] + 4.0,
        zoom[1] + zoom[3] + 4.0,
    ];
    runtime
        .elements()
        .into_iter()
        .filter(|element| {
            let drawn =
                element.text.is_some() || matches!(element.role, "icon" | "button" | "textbox");
            let [x, y, w, h] = element.visible;
            drawn
                && element.opacity > 0.01
                && w > 0.0
                && h > 0.0
                && x < zone[2]
                && x + w > zone[0]
                && y < zone[3]
                && y + h > zone[1]
        })
        .map(|element| element.path)
        .collect()
}

#[test]
fn the_top_bars_clear_the_macos_traffic_lights() {
    let (mut runtime, _) = shell((1280.0, 820.0));
    runtime.set_titlebar_inset(Chrome::DEFAULT.titlebar_inset());
    settle(&mut runtime);
    assert_eq!(under_traffic_lights(&runtime), Vec::<String>::new());

    runtime.click("thread/t1");
    runtime.click("sidebar/toggle");
    settle(&mut runtime);
    assert!(runtime.presented("header/sidebar").is_some());
    assert_eq!(under_traffic_lights(&runtime), Vec::<String>::new());

    let shift_ctrl = Mods {
        shift: true,
        ..ctrl()
    };
    press(&mut runtime, Key::Command('g'), shift_ctrl);
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, Some(Panel::Git));
    assert_eq!(under_traffic_lights(&runtime), Vec::<String>::new());

    runtime.set_titlebar_inset(0.0);
    settle(&mut runtime);
    assert_eq!(
        rect(&runtime, "header/sidebar")[0],
        12.0,
        "full screen has no lights to clear: back to `--workspace-controls-left`"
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

fn label_of(runtime: &Runtime<App>, key: &str) -> Option<String> {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .and_then(|element| element.label)
}

/// Ends `thread_id`'s run, as the server's shell stream would.
fn finish_run(runtime: &mut Runtime<App>, thread_id: &str, sequence: u64) {
    let mut done = thread(thread_id, "Require login for uploads", "completed");
    done["activeRunId"] = Value::Null;
    let item = ShellStreamItem::decode(&json!({
        "kind": "thread.updated", "sequence": sequence, "location": "active", "thread": done,
    }))
    .expect("an upsert");
    runtime
        .state
        .store
        .update(|state| state.apply_shell_item(item));
    runtime.frame(0.016);
}

#[test]
fn a_running_turn_stops_from_an_empty_composer_and_steers_or_queues_a_typed_one() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    runtime.click("thread/t2");
    settle(&mut runtime);
    drain(&mut commands);
    assert!(runtime.state.vm.composer.running);
    assert!(
        runtime.presented("composer/send").is_none(),
        "with nothing typed, Stop stands alone"
    );
    let [stop_x, _, stop_w, stop_h] = rect(&runtime, "composer/stop");
    assert_eq!((stop_w, stop_h), (32.0, 32.0));

    runtime.click("composer/stop");
    runtime.frame(0.016);
    assert_eq!(
        one(&mut commands),
        UiCommand::Interrupt {
            thread_id: "t2".into(),
            run_id: "run-t2".into(),
        }
    );
    assert_eq!(runtime.state.stop_phase(), StopPhase::Pending);
    assert_eq!(
        label_of(&runtime, "composer/stop").as_deref(),
        Some("Stopping"),
        "Stop waits on its run, disabled"
    );
    runtime.click("composer/stop");
    runtime.frame(0.016);
    assert!(
        drain(&mut commands).is_empty(),
        "a second press stacks nothing"
    );

    // Typing while the turn runs: Nightly's default follow-up steers it, and the settling Stop
    // keeps the right edge.
    runtime.click("composer/editor");
    type_text(&mut runtime, "Also check uploads");
    settle(&mut runtime);
    assert_eq!(
        label_of(&runtime, "composer/send").as_deref(),
        Some("Steer message")
    );
    let send = rect(&runtime, "composer/send");
    assert!(
        (rect(&runtime, "composer/stop")[0] - stop_x).abs() < 0.5 && send[0] + send[2] < stop_x,
        "send sits left of the Stop that kept its place"
    );
    press(&mut runtime, Key::Enter, Mods::default());
    assert_eq!(
        one(&mut commands),
        UiCommand::Send {
            thread_id: "t2".into(),
            text: "Also check uploads".into(),
            model: None,
            images: Vec::new(),
            responses: Vec::new(),
            mode: DispatchMode::Steer,
        }
    );
    assert_eq!(runtime.state.draft.text, "");

    // ⌘/Ctrl+Enter does the other: it queues behind the turn.
    type_text(&mut runtime, "Then the docs");
    press(&mut runtime, Key::Enter, ctrl());
    assert_eq!(
        one(&mut commands),
        UiCommand::Send {
            thread_id: "t2".into(),
            text: "Then the docs".into(),
            model: None,
            images: Vec::new(),
            responses: Vec::new(),
            mode: DispatchMode::Queue,
        }
    );

    // The run ends: the stop lands, and Stop leaves.
    finish_run(&mut runtime, "t2", 9);
    settle(&mut runtime);
    assert!(!runtime.state.vm.composer.running);
    assert_eq!(runtime.state.stop_phase(), StopPhase::Idle);
    assert!(runtime.state.stop_request.is_none() && runtime.state.stop_landed_at.is_some());
    assert!(runtime.presented("composer/stop").is_none());
    assert_eq!(
        label_of(&runtime, "composer/send").as_deref(),
        Some("Submit message")
    );
}

#[test]
fn a_send_the_server_never_took_comes_back_to_the_composer() {
    let png = {
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.resize(64, 0);
        bytes
    };
    let image = |name: &str| {
        t3_client_runtime::commands::PendingImageAttachment::from_bytes(name, png.clone())
            .expect("a png")
    };
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    runtime.click("thread/t1");
    runtime.frame(0.016);
    drain(&mut commands);
    runtime.state.draft = TextEdit::new("Ship the share links");
    runtime.state.attachments.add(image("shot.png"));
    runtime.frame(0.016);
    runtime.click("composer/send");
    runtime.frame(0.016);
    let UiCommand::Send {
        thread_id,
        text,
        model,
        images,
        ..
    } = one(&mut commands)
    else {
        panic!("a send");
    };
    assert!(runtime.state.draft.text.is_empty() && runtime.state.attachments.is_empty());

    // The bridge's upload failed: it says so and hands the message back.
    runtime.state.draft = TextEdit::new("Wait, one more thing");
    runtime.state.store.update(|state| {
        state.push_notice(
            t3_client_runtime::store::NoticeTone::Error,
            "Could not upload shot.png, so the message was not sent",
        );
        state.fail_send(t3_client_runtime::store::FailedSend {
            thread_id: thread_id.clone(),
            text: text.clone(),
            model,
            images,
        });
    });
    runtime.frame(0.016);
    assert_eq!(
        runtime.state.draft.text, "Wait, one more thing\n\nShip the share links",
        "what was typed since stays first, the failed text after it"
    );
    assert_eq!(runtime.state.attachments.images.len(), 1);
    assert_eq!(
        runtime.state.attachments.images[0].attachment.name,
        "shot.png"
    );
    assert!(
        runtime
            .state
            .vm
            .notice
            .as_ref()
            .is_some_and(|notice| notice.text.contains("shot.png")),
        "the notice says why"
    );

    // Another thread's failure waits until that thread is open.
    runtime.state.draft.clear();
    runtime.state.attachments.take();
    runtime.state.store.update(|state| {
        state.fail_send(t3_client_runtime::store::FailedSend {
            thread_id: "t2".into(),
            text: "Retry the upload check".into(),
            model: None,
            images: vec![image("other.png")],
        });
    });
    runtime.frame(0.016);
    assert!(runtime.state.draft.text.is_empty() && runtime.state.attachments.is_empty());
    runtime.click("thread/t2");
    runtime.frame(0.016);
    assert_eq!(runtime.state.draft.text, "Retry the upload check");
    assert_eq!(
        runtime.state.attachments.images[0].attachment.name,
        "other.png"
    );
}

#[test]
fn the_working_shelf_folds_and_a_hovered_row_settles_or_unsettles() {
    let mut settled = thread("s1", "Old upload flow", "completed");
    settled["settledOverride"] = json!("settled");
    let store = store();
    store.update(|state| {
        state.apply_shell_item(
            ShellStreamItem::decode(&json!({ "kind": "thread.updated", "sequence": 4, "location": "active", "thread": settled }))
                .expect("an upsert"),
        );
    });
    let (mut runtime, mut commands) = shell_over(store, (1440.0, 900.0));
    settle(&mut runtime);
    assert!(
        runtime.presented("thread/t2").is_some(),
        "Working starts open on its running thread, as on Nightly"
    );
    let inbox = runtime
        .state
        .vm
        .sidebar
        .inbox
        .last()
        .map(|row| format!("thread/{}", row.thread_id))
        .expect("an inbox row");
    let [_, top, _, height] = rect(&runtime, &inbox);
    assert!(
        rect(&runtime, "sidebar/working")[1] - (top + height) <= 12.0,
        "the shelves follow the inbox; nothing holds them to the bottom"
    );
    runtime.click("thread/t1/settle");
    runtime.frame(0.016);
    assert_eq!(
        commands.try_recv().expect("a command"),
        UiCommand::SetSettled {
            thread_id: "t1".into(),
            settled: true,
        }
    );
    runtime.click("sidebar/settled");
    settle(&mut runtime);
    runtime.click("thread/s1/unsettle");
    runtime.frame(0.016);
    assert_eq!(
        commands.try_recv().expect("a command"),
        UiCommand::SetSettled {
            thread_id: "s1".into(),
            settled: false,
        }
    );
    runtime.click("sidebar/working");
    settle(&mut runtime);
    assert!(runtime.presented("thread/t2").is_none(), "Working folds");
    runtime.click("sidebar/working");
    settle(&mut runtime);
    assert!(runtime.presented("thread/t2").is_some(), "and opens again");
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
    drain(&mut commands);
    runtime.click("terminal/close");
    settle(&mut runtime);
    assert!(!runtime.state.ui.terminal_open);
    assert!(runtime.presented("terminal").is_none());
    assert_eq!(
        drain(&mut commands),
        [UiCommand::CloseTerminalDrawer],
        "a reconnect must not reopen a closed drawer"
    );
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
            model: None,
            images: Vec::new(),
            responses: Vec::new(),
            mode: DispatchMode::Auto,
        }
    );
    assert_eq!(runtime.state.draft.text, "");
    runtime.click("composer/send");
    runtime.frame(0.016);
    assert!(commands.try_recv().is_err(), "an empty draft sends nothing");
}

fn press(runtime: &mut Runtime<App>, key: Key, mods: Mods) {
    runtime.key(KeyEvent { key, mods });
    runtime.frame(0.016);
}

fn ctrl() -> Mods {
    Mods {
        cmd: true,
        ctrl: true,
        ..Mods::default()
    }
}

/// The primary modifier as each platform reports it: ⌘ alone on macOS, where Ctrl is its own `⌃`
/// key; elsewhere Ctrl sets `cmd` and `ctrl` together, as [`ctrl`] does.
fn primary(mac: bool) -> Mods {
    Mods {
        cmd: true,
        ctrl: !mac,
        ..Mods::default()
    }
}

fn type_text(runtime: &mut Runtime<App>, text: &str) {
    for glyph in text.chars() {
        press(runtime, Key::Text(glyph.to_string()), Mods::default());
    }
}

fn drain(commands: &mut mpsc::UnboundedReceiver<UiCommand>) -> Vec<UiCommand> {
    std::iter::from_fn(|| commands.try_recv().ok()).collect()
}

fn one(commands: &mut mpsc::UnboundedReceiver<UiCommand>) -> UiCommand {
    let sent = drain(commands);
    assert_eq!(sent.len(), 1, "exactly one command: {sent:?}");
    sent.into_iter().next().expect("one command")
}

/// The golden projection of `t1`, with a pending command approval and a recorded edit.
/// A turn item `id` with `fields` over `template`'s common ones.
fn turn_item(template: &Value, id: &str, ordinal: u64, fields: Value) -> Value {
    let mut item = serde_json::Map::new();
    for key in [
        "threadId",
        "runId",
        "nodeId",
        "providerThreadId",
        "providerTurnId",
        "startedAt",
        "completedAt",
        "updatedAt",
    ] {
        item.insert(key.into(), template[key].clone());
    }
    item.insert("id".into(), json!(id));
    item.insert("ordinal".into(), json!(ordinal));
    item.insert("parentItemId".into(), Value::Null);
    item.insert("nativeItemRef".into(), Value::Null);
    item.insert("title".into(), Value::Null);
    if let Value::Object(fields) = fields {
        item.extend(fields);
    }
    Value::Object(item)
}

fn approval_projection() -> t3_contracts::orchestration_v2::OrchestrationV2ThreadProjection {
    let mut projection = sample("OrchestrationV2ThreadProjection", "withTurnItems");
    projection["thread"]["id"] = json!("t1");
    let items = projection["turnItems"].as_array_mut().expect("turn items");
    let template = items.last().cloned().expect("an item");
    let base = |id: &str, ordinal: u64, fields: Value| turn_item(&template, id, ordinal, fields);
    items.push(base(
        "edit-1",
        900,
        json!({"type": "file_change", "status": "completed", "fileName": "src/links.ts",
               "diffStr": "@@ -1 +1 @@\n-export const ttlDays = 30;\n+export const ttlDays = 7;\n"}),
    ));
    items.push(base(
        "ask-1",
        901,
        json!({"type": "approval_request", "status": "running", "requestId": "req-1",
               "requestKind": "command", "prompt": "pnpm test"}),
    ));
    projection["runtimeRequests"] = json!([{
        "id": "req-1", "nodeId": template["nodeId"], "providerTurnId": null,
        "nativeRequestRef": null, "kind": "command", "status": "pending",
        "responseCapability": {"type": "live", "providerSessionId": "s"},
        "createdAt": template["updatedAt"], "resolvedAt": null,
    }]);
    serde_json::from_value(projection).expect("the extended projection decodes")
}

/// Thread `t1`'s projection holding only `items`: user prompts (`Some` text) and finished
/// replies, in order.
fn conversation_projection(
    items: &[(&str, bool, &str)],
) -> t3_contracts::orchestration_v2::OrchestrationV2ThreadProjection {
    let mut projection = sample("OrchestrationV2ThreadProjection", "withTurnItems");
    projection["thread"]["id"] = json!("t1");
    let template = projection["turnItems"]
        .as_array()
        .and_then(|items| items.last().cloned())
        .expect("an item");
    let items: Vec<Value> = items
        .iter()
        .zip(1_u64..)
        .map(|(&(id, user, text), ordinal)| {
            let fields = if user {
                json!({"type": "user_message", "status": "completed", "messageId": id,
                       "createdBy": "system", "creationSource": "web",
                       "inputIntent": "queued_turn", "text": text, "attachments": []})
            } else {
                json!({"type": "assistant_message", "status": "completed", "messageId": id,
                       "text": text, "streaming": false})
            };
            turn_item(&template, id, ordinal, fields)
        })
        .collect();
    projection["turnItems"] = Value::Array(items);
    projection["runtimeRequests"] = json!([]);
    serde_json::from_value(projection).expect("the conversation decodes")
}

/// Four turns, each answered at length, so the timeline scrolls.
fn four_turns() -> t3_contracts::orchestration_v2::OrchestrationV2ThreadProjection {
    let long = "A reply that runs on for a while. ".repeat(60);
    let prompts = ["Question 0", "Question 1", "Question 2", "Question 3"];
    let ids = [("u0", "a0"), ("u1", "a1"), ("u2", "a2"), ("u3", "a3")];
    let items: Vec<(&str, bool, &str)> = ids
        .iter()
        .zip(prompts)
        .flat_map(|(&(user, reply), prompt)| [(user, true, prompt), (reply, false, long.as_str())])
        .collect();
    conversation_projection(&items)
}

#[test]
fn the_turn_minimap_marks_each_prompt_beside_the_column_and_glides_to_the_one_picked() {
    let store = store();
    store.update(|state| state.set_projection(four_turns()));
    let (mut runtime, _) = shell_over(store.clone(), (1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    let strips = (0..8)
        .filter(|mark| {
            runtime
                .presented(&format!("minimap/strip/{mark}"))
                .is_some()
        })
        .count();
    assert_eq!(strips, 4, "one strip a prompt");
    let rail = rect(&runtime, "minimap");
    let prompt = rect(&runtime, "turn/u3/bubble");
    let reply = rect(&runtime, "turn/a3");
    assert!(
        rail[0] + rail[2] <= reply[0].min(prompt[0]),
        "in the gutter, clear of the column: {rail:?} {reply:?}"
    );
    assert!(
        runtime.presented("minimap/strip/3/seen").is_some()
            && runtime.presented("minimap/strip/0/seen").is_none(),
        "the turn in view draws brighter"
    );
    let (x, y) = (rail[0] + rail[2] / 2.0, rail[1] + 0.5);
    runtime.pointer_move(x, y);
    settle(&mut runtime);
    assert!(
        runtime.presented("minimap/preview").is_some()
            && texts(&runtime).contains(&"Question 0".to_owned()),
        "hovering the top strip previews the first prompt"
    );
    let first = rect(&runtime, "minimap/strip/0");
    let other = rect(&runtime, "minimap/strip/3");
    assert!(first[2] > other[2], "the strip under the pointer swells");
    runtime.pointer_down(x, y);
    runtime.pointer_up(x, y);
    settle(&mut runtime);
    assert!(
        runtime.presented("minimap/strip/0/seen").is_some(),
        "the picked turn glides into view"
    );
    let top = rect(&runtime, "turn/u0");
    let timeline = rect(&runtime, "timeline");
    assert!(
        (top[1] - (timeline[1] + 24.0)).abs() < 2.0,
        "24 points under the timeline's top: {top:?} {timeline:?}"
    );

    let (mut narrow, _) = shell_over(store, (900.0, 900.0));
    narrow.click("thread/t1");
    settle(&mut narrow);
    assert!(
        narrow.presented("minimap").is_none(),
        "no rail where the column leaves no gutter"
    );
}

#[test]
fn a_thread_link_opens_its_thread_and_a_shell_block_runs_in_the_terminal() {
    let store = store();
    let config = config_with_editors(&[]);
    let environment = config.environment.environment_id.to_string();
    let reply =
        format!("Continued in t3-thread://v2/{environment}/t2.\n\n```bash\npnpm test\n```\n");
    store.update(|state| {
        state.set_config(config);
        state.set_projection(conversation_projection(&[
            ("u0", true, "Where did the login work go?"),
            ("a0", false, &reply),
        ]));
    });
    let (mut runtime, mut commands) = shell_over(store, (1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    drain(&mut commands);
    assert!(
        texts(&runtime)
            .iter()
            .any(|text| text.contains("Require login for uploads")),
        "the link reads as the thread's title"
    );

    runtime.click("code/a0/0/run");
    settle(&mut runtime);
    assert!(runtime.state.ui.terminal_open, "the drawer opens");
    let sent = drain(&mut commands);
    assert!(
        sent.contains(&UiCommand::OpenTerminal {
            thread_id: "t1".into(),
            cwd: "/w/postplan".into(),
        }) && sent.contains(&UiCommand::WriteTerminal {
            thread_id: "t1".into(),
            data: "pnpm test\r".into(),
        }),
        "{sent:?}"
    );

    runtime.click(&format!("https://app.t3.codes/threads/{environment}/t2"));
    settle(&mut runtime);
    assert_eq!(runtime.state.ui.selected_thread.as_deref(), Some("t2"));
}

#[test]
fn approving_a_request_dispatches_the_decision_and_disables_the_card_until_answered() {
    let store = store();
    store.update(|state| state.set_projection(approval_projection()));
    let (mut runtime, mut commands) = shell_over(store.clone(), (1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    drain(&mut commands);
    assert!(
        runtime.presented("approval/req-1").is_some(),
        "the card is in the timeline"
    );
    assert!(
        runtime.presented("tool/edit-1/diff").is_none(),
        "the edit starts closed"
    );
    runtime.click("tool/edit-1/row");
    settle(&mut runtime);
    assert!(
        runtime.presented("tool/edit-1/diff").is_some(),
        "a press opens the edit onto its diff"
    );
    runtime.click("approval/req-1/accept");
    runtime.frame(0.016);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::RespondRuntimeRequest {
            thread_id: "t1".into(),
            request_id: "req-1".into(),
            response: RuntimeResponse::Decision(ApprovalDecision::Accept),
        }]
    );
    settle(&mut runtime);
    assert!(
        runtime.presented("approval/req-1/accept").is_none(),
        "no second answer while the first is in flight"
    );
    store.update(|state| state.fail_response("req-1"));
    settle(&mut runtime);
    runtime.click("approval/req-1/acceptForSession");
    runtime.frame(0.016);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::RespondRuntimeRequest {
            thread_id: "t1".into(),
            request_id: "req-1".into(),
            response: RuntimeResponse::Decision(ApprovalDecision::AcceptForSession),
        }],
        "a refused answer re-enables the card"
    );
}

#[test]
fn the_palette_opens_from_the_composer_filters_and_runs_what_it_finds() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    drain(&mut commands);
    runtime.state.draft = TextEdit::new("half a thought");
    press(&mut runtime, Key::Command('k'), ctrl());
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::Palette);
    assert!(runtime.presented("palette").is_some());
    type_text(&mut runtime, "uploads");
    settle(&mut runtime);
    assert_eq!(
        runtime.state.palette_items[0].title, "Require login for uploads",
        "{:?}",
        runtime.state.palette_items
    );
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::None);
    assert_eq!(runtime.state.ui.selected_thread.as_deref(), Some("t2"));
    assert!(
        matches!(drain(&mut commands).as_slice(), [UiCommand::OpenThread { thread_id, .. }] if thread_id == "t2")
    );
    assert!(
        runtime.state.draft.text.is_empty(),
        "t2 opens on its own draft, as `draftsByThreadKey` keeps one per thread"
    );
    assert_eq!(
        runtime.state.composer_drafts["t1"].draft.text, "half a thought",
        "t1's draft waits for it"
    );

    press(&mut runtime, Key::Command('k'), ctrl());
    type_text(&mut runtime, "terminal");
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert!(
        runtime.state.ui.terminal_open,
        "an action runs from the palette"
    );
    assert!(matches!(
        drain(&mut commands).as_slice(),
        [
            UiCommand::OpenTerminal { .. },
            UiCommand::ResizeTerminal { .. }
        ]
    ));

    press(&mut runtime, Key::Command('k'), ctrl());
    press(&mut runtime, Key::Down, Mods::default());
    assert_eq!(runtime.state.palette_index, 1, "arrows move the highlight");
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::None, "Escape closes it");
    assert!(runtime.presented("palette").is_none());
}

#[test]
fn settings_save_each_change_at_once_and_validate_the_worktrees_folder() {
    let store = store();
    store.update(|state| state.set_settings(ServerSettings::default()));
    let (mut runtime, mut commands) = shell_over(store.clone(), (1440.0, 900.0));
    press(&mut runtime, Key::Command(','), ctrl());
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::Settings);
    assert!(
        runtime.state.settings_draft.is_some(),
        "the form starts from the server's settings"
    );
    assert_eq!(drain(&mut commands), [UiCommand::LoadSettings]);
    assert!(
        runtime.presented("settings/save").is_none(),
        "no Save button: every change saves"
    );

    runtime.click("settings/nav/chat");
    settle(&mut runtime);
    runtime.click("settings/default-permissions");
    settle(&mut runtime);
    assert!(
        runtime
            .presented("settings/default-permissions/menu")
            .is_some(),
        "the dropdown opens under its trigger"
    );
    runtime.click("settings/default-permissions/approval-required");
    settle(&mut runtime);
    assert!(
        runtime
            .presented("settings/default-permissions/menu")
            .is_none()
    );
    let UiCommand::SaveSettings { patch, .. } = one(&mut commands) else {
        panic!("a save");
    };
    assert_eq!(
        Value::Object(patch),
        json!({"defaultRuntimeMode": "approval-required"})
    );
    store.update(|state| {
        state.set_settings(ServerSettings {
            default_runtime_mode: "approval-required".into(),
            ..ServerSettings::default()
        });
        state.set_settings_save(SettingsSave::Saved);
    });
    runtime.click("settings/keep-awake-while-agents-work");
    settle(&mut runtime);
    let UiCommand::SaveSettings { patch, .. } = one(&mut commands) else {
        panic!("a save");
    };
    assert_eq!(
        Value::Object(patch),
        json!({"keepAwakeWhileAgentsWork": false}),
        "only what changed is sent"
    );
    store.update(|state| {
        state.set_settings(ServerSettings {
            default_runtime_mode: "approval-required".into(),
            keep_awake_while_agents_work: false,
            ..ServerSettings::default()
        });
    });

    runtime.click("settings/nav/worktrees");
    settle(&mut runtime);
    runtime.state.settings_directory = TextEdit::new("relative/worktrees");
    runtime.update(|app, _| app.commit_worktrees_directory());
    settle(&mut runtime);
    assert!(runtime.presented("settings/worktrees-error").is_some());
    assert!(
        drain(&mut commands).is_empty(),
        "an invalid path is never sent"
    );
    runtime.state.settings_directory = TextEdit::new("/srv/worktrees");
    runtime.update(|app, _| app.commit_worktrees_directory());
    settle(&mut runtime);
    assert!(runtime.presented("settings/worktrees-error").is_none());
    let UiCommand::SaveSettings { patch, .. } = one(&mut commands) else {
        panic!("a save");
    };
    assert_eq!(
        Value::Object(patch),
        json!({"worktreesDirectory": "/srv/worktrees"})
    );

    runtime.click("settings/nav/appearance");
    settle(&mut runtime);
    runtime.click("settings/theme/Light");
    settle(&mut runtime);
    assert_eq!(runtime.state.theme, t3_ui_rune::app::ThemeChoice::Light);
}

/// A light window over `home`'s device settings with the settings dialog open on General.
fn settings_window(home: &std::path::Path) -> (Runtime<App>, mpsc::UnboundedReceiver<UiCommand>) {
    let (commands, mut received) = mpsc::unbounded_channel();
    let link = Link {
        commands,
        waker: std::sync::Arc::default(),
        favicons: None,
        attachment_images: None,
    };
    let state_home = home.to_owned();
    let mut runtime = t3_ui_rune::app()
        .init(move || App::new(store(), Some(link), NOW).with_appearance_home(state_home))
        .headless_runtime((1280.0, 800.0), Env::new(false, 2.0));
    settle(&mut runtime);
    press(&mut runtime, Key::Command(','), ctrl());
    settle(&mut runtime);
    drain(&mut received);
    (runtime, received)
}

fn reveal_and_click(runtime: &mut Runtime<App>, key: &'static str) {
    runtime.update(move |_, tx| tx.scroll_into_view(key));
    settle(runtime);
    runtime.click(key);
    settle(runtime);
}

#[test]
fn settings_general_saves_on_this_device_and_restores_its_defaults() {
    use t3_ui_rune::view::settings::state::Scope;
    let home = tempfile::tempdir().expect("a home");
    let (mut runtime, mut received) = settings_window(home.path());
    let [x, y, width, height] = rect(&runtime, "settings");
    assert_eq!(
        (width, height),
        (1200.0, 720.0),
        "AppRouteModal: min(1280, w - 80) x min(960, h - 80)"
    );
    assert!(
        (x + width / 2.0 - 640.0).abs() < 0.5 && (y + height / 2.0 - 400.0).abs() < 0.5,
        "centred: {x}, {y}"
    );
    for key in [
        "settings/nav/general",
        "settings/nav/archived",
        "settings/breadcrumb/current",
        "settings/thread-notifications",
        "settings/navigation-entries",
        "settings/project-grouping",
        "settings/project-order",
        "settings/working-shelf",
        "settings/unpin-confirmation",
        "settings/archive-confirmation",
        "settings/delete-confirmation",
        "settings/terminal-close-confirmation",
    ] {
        assert!(runtime.presented(key).is_some(), "General shows {key}");
    }
    reveal_and_click(&mut runtime, "settings/delete-confirmation");
    let state = &runtime.state;
    assert!(!state.setting_on("confirmThreadDelete", Scope::Device, true));
    assert!(
        drain(&mut received).is_empty(),
        "a device setting stays here"
    );
    let saved = || -> Value {
        serde_json::from_slice(
            &std::fs::read(home.path().join("device-settings.json")).expect("saved"),
        )
        .expect("JSON")
    };
    assert_eq!(saved(), json!({"confirmThreadDelete": false}));
    runtime.click("settings/restore-defaults");
    settle(&mut runtime);
    assert!(!runtime.state.device_settings_changed());
    assert_eq!(saved(), json!({}));
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::None, "Escape closes it");
}

#[test]
fn settings_dropdowns_open_under_their_trigger_and_save_what_is_picked() {
    use t3_ui_rune::view::settings::state::Scope;
    let home = tempfile::tempdir().expect("a home");
    let (mut runtime, _received) = settings_window(home.path());
    reveal_and_click(&mut runtime, "settings/thread-notifications");
    let [_, trigger_y, _, trigger_h] = rect(&runtime, "settings/thread-notifications");
    let [_, menu_y, _, _] = rect(&runtime, "settings/thread-notifications/menu");
    assert!(
        menu_y >= trigger_y + trigger_h,
        "the menu opens under its trigger"
    );
    runtime.click("settings/thread-notifications/sound");
    settle(&mut runtime);
    let mode = runtime
        .state
        .setting("notificationMode", Scope::Device, &json!("off"));
    assert_eq!(mode, json!("sound"));
    reveal_and_click(&mut runtime, "settings/navigation-entries");
    runtime.click("settings/navigation-entries/usage");
    settle(&mut runtime);
    assert!(
        runtime
            .presented("settings/navigation-entries/menu")
            .is_some(),
        "the checkbox menu stays open"
    );
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert!(
        runtime
            .presented("settings/navigation-entries/menu")
            .is_none()
    );
    assert_eq!(
        runtime.state.overlay,
        Overlay::Settings,
        "Escape closes the menu first"
    );
}

#[test]
fn settings_search_finds_a_setting_and_opens_its_page() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    press(&mut runtime, Key::Command(','), ctrl());
    settle(&mut runtime);
    drain(&mut commands);
    assert!(runtime.presented("settings/nav/scheduled-tasks").is_some());
    press(&mut runtime, Key::Text("/".into()), Mods::default());
    settle(&mut runtime);
    type_text(&mut runtime, "branch nam");
    settle(&mut runtime);
    assert!(
        runtime
            .presented("settings/result/worktree-branch-naming")
            .is_some(),
        "the setting is found by its title"
    );
    assert!(
        runtime.presented("settings/nav/general").is_none(),
        "results replace the sections"
    );
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert_eq!(
        runtime.state.settings_ui.section,
        t3_ui_rune::view::settings::SettingsSection::Worktrees
    );
    assert!(runtime.state.settings_ui.search.text.is_empty());
    for section in t3_ui_rune::view::settings::SettingsSection::ALL {
        let key = format!("settings/nav/{}", section.slug());
        if !t3_ui_rune::view::settings::shown(&runtime.state, section) {
            assert!(runtime.presented(&key).is_none(), "{key} stays hidden");
            continue;
        }
        let reveal = key.clone();
        runtime.update(move |_, tx| tx.scroll_into_view(reveal));
        settle(&mut runtime);
        runtime.click(&key);
        settle(&mut runtime);
        assert_eq!(runtime.state.settings_ui.section, section);
        assert!(
            runtime.presented("settings/page").is_some(),
            "case {} draws its page",
            section.slug()
        );
    }
}

#[test]
fn new_thread_and_add_project_dispatch_from_the_sidebar() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    let model = runtime.state.vm.composer.model.clone().expect("t1's model");
    drain(&mut commands);
    runtime.click("sidebar/new-thread");
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::NewThread);
    assert!(
        runtime.presented("new-thread/picker").is_some(),
        "New thread asks which project first"
    );
    assert!(
        drain(&mut commands).is_empty(),
        "nothing starts before a pick"
    );
    runtime.click("new-thread/project/p1");
    settle(&mut runtime);
    let UiCommand::CreateThread {
        thread_id,
        project_id,
        model: started,
        runtime_mode,
    } = one(&mut commands)
    else {
        panic!("thread.create");
    };
    assert_eq!(
        (project_id.as_str(), started, runtime_mode),
        ("p1", model, RuntimeMode::FullAccess)
    );
    assert_eq!(
        runtime.state.ui.selected_thread.as_deref(),
        Some(thread_id.as_str())
    );
    assert!(
        runtime.presented("timeline/none").is_some(),
        "Creating thread… until it arrives"
    );

    runtime.click("sidebar/add-project");
    settle(&mut runtime);
    assert!(runtime.presented("add-project").is_some());
    runtime.state.project_path = TextEdit::new("code/harbor");
    runtime.click("add-project/submit");
    settle(&mut runtime);
    assert!(
        runtime.presented("add-project/error").is_some(),
        "a relative path is refused"
    );
    runtime.state.project_path = TextEdit::new("/srv/code/harbor-api/");
    runtime.click("add-project/submit");
    settle(&mut runtime);
    let UiCommand::AddProject {
        title,
        workspace_root,
        ..
    } = one(&mut commands)
    else {
        panic!("project.create");
    };
    assert_eq!(
        (title.as_str(), workspace_root.as_str()),
        ("harbor-api", "/srv/code/harbor-api")
    );
    assert_eq!(runtime.state.overlay, Overlay::None);

    runtime.click("sidebar/add-project");
    settle(&mut runtime);
    assert_eq!(
        runtime.state.project_path.text, "/srv/code/harbor-api/",
        "the path survives until the project arrives, to retry a refusal"
    );
    for bad in ["1:not-a-drive", "/srv/a\u{0}b"] {
        runtime.state.project_path = TextEdit::new(bad);
        runtime.click("add-project/submit");
        settle(&mut runtime);
        assert!(runtime.presented("add-project/error").is_some(), "{bad:?}");
    }
    assert!(drain(&mut commands).is_empty());
    for (typed, root, named) in [
        ("/", "/", "/"),
        ("\\\\host\\share\\", "\\\\host\\share", "share"),
    ] {
        runtime.update(|app, _| app.open_overlay(Overlay::AddProject));
        settle(&mut runtime);
        runtime.state.project_path = TextEdit::new(typed);
        runtime.click("add-project/submit");
        settle(&mut runtime);
        let UiCommand::AddProject {
            title,
            workspace_root,
            ..
        } = one(&mut commands)
        else {
            panic!("project.create");
        };
        assert_eq!((title.as_str(), workspace_root.as_str()), (named, root));
    }
}

#[test]
fn a_refused_thread_create_puts_the_previous_thread_back() {
    let store = store();
    let (mut runtime, mut commands) = shell_over(store.clone(), (1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    drain(&mut commands);
    runtime.click("sidebar/new-thread");
    settle(&mut runtime);
    runtime.click("new-thread/project/p1");
    settle(&mut runtime);
    let UiCommand::CreateThread {
        thread_id, model, ..
    } = one(&mut commands)
    else {
        panic!("thread.create");
    };
    assert!(!model.model.is_empty());
    assert!(runtime.presented("timeline/none").is_some());
    store.update(|state| state.fail_thread_create(&thread_id));
    settle(&mut runtime);
    assert_eq!(runtime.state.ui.selected_thread.as_deref(), Some("t1"));
    assert!(
        runtime.presented("timeline/none").is_none(),
        "no stuck placeholder"
    );
}

#[test]
fn an_archived_thread_opens_its_conversation() {
    let store = store();
    let mut archived = thread("a1", "Retired share links", "idle");
    archived["archivedAt"] = json!("2026-12-06T10:00:00.000Z");
    store.update(|state| {
        state.set_archived(&t3_client_runtime::wire::ArchivedShellSnapshot {
            schema_version: 1,
            snapshot_sequence: 4,
            projects: Vec::new(),
            threads: vec![serde_json::from_value(archived).expect("a thread shell")],
        });
    });
    let (mut runtime, mut commands) = shell_over(store, (1440.0, 900.0));
    assert!(
        runtime.presented("sidebar/archived").is_none(),
        "the sidebar has no Archived shelf: the archive lives in Settings"
    );
    runtime.click("sidebar/settings");
    settle(&mut runtime);
    reveal_and_click(&mut runtime, "settings/nav/archived");
    drain(&mut commands);
    assert!(
        runtime.presented("settings/show-archived").is_none(),
        "no shelf to show it in"
    );
    runtime.click("settings/archived/a1/unarchive");
    runtime.frame(0.016);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::ArchiveThread {
            thread_id: "a1".into(),
            archived: false,
        }],
        "Unarchive is the way back to the sidebar"
    );
    runtime.click("settings/archived/a1/open");
    settle(&mut runtime);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::OpenThread {
            thread_id: "a1".into(),
            cwd: Some("/w/postplan".into()),
        }]
    );
    let conversation = runtime
        .state
        .vm
        .conversation
        .as_ref()
        .expect("its conversation");
    assert_eq!(conversation.title, "Retired share links");
    assert!(
        runtime.presented("timeline/none").is_none(),
        "not Creating thread…"
    );
}

#[test]
fn offline_archive_and_settings_offer_a_retry_and_keep_the_theme() {
    let store = store_with(ConnectionStatus::Offline("connection refused".into()));
    let (mut runtime, mut commands) = shell_over(store.clone(), (1440.0, 900.0));
    // The way to the archive while offline: Settings → Archive offers the retry.
    runtime.state.ui.archived_open = true;
    press(&mut runtime, Key::Command(','), ctrl());
    settle(&mut runtime);
    reveal_and_click(&mut runtime, "settings/nav/archived");
    drain(&mut commands);
    runtime.click("settings/retry");
    runtime.frame(0.016);
    assert_eq!(drain(&mut commands), [UiCommand::Reconnect]);
    reveal_and_click(&mut runtime, "settings/nav/general");
    assert!(
        runtime.presented("settings/thread-notifications").is_some(),
        "General is kept on this device"
    );
    runtime.click("settings/nav/appearance");
    settle(&mut runtime);
    assert!(
        runtime.presented("settings/theme").is_some(),
        "the theme is local"
    );
    runtime.click("settings/nav/providers");
    settle(&mut runtime);
    drain(&mut commands);
    runtime.click("settings/retry");
    runtime.frame(0.016);
    assert_eq!(drain(&mut commands), [UiCommand::Reconnect]);

    store.update(|state| state.set_connection(ConnectionStatus::Live));
    settle(&mut runtime);
    let sent = drain(&mut commands);
    assert!(sent.contains(&UiCommand::LoadArchived), "{sent:?}");
    assert!(sent.contains(&UiCommand::LoadSettings), "{sent:?}");
    assert!(
        runtime.presented("settings/pending").is_some(),
        "loading once live"
    );
}

#[test]
fn the_sidebar_buttons_sit_beside_search_not_inside_it() {
    let (runtime, _) = shell((1440.0, 900.0));
    let search = rect(&runtime, "sidebar/search");
    for key in ["sidebar/add-project", "sidebar/new-thread"] {
        let button = rect(&runtime, key);
        assert!(button[0] >= search[0] + search[2], "{key} is a sibling");
    }
}

/// The golden `ServerConfig` whose server can open `editors`.
fn config_with_editors(editors: &[&str]) -> t3_contracts::server::ServerConfig {
    let golden = t3_parity_harness::load_golden_json("contracts/auth_server.json");
    let mut config = golden["schemas"]["ServerConfig"]["samples"]
        .as_array()
        .and_then(|samples| samples.iter().find(|sample| sample["name"] == "minimal"))
        .map(|sample| sample["output"].clone())
        .expect("a server config sample");
    config["availableEditors"] = json!(editors);
    serde_json::from_value(config).expect("a server config")
}

/// A window on thread `t1`, whose details card a 1440-point window opens inline at once
/// (`DEFAULT_THREAD_PANEL_VISIBILITY`), over a store whose server can open Zed and VS Code; the
/// commands the open sent are drained.
fn details_card_shell() -> (
    Runtime<App>,
    mpsc::UnboundedReceiver<UiCommand>,
    StoreHandle,
) {
    let store = store();
    store.update(|state| state.set_config(config_with_editors(&["zed", "vscode"])));
    let (mut runtime, mut commands) = shell_over(store.clone(), (1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    assert!(
        runtime.presented("thread-details/inline").is_some(),
        "the card starts open without a press"
    );
    drain(&mut commands);
    (runtime, commands, store)
}

#[test]
fn the_details_card_toggles_from_the_topbar_and_the_keyboard() {
    let (mut runtime, _commands, store) = details_card_shell();
    let card = rect(&runtime, "thread-details");
    assert_eq!(
        (card[0] + card[2], card[2]),
        (1440.0 - 12.0, 280.0),
        "a floating 280pt card 12 points inside the canvas"
    );
    assert!(runtime.presented("thread-details/inline").is_some());
    let status: VcsStatusSummary = serde_json::from_value(json!({
        "isRepo": true, "refName": "t3/share-links", "hasWorkingTreeChanges": true,
        "hasPrimaryRemote": true, "hasUpstream": true, "isDefaultRef": false,
        "workingTree": {"files": [{"path": "src/links.ts", "insertions": 1, "deletions": 1}],
                        "insertions": 1, "deletions": 1},
        "branchChanges": { "baseRef": "origin/main", "insertions": 4, "deletions": 0 },
        "aheadCount": 0, "behindCount": 0, "pr": null,
        "sourceControlProvider": { "kind": "github", "name": "GitHub", "baseUrl": "" }
    }))
    .expect("status");
    store.update(|state| state.set_vcs_status("/w/postplan", status));
    settle(&mut runtime);
    let details = runtime
        .state
        .vm
        .inspector
        .as_ref()
        .expect("the card's model");
    assert_eq!(details.quick_action.label, "Commit, push & PR");
    assert_eq!(
        (details.changes.insertions, details.changes.base_label()),
        (4, "vs origin/main".to_owned())
    );

    let mod_shift = Mods {
        shift: true,
        ..ctrl()
    };
    press(&mut runtime, Key::Command('b'), mod_shift);
    settle(&mut runtime);
    assert!(
        runtime.presented("thread-details").is_none(),
        "Mod+Shift+B closes the card"
    );
    press(&mut runtime, Key::Command('i'), ctrl());
    settle(&mut runtime);
    assert!(
        runtime.presented("thread-details").is_some(),
        "Mod+I opens it"
    );
    runtime.click("header/details");
    settle(&mut runtime);
    assert!(runtime.presented("thread-details").is_none());

    runtime.click("thread/t2");
    settle(&mut runtime);
    assert!(
        runtime.presented("thread-details/inline").is_some(),
        "another thread keeps the default: open"
    );
    runtime.click("thread/t1");
    settle(&mut runtime);
    assert!(
        runtime.presented("thread-details").is_none(),
        "the thread it was closed on remembers"
    );
}

#[test]
fn the_details_card_opens_the_checkout_in_the_chosen_editor() {
    let (mut runtime, mut commands, _store) = details_card_shell();
    runtime.click("thread-details/open-in/open");
    runtime.frame(0.016);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::OpenInEditor {
            cwd: "/w/postplan".into(),
            editor: "vscode".into(),
            position: None,
        }],
        "the first available editor in EDITORS order"
    );
    runtime.click("thread-details/open-in/menu");
    settle(&mut runtime);
    runtime.click("thread-details/menu/editor/zed");
    settle(&mut runtime);
    assert!(
        runtime.presented("thread-details/menu").is_none() && drain(&mut commands).is_empty(),
        "picking an editor only makes it the default"
    );
    runtime.click("thread-details/open-in/open");
    runtime.frame(0.016);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::OpenInEditor {
            cwd: "/w/postplan".into(),
            editor: "zed".into(),
            position: None,
        }]
    );

    runtime.click("thread-details/branch/select");
    runtime.frame(0.016);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::LoadGit {
            cwd: "/w/postplan".into()
        }],
        "the branch menu reads the branches"
    );
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert!(runtime.presented("thread-details/menu").is_none());
}

#[test]
fn the_terminal_takes_keys_clears_resizes_and_streams_without_re_deriving() {
    let store = store();
    let (mut runtime, mut commands) = shell_over(store.clone(), (1280.0, 720.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    drain(&mut commands);
    runtime.click("header/terminal");
    settle(&mut runtime);
    let sent = drain(&mut commands);
    assert!(
        matches!(sent.first(), Some(UiCommand::OpenTerminal { .. })),
        "{sent:?}"
    );
    assert!(
        sent.iter().any(|command| matches!(command, UiCommand::ResizeTerminal { thread_id, cols, rows } if thread_id == "t1" && *cols > 100 && *rows > 5)),
        "the drawer fits the shell to itself: {sent:?}"
    );
    store.update(|state| {
        state.apply_terminal_event(
            "t1",
            "drawer",
            TerminalStreamEvent::Snapshot(
                serde_json::from_value(json!({"threadId": "t1", "terminalId": "drawer",
                    "cwd": "/w/postplan", "status": "running", "pid": 1, "history": "$ ",
                    "exitCode": null, "label": "zsh"}))
                .unwrap(),
            ),
        );
    });
    settle(&mut runtime);
    let view_revision = runtime.state.seen_view_revision;
    store.update(|state| {
        state.apply_terminal_event(
            "t1",
            "drawer",
            TerminalStreamEvent::Output("\u{1b}[1;32mok\u{1b}[0m\r\n$ ".into()),
        );
    });
    runtime.frame(0.016);
    assert_eq!(
        runtime.state.seen_view_revision, view_revision,
        "PTY output skips the full derive"
    );
    let lines = &runtime
        .state
        .vm
        .terminal
        .as_ref()
        .expect("the drawer")
        .lines;
    assert_eq!(lines[0].text(), "$ ok", "output continues the prompt line");
    assert!(lines[0].runs[1].style.bold);
    assert_eq!(lines[1].text(), "$ ");
    runtime.click("terminal/scroll");
    type_text(&mut runtime, "ls");
    press(&mut runtime, Key::Enter, Mods::default());
    press(&mut runtime, Key::Command('c'), ctrl());
    let typed: Vec<String> = drain(&mut commands)
        .into_iter()
        .filter_map(|command| match command {
            UiCommand::WriteTerminal { data, .. } => Some(data),
            _ => None,
        })
        .collect();
    assert_eq!(typed, ["l", "s", "\r", "\u{3}"]);
    runtime.click("terminal/clear");
    runtime.frame(0.016);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::ClearTerminal {
            thread_id: "t1".into()
        }]
    );
}

#[test]
fn a_focused_shell_keeps_its_control_keys_and_sizes_stay_bounded() {
    let store = store();
    let (mut runtime, mut commands) = shell_over(store.clone(), (1280.0, 720.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    runtime.click("header/terminal");
    settle(&mut runtime);
    store.update(|state| {
        state.apply_terminal_event(
            "t1",
            "drawer",
            TerminalStreamEvent::Snapshot(
                serde_json::from_value(json!({"threadId": "t1", "terminalId": "drawer",
                    "cwd": "/w/postplan", "status": "running", "pid": 1, "history": "$ ",
                    "exitCode": null, "label": "zsh"}))
                .unwrap(),
            ),
        );
    });
    settle(&mut runtime);
    runtime.click("terminal/scroll");
    runtime.frame(0.016);
    drain(&mut commands);
    let details = runtime.state.ui.inspector_open;
    for letter in ['k', 'j', 'i'] {
        press(&mut runtime, Key::Command(letter), ctrl());
    }
    assert_eq!(runtime.state.overlay, Overlay::None);
    assert!(runtime.state.ui.terminal_open && runtime.state.ui.inspector_open == details);
    let typed: Vec<String> = drain(&mut commands)
        .into_iter()
        .filter_map(|command| match command {
            UiCommand::WriteTerminal { data, .. } => Some(data),
            _ => None,
        })
        .collect();
    assert_eq!(
        typed,
        ["\u{b}", "\u{a}", "\u{9}"],
        "plain Ctrl+K/J/I reach the focused shell"
    );
    press(
        &mut runtime,
        Key::Command('k'),
        Mods {
            shift: true,
            ..ctrl()
        },
    );
    assert_eq!(
        runtime.state.overlay,
        Overlay::Palette,
        "Ctrl+Shift+K still opens the palette"
    );
    press(&mut runtime, Key::Escape, Mods::default());
    runtime.update(|app, _| app.terminal_resized([0.0, 0.0, 1.0e6, 1.0e6]));
    runtime.update(|app, _| app.terminal_resized([0.0, 0.0, 0.0, 0.0]));
    let sizes: Vec<(u16, u16)> = drain(&mut commands)
        .into_iter()
        .filter_map(|command| match command {
            UiCommand::ResizeTerminal { cols, rows, .. } => Some((cols, rows)),
            _ => None,
        })
        .collect();
    assert_eq!(
        sizes,
        [(1000, 500), (2, 2)],
        "sizes stay inside t3-pty's bounds"
    );
}

#[test]
fn reconnect_runs_from_the_offline_pill() {
    for status in [
        ConnectionStatus::Offline("connection refused".into()),
        ConnectionStatus::Reconnecting {
            attempt: 2,
            reason: "closed".into(),
        },
    ] {
        let (mut runtime, mut commands) = shell_over(store_with(status), (1440.0, 900.0));
        runtime.click("connection/reconnect");
        runtime.frame(0.016);
        assert_eq!(drain(&mut commands), [UiCommand::Reconnect]);
    }
    let (runtime, _) = shell_over(store_with(ConnectionStatus::Connecting), (1440.0, 900.0));
    assert!(
        runtime.presented("connection/reconnect").is_none(),
        "nothing to retry while connecting"
    );
}

#[test]
fn the_composer_switches_runtime_mode_and_sends_with_the_picked_model() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    drain(&mut commands);
    runtime.click("composer/mode");
    settle(&mut runtime);
    assert!(runtime.presented("mode-menu").is_some());
    let current = runtime.state.vm.composer.runtime_mode;
    let other = RuntimeMode::ALL
        .into_iter()
        .find(|mode| *mode != current)
        .expect("another mode");
    runtime.click(&format!("mode/{}", other.as_str()));
    settle(&mut runtime);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::SetRuntimeMode {
            thread_id: "t1".into(),
            mode: other,
        }]
    );
    assert!(runtime.presented("mode-menu").is_none());
    let picked = ModelSelection {
        instance_id: "claude".into(),
        model: "haiku".into(),
        options: None,
    };
    runtime.update(|app, _| app.pick_model(picked.clone()));
    settle(&mut runtime);
    assert_eq!(runtime.state.vm.composer.model.as_ref(), Some(&picked));
    runtime.state.draft = TextEdit::new("Use the fast model");
    runtime.click("composer/send");
    runtime.frame(0.016);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::Send {
            thread_id: "t1".into(),
            text: "Use the fast model".into(),
            model: Some(picked),
            images: Vec::new(),
            responses: Vec::new(),
            mode: DispatchMode::Auto,
        }]
    );
    assert!(
        runtime
            .state
            .vm
            .composer
            .model
            .as_ref()
            .is_some_and(|model| model.model != "haiku"),
        "the pick applies once"
    );
}

fn vcs(store: &StoreHandle, cwd: &str) {
    let status: VcsStatusSummary = serde_json::from_value(json!({
        "isRepo": true, "refName": "t3/share-links", "hasWorkingTreeChanges": true,
        "workingTree": { "files": [{ "path": "src/links.ts", "insertions": 3, "deletions": 1 }],
                         "insertions": 3, "deletions": 1 },
        "aheadCount": 1, "behindCount": 0,
    }))
    .expect("a status");
    let refs: t3_client_runtime::wire::VcsRefList = serde_json::from_value(json!({
        "isRepo": true,
        "refs": [
            { "name": "main", "current": false },
            { "name": "t3/share-links", "current": true, "upstreamRef": "origin/t3/share-links" },
            { "name": "origin/main", "isRemote": true, "current": false },
        ],
    }))
    .expect("refs");
    store.update(|state| {
        state.set_vcs_status(cwd, status);
        state.set_vcs_refs(cwd, refs);
    });
}

#[test]
fn the_git_panel_opens_from_its_shortcut_topbar_and_palette_and_runs_live_vcs_commands() {
    let store = store();
    vcs(&store, "/w/postplan");
    let (mut runtime, mut commands) = shell_over(store.clone(), (1280.0, 820.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    drain(&mut commands);

    let shift_ctrl = Mods {
        shift: true,
        ..ctrl()
    };
    press(&mut runtime, Key::Command('g'), shift_ctrl);
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, Some(Panel::Git));
    assert!(
        matches!(one(&mut commands), UiCommand::LoadGit { cwd } if cwd == "/w/postplan"),
        "the panel loads the thread's checkout"
    );
    assert!(runtime.presented("panel").is_some());
    assert!(
        runtime.presented("composer").is_none(),
        "the panel takes the thread's place"
    );
    let repo = runtime.state.git.repo.clone().expect("the live status");
    assert_eq!(repo.upstream.as_deref(), Some("origin/t3/share-links"));
    assert_eq!(repo.unstaged.len(), 1);
    assert!(
        repo.branches.iter().any(|branch| branch.remote),
        "remote branches list too"
    );
    assert!(
        runtime.presented("git/push").is_none(),
        "no push the server can't run"
    );
    assert!(
        runtime.presented("git/composer").is_none(),
        "no commit the server can't run"
    );
    assert!(runtime.presented("git/read-only").is_some());

    runtime.click("git/branch/main");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::Git {
            cwd: "/w/postplan".into(),
            op: GitOp::Checkout("main".into())
        }
    );
    store.update(|state| {
        state.push_vcs_outcome(VcsOutcome {
            cwd: "/w/postplan".into(),
            result: Err("error: Your local changes would be overwritten by checkout".into()),
        });
    });
    settle(&mut runtime);
    assert!(
        runtime.presented("git/error").is_some(),
        "a refused checkout says why"
    );
    assert!(runtime.state.git.busy.is_none());
    runtime.click("git/fetch");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::Git {
            cwd: "/w/postplan".into(),
            op: GitOp::Fetch
        }
    );

    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, None, "Escape goes back to the thread");
    assert!(runtime.presented("composer").is_some());
    runtime.click("header/git");
    settle(&mut runtime);
    assert_eq!(
        (runtime.state.panel, runtime.state.right_panel.open),
        (None, true),
        "the topbar's third control opens the right split pane beside the chat, not this page"
    );
    runtime.click("header/git");
    settle(&mut runtime);
    press(&mut runtime, Key::Command('k'), ctrl());
    type_text(&mut runtime, "git");
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, Some(Panel::Git), "and the palette");
}

fn linear_server() -> t3_ui_rune::view::mcp_panel::McpServer {
    t3_ui_rune::view::mcp_panel::McpServer {
        id: "linear".into(),
        name: "linear".into(),
        transport: t3_ui_rune::view::mcp_panel::Transport::Http,
        endpoint: "https://mcp.linear.app/mcp".into(),
        project_override: false,
        health: t3_ui_rune::view::mcp_panel::Health::Connected,
        tools: Vec::new(),
    }
}

fn terminal_toggle_binding() -> t3_ui_rune::view::keybindings_panel::Keybinding {
    t3_ui_rune::view::keybindings_panel::Keybinding {
        command: "terminal.toggle".into(),
        title: "Terminal toggle".into(),
        category: t3_ui_rune::view::keybindings_panel::Category::Terminal,
        keys: vec!["Ctrl".into(), "J".into()],
        default_keys: vec!["Ctrl".into(), "J".into()],
        when: None,
    }
}

/// Settings → Environments lists this computer; Pair a server opens the pairing panel.
fn environments_open_from_settings(
    runtime: &mut Runtime<App>,
    commands: &mut mpsc::UnboundedReceiver<UiCommand>,
) {
    runtime.click("sidebar/settings");
    settle(runtime);
    drain(commands);
    runtime.click("settings/nav/connections");
    settle(runtime);
    assert_eq!(
        one(commands),
        UiCommand::DiscoverLive,
        "a server without links is not asked for them"
    );
    assert!(
        runtime
            .presented("settings/env/map/node/env:local")
            .is_some(),
        "the map opens first, this computer on it"
    );
    runtime.click("settings/env/view/list");
    settle(runtime);
    assert!(runtime.presented("settings/env/local").is_some());
    runtime.click("settings/pair");
    settle(runtime);
    assert_eq!(
        (runtime.state.overlay, runtime.state.panel),
        (Overlay::None, Some(Panel::Environments))
    );
    assert_eq!(one(commands), UiCommand::DiscoverLive);
    assert!(
        runtime.presented("env/local").is_some(),
        "this computer is listed"
    );
}

#[test]
fn mcp_keybindings_and_environments_open_from_the_sidebar_settings_and_palette() {
    let (mut runtime, mut commands) = shell((1280.0, 820.0));
    settle(&mut runtime);
    drain(&mut commands);

    press(&mut runtime, Key::Command('k'), ctrl());
    type_text(&mut runtime, "MCP");
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, Some(Panel::Mcp));
    assert_eq!(one(&mut commands), UiCommand::LoadMcp);
    runtime.state.mcp.servers = vec![linear_server()];
    settle(&mut runtime);
    runtime.click("mcp/server/linear/enabled");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::SetMcpEnabled {
            name: "linear".into(),
            enabled: false
        },
        "turning a server off saves it on the server"
    );

    assert!(
        runtime.presented("sidebar/keybindings").is_none()
            && runtime.presented("sidebar/mcp").is_none(),
        "MCP and Keybindings live in Settings and the palette, not the sidebar footer"
    );
    press(&mut runtime, Key::Command('k'), ctrl());
    type_text(&mut runtime, "Keyboard shortcuts");
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, Some(Panel::Keybindings));
    runtime.state.keys.bindings = vec![terminal_toggle_binding()];
    // `sync_keybindings` fills the rows behind the panel's bindings, index for index.
    runtime.state.key_rows = vec![KeybindingRow {
        command: "terminal.toggle".into(),
        keys: vec!["mod".into(), "j".into()],
        default_keys: vec!["mod".into(), "j".into()],
        when: None,
    }];
    settle(&mut runtime);
    runtime.click("keys/row/0/terminal.toggle/edit");
    settle(&mut runtime);
    assert!(runtime.state.keys.recording.is_some(), "recording starts");
    let mac = runtime.state.mac;
    press(
        &mut runtime,
        Key::Command('y'),
        Mods {
            shift: true,
            ..primary(mac)
        },
    );
    settle(&mut runtime);
    let chord: &[&str] = if mac {
        &["⌘", "⇧", "Y"]
    } else {
        &["Ctrl", "Shift", "Y"]
    };
    assert_eq!(
        runtime
            .state
            .keys
            .recording
            .as_ref()
            .map(|r| r.captured.clone()),
        Some(chord.iter().map(|&cap| cap.to_owned()).collect()),
        "the chord is captured, not run"
    );
    assert_eq!(runtime.state.panel, Some(Panel::Keybindings));
    runtime.click("keys/recording/save");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::SaveKeybinding {
            command: "terminal.toggle".into(),
            key: "mod+shift+y".into(),
            when: None,
            replace: Some("mod+j".into()),
        },
        "the edited row's chord is replaced in the same write"
    );

    // A utility page's footer is Back alone; Settings is a press away once it closes.
    runtime.click("sidebar/footer/back");
    settle(&mut runtime);
    environments_open_from_settings(&mut runtime, &mut commands);
    runtime.state.environments.pairing.token =
        TextEdit::new("http://100.64.0.7:3773/pair#token=one-time");
    settle(&mut runtime);
    runtime.click("pair/connect");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::Connect(Target::Remote {
            origin: "http://100.64.0.7:3773".into(),
            bootstrap_token: "one-time".into(),
        }),
        "a pasted pairing link switches servers live"
    );
    runtime.click("header/close-panel");
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, None, "Back to the thread closes it");
}

fn centre(runtime: &Runtime<App>, key: &str) -> (f32, f32) {
    let [x, y, w, h] = rect(runtime, key);
    (x + w / 2.0, y + h / 2.0)
}

fn right_click(runtime: &mut Runtime<App>, key: &str) -> (f32, f32) {
    let (x, y) = centre(runtime, key);
    runtime.secondary_down(x, y);
    runtime.secondary_up(x, y);
    settle(runtime);
    (x, y)
}

fn menu_open(runtime: &Runtime<App>) -> bool {
    runtime.presented("thread-menu").is_some()
}

#[test]
fn the_thread_menu_opens_by_right_click_and_runs_each_action() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    let clipboard = rune::clipboard::memory();
    runtime.use_clipboard(&clipboard);
    settle(&mut runtime);

    let (x, y) = right_click(&mut runtime, "thread/t1");
    assert!(menu_open(&runtime), "a right-click opens the thread menu");
    let menu = rect(&runtime, "thread-menu");
    assert_eq!(
        (menu[0].round(), menu[1].round()),
        (x.round(), y.round()),
        "it hangs from the pointer"
    );
    assert!(drain(&mut commands).is_empty(), "opening sends nothing");
    runtime.click("thread-menu/pin");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::SetPinned {
            thread_id: "t1".into(),
            pinned: true,
        }
    );
    assert!(!menu_open(&runtime), "an item closes the menu");

    right_click(&mut runtime, "thread/t1");
    runtime.click("thread-menu/copy-thread-id");
    settle(&mut runtime);
    assert_eq!(clipboard.text().as_deref().map(String::as_str), Some("t1"));
    assert!(drain(&mut commands).is_empty(), "copying is local");

    right_click(&mut runtime, "thread/t1");
    runtime.click("thread-menu/archive");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::ArchiveThread {
            thread_id: "t1".into(),
            archived: true,
        },
        "archiving asks nothing by default"
    );

    right_click(&mut runtime, "thread/t1");
    runtime.click("thread-menu/delete");
    settle(&mut runtime);
    assert!(
        runtime.presented("thread-confirm").is_some() && drain(&mut commands).is_empty(),
        "deleting asks first by default"
    );
    runtime.click("thread-confirm/cancel");
    settle(&mut runtime);
    assert!(runtime.presented("thread-confirm").is_none());
    assert!(drain(&mut commands).is_empty(), "Cancel keeps the thread");
    right_click(&mut runtime, "thread/t1");
    runtime.click("thread-menu/delete");
    settle(&mut runtime);
    runtime.click("thread-confirm/confirm");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::DeleteThread {
            thread_id: "t1".into(),
        }
    );

    let row = rect(&runtime, "thread/t1");
    let (x, y) = (row[0] + row[2] - 12.0, row[1] + 12.0);
    runtime.secondary_down(x, y);
    runtime.secondary_up(x, y);
    settle(&mut runtime);
    let menu = rect(&runtime, "thread-menu");
    let sidebar = rect(&runtime, "sidebar")[2];
    assert!(
        menu[0] + menu[2] > sidebar + 40.0,
        "near the edge it runs over the workspace"
    );
    let over_workspace = runtime
        .element_at(sidebar + 20.0, menu[1] + 14.0)
        .expect("something is drawn there");
    assert!(
        over_workspace.path().contains("thread-menu"),
        "and paints above it: {}",
        over_workspace.path()
    );
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert!(!menu_open(&runtime), "Escape closes the menu");
}

#[test]
fn the_confirmation_settings_decide_what_asks_first() {
    let store = store();
    let mut pinned = thread("pin", "Pinned plan", "idle");
    pinned["pinnedAt"] = json!("2026-12-07T09:00:00.000Z");
    store.update(|state| {
        state.apply_shell_item(
            ShellStreamItem::decode(&json!({ "kind": "thread.updated", "sequence": 4, "location": "active", "thread": pinned }))
                .expect("an upsert"),
        );
    });
    let (mut runtime, mut commands) = shell_over(store, (1440.0, 900.0));
    settle(&mut runtime);

    right_click(&mut runtime, "thread/pin");
    runtime.click("thread-menu/unpin");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::SetPinned {
            thread_id: "pin".into(),
            pinned: false,
        },
        "unpinning asks nothing by default"
    );

    let device = &mut runtime.state.settings_ui.device;
    device.set("confirmThreadUnpin", json!(true), &json!(false));
    device.set("confirmThreadArchive", json!(true), &json!(false));
    device.set("confirmThreadDelete", json!(false), &json!(true));
    right_click(&mut runtime, "thread/pin");
    runtime.click("thread-menu/unpin");
    settle(&mut runtime);
    assert_eq!(
        runtime.presented("thread-confirm").map(|_| ()),
        Some(()),
        "Unpin confirmation on asks first"
    );
    assert!(drain(&mut commands).is_empty());
    runtime.click("thread-confirm/confirm");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::SetPinned {
            thread_id: "pin".into(),
            pinned: false,
        }
    );

    right_click(&mut runtime, "thread/t1");
    runtime.click("thread-menu/archive");
    settle(&mut runtime);
    assert!(runtime.presented("thread-confirm").is_some());
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert!(
        runtime.presented("thread-confirm").is_none() && drain(&mut commands).is_empty(),
        "Escape cancels the confirmation"
    );

    right_click(&mut runtime, "thread/t1");
    runtime.click("thread-menu/delete");
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::DeleteThread {
            thread_id: "t1".into(),
        },
        "Delete confirmation off deletes at once"
    );
}

#[test]
fn renaming_in_place_saves_on_enter_and_keeps_the_title_on_escape() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    settle(&mut runtime);
    let start_rename = |runtime: &mut Runtime<App>| {
        right_click(runtime, "thread/t1");
        runtime.click("thread-menu/rename");
        settle(runtime);
        assert!(
            runtime.presented("sidebar/rename").is_some(),
            "the title turns into a field"
        );
    };

    start_rename(&mut runtime);
    type_text(&mut runtime, "Ship the share links");
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert_eq!(
        one(&mut commands),
        UiCommand::RenameThread {
            thread_id: "t1".into(),
            title: "Ship the share links".into(),
        },
        "typing replaces the selected title and Enter saves it"
    );
    assert!(runtime.presented("sidebar/rename").is_none());

    start_rename(&mut runtime);
    type_text(&mut runtime, "Not this");
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert!(runtime.presented("sidebar/rename").is_none());
    assert!(
        drain(&mut commands).is_empty(),
        "Escape keeps the old title"
    );

    start_rename(&mut runtime);
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert!(
        drain(&mut commands).is_empty(),
        "an unchanged title sends nothing"
    );

    start_rename(&mut runtime);
    type_text(&mut runtime, "   ");
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert!(drain(&mut commands).is_empty(), "a blank title is refused");
    assert_eq!(
        runtime
            .state
            .store
            .read(|state| state.notice().map(|notice| notice.text.clone())),
        Some("Thread title cannot be empty".to_owned())
    );
}

#[test]
fn the_sidebar_edge_drags_its_width_between_its_bounds() {
    let (mut runtime, _) = shell((1440.0, 900.0));
    settle(&mut runtime);
    let edge = |runtime: &Runtime<App>| rect(runtime, "sidebar")[2];
    assert_eq!(edge(&runtime), 256.0);
    let rail = rect(&runtime, "sidebar/resize");
    assert_eq!(
        (rail[0], rail[2]),
        (252.0, 4.0),
        "a 4pt grip that is the sidebar's edge"
    );
    assert_eq!(
        rect(&runtime, "sidebar/search-bar")[2],
        252.0,
        "the grip takes the last points of each row's right inset"
    );
    runtime.pointer_move(254.0, 400.0);
    runtime.frame(0.016);
    assert_eq!(runtime.cursor(), rune::Cursor::ResizeColumn);

    // From the grip's middle, two points in from the edge, to where the edge should land.
    let drag = |runtime: &mut Runtime<App>, from: f32, to: f32| {
        let (from, to) = (from - 2.0, to - 2.0);
        runtime.pointer_down(from, 400.0);
        runtime.frame(0.016);
        runtime.pointer_move(f32::midpoint(from, to), 400.0);
        runtime.frame(0.016);
        runtime.pointer_move(to, 400.0);
        runtime.frame(0.016);
        runtime.pointer_up(to, 400.0);
        settle(runtime);
    };
    drag(&mut runtime, 256.0, 330.0);
    assert_eq!(edge(&runtime), 330.0, "the edge follows the pointer");
    assert_eq!(
        rect(&runtime, "header")[0],
        330.0,
        "and the workspace with it"
    );
    drag(&mut runtime, 330.0, 900.0);
    assert_eq!(edge(&runtime), 420.0, "no wider than 420pt");
    drag(&mut runtime, 420.0, 40.0);
    assert_eq!(edge(&runtime), 220.0, "no narrower than 220pt");
    assert!(!runtime.state.sidebar_ui.resizing);
    let (x, y) = centre(&runtime, "sidebar/resize");
    for _ in 0..2 {
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(0.016);
    }
    settle(&mut runtime);
    assert_eq!(
        edge(&runtime),
        256.0,
        "a double-click puts the default width back"
    );
}

/// A store with a snoozed, a settled and the usual idle and running threads, on a server that
/// names itself and lists one provider; the project knows its repository.
fn nightly_store() -> StoreHandle {
    let store = store();
    let mut snoozed = thread("z1", "Wait for the upstream fix", "idle");
    // Far ahead of any clock the window reads: polls move it to the host's time.
    snoozed["snoozedUntil"] = json!("2099-01-01T09:00:00.000Z");
    snoozed["snoozedAt"] = json!("2026-12-07T13:00:00.000Z");
    let mut settled = thread("s1", "Old upload flow", "completed");
    settled["settledOverride"] = json!("settled");
    settled["settledAt"] = json!("2026-12-06T10:00:00.000Z");
    let mut project = sample("OrchestrationProjectShell", "sample0");
    project["id"] = json!("p1");
    project["title"] = json!("postplan");
    project["workspaceRoot"] = json!("/w/postplan");
    project["createdAt"] = json!("2026-12-07T09:00:00.000Z");
    project["updatedAt"] = json!("2026-12-07T09:00:00.000Z");
    project["repositoryIdentity"] = json!({
        "canonicalKey": "github.com/omaralex24/postplan",
        "locator": { "source": "git-remote", "remoteName": "origin",
                     "remoteUrl": "git@github.com:OmarAlex24/postplan.git" },
        "displayName": "OmarAlex24/postplan", "owner": "OmarAlex24", "name": "postplan",
    });
    let golden = t3_parity_harness::load_golden_json("contracts/auth_server.json");
    let mut config = golden["schemas"]["ServerConfig"]["samples"]
        .as_array()
        .and_then(|samples| samples.iter().find(|sample| sample["name"] == "minimal"))
        .map(|sample| sample["output"].clone())
        .expect("a server config sample");
    config["environment"]["label"] = json!("Omar's MacBook Pro");
    config["environment"]["platform"]["machine"] = json!("laptop");
    config["providers"] = json!([{
        "instanceId": "my", "driver": "claudeAgent", "displayName": "Claude",
        "enabled": true, "installed": true, "status": "ready",
        "auth": { "status": "authenticated" }, "models": []
    }]);
    store.update(|state| {
        for (sequence, item) in [
            (4, json!({ "kind": "thread.updated", "sequence": 4, "location": "active", "thread": snoozed })),
            (5, json!({ "kind": "thread.updated", "sequence": 5, "location": "active", "thread": settled })),
            (6, json!({ "kind": "project.updated", "sequence": 6, "project": project })),
        ] {
            let item = ShellStreamItem::decode(&item).unwrap_or_else(|_| panic!("item {sequence}"));
            state.apply_shell_item(item);
        }
        state.set_config(serde_json::from_value(config).expect("a server config"));
    });
    store
}

fn texts(runtime: &Runtime<App>) -> Vec<String> {
    runtime
        .elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect()
}

#[test]
fn the_shelves_run_working_snoozed_settled_with_no_archive() {
    let (mut runtime, mut commands) = shell_over(nightly_store(), (1440.0, 900.0));
    settle(&mut runtime);
    let top = |key: &str| rect(&runtime, key)[1];
    assert!(
        top("sidebar/working") < top("sidebar/snoozed")
            && top("sidebar/snoozed") < top("sidebar/settled"),
        "Nightly's order: Working, Snoozed, Settled"
    );
    assert!(
        runtime.presented("sidebar/archived").is_none(),
        "no Archived shelf"
    );
    assert!(
        runtime.presented("thread/z1").is_none() && runtime.presented("thread/s1").is_none(),
        "snoozed and settled threads stay out of the inbox, folded"
    );
    assert_eq!(runtime.state.vm.sidebar.snoozed_count, 1);
    assert_eq!(
        runtime.state.vm.sidebar.settled_count, 1,
        "a settledAt alone settles"
    );

    runtime.click("sidebar/snoozed");
    settle(&mut runtime);
    assert!(
        runtime.presented("thread/z1").is_some(),
        "the shelf unfolds"
    );
    let wake = runtime.state.vm.sidebar.snoozed[0].meta.clone();
    assert!(wake.ends_with('d'), "days away: {wake}");
    assert!(texts(&runtime).contains(&wake), "it says when it wakes");
    drain(&mut commands);
    runtime.click("thread/z1/unsnooze");
    runtime.frame(0.016);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::UnsnoozeThread {
            thread_id: "z1".into()
        }]
    );
}

#[test]
fn a_row_reads_repository_title_environment_and_provider() {
    let (mut runtime, _) = shell_over(nightly_store(), (1440.0, 900.0));
    settle(&mut runtime);
    let shown = texts(&runtime);
    assert!(
        shown.iter().any(|text| text == "OmarAlex24/postplan"),
        "the repository, not the folder"
    );
    assert!(
        shown
            .iter()
            .any(|text| text == "Add expiring draft share links")
    );
    assert!(
        shown.iter().any(|text| text == "Omar's MacBook Pro"),
        "the environment's label"
    );
    assert!(
        !shown.iter().any(|text| text == "t3/share-links"),
        "no raw branch on the row by default"
    );
    let [_, top, _, _] = rect(&runtime, "thread/t1");
    let meta = rect(&runtime, "thread/t1/meta");
    let provider = rect(&runtime, "thread/t1/provider");
    assert!(
        meta[1] > top + 40.0,
        "the environment sits on the third line"
    );
    assert!(
        (provider[1] + provider[3] / 2.0 - (meta[1] + meta[3] / 2.0)).abs() < 1.0
            && provider[0] + provider[2] > meta[0] + meta[2] - 1.0,
        "the provider's mark ends the third line"
    );
    let label = runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("thread/t1/provider"))
        .and_then(|element| element.label);
    assert_eq!(label.as_deref(), Some("Claude"));
}

#[test]
fn the_footer_is_settings_pull_requests_issues_and_usage() {
    let (mut runtime, mut commands) = shell_over(nightly_store(), (1440.0, 900.0));
    settle(&mut runtime);
    let left = |key: &str| rect(&runtime, key)[0];
    let keys = [
        "sidebar/settings",
        "sidebar/pull-requests",
        "sidebar/issues",
        "sidebar/usage",
        "sidebar/update",
    ];
    for pair in keys.windows(2) {
        assert!(
            left(pair[0]) < left(pair[1]),
            "{} before {}",
            pair[0],
            pair[1]
        );
    }
    for gone in ["sidebar/review", "sidebar/mcp", "sidebar/keybindings"] {
        assert!(runtime.presented(gone).is_none(), "{gone} left the footer");
    }
    drain(&mut commands);
    runtime.click("sidebar/update");
    runtime.frame(0.016);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::RefreshProviders],
        "`Check for updates` checks the providers again"
    );
    runtime.click("sidebar/pull-requests");
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, Some(Panel::PullRequests));
    assert!(
        matches!(
            drain(&mut commands).as_slice(),
            [UiCommand::Utility(UtilityRequest::PullRequests { .. })]
        ),
        "Pull requests reads pullRequests.list as it opens"
    );
    runtime.click("sidebar/footer/back");
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, None, "Back returns to the chat");
    runtime.click("sidebar/issues");
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, Some(Panel::Issues));
    assert!(matches!(
        drain(&mut commands).as_slice(),
        [UiCommand::Utility(UtilityRequest::Issues { .. })]
    ));
    runtime.click("sidebar/footer/back");
    settle(&mut runtime);
    runtime.click("sidebar/usage");
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::Usage);
    assert_eq!(
        rect(&runtime, "usage/modal"),
        [80.0, 40.0, 1280.0, 820.0],
        "the route modal Settings opens in, centred in the whole window"
    );
    assert!(matches!(
        drain(&mut commands).as_slice(),
        [UiCommand::Utility(UtilityRequest::Usage { .. })]
    ));
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::None, "Escape closes Usage");
    runtime.click("sidebar/settings");
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::Settings);

    runtime.state.settings_ui.device.set(
        "hiddenNavigationEntries",
        json!(["issues", "usage"]),
        &json!([]),
    );
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert!(
        runtime.presented("sidebar/issues").is_none()
            && runtime.presented("sidebar/usage").is_none(),
        "Settings → Navigation entries hides them"
    );
    assert!(runtime.presented("sidebar/pull-requests").is_some());
}

#[test]
fn a_utility_page_trades_the_footer_entries_for_back_until_it_closes() {
    let (mut runtime, mut commands) = shell_over(nightly_store(), (1440.0, 900.0));
    settle(&mut runtime);
    runtime.click("thread/t1");
    settle(&mut runtime);
    let entries = [
        "sidebar/settings",
        "sidebar/pull-requests",
        "sidebar/issues",
        "sidebar/usage",
    ];
    assert!(
        runtime.presented("sidebar/footer/back").is_none(),
        "the chat has no Back"
    );
    for panel in [
        Panel::Issues,
        Panel::PullRequests,
        Panel::Git,
        Panel::Mcp,
        Panel::Keybindings,
        Panel::Environments,
    ] {
        runtime.update(move |app, _| app.open_panel(panel));
        settle(&mut runtime);
        drain(&mut commands);
        for key in entries {
            assert!(runtime.presented(key).is_none(), "{panel:?} hides {key}");
        }
        let back = rect(&runtime, "sidebar/footer/back");
        let update = rect(&runtime, "sidebar/update");
        let footer = rect(&runtime, "sidebar/footer");
        assert!(
            back[0] < update[0] && back[2] > footer[2] / 2.0,
            "{panel:?}: Back fills the footer, the update control at its end"
        );
        assert_eq!(
            runtime
                .elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some("sidebar/footer/back"))
                .and_then(|element| element.label)
                .as_deref(),
            Some("Back")
        );
        runtime.click("sidebar/footer/back");
        settle(&mut runtime);
        assert_eq!(runtime.state.panel, None, "{panel:?}: Back closes the page");
        assert_eq!(
            runtime.state.ui.selected_thread.as_deref(),
            Some("t1"),
            "{panel:?}: back to the open chat"
        );
        for key in entries {
            assert!(runtime.presented(key).is_some(), "{key} is back");
        }
    }
}

#[test]
fn the_thread_menu_snoozes_for_a_preset_or_wakes() {
    let (mut runtime, mut commands) = shell_over(nightly_store(), (1440.0, 900.0));
    settle(&mut runtime);
    right_click(&mut runtime, "thread/t1");
    assert!(
        runtime.presented("thread-menu/snooze:after:60").is_none(),
        "wakes stay folded"
    );
    runtime.click("thread-menu/snooze");
    settle(&mut runtime);
    for id in ["after:60", "after:180", "after:1440", "indefinite"] {
        assert!(
            runtime
                .presented(&format!("thread-menu/snooze:{id}"))
                .is_some(),
            "{id} is offered"
        );
    }
    drain(&mut commands);
    let in_an_hour = t3_client_runtime::view_model::snooze_presets(runtime.state.now_ms)
        .into_iter()
        .find(|preset| preset.id == "after:60")
        .expect("an hour")
        .snoozed_until;
    runtime.click("thread-menu/snooze:after:60");
    settle(&mut runtime);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::SnoozeThread {
            thread_id: "t1".into(),
            snoozed_until: in_an_hour,
        }]
    );
    assert!(
        runtime.presented("thread-menu").is_none(),
        "picking closes the menu"
    );

    runtime.click("sidebar/snoozed");
    settle(&mut runtime);
    right_click(&mut runtime, "thread/z1");
    assert!(runtime.presented("thread-menu/snooze").is_none());
    runtime.click("thread-menu/unsnooze");
    settle(&mut runtime);
    assert_eq!(
        drain(&mut commands),
        [UiCommand::UnsnoozeThread {
            thread_id: "z1".into()
        }]
    );
}

/// The keyed element on top at `key`'s centre: what a press there lands on.
fn topmost_key(runtime: &Runtime<App>, key: &str) -> Option<String> {
    let [x, y, width, height] = rect(runtime, key);
    runtime
        .elements_at(x + width / 2.0, y + height / 2.0)
        .into_iter()
        .find_map(|picked| picked.key().map(str::to_owned))
}

#[test]
fn the_rust_stage_art_leaves_every_header_control_its_presses() {
    use t3_ui_rune::view::stage_backdrop::{ARTWORK_TEST_ID, MODE_KEY};
    for dark in [false, true] {
        for (mode, artwork, badge) in [
            ("artwork", true, false),
            ("pill", false, true),
            ("none", false, false),
        ] {
            let case = format!("{mode}, dark {dark}");
            let mut runtime = t3_ui_rune::app()
                .init(move || {
                    let mut app = App::new(store(), None, NOW);
                    app.settings_ui
                        .device
                        .set(MODE_KEY, json!(mode), &json!("artwork"));
                    app.resize_sidebar(340.0);
                    app
                })
                .headless_runtime((1280.0, 800.0), Env::new(dark, 2.0));
            runtime.set_titlebar_inset(Chrome::DEFAULT.titlebar_inset());
            settle(&mut runtime);
            let painted = runtime
                .elements()
                .iter()
                .any(|element| element.test_id.as_deref() == Some(ARTWORK_TEST_ID));
            assert_eq!(painted, artwork, "case {case}: the art");
            assert_eq!(
                runtime.presented("sidebar/edition").is_some(),
                badge,
                "case {case}: the badge"
            );
            assert_eq!(under_traffic_lights(&runtime), Vec::<String>::new());
            for key in [
                "sidebar/toggle",
                "sidebar/back",
                "sidebar/forward",
                "sidebar/search",
                "sidebar/add-project",
                "sidebar/new-thread",
            ] {
                assert_eq!(
                    topmost_key(&runtime, key).as_deref(),
                    Some(key),
                    "case {case}"
                );
            }
            runtime.click("sidebar/search");
            settle(&mut runtime);
            assert_eq!(runtime.state.overlay, Overlay::Palette, "case {case}");
            runtime.update(|app, _| app.close_overlay());
            settle(&mut runtime);
            runtime.click("sidebar/toggle");
            settle(&mut runtime);
            assert!(
                runtime.presented("sidebar").is_none(),
                "case {case}: the toggle hides it"
            );
        }
    }
}

#[test]
fn appearance_switches_the_rust_artwork_badge_and_neither_both_ways() {
    use t3_ui_rune::view::stage_backdrop::{ARTWORK_TEST_ID, MODE_KEY};
    let home = tempfile::tempdir().expect("a home");
    let (mut runtime, _) = settings_window(home.path());
    runtime.update(|app, tx| {
        app.resize_sidebar(340.0);
        tx.animated();
    });
    runtime.click("settings/nav/appearance");
    settle(&mut runtime);
    let painted = |runtime: &Runtime<App>| {
        runtime
            .elements()
            .iter()
            .any(|element| element.test_id.as_deref() == Some(ARTWORK_TEST_ID))
    };
    assert!(painted(&runtime), "the artwork by default");
    for (choice, artwork, badge) in [
        ("pill", false, true),
        ("none", false, false),
        ("artwork", true, false),
    ] {
        reveal_and_click(&mut runtime, "settings/environment-identification");
        runtime.click(&format!("settings/environment-identification/{choice}"));
        settle(&mut runtime);
        assert_eq!(painted(&runtime), artwork, "case {choice}: the art");
        assert_eq!(
            runtime.presented("sidebar/edition").is_some(),
            badge,
            "case {choice}: the badge"
        );
        let saved = runtime.state.settings_ui.device.get(MODE_KEY, &Value::Null);
        let expected = if choice == "artwork" {
            Value::Null
        } else {
            json!(choice)
        };
        assert_eq!(saved, expected, "case {choice}: kept on this device");
    }
}

fn iso(ms: i64) -> String {
    t3_contracts::DateTimeUtc::from_epoch_millis(ms)
        .expect("an instant")
        .to_iso_string()
}

fn pr_link(number: u64, head: &str, state: &str) -> Value {
    json!({
        "host": "github.com", "repository": "OmarAlex24/postplan", "number": number,
        "url": format!("https://github.com/OmarAlex24/postplan/pull/{number}"),
        "source": "created", "linkedAt": "2026-12-07T12:00:00.000Z", "stack": null,
        "snapshot": { "state": state, "isDraft": false, "headBranch": head, "baseBranch": "main" },
    })
}

/// A shell whose rows work, wait on a subagent, finish unseen and link pull requests, timed
/// against the host clock the window's polls read.
fn busy_rows_store() -> StoreHandle {
    let now = t3_ui_rune::app::now_ms();
    let store = nightly_store();
    let mut working = thread("t2", "Require login for uploads", "running");
    working["activityRunStartedAt"] = json!(iso(now - 4 * 60_000 - 30_000));
    working["runningSubagentCount"] = json!(2);
    working["pullRequests"] = json!(
        ["a", "b", "c", "d", "e"]
            .iter()
            .zip(1290..)
            .map(|(head, number)| pr_link(number, head, "open"))
            .collect::<Vec<_>>()
    );
    let mut waiting = thread("w1", "Audit the session store", "completed");
    waiting["latestRunCompletedAt"] = json!(iso(now - 25 * 60_000 - 30_000));
    waiting["pendingBackgroundTasks"] = json!([{ "id": "b1", "kind": "subagent" }]);
    waiting["pullRequests"] = json!([pr_link(41, "audit", "merged")]);
    let mut done = thread("d1", "Disk and RAM check", "completed");
    done["lastVisitedAt"] = json!(iso(now - 3_600_000));
    done["latestRunCompletedAt"] = json!(iso(now - 120_000));
    store.update(|state| {
        for (sequence, thread) in [(7, working), (8, waiting), (9, done)] {
            let item = ShellStreamItem::decode(&json!({
                "kind": "thread.updated", "sequence": sequence, "location": "active",
                "thread": thread,
            }))
            .expect("an upsert");
            state.apply_shell_item(item);
        }
    });
    store
}

fn text_of(runtime: &Runtime<App>, key: &str) -> Option<String> {
    runtime
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .and_then(|element| element.text)
}

#[test]
fn rows_show_live_durations_subagents_pull_requests_and_done() {
    let (mut runtime, _) = shell_over(busy_rows_store(), (1440.0, 900.0));
    settle(&mut runtime);
    let row = |runtime: &Runtime<App>, id: &str| {
        t3_ui_rune::view::sidebar::visible_rows(&runtime.state.vm.sidebar)
            .find(|(row, _)| row.thread_id == id)
            .map_or_else(|| panic!("{id} is listed"), |(row, _)| row.clone())
    };
    assert_eq!(row(&runtime, "t2").meta, "Working");
    assert_eq!(
        text_of(&runtime, "thread/t2/duration").as_deref(),
        Some("4m")
    );
    assert_eq!(row(&runtime, "w1").meta, "Waiting");
    assert_eq!(
        text_of(&runtime, "thread/w1/duration").as_deref(),
        Some("25m")
    );
    assert_eq!(row(&runtime, "d1").meta, "Done");
    assert!(
        runtime.presented("thread/d1/duration").is_none(),
        "Done has no duration"
    );

    let [_, status_y, _, status_h] = rect(&runtime, "thread/t2/status");
    let [_, row_y, _, _] = rect(&runtime, "thread/t2");
    assert!(
        status_y + status_h <= row_y + 8.0 + 20.0 + 0.5,
        "the status sits on the top line"
    );
    assert_eq!(text_of(&runtime, "thread/t2/subagents"), None);
    assert!(texts(&runtime).iter().any(|text| text == "2"));
    assert_eq!(
        label_of(&runtime, "thread/t2/subagents").as_deref(),
        Some("2 subagents running")
    );
    assert_eq!(
        label_of(&runtime, "thread/w1/subagents").as_deref(),
        Some("1 subagent running"),
        "a subagent among the background tasks counts too"
    );
    let meta = rect(&runtime, "thread/t2/meta");
    let (subagents, pull) = (
        rect(&runtime, "thread/t2/subagents"),
        rect(&runtime, "thread/t2/pull-request"),
    );
    assert!(
        subagents[0] + subagents[2] <= pull[0]
            && (subagents[1] + subagents[3] / 2.0 - (meta[1] + meta[3] / 2.0)).abs() < 1.0,
        "the subagents badge sits on the third line, right before the pull request"
    );
    assert!(
        texts(&runtime).iter().any(|text| text == "+5"),
        "five linked: +5"
    );
    assert_eq!(
        label_of(&runtime, "thread/t2/pull-request").as_deref(),
        Some("5 linked pull requests, open")
    );
    assert!(
        texts(&runtime).iter().any(|text| text == "41"),
        "one reads its number"
    );

    // A clock behind a label's next change catches up on the next poll.
    runtime.state.now_ms -= 60_000;
    runtime.frame(0.016);
    assert_eq!(
        text_of(&runtime, "thread/t2/duration").as_deref(),
        Some("4m"),
        "the next poll moves the clock to the label's change"
    );
}

#[test]
fn a_hovered_card_offers_snooze_and_settle_and_the_clock_opens_the_wakes() {
    let (mut runtime, mut commands) = shell_over(busy_rows_store(), (1440.0, 900.0));
    settle(&mut runtime);
    let (snooze, settle_button) = (
        rect(&runtime, "thread/t1/snooze"),
        rect(&runtime, "thread/t1/settle"),
    );
    assert!(
        (snooze[1] - settle_button[1]).abs() < 0.5
            && snooze[0] + snooze[2] <= settle_button[0] + 0.5,
        "Snooze, then Settle: {snooze:?} {settle_button:?}"
    );
    assert!(
        runtime.presented("thread/t1/menu").is_none(),
        "no ⋯ on Nightly's card"
    );
    drain(&mut commands);
    runtime.click("thread/t1/snooze");
    settle(&mut runtime);
    let menu = rect(&runtime, "thread-menu");
    assert!(
        menu[1] >= snooze[1] + snooze[3] && (menu[0] + menu[2] - snooze[0] - snooze[2]).abs() < 0.5,
        "under the clock, flush with its right edge: {menu:?} {snooze:?}"
    );
    assert!(
        runtime.presented("thread-menu/pin").is_none(),
        "only the wakes, as SnoozeMenuButton"
    );
    runtime.click("thread-menu/snooze:after:180");
    settle(&mut runtime);
    assert!(matches!(
        one(&mut commands),
        UiCommand::SnoozeThread { thread_id, .. } if thread_id == "t1"
    ));
    runtime.click("thread/t1/settle");
    runtime.frame(0.016);
    assert_eq!(
        one(&mut commands),
        UiCommand::SetSettled {
            thread_id: "t1".into(),
            settled: true,
        }
    );
}

#[test]
fn snoozed_and_settled_rows_are_one_line_with_their_wake_or_age() {
    let (mut runtime, _) = shell_over(nightly_store(), (1440.0, 900.0));
    runtime.click("sidebar/snoozed");
    runtime.click("sidebar/settled");
    settle(&mut runtime);
    for id in ["z1", "s1"] {
        let [_, _, _, height] = rect(&runtime, &format!("thread/{id}"));
        assert_eq!(height, 36.0, "{id} is a slim h-9 row");
    }
    let card = rect(&runtime, "thread/t1");
    assert_eq!(card[3], 78.0, "a card is 78 points: three lines in py-2");
    assert!(runtime.presented("thread/z1/unsnooze").is_some());
    assert!(runtime.presented("thread/s1/unsettle").is_some());
    let settled = &runtime.state.vm.sidebar.settled[0];
    assert!(
        settled.meta.ends_with('d'),
        "a settled row reads its age: {}",
        settled.meta
    );
}

/// The palette row's index for `title`.
fn palette_row(runtime: &Runtime<App>, title: &str) -> usize {
    runtime
        .state
        .palette_items
        .iter()
        .position(|item| item.title == title)
        .unwrap_or_else(|| panic!("{title} in {:?}", runtime.state.palette_items))
}

/// Presses ↓ until row `index` is highlighted, each step bringing it into the list's view.
fn arrow_to(runtime: &mut Runtime<App>, index: usize) {
    for _ in 0..index {
        press(runtime, Key::Down, Mods::default());
    }
    settle(runtime);
    assert_eq!(runtime.state.palette_index, index);
}

#[test]
fn the_palette_jumps_to_a_settings_page_and_switches_theme_from_the_keyboard() {
    let (mut runtime, _) = shell((1440.0, 900.0));
    settle(&mut runtime);
    press(&mut runtime, Key::Command('k'), ctrl());
    type_text(&mut runtime, "appear");
    settle(&mut runtime);
    let page = palette_row(&runtime, "Settings: Appearance");
    arrow_to(&mut runtime, page + 1);
    press(&mut runtime, Key::Up, Mods::default());
    assert_eq!(runtime.state.palette_index, page, "↑ steps back");
    let list = rect(&runtime, "palette/results");
    let row = rect(&runtime, "palette/settings/appearance");
    assert!(
        row[1] >= list[1] - 0.5 && row[1] + row[3] <= list[1] + list[3] + 0.5,
        "the highlight is scrolled into view: {row:?} in {list:?}"
    );
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::Settings);
    assert_eq!(
        runtime.state.settings_ui.section,
        t3_ui_rune::view::settings::SettingsSection::Appearance
    );
    runtime.update(|app, _| app.close_overlay());
    settle(&mut runtime);

    press(&mut runtime, Key::Command('k'), ctrl());
    type_text(&mut runtime, "change theme");
    settle(&mut runtime);
    assert_eq!(runtime.state.palette_items[0].title, "Change theme");
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert_eq!(
        runtime.state.overlay,
        Overlay::Palette,
        "a submenu keeps it open"
    );
    assert!(runtime.state.palette_query.text.is_empty());
    assert!(
        runtime.presented("palette/theme/t3-code/current").is_some(),
        "the theme in use reads Current"
    );
    assert!(runtime.presented("palette/back").is_some());
    press(&mut runtime, Key::Backspace, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.palette_submenu, None, "Backspace steps out");
    assert_eq!(
        runtime.state.palette_items[0].title,
        "New thread in postplan"
    );
    let theme = palette_row(&runtime, "Change theme");
    arrow_to(&mut runtime, theme);
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    let ember = palette_row(&runtime, "Ember");
    arrow_to(&mut runtime, ember);
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::None);
    assert_eq!(runtime.state.theme_id, "ember");

    press(&mut runtime, Key::Command('k'), ctrl());
    type_text(&mut runtime, "dark");
    settle(&mut runtime);
    let dark = palette_row(&runtime, "Change appearance: Dark");
    arrow_to(&mut runtime, dark);
    press(&mut runtime, Key::Enter, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.theme, t3_ui_rune::app::ThemeChoice::Dark);
}

#[test]
fn palette_rows_show_threads_with_their_project_and_age_and_real_shortcuts() {
    let (mut runtime, mut commands) = shell((1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    drain(&mut commands);
    press(&mut runtime, Key::Command('k'), ctrl());
    settle(&mut runtime);
    let palette = rect(&runtime, "palette");
    assert_eq!(palette[2], 576.0, "max-w-xl");
    assert!(
        text_of(&runtime, "palette/thread/t1/age").is_some_and(|age| age.ends_with(" ago")),
        "a thread row ends in its age"
    );
    let shortcut = |key: &str| text_of(&runtime, &format!("palette/action/{key}/shortcut"));
    let modifier = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    };
    assert_eq!(shortcut("sidebar"), Some(format!("{modifier}B")));
    assert_eq!(shortcut("usage"), Some(format!("{modifier}U")));
    assert_eq!(shortcut("terminal"), Some(format!("{modifier}J")));
    assert!(shortcut("settle").is_some_and(|keys| keys.ends_with('S')));
    assert!(shortcut("back").is_some_and(|keys| keys.ends_with('[')));
    for key in ["palette/footer", "palette/action/change-theme"] {
        assert!(runtime.presented(key).is_some(), "{key}");
    }
    let bottom = runtime.state.palette_items.len() - 1;
    arrow_to(&mut runtime, bottom);
    let list = rect(&runtime, "palette/results");
    let row = rect(
        &runtime,
        &format!("palette/{}", runtime.state.palette_items[bottom].key),
    );
    assert!(
        row[1] + row[3] <= list[1] + list[3] + 0.5,
        "↓ scrolls the last row into view: {row:?} in {list:?}"
    );
    press(&mut runtime, Key::Down, Mods::default());
    assert_eq!(runtime.state.palette_index, 0, "↓ wraps to the top");
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::None);
}

#[test]
fn settings_slash_searches_escape_clears_then_closes_and_the_preferred_editor_saves() {
    let home = tempfile::tempdir().expect("a home");
    let store = store();
    store.update(|state| state.set_config(config_with_editors(&["zed", "vscode"])));
    let (commands, _received) = mpsc::unbounded_channel();
    let link = Link {
        commands,
        waker: std::sync::Arc::default(),
        favicons: None,
        attachment_images: None,
    };
    let state_home = home.path().to_owned();
    let mut runtime = t3_ui_rune::app()
        .init(move || App::new(store, Some(link), NOW).with_appearance_home(state_home))
        .headless_runtime((1440.0, 900.0), Env::new(false, 2.0));
    settle(&mut runtime);
    press(&mut runtime, Key::Command(','), ctrl());
    settle(&mut runtime);
    press(&mut runtime, Key::Text("/".into()), Mods::default());
    type_text(&mut runtime, "editor");
    settle(&mut runtime);
    assert_eq!(
        runtime.state.settings_ui.search.text, "editor",
        "/ moves to the search"
    );
    assert!(
        runtime
            .presented("settings/result/preferred-editor")
            .is_some()
    );
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert!(runtime.state.settings_ui.search.text.is_empty());
    assert_eq!(
        runtime.state.overlay,
        Overlay::Settings,
        "the first Escape only clears the search"
    );
    press(&mut runtime, Key::Escape, Mods::default());
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::None, "the second closes");

    press(&mut runtime, Key::Command(','), ctrl());
    settle(&mut runtime);
    assert_eq!(
        runtime.state.preferred_editor(),
        Some(t3_client_runtime::editors::EditorId::Vscode),
        "the first the server can open in EDITORS order"
    );
    assert!(texts(&runtime).iter().any(|text| text == "VS Code"));
    reveal_and_click(&mut runtime, "settings/preferred-editor");
    reveal_and_click(&mut runtime, "settings/preferred-editor/zed");
    assert_eq!(
        runtime.state.preferred_editor(),
        Some(t3_client_runtime::editors::EditorId::Zed)
    );
    assert_eq!(
        runtime
            .state
            .settings_ui
            .device
            .get(t3_ui_rune::app::LAST_EDITOR, &Value::Null),
        json!("zed"),
        "the same device setting the Open in picker saves"
    );
    assert!(
        runtime
            .presented("settings/preferred-editor/menu")
            .is_none()
    );
    let saved: Value = serde_json::from_slice(
        &std::fs::read(home.path().join("device-settings.json")).expect("saved"),
    )
    .expect("json");
    assert_eq!(saved["lastEditor"], json!("zed"));
}

#[test]
fn a_hovered_card_ends_its_project_name_before_snooze_and_settle() {
    let store = store_titled(
        "postplan-enterprise-monorepo-workspace-tools",
        ConnectionStatus::Live,
    );
    let (mut runtime, _) = shell_over(store, (1440.0, 900.0));
    settle(&mut runtime);
    let resting = rect(&runtime, "thread/t1/project");
    assert!(runtime.presented("thread/t1/hover-actions").is_none());
    let card = rect(&runtime, "thread/t1");
    runtime.pointer_move(card[0] + card[2] / 2.0, card[1] + card[3] / 2.0);
    settle(&mut runtime);
    assert_eq!(runtime.state.sidebar_ui.hovered.as_deref(), Some("t1"));
    let project = rect(&runtime, "thread/t1/project");
    let actions = rect(&runtime, "thread/t1/hover-actions");
    let top = rect(&runtime, "thread/t1/top");
    assert!(
        project[0] + project[2] <= actions[0] + 0.5,
        "the name ends before the controls: {project:?} {actions:?}"
    );
    assert!(
        project[2] < resting[2],
        "the name gives up room, so it truncates with an ellipsis: {project:?} {resting:?}"
    );
    assert!(
        actions[0] + actions[2] <= top[0] + top[2] + 4.5,
        "Settle hangs 4 points past the line, as -mr-1 does: {actions:?} {top:?}"
    );
    runtime.pointer_move(card[0] + card[2] / 2.0, 880.0);
    settle(&mut runtime);
    assert_eq!(runtime.state.sidebar_ui.hovered, None);
    assert!(runtime.presented("thread/t1/hover-actions").is_none());
}

/// `t1` parked on a subagent and a pull request watch after its run, with one finished turn.
fn background_work_store() -> StoreHandle {
    let store = store();
    let mut parked = thread("t1", "Add expiring draft share links", "completed");
    parked["latestRunId"] = json!("run-t1");
    parked["activeRunId"] = Value::Null;
    parked["activityRunStatus"] = Value::Null;
    parked["pendingBackgroundTasks"] = json!([
        { "taskId": "task-1", "kind": "subagent", "description": "Audit share-link expiry",
          "childThreadId": "t2" },
        { "taskId": "pull-request-watch:github.com/acme/app#3625", "kind": "monitor",
          "description": "Watching pull request #3625", "awaited": true },
    ]);
    let item = ShellStreamItem::decode(&json!({
        "kind": "thread.updated", "sequence": 7, "location": "active", "thread": parked,
    }))
    .expect("an upsert");
    store.update(|state| {
        state.apply_shell_item(item);
        state.set_projection(conversation_projection(&[
            ("u1", true, "Watch PR #3625 and audit the links"),
            (
                "a1",
                false,
                "Watching it while a subagent audits the links.",
            ),
        ]));
    });
    store
}

#[test]
fn background_work_waits_at_the_end_with_details_and_a_stop() {
    let (mut runtime, mut commands) = shell_over(background_work_store(), (1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    assert_eq!(
        text_of(&runtime, "timeline/background/title").as_deref(),
        Some("Waiting on 1 subagent and 1 monitor")
    );
    assert_eq!(
        text_of(&runtime, "timeline/background/detail").as_deref(),
        Some("Audit share-link expiry, Watching pull request #3625")
    );
    let line = rect(&runtime, "timeline/background");
    let reply = rect(&runtime, "turn/a1");
    assert!(line[1] > reply[1], "the line ends the timeline");

    runtime.click("timeline/background/details");
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::BackgroundWork);
    assert_eq!(
        text_of(&runtime, "background-work/title").as_deref(),
        Some("Background work")
    );
    assert_eq!(
        text_of(&runtime, "background-work/task-1/status").as_deref(),
        Some("Waiting")
    );
    assert!(
        runtime.presented("background-work/task-1/open").is_some(),
        "a local subagent opens from the dialog"
    );
    runtime.click("background-work/close");
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::None);

    while commands.try_recv().is_ok() {}
    runtime.click("timeline/background/stop");
    settle(&mut runtime);
    let sent: Vec<UiCommand> = std::iter::from_fn(|| commands.try_recv().ok()).collect();
    assert!(
        sent.iter().any(|command| matches!(
            command,
            UiCommand::Interrupt { thread_id, run_id } if thread_id == "t1" && run_id == "run-t1"
        )),
        "Stop interrupts the run that left the work running: {sent:?}"
    );
    assert!(
        runtime
            .elements()
            .iter()
            .any(|element| element.text.as_deref() == Some("Stopping...")),
        "Stop waits on the work it stopped"
    );
}

// ---------------------------------------------------------------------------------------------
// Settings → Environments

/// Omar's MacBook Pro running its own server (links on), Boat paired and saved.
fn fleet_store() -> StoreHandle {
    let store = nightly_store();
    store.update(|state| {
        let mut config = state.config().cloned().expect("a config");
        config
            .settings
            .insert("linkedEnvironmentsEnabled".to_owned(), json!(true));
        state.set_config(config);
        state.set_server_link(t3_client_runtime::store::ServerLink {
            origin: "http://127.0.0.1:3773".to_owned(),
            kind: t3_client_runtime::store::ServerLinkKind::Started {
                t3_home: "/home/omar/.t3".to_owned(),
            },
        });
        state.set_saved_session(Some(t3_client_runtime::paired_session::SavedPairing {
            origin: "https://boat.tail1234.ts.net".to_owned(),
            environment_id: "env-boat".to_owned(),
            label: "Boat".to_owned(),
        }));
    });
    store
}

/// `peerLinks.list` as the Mac answers it: Boat at full access, InstaBox read only and failing,
/// and a link from a newer server this client cannot read.
fn fleet_links() -> t3_client_runtime::peer_links::PeerLinkList {
    t3_client_runtime::peer_links::decode_peer_links(&json!({ "links": [
        {
            "environmentId": "env-boat", "label": "Boat",
            "urls": ["https://boat.tail1234.ts.net"], "access": "full-access",
            "linkedAt": "2026-11-20T10:00:00.000Z", "expiresAt": "2027-02-18T10:00:00.000Z",
            "lastReachedAt": "2026-12-07T13:00:00.000Z", "lastError": null, "status": "reachable",
        },
        {
            "environmentId": "env-instabox", "label": "InstaBox",
            "urls": ["https://instabox.example.com"], "access": "read-only",
            "linkedAt": "2026-11-28T09:00:00.000Z", "expiresAt": "2027-02-26T09:00:00.000Z",
            "lastReachedAt": "2026-12-06T22:00:00.000Z",
            "lastError": "Session revoked on InstaBox", "status": "reachable",
        },
        { "environmentId": "env-next", "label": "Next", "access": "root" },
    ]}))
    .expect("peer links")
}

/// A window on `store` with Settings → Environments open, its read of the links answered.
fn environments_page(
    store: StoreHandle,
    dark: bool,
    links: &t3_client_runtime::utility_rpc::Fetched<t3_client_runtime::peer_links::PeerLinkList>,
) -> (Runtime<App>, mpsc::UnboundedReceiver<UiCommand>) {
    let (commands, mut received) = mpsc::unbounded_channel();
    let link = Link {
        commands,
        waker: std::sync::Arc::default(),
        favicons: None,
        attachment_images: None,
    };
    let mut runtime = t3_ui_rune::app()
        .init(move || App::new(store, Some(link), NOW))
        .headless_runtime((1440.0, 900.0), Env::new(dark, 2.0));
    settle(&mut runtime);
    drain(&mut received);
    runtime.update(|app, _| {
        app.refresh();
        app.open_overlay(Overlay::Settings);
        app.open_settings_section(t3_ui_rune::view::settings::SettingsSection::Environments);
    });
    let mut asked = 0;
    for command in drain(&mut received) {
        if let UiCommand::Utility(UtilityRequest::PeerLinks { ticket }) = command {
            ticket.answer(links.clone());
            asked += 1;
        }
    }
    assert_eq!(
        asked, 1,
        "Environments reads peerLinks.list once as it opens"
    );
    runtime.update(|app, tx| {
        t3_ui_rune::app::poll(app, 0.0, tx);
    });
    settle(&mut runtime);
    (runtime, received)
}

fn node(id: &str) -> String {
    format!("settings/env/map/node/{id}")
}

#[test]
fn the_environments_map_draws_real_links_finds_machines_and_zooms() {
    use t3_client_runtime::utility_rpc::Fetched;
    let (mut runtime, _) = environments_page(fleet_store(), true, &Fetched::Ready(fleet_links()));
    let mac = "env:env-1";
    for key in [
        node("client"),
        node(mac),
        node("env:env-boat"),
        node("env:env-instabox"),
        format!("{}/link", node(mac)),
        format!("settings/env/map/badge/link:{mac}>env:env-boat"),
        "settings/env/map/route/env:env-1".to_owned(),
        "settings/env/map/route/env:env-boat".to_owned(),
        "settings/env/map/column/client".to_owned(),
        "settings/env/map/column/environments".to_owned(),
        "settings/env/map/column/targets".to_owned(),
        "settings/env/map/legend".to_owned(),
        "settings/env/map/zoom".to_owned(),
        "settings/env/map/summary".to_owned(),
        "settings/env/local-environment".to_owned(),
    ] {
        assert!(runtime.presented(&key).is_some(), "{key} is drawn");
    }
    let (mac_card, boat, insta) = (
        rect(&runtime, &node(mac)),
        rect(&runtime, &node("env:env-boat")),
        rect(&runtime, &node("env:env-instabox")),
    );
    assert!(
        (mac_card[0] - boat[0]).abs() < 0.5 && mac_card[1] < boat[1],
        "environments stack in one column: {mac_card:?} {boat:?}"
    );
    assert!(
        insta[0] > mac_card[0] + mac_card[2],
        "a machine known only by its link sits right of them: {insta:?}"
    );
    let words = texts(&runtime);
    for expected in [
        "This app",
        "Environments",
        "Linked machines",
        "This device",
        "Tailscale",
        "Omar's MacBook Pro",
        "2 links out",
        "Full access",
        "Read only · Failing",
        "3 machines, 2 links",
        "1 needs attention",
        "In use",
        "Standby",
        "Offline",
        "Link",
    ] {
        assert!(
            words.iter().any(|word| word == expected),
            "{expected:?} in {words:?}"
        );
    }

    runtime.update(|app, _| app.environments_map.query = TextEdit::new("insta"));
    settle(&mut runtime);
    assert!(texts(&runtime).iter().any(|word| word == "1 match"));
    runtime.update(|app, _| app.environments_map.query = TextEdit::new("nowhere"));
    settle(&mut runtime);
    assert!(
        texts(&runtime)
            .iter()
            .any(|word| word == "No machine by that name")
    );
    runtime.update(|app, _| app.environments_map.query = TextEdit::default());
    settle(&mut runtime);

    let before = rect(&runtime, &node(mac));
    reveal_and_click(&mut runtime, "settings/env/map/zoom-in");
    let zoomed = rect(&runtime, &node(mac));
    assert!(
        (zoomed[2] / before[2] - 1.25).abs() < 0.01,
        "+ zooms in a step: {before:?} → {zoomed:?}"
    );
    reveal_and_click(&mut runtime, "settings/env/map/zoom-out");
    reveal_and_click(&mut runtime, "settings/env/map/zoom-out");
    assert!(rect(&runtime, &node(mac))[2] < before[2], "− zooms out");
    reveal_and_click(&mut runtime, "settings/env/map/fit");
    let fitted = rect(&runtime, &node(mac));
    assert!(
        before
            .iter()
            .zip(fitted)
            .all(|(was, now)| (was - now).abs() < 0.5),
        "fit returns to the fitted view: {before:?} → {fitted:?}"
    );
}

#[test]
fn a_selected_machine_shows_its_links_forgets_one_and_the_list_keeps_every_row() {
    use t3_client_runtime::utility_rpc::Fetched;
    let (mut runtime, mut commands) =
        environments_page(fleet_store(), true, &Fetched::Ready(fleet_links()));
    reveal_and_click(&mut runtime, "settings/env/map/node/env:env-instabox");
    assert!(
        texts(&runtime)
            .iter()
            .any(|word| word == "Session revoked on InstaBox"),
        "the link's own failure shows in its details"
    );
    drain(&mut commands);
    reveal_and_click(&mut runtime, "settings/env/map/details/forget");
    assert!(
        matches!(
            drain(&mut commands).as_slice(),
            [UiCommand::Utility(UtilityRequest::PeerUnlink { environment_id, .. })]
                if environment_id == "env-instabox"
        ),
        "Forget calls peerLinks.unlink for that machine"
    );

    reveal_and_click(&mut runtime, "settings/env/view/list");
    assert!(runtime.presented("settings/env/map/canvas").is_none());
    for key in [
        "settings/env/local",
        "settings/env/saved",
        "settings/env/links/env-boat",
        "settings/env/links/env-instabox",
    ] {
        assert!(runtime.presented(key).is_some(), "the list shows {key}");
    }
    reveal_and_click(&mut runtime, "settings/env/view/map");
    assert!(runtime.presented("settings/env/map/canvas").is_some());
}

#[test]
fn a_failed_link_read_says_so_and_a_lone_machine_still_draws() {
    use t3_client_runtime::utility_rpc::Fetched;
    let (runtime, _) = environments_page(
        fleet_store(),
        false,
        &Fetched::Failed("timed out".to_owned()),
    );
    let words = texts(&runtime);
    assert!(words.iter().any(|word| word == "Links could not be loaded"));
    assert!(
        words.iter().any(|word| word == "2 machines"),
        "an unread list is not no links: {words:?}"
    );
    let (runtime, _) = environments_page(
        fleet_store(),
        false,
        &Fetched::Ready(t3_client_runtime::peer_links::PeerLinkList::default()),
    );
    let words = texts(&runtime);
    assert!(words.iter().any(|word| word == "No links out"));
    assert!(words.iter().any(|word| word == "2 machines, no links"));
}

#[test]
fn the_environments_page_lays_out_cleanly_as_a_map_and_a_list_in_both_appearances() {
    use t3_client_runtime::utility_rpc::Fetched;
    use t3_ui_rune::view::settings::environments::EnvironmentsView;
    for dark in [true, false] {
        for view in [EnvironmentsView::Map, EnvironmentsView::List] {
            let (mut runtime, _) =
                environments_page(fleet_store(), dark, &Fetched::Ready(fleet_links()));
            runtime.update(move |app, _| {
                app.environments_map.view = view;
                app.environments_map.load_balancing_open = true;
                app.environments_map.pull_requests_open = true;
            });
            settle(&mut runtime);
            assert_eq!(
                runtime.presented("settings/env/map/canvas").is_some(),
                view == EnvironmentsView::Map
            );
            for layer in [
                "settings/env",
                "settings/env/load-balancing",
                "settings/env/pull-request-sharing",
            ] {
                runtime.update(move |_, tx| tx.scroll_into_view(layer));
                settle(&mut runtime);
                let (elements, mut problems) = t3_ui_rune::audit::audit_within(
                    &runtime,
                    (1440.0, 900.0),
                    &["settings"],
                    Some(layer),
                );
                // An empty kit text field lays out its caret as a zero-height run.
                problems.retain(|problem| {
                    !(problem.contains("/value/") && problem.contains(" has no size"))
                });
                assert!(elements > 4, "{layer} is drawn ({view:?}, dark={dark})");
                assert!(
                    problems.is_empty(),
                    "{layer} {view:?} dark={dark}: {problems:#?}"
                );
            }
        }
    }
}
