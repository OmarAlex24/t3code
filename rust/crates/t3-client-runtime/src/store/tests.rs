use serde_json::json;

use super::*;
use crate::test_fixtures::{project, project_json, projection, snapshot, thread, thread_json};
use t3_contracts::orchestration_v2::OrchestrationV2ThreadDetailSnapshot;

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

/// A turn item JSON of `kind` (`user_message` or `assistant_message`).
pub(crate) fn item_json(thread_id: &str, id: &str, ordinal: u64, kind: &str) -> serde_json::Value {
    let mut item = json!({
        "id": id,
        "threadId": thread_id,
        "runId": null,
        "nodeId": null,
        "providerThreadId": null,
        "providerTurnId": null,
        "nativeItemRef": { "driver": "codex", "nativeId": null, "strength": "none" },
        "parentItemId": null,
        "ordinal": ordinal,
        "status": "completed",
        "title": null,
        "startedAt": null,
        "completedAt": null,
        "updatedAt": "2026-12-07T10:00:00.000Z",
        "type": kind,
        "messageId": format!("message-{id}"),
        "text": format!("{kind} {id}"),
    });
    let extra = if kind == "user_message" {
        json!({ "createdBy": "user", "creationSource": "web", "inputIntent": "turn_start", "attachments": [] })
    } else {
        json!({ "streaming": false })
    };
    for (key, value) in extra.as_object().unwrap() {
        item[key] = value.clone();
    }
    item
}

/// Local timeline rows of `kind` items `ids` (`i<ordinal>`), in order.
pub(crate) fn rows_json(thread_id: &str, ids: &[&str], kind: &str) -> Vec<serde_json::Value> {
    ids.iter()
        .enumerate()
        .map(|(position, id)| {
            let ordinal = id.trim_start_matches('i').parse().unwrap_or(0);
            json!({
                "position": position,
                "visibility": "local",
                "sourceThreadId": thread_id,
                "sourceItemId": id,
                "item": item_json(thread_id, id, ordinal, kind),
            })
        })
        .collect()
}

/// A `/bounded` answer JSON for `thread_id` whose window holds user messages `ids`.
pub(crate) fn bounded_json(
    thread_id: &str,
    ids: &[&str],
    cursor: Option<&str>,
) -> serde_json::Value {
    let mut projection = serde_json::to_value(projection(thread_id)).unwrap();
    let rows = rows_json(thread_id, ids, "user_message");
    projection["turnItems"] = rows.iter().map(|row| row["item"].clone()).collect();
    projection["visibleTurnItems"] = json!(rows);
    projection["subagents"] = json!([]);
    projection["runs"] = json!([]);
    json!({
        "snapshotSequence": 30,
        "projection": projection,
        "historyCursor": cursor,
        "hasMoreHistory": cursor.is_some(),
        "latestLocalTurnOrdinal": null,
    })
}

/// A `/history` answer JSON: `kind` rows `ids`, and the cursor before them.
pub(crate) fn page_json(
    thread_id: &str,
    ids: &[&str],
    kind: &str,
    next: Option<&str>,
) -> serde_json::Value {
    json!({
        "snapshotSequence": 30,
        "items": rows_json(thread_id, ids, kind),
        "nextCursor": next,
        "hasMoreHistory": next.is_some(),
        "subagents": [{ "id": format!("agent-{}", ids[0]) }],
    })
}

fn bounded(
    thread_id: &str,
    ids: &[&str],
    cursor: Option<&str>,
) -> OrchestrationV2ThreadDetailSnapshot {
    serde_json::from_value(bounded_json(thread_id, ids, cursor)).unwrap()
}

fn history_page(thread_id: &str, ids: &[&str], next: Option<&str>) -> ThreadHistoryPage {
    serde_json::from_value(page_json(thread_id, ids, "user_message", next)).unwrap()
}

pub(crate) fn item_ids(store: &ClientStore, thread_id: &str) -> Vec<String> {
    store
        .projection(thread_id)
        .unwrap()
        .turn_items
        .iter()
        .map(|item| super::item_id(item).unwrap())
        .collect()
}

