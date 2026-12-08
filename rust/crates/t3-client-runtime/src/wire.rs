//! Client-side wire shapes: what the native client decodes from or sends to the server, built on
//! the `t3-contracts` types wherever the contract already has them.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use t3_contracts::orchestration_v2::{
    OrchestrationProjectShell, OrchestrationV2ShellSnapshot, OrchestrationV2ThreadShell,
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

/// The server settings a native client shows and edits; every other key stays on the server.
/// Missing keys read as the server's defaults (`packages/contracts/src/settings.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerSettings {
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
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            default_runtime_mode: "full-access".to_owned(),
            response_streaming_mode: "paragraph".to_owned(),
            keep_awake_while_agents_work: true,
            enable_provider_update_checks: true,
            continue_threads_after_server_update: true,
            worktrees_directory: String::new(),
        }
    }
}

/// One model a provider offers (`ServerProviderModel`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModel {
    /// The id threads select.
    pub slug: String,
    /// The display name.
    pub name: String,
}

/// One provider instance of `server.getConfig` / `server.refreshProviders`, the fields a client
/// shows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSummary {
    /// The instance threads select.
    pub instance_id: String,
    /// The driver kind.
    #[serde(default)]
    pub driver: String,
    /// The display name.
    #[serde(default)]
    pub display_name: String,
    /// Whether it is turned on.
    #[serde(default)]
    pub enabled: bool,
    /// `ready`, `warning`, `error`, ...
    #[serde(default)]
    pub status: String,
    /// The models it offers.
    #[serde(default)]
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

    /// The display name without its parenthesised suffix (`Replay (dev)` → `Replay`).
    #[must_use]
    pub fn short_name(&self) -> &str {
        let name = if self.display_name.is_empty() {
            self.instance_id.as_str()
        } else {
            self.display_name.as_str()
        };
        name.split(" (").next().unwrap_or(name)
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
}
