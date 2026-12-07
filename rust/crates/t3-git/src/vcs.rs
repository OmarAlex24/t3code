//! `git` process operations backing the `vcs.*` RPCs (lane F3-03).
//!
//! The TypeScript driver (`apps/server/src/vcs/GitVcsDriverCore.ts`,
//! `apps/server/src/vcs/GitVcsDriver.ts`) is the spec for argument order and for the wire
//! shapes below; the porcelain v2 parsing helpers here mirror
//! `apps/server/src/vcs/GitVcsDriverCore.parsePorcelainPath` and friends.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// How long a status refresh waits for `git fetch` (TS `STATUS_UPSTREAM_REFRESH_TIMEOUT`).
const UPSTREAM_REFRESH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Every `git` call carries these config overrides: T3's frequent background calls must not
/// run maintenance, and a project can ship a fake bare repository that runs commands via
/// `safe.bareRepository` (see `VcsProcess.serverGitConfigEnv`).
const SERVER_GIT_CONFIG_ARGS: [&str; 6] = [
    "-c",
    "safe.bareRepository=explicit",
    "-c",
    "maintenance.auto=false",
    "-c",
    "gc.auto=0",
];

/// Hardened config for workspace scans: a repo-supplied fsmonitor or untracked cache is not
/// trusted (see `VcsProcess.WORKSPACE_GIT_HARDENED_CONFIG_ARGS`).
const HARDENED_GIT_CONFIG_ARGS: [&str; 4] = [
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.untrackedCache=false",
];

/// Environment inherited from a parent process that can redirect a `git` call at another
/// repository (`VcsProcess.unsetInheritedRepositoryEnv`).
const FORBIDDEN_GIT_ENV: [&str; 7] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_QUARANTINE_PATH",
];

/// `GitCommandError.reason` values this port classifies (the TS driver has more).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitFailureReason {
    /// `would clobber existing tag`
    TagWouldBeClobbered,
    /// `is already used by worktree at`
    BranchCheckedOutInWorktree,
    /// `a branch named ... already exists`
    BranchAlreadyExists,
    /// `'refs/...' exists; cannot create 'refs/`
    RefNameConflict,
    /// `could not lock config file ...: File exists`
    ConfigLocked,
    /// `authentication failed`, `could not read Username`, ...
    AuthenticationFailed,
    /// `host key verification failed`
    HostKeyUnverified,
    /// `could not read from remote repository`, `repository ... not found`
    RemoteUnreachable,
    /// `fatal: '...' already exists`, `destination path ... already exists`
    PathAlreadyExists,
    /// `fatal: invalid reference: ...`
    RefNotFound,
    /// Git refused to fetch a ref: `[remote rejected]`.
    PushRejectedByRemote,
    /// The push was refused because the remote moved: `[rejected] ... (fetch first)`.
    PushRejectedNonFastForward,
    /// `cwd` is not a Git repository.
    NotARepository,
}

impl GitFailureReason {
    /// Matches the TS reason union member names.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TagWouldBeClobbered => "tag_would_be_clobbered",
            Self::BranchCheckedOutInWorktree => "branch_checked_out_in_worktree",
            Self::BranchAlreadyExists => "branch_already_exists",
            Self::RefNameConflict => "ref_name_conflict",
            Self::ConfigLocked => "config_locked",
            Self::AuthenticationFailed => "authentication_failed",
            Self::HostKeyUnverified => "host_key_unverified",
            Self::RemoteUnreachable => "remote_unreachable",
            Self::PathAlreadyExists => "path_already_exists",
            Self::RefNotFound => "ref_not_found",
            Self::PushRejectedByRemote => "push_rejected_by_remote",
            Self::PushRejectedNonFastForward => "push_rejected_non_fast_forward",
            Self::NotARepository => "not_a_repository",
        }
    }

    /// `classifyGitFailure`: only diagnostic lines count, so a quoted path can never leak a
    /// credential into a fixed reason.
    fn classify(stderr: &str) -> Option<Self> {
        let diagnostics = diagnostic_lines(stderr);
        let lowered = diagnostics.to_lowercase();
        let has = |needle: &str| lowered.contains(needle);
        if is_non_repository_stderr(&diagnostics) {
            return Some(Self::NotARepository);
        }
        if has("would clobber existing tag") {
            return Some(Self::TagWouldBeClobbered);
        }
        if has("is already used by worktree at") || has("is already checked out at") {
            return Some(Self::BranchCheckedOutInWorktree);
        }
        if has("a branch named ") && has(" already exists") {
            return Some(Self::BranchAlreadyExists);
        }
        if has("'refs/") && has("exists; cannot create 'refs/") {
            return Some(Self::RefNameConflict);
        }
        if has("could not lock config file") && has("file exists") {
            return Some(Self::ConfigLocked);
        }
        if has("authentication failed")
            || has("could not read username")
            || has("could not read password")
            || has("permission denied")
        {
            return Some(Self::AuthenticationFailed);
        }
        if has("host key verification failed") {
            return Some(Self::HostKeyUnverified);
        }
        if has("could not read from remote repository")
            || has("does not appear to be a git repository")
            || has(" not found")
        {
            return Some(Self::RemoteUnreachable);
        }
        if has("destination path ") && has("already exists") {
            return Some(Self::PathAlreadyExists);
        }
        if (lowered.starts_with("fatal: invalid reference:")
            || lowered.starts_with("fatal: not a valid object name")
            || lowered.starts_with("fatal: needed a single revision")
            || lowered.starts_with("fatal: bad revision "))
            && !has("not a commit")
            && !has("expected commit type")
        {
            return Some(Self::RefNotFound);
        }
        if has("[remote rejected]") {
            return Some(Self::PushRejectedByRemote);
        }
        if has("[rejected]") && (has("(non-fast-forward)") || has("(fetch first)")) {
            return Some(Self::PushRejectedNonFastForward);
        }
        None
    }
}

/// The diagnostic lines `classifyGitFailure` looks at: `fatal:`/`error:` lines, `!` markers and
/// the unprefixed SSH credential refusals, but never a `remote:` line.
fn diagnostic_lines(stderr: &str) -> String {
    stderr
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            trimmed.starts_with("fatal:")
                || trimmed.starts_with("error:")
                || trimmed.starts_with('!')
                || (!trimmed.starts_with("remote:")
                    && (trimmed.starts_with("Permission denied")
                        || trimmed.contains("Host key verification failed")))
        })
        .collect::<Vec<&str>>()
        .join("\n")
}

/// Fields shared by every `GitCommandError` variant.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("git {command} in {cwd} failed: {detail}")]
pub struct GitCommandFailure {
    operation: String,
    command: String,
    cwd: String,
    argument_count: Option<usize>,
    exit_code: Option<i32>,
    stdout_length: Option<usize>,
    stderr_length: Option<usize>,
    reason: Option<GitFailureReason>,
    detail: String,
}

impl GitCommandFailure {
    /// Builds a failure for `operation` running `command` in `cwd`.
    #[must_use]
    pub fn new(
        operation: impl Into<String>,
        command: impl Into<String>,
        cwd: &Path,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            operation: operation.into(),
            command: command.into(),
            cwd: cwd.display().to_string(),
            argument_count: None,
            exit_code: None,
            stdout_length: None,
            stderr_length: None,
            reason: None,
            detail: detail.into(),
        }
    }

    /// The failure detail text.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Sets the argv length, mirroring `gitCommandContext`.
    #[must_use]
    pub fn with_argument_count(mut self, count: usize) -> Self {
        self.argument_count = Some(count);
        self
    }

    /// Sets the process exit code, output lengths and the classified stderr reason.
    #[must_use]
    pub fn with_exit(
        mut self,
        exit_code: i32,
        stdout_length: usize,
        stderr_length: usize,
        stderr: &str,
    ) -> Self {
        self.exit_code = Some(exit_code);
        self.stdout_length = Some(stdout_length);
        self.stderr_length = Some(stderr_length);
        self.reason = GitFailureReason::classify(stderr);
        self
    }

    /// Sets the classified reason.
    #[must_use]
    pub fn with_reason(mut self, reason: GitFailureReason) -> Self {
        self.reason = Some(reason);
        self
    }

    /// The `GitCommandError` wire form, key order included.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        let mut wire = serde_json::Map::new();
        wire.insert(
            "_tag".to_string(),
            Value::from("GitCommandError".to_string()),
        );
        wire.insert("operation".to_string(), Value::from(self.operation.clone()));
        wire.insert("command".to_string(), Value::from(self.command.clone()));
        wire.insert("cwd".to_string(), Value::from(self.cwd.clone()));
        insert_optional_number(&mut wire, "argumentCount", self.argument_count);
        if let Some(code) = self.exit_code.and_then(|code| u32::try_from(code).ok()) {
            wire.insert("exitCode".to_string(), Value::from(code));
        }
        insert_optional_number(&mut wire, "stdoutLength", self.stdout_length);
        insert_optional_number(&mut wire, "stderrLength", self.stderr_length);
        if let Some(reason) = self.reason {
            wire.insert("reason".to_string(), Value::from(reason.as_str()));
        }
        wire.insert("detail".to_string(), Value::from(self.detail.clone()));
        Value::Object(wire)
    }
}

