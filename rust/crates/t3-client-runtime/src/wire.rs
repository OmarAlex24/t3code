//! Client-side wire shapes: what the native client decodes from or sends to the server, built on
//! the `t3-contracts` types wherever the contract already has them.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use t3_contracts::forward_compat::TaggedUnion;
use t3_contracts::orchestration_v2::{
    OrchestrationProjectShell, OrchestrationV2ShellSnapshot, OrchestrationV2ThreadShell,
    OrchestrationV2TurnItem,
};

use crate::error::ClientError;

fn field<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.get(key)
}

fn sequence_of(value: &Value, what: &str) -> Result<u64, ClientError> {
    field(value, "sequence")
        .and_then(Value::as_u64)
        .ok_or_else(|| ClientError::decode(what, "missing or invalid sequence"))
}

/// Which list a thread delta belongs to (`location`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellLocation {
    /// The active shell.
    Active,
    /// The archive.
    Archive,
}

fn location_of(value: &Value, what: &str) -> Result<ShellLocation, ClientError> {
    match field(value, "location").and_then(Value::as_str) {
        Some("active") => Ok(ShellLocation::Active),
        Some("archive") => Ok(ShellLocation::Archive),
        Some(other) => Err(ClientError::decode(
            what,
            format!("unknown location {other}"),
        )),
        None => Err(ClientError::decode(what, "missing location")),
    }
}

fn string_of(value: &Value, key: &str, what: &str) -> Result<String, ClientError> {
    field(value, key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ClientError::decode(what, format!("missing {key}")))
}

fn typed<T: serde::de::DeserializeOwned>(
    value: &Value,
    key: &str,
    what: &str,
) -> Result<T, ClientError> {
    let inner = field(value, key)
        .cloned()
        .ok_or_else(|| ClientError::decode(what, format!("missing {key}")))?;
    serde_json::from_value(inner).map_err(|error| ClientError::decode(what, error))
}

/// One `orchestration.subscribeShell` item (`OrchestrationV2ShellStreamItem`).
#[derive(Debug, Clone, PartialEq)]
pub enum ShellStreamItem {
    /// The whole active shell.
    Snapshot(Box<OrchestrationV2ShellSnapshot>),
    /// A `snapshot` carrying `resolvedRepositoryIdentityRoots`: a metadata-only refresh of project
    /// repository identities. Its threads are empty by design, so it never replaces the shell.
    EnrichmentRefresh {
        /// The projects whose identities may have resolved.
        projects: Vec<OrchestrationProjectShell>,
        /// Roots whose identity is now exact, `null` included.
        resolved_roots: Vec<String>,
    },
    /// The snapshot or replay is complete; live deltas follow.
    Synchronized,
    /// The resume gap is too old to replay: fetch a fresh snapshot.
    SnapshotRequired,
    /// One thread's new shell.
    ThreadUpdated {
        /// The committed sequence.
        sequence: u64,
        /// Whether the thread is in the active shell or the archive.
        location: ShellLocation,
        /// The thread shell.
        thread: Box<OrchestrationV2ThreadShell>,
    },
    /// A thread left the active shell (archived or deleted).
    ThreadRemoved {
        /// The committed sequence.
        sequence: u64,
        /// The removed thread.
        thread_id: String,
    },
    /// One project's new shell.
    ProjectUpdated {
        /// The committed sequence.
        sequence: u64,
        /// The project shell.
        project: Box<OrchestrationProjectShell>,
    },
    /// A project left the shell.
    ProjectRemoved {
        /// The committed sequence.
        sequence: u64,
        /// The removed project.
        project_id: String,
    },
    /// A kind this client does not know yet; skipped, never fatal.
    Unknown {
        /// The item's `kind`.
        kind: String,
    },
}

impl ShellStreamItem {
    /// Decodes one stream value by its `kind`.
    pub fn decode(value: &Value) -> Result<Self, ClientError> {
        const WHAT: &str = "shell stream item";
        let kind = string_of(value, "kind", WHAT)?;
        Ok(match kind.as_str() {
            "snapshot" => {
                let snapshot: OrchestrationV2ShellSnapshot =
                    typed(value, "snapshot", "shell snapshot")?;
                if field(value, "resolvedRepositoryIdentityRoots").is_some() {
                    Self::EnrichmentRefresh {
                        projects: snapshot.projects,
                        resolved_roots: typed(value, "resolvedRepositoryIdentityRoots", WHAT)?,
                    }
                } else {
                    Self::Snapshot(Box::new(snapshot))
                }
            }
            "synchronized" => Self::Synchronized,
            "snapshot-required" => Self::SnapshotRequired,
            "thread.updated" => Self::ThreadUpdated {
                sequence: sequence_of(value, WHAT)?,
                location: location_of(value, WHAT)?,
                thread: Box::new(typed(value, "thread", "thread shell")?),
            },
            "thread.removed" => Self::ThreadRemoved {
                sequence: sequence_of(value, WHAT)?,
                thread_id: string_of(value, "threadId", WHAT)?,
            },
            "project.updated" => Self::ProjectUpdated {
                sequence: sequence_of(value, WHAT)?,
                project: Box::new(typed(value, "project", "project shell")?),
            },
            "project.removed" => Self::ProjectRemoved {
                sequence: sequence_of(value, WHAT)?,
                project_id: string_of(value, "projectId", WHAT)?,
            },
            _ => Self::Unknown { kind },
        })
    }

    /// The committed sequence a delta carries; snapshots carry theirs inside.
    #[must_use]
    pub fn sequence(&self) -> Option<u64> {
        match self {
            Self::Snapshot(snapshot) => Some(snapshot.snapshot_sequence.get()),
            Self::ThreadUpdated { sequence, .. }
            | Self::ThreadRemoved { sequence, .. }
            | Self::ProjectUpdated { sequence, .. }
            | Self::ProjectRemoved { sequence, .. } => Some(*sequence),
            Self::EnrichmentRefresh { .. }
            | Self::Synchronized
            | Self::SnapshotRequired
            | Self::Unknown { .. } => None,
        }
    }
}

/// `orchestration.subscribeShell`'s options; `None` keys are left off the wire.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeShellOptions {
    /// Resume after this sequence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_sequence: Option<u64>,
    /// Ask for the `synchronized` marker.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_completion_marker: Option<bool>,
    /// Omit idle subagent children.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omit_idle_subagents: Option<bool>,
}

