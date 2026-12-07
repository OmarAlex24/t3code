//! The `projects.*` workspace listing, search and file RPCs, plus the `filesystem.*` RPCs.

use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use t3_contracts::js::{js_length, js_trim};
use t3_rpc::server::{RpcFailure, RpcRouter};

use crate::fs_ops::{
    BrowseResult, EntryKind, FILESYSTEM_BROWSE_PATH_MAX_LENGTH, FILESYSTEM_METADATA_BATCH_LIMIT,
    FILESYSTEM_METADATA_PATH_MAX_LENGTH, FsOpsError, PROJECT_FILE_PATH_MAX_LENGTH,
    PROJECT_SEARCH_CONTENTS_MAX_LIMIT, PROJECT_SEARCH_CONTENTS_QUERY_MAX_LENGTH,
    PROJECT_SEARCH_ENTRIES_MAX_LIMIT, SearchContentsResult, home_directory, list_directory_entries,
    list_ignored_files, list_workspace_entries, metadata_for_path, normalize_workspace_root,
    read_file, search_contents, search_entries, write_file,
};
use crate::handlers::ServerContext;

/// Adds this module's methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, _ctx: &Arc<ServerContext>) -> RpcRouter {
    router
        .typed_unary("projects.listEntries", |_context, payload: ListEntriesPayload| async move {
            list_entries_rpc(payload).await
        })
        .typed_unary(
            "projects.searchEntries",
            |_context, payload: SearchEntriesPayload| async move {
                search_entries_rpc(payload).await
            },
        )
        .typed_unary(
            "projects.searchContents",
            |_context, payload: SearchContentsPayload| async move {
                search_contents_rpc(payload).await
            },
        )
        .typed_unary(
            "projects.listIgnoredFiles",
            |_context, payload: ListIgnoredFilesPayload| async move {
                list_ignored_files_rpc(payload).await
            },
        )
        .typed_unary(
            "projects.readFile",
            |_context, payload: ReadFilePayload| async move { read_file_rpc(payload).await },
        )
        .typed_unary(
            "projects.writeFile",
            |_context, payload: WriteFilePayload| async move { write_file_rpc(payload).await },
        )
        .typed_unary(
            "filesystem.browse",
            |_context, payload: BrowsePayload| async move { browse_rpc(payload).await },
        )
        .typed_unary(
            "filesystem.getMetadata",
            |_context, payload: MetadataPayload| async move { metadata_rpc(payload).await },
        )
}

/// The `projects.listEntries` payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListEntriesPayload {
    cwd: String,
    directory_path: Option<String>,
}

/// The `projects.searchEntries` payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchEntriesPayload {
    cwd: String,
    query: String,
    limit: u64,
    kind: Option<EntryKind>,
    image_only: Option<bool>,
}

/// The `projects.searchContents` payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchContentsPayload {
    cwd: String,
    query: String,
    limit: u64,
    case_sensitive: bool,
    whole_word: bool,
    use_regex: bool,
}

/// The `projects.listIgnoredFiles` payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListIgnoredFilesPayload {
    cwd: String,
    query: Option<String>,
}

/// The `projects.readFile` payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadFilePayload {
    cwd: String,
    relative_path: String,
    allow_missing: Option<bool>,
}

/// The `projects.writeFile` payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteFilePayload {
    cwd: String,
    relative_path: String,
    contents: String,
}

/// The `filesystem.browse` payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BrowsePayload {
    partial_path: String,
    cwd: Option<String>,
}

/// The `filesystem.getMetadata` payload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MetadataPayload {
    paths: Vec<String>,
}

/// A missing, blank or untrimmed `cwd`; the schema rejects it before any work happens.
fn trimmed_cwd(cwd: &str) -> Result<String, RpcFailure> {
    let trimmed = js_trim(cwd);
    if trimmed.is_empty() {
        return Err(invalid_bound("cwd must not be empty"));
    }
    Ok(trimmed.to_owned())
}

/// A schema bound the payload violated; the transport reports schema rejections as a defect.
fn invalid_bound(message: &str) -> RpcFailure {
    RpcFailure::Die(json!({ "message": message }))
}

