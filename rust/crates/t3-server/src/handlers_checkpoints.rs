//! `orchestration.getTurnDiff` and `orchestration.getFullThreadDiff`: TS `CheckpointDiffQuery`.
//!
//! The checkpoint context comes from the projection tables and the patches from
//! [`t3_git::checkpoint::CheckpointStore`], which validates every ref and ends git's options with
//! `--end-of-options`. Like the Rust checkpoint store, this leaves out TS's `excludePaths` filter
//! for nested repositories and its pull/rebase import filter, so a turn's patch can include files a
//! pull brought in.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use t3_contracts::ThreadId;
use t3_contracts::base::NonNegativeInt;
use t3_contracts::forward_compat::optional_key;
use t3_git::checkpoint::{
    CheckpointStore, DiffFormat, DiffInput, checkpoint_ref_for_scope_ordinal,
};
use t3_rpc::server::{RpcFailure, RpcRouter};
use t3_sqlite::error::SqliteError;

use crate::handlers::ServerContext;

/// `orchestration.getTurnDiff`.
pub const ORCHESTRATION_GET_TURN_DIFF: &str = "orchestration.getTurnDiff";
/// `orchestration.getFullThreadDiff`.
pub const ORCHESTRATION_GET_FULL_THREAD_DIFF: &str = "orchestration.getFullThreadDiff";
/// TS `CHECKPOINT_DIFF_MAX_OUTPUT_BYTES`: the most patch text one answer carries.
pub const CHECKPOINT_DIFF_MAX_OUTPUT_BYTES: usize = 10_000_000;
/// TS `CHECKPOINT_DIFF_TRUNCATED_MARKER`.
pub const CHECKPOINT_DIFF_TRUNCATED_MARKER: &str = "\n\n[truncated]";

const TURN_DIFF_OPERATION: &str = "CheckpointDiffQuery.getTurnDiff";

/// Registers both diff RPCs.
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let turn_ctx = Arc::clone(ctx);
    let full_ctx = Arc::clone(ctx);
    router
        .typed_unary(
            ORCHESTRATION_GET_TURN_DIFF,
            move |_context, input: TurnDiffInput| {
                let ctx = Arc::clone(&turn_ctx);
                async move {
                    turn_diff(&ctx, input)
                        .await
                        .map_err(|cause| cause.wrap("OrchestrationGetTurnDiffError"))
                }
            },
        )
        .typed_unary(
            ORCHESTRATION_GET_FULL_THREAD_DIFF,
            move |_context, input: FullThreadDiffInput| {
                let ctx = Arc::clone(&full_ctx);
                async move {
                    let range = TurnDiffInput {
                        thread_id: input.thread_id,
                        from_turn_count: 0,
                        to_turn_count: input.to_turn_count.get(),
                        ignore_whitespace: input.ignore_whitespace,
                    };
                    turn_diff(&ctx, range)
                        .await
                        .map_err(|cause| cause.wrap("OrchestrationGetFullThreadDiffError"))
                }
            },
        )
}

/// `OrchestrationGetTurnDiffInput`, with its `fromTurnCount <= toTurnCount` check.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(try_from = "RawTurnDiffInput")]
pub struct TurnDiffInput {
    thread_id: ThreadId,
    from_turn_count: u64,
    to_turn_count: u64,
    ignore_whitespace: Option<bool>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTurnDiffInput {
    thread_id: ThreadId,
    from_turn_count: NonNegativeInt,
    to_turn_count: NonNegativeInt,
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    ignore_whitespace: Option<bool>,
}

impl TryFrom<RawTurnDiffInput> for TurnDiffInput {
    type Error = &'static str;

