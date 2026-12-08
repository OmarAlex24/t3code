//! Wave 4A `projects.ensureScratch`/`createNew`/`createFromThread`, `assets.persistChatAttachments`
//! and the `/api/projects` HTTP routes: TS `ws.ts` 3285-3316 and 3528-3532,
//! `ManagedProjectFolders.ts`, `ThreadWorkspaceService.ts` `promote`, `attachmentStore.ts`,
//! `imageMime.ts` and `project/http.ts`.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use t3_contracts::TrimmedNonEmptyString;
use t3_contracts::auth::AuthEnvironmentScope;
use t3_contracts::js::{js_length, js_trim};
use t3_rpc::server::{RpcFailure, RpcRouter};
use t3_sqlite::queries::projects::ProjectRow;

use crate::handlers::ProjectMutationPayload;
use crate::handlers::ServerContext;

/// `projects.ensureScratch`.
const PROJECTS_ENSURE_SCRATCH: &str = "projects.ensureScratch";
/// `projects.createNew`.
const PROJECTS_CREATE_NEW: &str = "projects.createNew";
/// `projects.createFromThread`.
const PROJECTS_CREATE_FROM_THREAD: &str = "projects.createFromThread";
/// `assets.persistChatAttachments`.
const ASSETS_PERSIST_CHAT_ATTACHMENTS: &str = "assets.persistChatAttachments";

/// The `ProjectCreateNewInput.name` maximum, in UTF-16 code units.
const PROJECT_NAME_MAX_CHARS: usize = 200;
/// TS `MAX_NAMED_FOLDER_ATTEMPTS`.
const MAX_NAMED_FOLDER_ATTEMPTS: usize = 100;
/// TS `PROVIDER_SEND_TURN_MAX_IMAGE_BYTES`.
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// TS `PROVIDER_SEND_TURN_SUPPORTED_IMAGE_MIME_TYPES`.
const SUPPORTED_IMAGE_MIME_TYPES: [&str; 4] =
    ["image/gif", "image/jpeg", "image/png", "image/webp"];
/// TS `WINDOWS_RESERVED_NAME`.
const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// The typed failures this module's RPCs answer with.
#[derive(Debug, thiserror::Error)]
pub enum ProjectsExtraError {
    /// A `projects.*` command the orchestrator refuses: TS wraps every cause in
    /// `OrchestrationDispatchCommandError`.
    #[error("{message}")]
    Dispatch {
        /// The user-facing message.
        message: String,
    },
    /// A chat attachment the server refuses to persist.
    #[error("{message}")]
    Persist {
        /// The user-facing message.
        message: String,
    },
}

impl From<ProjectsExtraError> for RpcFailure {
    fn from(error: ProjectsExtraError) -> Self {
        match error {
            ProjectsExtraError::Dispatch { message } => Self::Fail(json!({
                "_tag": "OrchestrationDispatchCommandError",
                "message": message,
            })),
            ProjectsExtraError::Persist { message } => Self::Fail(json!({
                "_tag": "PersistChatAttachmentsError",
                "message": message,
            })),
        }
    }
}

/// Registers this module's RPCs.
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let scratch_ctx = Arc::clone(ctx);
    let create_ctx = Arc::clone(ctx);
    let from_thread_ctx = Arc::clone(ctx);
    let persist_ctx = Arc::clone(ctx);
    router
        .typed_unary(
            PROJECTS_ENSURE_SCRATCH,
            move |_context, _payload: Map<String, Value>| {
                let ctx = Arc::clone(&scratch_ctx);
                async move { ensure_scratch(&ctx).await }
            },
        )
        .typed_unary(
            PROJECTS_CREATE_NEW,
            move |_context, payload: CreateNewPayload| {
                let ctx = Arc::clone(&create_ctx);
                async move { create_new(&ctx, &payload).await }
            },
        )
        .typed_unary(
            PROJECTS_CREATE_FROM_THREAD,
            move |_context, payload: CreateFromThreadPayload| {
                let ctx = Arc::clone(&from_thread_ctx);
                async move { create_from_thread(&ctx, &payload).await }
            },
        )
        .typed_unary(
            ASSETS_PERSIST_CHAT_ATTACHMENTS,
            move |_context, payload: PersistChatAttachmentsPayload| {
                let ctx = Arc::clone(&persist_ctx);
                async move { persist_chat_attachments(&ctx, &payload).await }
            },
        )
}

/// This module's authenticated HTTP routes.
pub fn routes(ctx: Arc<ServerContext>, rpc: t3_rpc::ws::RpcState) -> axum::Router {
    let state = ProjectsRouteState { ctx, rpc };
    axum::Router::new()
        .route("/api/projects", get(project_snapshot))
        .route("/api/projects/mutate", post(project_mutate))
        .with_state(state)
}

// ── Paths ────────────────────────────────────────────────────────────

/// TS `config.baseDir` is the T3 home, the parent of the `userdata` state directory.
fn managed_home(ctx: &ServerContext) -> PathBuf {
    ctx.paths
        .state_dir
        .parent()
        .map_or_else(|| ctx.paths.state_dir.clone(), Path::to_path_buf)
}

/// TS `scratchFolderRoot`: `<baseDir>/scratch`.
fn scratch_root(ctx: &ServerContext) -> PathBuf {
    managed_home(ctx).join("scratch")
}

/// TS `namedProjectsRoot`: `<baseDir>/projects`.
fn named_projects_root(ctx: &ServerContext) -> PathBuf {
    managed_home(ctx).join("projects")
}

/// The scratch folder, created like TS `makeScratchFolder` and canonicalized so a symlinked
/// home cannot move it outside the managed root.
fn ensure_scratch_folder(ctx: &ServerContext) -> Result<PathBuf, ProjectsExtraError> {
    let home = managed_home(ctx);
    let root = scratch_root(ctx);
    std::fs::create_dir_all(&root).map_err(|cause| ProjectsExtraError::Dispatch {
        message: format!("Could not create the scratch folder: {cause}"),
    })?;
    let canonical = std::fs::canonicalize(&root).map_err(|cause| ProjectsExtraError::Dispatch {
        message: format!("Could not resolve the scratch folder: {cause}"),
    })?;
    let home_canonical =
        std::fs::canonicalize(&home).map_err(|cause| ProjectsExtraError::Dispatch {
            message: format!("Could not resolve the managed home: {cause}"),
        })?;
    if !canonical.starts_with(home_canonical) {
        return Err(ProjectsExtraError::Dispatch {
            message: "The scratch folder escaped the managed home.".to_owned(),
        });
    }
    Ok(canonical)
}

