//! Workspace path containment, listing, search and file helpers for `handlers_projects_fs`.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use t3_contracts::js::{js_trim, js_trim_end};

/// Converts a count into the score domain.
fn as_score(units: usize) -> f64 {
    f64::from(u32::try_from(units).unwrap_or(u32::MAX))
}

/// `PROJECT_READ_FILE_MAX_BYTES` in `WorkspaceFileSystem.ts`.
pub const PROJECT_READ_FILE_MAX_BYTES: u64 = 1024 * 1024;

/// `PROJECT_SEARCH_ENTRIES_MAX_LIMIT` in `project.ts`.
pub const PROJECT_SEARCH_ENTRIES_MAX_LIMIT: u64 = 200;

/// `PROJECT_SEARCH_CONTENTS_MAX_LIMIT` in `project.ts`.
pub const PROJECT_SEARCH_CONTENTS_MAX_LIMIT: u64 = 500;

/// `PROJECT_SEARCH_CONTENTS_QUERY_MAX_LENGTH` in `project.ts`.
pub const PROJECT_SEARCH_CONTENTS_QUERY_MAX_LENGTH: usize = 256;

/// `PROJECT_FILE_PATH_MAX_LENGTH` in `project.ts`.
pub const PROJECT_FILE_PATH_MAX_LENGTH: usize = 4096;

/// `FILESYSTEM_METADATA_PATH_MAX_LENGTH` in `filesystem.ts`.
pub const FILESYSTEM_METADATA_PATH_MAX_LENGTH: usize = 4096;

/// `FILESYSTEM_METADATA_BATCH_LIMIT` in `filesystem.ts`.
pub const FILESYSTEM_METADATA_BATCH_LIMIT: usize = 64;

/// `FILESYSTEM_BROWSE_PATH_MAX_LENGTH` in `filesystem.ts`.
pub const FILESYSTEM_BROWSE_PATH_MAX_LENGTH: usize = 4096;

/// `WORKSPACE_INDEX_MAX_ENTRIES`: one listing never answers more paths than this.
pub const WORKSPACE_INDEX_MAX_ENTRIES: usize = 25_000;

/// `IGNORED_FILES_LIMIT` in `WorkspaceEntries.ts`.
pub const IGNORED_FILES_LIMIT: usize = 200;

/// `CONTENT_LINE_MAX_LENGTH`: a content search reports at most this many UTF-16 units per line.
pub const CONTENT_LINE_MAX_LENGTH: usize = 512;

/// `CONTENT_SEARCH_MAX_MATCHES_PER_FILE`.
pub const CONTENT_SEARCH_MAX_MATCHES_PER_FILE: usize = 100;

/// `ProjectEntryKind`: `file` or `directory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    /// A file.
    File,
    /// A directory.
    Directory,
}

/// One `ProjectEntry`: a workspace-relative path and its kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    /// The workspace-relative POSIX path.
    pub path: String,
    /// What the entry is.
    pub kind: EntryKind,
    /// `true` only when the entry is ignored; the key is omitted otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ignored: Option<bool>,
}

/// One `ProjectContentMatchRange`: a UTF-16 half-open range inside a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MatchRange {
    /// The first UTF-16 code unit of the match.
    pub start: u64,
    /// The UTF-16 code unit after the match.
    pub end: u64,
}

/// One `ProjectSearchContentsResult` match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentMatch {
    /// The workspace-relative POSIX path.
    pub path: String,
    /// The 1-based line number.
    pub line_number: u64,
    /// The line, capped at `CONTENT_LINE_MAX_LENGTH` UTF-16 units.
    pub line_content: String,
    /// The UTF-16 ranges of every match inside `line_content`.
    pub match_ranges: Vec<MatchRange>,
}

/// The `projects.searchContents` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchContentsResult {
    /// The matches in file and line order.
    pub matches: Vec<ContentMatch>,
    /// True when more matches exist than the answer holds.
    pub truncated: bool,
    /// Set when `useRegex` asked for a pattern the engine cannot compile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regex_fallback_error: Option<String>,
}

/// The `projects.searchEntries` and `projects.listEntries` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntriesResult {
    /// The entries in the order the listing produces.
    pub entries: Vec<ProjectEntry>,
    /// True when the answer left entries out.
    pub truncated: bool,
}

/// One `ProjectIgnoredFile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoredFile {
    /// The workspace-relative POSIX path.
    pub path: String,
    /// The file's byte length.
    pub byte_length: u64,
}

/// The `projects.listIgnoredFiles` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IgnoredFilesResult {
    /// The ignored files, sorted by path.
    pub files: Vec<IgnoredFile>,
    /// True when more ignored files exist than the answer holds.
    pub truncated: bool,
}

/// One `FilesystemEntryMetadata`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryMetadata {
    /// `file`, `directory` or `other`.
    pub kind: MetadataKind,
    /// The byte length, for a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub byte_length: Option<u64>,
    /// The header mime type, for a file without an extension.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// `FilesystemEntryMetadata`'s `kind` literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MetadataKind {
    /// A regular file.
    File,
    /// A directory.
    Directory,
    /// Anything else.
    Other,
}

/// One `FilesystemBrowseEntry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseEntry {
    /// The entry's name inside `parent_path`.
    pub name: String,
    /// The entry's full path.
    pub full_path: String,
}

/// The `filesystem.browse` answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseResult {
    /// The directory that was listed.
    pub parent_path: String,
    /// The listed entries, sorted by name.
    pub entries: Vec<BrowseEntry>,
}

/// The `projects.readFile` answer; `Absent` is the empty result an optional missing file gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadFileResult {
    /// The file's contents.
    Found {
        /// The workspace-relative POSIX path the answer reports.
        relative_path: String,
        /// The decoded contents.
        contents: String,
        /// The file's byte length.
        byte_length: u64,
        /// True when the file is longer than `PROJECT_READ_FILE_MAX_BYTES`.
        truncated: bool,
    },
    /// An absent optional file.
    Absent {
        /// The workspace-relative POSIX path the answer reports.
        relative_path: String,
    },
}

/// Failures of the workspace file helpers, carrying the fields the RPC error payloads need.
#[derive(Debug, thiserror::Error)]
pub enum FsOpsError {
    /// `WorkspaceRootNotExistsError`.
    #[error("Workspace root does not exist: {normalized}")]
    WorkspaceRootNotExists {
        /// The resolved workspace root.
        normalized: String,
    },
    /// `WorkspaceRootNotDirectoryError`.
    #[error("Workspace root is not a directory: {normalized}")]
    WorkspaceRootNotDirectory {
        /// The resolved workspace root.
        normalized: String,
    },
    /// `WorkspacePathOutsideRootError`.
    #[error("Workspace file path must be relative to the project root: {relative_path}")]
    WorkspacePathOutsideRoot {
        /// The path the caller asked for.
        relative_path: String,
    },
    /// `WorkspaceFilePathEscapeError`.
    #[error("Workspace path resolves outside the workspace root: {resolved_path}")]
    PathOutsideRoot {
        /// The resolved workspace root.
        resolved_workspace_root: String,
        /// The resolved target.
        resolved_path: String,
    },
    /// `WorkspacePathNotFileError`.
    #[error("Workspace path is not a file: {resolved_path}")]
    PathNotFile {
        /// The resolved target.
        resolved_path: String,
    },
    /// `WorkspaceBinaryFileError`.
    #[error("Workspace file is binary: {resolved_path}")]
    BinaryFile {
        /// The resolved target.
        resolved_path: String,
    },
    /// `WorkspaceEntriesReadDirectoryError`.
    #[error("Failed to read directory '{parent_path}' while browsing '{partial_path}'")]
    ReadDirectoryFailed {
        /// The directory that could not be listed.
        parent_path: String,
        /// The path that was asked to browse.
        partial_path: String,
        /// True when the directory does not exist.
        path_missing: bool,
    },
    /// `WorkspaceEntriesCurrentProjectRequiredError`.
    #[error("A current project is required to browse relative workspace path '{partial_path}'")]
    CurrentProjectRequired {
        /// The path that was asked to browse.
        partial_path: String,
    },
    /// `WorkspaceEntriesWindowsPathUnsupportedError`.
    #[error("Windows-style workspace path '{partial_path}' is not supported on '{platform}'")]
    WindowsPathUnsupported {
        /// The path that was asked to browse.
        partial_path: String,
        /// The host platform name.
        platform: String,
    },
    /// A filesystem call failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// The user's home directory, which `~/` expands to.
#[must_use]
pub fn home_directory() -> PathBuf {
    std::env::var_os("HOME").map_or_else(PathBuf::new, PathBuf::from)
}

/// `expandHomePath`: `~` and `~/x` become paths under `home`.
#[must_use]
pub fn expand_home_path(value: &str, home: &Path) -> String {
    if value.is_empty() {
        return value.to_owned();
    }
    if value == "~" {
        return home.display().to_string();
    }
    if let Some(rest) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        return normalize_lexical(&home.join(rest)).display().to_string();
    }
    value.to_owned()
}

/// Drops `.` components and resolves `..` components, without touching the filesystem.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push("/"),
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                // A `..` at the root stays at the root, and a leading `..` stays in a relative path.
                if !out.pop() && out != Path::new("/") {
                    out.push("..");
                }
            }
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// `path.resolve(base, input)`: an absolute `input` replaces `base`, then `.`/`..` resolve.
#[must_use]
pub fn path_resolve(base: &Path, input: &str) -> PathBuf {
    let joined = if Path::new(input).is_absolute() {
        PathBuf::from(input)
    } else {
        base.join(input)
    };
    normalize_lexical(&joined)
}