fn insert_optional_number(
    map: &mut serde_json::Map<String, Value>,
    key: &str,
    value: Option<usize>,
) {
    if let Some(number) = value.and_then(|value| u64::try_from(value).ok()) {
        map.insert(key.to_string(), Value::from(number));
    }
}

/// One error type for the whole `t3_git::vcs` lane; `to_wire` is what the RPC failure carries.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VcsOpError {
    /// `git` could not be spawned at all.
    #[error("could not spawn git: {0}")]
    Spawn(Box<GitCommandFailure>),
    /// The working directory does not exist, so `git` could not run there.
    #[error("missing working directory: {0}")]
    MissingCwd(Box<GitCommandFailure>),
    /// A ref, branch or path argument failed validation before any `git` call.
    #[error("invalid argument: {0}")]
    InvalidRef(Box<GitCommandFailure>),
    /// `git` ran and exited non-zero.
    #[error("git failed: {0}")]
    Git(Box<GitCommandFailure>),
    /// Output could not be decoded at all.
    #[error("unreadable output: {0}")]
    Output(Box<GitCommandFailure>),
}

impl VcsOpError {
    /// The `GitCommandError` wire form (lane F3-03 answers `Fail` with this).
    #[must_use]
    pub fn to_wire(&self) -> Value {
        match self {
            Self::Spawn(f)
            | Self::MissingCwd(f)
            | Self::InvalidRef(f)
            | Self::Git(f)
            | Self::Output(f) => f.to_wire(),
        }
    }

    /// The failure fields, for tests and handlers that need the detail text.
    #[must_use]
    pub fn failure(&self) -> &GitCommandFailure {
        match self {
            Self::Spawn(f)
            | Self::MissingCwd(f)
            | Self::InvalidRef(f)
            | Self::Git(f)
            | Self::Output(f) => f,
        }
    }
}

/// Re-labels a validation failure with the operation and command that triggered it.
fn rewrap_validation(error: VcsOpError, operation: &str, command: &str, cwd: &Path) -> VcsOpError {
    match error {
        VcsOpError::InvalidRef(failure) => VcsOpError::InvalidRef(Box::new(
            GitCommandFailure::new(operation, command, cwd, failure.detail()),
        )),
        other => other,
    }
}

/// Trims ECMAScript whitespace, matching `trimAsciiWhitespace`.
fn trim_ascii(value: &str) -> &str {
    value.trim_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}'])
}

/// Rejects a ref before any `git` call runs, mirroring `git check-ref-format --branch` for the
/// characters that matter here plus the rules `GitVcsDriverCore.refuseOptionLikeRefName` adds.
///
/// # Errors
/// Returns `VcsOpError::InvalidRef` when `value` is not a safe ref name.
// Reason: ref names are case-sensitive by definition, so ".lock" is compared verbatim.
#[allow(clippy::case_sensitive_file_extension_comparisons)]
pub fn validate_ref_name(value: &str) -> Result<(), VcsOpError> {
    let reject = |detail: String| {
        Err(VcsOpError::InvalidRef(Box::new(GitCommandFailure::new(
            "GitVcsDriver.validateRefName",
            "git",
            Path::new(""),
            detail,
        ))))
    };
    if value.is_empty() {
        return reject("Ref name cannot be empty.".to_string());
    }
    if value.starts_with('-') && value != "-" {
        return reject("Ref names cannot start with '-'.".to_string());
    }
    if value.contains('\\') {
        return reject("Ref names cannot contain backslashes.".to_string());
    }
    if value.contains("//") {
        return reject("Ref names cannot contain consecutive slashes.".to_string());
    }
    if value.contains("..") {
        return reject("Ref names cannot contain '..'.".to_string());
    }
    if value.contains("@{") {
        return reject("Ref names cannot contain '@{'.".to_string());
    }
    if value.contains(char::is_whitespace) {
        return reject("Ref names cannot contain whitespace.".to_string());
    }
    if value.contains(['~', '^', ':', '?', '*', '[']) {
        return reject("Ref names cannot contain '~', '^', ':', '?', '*' or '['.".to_string());
    }
    if value.chars().any(|c| c < '\u{20}' || c == '\u{7f}') {
        return reject("Ref names cannot contain control characters.".to_string());
    }
    if value.ends_with(".lock") || value.ends_with('/') || value.ends_with('.') {
        return reject("Ref names cannot end with '.lock', '/' or '.'.".to_string());
    }
    if value.starts_with('.') || value == "@" {
        return reject(format!("'{value}' is not a valid ref name."));
    }
    Ok(())
}

/// A `git` run result: decoded output plus the exit code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitOutput {
    /// Decoded stdout (`String::from_utf8_lossy`).
    pub stdout: String,
    /// Decoded stderr (`String::from_utf8_lossy`).
    pub stderr: String,
    /// Process exit code.
    pub exit_code: i32,
}

impl GitOutput {
    /// True when the process exited successfully.
    #[must_use]
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }

    /// Trimmed stdout.
    #[must_use]
    pub fn stdout_trimmed(&self) -> &str {
        trim_ascii(&self.stdout)
    }
}

/// The `vcs` operation surface: one `git` environment plus the RPC operations.
#[derive(Clone, Debug, Default)]
pub struct Vcs {
    env: Vec<(String, String)>,
}

impl Vcs {
    /// Builds a driver with the hardened `git` environment.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a driver with extra environment entries (tests isolate `GIT_CONFIG_GLOBAL`).
    #[must_use]
    pub fn with_env(env: Vec<(String, String)>) -> Self {
        Self { env }
    }

    fn base_env(&self) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = std::env::vars().collect();
        env.retain(|(key, _)| !FORBIDDEN_GIT_ENV.contains(&key.as_str()));
        env.push(("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()));
        env.push(("GIT_EDITOR".to_string(), "true".to_string()));
        env.push(("GIT_ASKPASS".to_string(), String::new()));
        env.push(("SSH_ASKPASS".to_string(), String::new()));
        env.push(("SSH_ASKPASS_REQUIRE".to_string(), "never".to_string()));
        env.push(("GCM_INTERACTIVE".to_string(), "never".to_string()));
        for (key, value) in &self.env {
            env.retain(|(existing, _)| existing != key);
            env.push((key.clone(), value.clone()));
        }
        env
    }

    fn run(
        &self,
        operation: &str,
        command: &str,
        cwd: &Path,
        args: &[&str],
        hardened: bool,
    ) -> Result<GitOutput, VcsOpError> {
        self.run_with_stdin(operation, command, cwd, args, hardened, None)
    }

    fn run_with_stdin(
        &self,
        operation: &str,
        command: &str,
        cwd: &Path,
        args: &[&str],
        hardened: bool,
        stdin: Option<&[u8]>,
    ) -> Result<GitOutput, VcsOpError> {
        let mut git = Command::new("git");
        git.current_dir(cwd);
        if !cwd.is_dir() {
            return Err(VcsOpError::MissingCwd(Box::new(GitCommandFailure::new(
                operation,
                command,
                cwd,
                format!("The working directory '{}' does not exist.", cwd.display()),
            ))));
        }
        if hardened {
            git.args(HARDENED_GIT_CONFIG_ARGS);
        }
        git.args(SERVER_GIT_CONFIG_ARGS).args(args);
        git.env_clear();
        for (key, value) in self.base_env() {
            git.env(key, value);
        }
        let mut child = git
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|cause| {
                VcsOpError::Spawn(Box::new(GitCommandFailure::new(
                    operation,
                    "git",
                    cwd,
                    cause.to_string(),
                )))
            })?;
        if let Some(bytes) = stdin {
            use std::io::Write as _;
            if let Some(pipe) = child.stdin.as_mut() {
                let _ = pipe.write_all(bytes);
            }
        }
        let output = child.wait_with_output().map_err(|cause| {
            VcsOpError::Output(Box::new(GitCommandFailure::new(
                operation,
                "git",
                cwd,
                cause.to_string(),
            )))
        })?;
        Ok(GitOutput {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            exit_code: output.status.code().unwrap_or(-1),
        })
    }

    fn run_checked(
        &self,
        operation: &str,
        command: &str,
        cwd: &Path,
        args: &[&str],
        detail: &str,
    ) -> Result<GitOutput, VcsOpError> {
        let output = self.run(operation, command, cwd, args, false)?;
        if output.success() {
            return Ok(output);
        }
        Err(VcsOpError::Git(Box::new(
            GitCommandFailure::new(operation, command, cwd, detail).with_exit(
                output.exit_code,
                output.stdout.len(),
                output.stderr.len(),
                &output.stderr,
            ),
        )))
    }

    /// Runs `git` and returns stdout, mapping a non-zero exit to `VcsOpError::Git`.
    ///
    /// # Errors
    /// Propagates spawn, missing-directory and non-zero-exit failures.
    pub fn git_stdout(
        &self,
        operation: &str,
        cwd: &Path,
        args: &[&str],
    ) -> Result<String, VcsOpError> {
        let command = format!("git {}", args.join(" "));
        let output = self.run_checked(operation, command.as_str(), cwd, args, "git failed")?;
        Ok(output.stdout)
    }
}

/// One changed file, wire shape from `VcsStatusLocalShape.workingTree.files[]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingTreeFile {
    /// Repository-relative path.
    pub path: String,
    /// Insertions from `git diff-index --numstat`.
    pub insertions: u64,
    /// Deletions from `git diff-index --numstat`.
    pub deletions: u64,
}

