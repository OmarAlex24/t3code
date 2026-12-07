//! Hidden-ref checkpoints under `refs/t3/orchestration-v2/checkpoints` (lane F2-06).
//!
//! Port of the plain-repository path of `GitVcsDriver.checkpoints` plus
//! `CheckpointService.checkpointRefForScopeOrdinal`. Left out of the port, as the ticket asks:
//! sparse checkouts, submodules, Git LFS storage, large-file limits, the reusable capture index,
//! turn-start and branch-switch commits, `copyCheckpointRef`/`copyCheckpointRefIfUnchanged`,
//! ignored workspace folders, `excludePaths` filters and the `fallbackToHead` restore option.

use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest as _, Sha256};

/// Ref namespace the checkpoint store owns; nothing else under `refs/t3` is a checkpoint.
pub const CHECKPOINT_REFS_PREFIX: &str = "refs/t3/orchestration-v2/checkpoints";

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
    /// Git produced output that is not valid UTF-8.
    #[error("git {command} in {cwd} produced non-UTF-8 output")]
    NonUtf8 {
        /// Command line that produced the output.
        command: String,
        /// Working directory the command ran in.
        cwd: String,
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
        update_args.extend(["update-ref", checkpoint_ref, commit.as_str()]);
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

    /// Renders the diff between two checkpoint refs, in the requested format.
    ///
    /// An empty `file_paths` list produces an empty string, as the TS driver does.
    pub fn diff_checkpoints(
        &self,
        cwd: &Path,
        input: &DiffInput,
    ) -> Result<String, CheckpointError> {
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
        args.push(from.as_str());
        args.push(to.as_str());
        if input.file_paths.is_some() {
            args.push("--");
            args.extend(pathspecs.iter().map(String::as_str));
        }
        let result = self.git(cwd, &args, &[])?;
        if result.code != 0 {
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
            let _ = self.git_tolerant(cwd, &["update-ref", "-d", checkpoint_ref], &[]);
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
        let output = command
            .output()
            .map_err(|error| CheckpointError::Spawn(error.to_string()))?;
        Ok(GitOutput {
            stdout: decode_stdout(cwd, args, output.stdout)?,
            stderr: decode_stdout(cwd, args, output.stderr)?,
            code: output.status.code().ok_or_else(|| {
                CheckpointError::Spawn("git was terminated by a signal".to_owned())
            })?,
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

/// A temporary index file removed when the capture ends, whatever its outcome.
struct TempIndex {
    path: PathBuf,
}

impl TempIndex {
    /// Creates the path a capture stages into; the file itself appears on first write.
    fn new() -> Result<Self, CheckpointError> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "t3-checkpoint-index-{}-{nanos}",
            std::process::id()
        ));
        if path.exists() {
            return Err(CheckpointError::Index {
                path: path.display().to_string(),
                reason: "a checkpoint index already exists at this path".to_owned(),
            });
        }
        Ok(Self { path })
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Turns captured bytes into text, naming the command when git emitted invalid UTF-8.
fn decode_stdout(cwd: &Path, args: &[&str], bytes: Vec<u8>) -> Result<String, CheckpointError> {
    String::from_utf8(bytes).map_err(|_| CheckpointError::NonUtf8 {
        command: args.join(" "),
        cwd: cwd.display().to_string(),
    })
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
}
