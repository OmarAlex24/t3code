//! Wave 4E workspace, review, git workflow, handoff, MCP app, issue tracker, clone, session
//! import, relay client, tool listing and the standalone request RPCs.
//!
//! Every `git` call runs without a shell, with `GIT_TERMINAL_PROMPT=0`, after its refs passed
//! [`t3_git::vcs::validate_ref_name`] and its paths were confined to the repository, so no
//! payload value can become a `git` option or reach outside the checkout.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use t3_contracts::base::WireString as _;
use t3_rpc::server::{RpcFailure, RpcHandler, RpcRequestContext, RpcRouter};
use tokio::sync::Notify;

use crate::handlers::ServerContext;
use crate::handlers_subscriptions::{
    PROCESS_OUTPUT_MAX, PROCESS_TIMEOUT, TrackedClone, Wave4eHub, blocking, clamp_text, defect,
    iso_now, read_project, read_thread, run_bounded_blocking, tagged_fail,
};

const REVIEW_COMMITS_MAX: usize = 100;
const REVIEW_DIFF_MAX_BYTES: usize = 2 * 1024 * 1024;
const REVIEW_FILE_MAX_BYTES: usize = 4 * 1024 * 1024;
const MCP_APP_MODEL_CONTEXT_MAX_BYTES: usize = 16 * 1024;
const PROJECT_CLONE_DETAIL_MAX: usize = 200;
const PROJECT_CLONE_ERROR_MAX: usize = 1000;
const CLONE_DONE_RETENTION: std::time::Duration = std::time::Duration::from_secs(30);
const AGENT_SESSION_FILES_MAX: usize = 4000;
const AGENT_SESSION_LINE_MAX: usize = 64 * 1024;
const WORKSPACE_SCAN_CHILDREN_MAX: usize = 500;
const REVIEW_UNTRACKED_FILES_MAX: usize = 2000;
const REVIEW_UNTRACKED_TOTAL_BYTES_MAX: u64 = 64 * 1024 * 1024;
const CONFIG_FILE_MAX_BYTES: u64 = 1024 * 1024;
const CLONE_TIMEOUT: Duration = Duration::from_secs(120);
const CLONE_STALL_AFTER: Duration = Duration::from_secs(20);
const CLONE_FAILED_RETENTION: Duration = Duration::from_secs(10 * 60);
const CLONE_STDERR_LINE_MAX: usize = 8 * 1024;
const CLONE_TRACKED_MAX: usize = 64;
/// The longest `git` step this module runs: a commit whose hooks run tests (TS `COMMIT_TIMEOUT_MS`).
const GIT_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const EDITOR_REVEAL_TIMEOUT: Duration = Duration::from_secs(2);

// ── Shared plumbing ──────────────────────────────────────────────────

/// Calls a method another module registered, as the caller's own session.
async fn call_registered(
    handler: Option<&RpcHandler>,
    context: &RpcRequestContext,
    payload: Value,
) -> Result<Value, RpcFailure> {
    match handler {
        Some(RpcHandler::Unary(handler)) => {
            handler(RpcRequestContext {
                session: Arc::clone(&context.session),
                payload,
                headers: Vec::new(),
            })
            .await
        }
        _ => Err(defect("the required RPC method is not registered")),
    }
}

/// Runs `git` in `cwd` without a shell or prompts, bounded in time and output.
fn git_output(cwd: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    git_output_capped(cwd, args, PROCESS_OUTPUT_MAX)
}

/// [`git_output`] keeping at most `cap` bytes of each stream.
fn git_output_capped(
    cwd: &Path,
    args: &[&str],
    cap: usize,
) -> std::io::Result<std::process::Output> {
    let mut command = tokio::process::Command::new("git");
    command
        .arg("-c")
        .arg("core.quotepath=off")
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    run_bounded_blocking(command, GIT_TIMEOUT, cap)
}

/// Runs `gh` in `cwd` without prompts, bounded in time and output.
fn gh_output(gh: &Path, cwd: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    let mut command = tokio::process::Command::new(gh);
    command
        .args(args)
        .current_dir(cwd)
        .env("GH_PROMPT_DISABLED", "1");
    run_bounded_blocking(command, PROCESS_TIMEOUT, PROCESS_OUTPUT_MAX)
}

/// A failed `git` run as the `GitCommandError` wire object.
fn git_error(operation: &str, args: &[&str], cwd: &Path, detail: &str) -> RpcFailure {
    let command = format!("git {}", args.first().copied().unwrap_or_default());
    let failure = t3_git::vcs::GitCommandFailure::new(operation, &command, cwd, detail.to_owned())
        .with_argument_count(args.len());
    RpcFailure::Fail(t3_git::vcs::VcsOpError::Git(Box::new(failure)).to_wire())
}

/// `git` stdout, or a `GitCommandError`.
fn git_text(operation: &str, cwd: &Path, args: &[&str]) -> Result<String, RpcFailure> {
    let output = git_output(cwd, args)
        .map_err(|error| git_error(operation, args, cwd, &format!("could not run git: {error}")))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = t3_contracts::js::js_trim(&stderr);
        Err(git_error(
            operation,
            args,
            cwd,
            if detail.is_empty() {
                "git exited with an error"
            } else {
                detail
            },
        ))
    }
}

/// `git` stdout bytes when it succeeded, `None` otherwise.
fn git_bytes(cwd: &Path, args: &[&str]) -> Option<Vec<u8>> {
    git_output(cwd, args)
        .ok()
        .filter(|output| output.status.success())
        .map(|output| output.stdout)
}

/// The worktree root containing `cwd`, `None` outside a repository.
fn repository_root(cwd: &Path) -> Option<PathBuf> {
    git_bytes(cwd, &["rev-parse", "--show-toplevel"])
        .map(|bytes| PathBuf::from(String::from_utf8_lossy(&bytes).trim()))
        .filter(|root| !root.as_os_str().is_empty())
}

/// A payload ref accepted only when it is a safe ref name.
fn checked_ref(operation: &str, cwd: &Path, value: &str) -> Result<(), RpcFailure> {
    t3_git::vcs::validate_ref_name(value).map_err(|error| {
        let detail = error.failure().detail().to_owned();
        RpcFailure::Fail(
            t3_git::vcs::VcsOpError::InvalidRef(Box::new(t3_git::vcs::GitCommandFailure::new(
                operation, "git", cwd, detail,
            )))
            .to_wire(),
        )
    })
}

/// A repository-relative path that cannot leave the checkout or read as an option.
fn checked_relative_path(value: &str) -> Option<&str> {
    let path = Path::new(value);
    let safe = !value.is_empty()
        && !value.contains('\0')
        && !value.starts_with('-')
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    safe.then_some(value)
}

/// The `detail` a typed failure carries, for re-tagging it as another error.
fn failure_detail(failure: &RpcFailure) -> String {
    let (RpcFailure::Fail(cause) | RpcFailure::Die(cause)) = failure;
    cause
        .get("detail")
        .and_then(Value::as_str)
        .map_or_else(|| cause.to_string(), str::to_owned)
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn non_blank(value: &str, field: &str) -> Result<String, RpcFailure> {
    let trimmed = t3_contracts::js::js_trim(value);
    if trimmed.is_empty() {
        Err(defect(format!(
            "Invalid payload: {field} must not be blank"
        )))
    } else {
        Ok(trimmed.to_owned())
    }
}

async fn settings(ctx: &Arc<ServerContext>) -> Result<Map<String, Value>, RpcFailure> {
    crate::handlers_mcp_config::read_settings(Arc::clone(ctx))
        .await
        .map_err(defect)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
}

fn executable_on_path(command: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(command))
        .find(|candidate| {
            std::fs::metadata(candidate).is_ok_and(|metadata| {
                use std::os::unix::fs::PermissionsExt as _;
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}

/// Creates `dir` (and missing parents) and holds it to `0o700`, refusing a symlink or a file.
fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let metadata = std::fs::symlink_metadata(dir)?;
    if !metadata.file_type().is_dir() {
        return Err(std::io::Error::other(format!(
            "{} is not a real folder",
            dir.display()
        )));
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Writes `contents` to `path` owner-only through a fresh temporary file and rename. Every
/// folder from `private_root` down to `path`'s parent is held to `0o700`.
fn write_private(private_root: &Path, path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("the secret has no folder"))?;
    let below = parent
        .strip_prefix(private_root)
        .map_err(|_| std::io::Error::other("the secret is outside its private folder"))?;
    let mut dir = private_root.to_path_buf();
    ensure_private_dir(&dir)?;
    for component in below.components() {
        dir.push(component);
        ensure_private_dir(&dir)?;
    }
    let mut suffix = [0_u8; 16];
    getrandom::fill(&mut suffix).map_err(std::io::Error::other)?;
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("the secret has no file name"))?;
    let temporary = parent.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        hex::encode(suffix)
    ));
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(&temporary)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// A regular file's text, `None` for a symlink, a non-file, unreadable or oversized contents.
fn read_regular_capped(path: &Path, max: u64) -> Option<String> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() || metadata.len() > max {
        return None;
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let mut text = String::new();
    file.take(max + 1).read_to_string(&mut text).ok()?;
    (u64::try_from(text.len()).unwrap_or(u64::MAX) <= max).then_some(text)
}

/// Registers every module method.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>, hub: &Arc<Wave4eHub>) -> RpcRouter {
    let router = register_workspace(router, ctx);
    let router = register_review(router, ctx);
    let router = register_git(router, ctx);
    let router = register_handoff_and_apps(router, ctx);
    let router = register_issue_trackers(router, ctx);
    let router = register_project_clone(router, ctx, hub);
    let router = register_sessions_cloud_tools(router, ctx);
    register_standalone(router, ctx, hub)
}

// ── workspace.* ──────────────────────────────────────────────────────

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectIdInput {
    project_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkspaceRootInput {
    workspace_root: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorktreePathInput {
    worktree_path: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddTaskFolderRepositoryInput {
    thread_id: String,
    repository_path: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApproveLayoutCommandsInput {
    project_id: String,
    approvals: Vec<LayoutApproval>,
}

#[derive(Debug, serde::Deserialize)]
struct LayoutApproval {
    kind: String,
    command: Option<String>,
}

fn workspace_folders_error(operation: &str, detail: &str) -> RpcFailure {
    tagged_fail(
        "WorkspaceFoldersError",
        json!({ "operation": operation, "detail": detail }),
    )
}

fn task_folder_error(operation: &str, detail: &str) -> RpcFailure {
    tagged_fail(
        "TaskFolderError",
        json!({ "operation": operation, "detail": detail }),
    )
}

fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// `WorkspaceFolder.state` and `hasCommits` of one folder.
fn classify_folder(path: &Path) -> (&'static str, Option<bool>) {
    if !path.is_dir() {
        return ("missing", None);
    }
    if path.join(".git").exists() {
        let has_commits = git_bytes(path, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_some();
        return ("git", Some(has_commits));
    }
    ("plain", None)
}

/// Git repositories one level under `root`, skipping hidden and dependency folders.
fn discover_repositories(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .take(WORKSPACE_SCAN_CHILDREN_MAX)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && name != "node_modules" && name != "target"
        })
        .map(|entry| entry.path())
        .filter(|path| path.join(".git").exists())
        .collect();
    found.sort();
    found
}

fn tracked_folder_paths(row: &t3_sqlite::queries::projects::ProjectRow) -> Vec<String> {
    serde_json::from_str::<Value>(&row.tracked_folders_json)
        .ok()
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|folder| {
            folder
                .get("path")
                .and_then(Value::as_str)
                .or_else(|| folder.as_str())
                .map(str::to_owned)
        })
        .collect()
}

fn list_folders(row: &t3_sqlite::queries::projects::ProjectRow) -> Value {
    let root = PathBuf::from(&row.workspace_root);
    let mut seen = BTreeSet::new();
    let mut folders = Vec::new();
    for path in discover_repositories(&root) {
        let (state, has_commits) = classify_folder(&path);
        seen.insert(path.clone());
        let mut entry = json!({
            "name": folder_name(&path),
            "path": path.display().to_string(),
            "state": state,
            "discovered": true,
        });
        if let (Some(has_commits), Value::Object(object)) = (has_commits, &mut entry) {
            object.insert("hasCommits".to_owned(), Value::Bool(has_commits));
        }
        folders.push(entry);
    }
    for raw in tracked_folder_paths(row) {
        let path = if Path::new(&raw).is_absolute() {
            PathBuf::from(&raw)
        } else {
            root.join(&raw)
        };
        if !seen.insert(path.clone()) {
            continue;
        }
        let (state, has_commits) = classify_folder(&path);
        let mut entry = json!({
            "name": folder_name(&path),
            "path": path.display().to_string(),
            "state": state,
        });
        if let (Some(has_commits), Value::Object(object)) = (has_commits, &mut entry) {
            object.insert("hasCommits".to_owned(), Value::Bool(has_commits));
        }
        folders.push(entry);
    }
    json!({ "folders": folders })
}

static TRAILING_COMMA: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();

/// Strips `//` and `/* */` comments and trailing commas outside strings, for `.code-workspace`.
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match (ch, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(ch);
            }
            ('/', Some('/')) => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut previous = '\0';
                for next in chars.by_ref() {
                    if previous == '*' && next == '/' {
                        break;
                    }
                    previous = next;
                }
            }
            _ => out.push(ch),
        }
    }
    TRAILING_COMMA
        .get_or_init(|| regex::Regex::new(r",(\s*[}\]])").ok())
        .as_ref()
        .map_or_else(
            || out.clone(),
            |pattern| pattern.replace_all(&out, "$1").into_owned(),
        )
}

fn scan_folders(workspace_root: &str) -> Result<Value, RpcFailure> {
    let requested = PathBuf::from(workspace_root);
    if !requested.is_absolute() {
        return Err(workspace_folders_error(
            "scan",
            "The folder to scan must be an absolute path.",
        ));
    }
    let root = std::fs::canonicalize(&requested).map_err(|_| {
        workspace_folders_error("scan", &format!("No folder exists at {workspace_root}."))
    })?;
    if !root.is_dir() {
        return Err(workspace_folders_error(
            "scan",
            &format!("{workspace_root} is not a folder."),
        ));
    }
    let mut folders = Vec::new();
    let mut code_workspace_file = Value::Null;
    let workspace_file = std::fs::read_dir(&root).ok().and_then(|entries| {
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "code-workspace")
                    && path.is_file()
            })
            .collect();
        files.sort();
        files.into_iter().next()
    });
    if let Some(file) = workspace_file
        && let Ok(text) = std::fs::read_to_string(&file)
        && let Ok(parsed) = serde_json::from_str::<Value>(&strip_jsonc(&text))
    {
        code_workspace_file = Value::from(file.display().to_string());
        for entry in parsed
            .get("folders")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(raw) = entry.get("path").and_then(Value::as_str) else {
                continue;
            };
            let joined = root.join(raw);
            // A listed folder is only offered when it resolves to a real directory.
            let Ok(resolved) = std::fs::canonicalize(&joined) else {
                continue;
            };
            if !resolved.is_dir() {
                continue;
            }
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .map(t3_contracts::js::js_trim)
                .filter(|name| !name.is_empty())
                .map_or_else(|| folder_name(&resolved), str::to_owned);
            folders.push(json!({
                "path": resolved.display().to_string(),
                "name": name,
                "isGitRepository": resolved.join(".git").exists(),
                "source": "code-workspace",
            }));
        }
    }
    if folders.is_empty() {
        for path in std::fs::read_dir(&root)
            .map(|entries| {
                let mut paths: Vec<PathBuf> = entries
                    .flatten()
                    .take(WORKSPACE_SCAN_CHILDREN_MAX)
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .map(|entry| entry.path())
                    .filter(|path| {
                        !path
                            .file_name()
                            .is_some_and(|name| name.to_string_lossy().starts_with('.'))
                    })
                    .collect();
                paths.sort();
                paths
            })
            .unwrap_or_default()
        {
            folders.push(json!({
                "path": path.display().to_string(),
                "name": folder_name(&path),
                "isGitRepository": path.join(".git").exists(),
                "source": "child",
            }));
        }
    }
    Ok(json!({
        "workspaceRoot": root.display().to_string(),
        "isGitRepository": root.join(".git").exists(),
        "codeWorkspaceFile": code_workspace_file,
        "folders": folders,
    }))
}

/// Every ancestor of `path`, nearest first.
fn ancestors(path: &Path) -> Vec<String> {
    path.ancestors()
        .map(|ancestor| ancestor.display().to_string())
        .filter(|ancestor| !ancestor.is_empty())
        .collect()
}

fn task_folder_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let repositories: String = row.get(6)?;
    Ok(json!({
        "root": row.get::<_, String>(0)?,
        "projectId": row.get::<_, String>(1)?,
        "projectRoot": row.get::<_, String>(2)?,
        "anchor": row.get::<_, String>(3)?,
        "projectPath": row.get::<_, String>(4)?,
        "projectIsWorktree": row.get::<_, i64>(5)? == 1,
        "repositories": serde_json::from_str::<Value>(&repositories).unwrap_or_else(|_| json!([])),
    }))
}

async fn find_task_folder(
    ctx: &ServerContext,
    worktree_path: &str,
) -> Result<Option<Value>, RpcFailure> {
    let named = PathBuf::from(worktree_path);
    if !named.is_absolute() {
        return Ok(None);
    }
    let mut candidates = ancestors(&named);
    if let Ok(real) = std::fs::canonicalize(&named) {
        candidates.extend(ancestors(&real));
    }
    candidates.sort();
    candidates.dedup();
    ctx.pool
        .read(move |conn| {
            let placeholders = vec!["?"; candidates.len()].join(",");
            let sql = format!(
                "SELECT root, project_id, project_root, anchor, project_path, \
                 project_is_worktree, repositories_json FROM task_folders \
                 WHERE root IN ({placeholders}) OR real_root IN ({placeholders}) \
                 ORDER BY length(root) DESC LIMIT 1"
            );
            let mut statement = conn.prepare(&sql)?;
            let parameters: Vec<&dyn rusqlite::ToSql> = candidates
                .iter()
                .chain(candidates.iter())
                .map(|candidate| candidate as &dyn rusqlite::ToSql)
                .collect();
            let mut rows = statement.query_map(parameters.as_slice(), task_folder_row)?;
            Ok(rows.next().transpose()?)
        })
        .await
        .map_err(|error| {
            task_folder_error("read", &format!("Could not read task folders: {error}"))
        })
}

// reason: one handler table or one linear sequence; splitting it scatters the order.
#[allow(clippy::too_many_lines)]
async fn add_task_folder_repository(
    ctx: &ServerContext,
    input: AddTaskFolderRepositoryInput,
) -> Result<Value, RpcFailure> {
    let thread = read_thread(ctx, &input.thread_id)
        .await?
        .ok_or_else(|| task_folder_error("add-repository", "The thread was not found."))?;
    let worktree = thread
        .payload
        .get("worktreePath")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| {
            task_folder_error(
                "add-repository",
                "The thread has no worktree to add a repository to.",
            )
        })?;
    let mut folder = find_task_folder(ctx, &worktree).await?.ok_or_else(|| {
        task_folder_error(
            "add-repository",
            "The thread's worktree is a single checkout, not a task folder.",
        )
    })?;
    let project = read_project(ctx, &thread.project_id)
        .await?
        .ok_or_else(|| {
            task_folder_error("add-repository", "The thread's project was not found.")
        })?;
    let repository = non_blank(&input.repository_path, "repositoryPath")?;
    let tracked = tracked_folder_paths(&project)
        .into_iter()
        .chain(
            discover_repositories(Path::new(&project.workspace_root))
                .iter()
                .map(|path| path.display().to_string()),
        )
        .any(|path| path == repository);
    if !tracked {
        return Err(task_folder_error(
            "add-repository",
            "That folder is not one of the project's tracked Git folders.",
        ));
    }
    let outside = || {
        task_folder_error(
            "add-repository",
            "Only repositories inside the project folder can join its task folder.",
        )
    };
    // Both sides are resolved so a symlinked repository cannot escape the project folder.
    let repository_path = std::fs::canonicalize(&repository).map_err(|_| outside())?;
    let project_root = std::fs::canonicalize(&project.workspace_root).map_err(|_| outside())?;
    let relative = repository_path
        .strip_prefix(&project_root)
        .map_err(|_| outside())?
        .to_path_buf();
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(outside());
    }
    let root = PathBuf::from(
        folder
            .get("root")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let worktree_path = root.join(&relative);
    let already = folder
        .get("repositories")
        .and_then(Value::as_array)
        .is_some_and(|repositories| {
            repositories.iter().any(|entry| {
                entry.get("repositoryPath").and_then(Value::as_str) == Some(repository.as_str())
            })
        });
    if !already {
        let branch = thread
            .payload
            .get("branch")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                task_folder_error("add-repository", "The thread has no branch to check out.")
            })?;
        checked_ref("TaskFolders.addRepository", &repository_path, &branch)
            .map_err(|failure| task_folder_error("add-repository", &failure_detail(&failure)))?;
        let target = worktree_path.display().to_string();
        let repository_for_git = repository_path.clone();
        blocking(move || -> Result<(), RpcFailure> {
            if let Some(parent) = Path::new(&target).parent() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    task_folder_error(
                        "add-repository",
                        &format!("Could not create {target}: {error}"),
                    )
                })?;
            }
            let existing = git_bytes(
                &repository_for_git,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{branch}"),
                ],
            )
            .is_some();
            let mut args = vec!["worktree", "add"];
            if !existing {
                args.extend(["-b", branch.as_str()]);
            }
            args.extend(["--", target.as_str()]);
            if existing {
                args.push(branch.as_str());
            }
            git_text("TaskFolders.addRepository", &repository_for_git, &args)
                .map(drop)
                .map_err(|failure| task_folder_error("add-repository", &failure_detail(&failure)))
        })
        .await??;
        let entry = json!({
            "repositoryPath": repository,
            "worktreePath": worktree_path.display().to_string(),
            "name": folder_name(&repository_path),
        });
        if let Some(Value::Array(repositories)) = folder.get_mut("repositories") {
            repositories.push(entry);
        }
        let root_key = root.display().to_string();
        let encoded = folder
            .get("repositories")
            .map_or_else(|| "[]".to_owned(), Value::to_string);
        ctx.pool
            .write(move |conn| {
                conn.execute(
                    "UPDATE task_folders SET repositories_json = ?1 WHERE root = ?2",
                    rusqlite::params![encoded, root_key],
                )?;
                Ok(())
            })
            .await
            .map_err(|error| task_folder_error("add-repository", &error.to_string()))?;
    }
    Ok(folder)
}

