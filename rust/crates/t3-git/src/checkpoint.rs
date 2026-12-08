//! Hidden-ref checkpoints under `refs/t3/orchestration-v2/checkpoints` (lane F2-06).
//!
//! Port of the plain-repository path of `GitVcsDriver.checkpoints` plus
//! `CheckpointService.checkpointRefForScopeOrdinal`. Left out of the port, as the ticket asks:
//! sparse checkouts, submodules, Git LFS storage, large-file limits, the reusable capture index,
//! turn-start and branch-switch commits, `copyCheckpointRef`/`copyCheckpointRefIfUnchanged`,
//! ignored workspace folders, `excludePaths` filters and the `fallbackToHead` restore option.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};

/// Ref namespace the checkpoint store owns; nothing else under `refs/t3` is a checkpoint.
pub const CHECKPOINT_REFS_PREFIX: &str = "refs/t3/orchestration-v2/checkpoints";

/// TS `CHECKPOINT_DIFF_MAX_OUTPUT_BYTES`.
pub const CHECKPOINT_DIFF_MAX_OUTPUT_BYTES: usize = 10_000_000;
const GIT_DIFF_TIMEOUT: Duration = Duration::from_secs(60);
const GIT_STDERR_MAX_BYTES: usize = 1024 * 1024;

/// Author and committer of every checkpoint commit, matching the TS driver's `checkpointIdentity`.
const CHECKPOINT_AUTHOR_NAME: &str = "T3 Code";
const CHECKPOINT_AUTHOR_EMAIL: &str = "t3code@users.noreply.github.com";

/// Trailer marking where HEAD's reflog stood when a checkpoint was taken.
const HEAD_MARK_TRAILER: &str = "T3-Head-Moved-At";

/// Newest-first bound on the HEAD reflog scan, matching the TS driver.
const HEAD_MOVES_SCAN_LIMIT: usize = 512;

/// Environment variables that would redirect a git process away from this repository's store.
const FORBIDDEN_GIT_ENV: [&str; 7] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_QUARANTINE_PATH",
];

/// The `refs/t3/orchestration-v2/checkpoints/<scope key>/ordinal/<n>` ref for one scope ordinal.
///
/// The scope key is the first 32 hex chars of `sha256(scopeId)`, base64url-encoded without padding.
#[must_use]
pub fn checkpoint_ref_for_scope_ordinal(scope_id: &str, ordinal: u64) -> String {
    let digest = hex::encode(Sha256::digest(scope_id.as_bytes()));
    let scope_key = URL_SAFE_NO_PAD.encode(&digest.as_bytes()[..32]);
    format!("{CHECKPOINT_REFS_PREFIX}/{scope_key}/ordinal/{ordinal}")
}

/// Errors from the checkpoint store.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CheckpointError {
    /// `git` could not be started.
    #[error("could not spawn git: {0}")]
    Spawn(String),
    /// A git command failed.
    #[error("git {command} in {cwd} exited with {code}: {stderr}")]
    Git {
        /// Command line that failed.
        command: String,
        /// Working directory the command ran in.
        cwd: String,
        /// Exit code.
        code: i32,
        /// Trimmed stderr.
        stderr: String,
    },
    /// A git process exceeded its output cap.
    #[error("git {command} in {cwd} exceeded {max_bytes} bytes of {stream} output")]
    OutputLimit {
        /// Command line that overflowed.
        command: String,
        /// Working directory the command ran in.
        cwd: String,
        /// The output stream that overflowed.
        stream: &'static str,
        /// The configured byte cap.
        max_bytes: usize,
    },
    /// A git process did not finish in time and was killed and reaped.
    #[error("git {command} in {cwd} timed out after {timeout_ms}ms")]
    Timeout {
        /// Command line that timed out.
        command: String,
        /// Working directory the command ran in.
        cwd: String,
        /// The command timeout.
        timeout_ms: u128,
    },
    /// A git process pipe could not be read.
    #[error("git {command} in {cwd}: {message}")]
    Process {
        /// Command line that failed.
        command: String,
        /// Working directory the command ran in.
        cwd: String,
        /// What failed.
        message: String,
    },
    /// A checkpoint ref failed validation and was never passed to git.
    #[error("invalid checkpoint ref {checkpoint_ref}: {reason}")]
    InvalidRef {
        /// The rejected ref.
        checkpoint_ref: String,
        /// Why the ref was rejected.
        reason: String,
    },
    /// `git write-tree` or `git commit-tree` came back without an oid.
    #[error("git {command} in {cwd} returned an empty oid")]
    EmptyOid {
        /// Command line that returned nothing.
        command: String,
        /// Working directory the command ran in.
        cwd: String,
    },
    /// The temporary checkpoint index could not be created or removed.
    #[error("checkpoint index {path}: {reason}")]
    Index {
        /// Path of the temporary index.
        path: String,
        /// What went wrong.
        reason: String,
    },
}

/// A diff rendering the checkpoint driver can produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffFormat {
    /// `git diff --patch`.
    #[default]
    Patch,
    /// `git diff --numstat -z`.
    Numstat,
}