    fn try_from(raw: RawTurnDiffInput) -> Result<Self, Self::Error> {
        if raw.from_turn_count.get() > raw.to_turn_count.get() {
            return Err("fromTurnCount must be less than or equal to toTurnCount");
        }
        Ok(Self {
            thread_id: raw.thread_id,
            from_turn_count: raw.from_turn_count.get(),
            to_turn_count: raw.to_turn_count.get(),
            ignore_whitespace: raw.ignore_whitespace,
        })
    }
}

/// `OrchestrationGetFullThreadDiffInput`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FullThreadDiffInput {
    thread_id: ThreadId,
    to_turn_count: NonNegativeInt,
    #[serde(default, deserialize_with = "optional_key::deserialize")]
    ignore_whitespace: Option<bool>,
}

/// The `CheckpointServiceError` members a diff can fail with.
#[derive(Debug)]
enum DiffError {
    ThreadNotFound {
        thread_id: String,
    },
    WorkspacePathMissing {
        thread_id: String,
    },
    TurnRangeUnavailable {
        thread_id: String,
        requested: u64,
        available: u64,
    },
    RefUnavailable {
        thread_id: String,
        turn_count: u64,
        checkpoint: &'static str,
    },
    Projection(SqliteError),
    Vcs(String),
}

impl DiffError {
    /// The wire error: TS `ws.ts` wraps every cause in the RPC's own tagged error.
    fn wrap(self, tag: &str) -> RpcFailure {
        let message = if tag == "OrchestrationGetTurnDiffError" {
            "Failed to load turn diff"
        } else {
            "Failed to load full thread diff"
        };
        RpcFailure::Fail(json!({ "_tag": tag, "message": message, "cause": self.cause() }))
    }

    fn cause(&self) -> Value {
        let operation = TURN_DIFF_OPERATION;
        match self {
            Self::ThreadNotFound { thread_id } => json!({
                "_tag": "CheckpointThreadNotFoundError",
                "operation": operation,
                "threadId": thread_id,
                "message": format!(
                    "Checkpoint invariant violation in {operation}: Thread '{thread_id}' not found."
                ),
            }),
            Self::WorkspacePathMissing { thread_id } => json!({
                "_tag": "CheckpointWorkspacePathMissingError",
                "operation": operation,
                "threadId": thread_id,
                "message": format!(
                    "Checkpoint invariant violation in {operation}: Workspace path missing for \
                     thread '{thread_id}' when computing turn diff."
                ),
            }),
            Self::TurnRangeUnavailable {
                thread_id,
                requested,
                available,
            } => json!({
                "_tag": "CheckpointTurnRangeUnavailableError",
                "operation": operation,
                "threadId": thread_id,
                "requestedTurnCount": requested,
                "availableTurnCount": available,
                "message": format!(
                    "Checkpoint unavailable for thread {thread_id} turn {requested}: Turn diff \
                     range exceeds current turn count: requested {requested}, current {available}."
                ),
            }),
            Self::RefUnavailable {
                thread_id,
                turn_count,
                checkpoint,
            } => json!({
                "_tag": "CheckpointRefUnavailableError",
                "operation": operation,
                "threadId": thread_id,
                "turnCount": turn_count,
                "checkpoint": checkpoint,
                "message": format!(
                    "Checkpoint unavailable for thread {thread_id} turn {turn_count}: Checkpoint \
                     ref is unavailable for turn {turn_count}."
                ),
            }),
            Self::Projection(error) => json!({
                "_tag": "ProjectionStoreReadError",
                "message": error.to_string(),
            }),
            Self::Vcs(message) => json!({ "_tag": "VcsError", "message": message }),
        }
    }
}

/// One `orchestration_v2_projection_checkpoint_scopes` row, as `getCheckpointContext` reads it.
#[derive(Debug, Clone)]
struct Scope {
    id: String,
    kind: String,
    cwd: String,
    label: Option<String>,
    repository_path: Option<String>,
}

/// One `orchestration_v2_projection_checkpoints` row.
#[derive(Debug, Clone, PartialEq)]
struct Checkpoint {
    scope_id: String,
    run_id: Option<String>,
    ordinal_within_scope: u64,
    app_run_ordinal: Option<u64>,
    status: String,
    reference: String,
}