/// Working tree totals; `rootPath` is absent for a non-repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkingTree {
    /// Absolute worktree root every `files[].path` is relative to; absent for a non-repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root_path: Option<String>,
    /// Changed files sorted by path.
    pub files: Vec<WorkingTreeFile>,
    /// Total insertions.
    pub insertions: u64,
    /// Total deletions.
    pub deletions: u64,
}

/// `VcsStatusLocalShape.branchChanges`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchChanges {
    /// Ref the branch diff is measured against.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// Insertions against `baseRef`.
    pub insertions: u64,
    /// Deletions against `baseRef`.
    pub deletions: u64,
}

/// The merged status object `vcs.refreshStatus` answers (`GitVcsStatusRemoteShape` included).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
// Reason: the wire shape is a fixed set of booleans, so the flags stay separate fields.
#[allow(clippy::struct_excessive_bools)]
pub struct VcsStatus {
    /// Whether `cwd` is a Git repository.
    pub is_repo: bool,
    /// Whether the repository has at least one remote.
    pub has_primary_remote: bool,
    /// Whether `refName` is the default branch.
    pub is_default_ref: bool,
    /// Current branch, `None` on a detached HEAD.
    pub ref_name: Option<String>,
    /// Whether the working tree differs from HEAD.
    pub has_working_tree_changes: bool,
    /// Working tree totals and changed files.
    pub working_tree: WorkingTree,
    /// Diff of the branch against its base ref.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_changes: Option<BranchChanges>,
    /// Whether the branch has an upstream.
    pub has_upstream: bool,
    /// Commits ahead of the upstream.
    pub ahead_count: u64,
    /// Commits behind the upstream.
    pub behind_count: u64,
    /// Pull request state; this port never resolves one.
    pub pr: Value,
    /// Digest of the branch snapshot, present unless `localOnly` was requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refs_digest: Option<String>,
}

impl VcsStatus {
    /// The non-repository status `GitVcsDriverCore` answers when `cwd` is not a repository.
    #[must_use]
    pub fn non_repository() -> Self {
        Self {
            is_repo: false,
            has_primary_remote: false,
            is_default_ref: false,
            ref_name: None,
            has_working_tree_changes: false,
            working_tree: WorkingTree {
                root_path: None,
                files: Vec::new(),
                insertions: 0,
                deletions: 0,
            },
            branch_changes: None,
            has_upstream: false,
            ahead_count: 0,
            behind_count: 0,
            pr: Value::Null,
            refs_digest: None,
        }
    }
}

/// `VcsBranchStatus`: `refName` plus the `isRepo` the newer servers publish.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsBranchStatus {
    /// Current branch, `None` on a detached HEAD.
    pub ref_name: Option<String>,
    /// Whether `cwd` is a Git repository.
    pub is_repo: bool,
}

/// The branch and repository of `cwd`, for `vcs.refreshBranch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListRefsResult {
    /// Whether `cwd` is the repository root; absent for a non-repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_at_repository_root: Option<bool>,
    /// The page of branches.
    pub refs: Vec<VcsRef>,
    /// Whether `cwd` is a Git repository.
    pub is_repo: bool,
    /// Whether the repository has at least one remote.
    pub has_primary_remote: bool,
    /// Cursor of the next page, `None` when the list is exhausted.
    pub next_cursor: Option<u64>,
    /// Total number of matching refs.
    pub total_count: u64,
}

impl ListRefsResult {
    /// The answer for a folder that is not a Git repository.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            is_at_repository_root: None,
            refs: Vec::new(),
            is_repo: false,
            has_primary_remote: false,
            next_cursor: None,
            total_count: 0,
        }
    }
}

/// One branch entry of `vcs.listRefs` (`GitVcsDriver.VcsRef`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsRef {
    /// Branch name, `origin/<branch>` for a remote ref.
    pub name: String,
    /// Whether the ref lives under `refs/remotes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_remote: Option<bool>,
    /// Remote the ref belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_name: Option<String>,
    /// Upstream ref of a local branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_ref: Option<String>,
    /// Whether the ref is checked out.
    pub current: bool,
    /// Whether the ref is the repository's default branch.
    pub is_default: bool,
    /// Worktree path occupying the branch, `null` when free.
    pub worktree_path: Option<String>,
}

/// `vcs.listRefs` input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListRefsInput {
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_matching_remote_refs: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ref_kind: Option<RefKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
}

/// `vcs.listRefs.refKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefKind {
    /// Local and remote branches.
    All,
    /// Local branches only.
    Local,
    /// Remote branches only.
    Remote,
}

/// `vcs.createRef` input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRefInput {
    pub cwd: String,
    pub ref_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch_ref: Option<bool>,
}

/// `vcs.createRef` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRefResult {
    /// The created branch.
    pub ref_name: String,
}

/// `vcs.switchRef` input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchRefInput {
    pub cwd: String,
    pub ref_name: String,
}

/// `vcs.switchRef` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchRefResult {
    /// The branch HEAD names after the checkout.
    pub ref_name: Option<String>,
}

/// `vcs.pull` input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullInput {
    pub cwd: String,
}

/// `vcs.pull` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullResult {
    /// `pulled` or `skipped_up_to_date` (`VcsPullResult`).
    pub status: String,
    /// The branch that was pulled.
    pub ref_name: String,
    /// The upstream ref it was pulled from.
    pub upstream_ref: String,
}

/// `vcs.createWorktree` input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorktreeInput {
    pub cwd: String,
    pub ref_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_ref_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref_name: Option<String>,
    /// `null` lets the driver place the worktree under the managed root.
    pub path: Option<String>,
}

/// `vcs.createWorktree` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateWorktreeResult {
    /// The created worktree.
    pub worktree: CreatedWorktree,
}

/// The created worktree entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedWorktree {
    /// Absolute path of the worktree.
    pub path: String,
    /// Branch the worktree checks out.
    pub ref_name: String,
}

/// `vcs.removeWorktree` input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveWorktreeInput {
    pub cwd: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
}

/// `status.showUntrackedFiles` values that hide untracked files.
const UNTRACKED_VISIBLE: [&str; 6] = ["normal", "all", "true", "yes", "on", "1"];

/// Pulls the branch name out of a `refs/remotes/<remote>/HEAD` symbolic ref.
fn default_branch_from_head_ref(value: &str, remote_name: &str) -> Option<String> {
    let trimmed = trim_ascii(value);
    let prefix = format!("refs/remotes/{remote_name}/");
    let name = trimmed.strip_prefix(prefix.as_str())?;
    if name.is_empty() || name == "HEAD" {
        None
    } else {
        Some(name.to_string())
    }
}

/// Porcelain v2 field counts before the path of each record type
/// (`GitVcsDriverCore.PORCELAIN_V2_FIELDS_BEFORE_PATH`).
fn porcelain_fields_before_path(record: &str) -> Option<usize> {
    match record.chars().next()? {
        '1' => Some(8),
        '2' => Some(9),
        'u' => Some(10),
        '?' | '!' => Some(1),
        _ => None,
    }
}

fn porcelain_path(record: &str) -> Option<&str> {
    let count = porcelain_fields_before_path(record)?;
    let mut parts = record.splitn(count + 1, ' ');
    for _ in 0..count {
        parts.next()?;
    }
    let path = parts.next()?;
    if path.is_empty() { None } else { Some(path) }
}

/// Parses `# branch.ab +N -M`.
fn parse_branch_ab(value: &str) -> (u64, u64) {
    let mut parts = value.split_whitespace();
    let ahead = parts
        .next()
        .and_then(|v| v.strip_prefix('+'))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let behind = parts
        .next()
        .and_then(|v| v.strip_prefix('-'))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    (ahead, behind)
}

/// Parses one `ins\tdel\tpath` numstat count; `-` (a binary file) counts as zero.
fn parse_numstat_count(value: &str) -> u64 {
    if value == "-" {
        0
    } else {
        value.parse().unwrap_or(0)
    }
}

/// `git diff-index --numstat -z` totals per path (`parseReviewNumstat`'s rename handling: an
/// empty path field is followed by the previous path and then the new one).
fn numstat_by_path(stdout: &str) -> Vec<(String, u64, u64)> {
    let mut entries: Vec<(String, u64, u64)> = Vec::new();
    let fields: Vec<&str> = stdout.split('\0').collect();
    let mut index = 0usize;
    while index < fields.len() {
        let field = fields[index];
        index += 1;
        let mut parts = field.splitn(3, '\t');
        let (Some(insertions), Some(deletions), Some(path)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let insertions = parse_numstat_count(insertions);
        let deletions = parse_numstat_count(deletions);
        let owned = if path.is_empty() {
            let Some(previous_path) = fields.get(index) else {
                continue;
            };
            index += 1;
            let Some(new_path) = fields.get(index) else {
                continue;
            };
            index += 1;
            let _ = previous_path;
            Some((*new_path).to_string())
        } else {
            Some((*path).to_string())
        };
        if let Some(path) = owned {
            entries.push((path, insertions, deletions));
        }
    }
    entries
}

/// Repository layout resolved by `rev-parse --path-format=absolute`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RepositoryPaths {
    common_dir: PathBuf,
    worktree_root: PathBuf,
    is_at_root: bool,
}