/// `ProjectSearchEntriesError` for a listing failure in `cwd`.
fn search_entries_failure(
    cwd: &str,
    query_length: u64,
    limit: u64,
    failure: &FsOpsError,
) -> RpcFailure {
    let (failure_kind, normalized_cwd, detail) = entries_failure_context(cwd, failure);
    RpcFailure::Fail(json!({
        "_tag": "ProjectSearchEntriesError",
        "cwd": cwd,
        "queryLength": query_length,
        "limit": limit,
        "failure": failure_kind,
        "normalizedCwd": normalized_cwd,
        "detail": detail,
        "message": format!("Failed to search workspace entries in '{cwd}'."),
    }))
}

/// `ProjectSearchContentsError` for a search failure in `cwd`.
fn search_contents_failure(
    cwd: &str,
    query_length: u64,
    limit: u64,
    failure: &FsOpsError,
) -> RpcFailure {
    let (failure_kind, normalized_cwd, detail) = entries_failure_context(cwd, failure);
    RpcFailure::Fail(json!({
        "_tag": "ProjectSearchContentsError",
        "cwd": cwd,
        "queryLength": query_length,
        "limit": limit,
        "failure": failure_kind,
        "normalizedCwd": normalized_cwd,
        "detail": detail,
        "message": format!("Failed to search workspace contents in '{cwd}'."),
    }))
}

/// `ProjectListEntriesError` for a listing failure in `cwd`.
fn list_entries_failure(cwd: &str, failure: &FsOpsError) -> RpcFailure {
    let (failure_kind, normalized_cwd, detail) = entries_failure_context(cwd, failure);
    RpcFailure::Fail(json!({
        "_tag": "ProjectListEntriesError",
        "cwd": cwd,
        "failure": failure_kind,
        "normalizedCwd": normalized_cwd,
        "detail": detail,
        "message": format!("Failed to list workspace entries in '{cwd}'."),
    }))
}

/// Maps an `FsOpsError` onto the `ProjectEntriesFailure` literal, root and detail the client wants.
fn entries_failure_context(
    cwd: &str,
    failure: &FsOpsError,
) -> (&'static str, Option<String>, Option<String>) {
    let normalized_cwd = match failure {
        FsOpsError::WorkspaceRootNotExists { normalized }
        | FsOpsError::WorkspaceRootNotDirectory { normalized } => Some(normalized.clone()),
        _ => None,
    };
    match failure {
        FsOpsError::WorkspaceRootNotExists { .. } => {
            ("workspace_root_not_found", normalized_cwd, None)
        }
        FsOpsError::WorkspaceRootNotDirectory { .. } => {
            ("workspace_root_not_directory", normalized_cwd, None)
        }
        _ => (
            "directory_list_failed",
            Some(cwd.to_owned()),
            Some(failure.to_string()),
        ),
    }
}

/// `ProjectReadFileError` or `ProjectWriteFileError` for a workspace file refusal.
fn file_failure(
    tag: &str,
    verb: &str,
    cwd: &str,
    relative_path: &str,
    failure: &FsOpsError,
) -> RpcFailure {
    let (failure_kind, resolved_path, resolved_workspace_root, operation, operation_path) =
        match failure {
            FsOpsError::WorkspacePathOutsideRoot { .. } => (
                "workspace_path_outside_root",
                None::<String>,
                None::<String>,
                None::<String>,
                None::<String>,
            ),
            FsOpsError::PathOutsideRoot {
                resolved_path,
                resolved_workspace_root,
            } => (
                "resolved_path_outside_root",
                Some(resolved_path.clone()),
                Some(resolved_workspace_root.clone()),
                None::<String>,
                None::<String>,
            ),
            FsOpsError::PathNotFile { resolved_path } => (
                "path_not_file",
                Some(resolved_path.clone()),
                None,
                Some("stat".to_owned()),
                Some(resolved_path.clone()),
            ),
            FsOpsError::BinaryFile { resolved_path } => (
                "binary_file",
                Some(resolved_path.clone()),
                None,
                Some("read".to_owned()),
                Some(resolved_path.clone()),
            ),
            _ => (
                "operation_failed",
                None,
                None,
                Some("read".to_owned()),
                Some(resolved_failure_path(failure)),
            ),
        };
    RpcFailure::Fail(json!({
        "_tag": tag,
        "cwd": cwd,
        "relativePath": relative_path,
        "failure": failure_kind,
        "resolvedPath": resolved_path,
        "resolvedWorkspaceRoot": resolved_workspace_root,
        "operation": operation,
        "operationPath": operation_path,
        "message": format!("Failed to {verb} workspace file '{relative_path}' in '{cwd}'."),
    }))
}