/// TS `realPath` with its `orElseSucceed` fallback: the canonical path when it resolves, else
/// the input.
fn real_path_or_self(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

// ── Projects RPCs ────────────────────────────────────────────────────

/// The message of an `RpcFailure`, for wrapping a lower failure in a dispatch error.
fn failure_message(failure: &RpcFailure) -> String {
    let cause = match failure {
        RpcFailure::Fail(value) | RpcFailure::Die(value) => value,
    };
    cause
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("The project command failed.")
        .to_owned()
}

/// The id of the active project that already owns `workspace_root`, if one does.
async fn active_project_id(
    ctx: &ServerContext,
    workspace_root: &str,
) -> Result<Option<String>, SqliteOrDispatch> {
    let root = workspace_root.to_owned();
    let row = ctx
        .pool
        .read(move |conn| t3_sqlite::queries::projects::query_active_project(conn, &root))
        .await
        .map_err(SqliteOrDispatch)?;
    Ok(row
        .as_ref()
        .and_then(|row| row.get("projectId"))
        .and_then(Value::as_str)
        .map(str::to_owned))
}

/// A database read failure, wrapped into the module's dispatch error by the caller.
struct SqliteOrDispatch(t3_sqlite::error::SqliteError);

impl From<SqliteOrDispatch> for ProjectsExtraError {
    fn from(error: SqliteOrDispatch) -> Self {
        Self::Dispatch {
            message: error.0.to_string(),
        }
    }
}

/// Registers `mutation` through `projects.mutate`, answering the project it committed.
async fn register_project(
    ctx: &ServerContext,
    mutation: ProjectMutationPayload,
) -> Result<(), RpcFailure> {
    crate::handlers::mutate_project(ctx, &mutation)
        .await
        .map(|_| ())
}

/// A `project.create` payload, deserialized from the JSON TS `ProjectService.bootstrap` sends.
fn create_payload(
    command_prefix: &str,
    project_id: &str,
    title: &str,
    workspace_root: &str,
) -> Result<ProjectMutationPayload, ProjectsExtraError> {
    let payload = json!({
        "type": "project.create",
        "commandId": format!("{command_prefix}:{project_id}"),
        "projectId": project_id,
        "title": title,
        "workspaceRoot": workspace_root,
        "createWorkspaceRootIfMissing": false,
    });
    serde_json::from_value(payload).map_err(|cause| ProjectsExtraError::Dispatch {
        message: format!("The project create payload is invalid: {cause}"),
    })
}

/// `projects.ensureScratch`: the "No project" project of the scratch folder, created once and
/// reused after. TS also sets a default icon at create; this reducer has no project-icon field,
/// so the icon stays unset.
async fn ensure_scratch(ctx: &Arc<ServerContext>) -> Result<Value, ProjectsExtraError> {
    let root = ensure_scratch_folder(ctx)?;
    let root_text = root.to_string_lossy().to_string();
    if let Some(project_id) = active_project_id(ctx, &root_text)
        .await
        .map_err(ProjectsExtraError::from)?
    {
        return Ok(json!({ "projectId": project_id }));
    }
    let project_id = new_uuid().map_err(|cause| ProjectsExtraError::Dispatch {
        message: format!("Could not allocate a project id: {cause}"),
    })?;
    let mutation = create_payload("scratch-project", &project_id, "No project", &root_text)?;
    match register_project(ctx, mutation).await {
        Ok(()) => Ok(json!({ "projectId": project_id })),
        // A racing create returns the winner, like TS `ProjectConflictError`.
        Err(failure) => {
            let winner = active_project_id(ctx, &root_text)
                .await
                .map_err(ProjectsExtraError::from)?;
            match winner {
                Some(project_id) => Ok(json!({ "projectId": project_id })),
                None => Err(ProjectsExtraError::Dispatch {
                    message: failure_message(&failure),
                }),
            }
        }
    }
}

/// `ProjectCreateNewInput`.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateNewPayload {
    /// The project's display name.
    name: String,
}

/// Latin-1 Supplement and Latin Extended-A letters with their single-letter fold, position by
/// position: what TS `foldLatinDiacritics` (its `LATIN_FOLDS` table, then NFKD minus combining
/// marks) answers for them.
const LATIN_FOLD_FROM: &str = "ÀÁÂÃÄÅÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖØÙÚÛÜÝàáâãäåçèéêëìíîïðñòóôõöøùúûüýÿ\
    ĀāĂăĄąĆćĈĉĊċČčĎďĐđĒēĔĕĖėĘęĚěĜĝĞğĠġĢģĤĥĦħĨĩĪīĬĭĮįİıĴĵĶķĸĹĺĻļĽľĿŀŁłŃńŅņŇňŉŊŋŌōŎŏŐőŔŕŖŗŘř\
    ŚśŜŝŞşŠšŢţŤťŦŧŨũŪūŬŭŮůŰűŲųŴŵŶŷŸŹźŻżŽžſ";
/// The fold of each `LATIN_FOLD_FROM` letter.
const LATIN_FOLD_TO: &str = "AAAAAACEEEEIIIIDNOOOOOOUUUUYaaaaaaceeeeiiiidnoooooouuuuyy\
    AaAaAaCcCcCcCcDdDdEeEeEeEeEeGgGgGgGgHhHhIiIiIiIiIiJjKkqLlLlLlLlLlNnNnNnnNnOoOoOoRrRrRr\
    SsSsSsSsTtTtTtUuUuUuUuUuUuWwYyYZzZzZzs";

/// TS `foldLatinDiacritics` for the Latin letters a project name commonly carries.
fn fold_latin_diacritics(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            // Combining marks a decomposed name carries, which NFKD then strips.
            '\u{0300}'..='\u{036f}' => {}
            'Æ' => folded.push_str("AE"),
            'æ' => folded.push_str("ae"),
            'Œ' => folded.push_str("OE"),
            'œ' => folded.push_str("oe"),
            'Þ' => folded.push_str("TH"),
            'þ' => folded.push_str("th"),
            'Ĳ' => folded.push_str("IJ"),
            'ĳ' => folded.push_str("ij"),
            'ß' => folded.push_str("ss"),
            'ẞ' => folded.push_str("SS"),
            _ => folded.push(
                LATIN_FOLD_FROM
                    .chars()
                    .position(|from| from == ch)
                    .and_then(|index| LATIN_FOLD_TO.chars().nth(index))
                    .unwrap_or(ch),
            ),
        }
    }
    folded
}

