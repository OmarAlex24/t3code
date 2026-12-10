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
use t3_client_runtime::context_references::{
    ContextReferenceOccurrence, collect_message_context_references,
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
                "lineage": { "parentThreadId": null, "rootThreadId": THREAD,
                             "relationshipToParent": null },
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
    assert_eq!(
        encoded["projection"]["thread"]["lineage"].get("relationshipToParent"),
        Some(&Value::Null),
        "a lineage key the schema reads back stays in the re-encoding"
    );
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
fn a_sent_prompt_reads_its_inline_image_reference_back_and_binds_it_to_its_attachment() {
    let snapshot: OrchestrationV2ThreadDetailSnapshot =
        serde_json::from_value(bounded_snapshot()).expect("the bounded window decodes");
    let OrchestrationV2TurnItem::UserMessage(user) = &snapshot.projection.turn_items[0] else {
        panic!("the prompt stays a user message");
    };
    let text = &user.text;
    let link = "![image.png](t3-context://v1/image/image_a1)";
    let start = text.find(link).expect("the prompt carries the image link");
    let found = collect_message_context_references(text);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0],
        ContextReferenceOccurrence {
            kind: "image".to_owned(),
            context_id: "image_a1".to_owned(),
            label: "image.png".to_owned(),
            image: true,
            start,
            end: start + link.len(),
        }
    );
    assert_eq!(&text[found[0].start..found[0].end], link);
    let record = user
        .context
        .as_ref()
        .and_then(|context| context.get("records"))
        .and_then(Value::as_array)
        .and_then(|records| records.first())
        .expect("the prompt carries one context record");
    let attachment = user
        .attachments
        .first()
        .expect("one attachment rides along");
    assert_eq!(record["contextId"], json!(found[0].context_id));
    assert_eq!(
        record["attachmentId"], attachment["id"],
        "the reference names its attachment"
    );
    assert_eq!(attachment["id"], json!("att_1"));

    let marked = "See [Image: image.png; ref=image_a1] now";
    let found = collect_message_context_references(marked);
    assert_eq!(
        found.len(),
        1,
        "the provider's marker reads back as the reference"
    );
    let marker_start = marked
        .find("[Image: image.png; ref=image_a1]")
        .expect("the marker sits in the text");
    assert_eq!(
        found[0],
        ContextReferenceOccurrence {
            kind: "image".to_owned(),
            context_id: "image_a1".to_owned(),
            label: "image.png".to_owned(),
            image: true,
            start: marker_start,
            end: marker_start + "[Image: image.png; ref=image_a1]".len(),
        }
    );

    let both = "![image.png](t3-context://v1/image/image_a1) then [Image: image.png; ref=image_a2]";
    let found = collect_message_context_references(both);
    assert_eq!(
        found.len(),
        2,
        "a link and a separate marker count once each"
    );
    assert_eq!(
        (found[0].context_id.as_str(), found[1].context_id.as_str()),
        ("image_a1", "image_a2")
    );
    assert!(
        found[0].end <= found[1].start,
        "in text order, not counted twice"
    );

    for (name, text) in rejected_reference_texts() {
        assert!(
            collect_message_context_references(text).is_empty(),
            "{name} is not a reference"
        );
    }
}

/// Prompts Nightly's `collectComposerContextReferences` rejects: a fenced link, a v2 href, and
/// ids or kinds the grammar refuses.
fn rejected_reference_texts() -> [(&'static str, &'static str); 6] {
    [
        (
            "a link inside a closed fence",
            "before\n```\n![image.png](t3-context://v1/image/image_a1)\n```\nafter",
        ),
        (
            "a v2 link",
            "See ![image.png](t3-context://v2/image/image_a1) now",
        ),
        (
            "an empty id",
            "See ![image.png](t3-context://v1/image/) now",
        ),
        (
            "an id with a space",
            "See ![image.png](t3-context://v1/image/my id) now",
        ),
        (
            "an id with a slash",
            "See ![image.png](t3-context://v1/image/a/b) now",
        ),
        (
            "an uppercase kind",
            "See ![image.png](t3-context://v1/Image/image_a1) now",
        ),
    ]
}