/// `orchestration.getArchivedShellSnapshot`: the archived threads and the projects they belong to.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedShellSnapshot {
    /// The schema version.
    pub schema_version: u32,
    /// The sequence the snapshot was read at.
    pub snapshot_sequence: u64,
    /// The projects.
    pub projects: Vec<OrchestrationProjectShell>,
    /// The archived thread shells.
    pub threads: Vec<OrchestrationV2ThreadShell>,
}

/// One timeline row (`OrchestrationV2ProjectedTurnItem`): a turn item where the thread shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedTurnRow {
    /// Its place in the timeline it came with.
    pub position: u64,
    /// `local`, `inherited` or `synthetic`.
    pub visibility: String,
    /// The thread that holds the item.
    pub source_thread_id: String,
    /// The item's id in that thread.
    pub source_item_id: String,
    /// The item.
    pub item: OrchestrationV2TurnItem,
}

impl ProjectedTurnRow {
    /// Whether the item is one of `thread_id`'s own, which its projection's turn items carry.
    #[must_use]
    pub fn is_local_to(&self, thread_id: &str) -> bool {
        self.visibility == "local" || self.source_thread_id == thread_id
    }
}

/// `projectedTurnItemArray`: rows whose item type this build does not know are dropped.
fn known_rows<'de, D>(deserializer: D) -> Result<Vec<ProjectedTurnRow>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let rows = Vec::<Value>::deserialize(deserializer)?;
    rows.into_iter()
        .filter(|row| {
            row.pointer("/item/type")
                .and_then(Value::as_str)
                .is_none_or(OrchestrationV2TurnItem::is_known_tag)
        })
        .map(|row| serde_json::from_value(row).map_err(serde::de::Error::custom))
        .collect()
}

/// `GET /api/orchestration/threads/:threadId/history` (`OrchestrationV2ThreadHistoryPage`): the
/// rows just before a history cursor, oldest first.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadHistoryPage {
    /// The sequence the page was read at.
    pub snapshot_sequence: u64,
    /// The rows.
    #[serde(deserialize_with = "known_rows")]
    pub items: Vec<ProjectedTurnRow>,
    /// Where the page before this one starts.
    pub next_cursor: Option<String>,
    /// Whether rows older than this page exist.
    pub has_more_history: bool,
    /// The records of the page's subagents, which a bounded snapshot can omit.
    #[serde(default)]
    pub subagents: Vec<Value>,
    /// The page ends before the requested cursor (only for `throughEntryId` requests).
    #[serde(default)]
    pub detached: bool,
    /// The page has no human turn, and an earlier human message exists before `next_cursor`.
    #[serde(default)]
    pub has_earlier_user_message: bool,
}

/// `OrchestrationV2DispatchCommandResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct DispatchReceipt {
    /// The sequence the command committed at.
    pub sequence: u64,
}

/// `terminal.open`'s input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalOpenInput {
    /// The owning thread.
    pub thread_id: String,
    /// The terminal id within the thread.
    pub terminal_id: String,
    /// The shell's working directory.
    pub cwd: String,
    /// The grid width.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cols: Option<u16>,
    /// The grid height.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<u16>,
}

/// `TerminalSessionSnapshot`, the fields a client shows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalSnapshot {
    /// The owning thread.
    pub thread_id: String,
    /// The terminal id.
    pub terminal_id: String,
    /// The working directory.
    pub cwd: String,
    /// `starting`, `running`, `exited` or `error`.
    pub status: String,
    /// The shell pid.
    pub pid: Option<i64>,
    /// The scrollback the server kept.
    pub history: String,
    /// The exit code, once exited.
    pub exit_code: Option<i64>,
    /// The shell's label (the running program).
    pub label: String,
    /// The grid width.
    #[serde(default)]
    pub cols: Option<i64>,
    /// The grid height.
    #[serde(default)]
    pub rows: Option<i64>,
}

/// One `terminal.observe` / `terminal.attach` value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalStreamEvent {
    /// The current session, first on every stream (also `started` / `restarted`).
    Snapshot(TerminalSnapshot),
    /// Output bytes, as text.
    Output(String),
    /// The shell exited.
    Exited {
        /// The exit code.
        exit_code: Option<i64>,
    },
    /// The session closed.
    Closed,
    /// The session failed.
    Error(String),
    /// The scrollback was cleared.
    Cleared,
    /// The grid or foreground program changed.
    Activity {
        /// The running program's label.
        label: String,
        /// Whether a subprocess runs.
        has_running_subprocess: bool,
    },
    /// An event this client does not know.
    Unknown(String),
}

impl TerminalStreamEvent {
    /// Decodes one stream value by its `type`.
    pub fn decode(value: &Value) -> Result<Self, ClientError> {
        const WHAT: &str = "terminal event";
        let kind = string_of(value, "type", WHAT)?;
        Ok(match kind.as_str() {
            "snapshot" | "started" | "restarted" => {
                Self::Snapshot(typed(value, "snapshot", "terminal snapshot")?)
            }
            "output" => Self::Output(string_of(value, "data", WHAT)?),
            "exited" => Self::Exited {
                exit_code: field(value, "exitCode").and_then(Value::as_i64),
            },
            "closed" => Self::Closed,
            "error" => Self::Error(string_of(value, "message", WHAT).unwrap_or_default()),
            "cleared" => Self::Cleared,
            "activity" => Self::Activity {
                label: string_of(value, "label", WHAT).unwrap_or_default(),
                has_running_subprocess: field(value, "hasRunningSubprocess")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            },
            _ => Self::Unknown(kind),
        })
    }
}

/// One changed file of `VcsStatus.workingTree.files`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsFileChange {
    /// Repository-relative path.
    pub path: String,
    /// Added lines.
    pub insertions: u64,
    /// Deleted lines.
    pub deletions: u64,
}

/// `VcsStatus.workingTree`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsWorkingTree {
    /// The changed files.
    pub files: Vec<VcsFileChange>,
    /// Total added lines.
    pub insertions: u64,
    /// Total deleted lines.
    pub deletions: u64,
}