/// One `diff_checkpoints` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffInput {
    /// Ref the diff starts at.
    pub from: String,
    /// Ref the diff ends at.
    pub to: String,
    /// Passes `--ignore-all-space` to git.
    pub ignore_whitespace: bool,
    /// Patch or NUL-separated numstat rendering.
    pub format: DiffFormat,
    /// Repository-relative paths to limit the diff to; `None` diffs everything.
    pub file_paths: Option<Vec<String>>,
}

/// The commits and heads a capture spans, as `captureCheckpoint` returns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointRange {
    /// Commit the range starts at.
    pub from: String,
    /// Commit the range ends at.
    pub to: String,
    /// Unix commit time of `from`.
    pub from_captured_at: String,
    /// HEAD the range started on.
    pub start_head: String,
    /// HEAD the new commit names as its parent.
    pub end_head: String,
    /// Whether the captured tree equals the previous checkpoint's tree.
    pub unchanged: bool,
}

/// A HEAD reflog entry, newest first, as read by the checkpoint driver.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HeadMove {
    to: String,
    at: String,
    reason: String,
}

/// One finished git process.
#[derive(Debug, PartialEq, Eq)]
struct GitOutput {
    stdout: String,
    stderr: String,
    code: i32,
}

/// One finished capped process. A truncated stdout is kept; the child was killed as soon as the
/// cap was crossed, so nothing larger is ever buffered.
struct CappedGitOutput {
    stdout: String,
    stderr: String,
    code: i32,
    stdout_truncated: bool,
}

/// Reads and writes checkpoint refs in one repository by running `git`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckpointStore {
    env: Vec<(String, String)>,
}

impl CheckpointStore {
    /// A store with no extra environment.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A store that adds `env` to every git process; tests pin the author and committer dates with it.
    #[must_use]
    pub fn with_env(env: Vec<(String, String)>) -> Self {
        Self { env }
    }

    /// Captures the whole worktree into `checkpoint_ref` and returns the range from
    /// `previous_checkpoint_ref`, or `None` when there is no previous checkpoint.
    ///
    /// Never touches HEAD, the real index or a user ref: the worktree is staged into a temporary
    /// index and the commit is published with `update-ref`.
    pub fn capture_checkpoint(
        &self,
        cwd: &Path,
        checkpoint_ref: &str,
        previous_checkpoint_ref: Option<&str>,
    ) -> Result<Option<CheckpointRange>, CheckpointError> {
        validate_checkpoint_ref(checkpoint_ref)?;
        if let Some(previous) = previous_checkpoint_ref {
            validate_checkpoint_ref(previous)?;
        }
        let head = self.resolve_head(cwd)?;
        let index = TempIndex::new()?;
        let capture_env = self.commit_env(&index.path);
        let moves = self.head_moves(cwd)?;
        let head_mark = head_mark(&moves, head.as_deref());
        let message = format!(
            "t3 checkpoint ref={checkpoint_ref}{}",
            head_mark.map_or_else(String::new, |mark| format!(
                "\n\n{HEAD_MARK_TRAILER}: {mark}"
            ))
        );

        if head.is_some() {
            // A fresh index file is empty, so a repository without HEAD needs no read-tree.
            self.git(cwd, &["read-tree", "HEAD"], &capture_env)?;
        }
        self.git(
            cwd,
            &["-c", "core.safecrlf=false", "add", "-A", "--", "."],
            &capture_env,
        )?;
        let mut write_tree_args = durable_write_args();
        write_tree_args.push("write-tree");
        let tree = self.trimmed_stdout(cwd, &write_tree_args, &capture_env)?;
        if tree.is_empty() {
            return Err(CheckpointError::EmptyOid {
                command: "git write-tree".to_owned(),
                cwd: cwd.display().to_string(),
            });
        }

        let mut args = durable_write_args();
        args.push("commit-tree");
        args.push(&tree);
        if let Some(head) = head.as_deref() {
            args.push("-p");
            args.push(head);
        }
        args.push("-m");
        args.push(&message);
        let commit = self.trimmed_stdout(cwd, &args, &capture_env)?;
        if commit.is_empty() {
            return Err(CheckpointError::EmptyOid {
                command: "git commit-tree".to_owned(),
                cwd: cwd.display().to_string(),
            });
        }

        let mut update_args = durable_write_args();
        update_args.extend([
            "update-ref",
            "--end-of-options",
            checkpoint_ref,
            commit.as_str(),
        ]);
        self.git(cwd, &update_args, &[])?;

        let Some(previous_ref) = previous_checkpoint_ref else {
            return Ok(None);
        };
        let Some(previous) = self.read_checkpoint(cwd, previous_ref)? else {
            return Ok(None);
        };
        Ok(Some(CheckpointRange {
            from: previous.commit,
            to: commit,
            from_captured_at: previous.captured_at,
            start_head: previous.head,
            end_head: head.unwrap_or_default(),
            unchanged: tree == previous.tree,
        }))
    }

    /// Whether `checkpoint_ref` resolves to a commit in this repository.
    pub fn has_checkpoint_ref(
        &self,
        cwd: &Path,
        checkpoint_ref: &str,
    ) -> Result<bool, CheckpointError> {
        validate_checkpoint_ref(checkpoint_ref)?;
        Ok(self
            .resolve_checkpoint_commit(cwd, checkpoint_ref)?
            .is_some())
    }

