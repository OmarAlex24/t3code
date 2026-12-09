//! Wire-contract parity: the JSON a Nightly server and web client put on the wire, decoded
//! through the Rust contract (`t3-contracts`) and the client's lenient decoders
//! (`t3-client-runtime`), and malformed payloads refused with a typed error instead of a panic.
//!
//! The fixtures follow `packages/contracts/src` (`orchestrationV2.ts`, `composerContext.ts`,
//! `peerLink.ts`, `issue.ts`, `pullRequest.ts`, `usage.ts`) and what the Nightly server emits
//! beyond the schema: `null` for an optional key it read back from SQLite.

use serde_json::{Value, json};
use t3_client_runtime::ClientError;
use t3_client_runtime::commands::{
    BoundImageAttachment, ChatImageAttachmentRef, DispatchMode, message_dispatch,
};
use t3_client_runtime::peer_links::{PeerLinkHealth, decode_peer_links};
use t3_client_runtime::utility_rpc::{
    ChecksState, Mergeability, PullRequestState, decode_issue_detail, decode_issues,
    decode_pull_request_detail, decode_pull_requests, decode_usage_summary,
};
use t3_client_runtime::wire::{ShellStreamItem, ThreadHistoryPage};
use t3_contracts::orchestration_v2::{
    OrchestrationV2Command, OrchestrationV2DeliveryIntent, OrchestrationV2DomainEvent,
    OrchestrationV2ThreadDetailSnapshot, OrchestrationV2TurnItem,
};

/// The clock the fixtures read: 2026-12-08T10:00:00Z.
const NOW_MS: i64 = 1_796_724_000_000;
const THREAD: &str = "thread-parity";

/// The fields every turn item carries, with the explicit `null`s the server writes.
fn item(id: &str, ordinal: u64, fields: &Value) -> Value {
    let mut item = json!({
        "id": id, "threadId": THREAD, "runId": "run-2", "nodeId": null,
        "providerThreadId": null, "providerTurnId": null, "nativeItemRef": null,
        "parentItemId": null, "ordinal": ordinal, "status": "completed", "title": null,
        "startedAt": "2026-12-08T09:57:00.000Z", "completedAt": "2026-12-08T09:58:00.000Z",
        "updatedAt": "2026-12-08T09:58:00.000Z",
    });
    for (key, value) in fields.as_object().into_iter().flatten() {
        item[key] = value.clone();
    }
    item
}

/// The task delegated to Boat, running on Pi there: a `subagent` turn item whose optional keys
/// arrive as `null`.
fn remote_subagent_item() -> Value {
    item(
        "item-sub-8a",
        3,
        &json!({
            "status": "running", "completedAt": null,
            "type": "subagent", "subagentId": "node-sub-8a", "origin": "app_owned",
            "driver": "remote", "providerInstanceId": "pi", "childThreadId": null,
            "remoteChild": { "environmentId": "env-boat", "threadId": "t-8a", "label": "Boat",
                             "title": "Wave 8A" },
            "prompt": "Run the parity harness on Boat", "progress": null, "result": null,
            "promptOmitted": null, "resultOmitted": null,
        }),
    )
}

/// The failed delegated task's notification, which wakes the run after it.
fn failed_notification_item() -> Value {
    item(
        "item-notice-8a",
        4,
        &json!({
            "type": "notification", "status": "failed",
            "source": { "kind": "delegated_task", "taskIds": ["node-sub-8a"] },
            "outcome": "failed", "summary": "Delegated task \"Wave 8A\" failed",
            "detail": "The harness timed out after 600s.",
        }),
    )
}

/// The `OrchestrationV2Subagent` record of the same task, as `subagents` and
/// `subagent.updated` carry it.
fn remote_subagent_record() -> Value {
    json!({
        "id": "node-sub-8a", "threadId": THREAD, "runId": "run-1", "parentNodeId": "node-root",
        "origin": "app_owned", "createdBy": "agent", "driver": "remote",
        "providerInstanceId": "pi", "providerThreadId": null, "childThreadId": null,
        "remoteChild": { "environmentId": "env-boat", "threadId": "t-8a", "label": "Boat" },
        "nativeTaskRef": null, "prompt": "Run the parity harness on Boat", "title": "Wave 8A",
        "model": null, "status": "failed", "progress": null, "result": null,
        "startedAt": "2026-12-08T09:55:00.000Z", "completedAt": "2026-12-08T09:57:00.000Z",
        "updatedAt": "2026-12-08T09:57:00.000Z", "promptOmitted": null, "resultOmitted": null,
    })
}