fn row_ids(store: &ClientStore, thread_id: &str) -> Vec<(String, u64)> {
    store
        .projection(thread_id)
        .unwrap()
        .visible_turn_items
        .iter()
        .map(|row| {
            (
                row["sourceItemId"].as_str().unwrap().to_owned(),
                row["position"].as_u64().unwrap(),
            )
        })
        .collect()
}

fn paging(store: &ClientStore, thread_id: &str) -> ThreadHistoryPaging {
    store.thread_history(thread_id).cloned().unwrap()
}

#[test]
fn a_thread_snapshot_keeps_its_history_cursor_and_decodes_without_one() {
    let mut store = seeded();
    store.set_thread_snapshot(bounded("t1", &["i5", "i6"], Some("cur-1")));
    assert_eq!(
        paging(&store, "t1"),
        ThreadHistoryPaging {
            cursor: Some("cur-1".into()),
            has_more: true,
            loading: false,
            error: None,
        }
    );
    assert!(paging(&store, "t1").shows_control());
    assert_eq!(item_ids(&store, "t1"), ["i5", "i6"]);

    let mut legacy = serde_json::to_value(bounded("t2", &["i1"], None)).unwrap();
    let fields = legacy.as_object_mut().unwrap();
    for key in ["historyCursor", "hasMoreHistory", "latestLocalTurnOrdinal"] {
        fields.remove(key);
    }
    let legacy: OrchestrationV2ThreadDetailSnapshot = serde_json::from_value(legacy).unwrap();
    store.set_thread_snapshot(legacy);
    assert_eq!(paging(&store, "t2"), ThreadHistoryPaging::default());
    assert!(!paging(&store, "t2").shows_control(), "a whole thread");
}

