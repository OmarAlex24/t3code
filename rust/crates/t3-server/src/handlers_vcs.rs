//! `vcs.*` RPCs over `t3_git::vcs` (lane F3-03).
//!
//! The nine methods `packages/contracts/src/rpc.ts` exposes under the `vcs` group:
//! `vcs.refreshStatus`, `vcs.refreshBranch`, `vcs.listRefs`, `vcs.createWorktree`,
//! `vcs.removeWorktree`, `vcs.createRef`, `vcs.switchRef`, `vcs.init` and `vcs.pull`.
//! Each one runs its `git` calls on the blocking pool so the async runtime stays responsive, and
//! a typed `GitCommandError` answers as an `Exit` failure with a `Fail` cause.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use t3_git::vcs::CreateRefInput;
use t3_git::vcs::CreateWorktreeInput;
use t3_git::vcs::ListRefsInput;
use t3_git::vcs::RemoveWorktreeInput;
use t3_git::vcs::SwitchRefInput;
use t3_git::vcs::Vcs;
use t3_git::vcs::VcsOpError;
use t3_rpc::server::RpcFailure;
use t3_rpc::server::RpcRouter;

use crate::handlers::ServerContext;

/// The `vcs.refreshStatus` payload: `VcsStatusInput` plus `localOnly`.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshStatusInput {
    /// The checkout to read.
    pub cwd: String,
    /// Skip the remote refs, answering only what the working tree shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_only: Option<bool>,
}

/// The payload the `cwd`-only methods take (`VcsStatusInput`, `VcsPullInput`, `VcsInitInput`).
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CwdInput {
    /// The checkout to act on.
    pub cwd: String,
    /// `VcsInitInput.kind`; the driver only ever provisions Git.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// A `t3_git::vcs` failure as an RPC failure, serialized as the `GitCommandError` wire object.
#[derive(Clone, Debug, thiserror::Error)]
#[error("the git operation failed")]
pub struct VcsRpcError(pub VcsOpError);

impl From<VcsRpcError> for RpcFailure {
    fn from(error: VcsRpcError) -> Self {
        Self::Fail(error.0.to_wire())
    }
}

/// `<t3Home>/worktrees`, where a worktree with no explicit `path` lands.
#[must_use]
pub fn managed_worktrees_root(ctx: &ServerContext) -> PathBuf {
    ctx.paths
        .state_dir
        .parent()
        .map_or_else(|| PathBuf::from("worktrees"), |home| home.join("worktrees"))
}

/// The `cwd` of a payload as a path, refusing an empty or blank value before `git` runs.
fn cwd_path(cwd: &str) -> Result<PathBuf, VcsRpcError> {
    let trimmed = t3_contracts::js::js_trim(cwd);
    if trimmed.is_empty() {
        return Err(VcsRpcError(VcsOpError::MissingCwd(Box::new(
            t3_git::vcs::GitCommandFailure::new(
                "GitVcsDriver.cwd",
                "git",
                std::path::Path::new(cwd),
                "The project folder must not be empty.".to_string(),
            ),
        ))));
    }
    Ok(PathBuf::from(trimmed))
}

/// Runs `task` on the blocking pool, mapping a panicked task to a spawn failure for `cwd`.
async fn blocking<T, F>(cwd: PathBuf, operation: &str, task: F) -> Result<T, VcsRpcError>
where
    T: Send + 'static,
    F: FnOnce(&Vcs, &std::path::Path) -> Result<T, VcsOpError> + Send + 'static,
{
    let task_cwd = cwd.clone();
    let spawned = tokio::task::spawn_blocking(move || {
        let driver = Vcs::new();
        task(&driver, task_cwd.as_path())
    })
    .await;
    match spawned {
        Ok(result) => result.map_err(VcsRpcError),
        Err(cause) => Err(VcsRpcError(VcsOpError::Spawn(Box::new(
            t3_git::vcs::GitCommandFailure::new(operation, "git", cwd.as_path(), cause.to_string()),
        )))),
    }
}

/// Runs one `vcs` method: resolves `cwd`, then the `git` calls on the blocking pool.
async fn run_vcs<T, F>(cwd: String, operation: &str, task: F) -> Result<T, VcsRpcError>
where
    T: Send + 'static,
    F: FnOnce(&Vcs, &std::path::Path) -> Result<T, VcsOpError> + Send + 'static,
{
    let path = cwd_path(&cwd)?;
    blocking(path, operation, task).await
}

/// Adds this module's methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let router = register_worktrees(router, &managed_worktrees_root(ctx));
    let router = register_branches(router);
    register_refs_and_mutations(router)
}

