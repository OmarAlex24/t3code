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
        location: ShellLocation::Active,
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
        location: ShellLocation::Active,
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
    assert_eq!(
        store.archived_count(),
        0,
        "a removal alone does not say the thread was archived"
    );
    assert!(store.archive_stale(), "so the archive is fetched again");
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
fn terminal_output_moves_only_the_terminal_revision() {
    let mut store = seeded();
    let view = store.view_revision();
    store.apply_terminal_event(
        "t1",
        "term",
        TerminalStreamEvent::Snapshot(terminal_snapshot("$ ")),
    );
    store.apply_terminal_event(
        "t1",
        "term",
        TerminalStreamEvent::Output("\u{1b}[31mred\u{1b}[0m\r\n".into()),
    );
    assert_eq!(
        store.view_revision(),
        view,
        "PTY chunks never re-derive the shell"
    );
    let buffer = store.terminal("t1", "term").unwrap();
    assert_eq!(buffer.lines(), vec!["$ red"]);
    assert_eq!(
        buffer.styled_tail(1)[0].runs[1].style.fg,
        Some(crate::ansi::TermColor::Indexed(1))
    );
    let before = store.projection_revision("t1");
    store.set_projection(crate::test_fixtures::projection("t1"));
    assert_eq!(store.projection_revision("t1"), before + 1);
    assert!(
        store.view_revision() > view,
        "a projection is a view change"
    );
    store.set_projection(crate::test_fixtures::projection("t1"));
    assert_eq!(
        store.projection_revision("t1"),
        before + 1,
        "an equal projection is no change"
    );
}