/// TS `newProjectFolderName`: the slug of a project name.
fn new_project_folder_name(name: &str) -> String {
    let lowered = fold_latin_diacritics(name).to_lowercase();
    // `replace(/[^a-z0-9]+/g, "-")`: one dash per run of other characters.
    let mut slug = String::with_capacity(lowered.len());
    for ch in lowered.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_start_matches('-');
    let slug = slice_utf16(slug, 64);
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        return "project".to_owned();
    }
    if WINDOWS_RESERVED_NAMES.contains(&slug) {
        format!("{slug}-project")
    } else {
        slug.to_owned()
    }
}

/// The first `limit` UTF-16 code units of `value`, like `String.prototype.slice`.
fn slice_utf16(value: &str, limit: usize) -> &str {
    let mut units = 0;
    for (index, ch) in value.char_indices() {
        let length = ch.len_utf16();
        if units + length > limit {
            return &value[..index];
        }
        units += length;
    }
    value
}

/// Validates a `projects.createNew` name: non-empty after trimming, no NUL bytes, no `..`
/// components, and the slug stays a single safe folder name.
fn validate_project_name(name: &str) -> Result<String, ProjectsExtraError> {
    let invalid = |message: String| Err(ProjectsExtraError::Dispatch { message });
    let trimmed = js_trim(name);
    if trimmed.is_empty() {
        return invalid("The project name is empty.".to_owned());
    }
    if js_length(trimmed) > PROJECT_NAME_MAX_CHARS {
        return invalid("The project name is too long.".to_owned());
    }
    if name.contains('\0') {
        return invalid("The project name contains a NUL byte.".to_owned());
    }
    if Path::new(name)
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return invalid("The project name contains a '..' component.".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// Claims a free folder under the named-projects root, like TS `claimFreeFolder`: the first
/// attempt takes the slug, later ones take `slug-<attempt>`.
fn claim_named_folder(
    projects_root: &Path,
    folder_name: &str,
) -> Result<PathBuf, ProjectsExtraError> {
    for attempt in 1..=MAX_NAMED_FOLDER_ATTEMPTS {
        let name = if attempt == 1 {
            folder_name.to_owned()
        } else {
            format!("{folder_name}-{attempt}")
        };
        let folder = projects_root.join(name);
        match std::fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(cause) => {
                if cause.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(ProjectsExtraError::Dispatch {
                        message: format!("Could not create the project folder: {cause}"),
                    });
                }
            }
        }
    }
    Err(ProjectsExtraError::Dispatch {
        message: format!("Every folder name for \"{folder_name}\" is taken."),
    })
}

/// `projects.createNew`: a named project under `<baseDir>/projects`. TS also scaffolds a git
/// repository and reports a `commitError`; this port registers the project without scaffolding,
/// so `commitError` stays absent.
async fn create_new(
    ctx: &Arc<ServerContext>,
    payload: &CreateNewPayload,
) -> Result<Value, ProjectsExtraError> {
    let title = validate_project_name(&payload.name)?;
    let projects_root = named_projects_root(ctx);
    std::fs::create_dir_all(&projects_root).map_err(|cause| ProjectsExtraError::Dispatch {
        message: format!("Could not create the projects root: {cause}"),
    })?;
    let root_canonical =
        std::fs::canonicalize(&projects_root).map_err(|cause| ProjectsExtraError::Dispatch {
            message: format!("Could not resolve the projects root: {cause}"),
        })?;
    let home_canonical =
        std::fs::canonicalize(managed_home(ctx)).map_err(|cause| ProjectsExtraError::Dispatch {
            message: format!("Could not resolve the managed home: {cause}"),
        })?;
    // A symlinked `<t3Home>/projects` must not move new folders outside the managed home.
    if !root_canonical.starts_with(&home_canonical) {
        return Err(ProjectsExtraError::Dispatch {
            message: "The projects root escaped the managed home.".to_owned(),
        });
    }
    let folder_name = new_project_folder_name(&title);
    let folder = claim_named_folder(&projects_root, &folder_name)?;
    let folder_canonical =
        std::fs::canonicalize(&folder).map_err(|cause| ProjectsExtraError::Dispatch {
            message: format!("Could not resolve the project folder: {cause}"),
        })?;
    if !folder_canonical.starts_with(root_canonical) {
        return Err(ProjectsExtraError::Dispatch {
            message: "The project folder escaped the projects root.".to_owned(),
        });
    }
    let project_id = new_uuid().map_err(|cause| ProjectsExtraError::Dispatch {
        message: format!("Could not allocate a project id: {cause}"),
    })?;
    let workspace_root = folder.to_string_lossy().to_string();
    let mutation = create_payload("named-project", &project_id, &title, &workspace_root)?;
    register_project(ctx, mutation)
        .await
        .map_err(|failure| ProjectsExtraError::Dispatch {
            message: failure_message(&failure),
        })?;
    Ok(json!({
        "projectId": project_id,
        "workspaceRoot": workspace_root,
    }))
}

/// `ProjectCreateFromThreadInput`.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateFromThreadPayload {
    /// The thread to promote.
    thread_id: String,
}

/// The refusal TS `ThreadWorkspaceService.promote` gives a thread that cannot become a project.
const PROMOTE_REFUSAL: &str = "Only a No project thread with its own folder can become a project.";