/// The `vcs.refreshStatus` answer, the fields a client shows.
// reason: the flags mirror `VcsStatusResult`'s independent booleans field for field.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsStatusSummary {
    /// Whether the directory is a repository.
    pub is_repo: bool,
    /// The current branch.
    pub ref_name: Option<String>,
    /// Whether the working tree differs from HEAD.
    pub has_working_tree_changes: bool,
    /// The working tree totals.
    pub working_tree: VcsWorkingTree,
    /// Commits ahead of the upstream.
    #[serde(default)]
    pub ahead_count: u64,
    /// Commits behind the upstream.
    #[serde(default)]
    pub behind_count: u64,
    /// Whether the repository has a primary remote to push to.
    #[serde(default)]
    pub has_primary_remote: bool,
    /// Whether the checked-out branch is the repository's default one.
    #[serde(default)]
    pub is_default_ref: bool,
    /// Whether the branch tracks an upstream.
    #[serde(default)]
    pub has_upstream: bool,
    /// Commits ahead of the default branch, when the server knows them.
    #[serde(default)]
    pub ahead_of_default_count: Option<u64>,
    /// The branch's totals against its base (`branchChanges`), when the server compared them.
    #[serde(default)]
    pub branch_changes: Option<VcsBranchChanges>,
    /// The branch's change request.
    #[serde(default)]
    pub pr: Option<VcsStatusPullRequest>,
    /// The forge the primary remote lives on.
    #[serde(default)]
    pub source_control_provider: Option<VcsSourceControlProvider>,
}

/// `VcsStatus.branchChanges`: the branch's totals against `baseRef`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsBranchChanges {
    /// The ref compared against; `null` when there is none.
    pub base_ref: Option<String>,
    /// Added lines.
    pub insertions: u64,
    /// Deleted lines.
    pub deletions: u64,
}

/// `VcsStatus.pr`, the fields a client reads.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsStatusPullRequest {
    /// `open`, `closed` or `merged`.
    pub state: String,
}

/// `VcsStatus.sourceControlProvider` (`SourceControlProviderInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsSourceControlProvider {
    /// `github`, `gitlab`, ...
    pub kind: String,
    /// The forge's display name.
    #[serde(default)]
    pub name: String,
}

/// One branch of `vcs.listRefs`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsRef {
    /// The branch, `origin/<branch>` for a remote one.
    pub name: String,
    /// Whether it lives under `refs/remotes`.
    #[serde(default)]
    pub is_remote: Option<bool>,
    /// The upstream of a local branch.
    #[serde(default)]
    pub upstream_ref: Option<String>,
    /// Whether it is checked out.
    #[serde(default)]
    pub current: bool,
}

/// The `vcs.listRefs` answer, the fields a client shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsRefList {
    /// The page of branches.
    pub refs: Vec<VcsRef>,
    /// Whether the directory is a repository.
    pub is_repo: bool,
}

/// The `vcs.pull` answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsPullResult {
    /// `pulled` or `skipped_up_to_date`.
    pub status: String,
    /// The branch pulled.
    pub ref_name: String,
    /// The upstream it was pulled from.
    pub upstream_ref: String,
}

/// One server of `mcpGateway.servers`: its name, command line or URL (no environment variables,
/// headers or tokens), and why the gateway cannot reach it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpGatewayServer {
    /// The configured name.
    pub name: String,
    /// The command line or URL.
    #[serde(default)]
    pub summary: String,
    /// `runs-locally`, `turned-off`, `insecure-address` or `labs-off`.
    #[serde(default)]
    pub unavailable: Option<String>,
}

/// The `mcpGateway.servers` answer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpGateway {
    /// Whether the gateway (Labs) is on.
    pub enabled: bool,
    /// The configured servers, by name.
    pub servers: Vec<McpGatewayServer>,
}

/// What `server.upsertKeybinding` and `server.removeKeybinding` answer: the resolved rules and
/// the config's issues.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeybindingsSnapshot {
    /// The resolved rules (`{ command, shortcut, whenAst? }`), defaults merged in.
    pub keybindings: Vec<Value>,
    /// One issue per entry the config cannot decode.
    #[serde(default)]
    pub issues: Vec<Value>,
}

/// One starred model (`ModelFavorite`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFavorite {
    /// The provider instance.
    pub provider: String,
    /// The model id.
    pub model: String,
}

/// The server settings a native client shows and edits; every other key stays on the server.
/// `usageLimitsShowUsed`: whether usage bars show the used amount instead of the remaining. A
/// newtype so the settings struct stays under clippy's excessive-bools bar; on the wire it is a
/// plain boolean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(transparent)]
pub struct UsageLimitsShowUsed(pub bool);

/// Missing keys read as the server's defaults (`packages/contracts/src/settings.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerSettings {
    /// `favorites`: the models starred in the picker; `None` until a client first saves them.
    pub favorites: Option<Vec<ModelFavorite>>,
    /// `defaultRuntimeMode`.
    pub default_runtime_mode: String,
    /// `responseStreamingMode`.
    pub response_streaming_mode: String,
    /// `keepAwakeWhileAgentsWork`.
    pub keep_awake_while_agents_work: bool,
    /// `enableProviderUpdateChecks`.
    pub enable_provider_update_checks: bool,
    /// `continueThreadsAfterServerUpdate`.
    pub continue_threads_after_server_update: bool,
    /// `worktreesDirectory`; empty means the server's default.
    pub worktrees_directory: String,
    /// `providerInstances`: each configured provider instance (`ProviderInstanceConfig`), by
    /// instance id, kept whole so a save never drops keys this client does not edit.
    pub provider_instances: Map<String, Value>,
    /// `usageLimitSources`: the usage hubs and HTTP quota sources, by id.
    pub usage_limit_sources: Map<String, Value>,
    /// `fontFamilySans`: the sans-serif font stack; empty means the system default.
    pub font_family_sans: String,
    /// `fontFamilyCode`: the monospace font stack; empty means the system default.
    pub font_family_code: String,
    /// `fontFamilyComposer`: the composer's font stack; empty means the system default.
    pub font_family_composer: String,
    /// `fontFamilyTerminal`: the terminal's font stack; empty means the system default.
    pub font_family_terminal: String,
    /// `usageLimitsShowUsed`: whether usage bars show the used amount instead of the remaining.
    pub usage_limits_show_used: UsageLimitsShowUsed,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            favorites: None,
            default_runtime_mode: "full-access".to_owned(),
            response_streaming_mode: "paragraph".to_owned(),
            keep_awake_while_agents_work: true,
            enable_provider_update_checks: true,
            continue_threads_after_server_update: true,
            worktrees_directory: String::new(),
            provider_instances: Map::new(),
            usage_limit_sources: Map::new(),
            font_family_sans: String::new(),
            font_family_code: String::new(),
            font_family_composer: String::new(),
            font_family_terminal: String::new(),
            usage_limits_show_used: UsageLimitsShowUsed::default(),
        }
    }
}