/// `path.relative`, as a POSIX relative path, or `None` when the two are on different roots.
#[must_use]
pub fn path_relative(from: &Path, to: &Path) -> Option<String> {
    let parts = |path: &Path| -> Vec<String> {
        path.components()
            .filter_map(|component| match component {
                Component::CurDir | Component::Prefix(_) | Component::RootDir => None,
                Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
                Component::ParentDir => Some("..".to_owned()),
            })
            .collect()
    };
    let from_parts = parts(&normalize_lexical(from));
    let to_parts = parts(&normalize_lexical(to));
    let common = from_parts
        .iter()
        .zip(to_parts.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut segments: Vec<String> = vec!["..".to_owned(); from_parts.len() - common];
    segments.extend(to_parts[common..].iter().cloned());
    Some(segments.join("/"))
}

/// `true` when `child` is `root` or lives inside it.
#[must_use]
pub fn is_inside_root(root: &Path, child: &Path) -> bool {
    path_relative(root, child).is_some_and(|relative| {
        !relative.is_empty() && relative != "." && relative != ".." && !relative.starts_with("../")
    })
}

/// `isWithinRoot` from `KnownWorkspaces.ts`: `child` equal to `root` or living inside it.
#[must_use]
pub fn is_within_root_inclusive(root: &Path, child: &Path) -> bool {
    path_relative(root, child).is_some_and(|relative| {
        relative.is_empty()
            || (relative != "."
                && relative != ".."
                && !relative.starts_with("../")
                && !is_absolute(&relative))
    })
}

/// The server's own state locations, which client file RPCs never serve.
#[derive(Debug, Clone)]
pub struct InternalPaths {
    /// `<t3Home>/userdata`, canonical or lexical when it is missing.
    pub state_dir: PathBuf,
    /// `<state_dir>/secrets`, canonical or lexical when it is missing.
    pub secrets_dir: PathBuf,
}

impl InternalPaths {
    /// Builds the check for `state_dir`, resolving both directories like `serverInternalPaths.ts`.
    #[must_use]
    pub fn from_state_dir(state_dir: &Path) -> Self {
        let state_dir = canonicalize_or_lexical(state_dir);
        let secrets_dir = canonicalize_or_lexical(&state_dir.join("secrets"));
        Self {
            state_dir,
            secrets_dir,
        }
    }
}

/// `serverInternalPaths.ts`: a canonical file path the client file RPCs must not serve.
#[must_use]
pub fn is_server_internal_path(real_file: &Path, internal: &InternalPaths) -> bool {
    is_within_root_inclusive(&internal.secrets_dir, real_file)
        || (real_file.parent() == Some(internal.state_dir.as_path())
            && path_basename(real_file).contains(".sqlite"))
        // macOS does not resolve `/dev/fd/N` to the open file's path.
        || is_within_root_inclusive(Path::new("/dev/fd"), real_file)
}

/// `realPath` with the `path.resolve` fallback `serverInternalPaths.ts` uses for missing paths.
#[must_use]
pub fn canonicalize_or_lexical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| normalize_lexical(path))
}

/// `path.isAbsolute`.
fn is_absolute(value: &str) -> bool {
    value.starts_with('/')
}

/// `isWindowsAbsolutePath` from `packages/shared/src/path.ts`.
#[must_use]
pub fn is_windows_absolute_path(value: &str) -> bool {
    if value.starts_with("\\\\") {
        return true;
    }
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2
            || bytes
                .get(2)
                .is_some_and(|third| matches!(third, b'/' | b'\\')))
}

/// `isExplicitRelativePath` from `packages/shared/src/path.ts`.
#[must_use]
pub fn is_explicit_relative_path(value: &str) -> bool {
    value == "."
        || value == ".."
        || value.starts_with("./")
        || value.starts_with("../")
        || value.starts_with(".\\")
        || value.starts_with("..\\")
}

/// `path.extname`: the extension of the last component, or `""`.
#[must_use]
pub fn path_extname(path: &str) -> &str {
    let base = path.rsplit('/').next().unwrap_or_default();
    match base.rfind('.') {
        Some(index) if index > 0 => &base[index..],
        _ => "",
    }
}

/// `path.dirname`.
#[must_use]
pub fn path_dirname(path: &Path) -> PathBuf {
    let normalized = normalize_lexical(path);
    match normalized.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ if normalized.is_absolute() => PathBuf::from("/"),
        _ => PathBuf::from("."),
    }
}

/// `path.basename`.
#[must_use]
pub fn path_basename(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// `path.join(parent, name)`.
#[must_use]
pub fn path_join(parent: &Path, name: &str) -> PathBuf {
    normalize_lexical(&parent.join(name))
}

/// The output of one `git` call.
struct GitOutput {
    exit_code: i32,
    stdout: String,
}

/// Runs `git` with `cwd`; `None` when git is missing or the call cannot be made at all.
fn run_git(args: &[&str], cwd: &Path, stdin: Option<&str>) -> Option<GitOutput> {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut command = std::process::Command::new("git");
    command
        .arg("-c")
        .arg("core.fsmonitor=false")
        .current_dir(cwd)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .args(args);
    let mut child = command.spawn().ok()?;
    if let (Some(stdin), Some(pipe)) = (stdin, child.stdin.take()) {
        let mut pipe = pipe;
        let _ = pipe.write_all(stdin.as_bytes());
        // The pipe drops here, so git sees end of input.
    }
    let output = child.wait_with_output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    Some(GitOutput {
        exit_code: output.status.code().unwrap_or_default(),
        stdout,
    })
}

/// `true` when `cwd` sits inside a git work tree.
/// `git ls-files --cached --others --exclude-standard -z`, or `None` outside a work tree.
fn git_tracked_and_untracked_files(cwd: &Path) -> Option<Vec<String>> {
    let output = run_git(
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
        cwd,
        None,
    )?;
    if output.exit_code != 0 {
        return None;
    }
    Some(
        output
            .stdout
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// Ancestors of `path` as workspace-relative directories, outermost first.
fn directory_ancestors(path: &str) -> Vec<String> {
    let segments: Vec<&str> = path.split('/').collect();
    (1..segments.len())
        .scan(String::new(), |prefix, index| {
            if index == 1 {
                segments[0].clone_into(prefix);
            } else {
                *prefix = format!("{prefix}/{}", segments[index - 1]);
            }
            Some(prefix.clone())
        })
        .collect()
}

/// The workspace listing: git's file list inside a work tree, an ignore-aware walk otherwise.
///
/// # Errors
/// Never: an unreadable folder simply contributes no entries.
#[must_use]
pub fn list_workspace_entries(root: &Path) -> EntriesResult {
    let mut kinds: BTreeMap<String, EntryKind> = BTreeMap::new();
    let add = |path: String, kind: EntryKind, kinds: &mut BTreeMap<String, EntryKind>| {
        kinds.entry(path).or_insert(kind);
    };
    let files = git_tracked_and_untracked_files(root).unwrap_or_else(|| walk_file_paths(root));
    for file in files {
        for ancestor in directory_ancestors(&file) {
            add(ancestor, EntryKind::Directory, &mut kinds);
        }
        add(file, EntryKind::File, &mut kinds);
    }
    let entries: Vec<ProjectEntry> = kinds
        .into_iter()
        .map(|(path, kind)| ProjectEntry {
            path,
            kind,
            ignored: None,
        })
        .collect();
    let truncated = entries.len() > WORKSPACE_INDEX_MAX_ENTRIES;
    EntriesResult {
        entries: entries
            .into_iter()
            .take(WORKSPACE_INDEX_MAX_ENTRIES)
            .collect(),
        truncated,
    }
}

/// The file paths under `root` that gitignore and `.ignore` rules leave visible.
fn walk_file_paths(root: &Path) -> Vec<String> {
    let mut builder = ignore::WalkBuilder::new(root);
    // A `.gitignore` outside a repository still applies, like fff's index.
    builder
        .require_git(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(true)
        .ignore(true)
        .parents(true)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git");
    let prefix = root.display().to_string();
    builder
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let path = entry.path().to_string_lossy().into_owned();
            Path::new(&path)
                .strip_prefix(&prefix)
                .ok()
                .filter(|relative| !relative.as_os_str().is_empty())
                .map(|relative| relative.to_string_lossy().into_owned())
        })
        .collect()
}

/// `git check-ignore` over `paths`, as a set of the paths git reported ignored.
fn git_ignored_paths(root: &Path, paths: &[String]) -> Vec<String> {
    if paths.is_empty() {
        return Vec::new();
    }
    let stdin = paths
        .iter()
        .map(|path| format!("./{path}"))
        .collect::<Vec<_>>()
        .join("\u{0}");
    let stdin = format!("{stdin}\u{0}");
    let Some(output) = run_git(&["check-ignore", "-z", "--stdin"], root, Some(&stdin)) else {
        return Vec::new();
    };
    if output.exit_code != 0 && output.exit_code != 1 {
        return Vec::new();
    }
    output
        .stdout
        .split('\0')
        .filter_map(|path| path.strip_prefix("./").map(str::to_owned))
        .filter(|path| !path.is_empty())
        .collect()
}

/// One `projects.listEntries` call with `directoryPath`: the children of one directory.
///
/// # Errors
/// An `FsOpsError` when the path escapes the root or the folder cannot be listed.
pub fn list_directory_entries(
    root: &Path,
    target: &ResolvedPath,
) -> Result<EntriesResult, FsOpsError> {
    let real_root = canonical_root(root)?;
    let directory = std::fs::canonicalize(target.absolute_path())?;
    // The target itself must stay inside the root and out of any git folder, whether the path
    // names `.git` directly or reaches it through a symlink.
    let listable = is_within_root_inclusive(&real_root, &directory)
        && !path_relative(&real_root, &directory).is_some_and(|relative| {
            relative
                .split('/')
                .any(|segment| segment.eq_ignore_ascii_case(".git"))
        })
        && !target
            .relative_path()
            .split('/')
            .any(|segment| segment == ".git");
    if !listable {
        return Err(FsOpsError::PathOutsideRoot {
            resolved_workspace_root: real_root.display().to_string(),
            resolved_path: directory.display().to_string(),
        });
    }
    if !directory.is_dir() {
        return Err(FsOpsError::PathNotFile {
            resolved_path: directory.display().to_string(),
        });
    }
    let mut children: Vec<(String, EntryKind)> = Vec::new();
    for entry in std::fs::read_dir(&directory)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let kind = match entry.file_type()? {
            kind if kind.is_dir() => EntryKind::Directory,
            kind if kind.is_file() => EntryKind::File,
            _ => {
                // A link that leaves the root, or one that resolves nowhere, is not listed.
                let resolved = std::fs::canonicalize(entry.path()).ok();
                let Some(resolved) = resolved.filter(|resolved| is_inside_root(root, resolved))
                else {
                    continue;
                };
                // A link that resolves into a git folder is not listed either.
                if path_relative(root, &resolved).is_some_and(|relative| {
                    relative
                        .split('/')
                        .any(|segment| segment.eq_ignore_ascii_case(".git"))
                }) {
                    continue;
                }
                match std::fs::metadata(&resolved) {
                    Ok(metadata) if metadata.is_dir() => EntryKind::Directory,
                    Ok(metadata) if metadata.is_file() => EntryKind::File,
                    _ => continue,
                }
            }
        };
        children.push((name, kind));
    }
    // readdir's order is the filesystem's; sorting keeps the listing stable across calls.
    children.sort_by(|left, right| left.0.cmp(&right.0));
    let relative_prefix = if target.relative_path.is_empty() {
        String::new()
    } else {
        format!("{}/", target.relative_path)
    };
    let paths: Vec<String> = children
        .iter()
        .map(|(name, _)| format!("{relative_prefix}{name}"))
        .collect();
    let ignored = git_ignored_paths(root, &paths);
    Ok(EntriesResult {
        entries: children
            .into_iter()
            .map(|(name, kind)| ProjectEntry {
                // TS only sets `ignored: true`; the key is omitted otherwise.
                ignored: ignored
                    .contains(&format!("{relative_prefix}{name}"))
                    .then_some(true),
                path: format!("{relative_prefix}{name}"),
                kind,
            })
            .collect(),
        truncated: false,
    })
}

/// A relative path resolved against the workspace root, before the filesystem is consulted.
pub struct ResolvedPath {
    absolute_path: PathBuf,
    relative_path: String,
}

impl ResolvedPath {
    /// The workspace root itself, which `directoryPath: ""` names.
    #[must_use]
    pub fn root(root: &Path) -> Self {
        Self {
            absolute_path: root.to_path_buf(),
            relative_path: String::new(),
        }
    }

    /// The absolute path of the target.
    #[must_use]
    pub fn absolute_path(&self) -> &Path {
        &self.absolute_path
    }

    /// The POSIX relative path of the target, as the wire reports it.
    #[must_use]
    pub fn relative_path(&self) -> &str {
        &self.relative_path
    }
}

/// `WorkspacePaths.resolveRelativePathWithinRoot`, with NUL bytes refused like the TS callers do.
///
/// # Errors
/// `FsOpsError::WorkspacePathOutsideRoot` for an absolute path, one that escapes the root, or one
/// holding a NUL byte.
pub fn resolve_relative_path_within_root(
    root: &Path,
    relative_path: &str,
) -> Result<ResolvedPath, FsOpsError> {
    let outside = || FsOpsError::WorkspacePathOutsideRoot {
        relative_path: relative_path.to_owned(),
    };
    if relative_path.contains('\0') || is_absolute(relative_path) {
        return Err(outside());
    }
    let absolute_path = path_resolve(root, relative_path);
    let relative = path_relative(root, &absolute_path).ok_or_else(outside)?;
    if relative.is_empty() || relative == "." || relative == ".." || relative.starts_with("../") {
        return Err(outside());
    }
    Ok(ResolvedPath {
        absolute_path,
        relative_path: relative,
    })
}

/// `WorkspacePaths.normalizeWorkspaceRoot`: `~/`-expanded, resolved, and a real directory.
///
/// # Errors
/// `FsOpsError::WorkspaceRootNotExists` or `FsOpsError::WorkspaceRootNotDirectory`.
pub fn normalize_workspace_root(cwd: &str, home: &Path) -> Result<PathBuf, FsOpsError> {
    let normalized = path_resolve(Path::new("/"), &expand_home_path(js_trim(cwd), home));
    let metadata =
        std::fs::metadata(&normalized).map_err(|_| FsOpsError::WorkspaceRootNotExists {
            normalized: normalized.display().to_string(),
        })?;
    if !metadata.is_dir() {
        return Err(FsOpsError::WorkspaceRootNotDirectory {
            normalized: normalized.display().to_string(),
        });
    }
    Ok(normalized)
}

/// The canonical path of `path`, resolving the nearest existing ancestor when it does not exist.
fn canonicalize_existing(path: &Path) -> Result<PathBuf, std::io::Error> {
    match std::fs::canonicalize(path) {
        Ok(canonical) => return Ok(canonical),
        // An entry that exists but does not resolve is a dangling symlink: writing through it
        // would create its target, wherever that is.
        Err(cause) if std::fs::symlink_metadata(path).is_ok() => return Err(cause),
        Err(_) => {}
    }
    // The target may not exist yet, so resolve the nearest ancestor that does and append the rest.
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the workspace root path has no parent",
        )
    })?;
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the workspace root path has no name",
        )
    })?;
    Ok(canonicalize_existing(parent)?.join(name))
}

