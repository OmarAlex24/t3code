use serde_json::json;

use super::*;
use crate::store::ClientStore;
use crate::test_fixtures::{project_json, projection, snapshot, thread_json};
use crate::wire::ShellStreamItem;
use t3_contracts::DateTimeUtc;

const NOW: i64 = 1_796_649_600_000; // 2026-12-07T13:20:00Z

fn store() -> ClientStore {
    let mut store = ClientStore::new();
    store.apply_shell_item(ShellStreamItem::Snapshot(Box::new(snapshot(
        5,
        &[
            project_json("p1", "postplan", "/w/postplan"),
            project_json("p2", "t3code", "/w/t3code"),
        ],
        &[
            thread_json(
                "old",
                "p1",
                "Require login for uploads",
                &json!({ "updatedAt": "2026-12-07T12:51:00.000Z", "branch": "t3/login" }),
            ),
            thread_json(
                "busy",
                "p2",
                "Built-in Screenshot Cropping",
                &json!({ "status": "running", "updatedAt": "2026-12-07T13:10:00.000Z" }),
            ),
            thread_json(
                "done",
                "p2",
                "Disk and RAM check",
                &json!({
                    "status": "completed",
                    "lastVisitedAt": "2026-12-07T12:00:00.000Z",
                    "latestRunCompletedAt": "2026-12-07T13:00:00.000Z",
                    "updatedAt": "2026-12-07T13:00:00.000Z"
                }),
            ),
            thread_json(
                "settled",
                "p1",
                "Settled one",
                &json!({ "settledOverride": "settled", "settledAt": "2026-12-06T10:00:00.000Z" }),
            ),
            thread_json(
                "child",
                "p1",
                "Subagent",
                &json!({ "lineage": { "parentThreadId": "busy", "relationshipToParent": "subagent", "rootThreadId": "busy" } }),
            ),
        ],
    ))));
    store
}

#[test]
fn monograms_follow_the_web_rules() {
    let cases = [
        ("postplan", "PN"),
        ("t3code", "T3"),
        ("harbor-api", "HA"),
        ("fieldnotes", "FS"),
        ("dotfiles", "DS"),
        ("x", "XX"),
        ("", "PR"),
        ("  my cool app ", "MA"),
        // `projectMonogram.test.ts`.
        ("Paseo", "PO"),
        ("OpenLess", "OS"),
        ("Auto Monogram", "AM"),
        ("web2 app", "W2"),
        ("Café Ünïcode", "CÜ"),
        ("健康顾问", "健"),
        ("定时任务与编排", "定"),
        ("ひらがな", "ひ"),
        ("カタカナ", "カ"),
        ("건강 상담", "건"),
        ("〆切管理", "〆"),
        ("ー長", "ー"),
        ("か\u{309A}な", "か\u{309A}"),
        ("東京", "東"),
        ("서울", "서"),
        // NFKC folds full-width letters before anything else.
        ("ｈａｒｂｏｒ－ａｐｉ", "HA"),
        ("straße", "SE"),
    ];
    for (name, expected) in cases {
        assert_eq!(project_monogram(name), expected, "case {name:?}");
    }
    assert_eq!(cases.len(), 25);
}

#[test]
fn project_colours_are_stable_and_spread() {
    assert_eq!(
        ProjectColor::for_name("postplan"),
        ProjectColor::for_name(" Postplan ")
    );
    assert_eq!(
        ProjectColor::for_name("postplan"),
        ProjectColor::for_name("ｐｏｓｔｐｌａｎ"),
        "NFKC before hashing, like projectIdentity.ts"
    );
    let colours: HashSet<_> = [
        "postplan",
        "t3code",
        "harbor",
        "dotfiles",
        "fieldnotes",
        "t3x",
    ]
    .iter()
    .map(|name| format!("{:?}", ProjectColor::for_name(name)))
    .collect();
    assert!(colours.len() >= 3, "names spread over colours: {colours:?}");
}

#[test]
fn labels_read_like_the_web_client() {
    assert_eq!(age_label(10_000), "now");
    assert_eq!(age_label(7 * 60_000), "7m");
    assert_eq!(age_label(3 * 3_600_000), "3h");
    assert_eq!(age_label(2 * 86_400_000), "2d");
    assert_eq!(age_label(15 * 86_400_000), "2w");
    let durations = [
        (-5, "0ms"),
        (0, "1ms"),
        (450, "450ms"),
        (2_000, "2s"),
        (2_340, "2.3s"),
        (9_960, "10s"),
        (20_400, "20s"),
        (59_600, "1m 0s"),
        (134_000, "2m 14s"),
        (3_600_000, "1h"),
        (3_605_000, "1h 5s"),
        (3_780_000, "1h 3m 0s"),
    ];
    for (millis, expected) in durations {
        assert_eq!(duration_label(millis), expected, "case {millis}ms");
    }
    assert_eq!(durations.len(), 12);
}

#[test]
fn the_sidebar_splits_the_inbox_from_working_and_keeps_rows_in_list_order() {
    let store = store();
    let ui = UiState {
        selected_thread: Some("done".into()),
        ..UiState::default()
    };
    let model = AppViewModel::derive(&store, &ui, NOW);
    let ids = |rows: &[SidebarRow]| {
        rows.iter()
            .map(|row| row.thread_id.clone())
            .collect::<Vec<_>>()
    };
    let rows: Vec<(&str, RowStatus, &str)> = model
        .sidebar
        .rows
        .iter()
        .map(|row| (row.thread_id.as_str(), row.status, row.meta.as_str()))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("done", RowStatus::Done, "Done"),
            ("old", RowStatus::Idle, "29m"),
            ("busy", RowStatus::Working, "Working"),
        ],
        "the inbox, then Working; the subagent stays under its parent"
    );
    assert_eq!(ids(&model.sidebar.inbox), ["done", "old"]);
    assert_eq!(model.sidebar.working_count, 1);
    assert!(
        model.sidebar.working.is_empty(),
        "Working is folded by default, as on the web"
    );
    assert_eq!(model.sidebar.settled_count, 1);
    assert!(model.sidebar.settled.is_empty());
    let old = &model.sidebar.rows[1];
    assert_eq!(old.badge.monogram, "PN");
    assert_eq!(
        old.repo_slug, "postplan",
        "no repository: the project's title"
    );
    assert_eq!(
        old.environment_label, "This computer",
        "the environment's label, not the branch"
    );
    assert!(model.sidebar.rows[0].selected);
    assert!(!model.sidebar.rows[2].selected);
}