/// The path an operation-level failure names.
fn resolved_failure_path(failure: &FsOpsError) -> String {
    failure.to_string()
}

/// `projects.listEntries`, whole workspace or one directory of it.
async fn list_entries_rpc(payload: ListEntriesPayload) -> Result<Value, RpcFailure> {
    let cwd = trimmed_cwd(&payload.cwd)?;
    let directory_path = payload
        .directory_path
        .as_deref()
        .map(|path| js_trim(path).to_owned());
    let home = home_directory();
    let root_cwd = cwd.clone();
    let root = tokio::task::spawn_blocking(move || normalize_workspace_root(&root_cwd, &home))
        .await
        .map_err(join_defect)?
        .map_err(|failure| list_entries_failure(&cwd, &failure))?;
    let listed = match directory_path {
        None => tokio::task::spawn_blocking(move || list_workspace_entries(&root))
            .await
            .map_err(join_defect)?,
        Some(directory_path) => {
            if js_length(&directory_path) > PROJECT_FILE_PATH_MAX_LENGTH {
                return Err(invalid_bound("directoryPath is too long"));
            }
            let target = crate::fs_ops::resolve_relative_path_within_root(&root, &directory_path)
                .map_err(|failure| list_entries_failure(&cwd, &failure))?;
            tokio::task::spawn_blocking(move || list_directory_entries(&root, &target))
                .await
                .map_err(join_defect)?
                .map_err(|failure| list_entries_failure(&cwd, &failure))?
        }
    };
    serde_json::to_value(listed).map_err(|_| join_defect("the listing could not be encoded"))
}

/// `projects.searchEntries`.
async fn search_entries_rpc(payload: SearchEntriesPayload) -> Result<Value, RpcFailure> {
    let cwd = trimmed_cwd(&payload.cwd)?;
    if js_length(&payload.query) > PROJECT_SEARCH_CONTENTS_QUERY_MAX_LENGTH {
        return Err(invalid_bound("query is too long"));
    }
    if payload.limit == 0 || payload.limit > PROJECT_SEARCH_ENTRIES_MAX_LIMIT {
        return Err(invalid_bound("limit is out of range"));
    }
    let home = home_directory();
    let root_cwd = cwd.clone();
    let root = tokio::task::spawn_blocking(move || normalize_workspace_root(&root_cwd, &home))
        .await
        .map_err(join_defect)?
        .map_err(|failure| {
            search_entries_failure(
                &cwd,
                js_length(&payload.query) as u64,
                payload.limit,
                &failure,
            )
        })?;
    let query = payload.query.clone();
    let limit = usize::try_from(payload.limit).unwrap_or(usize::MAX);
    let kind = payload.kind;
    let image_only = payload.image_only.unwrap_or(false);
    let result =
        tokio::task::spawn_blocking(move || search_entries(&root, &query, limit, kind, image_only))
            .await
            .map_err(join_defect)?;
    serde_json::to_value(result).map_err(|_| join_defect("the search result could not be encoded"))
}

/// `projects.searchContents`.
async fn search_contents_rpc(payload: SearchContentsPayload) -> Result<Value, RpcFailure> {
    let cwd = trimmed_cwd(&payload.cwd)?;
    let query_length = js_length(&payload.query);
    if query_length == 0 {
        return Err(invalid_bound("query must not be empty"));
    }
    if query_length > PROJECT_SEARCH_CONTENTS_QUERY_MAX_LENGTH {
        return Err(invalid_bound("query is too long"));
    }
    if payload.limit == 0 || payload.limit > PROJECT_SEARCH_CONTENTS_MAX_LIMIT {
        return Err(invalid_bound("limit is out of range"));
    }
    let home = home_directory();
    let root_cwd = cwd.clone();
    let root = tokio::task::spawn_blocking(move || normalize_workspace_root(&root_cwd, &home))
        .await
        .map_err(join_defect)?;
    let root = match root {
        Ok(root) => root,
        Err(failure) => {
            return Err(search_contents_failure(
                &cwd,
                u64::try_from(query_length).unwrap_or(u64::MAX),
                payload.limit,
                &failure,
            ));
        }
    };
    let query = payload.query;
    let limit = usize::try_from(payload.limit).unwrap_or(usize::MAX);
    let case_sensitive = payload.case_sensitive;
    let whole_word = payload.whole_word;
    let use_regex = payload.use_regex;
    let result: SearchContentsResult = tokio::task::spawn_blocking(move || {
        search_contents(&root, &query, limit, case_sensitive, whole_word, use_regex)
    })
    .await
    .map_err(join_defect)?;
    serde_json::to_value(result).map_err(|_| join_defect("the search result could not be encoded"))
}