fn worktree_layout(project_root: &Path) -> BTreeMap<String, String> {
    read_regular_capped(&project_root.join("t3.json"), CONFIG_FILE_MAX_BYTES)
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|config| config.get("worktreeLayout").cloned())
        .and_then(|layout| layout.as_object().cloned())
        .map(|layout| {
            ["create", "remove"]
                .iter()
                .filter_map(|kind| {
                    let command = layout.get(*kind)?.as_str()?;
                    let trimmed = t3_contracts::js::js_trim(command);
                    (!trimmed.is_empty()).then(|| ((*kind).to_owned(), trimmed.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn layout_commands(ctx: &ServerContext, project_id: &str) -> Result<Value, RpcFailure> {
    let project = read_project(ctx, project_id).await?.ok_or_else(|| {
        task_folder_error("read", &format!("Project {project_id} was not found."))
    })?;
    let declared = worktree_layout(Path::new(&project.workspace_root));
    let project_id = project_id.to_owned();
    let approved: BTreeMap<String, String> = ctx
        .pool
        .read(move |conn| {
            let mut statement = conn.prepare(
                "SELECT kind, command_hash FROM layout_command_approvals WHERE project_id = ?1",
            )?;
            let rows = statement
                .query_map([&project_id], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<BTreeMap<String, String>>>()?;
            Ok(rows)
        })
        .await
        .map_err(|_| {
            task_folder_error(
                "approve",
                "Could not read the worktree layout command approvals.",
            )
        })?;
    let commands: Vec<Value> = ["create", "remove"]
        .iter()
        .filter_map(|kind| {
            let command = declared.get(*kind)?;
            let is_approved = approved.get(*kind) == Some(&sha256_hex(command.as_bytes()));
            Some(json!({ "kind": kind, "command": command, "approved": is_approved }))
        })
        .collect();
    Ok(json!({ "commands": commands }))
}

async fn approve_layout_commands(
    ctx: &ServerContext,
    input: ApproveLayoutCommandsInput,
) -> Result<Value, RpcFailure> {
    for approval in &input.approvals {
        if !matches!(approval.kind.as_str(), "create" | "remove") {
            return Err(defect(
                "Invalid payload: approvals[].kind must be create or remove",
            ));
        }
        if approval
            .command
            .as_ref()
            .is_some_and(|command| command.encode_utf16().count() > 4096)
        {
            return Err(defect("Invalid payload: approvals[].command is too long"));
        }
    }
    read_project(ctx, &input.project_id).await?.ok_or_else(|| {
        task_folder_error(
            "approve",
            &format!("Project {} was not found.", input.project_id),
        )
    })?;
    let project_id = input.project_id.clone();
    let approvals: Vec<(String, Option<String>)> = input
        .approvals
        .into_iter()
        .map(|approval| {
            (
                approval.kind,
                approval
                    .command
                    .map(|command| sha256_hex(command.as_bytes())),
            )
        })
        .collect();
    let approved_at = iso_now();
    ctx.pool
        .write(move |conn| {
            let tx = conn.transaction()?;
            for (kind, hash) in &approvals {
                match hash {
                    None => {
                        tx.execute(
                            "DELETE FROM layout_command_approvals WHERE project_id = ?1 AND kind = ?2",
                            rusqlite::params![project_id, kind],
                        )?;
                    }
                    Some(hash) => {
                        tx.execute(
                            "INSERT INTO layout_command_approvals \
                             (project_id, kind, command_hash, approved_at) VALUES (?1, ?2, ?3, ?4) \
                             ON CONFLICT (project_id, kind) DO UPDATE SET \
                             command_hash = excluded.command_hash, approved_at = excluded.approved_at",
                            rusqlite::params![project_id, kind, hash, approved_at],
                        )?;
                    }
                }
            }
            tx.commit()?;
            Ok(())
        })
        .await
        .map_err(|_| task_folder_error("approve", "Could not record the worktree layout command approvals."))?;
    layout_commands(ctx, &input.project_id).await
}

fn register_workspace(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let list_ctx = Arc::clone(ctx);
    let task_ctx = Arc::clone(ctx);
    let add_ctx = Arc::clone(ctx);
    let layout_ctx = Arc::clone(ctx);
    let approve_ctx = Arc::clone(ctx);
    router
        .typed_unary(
            "workspace.listFolders",
            move |_context, input: ProjectIdInput| {
                let ctx = Arc::clone(&list_ctx);
                async move {
                    let project =
                        read_project(&ctx, &input.project_id)
                            .await?
                            .ok_or_else(|| {
                                workspace_folders_error(
                                    "list",
                                    &format!("Project {} was not found.", input.project_id),
                                )
                            })?;
                    blocking(move || list_folders(&project)).await
                }
            },
        )
        .typed_unary(
            "workspace.scanFolders",
            |_context, input: WorkspaceRootInput| async move {
                let root = non_blank(&input.workspace_root, "workspaceRoot")?;
                blocking(move || scan_folders(&root)).await?
            },
        )
        .typed_unary(
            "workspace.taskFolder",
            move |_context, input: WorktreePathInput| {
                let ctx = Arc::clone(&task_ctx);
                async move {
                    let path = non_blank(&input.worktree_path, "worktreePath")?;
                    let folder = find_task_folder(&ctx, &path).await?;
                    Ok::<_, RpcFailure>(json!({ "taskFolder": folder }))
                }
            },
        )
        .typed_unary(
            "workspace.addTaskFolderRepository",
            move |_context, input: AddTaskFolderRepositoryInput| {
                let ctx = Arc::clone(&add_ctx);
                async move { add_task_folder_repository(&ctx, input).await }
            },
        )
        .typed_unary(
            "workspace.layoutCommands",
            move |_context, input: ProjectIdInput| {
                let ctx = Arc::clone(&layout_ctx);
                async move { layout_commands(&ctx, &input.project_id).await }
            },
        )
        .typed_unary(
            "workspace.approveLayoutCommands",
            move |_context, input: ApproveLayoutCommandsInput| {
                let ctx = Arc::clone(&approve_ctx);
                async move { approve_layout_commands(&ctx, input).await }
            },
        )
}

// ── review.* ─────────────────────────────────────────────────────────

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewBranchCommitsInput {
    cwd: String,
    #[serde(default)]
    base_ref: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewDiffFileSelector {
    path: String,
    previous_path: Option<String>,
    source_kind: String,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: the change type is re-derived from git, as TS confirms it before relying on it.
    change_type: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewDiffPreviewInput {
    cwd: String,
    #[serde(default)]
    base_ref: Option<String>,
    #[serde(default)]
    merge_base: Option<String>,
    #[serde(default)]
    commit_sha: Option<String>,
    #[serde(default)]
    ignore_whitespace: Option<bool>,
    #[serde(default)]
    source_kind: Option<String>,
    #[serde(default)]
    tracked_only: Option<bool>,
    #[serde(default)]
    completion_token: Option<String>,
    #[serde(default)]
    metadata_only: Option<bool>,
    #[serde(default)]
    file: Option<ReviewDiffFileSelector>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewDiffFileContentsInput {
    cwd: String,
    source_kind: String,
    change_type: String,
    base_ref: Option<String>,
    head_ref: Option<String>,
    old_path: String,
    new_path: String,
}

fn repository_detection_error(operation: &str, cwd: &str, detail: &str) -> RpcFailure {
    tagged_fail(
        "VcsRepositoryDetectionError",
        json!({ "operation": operation, "cwd": cwd, "detail": detail }),
    )
}

/// `ReviewService.assertWorkspaceBoundCwd`: the server's folder or a known workspace.
async fn assert_review_cwd(
    ctx: &Arc<ServerContext>,
    operation: &str,
    subject: &str,
    cwd: &str,
) -> Result<PathBuf, RpcFailure> {
    assert_workspace_cwd(ctx, operation, subject, cwd, repository_detection_error).await
}

/// The canonical `cwd` when it is the server's folder or a known workspace; `reject` builds the
/// caller's own error otherwise.
async fn assert_workspace_cwd(
    ctx: &Arc<ServerContext>,
    operation: &str,
    subject: &str,
    cwd: &str,
    reject: fn(&str, &str, &str) -> RpcFailure,
) -> Result<PathBuf, RpcFailure> {
    let requested = non_blank(cwd, "cwd")?;
    let candidate = crate::fs_ops::canonicalize_or_lexical(Path::new(&requested));
    let server_root = crate::fs_ops::canonicalize_or_lexical(Path::new(ctx.config.cwd.as_str()));
    if crate::fs_ops::is_within_root_inclusive(&server_root, &candidate)
        || crate::handlers_projects_fs::is_known_workspace(ctx, &candidate).await
    {
        return Ok(candidate);
    }
    Err(reject(
        operation,
        cwd,
        &format!("Review {subject} cwd must stay within the configured workspace root."),
    ))
}

fn is_review_merge_base(value: &str) -> bool {
    value == "HEAD"
        || ((value.len() == 40 || value.len() == 64)
            && value
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
}

fn is_commit_sha(value: &str) -> bool {
    (4..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The base a branch is reviewed against: the requested ref, else the remote's default branch.
fn review_base(cwd: &Path, requested: Option<&str>) -> Option<String> {
    if let Some(base) = requested {
        return Some(base.to_owned());
    }
    if let Some(head) = git_bytes(
        cwd,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
    ) {
        let head = String::from_utf8_lossy(&head);
        if let Some(name) = head.trim().strip_prefix("refs/remotes/") {
            return Some(name.to_owned());
        }
    }
    ["main", "master", "origin/main", "origin/master"]
        .into_iter()
        .find(|candidate| {
            git_bytes(
                cwd,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{candidate}^{{commit}}"),
                ],
            )
            .is_some()
        })
        .map(str::to_owned)
}

fn branch_commits(cwd: &Path, base: Option<&str>) -> Result<Value, RpcFailure> {
    if repository_root(cwd).is_none() {
        return Ok(json!({ "commits": [], "truncated": false }));
    }
    let Some(base) = review_base(cwd, base) else {
        return Ok(json!({ "commits": [], "truncated": false }));
    };
    let merge_base = git_text(
        "ReviewService.getBranchCommits",
        cwd,
        &["merge-base", "--end-of-options", &base, "HEAD"],
    )?;
    let range = format!("{}..HEAD", merge_base.trim());
    let limit = format!("--max-count={}", REVIEW_COMMITS_MAX + 1);
    let log = git_text(
        "ReviewService.getBranchCommits",
        cwd,
        &["log", "--format=%H%x1f%s%x1f%cI", &limit, &range, "--"],
    )?;
    let mut commits: Vec<Value> = log
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\u{1f}');
            Some(json!({
                "sha": parts.next()?,
                "subject": parts.next()?,
                "committedAt": parts.next()?,
            }))
        })
        .collect();
    let truncated = commits.len() > REVIEW_COMMITS_MAX;
    commits.truncate(REVIEW_COMMITS_MAX);
    Ok(json!({ "commits": commits, "truncated": truncated }))
}

/// `git diff --name-status -z` entries: change type, path and previous path.
fn name_status(cwd: &Path, args: &[&str]) -> Vec<(String, String, Option<String>)> {
    let Some(bytes) = git_bytes(cwd, args) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let mut fields = text.split('\0').filter(|field| !field.is_empty());
    let mut entries = Vec::new();
    while let Some(status) = fields.next() {
        let letter = status.chars().next().unwrap_or('M');
        let score_full = status.get(1..).is_some_and(|score| score == "100");
        match letter {
            'R' | 'C' => {
                let (Some(previous), Some(path)) = (fields.next(), fields.next()) else {
                    break;
                };
                let kind = if score_full {
                    "rename-pure"
                } else {
                    "rename-changed"
                };
                entries.push((kind.to_owned(), path.to_owned(), Some(previous.to_owned())));
            }
            _ => {
                let Some(path) = fields.next() else {
                    break;
                };
                let kind = match letter {
                    'A' => "new",
                    'D' => "deleted",
                    _ => "change",
                };
                entries.push((kind.to_owned(), path.to_owned(), None));
            }
        }
    }
    entries
}

/// `git diff --numstat -z` counts by path.
fn numstat(cwd: &Path, args: &[&str]) -> BTreeMap<String, (u64, u64)> {
    let Some(bytes) = git_bytes(cwd, args) else {
        return BTreeMap::new();
    };
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let mut counts = BTreeMap::new();
    let mut fields = text.split('\0').peekable();
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        let mut parts = field.splitn(3, '\t');
        let additions = parts
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let deletions = parts
            .next()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let path = match parts.next() {
            Some(path) if !path.is_empty() => path.to_owned(),
            // A rename names the previous then the new path in the next two fields.
            _ => {
                let _previous = fields.next();
                fields.next().unwrap_or_default().to_owned()
            }
        };
        counts.insert(path, (additions, deletions));
    }
    counts
}

fn file_stats(
    entries: &[(String, String, Option<String>)],
    counts: &BTreeMap<String, (u64, u64)>,
) -> Vec<Value> {
    entries
        .iter()
        .map(|(kind, path, previous)| {
            let (additions, deletions) = counts.get(path).copied().unwrap_or((0, 0));
            json!({
                "path": path,
                "previousPath": previous,
                "changeType": kind,
                "additions": additions,
                "deletions": deletions,
            })
        })
        .collect()
}

fn borrowed(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

fn cap_diff(diff: String) -> (String, bool) {
    if diff.len() <= REVIEW_DIFF_MAX_BYTES {
        return (diff, false);
    }
    let mut end = REVIEW_DIFF_MAX_BYTES;
    while !diff.is_char_boundary(end) {
        end -= 1;
    }
    (diff[..end].to_owned(), true)
}

/// The newlines in the first [`REVIEW_FILE_MAX_BYTES`] of a regular file, read in chunks.
fn bounded_line_count(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let mut limited = file.take(u64::try_from(REVIEW_FILE_MAX_BYTES).unwrap_or(u64::MAX));
    let mut chunk = [0_u8; 8 * 1024];
    let (mut lines, mut bytes) = (0_u64, 0_u64);
    loop {
        let count = limited.read(&mut chunk).ok()?;
        if count == 0 {
            return Some((lines, bytes));
        }
        bytes += u64::try_from(count).unwrap_or_default();
        for byte in &chunk[..count] {
            lines += u64::from(*byte == b'\n');
        }
    }
}

/// Untracked files as new-file entries with their line counts. Symlinks are never followed (they
/// count as one line, their target), and the listing stops at a file count and byte budget.
fn untracked_files(cwd: &Path) -> Vec<(String, u64)> {
    let Some(bytes) = git_bytes(cwd, &["ls-files", "--others", "--exclude-standard", "-z"]) else {
        return Vec::new();
    };
    let mut budget = REVIEW_UNTRACKED_TOTAL_BYTES_MAX;
    let mut files = Vec::new();
    for path in String::from_utf8_lossy(&bytes)
        .split('\0')
        .filter(|path| checked_relative_path(path).is_some())
    {
        if files.len() >= REVIEW_UNTRACKED_FILES_MAX || budget == 0 {
            break;
        }
        let full = cwd.join(path);
        let Ok(metadata) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        let lines = if metadata.file_type().is_symlink() {
            1
        } else if metadata.file_type().is_file() {
            let Some((lines, read)) = bounded_line_count(&full) else {
                continue;
            };
            budget = budget.saturating_sub(read);
            lines
        } else {
            continue;
        };
        files.push((path.to_owned(), lines));
    }
    files
}

struct DiffSourceRequest<'a> {
    kind: &'a str,
    id: String,
    title: String,
    base_ref: Option<String>,
    head_ref: Option<String>,
    merge_base: Option<String>,
    commit_subject: Option<String>,
    diff_args: Vec<String>,
    stat_args: Vec<String>,
}

fn build_source(
    cwd: &Path,
    request: DiffSourceRequest<'_>,
    input: &ReviewDiffPreviewInput,
    include_untracked: bool,
) -> Value {
    let whitespace = input.ignore_whitespace == Some(true);
    let file_filter: Vec<String> = input
        .file
        .as_ref()
        .filter(|file| file.source_kind == request.kind)
        .map(|file| {
            std::iter::once(file.path.clone())
                .chain(file.previous_path.clone())
                .filter(|path| checked_relative_path(path).is_some())
                .collect()
        })
        .unwrap_or_default();
    let with = |base: &[String], extra: &[&str]| -> Vec<String> {
        let mut args: Vec<String> = base.to_vec();
        args.extend(extra.iter().map(|value| (*value).to_owned()));
        if whitespace {
            args.push("--ignore-all-space".to_owned());
        }
        args.push("--".to_owned());
        args.extend(file_filter.iter().cloned());
        args
    };
    let names_args = with(&request.stat_args, &["--name-status", "-z", "-M"]);
    let count_args = with(&request.stat_args, &["--numstat", "-z", "-M"]);
    let mut entries = name_status(cwd, &borrowed(&names_args));
    let counts = numstat(cwd, &borrowed(&count_args));
    let mut files = file_stats(&entries, &counts);
    let metadata_only = input.metadata_only == Some(true);
    let mut diff = String::new();
    if !metadata_only {
        let patch_args = with(&request.diff_args, &["--no-color", "--no-ext-diff", "-M"]);
        diff = git_bytes(cwd, &borrowed(&patch_args))
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
    }
    if include_untracked {
        for (path, lines) in untracked_files(cwd) {
            if !file_filter.is_empty() && !file_filter.contains(&path) {
                continue;
            }
            if !metadata_only
                && diff.len() <= REVIEW_DIFF_MAX_BYTES
                && let Some(bytes) = git_output(
                    cwd,
                    &["diff", "--no-color", "--no-index", "--", "/dev/null", &path],
                )
                .ok()
                .map(|output| output.stdout)
            {
                diff.push_str(&String::from_utf8_lossy(&bytes));
            }
            files.push(json!({
                "path": path,
                "previousPath": null,
                "changeType": "new",
                "additions": lines,
                "deletions": 0,
            }));
            entries.push(("new".to_owned(), path, None));
        }
    }
    let (diff, truncated) = cap_diff(diff);
    let hash_input = if metadata_only {
        serde_json::to_string(&files).unwrap_or_default()
    } else {
        diff.clone()
    };
    let mut source = json!({
        "id": request.id,
        "kind": request.kind,
        "title": request.title,
        "baseRef": request.base_ref,
        "headRef": request.head_ref,
        "diff": diff,
        "diffHash": sha256_hex(hash_input.as_bytes()),
        "truncated": truncated,
        "files": files,
    });
    if let Value::Object(object) = &mut source {
        if let Some(subject) = request.commit_subject {
            object.insert("commitSubject".to_owned(), Value::from(subject));
        }
        if let Some(merge_base) = request.merge_base {
            object.insert("mergeBase".to_owned(), Value::from(merge_base));
        }
        if metadata_only {
            object.insert("patchesDeferred".to_owned(), Value::Bool(true));
        }
    }
    source
}

fn current_branch(cwd: &Path) -> Option<String> {
    git_bytes(cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
        .filter(|branch| !branch.is_empty())
}

// reason: one handler table or one linear sequence; splitting it scatters the order.
#[allow(clippy::too_many_lines)]
fn diff_preview(
    cwd: &Path,
    display_cwd: &str,
    input: &ReviewDiffPreviewInput,
) -> Result<Value, RpcFailure> {
    let generated_at = iso_now();
    if repository_root(cwd).is_none() {
        return Ok(json!({ "cwd": display_cwd, "generatedAt": generated_at, "sources": [] }));
    }
    if let Some(merge_base) = &input.merge_base
        && !is_review_merge_base(merge_base)
    {
        return Err(defect(
            "Invalid payload: mergeBase must be an object id or HEAD",
        ));
    }
    if let Some(base) = &input.base_ref {
        checked_ref("ReviewService.getDiffPreview", cwd, base)?;
    }
    let wanted = |kind: &str| {
        input
            .source_kind
            .as_deref()
            .is_none_or(|wanted| wanted == kind)
            && input
                .file
                .as_ref()
                .is_none_or(|file| file.source_kind == kind)
    };
    let has_head = git_bytes(cwd, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_some();
    let mut sources = Vec::new();
    if let Some(sha) = &input.commit_sha {
        let sha = t3_contracts::js::js_trim(sha);
        if !is_commit_sha(sha) {
            return Err(defect("Invalid payload: commitSha must be a commit id"));
        }
        let full = git_text(
            "ReviewService.getDiffPreview",
            cwd,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{sha}^{{commit}}"),
            ],
        )?;
        let full = full.trim().to_owned();
        let subject = git_text(
            "ReviewService.getDiffPreview",
            cwd,
            &["log", "-1", "--format=%s", &full, "--"],
        )?;
        let parent = format!("{full}^");
        let has_parent = git_bytes(cwd, &["rev-parse", "--verify", "--quiet", &parent]).is_some();
        let base = if has_parent {
            parent
        } else {
            "4b825dc642cb6eb9a060e54bf8d69288fbee4904".to_owned()
        };
        let range = vec![base, full.clone()];
        let mut diff_args = vec!["diff".to_owned()];
        diff_args.extend(range.clone());
        let mut stat_args = vec!["diff".to_owned()];
        stat_args.extend(range);
        let subject = t3_contracts::js::js_trim(&subject).to_owned();
        sources.push(build_source(
            cwd,
            DiffSourceRequest {
                kind: "commit",
                id: format!("commit:{full}"),
                title: if subject.is_empty() {
                    full.chars().take(12).collect()
                } else {
                    subject.clone()
                },
                base_ref: None,
                head_ref: None,
                merge_base: None,
                commit_subject: (!subject.is_empty()).then_some(subject),
                diff_args,
                stat_args,
            },
            input,
            false,
        ));
    } else {
        if wanted("working-tree") {
            let base = if has_head {
                "HEAD"
            } else {
                "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
            };
            let include_untracked = input.tracked_only != Some(true);
            sources.push(build_source(
                cwd,
                DiffSourceRequest {
                    kind: "working-tree",
                    id: "working-tree".to_owned(),
                    title: "Uncommitted changes".to_owned(),
                    base_ref: None,
                    head_ref: None,
                    merge_base: None,
                    commit_subject: None,
                    diff_args: vec!["diff".to_owned(), base.to_owned()],
                    stat_args: vec!["diff".to_owned(), base.to_owned()],
                },
                input,
                include_untracked,
            ));
        }
        if wanted("branch-range")
            && has_head
            && let Some(base) = review_base(cwd, input.base_ref.as_deref())
        {
            {
                checked_ref("ReviewService.getDiffPreview", cwd, &base)?;
                let merge_base = match &input.merge_base {
                    Some(merge_base) => merge_base.clone(),
                    None => git_text(
                        "ReviewService.getDiffPreview",
                        cwd,
                        &["merge-base", "--end-of-options", &base, "HEAD"],
                    )?
                    .trim()
                    .to_owned(),
                };
                let head = current_branch(cwd);
                sources.push(build_source(
                    cwd,
                    DiffSourceRequest {
                        kind: "branch-range",
                        id: format!("branch-range:{base}"),
                        title: format!("Changes since {base}"),
                        base_ref: Some(base.clone()),
                        head_ref: head,
                        merge_base: Some(merge_base.clone()),
                        commit_subject: None,
                        diff_args: vec!["diff".to_owned(), merge_base.clone(), "HEAD".to_owned()],
                        stat_args: vec!["diff".to_owned(), merge_base, "HEAD".to_owned()],
                    },
                    input,
                    false,
                ));
            }
        }
    }
    let mut result = json!({ "cwd": display_cwd, "generatedAt": generated_at, "sources": sources });
    if input.tracked_only == Some(true)
        && let Value::Object(object) = &mut result
    {
        object.insert("incomplete".to_owned(), Value::Bool(true));
        object.insert(
            "completionToken".to_owned(),
            Value::from(format!("untracked:{}", sha256_hex(display_cwd.as_bytes()))),
        );
    }
    let _ = &input.completion_token;
    Ok(result)
}

/// A file's contents at a revision, `""` when it does not exist there.
fn contents_at(cwd: &Path, revision: &str, path: &str) -> Result<String, RpcFailure> {
    let spec = format!("{revision}:{path}");
    let output = git_output_capped(cwd, &["cat-file", "blob", &spec], REVIEW_FILE_MAX_BYTES + 1)
        .map_err(|error| {
            git_error(
                "ReviewService.getDiffFileContents",
                &["cat-file"],
                cwd,
                &error.to_string(),
            )
        })?;
    if !output.status.success() {
        return Ok(String::new());
    }
    if output.stdout.len() > REVIEW_FILE_MAX_BYTES {
        return Err(git_error(
            "ReviewService.getDiffFileContents",
            &["cat-file"],
            cwd,
            "The file is too large to expand.",
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The working-tree contents of `path`, refusing symlinks that leave the repository.
fn working_contents(root: &Path, path: &str) -> Result<String, RpcFailure> {
    let target = root.join(path);
    let Ok(real) = std::fs::canonicalize(&target) else {
        return Ok(String::new());
    };
    let real_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if !crate::fs_ops::is_within_root_inclusive(&real_root, &real) {
        return Err(git_error(
            "ReviewService.getDiffFileContents",
            &["show"],
            root,
            "The file resolves outside the repository.",
        ));
    }
    let mut bytes = Vec::new();
    if let Ok(file) = std::fs::File::open(&real) {
        let _ = file
            .take(u64::try_from(REVIEW_FILE_MAX_BYTES + 1).unwrap_or(u64::MAX))
            .read_to_end(&mut bytes);
    }
    if bytes.len() > REVIEW_FILE_MAX_BYTES {
        return Err(git_error(
            "ReviewService.getDiffFileContents",
            &["show"],
            root,
            "The file is too large to expand.",
        ));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn diff_file_contents(
    cwd: &Path,
    input: &ReviewDiffFileContentsInput,
) -> Result<Value, RpcFailure> {
    let Some(root) = repository_root(cwd) else {
        return Err(tagged_fail(
            "VcsUnsupportedOperationError",
            json!({
                "operation": "ReviewService.getDiffFileContents",
                "kind": "unknown",
                "detail": "Unchanged diff expansion currently requires a Git repository.",
            }),
        ));
    };
    let (Some(old_path), Some(new_path)) = (
        checked_relative_path(&input.old_path),
        checked_relative_path(&input.new_path),
    ) else {
        return Err(git_error(
            "ReviewService.getDiffFileContents",
            &["show"],
            cwd,
            "File paths must stay inside the repository.",
        ));
    };
    for reference in [&input.base_ref, &input.head_ref].into_iter().flatten() {
        if !is_commit_sha(reference) {
            checked_ref("ReviewService.getDiffFileContents", cwd, reference)?;
        }
    }
    let is_new = input.change_type == "new";
    let is_deleted = input.change_type == "deleted";
    let (old, new) = match input.source_kind.as_str() {
        "working-tree" => (
            if is_new {
                String::new()
            } else {
                contents_at(&root, "HEAD", old_path)?
            },
            if is_deleted {
                String::new()
            } else {
                working_contents(&root, new_path)?
            },
        ),
        "branch-range" => {
            let base = input
                .base_ref
                .clone()
                .ok_or_else(|| defect("Invalid payload: a branch-range read needs baseRef"))?;
            let head = input.head_ref.clone().unwrap_or_else(|| "HEAD".to_owned());
            let merge_base = git_text(
                "ReviewService.getDiffFileContents",
                &root,
                &["merge-base", "--end-of-options", &base, &head],
            )?;
            (
                if is_new {
                    String::new()
                } else {
                    contents_at(&root, merge_base.trim(), old_path)?
                },
                if is_deleted {
                    String::new()
                } else {
                    contents_at(&root, &head, new_path)?
                },
            )
        }
        "commit" => {
            let head = input
                .head_ref
                .clone()
                .ok_or_else(|| defect("Invalid payload: a commit read needs headRef"))?;
            (
                if is_new {
                    String::new()
                } else {
                    contents_at(&root, &format!("{head}^"), old_path)?
                },
                if is_deleted {
                    String::new()
                } else {
                    contents_at(&root, &head, new_path)?
                },
            )
        }
        other => {
            return Err(defect(format!(
                "Invalid payload: unknown sourceKind {other}"
            )));
        }
    };
    Ok(json!({ "oldContents": old, "newContents": new }))
}

fn register_review(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let commits_ctx = Arc::clone(ctx);
    let preview_ctx = Arc::clone(ctx);
    let contents_ctx = Arc::clone(ctx);
    router
        .typed_unary(
            "review.getBranchCommits",
            move |_context, input: ReviewBranchCommitsInput| {
                let ctx = Arc::clone(&commits_ctx);
                async move {
                    let cwd = assert_review_cwd(
                        &ctx,
                        "ReviewService.getBranchCommits",
                        "commit list",
                        &input.cwd,
                    )
                    .await?;
                    if let Some(base) = &input.base_ref {
                        checked_ref("ReviewService.getBranchCommits", &cwd, base)?;
                    }
                    blocking(move || branch_commits(&cwd, input.base_ref.as_deref())).await?
                }
            },
        )
        .typed_unary(
            "review.getDiffPreview",
            move |_context, input: ReviewDiffPreviewInput| {
                let ctx = Arc::clone(&preview_ctx);
                async move {
                    let cwd = assert_review_cwd(
                        &ctx,
                        "ReviewService.getDiffPreview",
                        "diff preview",
                        &input.cwd,
                    )
                    .await?;
                    let display = input.cwd.clone();
                    blocking(move || diff_preview(&cwd, &display, &input)).await?
                }
            },
        )
        .typed_unary(
            "review.getDiffFileContents",
            move |_context, input: ReviewDiffFileContentsInput| {
                let ctx = Arc::clone(&contents_ctx);
                async move {
                    let cwd = assert_review_cwd(
                        &ctx,
                        "ReviewService.getDiffFileContents",
                        "diff file contents",
                        &input.cwd,
                    )
                    .await?;
                    blocking(move || diff_file_contents(&cwd, &input)).await?
                }
            },
        )
}

// ── git.* ────────────────────────────────────────────────────────────

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PullRequestRefInput {
    cwd: String,
    reference: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PreparePullRequestThreadInput {
    cwd: String,
    reference: String,
    mode: String,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: the thread binds to the prepared worktree through orchestration, not here.
    thread_id: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunStackedActionInput {
    action_id: String,
    cwd: String,
    action: String,
    #[serde(default)]
    commit_message: Option<String>,
    #[serde(default)]
    feature_branch: Option<bool>,
    #[serde(default)]
    expected_branch: Option<String>,
    #[serde(default)]
    file_paths: Option<Vec<String>>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: thread and project only scope the TS toast routing, which clients derive themselves.
    thread_id: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: see `thread_id`.
    project_id: Option<String>,
}

fn git_manager_error(operation: &str, cwd: &str, detail: &str) -> RpcFailure {
    tagged_fail(
        "GitManagerError",
        json!({ "operation": operation, "cwd": cwd, "detail": detail }),
    )
}

/// The pull request number a reference names: `123`, `#123` or a `/pull/123` URL.
fn pull_request_number(reference: &str) -> Option<u64> {
    let trimmed = t3_contracts::js::js_trim(reference);
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if let Ok(number) = digits.parse::<u64>() {
        return (number > 0).then_some(number);
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return None;
    }
    let segments: Vec<&str> = parsed.path_segments()?.collect();
    segments
        .windows(2)
        .find(|pair| pair[0] == "pull" || pair[0] == "pulls" || pair[0] == "merge_requests")
        .and_then(|pair| pair[1].parse::<u64>().ok())
        .filter(|number| *number > 0)
}

fn resolve_pull_request(cwd: &Path, display: &str, reference: &str) -> Result<Value, RpcFailure> {
    let number = pull_request_number(reference).ok_or_else(|| {
        git_manager_error(
            "GitManager.resolvePullRequest",
            display,
            "Enter a pull request number or URL.",
        )
    })?;
    let gh = executable_on_path("gh").ok_or_else(|| {
        git_manager_error(
            "GitManager.resolvePullRequest",
            display,
            "The GitHub CLI (gh) is required to look up pull requests on this environment.",
        )
    })?;
    let output = gh_output(
        &gh,
        cwd,
        &[
            "pr",
            "view",
            &number.to_string(),
            "--json",
            "number,title,url,baseRefName,headRefName,state",
        ],
    )
    .map_err(|error| {
        git_manager_error("GitManager.resolvePullRequest", display, &error.to_string())
    })?;
    if !output.status.success() {
        return Err(git_manager_error(
            "GitManager.resolvePullRequest",
            display,
            &format!("Pull request #{number} could not be found."),
        ));
    }
    let view: Value = serde_json::from_slice(&output.stdout).map_err(|error| {
        git_manager_error("GitManager.resolvePullRequest", display, &error.to_string())
    })?;
    let text = |key: &str| {
        view.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    Ok(json!({
        "number": view.get("number").and_then(Value::as_u64).unwrap_or(number),
        "title": text("title"),
        "url": text("url"),
        "baseBranch": text("baseRefName"),
        "headBranch": text("headRefName"),
        "state": text("state").to_ascii_lowercase(),
    }))
}

fn prepare_pull_request_thread(
    cwd: &Path,
    display: &str,
    reference: &str,
    mode: &str,
    worktrees_root: &Path,
) -> Result<Value, RpcFailure> {
    if mode != "local" && mode != "worktree" {
        return Err(defect("Invalid payload: mode must be local or worktree"));
    }
    let pull_request = resolve_pull_request(cwd, display, reference)?;
    let number = pull_request
        .get("number")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let head = pull_request
        .get("headBranch")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    checked_ref("GitManager.preparePullRequestThread", cwd, &head)?;
    let local_branch = head.clone();
    let fetch_spec = format!("pull/{number}/head:{local_branch}");
    let fetched = git_text(
        "GitManager.preparePullRequestThread",
        cwd,
        &["fetch", "--no-tags", "origin", &fetch_spec],
    );
    if let Err(failure) = fetched {
        return Err(match failure {
            RpcFailure::Fail(cause) => tagged_fail(
                "GitPullRequestMaterializationError",
                json!({
                    "cwd": display,
                    "pullRequestNumber": number,
                    "headRepository": null,
                    "headBranch": head,
                    "localBranch": local_branch,
                    "cause": cause,
                }),
            ),
            other @ RpcFailure::Die(_) => other,
        });
    }
    let worktree_path = if mode == "local" {
        git_text(
            "GitManager.preparePullRequestThread",
            cwd,
            &["switch", "--end-of-options", &local_branch],
        )?;
        Value::Null
    } else {
        let repository =
            repository_root(cwd).map_or_else(|| "repository".to_owned(), |root| folder_name(&root));
        let target = worktrees_root.join(format!("{repository}-pr-{number}"));
        let target_text = target.display().to_string();
        if !target.exists() {
            git_text(
                "GitManager.preparePullRequestThread",
                cwd,
                &["worktree", "add", "--", &target_text, &local_branch],
            )?;
        }
        Value::from(target_text)
    };
    Ok(json!({
        "pullRequest": pull_request,
        "branch": local_branch,
        "worktreePath": worktree_path,
        "isOnPullRequestHead": true,
    }))
}

fn action_phases(action: &str, feature_branch: bool) -> Option<Vec<&'static str>> {
    let mut phases = Vec::new();
    if feature_branch {
        phases.push("branch");
    }
    match action {
        "commit" => phases.push("commit"),
        "push" => phases.push("push"),
        "create_pr" => phases.push("pr"),
        "commit_push" => phases.extend(["commit", "push"]),
        "commit_push_pr" => phases.extend(["commit", "push", "pr"]),
        _ => return None,
    }
    Some(phases)
}

fn branch_slug(message: &str) -> String {
    let mut slug = String::new();
    for ch in message.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        "changes".to_owned()
    } else {
        slug
    }
}

/// Runs one stacked git action, calling `emit` with each progress event.
// reason: the action is one linear sequence of git steps; splitting it hides the order.
#[allow(clippy::too_many_lines)]
fn run_stacked_action(
    input: &RunStackedActionInput,
    cwd: &Path,
    emit: &dyn Fn(Value),
) -> Result<Value, (Option<&'static str>, String, Option<String>)> {
    let feature_branch = input.feature_branch == Some(true);
    let phases = action_phases(&input.action, feature_branch)
        .ok_or_else(|| (None, format!("Unknown action {}.", input.action), None))?;
    let base = |kind: &str| json!({ "actionId": input.action_id, "cwd": input.cwd, "action": input.action, "kind": kind });
    let with = |mut event: Value, extra: Value| {
        if let (Value::Object(object), Value::Object(extra)) = (&mut event, extra) {
            object.extend(extra);
        }
        event
    };
    emit(with(base("action_started"), json!({ "phases": phases })));
    let failed = |phase: Option<&'static str>, message: String| (phase, message, None);
    if repository_root(cwd).is_none() {
        return Err(failed(
            None,
            "This folder is not a Git repository.".to_owned(),
        ));
    }
    let mut branch = current_branch(cwd);
    if let Some(expected) = &input.expected_branch
        && branch.as_deref() != Some(expected.as_str())
    {
        return Err(failed(
            None,
            format!(
                "The checkout moved to {} after you confirmed {expected}.",
                branch.as_deref().unwrap_or("a detached HEAD")
            ),
        ));
    }
    let message = input
        .commit_message
        .as_deref()
        .map(t3_contracts::js::js_trim)
        .filter(|message| !message.is_empty())
        .map(str::to_owned);
    let mut result = json!({
        "action": input.action,
        "branch": { "status": "skipped_not_requested" },
        "commit": { "status": "skipped_not_requested" },
        "push": { "status": "skipped_not_requested" },
        "pr": { "status": "skipped_not_requested" },
    });
    let git = |phase: &'static str, args: &[&str]| {
        git_text("GitManager.runStackedAction", cwd, args).map_err(|failure| match failure {
            RpcFailure::Fail(cause) | RpcFailure::Die(cause) => (
                Some(phase),
                cause.get("detail").and_then(Value::as_str).map_or_else(
                    || format!("git {} failed.", args.first().copied().unwrap_or_default()),
                    str::to_owned,
                ),
                None,
            ),
        })
    };
    if feature_branch {
        emit(with(
            base("phase_started"),
            json!({ "phase": "branch", "label": "Creating branch" }),
        ));
        let name = format!(
            "t3/{}",
            branch_slug(message.as_deref().unwrap_or("changes"))
        );
        checked_ref("GitManager.runStackedAction", cwd, &name).map_err(|_| {
            failed(
                Some("branch"),
                format!("{name} is not a valid branch name."),
            )
        })?;
        git("branch", &["switch", "-c", &name])?;
        result["branch"] = json!({ "status": "created", "name": name });
        branch = Some(name);
    }
    if phases.contains(&"commit") {
        emit(with(
            base("phase_started"),
            json!({ "phase": "commit", "label": "Committing" }),
        ));
        let Some(message) = message.clone() else {
            return Err(failed(
                Some("commit"),
                "Enter a commit message to commit.".to_owned(),
            ));
        };
        match &input.file_paths {
            Some(paths) => {
                let mut args = vec!["add", "--"];
                for path in paths {
                    let Some(path) = checked_relative_path(path) else {
                        return Err(failed(
                            Some("commit"),
                            format!("{path} is outside the repository."),
                        ));
                    };
                    args.push(path);
                }
                git("commit", &args)?;
            }
            None => {
                git("commit", &["add", "--all"])?;
            }
        }
        let staged = git_output(cwd, &["diff", "--cached", "--quiet"])
            .is_ok_and(|output| !output.status.success());
        if staged {
            let mut args = vec!["commit", "--message", message.as_str()];
            if let Some(paths) = &input.file_paths {
                args.push("--");
                args.extend(paths.iter().map(String::as_str));
            }
            git("commit", &args)?;
            let sha = git("commit", &["rev-parse", "HEAD"])?.trim().to_owned();
            let subject = message.lines().next().unwrap_or_default().trim().to_owned();
            result["commit"] = json!({ "status": "created", "commitSha": sha, "subject": subject });
        } else {
            result["commit"] = json!({ "status": "skipped_no_changes" });
        }
    }
    if phases.contains(&"push") {
        emit(with(
            base("phase_started"),
            json!({ "phase": "push", "label": "Pushing" }),
        ));
        let Some(name) = branch.clone() else {
            return Err(failed(
                Some("push"),
                "Check out a branch before pushing.".to_owned(),
            ));
        };
        let has_upstream = git_bytes(
            cwd,
            &[
                "rev-parse",
                "--abbrev-ref",
                "--symbolic-full-name",
                "@{upstream}",
            ],
        )
        .is_some();
        let ahead = has_upstream
            && git_bytes(cwd, &["rev-list", "--count", "@{upstream}..HEAD"])
                .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
                .is_some_and(|count| count == "0");
        if ahead {
            result["push"] = json!({ "status": "skipped_up_to_date", "branch": name });
        } else {
            if has_upstream {
                git("push", &["push"])?;
            } else {
                git(
                    "push",
                    &[
                        "push",
                        "--set-upstream",
                        "origin",
                        "--end-of-options",
                        &name,
                    ],
                )?;
            }
            result["push"] = json!({
                "status": "pushed",
                "branch": name,
                "upstreamBranch": format!("origin/{name}"),
                "setUpstream": !has_upstream,
            });
        }
    }
    if phases.contains(&"pr") {
        emit(with(
            base("phase_started"),
            json!({ "phase": "pr", "label": "Opening pull request" }),
        ));
        let gh = executable_on_path("gh").ok_or_else(|| {
            failed(
                Some("pr"),
                "The GitHub CLI (gh) is required to open pull requests.".to_owned(),
            )
        })?;
        let output = gh_output(&gh, cwd, &["pr", "create", "--fill"])
            .map_err(|error| failed(Some("pr"), error.to_string()))?;
        if !output.status.success() {
            return Err(failed(
                Some("pr"),
                "GitHub refused to open the pull request.".to_owned(),
            ));
        }
        let url = String::from_utf8_lossy(&output.stdout)
            .lines()
            .rev()
            .find(|line| line.starts_with("https://"))
            .unwrap_or_default()
            .to_owned();
        let mut pr = json!({ "status": "created", "url": url });
        if let Some(number) = pull_request_number(&url) {
            pr["number"] = json!(number);
        }
        result["pr"] = pr;
    }
    let toast = match (
        result["pr"]["url"].as_str(),
        result["commit"]["commitSha"].as_str(),
    ) {
        (Some(url), _) if !url.is_empty() => json!({
            "title": "Pull request opened",
            "cta": { "kind": "open_pr", "label": "View pull request", "url": url },
        }),
        (_, Some(sha)) => json!({
            "title": format!("Committed {}", sha.chars().take(7).collect::<String>()),
            "cta": { "kind": "none" },
        }),
        _ if result["push"]["status"] == "pushed" => {
            json!({ "title": "Pushed", "cta": { "kind": "none" } })
        }
        _ => json!({ "title": "Nothing to do", "cta": { "kind": "none" } }),
    };
    result["toast"] = toast;
    Ok(result)
}

fn run_stacked_action_stream(
    input: RunStackedActionInput,
    cwd: PathBuf,
) -> impl Stream<Item = Result<Value, RpcFailure>> + Send {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel::<Value>();
    tokio::task::spawn_blocking(move || {
        let emit = |event: Value| {
            let _ = sender.send(event);
        };
        let base = json!({ "actionId": input.action_id, "cwd": input.cwd, "action": input.action });
        let finished = match run_stacked_action(&input, &cwd, &emit) {
            Ok(result) => json!({ "kind": "action_finished", "result": result }),
            Err((phase, message, created_branch)) => {
                let mut failed =
                    json!({ "kind": "action_failed", "phase": phase, "message": message });
                if let Some(branch) = created_branch {
                    failed["createdBranch"] = Value::from(branch);
                }
                failed
            }
        };
        let mut event = base;
        if let (Value::Object(object), Value::Object(extra)) = (&mut event, finished) {
            object.extend(extra);
        }
        let _ = sender.send(event);
    });
    futures_util::stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|event| (Ok(event), receiver))
    })
}

fn register_git(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let resolve_ctx = Arc::clone(ctx);
    let prepare_ctx = Arc::clone(ctx);
    let action_ctx = Arc::clone(ctx);
    router
        .typed_unary(
            "git.resolvePullRequest",
            move |_context, input: PullRequestRefInput| {
                let ctx = Arc::clone(&resolve_ctx);
                async move {
                    let cwd = assert_workspace_cwd(
                        &ctx,
                        "GitManager.resolvePullRequest",
                        "pull request",
                        &input.cwd,
                        git_manager_error,
                    )
                    .await?;
                    let display = input.cwd.clone();
                    let pull_request =
                        blocking(move || resolve_pull_request(&cwd, &display, &input.reference))
                            .await??;
                    Ok::<_, RpcFailure>(json!({ "pullRequest": pull_request }))
                }
            },
        )
        .typed_unary(
            "git.preparePullRequestThread",
            move |_context, input: PreparePullRequestThreadInput| {
                let ctx = Arc::clone(&prepare_ctx);
                async move {
                    let cwd = assert_workspace_cwd(
                        &ctx,
                        "GitManager.preparePullRequestThread",
                        "pull request",
                        &input.cwd,
                        git_manager_error,
                    )
                    .await?;
                    let worktrees = crate::handlers_vcs::managed_worktrees_root(&ctx);
                    let display = input.cwd.clone();
                    blocking(move || {
                        prepare_pull_request_thread(
                            &cwd,
                            &display,
                            &input.reference,
                            &input.mode,
                            &worktrees,
                        )
                    })
                    .await?
                }
            },
        )
        .typed_stream(
            "git.runStackedAction",
            move |_context, input: RunStackedActionInput| {
                let ctx = Arc::clone(&action_ctx);
                futures_util::stream::once(async move {
                    assert_workspace_cwd(
                        &ctx,
                        "GitManager.runStackedAction",
                        "git action",
                        &input.cwd,
                        git_manager_error,
                    )
                    .await
                    .map(|cwd| (input, cwd))
                })
                .flat_map(|checked| match checked {
                    Ok((input, cwd)) => run_stacked_action_stream(input, cwd).boxed(),
                    Err(failure) => futures_util::stream::once(async move { Err(failure) }).boxed(),
                })
            },
        )
}

// ── threadHandoff.* / mcpApps.* / mcpGateway sign-in ─────────────────

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadIdInput {
    thread_id: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
// reason: the field names are the TS wire keys.
#[allow(clippy::struct_field_names)]
struct HandoffStartInput {
    thread_id: String,
    environment_id: String,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: the destination project is chosen on the linked environment.
    project_id: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: see `project_id`.
    turn_item_id: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandoffCancelInput {
    thread_id: String,
    #[serde(default)]
    turn_item_id: Option<String>,
}

fn handoff_error(reason: &str, message: &str) -> RpcFailure {
    tagged_fail(
        "ThreadHandoffError",
        json!({ "reason": reason, "message": message }),
    )
}

async fn require_handoff_thread(
    ctx: &ServerContext,
    thread_id: &str,
) -> Result<crate::handlers_subscriptions::ThreadRow, RpcFailure> {
    read_thread(ctx, thread_id)
        .await?
        .ok_or_else(|| handoff_error("not_found", "The thread was not found."))
}

async fn peer_links(
    ctx: &ServerContext,
) -> Result<Vec<(String, String, String, String, Option<String>)>, RpcFailure> {
    ctx.pool
        .read(|conn| {
            let mut statement = conn.prepare(
                "SELECT environment_id, label, access, expires_at, last_error \
                 FROM peer_environment_links ORDER BY label",
            )?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
        .map_err(|error| handoff_error("failed", &error.to_string()))
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpAppTargetInput {
    thread_id: String,
    item_id: String,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: validated by serde; app requests cannot run without a provider MCP session.
    name: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: see `name`.
    uri: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: see `name`.
    arguments: Option<Map<String, Value>>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct McpAppUpdateModelContextInput {
    thread_id: String,
    item_id: String,
    conversation_thread_id: String,
    #[serde(default)]
    content: Option<Vec<Value>>,
    #[serde(default)]
    structured_content: Option<Map<String, Value>>,
}

fn mcp_app_error(thread_id: &str, reason: &str) -> RpcFailure {
    tagged_fail(
        "McpAppRequestError",
        json!({ "threadId": thread_id, "reason": reason }),
    )
}

fn claude_tool_part(name: &str) -> String {
    name.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

/// `mcpAppFromToolItem`: the `t3McpApp` reference a dynamic tool item's output carries.
fn mcp_app_reference(payload: &Value) -> Option<(String, String)> {
    let tool_name = payload.get("toolName").and_then(Value::as_str)?;
    let output = payload.get("output")?;
    let app = output.get("t3McpApp").or_else(|| {
        output
            .get("structuredContent")
            .and_then(|content| content.get("t3McpApp"))
    })?;
    let server = app.get("server").and_then(Value::as_str)?.to_owned();
    let tool = app.get("tool").and_then(Value::as_str)?.to_owned();
    let claude = format!(
        "mcp__{}__{}",
        claude_tool_part(&server),
        claude_tool_part(&tool)
    );
    (tool_name == format!("{server}.{tool}") || tool_name == claude).then_some((server, tool))
}

/// The app reference and provider thread of an MCP app tool item in `thread_id`.
async fn resolve_mcp_app(
    ctx: &ServerContext,
    thread_id: &str,
    item_id: &str,
) -> Result<((String, String), String), RpcFailure> {
    let (thread, item) = (thread_id.to_owned(), item_id.to_owned());
    let row = ctx
        .pool
        .read(move |conn| {
            let row = conn.query_row(
                "SELECT type, provider_thread_id, payload_json FROM orchestration_v2_projection_turn_items \
                 WHERE turn_item_id = ?1 AND thread_id = ?2",
                [&item, &thread],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, String>(2)?)),
            );
            match row {
                Ok(row) => Ok(Some(row)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(other) => Err(t3_sqlite::error::SqliteError::Sqlite(other)),
            }
        })
        .await
        .map_err(|_| mcp_app_error(thread_id, "request-failed"))?;
    let Some((kind, provider_thread, payload)) = row else {
        return Err(mcp_app_error(thread_id, "not-an-app"));
    };
    let payload: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
    let app = (kind == "dynamic_tool")
        .then(|| mcp_app_reference(&payload))
        .flatten();
    match (app, provider_thread) {
        (Some(app), Some(provider_thread)) => Ok((app, provider_thread)),
        _ => Err(mcp_app_error(thread_id, "not-an-app")),
    }
}

/// Answers an app request that needs the provider's live MCP session.
async fn mcp_app_session_request(
    ctx: &ServerContext,
    input: &McpAppTargetInput,
) -> Result<Value, RpcFailure> {
    let (_, provider_thread) = resolve_mcp_app(ctx, &input.thread_id, &input.item_id).await?;
    let thread_id = input.thread_id.clone();
    let session = ctx
        .pool
        .read(move |conn| {
            let row = conn.query_row(
                "SELECT s.status FROM orchestration_v2_projection_provider_threads t \
                 JOIN orchestration_v2_projection_provider_sessions s \
                 ON s.provider_session_id = json_extract(t.payload_json, '$.providerSessionId') \
                 WHERE t.provider_thread_id = ?1",
                [&provider_thread],
                |row| row.get::<_, String>(0),
            );
            match row {
                Ok(status) => Ok(Some(status)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(other) => Err(t3_sqlite::error::SqliteError::Sqlite(other)),
            }
        })
        .await
        .unwrap_or(None);
    match session.as_deref() {
        None | Some("stopped" | "error") => Err(mcp_app_error(&thread_id, "session-stopped")),
        // The Rust provider drivers expose no MCP app channel to call through.
        Some(_) => Err(mcp_app_error(&thread_id, "provider-unsupported")),
    }
}

/// Whether `thread_id` is `ancestor` or a fork below it.
async fn descends_from(
    ctx: &ServerContext,
    thread_id: &str,
    ancestor: &str,
) -> Result<bool, RpcFailure> {
    let mut current = Some(thread_id.to_owned());
    let mut seen = BTreeSet::new();
    while let Some(id) = current {
        if id == ancestor {
            return Ok(true);
        }
        if !seen.insert(id.clone()) {
            break;
        }
        current = read_thread(ctx, &id).await?.and_then(|row| {
            let lineage = row.payload.get("lineage")?;
            (lineage.get("relationshipToParent").and_then(Value::as_str) == Some("fork"))
                .then(|| {
                    lineage
                        .get("parentThreadId")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .flatten()
        });
    }
    Ok(false)
}

async fn update_model_context(
    ctx: &ServerContext,
    input: McpAppUpdateModelContextInput,
) -> Result<Value, RpcFailure> {
    let ((server, tool), _) = resolve_mcp_app(ctx, &input.thread_id, &input.item_id).await?;
    if !descends_from(ctx, &input.conversation_thread_id, &input.thread_id).await? {
        return Err(mcp_app_error(&input.thread_id, "not-an-app"));
    }
    let mut texts = Vec::new();
    for block in input.content.unwrap_or_default() {
        match (
            block.get("type").and_then(Value::as_str),
            block.get("text").and_then(Value::as_str),
        ) {
            (Some("text"), Some(text)) => texts.push(text.to_owned()),
            _ => return Err(mcp_app_error(&input.thread_id, "unsupported-content")),
        }
    }
    if let Some(structured) = input.structured_content {
        texts.push(Value::Object(structured).to_string());
    }
    let text = texts.join("\n");
    if text.len() > MCP_APP_MODEL_CONTEXT_MAX_BYTES {
        return Err(mcp_app_error(&input.thread_id, "request-failed"));
    }
    let (conversation, item, updated_at) = (input.conversation_thread_id, input.item_id, iso_now());
    let thread_id = input.thread_id;
    ctx.pool
        .write(move |conn| {
            if text.is_empty() {
                conn.execute(
                    "DELETE FROM mcp_app_model_context WHERE thread_id = ?1 AND item_id = ?2",
                    rusqlite::params![conversation, item],
                )?;
            } else {
                conn.execute(
                    "INSERT INTO mcp_app_model_context (thread_id, item_id, server, tool, text, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (thread_id, item_id) DO UPDATE SET \
                     server = excluded.server, tool = excluded.tool, text = excluded.text, \
                     updated_at = excluded.updated_at",
                    rusqlite::params![conversation, item, server, tool, text, updated_at],
                )?;
            }
            Ok(())
        })
        .await
        .map_err(|_| mcp_app_error(&thread_id, "request-failed"))?;
    Ok(Value::Null)
}

#[derive(Debug, serde::Deserialize)]
struct McpGatewayServerInput {
    server: String,
    #[serde(default, rename = "callbackUrl")]
    callback_url: Option<String>,
}

fn mcp_sign_in_error(server: &str, detail: &str) -> RpcFailure {
    tagged_fail(
        "ProviderMcpSignInError",
        json!({ "server": server, "detail": detail }),
    )
}

fn mcp_token_path(ctx: &ServerContext, server: &str) -> Option<PathBuf> {
    let safe = !server.is_empty()
        && server.len() <= 256
        && server
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    safe.then(|| {
        ctx.paths
            .state_dir
            .join("secrets")
            .join("mcp-oauth")
            .join(format!("{server}.json"))
    })
}

/// The saved `mcpServers` entry for `server`, refusing unknown names.
async fn gateway_server(
    ctx: &Arc<ServerContext>,
    server: &str,
) -> Result<Map<String, Value>, RpcFailure> {
    let settings = settings(ctx).await?;
    settings
        .get("mcpServers")
        .and_then(|servers| servers.get(server))
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| {
            mcp_sign_in_error(server, &format!("No MCP server named {server} is saved."))
        })
}

async fn gateway_sign_in(
    ctx: &Arc<ServerContext>,
    input: &McpGatewayServerInput,
    completing: bool,
) -> Result<Value, RpcFailure> {
    let server = non_blank(&input.server, "server")?;
    let config = gateway_server(ctx, &server).await?;
    let transport = config
        .get("transport")
        .and_then(|transport| transport.get("type"))
        .and_then(Value::as_str);
    if transport != Some("http") {
        return Err(mcp_sign_in_error(
            &server,
            &format!("{server} runs as a local command and has no sign-in."),
        ));
    }
    if completing {
        let callback = input.callback_url.as_deref().unwrap_or_default();
        url::Url::parse(callback).map_err(|_| {
            mcp_sign_in_error(&server, "The sign-in callback address is not a URL.")
        })?;
        return Err(mcp_sign_in_error(
            &server,
            &format!("No sign-in to {server} is waiting. Start it again."),
        ));
    }
    Err(mcp_sign_in_error(
        &server,
        &format!("{server} needs an OAuth sign-in, which this environment cannot start yet."),
    ))
}

// reason: one handler table or one linear sequence; splitting it scatters the order.
#[allow(clippy::too_many_lines)]
fn register_handoff_and_apps(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let options_ctx = Arc::clone(ctx);
    let start_ctx = Arc::clone(ctx);
    let adopt_ctx = Arc::clone(ctx);
    let cancel_ctx = Arc::clone(ctx);
    let info_ctx = Arc::clone(ctx);
    let call_ctx = Arc::clone(ctx);
    let read_ctx = Arc::clone(ctx);
    let context_ctx = Arc::clone(ctx);
    let sign_in_ctx = Arc::clone(ctx);
    let complete_ctx = Arc::clone(ctx);
    let sign_out_ctx = Arc::clone(ctx);
    router
        .typed_unary("threadHandoff.options", move |_context, input: ThreadIdInput| {
            let ctx = Arc::clone(&options_ctx);
            async move {
                require_handoff_thread(&ctx, &input.thread_id).await?;
                let now = iso_now();
                let options: Vec<Value> = peer_links(&ctx)
                    .await?
                    .into_iter()
                    .map(|(environment_id, label, access, expires_at, last_error)| {
                        let reason = if expires_at <= now {
                            "The link expired."
                        } else if last_error.is_some() {
                            "Not answering right now."
                        } else if access == "read-only" {
                            "This link is read-only, so nothing can be moved over it."
                        } else {
                            "This environment cannot move threads over a link yet."
                        };
                        json!({ "environmentId": environment_id, "label": label, "projectId": null, "reason": reason })
                    })
                    .collect();
                Ok::<_, RpcFailure>(json!({ "options": options }))
            }
        })
        .typed_unary("threadHandoff.start", move |_context, input: HandoffStartInput| {
            let ctx = Arc::clone(&start_ctx);
            async move {
                let thread = require_handoff_thread(&ctx, &input.thread_id).await?;
                if thread.archived {
                    return Err::<Value, _>(handoff_error("refused", "Unarchive the thread to move it."));
                }
                let link = peer_links(&ctx)
                    .await?
                    .into_iter()
                    .find(|(environment, ..)| *environment == input.environment_id);
                match link {
                    None => Err(handoff_error("refused", "That environment is not linked.")),
                    Some((_, _, access, ..)) if access == "read-only" => Err(handoff_error(
                        "refused",
                        "This link is read-only, so nothing can be moved over it.",
                    )),
                    Some(_) => Err(handoff_error(
                        "failed",
                        "This environment cannot upload a thread to a linked environment yet.",
                    )),
                }
            }
        })
        .typed_unary("threadHandoff.adopt", move |_context, input: ThreadIdInput| {
            let ctx = Arc::clone(&adopt_ctx);
            async move {
                let thread = require_handoff_thread(&ctx, &input.thread_id).await?;
                let incoming = thread.payload.get("handoff").and_then(|handoff| handoff.get("status")).and_then(Value::as_str);
                if incoming != Some("arrived") {
                    return Err::<Value, _>(handoff_error("refused", "This thread is not waiting to be adopted."));
                }
                Err(handoff_error("failed", "This environment cannot adopt moved threads yet."))
            }
        })
        .typed_unary("threadHandoff.cancel", move |_context, input: HandoffCancelInput| {
            let ctx = Arc::clone(&cancel_ctx);
            async move {
                let thread = require_handoff_thread(&ctx, &input.thread_id).await?;
                if let Some(item) = input.turn_item_id {
                    let thread_id = input.thread_id.clone();
                    let found = ctx
                        .pool
                        .read(move |conn| {
                            Ok(conn
                                .query_row(
                                    "SELECT 1 FROM orchestration_v2_projection_turn_items \
                                     WHERE turn_item_id = ?1 AND thread_id = ?2",
                                    [&item, &thread_id],
                                    |_| Ok(()),
                                )
                                .is_ok())
                        })
                        .await
                        .map_err(|error| handoff_error("failed", &error.to_string()))?;
                    if !found {
                        return Err(handoff_error("not_found", "The move request was not found."));
                    }
                }
                // Nothing waits on a move this environment never starts, so cancelling is settled.
                let _ = thread;
                Ok::<_, RpcFailure>(json!({}))
            }
        })
        .typed_unary("mcpApps.toolInfo", move |_context, input: McpAppTargetInput| {
            let ctx = Arc::clone(&info_ctx);
            async move { mcp_app_session_request(&ctx, &input).await }
        })
        .typed_unary("mcpApps.callTool", move |_context, input: McpAppTargetInput| {
            let ctx = Arc::clone(&call_ctx);
            async move { mcp_app_session_request(&ctx, &input).await }
        })
        .typed_unary("mcpApps.readResource", move |_context, input: McpAppTargetInput| {
            let ctx = Arc::clone(&read_ctx);
            async move { mcp_app_session_request(&ctx, &input).await }
        })
        .typed_unary(
            "mcpApps.updateModelContext",
            move |_context, input: McpAppUpdateModelContextInput| {
                let ctx = Arc::clone(&context_ctx);
                async move { update_model_context(&ctx, input).await }
            },
        )
        .typed_unary("mcpGateway.signIn.start", move |_context, input: McpGatewayServerInput| {
            let ctx = Arc::clone(&sign_in_ctx);
            async move { gateway_sign_in(&ctx, &input, false).await }
        })
        .typed_unary("mcpGateway.signIn.complete", move |_context, input: McpGatewayServerInput| {
            let ctx = Arc::clone(&complete_ctx);
            async move { gateway_sign_in(&ctx, &input, true).await }
        })
        .typed_unary("mcpGateway.signOut", move |_context, input: McpGatewayServerInput| {
            let ctx = Arc::clone(&sign_out_ctx);
            async move {
                let server = non_blank(&input.server, "server")?;
                gateway_server(&ctx, &server).await?;
                let path = mcp_token_path(&ctx, &server)
                    .ok_or_else(|| mcp_sign_in_error(&server, "That server name cannot hold a sign-in."))?;
                blocking(move || match std::fs::remove_file(&path) {
                    Ok(()) => Ok(Value::Null),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Value::Null),
                    Err(error) => Err(mcp_sign_in_error(&server, &format!("Could not forget the sign-in: {error}"))),
                })
                .await?
            }
        })
}

// ── issueTrackers.* ──────────────────────────────────────────────────

struct TrackerDescriptor {
    tracker: &'static str,
    display_name: &'static str,
    host: &'static str,
    scope_noun: &'static str,
    credential_label: &'static str,
    help_url: &'static str,
    fields: &'static [(&'static str, &'static str, &'static str)],
}

const TRACKERS: [TrackerDescriptor; 2] = [
    TrackerDescriptor {
        tracker: "linear",
        display_name: "Linear",
        host: "linear.app",
        scope_noun: "team",
        credential_label: "Personal API key",
        help_url: "https://linear.app/settings/account/security",
        fields: &[],
    },
    TrackerDescriptor {
        tracker: "jira",
        display_name: "Jira",
        host: "atlassian.net",
        scope_noun: "project",
        credential_label: "API token",
        help_url: "https://id.atlassian.com/manage-profile/security/api-tokens",
        fields: &[
            ("site", "Site", "yourteam.atlassian.net"),
            ("email", "Account email", "you@example.com"),
        ],
    },
];

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueTrackerConnectInput {
    tracker: String,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    add_account: Option<bool>,
    token: Option<String>,
    #[serde(default)]
    fields: Option<BTreeMap<String, String>>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueTrackerBindProjectInput {
    project_id: String,
    binding: Option<IssueTrackerBinding>,
    #[serde(default)]
    account_id: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct IssueTrackerBinding {
    tracker: String,
    #[serde(default)]
    account_id: Option<String>,
    scope: String,
    #[serde(default)]
    additional_scopes: Option<Vec<String>>,
}

fn tracker_error(tracker: &str, reason: &str, detail: &str) -> RpcFailure {
    tagged_fail(
        "IssueTrackerConnectionError",
        json!({ "tracker": tracker, "reason": reason, "detail": detail }),
    )
}

fn descriptor(tracker: &str) -> Option<&'static TrackerDescriptor> {
    TRACKERS
        .iter()
        .find(|descriptor| descriptor.tracker == tracker)
}

fn is_account_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// A Jira Cloud site, `team.atlassian.net` or its `https://` origin, as its host.
fn jira_site_host(raw: &str) -> Option<String> {
    let trimmed = t3_contracts::js::js_trim(raw);
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = url::Url::parse(&with_scheme).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let origin_only = parsed.scheme() == "https"
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_none()
        && matches!(parsed.path(), "" | "/")
        && parsed.query().is_none()
        && parsed.fragment().is_none();
    let team = host.strip_suffix(".atlassian.net")?;
    let team_ok = !team.is_empty()
        && team
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
        && !team.starts_with(['-', '.']);
    (origin_only && team_ok).then_some(host)
}

async fn tracker_account_exists(
    ctx: &ServerContext,
    tracker: &'static str,
    account: &str,
) -> Result<bool, RpcFailure> {
    let account = account.to_owned();
    ctx.pool
        .read(move |conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM issue_tracker_accounts WHERE tracker = ?1 AND account_id = ?2)",
                rusqlite::params![tracker, account],
                |row| row.get::<_, bool>(0),
            )?)
        })
        .await
        .map_err(|error| tracker_error(tracker, "failed", &error.to_string()))
}

fn secrets_dir(ctx: &ServerContext) -> PathBuf {
    ctx.paths.state_dir.join("secrets")
}

fn credential_path(ctx: &ServerContext, tracker: &str, account: Option<&str>) -> PathBuf {
    let name = account.map_or_else(
        || tracker.to_owned(),
        |account| format!("{tracker}--{account}"),
    );
    secrets_dir(ctx)
        .join("issue-trackers")
        .join(format!("{name}.json"))
}

fn connection(ctx: &ServerContext, descriptor: &TrackerDescriptor, account: Option<&str>) -> Value {
    let stored = std::fs::read_to_string(credential_path(ctx, descriptor.tracker, account))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let fields: Vec<Value> = descriptor
        .fields
        .iter()
        .map(|(key, label, placeholder)| json!({ "key": key, "label": label, "placeholder": placeholder }))
        .collect();
    let mut credential =
        json!({ "label": descriptor.credential_label, "helpUrl": descriptor.help_url });
    if !fields.is_empty() {
        credential["fields"] = Value::Array(fields);
    }
    let connected = stored.is_some();
    let mut entry = json!({
        "tracker": descriptor.tracker,
        "displayName": descriptor.display_name,
        "host": descriptor.host,
        "scopeNoun": descriptor.scope_noun,
        "credential": credential,
        "connected": connected,
        "account": null,
        "detail": if connected {
            Value::from(format!("Saved, not yet verified with {}.", descriptor.display_name))
        } else {
            Value::Null
        },
        "scopes": [],
    });
    if let Some(account) = account {
        entry["accountId"] = Value::from(account);
    }
    if let Some(saved) = stored
        .as_ref()
        .and_then(|stored| stored.get("fields"))
        .filter(|fields| fields.is_object())
    {
        entry["fields"] = saved.clone();
    }
    if let Some(site) = stored
        .as_ref()
        .and_then(|stored| stored.get("fields"))
        .and_then(|fields| fields.get("site"))
        .and_then(Value::as_str)
    {
        entry["workspace"] = Value::from(site);
    }
    entry
}

async fn list_trackers(ctx: &Arc<ServerContext>) -> Result<Value, RpcFailure> {
    let (accounts, bindings) = ctx
        .pool
        .read(|conn| {
            let mut statement = conn.prepare(
                "SELECT tracker, account_id FROM issue_tracker_accounts ORDER BY created_at, account_id",
            )?;
            let accounts = statement
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut statement = conn.prepare(
                "SELECT project_id, tracker, account_id, scope, additional_scopes FROM issue_tracker_bindings",
            )?;
            let bindings = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((accounts, bindings))
        })
        .await
        .map_err(|error| tracker_error("linear", "failed", &error.to_string()))?;
    let reader = Arc::clone(ctx);
    blocking(move || {
        let trackers: Vec<Value> = TRACKERS.iter().map(|descriptor| connection(&reader, descriptor, None)).collect();
        let added: Vec<Value> = accounts
            .iter()
            .filter_map(|(tracker, account)| Some(connection(&reader, descriptor(tracker)?, Some(account))))
            .collect();
        let mut first = Map::new();
        let mut by_account = Map::new();
        for (project, tracker, account, scope, additional) in bindings {
            let mut binding = json!({ "tracker": tracker, "scope": scope });
            let additional: Vec<String> = serde_json::from_str(&additional).unwrap_or_default();
            if !additional.is_empty() {
                binding["additionalScopes"] = json!(additional);
            }
            match account {
                Some(account) => {
                    binding["accountId"] = Value::from(account);
                    by_account.insert(project, binding);
                }
                None => {
                    first.insert(project, binding);
                }
            }
        }
        json!({ "trackers": trackers, "accounts": added, "bindings": first, "accountBindings": by_account })
    })
    .await
}

// reason: one handler table or one linear sequence; splitting it scatters the order.
#[allow(clippy::too_many_lines)]
async fn connect_tracker(
    ctx: &Arc<ServerContext>,
    input: IssueTrackerConnectInput,
) -> Result<Value, RpcFailure> {
    let descriptor = descriptor(&input.tracker).ok_or_else(|| {
        tracker_error(
            &input.tracker,
            "unknown-tracker",
            "This environment has no such issue tracker.",
        )
    })?;
    if let Some(account) = &input.account_id
        && !is_account_id(account)
    {
        return Err(defect("Invalid payload: accountId is not an account id"));
    }
    let tracker = descriptor.tracker;
    let Some(token) = input
        .token
        .as_deref()
        .map(t3_contracts::js::js_trim)
        .filter(|token| !token.is_empty())
    else {
        // Disconnect: forget the credential, the account and every binding made with it.
        let path = credential_path(ctx, tracker, input.account_id.as_deref());
        blocking(move || match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        })
        .await?
        .map_err(|detail| tracker_error(tracker, "failed", &detail))?;
        let account = input.account_id.clone();
        ctx.pool
            .write(move |conn| {
                match &account {
                    Some(account) => {
                        conn.execute(
                            "DELETE FROM issue_tracker_bindings WHERE tracker = ?1 AND account_id = ?2",
                            rusqlite::params![tracker, account],
                        )?;
                        conn.execute(
                            "DELETE FROM issue_tracker_accounts WHERE tracker = ?1 AND account_id = ?2",
                            rusqlite::params![tracker, account],
                        )?;
                    }
                    None => {
                        conn.execute(
                            "DELETE FROM issue_tracker_bindings WHERE tracker = ?1 AND account_id IS NULL",
                            [tracker],
                        )?;
                    }
                }
                Ok(())
            })
            .await
            .map_err(|error| tracker_error(tracker, "failed", &error.to_string()))?;
        let reader = Arc::clone(ctx);
        let account = input.account_id;
        return blocking(move || connection(&reader, descriptor, account.as_deref())).await;
    };
    if token.encode_utf16().count() > 4096 {
        return Err(defect("Invalid payload: token is too long"));
    }
    let fields = input.fields.unwrap_or_default();
    for (key, label, _) in descriptor.fields {
        let value = fields
            .get(*key)
            .map(|value| t3_contracts::js::js_trim(value))
            .unwrap_or_default();
        if value.is_empty() {
            return Err(tracker_error(
                tracker,
                "rejected",
                &format!("Enter the {}.", label.to_lowercase()),
            ));
        }
    }
    let mut fields = fields;
    if tracker == "jira"
        && let Some(site) = fields.get_mut("site")
    {
        let Some(host) = jira_site_host(site) else {
            return Err(tracker_error(
                tracker,
                "rejected",
                "The site must be a Jira Cloud address ending in .atlassian.net.",
            ));
        };
        *site = host;
    }
    if input.add_account != Some(true)
        && let Some(account) = &input.account_id
        && !tracker_account_exists(ctx, tracker, account).await?
    {
        return Err(tracker_error(
            tracker,
            "rejected",
            "That account is not connected. Add it again.",
        ));
    }
    let account = if input.add_account == Some(true) {
        let mut bytes = [0_u8; 4];
        getrandom::fill(&mut bytes).map_err(defect)?;
        let account = format!("a{}", hex::encode(bytes));
        let (tracker_name, account_id, created_at) =
            (tracker.to_owned(), account.clone(), iso_now());
        ctx.pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO issue_tracker_accounts (tracker, account_id, created_at) VALUES (?1, ?2, ?3)",
                    rusqlite::params![tracker_name, account_id, created_at],
                )?;
                Ok(())
            })
            .await
            .map_err(|error| tracker_error(tracker, "failed", &error.to_string()))?;
        Some(account)
    } else {
        input.account_id
    };
    let saved_fields: BTreeMap<String, String> = descriptor
        .fields
        .iter()
        .filter_map(|(key, ..)| Some(((*key).to_owned(), fields.get(*key)?.trim().to_owned())))
        .collect();
    let stored = json!({ "token": token, "fields": saved_fields }).to_string();
    let path = credential_path(ctx, tracker, account.as_deref());
    let private_root = secrets_dir(ctx);
    blocking(move || write_private(&private_root, &path, stored.as_bytes()))
        .await?
        .map_err(|error| {
            tracker_error(
                tracker,
                "failed",
                &format!("Could not save the credential: {error}"),
            )
        })?;
    let reader = Arc::clone(ctx);
    blocking(move || connection(&reader, descriptor, account.as_deref())).await
}

async fn bind_tracker_project(
    ctx: &Arc<ServerContext>,
    input: IssueTrackerBindProjectInput,
) -> Result<Value, RpcFailure> {
    let binding_account = input
        .binding
        .as_ref()
        .and_then(|binding| binding.account_id.as_deref());
    if input
        .account_id
        .iter()
        .map(String::as_str)
        .chain(binding_account)
        .any(|account| !is_account_id(account))
    {
        return Err(defect("Invalid payload: accountId is not an account id"));
    }
    read_project(ctx, &input.project_id).await?.ok_or_else(|| {
        tracker_error(
            "linear",
            "failed",
            &format!("Project {} was not found.", input.project_id),
        )
    })?;
    let project_id = input.project_id.clone();
    let updated_at = iso_now();
    match input.binding {
        None => {
            let account = input.account_id;
            ctx.pool
                .write(move |conn| {
                    match account {
                        Some(account) => conn.execute(
                            "DELETE FROM issue_tracker_bindings WHERE project_id = ?1 AND account_id = ?2",
                            rusqlite::params![project_id, account],
                        )?,
                        None => conn.execute(
                            "DELETE FROM issue_tracker_bindings WHERE project_id = ?1",
                            [&project_id],
                        )?,
                    };
                    Ok(())
                })
                .await
                .map_err(|error| tracker_error("linear", "failed", &error.to_string()))?;
        }
        Some(binding) => {
            let descriptor = descriptor(&binding.tracker).ok_or_else(|| {
                tracker_error(
                    &binding.tracker,
                    "unknown-tracker",
                    "This environment has no such issue tracker.",
                )
            })?;
            let scope = non_blank(&binding.scope, "binding.scope")?;
            let additional = binding.additional_scopes.unwrap_or_default();
            if additional.len() > 250
                || additional
                    .iter()
                    .any(|scope| t3_contracts::js::js_trim(scope).is_empty())
            {
                return Err(defect("Invalid payload: binding.additionalScopes"));
            }
            if !credential_path(ctx, descriptor.tracker, binding.account_id.as_deref()).exists() {
                return Err(tracker_error(
                    descriptor.tracker,
                    "rejected",
                    &format!("Connect {} first.", descriptor.display_name),
                ));
            }
            let (tracker, account, additional) = (
                descriptor.tracker,
                binding.account_id,
                json!(additional).to_string(),
            );
            ctx.pool
                .write(move |conn| {
                    conn.execute(
                        "INSERT INTO issue_tracker_bindings (project_id, tracker, scope, updated_at, account_id, additional_scopes) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT (project_id) DO UPDATE SET \
                         tracker = excluded.tracker, scope = excluded.scope, updated_at = excluded.updated_at, \
                         account_id = excluded.account_id, additional_scopes = excluded.additional_scopes",
                        rusqlite::params![project_id, tracker, scope, updated_at, account, additional],
                    )?;
                    Ok(())
                })
                .await
                .map_err(|error| tracker_error(tracker, "failed", &error.to_string()))?;
        }
    }
    Ok(Value::Null)
}

fn register_issue_trackers(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let list_ctx = Arc::clone(ctx);
    let connect_ctx = Arc::clone(ctx);
    let bind_ctx = Arc::clone(ctx);
    router
        .typed_unary(
            "issueTrackers.list",
            move |_context, _input: Map<String, Value>| {
                let ctx = Arc::clone(&list_ctx);
                async move { list_trackers(&ctx).await }
            },
        )
        .typed_unary(
            "issueTrackers.connect",
            move |_context, input: IssueTrackerConnectInput| {
                let ctx = Arc::clone(&connect_ctx);
                async move { connect_tracker(&ctx, input).await }
            },
        )
        .typed_unary(
            "issueTrackers.bindProject",
            move |_context, input: IssueTrackerBindProjectInput| {
                let ctx = Arc::clone(&bind_ctx);
                async move { bind_tracker_project(&ctx, input).await }
            },
        )
}

// ── projectClone.* ───────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectCloneStartInput {
    project_id: String,
    title: String,
    created_at: String,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    remote_url: Option<String>,
    destination_path: String,
    #[serde(default)]
    protocol: Option<String>,
}

fn clone_error(provider: &str, detail: &str) -> RpcFailure {
    tagged_fail(
        "SourceControlRepositoryError",
        json!({ "provider": provider, "operation": "cloneRepository", "detail": detail }),
    )
}

/// Accepts only network clone URLs: `https://`, `http://`, `ssh://` and scp-style `git@host:path`.
pub(crate) fn validate_clone_url(raw: &str) -> Result<String, &'static str> {
    let url = t3_contracts::js::js_trim(raw);
    if url.is_empty()
        || url.starts_with('-')
        || url.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("The repository address is not a clone URL.");
    }
    if url.contains("::") {
        return Err("Remote helper addresses such as ext:: cannot be cloned.");
    }
    if let Some(rest) = url.strip_prefix("git@") {
        let (host, path) = rest
            .split_once(':')
            .ok_or("The SSH address must look like git@host:owner/repo.")?;
        let host_ok = !host.is_empty()
            && host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
            && !host.starts_with('-');
        if !host_ok
            || path.is_empty()
            || path.starts_with('-')
            || path.starts_with('/')
            || path.split('/').any(|part| part == "..")
        {
            return Err("The SSH address must look like git@host:owner/repo.");
        }
        return Ok(url.to_owned());
    }
    let parsed = url::Url::parse(url).map_err(|_| "The repository address is not a clone URL.")?;
    if !matches!(parsed.scheme(), "https" | "http" | "ssh") {
        return Err("Only https://, http://, ssh:// and git@ repository addresses can be cloned.");
    }
    let host = parsed.host_str().unwrap_or_default();
    if host.is_empty() || host.starts_with('-') {
        return Err("The repository address names no host.");
    }
    // ssh reads a `-` user as an option (`ssh://-oProxyCommand=...@host`).
    if parsed.username().starts_with('-') {
        return Err("The repository address is not a clone URL.");
    }
    if parsed.path().split('/').any(|part| part == "..") {
        return Err("The repository address is not a clone URL.");
    }
    Ok(url.to_owned())
}

/// A clone URL for clients: userinfo and the query (a token when present) removed. Git still
/// gets the original (TS `redactRemoteUrl`).
pub(crate) fn redact_remote_url(remote: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(remote) else {
        return remote.to_owned();
    };
    if parsed.username().is_empty() && parsed.password().is_none() && parsed.query().is_none() {
        return remote.to_owned();
    }
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    parsed.set_query(None);
    parsed.to_string()
}

/// Removes URL userinfo and queries from git output before it reaches clients (TS
/// `redactUrlCredentials`).
pub(crate) fn redact_url_credentials(text: &str) -> String {
    static PATTERNS: std::sync::OnceLock<Option<[regex::Regex; 3]>> = std::sync::OnceLock::new();
    let Some([quoted_query, query, userinfo]) = PATTERNS
        .get_or_init(|| {
            Some([
                regex::Regex::new(r#"(?i)(['"])([a-z][a-z0-9+.-]*://[^\s?'"]*)\?[^'"]*(['"])"#)
                    .ok()?,
                regex::Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://[^\s?]*)\?\S*").ok()?,
                regex::Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://)[^\s/?#]+@").ok()?,
            ])
        })
        .as_ref()
    else {
        return String::from("git reported an error.");
    };
    let text = quoted_query.replace_all(text, "$1$2$3");
    let text = query.replace_all(&text, "$1");
    userinfo.replace_all(&text, "$1").into_owned()
}

/// The clone URL, display URL and repository info a start resolves to.
fn resolve_clone_source(
    input: &ProjectCloneStartInput,
) -> Result<(String, String, Value), RpcFailure> {
    let provider = input
        .provider
        .clone()
        .unwrap_or_else(|| "unknown".to_owned());
    if let Some(remote) = &input.remote_url {
        let url = validate_clone_url(remote).map_err(|detail| clone_error(&provider, detail))?;
        let display = redact_remote_url(&url);
        return Ok((url, display, Value::Null));
    }
    let repository = input
        .repository
        .as_deref()
        .map(t3_contracts::js::js_trim)
        .filter(|repository| !repository.is_empty())
        .ok_or_else(|| clone_error(&provider, "Choose a repository or enter its address."))?;
    let host = match provider.as_str() {
        "github" => "github.com",
        "gitlab" => "gitlab.com",
        "bitbucket" => "bitbucket.org",
        "codeberg" => "codeberg.org",
        _ => {
            return Err(clone_error(
                &provider,
                "Enter the repository's address to clone it from this provider.",
            ));
        }
    };
    let valid_name = repository.split('/').count() >= 2
        && repository.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.starts_with('-')
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        });
    if !valid_name {
        return Err(clone_error(
            &provider,
            "The repository must be named owner/name.",
        ));
    }
    let https = format!("https://{host}/{repository}.git");
    let ssh = format!("git@{host}:{repository}.git");
    let clone_url = if input.protocol.as_deref() == Some("ssh") {
        ssh.clone()
    } else {
        https.clone()
    };
    let info = json!({
        "provider": provider,
        "nameWithOwner": repository,
        "url": format!("https://{host}/{repository}"),
        "sshUrl": ssh,
    });
    Ok((clone_url, https.trim_end_matches(".git").to_owned(), info))
}

/// An absolute destination whose parent exists and which is missing or an empty, real folder.
fn validate_clone_destination(raw: &str) -> Result<PathBuf, &'static str> {
    let trimmed = t3_contracts::js::js_trim(raw);
    let requested = Path::new(trimmed);
    if !requested.is_absolute() || trimmed.contains('\0') {
        return Err("The destination must be an absolute folder path.");
    }
    if requested
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("The destination must not contain '..'.");
    }
    let name = requested
        .file_name()
        .ok_or("The destination must name a folder.")?;
    let parent = requested
        .parent()
        .ok_or("The destination must name a folder.")?;
    let parent = std::fs::canonicalize(parent)
        .map_err(|_| "The destination's parent folder does not exist.")?;
    let destination = parent.join(name);
    match std::fs::symlink_metadata(&destination) {
        Err(_) => Ok(destination),
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err("The destination is a symbolic link.")
        }
        Ok(metadata) if !metadata.is_dir() => Err("A file already exists at the destination."),
        Ok(_) => {
            let empty =
                std::fs::read_dir(&destination).is_ok_and(|mut entries| entries.next().is_none());
            if empty {
                Ok(destination)
            } else {
                Err("The destination folder is not empty.")
            }
        }
    }
}

/// Maps one git progress line to its stage and percent.
fn clone_progress(line: &str) -> Option<(&'static str, Option<u64>)> {
    let line = line.trim().trim_start_matches("remote:").trim();
    let stage = if line.starts_with("Counting objects")
        || line.starts_with("Enumerating objects")
        || line.starts_with("Compressing objects")
    {
        "counting"
    } else if line.starts_with("Receiving objects") {
        "receiving"
    } else if line.starts_with("Resolving deltas") {
        "resolving"
    } else if line.starts_with("Updating files") || line.starts_with("Checking out files") {
        "checkout"
    } else {
        return None;
    };
    let percent = line
        .split_once('%')
        .and_then(|(before, _)| before.rsplit(|ch: char| !ch.is_ascii_digit()).next())
        .and_then(|digits| digits.parse::<u64>().ok())
        .map(|percent| percent.min(100));
    Some((stage, percent))
}

/// Empties a destination the clone left half-written, keeping the folder the project owns.
fn discard_clone(destination: &Path) {
    if let Ok(entries) = std::fs::read_dir(destination) {
        for entry in entries.flatten() {
            let path = entry.path();
            let _ = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
        }
    }
}

fn update_clone(
    hub: &Wave4eHub,
    project_id: &str,
    attempt: u64,
    change: impl FnOnce(&mut Map<String, Value>),
) -> bool {
    let sequence = hub.next_clone_sequence();
    hub.with_clones(|clones| {
        let Some(tracked) = clones
            .get_mut(project_id)
            .filter(|tracked| tracked.attempt == attempt)
        else {
            return false;
        };
        if let Value::Object(snapshot) = &mut tracked.snapshot {
            change(snapshot);
            snapshot.insert("sequence".to_owned(), Value::from(sequence));
        }
        true
    })
}

/// Runs `git clone` for a tracked project until it ends or is cancelled.
fn launch_clone(hub: &Arc<Wave4eHub>, project_id: &str) {
    let Some((clone_url, destination, cancel, attempt)) = hub.with_clones(|clones| {
        clones.get(project_id).map(|tracked| {
            (
                tracked.clone_url.clone(),
                tracked.destination.clone(),
                Arc::clone(&tracked.cancel),
                tracked.attempt,
            )
        })
    }) else {
        return;
    };
    let hub = Arc::clone(hub);
    let project_id = project_id.to_owned();
    tokio::spawn(async move {
        let outcome = run_git_clone(
            &hub,
            &project_id,
            attempt,
            &clone_url,
            &destination,
            &cancel,
        )
        .await;
        let (phase, error) = match outcome {
            CloneOutcome::Done => ("done", None),
            CloneOutcome::Cancelled => ("cancelled", None),
            CloneOutcome::Failed(detail) => {
                ("failed", Some(clamp_text(&detail, PROJECT_CLONE_ERROR_MAX)))
            }
        };
        if phase != "done" {
            let target = destination.clone();
            let _ = tokio::task::spawn_blocking(move || discard_clone(&target)).await;
        }
        let ended = iso_now();
        let updated = update_clone(&hub, &project_id, attempt, |snapshot| {
            snapshot.insert("phase".to_owned(), Value::from(phase));
            snapshot.insert("stalled".to_owned(), Value::Bool(false));
            snapshot.insert("endedAt".to_owned(), Value::from(ended));
            snapshot.insert("error".to_owned(), error.map_or(Value::Null, Value::from));
            if phase == "done" {
                snapshot.insert("percent".to_owned(), Value::from(100));
            }
        });
        if updated {
            let retention = if phase == "done" {
                CLONE_DONE_RETENTION
            } else {
                CLONE_FAILED_RETENTION
            };
            tokio::time::sleep(retention).await;
            hub.with_clones(|clones| {
                if clones
                    .get(&project_id)
                    .is_some_and(|tracked| tracked.attempt == attempt)
                {
                    clones.remove(&project_id);
                }
            });
        }
    });
}

/// Publishes the complete stderr lines in `buffer` (redacted) as clone progress, keeping the last
/// one for a failure. `clear_stall` publishes `stalled: false` even without a progress line.
fn publish_clone_lines(
    hub: &Wave4eHub,
    project_id: &str,
    attempt: u64,
    buffer: &mut Vec<u8>,
    mut clear_stall: bool,
    last_line: &mut String,
) {
    let mut lines = Vec::new();
    while let Some(end) = buffer
        .iter()
        .position(|byte| *byte == b'\r' || *byte == b'\n')
    {
        lines.push(buffer.drain(..=end).collect::<Vec<u8>>());
    }
    // A line that never ends is cut, so git cannot grow the buffer without bound.
    if buffer.len() > CLONE_STDERR_LINE_MAX {
        lines.push(std::mem::take(buffer));
    }
    for line in lines {
        let line = redact_url_credentials(String::from_utf8_lossy(&line).trim());
        if line.is_empty() {
            continue;
        }
        *last_line = clamp_text(&line, PROJECT_CLONE_ERROR_MAX);
        let progress = clone_progress(&line);
        if progress.is_none() && !clear_stall {
            continue;
        }
        clear_stall = false;
        let detail = clamp_text(&line, PROJECT_CLONE_DETAIL_MAX);
        update_clone(hub, project_id, attempt, |snapshot| {
            if let Some((stage, percent)) = progress {
                snapshot.insert("stage".to_owned(), Value::from(stage));
                snapshot.insert(
                    "percent".to_owned(),
                    percent.map_or(Value::Null, Value::from),
                );
                snapshot.insert("detail".to_owned(), Value::from(detail));
            }
            snapshot.insert("stalled".to_owned(), Value::Bool(false));
        });
    }
    if clear_stall {
        update_clone(hub, project_id, attempt, |snapshot| {
            snapshot.insert("stalled".to_owned(), Value::Bool(false));
        });
    }
}

enum CloneOutcome {
    Done,
    Cancelled,
    Failed(String),
}

async fn run_git_clone(
    hub: &Arc<Wave4eHub>,
    project_id: &str,
    attempt: u64,
    clone_url: &str,
    destination: &Path,
    cancel: &Notify,
) -> CloneOutcome {
    use tokio::io::AsyncReadExt as _;
    let mut child = match tokio::process::Command::new("git")
        .args([
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
            "-c",
            "protocol.http.allow=always",
            "-c",
            "protocol.ssh.allow=always",
        ])
        .args(["clone", "--progress", "--no-local", "--", clone_url])
        .arg(destination)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => return CloneOutcome::Failed(format!("Could not run git: {error}")),
    };
    let mut stderr = child.stderr.take();
    let mut last_line = String::new();
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let cancelled = cancel.notified();
    tokio::pin!(cancelled);
    let deadline = tokio::time::sleep(CLONE_TIMEOUT);
    tokio::pin!(deadline);
    let mut last_activity = tokio::time::Instant::now();
    let mut stalled = false;
    let timed_out = || {
        CloneOutcome::Failed(format!(
            "The clone did not finish within {} seconds.",
            CLONE_TIMEOUT.as_secs()
        ))
    };
    loop {
        let read = async {
            match stderr.as_mut() {
                Some(stream) => stream.read(&mut chunk).await,
                None => std::future::pending().await,
            }
        };
        let stall = tokio::time::sleep_until(last_activity + CLONE_STALL_AFTER);
        tokio::select! {
            () = &mut cancelled => {
                let _ = child.kill().await;
                return CloneOutcome::Cancelled;
            }
            () = &mut deadline => {
                let _ = child.kill().await;
                return timed_out();
            }
            () = stall, if !stalled => {
                stalled = true;
                update_clone(hub, project_id, attempt, |snapshot| {
                    snapshot.insert("stalled".to_owned(), Value::Bool(true));
                });
            }
            read = read => match read {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    last_activity = tokio::time::Instant::now();
                    let clear_stall = std::mem::take(&mut stalled);
                    buffer.extend_from_slice(&chunk[..count]);
                    publish_clone_lines(hub, project_id, attempt, &mut buffer, clear_stall, &mut last_line);
                }
            }
        }
    }
    let status = tokio::select! {
        () = &mut cancelled => {
            let _ = child.kill().await;
            return CloneOutcome::Cancelled;
        }
        () = &mut deadline => {
            let _ = child.kill().await;
            return timed_out();
        }
        status = child.wait() => status,
    };
    match status {
        Ok(status) if status.success() => CloneOutcome::Done,
        Ok(_) => CloneOutcome::Failed(if last_line.is_empty() {
            "The repository could not be cloned.".to_owned()
        } else {
            last_line
        }),
        Err(error) => CloneOutcome::Failed(error.to_string()),
    }
}

// reason: one linear claim, create-project and launch sequence; splitting it scatters the order.
#[allow(clippy::too_many_lines)]
async fn start_clone(
    hub: &Arc<Wave4eHub>,
    projects_mutate: Option<&RpcHandler>,
    context: &RpcRequestContext,
    input: ProjectCloneStartInput,
) -> Result<Value, RpcFailure> {
    let provider = input
        .provider
        .clone()
        .unwrap_or_else(|| "unknown".to_owned());
    let project_id = non_blank(&input.project_id, "projectId")?;
    let title = non_blank(&input.title, "title")?;
    let (clone_url, remote_url, repository) = resolve_clone_source(&input)?;
    let raw_destination = input.destination_path.clone();
    let destination = blocking(move || validate_clone_destination(&raw_destination))
        .await?
        .map_err(|detail| clone_error(&provider, detail))?;
    // The project owns this folder from the start, so a failed clone still leaves it in place.
    let folder = destination.clone();
    blocking(move || std::fs::create_dir_all(folder))
        .await?
        .map_err(|error| {
            clone_error(
                &provider,
                &format!("Could not create the destination: {error}"),
            )
        })?;
    let destination_text = destination.display().to_string();
    let sequence = hub.next_clone_sequence();
    let snapshot = json!({
        "projectId": project_id,
        "remoteUrl": remote_url,
        "destinationPath": destination_text,
        "repository": repository,
        "phase": "running",
        "stage": "connecting",
        "percent": null,
        "detail": null,
        "stalled": false,
        "error": null,
        "startedAt": iso_now(),
        "endedAt": null,
        "sequence": sequence,
    });
    let claimed = hub.with_clones(|clones| {
        let overlapping: Vec<String> = clones
            .iter()
            .filter(|(id, tracked)| **id == project_id || tracked.destination == destination)
            .map(|(id, _)| id.clone())
            .collect();
        let running = overlapping.iter().any(|id| {
            clones.get(id).is_some_and(|tracked| {
                tracked.snapshot.get("phase").and_then(Value::as_str) == Some("running")
            })
        });
        if running {
            return Err("A clone into this destination is already in progress.");
        }
        for stale in overlapping {
            clones.remove(&stale);
        }
        let finished: Vec<String> = clones
            .iter()
            .filter(|(_, tracked)| {
                tracked.snapshot.get("phase").and_then(Value::as_str) != Some("running")
            })
            .map(|(id, _)| id.clone())
            .collect();
        let excess = (clones.len() + 1).saturating_sub(CLONE_TRACKED_MAX);
        for evicted in finished.into_iter().take(excess) {
            clones.remove(&evicted);
        }
        if clones.len() >= CLONE_TRACKED_MAX {
            return Err("Too many clones are running. Wait for one to finish.");
        }
        clones.insert(
            project_id.clone(),
            TrackedClone {
                snapshot,
                clone_url,
                destination: destination.clone(),
                cancel: Arc::new(Notify::new()),
                attempt: sequence,
            },
        );
        Ok(())
    });
    if let Err(detail) = claimed {
        return Err(clone_error(&provider, detail));
    }
    let created = call_registered(
        projects_mutate,
        context,
        json!({
            "type": "project.create",
            "commandId": format!("project-clone-create:{project_id}"),
            "projectId": project_id,
            "title": title,
            "workspaceRoot": destination_text,
            "createWorkspaceRootIfMissing": true,
            "createdAt": input.created_at,
        }),
    )
    .await;
    if let Err(failure) = created {
        hub.with_clones(|clones| {
            clones.remove(&project_id);
        });
        return Err(failure);
    }
    launch_clone(hub, &project_id);
    Ok(json!({
        "projectId": project_id,
        "cwd": destination_text,
        "remoteUrl": remote_url,
        "repository": repository,
    }))
}

fn cancel_clone(hub: &Wave4eHub, project_id: &str) -> bool {
    hub.with_clones(|clones| {
        let Some(tracked) = clones.get(project_id) else {
            return false;
        };
        if tracked.snapshot.get("phase").and_then(Value::as_str) != Some("running") {
            return false;
        }
        tracked.cancel.notify_one();
        true
    })
}

async fn retry_clone(hub: &Arc<Wave4eHub>, project_id: &str) -> Result<bool, RpcFailure> {
    let sequence = hub.next_clone_sequence();
    let destination = hub.with_clones(|clones| {
        let tracked = clones.get_mut(project_id)?;
        let phase = tracked.snapshot.get("phase").and_then(Value::as_str);
        if !matches!(phase, Some("failed" | "cancelled")) {
            return None;
        }
        tracked.attempt = sequence;
        tracked.cancel = Arc::new(Notify::new());
        if let Value::Object(snapshot) = &mut tracked.snapshot {
            for (key, value) in [
                ("phase", Value::from("running")),
                ("stage", Value::from("connecting")),
                ("percent", Value::Null),
                ("detail", Value::Null),
                ("stalled", Value::Bool(false)),
                ("error", Value::Null),
                ("startedAt", Value::from(iso_now())),
                ("endedAt", Value::Null),
                ("sequence", Value::from(sequence)),
            ] {
                snapshot.insert(key.to_owned(), value);
            }
        }
        Some(tracked.destination.clone())
    });
    let Some(destination) = destination else {
        return Ok(false);
    };
    blocking(move || discard_clone(&destination)).await?;
    launch_clone(hub, project_id);
    Ok(true)
}

fn register_project_clone(
    router: RpcRouter,
    _ctx: &Arc<ServerContext>,
    hub: &Arc<Wave4eHub>,
) -> RpcRouter {
    let projects_mutate = router.get("projects.mutate").cloned().map(Arc::new);
    let start_hub = Arc::clone(hub);
    let cancel_hub = Arc::clone(hub);
    let retry_hub = Arc::clone(hub);
    router
        .typed_unary(
            "projectClone.start",
            move |context: RpcRequestContext, input: ProjectCloneStartInput| {
                let hub = Arc::clone(&start_hub);
                let mutate = projects_mutate.clone();
                async move { start_clone(&hub, mutate.as_deref(), &context, input).await }
            },
        )
        .typed_unary(
            "projectClone.cancel",
            move |_context, input: ProjectIdInput| {
                let hub = Arc::clone(&cancel_hub);
                async move {
                    Ok::<_, RpcFailure>(json!({ "applied": cancel_clone(&hub, &input.project_id) }))
                }
            },
        )
        .typed_unary(
            "projectClone.retry",
            move |_context, input: ProjectIdInput| {
                let hub = Arc::clone(&retry_hub);
                async move {
                    Ok::<_, RpcFailure>(
                        json!({ "applied": retry_clone(&hub, &input.project_id).await? }),
                    )
                }
            },
        )
}

// ── agentSessions.* / cloud.* / tools.* ──────────────────────────────

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AgentSessionImportInput {
    project_id: String,
    #[serde(default)]
    expected_workspace_root: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolsListInput {
    #[serde(default)]
    thread_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
}

/// One local agent session file and the folder it ran in.
#[derive(Debug, Clone)]
struct FoundSession {
    source: &'static str,
    cwd: String,
    modified_ms: Option<i64>,
}

fn config_dir(variable: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(fallback)))
}

fn modified_ms(path: &Path) -> Option<i64> {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
}

/// The `cwd` the first lines of a JSONL session name. Symlinks are not followed, and a line
/// longer than [`AGENT_SESSION_LINE_MAX`] ends the read.
fn session_cwd(path: &Path, pointer: &[&str]) -> Option<String> {
    use std::io::BufRead as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let mut reader = std::io::BufReader::new(file);
    let line_max = u64::try_from(AGENT_SESSION_LINE_MAX).unwrap_or(u64::MAX);
    let mut line = Vec::new();
    for _ in 0..20 {
        line.clear();
        let read = (&mut reader)
            .take(line_max + 1)
            .read_until(b'\n', &mut line)
            .ok()?;
        if read == 0 || line.len() > AGENT_SESSION_LINE_MAX {
            return None;
        }
        let Ok(value) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let cwd = pointer.iter().find_map(|pointer| {
            value
                .pointer(pointer)
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
        if let Some(cwd) = cwd {
            return Path::new(&cwd).is_absolute().then_some(cwd);
        }
    }
    None
}

fn collect_jsonl(root: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if out.len() >= AGENT_SESSION_FILES_MAX {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() && depth > 0 => collect_jsonl(&path, depth - 1, out),
            Ok(kind)
                if kind.is_file()
                    && path
                        .extension()
                        .is_some_and(|extension| extension == "jsonl") =>
            {
                out.push(path);
            }
            _ => {}
        }
        if out.len() >= AGENT_SESSION_FILES_MAX {
            return;
        }
    }
}

/// Claude Code and Codex sessions on this machine.
fn scan_agent_sessions() -> (Vec<FoundSession>, bool) {
    let mut found = Vec::new();
    let mut files = Vec::new();
    if let Some(claude) = config_dir("CLAUDE_CONFIG_DIR", ".claude") {
        let mut claude_files = Vec::new();
        collect_jsonl(&claude.join("projects"), 1, &mut claude_files);
        files.extend(claude_files.into_iter().map(|file| ("claudeAgent", file)));
    }
    if let Some(codex) = config_dir("CODEX_HOME", ".codex") {
        let mut codex_files = Vec::new();
        collect_jsonl(&codex.join("sessions"), 4, &mut codex_files);
        files.extend(codex_files.into_iter().map(|file| ("codex", file)));
    }
    let truncated = files.len() >= AGENT_SESSION_FILES_MAX;
    for (source, file) in files {
        let pointers: &[&str] = if source == "codex" {
            &["/payload/cwd", "/cwd"]
        } else {
            &["/cwd"]
        };
        if let Some(cwd) = session_cwd(&file, pointers) {
            found.push(FoundSession {
                source,
                cwd,
                modified_ms: modified_ms(&file),
            });
        }
    }
    (found, truncated)
}

async fn agent_sessions_scan(ctx: &ServerContext) -> Result<Value, RpcFailure> {
    let projects = ctx
        .pool
        .read(|conn| t3_sqlite::queries::projects::list_project_rows(conn))
        .await
        .map_err(|error| {
            tagged_fail(
                "AgentSessionScanError",
                json!({ "operation": "read-projects", "cause": error.to_string() }),
            )
        })?;
    let (sessions, truncated) = blocking(scan_agent_sessions).await?;
    let mut grouped: BTreeMap<String, (BTreeSet<&'static str>, u64, Option<i64>)> = BTreeMap::new();
    for session in sessions {
        let entry = grouped.entry(session.cwd).or_default();
        entry.0.insert(session.source);
        entry.1 += 1;
        entry.2 = entry.2.max(session.modified_ms);
    }
    let candidates: Vec<Value> = grouped
        .into_iter()
        .map(|(path, (sources, count, last))| {
            let project = projects
                .iter()
                .find(|row| row.deleted_at.is_none() && row.workspace_root == path);
            let mut candidate = json!({
                "path": path,
                "title": folder_name(Path::new(&path)),
                "sources": sources.into_iter().collect::<Vec<_>>(),
                "threadCount": count,
                "lastActiveAt": last.and_then(crate::handlers_subscriptions::iso_from_millis),
                "alreadyImported": false,
            });
            if let Some(project) = project {
                candidate["projectId"] = Value::from(project.project_id.clone());
            }
            candidate
        })
        .collect();
    let mut result = json!({ "candidates": candidates, "scannedAt": iso_now() });
    if truncated {
        result["truncated"] = Value::Bool(true);
    }
    Ok(result)
}

async fn agent_sessions_import(
    ctx: &ServerContext,
    input: AgentSessionImportInput,
) -> Result<Value, RpcFailure> {
    let project = read_project(ctx, &input.project_id).await?.ok_or_else(|| {
        tagged_fail(
            "AgentSessionImportProjectNotFoundError",
            json!({ "projectId": input.project_id }),
        )
    })?;
    if let Some(expected) = &input.expected_workspace_root
        && t3_contracts::js::js_trim(expected) != project.workspace_root
    {
        return Err(tagged_fail(
            "AgentSessionImportProjectChangedError",
            json!({ "projectId": input.project_id }),
        ));
    }
    let root = project.workspace_root.clone();
    let (sessions, _) = blocking(scan_agent_sessions).await?;
    let matching = sessions
        .iter()
        .filter(|session| session.cwd == root)
        .count();
    // History import replays transcripts through orchestration commands this server does not plan
    // yet, so every matching session is reported as skipped rather than half-imported.
    Ok(json!({ "importedCount": 0, "skippedCount": matching }))
}

fn relay_client_status() -> Value {
    let version = crate::SERVER_VERSION;
    if let Some(path) = std::env::var_os("T3_RELAY_CLIENT_PATH").filter(|path| !path.is_empty()) {
        return json!({ "status": "available", "executablePath": PathBuf::from(path).display().to_string(), "source": "override", "version": version });
    }
    let platform_supported = cfg!(any(target_os = "linux", target_os = "macos"))
        && cfg!(any(target_arch = "x86_64", target_arch = "aarch64"));
    if !platform_supported {
        return json!({ "status": "unsupported", "platform": std::env::consts::OS, "arch": std::env::consts::ARCH, "version": version });
    }
    if let Some(managed) = home_dir().map(|home| home.join(".t3").join("bin").join("cloudflared"))
        && managed.is_file()
    {
        return json!({ "status": "available", "executablePath": managed.display().to_string(), "source": "managed", "version": version });
    }
    if let Some(found) = executable_on_path("cloudflared") {
        return json!({ "status": "available", "executablePath": found.display().to_string(), "source": "path", "version": version });
    }
    json!({ "status": "missing", "version": version })
}

/// `McpServerTransport` summary: its command line or URL, never a secret.
fn transport_summary(transport: &Value) -> String {
    match transport.get("type").and_then(Value::as_str) {
        Some("stdio") => {
            let command = transport
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args: Vec<&str> = transport
                .get("args")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            std::iter::once(command)
                .chain(args)
                .collect::<Vec<_>>()
                .join(" ")
        }
        _ => transport
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    }
}

// reason: one handler table or one linear sequence; splitting it scatters the order.
#[allow(clippy::too_many_lines)]
async fn tools_list(ctx: &Arc<ServerContext>, input: ToolsListInput) -> Result<Value, RpcFailure> {
    let tools_error =
        |message: String| tagged_fail("AgentToolsListError", json!({ "message": message }));
    let thread = match &input.thread_id {
        Some(thread_id) => Some(
            read_thread(ctx, thread_id)
                .await?
                .ok_or_else(|| tools_error(format!("Couldn't read thread {thread_id}.")))?,
        ),
        None => None,
    };
    let project_id = thread
        .as_ref()
        .map(|thread| thread.project_id.clone())
        .or(input.project_id);
    let project = match &project_id {
        Some(project_id) => read_project(ctx, project_id).await?,
        None => None,
    };
    let cwd = thread
        .as_ref()
        .and_then(|thread| {
            thread
                .payload
                .get("worktreePath")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            project
                .as_ref()
                .map(|project| project.workspace_root.clone())
        });
    let overrides = thread
        .as_ref()
        .and_then(|thread| thread.payload.get("toolOverrides").cloned())
        .unwrap_or(Value::Null);
    let settings = settings(ctx).await?;
    let override_for = |kind: &str, name: &str| {
        overrides
            .get(kind)
            .and_then(|entries| entries.get(name))
            .and_then(Value::as_bool)
    };
    let mut servers: Vec<Value> = settings
        .get("mcpServers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, config)| {
            let transport = config.get("transport")?;
            let settings_enabled = config
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            Some(json!({
                "name": name,
                "summary": transport_summary(transport),
                "definedBy": "settings",
                "settingsEnabled": settings_enabled,
                "enabled": override_for("mcpServers", name).unwrap_or(settings_enabled),
            }))
        })
        .collect();
    let project_servers = project
        .as_ref()
        .and_then(|project| {
            read_regular_capped(
                &Path::new(&project.workspace_root).join("t3.json"),
                CONFIG_FILE_MAX_BYTES,
            )
        })
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|config| config.get("mcpServers").and_then(Value::as_object).cloned())
        .unwrap_or_default();
    for (name, config) in project_servers {
        if servers.iter().any(|server| server["name"] == name.as_str()) {
            continue;
        }
        let Some(transport) = config.get("transport") else {
            continue;
        };
        let settings_enabled = config
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        servers.push(json!({
            "name": name,
            "summary": transport_summary(transport),
            "definedBy": "project",
            "settingsEnabled": settings_enabled,
            "enabled": override_for("mcpServers", &name).unwrap_or(settings_enabled),
        }));
    }
    servers.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
    let skill_roots: Vec<PathBuf> = cwd
        .iter()
        .map(|cwd| Path::new(cwd).join(".claude").join("skills"))
        .chain(config_dir("CLAUDE_CONFIG_DIR", ".claude").map(|dir| dir.join("skills")))
        .collect();
    let disabled_skills: BTreeSet<String> = settings
        .get("disabledSkills")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let skills = blocking(move || {
        let mut skills = BTreeMap::new();
        for root in skill_roots {
            let Ok(entries) = std::fs::read_dir(&root) else {
                continue;
            };
            for entry in entries.flatten() {
                let manifest = entry.path().join("SKILL.md");
                let Some(text) = read_regular_capped(&manifest, CONFIG_FILE_MAX_BYTES) else {
                    continue;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                let description = text
                    .lines()
                    .skip_while(|line| line.trim() != "---")
                    .skip(1)
                    .take_while(|line| line.trim() != "---")
                    .find_map(|line| line.strip_prefix("description:"))
                    .map(|value| value.trim().trim_matches('"').to_owned());
                skills.entry(name).or_insert(description);
            }
        }
        skills
    })
    .await?;
    let skills: Vec<Value> = skills
        .into_iter()
        .map(|(name, description)| {
            let settings_enabled = !disabled_skills.contains(&name);
            let mut skill = json!({
                "name": name,
                "providers": ["claudeAgent"],
                "settingsEnabled": settings_enabled,
                "enabled": override_for("skills", &name).unwrap_or(settings_enabled),
            });
            if let Some(description) = description {
                skill["description"] = Value::from(description);
            }
            skill
        })
        .collect();
    Ok(json!({ "mcpServers": servers, "skills": skills }))
}

/// A plain `${VAR}` reference (optionally after an auth scheme) may be carried over.
fn is_variable_reference(value: &str) -> bool {
    let value = ["Bearer ", "Basic ", "Token "]
        .iter()
        .find_map(|scheme| value.strip_prefix(scheme))
        .unwrap_or(value);
    value
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .map(|name| name.strip_prefix("env:").unwrap_or(name))
        .is_some_and(|name| {
            name.chars()
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
                && name
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        })
}

fn variables(
    record: Option<&Value>,
    values_to_enter: &mut Vec<String>,
    label: impl Fn(&str) -> String,
) -> Vec<Value> {
    record
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            let value = value.as_str()?;
            if is_variable_reference(value) {
                Some(json!({ "name": name, "value": value, "sensitive": false }))
            } else {
                values_to_enter.push(label(name));
                Some(json!({ "name": name, "value": "", "sensitive": true }))
            }
        })
        .collect()
}