/// A store whose threads land in every section the web client's `partitionThreadList` knows.
/// Each spec is a thread's overrides; `"running": true` starts from a live run.
fn sections_store() -> ClientStore {
    let running = json!({
        "status": "running", "latestRunId": "run", "activeRunId": "run",
        "latestRunRequestedAt": "2026-12-07T12:00:00.000Z",
    });
    let specs = json!([
        { "id": "pin-b", "pinnedAt": "2026-12-07T09:00:00.000Z", "pinOrderKey": "a1" },
        { "id": "pin-a", "pinnedAt": "2026-12-07T09:30:00.000Z", "pinOrderKey": "a0" },
        { "id": "pin-run", "running": true, "pinnedAt": "2026-12-07T08:00:00.000Z" },
        { "id": "run-old", "running": true,
          "latestUserAuthoredMessageAt": "2026-12-07T12:10:00.000Z" },
        { "id": "run-new", "running": true,
          "latestUserAuthoredMessageAt": "2026-12-07T12:40:00.000Z" },
        { "id": "parked", "status": "completed", "latestRunId": "run",
          "latestRunCompletedAt": "2026-12-07T12:30:00.000Z",
          "pendingBackgroundTasks": [{ "taskId": "t", "kind": "subagent" }] },
        { "id": "refresh", "running": true, "status": "waiting",
          "pendingRuntimeRequest": { "kind": "auth_refresh", "createdAt": "2026-12-07T12:50:00.000Z" } },
        { "id": "approve", "running": true, "status": "waiting",
          "pendingRuntimeRequest": { "kind": "command", "createdAt": "2026-12-07T13:15:00.000Z" } },
        { "id": "question", "running": true, "status": "waiting",
          "pendingRuntimeRequest": { "kind": "user_input", "createdAt": "2026-12-07T13:05:00.000Z" } },
        { "id": "failed", "status": "failed", "latestRunId": "run",
          "latestRunCompletedAt": "2026-12-07T12:20:00.000Z" },
        { "id": "finished", "status": "completed", "latestRunId": "run",
          "lastVisitedAt": "2026-12-07T12:59:00.000Z",
          "latestRunCompletedAt": "2026-12-07T13:00:00.000Z" },
        { "id": "planned", "status": "completed", "interactionMode": "plan",
          "hasActionableProposedPlan": true, "latestRunId": "run",
          "latestRunCompletedAt": "2026-12-07T11:00:00.000Z" },
        { "id": "coordinator", "running": true },
        { "id": "sub", "running": true, "status": "waiting",
          "lineage": { "parentThreadId": "coordinator", "rootThreadId": "coordinator",
                       "relationshipToParent": "subagent" },
          "pendingRuntimeRequest": { "kind": "command", "createdAt": "2026-12-07T12:55:00.000Z" } },
        { "id": "settled-pin", "settledOverride": "settled",
          "settledAt": "2026-12-07T11:30:00.000Z", "pinnedAt": "2026-12-07T08:00:00.000Z" },
        { "id": "settled-old", "settledOverride": "settled",
          "settledAt": "2026-12-06T10:00:00.000Z" },
        { "id": "unsettled", "settledOverride": "active", "settledAt": "2026-12-06T09:00:00.000Z",
          "unsettledAt": "2026-12-07T12:45:00.000Z" },
    ]);
    let threads: Vec<serde_json::Value> = specs
        .as_array()
        .into_iter()
        .flatten()
        .map(|spec| {
            let mut overrides = if spec["running"] == true {
                running.clone()
            } else {
                json!({})
            };
            for (key, value) in spec.as_object().into_iter().flatten() {
                if key != "running" {
                    overrides[key] = value.clone();
                }
            }
            let id = spec["id"].as_str().unwrap_or_default();
            thread_json(id, "p1", id, &overrides)
        })
        .collect();
    let mut store = ClientStore::new();
    store.apply_shell_item(ShellStreamItem::Snapshot(Box::new(snapshot(
        5,
        &[project_json("p1", "postplan", "/w/postplan")],
        &threads,
    ))));
    store
}

fn section_ids(rows: &[SidebarRow]) -> Vec<&str> {
    rows.iter().map(|row| row.thread_id.as_str()).collect()
}

#[test]
fn threads_fall_into_the_web_clients_sections_in_its_orders() {
    let store = sections_store();
    let ui = UiState {
        working_open: true,
        settled_open: true,
        ..UiState::default()
    };
    let sidebar = AppViewModel::derive(&store, &ui, NOW).sidebar;
    assert_eq!(
        section_ids(&sidebar.pinned),
        ["pin-a", "pin-b", "pin-run"],
        "pinned by the user's order, unordered ones after; pinning outranks working"
    );
    assert_eq!(
        section_ids(&sidebar.inbox),
        [
            "approve",
            "question",
            "finished",
            "unsettled",
            "failed",
            "coordinator",
            "planned"
        ],
        "the inbox by when each thread came back: asking, finishing, un-settling, failing"
    );
    assert_eq!(
        section_ids(&sidebar.working),
        ["run-new", "run-old", "refresh", "parked"],
        "Working by the user's latest message; an auth refresh and awaited background work \
         stay working"
    );
    assert_eq!(sidebar.working_count, 4);
    assert_eq!(
        section_ids(&sidebar.settled),
        ["settled-pin", "settled-old"],
        "settling outranks pinning; settled newest first"
    );
    assert_eq!(
        section_ids(&sidebar.rows),
        [
            "pin-a",
            "pin-b",
            "pin-run",
            "approve",
            "question",
            "finished",
            "unsettled",
            "failed",
            "coordinator",
            "planned",
            "run-new",
            "run-old",
            "refresh",
            "parked"
        ],
        "rows keep every unsettled root thread in list order"
    );
    let shelf_off = UiState {
        working_shelf_off: true,
        ..ui
    };
    let sidebar = AppViewModel::derive(&store, &shelf_off, NOW).sidebar;
    assert_eq!(sidebar.working_count, 0, "Working section off: no shelf");
    let inbox = section_ids(&sidebar.inbox);
    for working in ["run-new", "run-old", "refresh", "parked"] {
        assert!(inbox.contains(&working), "{working} stays in the inbox");
    }
}

#[test]
fn waiting_on_the_user_marks_a_row_and_a_subagents_approval_reaches_its_parent() {
    let store = sections_store();
    let sidebar = AppViewModel::derive(&store, &UiState::default(), NOW).sidebar;
    let row = |id: &str| {
        sidebar
            .rows
            .iter()
            .find(|row| row.thread_id == id)
            .unwrap_or_else(|| panic!("{id} is listed"))
    };
    for id in ["approve", "question", "failed", "coordinator"] {
        assert!(row(id).needs_attention, "{id} waits on the user");
    }
    for id in [
        "finished", "run-new", "refresh", "parked", "pin-a", "planned",
    ] {
        assert!(!row(id).needs_attention, "{id} does not");
    }
    assert_eq!(
        (row("coordinator").status, row("coordinator").meta.as_str()),
        (RowStatus::Approval, "Approval"),
        "the parent reads as its subagent's approval"
    );
    assert!(row("pin-a").is_pinned && row("pin-run").is_pinned);
    assert!(!row("approve").is_pinned);
    assert_eq!(
        (row("finished").status, row("finished").meta.as_str()),
        (RowStatus::Done, "Done"),
        "a completion after the last visit reads Done"
    );

    assert_eq!(row("question").meta, "Input", "a question reads Input");
    assert_eq!(
        (row("refresh").status, row("refresh").meta.as_str()),
        (RowStatus::Working, "Working"),
        "an auth refresh asks nobody"
    );
}

#[test]
fn folded_sections_still_show_the_open_thread() {
    let store = sections_store();
    let folded = |selected: &str| {
        let ui = UiState {
            selected_thread: Some(selected.into()),
            ..UiState::default()
        };
        AppViewModel::derive(&store, &ui, NOW).sidebar
    };
    let sidebar = folded("run-old");
    assert_eq!(section_ids(&sidebar.working), ["run-old"]);
    assert!(sidebar.working[0].selected);
    assert!(sidebar.settled.is_empty());
    let sidebar = folded("settled-old");
    assert!(sidebar.working.is_empty());
    assert_eq!(section_ids(&sidebar.settled), ["settled-old"]);
    assert_eq!(
        sidebar.settled[0].meta, "1d",
        "a settled row's age counts from when it settled"
    );
}

#[test]
fn rows_name_the_provider_driver_the_server_lists() {
    let store = sections_store();
    let providers = ProviderSummary::list(&[json!({
        "instanceId": "devReplay", "driver": "replay", "displayName": "Replay",
        "enabled": true, "status": "ready", "models": []
    })]);
    let sidebar = sidebar::sidebar(&store, &UiState::default(), &providers, NOW);
    let kind = |id: &str| {
        sidebar
            .rows
            .iter()
            .find(|row| row.thread_id == id)
            .unwrap_or_else(|| panic!("{id} is listed"))
            .provider_kind
            .clone()
    };
    assert_eq!(
        kind("unsettled").as_deref(),
        Some("replay"),
        "before a run, the model's provider"
    );
    assert_eq!(
        kind("finished"),
        None,
        "its runtime's provider is not listed"
    );
}