/// `projects.createFromThread`: TS `ThreadWorkspaceService.promote`. This lane registers (or
/// reuses) the project for the thread's folder; TS also adopts the folder's scratch threads and
/// scheduled tasks into it, which this port's reducer does not command yet.
async fn create_from_thread(
    ctx: &Arc<ServerContext>,
    payload: &CreateFromThreadPayload,
) -> Result<Value, ProjectsExtraError> {
    let projection = crate::handlers::load_projection(ctx, &payload.thread_id)
        .await
        .map_err(|failure| ProjectsExtraError::Dispatch {
            message: failure_message(&failure),
        })?;
    let thread = projection
        .get("thread")
        .and_then(Value::as_object)
        .ok_or_else(|| ProjectsExtraError::Dispatch {
            message: "Could not read the thread.".to_owned(),
        })?;
    let title = thread
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("No project");
    let project_id = thread
        .get("projectId")
        .and_then(Value::as_str)
        .ok_or_else(|| ProjectsExtraError::Dispatch {
            message: "Could not read the thread's project.".to_owned(),
        })?
        .to_owned();
    let project_row = read_project_row(ctx, project_id.clone())
        .await
        .map_err(ProjectsExtraError::from)?;
    let folder = match thread.get("worktreePath").and_then(Value::as_str) {
        Some(worktree) => Some(PathBuf::from(worktree)),
        None => project_row
            .as_ref()
            .and_then(|row| row.get("workspaceRoot"))
            .and_then(Value::as_str)
            .map(PathBuf::from),
    };
    let folder = folder.ok_or_else(|| ProjectsExtraError::Dispatch {
        message: PROMOTE_REFUSAL.to_owned(),
    })?;
    let project_root = project_row
        .as_ref()
        .and_then(|row| row.get("workspaceRoot"))
        .and_then(Value::as_str)
        .ok_or_else(|| ProjectsExtraError::Dispatch {
            message: "Could not read the thread's project.".to_owned(),
        })?;
    let scratch_root = scratch_root(ctx);
    let is_scratch = real_path_or_self(Path::new(project_root)) == real_path_or_self(&scratch_root);
    let already_promoted = Path::new(project_root) == folder && !is_scratch;
    let folder_parent = folder
        .parent()
        .ok_or_else(|| ProjectsExtraError::Dispatch {
            message: PROMOTE_REFUSAL.to_owned(),
        })?;
    if !(is_scratch || already_promoted)
        || real_path_or_self(folder_parent) != real_path_or_self(&scratch_root)
    {
        return Err(ProjectsExtraError::Dispatch {
            message: PROMOTE_REFUSAL.to_owned(),
        });
    }
    // The folder itself, not only its parent, must resolve inside the scratch root: a symlinked
    // scratch folder would otherwise register a project anywhere on disk.
    let inside_scratch = std::fs::canonicalize(&scratch_root)
        .ok()
        .zip(std::fs::canonicalize(&folder).ok())
        .is_some_and(|(root, real)| real != root && real.starts_with(&root));
    if !inside_scratch {
        return Err(ProjectsExtraError::Dispatch {
            message: PROMOTE_REFUSAL.to_owned(),
        });
    }
    promote_folder(ctx, title, &folder).await
}

/// One `projection_projects` row under its column keys, or `None` when the id is unknown.
async fn read_project_row(
    ctx: &ServerContext,
    project_id: String,
) -> Result<Option<Map<String, Value>>, SqliteOrDispatch> {
    ctx.pool
        .read(move |conn| t3_sqlite::queries::projects::read_project_row(conn, &project_id))
        .await
        .map_err(SqliteOrDispatch)
}

/// Registers (or reuses) the project that owns `folder`, TS `createProject`.
async fn promote_folder(
    ctx: &Arc<ServerContext>,
    title: &str,
    folder: &Path,
) -> Result<Value, ProjectsExtraError> {
    let workspace_root = folder.to_string_lossy().to_string();
    if let Some(project_id) = active_project_id(ctx, &workspace_root)
        .await
        .map_err(ProjectsExtraError::from)?
    {
        return Ok(json!({ "projectId": project_id }));
    }
    let project_id = new_uuid().map_err(|cause| ProjectsExtraError::Dispatch {
        message: format!("Could not create the project: {cause}"),
    })?;
    let mutation = create_payload(
        "scratch-promotion-project",
        &project_id,
        title,
        &workspace_root,
    )?;
    match register_project(ctx, mutation).await {
        Ok(()) => Ok(json!({ "projectId": project_id })),
        Err(failure) => {
            let winner = active_project_id(ctx, &workspace_root)
                .await
                .map_err(ProjectsExtraError::from)?;
            match winner {
                Some(project_id) => Ok(json!({ "projectId": project_id })),
                None => Err(ProjectsExtraError::Dispatch {
                    message: failure_message(&failure),
                }),
            }
        }
    }
}

// ── assets.persistChatAttachments ────────────────────────────────────

/// `PersistChatAttachmentsInput`.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistChatAttachmentsPayload {
    /// The thread the attachments belong to.
    thread_id: String,
    /// The message the attachments belong to.
    message_id: String,
    /// The uploaded images.
    attachments: Vec<UploadImageAttachment>,
}

/// `UploadChatImageAttachment`.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UploadImageAttachment {
    /// Always `"image"`.
    #[serde(rename = "type")]
    kind: String,
    /// The client's file name.
    name: String,
    /// The client's MIME type.
    mime_type: String,
    /// The client's byte count.
    size_bytes: u64,
    /// The `data:` URL carrying the bytes.
    data_url: String,
}

/// TS `parseBase64DataUrl`: the MIME type and base64 payload of a `data:` URL, with the exact
/// character rules the TS scanner uses.
fn parse_base64_data_url(data_url: &str) -> Option<(String, String)> {
    let trimmed = js_trim(data_url);
    if !trimmed
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
    {
        return None;
    }
    let comma = trimmed.find(',')?;
    let header = &trimmed[5..comma];
    let parts: Vec<&str> = header
        .split(';')
        .map(js_trim)
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() < 2 {
        return None;
    }
    if parts[parts.len() - 1] != "base64" {
        return None;
    }
    let mime_type = parts[0].to_ascii_lowercase();
    if mime_type.is_empty() {
        return None;
    }
    let payload = &trimmed[comma + 1..];
    let mut runs: Vec<String> = Vec::new();
    let mut run = String::new();
    for ch in payload.chars() {
        if is_base64_char(ch) {
            run.push(ch);
        } else if is_base64_whitespace(ch) {
            if !run.is_empty() {
                runs.push(std::mem::take(&mut run));
            }
        } else {
            return None;
        }
    }
    if !run.is_empty() {
        runs.push(run);
    }
    let base64: String = runs.concat();
    if base64.is_empty() || !base64.len().is_multiple_of(4) {
        return None;
    }
    if let Some(padding) = base64.find('=')
        && (base64.len() - padding > 2 || !base64[padding..].chars().all(|ch| ch == '='))
    {
        return None;
    }
    Some((mime_type, base64))
}

