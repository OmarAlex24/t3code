//! `--ui-parity-export <out-dir>`: the UI parity scenarios rendered offline from fixed fixtures in
//! both appearances, each as `<scenario>.<appearance>.png` and a [`UiParitySnapshot`] beside it
//! that `rust/scripts/ui-parity/compare_parity.py` checks against the Nightly baselines.
//!
//! No server runs: the store is filled from the contract's golden samples and every utility read
//! a view asks for is answered in-process, so two runs lay out the same scene. Labels counted
//! from the wall clock (a live turn's "Working for") still move between runs.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{ClipboardContent, ClipboardImage, ElementInfo, Env, Runtime, TextEdit};
use serde_json::{Value, json};
use t3_client_runtime::StoreHandle;
use t3_client_runtime::paired_session::SavedPairing;
use t3_client_runtime::peer_links::{PeerLinkList, decode_peer_links};
use t3_client_runtime::store::{ConnectionStatus, ServerLink, ServerLinkKind};
use t3_client_runtime::utility_rpc::{
    Fetched, IssueDetail, IssueEntry, IssueList, PullRequestDetail, PullRequestEntry,
    PullRequestList, UtilityRequest, decode_issue_detail, decode_issues,
    decode_pull_request_detail, decode_pull_requests,
};
use t3_client_runtime::wire::ShellStreamItem;
use t3_parity_harness::{
    TextRun, UiParityAppearance, UiParityMetrics, UiParityScenarioId, UiParitySnapshot,
    forbidden_leaks, right_overflow,
};
use tokio::sync::mpsc;

use super::ITEM_BASE_FIELDS;
use crate::app::{App, Link, Overlay, Panel, UiCommand};
use crate::error::UiError;
use crate::view::issues_panel::{self, IssueAction};
use crate::view::pull_requests_panel::{self, PullRequestAction};
use crate::view::settings::SettingsSection;

/// The clock every scenario reads: 2026-12-08T10:00:00Z.
const NOW: i64 = 1_796_724_000_000;
/// The window every scenario renders in, in points.
const SIZE: (u32, u32) = (1440, 900);
/// The chat scenarios' thread.
const THREAD: &str = "t1";
/// The image the composer's draft and the sent message carry.
const PNG: &[u8] = include_bytes!("../../../../../apps/web/public/favicon-32x32.png");
/// The scene that hovers the rich reply, which reveals its Copy, Fork and Reply footer
/// (`group-hover:opacity-100` on the web).
const HOVER_REPLY: &str = "parity-hover-reply";
/// The reply [`HOVER_REPLY`] hovers.
const REPLY: &str = "turn/a1";
/// A named scene: what it sets up before the first frame.
type Scene = (&'static str, fn(&mut App));
const SCENES: &[Scene] = &[(HOVER_REPLY, |_: &mut App| rune::scene_hover(REPLY))];
/// The keys a duplicate counts for in the workspace's audit.
const WORKSPACE_KEYS: [&str; 8] = [
    "root",
    "shell",
    "sidebar",
    "workspace",
    "header",
    "panel",
    "prs",
    "issues",
];

const RICH_MARKDOWN: &str = "Here is where the native shell stands against Nightly.\n\n\
| Surface | Nightly reference | Rust shell today |\n\
| --- | --- | --- |\n\
| Settings navigation | A `w-60` rail of `h-8` rows in `gap-4` groups, Tools hidden until the MCP gateway is on | Same rail and rows; the footer avatar stays pinned under the scrolling rows |\n\
| Thread details card | A 280pt card inline beside the chat lane with Previous agents folded under the lineage | Same card; the lane narrows so nothing slides under it |\n\
| Markdown tables | Columns wrap inside the chat lane and never run under the details card | Wrapped to the lane's width at every window size |\n\n\
The rail lives in [mod.rs](/w/t3code/rust/crates/t3-ui-rune/src/view/settings/mod.rs) and \
the card in [inspector.rs](/w/t3code/rust/crates/t3-ui-rune/src/view/inspector.rs); every \
view sits under [view/](/w/t3code/rust/crates/t3-ui-rune/src/view/).";

/// The golden samples the fixtures start from, so every record decodes through the contract,
/// and the utility reads' answers.
struct Fixtures {
    thread: Value,
    project: Value,
    projection: Value,
    config: Value,
    answers: Arc<Answers>,
}

/// What the views' utility reads are answered with.
struct Answers {
    issues: IssueList,
    issue_detail: IssueDetail,
    pull_requests: PullRequestList,
    pull_request_detail: PullRequestDetail,
    peer_links: PeerLinkList,
}

fn seed_error(what: &str) -> impl Fn(serde_json::Error) -> UiError + '_ {
    move |error| UiError::Seed(format!("{what}: {error}"))
}

/// The sample `name` of `schema` in the golden fixture `file` (under `rust/golden/`).
fn sample(golden: &Value, file: &str, schema: &str, name: &str) -> Result<Value, UiError> {
    golden["schemas"][schema]["samples"]
        .as_array()
        .and_then(|samples| samples.iter().find(|sample| sample["name"] == name))
        .map(|sample| sample["output"].clone())
        .ok_or_else(|| UiError::Seed(format!("no {schema} sample {name:?} in {file}")))
}