/// TS `ProjectionCheckpointContext`.
struct CheckpointContext {
    /// Runs whose stop captured a checkpoint: completed, interrupted or cancelled.
    turn_run_ids: Vec<String>,
    scopes: Vec<Scope>,
    checkpoints: Vec<Checkpoint>,
}

fn read_context(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> Result<Option<CheckpointContext>, SqliteError> {
    let transaction = conn.unchecked_transaction()?;
    let found = transaction
        .prepare("SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1 LIMIT 1")?
        .exists([thread_id])?;
    if !found {
        return Ok(None);
    }
    let turn_run_ids = transaction
        .prepare(
            "SELECT run_id FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
             AND status IN ('completed', 'interrupted', 'cancelled') ORDER BY ordinal ASC",
        )?
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let scopes = transaction
        .prepare(
            "SELECT scope_id, kind, json_extract(payload_json, '$.cwd'), \
               json_extract(payload_json, '$.label'), \
               json_extract(payload_json, '$.repositoryPath') \
             FROM orchestration_v2_projection_checkpoint_scopes WHERE thread_id = ?1 \
             ORDER BY ordinal_within_parent ASC, scope_id ASC",
        )?
        .query_map([thread_id], |row| {
            Ok(Scope {
                id: row.get(0)?,
                kind: row.get(1)?,
                cwd: row.get(2)?,
                label: row.get(3)?,
                repository_path: row.get(4)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let checkpoints = transaction
        .prepare(
            "SELECT scope_id, run_id, ordinal_within_scope, app_run_ordinal, status, \
               json_extract(payload_json, '$.ref') \
             FROM orchestration_v2_projection_checkpoints WHERE thread_id = ?1 \
             ORDER BY scope_id ASC, ordinal_within_scope ASC",
        )?
        .query_map([thread_id], |row| {
            Ok(Checkpoint {
                scope_id: row.get(0)?,
                run_id: row.get(1)?,
                ordinal_within_scope: u64::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
                app_run_ordinal: row
                    .get::<_, Option<i64>>(3)?
                    .and_then(|ordinal| u64::try_from(ordinal).ok()),
                status: row.get(4)?,
                reference: row.get(5)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(CheckpointContext {
        turn_run_ids,
        scopes,
        checkpoints,
    }))
}

fn diff_result(input: &TurnDiffInput, diff: &str, repositories: Option<Vec<Value>>) -> Value {
    let mut result = json!({
        "threadId": input.thread_id.as_ref(),
        "fromTurnCount": input.from_turn_count,
        "toTurnCount": input.to_turn_count,
        "diff": diff,
    });
    if let (Some(repositories), Value::Object(object)) = (repositories, &mut result) {
        object.insert("repositories".to_owned(), Value::Array(repositories));
    }
    result
}

/// TS `getTurnDiff`.
async fn turn_diff(ctx: &ServerContext, input: TurnDiffInput) -> Result<Value, DiffError> {
    if input.from_turn_count == input.to_turn_count {
        return Ok(diff_result(&input, "", None));
    }
    let thread_id = input.thread_id.as_ref().to_owned();
    let read_id = thread_id.clone();
    let context = ctx
        .pool
        .read(move |conn| read_context(conn, &read_id))
        .await
        .map_err(DiffError::Projection)?
        .ok_or_else(|| DiffError::ThreadNotFound {
            thread_id: thread_id.clone(),
        })?;
    tokio::task::spawn_blocking(move || turn_diff_blocking(&input, &context))
        .await
        .map_err(|error| DiffError::Vcs(error.to_string()))?
}

fn turn_diff_blocking(
    input: &TurnDiffInput,
    context: &CheckpointContext,
) -> Result<Value, DiffError> {
    let thread_id = input.thread_id.as_ref().to_owned();
    let ignore_whitespace = input.ignore_whitespace.unwrap_or(true);
    let turn_checkpoints: Vec<&Checkpoint> = context
        .checkpoints
        .iter()
        .filter(|checkpoint| {
            (checkpoint.status == "ready" || checkpoint.status == "missing")
                && checkpoint.app_run_ordinal.is_some()
                && checkpoint
                    .run_id
                    .as_ref()
                    .is_some_and(|run| context.turn_run_ids.contains(run))
        })
        .collect();
    let max_turn_count = turn_checkpoints
        .iter()
        .filter_map(|checkpoint| checkpoint.app_run_ordinal)
        .max()
        .unwrap_or(0);
    if input.to_turn_count > max_turn_count {
        return Err(DiffError::TurnRangeUnavailable {
            thread_id,
            requested: input.to_turn_count,
            available: max_turn_count,
        });
    }
    let to_checkpoint = turn_checkpoints
        .iter()
        .find(|checkpoint| checkpoint.app_run_ordinal == Some(input.to_turn_count))
        .ok_or_else(|| DiffError::RefUnavailable {
            thread_id: thread_id.clone(),
            turn_count: input.to_turn_count,
            checkpoint: "to",
        })?;
    let to_scope = context
        .scopes
        .iter()
        .find(|scope| scope.id == to_checkpoint.scope_id)
        .ok_or_else(|| DiffError::WorkspacePathMissing {
            thread_id: thread_id.clone(),
        })?;
    let thread_cwd =
        workspace_dir(&to_scope.cwd).ok_or_else(|| DiffError::WorkspacePathMissing {
            thread_id: thread_id.clone(),
        })?;
    let store = CheckpointStore::new();
    let has_repositories = context
        .scopes
        .iter()
        .any(|scope| scope.repository_path.is_some());

    let diff = if to_checkpoint.status == "missing" {
        String::new()
    } else {
        let from_ref = from_checkpoint_ref(input, context, to_checkpoint).ok_or_else(|| {
            DiffError::RefUnavailable {
                thread_id: thread_id.clone(),
                turn_count: input.from_turn_count,
                checkpoint: "from",
            }
        })?;
        patch_between(
            &store,
            &thread_cwd,
            &from_ref,
            &to_checkpoint.reference,
            ignore_whitespace,
            CHECKPOINT_DIFF_MAX_OUTPUT_BYTES,
        )?
    };
    let repositories = has_repositories.then(|| {
        repository_diffs(
            &store,
            context,
            input,
            &thread_cwd,
            ignore_whitespace,
            CHECKPOINT_DIFF_MAX_OUTPUT_BYTES.saturating_sub(diff.len()),
        )
    });
    Ok(diff_result(input, &diff, repositories))
}

/// The ref a range starts at: the root scope's baseline for turn 0, the scope's previous ordinal
/// for a single turn, else the ready checkpoint of `fromTurnCount`.
fn from_checkpoint_ref(
    input: &TurnDiffInput,
    context: &CheckpointContext,
    to_checkpoint: &Checkpoint,
) -> Option<String> {
    if input.from_turn_count == 0 {
        let root = context
            .scopes
            .iter()
            .find(|scope| scope.kind == "root_run")?;
        return Some(checkpoint_ref_for_scope_ordinal(&root.id, 0));
    }
    let parent = (input.from_turn_count + 1 == input.to_turn_count)
        .then(|| {
            context.checkpoints.iter().find(|checkpoint| {
                checkpoint.status == "ready"
                    && checkpoint.scope_id == to_checkpoint.scope_id
                    && checkpoint.ordinal_within_scope + 1 == to_checkpoint.ordinal_within_scope
            })
        })
        .flatten();
    parent
        .or_else(|| {
            context.checkpoints.iter().find(|checkpoint| {
                checkpoint.status == "ready"
                    && checkpoint
                        .run_id
                        .as_ref()
                        .is_some_and(|run| context.turn_run_ids.contains(run))
                    && checkpoint.app_run_ordinal == Some(input.from_turn_count)
            })
        })
        .map(|checkpoint| checkpoint.reference.clone())
}

/// A scope's folder, canonical: git only runs inside an existing absolute directory.
fn workspace_dir(cwd: &str) -> Option<PathBuf> {
    let path = Path::new(cwd);
    if !path.is_absolute() {
        return None;
    }
    let canonical = std::fs::canonicalize(path).ok()?;
    canonical.is_dir().then_some(canonical)
}

/// TS `patchBetween` without the import filter: the patch, cut to `max_bytes` with the marker.
fn patch_between(
    store: &CheckpointStore,
    cwd: &Path,
    from: &str,
    to: &str,
    ignore_whitespace: bool,
    max_bytes: usize,
) -> Result<String, DiffError> {
    let patch = store
        .diff_checkpoints_with_limit(
            cwd,
            &DiffInput {
                from: from.to_owned(),
                to: to.to_owned(),
                ignore_whitespace,
                format: DiffFormat::Patch,
                file_paths: None,
            },
            max_bytes.saturating_add(1),
        )
        .map_err(|error| DiffError::Vcs(error.to_string()))?;
    Ok(truncate_patch(patch, max_bytes))
}

fn truncate_patch(patch: String, max_bytes: usize) -> String {
    if patch.len() <= max_bytes {
        return patch;
    }
    let mut cut = max_bytes.saturating_sub(CHECKPOINT_DIFF_TRUNCATED_MARKER.len());
    while !patch.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut truncated = patch;
    truncated.truncate(cut);
    truncated.push_str(CHECKPOINT_DIFF_TRUNCATED_MARKER);
    truncated
}

/// TS `repositoryDiffRange`: the first ready record in the range to its last turn checkpoint.
fn repository_range<'a>(
    checkpoints: &[&'a Checkpoint],
    input: &TurnDiffInput,
) -> Option<(&'a Checkpoint, &'a Checkpoint)> {
    let mut ready: Vec<&Checkpoint> = checkpoints
        .iter()
        .copied()
        .filter(|checkpoint| {
            checkpoint.status == "ready"
                && checkpoint.ordinal_within_scope >= input.from_turn_count
                && checkpoint.ordinal_within_scope <= input.to_turn_count
        })
        .collect();
    ready.sort_by_key(|checkpoint| checkpoint.ordinal_within_scope);
    let from = *ready.first()?;
    let to = *ready
        .iter()
        .rev()
        .find(|checkpoint| checkpoint.run_id.is_some())?;
    (from != to).then_some((from, to))
}

/// TS `repositoryDiffs`: each tracked repository the range changed, sharing what is left of the
/// size budget. A repository whose diff fails is left out, as TS logs and skips it.
fn repository_diffs(
    store: &CheckpointStore,
    context: &CheckpointContext,
    input: &TurnDiffInput,
    thread_cwd: &Path,
    ignore_whitespace: bool,
    max_bytes: usize,
) -> Vec<Value> {
    let mut remaining = max_bytes;
    let mut repositories = Vec::new();
    for scope in &context.scopes {
        if remaining == 0 {
            break;
        }
        let Some(repository_path) = &scope.repository_path else {
            continue;
        };
        let checkpoints: Vec<&Checkpoint> = context
            .checkpoints
            .iter()
            .filter(|checkpoint| checkpoint.scope_id == scope.id)
            .collect();
        let Some((from, to)) = repository_range(&checkpoints, input) else {
            continue;
        };
        let Some(cwd) = workspace_dir(&scope.cwd) else {
            continue;
        };
        let Ok(diff) = patch_between(
            store,
            &cwd,
            &from.reference,
            &to.reference,
            ignore_whitespace,
            remaining,
        ) else {
            tracing::warn!(scope_id = %scope.id, "checkpoint repository diff unavailable");
            continue;
        };
        if diff.is_empty() {
            continue;
        }
        remaining = remaining.saturating_sub(diff.len());
        let name = scope.label.clone().unwrap_or_else(|| {
            cwd.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        repositories.push(json!({
            "name": name,
            "repositoryPath": repository_path,
            "relativePath": relative_path(thread_cwd, &cwd),
            "diff": diff,
        }));
    }
    repositories
}

/// `path.relative(from, to)` for two canonical directories, `/`-separated.
fn relative_path(from: &Path, to: &Path) -> String {
    let from: Vec<Component<'_>> = from.components().collect();
    let to: Vec<Component<'_>> = to.components().collect();
    let shared = from
        .iter()
        .zip(&to)
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts: Vec<String> = vec!["..".to_owned(); from.len() - shared];
    parts.extend(
        to[shared..]
            .iter()
            .map(|component| component.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_contracts::base::WireString as _;

    #[test]
    fn a_reversed_range_is_rejected_when_decoding() {
        let decoded = serde_json::from_value::<TurnDiffInput>(json!({
            "threadId": "thread-1", "fromTurnCount": 2, "toTurnCount": 1,
        }));
        assert!(decoded.is_err(), "case a reversed range decodes");
    }

    #[test]
    fn an_oversized_patch_is_cut_at_a_char_boundary_with_the_marker() {
        let patch = "é".repeat(20);
        let cut = truncate_patch(patch, 20);
        assert!(cut.len() <= 20, "case the cut length {}", cut.len());
        assert!(
            cut.ends_with(CHECKPOINT_DIFF_TRUNCATED_MARKER),
            "case {cut}"
        );
    }

    #[test]
    fn relative_paths_walk_up_and_down_like_node() {
        assert_eq!(
            relative_path(Path::new("/a/b"), Path::new("/a/b/c/d")),
            "c/d"
        );
        assert_eq!(relative_path(Path::new("/a/b"), Path::new("/a/x")), "../x");
        assert_eq!(relative_path(Path::new("/a"), Path::new("/a")), "");
    }

    #[test]
    fn turn_inputs_reject_negative_counts_floats_and_explicit_null() {
        for payload in [
            json!({"threadId":"thread-1","fromTurnCount":-1,"toTurnCount":1}),
            json!({"threadId":"thread-1","fromTurnCount":0.5,"toTurnCount":1}),
            json!({"threadId":"thread-1","fromTurnCount":0,"toTurnCount":1,"ignoreWhitespace":null}),
        ] {
            assert!(
                serde_json::from_value::<TurnDiffInput>(payload.clone()).is_err(),
                "case {payload}"
            );
        }
        assert!(
            serde_json::from_value::<FullThreadDiffInput>(json!({
                "threadId":"thread-1","toTurnCount":-1
            }))
            .is_err()
        );
    }

    #[test]
    fn a_failed_runs_checkpoint_is_not_the_non_adjacent_from_ref() {
        let input = TurnDiffInput {
            thread_id: ThreadId::decode("thread-1").expect("thread id"),
            from_turn_count: 1,
            to_turn_count: 3,
            ignore_whitespace: None,
        };
        let to = Checkpoint {
            scope_id: "scope".to_owned(),
            run_id: Some("run-completed".to_owned()),
            ordinal_within_scope: 3,
            app_run_ordinal: Some(3),
            status: "ready".to_owned(),
            reference: "refs/to".to_owned(),
        };
        let failed = Checkpoint {
            scope_id: "scope".to_owned(),
            run_id: Some("run-failed".to_owned()),
            ordinal_within_scope: 1,
            app_run_ordinal: Some(1),
            status: "ready".to_owned(),
            reference: "refs/failed".to_owned(),
        };
        let context = CheckpointContext {
            turn_run_ids: vec!["run-completed".to_owned()],
            scopes: Vec::new(),
            checkpoints: vec![failed, to.clone()],
        };
        assert_eq!(from_checkpoint_ref(&input, &context, &to), None);
    }
}