const JSON_ENTRY_KEYS: [&str; 10] = [
    "type",
    "command",
    "args",
    "env",
    "url",
    "serverUrl",
    "httpUrl",
    "headers",
    "disabled",
    "enabled",
];

/// One `mcpServers` entry of a JSON agent config.
fn json_entry(name: &str, entry: &Value, project: Option<&str>) -> Option<Value> {
    let entry = entry.as_object()?;
    let mut values_to_enter = Vec::new();
    let dropped: Vec<String> = entry
        .keys()
        .filter(|key| !JSON_ENTRY_KEYS.contains(&key.as_str()))
        .cloned()
        .collect();
    let disabled = entry.get("disabled") == Some(&Value::Bool(true))
        || entry.get("enabled") == Some(&Value::Bool(false));
    let mut server = json!({ "name": name });
    if let Some(command) = entry.get("command").and_then(Value::as_str) {
        let args: Vec<&str> = entry
            .get("args")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let env = variables(entry.get("env"), &mut values_to_enter, str::to_owned);
        server["transport"] =
            json!({ "type": "stdio", "command": command, "args": args, "env": env });
    } else {
        let url = ["url", "serverUrl", "httpUrl"]
            .iter()
            .find_map(|key| entry.get(*key).and_then(Value::as_str))?;
        if entry.get("type").and_then(Value::as_str) == Some("sse") {
            server["unsupported"] = Value::from("sse");
        } else {
            let headers = variables(entry.get("headers"), &mut values_to_enter, |header| {
                format!("{header} header")
            });
            server["transport"] = json!({ "type": "http", "url": url, "headers": headers });
        }
    }
    server["valuesToEnter"] = json!(values_to_enter);
    server["dropped"] = json!(dropped);
    server["_disabled"] = Value::Bool(disabled);
    if let Some(project) = project {
        server["_project"] = Value::from(project);
    }
    Some(server)
}