fn golden(file: &str) -> Result<Value, UiError> {
    let path = t3_parity_harness::golden_path(file);
    let text = std::fs::read_to_string(&path)
        .map_err(|error| UiError::Seed(format!("read {}: {error}", path.display())))?;
    serde_json::from_str(&text).map_err(|error| UiError::Seed(format!("{file}: {error}")))
}

/// `value` with each key of `fields` set.
fn with(mut value: Value, fields: &Value) -> Value {
    if let (Value::Object(target), Value::Object(fields)) = (&mut value, fields) {
        for (key, field) in fields {
            target.insert(key.clone(), field.clone());
        }
    }
    value
}

impl Fixtures {
    fn load() -> Result<Self, UiError> {
        const ORCHESTRATION: &str = "contracts/orchestration_v2.json";
        const AUTH: &str = "contracts/auth_server.json";
        let orchestration = golden(ORCHESTRATION)?;
        let auth = golden(AUTH)?;
        Ok(Self {
            thread: sample(
                &orchestration,
                ORCHESTRATION,
                "OrchestrationV2ThreadShell",
                "composedA",
            )?,
            project: sample(
                &orchestration,
                ORCHESTRATION,
                "OrchestrationProjectShell",
                "sample0",
            )?,
            projection: sample(
                &orchestration,
                ORCHESTRATION,
                "OrchestrationV2ThreadProjection",
                "withTurnItems",
            )?,
            config: sample(&auth, AUTH, "ServerConfig", "minimal")?,
            answers: Arc::new(Answers::new()?),
        })
    }

    fn thread(&self, id: &str, title: &str, fields: &Value) -> Value {
        let thread = with(
            self.thread.clone(),
            &json!({
                "id": id, "projectId": "p1", "title": title, "status": "idle",
                "providerInstanceId": "claudeAgent",
                "modelSelection": { "instanceId": "claudeAgent", "model": "claude-opus-5-5" },
                "interactionMode": "default",
                "lineage": { "parentThreadId": null, "rootThreadId": id },
                "branch": "t3/ui-parity", "worktreePath": null, "issues": null,
                "latestRunId": null, "latestRunStopRequested": false, "activeRunId": null,
                "blockedOnThreadWait": false, "pendingGuestMessageCount": 0,
                "pendingBackgroundTasks": [], "settledOverride": null, "settledAt": null,
                "archivedAt": null, "deletedAt": null,
                "latestUserMessageAt": "2026-12-08T09:40:00.000Z",
                "createdAt": "2026-12-08T09:00:00.000Z", "updatedAt": "2026-12-08T09:50:00.000Z",
            }),
        );
        with(thread, fields)
    }

    /// The shell, config and connection every scenario shares, and the chat thread `t1` as
    /// `scenario` leaves it.
    fn store(&self, scenario: UiParityScenarioId) -> Result<StoreHandle, UiError> {
        let (title, t1) = match scenario {
            UiParityScenarioId::ChatActiveTurn => (
                "Wire the parity export",
                json!({
                    "status": "running", "activeRunId": "run-t1", "latestRunId": "run-t1",
                    "latestRunStartedAt": "2026-12-08T09:58:00.000Z",
                    "activityRunStartedAt": "2026-12-08T09:58:00.000Z",
                    "pendingBackgroundTasks": [
                        { "taskId": "task-1", "kind": "subagent",
                          "description": "Audit the settings rail", "childThreadId": "t2" },
                        { "taskId": "pull-request-watch:github.com/pingdotgg/t3code#51540",
                          "kind": "monitor", "description": "Watching pull request #51540",
                          "awaited": true },
                    ],
                }),
            ),
            UiParityScenarioId::ChatComposerImageChips => (
                "Fix the screenshot crop",
                json!({ "latestRunId": "run-t1" }),
            ),
            _ => (
                "Compare the Rust shell with Nightly",
                json!({ "latestRunId": "run-t1" }),
            ),
        };
        let project = with(
            self.project.clone(),
            &json!({
                "id": "p1", "title": "t3code", "workspaceRoot": "/w/t3code",
                "createdAt": "2026-12-07T09:00:00.000Z", "updatedAt": "2026-12-07T09:00:00.000Z",
            }),
        );
        let snapshot = ShellStreamItem::decode(&json!({
            "kind": "snapshot",
            "snapshot": {
                "schemaVersion": 1, "snapshotSequence": 3,
                "threads": [
                    self.thread(THREAD, title, &t1),
                    self.thread("t2", "Tighten the settings rail", &json!({})),
                    self.thread("t3", "Review the issues split view",
                                &json!({ "status": "completed" })),
                ],
                "archivedThreads": [],
                "projects": [project],
            }
        }))?;
        let mut config = self.config.clone();
        config["environment"]["label"] = json!("Omar's MacBook Pro");
        config["environment"]["platform"]["machine"] = json!("laptop");
        config["environment"]["capabilities"]["peerLinks"] = json!(true);
        config["settings"]["linkedEnvironmentsEnabled"] = json!(true);
        config["providers"] = json!([{
            "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
            "enabled": true, "installed": true, "status": "ready",
            "auth": { "status": "authenticated" },
            "models": [{ "slug": "claude-opus-5-5", "name": "Claude Opus 5.5" }]
        }]);
        let config = serde_json::from_value(config).map_err(seed_error("the server config"))?;
        let projection = if scenario_is_chat(scenario) {
            Some(
                serde_json::from_value(self.projection(scenario, title))
                    .map_err(seed_error("the projection"))?,
            )
        } else {
            None
        };
        let store = StoreHandle::new();
        store.update(|state| {
            state.apply_shell_item(snapshot);
            state.set_config(config);
            state.set_server_link(ServerLink {
                origin: "http://127.0.0.1:3773".to_owned(),
                kind: ServerLinkKind::Started {
                    t3_home: "/home/omar/.t3".to_owned(),
                },
            });
            state.set_saved_session(Some(SavedPairing {
                origin: "https://boat.tail1234.ts.net".to_owned(),
                environment_id: "env-boat".to_owned(),
                label: "Boat".to_owned(),
            }));
            if let Some(projection) = projection {
                state.set_projection(projection);
            }
            state.set_connection(ConnectionStatus::Live);
        });
        Ok(store)
    }