/// `NON_REPOSITORY_STDERR_PHRASES`.
fn is_non_repository_stderr(stderr: &str) -> bool {
    let lowered = stderr.to_lowercase();
    lowered.contains("not a git repository")
        || lowered.contains("gitfile does not point to a valid repository")
}

fn is_unborn_head_stderr(stderr: &str) -> bool {
    let lowered = stderr.to_lowercase();
    lowered.contains("bad revision 'head'")
        || (lowered.contains("unknown revision")
            && lowered.contains("path not in the working tree"))
}

/// Parses `git worktree list --porcelain -z` into branch names and their worktree paths
/// (`parseWorktreeBranchPaths`).
fn parse_worktree_branch_paths(stdout: &str) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut path: Option<String> = None;
    let mut branch: Option<String> = None;
    let mut prunable = false;
    let flush = |path: &mut Option<String>,
                 branch: &mut Option<String>,
                 prunable: &mut bool,
                 pairs: &mut Vec<(String, String)>| {
        if let (Some(worktree), Some(name)) = (path.take(), branch.take())
            && !*prunable
        {
            pairs.push((name, worktree));
        }
        *branch = None;
        *prunable = false;
    };
    for field in stdout.split('\0') {
        if field.is_empty() {
            flush(&mut path, &mut branch, &mut prunable, &mut pairs);
            continue;
        }
        if let Some(value) = field.strip_prefix("worktree ") {
            flush(&mut path, &mut branch, &mut prunable, &mut pairs);
            path = Some(value.to_string());
            continue;
        }
        if field == "branch" {
            continue;
        }
        if let Some(value) = field.strip_prefix("branch refs/heads/") {
            branch = Some(value.to_string());
            continue;
        }
        if field == "prunable" || field.starts_with("prunable ") {
            prunable = true;
        }
    }
    flush(&mut path, &mut branch, &mut prunable, &mut pairs);
    pairs
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

/// First `count` bytes of `value`, never splitting a UTF-8 code point.
fn utf8_prefix(value: &str, count: usize) -> String {
    let mut end = count.min(value.len());
    while end < value.len() && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

/// The changed paths read from `git status --porcelain=2 --branch -z`.
struct PorcelainSnapshot {
    branch: Option<String>,
    upstream: Option<String>,
    ahead: u64,
    behind: u64,
    files: Vec<String>,
}

impl Vcs {
    fn repository_paths(&self, cwd: &Path) -> Result<Option<RepositoryPaths>, VcsOpError> {
        const OPERATION: &str = "GitVcsDriver.resolveRepositoryPaths";
        let output = self.run(
            OPERATION,
            "git rev-parse",
            cwd,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "index",
                "--git-common-dir",
                "--show-toplevel",
            ],
            true,
        )?;
        if !output.success() {
            if is_non_repository_stderr(&output.stderr) {
                return Ok(None);
            }
            return Err(VcsOpError::Git(Box::new(
                GitCommandFailure::new(
                    OPERATION,
                    "git rev-parse",
                    cwd,
                    output.stderr.trim().to_string(),
                )
                .with_exit(
                    output.exit_code,
                    output.stdout.len(),
                    output.stderr.len(),
                    &output.stderr,
                ),
            )));
        }
        let mut lines = output.stdout.lines();
        let missing = |field: &str| {
            VcsOpError::Output(Box::new(GitCommandFailure::new(
                OPERATION,
                "git rev-parse",
                cwd,
                format!("git rev-parse returned no {field}."),
            )))
        };
        let index_path = PathBuf::from(lines.next().ok_or_else(|| missing("index path"))?);
        let common_dir = PathBuf::from(lines.next().ok_or_else(|| missing("common dir"))?);
        let worktree_root = PathBuf::from(lines.next().ok_or_else(|| missing("worktree root"))?);
        let is_at_root = worktree_root == cwd;
        let _ = index_path;
        Ok(Some(RepositoryPaths {
            common_dir,
            worktree_root,
            is_at_root,
        }))
    }

    /// Reads `git status --porcelain=2 --branch -z` and the numstat totals for each file.
    ///
    /// # Errors
    /// Propagates git failures and a missing working directory.
    pub fn status(&self, cwd: &Path, local_only: bool) -> Result<VcsStatus, VcsOpError> {
        let Some(paths) = self.repository_paths(cwd)? else {
            return Ok(VcsStatus::non_repository());
        };
        if !local_only {
            self.fetch_upstreams(cwd);
        }
        let porcelain = self.porcelain_snapshot(cwd)?;
        let worktree_root = paths.worktree_root.display().to_string();
        let numstat = self.numstat(cwd, &paths)?;
        let mut files: Vec<WorkingTreeFile> = Vec::new();
        for path in &porcelain.files {
            let (insertions, deletions) = numstat
                .iter()
                .find(|(candidate, _, _)| candidate == path)
                .map_or((0, 0), |(_, insertions, deletions)| {
                    (*insertions, *deletions)
                });
            files.push(WorkingTreeFile {
                path: path.clone(),
                insertions,
                deletions,
            });
        }
        files.sort_by(|left, right| left.path.cmp(&right.path));
        let insertions = files.iter().map(|file| file.insertions).sum();
        let deletions = files.iter().map(|file| file.deletions).sum();
        let has_primary_remote = self.has_primary_remote(cwd)?;
        let is_default_ref = self.is_default_ref(cwd, porcelain.branch.as_deref());
        let upstream = porcelain.upstream.clone();
        let ahead_count = porcelain.ahead;
        let behind_count = porcelain.behind;
        Ok(VcsStatus {
            is_repo: true,
            has_primary_remote,
            is_default_ref,
            ref_name: porcelain.branch.clone(),
            has_working_tree_changes: !files.is_empty(),
            working_tree: WorkingTree {
                root_path: Some(worktree_root),
                files,
                insertions,
                deletions,
            },
            branch_changes: None,
            has_upstream: upstream.is_some(),
            ahead_count,
            behind_count,
            pr: Value::Null,
            refs_digest: if local_only {
                None
            } else {
                self.refs_digest(cwd)
            },
        })
    }

    /// The branch of `cwd` plus whether it is a repository, for `vcs.refreshBranch`.
    /// A folder that is not a repository answers `{ refName: null, isRepo: false }` instead of
    /// failing, mirroring `readHeadBranch`.
    ///
    /// # Errors
    /// Propagates git failures and a missing working directory.
    pub fn branch_status(&self, cwd: &Path) -> Result<VcsBranchStatus, VcsOpError> {
        if self.repository_paths(cwd)?.is_none() {
            return Ok(VcsBranchStatus {
                ref_name: None,
                is_repo: false,
            });
        }
        Ok(VcsBranchStatus {
            ref_name: self.current_branch(cwd),
            is_repo: true,
        })
    }

    /// Digest of the branch snapshot, `GitVcsStatusRemoteShape.refsDigest`.
    ///
    /// # Errors
    /// Propagates git failures.
    pub fn refs_digest(&self, cwd: &Path) -> Option<String> {
        let output = self
            .run(
                "GitVcsDriver.readRefSnapshot",
                "git for-each-ref",
                cwd,
                &[
                    "for-each-ref",
                    "--format=%(refname) %(objectname)",
                    "refs/heads",
                    "refs/remotes",
                ],
                false,
            )
            .ok()?;
        if !output.success() {
            return None;
        }
        let digest = sha256_hex(output.stdout.trim().as_bytes());
        Some(utf8_prefix(&digest, 32))
    }

    /// Refreshes the remote-tracking refs so `aheadCount`/`behindCount` are not stale.
    /// A failing or slow fetch never fails the status: like TS `STATUS_UPSTREAM_REFRESH_TIMEOUT`,
    /// it is killed after [`UPSTREAM_REFRESH_TIMEOUT`].
    fn fetch_upstreams(&self, cwd: &Path) {
        let mut git = Command::new("git");
        git.current_dir(cwd)
            .args(SERVER_GIT_CONFIG_ARGS)
            .args(["fetch", "--quiet", "--no-tags", "--prune", "--all"])
            .env_clear()
            .envs(self.base_env())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let Ok(mut child) = git.spawn() else {
            return;
        };
        let deadline = std::time::Instant::now() + UPSTREAM_REFRESH_TIMEOUT;
        while std::time::Instant::now() < deadline {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    fn porcelain_snapshot(&self, cwd: &Path) -> Result<PorcelainSnapshot, VcsOpError> {
        let untracked = match self
            .config_value(cwd, "status.showUntrackedFiles")?
            .as_deref()
        {
            Some(value) if UNTRACKED_VISIBLE.contains(&value.to_lowercase().as_str()) => {
                "--untracked-files=normal"
            }
            Some(_) => "--untracked-files=no",
            None => "--untracked-files=all",
        };
        let output = self.run(
            "GitVcsDriver.readStatusLocal",
            "git status",
            cwd,
            &["status", "--porcelain=2", "--branch", "-z", untracked],
            true,
        )?;
        if !output.success() {
            return Err(VcsOpError::Git(Box::new(
                GitCommandFailure::new(
                    "GitVcsDriver.readStatusLocal",
                    "git status",
                    cwd,
                    output.stderr.trim().to_string(),
                )
                .with_exit(
                    output.exit_code,
                    output.stdout.len(),
                    output.stderr.len(),
                    &output.stderr,
                ),
            )));
        }
        let mut snapshot = PorcelainSnapshot {
            branch: None,
            upstream: None,
            ahead: 0,
            behind: 0,
            files: Vec::new(),
        };
        let fields: Vec<&str> = output.stdout.split('\0').collect();
        let mut ignored = false;
        let mut index = 0usize;
        while index < fields.len() {
            let record = fields[index];
            index += 1;
            if record.is_empty() {
                continue;
            }
            if let Some(value) = record.strip_prefix("# ") {
                if let Some(field) = value.strip_prefix("branch.head ") {
                    let name = field.trim();
                    snapshot.branch = match name {
                        "(detached)" | "(unknown)" | "" => None,
                        other => Some(other.to_string()),
                    };
                    continue;
                }
                if let Some(field) = value.strip_prefix("branch.upstream ") {
                    snapshot.upstream = if field.trim().is_empty() {
                        None
                    } else {
                        Some(field.trim().to_string())
                    };
                    continue;
                }
                if let Some(field) = value.strip_prefix("branch.ab ") {
                    let (ahead, behind) = parse_branch_ab(field.trim());
                    snapshot.ahead = ahead;
                    snapshot.behind = behind;
                }
                continue;
            }
            let kind = record.chars().next().unwrap_or(' ');
            if ignored && kind == ' ' {
                continue;
            }
            ignored = matches!(kind, 'i');
            if !matches!(kind, '1' | '2' | 'u' | '?') {
                continue;
            }
            let Some(path) = porcelain_path(record) else {
                continue;
            };
            snapshot.files.push(path.to_string());
            // A rename or copy record is followed by its original path as a separate NUL field.
            if kind == '2'
                && let Some(original) = fields.get(index)
            {
                index += 1;
                if !original.is_empty() {
                    snapshot.files.push((*original).to_string());
                }
            }
        }
        Ok(snapshot)
    }

    fn config_value(&self, cwd: &Path, key: &str) -> Result<Option<String>, VcsOpError> {
        let output = self.run(
            "GitVcsDriver.readConfigValue",
            "git config",
            cwd,
            &["config", "--get", key],
            false,
        )?;
        if !output.success() {
            return Ok(None);
        }
        let trimmed = trim_ascii(&output.stdout);
        Ok(if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        })
    }

    fn numstat(
        &self,
        cwd: &Path,
        paths: &RepositoryPaths,
    ) -> Result<Vec<(String, u64, u64)>, VcsOpError> {
        let output = self.run(
            "GitVcsDriver.readStatusDetailsLocal",
            "git diff-index",
            cwd,
            &["diff-index", "-M", "--numstat", "-z", "HEAD", "--"],
            true,
        )?;
        if !output.success() {
            if !is_unborn_head_stderr(&output.stderr) {
                return Ok(Vec::new());
            }
            let empty_tree = self
                .run_with_stdin(
                    "GitVcsDriver.readStatusDetailsLocal.unborn",
                    "git hash-object",
                    cwd,
                    &["hash-object", "-t", "tree", "--stdin"],
                    true,
                    Some(&[]),
                )?
                .stdout
                .trim()
                .to_string();
            let empty = self.run(
                "GitVcsDriver.readStatusDetailsLocal.unborn",
                "git diff-index",
                cwd,
                &[
                    "diff-index",
                    "-M",
                    "--numstat",
                    "-z",
                    empty_tree.as_str(),
                    "--",
                ],
                true,
            )?;
            return Ok(numstat_by_path(&empty.stdout));
        }
        let _ = paths;
        Ok(numstat_by_path(&output.stdout))
    }

    fn has_primary_remote(&self, cwd: &Path) -> Result<bool, VcsOpError> {
        let output = self.run(
            "GitVcsDriver.readHasOriginRemote",
            "git remote",
            cwd,
            &["remote"],
            false,
        )?;
        Ok(output.success() && !trim_ascii(&output.stdout).is_empty())
    }

    fn is_default_ref(&self, cwd: &Path, branch: Option<&str>) -> bool {
        let Some(branch) = branch else {
            return false;
        };
        let remote_head = self.run(
            "GitVcsDriver.resolveDefaultBranch",
            "git rev-parse",
            cwd,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--symbolic-full-name",
                "refs/remotes/origin/HEAD",
            ],
            false,
        );
        if let Ok(output) = remote_head
            && output.success()
            && let Some(name) = default_branch_from_head_ref(output.stdout_trimmed(), "origin")
        {
            return name == branch;
        }
        matches!(branch, "main" | "master")
    }
}