fn row(position: u64, item: &Value) -> Value {
    json!({
        "position": position, "visibility": "local", "sourceThreadId": THREAD,
        "sourceItemId": item["id"], "item": item,
    })
}

fn user_message_item() -> Value {
    item(
        "item-user",
        1,
        &json!({
            "runId": "run-1", "type": "user_message", "messageId": "msg-user",
            "createdBy": "user", "creationSource": "web", "inputIntent": "queued_turn",
            "text": "Match ![image.png](t3-context://v1/image/image_a1) 1:1",
            "context": { "version": 1, "records": [image_record("image_a1", "att_1")] },
            "attachments": [attachment("att_1")],
        }),
    )
}

/// `/api/orchestration/threads/:id/bounded`: the latest window, with a cursor before it.
fn bounded_snapshot() -> Value {
    let items = [
        user_message_item(),
        remote_subagent_item(),
        failed_notification_item(),
    ];
    json!({
        "snapshotSequence": 412,
        "projection": {
            "thread": {
                "createdBy": "user", "creationSource": "web", "id": THREAD, "projectId": "p1",
                "title": "Wire parity", "providerInstanceId": "claudeAgent",
                "modelSelection": { "instanceId": "claudeAgent", "model": "claude-opus-5-5" },
                "runtimeMode": "approval-required", "interactionMode": "default",
                "branch": "t3/wire-parity", "worktreePath": null,
                "activeProviderThreadId": null,
                "lineage": { "parentThreadId": null, "rootThreadId": THREAD },
                "forkedFrom": null, "createdAt": "2026-12-08T09:00:00.000Z",
                "updatedAt": "2026-12-08T09:58:00.000Z", "archivedAt": null,
                "settledOverride": null, "settledAt": null, "lastVisitedAt": null,
                "deletedAt": null,
            },
            "runs": [], "attempts": [], "nodes": [],
            "subagents": [remote_subagent_record()],
            "providerSessions": [], "providerThreads": [], "providerTurns": [],
            "runtimeRequests": [], "messages": [], "plans": [],
            "turnItems": items,
            "checkpointScopes": [], "checkpoints": [], "contextHandoffs": [],
            "contextTransfers": [],
            "visibleTurnItems": items.iter().zip(1..).map(|(item, at)| row(at, item))
                .collect::<Vec<_>>(),
            "updatedAt": "2026-12-08T09:58:00.000Z",
        },
        "historyCursor": "cursor-412",
        "hasMoreHistory": true,
        "latestLocalTurnOrdinal": null,
    })
}

/// `/api/orchestration/threads/:id/history`: the rows before the cursor, one of an item type
/// this build has never heard of.
fn history_page() -> Value {
    let mut future = item("item-future", 2, &json!({ "type": "hologram" }));
    future["progress"] = Value::Null;
    json!({
        "snapshotSequence": 412,
        "items": [row(1, &remote_subagent_item()), row(2, &future),
                  row(3, &failed_notification_item())],
        "nextCursor": null,
        "hasMoreHistory": false,
        "subagents": [remote_subagent_record()],
    })
}