/// `projects.listIgnoredFiles`.
async fn list_ignored_files_rpc(payload: ListIgnoredFilesPayload) -> Result<Value, RpcFailure> {
    let cwd = trimmed_cwd(&payload.cwd)?;
    let query = payload
        .query
        .map_or_else(String::new, |query| js_trim(&query).to_owned());
    if js_length(&query) > PROJECT_SEARCH_CONTENTS_QUERY_MAX_LENGTH {
        return Err(invalid_bound("query is too long"));
    }
    let home = home_directory();
    let root_cwd = cwd.clone();
    let root = tokio::task::spawn_blocking(move || normalize_workspace_root(&root_cwd, &home))
        .await
        .map_err(join_defect)?
        .map_err(|failure| list_entries_failure(&cwd, &failure))?;
    let result = tokio::task::spawn_blocking(move || list_ignored_files(&root, &query))
        .await
        .map_err(join_defect)?;
    serde_json::to_value(result).map_err(|_| join_defect("the listing could not be encoded"))
}

/// `projects.readFile`.
async fn read_file_rpc(payload: ReadFilePayload) -> Result<Value, RpcFailure> {
    let cwd = trimmed_cwd(&payload.cwd)?;
    let relative_path = js_trim(&payload.relative_path).to_owned();
    if relative_path.is_empty() {
        return Err(invalid_bound("relativePath must not be empty"));
    }
    if js_length(&payload.relative_path) > PROJECT_FILE_PATH_MAX_LENGTH {
        return Err(invalid_bound("relativePath is too long"));
    }
    let allow_missing = payload.allow_missing.unwrap_or(false);
    let home = home_directory();
    let root_cwd = cwd.clone();
    let root = tokio::task::spawn_blocking(move || normalize_workspace_root(&root_cwd, &home))
        .await
        .map_err(join_defect)?
        .map_err(|failure| {
            file_failure(
                "ProjectReadFileError",
                "read",
                &cwd,
                &relative_path,
                &failure,
            )
        })?;
    let read_path = relative_path.clone();
    let read = tokio::task::spawn_blocking(move || read_file(&root, &read_path, allow_missing))
        .await
        .map_err(join_defect)?;
    let read = match read {
        Ok(read) => read,
        Err(failure) => {
            return Err(file_failure(
                "ProjectReadFileError",
                "read",
                &cwd,
                &relative_path,
                &failure,
            ));
        }
    };
    Ok(match read {
        crate::fs_ops::ReadFileResult::Found {
            relative_path,
            contents,
            byte_length,
            truncated,
        } => json!({
            "relativePath": relative_path,
            "contents": contents,
            "byteLength": byte_length,
            "truncated": truncated,
            "exists": true,
        }),
        crate::fs_ops::ReadFileResult::Absent { relative_path } => json!({
            "relativePath": relative_path,
            "contents": "",
            "byteLength": 0,
            "truncated": false,
            "exists": false,
        }),
    })
}

/// `projects.writeFile`.
async fn write_file_rpc(payload: WriteFilePayload) -> Result<Value, RpcFailure> {
    let cwd = trimmed_cwd(&payload.cwd)?;
    let relative_path = js_trim(&payload.relative_path).to_owned();
    if relative_path.is_empty() {
        return Err(invalid_bound("relativePath must not be empty"));
    }
    if js_length(&payload.relative_path) > PROJECT_FILE_PATH_MAX_LENGTH {
        return Err(invalid_bound("relativePath is too long"));
    }
    let contents = payload.contents;
    let home = home_directory();
    let root_cwd = cwd.clone();
    let root = tokio::task::spawn_blocking(move || normalize_workspace_root(&root_cwd, &home))
        .await
        .map_err(join_defect)?
        .map_err(|failure| {
            file_failure(
                "ProjectWriteFileError",
                "write",
                &cwd,
                &relative_path,
                &failure,
            )
        })?;
    let written_path = relative_path.clone();
    let written = tokio::task::spawn_blocking(move || write_file(&root, &written_path, &contents))
        .await
        .map_err(join_defect)?;
    match written {
        Ok(relative_path) => Ok(json!({ "relativePath": relative_path })),
        Err(failure) => Err(file_failure(
            "ProjectWriteFileError",
            "write",
            &cwd,
            &relative_path,
            &failure,
        )),
    }
}