/// `GIT_LIST_BRANCHES_DEFAULT_LIMIT`.
const LIST_BRANCHES_DEFAULT_LIMIT: u64 = 100;

/// `GIT_LIST_BRANCHES_MAX_LIMIT`.
pub const LIST_BRANCHES_MAX_LIMIT: u64 = 200;

/// The remote whose `HEAD` marks the default branch, preferring `origin`.
fn default_remote_name(remote_names: &[String]) -> String {
    if remote_names.iter().any(|name| name == "origin") {
        return "origin".to_string();
    }
    remote_names
        .iter()
        .rev()
        .find(|name| name.as_str() != "origin")
        .cloned()
        .unwrap_or_else(|| "origin".to_string())
}

/// Filters by query then pages, `filterBranchesForListQuery` + `paginateBranches`.
fn paginate_refs(
    refs: &[VcsRef],
    input: &ListRefsInput,
    is_at_root: bool,
    has_primary_remote: bool,
) -> ListRefsResult {
    let refs: Vec<VcsRef> = match input.query.as_deref() {
        Some(query) => {
            let needle = fold_ref_search_text(query);
            refs.iter()
                .filter(|entry| fold_ref_search_text(&entry.name).contains(&needle))
                .cloned()
                .collect()
        }
        None => refs.to_vec(),
    };
    let limit = usize::try_from(
        input
            .limit
            .unwrap_or(LIST_BRANCHES_DEFAULT_LIMIT)
            .min(LIST_BRANCHES_MAX_LIMIT),
    )
    .unwrap_or(usize::MAX);
    let cursor = usize::try_from(input.cursor.unwrap_or(0)).unwrap_or(usize::MAX);
    let total_count = u64::try_from(refs.len()).unwrap_or(u64::MAX);
    let page: Vec<VcsRef> = refs.iter().skip(cursor).take(limit).cloned().collect();
    let page_length = u64::try_from(page.len()).unwrap_or(u64::MAX);
    let next_cursor =
        (cursor as u64 + page_length < total_count).then_some(cursor as u64 + page_length);
    ListRefsResult {
        is_at_repository_root: Some(is_at_root),
        refs: page,
        is_repo: true,
        has_primary_remote,
        next_cursor,
        total_count,
    }
}

/// `foldRefSearchText`: lowercased, final sigma folded.
fn fold_ref_search_text(value: &str) -> String {
    value.to_lowercase().replace('\u{3c2}', "\u{3c3}")
}

/// `parseRemoteNamesInGitOrder`, sorted by length descending so the longest remote name wins.
fn parse_remote_names(stdout: &str) -> Vec<String> {
    let mut names: Vec<String> = stdout
        .lines()
        .map(trim_ascii)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    names
}

/// `parseRemoteRefWithRemoteNames`.
fn parse_remote_ref<'a>(
    reference: &'a str,
    remote_names: &'a [String],
) -> Option<(&'a str, &'a str, &'a str)> {
    for remote_name in remote_names {
        let prefix = format!("{remote_name}/");
        let Some(branch_name) = reference.strip_prefix(prefix.as_str()) else {
            continue;
        };
        if branch_name.is_empty() {
            return None;
        }
        return Some((reference, remote_name, branch_name));
    }
    None
}

/// `dedupeRemoteBranchesWithLocalMatches`: drop `origin/<branch>` when `<branch>` exists locally.
fn dedupe_remote_branches_with_local_matches(refs: &[VcsRef]) -> Vec<VcsRef> {
    let local: Vec<&str> = refs
        .iter()
        .filter(|r| !r.is_remote.unwrap_or(false))
        .map(|r| r.name.as_str())
        .collect();
    refs.iter()
        .filter(|r| {
            if !r.is_remote.unwrap_or(false) || r.remote_name.as_deref() != Some("origin") {
                return true;
            }
            let Some((_full, local_branch)) = r.name.split_once('/') else {
                return true;
            };
            !local.contains(&local_branch)
        })
        .cloned()
        .collect()
}

/// A ref plus the commit time it sorts by.
struct RankedRef {
    reference: VcsRef,
    last_commit: i64,
}

impl Vcs {
    fn current_branch(&self, cwd: &Path) -> Option<String> {
        let output = self
            .run(
                "GitVcsDriver.readCurrentBranch",
                "git branch",
                cwd,
                &["branch", "--show-current"],
                false,
            )
            .ok()?;
        if !output.success() {
            return None;
        }
        let branch = trim_ascii(&output.stdout);
        if branch.is_empty() {
            None
        } else {
            Some(branch.to_string())
        }
    }