/// The real workspace root, which containment is checked against.
///
/// # Errors
/// An `FsOpsError::PathOutsideRoot` when the root itself cannot be resolved.
fn canonical_root(root: &Path) -> Result<PathBuf, FsOpsError> {
    std::fs::canonicalize(root).map_err(|cause| FsOpsError::PathOutsideRoot {
        resolved_workspace_root: root.display().to_string(),
        resolved_path: cause.to_string(),
    })
}

/// Resolves a workspace-relative path and requires the resolved target to stay inside the root.
///
/// # Errors
/// `FsOpsError::WorkspacePathOutsideRoot`, `FsOpsError::PathOutsideRoot` or an I/O error.
fn resolve_within_real_root(
    root: &Path,
    relative_path: &str,
) -> Result<(ResolvedPath, PathBuf), FsOpsError> {
    let target = resolve_relative_path_within_root(root, relative_path)?;
    let real_root = canonical_root(root)?;
    let candidate = canonicalize_existing(target.absolute_path())?;
    if !is_inside_root(&real_root, &candidate) {
        return Err(FsOpsError::PathOutsideRoot {
            resolved_workspace_root: real_root.display().to_string(),
            resolved_path: candidate.display().to_string(),
        });
    }
    Ok((target, candidate))
}

/// `WorkspaceFileSystem.readFile`, workspace-contained and free of server state files.
///
/// # Errors
/// `FsOpsError` variants describing the refusal, or an I/O error from the read itself.
pub fn read_file(
    root: &Path,
    relative_path: &str,
    allow_missing: bool,
    internal: &InternalPaths,
) -> Result<ReadFileResult, FsOpsError> {
    let target = resolve_relative_path_within_root(root, relative_path)?;
    let real_root = canonical_root(root)?;
    let real_target = match canonicalize_existing(target.absolute_path()) {
        Ok(resolved) => resolved,
        Err(cause) => {
            // Only a genuinely missing file is absent; a dangling symlink is a refusal, because
            // writing through it would create its target wherever that is.
            if allow_missing
                && cause.kind() == std::io::ErrorKind::NotFound
                && std::fs::symlink_metadata(target.absolute_path()).is_err()
            {
                return Ok(ReadFileResult::Absent {
                    relative_path: target.relative_path.clone(),
                });
            }
            return Err(FsOpsError::Io(cause));
        }
    };
    if !is_inside_root(&real_root, &real_target) {
        return Err(FsOpsError::PathOutsideRoot {
            resolved_workspace_root: real_root.display().to_string(),
            resolved_path: real_target.display().to_string(),
        });
    }
    // Server state files answer like missing paths for metadata and are refused here.
    if is_server_internal_path(&real_target, internal) {
        return Err(FsOpsError::WorkspacePathOutsideRoot {
            relative_path: relative_path.to_owned(),
        });
    }
    let metadata = match std::fs::metadata(&real_target) {
        Ok(metadata) => metadata,
        Err(cause) if allow_missing && cause.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ReadFileResult::Absent {
                relative_path: target.relative_path.clone(),
            });
        }
        Err(cause) => return Err(FsOpsError::Io(cause)),
    };
    if !metadata.is_file() {
        return Err(FsOpsError::PathNotFile {
            resolved_path: real_target.display().to_string(),
        });
    }
    let truncated = metadata.len() > PROJECT_READ_FILE_MAX_BYTES;
    let mut bytes = Vec::new();
    {
        use std::io::Read as _;
        std::fs::File::open(&real_target)?
            .take(PROJECT_READ_FILE_MAX_BYTES)
            .read_to_end(&mut bytes)?;
    }
    let read_length = std::cmp::min(
        bytes.len(),
        usize::try_from(PROJECT_READ_FILE_MAX_BYTES).unwrap_or(usize::MAX),
    );
    let read = &bytes[..read_length];
    if read.contains(&0) {
        return Err(FsOpsError::BinaryFile {
            resolved_path: real_target.display().to_string(),
        });
    }
    // A read that stopped mid-sequence keeps what it did read, like Node's streaming flag.
    let contents = match std::str::from_utf8(read) {
        Ok(contents) => contents.to_owned(),
        Err(_) if truncated => {
            let mut end = read_length;
            while end > 0 && std::str::from_utf8(&read[..end]).is_err() {
                end -= 1;
            }
            String::from_utf8_lossy(&read[..end]).into_owned()
        }
        Err(_) => {
            return Err(FsOpsError::BinaryFile {
                resolved_path: real_target.display().to_string(),
            });
        }
    };
    Ok(ReadFileResult::Found {
        relative_path: target.relative_path.clone(),
        byte_length: if truncated {
            metadata.len()
        } else {
            u64::try_from(read_length).unwrap_or(u64::MAX)
        },
        contents,
        truncated,
    })
}

