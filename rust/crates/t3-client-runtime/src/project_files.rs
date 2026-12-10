//! The Files surface's reads (`projects.listEntries`, `projects.readFile`, and
//! `projects.searchEntries` for its filter), decoded as `ProjectListEntriesResult` and
//! `ProjectReadFileResult`, and the explorer tree the listings fill (`useDirectoryEntries`).

use std::collections::{BTreeSet, HashMap};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::client::{ProjectEntries, ProjectEntry, ProjectEntryKind, T3Client};
use crate::error::ClientError;
use crate::utility_rpc::Fetched;

/// The most entries the filter asks `projects.searchEntries` for
/// (`PROJECT_SEARCH_ENTRIES_MAX_LIMIT`).
pub const SEARCH_LIMIT: u32 = 200;

/// What `projects.readFile` answers (`ProjectReadFileResult`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFile {
    /// The path read, as the request named it.
    pub relative_path: String,
    /// Its text, the first megabyte when `truncated`.
    pub contents: String,
    /// The file's whole size in bytes.
    pub byte_length: u64,
    /// Whether `contents` stops short of the file.
    pub truncated: bool,
    /// `false` only for an absent optional file; older servers omit it.
    #[serde(default)]
    pub exists: Option<bool>,
    /// Whether a link takes the path outside the workspace, where writes are refused.
    #[serde(default)]
    pub read_only: Option<bool>,
}

/// What the viewer shows for one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePreview {
    /// Its text.
    Text(ProjectFile),
    /// A file the server will not read as text (`binary_file`).
    Binary,
}

/// The `projects.listEntries` input: `directoryPath` is `""` for the workspace root, as
/// `useDirectoryEntries` asks for it.
#[must_use]
pub fn list_entries_payload(cwd: &str, directory_path: &str) -> Value {
    json!({ "cwd": cwd.trim(), "directoryPath": directory_path })
}

/// The `projects.readFile` input.
#[must_use]
pub fn read_file_payload(cwd: &str, relative_path: &str) -> Value {
    json!({ "cwd": cwd.trim(), "relativePath": relative_path })
}

/// Reads a `projects.listEntries` (or `projects.searchEntries`) answer.
pub fn decode_project_entries(value: &Value) -> Result<ProjectEntries, ClientError> {
    ProjectEntries::deserialize(value)
        .map_err(|error| ClientError::decode("project entries", error))
}

/// Reads a `projects.readFile` answer.
pub fn decode_project_file(value: &Value) -> Result<ProjectFile, ClientError> {
    ProjectFile::deserialize(value).map_err(|error| ClientError::decode("project file", error))
}

/// Whether `error` is `ProjectReadFileError` with `failure: "binary_file"`.
#[must_use]
pub fn is_binary_failure(error: &ClientError) -> bool {
    matches!(error, ClientError::Failed { error, .. }
        if error.get("failure").and_then(Value::as_str) == Some("binary_file"))
}

/// A folder's direct children in `entries` (`useDirectoryEntries` drops deeper ones).
#[must_use]
pub fn children_of(directory: &str, entries: &[ProjectEntry]) -> Vec<ProjectEntry> {
    entries
        .iter()
        .filter(|entry| parent_of(&entry.path) == directory)
        .cloned()
        .collect()
}

/// The folder holding `path`, `""` at the root.
#[must_use]
pub fn parent_of(path: &str) -> &str {
    path.rfind('/').map_or("", |at| &path[..at])
}

/// The last segment of `path`.
#[must_use]
pub fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `projects.listEntries` for one folder of `cwd`.
pub async fn list_entries(
    client: &T3Client,
    cwd: &str,
    directory_path: &str,
) -> Fetched<ProjectEntries> {
    let answer = client
        .connection()
        .call(
            "projects.listEntries",
            list_entries_payload(cwd, directory_path),
        )
        .await;
    Fetched::from_result(answer.and_then(|value| decode_project_entries(&value)))
}

/// The filter's `projects.searchEntries`.
pub async fn search_entries(client: &T3Client, cwd: &str, query: &str) -> Fetched<ProjectEntries> {
    Fetched::from_result(
        client
            .search_project_entries(cwd, query, SEARCH_LIMIT)
            .await,
    )
}

