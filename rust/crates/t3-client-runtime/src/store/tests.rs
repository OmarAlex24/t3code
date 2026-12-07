use serde_json::json;

use super::*;
use crate::test_fixtures::{project, project_json, projection, snapshot, thread, thread_json};

fn seeded() -> ClientStore {
    let mut store = ClientStore::new();
    let applied = store.apply_shell_item(ShellStreamItem::Snapshot(Box::new(snapshot(
        10,
        &[project_json("p1", "postplan", "/w/postplan")],
        &[
            thread_json("t1", "p1", "First", &json!({})),
            thread_json("t2", "p1", "Second", &json!({})),
        ],
    ))));
    assert_eq!(applied, ShellApply::Applied);
    store
}

#[test]
fn a_snapshot_replaces_the_shell_and_sets_the_cursor() {
    let store = seeded();
    assert_eq!(store.sequence(), 10);
    assert!(store.is_synchronized());
    assert_eq!(store.threads().len(), 2);
    assert_eq!(store.projects().len(), 1);
    assert_eq!(
        store.thread("t2").map(|thread| thread.title.as_str()),
        Some("Second")
    );
    assert_eq!(store.revision(), 1);
}

#[test]
fn deltas_upsert_remove_and_drop_duplicates() {
    let mut store = seeded();
    let renamed = ShellStreamItem::ThreadUpdated {
        sequence: 11,
        thread: Box::new(thread("t1", "p1", "Renamed", &json!({}))),
    };
    assert_eq!(store.apply_shell_item(renamed.clone()), ShellApply::Applied);
    assert_eq!(
        store.thread("t1").map(|thread| thread.title.as_str()),
        Some("Renamed")
    );
    assert_eq!(store.threads().len(), 2, "an update replaces in place");
    let revision = store.revision();
    assert_eq!(
        store.apply_shell_item(renamed),
        ShellApply::Ignored,
        "the same sequence again is a duplicate"
    );
    assert_eq!(store.revision(), revision, "a duplicate changes nothing");

    let added = ShellStreamItem::ThreadUpdated {
        sequence: 12,
        thread: Box::new(thread("t3", "p1", "Third", &json!({}))),
    };
    assert_eq!(store.apply_shell_item(added), ShellApply::Applied);
    assert_eq!(store.threads().len(), 3);

    store.set_projection(projection("t2"));
    assert!(store.projection("t2").is_some());
    let removed = ShellStreamItem::ThreadRemoved {
        sequence: 13,
        thread_id: "t2".into(),
    };
    assert_eq!(store.apply_shell_item(removed), ShellApply::Applied);
    assert!(store.thread("t2").is_none());
    assert!(
        store.projection("t2").is_none(),
        "a removed thread drops its projection"
    );
    assert_eq!(store.archived_count(), 1);
    assert_eq!(store.sequence(), 13);
}

#[test]
fn project_deltas_upsert_and_remove() {
    let mut store = seeded();
    let renamed = ShellStreamItem::ProjectUpdated {
        sequence: 11,
        project: Box::new(project("p1", "postplan-v2", "/w/postplan")),
    };
    assert_eq!(store.apply_shell_item(renamed), ShellApply::Applied);
    assert_eq!(
        store.project("p1").map(|project| project.title.to_string()),
        Some("postplan-v2".to_owned())
    );
    let removed = ShellStreamItem::ProjectRemoved {
        sequence: 12,
        project_id: "p1".into(),
    };
    assert_eq!(store.apply_shell_item(removed), ShellApply::Applied);
    assert_eq!(store.projects(), &[]);
}

#[test]
fn snapshot_required_asks_for_a_resubscribe_and_unknown_items_are_skipped() {
    let mut store = seeded();
    let revision = store.revision();
    assert_eq!(
        store.apply_shell_item(ShellStreamItem::SnapshotRequired),
        ShellApply::NeedsSnapshot
    );
    assert_eq!(
        store.apply_shell_item(ShellStreamItem::Unknown {
            kind: "later".into()
        }),
        ShellApply::Ignored
    );
    assert_eq!(store.revision(), revision);
}