/// Decodes a list entry by entry, keeping the entries this client can read
/// (`ForwardCompatibleArray`): a newer server's option or model kind never hides the rest.
fn lenient_list<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let values = Option::<Vec<Value>>::deserialize(deserializer)?.unwrap_or_default();
    Ok(values
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect())
}

/// `ModelCapabilities.optionDescriptors`, from a `capabilities` that may be `null`.
fn capability_descriptors<'de, D>(
    deserializer: D,
) -> Result<Vec<ProviderOptionDescriptor>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let capabilities = Option::<Value>::deserialize(deserializer)?;
    Ok(capabilities
        .as_ref()
        .and_then(|capabilities| capabilities.get("optionDescriptors"))
        .and_then(Value::as_array)
        .map(|descriptors| {
            descriptors
                .iter()
                .filter_map(|descriptor| serde_json::from_value(descriptor.clone()).ok())
                .collect()
        })
        .unwrap_or_default())
}

/// The option ids that name a model's reasoning control (`REASONING_EFFORT_OPTION_IDS` and
/// Claude's `thinking`).
const REASONING_OPTION_IDS: [&str; 8] = [
    "reasoningEffort",
    "effort",
    "reasoning",
    "variant",
    "reasoning_effort",
    "thinking_level",
    "thought_level",
    "thinking",
];

/// One choice of a select option (`ProviderOptionChoice`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderOptionChoice {
    /// The value sent for it.
    pub id: String,
    /// Its label.
    pub label: String,
    /// What it does, when the agent says.
    #[serde(default)]
    pub description: Option<String>,
    /// Whether the agent uses it when none is sent.
    #[serde(default)]
    pub is_default: bool,
}

/// A select option of a model (`SelectProviderOptionDescriptor`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectOption {
    /// The id the selection carries (`effort`, `thought_level`, `serviceTier`, ...).
    pub id: String,
    /// Its label.
    pub label: String,
    /// What it does.
    #[serde(default)]
    pub description: Option<String>,
    /// Its choices.
    #[serde(default, deserialize_with = "lenient_list")]
    pub options: Vec<ProviderOptionChoice>,
    /// The value the agent reports, when it does.
    #[serde(default)]
    pub current_value: Option<String>,
    /// Choices a prompt keyword turns on (Claude's `ultrathink`); pickers do not offer them.
    #[serde(default)]
    pub prompt_injected_values: Vec<String>,
    /// `reasoning` or `mode`, for an agent's own ids.
    #[serde(default)]
    pub role: Option<String>,
}

/// A boolean option of a model (`BooleanProviderOptionDescriptor`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BooleanOption {
    /// The id the selection carries (`fastMode`, `ultracode`, `thinking`, ...).
    pub id: String,
    /// Its label.
    pub label: String,
    /// What it does.
    #[serde(default)]
    pub description: Option<String>,
    /// The value the agent reports, when it does.
    #[serde(default)]
    pub current_value: Option<bool>,
    /// `mode`, for an agent's own session mode.
    #[serde(default)]
    pub role: Option<String>,
}

/// One option a model takes (`ProviderOptionDescriptor`): a select or a switch.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ProviderOptionDescriptor {
    /// One of several values.
    Select(SelectOption),
    /// On or off.
    Boolean(BooleanOption),
}

impl ProviderOptionDescriptor {
    /// The id the selection carries.
    #[must_use]
    pub fn id(&self) -> &str {
        match self {
            Self::Select(option) => &option.id,
            Self::Boolean(option) => &option.id,
        }
    }

    /// Its label.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Select(option) => &option.label,
            Self::Boolean(option) => &option.label,
        }
    }

    /// Whether it is the model's reasoning control: a known effort id, or a select its agent
    /// marked as reasoning (`isReasoningControl`).
    #[must_use]
    pub fn is_reasoning(&self) -> bool {
        matches!(self, Self::Select(option) if option.role.as_deref() == Some("reasoning"))
            || REASONING_OPTION_IDS.contains(&self.id())
    }

    /// Its value under `selections`: the selection's own when it names a valid one, else the
    /// value the agent reports, else a select's default choice (`getProviderOptionCurrentValue`).
    #[must_use]
    pub fn value(&self, selections: Option<&Map<String, Value>>) -> Option<Value> {
        let picked = selections.and_then(|selections| selections.get(self.id()));
        match self {
            Self::Select(option) => picked
                .and_then(Value::as_str)
                .filter(|picked| option.options.iter().any(|choice| choice.id == *picked))
                .or(option.current_value.as_deref())
                .or_else(|| {
                    option
                        .options
                        .iter()
                        .find(|choice| choice.is_default)
                        .map(|choice| choice.id.as_str())
                })
                .map(|value| Value::String(value.to_owned())),
            Self::Boolean(option) => picked
                .and_then(Value::as_bool)
                .or(option.current_value)
                .map(Value::Bool),
        }
    }
}

impl SelectOption {
    /// The choices a picker offers: prompt-injected ones work when typed, but are not listed
    /// (`selectableProviderOptionChoices`).
    pub fn selectable(&self) -> impl Iterator<Item = &ProviderOptionChoice> {
        self.options
            .iter()
            .filter(|choice| !self.prompt_injected_values.contains(&choice.id))
    }

    /// The choice `value` names.
    #[must_use]
    pub fn choice(&self, value: &str) -> Option<&ProviderOptionChoice> {
        self.options.iter().find(|choice| choice.id == value)
    }
}

/// The selections a model's options send once `change` applies: every option's value, the way
/// the web client builds them (`buildProviderOptionSelectionsFromDescriptors`). A change to a
/// value the option does not offer is dropped.
#[must_use]
pub fn option_selections(
    descriptors: &[ProviderOptionDescriptor],
    current: Option<&Map<String, Value>>,
    change: Option<(&str, Value)>,
) -> Map<String, Value> {
    let mut next = current.cloned().unwrap_or_default();
    if let Some((id, value)) = change {
        next.insert(id.to_owned(), value);
    }
    descriptors
        .iter()
        .filter_map(|descriptor| {
            descriptor
                .value(Some(&next))
                .map(|value| (descriptor.id().to_owned(), value))
        })
        .collect()
}