#[test]
fn the_conversation_follows_the_selection_and_its_projection() {
    let mut store = store();
    let ui = UiState {
        selected_thread: Some("busy".into()),
        terminal_open: true,
        terminal_id: "default".into(),
        ..UiState::default()
    };
    let model = AppViewModel::derive(&store, &ui, NOW);
    let conversation = model.conversation.expect("the open thread");
    assert_eq!(conversation.title, "Built-in Screenshot Cropping");
    assert_eq!(conversation.project_title, "t3code");
    assert_eq!(conversation.cwd.as_deref(), Some("/w/t3code"));
    assert!(!conversation.loaded);
    assert!(model.composer.running);
    assert!(!model.composer.enabled, "not live yet");
    assert_eq!(model.composer.model_label, "Showcase");
    assert!(model.terminal.is_none(), "no session yet");
    assert_eq!(conversation.load_error, None);

    store.set_projection_error("busy", "HTTP 500".into());
    let model = AppViewModel::derive(&store, &ui, NOW);
    let conversation = model.conversation.expect("the open thread");
    assert!(!conversation.loaded);
    assert_eq!(conversation.load_error.as_deref(), Some("HTTP 500"));

    store.set_connection(ConnectionStatus::Live);
    store.set_projection(projection("busy"));
    let model = AppViewModel::derive(&store, &ui, NOW);
    assert!(model.composer.enabled);
    let conversation = model.conversation.expect("the open thread");
    assert!(conversation.loaded);
    assert_eq!(
        conversation.load_error, None,
        "the projection that landed clears it"
    );
    assert!(
        conversation
            .entries
            .iter()
            .any(|entry| matches!(entry, TimelineEntry::User { .. })),
        "the golden projection has a user message: {:?}",
        conversation.entries
    );
}

#[test]
fn an_archived_thread_opens_its_conversation() {
    let mut store = store();
    store.set_archived(&crate::wire::ArchivedShellSnapshot {
        schema_version: 1,
        snapshot_sequence: 6,
        projects: Vec::new(),
        threads: vec![crate::test_fixtures::thread(
            "gone",
            "p1",
            "Archived work",
            &json!({ "archivedAt": "2026-12-06T10:00:00.000Z" }),
        )],
    });
    let ui = UiState {
        selected_thread: Some("gone".into()),
        archived_open: true,
        ..UiState::default()
    };
    let conversation = AppViewModel::derive(&store, &ui, NOW)
        .conversation
        .expect("an archived thread is still a conversation");
    assert_eq!(conversation.title, "Archived work");
    assert_eq!(conversation.cwd.as_deref(), Some("/w/postplan"));
    assert!(!conversation.loaded);
    store.set_projection(projection("gone"));
    let conversation = AppViewModel::derive(&store, &ui, NOW)
        .conversation
        .expect("the open thread");
    assert!(conversation.loaded, "its projection renders");
}

#[test]
fn the_timeline_maps_items_and_announces_completed_runs() {
    let items = vec![
        json!({"id": "u1", "type": "user_message", "runId": "r1", "text": "Fix the build"}),
        json!({"id": "c1", "type": "command_execution", "runId": "r1", "status": "completed",
               "input": "cargo test\n--all", "output": "running 3 tests\nok\nok\nok\n", "exitCode": 0}),
        json!({"id": "f1", "type": "file_change", "runId": "r1", "status": "completed",
               "fileName": "src/lib.rs", "additions": 12, "deletions": 3}),
        json!({"id": "x1", "type": "command_execution", "runId": "r1", "status": "completed",
               "input": "false", "exitCode": 1}),
        json!({"id": "s1", "type": "subagent", "runId": "r1", "status": "completed",
               "title": "Subagent: /root/fix_ci_job", "driver": "codex",
               "result": "- Fixed [the job](https://ci.example/1) in `ci.yml`",
               "progress": "Reading logs", "childThreadId": "child-1",
               "startedAt": "2026-01-01T00:00:00.000Z", "completedAt": "2026-01-01T00:00:42.000Z"}),
        json!({"id": "a1", "type": "assistant_message", "runId": "r1", "text": "Fixed.", "streaming": false}),
        json!({"id": "n1", "type": "notification", "runId": "r1"}),
        json!({"id": "e1", "type": "error", "runId": "r2", "message": "Rate limited"}),
        json!({"id": "a2", "type": "assistant_message", "runId": "r2", "text": "", "streaming": true}),
    ];
    let entries = timeline_from_items(&items, &[("r1".into(), 20_400)], &[], Some("/w/postplan"));
    let kinds: Vec<String> = entries
        .iter()
        .map(|entry| match entry {
            TimelineEntry::User { id, .. }
            | TimelineEntry::Assistant { id, .. }
            | TimelineEntry::Reasoning { id, .. }
            | TimelineEntry::WorkedFor { id, .. }
            | TimelineEntry::Notice { id, .. } => id.clone(),
            TimelineEntry::Tool(card) => card.id.clone(),
            TimelineEntry::Subagent(card) => card.id.clone(),
            TimelineEntry::Approval(card) => card.id.clone(),
            TimelineEntry::UserInput(card) => card.id.clone(),
        })
        .collect();
    assert_eq!(
        kinds,
        vec!["u1", "r1", "c1", "f1", "x1", "s1", "a1", "e1", "a2"]
    );
    let TimelineEntry::Subagent(subagent) = &entries[5] else {
        panic!("a subagent card");
    };
    assert_eq!(
        (
            subagent.title.as_str(),
            subagent.state,
            subagent.detail.as_deref()
        ),
        (
            "Fix Ci Job",
            SubagentState::Completed,
            Some("Fixed the job in ci.yml")
        ),
        "a settled subagent shows its result as one plain line"
    );
    assert_eq!(subagent.elapsed_ms(0), Some(42_000));
    assert_eq!(subagent.child_thread_id.as_deref(), Some("child-1"));
    assert_eq!(
        entries[1],
        TimelineEntry::WorkedFor {
            id: "r1".into(),
            label: "Worked for 20s".into()
        }
    );
    let TimelineEntry::Tool(command) = &entries[2] else {
        panic!("a command card");
    };
    assert_eq!(command.label, "Ran cargo");
    assert_eq!(command.command.as_deref(), Some("cargo test\n--all"));
    assert_eq!(command.output, vec!["running 3 tests", "ok", "ok", "ok"]);
    assert_eq!(command.state, ToolState::Done);
    let TimelineEntry::Tool(file) = &entries[3] else {
        panic!("a file card");
    };
    assert_eq!((file.additions, file.deletions), (Some(12), Some(3)));
    let TimelineEntry::Tool(failed) = &entries[4] else {
        panic!("a failed command");
    };
    assert_eq!(failed.state, ToolState::Failed);
    assert!(matches!(
        &entries[7],
        TimelineEntry::Notice {
            tone: Tone::Error,
            ..
        }
    ));
    assert!(matches!(
        &entries[8],
        TimelineEntry::Assistant {
            streaming: true,
            ..
        }
    ));
}