    /// Restores `checkpoint_ref` into the worktree and the index, cleaning untracked files.
    ///
    /// Returns `false` when the ref is missing, leaving the worktree alone.
    pub fn restore_checkpoint(
        &self,
        cwd: &Path,
        checkpoint_ref: &str,
    ) -> Result<bool, CheckpointError> {
        validate_checkpoint_ref(checkpoint_ref)?;
        let Some(commit) = self.resolve_checkpoint_commit(cwd, checkpoint_ref)? else {
            return Ok(false);
        };
        let tracked = self.git(
            cwd,
            &[
                "ls-files",
                "--cached",
                &format!("--with-tree={commit}"),
                "-z",
                "--",
                ".",
            ],
            &[],
        )?;
        if !tracked.stdout.is_empty() {
            self.git(
                cwd,
                &[
                    "restore",
                    "--source",
                    &commit,
                    "--worktree",
                    "--staged",
                    "--ignore-skip-worktree-bits",
                    "--",
                    ".",
                ],
                &[],
            )?;
        }
        // Removing a new .gitignore exposes the files it hid, so clean until nothing is left.
        let c_locale = vec![("LC_ALL".to_owned(), "C".to_owned())];
        let mut cleaned = self.git(cwd, &["clean", "-fd", "--", "."], &c_locale)?;
        for _ in 1..3 {
            if !removed_lines(&cleaned.stdout) {
                break;
            }
            std::fs::create_dir_all(cwd).map_err(|error| CheckpointError::Index {
                path: cwd.display().to_string(),
                reason: error.to_string(),
            })?;
            cleaned = self.git(cwd, &["clean", "-fd", "--", "."], &c_locale)?;
        }
        if removed_lines(&cleaned.stdout) {
            let remaining = self.git(cwd, &["clean", "-dn", "--", "."], &c_locale)?;
            if remaining
                .stdout
                .lines()
                .any(|line| line.starts_with("Would remove "))
            {
                return Err(CheckpointError::Git {
                    command: "git clean".to_owned(),
                    cwd: cwd.display().to_string(),
                    code: remaining.code,
                    stderr: "untracked files remain".to_owned(),
                });
            }
        }
        self.git(cwd, &["reset", "--quiet", "--", "."], &[])?;
        Ok(true)
    }

    /// Renders the diff between two checkpoint refs, capped at the TS default output size.
    ///
    /// An empty `file_paths` list produces an empty string, as the TS driver does.
    pub fn diff_checkpoints(
        &self,
        cwd: &Path,
        input: &DiffInput,
    ) -> Result<String, CheckpointError> {
        self.diff_checkpoints_with_limit(cwd, input, CHECKPOINT_DIFF_MAX_OUTPUT_BYTES)
    }