#[test]
fn notices_dismiss_only_themselves() {
    let mut store = ClientStore::new();
    store.push_notice(NoticeTone::Error, "first");
    let first = store.notice().unwrap().id;
    store.push_notice(NoticeTone::Info, "second");
    store.dismiss_notice(first);
    assert_eq!(
        store.notice().map(|notice| notice.text.as_str()),
        Some("second")
    );
    let second = store.notice().unwrap().id;
    store.dismiss_notice(second);
    assert!(store.notice().is_none());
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

fn archived_shell(threads: &[OrchestrationV2ThreadShell]) -> crate::wire::ArchivedShellSnapshot {
    crate::wire::ArchivedShellSnapshot {
        schema_version: 1,
        snapshot_sequence: 20,
        projects: Vec::new(),
        threads: threads.to_vec(),
    }
}

#[test]
fn archive_located_or_archived_thread_updates_leave_the_active_shell() {
    let mut store = seeded();
    store.set_projection(projection("t1"));
    let to_archive = ShellStreamItem::ThreadUpdated {
        sequence: 11,
        location: ShellLocation::Archive,
        thread: Box::new(thread(
            "t1",
            "p1",
            "First",
            &json!({"archivedAt": "2026-12-07T11:00:00.000Z"}),
        )),
    };
    assert_eq!(store.apply_shell_item(to_archive), ShellApply::Applied);
    assert!(store.thread("t1").is_none());
    assert!(store.projection("t1").is_none());
    assert_eq!(store.archived_count(), 1);

    let archived_but_active = ShellStreamItem::ThreadUpdated {
        sequence: 12,
        location: ShellLocation::Active,
        thread: Box::new(thread(
            "t2",
            "p1",
            "Second",
            &json!({"archivedAt": "2026-12-07T11:00:00.000Z"}),
        )),
    };
    assert_eq!(
        store.apply_shell_item(archived_but_active),
        ShellApply::Applied
    );
    assert!(
        store.thread("t2").is_none(),
        "archivedAt wins over location"
    );
    assert_eq!(store.archived_count(), 2);

    let restored = ShellStreamItem::ThreadUpdated {
        sequence: 13,
        location: ShellLocation::Active,
        thread: Box::new(thread("t2", "p1", "Second", &json!({}))),
    };
    assert_eq!(store.apply_shell_item(restored), ShellApply::Applied);
    assert!(store.thread("t2").is_some(), "unarchiving brings it back");
    assert_eq!(store.archived_count(), 1);
    assert_eq!(store.thread_sequence("t2"), Some(13));
}

#[test]
fn archiving_then_deleting_counts_the_thread_once_then_not_at_all() {
    let mut store = seeded();
    let archived = ShellStreamItem::ThreadUpdated {
        sequence: 11,
        location: ShellLocation::Archive,
        thread: Box::new(thread(
            "t1",
            "p1",
            "First",
            &json!({"archivedAt": "2026-12-07T11:00:00.000Z"}),
        )),
    };
    store.apply_shell_item(archived);
    assert_eq!(store.archived_count(), 1);
    let deleted = ShellStreamItem::ThreadRemoved {
        sequence: 12,
        thread_id: "t1".into(),
    };
    store.apply_shell_item(deleted);
    assert_eq!(store.archived_count(), 0, "never double-counted");
    assert!(!store.archive_stale());

    let removed_active = ShellStreamItem::ThreadRemoved {
        sequence: 13,
        thread_id: "t2".into(),
    };
    store.apply_shell_item(removed_active);
    assert!(store.archive_stale());
    let t2 = thread(
        "t2",
        "p1",
        "Second",
        &json!({"archivedAt": "2026-12-07T11:00:00.000Z"}),
    );
    store.set_archived(&archived_shell(&[t2]));
    assert_eq!(
        store.archived_count(),
        1,
        "the server's archive is the source"
    );
    assert!(!store.archive_stale());
}

#[test]
fn a_fresh_snapshot_drops_projections_of_threads_it_no_longer_has() {
    let mut store = seeded();
    store.set_projection(projection("t1"));
    store.set_projection(projection("t2"));
    let fresh = ShellStreamItem::Snapshot(Box::new(snapshot(
        30,
        &[project_json("p1", "postplan", "/w/postplan")],
        &[thread_json("t2", "p1", "Second", &json!({}))],
    )));
    assert_eq!(store.apply_shell_item(fresh), ShellApply::Applied);
    assert!(store.projection("t1").is_none(), "t1 left the shell");
    assert!(store.projection("t2").is_some(), "t2 is still there");
    assert_eq!(store.thread_sequence("t2"), Some(30));
    assert_eq!(store.thread_sequence("t1"), None);
}

fn identity(key: &str) -> serde_json::Value {
    json!({ "canonicalKey": key, "locator": { "source": "git-remote", "remoteName": "origin", "remoteUrl": key } })
}

fn project_with_identity(id: &str, root: &str, identity: &serde_json::Value) -> serde_json::Value {
    let mut project = project_json(id, id, root);
    project["repositoryIdentity"] = identity.clone();
    project
}

fn identity_key(store: &ClientStore, project_id: &str) -> Option<String> {
    store
        .project(project_id)
        .and_then(|project| repository_identity(project))
        .and_then(|identity| identity.get("canonicalKey"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

fn enrichment(projects: &[serde_json::Value], roots: &[&str]) -> ShellStreamItem {
    ShellStreamItem::decode(&json!({
        "kind": "snapshot",
        "snapshot": {
            "schemaVersion": 1,
            "snapshotSequence": 10,
            "threads": [],
            "archivedThreads": [],
            "projects": projects,
        },
        "resolvedRepositoryIdentityRoots": roots,
    }))
    .unwrap()
}

#[test]
fn an_enrichment_refresh_only_touches_repository_identities() {
    let mut store = ClientStore::new();
    let full = snapshot(
        10,
        &[
            project_with_identity("pa", "/a", &identity("github.com/acme/a")),
            project_with_identity("pb", "/b", &serde_json::Value::Null),
            project_with_identity("pc", "/c", &identity("github.com/acme/c")),
        ],
        &[thread_json("t1", "pa", "First", &json!({}))],
    );
    let mut full = serde_json::to_value(full).unwrap();
    full["archivedThreads"] = json!([thread_json(
        "t9",
        "pa",
        "Old",
        &json!({ "archivedAt": "2026-12-07T11:00:00.000Z" })
    )]);
    let full: t3_contracts::orchestration_v2::OrchestrationV2ShellSnapshot =
        serde_json::from_value(full).unwrap();
    store.apply_shell_item(ShellStreamItem::Snapshot(Box::new(full)));
    store.set_projection(projection("t1"));
    let snapshots = store.snapshot_count();

    // `/a` is listed and now has no identity; `/b` is unlisted but fills a missing one; `/c` is
    // unlisted, so its resolved identity is not replaced.
    let refresh = enrichment(
        &[
            project_with_identity("pa", "/a", &serde_json::Value::Null),
            project_with_identity("pb", "/b", &identity("github.com/acme/b")),
            project_with_identity("pc", "/c", &identity("github.com/acme/other")),
        ],
        &["/a"],
    );
    assert!(matches!(refresh, ShellStreamItem::EnrichmentRefresh { .. }));
    assert_eq!(store.apply_shell_item(refresh), ShellApply::Applied);

    assert_eq!(identity_key(&store, "pa"), None);
    assert_eq!(
        identity_key(&store, "pb").as_deref(),
        Some("github.com/acme/b")
    );
    assert_eq!(
        identity_key(&store, "pc").as_deref(),
        Some("github.com/acme/c")
    );
    assert_eq!(store.sequence(), 10);
    assert_eq!(store.snapshot_count(), snapshots);
    assert_eq!(store.threads().len(), 1);
    assert_eq!(store.thread_sequence("t1"), Some(10));
    assert!(store.projection("t1").is_some());
    assert_eq!(store.archived_count(), 1);
    assert_eq!(store.archived_threads().map(<[_]>::len), Some(1));

    let again = enrichment(
        &[project_with_identity(
            "pc",
            "/c",
            &identity("github.com/acme/c"),
        )],
        &["/c"],
    );
    assert_eq!(store.apply_shell_item(again), ShellApply::Ignored);
}

#[test]
fn an_empty_root_list_is_still_an_enrichment_refresh() {
    let mut store = seeded();
    let refresh = enrichment(&[project_json("p1", "postplan", "/w/postplan")], &[]);
    assert!(matches!(refresh, ShellStreamItem::EnrichmentRefresh { .. }));
    assert_eq!(refresh.sequence(), None);
    assert_eq!(store.apply_shell_item(refresh), ShellApply::Ignored);
    assert_eq!(store.threads().len(), 2);
}

#[test]
fn identity_less_snapshots_and_project_updates_keep_the_resolved_identity() {
    let mut store = ClientStore::new();
    store.apply_shell_item(ShellStreamItem::Snapshot(Box::new(snapshot(
        10,
        &[
            project_with_identity("pa", "/a", &identity("github.com/acme/a")),
            project_with_identity("pb", "/b", &identity("github.com/acme/b")),
        ],
        &[],
    ))));
    store.apply_shell_item(ShellStreamItem::Snapshot(Box::new(snapshot(
        11,
        &[
            project_with_identity("pa", "/a", &serde_json::Value::Null),
            project_with_identity("pb", "/moved", &serde_json::Value::Null),
        ],
        &[],
    ))));
    assert_eq!(
        identity_key(&store, "pa").as_deref(),
        Some("github.com/acme/a")
    );
    assert_eq!(
        identity_key(&store, "pb"),
        None,
        "a new root does not inherit it"
    );

    let renamed = ShellStreamItem::ProjectUpdated {
        sequence: 12,
        project: Box::new(project("pa", "renamed", "/a")),
    };
    assert_eq!(store.apply_shell_item(renamed), ShellApply::Applied);
    assert_eq!(
        identity_key(&store, "pa").as_deref(),
        Some("github.com/acme/a")
    );
    assert_eq!(
        store.project("pa").map(|project| project.title.to_string()),
        Some("renamed".to_owned())
    );
}