/// One model a provider offers (`ServerProviderModel`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModel {
    /// The id threads select.
    pub slug: String,
    /// The display name.
    pub name: String,
    /// A shorter name for tight spaces (the composer's trigger).
    #[serde(default)]
    pub short_name: Option<String>,
    /// The backend it runs on, for providers with several.
    #[serde(default)]
    pub sub_provider: Option<String>,
    /// Other ids that select it.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// `new` for a newly released model.
    #[serde(default)]
    pub badge: Option<String>,
    /// Whether the user added it.
    #[serde(default)]
    pub is_custom: bool,
    /// Whether it is the provider's default.
    #[serde(default)]
    pub is_default: bool,
    /// Whether it is an older model, listed under "Show more".
    #[serde(default)]
    pub is_legacy: bool,
    /// `capabilities.optionDescriptors`: its effort levels, speed, modes and toggles.
    #[serde(
        default,
        rename = "capabilities",
        deserialize_with = "capability_descriptors"
    )]
    pub options: Vec<ProviderOptionDescriptor>,
}

/// The provider's sign-in (`ServerProviderAuth`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderAuth {
    /// `authenticated`, `unauthenticated` or `unknown`.
    pub status: String,
    /// How it signs in (`customEndpoint`, `oauth-personal`, `apiKey`, ...).
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// The plan or account kind the server names (`Google account`, `ChatGPT Pro`, ...).
    pub label: Option<String>,
    /// The signed-in account's email.
    pub email: Option<String>,
}

/// Whether a newer CLI is available (`ServerProviderVersionAdvisory`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderVersionAdvisory {
    /// `current`, `behind_latest` or `unknown`.
    pub status: String,
    /// The newest version the server found.
    pub latest_version: Option<String>,
    /// The command that updates it.
    pub update_command: Option<String>,
    /// Whether `server.updateProvider` can update it in one step.
    pub can_update: bool,
    /// The server's own words on it.
    pub message: Option<String>,
}

/// What the server can set up for it from the app (`ServerProvider.setup`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderSetup {
    /// Whether the app can start its sign-in.
    pub can_authenticate: bool,
    /// Whether the app can install its runtime.
    pub can_install: bool,
}

/// One provider instance of `server.getConfig` / `server.refreshProviders`, the fields a client
/// shows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSummary {
    /// The instance threads select.
    pub instance_id: String,
    /// The driver kind (`codex`, `claudeAgent`, `antigravity`, `acpRegistry`, ...).
    #[serde(default)]
    pub driver: String,
    /// The display name.
    #[serde(default)]
    pub display_name: String,
    /// The colour that tells instances of one driver apart.
    #[serde(default)]
    pub accent_color: Option<String>,
    /// An ACP registry agent's icon.
    #[serde(default)]
    pub icon_url: Option<String>,
    /// Whether it is turned on.
    #[serde(default)]
    pub enabled: bool,
    /// Whether its CLI is installed.
    #[serde(default)]
    pub installed: bool,
    /// Its version, once checked.
    #[serde(default)]
    pub version: Option<String>,
    /// `ready`, `warning`, `error` or `disabled`.
    #[serde(default)]
    pub status: String,
    /// Why it is not ready.
    #[serde(default)]
    pub message: Option<String>,
    /// `unavailable` when this build or policy leaves it out.
    #[serde(default)]
    pub availability: Option<String>,
    /// Its sign-in.
    #[serde(default)]
    pub auth: ProviderAuth,
    /// When the server last checked it (ISO 8601).
    #[serde(default)]
    pub checked_at: Option<String>,
    /// Whether a newer CLI is available.
    #[serde(default)]
    pub version_advisory: Option<ProviderVersionAdvisory>,
    /// What the app can set up for it.
    #[serde(default)]
    pub setup: Option<ProviderSetup>,
    /// The runtime modes it supports; empty means all of them.
    #[serde(default)]
    pub supported_runtime_modes: Vec<String>,
    /// Set for one failed check after a ready one: its models stay offered.
    #[serde(default)]
    pub models_retained: bool,
    /// The models it offers.
    #[serde(default, deserialize_with = "lenient_list")]
    pub models: Vec<ProviderModel>,
}

impl ProviderSummary {
    /// Decodes the config's provider list, skipping entries this client cannot read.
    #[must_use]
    pub fn list(providers: &[Value]) -> Vec<Self> {
        providers
            .iter()
            .filter_map(|provider| serde_json::from_value(provider.clone()).ok())
            .collect()
    }

    /// The display name, else the instance id.
    #[must_use]
    pub fn label(&self) -> &str {
        if self.display_name.is_empty() {
            &self.instance_id
        } else {
            &self.display_name
        }
    }

    /// The display name without its parenthesised suffix (`Replay (dev)` → `Replay`).
    #[must_use]
    pub fn short_name(&self) -> &str {
        let name = self.label();
        name.split(" (").next().unwrap_or(name)
    }

    /// Whether the picker offers its models: ready, or a warning after a confirmed sign-in, or
    /// models kept from an earlier ready check (`isProviderInstancePickerReady`).
    #[must_use]
    pub fn is_picker_ready(&self) -> bool {
        if !self.enabled || self.availability.as_deref() == Some("unavailable") {
            return false;
        }
        self.status == "ready"
            || self.models_retained
            || (self.status == "warning"
                && self.installed
                && self.auth.status == "authenticated"
                && !self.models.is_empty())
    }

    /// The model `slug` names, directly or by alias.
    #[must_use]
    pub fn model(&self, slug: &str) -> Option<&ProviderModel> {
        self.models
            .iter()
            .find(|model| model.slug == slug)
            .or_else(|| {
                self.models
                    .iter()
                    .find(|model| model.aliases.iter().any(|alias| alias == slug))
            })
    }