fn json_servers(servers: Option<&Value>, project: Option<&str>) -> Vec<Value> {
    servers
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(name, entry)| json_entry(name, entry, project))
        .collect()
}

const CODEX_KEYS: [&str; 9] = [
    "command",
    "args",
    "env",
    "env_vars",
    "url",
    "bearer_token_env_var",
    "http_headers",
    "env_http_headers",
    "enabled",
];

/// A minimal reader for Codex's `[mcp_servers.<name>]` tables: string, bool and string-array keys.
fn codex_toml_servers(text: &str) -> Vec<Value> {
    let mut tables: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut current: Option<(String, Option<String>)> = None;
    for raw in text.lines() {
        let line = raw.split(" #").next().unwrap_or_default().trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            current = header.strip_prefix("mcp_servers.").map(|rest| {
                let mut parts = rest.splitn(2, '.');
                let name = parts
                    .next()
                    .unwrap_or_default()
                    .trim_matches('"')
                    .to_owned();
                (name, parts.next().map(str::to_owned))
            });
            continue;
        }
        let Some((name, sub)) = &current else {
            continue;
        };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim().trim_matches('"'), value.trim());
        let parsed = if value == "true" || value == "false" {
            Value::Bool(value == "true")
        } else if let Some(inner) = value
            .strip_prefix('[')
            .and_then(|value| value.strip_suffix(']'))
        {
            Value::Array(
                inner
                    .split(',')
                    .map(|item| item.trim().trim_matches('"'))
                    .filter(|item| !item.is_empty())
                    .map(Value::from)
                    .collect(),
            )
        } else if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
            Value::from(&value[1..value.len() - 1])
        } else {
            continue;
        };
        let table = tables.entry(name.clone()).or_default();
        match sub {
            Some(sub) => {
                if let Value::Object(nested) = table.entry(sub.clone()).or_insert_with(|| json!({}))
                {
                    nested.insert(key.to_owned(), parsed);
                }
            }
            None => {
                table.insert(key.to_owned(), parsed);
            }
        }
    }
    tables
        .into_iter()
        .filter_map(|(name, entry)| {
            let mut values_to_enter = Vec::new();
            let dropped: Vec<String> = entry.keys().filter(|key| !CODEX_KEYS.contains(&key.as_str())).cloned().collect();
            let mut server = json!({ "name": name });
            if let Some(command) = entry.get("command").and_then(Value::as_str) {
                let env = variables(entry.get("env"), &mut values_to_enter, str::to_owned);
                server["transport"] = json!({ "type": "stdio", "command": command, "args": entry.get("args").cloned().unwrap_or_else(|| json!([])), "env": env });
            } else {
                let url = entry.get("url").and_then(Value::as_str)?;
                let mut headers = variables(entry.get("http_headers"), &mut values_to_enter, |header| format!("{header} header"));
                if let Some(variable) = entry.get("bearer_token_env_var").and_then(Value::as_str) {
                    headers.push(json!({ "name": "Authorization", "value": format!("Bearer ${{{variable}}}"), "sensitive": false }));
                }
                server["transport"] = json!({ "type": "http", "url": url, "headers": headers });
            }
            server["valuesToEnter"] = json!(values_to_enter);
            server["dropped"] = json!(dropped);
            server["_disabled"] = Value::Bool(entry.get("enabled") == Some(&Value::Bool(false)));
            Some(server)
        })
        .collect()
}