#[test]
fn a_bounded_snapshot_keeps_null_optionals_the_remote_task_and_its_failure() {
    let snapshot: OrchestrationV2ThreadDetailSnapshot =
        serde_json::from_value(bounded_snapshot()).expect("the bounded window decodes");
    assert_eq!(snapshot.snapshot_sequence.get(), 412);
    assert_eq!(
        snapshot
            .history_cursor
            .as_ref()
            .map(|cursor| cursor.as_ref().map(ToString::to_string)),
        Some(Some("cursor-412".to_owned()))
    );
    assert_eq!(snapshot.has_more_history, Some(true));
    assert_eq!(
        snapshot.latest_local_turn_ordinal,
        Some(None),
        "an explicit null stays distinct from an absent key"
    );
    let projection = &snapshot.projection;
    assert_eq!(projection.turn_items.len(), 3);
    let OrchestrationV2TurnItem::UserMessage(user) = &projection.turn_items[0] else {
        panic!("the prompt stays a user message");
    };
    assert_eq!(user.attachments.len(), 1);
    assert_eq!(
        user.context
            .as_ref()
            .and_then(|context| context.get("records")),
        Some(&json!([image_record("image_a1", "att_1")]))
    );
    let OrchestrationV2TurnItem::Subagent(task) = &projection.turn_items[1] else {
        panic!("the delegated task stays a subagent item");
    };
    assert_eq!(task.driver.to_string(), "remote");
    assert_eq!(task.provider_instance_id.to_string(), "pi");
    assert_eq!(task.child_thread_id, None);
    assert_eq!(
        task.remote_child
            .as_ref()
            .and_then(|remote| remote.get("label")),
        Some(&json!("Boat"))
    );
    assert!(task.progress.is_none() && task.result.is_none());
    assert!(task.prompt_omitted.is_none() && task.result_omitted.is_none());
    let OrchestrationV2TurnItem::Notification(notice) = &projection.turn_items[2] else {
        panic!("the failure stays a notification item");
    };
    assert_eq!(notice.source.get("kind"), Some(&json!("delegated_task")));
    assert_eq!(
        serde_json::to_value(notice.outcome).ok(),
        Some(json!("failed"))
    );
    assert_eq!(
        notice.summary.to_string(),
        "Delegated task \"Wave 8A\" failed"
    );
    assert_eq!(projection.subagents, [remote_subagent_record()]);
    assert_eq!(projection.visible_turn_items.len(), 3);

    let encoded = serde_json::to_value(&snapshot).expect("re-encodes");
    assert_eq!(encoded["latestLocalTurnOrdinal"], Value::Null);
    let task = &encoded["projection"]["turnItems"][1];
    for key in ["progress", "remoteChild", "promptOmitted", "resultOmitted"] {
        let expected = (key == "remoteChild").then(|| remote_subagent_item()[key].clone());
        assert_eq!(
            task.get(key).cloned(),
            expected,
            "{key}: a null optional goes back out omitted, as the TS schema writes it"
        );
    }
    let again: OrchestrationV2ThreadDetailSnapshot =
        serde_json::from_value(encoded).expect("its own encoding decodes");
    assert_eq!(again, snapshot);
}

#[test]
fn a_history_page_keeps_the_remote_task_drops_unknown_rows_and_reads_a_null_cursor() {
    let page: ThreadHistoryPage =
        serde_json::from_value(history_page()).expect("the history page decodes");
    assert_eq!(page.snapshot_sequence, 412);
    assert_eq!(page.next_cursor, None);
    assert!(!page.has_more_history && !page.detached && !page.has_earlier_user_message);
    let ids: Vec<&str> = page
        .items
        .iter()
        .map(|row| row.source_item_id.as_str())
        .collect();
    assert_eq!(
        ids,
        ["item-sub-8a", "item-notice-8a"],
        "an unknown item type is skipped, the rest kept in order"
    );
    assert!(matches!(
        page.items[0].item,
        OrchestrationV2TurnItem::Subagent(_)
    ));
    assert_eq!(page.subagents, [remote_subagent_record()]);
}