#[test]
fn request_items_become_cards_and_file_changes_carry_their_diff() {
    let items = vec![
        json!({"id": "f1", "type": "file_change", "runId": "r1", "status": "completed",
               "fileName": "/w/postplan/src/links.ts",
               "diffStr": "--- a/src/links.ts\n+++ b/src/links.ts\n@@ -1 +1,2 @@\n-a\n+b\n+c\n"}),
        json!({"id": "ap1", "type": "approval_request", "runId": "r1", "status": "running",
               "requestId": "req-1", "requestKind": "command", "prompt": "pnpm test"}),
        json!({"id": "q1", "type": "user_input_request", "runId": "r1", "status": "running",
               "requestId": "req-2", "questions": [{"id": "scope", "header": "Scope",
               "question": "Which package?", "options": [{"label": "web", "description": "The web app"}]}]}),
    ];
    let requests = [
        json!({"id": "req-1", "kind": "command", "status": "pending",
               "responseCapability": {"type": "live", "providerSessionId": "s"}}),
        json!({"id": "req-2", "kind": "user_input", "status": "pending",
               "responseCapability": {"type": "live", "providerSessionId": "s"}}),
        json!({"id": "req-3", "kind": "file-change", "status": "pending",
               "responseCapability": {"type": "live", "providerSessionId": "s"}}),
    ];
    let entries = timeline_from_items(&items, &[], &requests, Some("/w/postplan"));
    let TimelineEntry::Tool(file) = &entries[0] else {
        panic!("a file card");
    };
    let diff = file.diff.as_ref().expect("the diffStr diff");
    assert_eq!(
        (file.additions, file.deletions),
        (Some(2), Some(1)),
        "counted from the diff"
    );
    assert_eq!(card_diff(diff).lines.len(), diff.lines.len().min(14));
    let TimelineEntry::Approval(approval) = &entries[1] else {
        panic!("an approval card");
    };
    assert_eq!(approval.detail.as_deref(), Some("pnpm test"));
    assert!(approval.state.is_open());
    let TimelineEntry::UserInput(question) = &entries[2] else {
        panic!("a question card");
    };
    assert_eq!(question.questions[0].options[0].value, "web");
    let TimelineEntry::Approval(orphan) = &entries[3] else {
        panic!("a pending request with no item still gets a card");
    };
    assert_eq!(orphan.request_id, "req-3");
    assert_eq!(orphan.title, "File change approval");
}

#[test]
fn derivation_reuses_an_unchanged_timeline_and_refreshes_the_terminal_alone() {
    let mut store = store();
    store.set_connection(ConnectionStatus::Live);
    store.set_projection(projection("busy"));
    let ui = UiState {
        selected_thread: Some("busy".into()),
        terminal_open: true,
        terminal_id: "term".into(),
        inspector_open: true,
        settled_open: true,
        archived_open: true,
        ..UiState::default()
    };
    let mut cache = ViewModelCache::default();
    let first = AppViewModel::derive_cached(&store, &ui, NOW, &mut cache);
    store.set_connection(ConnectionStatus::Connecting);
    let second = AppViewModel::derive_cached(&store, &ui, NOW, &mut cache);
    let entries = |model: &AppViewModel| Arc::clone(&model.conversation.as_ref().unwrap().entries);
    assert!(
        Arc::ptr_eq(&entries(&first), &entries(&second)),
        "an unchanged projection is not rebuilt"
    );
    let inspector = second.inspector.as_ref().expect("the details card");
    assert!(!inspector.loaded, "no vcs status yet");
    assert_eq!(
        inspector.quick_action.hint.as_deref(),
        Some("Git status is unavailable."),
        "the split waits on the status"
    );

    let mut model = second;
    assert!(model.terminal.is_none());
    store.apply_terminal_event(
        "busy",
        "term",
        crate::wire::TerminalStreamEvent::Snapshot(
            serde_json::from_value(json!({
                "threadId": "busy", "terminalId": "term", "cwd": "/w", "status": "running",
                "pid": 1, "history": "\u{1b}[32mok\u{1b}[0m\r\n", "exitCode": null, "label": "zsh"
            }))
            .unwrap(),
        ),
    );
    model.refresh_terminal(&store, &ui);
    let drawer = model.terminal.expect("the drawer");
    assert_eq!(drawer.title, "zsh");
    assert_eq!(drawer.lines[0].text(), "ok");
}

/// One thread per `spec`, each a set of shell overrides, in project `p1`.
fn store_of(specs: &serde_json::Value) -> ClientStore {
    let threads: Vec<serde_json::Value> = specs
        .as_array()
        .into_iter()
        .flatten()
        .map(|spec| {
            let id = spec["id"].as_str().unwrap_or_default();
            // The golden shell sample has a guest message waiting, which wakes any snooze.
            let mut overrides = json!({ "pendingGuestMessageCount": 0 });
            for (key, value) in spec.as_object().into_iter().flatten() {
                overrides[key] = value.clone();
            }
            thread_json(id, "p1", id, &overrides)
        })
        .collect();
    let mut store = ClientStore::new();
    store.apply_shell_item(ShellStreamItem::Snapshot(Box::new(snapshot(
        5,
        &[project_json("p1", "postplan", "/w/postplan")],
        &threads,
    ))));
    store
}

fn ids_in(sidebar: &SidebarModel) -> [Vec<&str>; 4] {
    [
        section_ids(&sidebar.inbox),
        section_ids(&sidebar.working),
        section_ids(&sidebar.snoozed),
        section_ids(&sidebar.settled),
    ]
}

fn every_shelf_open() -> UiState {
    UiState {
        working_open: true,
        snoozed_open: true,
        settled_open: true,
        ..UiState::default()
    }
}

#[test]
fn only_a_settled_override_settles_as_the_web_list_reads_it() {
    let store = store_of(&json!([
        { "id": "override", "settledOverride": "settled", "settledAt": "2026-12-06T10:00:00.000Z" },
        { "id": "late", "settledOverride": "settled", "settledAt": "2026-12-06T13:00:00.000Z" },
        { "id": "dated", "settledAt": "2026-12-06T11:00:00.000Z" },
        { "id": "kept", "settledOverride": "active", "settledAt": "2026-12-06T12:00:00.000Z" },
        { "id": "fresh" },
    ]));
    let sidebar = AppViewModel::derive(&store, &every_shelf_open(), NOW).sidebar;
    let [mut inbox, _, _, settled] = ids_in(&sidebar);
    assert_eq!(settled, ["late", "override"], "newest settle first");
    inbox.sort_unstable();
    assert_eq!(
        inbox,
        ["dated", "fresh", "kept"],
        "a settledAt without the override, or an `active` one, stays in the inbox"
    );
    assert_eq!(sidebar.settled_count, 2);
}

/// The dogfooded `Settled 521` against Nightly's `639` on one server: forks were dropped with
/// subagents. `isListedThreadLineage` hides subagents, side chats and workflow steps only.
#[test]
fn forks_list_and_count_while_subagents_side_chats_and_workflow_steps_never_do() {
    let settled = |lineage: serde_json::Value| json!({ "settledOverride": "settled", "settledAt": "2026-12-06T10:00:00.000Z", "lineage": lineage });
    let mut specs = vec![];
    for (id, lineage) in [
        (
            "root",
            json!({ "parentThreadId": null, "relationshipToParent": null, "rootThreadId": "root" }),
        ),
        (
            "fork",
            json!({ "parentThreadId": "root", "relationshipToParent": "fork", "rootThreadId": "root" }),
        ),
        (
            "child",
            json!({ "parentThreadId": "root", "relationshipToParent": "subagent", "rootThreadId": "root" }),
        ),
        (
            "aside",
            json!({ "parentThreadId": "root", "relationshipToParent": null, "rootThreadId": "root", "sideChat": true }),
        ),
        (
            "step",
            json!({ "parentThreadId": null, "relationshipToParent": null, "rootThreadId": "step", "workflowStep": true }),
        ),
    ] {
        let mut spec = settled(lineage);
        spec["id"] = json!(id);
        specs.push(spec);
    }
    specs.push(json!({
        "id": "open-fork",
        "lineage": { "parentThreadId": "root", "relationshipToParent": "fork", "rootThreadId": "root" },
    }));
    let store = store_of(&serde_json::Value::Array(specs));
    let sidebar = AppViewModel::derive(&store, &every_shelf_open(), NOW).sidebar;
    let [inbox, _, _, mut settled] = ids_in(&sidebar);
    settled.sort_unstable();
    assert_eq!(settled, ["fork", "root"]);
    assert_eq!(sidebar.settled_count, 2);
    assert_eq!(
        inbox,
        ["open-fork"],
        "an unsettled fork is a thread of its own"
    );
}

