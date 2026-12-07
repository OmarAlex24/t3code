//! `project.*` commands: a port of the pure `ProjectCommands.planProjectCommand`.

use serde_json::{Map, Value};

use super::ReducerContext;

/// `MAX_SCRIPT_ID_LENGTH` in `packages/contracts/src/keybindings.ts`.
const MAX_SCRIPT_ID_LENGTH: usize = 24;

/// The rows `planProjectCommand` reads, as `ProjectRow` JSON.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectState {
    /// The command's project, deleted or not.
    pub project: Option<Map<String, Value>>,
    /// The active project that already owns the command's workspace root.
    pub workspace_owner: Option<Map<String, Value>>,
}

/// Why a project command is rejected; tags and texts match `ProjectCommands.ts`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectCommandError {
    /// `ProjectCommandInvariantError`.
    #[error("Project command invariant failed ({command_type}): {detail}")]
    Invariant {
        /// The command's `type`.
        command_type: String,
        /// What was violated.
        detail: String,
    },
    /// `ProjectCommandMissingProjectError`.
    #[error("Project '{project_id}' does not exist for command '{command_type}'.")]
    MissingProject {
        /// The command's `type`.
        command_type: String,
        /// The missing project.
        project_id: String,
    },
    /// `ProjectWorkspaceConflictError`.
    #[error(
        "Active project '{conflicting_project_id}' already exists for workspace root '{workspace_root}'."
    )]
    WorkspaceConflict {
        /// The contested root.
        workspace_root: String,
        /// The project that owns it.
        conflicting_project_id: String,
    },
    /// The command JSON is not a project command.
    #[error("Invalid project command: {0}")]
    InvalidInput(String),
    /// The context holds no event id.
    #[error("Reducer context is missing an event id")]
    MissingEventId,
}

impl ProjectCommandError {
    /// The TS `_tag`.
    pub fn tag(&self) -> &'static str {
        match self {
            Self::Invariant { .. } => "ProjectCommandInvariantError",
            Self::MissingProject { .. } => "ProjectCommandMissingProjectError",
            Self::WorkspaceConflict { .. } => "ProjectWorkspaceConflictError",
            Self::InvalidInput(_) => "ProjectCommandInputError",
            Self::MissingEventId => "ProjectCommandContextError",
        }
    }

    /// The TS `message` getter.
    pub fn message(&self) -> String {
        self.to_string()
    }
}