/// A name Git keeps for its own metadata, which writes never touch.
fn is_git_metadata_name(segment: &str) -> bool {
    let name = segment
        .split(':')
        .next()
        .unwrap_or_default()
        .trim_end_matches(['.', ' '])
        .to_uppercase();
    name == ".GIT" || name == "GIT~1"
}

/// `WorkspaceFileSystem.writeFile`: creates missing parents inside the root, then writes the file.
///
/// # Errors
/// `FsOpsError` variants describing the refusal, or an I/O error from the write itself.
pub fn write_file(root: &Path, relative_path: &str, contents: &str) -> Result<String, FsOpsError> {
    let (target, real_target) = resolve_within_real_root(root, relative_path)?;
    let relative =
        path_relative(root, target.absolute_path()).ok_or_else(|| FsOpsError::PathOutsideRoot {
            resolved_workspace_root: root.display().to_string(),
            resolved_path: target.absolute_path().display().to_string(),
        })?;
    let segments: Vec<&str> = relative.split('/').collect();
    if segments.iter().any(|segment| is_git_metadata_name(segment)) {
        return Err(FsOpsError::PathOutsideRoot {
            resolved_workspace_root: root.display().to_string(),
            resolved_path: real_target.display().to_string(),
        });
    }
    // The real target is checked too: a symlink inside the workspace can resolve into `.git`.
    let real_root = canonical_root(root)?;
    let real_relative =
        path_relative(&real_root, &real_target).ok_or_else(|| FsOpsError::PathOutsideRoot {
            resolved_workspace_root: real_root.display().to_string(),
            resolved_path: real_target.display().to_string(),
        })?;
    let git_escape = || FsOpsError::PathOutsideRoot {
        resolved_workspace_root: real_root.display().to_string(),
        resolved_path: real_target.display().to_string(),
    };
    if real_relative.split('/').any(is_git_metadata_name) {
        return Err(git_escape());
    }
    // The path as named is checked too: a `.git/config` symlink resolves away the `.git`.
    if in_git_folder(&real_target)? || in_git_folder(&real_root.join(&relative))? {
        return Err(git_escape());
    }
    // A BOM the caller's editor dropped stays in the file, like an editor save in TS.
    let mut payload = contents.as_bytes().to_vec();
    if real_target.is_file()
        && !contents.starts_with('\u{FEFF}')
        && starts_with_utf8_bom(&real_target)
    {
        payload = format!("\u{FEFF}{contents}").into_bytes();
    }
    if let Some(parent) = real_target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&real_target, payload)?;
    Ok(target.relative_path)
}

/// `isInGitFolder` from `WorkspaceFileSystem.ts`: a git metadata name, or a folder Git
/// recognizes as a repository, sits on or above `path`.
fn in_git_folder(path: &Path) -> Result<bool, FsOpsError> {
    if path
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .any(|segment| is_git_metadata_name(&segment))
    {
        return Ok(true);
    }
    let mut folder = match path.parent() {
        Some(parent) => parent.to_path_buf(),
        None => path.to_path_buf(),
    };
    loop {
        let head = lstat_exists(&folder.join("HEAD"))?;
        let commondir = lstat_exists(&folder.join("commondir"))?;
        let objects = lstat_exists(&folder.join("objects"))?;
        let refs = lstat_exists(&folder.join("refs"))?;
        let dot_git = lstat_exists(&folder.join(".git"))?;
        // Git recognizes HEAD with commondir or objects/refs as a repository.
        if head && (commondir || (objects && refs)) {
            return Ok(true);
        }
        // A linked worktree's `.git` file, or the filesystem root, ends the walk.
        let dot_git_is_file = dot_git
            && std::fs::symlink_metadata(folder.join(".git"))
                .is_ok_and(|metadata| metadata.is_file());
        match folder.parent() {
            Some(parent) if parent != folder.as_path() => {
                if dot_git_is_file {
                    return Ok(false);
                }
                folder = parent.to_path_buf();
            }
            _ => return Ok(false),
        }
    }
}

/// `lstat` presence: `false` for a missing entry, an error for anything else that fails.
fn lstat_exists(path: &Path) -> Result<bool, FsOpsError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(cause)
            if matches!(
                cause.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(cause) => Err(FsOpsError::Io(cause)),
    }
}

/// `true` when the file starts with a UTF-8 byte order mark.
fn starts_with_utf8_bom(path: &Path) -> bool {
    use std::io::Read as _;
    std::fs::File::open(path).is_ok_and(|mut file| {
        let mut header = [0_u8; 3];
        match file.read_exact(&mut header) {
            Ok(()) => header == [0xEF, 0xBB, 0xBF],
            Err(_) => false,
        }
    })
}

/// `WorkspaceFileSystem.getMetadata` for one path; `None` is a missing, internal or unsupported
/// entry.
///
/// # Errors
/// An I/O error only when a stat or a header read fails outright.
pub fn metadata_for_path(
    path: &str,
    home: &Path,
    internal: &InternalPaths,
) -> Result<Option<EntryMetadata>, FsOpsError> {
    let expanded = expand_home_path(path, home);
    if !is_absolute(&expanded) {
        return Ok(None);
    }
    let Ok(metadata) = std::fs::metadata(&expanded) else {
        return Ok(None);
    };
    // Server state files answer like missing paths, before any header is read.
    let real = canonicalize_or_lexical(Path::new(&expanded));
    if is_server_internal_path(&real, internal) {
        return Ok(None);
    }
    if metadata.is_dir() {
        return Ok(Some(EntryMetadata {
            kind: MetadataKind::Directory,
            byte_length: None,
            mime_type: None,
        }));
    }
    if !metadata.is_file() {
        return Ok(Some(EntryMetadata {
            kind: MetadataKind::Other,
            byte_length: None,
            mime_type: None,
        }));
    }
    let mime_type = if path_extname(&expanded).is_empty() && metadata.len() > 0 {
        read_header_mime_type(Path::new(&expanded))
    } else {
        None
    };
    Ok(Some(EntryMetadata {
        kind: MetadataKind::File,
        byte_length: Some(metadata.len()),
        mime_type,
    }))
}

/// Reads the first bytes of `path` and derives the header mime type from them.
fn read_header_mime_type(path: &Path) -> Option<String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buffer = vec![0_u8; 512];
    let read = file.read(&mut buffer).ok()?;
    file_header_mime_type(&buffer[..read]).map(str::to_owned)
}

/// `imageMimeTypeFromBytes`, the image signatures `fileHeaderMimeType.ts` checks first.
fn image_mime_type(bytes: &[u8]) -> Option<&'static str> {
    let starts_with = |signature: &[u8], offset: usize| {
        bytes
            .get(offset..offset + signature.len())
            .is_some_and(|found| found == signature)
    };
    if starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A], 0) {
        return Some("image/png");
    }
    if starts_with(&[0xFF, 0xD8, 0xFF], 0) {
        return Some("image/jpeg");
    }
    if starts_with(b"GIF87a", 0) || starts_with(b"GIF89a", 0) {
        return Some("image/gif");
    }
    if starts_with(b"RIFF", 0) && starts_with(b"WEBP", 8) {
        return Some("image/webp");
    }
    None
}

/// `fileHeaderMimeType.ts`.
#[must_use]
pub fn file_header_mime_type(bytes: &[u8]) -> Option<&'static str> {
    if let Some(mime_type) = image_mime_type(bytes) {
        return Some(mime_type);
    }
    if bytes.starts_with(&[0x50, 0x4B, 0x03, 0x04]) || bytes.starts_with(&[0x50, 0x4B, 0x05, 0x06])
    {
        return Some("application/zip");
    }
    let header = String::from_utf8_lossy(bytes);
    if header.starts_with("%PDF-") {
        return Some("application/pdf");
    }
    if header.starts_with("SQLite format 3\u{0}") {
        return Some("application/vnd.sqlite3");
    }
    let shebang = header.strip_prefix("#!")?;
    let shebang = shebang.trim_start_matches([' ', '\t']);
    let command = shebang
        .split([' ', '\t', '\n'])
        .find(|word| !word.is_empty())?;
    let args = &shebang[command.len()..];
    let executable = command.rsplit('/').next().unwrap_or(command);
    let owned_interpreter;
    let interpreter = if executable == "env" {
        owned_interpreter = env_interpreter(args);
        owned_interpreter.as_str()
    } else {
        executable
    };
    if interpreter_matches(interpreter, r"\bpython[\d.]*\b") {
        return Some("text/x-python");
    }
    if interpreter_matches(interpreter, r"\b(?:node|nodejs)\b") {
        return Some("text/javascript");
    }
    if interpreter_matches(interpreter, r"\bruby\b") {
        return Some("text/x-ruby");
    }
    if interpreter_matches(interpreter, r"\b(?:sh|bash|zsh|fish)\b") {
        return Some("text/x-shellscript");
    }
    None
}

/// `true` when `pattern` matches `value`; a pattern that does not compile never matches.
fn interpreter_matches(value: &str, pattern: &str) -> bool {
    regex::Regex::new(pattern).is_ok_and(|regex| regex.is_match(value))
}