    /// Thread `t1`'s projection: the sample's records cleared, one run, and the turn items and
    /// subagents `scenario` shows.
    fn projection(&self, scenario: UiParityScenarioId, title: &str) -> Value {
        let running = scenario == UiParityScenarioId::ChatActiveTurn;
        let mut projection = self.projection.clone();
        projection["thread"] = with(
            projection["thread"].clone(),
            &json!({
                "id": THREAD, "projectId": "p1", "title": title,
                "providerInstanceId": "claudeAgent",
                "modelSelection": { "instanceId": "claudeAgent", "model": "claude-opus-5-5" },
                "interactionMode": "default", "branch": "t3/ui-parity", "worktreePath": null,
                "activeProviderThreadId": null, "forkedFrom": null,
                "lineage": { "parentThreadId": null, "rootThreadId": THREAD },
                "createdAt": "2026-12-08T09:00:00.000Z", "updatedAt": "2026-12-08T09:50:00.000Z",
                "archivedAt": null, "settledOverride": null, "settledAt": null,
                "lastVisitedAt": null, "deletedAt": null,
            }),
        );
        let run = with(
            projection["runs"][0].clone(),
            &json!({
                "id": "run-t1", "threadId": THREAD, "ordinal": 1,
                "providerInstanceId": "claudeAgent",
                "modelSelection": { "instanceId": "claudeAgent", "model": "claude-opus-5-5" },
                "providerThreadId": null, "userMessageId": "u1", "rootNodeId": null,
                "activeAttemptId": null, "status": if running { "running" } else { "completed" },
                "requestedAt": "2026-12-08T09:58:00.000Z", "startedAt": "2026-12-08T09:58:00.000Z",
                "completedAt": if running { Value::Null } else { json!("2026-12-08T09:59:30.000Z") },
                "checkpointId": null, "contextHandoffId": null,
            }),
        );
        projection["runs"] = json!([run]);
        for key in [
            "attempts",
            "nodes",
            "messages",
            "plans",
            "providerSessions",
            "providerThreads",
            "providerTurns",
            "checkpointScopes",
            "checkpoints",
            "contextHandoffs",
            "contextTransfers",
            "runtimeRequests",
            "subagents",
            "visibleTurnItems",
        ] {
            projection[key] = json!([]);
        }
        let template = projection["turnItems"]
            .as_array()
            .and_then(|items| items.last().cloned())
            .unwrap_or_default();
        projection["turnItems"] = Value::Array(turn_items(scenario, &template));
        if scenario == UiParityScenarioId::ChatRichMarkdown {
            projection["subagents"] = previous_agents();
        }
        projection["updatedAt"] = json!("2026-12-08T09:59:30.000Z");
        projection
    }
}

fn scenario_is_chat(scenario: UiParityScenarioId) -> bool {
    matches!(
        scenario,
        UiParityScenarioId::ChatRichMarkdown
            | UiParityScenarioId::ChatActiveTurn
            | UiParityScenarioId::ChatComposerImageChips
    )
}

fn scenario_is_settings(scenario: UiParityScenarioId) -> bool {
    matches!(
        scenario,
        UiParityScenarioId::SettingsGeneral
            | UiParityScenarioId::SettingsProviders
            | UiParityScenarioId::SettingsEnvironmentsMap
    )
}