/// TS `isBase64Char`.
fn is_base64_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '+' || ch == '/' || ch == '='
}

/// TS `isBase64Whitespace`.
fn is_base64_whitespace(ch: char) -> bool {
    matches!(ch, '\t' | '\n' | '\u{000c}' | '\r' | ' ')
}

/// TS `toSafeThreadAttachmentSegment`.
fn to_safe_thread_segment(thread_id: &str) -> Option<String> {
    let replaced: String = js_trim(thread_id)
        .to_lowercase()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let mut collapsed = String::with_capacity(replaced.len());
    let mut previous_dash = false;
    for ch in replaced.chars() {
        if ch == '-' {
            if !previous_dash {
                collapsed.push(ch);
            }
            previous_dash = true;
        } else {
            collapsed.push(ch);
            previous_dash = false;
        }
    }
    let trimmed = collapsed.trim_matches(['-', '_']);
    let segment = slice_utf16(trimmed, 80);
    let segment = segment.trim_end_matches(['-', '_']);
    if segment.is_empty() {
        return None;
    }
    Some(if segment == "pending" {
        "_pending".to_owned()
    } else {
        segment.to_owned()
    })
}

/// TS `createDeterministicAttachmentId`: the thread segment plus a UUID derived from the stable
/// key, so retries keep ids and changed bytes get new ones.
fn deterministic_attachment_id(thread_id: &str, stable_key: &str) -> Option<String> {
    let segment = to_safe_thread_segment(thread_id)?;
    let hashed = serde_json::to_string(&[thread_id, stable_key]).ok()?;
    let digest = Sha256::digest(hashed.as_bytes());
    let hex = hex::encode(digest);
    let hash = &hex[..32];
    let uuid = format!(
        "{}-{}-{}-{}-{}",
        &hash[..8],
        &hash[8..12],
        &hash[12..16],
        &hash[16..20],
        &hash[20..]
    );
    Some(format!("{segment}-{uuid}"))
}

/// TS `inferImageExtension` for the supported image types.
fn image_extension(mime_type: &str) -> &'static str {
    match mime_type {
        "image/gif" => ".gif",
        "image/jpeg" => ".jpg",
        "image/png" => ".png",
        "image/webp" => ".webp",
        _ => ".bin",
    }
}

/// A fresh UUID, for temp-file names only (TS uses `NodeCrypto.randomUUID`).
fn new_uuid() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| std::io::Error::other(error.to_string()))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// `assets.persistChatAttachments`: TS `ws.ts` `persistChatAttachments`.
async fn persist_chat_attachments(
    ctx: &Arc<ServerContext>,
    payload: &PersistChatAttachmentsPayload,
) -> Result<Value, ProjectsExtraError> {
    let invalid_payload = |name: &str| ProjectsExtraError::Persist {
        message: format!("Attachment {name} has an invalid image payload."),
    };
    validate_persist_input(payload)?;
    let mut files: Vec<(String, String, Vec<u8>)> = Vec::new();
    let mut attachments: Vec<Value> = Vec::new();
    for (index, attachment) in payload.attachments.iter().enumerate() {
        if attachment.kind != "image" {
            return Err(invalid_payload(&attachment.name));
        }
        let mime_type = attachment.mime_type.to_ascii_lowercase();
        if !SUPPORTED_IMAGE_MIME_TYPES.contains(&mime_type.as_str()) {
            return Err(invalid_payload(&attachment.name));
        }
        if attachment.size_bytes > MAX_IMAGE_BYTES {
            return Err(ProjectsExtraError::Persist {
                message: format!(
                    "Attachment {} exceeds the maximum image size.",
                    attachment.name
                ),
            });
        }
        let parsed = parse_base64_data_url(&attachment.data_url)
            .ok_or_else(|| invalid_payload(&attachment.name))?;
        if parsed.0 != mime_type {
            return Err(invalid_payload(&attachment.name));
        }
        let bytes =
            STANDARD
                .decode(parsed.1.as_bytes())
                .map_err(|_| ProjectsExtraError::Persist {
                    message: format!("Attachment {} is not valid base64.", attachment.name),
                })?;
        if u64::try_from(bytes.len()).map_err(|_| ProjectsExtraError::Persist {
            message: format!("Attachment {} is not valid base64.", attachment.name),
        })? != attachment.size_bytes
        {
            return Err(ProjectsExtraError::Persist {
                message: format!(
                    "Attachment {} size does not match its payload.",
                    attachment.name
                ),
            });
        }
        let digest = Sha256::digest(&bytes);
        let stable_key = format!("{}:{}:{}", payload.message_id, index, hex::encode(digest));
        let id = deterministic_attachment_id(&payload.thread_id, &stable_key).ok_or_else(|| {
            ProjectsExtraError::Persist {
                message: "Could not allocate an attachment identifier.".to_owned(),
            }
        })?;
        let relative = format!("{id}{}", image_extension(&mime_type));
        attachments.push(json!({
            "type": "image",
            "id": id,
            "name": attachment.name,
            "mimeType": attachment.mime_type,
            "sizeBytes": attachment.size_bytes,
        }));
        files.push((attachment.name.clone(), relative, bytes));
    }
    let ctx = Arc::clone(ctx);
    tokio::task::spawn_blocking(move || {
        let dir = attachments_dir(&ctx.paths.state_dir)?;
        for (name, relative, bytes) in &files {
            write_attachment_file(&dir, name, relative, bytes)?;
        }
        Ok::<(), ProjectsExtraError>(())
    })
    .await
    .map_err(|cause| ProjectsExtraError::Persist {
        message: cause.to_string(),
    })??;
    Ok(json!({ "attachments": attachments }))
}