#[test]
fn history_pages_prepend_in_order_dedupe_and_chain_their_cursors() {
    let mut store = seeded();
    store.set_thread_snapshot(bounded("t1", &["i5", "i6"], Some("cur-1")));
    let revision = store.projection_revision("t1");

    assert_eq!(store.begin_history_load("t1").as_deref(), Some("cur-1"));
    assert_eq!(store.begin_history_load("t1"), None, "one load at a time");
    assert!(paging(&store, "t1").loading);

    // The page overlaps the window by one row, which keeps its newer copy.
    assert!(store.prepend_history_page(
        "t1",
        "cur-1",
        history_page("t1", &["i3", "i4", "i5"], Some("cur-2")),
        false
    ));
    assert_eq!(item_ids(&store, "t1"), ["i3", "i4", "i5", "i6"]);
    assert_eq!(
        row_ids(&store, "t1"),
        [
            ("i3".into(), 0),
            ("i4".into(), 1),
            ("i5".into(), 2),
            ("i6".into(), 3)
        ]
    );
    assert_eq!(
        store.projection_revision("t1"),
        revision + 1,
        "the timeline rebuilds"
    );
    assert_eq!(
        paging(&store, "t1"),
        ThreadHistoryPaging {
            cursor: Some("cur-2".into()),
            has_more: true,
            loading: false,
            error: None,
        }
    );

    assert_eq!(store.begin_history_load("t1").as_deref(), Some("cur-2"));
    assert!(store.prepend_history_page(
        "t1",
        "cur-2",
        history_page("t1", &["i1", "i2"], None),
        false
    ));
    assert_eq!(item_ids(&store, "t1"), ["i1", "i2", "i3", "i4", "i5", "i6"]);
    let agents: Vec<&str> = store
        .projection("t1")
        .unwrap()
        .subagents
        .iter()
        .map(|agent| agent["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        agents,
        ["agent-i1", "agent-i3"],
        "older records go in front"
    );
    assert_eq!(
        paging(&store, "t1"),
        ThreadHistoryPaging::default(),
        "the last page ends the history"
    );
    assert!(!paging(&store, "t1").shows_control());
    assert_eq!(
        store.begin_history_load("t1"),
        None,
        "nothing earlier is left"
    );
}

#[test]
fn a_page_for_a_replaced_cursor_is_dropped_and_a_failure_offers_a_retry() {
    let mut store = seeded();
    store.set_thread_snapshot(bounded("t1", &["i5", "i6"], Some("cur-1")));
    assert_eq!(store.begin_history_load("t1").as_deref(), Some("cur-1"));
    // A window that shares no row with the held one replaces it and its cursor.
    store.set_thread_snapshot(bounded("t1", &["i8", "i9"], Some("cur-9")));
    assert_eq!(paging(&store, "t1").cursor.as_deref(), Some("cur-9"));
    assert!(!paging(&store, "t1").loading);
    let revision = store.projection_revision("t1");
    assert!(!store.prepend_history_page(
        "t1",
        "cur-1",
        history_page("t1", &["i3", "i4"], None),
        false
    ));
    assert_eq!(item_ids(&store, "t1"), ["i8", "i9"]);
    assert_eq!(store.projection_revision("t1"), revision);

    assert_eq!(store.begin_history_load("t1").as_deref(), Some("cur-9"));
    store.fail_history_load("t1", "cur-9", "thread history page answered 500".into());
    let failed = paging(&store, "t1");
    assert!(!failed.loading);
    assert_eq!(
        failed.error.as_deref(),
        Some("thread history page answered 500")
    );
    assert!(failed.shows_control());
    assert_eq!(
        store.begin_history_load("t1").as_deref(),
        Some("cur-9"),
        "retry"
    );
    assert_eq!(paging(&store, "t1").error, None);
}

#[test]
fn a_fresh_window_keeps_the_older_turns_already_loaded() {
    let mut store = seeded();
    store.set_thread_snapshot(bounded("t1", &["i5", "i6"], Some("cur-1")));
    store.begin_history_load("t1");
    store.prepend_history_page(
        "t1",
        "cur-1",
        history_page("t1", &["i3", "i4"], Some("cur-2")),
        false,
    );
    // A live delta reloads the window, which slid past i5 as i7 arrived.
    store.set_thread_snapshot(bounded("t1", &["i6", "i7"], Some("cur-6")));
    assert_eq!(item_ids(&store, "t1"), ["i3", "i4", "i5", "i6", "i7"]);
    assert_eq!(
        row_ids(&store, "t1").last(),
        Some(&("i7".to_owned(), 4)),
        "positions follow the merged timeline"
    );
    assert_eq!(
        paging(&store, "t1").cursor.as_deref(),
        Some("cur-2"),
        "the cursor still points before the oldest row held"
    );
    // The same window again is no change at all.
    let revision = store.projection_revision("t1");
    store.set_thread_snapshot(bounded("t1", &["i6", "i7"], Some("cur-6")));
    assert_eq!(store.projection_revision("t1"), revision);

    // A complete projection ends the paging; leaving the shell drops it.
    store.set_projection(projection("t1"));
    assert_eq!(store.thread_history("t1"), None);
    store.set_thread_snapshot(bounded("t2", &["i5"], Some("cur-1")));
    store.reset_for_new_server();
    assert_eq!(store.thread_history("t2"), None);
}

#[test]
fn a_failed_snapshot_load_shows_until_a_retry_or_a_snapshot() {
    let mut store = seeded();
    let revision = store.revision();
    store.set_projection_error("t1", "HTTP 500".into());
    assert_eq!(store.projection_error("t1"), Some("HTTP 500"));
    assert!(store.revision() > revision, "the timeline re-derives");
    store.clear_projection_error("t1");
    assert_eq!(store.projection_error("t1"), None);

    store.set_projection_error("t1", "timed out".into());
    store.set_thread_snapshot(bounded("t1", &["i5"], None));
    assert_eq!(store.projection_error("t1"), None, "a clean load clears it");

    store.set_projection_error("t1", "offline".into());
    store.reset_for_new_server();
    assert_eq!(store.projection_error("t1"), None);
}

#[test]
fn a_hidden_live_item_stays_hidden_when_its_page_arrives() {
    let mut store = seeded();
    let mut window = bounded_json("t1", &["i5", "i6"], Some("cur-1"));
    // The snapshot holds i4 (a live item its window does not show).
    let hidden = item_json("t1", "i4", 4, "assistant_message");
    window["projection"]["turnItems"]
        .as_array_mut()
        .unwrap()
        .push(hidden);
    store.set_thread_snapshot(serde_json::from_value(window).unwrap());
    store.begin_history_load("t1");
    store.prepend_history_page(
        "t1",
        "cur-1",
        history_page("t1", &["i3", "i4"], None),
        false,
    );
    assert_eq!(item_ids(&store, "t1"), ["i3", "i5", "i6", "i4"]);
    let rows: Vec<String> = row_ids(&store, "t1")
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(rows, ["i3", "i5", "i6"]);
}

#[test]
fn notices_expire_by_their_ttl() {
    use crate::store::{ClientStore, NoticeTone};
    let mut store = ClientStore::new();
    store.push_notice_at(NoticeTone::Info, "saved", 1_000);
    assert_eq!(
        store.notice_expires_at_ms(),
        Some(1_000 + 5_000),
        "info lasts five seconds"
    );
    assert!(!store.expire_notice_if_due(5_999));
    assert!(store.notice().is_some());
    assert!(store.expire_notice_if_due(6_000));
    assert!(store.notice().is_none(), "the notice expired");

    store.push_notice_at(NoticeTone::Error, "failed", 1_000);
    assert_eq!(
        store.notice_expires_at_ms(),
        Some(1_000 + 8_000),
        "errors last eight seconds"
    );
    assert!(!store.expire_notice_if_due(8_999));
    assert!(store.expire_notice_if_due(9_000));

    store.push_notice(NoticeTone::Info, "stamped now");
    let notice = store.notice().expect("a notice");
    assert!(
        notice.created_at_ms > 0,
        "push_notice stamps the real clock"
    );
    assert_eq!(
        notice.duration_ms,
        Some(crate::store::DEFAULT_NOTICE_DURATION_MS)
    );
    store.dismiss_notice(notice.id);
    assert_eq!(
        store.notice_expires_at_ms(),
        None,
        "a dismissed notice never expires"
    );
}

#[test]
fn a_config_snapshot_carries_its_usage_limit_sources_into_the_store() {
    let golden = t3_parity_harness::load_golden_json("contracts/auth_server.json");
    let mut config = golden["schemas"]["ServerConfig"]["samples"]
        .as_array()
        .and_then(|samples| samples.iter().find(|sample| sample["name"] == "minimal"))
        .map(|sample| sample["output"].clone())
        .expect("a server config sample");
    config["usageLimitSources"] = json!([
        { "id": "cliproxy-hub", "kind": "cliproxy", "label": "CLI Proxy",
          "endpoint": "https://cliproxy-hub.omaralex.dev/v0/management",
          "accounts": [{ "id": "omar.json", "driver": "codex", "email": "omar@example.com",
              "usageLimits": { "checkedAt": "2026-12-08T09:00:00.000Z",
                  "windows": [{ "id": "primary", "kind": "session", "label": "5h limit",
                      "usedPercent": 40 }] } }] },
        { "id": "future", "kind": "someNewKind", "label": "Future" },
    ]);
    let mut store = ClientStore::new();
    store.set_config(serde_json::from_value(config.clone()).expect("a server config"));
    let sources = store.usage_limit_sources();
    assert_eq!(sources.len(), 1, "the unknown kind is skipped");
    assert_eq!(sources[0].id, "cliproxy-hub");
    assert_eq!(
        sources[0].accounts[0].email.as_deref(),
        Some("omar@example.com")
    );

    let revision = store.revision();
    config
        .as_object_mut()
        .expect("a config object")
        .remove("usageLimitSources");
    store.set_config(serde_json::from_value(config).expect("a server config"));
    assert_eq!(
        store.usage_limit_sources().len(),
        1,
        "a snapshot without the key keeps the sources the stream carried"
    );
    assert!(store.revision() > revision);
}