fn peer_link(id: &str, expires: &str, status: &str, error: &Value) -> Value {
    json!({
        "environmentId": id, "label": id.trim_start_matches("env-"),
        "urls": [format!("https://{id}.tail1234.ts.net")], "access": "full-access",
        "linkedAt": "2026-11-20T10:00:00.000Z", "expiresAt": expires,
        "lastReachedAt": "2026-12-08T09:00:00.000Z", "lastError": error, "status": status,
    })
}

#[test]
fn peer_links_read_reachable_failing_expired_unreachable_and_expiring_soon() {
    let list = decode_peer_links(&json!({ "links": [
        peer_link("env-boat", "2027-02-18T10:00:00.000Z", "reachable", &Value::Null),
        peer_link("env-instabox", "2027-02-26T09:00:00.000Z", "reachable",
                  &json!("Session revoked on InstaBox")),
        peer_link("env-old", "2026-12-01T10:00:00.000Z", "expired", &Value::Null),
        peer_link("env-soon", "2026-12-11T09:00:00.000Z", "reachable", &Value::Null),
        { "environmentId": "env-future", "label": "Future", "access": "root",
          "linkedAt": "2026-11-20T10:00:00.000Z", "expiresAt": "2027-02-18T10:00:00.000Z",
          "status": "reachable" },
        peer_link("env-dark", "2027-02-18T10:00:00.000Z", "unreachable",
                  &json!("connect ECONNREFUSED 100.64.0.9:3773")),
        peer_link("env-quiet", "2027-02-18T10:00:00.000Z", "unreachable", &Value::Null),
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
            ("env-dark", "Not answering"),
            ("env-quiet", "Not answering"),
        ],
        "a link with an access level this build cannot read is skipped"
    );
    assert_eq!(
        health[1].1.status_text(),
        "Session revoked on InstaBox",
        "a failing link says why"
    );
    assert!(
        matches!(health[4].1, PeerLinkHealth::Unreachable { .. })
            && matches!(health[5].1, PeerLinkHealth::Unreachable { .. })
    );
    assert_eq!(
        health[4].1.status_text(),
        "connect ECONNREFUSED 100.64.0.9:3773",
        "a link that does not answer says why it tried"
    );
    assert_eq!(
        health[5].1.status_text(),
        "Not answering right now.",
        "one with no detail falls back to the standing words"
    );
    let attention: Vec<bool> = health
        .iter()
        .map(|(_, health, _)| health.needs_attention())
        .collect();
    assert_eq!(attention, [false, true, true, true, true, true]);
    let mut by_trouble = health.clone();
    by_trouble.sort_by_key(|(_, health, _)| health.trouble_rank());
    let order: Vec<&str> = by_trouble.iter().map(|(id, _, _)| id.as_str()).collect();
    assert_eq!(
        order,
        [
            "env-old",
            "env-instabox",
            "env-dark",
            "env-quiet",
            "env-soon",
            "env-boat"
        ],
        "worst first, ties in listing order"
    );

    let stale = decode_peer_links(&json!({ "links": [
        peer_link("env-gone", "2026-12-01T10:00:00.000Z", "unreachable", &json!("ECONNREFUSED")),
    ]}))
    .expect("the list decodes");
    assert!(
        matches!(
            PeerLinkHealth::of(&stale.links[0], NOW_MS),
            PeerLinkHealth::Expired
        ),
        "a link that ran out is expired even when it also failed to answer"
    );
}

/// `pullRequests.detail`'s answer for #49701 with the full Nightly `PullRequestCapabilities`,
/// `PullRequestViewerPermissions` and `PullRequestMergeCapabilities` shapes.
fn pull_request_detail() -> Value {
    json!({
        "provider": "github",
        "capabilities": {
            "diff": true, "comment": true,
            "actions": ["merge", "ready", "draft", "close", "reopen", "delete-branch",
                        "update-branch", "enable-auto-merge", "disable-auto-merge", "revert",
                        "approve-workflows"],
            "mergeMethods": ["merge", "squash", "rebase", "fast-forward"],
            "deleteBranch": true,
            "updateMethods": ["merge", "rebase"],
            "search": true, "reactions": true, "viewedFiles": "host",
            "review": { "inlineComment": true, "rangeComment": true, "reply": true,
                        "resolve": true, "verdicts": ["comment", "approve", "request-changes"] },
            "reviewers": { "request": true, "listCandidates": true, "searchCandidates": true },
            "edit": { "changeRequest": true, "comment": true, "maintainerEdits": true },
            "labels": true, "mentions": true, "referenceSigils": ["#"],
            "checksAlwaysReport": true,
        },
        "viewerPermissions": {
            "actions": ["merge", "ready", "close", "reopen"],
            "comment": true, "resolve": true,
            "verdicts": ["comment", "approve", "request-changes"],
            "requestReviewers": true,
        },
        "projectId": "p1", "projectTitle": "t3code",
        "workspaceRoot": "/w/t3code", "repository": "pingdotgg/t3code", "number": 49701,
        "title": "feat(rust): native pull requests", "body": "## Summary\n\nBeside the list.",
        "url": "https://github.com/pingdotgg/t3code/pull/49701",
        "author": { "login": "juliusmarminge", "name": "Julius",
                    "avatarUrl": "https://avatars.githubusercontent.com/u/51714798?v=4" },
        "state": "open", "isDraft": true, "mergeability": "conflicting", "additions": 1204,
        "deletions": 87, "changedFiles": 14, "headBranch": "feat/rust-prs", "baseBranch": "main",
        "createdAt": "2026-12-06T10:00:00.000Z", "updatedAt": "2026-12-08T09:45:00.000Z",
        "mergedAt": null, "closedAt": null,
        "reviewers": [{ "login": "t3dotgg", "name": "Theo", "avatarUrl": null }],
        "labels": [{ "name": "rust", "color": "dea584" }],
        "checks": [{ "name": "check", "status": "pending", "description": null, "url": null }],
        "mergeCapabilities": { "merge": true, "squash": true, "rebase": true,
                               "fast-forward": true },
    })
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

    let detail = decode_pull_request_detail(&pull_request_detail()).expect("the detail decodes");
    assert_eq!(detail.number, 49701);
    assert_eq!(detail.state, PullRequestState::Open);
    assert_eq!(detail.mergeability, Mergeability::Conflicting);
    assert_eq!(
        (detail.additions, detail.deletions, detail.changed_files),
        (1204, 87, 14)
    );
    assert_eq!(
        detail
            .author
            .as_ref()
            .and_then(|author| author.name.as_deref()),
        Some("Julius")
    );
    assert!(detail.can_comment());
    assert_eq!(detail.reviewers.len(), 1);
    assert_eq!(detail.checks.len(), 1);

    let mut viewer_refuses = pull_request_detail();
    viewer_refuses["viewerPermissions"]["comment"] = json!(false);
    assert!(
        !decode_pull_request_detail(&viewer_refuses)
            .expect("the detail decodes")
            .can_comment(),
        "the viewer's refusal decides even where the host allows"
    );
    let mut host_refuses = pull_request_detail();
    host_refuses["capabilities"]["comment"] = json!(false);
    assert!(
        !decode_pull_request_detail(&host_refuses)
            .expect("the detail decodes")
            .can_comment(),
        "the host's refusal decides even where the viewer allows"
    );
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

/// The `issues.detail` answer for #4133 with the full `IssueCapabilities` and
/// `IssueViewerPermissions` shapes, and a conversation whose second comment is from a deleted
/// account.
fn issue_detail() -> Value {
    let mut detail = issue("4133", "2026-12-08T09:30:00.000Z");
    for (key, value) in json!({
        "writable": true,
        "capabilities": { "create": true, "edit": true, "comment": true, "labels": true,
                          "assignees": true, "reactions": true, "templates": true,
                          "linkedPullRequests": true, "events": true, "search": true },
        "viewerPermissions": { "setState": true, "comment": true, "edit": true,
                               "labels": true, "assignees": true },
        "states": [{ "category": "open", "name": "Open" },
                   { "category": "closed", "name": "Closed", "closeReason": "completed" }],
        "viewer": "t3dotgg", "events": [], "linkedPullRequests": [],
        "body": "Picking an issue should open a thread **ready to work**.",
        "comments": [
            { "id": "c1",
              "author": { "login": "juliusmarminge", "name": "Julius Marminge",
                          "avatarUrl": "https://avatars.githubusercontent.com/u/51714798?v=4" },
              "body": "The draft could carry the labels too.",
              "createdAt": "2026-12-07T12:00:00.000Z", "url": null },
            { "id": "c2", "author": null, "body": "(the account behind this one is deleted)",
              "createdAt": "2026-12-07T13:00:00.000Z", "url": null },
        ],
        "commentsCursor": null
    })
    .as_object()
    .into_iter()
    .flatten()
    {
        detail[key] = value.clone();
    }
    detail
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

    let detail = decode_issue_detail(&issue_detail()).expect("the detail decodes");
    assert_eq!(detail.display_key, "#4133");
    assert!(detail.writable);
    assert_eq!(detail.states.len(), 2);
    assert_eq!(detail.comments.len(), 2);
    assert_eq!(
        detail.comments[0]
            .author
            .as_ref()
            .and_then(|author| author.name.as_deref()),
        Some("Julius Marminge")
    );
    assert_eq!(
        detail.comments[1].author, None,
        "a deleted account's comment keeps its place"
    );
    assert!(detail.can_comment());
    assert!(detail.can_set_state());
    let other_states: Vec<&str> = detail
        .other_states()
        .iter()
        .map(|state| state.name.as_str())
        .collect();
    assert_eq!(other_states, ["Closed"]);
    assert_eq!(detail.comments_cursor, None);

    let mut viewer_holds_state = issue_detail();
    viewer_holds_state["viewerPermissions"]["setState"] = json!(false);
    let detail = decode_issue_detail(&viewer_holds_state).expect("the detail decodes");
    assert!(!detail.can_set_state());
    assert!(detail.other_states().is_empty());
    assert!(
        detail.can_comment(),
        "holding the state still leaves commenting"
    );

    let mut viewer_holds_comment = issue_detail();
    viewer_holds_comment["viewerPermissions"]["comment"] = json!(false);
    assert!(
        !decode_issue_detail(&viewer_holds_comment)
            .expect("the detail decodes")
            .can_comment()
    );

    let mut unwritable = issue_detail();
    unwritable["writable"] = json!(false);
    let detail = decode_issue_detail(&unwritable).expect("the detail decodes");
    assert!(!detail.can_comment() && !detail.can_set_state());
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
    let mut summary = json!({
        "contractVersion": 6, "readAt": "2026-12-08T10:00:00.000Z", "timeZone": "UTC",
        "sinceDay": "2026-11-09", "untilDay": "2026-12-08",
        "revision": "rev-2026-12-08T10:00:00Z",
        "modelFilter": { "exclude": [{ "provider": "claude", "model": "claude-haiku-5-5" }] },
        "buckets": [
            bucket("2026-12-07", "claude", "claude-opus-5-5", 3.0,
                   Some(json!({ "input": 1.0, "cacheRead": 0.5, "cacheWrite": 0.5,
                                "output": 1.0 }))),
            bucket("2026-12-08", "codex", "gpt-6", 1.0, None),
            bucket("2026-12-08", "claude", "claude-opus-5-5", 2.0, None),
            { "day": "2026-12-08", "provider": "claude", "totals": "garbled" },
        ],
        "sources": [
            { "fingerprint": { "hostId": "insta-host", "provider": "claude",
                               "resolvedHomePath": "/Users/julius",
                               "volumeId": "16777234:50331678",
                               "physicalSourceId": "8B7F2C40-1A5B-4E6C" },
              "status": "ok", "scannedFiles": 4,
              "skippedFiles": 0, "malformedRecords": 0, "distinctSessions": 3,
              "message": null },
            { "fingerprint": { "hostId": "insta-host", "provider": "codex",
                               "resolvedHomePath": "/Users/julius",
                               "volumeId": "16777234:50331678" },
              "status": "ok", "scannedFiles": 1,
              "skippedFiles": 0, "malformedRecords": 0, "distinctSessions": 1,
              "message": null, "refreshing": true },
        ],
        "pricing": { "status": "cached", "source": "models.dev", "fetchedAt": null,
                     "knownModels": 412 },
        "scanDurationMs": 84,
        "accessRequests": [{ "instanceId": "cursor", "driver": "cursor", "provider": "cursor",
                             "paths": [] }]
    });
    summary["buckets"][0]["unpricedTokens"] = json!(1_200);
    summary["buckets"][0]["fastCostUsd"] = json!(0.75);
    let totals = decode_usage_summary(&summary).expect("the summary decodes");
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

    let mut bad_capabilities = pull_request_detail();
    bad_capabilities["capabilities"] = json!("all");
    decode_error(
        decode_pull_request_detail(&bad_capabilities),
        "pull request",
    );
    let mut bad_permission = pull_request_detail();
    bad_permission["viewerPermissions"] = json!({ "comment": "yes" });
    decode_error(decode_pull_request_detail(&bad_permission), "pull request");
    for key in ["capabilities", "viewerPermissions"] {
        let mut listed = pull_request_detail();
        listed[key] = json!([]);
        decode_error(decode_pull_request_detail(&listed), "pull request");
        let mut listed = issue_detail();
        listed[key] = json!([true, true]);
        decode_error(decode_issue_detail(&listed), "issue");
    }

    let sleepy = decode_peer_links(&json!({ "links": [
        peer_link("env-boat", "2027-02-18T10:00:00.000Z", "reachable", &Value::Null),
        { "environmentId": "env-asleep", "label": "asleep",
          "access": "full-access", "linkedAt": "2026-11-20T10:00:00.000Z",
          "expiresAt": "2027-02-18T10:00:00.000Z", "status": "asleep" },
    ]}))
    .expect("an unreadable status skips its link, not the list");
    let ids: Vec<&str> = sleepy
        .links
        .iter()
        .map(|link| link.environment_id.as_str())
        .collect();
    assert_eq!(ids, ["env-boat"], "the asleep link is skipped");
    let junk = decode_peer_links(&json!({ "links": [7] })).expect("a junk entry is skipped");
    assert!(junk.links.is_empty());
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

// ── Wave 12: the Files surface, Settings → Secrets and project scripts ─────────────────────────

/// Nightly's `ServerConfig` sample (`minimal`), as `server.getConfig` sends it.
fn server_config() -> Value {
    let golden = crate::load_golden_json("contracts/auth_server.json");
    golden["schemas"]["ServerConfig"]["samples"]
        .as_array()
        .and_then(|samples| samples.iter().find(|sample| sample["name"] == "minimal"))
        .map(|sample| sample["output"].clone())
        .expect("the minimal ServerConfig sample")
}

#[test]
fn project_file_reads_decode_nightlys_list_read_and_binary_shapes() {
    use t3_client_runtime::client::ProjectEntryKind;
    use t3_client_runtime::project_files::{
        FileTree, children_of, decode_project_entries, decode_project_file, is_binary_failure,
        list_entries_payload, read_file_payload,
    };
    // `ProjectListEntriesInput` / `ProjectReadFileInput` as `useDirectoryEntries` and the file
    // panel send them.
    assert_eq!(
        list_entries_payload("/w/horizon", ""),
        json!({ "cwd": "/w/horizon", "directoryPath": "" })
    );
    assert_eq!(
        read_file_payload("/w/horizon", "src/lib.rs"),
        json!({ "cwd": "/w/horizon", "relativePath": "src/lib.rs" })
    );
    // `ProjectListEntriesResult`: `ignored` optional; deeper entries a listing may carry drop.
    let listed = decode_project_entries(&json!({
        "entries": [
            { "path": "src", "kind": "directory" },
            { "path": "src/lib.rs", "kind": "file" },
            { "path": "target", "kind": "directory", "ignored": true },
            { "path": "Cargo.toml", "kind": "file", "ignored": false },
        ],
        "truncated": false,
    }))
    .expect("ProjectListEntriesResult");
    assert_eq!(listed.entries.len(), 4);
    assert!(listed.entries[2].ignored && !listed.entries[0].ignored);
    let root = children_of("", &listed.entries);
    assert_eq!(root.len(), 3, "src/lib.rs is not the root's");
    let mut tree = FileTree::default();
    tree.set_listing("", &listed.entries);
    let rows = tree.rows();
    assert_eq!(rows[0].kind, ProjectEntryKind::Directory);
    assert_eq!(rows.last().map(|row| row.name.as_str()), Some("Cargo.toml"));
    // `ProjectReadFileResult`: `exists` and `readOnly` absent on older servers.
    let old = decode_project_file(&json!({
        "relativePath": "src/lib.rs", "contents": "pub fn f() {}\n", "byteLength": 14,
        "truncated": false,
    }))
    .expect("ProjectReadFileResult");
    assert_eq!((old.exists, old.read_only), (None, None));
    let large = decode_project_file(&json!({
        "relativePath": "data.json", "contents": "{", "byteLength": 5_242_880,
        "truncated": true, "exists": true, "readOnly": true,
    }))
    .expect("a truncated read");
    assert!(large.truncated && large.read_only == Some(true));
    // `ProjectReadFileError` with `failure: "binary_file"` is a preview, not a failure.
    let binary = ClientError::Failed {
        method: "projects.readFile".into(),
        error: json!({ "_tag": "ProjectReadFileError", "cwd": "/w/horizon",
                       "relativePath": "logo.png", "failure": "binary_file",
                       "message": "Failed to read workspace file 'logo.png' in '/w/horizon'." }),
    };
    assert!(is_binary_failure(&binary));
    let outside = ClientError::Failed {
        method: "projects.readFile".into(),
        error: json!({ "_tag": "ProjectReadFileError", "failure": "workspace_path_outside_root",
                       "message": "outside" }),
    };
    assert!(!is_binary_failure(&outside));
    for bad in [
        json!(null),
        json!({ "entries": {} }),
        json!({ "entries": [] }),
    ] {
        decode_error(decode_project_entries(&bad), "project entries");
    }
    decode_error(
        decode_project_file(&json!({ "relativePath": "a", "contents": 1 })),
        "project file",
    );
}

#[test]
fn secret_providers_read_nightlys_flags_and_settings_without_values() {
    use t3_client_runtime::secrets::{self, DraftTarget, SecretProviderDraft};
    let mut config = server_config();
    let plain: t3_contracts::server::ServerConfig =
        serde_json::from_value(config.clone()).expect("ServerConfig");
    assert!(!secrets::enabled(Some(&plain)), "unset flags are off");
    config["featureFlags"] = json!({ "secretProviders": true });
    config["secretProviderSettings"] = json!(true);
    config["settings"]["secretProviders"] = json!({
        "personal": { "kind": "one_password", "label": "Personal",
                      "config": { "account": "my.1password.com" } },
        "vault": { "kind": "hashicorp_vault", "label": "Vault",
                   "config": { "address": "https://vault.example.com" } },
        "broken": { "kind": "one_password", "label": "Broken", "config": { "account": "-x" } },
    });
    let config: t3_contracts::server::ServerConfig =
        serde_json::from_value(config).expect("ServerConfig with secret providers");
    assert!(secrets::enabled(Some(&config)) && secrets::settings_supported(&config));
    let rows = secrets::providers(&config.settings);
    let read: Vec<(&str, Option<&str>)> = rows
        .iter()
        .map(|row| (row.id.as_str(), row.account.as_deref()))
        .collect();
    assert_eq!(
        read,
        [
            ("personal", Some("my.1password.com")),
            ("vault", None),
            ("broken", None)
        ],
        "an unknown kind or an account that no longer decodes reads as unsupported"
    );
    // `SecretProvidersPatch`: a provider whole, or `null` to drop it.
    let (id, provider) = secrets::provider_from_draft(
        &SecretProviderDraft {
            name: "Work".into(),
            account: "work.1password.com".into(),
        },
        &["personal".into()],
        &DraftTarget::Add,
    )
    .expect("a valid draft");
    assert_eq!(
        Value::Object(secrets::patch(&id, Some(provider))),
        json!({ "secretProviders": { "work": { "kind": "one_password", "label": "Work",
                                               "config": { "account": "work.1password.com" } } } })
    );
    assert_eq!(
        Value::Object(secrets::patch("personal", None)),
        json!({ "secretProviders": { "personal": null } })
    );
}

#[test]
fn project_script_saves_match_nightlys_update_settings_patches() {
    use t3_client_runtime::project_scripts::{ProjectScriptInput, next_scripts, scripts_patch};
    use t3_client_runtime::wire::ShellStreamItem;
    let input = ProjectScriptInput {
        name: "Dev server".into(),
        command: "bun dev".into(),
        icon: "play".into(),
        run_on_worktree_create: false,
        wait_for_setup: false,
        run_on_settle: true,
        stop_on_settle: true,
        preview_url: Some("http://localhost:5173".into()),
        auto_open_preview: true,
    };
    for overrides in [false, true] {
        let mut config = server_config();
        config["environment"]["capabilities"]["projectSettingsOverrides"] = json!(overrides);
        config["settings"]["projectSettingsOverrides"] = json!({
            "p1": { "defaultModelSelection": null }
        });
        config["settings"]["projectScriptOverrides"] = json!({
            "p1": [{ "id": "setup", "name": "Setup", "command": "bun i", "icon": "configure",
                     "runOnWorktreeCreate": true, "runOnSettle": true }]
        });
        let store = t3_client_runtime::StoreHandle::new();
        let snapshot = ShellStreamItem::decode(&json!({
            "kind": "snapshot",
            "snapshot": { "schemaVersion": 1, "snapshotSequence": 1, "threads": [],
                          "archivedThreads": [], "projects": [] },
        }))
        .expect("a shell snapshot");
        store.update(|state| {
            state.apply_shell_item(snapshot);
            state.set_config(serde_json::from_value(config).expect("ServerConfig"));
        });
        let (id, scripts, patch) = store.read(|state| {
            let (id, scripts) = next_scripts(state, "p1", None, &input);
            let patch = scripts_patch(state, "p1", scripts.clone());
            (id, scripts, patch)
        });
        assert_eq!(id, "dev-server");
        assert_eq!(
            scripts,
            [
                json!({ "id": "setup", "name": "Setup", "command": "bun i", "icon": "configure",
                        "runOnWorktreeCreate": true, "runOnSettle": false }),
                json!({ "id": "dev-server", "name": "Dev server", "command": "bun dev",
                        "icon": "play", "runOnWorktreeCreate": false, "runOnSettle": true,
                        "stopOnSettle": true, "previewUrl": "http://localhost:5173",
                        "autoOpenPreview": true }),
            ],
            "the new settle script takes the role over (`releaseClaimedRoles`)"
        );
        let expected = if overrides {
            json!({ "projectSettingsOverrides": { "p1": {
                "defaultModelSelection": null, "defaultProjectScripts": scripts } } })
        } else {
            json!({ "projectScriptOverrides": { "p1": scripts } })
        };
        assert_eq!(Value::Object(patch), expected, "overrides {overrides}");
    }
}