/// TS `PROVIDER_SEND_TURN_MAX_ATTACHMENTS`.
const MAX_ATTACHMENTS: usize = 100;
/// TS `PROVIDER_SEND_TURN_MAX_TOTAL_IMAGE_BYTES`.
const MAX_TOTAL_IMAGE_BYTES: u64 = 80 * 1024 * 1024;
/// TS `PROVIDER_SEND_TURN_MAX_IMAGE_DATA_URL_CHARS`.
const MAX_IMAGE_DATA_URL_CHARS: usize = 14_000_000;
/// The `name` maximum of `UploadChatImageAttachment`, in UTF-16 code units.
const MAX_ATTACHMENT_NAME_CHARS: usize = 255;
/// The `mimeType` maximum of `UploadChatImageAttachment`, in UTF-16 code units.
const MAX_ATTACHMENT_MIME_CHARS: usize = 100;

/// The `PersistChatAttachmentsInput` bounds and `getProviderAttachmentLimitError`, checked
/// before any data URL is parsed or decoded so an oversized request costs no decode.
fn validate_persist_input(
    payload: &PersistChatAttachmentsPayload,
) -> Result<(), ProjectsExtraError> {
    let refuse = |message: String| Err(ProjectsExtraError::Persist { message });
    if js_trim(&payload.thread_id).is_empty() || js_trim(&payload.message_id).is_empty() {
        return refuse("The thread and message ids must be non-empty.".to_owned());
    }
    if payload.attachments.len() > MAX_ATTACHMENTS {
        return refuse(format!(
            "You can attach up to {MAX_ATTACHMENTS} files per message or question response."
        ));
    }
    let total = payload.attachments.iter().fold(0_u64, |total, attachment| {
        total.saturating_add(attachment.size_bytes)
    });
    if total > MAX_TOTAL_IMAGE_BYTES {
        return refuse(
            "Images can total up to 80 MiB per message or question response. Use smaller images \
             or send fewer at once."
                .to_owned(),
        );
    }
    for attachment in &payload.attachments {
        let name = js_trim(&attachment.name);
        let mime_type = js_trim(&attachment.mime_type);
        if name.is_empty()
            || js_length(name) > MAX_ATTACHMENT_NAME_CHARS
            || mime_type.is_empty()
            || js_length(mime_type) > MAX_ATTACHMENT_MIME_CHARS
            || js_trim(&attachment.data_url).is_empty()
            || js_length(&attachment.data_url) > MAX_IMAGE_DATA_URL_CHARS
        {
            return refuse("An attachment's name, type or payload is out of bounds.".to_owned());
        }
    }
    Ok(())
}

/// `<stateDir>/attachments`, created on demand and refused when it resolves outside the state
/// directory (a symlink planted there must not redirect writes).
fn attachments_dir(state_dir: &Path) -> Result<PathBuf, ProjectsExtraError> {
    let failure = |cause: &dyn std::fmt::Display| ProjectsExtraError::Persist {
        message: format!("Could not persist attachments: {cause}"),
    };
    let dir = state_dir.join("attachments");
    std::fs::create_dir_all(&dir).map_err(|cause| failure(&cause))?;
    let is_symlink = std::fs::symlink_metadata(&dir)
        .map_err(|cause| failure(&cause))?
        .file_type()
        .is_symlink();
    let state_real = std::fs::canonicalize(state_dir).map_err(|cause| failure(&cause))?;
    let dir_real = std::fs::canonicalize(&dir).map_err(|cause| failure(&cause))?;
    if is_symlink || dir_real != state_real.join("attachments") {
        return Err(failure(
            &"the attachments directory escapes the state directory",
        ));
    }
    Ok(dir_real)
}

/// One attachment file, written atomically as a fresh temp file plus rename.
fn write_attachment_file(
    dir: &Path,
    name: &str,
    relative: &str,
    bytes: &[u8],
) -> Result<(), ProjectsExtraError> {
    use std::io::Write as _;
    let persist_failure = || ProjectsExtraError::Persist {
        message: format!("Could not persist attachment {name}."),
    };
    let token = new_uuid().map_err(|_| persist_failure())?;
    let temp = dir.join(format!(".{relative}.{token}.tmp"));
    // `create_new` never opens a pre-existing path, so a planted symlink is not followed.
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err(persist_failure());
    }
    if std::fs::rename(&temp, dir.join(relative)).is_err() {
        let _ = std::fs::remove_file(&temp);
        return Err(persist_failure());
    }
    Ok(())
}

// ── HTTP routes ──────────────────────────────────────────────────────

/// What the `/api/projects` routes share.
#[derive(Clone)]
struct ProjectsRouteState {
    /// The server context.
    ctx: Arc<ServerContext>,
    /// The auth store the routes authenticate against.
    rpc: t3_rpc::ws::RpcState,
}

/// A fresh 32-hex-character correlation id, like the TS trace id.
fn trace_id() -> Result<TrimmedNonEmptyString, ()> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| ())?;
    hex::encode(bytes)
        .parse::<TrimmedNonEmptyString>()
        .map_err(|_| ())
}

/// TS `failEnvironmentInvalidRequest("invalid_command")`: HTTP 400.
fn invalid_command_response() -> Response {
    let Ok(trace_id) = trace_id() else {
        return crate::http::internal_error();
    };
    let mut response = (
        StatusCode::BAD_REQUEST,
        axum::Json(t3_rpc::http_types::EnvironmentRequestInvalidError {
            tag: t3_rpc::http_types::RequestInvalidTag::Tag,
            code: t3_rpc::http_types::RequestInvalidCode::InvalidRequest,
            reason: t3_rpc::http_types::EnvironmentRequestInvalidReason::InvalidCommand,
            trace_id,
        }),
    )
        .into_response();
    crate::http::credential_headers(&mut response);
    response
}