#[test]
fn domain_events_keep_null_and_absent_envelope_keys_apart() {
    let turn_item_updated = json!({
        "id": "evt-1", "threadId": THREAD, "runId": null, "nodeId": null,
        "providerInstanceId": "pi", "occurredAt": "2026-12-08T09:57:00.000Z",
        "type": "turn-item.updated", "payload": remote_subagent_item(),
    });
    let event: OrchestrationV2DomainEvent =
        serde_json::from_value(turn_item_updated.clone()).expect("turn-item.updated decodes");
    let OrchestrationV2DomainEvent::TurnItemUpdated(updated) = &event else {
        panic!("decoded as {event:?}");
    };
    assert!(matches!(
        updated.payload,
        OrchestrationV2TurnItem::Subagent(_)
    ));
    let encoded = serde_json::to_value(&event).expect("re-encodes");
    assert_eq!(encoded["runId"], Value::Null, "null stays null");
    assert!(encoded.get("driver").is_none(), "absent stays absent");
    assert_eq!(encoded["providerInstanceId"], "pi");

    let subagent_updated = json!({
        "id": "evt-2", "threadId": THREAD, "runId": "run-1",
        "occurredAt": "2026-12-08T09:57:00.000Z", "type": "subagent.updated",
        "payload": remote_subagent_record(),
    });
    let event: OrchestrationV2DomainEvent =
        serde_json::from_value(subagent_updated).expect("subagent.updated decodes");
    let OrchestrationV2DomainEvent::SubagentUpdated(updated) = event else {
        panic!("decoded as another member");
    };
    assert_eq!(updated.payload.get("progress"), Some(&Value::Null));
    assert_eq!(updated.payload.get("status"), Some(&json!("failed")));
}

fn attachment(id: &str) -> Value {
    json!({ "type": "image", "id": id, "name": "image.png", "mimeType": "image/png",
            "sizeBytes": 48_213 })
}

fn image_record(context_id: &str, attachment_id: &str) -> Value {
    json!({
        "version": 1, "contextId": context_id, "label": "image.png",
        "attachmentId": attachment_id, "name": "image.png", "mimeType": "image/png",
        "sizeBytes": 48_213, "kind": "image",
    })
}

/// What Nightly's `dispatchThreadMessage` sends for a prompt with one pasted image.
fn nightly_dispatch(mode: DispatchMode) -> Value {
    let mut command = json!({
        "type": "message.dispatch", "createdBy": "user", "creationSource": "web",
        "commandId": "cmd-1", "threadId": THREAD, "messageId": "msg-2",
        "text": "Crop it like ![image.png](t3-context://v1/image/image_a1)",
        "attachments": [attachment("att_1")],
        "dispatchMode": { "type": if mode == DispatchMode::Queue {
            "queue_after_active"
        } else {
            "start_immediately"
        } },
        "context": { "version": 1, "records": [image_record("image_a1", "att_1")] },
    });
    if mode == DispatchMode::Steer {
        command["deliveryIntent"] = json!("steer");
    }
    command
}

#[test]
fn message_dispatch_with_an_image_context_steers_or_queues_as_nightly_sends_it() {
    let image = BoundImageAttachment {
        attachment: ChatImageAttachmentRef {
            id: "att_1".into(),
            name: "image.png".into(),
            mime_type: "image/png".into(),
            size_bytes: 48_213,
        },
        context_id: "image_a1".into(),
    };
    for mode in [DispatchMode::Steer, DispatchMode::Queue] {
        let nightly = nightly_dispatch(mode);
        let ours = message_dispatch(
            "cmd-1",
            THREAD,
            "msg-2",
            "Crop it like ![image.png](t3-context://v1/image/image_a1)",
            std::slice::from_ref(&image),
            None,
            mode,
        );
        assert_eq!(
            ours, nightly,
            "{mode:?}: the Rust client sends Nightly's wire"
        );
        let command: OrchestrationV2Command =
            serde_json::from_value(nightly.clone()).expect("the contract accepts it");
        let OrchestrationV2Command::MessageDispatch(dispatch) = &command else {
            panic!("{mode:?}: decoded as another member");
        };
        assert_eq!(dispatch.attachments, [attachment("att_1")]);
        assert_eq!(
            dispatch
                .context
                .as_ref()
                .and_then(|context| context.get("records")),
            Some(&json!([image_record("image_a1", "att_1")]))
        );
        assert_eq!(
            dispatch.delivery_intent,
            (mode == DispatchMode::Steer).then_some(OrchestrationV2DeliveryIntent::Steer)
        );
        assert_eq!(
            serde_json::to_value(&command).expect("re-encodes"),
            nightly,
            "{mode:?}: the contract round-trips it key for key"
        );
    }
}