#[test]
fn a_snooze_hides_the_thread_until_its_wake_unless_it_raises_its_hand() {
    let wake = "2026-12-07T14:00:00.000Z";
    let snoozed_at = "2026-12-07T13:00:00.000Z";
    let store = store_of(&json!([
        { "id": "later", "snoozedUntil": "2026-12-07T15:00:00.000Z", "snoozedAt": snoozed_at },
        { "id": "soon", "snoozedUntil": wake, "snoozedAt": snoozed_at },
        { "id": "forever", "snoozedUntil": "9999-12-31T23:59:59.000Z", "snoozedAt": snoozed_at },
        { "id": "past", "snoozedUntil": "2026-12-07T13:10:00.000Z", "snoozedAt": snoozed_at },
        { "id": "approval", "snoozedUntil": wake, "snoozedAt": snoozed_at,
          "status": "waiting", "latestRunId": "run",
          "pendingRuntimeRequest": { "kind": "command", "createdAt": "2026-12-07T13:15:00.000Z" } },
        { "id": "asked-before", "snoozedUntil": wake, "snoozedAt": snoozed_at,
          "status": "waiting", "latestRunId": "run",
          "pendingRuntimeRequest": { "kind": "user_input", "createdAt": "2026-12-07T12:50:00.000Z" } },
        { "id": "asked-after", "snoozedUntil": wake, "snoozedAt": snoozed_at,
          "status": "waiting", "latestRunId": "run",
          "pendingRuntimeRequest": { "kind": "user_input", "createdAt": "2026-12-07T13:05:00.000Z" } },
        { "id": "failed-after", "snoozedUntil": wake, "snoozedAt": snoozed_at,
          "status": "failed", "latestRunId": "run",
          "latestRunCompletedAt": "2026-12-07T13:12:00.000Z" },
        { "id": "failed-before", "snoozedUntil": wake, "snoozedAt": snoozed_at,
          "status": "failed", "latestRunId": "run",
          "latestRunCompletedAt": "2026-12-07T12:40:00.000Z" },
        { "id": "guest", "snoozedUntil": wake, "snoozedAt": snoozed_at,
          "pendingGuestMessageCount": 1 },
    ]));
    let sidebar = AppViewModel::derive(&store, &every_shelf_open(), NOW).sidebar;
    let [inbox, _, snoozed, _] = ids_in(&sidebar);
    assert_eq!(
        snoozed,
        ["soon", "asked-before", "failed-before", "later", "forever"],
        "soonest wake first; a question already pending when snoozed waits too"
    );
    for woken in ["past", "approval", "asked-after", "failed-after", "guest"] {
        assert!(inbox.contains(&woken), "{woken} is back in the inbox");
    }
    assert_eq!(sidebar.snoozed_count, 5);
    assert_eq!(
        sidebar.next_snooze_wake,
        Some(DateTimeUtc::parse(wake).unwrap().epoch_millis())
    );
    let meta = |id: &str| {
        sidebar
            .snoozed
            .iter()
            .find(|row| row.thread_id == id)
            .map(|row| row.meta.clone())
    };
    assert_eq!(
        meta("soon").as_deref(),
        Some("40m"),
        "the row says when it wakes"
    );
    assert_eq!(meta("later").as_deref(), Some("2h"));
    assert_eq!(meta("forever").as_deref(), Some("∞"));

    let at_wake = DateTimeUtc::parse(wake).unwrap().epoch_millis();
    let sidebar = AppViewModel::derive(&store, &every_shelf_open(), at_wake).sidebar;
    let [inbox, _, snoozed, _] = ids_in(&sidebar);
    assert!(!snoozed.contains(&"soon"), "the wake has come");
    assert!(
        inbox.contains(&"soon"),
        "and the thread is back in the inbox"
    );
    assert_eq!(snoozed, ["later", "forever"]);

    let folded = AppViewModel::derive(&store, &UiState::default(), NOW).sidebar;
    assert!(folded.snoozed.is_empty(), "Snoozed is folded by default");
    assert_eq!(folded.snoozed_count, 5);
}

#[test]
fn snoozing_outranks_settling_and_pinning() {
    let store = store_of(&json!([
        { "id": "both", "snoozedUntil": "2026-12-08T09:00:00.000Z",
          "settledOverride": "settled", "settledAt": "2026-12-06T10:00:00.000Z",
          "pinnedAt": "2026-12-07T08:00:00.000Z" },
    ]));
    let sidebar = AppViewModel::derive(&store, &every_shelf_open(), NOW).sidebar;
    assert_eq!(section_ids(&sidebar.snoozed), ["both"]);
    assert!(sidebar.settled.is_empty() && sidebar.pinned.is_empty());
}

#[test]
fn only_a_thread_nobody_waits_on_can_snooze() {
    let store = store_of(&json!([
        { "id": "idle" },
        { "id": "approval", "status": "waiting", "latestRunId": "run",
          "pendingRuntimeRequest": { "kind": "command", "createdAt": "2026-12-07T13:15:00.000Z" } },
        { "id": "question", "status": "waiting", "latestRunId": "run",
          "pendingRuntimeRequest": { "kind": "user_input", "createdAt": "2026-12-07T13:15:00.000Z" } },
        { "id": "queued", "status": "queued", "latestRunId": "run" },
        { "id": "just-sent", "latestUserMessageAt": "2026-12-07T13:19:00.000Z" },
    ]));
    let sidebar = AppViewModel::derive(&store, &every_shelf_open(), NOW).sidebar;
    let can = |id: &str| {
        sidebar
            .rows
            .iter()
            .find(|row| row.thread_id == id)
            .is_some_and(|row| row.can_snooze)
    };
    assert!(can("idle"));
    assert!(can("question"), "a question can wait");
    for id in ["approval", "queued", "just-sent"] {
        assert!(!can(id), "{id} cannot snooze yet");
    }
}

#[test]
fn snooze_presets_wake_after_their_durations_or_never() {
    let presets = snooze_presets(NOW);
    let wakes: Vec<(&str, &str)> = presets
        .iter()
        .map(|preset| (preset.label, preset.snoozed_until.as_str()))
        .collect();
    assert_eq!(
        wakes,
        [
            ("In 1 hour", "2026-12-07T14:20:00.000Z"),
            ("In 3 hours", "2026-12-07T16:20:00.000Z"),
            ("In 1 day", "2026-12-08T13:20:00.000Z"),
            ("Indefinitely", "9999-12-31T23:59:59.000Z"),
        ]
    );
}