/// One turn item of `t1`'s run, from the sample item's shared fields.
fn turn_item(template: &Value, id: &str, ordinal: u64, fields: &Value) -> Value {
    let mut item = serde_json::Map::new();
    for key in ITEM_BASE_FIELDS {
        item.insert(key.to_owned(), template[key].clone());
    }
    let base = json!({
        "id": id, "threadId": THREAD, "runId": "run-t1", "nodeId": "node-t1",
        "providerThreadId": null, "providerTurnId": null, "nativeItemRef": null,
        "parentItemId": null, "ordinal": ordinal, "status": "completed", "title": null,
        "startedAt": "2026-12-08T09:58:00.000Z", "completedAt": "2026-12-08T09:59:30.000Z",
        "updatedAt": "2026-12-08T09:59:30.000Z",
    });
    with(with(Value::Object(item), &base), fields)
}

fn user_message(template: &Value, id: &str, ordinal: u64, text: &str, extra: &Value) -> Value {
    let fields = with(
        json!({
            "type": "user_message", "messageId": id, "createdBy": "system",
            "creationSource": "web", "inputIntent": "queued_turn", "text": text,
            "attachments": [],
        }),
        extra,
    );
    turn_item(template, id, ordinal, &fields)
}

fn reply(template: &Value, id: &str, ordinal: u64, text: &str) -> Value {
    turn_item(
        template,
        id,
        ordinal,
        &json!({ "type": "assistant_message", "messageId": id, "text": text, "streaming": false }),
    )
}

fn turn_items(scenario: UiParityScenarioId, template: &Value) -> Vec<Value> {
    match scenario {
        UiParityScenarioId::ChatActiveTurn => vec![
            user_message(
                template,
                "u1",
                1,
                "Wire the parity export and run the harness.",
                &json!({}),
            ),
            turn_item(
                template,
                "c1",
                2,
                &json!({ "type": "command_execution",
                         "input": "cargo test -p t3-parity-harness" }),
            ),
            turn_item(
                template,
                "c2",
                3,
                &json!({ "type": "command_execution", "status": "running", "completedAt": null,
                         "input": "cargo clippy -p t3-ui-rune --all-targets -- -D warnings" }),
            ),
        ],
        UiParityScenarioId::ChatComposerImageChips => vec![
            user_message(
                template,
                "u1",
                1,
                "The crop is off in ![shot.png](t3-context://v1/image/image_l1), why?",
                &json!({
                    "context": { "version": 1, "records": [
                        { "version": 1, "contextId": "image_l1", "label": "shot.png",
                          "attachmentId": "att_1", "name": "shot.png", "mimeType": "image/png",
                          "sizeBytes": 2048, "kind": "image" },
                    ] },
                    "attachments": [{ "type": "image", "id": "att_1", "name": "shot.png",
                                      "mimeType": "image/png", "sizeBytes": 2048 }],
                }),
            ),
            reply(
                template,
                "a1",
                2,
                "The crop box starts 4pt left of the image: it measures from the canvas, not \
                 the image's own frame. Anchoring it to the frame fixes both edges.",
            ),
        ],
        _ => vec![
            user_message(
                template,
                "u1",
                1,
                "Compare the Rust shell with Nightly and list what still differs.",
                &json!({}),
            ),
            reply(template, "a1", 2, RICH_MARKDOWN),
        ],
    }
}

/// Twenty finished subagents of `t1`, two of them failed: `Previous agents  2 failed  20`.
fn previous_agents() -> Value {
    const TITLES: [&str; 5] = [
        "Audit the settings rail",
        "Measure the details card",
        "Check the table lane",
        "Diff the issue split",
        "Trace the image chips",
    ];
    Value::Array(
        (0..20_usize)
            .map(|index| {
                let at = format!("2026-12-08T09:{:02}:00.000Z", 10 + index);
                json!({
                    "id": format!("s{index:02}"), "threadId": THREAD, "runId": null,
                    "parentNodeId": "node-t1", "origin": "app_owned",
                    "childThreadId": format!("c{index:02}"),
                    "title": TITLES[index % TITLES.len()],
                    "status": if index < 2 { "failed" } else { "completed" },
                    "startedAt": at, "completedAt": null, "updatedAt": at,
                })
            })
            .collect(),
    )
}

/// The issue the issues scenario opens.
const STARTER: &str =
    "Start a thread straight from an issue, with its context already in the composer";