// reason: one handler table or one linear sequence; splitting it scatters the order.
#[allow(clippy::too_many_lines)]
fn agent_mcp_servers() -> Value {
    let Some(home) = home_dir() else {
        return json!({ "servers": [] });
    };
    let tilde = |path: &Path| {
        path.strip_prefix(&home).map_or_else(
            |_| path.display().to_string(),
            |rest| format!("~/{}", rest.display()),
        )
    };
    let claude_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.clone(), PathBuf::from);
    let files: Vec<(&str, &str, PathBuf)> = vec![
        ("Claude", "claudeAgent", claude_dir.join(".claude.json")),
        (
            "Codex",
            "codex",
            config_dir("CODEX_HOME", ".codex")
                .unwrap_or_default()
                .join("config.toml"),
        ),
        (
            "Grok Build",
            "cursor",
            config_dir("CURSOR_CONFIG_DIR", ".cursor")
                .unwrap_or_default()
                .join("mcp.json"),
        ),
        (
            "Kiro",
            "kiro",
            home.join(".kiro").join("settings").join("mcp.json"),
        ),
        (
            "Antigravity",
            "antigravity",
            home.join(".gemini")
                .join("antigravity")
                .join("mcp_config.json"),
        ),
        (
            "fx",
            "fx",
            config_dir("FX_HOME", ".fx")
                .unwrap_or_default()
                .join("mcp.json"),
        ),
    ];
    let mut merged: Vec<(String, Value)> = Vec::new();
    for (agent, driver, path) in files {
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let servers = if driver == "codex" {
            codex_toml_servers(&text)
        } else {
            let Ok(file) = serde_json::from_str::<Value>(&strip_jsonc(&text)) else {
                continue;
            };
            let mut servers = json_servers(file.get("mcpServers"), None);
            if driver == "claudeAgent" {
                for (folder, project) in file
                    .get("projects")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    servers.extend(json_servers(project.get("mcpServers"), Some(folder)));
                }
            }
            servers
        };
        for mut server in servers {
            let disabled = server
                .get("_disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let project = server
                .get("_project")
                .and_then(Value::as_str)
                .map(|project| tilde(Path::new(project)));
            if let Value::Object(object) = &mut server {
                object.remove("_disabled");
                object.remove("_project");
            }
            let mut source = json!({ "agent": agent, "driver": driver, "file": tilde(&path) });
            if let Some(project) = project {
                source["project"] = Value::from(project);
            }
            if disabled {
                source["disabled"] = Value::Bool(true);
            }
            let key = json!([
                server.get("name"),
                server.get("transport"),
                server.get("unsupported")
            ])
            .to_string();
            if let Some((_, existing)) = merged.iter_mut().find(|(existing, _)| *existing == key) {
                {
                    if let Some(Value::Array(sources)) = existing.get_mut("sources") {
                        sources.push(source);
                    }
                    let dropped: Vec<Value> = server
                        .get("dropped")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if let Some(Value::Array(existing_dropped)) = existing.get_mut("dropped") {
                        for setting in dropped {
                            if !existing_dropped.contains(&setting) {
                                existing_dropped.push(setting);
                            }
                        }
                    }
                }
            } else {
                server["sources"] = json!([source]);
                merged.push((key, server));
            }
        }
    }
    json!({ "servers": merged.into_iter().map(|(_, server)| server).collect::<Vec<_>>() })
}

