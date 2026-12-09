//! Typed fixtures for unit tests, built from the TS-generated contract samples in `rust/golden`.

use serde_json::{Value, json};
use t3_contracts::orchestration_v2::{
    OrchestrationProjectShell, OrchestrationV2ShellSnapshot, OrchestrationV2ThreadProjection,
    OrchestrationV2ThreadShell,
};

fn sample(schema: &str, name: &str) -> Value {
    let golden = t3_parity_harness::load_golden_json("contracts/orchestration_v2.json");
    golden["schemas"][schema]["samples"]
        .as_array()
        .and_then(|samples| {
            samples
                .iter()
                .find(|sample| sample["ok"] == true && sample["name"] == name)
        })
        .map_or_else(
            || panic!("golden sample {schema}/{name}"),
            |sample| sample["output"].clone(),
        )
}

/// A root thread shell JSON with plausible fields; `overrides` replace keys.
pub(crate) fn thread_json(id: &str, project_id: &str, title: &str, overrides: &Value) -> Value {
    let mut thread = sample("OrchestrationV2ThreadShell", "composedA");
    let base = json!({
        "id": id,
        "projectId": project_id,
        "title": title,
        "status": "idle",
        "lineage": { "parentThreadId": null, "rootThreadId": id },
        "branch": null,
        "worktreePath": null,
        "settledOverride": null,
        "settledAt": null,
        "archivedAt": null,
        "deletedAt": null,
        "pendingRuntimeRequest": null,
        "blockedOnThreadWait": false,
        "createdAt": "2026-12-07T10:00:00.000Z",
        "updatedAt": "2026-12-07T10:00:00.000Z",
        "modelSelection": { "instanceId": "devReplay", "model": "showcase" },
    });
    for source in [&base, overrides] {
        if let (Some(target), Some(source)) = (thread.as_object_mut(), source.as_object()) {
            for (key, value) in source {
                target.insert(key.clone(), value.clone());
            }
        }
    }
    thread
}

/// A typed thread shell.
pub(crate) fn thread(
    id: &str,
    project_id: &str,
    title: &str,
    overrides: &Value,
) -> OrchestrationV2ThreadShell {
    serde_json::from_value(thread_json(id, project_id, title, overrides))
        .unwrap_or_else(|error| panic!("thread fixture {id}: {error}"))
}

/// A project shell JSON.
pub(crate) fn project_json(id: &str, title: &str, workspace_root: &str) -> Value {
    let mut project = sample("OrchestrationProjectShell", "sample0");
    if let Some(project) = project.as_object_mut() {
        project.insert("id".into(), json!(id));
        project.insert("title".into(), json!(title));
        project.insert("workspaceRoot".into(), json!(workspace_root));
        project.insert("createdAt".into(), json!("2026-12-07T09:00:00.000Z"));
        project.insert("updatedAt".into(), json!("2026-12-07T09:00:00.000Z"));
    }
    project
}

/// A typed project shell.
pub(crate) fn project(id: &str, title: &str, workspace_root: &str) -> OrchestrationProjectShell {
    serde_json::from_value(project_json(id, title, workspace_root))
        .unwrap_or_else(|error| panic!("project fixture {id}: {error}"))
}

/// A typed shell snapshot at `sequence`.
pub(crate) fn snapshot(
    sequence: u64,
    projects: &[Value],
    threads: &[Value],
) -> OrchestrationV2ShellSnapshot {
    serde_json::from_value(json!({
        "schemaVersion": 1,
        "snapshotSequence": sequence,
        "threads": threads,
        "archivedThreads": [],
        "projects": projects,
    }))
    .unwrap_or_else(|error| panic!("snapshot fixture: {error}"))
}

/// The golden projection sample, re-keyed to `thread_id`.
pub(crate) fn projection(thread_id: &str) -> OrchestrationV2ThreadProjection {
    let mut projection = sample("OrchestrationV2ThreadProjection", "withTurnItems");
    projection["thread"]["id"] = json!(thread_id);
    serde_json::from_value(projection).unwrap_or_else(|error| panic!("projection fixture: {error}"))
}