fn pull_requests() -> Result<(PullRequestList, PullRequestDetail), UiError> {
    let pull_request = json!({
        "provider": "github", "host": "github.com", "projectId": "p1",
        "projectTitle": "t3code", "repository": "pingdotgg/t3code",
        "author": { "login": "juliusmarminge", "name": "Julius", "avatarUrl": null },
        "baseBranch": "main", "state": "open", "isDraft": false,
        "mergeability": "mergeable", "createdAt": "2026-12-01T10:00:00.000Z",
        "viewerReviewRequested": false,
    });
    let pull_requests = decode_pull_requests(&json!({
        "viewers": { "github.com": "t3dotgg" },
        "providers": [{ "host": "github.com", "kind": "github", "searchesOnHost": true,
                        "projectCount": 1, "configured": true, "detail": null }],
        "entries": [
            with(pull_request.clone(), &json!({
                "number": 49701, "headBranch": "feat/rust-prs",
                "title": "feat(rust): a native pull requests view that matches the web list",
                "url": "https://github.com/pingdotgg/t3code/pull/49701",
                "isDraft": true, "checksState": "pending", "additions": 1204,
                "deletions": 87, "updatedAt": "2026-12-08T09:45:00.000Z",
                "labels": [{ "name": "rust", "color": "dea584" }],
            })),
            with(pull_request, &json!({
                "number": 49644, "headBranch": "fix/scheduled-task",
                "title": "fix(server): a scheduled task whose project is gone says so",
                "url": "https://github.com/pingdotgg/t3code/pull/49644",
                "checksState": "failing", "additions": 42, "deletions": 9,
                "updatedAt": "2026-12-08T08:00:00.000Z",
                "labels": [{ "name": "bug", "color": "d73a4a" }],
            })),
        ],
        "errors": [], "truncated": false, "nextCursors": {}
    }))?;
    let pull_request_detail = decode_pull_request_detail(&json!({
        "provider": "github", "capabilities": { "comment": true },
        "viewerPermissions": { "comment": true },
        "projectId": "p1", "projectTitle": "t3code", "workspaceRoot": "/w/t3code",
        "repository": "pingdotgg/t3code", "number": 49701,
        "title": "feat(rust): a native pull requests view that matches the web list",
        "body": "## Summary\n\nClicking a row opens the pull request **beside the list**.",
        "url": "https://github.com/pingdotgg/t3code/pull/49701",
        "author": { "login": "juliusmarminge", "name": "Julius", "avatarUrl": null },
        "state": "open", "isDraft": true, "mergeability": "mergeable",
        "additions": 1204, "deletions": 87, "changedFiles": 14,
        "headBranch": "feat/rust-prs", "baseBranch": "main",
        "createdAt": "2026-12-06T10:00:00.000Z", "updatedAt": "2026-12-08T09:45:00.000Z",
        "mergedAt": null, "closedAt": null,
        "reviewers": [{ "login": "t3dotgg", "name": "Theo", "avatarUrl": null }],
        "labels": [{ "name": "rust", "color": "dea584" }],
        "checks": [{ "name": "check", "status": "pending", "description": null, "url": null }],
        "mergeCapabilities": {}
    }))?
    .with_activity(Some(&json!({
        "comments": [{ "id": "pc1", "kind": "issue-comment", "author": { "login": "t3dotgg" },
                       "body": "The split view reads great.",
                       "createdAt": "2026-12-07T12:00:00.000Z", "url": null, "path": null,
                       "reviewState": null }],
        "commentCount": 1, "commentsTruncated": false, "reviewThreads": []
    })));
    Ok((pull_requests, pull_request_detail))
}

fn issues() -> Result<(IssueList, IssueDetail), UiError> {
    let issue = |key: &str, title: &str, extra: &Value| {
        with(
            json!({
                "tracker": "github", "host": "github.com", "scope": "pingdotgg/t3code",
                "key": key, "displayKey": format!("#{key}"), "title": title,
                "url": format!("https://github.com/pingdotgg/t3code/issues/{key}"),
                "author": { "login": "octocat", "name": null, "avatarUrl": null },
                "state": { "category": "open", "name": "Open" },
                "createdAt": "2026-12-01T10:00:00.000Z",
                "updatedAt": "2026-12-08T07:00:00.000Z", "closedAt": null,
                "assignees": [], "labels": [], "commentCount": 0,
                "projectId": "p1", "projectTitle": "t3code"
            }),
            extra,
        )
    };
    let issues = decode_issues(&json!({
        "viewers": {},
        "trackers": [{ "tracker": "github", "host": "github.com", "projectCount": 1,
                       "capabilities": null, "configured": true, "detail": null }],
        "entries": [
            issue("4120", "Usage view shows stale limits after a refresh", &json!({
                "labels": [{ "name": "bug", "color": "d73a4a" }], "commentCount": 4
            })),
            issue("4133", STARTER, &json!({
                "labels": [{ "name": "enhancement", "color": "a2eeef" }],
                "commentCount": 1, "updatedAt": "2026-12-08T09:30:00.000Z"
            })),
        ],
        "errors": [], "nextCursors": {}
    }))?;
    let issue_detail = decode_issue_detail(&with(
        issue(
            "4133",
            STARTER,
            &json!({ "labels": [{ "name": "enhancement", "color": "a2eeef" }],
                         "commentCount": 1, "updatedAt": "2026-12-08T09:30:00.000Z" }),
        ),
        &json!({
            "writable": true, "capabilities": { "comment": true },
            "viewerPermissions": { "setState": true, "comment": true, "edit": true,
                                   "labels": true, "assignees": true },
            "states": [], "viewer": "t3dotgg", "events": [], "linkedPullRequests": [],
            "body": "Picking an issue should open a thread **ready to work**.",
            "comments": [{ "id": "c1", "author": { "login": "juliusmarminge" },
                           "body": "The draft could carry the labels too.",
                           "createdAt": "2026-12-07T12:00:00.000Z", "url": null }],
            "commentsCursor": null
        }),
    ))?;
    Ok((issues, issue_detail))
}