    /// `resolvePrimaryDefaultBranchName`: `refs/remotes/origin/HEAD`, else the first remote.
    fn default_branch(&self, cwd: &Path, remote_names: &[String]) -> Option<String> {
        let head = self
            .run(
                "GitVcsDriver.listRefs.defaultRef",
                "git rev-parse",
                cwd,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--symbolic-full-name",
                    "refs/remotes/origin/HEAD",
                ],
                false,
            )
            .ok()?;
        if head.success()
            && let Some(name) = default_branch_from_head_ref(head.stdout_trimmed(), "origin")
        {
            return Some(name);
        }
        let first_remote = remote_names
            .iter()
            .rev()
            .find(|name| name.as_str() != "origin")?;
        let head = self
            .run(
                "GitVcsDriver.listRefs.defaultRef.fallback",
                "git rev-parse",
                cwd,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--symbolic-full-name",
                    format!("refs/remotes/{first_remote}/HEAD").as_str(),
                ],
                false,
            )
            .ok()?;
        if head.success() {
            return default_branch_from_head_ref(head.stdout_trimmed(), first_remote);
        }
        for candidate in ["main", "master"] {
            let exists = self
                .run(
                    "GitVcsDriver.listRefs.defaultRef.candidate",
                    "git show-ref",
                    cwd,
                    &[
                        "show-ref",
                        "--verify",
                        "--quiet",
                        "--end-of-options",
                        format!("refs/remotes/{first_remote}/{candidate}").as_str(),
                    ],
                    false,
                )
                .ok()?;
            if exists.success() {
                return Some(candidate.to_string());
            }
        }
        None
    }

    fn worktree_branch_paths(&self, cwd: &Path) -> Vec<(String, String)> {
        let output = self
            .run(
                "GitVcsDriver.readWorktreeBranchPaths",
                "git worktree list",
                cwd,
                &["worktree", "list", "--porcelain", "-z"],
                false,
            )
            .unwrap_or(GitOutput {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: 1,
            });
        if output.success() {
            parse_worktree_branch_paths(&output.stdout)
        } else {
            Vec::new()
        }
    }

    /// Lists branches for `vcs.listRefs`.
    ///
    /// # Errors
    /// Propagates git failures and a missing working directory.
    pub fn list_refs(&self, input: &ListRefsInput) -> Result<ListRefsResult, VcsOpError> {
        let cwd = Path::new(&input.cwd);
        let Some(paths) = self.repository_paths(cwd)? else {
            return Ok(ListRefsResult::empty());
        };
        let remote_names = parse_remote_names(&self.git_stdout(
            "GitVcsDriver.listRefs.remoteNames",
            cwd,
            &["remote"],
        )?);
        let default_remote_name = default_remote_name(&remote_names);
        let current = self.current_branch(cwd);
        let snapshot = self.git_stdout(
            "GitVcsDriver.listRefs.snapshotRefs",
            cwd,
            &[
                "for-each-ref",
                "--format=%(refname)%09%(committerdate:unix)%09%(symref)%09%(upstream)",
                "refs/heads",
                "refs/remotes",
            ],
        )?;
        let default_branch = self.default_branch(cwd, &remote_names);
        let worktrees = self.worktree_branch_paths(cwd);
        let mut ranked = ranked_refs(
            &snapshot,
            &remote_names,
            default_branch.as_deref(),
            &default_remote_name,
            current.as_deref(),
            &worktrees,
            &paths.worktree_root,
        );
        ranked.retain(|entry| match input.ref_kind {
            Some(RefKind::Local) => !entry.reference.is_remote.unwrap_or(false),
            Some(RefKind::Remote) => entry.reference.is_remote.unwrap_or(false),
            None | Some(RefKind::All) => true,
        });
        ranked.sort_by(|left, right| {
            right
                .last_commit
                .cmp(&left.last_commit)
                .then_with(|| left.reference.name.cmp(&right.reference.name))
        });
        let all = ranked
            .iter()
            .map(|entry| entry.reference.clone())
            .collect::<Vec<VcsRef>>();
        // TS `input.refresh === true` only bypasses the listRefs snapshot cache (it runs no
        // `git fetch`), and this port keeps no such cache, so it is a no-op here.
        let refs = if input.include_matching_remote_refs.unwrap_or(false) {
            all
        } else {
            dedupe_remote_branches_with_local_matches(&all)
        };
        Ok(paginate_refs(
            &refs,
            input,
            paths.is_at_root,
            !remote_names.is_empty(),
        ))
    }
}

/// Turns the `for-each-ref` snapshot into ranked refs, adding the current branch when the
/// snapshot missed it (`GitVcsDriver.readGitRefsSnapshot`).
// Reason: the snapshot is one `for-each-ref` read, so its pieces stay separate arguments.
#[allow(clippy::too_many_arguments)]
fn ranked_refs(
    snapshot: &str,
    remote_names: &[String],
    default_branch: Option<&str>,
    default_remote_name: &str,
    current: Option<&str>,
    worktrees: &[(String, String)],
    worktree_root: &Path,
) -> Vec<RankedRef> {
    let mut ranked: Vec<RankedRef> = Vec::new();
    for line in snapshot.lines() {
        let Some((full_ref_name, rest)) = line.split_once('\t') else {
            continue;
        };
        if full_ref_name.is_empty() {
            continue;
        }
        let mut fields = rest.split('\t');
        let last_commit_raw = fields.next().unwrap_or("0");
        let symbolic_target = fields.next().unwrap_or("");
        let upstream_ref = fields.next().unwrap_or("");
        if !symbolic_target.is_empty() {
            continue;
        }
        let last_commit = last_commit_raw.parse::<i64>().unwrap_or(0);
        if let Some(name) = full_ref_name.strip_prefix("refs/heads/") {
            ranked.push(RankedRef {
                reference: VcsRef {
                    name: name.to_string(),
                    is_remote: Some(false),
                    remote_name: None,
                    upstream_ref: if upstream_ref.is_empty() {
                        None
                    } else {
                        Some(upstream_ref.to_string())
                    },
                    current: current == Some(name),
                    is_default: default_branch == Some(name),
                    worktree_path: worktrees
                        .iter()
                        .find(|(branch, _)| branch == name)
                        .map(|(_, path)| path.clone()),
                },
                last_commit,
            });
            continue;
        }
        let Some(name) = full_ref_name.strip_prefix("refs/remotes/") else {
            continue;
        };
        let parsed = parse_remote_ref(name, remote_names);
        ranked.push(RankedRef {
            reference: VcsRef {
                name: name.to_string(),
                is_remote: Some(true),
                remote_name: parsed.map(|(_, remote_name, _)| remote_name.to_string()),
                upstream_ref: None,
                current: false,
                is_default: parsed.is_some_and(|(_, remote_name, branch_name)| {
                    remote_name == default_remote_name && default_branch == Some(branch_name)
                }),
                worktree_path: None,
            },
            last_commit,
        });
    }
    if let Some(current) = current
        && !ranked.iter().any(|entry| {
            !entry.reference.is_remote.unwrap_or(false) && entry.reference.name == current
        })
    {
        ranked.push(RankedRef {
            reference: VcsRef {
                name: current.to_string(),
                is_remote: Some(false),
                remote_name: None,
                upstream_ref: None,
                current: true,
                is_default: default_branch == Some(current),
                worktree_path: Some(worktree_root.display().to_string()),
            },
            last_commit: 0,
        });
    }
    ranked
}

/// Resolves an explicit worktree `path` against `cwd`.
fn resolve_worktree_path(cwd: &Path, requested: &str) -> PathBuf {
    let path = PathBuf::from(requested);
    if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    }
}

/// Suffixes the first 23 characters of a branch name for a managed worktree directory.
fn managed_worktree_dir_name(branch: &str) -> String {
    utf8_prefix(&branch.replace('/', "-"), 23)
}

impl Vcs {
    /// `git init` in `cwd` (`GitVcsDriver.initRepository`).
    ///
    /// # Errors
    /// Propagates git failures and a missing working directory.
    pub fn init(&self, cwd: &Path) -> Result<(), VcsOpError> {
        self.run_checked(
            "VcsProvisioningService.initRepository",
            "git init",
            cwd,
            &["init"],
            "Could not initialize the Git repository.",
        )
        .map(|_| ())
    }

    /// `git branch -- <refName>`, then an optional checkout (`GitVcsDriver.createRef`).
    ///
    /// # Errors
    /// Propagates validation and git failures.
    pub fn create_ref(&self, input: &CreateRefInput) -> Result<CreateRefResult, VcsOpError> {
        let cwd = Path::new(&input.cwd);
        validate_ref_name(&input.ref_name).map_err(|error| {
            rewrap_validation(error, "GitWorkflowService.createRef", "git branch", cwd)
        })?;
        self.run_checked(
            "GitWorkflowService.createRef",
            "git branch",
            cwd,
            &["branch", "--", input.ref_name.as_str()],
            "Could not create the branch.",
        )?;
        if input.switch_ref.unwrap_or(false) {
            self.switch_ref(&SwitchRefInput {
                cwd: input.cwd.clone(),
                ref_name: input.ref_name.clone(),
            })?;
        }
        Ok(CreateRefResult {
            ref_name: input.ref_name.clone(),
        })
    }