/// Plans one `project.*` command into its `UnsequencedProjectEvent`.
// reason: one TS planner, building each wire record field by field in contract key order.
#[allow(clippy::too_many_lines)]
pub fn decide_project(
    state: &ProjectState,
    command: &Value,
    ctx: &ReducerContext,
) -> Result<Value, ProjectCommandError> {
    let command = command
        .as_object()
        .ok_or_else(|| ProjectCommandError::InvalidInput("not an object".into()))?;
    let text = |key: &str| -> Result<String, ProjectCommandError> {
        command
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ProjectCommandError::InvalidInput(format!("`{key}` is not a string")))
    };
    let kind = text("type")?;
    let project_id = text("projectId")?;
    let command_id = text("commandId")?;
    let event_id = ctx
        .event_ids
        .first()
        .ok_or(ProjectCommandError::MissingEventId)?
        .clone();
    let invariant = |detail: String| ProjectCommandError::Invariant {
        command_type: kind.clone(),
        detail,
    };
    let missing = || ProjectCommandError::MissingProject {
        command_type: kind.clone(),
        project_id: project_id.clone(),
    };
    let active_project = state
        .project
        .as_ref()
        .filter(|project| project.get("deletedAt").is_some_and(Value::is_null));
    let workspace_conflict = |workspace_root: &str| {
        let owner = state.workspace_owner.as_ref()?;
        let owner_id = owner.get("projectId").and_then(Value::as_str)?;
        (owner_id != project_id).then(|| ProjectCommandError::WorkspaceConflict {
            workspace_root: workspace_root.to_owned(),
            conflicting_project_id: owner_id.to_owned(),
        })
    };
    let invalid_script_id = |scripts: Option<&Value>, existing: &[String]| {
        let scripts = scripts?.as_array()?;
        scripts.iter().find_map(|script| {
            let id = script.get("id").and_then(Value::as_str).unwrap_or_default();
            (!existing.iter().any(|known| known == id) && !is_script_id(id)).then(|| {
                invariant(format!(
                    "Script IDs must be 1-{MAX_SCRIPT_ID_LENGTH} lowercase letters, digits or hyphens, starting with a letter or digit (got {} characters).",
                    t3_contracts::js::js_length(id)
                ))
            })
        })
    };
    let occurred_at = ctx.now.clone();
    let mut event = Map::new();
    event.insert("eventId".into(), event_id.into());
    event.insert("aggregateKind".into(), "project".into());
    event.insert("aggregateId".into(), project_id.clone().into());
    event.insert("occurredAt".into(), occurred_at.clone().into());
    event.insert("commandId".into(), command_id.clone().into());
    event.insert("causationEventId".into(), Value::Null);
    event.insert("correlationId".into(), command_id.into());
    event.insert("metadata".into(), Value::Object(Map::new()));
    let mut payload = Map::new();
    payload.insert("projectId".into(), project_id.clone().into());
    match kind.as_str() {
        "project.create" => {
            if state.project.is_some() {
                return Err(invariant(format!(
                    "Project '{project_id}' already exists and cannot be created twice."
                )));
            }
            if let Some(error) = invalid_script_id(command.get("scripts"), &[]) {
                return Err(error);
            }
            let workspace_root = text("workspaceRoot")?;
            if let Some(conflict) = workspace_conflict(&workspace_root) {
                return Err(conflict);
            }
            payload.insert("title".into(), text("title")?.into());
            payload.insert("workspaceRoot".into(), workspace_root.into());
            payload.insert(
                "defaultModelSelection".into(),
                command
                    .get("defaultModelSelection")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            payload.insert("faviconPath".into(), Value::Null);
            payload.insert("projectIcon".into(), Value::Null);
            payload.insert(
                "scripts".into(),
                command
                    .get("scripts")
                    .cloned()
                    .unwrap_or_else(|| Value::Array(Vec::new())),
            );
            if let Some(folders) = command
                .get("trackedFolders")
                .filter(|folders| folders.as_array().is_some_and(|list| !list.is_empty()))
            {
                payload.insert("trackedFolders".into(), folders.clone());
            }
            payload.insert("createdAt".into(), occurred_at.clone().into());
            payload.insert("updatedAt".into(), occurred_at.into());
            event.insert("type".into(), "project.created".into());
        }
        "project.meta.update" => {
            let project = active_project.ok_or_else(missing)?;
            if command.contains_key("projectIcon") {
                return Err(ProjectCommandError::InvalidInput(
                    "projectIcon needs the TS grapheme segmenter; not ported".into(),
                ));
            }
            if command.contains_key("scripts") {
                let existing: Vec<String> = project
                    .get("scripts")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|script| script.get("id").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect();
                if let Some(error) = invalid_script_id(command.get("scripts"), &existing) {
                    return Err(error);
                }
            }
            if let Some(root) = command.get("workspaceRoot").and_then(Value::as_str)
                && let Some(conflict) = workspace_conflict(root)
            {
                return Err(conflict);
            }
            for key in [
                "title",
                "workspaceRoot",
                "defaultModelSelection",
                "defaultThreadEnvMode",
                "autoPull",
                "faviconPath",
                "scripts",
                "trackedFolders",
            ] {
                if let Some(value) = command.get(key) {
                    payload.insert(key.into(), value.clone());
                }
            }
            // Repeating a pin or archive keeps the original time.
            for (flag, field) in [("pinned", "pinnedAt"), ("archived", "archivedAt")] {
                if let Some(on) = command.get(flag).and_then(Value::as_bool) {
                    let value = if on {
                        project
                            .get(field)
                            .filter(|value| !value.is_null())
                            .cloned()
                            .unwrap_or_else(|| occurred_at.clone().into())
                    } else {
                        Value::Null
                    };
                    payload.insert(field.into(), value);
                }
            }
            payload.insert("updatedAt".into(), occurred_at.into());
            event.insert("type".into(), "project.meta-updated".into());
        }
        "project.delete" => {
            if active_project.is_none() {
                return Err(missing());
            }
            payload.insert("deletedAt".into(), occurred_at.into());
            event.insert("type".into(), "project.deleted".into());
        }
        other => {
            return Err(ProjectCommandError::InvalidInput(format!(
                "`{other}` is not a project command"
            )));
        }
    }
    event.insert("payload".into(), Value::Object(payload));
    Ok(Value::Object(event))
}

/// `SCRIPT_RUN_COMMAND_PATTERN` on `script.<id>.run`: 1-24 chars of `[a-z0-9-]`, not leading `-`.
fn is_script_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && t3_contracts::js::js_length(id) <= MAX_SCRIPT_ID_LENGTH
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}