/// `filesystem.browse`.
async fn browse_rpc(payload: BrowsePayload) -> Result<Value, RpcFailure> {
    let partial_path = js_trim(&payload.partial_path).to_owned();
    if partial_path.is_empty() {
        return Err(invalid_bound("partialPath must not be empty"));
    }
    if js_length(&payload.partial_path) > FILESYSTEM_BROWSE_PATH_MAX_LENGTH {
        return Err(invalid_bound("partialPath is too long"));
    }
    let cwd = payload.cwd.as_deref().map(|cwd| js_trim(cwd).to_owned());
    if cwd
        .as_ref()
        .is_some_and(|cwd| js_length(cwd) > FILESYSTEM_BROWSE_PATH_MAX_LENGTH)
    {
        return Err(invalid_bound("cwd is too long"));
    }
    let home = home_directory();
    let platform = std::env::consts::OS.to_owned();
    let browse_path = partial_path.clone();
    let browse_cwd = cwd.clone();
    let result: Result<BrowseResult, FsOpsError> = tokio::task::spawn_blocking(move || {
        crate::fs_ops::browse(&browse_path, browse_cwd.as_deref(), &home, &platform)
    })
    .await
    .map_err(join_defect)?;
    let result = match result {
        Ok(result) => result,
        Err(failure) => {
            let (failure_kind, parent_path, path_missing) = match &failure {
                FsOpsError::WindowsPathUnsupported { .. } => {
                    ("windows_path_unsupported", None, None)
                }
                FsOpsError::CurrentProjectRequired { .. } => {
                    ("current_project_required", None, None)
                }
                FsOpsError::ReadDirectoryFailed {
                    parent_path,
                    path_missing,
                    ..
                } => (
                    "read_directory_failed",
                    Some(parent_path.clone()),
                    Some(*path_missing),
                ),
                _ => ("read_directory_failed", None, None),
            };
            let suffix = cwd
                .as_ref()
                .map_or_else(String::new, |cwd| format!(" from '{cwd}'"));
            return Err(RpcFailure::Fail(json!({
                "_tag": "FilesystemBrowseError",
                "partialPath": partial_path,
                "cwd": cwd,
                "failure": failure_kind,
                "parentPath": parent_path,
                "platform": std::env::consts::OS,
                "pathMissing": path_missing,
                "message": format!("Failed to browse filesystem path '{partial_path}'{suffix}."),
            })));
        }
    };
    serde_json::to_value(result).map_err(|_| join_defect("the listing could not be encoded"))
}

/// `filesystem.getMetadata`; a missing, unreadable or unsupported path answers `null`.
async fn metadata_rpc(payload: MetadataPayload) -> Result<Value, RpcFailure> {
    if payload.paths.is_empty() || payload.paths.len() > FILESYSTEM_METADATA_BATCH_LIMIT {
        return Err(invalid_bound("paths is out of range"));
    }
    for path in &payload.paths {
        if js_trim(path).is_empty() {
            return Err(invalid_bound("paths must not hold a blank entry"));
        }
        if js_length(path) > FILESYSTEM_METADATA_PATH_MAX_LENGTH {
            return Err(invalid_bound("a path is too long"));
        }
    }
    let home = home_directory();
    let paths: Vec<PathBuf> = payload.paths.iter().map(PathBuf::from).collect();
    let entries = tokio::task::spawn_blocking(move || {
        paths
            .iter()
            .map(|path| metadata_for_path(&path.to_string_lossy(), &home))
            .collect::<Vec<_>>()
    })
    .await
    .map_err(join_defect)?;
    // A refused or failed stat is indistinguishable from a missing path: the answer is `null`.
    let entries: Vec<Value> = entries
        .into_iter()
        .map(|entry| match entry {
            Ok(Some(metadata)) => serde_json::to_value(metadata).unwrap_or(Value::Null),
            _ => Value::Null,
        })
        .collect();
    Ok(json!({ "entries": entries }))
}