#[test]
fn a_row_names_its_repository_its_environment_and_its_provider() {
    let mut with_identity = project_json("p1", "t3code", "/w/t3code");
    with_identity["repositoryIdentity"] = json!({
        "canonicalKey": "github.com/pingdotgg/t3code",
        "locator": { "source": "git-remote", "remoteName": "origin",
                     "remoteUrl": "git@github.com:pingdotgg/t3code.git" },
        "displayName": "pingdotgg/t3code", "owner": "pingdotgg", "name": "t3code",
    });
    let mut fork = project_json("p2", "t3code-fork", "/w/fork");
    fork["repositoryIdentity"] = json!({
        "canonicalKey": "github.com/pingdotgg/t3code",
        "locator": { "source": "git-remote", "remoteName": "upstream",
                     "remoteUrl": "git@github.com:pingdotgg/t3code.git" },
        "displayName": "pingdotgg/t3code",
        "origin": { "canonicalKey": "github.com/omaralex24/t3code",
                    "remoteUrl": "git@github.com:OmarAlex24/t3code.git",
                    "displayName": "OmarAlex24/t3code" },
    });
    let mut renamed = project_json("p3", "Panel", "/w/panel");
    renamed["hasCustomTitle"] = json!(true);
    renamed["repositoryIdentity"] = json!({
        "canonicalKey": "github.com/omaralex24/webservice_panel",
        "locator": { "source": "git-remote", "remoteName": "origin",
                     "remoteUrl": "git@github.com:OmarAlex24/webservice_panel.git" },
        "displayName": "OmarAlex24/webservice_panel",
    });
    let plain = project_json("p4", "scratch", "/w/scratch");
    let mut store = ClientStore::new();
    store.apply_shell_item(ShellStreamItem::Snapshot(Box::new(snapshot(
        5,
        &[with_identity, fork, renamed, plain],
        &[
            thread_json(
                "a",
                "p1",
                "A",
                &json!({ "modelSelection":
                { "instanceId": "claudeAgent", "model": "claude-opus-5-5" } }),
            ),
            thread_json("b", "p2", "B", &json!({})),
            thread_json("c", "p3", "C", &json!({})),
            thread_json("d", "p4", "D", &json!({})),
            thread_json("e", "gone", "E", &json!({})),
        ],
    ))));
    let golden = t3_parity_harness::load_golden_json("contracts/auth_server.json");
    let mut config = golden["schemas"]["ServerConfig"]["samples"]
        .as_array()
        .and_then(|samples| samples.iter().find(|sample| sample["name"] == "minimal"))
        .map(|sample| sample["output"].clone())
        .expect("a server config sample");
    config["environment"]["label"] = json!("Omar's MacBook Pro");
    config["environment"]["platform"]["machine"] = json!("laptop");
    config["providers"] = json!([{
        "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
        "enabled": true, "installed": true, "status": "ready",
        "auth": { "status": "authenticated" }, "models": []
    }]);
    store.set_config(serde_json::from_value(config).expect("a server config"));
    let sidebar = AppViewModel::derive(&store, &UiState::default(), NOW).sidebar;
    let row = |id: &str| {
        sidebar
            .rows
            .iter()
            .find(|row| row.thread_id == id)
            .unwrap_or_else(|| panic!("{id} is listed"))
    };
    assert_eq!(
        row("a").repo_slug,
        "pingdotgg/t3code",
        "owner/name over the folder"
    );
    assert_eq!(
        row("b").repo_slug,
        "OmarAlex24/t3code",
        "a fork goes by its origin"
    );
    assert_eq!(row("c").repo_slug, "Panel", "a title the user chose wins");
    assert_eq!(row("d").repo_slug, "scratch", "no repository: the title");
    assert_eq!(row("e").repo_slug, "No project");
    assert_eq!(row("d").workspace_root.as_deref(), Some("/w/scratch"));
    assert_eq!(row("e").workspace_root, None, "no project, no favicon");
    assert_eq!(
        row("a").badge.monogram,
        "T3",
        "the badge still reads the title"
    );
    assert_eq!(row("a").environment_label, "Omar's MacBook Pro");
    assert_eq!(
        row("a").environment_machine,
        Some(EnvironmentMachineKind::Laptop)
    );
    assert_eq!(row("a").provider_kind.as_deref(), Some("claudeAgent"));
    assert_eq!(row("a").provider_instance.as_deref(), Some("claudeAgent"));
    assert_eq!(
        row("d").provider_kind,
        None,
        "an unlisted provider has no mark"
    );
}

#[test]
fn a_row_carries_its_pull_request_and_its_state() {
    let store = store_of(&json!([
        { "id": "synced", "pullRequests": [
            { "projectId": "p1", "repository": "pingdotgg/t3code", "number": 41,
              "url": "https://github.com/pingdotgg/t3code/pull/41", "source": "created",
              "snapshot": { "state": "merged", "isDraft": false } },
            { "projectId": "p1", "repository": "pingdotgg/t3code", "number": 9,
              "url": "https://github.com/pingdotgg/t3code/pull/9", "source": "stack-dismissed" },
        ] },
        { "id": "branch", "branchPullRequest": { "projectId": "p1",
            "repository": "pingdotgg/t3code", "number": 7,
            "url": "https://github.com/pingdotgg/t3code/pull/7" } },
        { "id": "none" },
    ]));
    let sidebar = AppViewModel::derive(&store, &UiState::default(), NOW).sidebar;
    let pull = |id: &str| {
        sidebar
            .rows
            .iter()
            .find(|row| row.thread_id == id)
            .and_then(|row| row.pull_request)
    };
    assert_eq!(
        pull("synced"),
        Some(RowPullRequest::Single {
            number: 41,
            state: Some(PullRequestState::Merged)
        }),
        "a dismissed stack member is not the thread's"
    );
    assert_eq!(
        pull("synced").map(RowPullRequest::text).as_deref(),
        Some("41")
    );
    assert_eq!(
        pull("branch"),
        Some(RowPullRequest::Single {
            number: 7,
            state: None
        })
    );
    assert_eq!(pull("none"), None);
}

/// A linked pull request as `ThreadPullRequestLink` carries it.
fn pr_link(
    number: u64,
    snapshot: &serde_json::Value,
    stack: &serde_json::Value,
) -> serde_json::Value {
    json!({
        "host": "github.com", "repository": "pingdotgg/t3code", "number": number,
        "url": format!("https://github.com/pingdotgg/t3code/pull/{number}"),
        "source": "created", "linkedAt": "2026-12-07T12:00:00.000Z",
        "snapshot": snapshot, "stack": stack,
    })
}

fn pr_snapshot(state: &str, draft: bool, head: &str, base: &str) -> serde_json::Value {
    json!({ "state": state, "isDraft": draft, "headBranch": head, "baseBranch": base })
}

/// `pullRequestListLines` and `ThreadDetailsThreadPrRows`: chains newest-updated first, a chain
/// of several tagged on its first line with its layers indented, and the details card leading
/// with the open chain's top before the rest.
#[test]
fn linked_pull_requests_list_by_chain_and_the_details_lead_with_the_open_top() {
    use super::pull_requests::{ChainKind, LineStack, details_lines, list_lines};
    let at = |link: serde_json::Value, linked: &str| {
        let mut link = link;
        link["linkedAt"] = json!(linked);
        link["snapshot"]["updatedAt"] = json!(linked);
        link
    };
    let stack =
        json!({ "id": "s1", "layers": [{ "number": 10 }, { "number": 11 }, { "number": 12 }] });
    let open = |head: &str, base: &str| pr_snapshot("open", false, head, base);
    let store = store_of(&json!([{ "id": "t", "pullRequests": [
        at(pr_link(5, &pr_snapshot("merged", false, "old", "main"), &serde_json::Value::Null),
           "2026-12-06T10:00:00.000Z"),
        // Listed out of the forge's order: the stack's layers still read base first.
        at(pr_link(12, &open("c", "b"), &stack), "2026-12-07T12:00:00.000Z"),
        at(pr_link(10, &open("a", "main"), &stack), "2026-12-07T12:00:00.000Z"),
        at(pr_link(11, &open("b", "a"), &stack), "2026-12-07T12:00:00.000Z"),
    ] }]));
    let thread = store.thread("t").expect("the thread");
    let lines = list_lines(thread);
    let read: Vec<(u64, usize, Option<LineStack>)> = lines
        .iter()
        .map(|line| (line.number, line.depth, line.stack))
        .collect();
    let tag = Some(LineStack {
        kind: ChainKind::Native,
        size: 3,
    });
    assert_eq!(
        read,
        [(10, 0, tag), (11, 1, None), (12, 2, None), (5, 0, None)]
    );
    let details: Vec<u64> = details_lines(thread)
        .iter()
        .map(|line| line.number)
        .collect();
    assert_eq!(
        details,
        [12, 10, 11, 5],
        "the open stack's top, then the rest in list order"
    );
}