/// `vcs.refreshStatus`, `vcs.refreshBranch` and `vcs.listRefs`.
fn register_branches(router: RpcRouter) -> RpcRouter {
    router
        .typed_unary(
            "vcs.refreshStatus",
            |_context, payload: RefreshStatusInput| {
                let local_only = payload.local_only.unwrap_or(false);
                async move {
                    let cwd = payload.cwd.clone();
                    run_vcs(cwd, "GitVcsDriver.readStatusLocal", move |driver, path| {
                        driver.status(path, local_only)
                    })
                    .await
                }
            },
        )
        .typed_unary(
            "vcs.refreshBranch",
            |_context, payload: CwdInput| async move {
                let cwd = payload.cwd.clone();
                // `ws.ts` answers `refreshBranchStatus(..).pipe(Effect.asVoid)`.
                run_vcs(cwd, "GitVcsDriver.readHeadBranch", |driver, path| {
                    driver.branch_status(path).map(|_| ())
                })
                .await
                .map(|()| Value::Null)
            },
        )
        .typed_unary(
            "vcs.listRefs",
            |_context, payload: ListRefsInput| async move {
                let cwd = payload.cwd.clone();
                run_vcs(cwd, "GitVcsDriver.listRefs", move |driver, path| {
                    let mut input = payload.clone();
                    input.cwd = path.display().to_string();
                    driver.list_refs(&input)
                })
                .await
            },
        )
}

/// `vcs.createWorktree` and `vcs.removeWorktree`, which need the managed worktree root.
fn register_worktrees(router: RpcRouter, worktree_root: &std::path::Path) -> RpcRouter {
    let worktree_root = worktree_root.to_path_buf();
    router
        .typed_unary(
            "vcs.createWorktree",
            move |_context, payload: CreateWorktreeInput| {
                let root = worktree_root.clone();
                async move {
                    let cwd = payload.cwd.clone();
                    run_vcs(
                        cwd,
                        "GitWorkflowService.createWorktree",
                        move |driver, path| {
                            let mut input = payload.clone();
                            input.cwd = path.display().to_string();
                            driver.create_worktree(&input, root.as_path())
                        },
                    )
                    .await
                }
            },
        )
        .typed_unary(
            "vcs.removeWorktree",
            |_context, payload: RemoveWorktreeInput| async move {
                let cwd = payload.cwd.clone();
                run_vcs(
                    cwd,
                    "worktreeRemoval.removeLinkedWorktree",
                    move |driver, path| {
                        let mut input = payload.clone();
                        input.cwd = path.display().to_string();
                        driver.remove_worktree(&input)
                    },
                )
                .await
                .map(|()| Value::Null)
            },
        )
}