    /// `git checkout` to a local or remote-only branch
    /// (`GitVcsDriver.switchRef`).
    ///
    /// # Errors
    /// Propagates validation and git failures.
    pub fn switch_ref(&self, input: &SwitchRefInput) -> Result<SwitchRefResult, VcsOpError> {
        let cwd = Path::new(&input.cwd);
        validate_ref_name(&input.ref_name).map_err(|error| {
            rewrap_validation(error, "GitWorkflowService.switchRef", "git checkout", cwd)
        })?;
        let local = self.show_ref(cwd, &format!("refs/heads/{}", input.ref_name))?;
        let remote = self.show_ref(cwd, &format!("refs/remotes/{}", input.ref_name))?;
        if local {
            self.run_checked(
                "GitVcsDriver.switchRef",
                "git checkout",
                cwd,
                &["checkout", input.ref_name.as_str(), "--"],
                "Could not switch to the branch.",
            )?;
        } else if remote {
            let remote_ref = format!("refs/remotes/{}", input.ref_name);
            let tracking = self.local_tracking_branch(cwd, remote_ref.as_str());
            let candidate = input
                .ref_name
                .split_once('/')
                .map(|(_remote, name)| name.to_string());
            let candidate_missing = candidate
                .as_deref()
                .is_some_and(|name| !self.show_ref_or_false(cwd, &format!("refs/heads/{name}")));
            let args: Vec<String> = match (tracking, candidate, candidate_missing) {
                (Some(branch), _, _) => vec!["checkout".to_string(), branch],
                (None, Some(branch), true) => vec![
                    "checkout".to_string(),
                    "--track".to_string(),
                    "-b".to_string(),
                    branch,
                    remote_ref.clone(),
                ],
                (None, _, _) => vec![
                    "checkout".to_string(),
                    "--track".to_string(),
                    input.ref_name.clone(),
                ],
            };
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            self.run_checked(
                "GitVcsDriver.switchRef.checkout",
                "git checkout",
                cwd,
                &args,
                "Could not switch to the branch.",
            )?;
        } else {
            return Err(VcsOpError::Git(Box::new(
                GitCommandFailure::new(
                    "GitVcsDriver.switchRef",
                    "git checkout",
                    cwd,
                    format!("Branch '{}' does not exist.", input.ref_name),
                )
                .with_reason(GitFailureReason::RefNotFound),
            )));
        }
        Ok(SwitchRefResult {
            ref_name: self.current_branch(cwd),
        })
    }

    /// `git pull --ff-only` for the current branch (`GitWorkflowService.pullCurrentBranch`).
    ///
    /// # Errors
    /// Propagates validation and git failures, including a branch without an upstream.
    pub fn pull(&self, cwd: &Path) -> Result<PullResult, VcsOpError> {
        const OPERATION: &str = "GitWorkflowService.pullCurrentBranch";
        let branch = self.current_branch(cwd).ok_or_else(|| {
            VcsOpError::Git(Box::new(
                GitCommandFailure::new(
                    OPERATION,
                    "git branch",
                    cwd,
                    "The current HEAD is not a branch, so it has no upstream to pull.".to_string(),
                )
                .with_reason(GitFailureReason::RefNotFound),
            ))
        })?;
        let upstream = self
            .current_upstream_ref(cwd, Some(branch.as_str()))
            .ok_or_else(|| {
                VcsOpError::Git(Box::new(
                    GitCommandFailure::new(
                        OPERATION,
                        "git pull --ff-only",
                        cwd,
                        format!("Branch '{branch}' has no upstream to pull from."),
                    )
                    .with_reason(GitFailureReason::RefNotFound),
                ))
            })?;
        let before = self.head_sha(cwd);
        let output = self.run(
            "GitVcsDriver.pullCurrentBranch.pull",
            "git pull --ff-only",
            cwd,
            &["pull", "--ff-only"],
            false,
        )?;
        if !output.success() {
            return Err(VcsOpError::Git(Box::new(
                GitCommandFailure::new(
                    "GitVcsDriver.pullCurrentBranch.pull",
                    "git pull --ff-only",
                    cwd,
                    output.stderr.trim().to_string(),
                )
                .with_argument_count(2)
                .with_exit(
                    output.exit_code,
                    output.stdout.len(),
                    output.stderr.len(),
                    &output.stderr,
                ),
            )));
        }
        let after = self.head_sha(cwd);
        let status = match (&before, &after) {
            (Some(before), Some(after)) if before == after => "skipped_up_to_date",
            _ => "pulled",
        };
        Ok(PullResult {
            status: status.to_string(),
            ref_name: branch,
            upstream_ref: upstream,
        })
    }

    fn head_sha(&self, cwd: &Path) -> Option<String> {
        let output = self
            .run(
                "GitVcsDriver.pullCurrentBranch.beforeSha",
                "git rev-parse",
                cwd,
                &["rev-parse", "--verify", "--end-of-options", "HEAD"],
                false,
            )
            .ok()?;
        if !output.success() {
            return None;
        }
        Some(output.stdout.trim().to_string())
    }

    /// `readCurrentUpstreamRef`: `refs/heads/` and `refs/remotes/` prefixes stripped.
    fn current_upstream_ref(&self, cwd: &Path, branch: Option<&str>) -> Option<String> {
        let spec = format!("{}@{{upstream}}", branch.unwrap_or(""));
        let output = self
            .run(
                "GitVcsDriver.resolveCurrentUpstream",
                "git rev-parse",
                cwd,
                &["rev-parse", "--symbolic-full-name", spec.as_str()],
                false,
            )
            .ok()?;
        let upstream = trim_ascii(&output.stdout)
            .trim_start_matches("refs/remotes/")
            .trim_start_matches("refs/heads/")
            .to_string();
        if upstream.is_empty() || upstream == spec {
            None
        } else {
            Some(upstream)
        }
    }

    fn show_ref(&self, cwd: &Path, reference: &str) -> Result<bool, VcsOpError> {
        let output = self.run(
            "GitVcsDriver.branchExists",
            "git show-ref",
            cwd,
            &["show-ref", "--verify", "--quiet", reference],
            false,
        )?;
        Ok(output.success())
    }

    fn show_ref_or_false(&self, cwd: &Path, reference: &str) -> bool {
        self.show_ref(cwd, reference).unwrap_or(false)
    }

    /// The local branch whose upstream is `remote_ref`
    /// (`parseTrackingBranchByUpstreamRef` over `refs/heads`).
    fn local_tracking_branch(&self, cwd: &Path, remote_ref: &str) -> Option<String> {
        let snapshot = self
            .git_stdout(
                "GitVcsDriver.switchRef.localBranches",
                cwd,
                &[
                    "for-each-ref",
                    "--format=%(refname:lstrip=2)%09%(upstream)",
                    "refs/heads",
                ],
            )
            .ok()?;
        for line in snapshot.lines() {
            let Some((branch, upstream)) = line.split_once('\t') else {
                continue;
            };
            if upstream.trim() == remote_ref && !branch.is_empty() {
                return Some(branch.to_string());
            }
        }
        None
    }
}

/// `GitVcsDriverCore.createWorktree`: the managed worktree directory for a branch.
fn managed_worktree_path(
    managed_root: &Path,
    repo_name: &str,
    common_dir: &Path,
    target_branch: &str,
) -> PathBuf {
    let identity = format!("{}\u{0}{target_branch}", common_dir.display());
    let digest = sha256_hex(identity.as_bytes());
    let stem = format!(
        "{}-{}",
        managed_worktree_dir_name(target_branch),
        utf8_prefix(&digest, 16)
    );
    let parent = managed_root.join(repo_name);
    let mut candidate = parent.join(stem.clone());
    let mut suffix = 2u32;
    while candidate.exists() {
        candidate = parent.join(format!("{stem}-{suffix}"));
        suffix += 1;
    }
    candidate
}

/// Builds a pre-flight validation failure for `createWorktree`.
fn invalid_target(operation: &str, cwd: &Path, detail: String) -> VcsOpError {
    VcsOpError::InvalidRef(Box::new(GitCommandFailure::new(
        operation,
        "git worktree add",
        cwd,
        detail,
    )))
}

/// The directories `create_parent_dirs` created, so a later failure can remove them again.
fn create_parent_dirs(
    worktree_path: &Path,
    cwd: &Path,
    operation: &str,
) -> Result<Vec<PathBuf>, VcsOpError> {
    let Some(parent) = worktree_path.parent() else {
        return Ok(Vec::new());
    };
    let mut missing: Vec<PathBuf> = Vec::new();
    let mut ancestor = parent;
    while !ancestor.exists() {
        missing.push(ancestor.to_path_buf());
        let Some(next) = ancestor.parent() else {
            break;
        };
        ancestor = next;
    }
    if let Err(cause) = std::fs::create_dir_all(parent) {
        return Err(VcsOpError::Spawn(Box::new(GitCommandFailure::new(
            format!("{operation}.mkdir"),
            "git worktree add",
            cwd,
            cause.to_string(),
        ))));
    }
    missing.reverse();
    Ok(missing)
}

/// Refuses a target `git worktree add` cannot use, so nothing is created for it.
fn refuse_occupied_target(
    worktree_path: &Path,
    cwd: &Path,
    operation: &str,
) -> Result<(), VcsOpError> {
    let Ok(metadata) = std::fs::symlink_metadata(worktree_path) else {
        return Ok(());
    };
    if metadata.is_file() {
        return Err(invalid_target(
            operation,
            cwd,
            format!(
                "The worktree location \"{}\" already exists and is not a directory.",
                worktree_path.display()
            ),
        ));
    }
    if worktree_path.is_dir() {
        let mut entries = std::fs::read_dir(worktree_path).map_err(|cause| {
            VcsOpError::Spawn(Box::new(GitCommandFailure::new(
                format!("{operation}.readdir"),
                "git worktree add",
                cwd,
                cause.to_string(),
            )))
        })?;
        if entries.next().is_some() {
            return Err(invalid_target(
                operation,
                cwd,
                format!(
                    "The worktree location \"{}\" already exists and is not empty.",
                    worktree_path.display()
                ),
            ));
        }
    }
    Ok(())
}

