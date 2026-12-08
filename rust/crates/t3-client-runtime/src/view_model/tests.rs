use serde_json::json;

use super::*;
use crate::store::ClientStore;
use crate::test_fixtures::{project_json, projection, snapshot, thread_json};
use crate::wire::ShellStreamItem;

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
                    "latestRunCompletedAt": "2026-12-07T13:00:00.000Z",
                    "updatedAt": "2026-12-07T13:00:00.000Z"
                }),
            ),
            thread_json(
                "settled",
                "p1",
                "Settled one",
                &json!({ "settledAt": "2026-12-06T10:00:00.000Z" }),
            ),
            thread_json(
                "child",
                "p1",
                "Subagent",
                &json!({ "lineage": { "parentThreadId": "busy", "rootThreadId": "busy" } }),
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
fn the_sidebar_lists_unsettled_root_threads_newest_first() {
    let store = store();
    let ui = UiState {
        selected_thread: Some("done".into()),
        ..UiState::default()
    };
    let model = AppViewModel::derive(&store, &ui, NOW);
    let rows: Vec<(&str, RowStatus, &str)> = model
        .sidebar
        .rows
        .iter()
        .map(|row| (row.thread_id.as_str(), row.status, row.meta.as_str()))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("busy", RowStatus::Working, "Working"),
            ("done", RowStatus::Done, "Done"),
            ("old", RowStatus::Idle, "29m"),
        ]
    );
    assert_eq!(model.sidebar.settled_count, 1);
    let old = &model.sidebar.rows[2];
    assert_eq!(old.branch.as_deref(), Some("t3/login"));
    assert_eq!(old.badge.monogram, "PN");
    assert_eq!(old.project_title, "postplan");
    assert!(model.sidebar.rows[1].selected);
    assert!(!model.sidebar.rows[0].selected);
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

    store.set_connection(ConnectionStatus::Live);
    store.set_projection(projection("busy"));
    let model = AppViewModel::derive(&store, &ui, NOW);
    assert!(model.composer.enabled);
    let conversation = model.conversation.expect("the open thread");
    assert!(conversation.loaded);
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
        json!({"id": "a1", "type": "assistant_message", "runId": "r1", "text": "Fixed.", "streaming": false}),
        json!({"id": "n1", "type": "notification", "runId": "r1"}),
        json!({"id": "e1", "type": "error", "runId": "r2", "message": "Rate limited"}),
        json!({"id": "a2", "type": "assistant_message", "runId": "r2", "text": "", "streaming": true}),
    ];
    let entries = timeline_from_items(&items, &[("r1".into(), 20_400)], &[]);
    let kinds: Vec<String> = entries
        .iter()
        .map(|entry| match entry {
            TimelineEntry::User { id, .. }
            | TimelineEntry::Assistant { id, .. }
            | TimelineEntry::Reasoning { id, .. }
            | TimelineEntry::WorkedFor { id, .. }
            | TimelineEntry::Notice { id, .. } => id.clone(),
            TimelineEntry::Tool(card) => card.id.clone(),
            TimelineEntry::Approval(card) => card.id.clone(),
            TimelineEntry::UserInput(card) => card.id.clone(),
        })
        .collect();
    assert_eq!(kinds, vec!["u1", "r1", "c1", "f1", "x1", "a1", "e1", "a2"]);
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
    assert_eq!(command.title, "cargo test");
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
        &entries[6],
        TimelineEntry::Notice {
            tone: Tone::Error,
            ..
        }
    ));
    assert!(matches!(
        &entries[7],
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
    let entries = timeline_from_items(&items, &[], &requests);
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
        inspector_file: Some("src/missing.ts".into()),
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
    let inspector = second.inspector.as_ref().expect("the details panel");
    assert!(!inspector.loaded, "no vcs status yet");
    assert_eq!(
        inspector.diff,
        Some(("src/missing.ts".to_owned(), None)),
        "a file this thread never edited has no recorded diff"
    );
    assert!(
        second.sidebar.archived_loading,
        "the archive is fetched on expand"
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
