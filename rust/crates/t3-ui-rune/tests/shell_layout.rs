//! The workspace shell on Rune's headless runtime (no GPU): geometry from the web client's CSS
//! and the intents each control sends to the runtime thread.

use rune::{Chrome, Env, Key, KeyEvent, Mods, Runtime, TextEdit};
use serde_json::{Value, json};
use t3_client_runtime::StoreHandle;
use t3_client_runtime::commands::{ApprovalDecision, ModelSelection, RuntimeMode, RuntimeResponse};
use t3_client_runtime::store::{ConnectionStatus, SettingsSave, VcsOutcome};
use t3_client_runtime::view_model::keybindings::KeybindingRow;
use t3_client_runtime::wire::{
    ServerSettings, ShellStreamItem, TerminalStreamEvent, VcsStatusSummary,
};
use t3_ui_rune::app::{App, GitOp, Link, Overlay, Panel, UiCommand};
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
fn approval_projection() -> t3_contracts::orchestration_v2::OrchestrationV2ThreadProjection {
    let mut projection = sample("OrchestrationV2ThreadProjection", "withTurnItems");
    projection["thread"]["id"] = json!("t1");
    let items = projection["turnItems"].as_array_mut().expect("turn items");
    let template = items.last().cloned().expect("an item");
    let base = |id: &str, ordinal: u64, fields: Value| {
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
        item.extend(fields.as_object().cloned().unwrap_or_default());
        Value::Object(item)
    };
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
        runtime.presented("tool/edit-1/diff").is_some(),
        "the edit shows its diff"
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
    assert_eq!(
        runtime.state.draft.text, "half a thought",
        "the draft survives"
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
fn settings_validate_before_saving_only_what_changed() {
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
    runtime.click("settings/runtime-mode/Ask");
    runtime.click("settings/keep-awake");
    runtime.state.settings_directory = TextEdit::new("relative/worktrees");
    runtime.update(|app, _| app.edit_settings(|_| {}));
    settle(&mut runtime);
    assert!(runtime.presented("settings/worktrees-error").is_some());
    runtime.click("settings/save");
    runtime.frame(0.016);
    assert!(
        drain(&mut commands).is_empty(),
        "an invalid form is never sent"
    );
    runtime.state.settings_directory = TextEdit::new("/srv/worktrees");
    runtime.update(|app, _| app.edit_settings(|_| {}));
    settle(&mut runtime);
    runtime.click("settings/save");
    runtime.frame(0.016);
    let UiCommand::SaveSettings { patch } = one(&mut commands) else {
        panic!("a save");
    };
    assert_eq!(
        Value::Object(patch),
        json!({"defaultRuntimeMode": "approval-required", "keepAwakeWhileAgentsWork": false,
               "worktreesDirectory": "/srv/worktrees"})
    );
    store.update(|state| state.set_settings_save(SettingsSave::Saved));
    settle(&mut runtime);
    assert_eq!(
        runtime.state.vm.settings.save,
        SettingsSave::Saved,
        "the footer says it saved"
    );
    runtime.click("settings/theme/Light");
    settle(&mut runtime);
    assert_eq!(runtime.state.theme, t3_ui_rune::app::ThemeChoice::Light);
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
    runtime.click("sidebar/archived");
    settle(&mut runtime);
    drain(&mut commands);
    runtime.click("thread/a1");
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
    runtime.click("sidebar/archived");
    settle(&mut runtime);
    assert!(runtime.presented("sidebar/archived-loading").is_none());
    drain(&mut commands);
    runtime.click("sidebar/archived-offline");
    runtime.frame(0.016);
    assert_eq!(drain(&mut commands), [UiCommand::Reconnect]);

    press(&mut runtime, Key::Command(','), ctrl());
    settle(&mut runtime);
    assert!(
        runtime.presented("settings/theme").is_some(),
        "the theme is local"
    );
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

#[test]
fn the_details_panel_lists_changed_files_and_shows_a_recorded_diff() {
    let store = store();
    store.update(|state| state.set_projection(approval_projection()));
    let (mut runtime, mut commands) = shell_over(store.clone(), (1440.0, 900.0));
    runtime.click("thread/t1");
    settle(&mut runtime);
    drain(&mut commands);
    runtime.click("header/details");
    settle(&mut runtime);
    let inspector = rect(&runtime, "inspector");
    assert_eq!(
        (inspector[0] + inspector[2], inspector[2]),
        (1440.0, 380.0),
        "a 380pt right panel"
    );
    assert_eq!(
        drain(&mut commands),
        [UiCommand::RefreshVcs {
            cwd: "/w/postplan".into()
        }]
    );
    let status: VcsStatusSummary = serde_json::from_value(json!({
        "isRepo": true, "refName": "t3/share-links", "hasWorkingTreeChanges": true,
        "workingTree": {"files": [{"path": "src/links.ts", "insertions": 1, "deletions": 1}],
                        "insertions": 1, "deletions": 1},
        "aheadCount": 2, "behindCount": 0
    }))
    .expect("status");
    store.update(|state| state.set_vcs_status("/w/postplan", status));
    settle(&mut runtime);
    runtime.click("inspector/file/src/links.ts");
    settle(&mut runtime);
    assert!(runtime.presented("inspector/diff").is_some());
    let (_, diff) = runtime
        .state
        .vm
        .inspector
        .as_ref()
        .unwrap()
        .diff
        .clone()
        .unwrap();
    assert_eq!(
        diff.map(|diff| diff.additions),
        Some(1),
        "the thread's own edit of the file"
    );
    runtime.click("inspector/close");
    settle(&mut runtime);
    assert!(runtime.presented("inspector").is_none());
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
    for letter in ['k', 'j', 'i'] {
        press(&mut runtime, Key::Command(letter), ctrl());
    }
    assert_eq!(runtime.state.overlay, Overlay::None);
    assert!(runtime.state.ui.terminal_open && !runtime.state.ui.inspector_open);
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
        runtime.state.panel,
        Some(Panel::Git),
        "the topbar opens it too"
    );
    runtime.click("header/close-panel");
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

    runtime.click("sidebar/keybindings");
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
    press(
        &mut runtime,
        Key::Command('y'),
        Mods {
            shift: true,
            ..ctrl()
        },
    );
    settle(&mut runtime);
    assert_eq!(
        runtime
            .state
            .keys
            .recording
            .as_ref()
            .map(|r| r.captured.clone()),
        Some(vec!["Ctrl".to_owned(), "Shift".to_owned(), "Y".to_owned()]),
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

    runtime.click("sidebar/settings");
    settle(&mut runtime);
    drain(&mut commands);
    runtime.click("settings/open-environments");
    settle(&mut runtime);
    assert_eq!(runtime.state.overlay, Overlay::None);
    assert_eq!(runtime.state.panel, Some(Panel::Environments));
    assert_eq!(
        one(&mut commands),
        UiCommand::DiscoverLive,
        "opening Environments looks for the live ~/.t3 server again"
    );
    assert!(
        runtime.presented("env/local").is_some(),
        "this computer is listed"
    );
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
    runtime.click("sidebar/environment");
    settle(&mut runtime);
    assert_eq!(runtime.state.panel, None, "the connection pill toggles it");
}