#[test]
fn going_offline_clears_the_synchronized_flag() {
    let mut store = seeded();
    store.set_connection(ConnectionStatus::Live);
    assert!(store.is_synchronized());
    store.set_connection(ConnectionStatus::Offline("closed".into()));
    assert!(!store.is_synchronized());
    assert_eq!(
        store.connection(),
        ConnectionStatus::Offline("closed".into())
    );
    let revision = store.revision();
    store.set_connection(ConnectionStatus::Offline("closed".into()));
    assert_eq!(
        store.revision(),
        revision,
        "the same status twice is one change"
    );
}

fn terminal_snapshot(history: &str) -> TerminalSnapshot {
    serde_json::from_value(json!({
        "threadId": "t1", "terminalId": "term", "cwd": "/w", "status": "running", "pid": 1,
        "history": history, "exitCode": null, "label": "bash"
    }))
    .unwrap()
}

#[test]
fn terminal_events_build_the_scrollback() {
    let mut store = ClientStore::new();
    store.apply_terminal_event(
        "t1",
        "term",
        TerminalStreamEvent::Output("ignored before a snapshot".into()),
    );
    assert!(store.terminal("t1", "term").is_none());
    store.apply_terminal_event(
        "t1",
        "term",
        TerminalStreamEvent::Snapshot(terminal_snapshot("$ ")),
    );
    store.apply_terminal_event(
        "t1",
        "term",
        TerminalStreamEvent::Output("\u{1b}[32mecho hi\u{1b}[0m\r\nhi\r\n$ ".into()),
    );
    let buffer = store.terminal("t1", "term").unwrap();
    assert_eq!(buffer.lines(), vec!["$ echo hi", "hi", "$ "]);
    store.apply_terminal_event(
        "t1",
        "term",
        TerminalStreamEvent::Activity {
            label: "vim".into(),
            has_running_subprocess: true,
        },
    );
    store.apply_terminal_event(
        "t1",
        "term",
        TerminalStreamEvent::Exited { exit_code: Some(0) },
    );
    let buffer = store.terminal("t1", "term").unwrap();
    assert_eq!(buffer.label, "vim");
    assert_eq!(buffer.status, "exited");
    store.apply_terminal_event("t1", "term", TerminalStreamEvent::Cleared);
    assert_eq!(
        store.terminal("t1", "term").unwrap().lines(),
        Vec::<String>::new()
    );
}

#[test]
fn the_scrollback_is_bounded_on_a_char_boundary() {
    let mut store = ClientStore::new();
    store.apply_terminal_event(
        "t1",
        "term",
        TerminalStreamEvent::Snapshot(terminal_snapshot("")),
    );
    let chunk = "é".repeat(1000);
    for _ in 0..200 {
        store.apply_terminal_event("t1", "term", TerminalStreamEvent::Output(chunk.clone()));
    }
    let buffer = store.terminal("t1", "term").unwrap();
    assert!(buffer.output.len() <= TERMINAL_SCROLLBACK_BYTES);
    assert!(buffer.output.starts_with('é'));
}

#[test]
fn ansi_and_carriage_returns_are_applied() {
    assert_eq!(
        strip_ansi("\u{1b}]0;title\u{7}a\u{1b}[1;31mb\u{1b}[0m"),
        "ab"
    );
    assert_eq!(strip_ansi("x\u{1b}]8;;http://a\u{1b}\\link"), "xlink");
    assert_eq!(
        plain_terminal_lines("10%\r50%\r100%\ndone\n"),
        vec!["100%", "done"]
    );
    assert_eq!(
        plain_terminal_lines("old\nlines\n\u{1b}[H\u{1b}[2J\u{1b}[3J$ ls\nREADME.md\n"),
        vec!["$ ls", "README.md"],
        "a full-screen clear hides what came before"
    );
}

#[test]
fn the_handle_publishes_only_real_changes() {
    let handle = StoreHandle::new();
    let mut watcher = handle.subscribe();
    handle.update(|store| store.set_connection(ConnectionStatus::Live));
    assert!(watcher.has_changed().unwrap());
    watcher.borrow_and_update();
    handle.update(|store| store.set_connection(ConnectionStatus::Live));
    assert!(!watcher.has_changed().unwrap(), "no change, no wake");
    assert_eq!(handle.revision(), 1);
    assert_eq!(handle.read(ClientStore::connection), ConnectionStatus::Live);
}