/// The operand `env` runs: options and `NAME=value` words come before it.
fn env_interpreter(args: &str) -> String {
    const ARGUMENT_TAKES_A_VALUE: &str = r"^(?:-[iv0]*[uaCP]|--argv0|--unset|--chdir)$";
    const SPLIT_STRING: &str = r"^(?:-S|--split-string=)(.+)$";
    let split_string = regex::Regex::new(SPLIT_STRING).ok();
    let takes_value = regex::Regex::new(ARGUMENT_TAKES_A_VALUE).ok();
    let mut words = shell_words(args);
    let mut index = 0;
    while let Some(word) = words.get(index).cloned() {
        let replaced = split_string.as_ref().and_then(|regex| {
            regex
                .captures(&word)
                .and_then(|captures| captures.get(1).map(|part| part.as_str().to_owned()))
        });
        if let Some(replaced) = replaced {
            words[index] = replaced;
        } else if word.starts_with('-') || word.contains('=') {
            if takes_value
                .as_ref()
                .is_some_and(|regex| regex.is_match(&word))
            {
                index += 2;
            } else {
                index += 1;
            }
        } else {
            break;
        }
    }
    words.get(index).cloned().unwrap_or_default()
}

/// POSIX shell words, with the quotes that group them removed.
fn shell_words(args: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for character in args.chars() {
        if let Some(open) = quote {
            current.push(character);
            if character == open {
                quote = None;
            }
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
            current.push(character);
        } else if character.is_whitespace() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
        } else {
            current.push(character);
        }
    }
    if !current.is_empty() {
        words.push(std::mem::take(&mut current));
    }
    words
        .into_iter()
        .map(|word| word.trim_matches(['"', '\'']).to_owned())
        .collect()
}

/// `WorkspaceEntries.browse`.
///
/// # Errors
/// `FsOpsError` variants describing the refusal, or an I/O error from the directory read.
pub fn browse(
    partial_path: &str,
    cwd: Option<&str>,
    home: &Path,
    platform: &str,
) -> Result<BrowseResult, FsOpsError> {
    if platform != "win32" && is_windows_absolute_path(partial_path) {
        return Err(FsOpsError::WindowsPathUnsupported {
            partial_path: partial_path.to_owned(),
            platform: platform.to_owned(),
        });
    }
    let (resolved, ends_with_separator) = if is_explicit_relative_path(partial_path) {
        let cwd = cwd.ok_or_else(|| FsOpsError::CurrentProjectRequired {
            partial_path: partial_path.to_owned(),
        })?;
        (
            path_resolve(
                Path::new(&expand_home_path(js_trim(cwd), home)),
                partial_path,
            ),
            partial_path.ends_with('/') || partial_path.ends_with('\\'),
        )
    } else {
        (
            path_resolve(Path::new("/"), &expand_home_path(partial_path, home)),
            partial_path.ends_with('/') || partial_path.ends_with('\\') || partial_path == "~",
        )
    };
    let parent_path = if ends_with_separator {
        resolved.clone()
    } else {
        path_dirname(&resolved)
    };
    let prefix = if ends_with_separator {
        String::new()
    } else {
        path_basename(&resolved)
    };
    let show_hidden = ends_with_separator || prefix.starts_with('.');
    let lower_prefix = prefix.to_lowercase();
    let mut entries: Vec<BrowseEntry> = Vec::new();
    let directory = match std::fs::read_dir(&parent_path) {
        Ok(directory) => directory,
        Err(cause) if matches!(cause.kind(), std::io::ErrorKind::PermissionDenied) => {
            return Ok(BrowseResult {
                parent_path: parent_path.display().to_string(),
                entries,
            });
        }
        Err(cause) => {
            return Err(FsOpsError::ReadDirectoryFailed {
                parent_path: parent_path.display().to_string(),
                partial_path: partial_path.to_owned(),
                path_missing: cause.kind() == std::io::ErrorKind::NotFound,
            });
        }
    };
    for entry in directory {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.to_lowercase().starts_with(&lower_prefix)
            || (!show_hidden && name.starts_with('.'))
            || js_trim_end(&name) != name
        {
            continue;
        }
        // Only directories and symlinks whose target is a directory are browsable; files, file
        // symlinks and broken links are left out.
        let file_type = entry.file_type().ok();
        let is_directory = match file_type {
            Some(file_type) if file_type.is_dir() => true,
            Some(file_type) if file_type.is_symlink() => {
                std::fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_dir())
            }
            _ => false,
        };
        if !is_directory {
            continue;
        }
        let full_path = path_join(&parent_path, &name);
        entries.push(BrowseEntry {
            name: name.clone(),
            full_path: full_path.display().to_string(),
        });
    }
    // `localeCompare(..., { numeric: true })`: digit runs compare as numbers.
    entries.sort_by(|left, right| compare_natural(&left.name, &right.name));
    Ok(BrowseResult {
        parent_path: parent_path.display().to_string(),
        entries,
    })
}

/// `localeCompare` with `numeric: true`, as an ordering over two names.
fn compare_natural(left: &str, right: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let mut left = left.chars().peekable();
    let mut right = right.chars().peekable();
    loop {
        match (left.peek().copied(), right.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left_head), Some(right_head)) => {
                if left_head.is_ascii_digit() && right_head.is_ascii_digit() {
                    let left_run = take_digits(&mut left);
                    let right_run = take_digits(&mut right);
                    match compare_digit_runs(&left_run, &right_run) {
                        Ordering::Equal => {}
                        found => return found,
                    }
                } else {
                    left.next();
                    right.next();
                    match left_head.cmp(&right_head) {
                        Ordering::Equal => {}
                        found => return found,
                    }
                }
            }
        }
    }
}

/// The leading digit run of a stream of characters.
fn take_digits(stream: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut run = String::new();
    while stream.peek().is_some_and(char::is_ascii_digit) {
        run.push(stream.next().unwrap_or('0'));
    }
    run
}

/// Compares two digit runs the way `Intl` does: by value, then by length of the digits.
fn compare_digit_runs(left: &str, right: &str) -> std::cmp::Ordering {
    let left = left.trim_start_matches('0');
    let right = right.trim_start_matches('0');
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

/// The `.` and `..` prefixes `PATH_QUERY_PREFIX_PATTERN` matches, which the regex engine cannot
/// express because it has no look-ahead; the match is walked here instead.
fn strip_path_query_prefix(value: &str) -> &str {
    let mut rest = value;
    loop {
        let Some(next) = rest
            .strip_prefix(['@', '/'])
            .or_else(|| rest.strip_prefix("./"))
            .or_else(|| rest.strip_prefix("../"))
        else {
            return if rest == "." || rest == ".." {
                ""
            } else {
                rest
            };
        };
        rest = next;
    }
}

/// `normalizeSearchQuery` for a path query: trimmed, prefix dropped, lowercased.
#[must_use]
pub fn normalize_path_query(query: &str) -> String {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return String::new();
    }
    strip_path_query_prefix(trimmed).to_lowercase()
}

/// `scoreSubsequenceMatch` from `searchRanking.ts`, over UTF-16 code units like JS does.
#[must_use]
pub fn score_subsequence_match(value: &str, query: &str) -> Option<f64> {
    if query.is_empty() {
        return Some(0.0);
    }
    let value_units: Vec<u16> = encode_utf16(value);
    let query_units: Vec<u16> = encode_utf16(query);
    if query_units.is_empty() {
        return Some(0.0);
    }
    let mut query_index = 0usize;
    let mut first_match = None;
    let mut previous_match = None;
    let mut gap_penalty = 0.0;
    for value_index in 0..value_units.len() {
        if value_units[value_index] != query_units[query_index] {
            continue;
        }
        first_match.get_or_insert(value_index);
        if let Some(previous) = previous_match {
            gap_penalty += as_score(value_index - previous - 1);
        }
        previous_match = Some(value_index);
        query_index += 1;
        if query_index == query_units.len() {
            let last = previous_match?;
            let span_penalty = as_score(last - first_match? + 1) - as_score(query_units.len());
            let length_penalty = f64::min(
                64.0,
                as_score(value_units.len()) - as_score(query_units.len()),
            );
            return Some(
                as_score(first_match?) * 2.0 + gap_penalty * 3.0 + span_penalty + length_penalty,
            );
        }
    }
    None
}

/// A `str` as the UTF-16 code units JS indexes with.
fn encode_utf16(value: &str) -> Vec<u16> {
    let mut units = Vec::new();
    for unit in value.encode_utf16() {
        units.push(unit);
    }
    units
}

/// The UTF-16 code unit index of `byte` offset, the way JS string indices count.
fn utf16_index_of(value: &str, byte_offset: usize) -> usize {
    let prefix = value
        .char_indices()
        .find(|(index, _)| *index >= byte_offset)
        .map_or(value.len(), |(index, _)| index);
    value[..prefix].chars().map(char::len_utf16).sum()
}

/// The score bases `scoreQueryMatch` ranks against, spaced far enough that a penalty cannot cross.
mod score_base {
    /// An exact match.
    pub const EXACT: f64 = 0.0;
    /// A prefix match.
    pub const PREFIX: f64 = 1.0e6;
    /// A match after a boundary marker.
    pub const BOUNDARY: f64 = 2.0e6;
    /// A substring match.
    pub const INCLUDES: f64 = 3.0e6;
    /// A subsequence match.
    pub const FUZZY: f64 = 4.0e6;
}

/// `scoreQueryMatch` for a path query: the first rule the value satisfies decides.
#[must_use]
pub fn score_path_match(value: &str, query: &str) -> Option<f64> {
    if value.is_empty() || query.is_empty() {
        return None;
    }
    let length_penalty = f64::min(64.0, as_score(value.len()) - as_score(query.len()));
    if value == query {
        return Some(score_base::EXACT);
    }
    if value.starts_with(query) {
        return Some(score_base::PREFIX + length_penalty);
    }
    let boundary_markers: [&str; 4] = [" ", "-", "_", "/"];
    if let Some(index) = boundary_markers
        .iter()
        .filter_map(|marker| value.find(&format!("{marker}{query}")))
        .map(|index| index + 1)
        .min()
    {
        return Some(score_base::BOUNDARY + as_score(index) * 2.0 + length_penalty);
    }
    if let Some(index) = value.find(query) {
        return Some(score_base::INCLUDES + as_score(index) * 2.0 + length_penalty);
    }
    score_subsequence_match(value, query).map(|score| score_base::FUZZY + score)
}