    /// Renders the diff with an explicit stdout byte cap. Patch output is truncated at the cap;
    /// numstat output instead errors because a cut NUL record stream is not meaningful.
    pub fn diff_checkpoints_with_limit(
        &self,
        cwd: &Path,
        input: &DiffInput,
        max_output_bytes: usize,
    ) -> Result<String, CheckpointError> {
        validate_checkpoint_ref(&input.from)?;
        validate_checkpoint_ref(&input.to)?;
        if input.file_paths.as_ref().is_some_and(Vec::is_empty) {
            return Ok(String::new());
        }
        let from = format!("{}^{{commit}}", input.from);
        let to = format!("{}^{{commit}}", input.to);
        let pathspecs = input
            .file_paths
            .iter()
            .flatten()
            .map(|file| format!(":(top,literal){file}"))
            .collect::<Vec<String>>();
        let mut args = vec![
            "-c",
            "diff.relative=false",
            "-c",
            "diff.suppressBlankEmpty=false",
            "diff",
        ];
        args.extend(match input.format {
            DiffFormat::Patch => vec!["--patch"],
            DiffFormat::Numstat => vec!["--numstat", "-z"],
        });
        args.extend([
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--submodule=short",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ]);
        if input.ignore_whitespace {
            args.push("--ignore-all-space");
        }
        args.push("--end-of-options");
        args.push(from.as_str());
        args.push(to.as_str());
        if input.file_paths.is_some() {
            args.push("--");
            args.extend(pathspecs.iter().map(String::as_str));
        }
        let result = self.run_capped(cwd, &args, &[], max_output_bytes, GIT_DIFF_TIMEOUT)?;
        if result.stdout_truncated && input.format == DiffFormat::Numstat {
            return Err(CheckpointError::OutputLimit {
                command: "git diff".to_owned(),
                cwd: cwd.display().to_string(),
                stream: "stdout",
                max_bytes: max_output_bytes,
            });
        }
        if !result.stdout_truncated && result.code != 0 {
            let stderr = result.stderr.trim();
            return Err(CheckpointError::Git {
                command: "git diff".to_owned(),
                cwd: cwd.display().to_string(),
                code: result.code,
                stderr: if stderr.is_empty() {
                    "Checkpoint ref is unavailable for diff operation.".to_owned()
                } else {
                    stderr.to_owned()
                },
            });
        }
        Ok(result.stdout)
    }

    /// Deletes each ref, ignoring refs that are already absent.
    pub fn delete_checkpoint_refs(
        &self,
        cwd: &Path,
        checkpoint_refs: &[String],
    ) -> Result<(), CheckpointError> {
        for checkpoint_ref in checkpoint_refs {
            validate_checkpoint_ref(checkpoint_ref)?;
        }
        for checkpoint_ref in checkpoint_refs {
            let _ = self.git_tolerant(
                cwd,
                &["update-ref", "-d", "--end-of-options", checkpoint_ref],
                &[],
            );
        }
        Ok(())
    }

    /// Every ref under [`CHECKPOINT_REFS_PREFIX`], in git's sorted order.
    pub fn list_checkpoint_refs(&self, cwd: &Path) -> Result<Vec<String>, CheckpointError> {
        let result = self.git(
            cwd,
            &[
                "for-each-ref",
                "--format=%(refname)",
                CHECKPOINT_REFS_PREFIX,
            ],
            &[],
        )?;
        Ok(result
            .stdout
            .lines()
            .map(str::to_owned)
            .filter(|line| !line.is_empty())
            .collect())
    }

    /// Runs `git args` in `cwd`, failing on a non-zero exit.
    fn git(
        &self,
        cwd: &Path,
        args: &[&str],
        extra_env: &[(String, String)],
    ) -> Result<GitOutput, CheckpointError> {
        self.run(cwd, args, extra_env).and_then(|output| {
            if output.code == 0 {
                Ok(output)
            } else {
                Err(Self::git_error(cwd, args, &output))
            }
        })
    }

    /// Runs `git args` in `cwd` and returns its output whatever the exit code.
    fn git_tolerant(
        &self,
        cwd: &Path,
        args: &[&str],
        extra_env: &[(String, String)],
    ) -> Result<GitOutput, CheckpointError> {
        self.run(cwd, args, extra_env)
    }

    /// Resolves the commit a checkpoint ref names, or `None` when the ref is absent.
    fn resolve_checkpoint_commit(
        &self,
        cwd: &Path,
        checkpoint_ref: &str,
    ) -> Result<Option<String>, CheckpointError> {
        let output = self.run(
            cwd,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &format!("{checkpoint_ref}^{{commit}}"),
            ],
            &[("LC_ALL".to_owned(), "C".to_owned())],
        )?;
        match output.code {
            0 => Ok(Some(output.stdout.trim().to_owned())),
            // `--quiet` reports an absent ref as exit 1 with nothing on stderr.
            1 if output.stderr.trim().is_empty() => Ok(None),
            _ => Err(Self::git_error(cwd, &["git rev-parse"], &output)),
        }
    }

    /// Resolves HEAD to a commit, or `None` in a repository without one.
    fn resolve_head(&self, cwd: &Path) -> Result<Option<String>, CheckpointError> {
        let output = self.run(
            cwd,
            &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
            &[("LC_ALL".to_owned(), "C".to_owned())],
        )?;
        match output.code {
            0 => Ok(Some(output.stdout.trim().to_owned())),
            1 => Ok(None),
            _ => Err(Self::git_error(cwd, &["git rev-parse"], &output)),
        }
    }

    /// Reads the previous checkpoint's commit, tree, time and HEAD in one `git log`.
    fn read_checkpoint(
        &self,
        cwd: &Path,
        checkpoint_ref: &str,
    ) -> Result<Option<PreviousCheckpoint>, CheckpointError> {
        validate_checkpoint_ref(checkpoint_ref)?;
        let output = self.git_tolerant(
            cwd,
            &[
                "-c",
                "log.showSignature=false",
                "log",
                "--no-walk",
                "--format=%H %T %ct %P%n%B",
                &format!("{checkpoint_ref}^{{commit}}"),
            ],
            &[],
        )?;
        if output.code != 0 {
            return Ok(None);
        }
        let line = output.stdout.split('\n').next().unwrap_or_default();
        let mut fields = line.split(' ');
        let (Some(commit), Some(tree), Some(captured_at)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Ok(None);
        };
        if commit.is_empty() || tree.is_empty() {
            return Ok(None);
        }
        Ok(Some(PreviousCheckpoint {
            commit: commit.to_owned(),
            tree: tree.to_owned(),
            captured_at: captured_at.to_owned(),
            head: fields.next().unwrap_or_default().to_owned(),
        }))
    }

    /// Newest-first HEAD reflog entries, newest first; an unreadable reflog reads as empty.
    fn head_moves(&self, cwd: &Path) -> Result<Vec<HeadMove>, CheckpointError> {
        let limit = HEAD_MOVES_SCAN_LIMIT.to_string();
        let output = self.git_tolerant(
            cwd,
            &[
                "-c",
                "log.showSignature=false",
                "log",
                "--walk-reflogs",
                "-n",
                &limit,
                "--date=unix",
                "--format=%H %gd %gs",
                "HEAD",
                "--",
            ],
            &[],
        )?;
        if output.code != 0 {
            return Ok(Vec::new());
        }
        Ok(parse_head_moves(&output.stdout))
    }

    /// Runs one git process, replacing the inherited object and index selectors.
    fn run(
        &self,
        cwd: &Path,
        args: &[&str],
        extra_env: &[(String, String)],
    ) -> Result<GitOutput, CheckpointError> {
        let mut command = self.command(cwd, args, extra_env);
        let output = command
            .output()
            .map_err(|error| CheckpointError::Spawn(error.to_string()))?;
        Ok(GitOutput {
            stdout: decode_stdout(&output.stdout),
            stderr: decode_stdout(&output.stderr),
            code: output.status.code().ok_or_else(|| {
                CheckpointError::Spawn("git was terminated by a signal".to_owned())
            })?,
        })
    }

    /// Builds the shared git command line, replacing inherited repository selectors.
    fn command(&self, cwd: &Path, args: &[&str], extra_env: &[(String, String)]) -> Command {
        let mut command = Command::new("git");
        command.args(args).current_dir(cwd);
        for name in FORBIDDEN_GIT_ENV {
            command.env_remove(name);
        }
        for (name, value) in &self.env {
            command.env(name, value);
        }
        for (name, value) in extra_env {
            command.env(name, value);
        }
        command
    }

    /// Runs one git process with streamed, capped output and a timeout. The stdout reader
    /// discards bytes after the cap and flips an atomic flag; the supervising thread kills and
    /// reaps the child as soon as that flag or the deadline is reached.
    fn run_capped(
        &self,
        cwd: &Path,
        args: &[&str],
        extra_env: &[(String, String)],
        max_stdout_bytes: usize,
        timeout: Duration,
    ) -> Result<CappedGitOutput, CheckpointError> {
        let mut command = self.command(cwd, args, extra_env);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| CheckpointError::Spawn(error.to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| CheckpointError::Spawn("git stdout could not be piped".to_owned()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| CheckpointError::Spawn("git stderr could not be piped".to_owned()))?;
        let stdout_overflow = Arc::new(AtomicBool::new(false));
        let stderr_overflow = Arc::new(AtomicBool::new(false));
        let stdout_thread = capture_capped(stdout, max_stdout_bytes, Arc::clone(&stdout_overflow));
        let stderr_thread =
            capture_capped(stderr, GIT_STDERR_MAX_BYTES, Arc::clone(&stderr_overflow));
        let started = Instant::now();
        let mut timeout_hit = false;
        let status = loop {
            if stdout_overflow.load(Ordering::Relaxed) || stderr_overflow.load(Ordering::Relaxed) {
                let _ = child.kill();
            }
            if started.elapsed() >= timeout {
                timeout_hit = true;
                let _ = child.kill();
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                Err(error) => {
                    return Err(CheckpointError::Process {
                        command: args.join(" "),
                        cwd: cwd.display().to_string(),
                        message: format!("failed to wait for git: {error}"),
                    });
                }
            }
        };
        let stdout_bytes = stdout_thread.join().map_err(|_| CheckpointError::Process {
            command: args.join(" "),
            cwd: cwd.display().to_string(),
            message: "the stdout reader panicked".to_owned(),
        })?;
        let stderr_bytes = stderr_thread.join().map_err(|_| CheckpointError::Process {
            command: args.join(" "),
            cwd: cwd.display().to_string(),
            message: "the stderr reader panicked".to_owned(),
        })?;
        if timeout_hit {
            return Err(CheckpointError::Timeout {
                command: args.join(" "),
                cwd: cwd.display().to_string(),
                timeout_ms: timeout.as_millis(),
            });
        }
        if stderr_overflow.load(Ordering::Relaxed) {
            return Err(CheckpointError::OutputLimit {
                command: args.join(" "),
                cwd: cwd.display().to_string(),
                stream: "stderr",
                max_bytes: GIT_STDERR_MAX_BYTES,
            });
        }
        let stdout_bytes = stdout_bytes.map_err(|error| CheckpointError::Process {
            command: args.join(" "),
            cwd: cwd.display().to_string(),
            message: format!("failed to read git stdout: {error}"),
        })?;
        let stderr_bytes = stderr_bytes.map_err(|error| CheckpointError::Process {
            command: args.join(" "),
            cwd: cwd.display().to_string(),
            message: format!("failed to read git stderr: {error}"),
        })?;
        Ok(CappedGitOutput {
            stdout: decode_stdout(&stdout_bytes),
            stderr: decode_stdout(&stderr_bytes),
            code: status.code().unwrap_or(-1),
            stdout_truncated: stdout_overflow.load(Ordering::Relaxed),
        })
    }

    /// Runs a git process and returns its trimmed stdout, failing on a non-zero exit.
    fn trimmed_stdout(
        &self,
        cwd: &Path,
        args: &[&str],
        extra_env: &[(String, String)],
    ) -> Result<String, CheckpointError> {
        Ok(self.git(cwd, args, extra_env)?.stdout.trim().to_owned())
    }

    /// Environment for the commands that write objects through the temporary index.
    fn commit_env(&self, index_path: &Path) -> Vec<(String, String)> {
        let mut env = self.env.clone();
        env.push((
            "GIT_INDEX_FILE".to_owned(),
            index_path.display().to_string(),
        ));
        env.push((
            "GIT_AUTHOR_NAME".to_owned(),
            CHECKPOINT_AUTHOR_NAME.to_owned(),
        ));
        env.push((
            "GIT_AUTHOR_EMAIL".to_owned(),
            CHECKPOINT_AUTHOR_EMAIL.to_owned(),
        ));
        env.push((
            "GIT_COMMITTER_NAME".to_owned(),
            CHECKPOINT_AUTHOR_NAME.to_owned(),
        ));
        env.push((
            "GIT_COMMITTER_EMAIL".to_owned(),
            CHECKPOINT_AUTHOR_EMAIL.to_owned(),
        ));
        env
    }

    /// Builds the error for a failed git process.
    fn git_error(cwd: &Path, args: &[&str], output: &GitOutput) -> CheckpointError {
        CheckpointError::Git {
            command: args.join(" "),
            cwd: cwd.display().to_string(),
            code: output.code,
            stderr: output.stderr.trim().to_owned(),
        }
    }
}

/// The previous checkpoint, as one `git log` line reports it.
#[derive(Debug, PartialEq, Eq)]
struct PreviousCheckpoint {
    commit: String,
    tree: String,
    captured_at: String,
    head: String,
}

/// Collision guard for temporary index directories, on top of pid and nanos.
static TEMP_INDEX_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A private directory holding the capture's temporary index, removed when the capture ends.
struct TempIndex {
    dir: PathBuf,
    path: PathBuf,
}

impl TempIndex {
    /// Creates the private directory a capture stages into; the index file appears on first write.
    fn new() -> Result<Self, CheckpointError> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let pid = std::process::id();
        for _ in 0..16 {
            // create_dir fails on an existing path or symlink, so a planted entry cannot be followed.
            let counter = TEMP_INDEX_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("t3-checkpoint-{pid}-{nanos}-{counter}"));
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&dir) {
                Ok(()) => {
                    return Ok(Self {
                        dir: dir.clone(),
                        path: dir.join("index"),
                    });
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(CheckpointError::Index {
                        path: dir.display().to_string(),
                        reason: error.to_string(),
                    });
                }
            }
        }
        Err(CheckpointError::Index {
            path: format!("t3-checkpoint-{pid}-{nanos}"),
            reason: "no free temporary directory name after 16 attempts".to_owned(),
        })
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Reads a process stream into at most `max_bytes`; overflow is discarded while the flag tells
/// the supervising thread to kill the child immediately.
fn capture_capped<R: std::io::Read + Send + 'static>(
    mut reader: R,
    max_bytes: usize,
    overflowed: Arc<AtomicBool>,
) -> std::thread::JoinHandle<std::io::Result<Vec<u8>>> {
    std::thread::spawn(move || {
        let mut captured = Vec::new();
        let mut total = 0u64;
        let mut buffer = [0u8; 16 * 1024];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => return Ok(captured),
                Ok(read) => {
                    total = total.saturating_add(read as u64);
                    if total > max_bytes as u64 {
                        overflowed.store(true, Ordering::Relaxed);
                    }
                    let remaining = max_bytes.saturating_sub(captured.len());
                    if remaining > 0 {
                        captured.extend_from_slice(&buffer[..read.min(remaining)]);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    })
}

/// Turns captured bytes into text, decoding invalid UTF-8 with replacement characters as TS does.
fn decode_stdout(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Rejects refs that git could misread as an option, a pathspec magic, or a ref outside the
/// checkpoint namespace; every checkpoint ref passes through here before any git command runs.
fn validate_checkpoint_ref(checkpoint_ref: &str) -> Result<(), CheckpointError> {
    let reject = |reason: &str| {
        Err(CheckpointError::InvalidRef {
            checkpoint_ref: checkpoint_ref.to_owned(),
            reason: reason.to_owned(),
        })
    };
    if checkpoint_ref.is_empty() {
        return reject("the ref is empty");
    }
    if checkpoint_ref.starts_with('-') {
        return reject("the ref starts with '-'");
    }
    if checkpoint_ref
        .chars()
        .any(|c| c.is_ascii_whitespace() || c.is_control())
    {
        return reject("the ref contains whitespace or a control character");
    }
    if checkpoint_ref.contains("..") || checkpoint_ref.contains("@{") {
        return reject("the ref contains '..' or '@{");
    }
    if checkpoint_ref
        .chars()
        .any(|c| matches!(c, '\\' | ':' | '?' | '*' | '[' | '^' | '~'))
    {
        return reject("the ref contains a reserved character");
    }
    if checkpoint_ref.ends_with('/')
        || Path::new(checkpoint_ref)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lock"))
    {
        return reject("the ref ends with '/' or '.lock'");
    }
    if !checkpoint_ref.starts_with(&format!("{CHECKPOINT_REFS_PREFIX}/")) {
        return reject("the ref is outside the checkpoint namespace");
    }
    Ok(())
}

/// The `core.fsync` pair the TS driver puts in front of every checkpoint write.
fn durable_write_args() -> Vec<&'static str> {
    let mut args = vec![
        "-c",
        "core.fsync=objects,reference",
        "-c",
        "core.fsyncMethod=fsync",
    ];
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        args.extend(["-c", "core.fsyncMethod=batch"]);
    }
    args
}

/// Parses `git log --walk-reflogs --format=%H %gd %gs` into HEAD moves, newest first.
fn parse_head_moves(stdout: &str) -> Vec<HeadMove> {
    stdout
        .split('\n')
        .filter_map(|line| {
            let mut fields = line.splitn(3, ' ');
            let to = fields.next()?;
            let selector = fields.next()?;
            let reason = fields.next()?;
            let at = selector.strip_prefix("HEAD@{")?.strip_suffix('}')?;
            if at.is_empty() || !at.bytes().all(|byte| byte.is_ascii_digit()) || to.is_empty() {
                return None;
            }
            Some(HeadMove {
                to: to.to_owned(),
                at: at.to_owned(),
                reason: reason.to_owned(),
            })
        })
        .collect()
}

/// The trailer value for a capture: the newest move's second and how many moves share it.
fn head_mark(moves: &[HeadMove], head: Option<&str>) -> Option<String> {
    let last = moves.first()?;
    if Some(last.to.as_str()) != Some(head?) {
        return None;
    }
    let count = moves.iter().filter(|move_| move_.at == last.at).count();
    Some(format!("{} {count}", last.at))
}

/// Whether a `git clean` report says it removed anything.
fn removed_lines(stdout: &str) -> bool {
    stdout.lines().any(|line| line.starts_with("Removing "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repository with one commit, ready for captures; returns the directory and its git env.
    fn init_repo() -> (tempfile::TempDir, Vec<(String, String)>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let repo = dir.path();
        let env = vec![
            ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
            ("GIT_CONFIG_SYSTEM".to_owned(), "/dev/null".to_owned()),
            ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
        ];
        let run = |args: &[&str]| {
            let output = Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "t3code@users.noreply.github.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "t3code@users.noreply.github.com")
                .output()
                .expect("run git");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").expect("write a.txt");
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "init"]);
        (dir, env)
    }

    #[test]
    fn validate_checkpoint_ref_rejects_injection_and_foreign_refs() {
        for bad in [
            "",
            "-d",
            "--foo",
            "refs/heads/main",
            "refs/t3/orchestration-v2/checkpoints/../x",
            "refs/t3/orchestration-v2/checkpoints/MTEy/ordinal/0.lock",
            "refs/t3/orchestration-v2/checkpoints/MTEy/ ",
            "refs/t3/orchestration-v2/checkpoints/MTEy/ordinal/0^{{commit}}",
            "refs/t3/orchestration-v2/checkpoints/MTEy@{0}",
        ] {
            assert!(
                validate_checkpoint_ref(bad).is_err(),
                "case {bad:?} must be rejected"
            );
        }
        assert!(
            validate_checkpoint_ref("refs/t3/orchestration-v2/checkpoints/MTEy/ordinal/0").is_ok()
        );
        let err = validate_checkpoint_ref("-d").expect_err("-d is rejected");
        assert!(matches!(err, CheckpointError::InvalidRef { .. }), "case -d");
    }

    #[test]
    fn diff_checkpoints_rejects_option_injection() {
        let (repo, env) = init_repo();
        let store = CheckpointStore::with_env(env);
        let checkpoint_ref = checkpoint_ref_for_scope_ordinal("scope:thread-1", 0);
        store
            .capture_checkpoint(repo.path(), &checkpoint_ref, None)
            .expect("capture");
        let out_dir = tempfile::tempdir().expect("temp dir");
        let out = out_dir.path().join("injected.txt");
        let error = store
            .diff_checkpoints(
                repo.path(),
                &DiffInput {
                    from: format!("--output={}", out.display()),
                    to: checkpoint_ref.clone(),
                    ignore_whitespace: false,
                    format: DiffFormat::Patch,
                    file_paths: None,
                },
            )
            .expect_err("option injection must be rejected");
        assert!(
            matches!(error, CheckpointError::InvalidRef { .. }),
            "case --output: {error}"
        );
        assert!(!out.exists(), "case --output: git must not write the file");
    }

    #[test]
    fn has_and_delete_reject_injection_before_running_git() {
        let (repo, env) = init_repo();
        let store = CheckpointStore::with_env(env);
        for bad in [
            "-d",
            "--foo",
            "refs/heads/main",
            "refs/t3/orchestration-v2/checkpoints/../x",
        ] {
            let error = store
                .has_checkpoint_ref(repo.path(), bad)
                .expect_err("has_checkpoint_ref must reject the ref");
            assert!(
                matches!(error, CheckpointError::InvalidRef { .. }),
                "case {bad}"
            );
            let error = store
                .delete_checkpoint_refs(repo.path(), &[bad.to_owned()])
                .expect_err("delete_checkpoint_refs must reject the ref");
            assert!(
                matches!(error, CheckpointError::InvalidRef { .. }),
                "case {bad}"
            );
        }
    }

    #[test]
    fn diff_decodes_non_utf8_content_lossily() {
        let (repo, env) = init_repo();
        let store = CheckpointStore::with_env(env);
        let ref_zero = checkpoint_ref_for_scope_ordinal("scope:thread-1", 0);
        std::fs::write(repo.path().join("a.txt"), b"caf\xe9\n").expect("write latin-1");
        store
            .capture_checkpoint(repo.path(), &ref_zero, None)
            .expect("capture zero");
        let ref_one = checkpoint_ref_for_scope_ordinal("scope:thread-1", 1);
        std::fs::write(repo.path().join("a.txt"), b"caf\xe8\n").expect("write latin-1");
        store
            .capture_checkpoint(repo.path(), &ref_one, Some(&ref_zero))
            .expect("capture one");
        let output = store
            .diff_checkpoints(
                repo.path(),
                &DiffInput {
                    from: ref_zero,
                    to: ref_one,
                    ignore_whitespace: false,
                    format: DiffFormat::Patch,
                    file_paths: None,
                },
            )
            .expect("non-UTF-8 diffs decode with replacement characters");
        assert!(
            output.contains("caf\u{FFFD}"),
            "case non-UTF-8 diff: {output}"
        );
    }

    #[test]
    fn temp_index_directories_are_private_and_distinct() {
        let first = TempIndex::new().expect("first temp index");
        let second = TempIndex::new().expect("second temp index");
        assert_ne!(first.path, second.path, "two indexes get distinct paths");
        assert!(first.dir.is_dir(), "the private directory exists");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mode = std::fs::metadata(&first.dir).expect("metadata").mode() & 0o777;
            assert_eq!(mode, 0o700, "the private directory is mode 0o700");
        }
        let dir = first.dir.clone();
        drop(first);
        assert!(!dir.exists(), "the private directory is removed on drop");
        drop(second);
    }

    #[test]
    fn scope_ordinal_ref_matches_the_ts_encoding() {
        assert_eq!(
            checkpoint_ref_for_scope_ordinal("scope:thread-1", 0),
            "refs/t3/orchestration-v2/checkpoints/MTEyNDJjODA3OTRhMWUwNDQ1MWVhY2NiODk5MWQ5ODM/ordinal/0"
        );
        assert_eq!(
            checkpoint_ref_for_scope_ordinal("checkpoint-scope:\u{fc}/\u{2713}", 3),
            "refs/t3/orchestration-v2/checkpoints/ZWJkMWY2MGQ3Y2Y5ZTI3NmIxMTliMTQ0NjdiNDRlYTA/ordinal/3"
        );
    }

    #[test]
    fn head_moves_are_parsed_newest_first() {
        let moves = parse_head_moves(
            "18ca5ccd HEAD@{0} commit (initial)\n99999999 HEAD@{1} checkout: moving from a to b\n",
        );
        assert_eq!(moves.len(), 2);
        assert_eq!(moves[0].at, "0");
        assert_eq!(moves[1].reason, "checkout: moving from a to b");
        assert!(parse_head_moves("garbage\nnot a reflog\n").is_empty());
    }

    #[test]
    fn head_mark_counts_moves_in_the_newest_second() {
        let moves = vec![
            HeadMove {
                to: "a".to_owned(),
                at: "5".to_owned(),
                reason: "x".to_owned(),
            },
            HeadMove {
                to: "b".to_owned(),
                at: "5".to_owned(),
                reason: "y".to_owned(),
            },
            HeadMove {
                to: "c".to_owned(),
                at: "4".to_owned(),
                reason: "z".to_owned(),
            },
        ];
        assert_eq!(head_mark(&moves, Some("a")).as_deref(), Some("5 2"));
        assert_eq!(head_mark(&moves, Some("c")), None);
        assert_eq!(head_mark(&[], Some("a")), None);
    }

    #[test]
    fn patch_diff_stdout_is_capped_and_truncated_without_unbounded_output() {
        let (repo, env) = init_repo();
        let store = CheckpointStore::with_env(env);
        let ref_zero = checkpoint_ref_for_scope_ordinal("scope:thread-1", 0);
        store
            .capture_checkpoint(repo.path(), &ref_zero, None)
            .expect("capture zero");
        std::fs::write(repo.path().join("large.txt"), "x".repeat(4096)).expect("large file");
        let run = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(repo.path())
                .args(args)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "t3code@users.noreply.github.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "t3code@users.noreply.github.com")
                .status()
                .expect("git");
            assert!(status.success(), "git {args:?}");
        };
        run(&["add", "-A"]);
        run(&["commit", "-q", "-m", "large"]);
        let ref_one = checkpoint_ref_for_scope_ordinal("scope:thread-1", 1);
        store
            .capture_checkpoint(repo.path(), &ref_one, Some(&ref_zero))
            .expect("capture one");
        let output = store
            .diff_checkpoints_with_limit(
                repo.path(),
                &DiffInput {
                    from: ref_zero,
                    to: ref_one,
                    ignore_whitespace: false,
                    format: DiffFormat::Patch,
                    file_paths: None,
                },
                512,
            )
            .expect("truncated patch");
        assert!(output.len() <= 512, "case output length {}", output.len());
    }

    #[test]
    fn numstat_diff_errors_instead_of_returning_a_cut_stream() {
        let (repo, env) = init_repo();
        let store = CheckpointStore::with_env(env);
        let ref_zero = checkpoint_ref_for_scope_ordinal("scope:thread-1", 0);
        store
            .capture_checkpoint(repo.path(), &ref_zero, None)
            .expect("capture zero");
        let ref_one = checkpoint_ref_for_scope_ordinal("scope:thread-1", 1);
        std::fs::write(repo.path().join("b.txt"), "two\n").expect("write b");
        store
            .capture_checkpoint(repo.path(), &ref_one, Some(&ref_zero))
            .expect("capture one");
        let result = store.diff_checkpoints_with_limit(
            repo.path(),
            &DiffInput {
                from: ref_zero,
                to: ref_one,
                ignore_whitespace: false,
                format: DiffFormat::Numstat,
                file_paths: None,
            },
            1,
        );
        assert!(matches!(result, Err(CheckpointError::OutputLimit { .. })));
    }
}