#[test]
fn peer_links_read_reachable_failing_expired_and_expiring_soon() {
    let link = |id: &str, expires: &str, status: &str, error: Value| {
        json!({
            "environmentId": id, "label": id.trim_start_matches("env-"),
            "urls": [format!("https://{id}.tail1234.ts.net")], "access": "full-access",
            "linkedAt": "2026-11-20T10:00:00.000Z", "expiresAt": expires,
            "lastReachedAt": "2026-12-08T09:00:00.000Z", "lastError": error, "status": status,
        })
    };
    let list = decode_peer_links(&json!({ "links": [
        link("env-boat", "2027-02-18T10:00:00.000Z", "reachable", Value::Null),
        link("env-instabox", "2027-02-26T09:00:00.000Z", "reachable",
             json!("Session revoked on InstaBox")),
        link("env-old", "2026-12-01T10:00:00.000Z", "expired", Value::Null),
        link("env-soon", "2026-12-11T09:00:00.000Z", "reachable", Value::Null),
        { "environmentId": "env-future", "label": "Future", "access": "root",
          "linkedAt": "2026-11-20T10:00:00.000Z", "expiresAt": "2027-02-18T10:00:00.000Z",
          "status": "reachable" },
    ]}))
    .expect("the list decodes");
    let health: Vec<(String, PeerLinkHealth, String)> = list
        .links
        .iter()
        .map(|link| {
            let health = PeerLinkHealth::of(link, NOW_MS);
            let label = health.label();
            (link.environment_id.clone(), health, label)
        })
        .collect();
    let labels: Vec<(&str, &str)> = health
        .iter()
        .map(|(id, _, label)| (id.as_str(), label.as_str()))
        .collect();
    assert_eq!(
        labels,
        [
            ("env-boat", "Reachable"),
            ("env-instabox", "Failing"),
            ("env-old", "Expired"),
            ("env-soon", "Expires in 3 days"),
        ],
        "a link with an access level this build cannot read is skipped"
    );
    assert_eq!(
        health[1].1.status_text(),
        "Session revoked on InstaBox",
        "a failing link says why"
    );
    let attention: Vec<bool> = health
        .iter()
        .map(|(_, health, _)| health.needs_attention())
        .collect();
    assert_eq!(attention, [false, true, true, true]);
}

fn pull_request_entry(number: u64, updated: &str, fields: &Value) -> Value {
    let mut entry = json!({
        "provider": "github", "host": "github.com", "projectId": "p1",
        "projectTitle": "t3code", "repository": "pingdotgg/t3code", "number": number,
        "title": format!("PR {number}"),
        "url": format!("https://github.com/pingdotgg/t3code/pull/{number}"),
        "author": { "login": "juliusmarminge", "name": "Julius", "avatarUrl": null },
        "headBranch": format!("feat/{number}"), "baseBranch": "main", "state": "open",
        "isDraft": false, "mergeability": "mergeable", "additions": 10, "deletions": 2,
        "createdAt": "2026-12-01T10:00:00.000Z", "updatedAt": updated,
        "viewerReviewRequested": false, "labels": [], "checksState": "passing",
    });
    for (key, value) in fields.as_object().into_iter().flatten() {
        entry[key] = value.clone();
    }
    entry
}