/// `projects.searchEntries`: ranked matches over the workspace listing.
///
/// # Errors
/// Never: a folder that cannot be listed simply matches nothing.
#[must_use]
pub fn search_entries(
    root: &Path,
    query: &str,
    limit: usize,
    kind: Option<EntryKind>,
    image_only: bool,
) -> EntriesResult {
    // fff reads `[` and `{` as glob syntax and has no escape for them.
    let query = query.replace(['[', '{'], "");
    let query = normalize_path_query(&query);
    let listed = list_workspace_entries(root);
    // The kind and imageOnly filters apply with or without a query, exactly like the index search.
    let keeps = |entry: &ProjectEntry| {
        if image_only {
            entry.kind == EntryKind::File && is_project_favicon_path(&entry.path)
        } else {
            kind.is_none_or(|wanted| entry.kind == wanted)
        }
    };
    if query.is_empty() {
        let entries: Vec<ProjectEntry> = listed
            .entries
            .into_iter()
            .filter(|entry| keeps(entry))
            .collect();
        return truncate_entries(entries, limit);
    }
    let mut ranked: Vec<(f64, ProjectEntry)> = Vec::new();
    for entry in listed.entries {
        if !keeps(&entry) {
            continue;
        }
        let value = entry.path.to_lowercase();
        if let Some(score) = score_path_match(&value, &query) {
            ranked.push((score, entry));
        }
    }
    ranked.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.path.cmp(&right.1.path))
    });
    let matched = ranked.len();
    let entries: Vec<ProjectEntry> = ranked
        .into_iter()
        .map(|(_, entry)| entry)
        .take(limit)
        .collect();
    EntriesResult {
        entries,
        truncated: matched > limit,
    }
}

/// `PROJECT_FAVICON_EXTENSIONS`, the extensions `imageOnly` filters to.
const PROJECT_FAVICON_EXTENSIONS: [&str; 14] = [
    ".avif", ".bmp", ".gif", ".ico", ".heic", ".heif", ".jpeg", ".jpg", ".png", ".svg", ".tif",
    ".tiff", ".webp", ".icns",
];

/// `isProjectFaviconPath`.
#[must_use]
pub fn is_project_favicon_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    PROJECT_FAVICON_EXTENSIONS
        .iter()
        .any(|extension| lower.ends_with(extension))
}

/// Slices an entry list to `limit` and reports whether anything was left out.
fn truncate_entries(entries: Vec<ProjectEntry>, limit: usize) -> EntriesResult {
    let matched = entries.len();
    EntriesResult {
        entries: entries.into_iter().take(limit).collect(),
        truncated: matched > limit,
    }
}

/// `projects.searchContents`: line-based matching over the workspace listing.
///
/// # Errors
/// Never: an unreadable file contributes no matches.
#[must_use]
pub fn search_contents(
    root: &Path,
    query: &str,
    limit: usize,
    case_sensitive: bool,
    whole_word: bool,
    use_regex: bool,
) -> SearchContentsResult {
    let (mut pattern, regex_fallback_error) =
        match build_content_pattern(query, case_sensitive, use_regex) {
            Some(pattern) => (pattern, None),
            None => (escape_literal(query), Some("Invalid regex".to_owned())),
        };
    if !case_sensitive && !pattern.starts_with("(?i)") {
        pattern = format!("(?i){pattern}");
    }
    let regex = regex::Regex::new(&pattern).ok();
    let files: Vec<String> = list_workspace_entries(root)
        .entries
        .into_iter()
        .filter(|entry| entry.kind == EntryKind::File)
        .map(|entry| entry.path)
        .collect();
    let Some(real_root) = canonical_root(root).ok() else {
        return SearchContentsResult {
            matches: Vec::new(),
            truncated: false,
            regex_fallback_error,
        };
    };
    let mut matches: Vec<ContentMatch> = Vec::new();
    let mut matches_per_file: BTreeMap<String, usize> = BTreeMap::new();
    let mut file_capped = false;
    if let Some(regex) = regex {
        for path in files {
            let Some(contents) = read_search_candidate(&real_root, &root.join(&path)) else {
                continue;
            };
            // `git grep -I` leaves binary files out: a NUL byte marks the file as binary.
            if contents.contains(&0) {
                continue;
            }
            // `git grep -I` leaves binary files out, so an undecodable file never matches.
            let Ok(contents) = std::str::from_utf8(&contents) else {
                continue;
            };
            for (index, raw_line) in contents.split('\n').enumerate() {
                let raw_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
                let line_content = truncate_utf16(raw_line, CONTENT_LINE_MAX_LENGTH);
                let searched = if whole_word { raw_line } else { line_content };
                let line_length = line_content.chars().map(char::len_utf16).sum::<usize>();
                let ranges: Vec<MatchRange> = regex
                    .find_iter(searched)
                    // A match that reaches past the reported line is not reported, and a whole
                    // word match that does not sit inside the line is dropped like TS's re-scan.
                    // Boundaries are checked on the raw UTF-8 byte offsets the regex produced,
                    // before anything converts them to UTF-16 units for the wire.
                    .filter(|found| utf16_index_of(searched, found.end()) <= line_length)
                    .filter(|found| {
                        !whole_word || is_whole_word_range(searched, found.start(), found.end())
                    })
                    .map(|found| MatchRange {
                        start: u64::try_from(utf16_index_of(searched, found.start()))
                            .unwrap_or(u64::MAX),
                        end: u64::try_from(utf16_index_of(searched, found.end()))
                            .unwrap_or(u64::MAX),
                    })
                    .collect();
                if ranges.is_empty() {
                    continue;
                }
                let count = matches_per_file.entry(path.clone()).or_insert(0);
                if *count >= CONTENT_SEARCH_MAX_MATCHES_PER_FILE {
                    file_capped = true;
                    continue;
                }
                *count += 1;
                matches.push(ContentMatch {
                    path: path.clone(),
                    line_number: u64::try_from(index + 1).unwrap_or(u64::MAX),
                    line_content: line_content.to_owned(),
                    match_ranges: ranges,
                });
                if matches.len() > limit {
                    return SearchContentsResult {
                        matches: matches.into_iter().take(limit).collect(),
                        truncated: true,
                        regex_fallback_error,
                    };
                }
            }
        }
    }
    let truncated = matches.len() > limit || file_capped;
    SearchContentsResult {
        matches: matches.into_iter().take(limit).collect(),
        truncated,
        regex_fallback_error,
    }
}

/// Reads one content-search candidate: a regular file inside the root, out of any git folder,
/// and no larger than the read limit. `None` skips the file without ever opening a FIFO or a
/// link that leaves the workspace.
fn read_search_candidate(real_root: &Path, path: &Path) -> Option<Vec<u8>> {
    std::fs::symlink_metadata(path).ok()?;
    let real = std::fs::canonicalize(path).ok()?;
    if !is_inside_root(real_root, &real) {
        return None;
    }
    if path_relative(real_root, &real).is_some_and(|relative| {
        relative
            .split('/')
            .any(|segment| segment.eq_ignore_ascii_case(".git"))
    }) {
        return None;
    }
    let metadata = std::fs::metadata(&real).ok()?;
    if !metadata.is_file() {
        return None;
    }
    if metadata.len() > PROJECT_READ_FILE_MAX_BYTES {
        return None;
    }
    std::fs::read(&real).ok()
}

/// `buildContentSearchQuery`: the pattern a content search runs, or `None` when it cannot compile.
fn build_content_pattern(query: &str, case_sensitive: bool, use_regex: bool) -> Option<String> {
    let pattern = if use_regex {
        if case_sensitive {
            query.to_owned()
        } else {
            format!("(?i){query}")
        }
    } else {
        escape_literal(query)
    };
    regex::Regex::new(&pattern).ok().map(|_| pattern)
}