/// A blocking task that could not be polled at all; the request cannot be answered.
fn join_defect(error: impl std::fmt::Display) -> RpcFailure {
    RpcFailure::Die(json!({ "message": error.to_string() }))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support;

    /// A context whose workspace root is a fresh folder holding `files`.
    fn workspace(files: &[(&str, &str)]) -> (tempfile::TempDir, Arc<ServerContext>, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_support::test_context(dir.path());
        let root = dir.path().join("ws");
        std::fs::create_dir_all(root.join("src")).expect("mkdir");
        for (path, contents) in files {
            let target = root.join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).expect("mkdir");
            }
            std::fs::write(target, contents).expect("write");
        }
        (dir, ctx, root.display().to_string())
    }

    fn router_for(ctx: &Arc<ServerContext>) -> RpcRouter {
        crate::handlers::rpc_router(ctx)
    }

    #[tokio::test]
    async fn lists_workspace_entries_and_one_directory_of_them() {
        let (_dir, ctx, cwd) = workspace(&[
            ("README.md", "readme"),
            ("src/main.rs", "fn main() {}"),
            (".gitignore", "ignored.txt\n"),
            ("ignored.txt", "no"),
        ]);
        let router = router_for(&ctx);
        let value = test_support::call(&router, "projects.listEntries", json!({ "cwd": cwd }))
            .await
            .expect("listEntries");
        let paths: Vec<&str> = value["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["path"].as_str().expect("path"))
            .collect();
        assert_eq!(
            paths,
            vec![".gitignore", "README.md", "src", "src/main.rs"],
            "case listing {paths:?}"
        );
        assert_eq!(value["truncated"], json!(false), "case truncated");

        let value = test_support::call(
            &router,
            "projects.listEntries",
            json!({ "cwd": cwd, "directoryPath": "./src" }),
        )
        .await
        .expect("listEntries for one directory");
        let paths: Vec<&str> = value["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["path"].as_str().expect("path"))
            .collect();
        assert_eq!(paths, vec!["src/main.rs"], "case directory {paths:?}");
    }

    #[tokio::test]
    async fn searches_entries_and_reports_out_of_range_limits() {
        let (_dir, ctx, cwd) = workspace(&[("alpha.ts", "a"), ("beta.ts", "b")]);
        let router = router_for(&ctx);
        let value = test_support::call(
            &router,
            "projects.searchEntries",
            json!({ "cwd": cwd, "query": "alpha", "limit": 200 }),
        )
        .await
        .expect("searchEntries");
        assert_eq!(
            value["entries"][0]["path"],
            json!("alpha.ts"),
            "case search {value}"
        );
        for limit in [0_u64, 201] {
            let failure = test_support::call(
                &router,
                "projects.searchEntries",
                json!({ "cwd": cwd, "query": "alpha", "limit": limit }),
            )
            .await
            .expect_err("the limit is out of range");
            assert!(
                matches!(failure, RpcFailure::Die(_)),
                "case limit {limit} answered {failure:?}"
            );
        }
    }

    #[tokio::test]
    async fn searches_contents_with_utf16_ranges() {
        let (_dir, ctx, cwd) = workspace(&[("line.txt", "Hello world\nhello again\n")]);
        let router = router_for(&ctx);
        let payload = |case_sensitive: bool| {
            json!({
                "cwd": cwd,
                "query": "hello",
                "limit": 500,
                "caseSensitive": case_sensitive,
                "wholeWord": false,
                "useRegex": false,
            })
        };
        let value = test_support::call(&router, "projects.searchContents", payload(false))
            .await
            .expect("searchContents");
        assert_eq!(
            value["matches"].as_array().expect("matches").len(),
            2,
            "case insensitive {value}"
        );
        let value = test_support::call(&router, "projects.searchContents", payload(true))
            .await
            .expect("searchContents");
        assert_eq!(
            value["matches"].as_array().expect("matches").len(),
            1,
            "case sensitive {value}"
        );
        let failure = test_support::call(
            &router,
            "projects.searchContents",
            json!({
                "cwd": cwd,
                "query": "hello",
                "limit": 501,
                "caseSensitive": true,
                "wholeWord": false,
                "useRegex": false,
            }),
        )
        .await
        .expect_err("the limit is out of range");
        assert!(
            matches!(failure, RpcFailure::Die(_)),
            "case limit {failure:?}"
        );
    }

    #[tokio::test]
    async fn reads_and_writes_workspace_files_and_refuses_escapes() {
        let (_dir, ctx, cwd) = workspace(&[("nested/file.txt", "before")]);
        let router = router_for(&ctx);
        let value = test_support::call(
            &router,
            "projects.writeFile",
            json!({ "cwd": cwd, "relativePath": "./nested/new.txt", "contents": "after" }),
        )
        .await
        .expect("writeFile");
        assert_eq!(
            value["relativePath"],
            json!("nested/new.txt"),
            "case write {value}"
        );
        let value = test_support::call(
            &router,
            "projects.readFile",
            json!({ "cwd": cwd, "relativePath": "nested/file.txt" }),
        )
        .await
        .expect("readFile");
        assert_eq!(value["contents"], json!("before"), "case read {value}");
        assert_eq!(value["exists"], json!(true), "case exists {value}");

        let failure = test_support::call(
            &router,
            "projects.readFile",
            json!({ "cwd": cwd, "relativePath": "../outside.txt", "allowMissing": true }),
        )
        .await
        .expect_err("the path leaves the workspace");
        match failure {
            RpcFailure::Fail(value) => assert_eq!(
                value["failure"],
                json!("workspace_path_outside_root"),
                "case escape {value}"
            ),
            RpcFailure::Die(value) => panic!("case escape answered a defect {value}"),
        }
    }

    #[tokio::test]
    async fn lists_ignored_files_only_inside_a_repository() {
        let (_dir, ctx, cwd) = workspace(&[("kept.txt", "kept")]);
        std::fs::write(format!("{cwd}/.gitignore"), "ignored.txt\n").expect("gitignore");
        std::fs::write(format!("{cwd}/ignored.txt"), "ignored").expect("ignored");
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&cwd)
            .status()
            .expect("git init");
        assert!(status.success(), "case git init");
        let router = router_for(&ctx);
        let value = test_support::call(
            &router,
            "projects.listIgnoredFiles",
            json!({ "cwd": cwd, "query": "" }),
        )
        .await
        .expect("listIgnoredFiles");
        let files: Vec<&str> = value["files"]
            .as_array()
            .expect("files")
            .iter()
            .map(|file| file["path"].as_str().expect("path"))
            .collect();
        assert_eq!(files, vec!["ignored.txt"], "case ignored {files:?}");
    }

    #[tokio::test]
    async fn browses_with_and_without_a_trailing_separator() {
        let (_dir, ctx, cwd) = workspace(&[("alpha.txt", "a"), ("beta", "")]);
        let router = router_for(&ctx);
        let value = test_support::call(
            &router,
            "filesystem.browse",
            json!({ "partialPath": format!("{cwd}/al"), "cwd": cwd }),
        )
        .await
        .expect("browse");
        assert_eq!(
            value["parentPath"],
            json!(cwd),
            "case browse parent {value}"
        );
        assert_eq!(
            value["entries"][0]["name"],
            json!("alpha.txt"),
            "case browse {value}"
        );
        let value = test_support::call(
            &router,
            "filesystem.browse",
            json!({ "partialPath": format!("{cwd}/"), "cwd": cwd }),
        )
        .await
        .expect("browse a folder");
        let names: Vec<&str> = value["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|entry| entry["name"].as_str().expect("name"))
            .collect();
        assert!(
            names.contains(&"alpha.txt") && names.contains(&"beta"),
            "case folder {names:?}"
        );
    }

    #[tokio::test]
    async fn reports_metadata_and_nulls_for_missing_paths() {
        let (_dir, ctx, cwd) = workspace(&[("file.txt", "12345")]);
        let router = router_for(&ctx);
        let value = test_support::call(
            &router,
            "filesystem.getMetadata",
            json!({ "paths": [format!("{cwd}/file.txt"), format!("{cwd}/nope.txt")] }),
        )
        .await
        .expect("getMetadata");
        let entries = value["entries"].as_array().expect("entries");
        assert_eq!(entries[0]["kind"], json!("file"), "case kind {entries:?}");
        assert_eq!(
            entries[0]["byteLength"],
            json!(5),
            "case byte length {entries:?}"
        );
        assert!(
            entries[1].is_null(),
            "case missing path answered {}",
            entries[1]
        );
    }
}