    /// Whether it runs threads in `mode` (a wire literal).
    #[must_use]
    pub fn supports_runtime_mode(&self, mode: &str) -> bool {
        self.supported_runtime_modes.is_empty()
            || self.supported_runtime_modes.iter().any(|own| own == mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_deltas_decode_by_kind_and_keep_their_sequence() {
        let removed = ShellStreamItem::decode(
            &json!({"kind": "thread.removed", "sequence": 9, "location": "active", "threadId": "t1"}),
        )
        .unwrap();
        assert_eq!(
            removed,
            ShellStreamItem::ThreadRemoved {
                sequence: 9,
                thread_id: "t1".into()
            }
        );
        assert_eq!(removed.sequence(), Some(9));
        assert_eq!(
            ShellStreamItem::decode(&json!({"kind": "synchronized"})).unwrap(),
            ShellStreamItem::Synchronized
        );
        assert_eq!(
            ShellStreamItem::decode(&json!({"kind": "snapshot-required"})).unwrap(),
            ShellStreamItem::SnapshotRequired
        );
        assert_eq!(
            ShellStreamItem::decode(
                &json!({"kind": "project.removed", "sequence": 3, "projectId": "p"})
            )
            .unwrap(),
            ShellStreamItem::ProjectRemoved {
                sequence: 3,
                project_id: "p".into()
            }
        );
    }

    #[test]
    fn unknown_shell_kinds_are_skipped_and_malformed_ones_fail() {
        assert_eq!(
            ShellStreamItem::decode(&json!({"kind": "future.thing"})).unwrap(),
            ShellStreamItem::Unknown {
                kind: "future.thing".into()
            }
        );
        assert!(ShellStreamItem::decode(&json!({"sequence": 1})).is_err());
        assert!(
            ShellStreamItem::decode(&json!({"kind": "thread.updated", "sequence": 1})).is_err()
        );
    }

    #[test]
    fn deltas_without_a_sequence_fail_to_decode() {
        for item in [
            json!({"kind": "thread.removed", "location": "active", "threadId": "t1"}),
            json!({"kind": "thread.removed", "sequence": -1, "location": "active", "threadId": "t1"}),
            json!({"kind": "project.removed", "sequence": "3", "projectId": "p"}),
        ] {
            assert!(
                matches!(
                    ShellStreamItem::decode(&item),
                    Err(ClientError::Decode { .. })
                ),
                "case {item}"
            );
        }
    }

    #[test]
    fn subscribe_options_leave_unset_keys_off_the_wire() {
        assert_eq!(
            serde_json::to_value(SubscribeShellOptions::default()).unwrap(),
            json!({})
        );
        let resume = SubscribeShellOptions {
            after_sequence: Some(4),
            request_completion_marker: Some(true),
            omit_idle_subagents: None,
        };
        assert_eq!(
            serde_json::to_value(resume).unwrap(),
            json!({"afterSequence": 4, "requestCompletionMarker": true})
        );
    }

    #[test]
    fn terminal_events_decode_by_type() {
        let snapshot = json!({
            "type": "snapshot",
            "snapshot": {
                "threadId": "t", "terminalId": "x", "cwd": "/w", "worktreePath": null,
                "status": "running", "pid": 7, "history": "$ ", "exitCode": null,
                "exitSignal": null, "label": "bash", "updatedAt": "2026-01-01T00:00:00.000Z",
                "cols": 80, "rows": 24
            }
        });
        let TerminalStreamEvent::Snapshot(snapshot) =
            TerminalStreamEvent::decode(&snapshot).unwrap()
        else {
            panic!("a snapshot");
        };
        assert_eq!(snapshot.pid, Some(7));
        assert_eq!(snapshot.cols, Some(80));
        assert_eq!(
            TerminalStreamEvent::decode(
                &json!({"type": "output", "threadId": "t", "terminalId": "x", "data": "hi"})
            )
            .unwrap(),
            TerminalStreamEvent::Output("hi".into())
        );
        assert_eq!(
            TerminalStreamEvent::decode(&json!({"type": "exited", "exitCode": 3})).unwrap(),
            TerminalStreamEvent::Exited { exit_code: Some(3) }
        );
        assert_eq!(
            TerminalStreamEvent::decode(&json!({"type": "later"})).unwrap(),
            TerminalStreamEvent::Unknown("later".into())
        );
    }

    #[test]
    fn settings_read_defaults_for_missing_keys_and_providers_skip_bad_entries() {
        let settings: ServerSettings = serde_json::from_value(
            json!({"defaultRuntimeMode": "approval-required", "theme": "x"}),
        )
        .unwrap();
        assert_eq!(settings.default_runtime_mode, "approval-required");
        assert!(
            settings.keep_awake_while_agents_work,
            "a missing key reads as the default"
        );
        let providers = ProviderSummary::list(&[
            json!({"instanceId": "devReplay", "displayName": "Replay (dev)", "enabled": true,
                   "status": "ready", "models": [{"slug": "showcase", "name": "Showcase", "isCustom": false}]}),
            json!({"displayName": "no instance id"}),
        ]);
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].short_name(), "Replay");
        assert_eq!(providers[0].models[0].slug, "showcase");
    }