/// Escapes a query so it matches literally.
fn escape_literal(query: &str) -> String {
    let mut escaped = String::with_capacity(query.len());
    for character in query.chars() {
        if matches!(
            character,
            '\\' | '^' | '$' | '.' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '/'
        ) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// A line capped at `max` UTF-16 code units, never cutting a surrogate pair.
fn truncate_utf16(line: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, character) in line.char_indices() {
        let next = units + character.len_utf16();
        if next > max {
            return &line[..index];
        }
        units = next;
    }
    line
}

/// `isWholeWordRange`: the characters beside the range are not word characters, on raw UTF-8
/// byte offsets that sit on character boundaries.
fn is_whole_word_range(line: &str, start: usize, end: usize) -> bool {
    if end <= start || start > line.len() || end > line.len() {
        return false;
    }
    let left_is_boundary = start == 0
        || !is_word_character(line[..start].chars().next_back())
        || !is_word_character(line[start..].chars().next());
    let right_is_boundary = end >= line.len()
        || !is_word_character(line[end..].chars().next())
        || !is_word_character(line[..end].chars().next_back());
    left_is_boundary && right_is_boundary
}

/// `\p{L}\p{M}\p{N}_`; Rust has no mark category, so letters, numbers and `_` stand in for it.
fn is_word_character(character: Option<char>) -> bool {
    character.is_some_and(|character| character.is_alphanumeric() || character == '_')
}

/// `projects.listIgnoredFiles`.
///
/// # Errors
/// Never: outside a repository, or when git fails, the answer is an empty list.
#[must_use]
pub fn list_ignored_files(root: &Path, query: &str) -> IgnoredFilesResult {
    let Some(output) = run_git(
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "--no-empty-directory",
            "-z",
        ],
        root,
        None,
    ) else {
        return IgnoredFilesResult {
            files: Vec::new(),
            truncated: false,
        };
    };
    if output.exit_code != 0 {
        return IgnoredFilesResult {
            files: Vec::new(),
            truncated: false,
        };
    }
    let query = query.to_lowercase();
    let mut paths: Vec<String> = output
        .stdout
        .split('\0')
        .filter(|path| {
            !path.is_empty() && !path.ends_with('/') && path.to_lowercase().contains(&query)
        })
        .map(str::to_owned)
        .collect();
    paths.sort();
    let truncated = paths.len() > IGNORED_FILES_LIMIT;
    paths.truncate(IGNORED_FILES_LIMIT);
    let files: Vec<IgnoredFile> = paths
        .into_iter()
        .filter_map(|path| {
            std::fs::symlink_metadata(root.join(&path))
                .ok()
                .filter(std::fs::Metadata::is_file)
                .map(|metadata| IgnoredFile {
                    path: path.clone(),
                    byte_length: metadata.len(),
                })
        })
        .collect();
    IgnoredFilesResult { files, truncated }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().to_path_buf();
        (dir, root)
    }

    /// Internal paths over a directory that never exists, so nothing is ever internal.
    fn internal_paths() -> InternalPaths {
        InternalPaths::from_state_dir(Path::new("/definitely-missing-t3-state-dir"))
    }

    fn git_init(root: &Path) {
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(root)
            .status()
            .expect("git init");
        assert!(status.success(), "case git init");
    }

    #[test]
    fn normalize_lexical_drops_dots_and_climbs() {
        assert_eq!(
            normalize_lexical(Path::new("/a/./b/../c.txt")),
            Path::new("/a/c.txt")
        );
        assert_eq!(normalize_lexical(Path::new("/../..")), Path::new("/"));
    }

    #[test]
    fn resolves_and_rejects_outside_paths() {
        let (_dir, root) = workspace();
        let resolved = resolve_relative_path_within_root(&root, "a/./b/../c.txt").expect("ok");
        assert_eq!(resolved.relative_path(), "a/c.txt");
        for bad in ["../../etc/passwd", "/etc/passwd", "a\u{0}b"] {
            assert!(
                resolve_relative_path_within_root(&root, bad).is_err(),
                "case {bad}"
            );
        }
    }

    #[test]
    fn reads_and_writes_round_trip() {
        let (_dir, root) = workspace();
        let relative = write_file(&root, "nested/deep/file.txt", "héllo ✅").expect("write");
        assert_eq!(relative, "nested/deep/file.txt");
        let ReadFileResult::Found {
            contents,
            byte_length,
            truncated,
            ..
        } = read_file(&root, "nested/deep/./file.txt", false, &internal_paths()).expect("read")
        else {
            panic!("the file is there");
        };
        assert_eq!(contents, "héllo ✅");
        assert_eq!(byte_length, u64::try_from("héllo ✅".len()).expect("len"));
        assert!(!truncated);
    }

    #[test]
    fn rejects_a_write_through_a_dangling_symlink() {
        let workspace = tempfile::tempdir().expect("workspace");
        let outside = tempfile::tempdir().expect("outside");
        let escaped = outside.path().join("created-by-write.txt");
        std::os::unix::fs::symlink(&escaped, workspace.path().join("dangling")).expect("symlink");
        assert!(write_file(workspace.path(), "dangling", "x").is_err());
        assert!(
            !escaped.exists(),
            "case the write must not create the symlink target"
        );
    }

    #[test]
    fn rejects_a_symlink_escaping_the_root() {
        let (_dir, root) = workspace();
        std::fs::create_dir(root.join("link")).expect("mkdir");
        std::fs::remove_dir(root.join("link")).expect("rmdir");
        std::os::unix::fs::symlink("/etc", root.join("link")).expect("symlink");
        assert!(matches!(
            read_file(&root, "link/passwd", false, &internal_paths()),
            Err(FsOpsError::PathOutsideRoot { .. })
        ));
        assert!(matches!(
            write_file(&root, "link/escaped.txt", "x"),
            Err(FsOpsError::PathOutsideRoot { .. })
        ));
        assert!(!Path::new("/etc/escaped.txt").exists());
    }

    #[test]
    fn reports_binary_and_missing_files() {
        let (_dir, root) = workspace();
        std::fs::write(root.join("blob.bin"), [0_u8, 1, 2]).expect("write");
        assert!(matches!(
            read_file(&root, "blob.bin", false, &internal_paths()),
            Err(FsOpsError::BinaryFile { .. })
        ));
        assert!(matches!(
            read_file(&root, "nope.txt", true, &internal_paths()),
            Ok(ReadFileResult::Absent { .. })
        ));
        assert!(read_file(&root, "nope.txt", false, &internal_paths()).is_err());
        std::fs::create_dir(root.join("folder")).expect("mkdir");
        assert!(matches!(
            read_file(&root, "folder", false, &internal_paths()),
            Err(FsOpsError::PathNotFile { .. })
        ));
    }

    #[test]
    fn read_file_treats_a_dangling_symlink_as_an_error_not_missing() {
        let (_dir, root) = workspace();
        std::os::unix::fs::symlink("nowhere", root.join("dangling")).expect("symlink");
        assert!(matches!(
            read_file(&root, "dangling", true, &internal_paths()),
            Err(FsOpsError::Io(_))
        ));
    }

    #[test]
    fn read_and_metadata_refuse_server_internal_paths() {
        let (_dir, root) = workspace();
        let state_dir = root.join("state");
        std::fs::create_dir_all(state_dir.join("secrets")).expect("mkdir");
        std::fs::write(state_dir.join("statev2.sqlite"), "sqlite").expect("write");
        std::fs::write(state_dir.join("secrets/token"), "hunter2").expect("write");
        let internal = InternalPaths::from_state_dir(&state_dir);
        std::os::unix::fs::symlink("state/secrets/token", root.join("leak"))
            .expect("symlink the secret");
        assert!(matches!(
            read_file(&root, "leak", false, &internal),
            Err(FsOpsError::WorkspacePathOutsideRoot { .. })
        ));
        std::os::unix::fs::symlink("state/statev2.sqlite", root.join("db"))
            .expect("symlink the db");
        assert!(matches!(
            read_file(&root, "db", true, &internal),
            Err(FsOpsError::WorkspacePathOutsideRoot { .. })
        ));
        let state_file = state_dir.join("statev2.sqlite").display().to_string();
        assert!(
            metadata_for_path(&state_file, Path::new("/root"), &internal)
                .expect("metadata")
                .is_none(),
            "case state sqlite"
        );
        let secret = state_dir.join("secrets/token").display().to_string();
        assert!(
            metadata_for_path(&secret, Path::new("/root"), &internal)
                .expect("metadata")
                .is_none(),
            "case secret"
        );
    }

    #[test]
    fn write_refuses_git_folders_through_a_workspace_symlink() {
        let (_dir, root) = workspace();
        std::fs::create_dir(root.join(".git")).expect("mkdir");
        std::fs::write(root.join(".git/config"), "original").expect("write");
        std::os::unix::fs::symlink(".git", root.join("gitlink")).expect("symlink");
        assert!(matches!(
            write_file(&root, "gitlink/config", "malicious"),
            Err(FsOpsError::PathOutsideRoot { .. })
        ));
        assert_eq!(
            std::fs::read_to_string(root.join(".git/config")).expect("read"),
            "original",
            "case gitlink write"
        );
        // A bare git dir inside the workspace is a git folder too, by its HEAD/objects/refs.
        std::fs::create_dir_all(root.join("bare/objects")).expect("mkdir");
        std::fs::create_dir_all(root.join("bare/refs")).expect("mkdir");
        std::fs::write(root.join("bare/HEAD"), "ref: refs/heads/main").expect("write");
        assert!(matches!(
            write_file(&root, "bare/config", "malicious"),
            Err(FsOpsError::PathOutsideRoot { .. })
        ));
        assert!(!root.join("bare/config").exists(), "case bare repo write");
    }

    #[test]
    fn lists_gitignore_entries_in_and_out_of_a_repository() {
        let (_dir, root) = workspace();
        std::fs::create_dir(root.join("src")).expect("mkdir");
        std::fs::write(root.join("src/main.rs"), "fn main() {}").expect("write");
        std::fs::write(root.join(".gitignore"), "ignored.txt\n").expect("write");
        std::fs::write(root.join("ignored.txt"), "no").expect("write");
        std::fs::write(root.join("README.md"), "readme").expect("write");
        let listed = list_workspace_entries(&root);
        let paths: Vec<&str> = listed
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec![".gitignore", "README.md", "src", "src/main.rs"],
            "case walk {paths:?}"
        );

        let output = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .output()
            .expect("git init");
        assert!(output.status.success());
        let listed = list_workspace_entries(&root);
        let paths: Vec<&str> = listed
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec![".gitignore", "README.md", "src", "src/main.rs"],
            "case git {paths:?}"
        );
    }

    #[test]
    fn ranks_substring_matches_and_honours_the_limit() {
        let (_dir, root) = workspace();
        for name in ["beta.ts", "gamma.ts", "alpha.ts"] {
            std::fs::write(root.join(name), "x").expect("write");
        }
        let result = search_entries(&root, "alpha", 10, None, false);
        let paths: Vec<&str> = result
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(paths, vec!["alpha.ts"], "case alpha {paths:?}");
        let limited = search_entries(&root, ".ts", 1, None, false);
        assert_eq!(limited.entries.len(), 1);
        assert!(limited.truncated, "case limit");
    }

    #[test]
    fn searches_contents_with_case_word_and_regex() {
        let (_dir, root) = workspace();
        std::fs::write(root.join("a.txt"), "Hello world\nhello again\nzzz\n").expect("write");
        let matches = search_contents(&root, "hello", 10, false, false, false);
        assert_eq!(matches.matches.len(), 2, "case plain");
        assert_eq!(
            search_contents(&root, "hello", 10, true, false, false)
                .matches
                .len(),
            1,
            "case sensitive"
        );
        assert_eq!(
            search_contents(&root, "hello", 10, true, true, false)
                .matches
                .len(),
            1,
            "case whole word"
        );
        let regex = search_contents(&root, "h.llo", 10, true, false, true);
        assert_eq!(regex.matches.len(), 1, "case regex");
        assert!(regex.regex_fallback_error.is_none());
        let bad = search_contents(&root, "h[", 10, true, false, true);
        assert_eq!(
            bad.regex_fallback_error.as_deref(),
            Some("Invalid regex"),
            "case bad regex"
        );
    }

    #[test]
    fn reports_utf16_match_ranges() {
        let (_dir, root) = workspace();
        std::fs::write(root.join("u.txt"), "a\u{1F600}bc needle").expect("write");
        let result = search_contents(&root, "needle", 10, true, false, false);
        let match_ = result.matches.first().expect("a match");
        // "a" + the surrogate pair + "bc" is four UTF-16 units before the match.
        assert_eq!(
            match_.match_ranges,
            vec![MatchRange { start: 6, end: 12 }],
            "case utf16 {match_:?}"
        );
    }

    #[test]
    fn whole_word_search_handles_multibyte_text_without_panicking() {
        let (_dir, root) = workspace();
        std::fs::write(root.join("u.txt"), "\u{e9}\u{e9} needle world").expect("write");
        let result = search_contents(&root, "needle", 10, true, true, false);
        assert_eq!(result.matches.len(), 1, "case whole word {result:?}");
        // "\u{e9}\u{e9} " is three UTF-16 units, so the match starts at 3 and ends at 9.
        assert_eq!(
            result.matches[0].match_ranges,
            vec![MatchRange { start: 3, end: 9 }],
            "case whole word ranges {:?}",
            result.matches[0].match_ranges
        );
    }

    #[test]
    fn search_contents_skips_unsafe_and_binary_files() {
        let (_dir, root) = workspace();
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("secret.txt"), "needle outside").expect("write");
        std::fs::write(root.join("a.txt"), "needle inside").expect("write");
        std::fs::write(root.join("blob.bin"), "needle\0binary").expect("write");
        nix::unistd::mkfifo(
            &root.join("fifo"),
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .expect("mkfifo");
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), root.join("leak.txt"))
            .expect("symlink out");
        std::os::unix::fs::symlink("fifo", root.join("pipelink")).expect("symlink fifo");
        git_init(&root);
        for name in ["a.txt", "blob.bin", "leak.txt", "pipelink"] {
            let status = std::process::Command::new("git")
                .args(["add", name])
                .current_dir(&root)
                .status()
                .expect("git add");
            assert!(status.success(), "case git add {name}");
        }
        let result = search_contents(&root, "needle", 10, true, false, false);
        let paths: Vec<&str> = result
            .matches
            .iter()
            .map(|found| found.path.as_str())
            .collect();
        assert_eq!(paths, vec!["a.txt"], "case unsafe files {paths:?}");
    }

    #[test]
    fn search_entries_filters_by_kind_and_image_only() {
        let (_dir, root) = workspace();
        std::fs::create_dir(root.join("docs")).expect("mkdir");
        std::fs::write(root.join("docs/readme.md"), "x").expect("write");
        std::fs::create_dir(root.join("target")).expect("mkdir");
        std::fs::write(root.join("target/inner.txt"), "x").expect("write");
        std::fs::write(root.join("photo.png"), "x").expect("write");
        std::fs::write(root.join("notes.txt"), "x").expect("write");
        let files = search_entries(&root, "", 10, Some(EntryKind::File), false);
        let paths: Vec<&str> = files
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec![
                "docs/readme.md",
                "notes.txt",
                "photo.png",
                "target/inner.txt"
            ],
            "case kind file {paths:?}"
        );
        let dirs = search_entries(&root, "", 10, Some(EntryKind::Directory), false);
        let paths: Vec<&str> = dirs
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec!["docs", "target"],
            "case kind directory {paths:?}"
        );
        let images = search_entries(&root, "", 10, None, true);
        let paths: Vec<&str> = images
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(paths, vec!["photo.png"], "case image only {paths:?}");
        let files = search_entries(&root, "inner", 10, Some(EntryKind::File), false);
        let paths: Vec<&str> = files
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(
            paths,
            vec!["target/inner.txt"],
            "case kind file query {paths:?}"
        );
        let dirs = search_entries(&root, "inner", 10, Some(EntryKind::Directory), false);
        assert!(
            dirs.entries.is_empty(),
            "case kind directory query {:?}",
            dirs.entries
        );
    }

    #[test]
    fn list_directory_entries_rejects_git_and_git_symlinks() {
        let (_dir, root) = workspace();
        std::fs::create_dir(root.join(".git")).expect("mkdir");
        std::fs::write(root.join(".git/config"), "x").expect("write");
        std::os::unix::fs::symlink(".git", root.join("gitlink")).expect("symlink");
        std::fs::create_dir(root.join("src")).expect("mkdir");
        for path in [".git", "gitlink"] {
            let target = resolve_relative_path_within_root(&root, path).expect("resolve");
            assert!(
                matches!(
                    list_directory_entries(&root, &target),
                    Err(FsOpsError::PathOutsideRoot { .. })
                ),
                "case {path}"
            );
        }
        let listed = list_directory_entries(&root, &ResolvedPath::root(&root)).expect("root");
        let paths: Vec<&str> = listed
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(paths, vec!["src"], "case root listing {paths:?}");
        assert!(
            listed.entries.iter().all(|entry| entry.ignored.is_none()),
            "case root ignored {:?}",
            listed.entries
        );
    }

    #[test]
    fn list_directory_entries_marks_only_ignored_entries() {
        let (_dir, root) = workspace();
        std::fs::write(root.join(".gitignore"), "ignored.txt\n").expect("write");
        std::fs::write(root.join("ignored.txt"), "x").expect("write");
        std::fs::write(root.join("kept.txt"), "x").expect("write");
        git_init(&root);
        let listed = list_directory_entries(&root, &ResolvedPath::root(&root)).expect("listing");
        let marks: Vec<(&str, Option<bool>)> = listed
            .entries
            .iter()
            .map(|entry| (entry.path.as_str(), entry.ignored))
            .collect();
        assert_eq!(
            marks,
            vec![
                (".gitignore", None),
                ("ignored.txt", Some(true)),
                ("kept.txt", None)
            ],
            "case ignored {marks:?}"
        );
    }

    #[test]
    fn lists_ignored_files_in_a_repository() {
        let (_dir, root) = workspace();
        std::fs::write(root.join(".gitignore"), "build/\nsecret.env\n").expect("write");
        std::fs::create_dir(root.join("build")).expect("mkdir");
        std::fs::write(root.join("build/artifact.bin"), "12345").expect("write");
        std::fs::write(root.join("secret.env"), "A=B").expect("write");
        let output = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .output()
            .expect("git init");
        assert!(output.status.success());
        let result = list_ignored_files(&root, "");
        let files: Vec<(&str, u64)> = result
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.byte_length))
            .collect();
        assert_eq!(files, vec![("secret.env", 3)], "case ignored {files:?}");
    }

    #[test]
    fn detects_mimes_from_headers() {
        assert_eq!(
            file_header_mime_type(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]),
            Some("image/png")
        );
        assert_eq!(
            file_header_mime_type(b"#!/usr/bin/env python3\n"),
            Some("text/x-python")
        );
        assert_eq!(file_header_mime_type(b"text\n"), None);
    }

    #[test]
    fn browses_with_a_separator_and_with_a_prefix() {
        let (_dir, root) = workspace();
        std::fs::create_dir(root.join("Alpha")).expect("mkdir");
        std::fs::create_dir(root.join("alpha10")).expect("mkdir");
        std::fs::create_dir(root.join("beta")).expect("mkdir");
        std::fs::write(root.join("alpha.txt"), "x").expect("write");
        let cwd = root.to_str().expect("utf8");
        // A bare name is resolved from the filesystem root, exactly like `path.resolve`.
        let listed = browse("alpha", Some(cwd), Path::new("/root"), "linux").expect("browse");
        assert_eq!(listed.parent_path, "/", "case bare parent");
        // `./` lists the folder, so nothing is hidden and the whole folder is the parent.
        let listed = browse("./", Some(cwd), Path::new("/root"), "linux").expect("browse");
        assert_eq!(
            listed.parent_path,
            root.display().to_string(),
            "case separator parent"
        );
        let names: Vec<&str> = listed
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["Alpha", "alpha10", "beta"],
            "case separator {names:?}"
        );
        // `./al` lists the parent folder of the prefix.
        let listed = browse("./al", Some(cwd), Path::new("/root"), "linux").expect("browse");
        assert_eq!(
            listed.parent_path,
            root.display().to_string(),
            "case prefix parent"
        );
        let names: Vec<&str> = listed
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, vec!["Alpha", "alpha10"], "case prefix {names:?}");
        assert!(
            browse(
                "/definitely-missing-t3/nope",
                None,
                Path::new("/root"),
                "linux"
            )
            .is_err()
        );
    }

    #[test]
    fn browse_returns_only_directories_and_directory_symlinks() {
        let (_dir, root) = workspace();
        std::fs::create_dir(root.join("realdir")).expect("mkdir");
        std::fs::write(root.join("file.txt"), "x").expect("write");
        std::os::unix::fs::symlink("realdir", root.join("dirlink")).expect("symlink dir");
        std::os::unix::fs::symlink("file.txt", root.join("filelink")).expect("symlink file");
        std::os::unix::fs::symlink("missing", root.join("brokenlink")).expect("symlink broken");
        let cwd = root.to_str().expect("utf8");
        let listed = browse("./", Some(cwd), Path::new("/root"), "linux").expect("browse");
        let names: Vec<&str> = listed
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, vec!["dirlink", "realdir"], "case dirs {names:?}");
    }
}