/// `projects.readFile`; a binary file is an answer, not a failure.
pub async fn read_file(client: &T3Client, cwd: &str, relative_path: &str) -> Fetched<FilePreview> {
    let answer = client
        .connection()
        .call("projects.readFile", read_file_payload(cwd, relative_path))
        .await;
    match answer.and_then(|value| decode_project_file(&value)) {
        Ok(file) => Fetched::Ready(FilePreview::Text(file)),
        Err(error) if is_binary_failure(&error) => Fetched::Ready(FilePreview::Binary),
        Err(error) => Fetched::from_result(Err(error)),
    }
}

/// One row of the explorer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    /// Its workspace path.
    pub path: String,
    /// Its name.
    pub name: String,
    /// File or folder.
    pub kind: ProjectEntryKind,
    /// How many folders deep it sits.
    pub depth: usize,
    /// A folder's: whether its children show.
    pub expanded: bool,
    /// Whether the checkout's ignore rules cover it.
    pub ignored: bool,
}

/// The explorer's tree: each listed folder's children (`""` is the root) and the open folders.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileTree {
    /// Each listed folder's direct children, folders first, then by name.
    pub listings: HashMap<String, Vec<ProjectEntry>>,
    /// The folders whose children show.
    pub expanded: BTreeSet<String>,
}

fn sort_entries(entries: &mut [ProjectEntry]) {
    entries.sort_by(|left, right| {
        let folder = |entry: &ProjectEntry| entry.kind != ProjectEntryKind::Directory;
        folder(left).cmp(&folder(right)).then_with(|| {
            name_of(&left.path)
                .to_lowercase()
                .cmp(&name_of(&right.path).to_lowercase())
        })
    });
}

impl FileTree {
    /// Records `directory`'s listing, keeping only its direct children.
    pub fn set_listing(&mut self, directory: &str, entries: &[ProjectEntry]) {
        let mut children = children_of(directory, entries);
        sort_entries(&mut children);
        self.listings.insert(directory.to_owned(), children);
    }

    /// Whether `directory` was listed.
    #[must_use]
    pub fn is_listed(&self, directory: &str) -> bool {
        self.listings.contains_key(directory)
    }

    /// Opens or closes a folder; true when it opened unlisted, so it needs a listing.
    pub fn toggle(&mut self, directory: &str) -> bool {
        if self.expanded.remove(directory) {
            return false;
        }
        self.expanded.insert(directory.to_owned());
        !self.is_listed(directory)
    }

    /// Opens every listed folder, or closes them all when every one is open.
    pub fn toggle_all(&mut self) {
        let folders: BTreeSet<String> = self
            .listings
            .values()
            .flatten()
            .filter(|entry| entry.kind == ProjectEntryKind::Directory)
            .map(|entry| entry.path.clone())
            .collect();
        if !folders.is_empty() && folders.is_subset(&self.expanded) {
            self.expanded.clear();
        } else {
            self.expanded.extend(folders);
        }
    }

    /// Whether every listed folder is open.
    #[must_use]
    pub fn all_expanded(&self) -> bool {
        let mut folders = self
            .listings
            .values()
            .flatten()
            .filter(|entry| entry.kind == ProjectEntryKind::Directory)
            .peekable();
        folders.peek().is_some() && folders.all(|entry| self.expanded.contains(&entry.path))
    }

    /// The rows on screen, depth first through the open folders.
    #[must_use]
    pub fn rows(&self) -> Vec<TreeRow> {
        let mut rows = Vec::new();
        self.push_rows("", 0, &mut rows);
        rows
    }

    fn push_rows(&self, directory: &str, depth: usize, rows: &mut Vec<TreeRow>) {
        let Some(children) = self.listings.get(directory) else {
            return;
        };
        for entry in children {
            let expanded = self.expanded.contains(&entry.path);
            rows.push(TreeRow {
                path: entry.path.clone(),
                name: name_of(&entry.path).to_owned(),
                kind: entry.kind,
                depth,
                expanded,
                ignored: entry.ignored,
            });
            if entry.kind == ProjectEntryKind::Directory && expanded {
                self.push_rows(&entry.path, depth + 1, rows);
            }
        }
    }