    /// `server.getConfig` `providers` as TS Nightly sends them (trimmed copies of the live
    /// server's provider snapshots), plus a Codex model in `mapCodexModelCapabilities`' shape.
    fn nightly_providers() -> Vec<Value> {
        vec![
            json!({
                "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
                "showInteractionModeToggle": true, "reportsContextWindow": true,
                "enabled": true, "installed": true, "version": "2.1.337", "status": "ready",
                "auth": { "status": "authenticated", "type": "customEndpoint" },
                "checkedAt": "2026-12-08T15:57:40.544Z", "slashCommands": [], "skills": [],
                "models": [{
                    "slug": "claude-opus-5-5", "name": "Claude Opus 5.5",
                    "aliases": ["opus", "opus-5.5", "claude-opus-5.5"],
                    "isCustom": false, "isDefault": true,
                    "capabilities": { "optionDescriptors": [
                        { "id": "effort", "label": "Reasoning", "type": "select", "options": [
                            { "id": "low", "label": "Low" },
                            { "id": "medium", "label": "Medium", "isDefault": true },
                            { "id": "high", "label": "High" },
                            { "id": "xhigh", "label": "Extra High" },
                            { "id": "max", "label": "Max" },
                            { "id": "ultrathink", "label": "Ultrathink" }
                        ], "promptInjectedValues": ["ultrathink"] },
                        { "id": "ultracode", "label": "Ultracode", "type": "boolean" },
                        { "id": "fastMode", "label": "Fast Mode", "type": "boolean" }
                    ] }
                }, {
                    "slug": "claude-fable-5-1", "name": "Claude Fable 5.1", "isCustom": false,
                    "isLegacy": true, "capabilities": null
                }]
            }),
            json!({
                "instanceId": "antigravity", "driver": "antigravity", "displayName": "Antigravity",
                "supportedRuntimeModes": ["approval-required", "auto-accept-edits", "auto", "full-access"],
                "enabled": true, "installed": true, "version": "1.5.26", "status": "ready",
                "auth": { "status": "authenticated", "type": "oauth-personal" },
                "checkedAt": "2026-12-08T15:57:53.875Z",
                "models": [{
                    "slug": "gemini-4-neon", "name": "Gemini 4 Neon", "isCustom": false,
                    "isDefault": true, "aliases": ["antigravity-default"],
                    "capabilities": { "optionDescriptors": [{
                        "id": "thought_level", "label": "Thinking Level", "type": "select",
                        "options": [
                            { "id": "low", "label": "Low" }, { "id": "medium", "label": "Medium" },
                            { "id": "high", "label": "High" }, { "id": "xhigh", "label": "Extra" }
                        ],
                        "currentValue": "high", "role": "reasoning"
                    }] }
                }]
            }),
            json!({
                "instanceId": "acpRegistry_devin", "driver": "acpRegistry", "displayName": "Devin",
                "iconUrl": "https://cdn.agentclientprotocol.com/registry/v1/latest/devin.svg",
                "enabled": true, "installed": true, "version": "3000.16.16", "status": "ready",
                "auth": { "status": "authenticated", "type": null },
                "checkedAt": "2026-12-08T15:57:50.745Z",
                "models": [{
                    "slug": "swe-2-1-medium", "name": "SWE-2.1", "isCustom": false,
                    "capabilities": { "optionDescriptors": [
                        { "id": "mode", "label": "Session Mode", "type": "select", "options": [
                            { "id": "accept-edits", "label": "Code", "description": "Write and edit code" },
                            { "id": "plan", "label": "Plan", "description": "Plan changes before implementing" }
                        ], "currentValue": "accept-edits", "role": "mode" },
                        { "id": "thought_level", "label": "Thinking", "type": "select", "options": [
                            { "id": "low", "label": "Low" }, { "id": "medium", "label": "Medium" },
                            { "id": "high", "label": "High" }, { "id": "xhigh", "label": "XHigh" },
                            { "id": "max", "label": "Max" }
                        ], "currentValue": "medium", "role": "reasoning" },
                        { "id": "speed", "label": "Speed", "type": "select", "options": [
                            { "id": "standard", "label": "Standard" },
                            { "id": "ultrafast", "label": "Ultrafast" }
                        ], "currentValue": "standard" },
                        { "id": "future", "label": "From a newer server", "type": "slider" }
                    ] }
                }]
            }),
            json!({
                "instanceId": "codex", "driver": "codex", "displayName": "Codex",
                "enabled": true, "installed": true, "status": "warning",
                "auth": { "status": "authenticated" }, "checkedAt": "2026-12-08T15:57:40.544Z",
                "models": [{
                    "slug": "gpt-6-astra", "name": "GPT-6 Astra", "isCustom": false,
                    "capabilities": { "optionDescriptors": [
                        { "id": "reasoningEffort", "label": "Reasoning", "type": "select", "options": [
                            { "id": "low", "label": "Low" },
                            { "id": "medium", "label": "Medium", "isDefault": true },
                            { "id": "high", "label": "High" },
                            { "id": "xhigh", "label": "Extra High" }
                        ], "currentValue": "medium" },
                        { "id": "serviceTier", "label": "Service Tier", "type": "select", "options": [
                            { "id": "default", "label": "Standard", "isDefault": true },
                            { "id": "fast", "label": "Fast" }
                        ], "currentValue": "default" }
                    ] }
                }, { "slug": 7 }]
            }),
        ]
    }

    #[test]
    fn nightly_providers_decode_with_every_model_option() {
        let providers = ProviderSummary::list(&nightly_providers());
        assert_eq!(providers.len(), 4);
        let claude = &providers[0];
        assert_eq!(
            (claude.driver.as_str(), claude.label()),
            ("claudeAgent", "Claude")
        );
        assert!(claude.is_picker_ready());
        let opus = claude.model("opus").expect("an alias selects Opus");
        assert!(opus.is_default);
        let ids: Vec<&str> = opus
            .options
            .iter()
            .map(ProviderOptionDescriptor::id)
            .collect();
        assert_eq!(ids, ["effort", "ultracode", "fastMode"]);
        let ProviderOptionDescriptor::Select(effort) = &opus.options[0] else {
            panic!("effort is a select");
        };
        assert!(opus.options[0].is_reasoning());
        assert_eq!(
            effort
                .selectable()
                .map(|choice| choice.id.as_str())
                .collect::<Vec<_>>(),
            ["low", "medium", "high", "xhigh", "max"],
            "ultrathink is typed, never listed"
        );
        assert!(
            matches!(&opus.options[2], ProviderOptionDescriptor::Boolean(fast) if fast.label == "Fast Mode")
        );
        assert!(claude.models[1].is_legacy && claude.models[1].options.is_empty());

        let neon = &providers[1].models[0];
        assert!(
            neon.options[0].is_reasoning(),
            "thought_level is the reasoning control"
        );
        assert_eq!(neon.options[0].value(None), Some(json!("high")));
        assert!(providers[1].supports_runtime_mode("auto"));
        assert!(
            claude.supports_runtime_mode("auto"),
            "no list means every mode"
        );

        let devin = &providers[2];
        assert_eq!(devin.driver, "acpRegistry");
        assert!(
            devin
                .icon_url
                .as_deref()
                .is_some_and(|url| url.ends_with("devin.svg"))
        );
        let swe = &devin.models[0];
        assert_eq!(swe.name, "SWE-2.1");
        assert_eq!(
            swe.options.len(),
            3,
            "a newer server's option kind is skipped"
        );
        assert!(
            matches!(&swe.options[0], ProviderOptionDescriptor::Select(mode) if mode.role.as_deref() == Some("mode"))
        );
        assert!(swe.options[1].is_reasoning());

        let codex = &providers[3];
        assert_eq!(
            codex.models.len(),
            1,
            "a model this client cannot read is skipped"
        );
        assert!(
            codex.is_picker_ready(),
            "a warning after a confirmed sign-in still offers its models"
        );
        assert!(codex.models[0].options[0].is_reasoning());
        assert!(!codex.models[0].options[1].is_reasoning());
    }