#[test]
fn pull_requests_list_and_detail_decode_nightlys_shapes() {
    let list = decode_pull_requests(&json!({
        "viewers": { "github.com": "t3dotgg", "gitlab.com": null },
        "providers": [{ "host": "github.com", "kind": "github", "searchesOnHost": true,
                        "projectCount": 1, "configured": true, "detail": null }],
        "entries": [
            pull_request_entry(49644, "2026-12-08T08:00:00.000Z",
                               &json!({ "checksState": "failing" })),
            pull_request_entry(49701, "2026-12-08T09:45:00.000Z",
                               &json!({ "isDraft": true, "checksState": "pending",
                                        "labels": [{ "name": "rust", "color": "dea584" }] })),
            { "number": "not a number" },
        ],
        "errors": [{ "projectId": "p2", "projectTitle": "gone", "message": "not a repo" }],
        "truncated": false, "nextCursors": {}
    }))
    .expect("the list decodes");
    let numbers: Vec<u64> = list.entries.iter().map(|entry| entry.number).collect();
    assert_eq!(
        numbers,
        [49701, 49644],
        "newest first; the broken row skipped"
    );
    assert!(list.entries[0].is_draft);
    assert_eq!(list.entries[0].checks_state, Some(ChecksState::Pending));
    assert_eq!(list.entries[1].checks_state, Some(ChecksState::Failing));
    assert_eq!(
        list.viewers.get("github.com").map(String::as_str),
        Some("t3dotgg")
    );
    assert!(
        !list.viewers.contains_key("gitlab.com"),
        "a null viewer is no viewer"
    );
    assert!(!list.truncated);

    let detail = decode_pull_request_detail(&json!({
        "provider": "github", "capabilities": { "comment": true },
        "viewerPermissions": { "comment": true }, "projectId": "p1", "projectTitle": "t3code",
        "workspaceRoot": "/w/t3code", "repository": "pingdotgg/t3code", "number": 49701,
        "title": "feat(rust): native pull requests", "body": "## Summary\n\nBeside the list.",
        "url": "https://github.com/pingdotgg/t3code/pull/49701",
        "author": { "login": "juliusmarminge", "name": "Julius", "avatarUrl": null },
        "state": "open", "isDraft": true, "mergeability": "conflicting", "additions": 1204,
        "deletions": 87, "changedFiles": 14, "headBranch": "feat/rust-prs", "baseBranch": "main",
        "createdAt": "2026-12-06T10:00:00.000Z", "updatedAt": "2026-12-08T09:45:00.000Z",
        "mergedAt": null, "closedAt": null,
        "reviewers": [{ "login": "t3dotgg", "name": "Theo", "avatarUrl": null }],
        "labels": [{ "name": "rust", "color": "dea584" }],
        "checks": [{ "name": "check", "status": "pending", "description": null, "url": null }],
        "mergeCapabilities": {}
    }))
    .expect("the detail decodes");
    assert_eq!(detail.number, 49701);
    assert_eq!(detail.state, PullRequestState::Open);
    assert_eq!(detail.mergeability, Mergeability::Conflicting);
    assert_eq!(
        (detail.additions, detail.deletions, detail.changed_files),
        (1204, 87, 14)
    );
    assert_eq!(detail.reviewers.len(), 1);
    assert_eq!(detail.checks.len(), 1);
}

fn issue(key: &str, updated: &str) -> Value {
    json!({
        "tracker": "github", "host": "github.com", "scope": "pingdotgg/t3code", "key": key,
        "displayKey": format!("#{key}"), "title": format!("Issue {key}"),
        "url": format!("https://github.com/pingdotgg/t3code/issues/{key}"),
        "author": { "login": "octocat", "name": null, "avatarUrl": null },
        "state": { "category": "open", "name": "Open" },
        "createdAt": "2026-12-01T10:00:00.000Z", "updatedAt": updated, "closedAt": null,
        "assignees": [], "labels": [{ "name": "bug", "color": "d73a4a" }], "commentCount": 4,
        "projectId": "p1", "projectTitle": "t3code",
    })
}

#[test]
fn issues_list_and_detail_decode_nightlys_shapes() {
    let list = decode_issues(&json!({
        "viewers": {},
        "trackers": [{ "tracker": "github", "host": "github.com", "projectCount": 1,
                       "capabilities": null, "configured": true, "detail": null }],
        "entries": [issue("4120", "2026-12-08T07:00:00.000Z"),
                    issue("4133", "2026-12-08T09:30:00.000Z"),
                    { "key": 4140 }],
        "errors": [], "nextCursors": {}
    }))
    .expect("the list decodes");
    let keys: Vec<&str> = list
        .entries
        .iter()
        .map(|entry| entry.key.as_str())
        .collect();
    assert_eq!(
        keys,
        ["4133", "4120"],
        "newest first; the broken row skipped"
    );
    assert_eq!(list.entries[0].comment_count, 4);
    assert_eq!(list.trackers.len(), 1);

    let mut detail = issue("4133", "2026-12-08T09:30:00.000Z");
    for (key, value) in json!({
        "writable": true, "capabilities": { "comment": true },
        "viewerPermissions": { "setState": true, "comment": true },
        "states": [{ "category": "open", "name": "Open" },
                   { "category": "closed", "name": "Closed", "closeReason": "completed" }],
        "viewer": "t3dotgg", "events": [], "linkedPullRequests": [],
        "body": "Picking an issue should open a thread **ready to work**.",
        "comments": [{ "id": "c1", "author": { "login": "juliusmarminge" },
                       "body": "The draft could carry the labels too.",
                       "createdAt": "2026-12-07T12:00:00.000Z", "url": null }],
        "commentsCursor": null
    })
    .as_object()
    .into_iter()
    .flatten()
    {
        detail[key] = value.clone();
    }
    let detail = decode_issue_detail(&detail).expect("the detail decodes");
    assert_eq!(detail.display_key, "#4133");
    assert!(detail.writable);
    assert_eq!(detail.states.len(), 2);
    assert_eq!(detail.comments.len(), 1);
    assert_eq!(detail.comments_cursor, None);
}