/// `vcs.createRef`, `vcs.switchRef`, `vcs.init` and `vcs.pull`.
fn register_refs_and_mutations(router: RpcRouter) -> RpcRouter {
    router
        .typed_unary(
            "vcs.createRef",
            |_context, payload: CreateRefInput| async move {
                let cwd = payload.cwd.clone();
                run_vcs(cwd, "GitWorkflowService.createRef", move |driver, path| {
                    let mut input = payload.clone();
                    input.cwd = path.display().to_string();
                    driver.create_ref(&input)
                })
                .await
            },
        )
        .typed_unary(
            "vcs.switchRef",
            |_context, payload: SwitchRefInput| async move {
                let cwd = payload.cwd.clone();
                run_vcs(cwd, "GitWorkflowService.switchRef", move |driver, path| {
                    let mut input = payload.clone();
                    input.cwd = path.display().to_string();
                    driver.switch_ref(&input)
                })
                .await
            },
        )
        .typed_unary("vcs.init", |_context, payload: CwdInput| async move {
            run_vcs(
                payload.cwd,
                "VcsProvisioningService.initRepository",
                t3_git::vcs::Vcs::init,
            )
            .await
            .map(|()| Value::Null)
        })
        .typed_unary("vcs.pull", |_context, payload: CwdInput| async move {
            run_vcs(
                payload.cwd,
                "GitWorkflowService.pullCurrentBranch",
                t3_git::vcs::Vcs::pull,
            )
            .await
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::handlers::rpc_router;
    use crate::test_support::{call, test_context};

    use super::*;

    /// The nine methods this lane owns.
    const METHODS: [&str; 9] = [
        "vcs.init",
        "vcs.refreshStatus",
        "vcs.refreshBranch",
        "vcs.listRefs",
        "vcs.createRef",
        "vcs.switchRef",
        "vcs.pull",
        "vcs.createWorktree",
        "vcs.removeWorktree",
    ];

    fn git(dir: &std::path::Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "T3")
            .env("GIT_AUTHOR_EMAIL", "t3@example.com")
            .env("GIT_COMMITTER_NAME", "T3")
            .env("GIT_COMMITTER_EMAIL", "t3@example.com")
            .status();
        match status {
            Ok(status) if status.success() => {}
            Ok(status) => panic!("git {args:?} exited {status}"),
            Err(cause) => panic!("git {args:?}: {cause}"),
        }
    }

    #[test]
    fn every_vcs_method_is_registered() {
        let dir = tempfile::tempdir().expect("tempdir");
        let router = rpc_router(&test_context(dir.path()));
        let methods = router.methods();
        assert_eq!(METHODS.len(), 9, "case every_vcs_method_is_registered");
        for method in METHODS {
            assert!(
                methods.contains(&method),
                "case {method}: registered methods {methods:?}"
            );
        }
    }

    #[tokio::test]
    async fn the_flow_init_then_status_then_refs_then_switch_answers_over_the_wire() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        let router = rpc_router(&test_context(dir.path()));
        let cwd = json!({ "cwd": repo.display().to_string() });

        let init = call(&router, "vcs.init", cwd.clone()).await;
        assert!(init.is_ok(), "case vcs.init: {init:?}");
        assert_eq!(init.expect("init"), Value::Null);
        git(
            &repo,
            &["commit", "--quiet", "--allow-empty", "-m", "initial"],
        );

        let status = call(&router, "vcs.refreshStatus", cwd.clone())
            .await
            .expect("refreshStatus");
        assert_eq!(status["isRepo"], true, "case vcs.refreshStatus: {status}");
        assert!(
            status["refName"].is_string(),
            "case an unborn HEAD still names its branch: {status}"
        );

        let created = call(
            &router,
            "vcs.createRef",
            json!({ "cwd": repo.display().to_string(), "refName": "feature/lane" }),
        )
        .await
        .expect("createRef");
        assert_eq!(
            created["refName"], "feature/lane",
            "case vcs.createRef: {created}"
        );

        let listed = call(
            &router,
            "vcs.listRefs",
            json!({ "cwd": repo.display().to_string(), "refKind": "local" }),
        )
        .await
        .expect("listRefs");
        let names: Vec<&str> = listed["refs"]
            .as_array()
            .map(|refs| {
                refs.iter()
                    .filter_map(|entry| entry["name"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        assert!(
            names.contains(&"feature/lane"),
            "case vcs.listRefs: {listed}"
        );

        let switched = call(
            &router,
            "vcs.switchRef",
            json!({ "cwd": repo.display().to_string(), "refName": "feature/lane" }),
        )
        .await
        .expect("switchRef");
        assert_eq!(
            switched["refName"], "feature/lane",
            "case vcs.switchRef: {switched}"
        );
        assert!(repo.join(".git").is_dir(), "case the repository exists");
    }

    #[tokio::test]
    async fn a_ref_that_is_not_safe_answers_a_git_command_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        git(&repo, &["init", "--quiet", "--initial-branch=main"]);
        git(
            &repo,
            &["commit", "--quiet", "--allow-empty", "-m", "initial"],
        );
        let router = rpc_router(&test_context(dir.path()));
        let refused = call(
            &router,
            "vcs.createRef",
            json!({ "cwd": repo.display().to_string(), "refName": "--upload-pack=touch" }),
        )
        .await
        .expect_err("the driver refuses the ref");
        let RpcFailure::Fail(wire) = &refused else {
            panic!("case vcs.createRef expected a Fail, got {refused:?}");
        };
        assert_eq!(wire["_tag"], "GitCommandError", "case {wire}");
        assert!(
            !repo
                .join(".git")
                .join("refs")
                .join("heads")
                .join("--upload-pack=touch")
                .exists(),
            "case the refusal created no ref"
        );
        assert!(
            !repo.join("--upload-pack=touch").exists(),
            "case no stray checkout"
        );
    }

    #[tokio::test]
    async fn a_payload_that_is_not_an_object_dies() {
        let dir = tempfile::tempdir().expect("tempdir");
        let router = rpc_router(&test_context(dir.path()));
        let failure = call(&router, "vcs.refreshStatus", json!("nope"))
            .await
            .expect_err("a string payload is not a VcsStatusInput");
        assert!(
            matches!(failure, RpcFailure::Die(_)),
            "case vcs.refreshStatus expected a Die, got {failure:?}"
        );
    }

    #[tokio::test]
    async fn a_missing_checkout_answers_the_missing_repository_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let router = rpc_router(&test_context(dir.path()));
        let failure = call(
            &router,
            "vcs.refreshStatus",
            json!({ "cwd": dir.path().join("gone").display().to_string() }),
        )
        .await
        .expect_err("the folder does not exist");
        let RpcFailure::Fail(wire) = &failure else {
            panic!("case vcs.refreshStatus expected a Fail, got {failure:?}");
        };
        assert_eq!(wire["_tag"], "GitCommandError", "case {wire}");
    }

    #[tokio::test]
    async fn refresh_branch_on_a_plain_folder_answers_void() {
        let dir = tempfile::tempdir().expect("tempdir");
        let plain = dir.path().join("plain");
        std::fs::create_dir_all(&plain).expect("mkdir");
        let router = rpc_router(&test_context(dir.path()));
        let branch = call(
            &router,
            "vcs.refreshBranch",
            json!({ "cwd": plain.display().to_string() }),
        )
        .await
        .expect("a folder outside a repository still answers");
        assert_eq!(
            branch,
            Value::Null,
            "case vcs.refreshBranch on a plain folder: {branch}"
        );
    }

    #[tokio::test]
    async fn refresh_status_keeps_the_rename_paths_and_the_contract_shape() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).expect("mkdir");
        git(&repo, &["init", "--quiet", "--initial-branch=main"]);
        git(&repo, &["config", "user.name", "T3"]);
        git(&repo, &["config", "user.email", "t3@example.com"]);
        let mut contents = String::new();
        for line in 1..=10 {
            let _ = std::fmt::Write::write_fmt(&mut contents, format_args!("line {line}\n"));
        }
        std::fs::write(repo.join("orig_long.txt"), &contents).expect("write");
        git(&repo, &["add", "--", "orig_long.txt"]);
        git(&repo, &["commit", "--quiet", "-m", "long"]);
        git(&repo, &["mv", "--", "orig_long.txt", "renamed.txt"]);
        std::fs::write(
            repo.join("renamed.txt"),
            format!("{contents}more one\nmore two\n"),
        )
        .expect("write");
        git(&repo, &["add", "--", "renamed.txt"]);
        let router = rpc_router(&test_context(dir.path()));
        let status = call(
            &router,
            "vcs.refreshStatus",
            json!({ "cwd": repo.display().to_string() }),
        )
        .await
        .expect("refreshStatus");
        let files = status["workingTree"]["files"]
            .as_array()
            .unwrap_or_else(|| panic!("case vcs.refreshStatus: {status}"));
        assert!(!files.is_empty(), "case vcs.refreshStatus: {status}");
        for file in files {
            assert!(
                file.get("status").is_none(),
                "case the contract has no status key: {file}"
            );
        }
        let paths: Vec<&str> = files
            .iter()
            .filter_map(|file| file["path"].as_str())
            .collect();
        assert!(
            paths.contains(&"renamed.txt") && paths.contains(&"orig_long.txt"),
            "case vcs.refreshStatus: {status}"
        );
        let renamed = files
            .iter()
            .find(|file| file["path"] == json!("renamed.txt"))
            .unwrap_or_else(|| panic!("case renamed.txt: {status}"));
        assert_eq!(
            renamed["insertions"], 2,
            "case renamed.txt numstat: {status}"
        );
    }

    #[test]
    fn the_managed_worktrees_root_sits_beside_the_state_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let root = managed_worktrees_root(&ctx);
        assert_eq!(root, dir.path().join("worktrees"), "case {root:?}");
    }
}