    #[test]
    fn option_selections_resolve_every_option_and_apply_a_change() {
        let providers = ProviderSummary::list(&nightly_providers());
        let opus = &providers[0].models[0];
        let defaults = option_selections(&opus.options, None, None);
        assert_eq!(
            Value::Object(defaults.clone()),
            json!({ "effort": "medium" }),
            "untouched switches send nothing"
        );
        let xhigh = option_selections(
            &opus.options,
            Some(&defaults),
            Some(("effort", json!("xhigh"))),
        );
        let fast = option_selections(&opus.options, Some(&xhigh), Some(("fastMode", json!(true))));
        assert_eq!(
            Value::Object(fast),
            json!({ "effort": "xhigh", "fastMode": true })
        );
        let refused = option_selections(
            &opus.options,
            Some(&xhigh),
            Some(("effort", json!("turbo"))),
        );
        assert_eq!(
            Value::Object(refused),
            json!({ "effort": "medium" }),
            "a value the model does not offer falls back to its default"
        );
        let neon = &providers[1].models[0];
        assert_eq!(
            Value::Object(option_selections(
                &neon.options,
                None,
                Some(("thought_level", json!("xhigh")))
            )),
            json!({ "thought_level": "xhigh" })
        );
    }

    #[test]
    fn minimal_and_older_provider_payloads_still_decode() {
        let providers = ProviderSummary::list(&[
            json!({ "instanceId": "devReplay", "models": [{ "slug": "showcase", "name": "Showcase" }] }),
            json!({ "instanceId": "off", "enabled": false, "status": "ready", "models": null }),
        ]);
        assert_eq!(providers.len(), 2);
        assert_eq!(providers[0].label(), "devReplay");
        assert!(providers[0].models[0].options.is_empty());
        assert!(
            !providers[1].is_picker_ready(),
            "a provider turned off offers nothing"
        );
        let settings: ServerSettings = serde_json::from_value(
            json!({ "favorites": [{ "provider": "claudeAgent", "model": "claude-opus-5-5" }] }),
        )
        .unwrap();
        assert_eq!(
            settings.favorites,
            Some(vec![ModelFavorite {
                provider: "claudeAgent".into(),
                model: "claude-opus-5-5".into()
            }])
        );
        let unset: ServerSettings = serde_json::from_value(json!({ "favorites": null })).unwrap();
        assert_eq!(unset.favorites, None);
    }

    #[test]
    fn terminal_open_input_is_camel_case() {
        let input = TerminalOpenInput {
            thread_id: "t".into(),
            terminal_id: "x".into(),
            cwd: "/w".into(),
            cols: Some(100),
            rows: None,
        };
        assert_eq!(
            serde_json::to_value(input).unwrap(),
            json!({"threadId": "t", "terminalId": "x", "cwd": "/w", "cols": 100})
        );
    }

    #[test]
    fn a_history_page_preserves_a_subagent_row_with_null_optional_fields() {
        use crate::store::tests::page_json;

        let mut page = page_json("t1", &["i1"], "user_message", None);
        page["items"][0]["item"] = json!({
            "id": "i1",
            "threadId": "t1",
            "runId": null,
            "nodeId": null,
            "providerThreadId": null,
            "providerTurnId": null,
            "nativeItemRef": null,
            "parentItemId": null,
            "ordinal": 1,
            "status": "completed",
            "title": null,
            "startedAt": null,
            "completedAt": null,
            "updatedAt": "2026-12-07T10:00:00.000Z",
            "type": "subagent",
            "subagentId": "agent-i1",
            "origin": "app_owned",
            "driver": "codex",
            "providerInstanceId": "codex",
            "childThreadId": null,
            "remoteChild": null,
            "prompt": "inspect the thread",
            "progress": null,
            "result": null,
            "promptOmitted": null,
            "resultOmitted": null,
        });
        let page: ThreadHistoryPage =
            serde_json::from_value(page).expect("history page with null optional fields decodes");
        assert_eq!(page.items.len(), 1, "the subagent row is preserved");
        let OrchestrationV2TurnItem::Subagent(item) = &page.items[0].item else {
            panic!("the row stays a subagent item");
        };
        assert!(item.remote_child.is_none());
        assert!(item.progress.is_none());
        assert!(item.prompt_omitted.is_none());
        assert!(item.result_omitted.is_none());
    }

    #[test]
    fn a_history_page_decodes_and_drops_rows_of_unknown_item_types() {
        use crate::store::tests::{page_json, rows_json};
        let mut page = page_json("t1", &["i1", "i2"], "user_message", Some("cur-2"));
        let mut future = rows_json("t1", &["i9"], "user_message").remove(0);
        future["item"]["type"] = json!("hologram");
        page["items"].as_array_mut().unwrap().insert(1, future);
        page["hasEarlierUserMessage"] = json!(true);
        let page: ThreadHistoryPage = serde_json::from_value(page).unwrap();
        let ids: Vec<&str> = page
            .items
            .iter()
            .map(|row| row.source_item_id.as_str())
            .collect();
        assert_eq!(ids, ["i1", "i2"], "a newer server's row type is skipped");
        assert!(page.items.iter().all(|row| row.is_local_to("t1")));
        assert_eq!(page.next_cursor.as_deref(), Some("cur-2"));
        assert!(page.has_more_history && page.has_earlier_user_message && !page.detached);
        assert_eq!(page.subagents, [json!({ "id": "agent-i1" })]);

        let last: ThreadHistoryPage = serde_json::from_value(json!({
            "snapshotSequence": 3, "items": [], "nextCursor": null, "hasMoreHistory": false,
        }))
        .unwrap();
        assert!(last.items.is_empty() && last.next_cursor.is_none() && !last.has_more_history);
        assert!(last.subagents.is_empty(), "optional keys default");

        let mut broken = page_json("t1", &["i1"], "user_message", None);
        broken["items"][0]["item"]["ordinal"] = json!("first");
        assert!(
            serde_json::from_value::<ThreadHistoryPage>(broken).is_err(),
            "a known row must decode in full"
        );
    }
}