#[test]
fn a_usage_summary_totals_nightlys_buckets_sources_and_access_requests() {
    let bucket = |day: &str, provider: &str, model: &str, cost: f64, split: Option<Value>| {
        let mut bucket = json!({
            "day": day, "provider": provider, "model": model,
            "totals": { "uncachedInputTokens": 1_000, "cachedInputTokens": 9_000,
                        "cacheCreationTokens": 500, "outputTokens": 2_000,
                        "reasoningTokens": 300 },
            "costUsd": cost, "cacheSavingsUsd": 0.5, "costSource": "modelPriced",
            "records": 10, "unpricedRecords": 0, "sessions": 2,
        });
        if let Some(split) = split {
            bucket["categoryCostUsd"] = split;
        }
        bucket
    };
    let totals = decode_usage_summary(&json!({
        "contractVersion": 6, "readAt": "2026-12-08T10:00:00.000Z", "timeZone": "UTC",
        "sinceDay": "2026-11-09", "untilDay": "2026-12-08",
        "buckets": [
            bucket("2026-12-07", "claude", "claude-opus-5-5", 3.0,
                   Some(json!({ "input": 1.0, "cacheRead": 0.5, "cacheWrite": 0.5,
                                "output": 1.0 }))),
            bucket("2026-12-08", "codex", "gpt-6", 1.0, None),
            bucket("2026-12-08", "claude", "claude-opus-5-5", 2.0, None),
            { "day": "2026-12-08", "provider": "claude", "totals": "garbled" },
        ],
        "sources": [
            { "fingerprint": { "provider": "claude" }, "status": "ok", "scannedFiles": 4,
              "skippedFiles": 0, "malformedRecords": 0, "distinctSessions": 3,
              "message": null },
            { "fingerprint": { "provider": "codex" }, "status": "ok", "scannedFiles": 1,
              "skippedFiles": 0, "malformedRecords": 0, "distinctSessions": 1,
              "message": null, "refreshing": true },
        ],
        "pricing": { "status": "cached", "source": "models.dev", "fetchedAt": null,
                     "knownModels": 412 },
        "scanDurationMs": 84,
        "accessRequests": [{ "instanceId": "cursor", "driver": "cursor", "provider": "cursor",
                             "paths": [] }]
    }))
    .expect("the summary decodes");
    assert_eq!(totals.tokens, 3 * 12_500, "the garbled bucket is skipped");
    assert!((totals.cost_usd - 6.0).abs() < 1e-9);
    assert_eq!(totals.sessions, 4);
    assert!(totals.refreshing);
    assert_eq!(totals.access_requests, 1);
    let providers: Vec<(&str, u64)> = totals
        .providers
        .iter()
        .map(|share| (share.provider.as_str(), share.sessions))
        .collect();
    assert_eq!(providers, [("claude", 3), ("codex", 1)], "costliest first");
    let days: Vec<&str> = totals.daily.iter().map(|day| day.key.as_str()).collect();
    assert_eq!(days, ["2026-12-07", "2026-12-08"]);
    assert!(
        (totals.unsplit_cost() - 3.0).abs() < 1e-9,
        "{}",
        totals.unsplit_cost()
    );
}