fn register_sessions_cloud_tools(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let scan_ctx = Arc::clone(ctx);
    let import_ctx = Arc::clone(ctx);
    let tools_ctx = Arc::clone(ctx);
    router
        .typed_unary("agentSessions.scan", move |_context, _input: Map<String, Value>| {
            let ctx = Arc::clone(&scan_ctx);
            async move { agent_sessions_scan(&ctx).await }
        })
        .typed_unary("agentSessions.import", move |_context, input: AgentSessionImportInput| {
            let ctx = Arc::clone(&import_ctx);
            async move { agent_sessions_import(&ctx, input).await }
        })
        .typed_unary("cloud.getRelayClientStatus", |_context, _input: Map<String, Value>| async move {
            blocking(relay_client_status).await
        })
        .typed_stream("cloud.installRelayClient", |_context, _input: Map<String, Value>| {
            futures_util::stream::once(async { blocking(relay_client_status).await }).flat_map(|status| {
                let events: Vec<Result<Value, RpcFailure>> = match status {
                    Err(failure) => vec![Err(failure)],
                    Ok(status) if status["status"] == "available" => vec![
                        Ok(json!({ "type": "progress", "stage": "checking" })),
                        Ok(json!({ "type": "complete", "status": status })),
                    ],
                    Ok(status) if status["status"] == "unsupported" => vec![
                        Ok(json!({ "type": "progress", "stage": "checking" })),
                        Err(tagged_fail("RelayClientInstallFailedError", json!({
                            "reason": "unsupported_platform",
                            "message": "T3 Connect has no relay client for this platform.",
                        }))),
                    ],
                    Ok(_) => vec![
                        Ok(json!({ "type": "progress", "stage": "checking" })),
                        Err(tagged_fail("RelayClientInstallFailedError", json!({
                            "reason": "download_failed",
                            "message": "This environment cannot download the relay client; install cloudflared or set T3_RELAY_CLIENT_PATH.",
                        }))),
                    ],
                };
                futures_util::stream::iter(events)
            })
        })
        .typed_unary("tools.list", move |_context, input: ToolsListInput| {
            let ctx = Arc::clone(&tools_ctx);
            async move { tools_list(&ctx, input).await }
        })
        .typed_unary("tools.agentMcpServers", |_context, _input: Map<String, Value>| async move {
            blocking(agent_mcp_servers).await
        })
}

