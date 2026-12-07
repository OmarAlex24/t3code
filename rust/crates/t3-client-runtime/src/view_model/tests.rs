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
    let entries = timeline_from_items(&items, &[("r1".into(), 20_400)]);
    let kinds: Vec<String> = entries
        .iter()
        .map(|entry| match entry {
            TimelineEntry::User { id, .. }
            | TimelineEntry::Assistant { id, .. }
            | TimelineEntry::Reasoning { id, .. }
            | TimelineEntry::WorkedFor { id, .. }
            | TimelineEntry::Notice { id, .. } => id.clone(),
            TimelineEntry::Tool(card) => card.id.clone(),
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