    /// The filter's tree (`buildTreeEntries`): the matches with every folder above them, all
    /// open.
    #[must_use]
    pub fn of_matches(matches: &[ProjectEntry]) -> Self {
        let mut entries: Vec<ProjectEntry> = Vec::new();
        let mut seen = BTreeSet::new();
        for entry in matches {
            let segments: Vec<&str> = entry.path.split('/').collect();
            for end in 1..segments.len() {
                let folder = segments[..end].join("/");
                if seen.insert(folder.clone()) {
                    entries.push(ProjectEntry {
                        path: folder,
                        kind: ProjectEntryKind::Directory,
                        ignored: false,
                    });
                }
            }
            if seen.insert(entry.path.clone()) {
                entries.push(entry.clone());
            }
        }
        let mut tree = Self::default();
        let mut folders: BTreeSet<String> = BTreeSet::from([String::new()]);
        for entry in &entries {
            if entry.kind == ProjectEntryKind::Directory {
                folders.insert(entry.path.clone());
            }
        }
        for folder in &folders {
            tree.set_listing(folder, &entries);
        }
        tree.expanded = folders
            .into_iter()
            .filter(|folder| !folder.is_empty())
            .collect();
        tree
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, kind: ProjectEntryKind) -> ProjectEntry {
        ProjectEntry {
            path: path.to_owned(),
            kind,
            ignored: false,
        }
    }

    #[test]
    fn the_tree_lists_folders_first_and_opens_them_in_place() {
        let mut tree = FileTree::default();
        tree.set_listing(
            "",
            &[
                entry("README.md", ProjectEntryKind::File),
                entry("src", ProjectEntryKind::Directory),
                entry("src/lib.rs", ProjectEntryKind::File),
                entry("Cargo.toml", ProjectEntryKind::File),
            ],
        );
        let names: Vec<String> = tree.rows().into_iter().map(|row| row.name).collect();
        assert_eq!(
            names,
            ["src", "Cargo.toml", "README.md"],
            "deeper entries drop"
        );
        assert!(
            tree.toggle("src"),
            "an unlisted folder asks for its listing"
        );
        tree.set_listing("src", &[entry("src/lib.rs", ProjectEntryKind::File)]);
        let rows = tree.rows();
        assert_eq!(rows[1].path, "src/lib.rs");
        assert_eq!(rows[1].depth, 1);
        assert!(tree.all_expanded());
        assert!(!tree.toggle("src"), "closing asks for nothing");
        assert_eq!(tree.rows().len(), 3);
        tree.toggle_all();
        assert!(tree.all_expanded());
        tree.toggle_all();
        assert!(tree.expanded.is_empty());
    }

    #[test]
    fn matches_show_under_every_folder_above_them() {
        let tree = FileTree::of_matches(&[entry("crates/ui/src/app.rs", ProjectEntryKind::File)]);
        let rows: Vec<(String, usize)> = tree
            .rows()
            .into_iter()
            .map(|row| (row.name, row.depth))
            .collect();
        assert_eq!(
            rows,
            [
                ("crates".to_owned(), 0),
                ("ui".to_owned(), 1),
                ("src".to_owned(), 2),
                ("app.rs".to_owned(), 3)
            ]
        );
    }

    #[test]
    fn reads_decode_and_a_binary_file_is_no_failure() {
        let file = decode_project_file(&json!({
            "relativePath": "src/lib.rs", "contents": "fn main() {}\n", "byteLength": 13,
            "truncated": false
        }))
        .expect("a file");
        assert_eq!(file.exists, None);
        let binary = ClientError::Failed {
            method: "projects.readFile".into(),
            error: json!({ "_tag": "ProjectReadFileError", "failure": "binary_file",
                           "message": "binary" }),
        };
        assert!(is_binary_failure(&binary));
        assert_eq!(
            list_entries_payload(" /w ", ""),
            json!({ "cwd": "/w", "directoryPath": "" })
        );
    }
}