#[test]
fn several_linked_pull_requests_read_as_plus_n_or_one_stack() {
    let null = serde_json::Value::Null;
    let open = |head: &str, base: &str| pr_snapshot("open", false, head, base);
    let store = store_of(&json!([
        // Unrelated branches: `+N` in the combined state, open while any is.
        { "id": "many", "pullRequests": [
            pr_link(1290, &open("a", "main"), &null),
            pr_link(1291, &pr_snapshot("merged", false, "b", "main"), &null),
            pr_link(1292, &pr_snapshot("closed", false, "c", "main"), &null),
            pr_link(1293, &open("d", "main"), &null),
            pr_link(1294, &open("e", "main"), &null),
        ] },
        // Each branch builds on the one before: one derived stack.
        { "id": "chain", "pullRequests": [
            pr_link(10, &pr_snapshot("merged", false, "one", "main"), &null),
            pr_link(11, &pr_snapshot("merged", false, "two", "one"), &null),
            pr_link(12, &pr_snapshot("merged", false, "three", "two"), &null),
        ] },
        // A native stack the forge reports.
        { "id": "native", "pullRequests": [
            pr_link(20, &pr_snapshot("open", true, "x", "main"), &json!({ "id": "s1", "layers": [] })),
            pr_link(21, &pr_snapshot("open", true, "y", "x"), &json!({ "id": "s1", "layers": [] })),
        ] },
        { "id": "landed", "pullRequests": [
            pr_link(30, &pr_snapshot("merged", false, "p", "main"), &null),
            pr_link(31, &pr_snapshot("closed", false, "q", "main"), &null),
        ] },
    ]));
    let sidebar = AppViewModel::derive(&store, &UiState::default(), NOW).sidebar;
    let pull = |id: &str| {
        sidebar
            .rows
            .iter()
            .find(|row| row.thread_id == id)
            .and_then(|row| row.pull_request)
    };
    assert_eq!(
        pull("many"),
        Some(RowPullRequest::Many {
            count: 5,
            state: PullRequestState::Open
        })
    );
    assert_eq!(
        pull("many").map(RowPullRequest::text).as_deref(),
        Some("+5")
    );
    assert_eq!(
        pull("chain"),
        Some(RowPullRequest::Stack {
            layers: 3,
            state: PullRequestState::Merged
        })
    );
    assert_eq!(
        pull("chain").map(RowPullRequest::text).as_deref(),
        Some("3")
    );
    assert_eq!(
        pull("native"),
        Some(RowPullRequest::Stack {
            layers: 2,
            state: PullRequestState::Draft
        }),
        "all drafts read as a draft"
    );
    assert_eq!(
        pull("landed"),
        Some(RowPullRequest::Many {
            count: 2,
            state: PullRequestState::Closed
        }),
        "merged and closed, none open: closed"
    );
}

#[test]
fn working_and_waiting_rows_count_from_the_run_and_running_subagents_show() {
    let store = store_of(&json!([
        { "id": "working", "status": "running", "latestRunId": "r1", "activeRunId": "r1",
          "activityRunStartedAt": "2026-12-07T13:19:53.000Z", "latestRunCompletedAt": null,
          "runningSubagentCount": 2 },
        { "id": "activity", "status": "running", "latestRunId": "r2", "activeRunId": "r2",
          "latestRunStartedAt": "2026-12-07T13:00:00.000Z", "latestRunCompletedAt": null,
          "activityRunStartedAt": "2026-12-07T13:16:00.000Z",
          "pendingBackgroundTasks": [{ "id": "b1", "kind": "command" }] },
        // A subagent still running parks the finished run: it waits, and counts the subagent.
        { "id": "waiting", "status": "completed", "latestRunId": "r3",
          "latestRunCompletedAt": "2026-12-07T13:19:35.000Z",
          "pendingBackgroundTasks": [
            { "id": "b2", "kind": "subagent" }, { "id": "b3", "kind": "command" },
          ] },
        { "id": "idle" },
        { "id": "never-visited", "status": "completed", "latestRunId": "r4",
          "latestRunCompletedAt": "2026-12-07T13:00:00.000Z" },
    ]));
    let sidebar = AppViewModel::derive(&store, &UiState::default(), NOW).sidebar;
    let row = |id: &str| {
        sidebar
            .rows
            .iter()
            .find(|row| row.thread_id == id)
            .unwrap_or_else(|| panic!("{id} is listed"))
    };
    let shown = |id: &str| {
        let row = row(id);
        format!(
            "{} {}",
            row.meta,
            format_working_duration(NOW - row.status_since.expect("a duration"))
        )
    };
    assert_eq!(row("working").status, RowStatus::Working);
    assert_eq!(shown("working"), "Working 7s");
    assert_eq!(row("working").running_subagents, 2);
    assert_eq!(
        shown("activity"),
        "Working 4m",
        "the activity run's start wins"
    );
    assert_eq!(
        row("activity").running_subagents,
        0,
        "a command is no subagent"
    );
    assert_eq!(row("waiting").status, RowStatus::Waiting);
    assert_eq!(shown("waiting"), "Waiting 25s");
    assert_eq!(
        row("waiting").running_subagents,
        1,
        "without a count, the subagents among the background tasks"
    );
    assert_eq!(row("idle").status_since, None);
    assert_eq!(row("idle").running_subagents, 0);
    assert_eq!(
        (
            row("never-visited").status,
            row("never-visited").meta.as_str()
        ),
        (RowStatus::Idle, "20m"),
        "hasUnseenCompletion: a thread never visited has nothing unseen, so no Done"
    );
}

#[test]
fn working_durations_read_as_nightly_words_them() {
    assert_eq!(format_working_duration(-5), "0s");
    assert_eq!(format_working_duration(7_400), "7s");
    assert_eq!(format_working_duration(25_000), "25s");
    assert_eq!(format_working_duration(59_999), "59s");
    assert_eq!(format_working_duration(60_000), "1m");
    assert_eq!(format_working_duration(4 * 60_000 + 59_000), "4m");
    assert_eq!(format_working_duration(2 * 3_600_000), "2h 0m");
    assert_eq!(format_working_duration(2 * 3_600_000 + 5 * 60_000), "2h 5m");
    assert_eq!(working_duration_shown_ms(7_400), 7_000);
    assert_eq!(working_duration_shown_ms(4 * 60_000 + 59_000), 240_000);
    assert_eq!(working_duration_next_change(0, 7_400), 8_000);
    assert_eq!(working_duration_next_change(0, 59_500), 60_000);
    assert_eq!(working_duration_next_change(0, 60_000), 120_000);
    assert_eq!(
        working_duration_next_change(1_000, 0),
        2_000,
        "a start ahead of the clock"
    );
}