// ── Standalone requests ──────────────────────────────────────────────

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct LaunchEditorInput {
    cwd: String,
    editor: String,
    #[serde(default)]
    position: Option<EditorPosition>,
    #[serde(default)]
    project_root: Option<String>,
    #[serde(default)]
    reveal: Option<bool>,
}

#[derive(Debug, serde::Deserialize)]
struct EditorPosition {
    #[serde(default)]
    line: Option<u64>,
    #[serde(default)]
    column: Option<u64>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoveWorkspaceInput {
    thread_id: String,
    target: MoveTarget,
}

#[derive(Debug, serde::Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
enum MoveTarget {
    Project {
        #[serde(rename = "projectId")]
        project_id: String,
    },
    Scratch,
    Directory {
        path: String,
    },
    ProjectDirectory {
        #[allow(dead_code)]
        // reason: repairing a project folder is the project owner's operation; only refused here.
        path: String,
    },
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct TurnItemAnswerInput {
    thread_id: String,
    turn_item_id: String,
    answer: Value,
    #[serde(default)]
    include_conversation: Option<bool>,
}

/// `[command, args]` per editor: the `EDITORS` table of `editor.ts`.
fn editor_commands(
    editor: &str,
) -> Option<(
    &'static [&'static str],
    &'static [&'static str],
    &'static str,
)> {
    Some(match editor {
        "cursor" => (&["cursor"], &["--classic"], "goto"),
        "trae" => (&["trae"], &[], "goto"),
        "kiro" => (&["kiro"], &["ide"], "goto"),
        "vscode" => (&["code"], &[], "goto"),
        "vscode-insiders" => (&["code-insiders"], &[], "goto"),
        "vscodium" => (&["codium"], &[], "goto"),
        "zed" => (&["zed", "zeditor"], &[], "direct-path"),
        "antigravity" => (&["antigravity-ide", "agy-ide"], &[], "goto"),
        "idea" => (&["idea"], &[], "line-column"),
        "aqua" => (&["aqua"], &[], "line-column"),
        "clion" => (&["clion"], &[], "line-column"),
        "datagrip" => (&["datagrip"], &[], "line-column"),
        "dataspell" => (&["dataspell"], &[], "line-column"),
        "goland" => (&["goland"], &[], "line-column"),
        "phpstorm" => (&["phpstorm"], &[], "line-column"),
        "pycharm" => (&["pycharm"], &[], "line-column"),
        "rider" => (&["rider"], &[], "line-column"),
        "rubymine" => (&["rubymine"], &[], "line-column"),
        "rustrover" => (&["rustrover"], &[], "line-column"),
        "webstorm" => (&["webstorm"], &[], "line-column"),
        "file-manager" => (&["xdg-open"], &[], "direct-path"),
        "devin" => (&["devin-desktop"], &[], "goto"),
        _ => return None,
    })
}

/// TS `expandHomePath`: clients send `~/` host paths as written, and launches run without a shell.
fn expand_home_path(value: &str) -> PathBuf {
    match (value, home_dir()) {
        ("~", Some(home)) => home,
        (value, Some(home)) if value.starts_with("~/") => home.join(&value[2..]),
        (value, _) => PathBuf::from(value),
    }
}

/// An absolute, existing local path for an editor launch. URLs (`https://`, `file://`, ...),
/// relative paths and anything that could read as an option are refused.
fn launch_target(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() || raw.contains(['\n', '\r', '"', '\0']) || raw.contains("://") {
        return None;
    }
    let path = expand_home_path(raw);
    let text = path.to_str()?;
    if !path.is_absolute() || text.starts_with('-') || !path.exists() {
        return None;
    }
    Some(path)
}

/// Shows `target` selected in the desktop file manager; `false` when no file manager answered.
fn reveal_in_file_manager(target: &Path) -> bool {
    if cfg!(target_os = "macos") {
        let mut command = tokio::process::Command::new("open");
        command.arg("-R").arg(target);
        return run_bounded_blocking(command, EDITOR_REVEAL_TIMEOUT, 4096)
            .is_ok_and(|output| output.status.success());
    }
    let (Some(_), Ok(uri)) = (
        executable_on_path("gdbus"),
        url::Url::from_file_path(target),
    ) else {
        return false;
    };
    let mut command = tokio::process::Command::new("gdbus");
    command.args([
        "call",
        "--session",
        "--dest",
        "org.freedesktop.FileManager1",
        "--object-path",
        "/org/freedesktop/FileManager1",
        "--method",
        "org.freedesktop.FileManager1.ShowItems",
        // File URLs percent-encode the quotes and backslashes GVariant would interpret.
        &format!("[\"{uri}\"]"),
        "",
    ]);
    run_bounded_blocking(command, EDITOR_REVEAL_TIMEOUT, 4096)
        .is_ok_and(|output| output.status.success())
}

/// What the file manager opens when no reveal API answered: the target's folder. Never the file
/// itself, which `xdg-open` would hand to its default handler (running a script, say).
fn reveal_fallback_target(target: &Path) -> &Path {
    target.parent().unwrap_or(target)
}

/// The editor arguments after its base args (TS `resolveCommandEditorArgs`).
fn editor_target_args(
    style: &str,
    target: &str,
    is_directory: bool,
    project_root: Option<&str>,
    position: Option<&EditorPosition>,
) -> Vec<String> {
    let line = position.and_then(|position| position.line);
    let column = position.and_then(|position| position.column);
    let positioned = |line: u64| match column {
        Some(column) => format!("{target}:{line}:{column}"),
        None => format!("{target}:{line}"),
    };
    match (style, line) {
        // An existing folder wins over a position, in a new window so the last one is kept.
        ("goto", _) if is_directory => vec!["--new-window".to_owned(), target.to_owned()],
        // VS Code splits every numeric colon segment, including ones inside the file name.
        ("goto", Some(_))
            if target
                .split(':')
                .any(|segment| segment.parse::<f64>().is_ok()) =>
        {
            vec![target.to_owned()]
        }
        ("goto", Some(line)) => vec!["--goto".to_owned(), positioned(line)],
        ("line-column", Some(line)) => {
            let mut args: Vec<String> = project_root.map(str::to_owned).into_iter().collect();
            args.extend(["--line".to_owned(), line.to_string()]);
            // JetBrains IDEs count `--column` from 0; targets count columns from 1.
            if let Some(column) = column {
                args.extend(["--column".to_owned(), column.saturating_sub(1).to_string()]);
            }
            args.push(target.to_owned());
            args
        }
        ("direct-path", Some(line)) => vec![positioned(line)],
        _ => vec![target.to_owned()],
    }
}

fn open_in_editor(input: &LaunchEditorInput) -> Result<Value, RpcFailure> {
    let Some((commands, base_args, style)) = editor_commands(&input.editor) else {
        return Err(tagged_fail(
            "ExternalLauncherUnknownEditorError",
            json!({ "editor": input.editor }),
        ));
    };
    let unsupported = || {
        tagged_fail(
            "ExternalLauncherUnsupportedTargetError",
            json!({ "editor": input.editor }),
        )
    };
    let reveal = input.editor == "file-manager" && input.reveal == Some(true);
    let Some(target) = launch_target(&input.cwd) else {
        if reveal && !input.cwd.contains("://") {
            return Err(tagged_fail(
                "ExternalLauncherRevealTargetMissingError",
                json!({ "editor": input.editor, "target": input.cwd }),
            ));
        }
        return Err(unsupported());
    };
    let project_root = match input.project_root.as_deref() {
        Some(raw) => Some(launch_target(raw).ok_or_else(unsupported)?),
        None => None,
    };
    let target_text = target.display().to_string();
    if reveal {
        if reveal_in_file_manager(&target) {
            return Ok(Value::Null);
        }
        let folder = reveal_fallback_target(&target).display().to_string();
        return spawn_editor(input, &target_text, commands, &[folder]);
    }
    let mut args: Vec<String> = base_args.iter().map(|arg| (*arg).to_owned()).collect();
    args.extend(editor_target_args(
        style,
        &target_text,
        style == "goto" && target.is_dir(),
        project_root.as_ref().and_then(|root| root.to_str()),
        input.position.as_ref(),
    ));
    spawn_editor(input, &target_text, commands, &args)
}