/// One `projection_projects` row under the `Project` wire key order.
fn project_wire(row: &ProjectRow) -> Result<Value, t3_sqlite::error::SqliteError> {
    let parse = |column: &str, text: &str| {
        serde_json::from_str(text).map_err(|source| t3_sqlite::error::SqliteError::InvalidJson {
            column: column.to_owned(),
            source,
        })
    };
    let parse_optional = |column: &str, text: Option<&str>| match text {
        Some(text) => parse(column, text),
        None => Ok(Value::Null),
    };
    let auto_pull = match row.auto_pull {
        0 => Value::Bool(false),
        1 => Value::Bool(true),
        other => {
            return Err(t3_sqlite::error::SqliteError::InvalidColumn {
                column: "auto_pull".to_owned(),
                reason: format!("expected bit 0 or 1, got {other}"),
            });
        }
    };
    let values: [(&str, Value); 16] = [
        ("id", json!(row.project_id)),
        ("title", json!(row.title)),
        ("workspaceRoot", json!(row.workspace_root)),
        ("repositoryIdentity", Value::Null),
        (
            "faviconPath",
            row.favicon_path.clone().map_or(Value::Null, Value::String),
        ),
        (
            "projectIcon",
            parse_optional("project_icon_json", row.project_icon_json.as_deref())?,
        ),
        (
            "defaultModelSelection",
            parse_optional(
                "default_model_selection_json",
                row.default_model_selection_json.as_deref(),
            )?,
        ),
        (
            "defaultThreadEnvMode",
            row.default_thread_env_mode
                .clone()
                .map_or(Value::Null, Value::String),
        ),
        ("autoPull", auto_pull),
        ("scripts", parse("scripts_json", &row.scripts_json)?),
        (
            "trackedFolders",
            parse("tracked_folders_json", &row.tracked_folders_json)?,
        ),
        (
            "pinnedAt",
            row.pinned_at.clone().map_or(Value::Null, Value::String),
        ),
        (
            "archivedAt",
            row.archived_at.clone().map_or(Value::Null, Value::String),
        ),
        ("createdAt", json!(row.created_at)),
        ("updatedAt", json!(row.updated_at)),
        (
            "deletedAt",
            row.deleted_at.clone().map_or(Value::Null, Value::String),
        ),
    ];
    let project: Map<String, Value> = values
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    Ok(Value::Object(project))
}

/// `GET /api/projects`: the `ProjectSnapshot` body.
async fn project_snapshot(State(state): State<ProjectsRouteState>, headers: HeaderMap) -> Response {
    let (session, _method) = match crate::http::authenticated(&state.rpc.auth, headers).await {
        Ok(authenticated) => authenticated,
        Err(response) => return response,
    };
    if !session
        .scopes
        .contains(&AuthEnvironmentScope::OrchestrationRead)
    {
        return crate::http::scope_required(AuthEnvironmentScope::OrchestrationRead);
    }
    let rows = state
        .ctx
        .pool
        .read(|conn| t3_sqlite::queries::projects::list_project_rows(conn))
        .await;
    let Ok(rows) = rows else {
        return crate::http::internal_error();
    };
    let mut projects = Vec::with_capacity(rows.len());
    for row in &rows {
        let Ok(project) = project_wire(row) else {
            return crate::http::internal_error();
        };
        projects.push(project);
    }
    let Ok(updated_at) = crate::handlers::now_iso() else {
        return crate::http::internal_error();
    };
    crate::http::json_response(json!({
        "projects": projects,
        "updatedAt": updated_at,
    }))
}

/// `POST /api/projects/mutate`: the `Project` the mutation committed.
async fn project_mutate(
    State(state): State<ProjectsRouteState>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let (session, _method) =
        match crate::http::authenticated(&state.rpc.auth, headers.clone()).await {
            Ok(authenticated) => authenticated,
            Err(response) => return response,
        };
    if !session
        .scopes
        .contains(&AuthEnvironmentScope::OrchestrationOperate)
    {
        return crate::http::scope_required(AuthEnvironmentScope::OrchestrationOperate);
    }
    if let Err(response) = crate::http::require_json(&headers) {
        return response;
    }
    let Ok(value) = serde_json::from_str::<Value>(&body) else {
        return crate::http::bad_request("the projects mutate payload");
    };
    // The socket's scope table: `scripts` also needs `settings:write`, and a `$secret:` reference
    // in them `providers:manage`.
    let Ok(required) = t3_rpc::auth::required_scopes_for_call("projects.mutate", &value) else {
        return crate::http::bad_request("the projects mutate payload");
    };
    if let Some(missing) = required
        .into_iter()
        .find(|scope| !session.scopes.contains(scope))
    {
        return crate::http::scope_required(missing);
    }
    let Ok(mutation) = serde_json::from_value::<ProjectMutationPayload>(value) else {
        return crate::http::bad_request("the projects mutate payload");
    };
    match crate::handlers::mutate_project(&state.ctx, &mutation).await {
        Ok(project) => crate::http::json_response(project),
        // The reducer's refusals are project-invalid-class errors, TS `invalid_command`.
        Err(RpcFailure::Fail(_)) => invalid_command_response(),
        Err(RpcFailure::Die(_)) => crate::http::internal_error(),
    }
}

#[cfg(test)]
mod tests {
    use t3_rpc::auth::{AuthConfig, AuthStore};
    use t3_rpc::server::RpcRouter;

    use super::*;
    use crate::test_support::{call, test_context};

    #[test]
    fn a_data_url_with_a_multibyte_prefix_is_rejected_without_panicking() {
        for input in ["déjà,AAAA", "é", "dat\u{e9}:image/png;base64,AAAA"] {
            assert_eq!(parse_base64_data_url(input), None, "case {input}");
        }
    }