#[test]
fn a_user_message_lists_the_images_it_carried_with_the_chips_naming_them() {
    let text = "What is wrong ![shot.png](t3-context://v1/image/image_l1) here?";
    let item = json!({
        "id": "u1", "type": "user_message", "text": text,
        "context": { "version": 1, "records": [
            { "version": 1, "contextId": "terminal_1", "label": "zsh", "kind": "terminal" },
            { "version": 1, "contextId": "image_l1", "label": "shot.png", "attachmentId": "att_1",
              "name": "shot.png", "mimeType": "image/png", "sizeBytes": 10, "kind": "image" },
        ] },
        "attachments": [
            { "type": "image", "id": "att_1", "name": "shot.png", "mimeType": "image/png", "sizeBytes": 10 },
            { "type": "file", "id": "att_2", "name": "log.txt", "mimeType": "text/plain", "sizeBytes": 3 },
            { "type": "image", "id": "att_3", "name": "loose.png", "mimeType": "image/png" },
        ],
    });
    let Some(TimelineEntry::User {
        text: read, images, ..
    }) = timeline_entry(&item, &std::collections::HashMap::new(), None)
    else {
        panic!("a user entry");
    };
    assert_eq!(
        read, text,
        "the references stay for the view to draw as chips"
    );
    assert_eq!(
        images,
        [
            MessageImage {
                id: "att_1".into(),
                name: "shot.png".into(),
                mime_type: "image/png".into(),
                size_bytes: Some(10),
                context_id: Some("image_l1".into()),
            },
            MessageImage {
                id: "att_3".into(),
                name: "loose.png".into(),
                mime_type: "image/png".into(),
                size_bytes: None,
                context_id: None,
            },
        ]
    );
}

/// A subagent record of `busy` as the projection carries it.
fn subagent_record(id: &str, child: Option<&str>, status: &str, started: &str) -> Value {
    json!({
        "id": id, "threadId": "busy", "runId": null, "parentNodeId": "node",
        "origin": "app_owned", "childThreadId": child, "title": format!("Agent {id}"),
        "status": status, "startedAt": started, "completedAt": null, "updatedAt": started,
    })
}

#[test]
fn previous_agents_come_from_the_projection_when_the_shell_omits_idle_children() {
    let mut store = store();
    let mut projection = projection("busy");
    projection.subagents = (0..20)
        .map(|index| {
            let status = if index < 2 { "failed" } else { "completed" };
            subagent_record(
                &format!("s{index:02}"),
                Some(&format!("c{index:02}")),
                status,
                &format!("2026-12-07T12:{index:02}:00.000Z"),
            )
        })
        .collect();
    // An earlier record of the same child: only the latest one names it.
    projection.subagents.push(subagent_record(
        "s00-old",
        Some("c00"),
        "completed",
        "2026-12-07T11:00:00.000Z",
    ));
    let mut remote = subagent_record("r1", None, "completed", "2026-12-07T12:30:00.000Z");
    remote["remoteChild"] = json!({
        "environmentId": "env-vps", "threadId": "remote-thread", "label": "vps", "title": "Audit"
    });
    remote["driver"] = json!("remote");
    remote["providerInstanceId"] = json!("pi");
    remote["completedAt"] = json!("2026-12-07T12:32:30.000Z");
    projection.subagents.push(remote);
    store.set_projection(projection);
    let ui = UiState {
        selected_thread: Some("busy".into()),
        inspector_open: true,
        ..UiState::default()
    };
    let model = AppViewModel::derive(&store, &ui, NOW);
    let agents = &model.inspector.as_ref().expect("the details card").agents;
    assert_eq!(
        agents.len(),
        22,
        "the shell's own subagent, 20 projected children and the remote task"
    );
    assert!(
        agents.iter().all(|agent| !agent.is_active()),
        "all previous"
    );
    assert_eq!(
        agents
            .iter()
            .filter(|agent| agent.status == RowStatus::Failed)
            .count(),
        2,
        "the failed ones read as failed"
    );
    assert_eq!(agents[0].thread_id, "c19", "newest first");
    assert_eq!(agents[19].thread_id, "c00");
    assert_eq!(
        agents[19].status,
        RowStatus::Failed,
        "the latest record wins"
    );
    let last = agents.last().expect("the remote row");
    assert_eq!(last.thread_id, "remote-thread");
    assert_eq!(last.environment_id.as_deref(), Some("env-vps"));
    assert_eq!(last.title, "Audit");
    assert_eq!(
        (
            last.environment_label.as_deref(),
            last.driver.as_deref(),
            last.provider_instance_id.as_deref(),
            last.state,
            last.elapsed_ms(0),
        ),
        (
            Some("vps"),
            Some("remote"),
            Some("pi"),
            Some(SubagentState::Completed),
            Some(150_000)
        ),
        "a delegated task names where it runs, its provider there and how long it ran"
    );
    assert_eq!(agents[0].state, Some(SubagentState::Completed));
    assert_eq!(agents[0].environment_label, None, "a local child runs here");
}

#[test]
fn a_notification_starts_its_response_above_the_run_it_wakes() {
    let items = vec![
        json!({"id": "u1", "type": "user_message", "runId": "r1", "text": "Delegate it",
               "createdAt": "2026-12-07T12:49:00.000Z"}),
        json!({"id": "s1", "type": "subagent", "runId": "r1", "status": "failed",
               "title": "Wave 8A", "driver": "remote", "providerInstanceId": "pi",
               "childThreadId": null, "startedAt": "2026-12-07T12:49:10.000Z",
               "completedAt": "2026-12-07T12:52:00.000Z",
               "remoteChild": {"environmentId": "env-boat", "threadId": "t-8a", "label": "Boat"}}),
        json!({"id": "a1", "type": "assistant_message", "runId": "r1", "text": "Delegated."}),
        json!({"id": "n1", "type": "notification", "runId": "r2", "outcome": "failed",
               "summary": "Delegated task \"Wave 8A\" failed",
               "source": {"kind": "delegated_task", "taskIds": ["s1"]}}),
        json!({"id": "c2", "type": "command_execution", "runId": "r2", "status": "completed",
               "input": "git status", "exitCode": 0}),
        json!({"id": "a2", "type": "assistant_message", "runId": "r2", "text": "It failed."}),
    ];
    let runs = [("r1".into(), 30_000), ("r2".into(), 118_000)];
    let entries = timeline_from_items(&items, &runs, &[], None);
    let order: Vec<&str> = entries
        .iter()
        .map(|entry| match entry {
            TimelineEntry::User { .. } => "user",
            TimelineEntry::WorkedFor { label, .. } => label.as_str(),
            TimelineEntry::Tool(card) if card.kind == ToolKind::Notification => card.label.as_str(),
            TimelineEntry::Tool(_) => "tool",
            TimelineEntry::Subagent(_) => "subagent",
            TimelineEntry::Assistant { .. } => "reply",
            _ => "other",
        })
        .collect();
    assert_eq!(
        order,
        [
            "user",
            "Worked for 30s",
            "subagent",
            "reply",
            "Delegated task \"Wave 8A\" failed",
            "Worked for 1m 58s",
            "tool",
            "reply"
        ],
        "the notice heads the run it woke, above that run's Worked for"
    );
    let TimelineEntry::Tool(notice) = &entries[4] else {
        panic!("the notice");
    };
    assert_eq!(
        (notice.state, notice.icon),
        (ToolState::Failed, work_log::WorkIcon::CircleAlert)
    );
    let TimelineEntry::User { at, .. } = &entries[0] else {
        panic!("the prompt");
    };
    assert_eq!(
        *at,
        Some(
            DateTimeUtc::parse("2026-12-07T12:49:00.000Z")
                .unwrap()
                .epoch_millis()
        ),
        "a prompt keeps when it was sent"
    );
    let TimelineEntry::Subagent(task) = &entries[2] else {
        panic!("the delegated task");
    };
    assert_eq!(task.provider_instance_id, "pi");
    assert_eq!(
        task.remote,
        Some(RemoteTask {
            environment_id: "env-boat".into(),
            thread_id: "t-8a".into(),
            label: "Boat".into(),
        })
    );
}