/// Starts the first installed `commands` entry with `args`, detached from this request.
fn spawn_editor(
    input: &LaunchEditorInput,
    target: &str,
    commands: &[&str],
    args: &[String],
) -> Result<Value, RpcFailure> {
    let Some(command) = commands
        .iter()
        .find_map(|command| executable_on_path(command))
    else {
        return Err(tagged_fail(
            "ExternalLauncherCommandNotFoundError",
            json!({ "editor": input.editor, "command": commands.first().copied().unwrap_or_default() }),
        ));
    };
    let mut child = std::process::Command::new(&command)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| {
            tagged_fail(
                "ExternalLauncherEditorSpawnError",
                json!({
                    "command": command.display().to_string(),
                    "args": args,
                    "cause": error.to_string(),
                    "editor": input.editor,
                    "target": target,
                }),
            )
        })?;
    // Reaped off-thread so a long-lived editor process never lingers as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(Value::Null)
}

fn dispatch_error(message: &str) -> RpcFailure {
    tagged_fail(
        "OrchestrationDispatchCommandError",
        json!({ "message": message }),
    )
}

async fn move_workspace(
    ctx: &Arc<ServerContext>,
    dispatch: Option<&RpcHandler>,
    context: &RpcRequestContext,
    input: MoveWorkspaceInput,
) -> Result<Value, RpcFailure> {
    let thread = read_thread(ctx, &input.thread_id)
        .await?
        .filter(|thread| !thread.archived)
        .ok_or_else(|| dispatch_error("Thread is unavailable."))?;
    let relationship = thread
        .payload
        .pointer("/lineage/relationshipToParent")
        .and_then(Value::as_str);
    let handoff = thread
        .payload
        .pointer("/handoff/state")
        .and_then(Value::as_str);
    if relationship == Some("subagent")
        || matches!(handoff, Some("pending" | "departing" | "departed"))
    {
        return Err(dispatch_error("This thread cannot change workspace."));
    }
    let current_worktree = thread
        .payload
        .get("worktreePath")
        .cloned()
        .unwrap_or(Value::Null);
    let (project_id, directory) = match input.target {
        MoveTarget::Project { project_id } => (project_id, None),
        MoveTarget::Scratch => {
            return Err(dispatch_error("Could not open No project."));
        }
        MoveTarget::Directory { path } => (
            thread.project_id.clone(),
            Some(non_blank(&path, "target.path")?),
        ),
        MoveTarget::ProjectDirectory { .. } => {
            return Err(dispatch_error(
                "This thread does not use the project directory.",
            ));
        }
    };
    let project = read_project(ctx, &project_id)
        .await?
        .filter(|project| project.archived_at.is_none())
        .ok_or_else(|| dispatch_error("The destination project is unavailable."))?;
    let worktree_path = match directory {
        Some(path) => {
            if !Path::new(&path).is_absolute() {
                return Err(dispatch_error(
                    "Enter an absolute path on the thread's machine.",
                ));
            }
            let real = std::fs::canonicalize(&path)
                .ok()
                .filter(|real| real.is_dir())
                .ok_or_else(|| {
                    dispatch_error(&format!("The destination directory is unavailable: {path}"))
                })?;
            Value::from(real.display().to_string())
        }
        None => Value::Null,
    };
    let cwd = worktree_path
        .as_str()
        .map_or_else(|| project.workspace_root.clone(), str::to_owned);
    let mut nonce = [0_u8; 8];
    getrandom::fill(&mut nonce).map_err(defect)?;
    let command = json!({
        "type": "thread.workspace.move",
        "commandId": format!("thread-workspace-move:{}", hex::encode(nonce)),
        "threadId": input.thread_id,
        "projectId": project_id,
        "worktreePath": worktree_path,
        "expectedProjectId": thread.project_id,
        "expectedWorktreePath": current_worktree,
    });
    call_registered(dispatch, context, command).await?;
    Ok(json!({ "projectId": project_id, "cwd": cwd }))
}

/// A waiting card of `kind` in `thread_id`, with its payload.
async fn waiting_card(
    ctx: &ServerContext,
    thread_id: &str,
    item_id: &str,
    kind: &str,
) -> Result<Option<(String, Value)>, String> {
    let (thread, item, kind) = (thread_id.to_owned(), item_id.to_owned(), kind.to_owned());
    ctx.pool
        .read(move |conn| {
            let row = conn.query_row(
                "SELECT status, payload_json FROM orchestration_v2_projection_turn_items \
                 WHERE turn_item_id = ?1 AND thread_id = ?2 AND type = ?3",
                [&item, &thread, &kind],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            );
            match row {
                Ok((status, payload)) => Ok(Some((
                    status,
                    serde_json::from_str(&payload).unwrap_or(Value::Null),
                ))),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(other) => Err(t3_sqlite::error::SqliteError::Sqlite(other)),
            }
        })
        .await
        .map_err(|error| error.to_string())
}

/// Settles a waiting card's projection row with `status` and the payload field `field`.
async fn settle_card(
    ctx: &ServerContext,
    item_id: &str,
    field: &str,
    status: &str,
) -> Result<bool, String> {
    let (item, field, status, now) = (
        item_id.to_owned(),
        format!("$.{field}"),
        status.to_owned(),
        iso_now(),
    );
    ctx.pool
        .write(move |conn| {
            let changed = conn.execute(
                "UPDATE orchestration_v2_projection_turn_items SET status = 'completed', updated_at = ?1, \
                 payload_json = json_set(payload_json, ?2, ?3) WHERE turn_item_id = ?4 AND status = 'waiting'",
                rusqlite::params![now, field, status, item],
            )?;
            Ok(changed == 1)
        })
        .await
        .map_err(|error| error.to_string())
}

async fn answer_feedback(
    ctx: &ServerContext,
    input: TurnItemAnswerInput,
) -> Result<Value, RpcFailure> {
    let fail = |reason: &str| tagged_fail("AgentFeedbackRequestError", json!({ "reason": reason }));
    let answer = input.answer.as_str().unwrap_or_default();
    if !matches!(answer, "send" | "decline") {
        return Err(defect("Invalid payload: answer must be send or decline"));
    }
    let card = waiting_card(
        ctx,
        &input.thread_id,
        &input.turn_item_id,
        "feedback_request",
    )
    .await
    .map_err(|_| fail("load_failed"))?;
    let Some((status, payload)) = card else {
        return Err(fail("not_found"));
    };
    let report_id = input
        .turn_item_id
        .strip_prefix("feedback-request:")
        .map(str::to_owned);
    let Some(report_id) = report_id.filter(|_| {
        payload
            .get("feedbackStatus")
            .and_then(Value::as_str)
            .is_some()
    }) else {
        return Err(fail("not_found"));
    };
    if status != "waiting"
        || payload.get("feedbackStatus").and_then(Value::as_str) != Some("pending")
    {
        return Err(fail("already_answered"));
    }
    if answer == "send" {
        let preview = payload.get("preview").cloned().unwrap_or(Value::Null);
        let trace = if input.include_conversation == Some(true) {
            payload
                .get("conversationTrace")
                .cloned()
                .or_else(|| preview.get("trace").cloned())
        } else {
            preview.get("trace").cloned()
        };
        let text = |key: &str| {
            preview
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let row = (
            report_id,
            input.thread_id.clone(),
            text("kind"),
            text("subject"),
            text("expected"),
            text("actual"),
            text("workaround"),
            trace
                .filter(|trace| !trace.is_null())
                .map(|trace| trace.to_string()),
            iso_now(),
        );
        ctx.pool
            .write(move |conn| {
                let (id, thread, kind, subject, expected, actual, workaround, trace, created) = row;
                conn.execute(
                    "INSERT OR IGNORE INTO agent_feedback (id, thread_id, kind, subject, expected, actual, workaround, \
                     trace, user_requested, source, sent, created_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, 'mcp', 0, ?9)",
                    rusqlite::params![id, thread, kind, subject, expected, actual, workaround, trace, created],
                )?;
                Ok(())
            })
            .await
            .map_err(|_| fail("record_failed"))?;
    }
    // Reports stay on this machine (no telemetry sink), so a sent card reads as not sent.
    let settled_status = if answer == "decline" {
        "declined"
    } else {
        "cancelled"
    };
    if !settle_card(ctx, &input.turn_item_id, "feedbackStatus", settled_status)
        .await
        .map_err(|_| fail("record_failed"))?
    {
        return Err(fail("already_answered"));
    }
    Ok(Value::Null)
}

async fn answer_secret(
    ctx: &ServerContext,
    input: TurnItemAnswerInput,
) -> Result<Value, RpcFailure> {
    let fail = |reason: &str| tagged_fail("SecretRequestError", json!({ "reason": reason }));
    let kind = input
        .answer
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    match kind.as_str() {
        "decline" => {}
        "save" => {
            let secret_ok = input
                .answer
                .get("secret")
                .and_then(Value::as_str)
                .is_some_and(|secret| !t3_contracts::js::js_trim(secret).is_empty());
            let values_ok = input
                .answer
                .get("values")
                .and_then(Value::as_object)
                .is_some_and(|values| {
                    values.values().all(|value| {
                        value
                            .as_str()
                            .is_some_and(|value| !t3_contracts::js::js_trim(value).is_empty())
                    })
                });
            if !secret_ok && !values_ok {
                return Err(defect("Invalid payload: a saved secret must not be blank"));
            }
        }
        "reference" => return Err(fail("reference_unreadable")),
        _ => return Err(defect("Invalid payload: answer.type")),
    }
    let card = waiting_card(ctx, &input.thread_id, &input.turn_item_id, "secret_request")
        .await
        .map_err(|_| fail("load_failed"))?;
    let Some((status, payload)) = card else {
        return Err(fail("not_found"));
    };
    if status != "waiting" {
        return Err(fail("already_answered"));
    }
    if kind == "save" {
        let fields: Vec<String> = payload
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|field| field.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let given: Vec<String> = input
            .answer
            .get("values")
            .and_then(Value::as_object)
            .map(|values| values.keys().cloned().collect())
            .unwrap_or_default();
        let mismatch = if fields.is_empty() {
            !given.is_empty()
        } else {
            given.len() != fields.len() || !fields.iter().all(|field| given.contains(field))
        };
        if mismatch {
            return Err(fail("fields_mismatch"));
        }
        // The secret is held for the requesting agent only through its live run, which this
        // environment's provider drivers cannot hand a SecretRef to.
        settle_card(ctx, &input.turn_item_id, "secretStatus", "cancelled")
            .await
            .map_err(|_| fail("record_failed"))?;
        return Err(fail("agent_stopped"));
    }
    if !settle_card(ctx, &input.turn_item_id, "secretStatus", "declined")
        .await
        .map_err(|_| fail("record_failed"))?
    {
        return Err(fail("already_answered"));
    }
    Ok(Value::Null)
}

fn register_standalone(
    router: RpcRouter,
    ctx: &Arc<ServerContext>,
    hub: &Arc<Wave4eHub>,
) -> RpcRouter {
    let dispatch = router
        .get("orchestration.dispatchCommand")
        .cloned()
        .map(Arc::new);
    let guest_ctx = Arc::clone(ctx);
    let move_ctx = Arc::clone(ctx);
    let feedback_ctx = Arc::clone(ctx);
    let secret_ctx = Arc::clone(ctx);
    let setup_hub = Arc::clone(hub);
    router
        .typed_unary(
            "guestShare.create",
            move |_context, input: ThreadIdInput| {
                let ctx = Arc::clone(&guest_ctx);
                async move {
                    let fail = |reason: &str| {
                        tagged_fail("GuestShareCreateError", json!({ "reason": reason }))
                    };
                    let enabled = settings(&ctx)
                        .await?
                        .get("guestSharingEnabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if !enabled {
                        return Err::<Value, _>(fail("disabled"));
                    }
                    let thread = read_thread(&ctx, &input.thread_id)
                        .await
                        .map_err(|_| fail("read_failed"))?;
                    match thread {
                        None => Err(fail("thread_unavailable")),
                        Some(thread) if thread.archived => Err(fail("thread_unavailable")),
                        // Guest links are served through the T3 Connect tunnel, which this server does not run.
                        Some(_) => Err(fail("connect_unavailable")),
                    }
                }
            },
        )
        .typed_unary(
            "shell.openInEditor",
            |_context, input: LaunchEditorInput| async move {
                blocking(move || open_in_editor(&input)).await?
            },
        )
        .typed_unary(
            "threads.moveWorkspace",
            move |context: RpcRequestContext, input: MoveWorkspaceInput| {
                let ctx = Arc::clone(&move_ctx);
                let dispatch = dispatch.clone();
                async move { move_workspace(&ctx, dispatch.as_deref(), &context, input).await }
            },
        )
        .typed_unary(
            "worktreeSetup.cancel",
            move |_context, input: ThreadIdInput| {
                let hub = Arc::clone(&setup_hub);
                async move {
                    Ok::<_, RpcFailure>(
                        json!({ "cancelled": hub.cancel_worktree_setup(&input.thread_id) }),
                    )
                }
            },
        )
        .typed_unary(
            "agentFeedback.answerRequest",
            move |_context, input: TurnItemAnswerInput| {
                let ctx = Arc::clone(&feedback_ctx);
                async move { answer_feedback(&ctx, input).await }
            },
        )
        .typed_unary(
            "secrets.answerRequest",
            move |_context, input: TurnItemAnswerInput| {
                let ctx = Arc::clone(&secret_ctx);
                async move { answer_secret(&ctx, input).await }
            },
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clone_urls_admit_only_network_transports() {
        for good in [
            "https://github.com/o/r.git",
            "http://example.com/r",
            "ssh://git@host/o/r",
            "git@github.com:o/r.git",
        ] {
            assert!(validate_clone_url(good).is_ok(), "case {good}");
        }
        for bad in [
            "ext::sh -c touch% /tmp/pwned",
            "--upload-pack=touch /tmp/x",
            "-u",
            "file:///etc",
            "/etc/passwd",
            "../repo",
            "git@-oProxyCommand=x:o/r",
            "git@host:../../etc",
            "https://host/a b",
            "fd::17",
        ] {
            assert!(validate_clone_url(bad).is_err(), "case {bad}");
        }
    }

    #[test]
    fn relative_paths_never_escape_or_read_as_options() {
        assert_eq!(checked_relative_path("src/main.rs"), Some("src/main.rs"));
        for bad in ["../x", "/etc/passwd", "-p", "a/../../b", "", "a\0b"] {
            assert_eq!(checked_relative_path(bad), None, "case {bad:?}");
        }
    }

    #[test]
    fn pull_request_references_parse() {
        assert_eq!(pull_request_number("#42"), Some(42));
        assert_eq!(pull_request_number("7"), Some(7));
        assert_eq!(
            pull_request_number("https://github.com/o/r/pull/99/files"),
            Some(99)
        );
        assert_eq!(pull_request_number("0"), None);
        assert_eq!(pull_request_number("javascript:alert(1)"), None);
    }

    #[test]
    fn clone_progress_lines_map_to_stages() {
        assert_eq!(
            clone_progress("Receiving objects:  45% (9/20)"),
            Some(("receiving", Some(45)))
        );
        assert_eq!(
            clone_progress("remote: Counting objects: 100% (3/3), done."),
            Some(("counting", Some(100)))
        );
        assert_eq!(
            clone_progress("Resolving deltas:   0% (0/1)"),
            Some(("resolving", Some(0)))
        );
        assert_eq!(clone_progress("Cloning into 'x'..."), None);
    }

    #[test]
    fn codex_toml_tables_become_servers() {
        let servers = codex_toml_servers(
            "[mcp_servers.docs]\ncommand = \"npx\"\nargs = [\"-y\", \"docs\"]\n\n[mcp_servers.docs.env]\nTOKEN = \"sk-1\"\n\n[mcp_servers.web]\nurl = \"https://x/mcp\"\nbearer_token_env_var = \"WEB_TOKEN\"\nenabled = false\n",
        );
        assert_eq!(servers.len(), 2);
        assert_eq!(servers[0]["transport"]["command"], "npx");
        assert_eq!(servers[0]["valuesToEnter"], json!(["TOKEN"]));
        assert_eq!(servers[0]["transport"]["env"][0]["sensitive"], true);
        assert_eq!(
            servers[1]["transport"]["headers"][0]["value"],
            "Bearer ${WEB_TOKEN}"
        );
        assert_eq!(servers[1]["_disabled"], true);
    }

    #[test]
    fn jsonc_comments_and_trailing_commas_are_stripped() {
        let parsed: Value = serde_json::from_str(&strip_jsonc(
            "{ // c\n \"a\": \"//x\", /* b */ \"c\": [1,],\n}",
        ))
        .expect("jsonc");
        assert_eq!(parsed, json!({ "a": "//x", "c": [1] }));
    }

    #[test]
    fn editor_args_match_the_ts_launch_styles() {
        let at = |line, column| EditorPosition {
            line: Some(line),
            column,
        };
        assert_eq!(
            editor_target_args(
                "line-column",
                "/p/a.rs",
                false,
                Some("/p"),
                Some(&at(4, Some(1)))
            ),
            ["/p", "--line", "4", "--column", "0", "/p/a.rs"],
            "case JetBrains columns count from 0 and get the project root"
        );
        assert_eq!(
            editor_target_args("line-column", "/p/a.rs", false, None, Some(&at(4, Some(9)))),
            ["--line", "4", "--column", "8", "/p/a.rs"]
        );
        assert_eq!(
            editor_target_args("goto", "/p", true, None, Some(&at(4, None))),
            ["--new-window", "/p"],
            "case a folder opens in a new window"
        );
        assert_eq!(
            editor_target_args("goto", "/p/a.rs", false, None, Some(&at(4, Some(2)))),
            ["--goto", "/p/a.rs:4:2"]
        );
        assert_eq!(
            editor_target_args("goto", "/p/notes:12", false, None, Some(&at(4, None))),
            ["/p/notes:12"],
            "case VS Code would split the numeric segment, so the path stays literal"
        );
        assert_eq!(
            editor_target_args("direct-path", "/p/a.rs", false, None, None),
            ["/p/a.rs"]
        );
    }

    #[test]
    fn launch_targets_are_absolute_existing_local_paths() {
        let folder = tempfile::tempdir().expect("tempdir");
        let file = folder.path().join("a.sh");
        std::fs::write(&file, "#!/bin/sh\n").expect("file");
        assert_eq!(
            launch_target(&file.display().to_string()),
            Some(file.clone())
        );
        for refused in [
            "https://evil.example/x",
            "file:///etc/passwd",
            "vscode://open?x",
            "relative",
            "-rf",
            "--goto",
            "/definitely/missing/t3",
            "",
        ] {
            assert_eq!(launch_target(refused), None, "case {refused}");
        }
        if let Some(home) = home_dir().filter(|home| home.is_dir()) {
            assert_eq!(launch_target("~"), Some(home));
        }
        assert_eq!(reveal_fallback_target(&file), folder.path());
    }

    #[test]
    fn clone_urls_are_redacted_for_clients_and_git_output() {
        assert_eq!(
            redact_remote_url("https://user:pass@github.com/o/r.git?token=x"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            redact_remote_url("git@github.com:o/r.git"),
            "git@github.com:o/r.git"
        );
        let line = redact_url_credentials(
            "fatal: unable to access 'https://u:p@host/r.git/?t=secret': 403",
        );
        assert!(
            !line.contains("u:p") && !line.contains("secret"),
            "case {line}"
        );
        assert!(validate_clone_url("ssh://-oProxyCommand=x@host/o/r").is_err());
        assert!(validate_clone_url("ssh://git@host/o/r").is_ok());
    }

    #[test]
    fn jira_sites_are_parsed_as_origins() {
        assert_eq!(
            jira_site_host("team.atlassian.net").as_deref(),
            Some("team.atlassian.net")
        );
        assert_eq!(
            jira_site_host("https://Team.atlassian.net/").as_deref(),
            Some("team.atlassian.net")
        );
        for refused in [
            "https://evil.example/.atlassian.net",
            "https://evil.example?.atlassian.net",
            "https://u@team.atlassian.net",
            "http://team.atlassian.net",
            "https://team.atlassian.net:8443",
            ".atlassian.net",
            "https://team.atlassian.net.evil.example",
        ] {
            assert_eq!(jira_site_host(refused), None, "case {refused}");
        }
    }

    #[test]
    fn private_writes_hold_folders_owner_only_and_leave_no_temp() {
        use std::os::unix::fs::PermissionsExt as _;
        let state = tempfile::tempdir().expect("tempdir");
        let root = state.path().join("secrets");
        let path = root.join("issue-trackers").join("linear.json");
        write_private(&root, &path, b"{}").expect("write");
        write_private(&root, &path, b"{\"v\":2}").expect("overwrite");
        let mode =
            |path: &Path| std::fs::metadata(path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&root.join("issue-trackers")), 0o700);
        assert_eq!(mode(&path), 0o600);
        assert_eq!(
            std::fs::read_dir(root.join("issue-trackers"))
                .expect("list")
                .count(),
            1
        );
        assert!(write_private(&root, &state.path().join("elsewhere.json"), b"x").is_err());
    }
}