impl Answers {
    fn new() -> Result<Self, UiError> {
        let (pull_requests, pull_request_detail) = pull_requests()?;
        let (issues, issue_detail) = issues()?;
        let peer_links = decode_peer_links(&json!({ "links": [
            {
                "environmentId": "env-boat", "label": "Boat",
                "urls": ["https://boat.tail1234.ts.net"], "access": "full-access",
                "linkedAt": "2026-11-20T10:00:00.000Z", "expiresAt": "2027-02-18T10:00:00.000Z",
                "lastReachedAt": "2026-12-08T09:00:00.000Z", "lastError": null,
                "status": "reachable",
            },
            {
                "environmentId": "env-instabox", "label": "InstaBox",
                "urls": ["https://instabox.example.com"], "access": "read-only",
                "linkedAt": "2026-11-28T09:00:00.000Z", "expiresAt": "2027-02-26T09:00:00.000Z",
                "lastReachedAt": "2026-12-07T22:00:00.000Z",
                "lastError": "Session revoked on InstaBox", "status": "reachable",
            },
        ]}))?;
        Ok(Self {
            issues,
            issue_detail,
            pull_requests,
            pull_request_detail,
            peer_links,
        })
    }

    /// Answers every utility read in `asked`, as the bridge would.
    fn answer(&self, asked: &mut mpsc::UnboundedReceiver<UiCommand>) {
        while let Ok(command) = asked.try_recv() {
            let UiCommand::Utility(request) = command else {
                continue;
            };
            match request {
                UtilityRequest::Issues { ticket, .. } => {
                    ticket.answer(Fetched::Ready(self.issues.clone()));
                }
                UtilityRequest::IssueDetail { ticket, .. } => {
                    ticket.answer(Fetched::Ready(self.issue_detail.clone()));
                }
                UtilityRequest::PullRequests { ticket, .. } => {
                    ticket.answer(Fetched::Ready(self.pull_requests.clone()));
                }
                UtilityRequest::PullRequestDetail { ticket, .. } => {
                    ticket.answer(Fetched::Ready(self.pull_request_detail.clone()));
                }
                UtilityRequest::PeerLinks { ticket } => {
                    ticket.answer(Fetched::Ready(self.peer_links.clone()));
                }
                _ => {}
            }
        }
    }
}

/// The window `scenario` shows: built, opened where the scenario looks, and every read answered.
fn window(
    scenario: UiParityScenarioId,
    store: StoreHandle,
    answers: Arc<Answers>,
) -> Result<impl FnOnce() -> App + 'static, UiError> {
    let clipboard = (scenario == UiParityScenarioId::ChatComposerImageChips)
        .then(|| {
            ClipboardImage::from_png(PNG)
                .map(|image| ClipboardContent::new("").with_image(image))
                .ok_or_else(|| UiError::Seed("the composer's image is no PNG".into()))
        })
        .transpose()?;
    Ok(move || {
        let (commands, mut asked) = mpsc::unbounded_channel();
        let link = Link {
            commands,
            waker: Arc::default(),
            favicons: None,
            attachment_images: None,
        };
        let mut app = App::new(store, Some(link), NOW);
        app.refresh();
        open(&mut app, scenario, clipboard.as_ref());
        answers.answer(&mut asked);
        crate::view::workspace::take_utility_answers(&mut app);
        select_row(&mut app, scenario);
        answers.answer(&mut asked);
        crate::view::workspace::take_utility_answers(&mut app);
        app
    })
}

fn open(app: &mut App, scenario: UiParityScenarioId, clipboard: Option<&ClipboardContent>) {
    let section = match scenario {
        UiParityScenarioId::SettingsGeneral => Some(SettingsSection::General),
        UiParityScenarioId::SettingsProviders => Some(SettingsSection::Providers),
        UiParityScenarioId::SettingsEnvironmentsMap => Some(SettingsSection::Environments),
        _ => None,
    };
    if let Some(section) = section {
        app.open_overlay(Overlay::Settings);
        app.open_settings_section(section);
        return;
    }
    match scenario {
        UiParityScenarioId::IssuesSplit => app.open_panel(Panel::Issues),
        UiParityScenarioId::PullRequestsSplit => app.open_panel(Panel::PullRequests),
        _ => {
            app.select_thread(THREAD);
            if let Some(clipboard) = clipboard {
                app.draft = TextEdit::new("Crop it like the design");
                app.draft.set_caret("Crop it ".len());
                app.paste_images(clipboard);
            }
        }
    }
}

/// Opens the split views' row once their list has landed.
fn select_row(app: &mut App, scenario: UiParityScenarioId) {
    match scenario {
        UiParityScenarioId::IssuesSplit => {
            let link = app.issues.list.as_ref().and_then(|list| {
                list.entries
                    .iter()
                    .find(|entry| entry.key == "4133")
                    .map(IssueEntry::link_key)
            });
            if let Some(link) = link {
                issues_panel::dispatch(app, IssueAction::Select(link));
            }
        }
        UiParityScenarioId::PullRequestsSplit => {
            let link = app.pull_requests.list.as_ref().and_then(|list| {
                list.entries
                    .iter()
                    .find(|entry| entry.number == 49701)
                    .map(PullRequestEntry::link_key)
            });
            if let Some(link) = link {
                pull_requests_panel::dispatch(app, PullRequestAction::Select(link));
            }
        }
        _ => {}
    }
}