fn decode_error<T: std::fmt::Debug>(result: Result<T, ClientError>, what: &str) -> String {
    match result {
        Err(ClientError::Decode {
            what: seen,
            message,
        }) => {
            assert_eq!(seen, what);
            message
        }
        other => panic!("{what}: expected a decode error, got {other:?}"),
    }
}

#[test]
fn malformed_utility_payloads_fail_with_a_typed_decode_error() {
    for bad in [json!(null), json!([]), json!("links"), json!(7)] {
        decode_error(decode_peer_links(&bad), "peer links");
        decode_error(decode_issues(&bad), "issues");
        decode_error(decode_issue_detail(&bad), "issue");
        decode_error(decode_pull_requests(&bad), "pull requests");
        decode_error(decode_pull_request_detail(&bad), "pull request");
        decode_error(decode_usage_summary(&bad), "usage summary");
    }
    decode_error(decode_peer_links(&json!({ "links": {} })), "peer links");
    let message = decode_error(
        decode_issue_detail(&json!({ "tracker": "github", "title": 42 })),
        "issue",
    );
    assert!(!message.is_empty());
    decode_error(
        decode_pull_request_detail(&json!({ "number": "49701" })),
        "pull request",
    );
    decode_error(
        ShellStreamItem::decode(&json!({ "sequence": 1 })),
        "shell stream item",
    );
    decode_error(
        ShellStreamItem::decode(&json!({ "kind": "thread.updated", "sequence": "x" })),
        "shell stream item",
    );
}

#[test]
fn malformed_orchestration_payloads_fail_without_panicking() {
    let mut no_projection = bounded_snapshot();
    no_projection
        .as_object_mut()
        .map(|snapshot| snapshot.remove("projection"));
    let mut negative = bounded_snapshot();
    negative["snapshotSequence"] = json!(-1);
    let mut bad_subagent = bounded_snapshot();
    bad_subagent["projection"]["turnItems"][1]["driver"] = json!(7);
    let mut empty_cursor = bounded_snapshot();
    empty_cursor["historyCursor"] = json!("   ");
    for (name, bad) in [
        ("no projection", no_projection),
        ("a negative sequence", negative),
        ("a numeric driver", bad_subagent),
        ("a blank cursor", empty_cursor),
        ("an array", json!([])),
    ] {
        assert!(
            serde_json::from_value::<OrchestrationV2ThreadDetailSnapshot>(bad).is_err(),
            "{name} is refused"
        );
    }

    let mut page = history_page();
    page["items"] = json!({});
    assert!(serde_json::from_value::<ThreadHistoryPage>(page).is_err());
    let mut page = history_page();
    page["hasMoreHistory"] = json!("yes");
    assert!(serde_json::from_value::<ThreadHistoryPage>(page).is_err());

    let mut no_thread = nightly_dispatch(DispatchMode::Queue);
    no_thread
        .as_object_mut()
        .map(|command| command.remove("threadId"));
    let mut bad_intent = nightly_dispatch(DispatchMode::Steer);
    bad_intent["deliveryIntent"] = json!("shove");
    let mut bad_attachments = nightly_dispatch(DispatchMode::Queue);
    bad_attachments["attachments"] = json!("image.png");
    let mut unknown = nightly_dispatch(DispatchMode::Queue);
    unknown["type"] = json!("message.teleport");
    for (name, bad) in [
        ("no thread", no_thread),
        ("an unknown delivery intent", bad_intent),
        ("attachments that are no list", bad_attachments),
        ("an unknown command", unknown),
    ] {
        assert!(
            serde_json::from_value::<OrchestrationV2Command>(bad).is_err(),
            "{name} is refused"
        );
    }

    let wrong_payload = json!({
        "id": "evt-3", "threadId": THREAD, "occurredAt": "2026-12-08T09:57:00.000Z",
        "type": "turn-item.updated", "payload": { "type": "subagent" },
    });
    assert!(serde_json::from_value::<OrchestrationV2DomainEvent>(wrong_payload).is_err());
    let no_clock = json!({
        "id": "evt-4", "threadId": THREAD, "type": "subagent.updated",
        "payload": remote_subagent_record(),
    });
    assert!(serde_json::from_value::<OrchestrationV2DomainEvent>(no_clock).is_err());
}