/// Removes the directories this call created when a later step failed; only empty ones go.
fn remove_created_dirs(created: &[PathBuf]) {
    for path in created.iter().rev() {
        let _ = std::fs::remove_dir(path);
    }
}

impl Vcs {
    /// `git worktree add` (`GitVcsDriver.createWorktree`): refs and the target are validated
    /// first, then one atomic `git worktree add -b <newRefName> -- <path> <base>` creates the
    /// branch and the checkout together, so a failure leaves no branch or directory behind.
    ///
    /// `managed_root` is the T3 worktrees directory used when `input.path` is `null`.
    ///
    /// # Errors
    /// Propagates validation and git failures.
    pub fn create_worktree(
        &self,
        input: &CreateWorktreeInput,
        managed_root: &Path,
    ) -> Result<CreateWorktreeResult, VcsOpError> {
        const OPERATION: &str = "GitWorkflowService.createWorktree";
        const COMMAND: &str = "git worktree add";
        let cwd = Path::new(&input.cwd);
        validate_ref_name(&input.ref_name)
            .map_err(|error| rewrap_validation(error, OPERATION, COMMAND, cwd))?;
        if let Some(new_ref_name) = input.new_ref_name.as_deref() {
            validate_ref_name(new_ref_name)
                .map_err(|error| rewrap_validation(error, OPERATION, COMMAND, cwd))?;
        }
        if let Some(base_ref_name) = input.base_ref_name.as_deref() {
            validate_ref_name(base_ref_name)
                .map_err(|error| rewrap_validation(error, OPERATION, COMMAND, cwd))?;
        }
        let paths = self.repository_paths(cwd)?.ok_or_else(|| {
            VcsOpError::Git(Box::new(GitCommandFailure::new(
                OPERATION,
                COMMAND,
                cwd,
                "The project folder is not a Git repository.".to_string(),
            )))
        })?;
        self.refuse_subfolder_worktree(cwd, &paths)?;
        let target_branch = input
            .new_ref_name
            .clone()
            .unwrap_or_else(|| input.ref_name.clone());
        let worktree_path =
            Self::resolve_worktree_path(cwd, &paths, input, &target_branch, managed_root);
        refuse_occupied_target(&worktree_path, cwd, OPERATION)?;
        let created = create_parent_dirs(&worktree_path, cwd, OPERATION)?;
        // `baseRefName` only applies to a new branch; otherwise the ref is checked out itself.
        let start_ref: &str = match (
            input.new_ref_name.as_deref(),
            input.base_ref_name.as_deref(),
        ) {
            (Some(_), Some(base_ref_name)) => base_ref_name,
            _ => input.ref_name.as_str(),
        };
        let path_arg = worktree_path.display().to_string();
        let mut args: Vec<&str> = vec!["worktree", "add"];
        if input.new_ref_name.is_some() {
            args.push("-b");
            args.push(target_branch.as_str());
        }
        args.extend(["--", path_arg.as_str(), start_ref]);
        if let Err(cause) = self.run_checked(
            OPERATION,
            COMMAND,
            cwd,
            &args,
            "Could not create the worktree.",
        ) {
            if let Some(new_ref_name) = input.new_ref_name.as_deref() {
                let _ = self.run(
                    "GitVcsDriver.createWorktree.cleanup",
                    "git branch",
                    cwd,
                    &["branch", "-D", "--end-of-options", new_ref_name],
                    false,
                );
            }
            remove_created_dirs(&created);
            return Err(cause);
        }
        Ok(CreateWorktreeResult {
            worktree: CreatedWorktree {
                path: path_arg,
                ref_name: target_branch,
            },
        })
    }

    /// Refuses a worktree for a project folder that is not tracked by its repository root
    /// (`GitVcsDriver.createWorktree`).
    fn refuse_subfolder_worktree(
        &self,
        cwd: &Path,
        paths: &RepositoryPaths,
    ) -> Result<(), VcsOpError> {
        let prefix = self.git_stdout(
            "GitVcsDriver.createWorktree.prefix",
            cwd,
            &["rev-parse", "--show-prefix"],
        )?;
        if prefix.trim().is_empty() {
            return Ok(());
        }
        let tracked = self.run(
            "GitVcsDriver.createWorktree.tracked",
            "git rev-parse",
            cwd,
            &["rev-parse", "--verify", "--quiet", "HEAD:./"],
            false,
        )?;
        if tracked.success() {
            return Ok(());
        }
        Err(VcsOpError::Git(Box::new(GitCommandFailure::new(
            "GitVcsDriver.createWorktree",
            "git worktree add",
            cwd,
            format!(
                "Cannot create a worktree from \"{}\" because it is not tracked by the Git repository at \"{}\" that contains it. Add the repository root as a project to create a worktree of that repository, or run git init in the project folder to give it its own repository.",
                cwd.display(),
                paths.worktree_root.display()
            ),
        ))))
    }

    /// The explicit `path` resolved against `cwd`, else the managed directory under `managed_root`.
    fn resolve_worktree_path(
        cwd: &Path,
        paths: &RepositoryPaths,
        input: &CreateWorktreeInput,
        target_branch: &str,
        managed_root: &Path,
    ) -> PathBuf {
        match input.path.as_deref() {
            Some(requested) if !requested.is_empty() => resolve_worktree_path(cwd, requested),
            _ => {
                let repo_name = cwd.file_name().map_or_else(
                    || "repository".to_string(),
                    |name| name.to_string_lossy().into_owned(),
                );
                managed_worktree_path(managed_root, &repo_name, &paths.common_dir, target_branch)
            }
        }
    }

    /// The paths `git worktree list --porcelain` registers.
    fn registered_worktree_paths(&self, cwd: &Path) -> Vec<PathBuf> {
        let Ok(output) = self.run(
            "worktreeRemoval.registeredWorktrees",
            "git worktree list",
            cwd,
            &["worktree", "list", "--porcelain"],
            false,
        ) else {
            return Vec::new();
        };
        if !output.success() {
            return Vec::new();
        }
        output
            .stdout
            .lines()
            .filter_map(|line| line.strip_prefix("worktree "))
            .map(|path| PathBuf::from(trim_ascii(path)))
            .collect()
    }

    /// True when `worktree_path` is one of the repository's registered worktrees.
    fn is_registered_worktree(&self, cwd: &Path, worktree_path: &Path) -> bool {
        let canonical = std::fs::canonicalize(worktree_path).ok();
        self.registered_worktree_paths(cwd)
            .iter()
            .any(|registered| {
                if registered == worktree_path {
                    return true;
                }
                match (&canonical, std::fs::canonicalize(registered).ok()) {
                    (Some(target), Some(other)) => target == &other,
                    _ => false,
                }
            })
    }

    /// `git worktree remove` (`worktreeRemoval.removeLinkedWorktree`).
    ///
    /// # Errors
    /// Propagates validation and git failures, including a refusal without `force` on a dirty
    /// worktree and a path that is not a registered worktree.
    pub fn remove_worktree(&self, input: &RemoveWorktreeInput) -> Result<(), VcsOpError> {
        const OPERATION: &str = "worktreeRemoval.removeLinkedWorktree";
        const COMMAND: &str = "git worktree remove";
        let cwd = Path::new(&input.cwd);
        let requested = trim_ascii(&input.path);
        if requested.is_empty() {
            return Err(invalid_target(
                OPERATION,
                cwd,
                "The worktree path cannot be empty.".to_string(),
            ));
        }
        if requested.starts_with('-') {
            return Err(invalid_target(
                OPERATION,
                cwd,
                "Worktree paths cannot start with '-'.".to_string(),
            ));
        }
        let worktree_path = resolve_worktree_path(cwd, &input.path);
        if !self.is_registered_worktree(cwd, &worktree_path) {
            return Err(invalid_target(
                OPERATION,
                cwd,
                format!(
                    "'{}' is not a Git worktree of this repository.",
                    worktree_path.display()
                ),
            ));
        }
        let path_arg = worktree_path.display().to_string();
        let mut args: Vec<String> = vec![
            "-c".to_string(),
            "status.showUntrackedFiles=normal".to_string(),
            "worktree".to_string(),
            "remove".to_string(),
        ];
        if input.force.unwrap_or(false) {
            args.push("--force".to_string());
        }
        args.push("--".to_string());
        args.push(path_arg.clone());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = self.run(OPERATION, COMMAND, cwd, &args, false)?;
        if output.success() {
            return Ok(());
        }
        let missing = output
            .stderr
            .to_lowercase()
            .contains("is not a working tree")
            && !worktree_path.exists();
        if missing {
            self.run(
                format!("{OPERATION}.prune").as_str(),
                "git worktree prune",
                cwd,
                &["worktree", "prune"],
                false,
            )?;
            return Ok(());
        }
        Err(VcsOpError::Git(Box::new(
            GitCommandFailure::new(OPERATION, COMMAND, cwd, output.stderr.trim().to_string())
                .with_argument_count(args.len())
                .with_exit(
                    output.exit_code,
                    output.stdout.len(),
                    output.stderr.len(),
                    &output.stderr,
                ),
        )))
    }
}