    #[tokio::test]
    async fn ensure_scratch_is_idempotent_and_stays_in_the_managed_root() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let router = crate::handlers::rpc_router(&ctx);
        let first = call(&router, PROJECTS_ENSURE_SCRATCH, json!({}))
            .await
            .expect("the first ensureScratch answers");
        let second = call(&router, PROJECTS_ENSURE_SCRATCH, json!({}))
            .await
            .expect("the second ensureScratch answers");
        assert_eq!(first, second, "ensureScratch must be idempotent");
        let project_id = first["projectId"]
            .as_str()
            .expect("a project id")
            .to_owned();
        assert!(!project_id.is_empty());
        let scratch = std::fs::canonicalize(dir.path().join("scratch")).unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        assert!(scratch.starts_with(home), "case scratch {scratch:?}");
        assert!(scratch.ends_with("scratch"), "case scratch {scratch:?}");
        let row = ctx
            .pool
            .read(move |conn| t3_sqlite::queries::projects::read_project_row(conn, &project_id))
            .await
            .unwrap()
            .expect("the project row exists");
        let scratch_text = scratch.to_string_lossy().into_owned();
        assert_eq!(row["workspaceRoot"], json!(scratch_text));
        assert_eq!(row["title"], json!("No project"));
    }

    #[tokio::test]
    async fn create_new_rejects_bad_names_and_creates_a_fresh_folder() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let router = crate::handlers::rpc_router(&ctx);
        for name in ["", "   ", "..", "../escape", "a\0b"] {
            let failure = call(&router, PROJECTS_CREATE_NEW, json!({ "name": name }))
                .await
                .expect_err("case {name:?} must be rejected");
            let RpcFailure::Fail(value) = failure else {
                panic!("case {name:?} must fail typed, got {failure:?}");
            };
            assert_eq!(
                value["_tag"],
                json!("OrchestrationDispatchCommandError"),
                "case {name:?}"
            );
        }
        let result = call(
            &router,
            PROJECTS_CREATE_NEW,
            json!({ "name": "Fresh Name" }),
        )
        .await
        .expect("a fresh name succeeds");
        let workspace_root = result["workspaceRoot"].as_str().expect("a workspace root");
        assert!(
            workspace_root.ends_with("/fresh-name"),
            "case {workspace_root}"
        );
        let folder = std::fs::canonicalize(workspace_root).unwrap();
        assert!(folder.is_dir());
        let project_id = result["projectId"].as_str().unwrap().to_owned();
        let row = ctx
            .pool
            .read(move |conn| t3_sqlite::queries::projects::read_project_row(conn, &project_id))
            .await
            .unwrap()
            .expect("the project row exists");
        assert_eq!(row["title"], json!("Fresh Name"));
    }

    #[tokio::test]
    async fn create_from_thread_errors_for_an_unknown_thread() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let router = crate::handlers::rpc_router(&ctx);
        let failure = call(
            &router,
            PROJECTS_CREATE_FROM_THREAD,
            json!({ "threadId": "no-such-thread" }),
        )
        .await
        .expect_err("an unknown thread must fail");
        let RpcFailure::Fail(value) = failure else {
            panic!("must fail typed, got {failure:?}");
        };
        assert_eq!(value["_tag"], json!("OrchestrationDispatchCommandError"));
    }

    #[tokio::test]
    async fn persist_chat_attachments_writes_a_decoded_png() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let router = crate::handlers::rpc_router(&ctx);
        let bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
        let data_url = format!("data:image/png;base64,{}", STANDARD.encode(&bytes));
        let result = call(
            &router,
            ASSETS_PERSIST_CHAT_ATTACHMENTS,
            json!({
                "threadId": "thread-1",
                "messageId": "message-1",
                "attachments": [{
                    "type": "image",
                    "name": "shot.png",
                    "mimeType": "image/png",
                    "sizeBytes": bytes.len(),
                    "dataUrl": data_url,
                }],
            }),
        )
        .await
        .expect("the PNG persists");
        let attachment = &result["attachments"][0];
        let id = attachment["id"].as_str().expect("an attachment id");
        assert!(
            regex::Regex::new(
                r"^thread-1-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"
            )
            .unwrap()
            .is_match(id),
            "case {id}"
        );
        let path = ctx
            .paths
            .state_dir
            .join("attachments")
            .join(format!("{id}.png"));
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "case {id}");
    }

    #[tokio::test]
    async fn persist_chat_attachments_rejects_bad_mimes_and_data_urls() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let router = crate::handlers::rpc_router(&ctx);
        let bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".to_vec();
        for (name, mime_type, data_url) in [
            (
                "not-an-image",
                "application/pdf",
                format!("data:application/pdf;base64,{}", STANDARD.encode(&bytes)),
            ),
            ("bad-url", "image/png", "not-a-data-url".to_owned()),
        ] {
            let failure = call(
                &router,
                ASSETS_PERSIST_CHAT_ATTACHMENTS,
                json!({
                    "threadId": "thread-1",
                    "messageId": "message-1",
                    "attachments": [{
                        "type": "image",
                        "name": name,
                        "mimeType": mime_type,
                        "sizeBytes": bytes.len(),
                        "dataUrl": data_url,
                    }],
                }),
            )
            .await
            .expect_err("case {name} must be rejected");
            let RpcFailure::Fail(value) = failure else {
                panic!("case {name} must fail typed, got {failure:?}");
            };
            assert_eq!(
                value["_tag"],
                json!("PersistChatAttachmentsError"),
                "case {name}"
            );
        }
    }

    #[tokio::test]
    async fn projects_snapshot_requires_a_credential() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = test_context(dir.path());
        let rpc = t3_rpc::ws::RpcState {
            auth: Arc::new(AuthStore::new(AuthConfig::default()).unwrap()),
            router: Arc::new(RpcRouter::new()),
        };
        let app = routes(ctx, rpc);
        let response = tower::ServiceExt::oneshot(
            app,
            axum::http::Request::builder()
                .uri("/api/projects")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .expect("a response");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn the_latin_fold_table_pairs_every_letter() {
        assert_eq!(
            LATIN_FOLD_FROM.chars().count(),
            LATIN_FOLD_TO.chars().count()
        );
        assert!(LATIN_FOLD_TO.chars().all(|ch| ch.is_ascii_alphabetic()));
    }

    #[test]
    fn folder_names_collapse_dash_runs_and_fold_diacritics_like_ts() {
        for (name, slug) in [
            ("Foo   Bar", "foo-bar"),
            ("  --Hello__World--  ", "hello-world"),
            ("Café Déjà vu", "cafe-deja-vu"),
            ("Straße Œuvre Łódź", "strasse-oeuvre-lodz"),
            ("Cafe\u{301}", "cafe"),
            ("日本語", "project"),
            ("CON", "con-project"),
        ] {
            assert_eq!(new_project_folder_name(name), slug, "case {name:?}");
        }
    }

    #[test]
    fn a_data_url_past_the_contract_length_is_refused_before_decoding() {
        let payload = |data_url: String| PersistChatAttachmentsPayload {
            thread_id: "thread".to_owned(),
            message_id: "message".to_owned(),
            attachments: vec![UploadImageAttachment {
                kind: "image".to_owned(),
                name: "a.png".to_owned(),
                mime_type: "image/png".to_owned(),
                size_bytes: 1,
                data_url,
            }],
        };
        let at_limit = "a".repeat(MAX_IMAGE_DATA_URL_CHARS);
        assert!(validate_persist_input(&payload(at_limit)).is_ok());
        let over = "a".repeat(MAX_IMAGE_DATA_URL_CHARS + 1);
        assert!(validate_persist_input(&payload(over)).is_err());
    }
}