fn round(rect: [f32; 4]) -> [f32; 4] {
    rect.map(|value| (value * 100.0).round() / 100.0)
}

fn has_area(rect: [f32; 4]) -> bool {
    rect[2] > 0.01 && rect[3] > 0.01
}

/// Whether `element` is drawn: not leaving, not faded out, and with some of it on screen.
fn shown(element: &ElementInfo) -> bool {
    !element.exiting && element.opacity > 0.01 && has_area(element.visible)
}

fn within(
    elements: &[ElementInfo],
    mut index: usize,
    ancestor: impl Fn(&ElementInfo) -> bool,
) -> Option<usize> {
    loop {
        if ancestor(&elements[index]) {
            return Some(index);
        }
        index = elements[index].parent?;
    }
}

/// The app with [`SCENES`].
fn parity_app() -> rune::App<App> {
    rune::App::new(rune::AppSpec {
        scenes: SCENES,
        ..crate::spec()
    })
    .on_key_capture(crate::app::on_key_capture)
}

/// The geometry audit of `scenario`'s surface: the whole of it for the utility views, as their
/// own tests audit them; spills and boxes off the window only for the settings modal (whose
/// theme previews and sliders layer their parts on purpose) and for the chat, whose details
/// card floats over the canvas by design.
fn audit(runtime: &Runtime<App>, scenario: UiParityScenarioId) -> Vec<String> {
    let size = points(SIZE);
    let (_, mut problems) = if scenario_is_settings(scenario) {
        crate::audit::audit_within(runtime, size, &["settings"], Some("settings/layer"))
    } else {
        crate::audit::audit_within(runtime, size, &WORKSPACE_KEYS, None)
    };
    if scenario_is_settings(scenario) || scenario_is_chat(scenario) {
        problems.retain(|problem| {
            problem.contains(" spills out of ") || problem.contains(" leaves the window")
        });
    }
    problems
}

fn points((width, height): (u32, u32)) -> (f32, f32) {
    let point = |value: u32| f32::from(u16::try_from(value).unwrap_or(u16::MAX));
    (point(width), point(height))
}

/// How far a Markdown table's cells reach past the message lane they sit in.
fn table_overflow(elements: &[ElementInfo]) -> f32 {
    let lane_of = |index: usize| {
        within(elements, index, |element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("turn/") || key == "timeline")
        })
        .map(|lane| elements[lane].visible)
    };
    elements
        .iter()
        .enumerate()
        .filter(|(_, element)| element.role == "table" && !element.exiting)
        .filter_map(|(table, _)| {
            let lane = lane_of(table)?;
            let cells = elements.iter().enumerate().filter_map(|(index, element)| {
                (element.role == "cell"
                    && has_area(element.visible)
                    && is_under(elements, index, table))
                .then_some(element.visible)
            });
            Some(right_overflow(lane, cells))
        })
        .fold(0.0, f32::max)
}

fn is_under(elements: &[ElementInfo], mut index: usize, ancestor: usize) -> bool {
    while let Some(parent) = elements[index].parent {
        if parent == ancestor {
            return true;
        }
        index = parent;
    }
    false
}

fn metrics(
    runtime: &Runtime<App>,
    scenario: UiParityScenarioId,
    elements: &[ElementInfo],
    leaks: Vec<String>,
) -> UiParityMetrics {
    let rect = |key: &str| runtime.presented(key).map(|(rect, _)| round(rect));
    let settings = scenario_is_settings(scenario);
    let mut sections = Vec::new();
    let mut seen = HashSet::new();
    if settings {
        for element in elements.iter().filter(|element| !element.exiting) {
            if let Some(slug) = element
                .key
                .as_deref()
                .and_then(|key| key.strip_prefix("settings/nav/"))
                .filter(|slug| !slug.contains('/') && !matches!(*slug, "scroll" | "footer"))
                && seen.insert(slug.to_owned())
            {
                sections.push(slug.to_owned());
            }
        }
    }
    UiParityMetrics {
        modal_rect: settings.then(|| rect("settings")).flatten(),
        nav_width: settings
            .then(|| rect("settings/nav/scroll").map(|rect| rect[2]))
            .flatten(),
        nav_row_height: settings
            .then(|| rect("settings/nav/general").map(|rect| rect[3]))
            .flatten(),
        nav_group_gap: settings.then(|| nav_group_gap(runtime, elements)).flatten(),
        nav_visible_sections: sections,
        header_height: rect(if settings {
            "settings/header"
        } else {
            "header"
        })
        .map(|rect| rect[3]),
        details_card_width: scenario_is_chat(scenario)
            .then(|| rect("thread-details").map(|rect| rect[2]))
            .flatten(),
        max_table_right_overflow_pt: (table_overflow(elements) * 100.0).round() / 100.0,
        forbidden_leaks: leaks,
    }
}

/// The space between the first group's last row (SnapShots) and the next group's heading.
fn nav_group_gap(runtime: &Runtime<App>, elements: &[ElementInfo]) -> Option<f32> {
    let above = runtime.presented("settings/nav/snap-shot")?.0;
    let below = runtime.presented("settings/nav/providers")?.0;
    let bottom = above[1] + above[3];
    let heading = elements.iter().find(|element| {
        element.text.is_some()
            && !element.exiting
            && element.rect[1] >= bottom - 0.5
            && element.rect[1] + element.rect[3] <= below[1] + 0.5
            && element.rect[0] >= above[0] - 0.5
            && element.rect[0] < above[0] + above[2]
    })?;
    Some(((heading.rect[1] - bottom) * 100.0).round() / 100.0)
}

/// Lays `scenario` out headless in `appearance` and measures it.
fn snapshot(
    scenario: UiParityScenarioId,
    appearance: UiParityAppearance,
    fixtures: &Fixtures,
) -> Result<UiParitySnapshot, UiError> {
    let store = fixtures.store(scenario)?;
    let mut runtime = parity_app()
        .init(window(scenario, store, Arc::clone(&fixtures.answers))?)
        .headless_runtime(points(SIZE), Env::new(appearance.is_dark(), 2.0));
    for _ in 0..90 {
        runtime.frame(1.0 / 60.0);
    }
    if scenario == UiParityScenarioId::ChatRichMarkdown
        && let Some(([x, y, width, height], _)) = runtime.presented(REPLY)
    {
        runtime.pointer_move(x + width / 2.0, y + height / 2.0);
        for _ in 0..30 {
            runtime.frame(1.0 / 60.0);
        }
    }
    let elements = runtime.elements();
    let mut rects = BTreeMap::new();
    let mut visible_texts = Vec::new();
    let mut texts_seen = HashSet::new();
    let mut runs = Vec::new();
    for (index, element) in elements
        .iter()
        .enumerate()
        .filter(|(_, element)| shown(element))
    {
        if let Some(key) = &element.key {
            rects
                .entry(key.clone())
                .or_insert_with(|| round(element.rect));
        }
        let Some(text) = element
            .text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        else {
            continue;
        };
        let code = within(&elements, index, |element| element.role == "code").is_some();
        runs.push((text.to_owned(), code));
        if texts_seen.insert(text.to_owned()) {
            visible_texts.push(text.to_owned());
        }
    }
    let leaks = forbidden_leaks(
        runs.iter()
            .map(|(text, code)| TextRun { text, code: *code }),
    );
    Ok(UiParitySnapshot {
        scenario,
        appearance,
        viewport: [SIZE.0, SIZE.1],
        rects,
        visible_texts,
        audit_problems: audit(&runtime, scenario),
        metrics: metrics(&runtime, scenario, &elements, leaks),
    })
}

/// Renders `scenario` in `appearance` to `png` with Rune's real renderer.
fn render(
    scenario: UiParityScenarioId,
    appearance: UiParityAppearance,
    fixtures: &Fixtures,
    png: &Path,
) -> Result<(), UiError> {
    let state = window(
        scenario,
        fixtures.store(scenario)?,
        Arc::clone(&fixtures.answers),
    )?;
    let mut argv = vec![
        "--snap".to_owned(),
        png.display().to_string(),
        "--size".to_owned(),
        format!("{}x{}", SIZE.0, SIZE.1),
        "--scale".to_owned(),
        "2".to_owned(),
        "--theme".to_owned(),
        appearance.slug().to_owned(),
        "--settle".to_owned(),
    ];
    if scenario == UiParityScenarioId::ChatRichMarkdown {
        argv.extend(["--scene".to_owned(), HOVER_REPLY.to_owned()]);
    }
    parity_app()
        .init(state)
        .args(argv)
        .try_run()
        .map_err(UiError::Render)
}

/// Renders every scenario in both appearances into `out_dir`; the files written, in order.
pub fn export_ui_parity(out_dir: &Path) -> Result<Vec<PathBuf>, UiError> {
    std::fs::create_dir_all(out_dir).map_err(|error| UiError::Render(error.to_string()))?;
    let fixtures = Fixtures::load()?;
    let mut written = Vec::new();
    for scenario in UiParityScenarioId::ALL {
        for appearance in UiParityAppearance::ALL {
            let snapshot = snapshot(scenario, appearance, &fixtures)?;
            let png = out_dir.join(snapshot.png_file_name());
            render(scenario, appearance, &fixtures, &png)?;
            let json = out_dir.join(snapshot.snapshot_file_name());
            let text = snapshot
                .to_json_pretty()
                .map_err(|error| UiError::Render(error.to_string()))?;
            std::fs::write(&json, text + "\n")
                .map_err(|error| UiError::Render(format!("{}: {error}", json.display())))?;
            written.push(png);
            written.push(json);
        }
    }
    Ok(written)
}
