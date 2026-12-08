//! Settings and provider config RPCs (lane F3-07).
//!
//! `server.getSettings`, `server.updateSettings`, `server.refreshProviders` and
//! `server.getHostResources` from the `packages/contracts/src/rpc.ts` settings group.
//!
//! The settings live in `<stateDir>/settings.json`, edited atomically. This port has no live
//! provider registry, so `server.refreshProviders` answers with the `Replay (dev)` snapshot
//! `server.getConfig` advertises, plus a `pi` snapshot when the `pi` CLI is installed.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;

use http_body_util::BodyExt;
use serde_json::map::Entry;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use t3_contracts::js::js_trim;
use t3_contracts::server::default_server_settings;
use t3_rpc::server::RpcFailure;
use t3_rpc::server::RpcRouter;
use t3_shared::pure::atomic_write::write_file_string_atomically;

use crate::handlers::ServerContext;
use crate::handlers::dev_replay_providers;
use crate::handlers::now_iso;
use crate::keybindings;
use crate::keybindings::KeybindingsState;
use crate::keybindings::KeybindingsStore;
use crate::keybindings::MAX_KEYBINDING_VALUE_LENGTH;
use crate::keybindings::MAX_KEYBINDING_WHEN_LENGTH;
use crate::keybindings::RawRule as KeybindingsRule;

/// The failures of the settings, provider and host-resource RPCs.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// The settings file could not be read or written.
    #[error("the settings file {path}: {cause}")]
    SettingsIo {
        /// The settings path the operation touched.
        path: PathBuf,
        /// The `ServerSettingsOperation` the TS service records.
        operation: &'static str,
        /// Why the file operation failed.
        cause: std::io::Error,
    },
    /// The payload did not match what the method accepts.
    #[error("invalid request: {message}")]
    Invalid {
        /// What was wrong with the payload.
        message: String,
    },
    /// The keybindings config refused a rule, TS `KeybindingsConfigParseError`.
    #[error("{detail}")]
    Keybindings {
        /// Why the rule was refused.
        detail: String,
        /// The config file the rule would have been written to.
        config_path: PathBuf,
    },
}

impl SettingsError {
    /// The tagged error wire object the RPC failure carries.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        match self {
            Self::SettingsIo {
                path,
                operation,
                cause,
            } => json!({
                "_tag": "ServerSettingsError",
                "settingsPath": path.display().to_string(),
                "operation": operation,
                "message": cause.to_string(),
            }),
            Self::Invalid { message } => json!({
                "_tag": "ServerSettingsError",
                "operation": "normalize",
                "message": message,
            }),
            Self::Keybindings {
                detail,
                config_path,
            } => json!({
                "_tag": "KeybindingsConfigParseError",
                "configPath": config_path.display().to_string(),
                "detail": detail,
            }),
        }
    }
}

impl From<SettingsError> for RpcFailure {
    fn from(error: SettingsError) -> Self {
        Self::Fail(error.to_wire())
    }
}

/// The `server.updateSettings` payload: `ClientServerSettingsPatch` plus the optional
/// `ProviderInstanceMutation`.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSettingsInput {
    /// The settings patch; every present key replaces its top-level settings entry.
    pub patch: Map<String, Value>,
    /// The provider-instance edit TS routes through `updateProviderInstance`.
    ///
    /// `Some(None)` is the explicit JSON `null` the TS schema refuses; `None` is an absent field.
    #[serde(default, deserialize_with = "present_or_null")]
    pub provider_instance_mutation: Option<Option<Value>>,
}

/// Keeps a present JSON `null` apart from an absent key: serde alone folds both into `None`.
fn present_or_null<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<Value>>, D::Error> {
    Ok(Some(serde::Deserialize::deserialize(deserializer)?))
}

/// The `server.refreshProviders` payload; every field is optional in the contract.
#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshProvidersInput {
    /// The instance to refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
    /// The workspace to snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Bypass the caches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fresh: Option<bool>,
    /// Bypass the model caches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_models: Option<bool>,
    /// Answer without providers; the config stream carries the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_catalog_only: Option<bool>,
    /// Refresh the usage limits only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits_only: Option<bool>,
    /// Read the secret references again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload_secrets: Option<bool>,
}

/// The path of the settings file, `<stateDir>/settings.json`.
fn settings_path(ctx: &ServerContext) -> PathBuf {
    ctx.paths.state_dir.join("settings.json")
}

/// The current settings: the embedded defaults with the saved file's keys overlaid.
///
/// A missing or unreadable file answers the defaults, like `serverSettings.ts`'s
/// "failed to parse settings.json, using defaults".
pub(crate) fn current_settings(ctx: &ServerContext) -> Result<Map<String, Value>, SettingsError> {
    let path = settings_path(ctx);
    let mut settings = settings_object(&default_server_settings().map_err(|cause| {
        SettingsError::SettingsIo {
            path: path.clone(),
            operation: "read-file",
            cause: std::io::Error::new(std::io::ErrorKind::InvalidData, cause.to_string()),
        }
    })?)?;
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(Value::Object(saved)) = serde_json::from_str::<Value>(&text)
    {
        settings.extend(saved);
    }
    Ok(settings)
}

/// A `Value` as an object, or an empty one.
fn settings_object(value: &Value) -> Result<Map<String, Value>, SettingsError> {
    match value {
        Value::Object(object) => Ok(object.clone()),
        _ => Err(SettingsError::SettingsIo {
            path: PathBuf::from("settings"),
            operation: "read-file",
            cause: std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the settings value is not an object",
            ),
        }),
    }
}

/// Writes `settings` to `<stateDir>/settings.json` atomically, pretty-printed.
fn write_settings(ctx: &ServerContext, settings: &Map<String, Value>) -> Result<(), SettingsError> {
    let path = settings_path(ctx);
    let encoded =
        serde_json::to_string_pretty(&Value::Object(settings.clone())).map_err(|cause| {
            SettingsError::SettingsIo {
                path: path.clone(),
                operation: "write-settings",
                cause: std::io::Error::new(std::io::ErrorKind::InvalidData, cause.to_string()),
            }
        })?;
    write_file_string_atomically(&path, &format!("{encoded}\n")).map_err(|cause| {
        SettingsError::SettingsIo {
            path: path.clone(),
            operation: "write-settings",
            cause,
        }
    })
}

/// The one lock every settings read-modify-write takes, so two concurrent `server.updateSettings`
/// calls cannot lose each other's keys (`serverSettings.ts`'s `writeSemaphore.withPermits(1)`).
static SETTINGS_WRITE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Runs `work` off the async runtime; the settings file is read and written synchronously.
async fn blocking_settings<T, F>(work: F) -> Result<T, SettingsError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, SettingsError> + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(cause) => Err(SettingsError::SettingsIo {
            path: settings_file(),
            operation: "read-file",
            cause: std::io::Error::other(cause.to_string()),
        }),
    }
}

/// The settings file's path, for error reports that carry no context yet.
fn settings_file() -> PathBuf {
    PathBuf::from("settings.json")
}

/// The shape `ServerSettingsPatch` declares for one top-level patch key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PatchKind {
    /// `Schema.Boolean`.
    Flag,
    /// A trimmed string.
    Text,
    /// `Schema.Array(..)`.
    List,
    /// `Schema.DurationFromMillis` or a number of days.
    Number,
    /// A string literal union such as `idleCompaction`.
    Mode,
    /// `Schema.NullOr(<literal union>)`, such as `environmentIcon`.
    NullableMode,
    /// `Schema.NullOr(<number>)`, such as `sidebarAutoSettleAfterDays`.
    NullableNumber,
    /// `compactIdleThreads`: the pre-`idleCompaction` switch, a mode string or a boolean.
    LegacySwitch,
    /// An object or `null`.
    Object,
    /// A `Schema.Record(..)` of entries, which may be `null` to replace the whole map.
    Record,
    /// The legacy per-project boolean override map.
    LegacyFlagRecord,
    /// The legacy per-project script override map.
    LegacyListRecord,
    /// The legacy `providers` map, whose entries are provider configs.
    ProviderRecord,
}

/// Every top-level key `ServerSettingsPatch` accepts, with the type it declares.
///
/// `ClientServerSettingsPatch` only omits the four theme keys the theme service owns, so a key
/// missing here is one no client may send.
const PATCH_KINDS: &[(&str, PatchKind)] = &[
    ("setModelFavorites", PatchKind::List),
    ("setModelsHidden", PatchKind::List),
    ("setProviderModelOrder", PatchKind::Object),
    ("favorites", PatchKind::Object),
    ("providerModelPreferences", PatchKind::Object),
    ("migrateModelPreferences", PatchKind::Object),
    ("worktreeCleanup", PatchKind::Object),
    ("storageCleanup", PatchKind::Object),
    ("worktreesDirectory", PatchKind::Text),
    ("fastWorktreeCheckout", PatchKind::Flag),
    ("responseStreamingMode", PatchKind::Mode),
    ("agentFeedback", PatchKind::Object),
    ("enableProviderUpdateChecks", PatchKind::Flag),
    ("continueThreadsAfterServerUpdate", PatchKind::Flag),
    ("keepAwakeWhileAgentsWork", PatchKind::Flag),
    ("requireConnectDeviceApproval", PatchKind::Flag),
    ("enableAgentBrowserAccess", PatchKind::Flag),
    ("enablePreviewTunnel", PatchKind::Flag),
    ("cloudSpeechCredentials", PatchKind::Object),
    ("speechModelId", PatchKind::Text),
    ("speechAcceleration", PatchKind::Mode),
    ("speechModelUnloadTimeout", PatchKind::Number),
    ("speechProjectCustomWords", PatchKind::List),
    ("speechPostProcessingModelSelection", PatchKind::Object),
    (
        "projectAgentBrowserAccessOverrides",
        PatchKind::LegacyFlagRecord,
    ),
    ("defaultAutoPull", PatchKind::Flag),
    ("defaultProjectScripts", PatchKind::List),
    ("projectScriptOverrides", PatchKind::LegacyListRecord),
    ("projectAutoPullOverrides", PatchKind::LegacyFlagRecord),
    (
        "projectAgentBrowserAccessOverrides",
        PatchKind::LegacyFlagRecord,
    ),
    ("defaultModelSelection", PatchKind::Object),
    ("defaultRuntimeMode", PatchKind::Mode),
    ("fallbackModelSelection", PatchKind::Object),
    ("projectSettingsOverrides", PatchKind::Record),
    ("enableAgentDeviceAccess", PatchKind::Flag),
    ("enableDeviceSupport", PatchKind::Flag),
    ("deviceOnboardingCompleted", PatchKind::Flag),
    ("githubStarPromptDismissed", PatchKind::Flag),
    ("deviceHosts", PatchKind::Record),
    ("easDeviceHosts", PatchKind::Record),
    ("simlockDeviceHosts", PatchKind::Record),
    ("simlockDeviceHostsEnabled", PatchKind::Flag),
    ("sidebarAutoSettleAfterDays", PatchKind::NullableNumber),
    // The pre-`idleCompaction` switch: a mode string or the old boolean.
    ("compactIdleThreads", PatchKind::LegacySwitch),
    ("idleCompaction", PatchKind::Mode),
    ("sidebarAutoSettleKeepPullRequests", PatchKind::Flag),
    ("sidebarAutoSettleOnMerge", PatchKind::Flag),
    ("autoResumeLimitedThreads", PatchKind::Flag),
    ("snoozeLimitedThreads", PatchKind::Flag),
    ("snoozePresets", PatchKind::List),
    ("hiddenThreadTags", PatchKind::List),
    ("hideTaggedThreads", PatchKind::Flag),
    ("guestSharingEnabled", PatchKind::Flag),
    ("linkedEnvironmentsEnabled", PatchKind::Flag),
    ("workflowsEnabled", PatchKind::Flag),
    ("workflowSkippedRunsKept", PatchKind::Mode),
    ("promptSuggestionsEnabled", PatchKind::Flag),
    ("mcpGatewayEnabled", PatchKind::Flag),
    ("backgroundActivity", PatchKind::Object),
    ("automaticGitFetchInterval", PatchKind::Number),
    ("providerHealthRefreshInterval", PatchKind::Number),
    ("backgroundActivityProfile", PatchKind::Mode),
    ("environmentIcon", PatchKind::NullableMode),
    ("defaultThreadEnvMode", PatchKind::NullableMode),
    ("newWorktreesStartFromOrigin", PatchKind::Flag),
    ("worktreeSubmodules", PatchKind::NullableMode),
    ("addProjectBaseDirectory", PatchKind::Text),
    ("ghqCloneLayout", PatchKind::Flag),
    ("textGenerationModelSelection", PatchKind::Object),
    ("threadTitleInstructions", PatchKind::Text),
    ("branchNamingMode", PatchKind::Mode),
    ("branchNamePrefix", PatchKind::Text),
    ("branchNameInstructions", PatchKind::Text),
    ("removeAgentCreditsOnMerge", PatchKind::Flag),
    ("sourceControlWritingStyle", PatchKind::Object),
    ("sourceControlWriterModelSelection", PatchKind::Object),
    ("reviewGuidesEnabled", PatchKind::Flag),
    ("reviewGuideModelSelection", PatchKind::Object),
    ("reviewGuideInstructions", PatchKind::Text),
    ("pullRequestMergeMethod", PatchKind::NullableMode),
    ("observability", PatchKind::Object),
    ("sourceControlHosts", PatchKind::Record),
    ("offeredSourceControlProviders", PatchKind::Record),
    ("providerInstances", PatchKind::Record),
    ("usageLimitSources", PatchKind::Record),
    ("textGenerators", PatchKind::Record),
    ("secretProviders", PatchKind::Record),
    ("usageHistoryRetentionDays", PatchKind::Number),
    ("usagePriceOverrides", PatchKind::Record),
    ("usageModelAliases", PatchKind::Record),
    ("mcpServers", PatchKind::Record),
    ("disabledSkills", PatchKind::List),
    // A legacy key the scope resolver still reads; its entries are provider configs.
    ("providers", PatchKind::ProviderRecord),
];

/// Checks the patch against the `ServerSettingsPatch` field types before anything is written.
///
/// A key the contract does not declare is refused too: silently dropping it would hide a client
/// typo, and TS drops it because `Schema.Struct` ignores excess properties.
fn validate_patch(patch: &Map<String, Value>) -> Result<(), SettingsError> {
    for (key, value) in patch {
        let Some((_, kind)) = PATCH_KINDS.iter().find(|(name, _)| name == key) else {
            return Err(SettingsError::Invalid {
                message: format!(
                    "the settings patch carries the unknown key {key}; ServerSettingsPatch does not declare it"
                ),
            });
        };
        if !matches_kind(value, *kind) {
            return Err(SettingsError::Invalid {
                message: format!(
                    "the settings patch key {key} must be {}, not {}",
                    kind_description(*kind),
                    json_kind(value)
                ),
            });
        }
    }
    Ok(())
}

/// Whether one patch value carries the type its key declares.
fn matches_kind(value: &Value, kind: PatchKind) -> bool {
    match kind {
        PatchKind::Flag => value.is_boolean(),
        PatchKind::Text | PatchKind::Mode => value.is_string(),
        PatchKind::List => value.is_array(),
        PatchKind::Number => value.is_number(),
        PatchKind::NullableMode => value.is_null() || value.is_string(),
        PatchKind::NullableNumber => value.is_null() || value.is_number(),
        PatchKind::Object | PatchKind::Record => value.is_null() || is_object(value),
        PatchKind::LegacyFlagRecord => {
            is_object(value)
                && value.as_object().is_some_and(|entries| {
                    entries
                        .values()
                        .all(|entry| entry.is_null() || entry.is_boolean())
                })
        }
        PatchKind::LegacyListRecord => {
            is_object(value)
                && value.as_object().is_some_and(|entries| {
                    entries
                        .values()
                        .all(|entry| entry.is_null() || entry.is_array())
                })
        }
        PatchKind::ProviderRecord => {
            is_object(value)
                && value
                    .as_object()
                    .is_some_and(|entries| entries.values().all(is_object))
        }
        PatchKind::LegacySwitch => value.is_string() || value.is_boolean(),
    }
}

/// What the wire value looks like, for the refusal message.
fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// How to describe the type a patch key declares.
fn kind_description(kind: PatchKind) -> &'static str {
    match kind {
        PatchKind::Flag => "a boolean",
        PatchKind::Text => "a string",
        PatchKind::List => "an array",
        PatchKind::Number => "a number",
        PatchKind::Mode => "one of the declared mode strings",
        PatchKind::NullableMode => "one of the declared mode strings or null",
        PatchKind::NullableNumber => "a number or null",
        PatchKind::Object => "an object or null",
        PatchKind::Record => "an object of entries or null",
        PatchKind::LegacyFlagRecord => "an object of booleans or nulls",
        PatchKind::LegacyListRecord => "an object of arrays or nulls",
        PatchKind::ProviderRecord => "an object of provider configs",
        PatchKind::LegacySwitch => "a mode string or a boolean",
    }
}

/// Whether a value is a JSON object; `Predicate.isObject` excludes arrays.
fn is_object(value: &Value) -> bool {
    value.is_object()
}

/// `deepMerge` from `packages/shared/src/Struct.ts`: objects merge key by key, everything else the
/// patch carries replaces what the settings hold.
fn deep_merge(current: &Value, patch: &Value) -> Value {
    if !(is_object(current) && is_object(patch)) {
        return patch.clone();
    }
    let Some(current) = current.as_object() else {
        return patch.clone();
    };
    let Some(patch) = patch.as_object() else {
        return patch.clone();
    };
    let mut next = current.clone();
    for (key, value) in patch {
        match next.entry(key.clone()) {
            Entry::Occupied(mut entry) if is_object(entry.get()) && is_object(value) => {
                let merged = deep_merge(entry.get(), value);
                entry.insert(merged);
            }
            _ => {
                next.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(next)
}

/// `mergeSettingsEntries`: each entry of `patch` replaces its key, and `null` removes it.
fn merge_settings_entries(current: &Value, patch: &Value) -> Value {
    let Some(current) = current.as_object() else {
        return json!({});
    };
    let Some(patch) = patch.as_object() else {
        return Value::Object(current.clone());
    };
    let mut next = current.clone();
    for (id, config) in patch {
        if config.is_null() {
            next.remove(id);
        } else {
            next.insert(id.clone(), config.clone());
        }
    }
    Value::Object(next)
}

/// `pickOverrideKeys`: the entry's known or unknown keys, depending on `known`.
fn pick_override_keys(entry: Option<&Value>, known: bool) -> Map<String, Value> {
    let Some(entries) = entry.and_then(Value::as_object) else {
        return Map::new();
    };
    entries
        .iter()
        .filter(|(key, _)| is_known_override_key(key) == known)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// The project override keys `ProjectSettingsOverrides` declares.
const OVERRIDE_KEYS: [&str; 22] = [
    "enableAgentBrowserAccess",
    "defaultAutoPull",
    "defaultProjectScripts",
    "providerInstanceId",
    "providerInstanceEnabled",
    "textGeneratorInstanceId",
    "textGeneratorEnabled",
    "defaultRuntimeMode",
    "mcpServers",
    "enabledSkills",
    "disabledSkills",
    "sourceControlWritingStyle",
    "threadTitleInstructions",
    "branchNamingMode",
    "branchNamePrefix",
    "branchNameInstructions",
    "removeAgentCreditsOnMerge",
    "speechModelId",
    "speechAcceleration",
    "reviewGuidesEnabled",
    "reviewGuideModelSelection",
    "worktreeKeepWhen",
];

/// Whether one project override key the contract declares.
fn is_known_override_key(key: &str) -> bool {
    OVERRIDE_KEYS.contains(&key)
}

/// `mergeProjectSettingsOverridesPatch`: each project's entry is replaced, keeping the stored
/// `providerInstances` an older client's patch omits.
fn merge_project_settings_overrides(current: &Value, patch: &Value) -> Value {
    let mut next = Map::new();
    if let Some(entries) = current.as_object() {
        for (id, entry) in entries {
            next.insert(id.clone(), entry.clone());
        }
    }
    let Some(patch) = patch.as_object() else {
        return Value::Object(next);
    };
    for (project_id, entry) in patch {
        if entry.is_null() {
            next.remove(project_id);
            continue;
        }
        let stored_provider_instances = next
            .get(project_id)
            .and_then(|stored| stored.get("providerInstances"));
        let mut merged = pick_override_keys(next.get(project_id), false);
        merged.extend(pick_override_keys(Some(entry), true));
        let keeps_stored = entry.get("providerInstances").is_some()
            || stored_provider_instances.is_none_or(Value::is_null);
        if !keeps_stored
            && let Some(stored) = stored_provider_instances
            && !stored.is_null()
        {
            merged.insert("providerInstances".to_owned(), stored.clone());
        }
        next.insert(project_id.clone(), Value::Object(merged));
    }
    Value::Object(next)
}

/// `translateLegacyProjectOverridePatch` folds the three legacy per-project maps into
/// `projectSettingsOverrides`, which canonical entries outrank.
fn translate_legacy_project_override_patch(
    current: &Value,
    patch: &Map<String, Value>,
) -> Map<String, Value> {
    let legacy = [
        (
            "projectAgentBrowserAccessOverrides",
            "enableAgentBrowserAccess",
        ),
        ("projectAutoPullOverrides", "defaultAutoPull"),
        ("projectScriptOverrides", "defaultProjectScripts"),
    ];
    if !legacy.iter().any(|(key, _)| patch.contains_key(*key)) {
        return patch.clone();
    }
    let mut next = patch.clone();
    for (key, _) in legacy {
        next.remove(key);
    }
    let current_entries = current.get("projectSettingsOverrides");
    let mut entries: Map<String, Value> = Map::new();
    if let Some(entries_patch) = patch
        .get("projectSettingsOverrides")
        .and_then(Value::as_object)
    {
        for (id, entry) in entries_patch {
            entries.insert(id.clone(), entry.clone());
        }
    }
    let canonical: Vec<String> = entries.keys().cloned().collect();
    for (legacy_key, override_key) in legacy {
        let Some(map) = patch.get(legacy_key).and_then(Value::as_object) else {
            continue;
        };
        for (project_id, override_value) in map {
            if canonical.iter().any(|id| id == project_id) {
                continue;
            }
            let mut entry = match entries.get(project_id) {
                Some(entry) => entry.as_object().cloned().unwrap_or_default(),
                None => current_entries
                    .and_then(|entries| entries.get(project_id))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
            };
            if override_value.is_null() {
                entry.remove(override_key);
            } else {
                entry.insert(override_key.to_owned(), override_value.clone());
            }
            if entry.is_empty() {
                entries.insert(project_id.clone(), Value::Null);
            } else {
                entries.insert(project_id.clone(), Value::Object(entry));
            }
        }
    }
    next.insert(
        "projectSettingsOverrides".to_owned(),
        Value::Object(entries),
    );
    next
}

/// `globalIdleCompaction`: the mode the saved settings carry, from whichever field sets it.
fn global_idle_compaction(settings: &Value) -> String {
    if let Some(mode) = settings.get("idleCompaction").and_then(Value::as_str) {
        return mode.to_owned();
    }
    match settings.get("compactIdleThreads") {
        Some(Value::String(mode)) => mode.to_owned(),
        Some(Value::Bool(true)) => "beforeCacheExpires".to_owned(),
        _ => "onReturn".to_owned(),
    }
}

/// `patchedIdleCompaction`: the mode a client's patch resolves to.
fn patched_idle_compaction(current: &Value, patch: &Map<String, Value>) -> String {
    if let Some(mode) = patch.get("idleCompaction").and_then(Value::as_str) {
        return mode.to_owned();
    }
    match patch.get("compactIdleThreads") {
        Some(Value::String(mode)) => mode.to_owned(),
        Some(Value::Bool(true)) => "beforeCacheExpires".to_owned(),
        Some(Value::Bool(false)) if global_idle_compaction(current) == "off" => "off".to_owned(),
        Some(Value::Bool(false)) => "onReturn".to_owned(),
        Some(_) | None => global_idle_compaction(current),
    }
}

/// The background-activity presets `backgroundActivitySettings.ts` ships, in milliseconds.
fn background_preset(profile: &str) -> (u64, u64, u64, u64, bool, bool, bool, bool) {
    match profile {
        "performance" => (15_000, 60_000, 30_000, 120_000, true, false, false, false),
        "battery-saver" => (0, 900_000, 60_000, 600_000, true, true, true, true),
        _ => (30_000, 300_000, 30_000, 300_000, true, true, true, false),
    }
}

/// The profile a `backgroundActivity` value resolves to as its base.
fn background_base_profile(settings: &Value) -> String {
    let profile = settings
        .get("profile")
        .and_then(Value::as_str)
        .unwrap_or("balanced");
    if profile == "custom" {
        settings
            .get("baseProfile")
            .and_then(Value::as_str)
            .unwrap_or("balanced")
            .to_owned()
    } else {
        profile.to_owned()
    }
}

/// One resolved background-activity setting set: the two intervals and the four pause flags.
type ResolvedBackground = (u64, u64, u64, u64, bool, bool, bool, bool);

/// `resolveBackgroundActivitySettings` over one `backgroundActivity` value.
fn resolve_background_activity(settings: &Value) -> ResolvedBackground {
    let base = background_base_profile(settings);
    let preset = background_preset(&base);
    let overrides = if settings.get("profile").and_then(Value::as_str) == Some("custom") {
        settings.get("overrides")
    } else {
        None
    };
    // Each override is looked up by its own name: a file's key order carries no meaning.
    let overrides = overrides.and_then(Value::as_object);
    let number = |name: &str, preset: u64| {
        overrides
            .and_then(|overrides| overrides.get(name))
            .and_then(Value::as_u64)
            .unwrap_or(preset)
    };
    let flag = |name: &str, preset: bool| {
        overrides
            .and_then(|overrides| overrides.get(name))
            .and_then(Value::as_bool)
            .unwrap_or(preset)
    };
    (
        number("automaticGitFetchInterval", preset.0),
        number("providerHealthRefreshInterval", preset.1),
        number("hostPowerMonitorActiveInterval", preset.2),
        number("hostPowerMonitorIdleInterval", preset.3),
        flag("pauseWhenHostLocked", preset.4),
        flag("pauseWhenHostLowPower", preset.5),
        flag("pauseWhenClientLowPower", preset.6),
        flag("pauseWhenOnBattery", preset.7),
    )
}

/// `normalizeBackgroundActivitySettings`: a custom value that equals a preset becomes that preset.
fn normalize_background_activity(settings: &Value) -> Value {
    let profile = settings
        .get("profile")
        .and_then(Value::as_str)
        .unwrap_or("balanced");
    if profile != "custom" {
        return json!({ "schemaVersion": 1, "profile": profile, "overrides": {} });
    }
    let resolved = resolve_background_activity(settings);
    let base = background_base_profile(settings);
    for candidate in [&base, "balanced", "performance", "battery-saver"] {
        if background_preset(candidate) == resolved {
            return json!({ "schemaVersion": 1, "profile": candidate, "overrides": {} });
        }
    }
    let preset = background_preset(&base);
    let mut overrides = Map::new();
    let pairs = [
        ("automaticGitFetchInterval", resolved.0, preset.0),
        ("providerHealthRefreshInterval", resolved.1, preset.1),
        ("hostPowerMonitorActiveInterval", resolved.2, preset.2),
        ("hostPowerMonitorIdleInterval", resolved.3, preset.3),
    ];
    for (key, value, preset_value) in pairs {
        if value != preset_value {
            overrides.insert(key.to_owned(), json!(value));
        }
    }
    let flags = [
        ("pauseWhenHostLocked", resolved.4, preset.4),
        ("pauseWhenHostLowPower", resolved.5, preset.5),
        ("pauseWhenClientLowPower", resolved.6, preset.6),
        ("pauseWhenOnBattery", resolved.7, preset.7),
    ];
    for (key, value, preset_value) in flags {
        if value != preset_value {
            overrides.insert(key.to_owned(), json!(value));
        }
    }
    json!({ "schemaVersion": 1, "profile": "custom", "baseProfile": base.clone(), "overrides": overrides })
}

/// `applyServerSettingsPatch`: the saved settings with the patch applied, per
/// `packages/shared/src/serverSettings.ts`.
///
/// Objects merge key by key through [`deep_merge`]; the keys the contract calls out replace whole
/// entries, and `null` inside an entry map removes that entry./// `applyServerSettingsPatch`: the saved settings with the patch applied, per
/// `packages/shared/src/serverSettings.ts`.
///
/// Objects merge key by key through [`deep_merge`]; the keys the contract calls out replace whole
/// entries, and `null` inside an entry map removes that entry.
fn apply_server_settings_patch(
    current: &Value,
    raw_patch: &Map<String, Value>,
) -> Result<Value, SettingsError> {
    let patch = translate_legacy_project_override_patch(current, raw_patch);
    let mut patch_for_merge = patch.clone();
    for key in MERGED_PER_ENTRY.iter().chain(REPLACED_WHOLE.iter()) {
        patch_for_merge.remove(*key);
    }

    let mut next = match deep_merge(current, &Value::Object(patch_for_merge)) {
        Value::Object(object) => object,
        other => {
            return Err(SettingsError::Invalid {
                message: format!(
                    "the merged settings are {}, not an object",
                    json_kind(&other)
                ),
            });
        }
    };
    apply_model_preferences(&mut next, current, &patch);
    apply_replacements(&mut next, current, &patch);
    apply_entry_maps(&mut next, current, &patch);
    apply_background(&mut next, current, &patch);
    derive_legacy_project_overrides(&mut next);
    apply_text_generation_selection(&mut next, current, &patch);
    Ok(Value::Object(next))
}

/// The keys whose entry maps merge per entry, so a `null` entry removes one entry.
const MERGED_PER_ENTRY: [&str; 11] = [
    "usageLimitSources",
    "textGenerators",
    "secretProviders",
    "sourceControlHosts",
    "usagePriceOverrides",
    "usageModelAliases",
    "mcpServers",
    "projectSettingsOverrides",
    "projectAgentBrowserAccessOverrides",
    "projectAutoPullOverrides",
    "projectScriptOverrides",
];

/// The keys the patch replaces wholesale rather than merging into what the file holds.
const REPLACED_WHOLE: [&str; 22] = [
    "setModelFavorites",
    "setModelsHidden",
    "setProviderModelOrder",
    "migrateModelPreferences",
    "worktreeCleanup",
    "backgroundActivity",
    "backgroundActivityProfile",
    "automaticGitFetchInterval",
    "providerHealthRefreshInterval",
    "idleCompaction",
    "compactIdleThreads",
    "textGenerationModelSelection",
    "favorites",
    "providerModelPreferences",
    "defaultModelSelection",
    "fallbackModelSelection",
    "speechPostProcessingModelSelection",
    "defaultProjectScripts",
    "disabledSkills",
    "sourceControlWriterModelSelection",
    "reviewGuideModelSelection",
    "providerInstances",
];

/// Model favorites and the per-provider preference map the patch's set operations build.
fn apply_model_preferences(
    next: &mut Map<String, Value>,
    current: &Value,
    patch: &Map<String, Value>,
) {
    let get = |key: &str| patch.get(key);

    // Model favorites and per-provider preferences, built from the patch's set operations.
    let initial_favorites = first_present([
        get("favorites"),
        current.get("favorites"),
        get("migrateModelPreferences").and_then(|value| value.get("favorites")),
    ]);
    if let Some(changes) = get("setModelFavorites").and_then(Value::as_array) {
        let favorites = initial_favorites
            .and_then(|favorites| favorites.as_array().cloned())
            .unwrap_or_default();
        next.insert(
            "favorites".to_owned(),
            Value::Array(apply_model_favorite_changes(favorites, changes, true)),
        );
    } else if let Some(favorites) = initial_favorites {
        next.insert("favorites".to_owned(), favorites.clone());
    }
    let mut preferences = first_present([
        get("providerModelPreferences"),
        current.get("providerModelPreferences"),
        get("migrateModelPreferences").and_then(|value| value.get("providerModelPreferences")),
    ])
    .cloned()
    .unwrap_or(Value::Null);
    if let Some(changes) = get("setModelsHidden").and_then(Value::as_array)
        && !changes.is_empty()
    {
        let mut updated = preferences.as_object().cloned().unwrap_or_default();
        for change in changes {
            let Some(provider) = change.get("provider").and_then(Value::as_str) else {
                continue;
            };
            let Some(model) = change.get("model").and_then(Value::as_str) else {
                continue;
            };
            let entry = updated
                .get(provider)
                .cloned()
                .unwrap_or_else(|| json!({ "hiddenModels": [], "modelOrder": [] }));
            let mut hidden = entry
                .get("hiddenModels")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            hidden.retain(|kept| kept.as_str() != Some(model));
            if change.get("hidden").and_then(Value::as_bool) == Some(true) {
                hidden.push(Value::String(model.to_owned()));
            }
            let mut object = entry.as_object().cloned().unwrap_or_default();
            object.insert("hiddenModels".to_owned(), Value::Array(hidden));
            updated.insert(provider.to_owned(), Value::Object(object));
        }
        preferences = Value::Object(updated);
    }
    if let Some(order) = get("setProviderModelOrder")
        && let Some(provider) = order.get("provider").and_then(Value::as_str)
    {
        let entry = preferences
            .get(provider)
            .cloned()
            .unwrap_or_else(|| json!({ "hiddenModels": [], "modelOrder": [] }));
        let mut object = entry.as_object().cloned().unwrap_or_default();
        object.insert(
            "modelOrder".to_owned(),
            order
                .get("modelOrder")
                .cloned()
                .unwrap_or_else(|| json!([])),
        );
        let mut updated = preferences.as_object().cloned().unwrap_or_default();
        updated.insert(provider.to_owned(), Value::Object(object));
        preferences = Value::Object(updated);
    }
    next.insert("providerModelPreferences".to_owned(), preferences);
}

/// The keys the patch replaces wholesale, plus the worktree and source-control-host merges.
fn apply_replacements(next: &mut Map<String, Value>, current: &Value, patch: &Map<String, Value>) {
    let get = |key: &str| patch.get(key);

    for key in [
        "defaultModelSelection",
        "fallbackModelSelection",
        "speechPostProcessingModelSelection",
        "defaultProjectScripts",
        "disabledSkills",
        "sourceControlWriterModelSelection",
        "reviewGuideModelSelection",
        "providerInstances",
        "automaticGitFetchInterval",
        "providerHealthRefreshInterval",
        "offeredSourceControlProviders",
    ] {
        if let Some(value) = patch.get(key) {
            next.insert(key.to_owned(), value.clone());
        }
    }

    // A new worktrees directory moves the previous one into the history list.
    if let Some(directory) = get("worktreesDirectory").and_then(Value::as_str)
        && current.get("worktreesDirectory").and_then(Value::as_str) != Some(directory)
    {
        let saved = current
            .get("worktreesDirectory")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut previous = current
            .get("previousWorktreesDirectories")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        previous.retain(|kept| kept.as_str() != Some(directory));
        if !saved.is_empty() && !previous.iter().any(|kept| kept.as_str() == Some(saved)) {
            previous.push(Value::String(saved.to_owned()));
        }
        next.insert(
            "previousWorktreesDirectories".to_owned(),
            Value::Array(previous),
        );
    }

    // A custom `worktreeCleanup` keeps the saved rules it does not restate.
    if let Some(cleanup) = get("worktreeCleanup")
        && !cleanup.is_null()
    {
        if cleanup.get("mode").and_then(Value::as_str) == Some("custom") {
            let storage = next.get("storageCleanup").cloned().unwrap_or(Value::Null);
            let mut rules = Map::new();
            if let Some(storage) = storage.as_object() {
                for (key, value) in storage {
                    if key.starts_with("worktree") {
                        rules.insert(key.clone(), value.clone());
                    }
                }
            }
            if current
                .get("worktreeCleanup")
                .and_then(|value| value.get("mode"))
                == Some(&Value::String("custom".to_owned()))
                && let Some(saved) = current
                    .get("worktreeCleanup")
                    .and_then(|value| value.get("rules"))
                    .and_then(Value::as_object)
            {
                for (key, value) in saved {
                    rules.insert(key.clone(), value.clone());
                }
            }
            if let Some(patched) = cleanup.get("rules").and_then(Value::as_object) {
                for (key, value) in patched {
                    rules.insert(key.clone(), value.clone());
                }
            }
            next.insert(
                "worktreeCleanup".to_owned(),
                json!({ "mode": "custom", "rules": Value::Object(rules) }),
            );
        } else {
            next.insert("worktreeCleanup".to_owned(), cleanup.clone());
        }
    }

    apply_source_control_host_merge(next, current, patch);
}

/// Per host, a patched field replaces the saved one; tokens merge by lowercased host.
fn apply_source_control_host_merge(
    next: &mut Map<String, Value>,
    current: &Value,
    patch: &Map<String, Value>,
) {
    let get = |key: &str| patch.get(key);

    // Per host, a patched field replaces the saved one; tokens merge by lowercased host.
    if let Some(hosts) = get("sourceControlHosts").and_then(Value::as_object) {
        let mut merged = current
            .get("sourceControlHosts")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (kind, fields) in hosts {
            let saved = merged.get(kind).cloned().unwrap_or_else(|| json!({}));
            let mut saved_tokens = Map::new();
            if let Some(tokens) = saved.get("tokens").and_then(Value::as_object) {
                for (host, token) in tokens {
                    saved_tokens.insert(host.trim().to_lowercase(), token.clone());
                }
            }
            let mut entry = saved.as_object().cloned().unwrap_or_default();
            if let Some(fields) = fields.as_object() {
                for (key, value) in fields {
                    if key != "tokens" {
                        entry.insert(key.clone(), value.clone());
                    }
                }
            }
            if let Some(tokens) = fields.get("tokens").and_then(Value::as_object) {
                for (host, token) in tokens {
                    saved_tokens.insert(host.trim().to_lowercase(), token.clone());
                }
                entry.insert("tokens".to_owned(), Value::Object(saved_tokens));
            }
            merged.insert(kind.clone(), Value::Object(entry));
        }
        next.insert("sourceControlHosts".to_owned(), Value::Object(merged));
    }
}

/// The entry maps that merge per key, and the canonical project override entries.
fn apply_entry_maps(next: &mut Map<String, Value>, current: &Value, patch: &Map<String, Value>) {
    let get = |key: &str| patch.get(key);

    // The entry maps merge per key; `null` removes one entry.
    for key in [
        "usageLimitSources",
        "textGenerators",
        "secretProviders",
        "usagePriceOverrides",
        "usageModelAliases",
        "mcpServers",
    ] {
        if let Some(entries) = get(key) {
            let merged = merge_settings_entries(current.get(key).unwrap_or(&Value::Null), entries);
            next.insert(key.to_owned(), merged);
        }
    }
    if let Some(overrides) = get("projectSettingsOverrides") {
        let merged = merge_project_settings_overrides(
            current
                .get("projectSettingsOverrides")
                .unwrap_or(&json!({})),
            overrides,
        );
        let mut kept = Map::new();
        if let Some(entries) = merged.as_object() {
            for (id, entry) in entries {
                if entry.as_object().is_some_and(|entry| !entry.is_empty()) {
                    kept.insert(id.clone(), entry.clone());
                }
            }
        }
        next.insert("projectSettingsOverrides".to_owned(), Value::Object(kept));
    }
}

/// Background activity, the idle-compaction mode and its legacy switch.
fn apply_background(next: &mut Map<String, Value>, current: &Value, patch: &Map<String, Value>) {
    let get = |key: &str| patch.get(key);

    // Background activity merges the patch over the saved value and collapses to a preset when
    // the resolved overrides equal one.
    let saved_background = current_background_activity(current);
    let current_background = normalize_background_activity(&saved_background);
    let background = match get("backgroundActivity") {
        Some(patched) => normalize_background_activity(&deep_merge(&current_background, patched)),
        None => current_background.clone(),
    };
    let mut background = background;
    let legacy_intervals = ["automaticGitFetchInterval", "providerHealthRefreshInterval"]
        .into_iter()
        .filter_map(|key| {
            patch
                .get(key)
                .and_then(Value::as_u64)
                .map(|value| (key, value))
        })
        .collect::<Vec<_>>();
    if !legacy_intervals.is_empty() {
        let mut overrides = background
            .get("overrides")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for (key, value) in legacy_intervals {
            overrides.insert(key.to_owned(), json!(value));
        }
        background = normalize_background_activity(&json!({
            "schemaVersion": 1,
            "profile": "custom",
            "baseProfile": background_base_profile(&background),
            "overrides": overrides,
        }));
    }
    let resolved = resolve_background_activity(&background);
    let base = background_base_profile(&background);
    next.insert("backgroundActivity".to_owned(), background);
    next.insert("automaticGitFetchInterval".to_owned(), json!(resolved.0));
    next.insert(
        "providerHealthRefreshInterval".to_owned(),
        json!(resolved.1),
    );
    next.insert("backgroundActivityProfile".to_owned(), json!(base));

    // The idle-compaction mode, plus the legacy boolean switch clients still read.
    let mode = patched_idle_compaction(current, patch);
    next.insert("idleCompaction".to_owned(), json!(mode));
    next.insert(
        "compactIdleThreads".to_owned(),
        json!(mode == "beforeCacheExpires"),
    );
}

/// The legacy per-project maps derived from the canonical project overrides.
fn derive_legacy_project_overrides(next: &mut Map<String, Value>) {
    // The legacy per-project maps derived from the canonical overrides.
    let overrides = next
        .get("projectSettingsOverrides")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let legacy = [
        (
            "projectAgentBrowserAccessOverrides",
            "enableAgentBrowserAccess",
        ),
        ("projectAutoPullOverrides", "defaultAutoPull"),
        ("projectScriptOverrides", "defaultProjectScripts"),
    ];
    for (key, override_key) in legacy {
        let mut derived = Map::new();
        for (project_id, entry) in &overrides {
            if let Some(value) = entry.get(override_key)
                && !value.is_null()
            {
                derived.insert(project_id.clone(), value.clone());
            }
        }
        next.insert(key.to_owned(), Value::Object(derived));
    }
}

/// The text generation selection, merging instance, model and option list.
fn apply_text_generation_selection(
    next: &mut Map<String, Value>,
    current: &Value,
    patch: &Map<String, Value>,
) {
    let get = |key: &str| patch.get(key);

    // The text generation selection merges the patch's instance, model and option list.
    if let Some(selection) = get("textGenerationModelSelection")
        && is_object(selection)
    {
        let saved = current
            .get("textGenerationModelSelection")
            .cloned()
            .unwrap_or_else(|| json!({ "instanceId": "", "model": "", "options": null }));
        let replaces = selection.get("instanceId").is_some() || selection.get("model").is_some();
        let options = if replaces {
            selection.get("options").cloned().unwrap_or(Value::Null)
        } else {
            merge_model_selection_options(
                saved.get("options").cloned(),
                selection.get("options").cloned(),
            )
        };
        next.insert(
        "textGenerationModelSelection".to_owned(),
        json!({
            "instanceId": selection.get("instanceId").unwrap_or_else(|| saved.get("instanceId").unwrap_or(&Value::Null)),
            "model": selection.get("model").unwrap_or_else(|| saved.get("model").unwrap_or(&Value::Null)),
            "options": options,
        }),
    );
    }
}

/// The first of `values` that is neither absent nor `null`.
fn first_present(values: [Option<&Value>; 3]) -> Option<&Value> {
    values.into_iter().flatten().find(|value| !value.is_null())
}

/// `setModelFavorites`: adds or removes one `{ provider, model }` favorite per change.
fn apply_model_favorite_changes(
    favorites: Vec<Value>,
    changes: &[Value],
    adding: bool,
) -> Vec<Value> {
    let mut favorites = favorites;
    for change in changes {
        let (Some(provider), Some(model)) = (
            change.get("provider").and_then(Value::as_str),
            change.get("model").and_then(Value::as_str),
        ) else {
            continue;
        };
        let favorite = change.get("favorite").and_then(Value::as_bool) == Some(true) && adding;
        if favorite {
            let exists = favorites.iter().any(|favorite| {
                favorite.get("provider").and_then(Value::as_str) == Some(provider)
                    && favorite.get("model").and_then(Value::as_str) == Some(model)
            });
            if !exists {
                favorites.push(json!({ "provider": provider, "model": model }));
            }
        } else {
            favorites.retain(|favorite| {
                !(favorite.get("provider").and_then(Value::as_str) == Some(provider)
                    && favorite.get("model").and_then(Value::as_str) == Some(model))
            });
        }
    }
    favorites
}

/// `mergeModelSelectionOptionsById`: an empty patch list clears the options, a `null` patch keeps
/// the saved ones, otherwise the patch's entries win per id.
fn merge_model_selection_options(current: Option<Value>, patch: Option<Value>) -> Value {
    let Some(patch) = patch else {
        return current.unwrap_or(Value::Null);
    };
    let Some(patch) = patch.as_array() else {
        return current.unwrap_or(Value::Null);
    };
    if patch.is_empty() {
        return Value::Null;
    }
    let mut merged: Vec<(String, Value)> = Vec::new();
    if let Some(current) = current.as_ref().and_then(Value::as_array) {
        for option in current {
            if let Some(id) = option.get("id").and_then(Value::as_str) {
                merged.push((
                    id.to_owned(),
                    option.get("value").cloned().unwrap_or(Value::Null),
                ));
            }
        }
    }
    for option in patch {
        if let Some(id) = option.get("id").and_then(Value::as_str) {
            let value = option.get("value").cloned().unwrap_or(Value::Null);
            match merged.iter_mut().find(|(kept, _)| kept == id) {
                Some((_, kept)) => *kept = value,
                None => merged.push((id.to_owned(), value)),
            }
        }
    }
    Value::Array(
        merged
            .into_iter()
            .map(|(id, value)| json!({ "id": id, "value": value }))
            .collect(),
    )
}

/// The saved `backgroundActivity`, or the defaults' when the file carries none.
fn current_background_activity(current: &Value) -> Value {
    current
        .get("backgroundActivity")
        .cloned()
        .unwrap_or_else(|| json!({ "schemaVersion": 1, "profile": "balanced", "overrides": {} }))
}

/// The saved settings with the patch applied, written back; answers the merged settings.
async fn update_settings(
    ctx: Arc<crate::handlers::ServerContext>,
    input: UpdateSettingsInput,
) -> Result<Value, SettingsError> {
    validate_patch(&input.patch)?;
    let mutation = match input.provider_instance_mutation {
        Some(Some(mutation)) => Some(mutation),
        Some(None) => {
            return Err(SettingsError::Invalid {
                message: "providerInstanceMutation must be an object, not null".to_owned(),
            });
        }
        None => None,
    };
    // The lock covers the whole read-modify-write, so a concurrent update cannot be lost.
    let _write = SETTINGS_WRITE.lock().await;
    let read_ctx = Arc::clone(&ctx);
    let settings = blocking_settings(move || current_settings(&read_ctx)).await?;
    let before_patch: Map<String, Value> = settings.clone();
    let mut settings = apply_server_settings_patch(&Value::Object(settings), &input.patch)?;
    let settings = settings
        .as_object_mut()
        .ok_or_else(|| SettingsError::Invalid {
            message: "the patched settings are not an object".to_owned(),
        })?;

    if let Some(mutation) = mutation {
        apply_provider_instance_mutation(settings, &mutation)?;
    }
    // A patch that echoes the redactions keeps the saved secrets, the way `withEchoedSecretReferences`
    // and `withEchoedObservabilityUrls` do.
    with_echoed_secrets(&before_patch, settings);
    keep_echoed_secret_variables(&before_patch, settings);
    // The saved settings go to the file; the caller only ever sees the redacted ones.
    let answer = Value::Object(redact_settings_for_client(settings));
    let written = settings.clone();
    let write_ctx = Arc::clone(&ctx);
    blocking_settings(move || write_settings(&write_ctx, &written)).await?;
    Ok(answer)
}

/// `withEchoedSecretReferences` and `withEchoedObservabilityUrls` together: an incoming patch that
/// echoes a redacted value keeps what was saved.
fn with_echoed_secrets(saved: &Map<String, Value>, incoming: &mut Map<String, Value>) {
    for path in secret_slot_paths(incoming) {
        let (Some(current), Some(previous)) =
            (slot_value(incoming, &path), slot_value(saved, &path))
        else {
            continue;
        };
        let kept = keep_echoed_secret(previous, current);
        if kept != *current {
            set_slot_value(incoming, &path, kept);
        }
    }
    let Some(observability) = incoming
        .get_mut(OBSERVABILITY_KEY)
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    let previous = saved.get(OBSERVABILITY_KEY);
    for key in OBSERVABILITY_URL_KEYS {
        let (Some(Value::String(url)), Some(Value::String(previous_url))) = (
            observability.get(*key),
            previous.and_then(|previous| previous.get(*key)),
        ) else {
            continue;
        };
        if url == SECRET_REDACTED || redact_configured_url(previous_url) == *url {
            observability.insert((*key).to_owned(), json!(previous_url));
        }
    }
}

/// Whether an echoed secret keeps the saved one: an echoed marker keeps it whole.
fn keep_echoed_secret(saved: &Value, incoming: &Value) -> Value {
    match (saved, incoming) {
        (Value::String(saved_text), Value::String(incoming))
            if incoming == SECRET_REDACTED && !saved_text.is_empty() =>
        {
            saved.clone()
        }
        (Value::Object(_), Value::String(incoming))
            if incoming == SECRET_REDACTED && is_secret_reference(saved) =>
        {
            saved.clone()
        }
        (Value::Object(saved), Value::Object(incoming)) => Value::Object(
            incoming
                .iter()
                .map(|(key, entry)| {
                    let kept = saved.get(key).map_or_else(
                        || entry.clone(),
                        |previous| keep_echoed_secret(previous, entry),
                    );
                    (key.clone(), kept)
                })
                .collect(),
        ),
        (saved, incoming) => {
            let _ = saved;
            incoming.clone()
        }
    }
}
/// Applies a `ProviderInstanceMutation` upsert or remove to `settings.providerInstances`.
fn apply_provider_instance_mutation(
    settings: &mut Map<String, Value>,
    mutation: &Value,
) -> Result<(), SettingsError> {
    let Some(operation) = mutation.get("operation").and_then(Value::as_str) else {
        return Err(SettingsError::Invalid {
            message: "the provider instance mutation has no operation".to_owned(),
        });
    };
    let Some(instance_id) = mutation.get("instanceId").and_then(Value::as_str) else {
        return Err(SettingsError::Invalid {
            message: "the provider instance mutation has no instanceId".to_owned(),
        });
    };
    let instances = settings
        .entry("providerInstances".to_owned())
        .or_insert_with(|| json!({}));
    let Some(instances) = instances.as_object_mut() else {
        return Err(SettingsError::Invalid {
            message: "the saved providerInstances value is not an object".to_owned(),
        });
    };
    match operation {
        "upsert" => {
            let Some(instance) = mutation.get("instance") else {
                return Err(SettingsError::Invalid {
                    message: "the provider instance upsert has no instance".to_owned(),
                });
            };
            instances.insert(instance_id.to_owned(), instance.clone());
            Ok(())
        }
        "remove" => {
            instances.remove(instance_id);
            Ok(())
        }
        other => Err(SettingsError::Invalid {
            message: format!("the provider instance mutation operation {other} is unknown"),
        }),
    }
}

/// The previous `/proc/stat` reading behind `cpuUtilization`.
static CPU_SAMPLE: Mutex<Option<(u64, u64, u128)>> = Mutex::new(None);

/// The share of CPU time busy since the previous reading, `null` without one.
fn cpu_utilization() -> Option<f64> {
    let (idle, total) = read_proc_stat()?;
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    let previous = CPU_SAMPLE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .replace((idle, total, at));
    let (previous_idle, previous_total, previous_at) = previous?;
    if total <= previous_total || idle < previous_idle || at - previous_at > 60_000 {
        return None;
    }
    let delta = total - previous_total;
    let busy_ticks = delta - (idle - previous_idle);
    // Tick deltas stay far below 2^53, so the float casts lose no precision.
    #[allow(clippy::cast_precision_loss)]
    let busy = (busy_ticks as f64) / (delta as f64);
    Some(busy.clamp(0.0, 1.0))
}

/// The host `cpu ` line of `/proc/stat` as (idle, total) jiffies.
fn read_proc_stat() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/stat").ok()?;
    let line = text.lines().find(|line| line.starts_with("cpu "))?;
    let fields: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|field| field.parse().ok())
        .collect();
    if fields.len() < 8 {
        return None;
    }
    // user nice system idle iowait irq softirq steal
    let idle = fields[3] + fields[4];
    let total: u64 = fields.iter().take(8).sum();
    Some((idle, total))
}

/// `MemTotal` and `MemAvailable` from `/proc/meminfo`, in bytes.
fn memory_bytes() -> (u64, u64) {
    let mut total = 0;
    let mut available = 0;
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            let Some((name, rest)) = line.split_once(':') else {
                continue;
            };
            let Some(kib) = rest
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u64>().ok())
            else {
                continue;
            };
            match name {
                "MemTotal" => total = kib * 1024,
                "MemAvailable" => available = kib * 1024,
                _ => {}
            }
        }
    }
    (available, total)
}

/// The number of CPUs the process may use, at least one.
fn cpu_count() -> u64 {
    u64::try_from(std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get))
        .unwrap_or(1)
}

/// The `HostResourcesSnapshot` of this host; the disk fields stay absent, as on older servers.
fn host_resources_snapshot() -> Value {
    let sampled_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        });
    let (available, total) = memory_bytes();
    json!({
        "sampledAt": sampled_at,
        "cpuUtilization": cpu_utilization(),
        "cpuCount": cpu_count(),
        "availableMemoryBytes": available,
        "totalMemoryBytes": total,
    })
}

/// Adds this module's methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let get_settings_ctx = Arc::clone(ctx);
    let update_settings_ctx = Arc::clone(ctx);
    let keybindings_ctx = Arc::clone(ctx);
    let remove_keybindings_ctx = Arc::clone(ctx);
    let text_generators_ctx = Arc::clone(ctx);
    router
        .typed_unary("server.getSettings", move |_context, _payload: Value| {
            let ctx = Arc::clone(&get_settings_ctx);
            async move {
                let settings = blocking_settings(move || current_settings(&ctx)).await?;
                // An older client is answered the redacted settings, as `ws.ts` answers it.
                Ok::<Value, SettingsError>(Value::Object(redact_settings_for_client(&settings)))
            }
        })
        .typed_unary(
            "server.updateSettings",
            move |_context, payload: UpdateSettingsInput| {
                let ctx = Arc::clone(&update_settings_ctx);
                async move { update_settings(ctx, payload).await }
            },
        )
        .typed_unary(
            "server.refreshProviders",
            |_context, _payload: RefreshProvidersInput| async move {
                Ok::<Value, SettingsError>(providers_payload_async().await)
            },
        )
        .typed_unary(
            "server.upsertKeybinding",
            move |_context, payload: UpsertKeybindingInput| {
                let ctx = Arc::clone(&keybindings_ctx);
                async move { upsert_keybinding(&ctx, payload).await }
            },
        )
        .typed_unary(
            "server.removeKeybinding",
            move |_context, payload: KeybindingsRuleInput| {
                let ctx = Arc::clone(&remove_keybindings_ctx);
                async move { remove_keybinding(&ctx, payload).await }
            },
        )
        .typed_unary(
            "server.updateProvider",
            |_context, payload: UpdateProviderInput| async move {
                update_provider(payload).map_err(|error| RpcFailure::Fail(error.to_wire()))
            },
        )
        .typed_unary(
            "server.listTextGeneratorModels",
            move |_context, payload: ListTextGeneratorModelsInput| {
                let ctx = Arc::clone(&text_generators_ctx);
                async move { list_text_generator_models(&ctx, payload).await }
            },
        )
        .typed_unary(
            "server.getHostResources",
            |_context, _payload: Value| async move {
                blocking_settings(|| Ok(host_resources_snapshot())).await
            },
        )
}

/// The `server.upsertKeybinding` payload: `ServerUpsertKeybindingInput`.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertKeybindingInput {
    /// The shortcut text.
    pub key: String,
    /// The command the shortcut runs.
    pub command: String,
    /// The context expression the shortcut is visible under.
    #[serde(default)]
    pub when: Option<String>,
    /// The saved rule this one replaces, in the settings' own spelling.
    #[serde(default)]
    pub replace: Option<KeybindingsRuleInput>,
}

/// The `server.removeKeybinding` payload: `ServerRemoveKeybindingInput`.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeybindingsRuleInput {
    /// The shortcut text.
    pub key: String,
    /// The command the shortcut runs.
    pub command: String,
    /// The context expression the saved rule carries.
    #[serde(default)]
    pub when: Option<String>,
}

/// The `server.updateProvider` payload: `ServerProviderUpdateInput`.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProviderInput {
    /// The provider driver to update.
    pub provider: String,
    /// The version to move to, when the caller names one.
    #[serde(default)]
    pub target_version: Option<String>,
    /// The instance the update targets, when the caller names one.
    #[serde(default)]
    pub instance_id: Option<String>,
}

/// The `server.listTextGeneratorModels` payload: `ListTextGeneratorModelsInput`.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListTextGeneratorModelsInput {
    /// The settings key of the text generator.
    pub id: String,
    /// Unsaved settings to check before saving.
    #[serde(default)]
    pub config: Option<Value>,
    /// Skip the server's cached list.
    #[serde(default)]
    pub refresh: Option<bool>,
    /// Ask a model to answer a tiny prompt; this server refuses.
    #[serde(default)]
    pub test: Option<bool>,
    /// With `test`, the model to try.
    #[serde(default)]
    pub model: Option<String>,
}

/// The reason one text-generator model list could not be fetched.
#[derive(Debug, thiserror::Error)]
#[error("{detail}")]
pub struct TextGeneratorError {
    /// The wording the person who configured the generator sees.
    pub detail: String,
}

impl TextGeneratorError {
    /// The `TextGeneratorError` wire object the RPC failure carries.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        json!({ "_tag": "TextGeneratorError", "detail": self.detail })
    }
}

impl From<TextGeneratorError> for RpcFailure {
    fn from(error: TextGeneratorError) -> Self {
        Self::Fail(error.to_wire())
    }
}

/// The reason a provider update failed.
#[derive(Debug, thiserror::Error)]
pub enum ProviderUpdateError {
    /// The payload did not carry a provider.
    #[error("invalid request: the provider update needs a provider")]
    Invalid,
    /// The provider has no one-click updater, TS `ProviderMaintenanceRunner.updateProvider`.
    #[error("Provider update failed for {provider}: {reason}")]
    Unsupported {
        /// The provider the caller named.
        provider: String,
        /// Why the update cannot run.
        reason: &'static str,
    },
}

impl ProviderUpdateError {
    /// The `ServerProviderUpdateError` wire object the RPC failure carries.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        match self {
            Self::Invalid => json!({
                "_tag": "ServerProviderUpdateError",
                "provider": "",
                "reason": "invalid request: the provider update needs a provider",
            }),
            Self::Unsupported { provider, reason } => json!({
                "_tag": "ServerProviderUpdateError",
                "provider": provider,
                "reason": reason,
            }),
        }
    }
}

impl From<ProviderUpdateError> for RpcFailure {
    fn from(error: ProviderUpdateError) -> Self {
        Self::Fail(error.to_wire())
    }
}

/// The wording every provider without a maintenance capability gets.
const NO_ONE_CLICK_UPDATE: &str = "This provider does not support one-click updates.";
/// The redacted secret the settings layer sends back for a saved key.
const SECRET_REDACTED: &str = "\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}";
/// The settings key the MCP servers live under.
const MCP_SERVERS_KEY: &str = "mcpServers";
/// The settings key the per-project MCP overrides live under.
const PROJECT_OVERRIDES_KEY: &str = "projectSettingsOverrides";
/// The settings key the observability endpoints live under.
const OBSERVABILITY_KEY: &str = "observability";
/// The observability keys `redactServerSettingsForClient` redacts.
const OBSERVABILITY_URL_KEYS: &[&str] = &["otlpTracesUrl", "otlpMetricsUrl", "otlpLogsUrl"];
/// The settings key the cloud speech credentials live under.
const CLOUD_SPEECH_KEY: &str = "cloudSpeechCredentials";
/// The `CloudSpeechCredentials` fields `voiceSecretFields` enumerates.
const CLOUD_SPEECH_PROVIDERS: &[&str] = &["openai", "xai", "openrouter"];
/// The settings key the usage-limit sources live under.
const USAGE_LIMIT_SOURCES_KEY: &str = "usageLimitSources";
/// The settings key the source-control host credentials live under.
const SOURCE_CONTROL_HOSTS_KEY: &str = "sourceControlHosts";
/// The source-control host records `hostCredentialSettingsFields` marks secret.
const SOURCE_CONTROL_SECRET_KEYS: &[&str] = &["tokens", "signIns"];
/// The settings key the EAS device hosts live under.
const EAS_DEVICE_HOSTS_KEY: &str = "easDeviceHosts";
/// The settings key the simlock device hosts live under.
const SIMLOCK_DEVICE_HOSTS_KEY: &str = "simlockDeviceHosts";
/// The settings key a provider instance's own settings live under.
const PROVIDER_INSTANCES_KEY: &str = "providerInstances";
/// The settings key a provider instance's config lives under.
const PROVIDER_INSTANCE_CONFIG_KEY: &str = "config";
/// The `SecretSlotPath` steps of one secret slot: an object key or an array index.
#[derive(Clone, Debug, Eq, PartialEq)]
enum SlotStep {
    /// An object key, as in `textGenerators["local"].apiKey`.
    Key(String),
    /// An array index, as in `easDeviceHosts[0].accessToken`.
    Index(usize),
}

/// Every secret slot the settings hold, the paths `mapSettingsSecrets` enumerates.
#[must_use]
fn secret_slot_paths(settings: &Map<String, Value>) -> Vec<Vec<SlotStep>> {
    let mut slots = Vec::new();
    push_object_slots(
        settings,
        TEXT_GENERATORS_KEY,
        &[("apiKey", vec![SlotStep::Key(String::from("apiKey"))])],
        &mut slots,
    );
    push_object_slots(
        settings,
        SOURCE_CONTROL_HOSTS_KEY,
        &SOURCE_CONTROL_SECRET_KEYS
            .iter()
            .map(|key| (*key, vec![SlotStep::Key((*key).to_owned())]))
            .collect::<Vec<_>>(),
        &mut slots,
    );
    push_object_slots(
        settings,
        CLOUD_SPEECH_KEY,
        // The credential is the entry itself, so the field adds no further step.
        &CLOUD_SPEECH_PROVIDERS
            .iter()
            .map(|provider| (*provider, Vec::new()))
            .collect::<Vec<_>>(),
        &mut slots,
    );
    push_object_slots(
        settings,
        USAGE_LIMIT_SOURCES_KEY,
        &[(
            "managementKey",
            vec![SlotStep::Key(String::from("managementKey"))],
        )],
        &mut slots,
    );
    let instances = settings
        .get(PROVIDER_INSTANCES_KEY)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (id, instance) in instances {
        // `providerSecretFields` keys on the instance's driver.
        let Some(kind) = instance.get("driver").and_then(Value::as_str) else {
            continue;
        };
        if !instance
            .get(PROVIDER_INSTANCE_CONFIG_KEY)
            .is_some_and(Value::is_object)
        {
            continue;
        }
        let fields: &[&str] = match kind {
            "antigravity" => &["apiKey"],
            "opencode" => &["serverPassword"],
            _ => &[],
        };
        for field in fields {
            slots.push(vec![
                SlotStep::Key(PROVIDER_INSTANCES_KEY.to_owned()),
                SlotStep::Key(id.clone()),
                SlotStep::Key(PROVIDER_INSTANCE_CONFIG_KEY.to_owned()),
                SlotStep::Key((*field).to_owned()),
            ]);
        }
    }
    push_array_slots(settings, EAS_DEVICE_HOSTS_KEY, "accessToken", &mut slots);
    push_array_slots(settings, SIMLOCK_DEVICE_HOSTS_KEY, "agentToken", &mut slots);
    slots
}

/// Appends the `{settings[group][id][field]}` slots of every entry of one object-valued group.
fn push_object_slots(
    settings: &Map<String, Value>,
    group: &str,
    fields: &[(&str, Vec<SlotStep>)],
    slots: &mut Vec<Vec<SlotStep>>,
) {
    let Some(entries) = settings.get(group).and_then(Value::as_object) else {
        return;
    };
    for id in entries.keys() {
        for (_, steps) in fields {
            let mut path = vec![SlotStep::Key(group.to_owned()), SlotStep::Key(id.clone())];
            path.extend(steps.iter().cloned());
            slots.push(path);
        }
    }
}

/// Appends the `{settings[group][index][field]}` slots of every entry of one array-valued group.
fn push_array_slots(
    settings: &Map<String, Value>,
    group: &str,
    field: &str,
    slots: &mut Vec<Vec<SlotStep>>,
) {
    let Some(entries) = settings.get(group).and_then(Value::as_array) else {
        return;
    };
    for (index, _) in entries.iter().enumerate() {
        slots.push(vec![
            SlotStep::Key(group.to_owned()),
            SlotStep::Index(index),
            SlotStep::Key(field.to_owned()),
        ]);
    }
}

/// The value at `path`, when the settings hold one.
fn slot_value<'a>(settings: &'a Map<String, Value>, path: &[SlotStep]) -> Option<&'a Value> {
    let mut current: &'a Value = settings.get(path.first()?.key_name()?)?;
    for step in &path[1..] {
        current = match step {
            SlotStep::Key(key) => current.get(key)?,
            SlotStep::Index(index) => current.get(*index)?,
        };
    }
    Some(current)
}

/// The object key a step names, when it is one.
impl SlotStep {
    /// The name of a key step.
    fn key_name(&self) -> Option<&str> {
        match self {
            Self::Key(key) => Some(key),
            Self::Index(_) => None,
        }
    }
}

/// Sets the value at `path`, creating the objects along the way when they are missing.
fn set_slot_value(settings: &mut Map<String, Value>, path: &[SlotStep], value: Value) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    let Some(key) = first.key_name() else { return };
    let entry = settings.entry(key.to_owned()).or_insert_with(|| json!({}));
    let mut current = entry;
    for step in rest {
        match step {
            SlotStep::Key(key) => {
                if !current.is_object() {
                    *current = json!({});
                }
                let Some(object) = current.as_object_mut() else {
                    return;
                };
                let slot = object.entry(key.to_owned()).or_insert_with(|| json!({}));
                current = slot;
            }
            SlotStep::Index(index) => {
                if !current.is_array() {
                    *current = json!([]);
                }
                let Some(array) = current.as_array_mut() else {
                    return;
                };
                if *index >= array.len() {
                    array.resize(index + 1, Value::Null);
                }
                current = &mut array[*index];
            }
        }
    }
    *current = value;
}

/// `redactServerSettingsForClient` for an older client: every secret value becomes
/// [`SECRET_REDACTED`], and every observability endpoint is redacted.
#[must_use]
pub(crate) fn redact_settings_for_client(settings: &Map<String, Value>) -> Map<String, Value> {
    let mut next = settings.clone();
    redact_secret_variables(&mut next);
    for path in secret_slot_paths(&next) {
        let Some(current) = slot_value(&next, &path).cloned() else {
            continue;
        };
        let redacted = redact_secret_value(&current);
        set_slot_value(&mut next, &path, redacted);
    }
    let Some(observability) = next
        .get_mut(OBSERVABILITY_KEY)
        .and_then(Value::as_object_mut)
    else {
        return next;
    };
    for key in OBSERVABILITY_URL_KEYS {
        let Some(Value::String(url)) = observability.get(*key) else {
            continue;
        };
        let redacted = redact_configured_url(url);
        observability.insert((*key).to_owned(), json!(redacted));
    }
    next
}

/// The secret value an older client is shown: a saved secret becomes [`SECRET_REDACTED`], and an
/// empty one stays empty.
fn redact_secret_value(value: &Value) -> Value {
    match value {
        Value::String(secret) => {
            if secret.is_empty() {
                Value::String(String::new())
            } else {
                Value::String(SECRET_REDACTED.to_owned())
            }
        }
        // Older clients decode secret fields as strings, so a reference reads as a saved secret.
        Value::Object(_) if is_secret_reference(value) => Value::String(SECRET_REDACTED.to_owned()),
        Value::Object(record) => Value::Object(
            record
                .iter()
                .map(|(key, entry)| (key.clone(), redact_secret_value(entry)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Whether `value` is a `SecretReference`: a `{provider, reference}` pair rather than a secret.
fn is_secret_reference(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    object
        .get("provider")
        .and_then(Value::as_str)
        .is_some_and(|_| {
            object
                .get("reference")
                .and_then(Value::as_str)
                .is_some_and(|reference| !reference.is_empty())
        })
}

/// `redactConfiguredUrl` from `packages/shared/src/httpObservability.ts`: the userinfo and every
/// query value are replaced. A URL without a scheme is answered unchanged.
#[must_use]
pub(crate) fn redact_configured_url(url: &str) -> String {
    let Some((prefix, after_scheme)) = url.split_once("://") else {
        return url.to_owned();
    };
    let (body, hash) = match after_scheme.split_once('#') {
        Some((before, after)) => (before, format!("#{after}")),
        None => (after_scheme, String::new()),
    };
    let (authority_path, query) = match body.split_once('?') {
        Some((before, after)) => (before, Some(after)),
        None => (body, None),
    };
    let authority_end = authority_path.find('/').unwrap_or(authority_path.len());
    let (authority, path) = authority_path.split_at(authority_end);
    let redacted_authority = match authority.rsplit_once('@') {
        Some((_, host)) => format!("REDACTED:REDACTED@{host}"),
        None => authority.to_owned(),
    };
    let query = query
        .map(redact_query)
        .map_or(String::new(), |query| format!("?{query}"));
    format!("{prefix}://{redacted_authority}{path}{query}{hash}")
}

/// Every query value replaced with `REDACTED`, keys and separators kept.
fn redact_query(query: &str) -> String {
    query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((key, _)) => format!("{key}=REDACTED"),
            None => format!("{pair}=REDACTED"),
        })
        .collect::<Vec<String>>()
        .join("&")
}

/// Calls `visit` with every MCP server variable and provider-instance environment variable, keyed
/// by its site (owner, server, kind, name), the sites `mcpServerSecrets.ts`'s `variableSites` and
/// `mapSettingsSecrets`'s environment mapper walk.
fn for_each_secret_variable(
    settings: &mut Map<String, Value>,
    visit: &mut dyn FnMut(String, &mut Map<String, Value>),
) {
    visit_mcp_servers("env", settings.get_mut(MCP_SERVERS_KEY), visit);
    if let Some(overrides) = settings
        .get_mut(PROJECT_OVERRIDES_KEY)
        .and_then(Value::as_object_mut)
    {
        for (id, entry) in overrides {
            visit_mcp_servers(
                &format!("project:{id}"),
                entry.get_mut(MCP_SERVERS_KEY),
                visit,
            );
        }
    }
    if let Some(instances) = settings
        .get_mut(PROVIDER_INSTANCES_KEY)
        .and_then(Value::as_object_mut)
    {
        for (id, instance) in instances {
            visit_variables(
                &format!("provider-env|{id}"),
                instance.get_mut("environment"),
                visit,
            );
        }
    }
}

/// The MCP servers of one owner (the environment, or one project's overrides).
fn visit_mcp_servers(
    owner: &str,
    servers: Option<&mut Value>,
    visit: &mut dyn FnMut(String, &mut Map<String, Value>),
) {
    for (server, entry) in servers.and_then(Value::as_object_mut).into_iter().flatten() {
        let Some(transport) = entry.get_mut("transport").and_then(Value::as_object_mut) else {
            continue;
        };
        let site = format!("mcp|{owner}|{server}");
        visit_variables(&format!("{site}|env"), transport.get_mut("env"), visit);
        visit_variables(
            &format!("{site}|header"),
            transport.get_mut("headers"),
            visit,
        );
        if let Some(secret) = transport
            .get_mut("oauth")
            .and_then(|oauth| oauth.get_mut("clientSecret"))
            .and_then(Value::as_object_mut)
        {
            visit(format!("{site}|oauth|clientSecret"), secret);
        }
    }
}

/// Each `{name, value, sensitive}` variable of one list, keyed `<site>|<name>`.
fn visit_variables(
    site: &str,
    list: Option<&mut Value>,
    visit: &mut dyn FnMut(String, &mut Map<String, Value>),
) {
    for variable in list
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
    {
        let name = variable
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        visit(format!("{site}|{name}"), variable);
    }
}

/// Whether a variable is marked sensitive.
fn is_sensitive(variable: &Map<String, Value>) -> bool {
    variable.get("sensitive").and_then(Value::as_bool) == Some(true)
}

/// `redactMcpServerSecrets` and the environment half of `redactServerSettingsForClient`: a
/// sensitive variable reaches the client as `{value: "", valueRedacted: true}`.
fn redact_secret_variables(settings: &mut Map<String, Value>) {
    for_each_secret_variable(settings, &mut |_site, variable| {
        if !is_sensitive(variable) {
            if variable.get("value").is_some_and(Value::is_string) {
                variable.remove("valueRedacted");
            }
            return;
        }
        // A secret reference is not itself secret, so it passes through.
        let Some(Value::String(value)) = variable.get("value") else {
            return;
        };
        let stored = !value.is_empty()
            || variable.get("valueRedacted").and_then(Value::as_bool) == Some(true);
        variable.insert("value".to_owned(), json!(""));
        if stored {
            variable.insert("valueRedacted".to_owned(), json!(true));
        }
    });
}

/// `planMcpServerSecrets` for a port that stores secrets inline: an incoming sensitive variable
/// sent back as `{value: "", valueRedacted: true}` keeps the saved value of the same site.
fn keep_echoed_secret_variables(saved: &Map<String, Value>, incoming: &mut Map<String, Value>) {
    let mut stored = std::collections::HashMap::new();
    let mut saved = saved.clone();
    for_each_secret_variable(&mut saved, &mut |site, variable| {
        if is_sensitive(variable)
            && let Some(Value::String(value)) = variable.get("value")
            && !value.is_empty()
        {
            stored.insert(site, value.clone());
        }
    });
    for_each_secret_variable(incoming, &mut |site, variable| {
        let echoed = variable
            .remove("valueRedacted")
            .and_then(|flag| flag.as_bool())
            == Some(true);
        let empty = variable.get("value").and_then(Value::as_str) == Some("");
        if echoed
            && empty
            && is_sensitive(variable)
            && let Some(value) = stored.get(&site)
        {
            variable.insert("value".to_owned(), json!(value));
        }
    });
}

/// How long a text-generator model list may take.
const LIST_MODELS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// The settings key the text generators live under.
const TEXT_GENERATORS_KEY: &str = "textGenerators";
/// How many model lists the server keeps, keyed on `id` and the whole config.
const MODEL_CACHE_LIMIT: usize = 64;

/// One cached model list: the config it was fetched for, and the list.
type ModelCacheEntry = (Value, Vec<Value>);

/// The model-list cache `TextGenerators.make` keeps in a `Ref`, keyed on the generator id.
static MODEL_CACHE: LazyLock<Mutex<std::collections::HashMap<String, ModelCacheEntry>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// The keybinding stores, one per config path, so their write mutexes are shared.
static KEYBINDING_STORES: LazyLock<
    Mutex<std::collections::HashMap<PathBuf, Arc<KeybindingsStore>>>,
> = LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// The store for `path`, created on first use.
fn keybindings_store(path: &PathBuf) -> Arc<KeybindingsStore> {
    let mut stores = KEYBINDING_STORES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(store) = stores.get(path) {
        return Arc::clone(store);
    }
    let store = Arc::new(KeybindingsStore::new(path.clone()));
    stores.insert(path.clone(), Arc::clone(&store));
    store
}

/// A `RawRule` from a payload's fields, trimmed like the contract's `TrimmedString` does.
fn rule_from_input(
    input: &KeybindingsRuleInput,
    ctx: &ServerContext,
) -> Result<KeybindingsRule, SettingsError> {
    let invalid = || SettingsError::Invalid {
        message: "invalid keybinding rule".to_owned(),
    };
    let key = js_trim(&input.key);
    let command = js_trim(&input.command);
    if key.is_empty()
        || command.is_empty()
        || key.encode_utf16().count() > MAX_KEYBINDING_VALUE_LENGTH
        || command.encode_utf16().count() > MAX_KEYBINDING_VALUE_LENGTH
    {
        return Err(invalid());
    }
    // Only a `KeybindingCommand` may be saved: a static command or `script.<id>.run`.
    if !keybindings::is_keybinding_command(command) {
        return Err(keybindings_error(
            ctx,
            &format!("invalid keybinding command: {command}"),
        ));
    }
    let when = match input.when.as_deref().map(js_trim) {
        None => None,
        Some(when) => {
            if when.is_empty() || when.encode_utf16().count() > MAX_KEYBINDING_WHEN_LENGTH {
                return Err(invalid());
            }
            Some(when.to_owned())
        }
    };
    if keybindings::parse_shortcut(key).is_none() {
        return Err(keybindings_error(
            ctx,
            &format!("invalid keybinding shortcut: {key}"),
        ));
    }
    if let Some(when) = &when
        && keybindings::parse_when(when).is_none()
    {
        return Err(keybindings_error(
            ctx,
            &format!("invalid keybinding expression: {when}"),
        ));
    }
    Ok(KeybindingsRule {
        key: key.to_owned(),
        command: command.to_owned(),
        when,
    })
}

/// A `KeybindingsConfigParseError` for `detail`.
fn keybindings_error(ctx: &ServerContext, detail: &str) -> SettingsError {
    SettingsError::Keybindings {
        detail: detail.to_owned(),
        config_path: ctx.paths.keybindings_config_path.clone(),
    }
}

/// The resolved keybindings and issues of the config at `path`, the shape both keybinding RPCs
/// and `server.getConfig` answer with.
fn keybindings_result(state: &KeybindingsState) -> Value {
    json!({ "keybindings": state.keybindings, "issues": state.issues })
}

/// `server.upsertKeybinding`: saves one rule and answers the merged snapshot.
///
/// # Errors
/// [`SettingsError`] for a malformed rule or an unreadable config file.
pub async fn upsert_keybinding(
    ctx: &ServerContext,
    payload: UpsertKeybindingInput,
) -> Result<Value, SettingsError> {
    let rule = rule_from_input(
        &KeybindingsRuleInput {
            key: payload.key.clone(),
            command: payload.command.clone(),
            when: payload.when.clone(),
        },
        ctx,
    )?;
    let replace = match &payload.replace {
        Some(target) => Some(rule_from_input(target, ctx)?),
        None => None,
    };
    let store = keybindings_store(&ctx.paths.keybindings_config_path);
    let state = store
        .upsert(&rule, replace.as_ref())
        .await
        .map_err(|error| keybindings_error(ctx, &error.to_string()))?;
    Ok(keybindings_result(&state))
}

/// `server.removeKeybinding`: drops the rule with the target's identity.
///
/// # Errors
/// [`SettingsError`] for a malformed rule or an unreadable config file.
pub async fn remove_keybinding(
    ctx: &ServerContext,
    payload: KeybindingsRuleInput,
) -> Result<Value, SettingsError> {
    let rule = rule_from_input(&payload, ctx)?;
    let store = keybindings_store(&ctx.paths.keybindings_config_path);
    let state = store
        .remove(&rule)
        .await
        .map_err(|error| keybindings_error(ctx, &error.to_string()))?;
    Ok(keybindings_result(&state))
}

/// `server.updateProvider`: the one-click provider CLI updater, which this port has no
/// maintenance capabilities for, so every provider is refused the way TS refuses one.
///
/// # Errors
/// [`ProviderUpdateError`] always: no provider of this build supports one-click updates.
pub fn update_provider(payload: UpdateProviderInput) -> Result<Value, ProviderUpdateError> {
    if payload.provider.trim().is_empty() {
        return Err(ProviderUpdateError::Invalid);
    }
    Err(ProviderUpdateError::Unsupported {
        provider: payload.provider,
        reason: NO_ONE_CLICK_UPDATE,
    })
}

/// The label the errors name a generator by: its label, else the base URL's host.
fn generator_label(config: &Value) -> String {
    if let Some(label) = config.get("label").and_then(Value::as_str)
        && !label.trim().is_empty()
    {
        return label.trim().to_owned();
    }
    let base_url = config
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (_, rest) = base_url.split_once("://").unwrap_or(("", base_url));
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        String::from("The model API")
    } else {
        authority.to_owned()
    }
}

/// `TextGenerators.listModels`: the model list of one configured text generator.
///
/// # Errors
/// [`TextGeneratorError`] when the generator is gone, unreachable or answers unreadably.
pub async fn list_text_generator_models(
    ctx: &ServerContext,
    payload: ListTextGeneratorModelsInput,
) -> Result<Value, TextGeneratorError> {
    let context = ctx.clone();
    let id = payload.id.clone();
    let unsaved = payload.config.clone();
    let lookup_id = id.clone();
    let config =
        blocking_settings(move || text_generator_config(&context, &lookup_id, unsaved.as_ref()))
            .await
            .map_err(|_| TextGeneratorError {
                detail: "Couldn't read this environment's settings.".to_owned(),
            })?
            .ok_or_else(|| TextGeneratorError {
                detail: String::from("That text generator no longer exists."),
            })?;
    if payload.test == Some(true) {
        return Err(TextGeneratorError {
            detail: String::from("Testing a text generator is not supported by this server yet."),
        });
    }
    let label = generator_label(&config);
    let base_url = config
        .get("baseUrl")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if !base_url.starts_with("http://") {
        return Err(TextGeneratorError {
            detail: if base_url.starts_with("https://") {
                String::from("This server cannot reach HTTPS text generators yet.")
            } else {
                format!("Couldn't reach {label}. Check the base URL and your connection.")
            },
        });
    }
    let fresh = payload.config.is_some() || payload.refresh == Some(true);
    let cache_key = format!("{id}\u{0}{config}");
    if !fresh && let Some(models) = cached_models(&cache_key, &config) {
        return Ok(json!({ "models": models }));
    }
    let api_key = config
        .get("apiKey")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let models = fetch_models(&base_url, &api_key, &label).await?;
    let mut cache = MODEL_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cache.len() >= MODEL_CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(cache_key, (config.clone(), models.clone()));
    drop(cache);
    Ok(json!({ "models": models }))
}

/// The cached list for `cache_key`, when it was fetched for the very same config.
fn cached_models(cache_key: &str, config: &Value) -> Option<Vec<Value>> {
    let cache = MODEL_CACHE.lock().ok()?;
    let (cached_config, models) = cache.get(cache_key)?;
    (cached_config == config).then(|| models.clone())
}

/// The saved generator `id`, with an unsaved `config`'s redacted key kept for the saved URL.
fn text_generator_config(
    ctx: &ServerContext,
    id: &str,
    config: Option<&Value>,
) -> Result<Option<Value>, SettingsError> {
    let settings = current_settings(ctx)?;
    let saved = settings
        .get(TEXT_GENERATORS_KEY)
        .and_then(Value::as_object)
        .and_then(|generators| generators.get(id))
        .cloned();
    let Some(config) = config else {
        return Ok(saved);
    };
    let Some(saved) = saved else {
        return Ok(Some(config.clone()));
    };
    let redacted = config.get("apiKey").and_then(Value::as_str) == Some(SECRET_REDACTED);
    if !redacted {
        return Ok(Some(config.clone()));
    }
    // The saved key goes only to the endpoint it was saved for.
    let mut merged = config.clone();
    let api_key = if saved.get("baseUrl") == config.get("baseUrl") {
        saved.get("apiKey").cloned().unwrap_or(Value::Null)
    } else {
        Value::String(String::new())
    };
    if let Some(object) = merged.as_object_mut() {
        object.insert("apiKey".to_owned(), api_key);
    }
    Ok(Some(merged))
}

/// The OpenAI-compatible `GET {baseUrl}/models`, as `textGeneratorDrivers.ts` sends it.
///
/// The whole request, including the body read, runs under `LIST_MODELS_TIMEOUT`, and the body is
/// capped at `MAX_MODELS_BODY_BYTES`.
///
/// # Errors
/// [`TextGeneratorError`] when the endpoint is unreachable, refuses the key or answers
/// unreadably.
async fn fetch_models(
    base_url: &str,
    api_key: &str,
    label: &str,
) -> Result<Vec<Value>, TextGeneratorError> {
    fetch_models_timed(base_url, api_key, label, LIST_MODELS_TIMEOUT).await
}

/// [`fetch_models`] with an injectable timeout, so the tests can assert the cap without waiting.
async fn fetch_models_timed(
    base_url: &str,
    api_key: &str,
    label: &str,
    timeout: std::time::Duration,
) -> Result<Vec<Value>, TextGeneratorError> {
    match tokio::time::timeout(timeout, fetch_models_inner(base_url, api_key, label)).await {
        Ok(result) => result,
        Err(_) => Err(TextGeneratorError {
            detail: format!("{label} took too long to respond."),
        }),
    }
}

/// The request itself: `GET {baseUrl}/models` with an optional bearer token.
async fn fetch_models_inner(
    base_url: &str,
    api_key: &str,
    label: &str,
) -> Result<Vec<Value>, TextGeneratorError> {
    let url = models_endpoint(base_url);
    let mut builder = hyper::Request::builder()
        .method(hyper::Method::GET)
        .uri(url)
        .header("accept", "application/json");
    if !api_key.is_empty() {
        builder = builder.header("authorization", format!("Bearer {api_key}"));
    }
    let request = builder
        .body(http_body_util::Full::<bytes::Bytes>::new(
            bytes::Bytes::new(),
        ))
        .map_err(|_| unreachable_error(label))?;
    let client = hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new())
        .build(hyper_util::client::legacy::connect::HttpConnector::new());
    let response = client
        .request(request)
        .await
        .map_err(|_| unreachable_error(label))?;
    let status = response.status().as_u16();
    let body = http_body_util::Limited::new(response.into_body(), MAX_MODELS_BODY_BYTES);
    let Ok(collected) = body.collect().await else {
        return Err(over_capacity_error(label));
    };
    let bytes = collected.to_bytes();
    // The status is checked before the body is parsed: a plain-text 401 carries no `error` object.
    if !(200..300).contains(&status) {
        let message = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|body| {
                body.get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
                    .map(String::from)
            });
        return Err(TextGeneratorError {
            detail: describe_status(label, status, message.as_deref()),
        });
    }
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| unreadable_error(label))?;
    Ok(read_models(&body))
}

/// `endpoint(connection, "/models")`: drops the query and the hash, then appends `/models`.
///
/// The settings schema accepts a trailing empty `?` or `#`, so both are dropped before the
/// trailing slashes go.
#[must_use]
pub(crate) fn models_endpoint(base_url: &str) -> String {
    let without_trailer = match base_url.find(['?', '#']) {
        Some(cut) => &base_url[..cut],
        None => base_url,
    };
    format!("{}/models", without_trailer.trim_end_matches('/'))
}

/// The cap on a model list's body, so a stalled or hostile peer cannot exhaust the server.
const MAX_MODELS_BODY_BYTES: usize = 4 * 1024 * 1024;

/// The wording an over-cap model list gets.
fn over_capacity_error(label: &str) -> TextGeneratorError {
    TextGeneratorError {
        detail: format!("{label} returned a reply too large for T3 Code to read."),
    }
}

/// `sortModels(list.data.flatMap(readModel))`.
fn read_models(body: &Value) -> Vec<Value> {
    let mut models: Vec<Value> = body
        .get("data")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    let id = js_trim(entry.get("id")?.as_str()?);
                    if id.is_empty() {
                        return None;
                    }
                    let name = entry
                        .get("name")
                        .and_then(Value::as_str)
                        .map(js_trim)
                        .filter(|name| !name.is_empty())
                        .unwrap_or(id);
                    Some(json!({ "id": id, "name": name }))
                })
                .collect()
        })
        .unwrap_or_default();
    models.sort_by(|left, right| {
        left.get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .cmp(right.get("id").and_then(Value::as_str).unwrap_or_default())
    });
    models
}

/// `describeStatus`, whose message is cut to `MAX_ERROR_DETAIL_LENGTH` UTF-16 units.
fn describe_status(label: &str, status: u16, message: Option<&str>) -> String {
    let reason = match status {
        401 | 403 => "rejected the API key",
        404 => "couldn't find that model or endpoint",
        429 => "is rate-limiting requests",
        _ => return format!("{label} returned HTTP {status}."),
    };
    match message.map(js_trim).filter(|message| !message.is_empty()) {
        Some(message) => format!("{label} {reason}: {}", truncate_utf16(message)),
        None => format!("{label} {reason}."),
    }
}

/// `MAX_ERROR_DETAIL_LENGTH` from `textGeneratorDrivers.ts`, in UTF-16 units.
const MAX_ERROR_DETAIL_LENGTH: usize = 300;

/// `String.prototype.slice(0, MAX_ERROR_DETAIL_LENGTH)` over a UTF-16 string.
fn truncate_utf16(text: &str) -> String {
    let mut taken = 0usize;
    let mut units = 0usize;
    while let Some(character) = text[taken..].chars().next() {
        // One UTF-16 unit below U+10000, two above.
        let size = if u32::from(character) > 0xFFFF { 2 } else { 1 };
        if units + size > MAX_ERROR_DETAIL_LENGTH {
            break;
        }
        units += size;
        taken += character.len_utf8();
    }
    text[..taken].to_owned()
}

/// The wording a request that never landed gets.
fn unreachable_error(label: &str) -> TextGeneratorError {
    TextGeneratorError {
        detail: format!("Couldn't reach {label}. Check the base URL and your connection."),
    }
}

/// The wording an unreadable reply gets.
fn unreadable_error(label: &str) -> TextGeneratorError {
    TextGeneratorError {
        detail: format!("{label} returned a reply T3 Code couldn't read."),
    }
}

/// How long `pi --version` may take before `server.refreshProviders` gives up on it.
const PI_VERSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The provider snapshots, read off the blocking pool: `pi --version` is a process launch.
async fn providers_payload_async() -> Value {
    match tokio::time::timeout(
        PI_VERSION_TIMEOUT,
        blocking_settings(|| Ok(providers_payload())),
    )
    .await
    {
        Ok(Ok(payload)) => payload,
        _ => json!({ "providers": dev_replay_providers() }),
    }
}

/// The provider snapshots `server.refreshProviders` answers with.
fn providers_payload() -> Value {
    let mut providers = dev_replay_providers();
    if let Some(snapshot) = pi_provider_snapshot() {
        providers.push(snapshot);
    }
    json!({ "providers": providers })
}

/// The `pi` snapshot `server.refreshProviders` adds when `pi --version` succeeds, shaped like the
/// `Replay (dev)` one; `None` when `pi` is not on `PATH`.
fn pi_provider_snapshot() -> Option<Value> {
    let output = std::process::Command::new("pi")
        .arg("--version")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let reported = String::from_utf8_lossy(&output.stdout);
    let version = js_trim(&reported);
    if version.is_empty() {
        return None;
    }
    Some(json!({
        "instanceId": "pi",
        "driver": "pi",
        "displayName": "pi",
        "enabled": true,
        "installed": true,
        "version": version,
        "status": "ready",
        "auth": { "status": "unknown" },
        "checkedAt": now_iso().unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned()),
        "models": [],
        "slashCommands": [],
        "skills": [],
    }))
}
#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::handlers::rpc_router;
    use crate::test_support::{call, test_context};

    use super::*;

    /// The served settings methods.
    const METHODS: [&str; 8] = [
        "server.getSettings",
        "server.updateSettings",
        "server.refreshProviders",
        "server.getHostResources",
        "server.upsertKeybinding",
        "server.removeKeybinding",
        "server.updateProvider",
        "server.listTextGeneratorModels",
    ];

    /// Settings-group methods that stay unserved until their dependencies are ported.
    const UNSERVED: [&str; 0] = [];

    #[test]
    fn every_settings_method_is_registered() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let methods = router.methods();
        assert!(
            METHODS.iter().all(|method| methods.contains(method)),
            "case the served settings methods register, got {methods:?}"
        );
        assert!(
            UNSERVED.iter().all(|method| !methods.contains(method)),
            "case the unported methods stay unserved (fail closed), got {methods:?}"
        );
    }

    #[tokio::test]
    async fn get_settings_answers_defaults_without_a_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let value = call(&router, "server.getSettings", json!({}))
            .await
            .expect("get settings");
        let defaults = default_server_settings().expect("embedded defaults");
        assert_eq!(
            value, defaults,
            "case a missing settings.json answers the embedded defaults"
        );
    }

    #[tokio::test]
    async fn update_settings_merges_and_persists_the_patch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let value = call(
            &router,
            "server.updateSettings",
            json!({ "patch": { "branchNamePrefix": "dark", "environmentIcon": "server" } }),
        )
        .await
        .expect("update settings");
        assert_eq!(
            value["branchNamePrefix"], "dark",
            "case the patch key lands in the reply"
        );
        assert_eq!(
            value["environmentIcon"], "server",
            "case a nullable literal"
        );
        let path = ctx.paths.state_dir.join("settings.json");
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read settings.json"))
                .expect("parse settings.json");
        assert_eq!(
            saved["branchNamePrefix"], "dark",
            "case the patch persists to settings.json"
        );
        let again = call(&router, "server.getSettings", json!({}))
            .await
            .expect("get settings");
        assert_eq!(
            again["branchNamePrefix"], "dark",
            "case the saved patch survives a re-read"
        );
    }

    #[tokio::test]
    async fn update_settings_deep_merges_nested_patches() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let path = ctx.paths.state_dir.join("settings.json");
        std::fs::create_dir_all(&ctx.paths.state_dir).expect("state dir");
        std::fs::write(
            &path,
            json!({
                "providers": {
                    "codex": { "enabled": true, "binaryPath": "/opt/codex" },
                    "claudeAgent": { "enabled": true, "binaryPath": "/opt/claude" },
                },
                "storageCleanup": { "worktreeAfterDays": 9, "logsAfterDays": 11 },
                "providerInstances": { "devReplay": { "driver": "acpRegistry" } },
            })
            .to_string(),
        )
        .expect("seed settings.json");
        let router = rpc_router(&ctx);
        for patch in [
            json!({ "providers": { "codex": { "enabled": false } } }),
            json!({ "storageCleanup": { "logsAfterDays": 14 } }),
        ] {
            call(&router, "server.updateSettings", json!({ "patch": patch }))
                .await
                .expect("update settings");
        }
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("parse");
        assert_eq!(saved["providers"]["codex"]["enabled"], json!(false));
        assert_eq!(
            saved["providers"]["codex"]["binaryPath"],
            json!("/opt/codex")
        );
        assert_eq!(
            saved["providers"]["claudeAgent"]["binaryPath"],
            json!("/opt/claude")
        );
        assert_eq!(saved["storageCleanup"]["worktreeAfterDays"], json!(9));
        assert_eq!(saved["storageCleanup"]["logsAfterDays"], json!(14));
        assert_eq!(
            saved["providerInstances"]["devReplay"]["driver"],
            json!("acpRegistry")
        );
    }

    #[tokio::test]
    async fn malformed_patches_and_null_mutations_never_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let path = ctx.paths.state_dir.join("settings.json");
        std::fs::create_dir_all(&ctx.paths.state_dir).expect("state dir");
        std::fs::write(&path, "{\"keepAwakeWhileAgentsWork\":true}\n").expect("seed");
        let router = rpc_router(&ctx);
        for (case, payload) in [
            (
                "providers not an object",
                json!({ "patch": { "providers": "not-an-object" } }),
            ),
            (
                "a boolean as a string",
                json!({ "patch": { "keepAwakeWhileAgentsWork": "yes" } }),
            ),
            ("an undeclared key", json!({ "patch": { "theme": 99_999 } })),
            (
                "a client-omitted theme key",
                json!({ "patch": { "defaultThemeSetAt": "x" } }),
            ),
            (
                "a null mutation",
                json!({ "patch": {}, "providerInstanceMutation": null }),
            ),
        ] {
            assert!(
                call(&router, "server.updateSettings", payload)
                    .await
                    .is_err(),
                "case {case}"
            );
        }
        assert_eq!(
            std::fs::read_to_string(&path).expect("read"),
            "{\"keepAwakeWhileAgentsWork\":true}\n",
            "case settings.json is untouched"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_updates_never_lose_a_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = Arc::new(rpc_router(&ctx));
        let keys = [
            "fastWorktreeCheckout",
            "enableProviderUpdateChecks",
            "ghqCloneLayout",
            "removeAgentCreditsOnMerge",
            "promptSuggestionsEnabled",
            "githubStarPromptDismissed",
            "hideTaggedThreads",
            "defaultAutoPull",
        ];
        let mut tasks = tokio::task::JoinSet::new();
        for key in keys {
            let router = Arc::clone(&router);
            tasks.spawn(async move {
                call(
                    &router,
                    "server.updateSettings",
                    json!({ "patch": { key: "unset" } }),
                )
                .await
                .err()
                .map(|_| ())
                .expect("case a string is refused for a flag");
                call(
                    &router,
                    "server.updateSettings",
                    json!({ "patch": { key: true } }),
                )
                .await
                .expect("update settings");
            });
        }
        while let Some(joined) = tasks.join_next().await {
            joined.expect("the update task");
        }
        let saved: Value = serde_json::from_str(
            &std::fs::read_to_string(ctx.paths.state_dir.join("settings.json")).expect("read"),
        )
        .expect("parse");
        for key in keys {
            assert_eq!(saved[key], json!(true), "case {key} survived");
        }
    }

    #[tokio::test]
    async fn update_settings_applies_provider_instance_mutations() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let value = call(
            &router,
            "server.updateSettings",
            json!({
                "patch": {},
                "providerInstanceMutation": {
                    "operation": "upsert",
                    "instanceId": "devReplay",
                    "instance": { "driver": "acpRegistry", "enabled": false }
                }
            }),
        )
        .await
        .expect("update settings");
        assert_eq!(
            value["providerInstances"]["devReplay"]["enabled"], false,
            "case the mutation upserts the provider instance"
        );
        let removed = call(
            &router,
            "server.updateSettings",
            json!({
                "patch": {},
                "providerInstanceMutation": { "operation": "remove", "instanceId": "devReplay" }
            }),
        )
        .await
        .expect("remove instance");
        assert!(
            removed["providerInstances"]
                .get("devReplay")
                .is_none_or(Value::is_null),
            "case the mutation removes the provider instance"
        );
    }

    #[tokio::test]
    async fn host_resources_answers_a_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let value = call(&router, "server.getHostResources", json!({}))
            .await
            .expect("host resources");
        assert!(
            value["sampledAt"]
                .as_u64()
                .is_some_and(|at| at > 1_700_000_000_000),
            "case sampledAt is a real instant, got {}",
            value["sampledAt"]
        );
        assert!(
            value["cpuCount"].as_u64().is_some_and(|count| count >= 1),
            "case cpuCount counts at least one CPU"
        );
        assert!(
            value["cpuUtilization"].is_null() || value["cpuUtilization"].as_f64().is_some(),
            "case cpuUtilization is null or a number"
        );
    }

    #[tokio::test]
    async fn provider_rpcs_answer_the_replay_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        for (method, payload) in [("server.refreshProviders", json!({}))] {
            let value = call(&router, method, payload)
                .await
                .expect("provider payload");
            assert_eq!(
                value["providers"][0]["instanceId"], "devReplay",
                "case {method} answers the devReplay snapshot"
            );
            assert_eq!(
                value["providers"][0]["displayName"], "Replay (dev)",
                "case {method} carries the replay display name"
            );
        }
    }

    #[test]
    fn the_config_value_advertises_the_replay_provider() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let actual = serde_json::to_value(&ctx.config.providers).expect("encode providers");
        let providers = actual.as_array().expect("providers is an array");
        assert_eq!(providers.len(), 1, "case one provider advertises");
        let provider = &providers[0];
        assert_eq!(
            provider["instanceId"], "devReplay",
            "case the provider is the replay instance"
        );
        // The TS `ServerProvider` schema field order; compared as strings so the key order is
        // checked, not just the values.
        let expected = json!([{
            "instanceId": "devReplay",
            "driver": "acpRegistry",
            "displayName": "Replay (dev)",
            "enabled": true,
            "installed": true,
            "version": null,
            "status": "ready",
            "auth": { "status": "unknown" },
            "checkedAt": provider["checkedAt"],
            "models": provider["models"],
            "slashCommands": [],
            "skills": [],
        }]);
        let slugs: Vec<&str> = provider["models"]
            .as_array()
            .expect("models")
            .iter()
            .filter_map(|model| model["slug"].as_str())
            .collect();
        assert_eq!(
            slugs,
            [
                "showcase",
                "todo-list",
                "approval",
                "question",
                "multi-turn",
                "command-output",
                "bench-heavy",
                "bench-stream"
            ],
            "case the replay scenarios are the models"
        );
        assert!(
            provider["checkedAt"].is_string(),
            "case the provider carries a checkedAt timestamp"
        );
        assert_eq!(
            serde_json::to_string(&expected).expect("encode expected"),
            serde_json::to_string(&ctx.config.providers).expect("encode providers"),
            "case server.getConfig carries the providers value in the TS ServerProvider order"
        );
    }

    #[test]
    fn proc_readings_never_panic() {
        let (available, total) = memory_bytes();
        assert!(total >= available, "case available memory fits the total");
        let (idle, total_jiffies) = read_proc_stat().unwrap_or((0, 0));
        assert!(idle <= total_jiffies, "case idle jiffies fit the total");
    }

    #[tokio::test]
    async fn refresh_providers_adds_a_pi_snapshot_only_when_pi_is_installed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let value = call(&router, "server.refreshProviders", json!({}))
            .await
            .expect("refresh providers");
        let providers = value["providers"].as_array().cloned().unwrap_or_default();
        assert!(
            providers
                .iter()
                .any(|provider| provider["instanceId"] == json!("devReplay")),
            "case the replay snapshot survives, got {value}"
        );
        let installed = std::process::Command::new("pi")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success());
        let pi = providers
            .iter()
            .find(|provider| provider["driver"] == json!("pi"));
        assert_eq!(
            pi.is_some(),
            installed,
            "case a `pi` snapshot only when the CLI is installed, got {value}"
        );
        if let Some(pi) = pi {
            let reported_output = std::process::Command::new("pi")
                .arg("--version")
                .output()
                .expect("case `pi --version` runs");
            let reported = String::from_utf8_lossy(&reported_output.stdout);
            assert!(
                pi["version"] == json!(js_trim(&reported)),
                "case the snapshot carries the CLI's own version, got {pi}"
            );
            assert_eq!(pi["status"], json!("ready"), "case the snapshot is ready");
            assert!(
                !pi["checkedAt"].as_str().unwrap_or_default().is_empty(),
                "case the snapshot is stamped, got {pi}"
            );
        }
    }

    /// The settings file of `dir`, as `current_settings` reads it.
    fn write_settings(dir: &std::path::Path, settings: &Value) {
        write_file_string_atomically(
            &dir.join("settings.json"),
            &serde_json::to_string_pretty(settings).expect("settings serialize"),
        )
        .expect("write settings.json");
    }

    /// The `textGenerators` entry a model-list test configures.
    fn generator(base_url: &str) -> Value {
        json!({ "openai": {
            "kind": "openaiCompatible",
            "label": "Local API",
            "baseUrl": base_url,
            "apiKey": "secret",
            "enabled": true,
        } })
    }

    #[tokio::test]
    async fn upsert_then_remove_a_keybinding_round_trips_the_config_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let path = ctx.paths.keybindings_config_path.clone();
        let upserted = call(
            &router,
            "server.upsertKeybinding",
            json!({ "key": "shift+mod+p", "command": "script.build-1.run", "when": "worktree" }),
        )
        .await
        .expect("upsert keybinding");
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read config"))
                .expect("parse config");
        assert_eq!(
            saved[0]["key"],
            json!("shift+mod+p"),
            "case the rule is saved"
        );
        assert!(
            upserted["keybindings"].as_array().is_some_and(|rules| rules
                .iter()
                .any(|rule| rule["command"] == json!("script.build-1.run"))),
            "case the reply carries the merged snapshot"
        );
        let removed = call(
            &router,
            "server.removeKeybinding",
            json!({ "key": "mod+shift+p", "command": "script.build-1.run", "when": "worktree" }),
        )
        .await
        .expect("remove keybinding");
        assert!(
            removed["keybindings"].as_array().is_some_and(|rules| rules
                .iter()
                .all(|rule| rule["command"] != json!("script.build-1.run"))),
            "case removing by a parse-equal spelling drops the rule"
        );
        assert!(
            removed["keybindings"]
                .as_array()
                .is_some_and(|rules| rules.len() > 1),
            "case the defaults survive the removal"
        );
    }

    #[tokio::test]
    async fn upsert_keybinding_refuses_a_shortcut_the_parser_rejects() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let failure = call(
            &router,
            "server.upsertKeybinding",
            json!({ "key": "not+a+shortcut", "command": "chat.new" }),
        )
        .await
        .expect_err("an unparseable shortcut is refused");
        assert_eq!(
            failure,
            RpcFailure::Fail(json!({
                "_tag": "KeybindingsConfigParseError",
                "configPath": ctx.paths.keybindings_config_path.display().to_string(),
                "detail": "invalid keybinding shortcut: not+a+shortcut",
            })),
            "case the refusal carries the config path, got {failure:?}"
        );
        assert!(
            !ctx.paths.keybindings_config_path.exists(),
            "case nothing was written"
        );
    }

    /// A command outside `STATIC_KEYBINDING_COMMANDS` and `script.<id>.run` is refused, and the
    /// config file is left alone.
    #[tokio::test]
    async fn upsert_keybinding_refuses_a_command_the_contract_does_not_know() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        for command in ["thread.new", "shell.execute", "script.Build.run", "script."] {
            let failure = call(
                &router,
                "server.upsertKeybinding",
                json!({ "key": "mod+k", "command": command }),
            )
            .await
            .expect_err("an unknown command is refused");
            assert_eq!(
                failure,
                RpcFailure::Fail(json!({
                    "_tag": "KeybindingsConfigParseError",
                    "configPath": ctx.paths.keybindings_config_path.display().to_string(),
                    "detail": format!("invalid keybinding command: {command}"),
                })),
                "case the refusal for {command}, got {failure:?}"
            );
            assert!(
                !ctx.paths.keybindings_config_path.exists(),
                "case {command} wrote nothing"
            );
        }
        // A `script.<id>.run` the contract accepts is saved.
        let saved = call(
            &router,
            "server.upsertKeybinding",
            json!({ "key": "mod+shift+b", "command": "script.build-1.run" }),
        )
        .await
        .expect("the script rule is saved");
        assert!(
            saved["keybindings"].as_array().is_some_and(|rules| rules
                .iter()
                .any(|rule| rule["command"] == json!("script.build-1.run"))),
            "case the script command is saved, got {saved}"
        );
    }

    #[tokio::test]
    async fn update_provider_is_refused_for_every_provider() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let failure = call(
            &router,
            "server.updateProvider",
            json!({ "provider": "codex" }),
        )
        .await
        .expect_err("no provider supports one-click updates here");
        assert_eq!(
            failure,
            RpcFailure::Fail(json!({
                "_tag": "ServerProviderUpdateError",
                "provider": "codex",
                "reason": "This provider does not support one-click updates.",
            })),
            "case the refusal is the TS wording, got {failure:?}"
        );
    }

    /// A stub that answers one fixed status and body, recording each request's path.
    async fn stub_raw(status: u16, body: String) -> (String, Arc<Mutex<Vec<String>>>) {
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let routes = {
            let seen = Arc::clone(&seen);
            axum::Router::new().fallback(move |uri: axum::http::Uri| {
                let seen = Arc::clone(&seen);
                let status =
                    axum::http::StatusCode::from_u16(status).unwrap_or(axum::http::StatusCode::OK);
                let body = body.clone();
                async move {
                    seen.lock().expect("seen").push(uri.path().to_owned());
                    (status, body)
                }
            })
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            let _ = axum::serve(listener, routes).await;
        });
        (format!("http://{address}"), seen)
    }

    /// A stub text-generator server: answers `bodies` in order, recording each request's
    /// `authorization` header.
    async fn stub_generator(bodies: Vec<Value>) -> (String, Arc<Mutex<Vec<String>>>) {
        let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let queued = Arc::new(Mutex::new(bodies));
        let routes = {
            let seen = Arc::clone(&seen);
            let queued = Arc::clone(&queued);
            axum::Router::new().route(
                "/v1/models",
                axum::routing::get(move |headers: axum::http::HeaderMap| {
                    let seen = Arc::clone(&seen);
                    let queued = Arc::clone(&queued);
                    async move {
                        let body = queued
                            .lock()
                            .expect("queue")
                            .first()
                            .cloned()
                            .unwrap_or(json!({ "data": [] }));
                        let authorization = headers
                            .get(axum::http::header::AUTHORIZATION)
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        seen.lock().expect("seen").push(authorization);
                        axum::Json(body)
                    }
                }),
            )
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            let _ = axum::serve(listener, routes).await;
        });
        (format!("http://{address}/v1"), seen)
    }

    #[tokio::test]
    async fn list_text_generator_models_fetches_sorts_and_caches() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (base_url, seen) = stub_generator(vec![json!({ "data": [
            { "id": "gpt-4", "name": " GPT-4 " },
            { "id": "ada" },
            { "name": "no id" },
        ] })])
        .await;
        let ctx = test_context(dir.path());
        let settings = json!({ "textGenerators": generator(&base_url) });
        write_settings(&ctx.paths.state_dir, &settings);
        let router = rpc_router(&ctx);
        let listed = call(
            &router,
            "server.listTextGeneratorModels",
            json!({ "id": "openai" }),
        )
        .await
        .expect("list models");
        assert_eq!(
            listed["models"],
            json!([
                { "id": "ada", "name": "ada" },
                { "id": "gpt-4", "name": "GPT-4" },
            ]),
            "case the models come sorted with trimmed names and blank ids dropped"
        );
        let cached = call(
            &router,
            "server.listTextGeneratorModels",
            json!({ "id": "openai" }),
        )
        .await
        .expect("list again");
        assert_eq!(
            cached, listed,
            "case the second call answers from the cache"
        );
        let refreshed = call(
            &router,
            "server.listTextGeneratorModels",
            json!({ "id": "openai", "refresh": true }),
        )
        .await
        .expect("refresh");
        assert_eq!(
            refreshed["models"].as_array().map(Vec::len),
            Some(2),
            "case refresh refetches"
        );
        assert!(
            seen.lock()
                .expect("seen")
                .iter()
                .all(|token| token == "Bearer secret"),
            "case every request carried the saved bearer token, got {:?}",
            seen.lock().expect("seen")
        );
    }

    #[tokio::test]
    async fn list_text_generator_models_refuses_a_missing_generator_https_and_a_test() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let settings = json!({ "textGenerators": generator("https://example.com/v1") });
        write_settings(&ctx.paths.state_dir, &settings);
        let router = rpc_router(&ctx);
        let failure = call(
            &router,
            "server.listTextGeneratorModels",
            json!({ "id": "other" }),
        )
        .await
        .expect_err("the generator is not configured");
        assert_eq!(
            failure,
            RpcFailure::Fail(json!({
                "_tag": "TextGeneratorError",
                "detail": "That text generator no longer exists.",
            })),
            "case a missing generator, got {failure:?}"
        );
        let failure = call(
            &router,
            "server.listTextGeneratorModels",
            json!({ "id": "openai" }),
        )
        .await
        .expect_err("HTTPS is refused");
        assert_eq!(
            failure,
            RpcFailure::Fail(json!({
                "_tag": "TextGeneratorError",
                "detail": "This server cannot reach HTTPS text generators yet.",
            })),
            "case HTTPS, got {failure:?}"
        );
        let failure = call(
            &router,
            "server.listTextGeneratorModels",
            json!({ "id": "openai", "test": true, "model": "gpt-4" }),
        )
        .await
        .expect_err("a test run is not ported");
        assert_eq!(
            failure,
            RpcFailure::Fail(json!({
                "_tag": "TextGeneratorError",
                "detail": "Testing a text generator is not supported by this server yet.",
            })),
            "case test, got {failure:?}"
        );
    }

    /// The exact scopes `rpc_scopes` requires of each of the four new methods.
    #[test]
    fn the_new_methods_require_the_exact_rpc_scopes() {
        let cases: Vec<(&str, Value, Vec<&'static str>)> = vec![
            (
                "server.upsertKeybinding",
                json!({ "key": "mod+k", "command": "thread.new" }),
                vec!["settings:write"],
            ),
            (
                "server.removeKeybinding",
                json!({ "key": "mod+k", "command": "thread.new" }),
                vec!["settings:write"],
            ),
            (
                "server.updateProvider",
                json!({ "provider": "codex" }),
                vec!["providers:manage"],
            ),
            (
                "server.listTextGeneratorModels",
                json!({ "id": "openai" }),
                vec!["settings:write"],
            ),
        ];
        for (method, payload, expected) in cases {
            let required = t3_rpc::auth::required_scopes_for_call(method, &payload)
                .expect("the scopes are known");
            let names: Vec<String> = required
                .iter()
                .map(|scope| {
                    serde_json::to_value(scope)
                        .expect("scope serializes")
                        .as_str()
                        .expect("string")
                        .to_owned()
                })
                .collect();
            assert_eq!(names, expected, "case {method}");
        }
    }

    /// A read-only session is refused every write the four methods perform.
    #[test]
    fn a_read_only_token_is_refused_the_new_write_methods() {
        let read_only: Vec<t3_contracts::auth::AuthEnvironmentScope> = vec![
            t3_contracts::auth::AuthEnvironmentScope::OrchestrationRead,
            t3_contracts::auth::AuthEnvironmentScope::TerminalRead,
        ];
        for (method, payload) in [
            (
                "server.upsertKeybinding",
                json!({ "key": "mod+k", "command": "thread.new" }),
            ),
            (
                "server.removeKeybinding",
                json!({ "key": "mod+k", "command": "thread.new" }),
            ),
            ("server.updateProvider", json!({ "provider": "codex" })),
            ("server.listTextGeneratorModels", json!({ "id": "openai" })),
        ] {
            let required = t3_rpc::auth::required_scopes_for_call(method, &payload)
                .expect("the scopes are known");
            let missing = required
                .iter()
                .find(|scope| !read_only.contains(scope))
                .expect("a read-only token is missing a required scope");
            assert_eq!(
                t3_rpc::auth::authorization_error(*missing)["_tag"],
                json!("EnvironmentAuthorizationError"),
                "case {method} carries an authorization error"
            );
        }
    }

    /// The model list drops the query and the hash, so `/v1?foo=bar#x` asks `/v1/models`.
    #[tokio::test]
    async fn the_models_url_drops_the_query_and_the_hash() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let (origin, seen) = stub_raw(200, r#"{"data":[{"id":"ada"}]}"#.to_owned()).await;
        let ctx = test_context(dir.path());
        write_settings(
            &ctx.paths.state_dir,
            &json!({ "textGenerators": generator(&format!("{origin}/v1?foo=bar#x")) }),
        );
        let router = rpc_router(&ctx);
        let listed = call(
            &router,
            "server.listTextGeneratorModels",
            json!({ "id": "openai" }),
        )
        .await
        .expect("list models");
        assert_eq!(
            listed["models"],
            json!([{ "id": "ada", "name": "ada" }]),
            "case the model list is read"
        );
        assert_eq!(
            seen.lock().expect("seen").as_slice(),
            ["/v1/models".to_owned()].as_slice(),
            "case the query and the hash are dropped"
        );
    }

    /// A plain-text 401 is the status wording, because the body carries no `error.message`.
    #[tokio::test]
    async fn a_plain_text_401_is_the_status_wording() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let (origin, _seen) = stub_raw(401, "invalid api key".to_owned()).await;
        let ctx = test_context(dir.path());
        write_settings(
            &ctx.paths.state_dir,
            &json!({ "textGenerators": generator(&origin) }),
        );
        let router = rpc_router(&ctx);
        let failure = call(
            &router,
            "server.listTextGeneratorModels",
            json!({ "id": "openai" }),
        )
        .await
        .expect_err("a rejected key is an error");
        assert_eq!(
            failure,
            RpcFailure::Fail(json!({
                "_tag": "TextGeneratorError",
                "detail": "Local API rejected the API key.",
            })),
            "case the plain-text body is not parsed as a message, got {failure:?}"
        );
    }

    /// A body over `MAX_MODELS_BODY_BYTES` is refused with the over-cap wording.
    #[tokio::test]
    async fn an_over_cap_model_list_is_refused() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let (origin, _seen) = stub_raw(200, "x".repeat(MAX_MODELS_BODY_BYTES + 1024)).await;
        let ctx = test_context(dir.path());
        write_settings(
            &ctx.paths.state_dir,
            &json!({ "textGenerators": generator(&origin) }),
        );
        let router = rpc_router(&ctx);
        let failure = call(
            &router,
            "server.listTextGeneratorModels",
            json!({ "id": "openai" }),
        )
        .await
        .expect_err("an over-cap reply is an error");
        assert_eq!(
            failure,
            RpcFailure::Fail(json!({
                "_tag": "TextGeneratorError",
                "detail": "Local API returned a reply too large for T3 Code to read.",
            })),
            "case the over-cap wording, got {failure:?}"
        );
    }

    /// A model list that drips its body gives up on the injected timeout.
    #[tokio::test]
    async fn a_dripping_model_list_gives_up_on_the_timeout() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};

            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };

            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await;
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 4096\r\n\r\n{\"data\":[]")
                .await;
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        });
        let started = std::time::Instant::now();
        let listed = fetch_models_timed(
            &format!("http://{address}/v1"),
            "",
            "Local API",
            std::time::Duration::from_millis(200),
        )
        .await;
        assert!(
            listed.is_err(),
            "case the stalled list fails, got {listed:?}"
        );
        assert!(
            listed
                .expect_err("the stalled list fails")
                .detail
                .contains("took too long"),
            "case the timeout wording"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "case the timeout is honoured, took {:?}",
            started.elapsed()
        );
        server.abort();
    }

    /// The error detail keeps at most `MAX_ERROR_DETAIL_LENGTH` UTF-16 units of the message.
    #[test]
    fn the_error_message_is_truncated_to_300_utf16_units() {
        let detail = describe_status("Local API", 401, Some(&"a".repeat(500)));
        assert_eq!(
            detail.chars().count(),
            "Local API rejected the API key: ".chars().count() + MAX_ERROR_DETAIL_LENGTH,
            "case the message is cut to 300 units"
        );
        let astral = "x".repeat(MAX_ERROR_DETAIL_LENGTH - 1) + "\u{1F600}tail";
        let detail = describe_status("Local API", 429, Some(&astral));
        assert_eq!(
            detail.chars().count(),
            "Local API is rate-limiting requests: ".chars().count() + MAX_ERROR_DETAIL_LENGTH - 1,
            "case a surrogate pair is never cut in half"
        );
    }

    /// `endpoint(connection, "/models")` builds the URL the driver requests.
    #[test]
    fn the_models_endpoint_drops_the_query_and_the_hash() {
        for (base, expected) in [
            (
                "http://127.0.0.1:8080/v1?foo=bar#x",
                "http://127.0.0.1:8080/v1/models",
            ),
            (
                "http://127.0.0.1:8080/v1/",
                "http://127.0.0.1:8080/v1/models",
            ),
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080/models"),
        ] {
            assert_eq!(models_endpoint(base), expected, "case the base URL {base}");
        }
    }

    /// The settings an older client is answered have every secret redacted.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one fixture walks every redacted surface
    async fn every_secret_is_redacted_before_it_reaches_the_client() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        call(
            &router,
            "server.updateSettings",
            json!({ "patch": {
                "textGenerators": { "local": {
                    "kind": "openaiCompatible",
                    "baseUrl": "http://127.0.0.1:1/v1",
                    "apiKey": "sk-live-1",
                    "enabled": true,
                } },
                "cloudSpeechCredentials": { "openai": "speech-secret", "xai": "" },
                "observability": {
                    "otlpTracesUrl": "https://user:pass@collector.example/v1/traces?tenant=a&auth=secret#x",
                    "otlpMetricsUrl": "http://localhost:4318/v1/metrics",
                },
                "mcpServers": { "files": { "type": "stdio", "transport": {
                    "command": "npx",
                    "env": [
                        { "name": "TOKEN", "value": "mcp-secret", "sensitive": true },
                        { "name": "PLAIN", "value": "open", "sensitive": false },
                    ],
                } } },
            } }),
        )
        .await
        .expect("the settings update");
        let mut hand_edited: Value = serde_json::from_str(
            &std::fs::read_to_string(ctx.paths.state_dir.join("settings.json"))
                .expect("the settings file"),
        )
        .expect("the settings JSON");
        // Provider instances are hand-edited here: the patch schema validates their configs.
        hand_edited["providerInstances"] = json!({
            "pi_work": { "driver": "pi", "environment": [
                { "name": "PI_KEY", "value": "pi-secret", "sensitive": true },
                { "name": "PI_MODE", "value": "fast", "sensitive": false },
            ] },
            "og": { "driver": "antigravity", "config": { "apiKey": "ag-secret" } },
        });
        std::fs::write(
            ctx.paths.state_dir.join("settings.json"),
            serde_json::to_string(&hand_edited).expect("encode"),
        )
        .expect("write settings");
        let updated = call(&router, "server.updateSettings", json!({ "patch": {} }))
            .await
            .expect("the settings update");
        let saved: Value = serde_json::from_str(
            &std::fs::read_to_string(ctx.paths.state_dir.join("settings.json"))
                .expect("the settings file"),
        )
        .expect("the settings JSON");
        assert_eq!(
            saved["textGenerators"]["local"]["apiKey"],
            json!("sk-live-1"),
            "case the saved secret is written"
        );
        assert_eq!(
            saved["observability"]["otlpTracesUrl"],
            json!("https://user:pass@collector.example/v1/traces?tenant=a&auth=secret#x"),
            "case the saved endpoint is written"
        );
        for (label, settings) in [
            ("server.updateSettings", updated),
            (
                "server.getSettings",
                call(&router, "server.getSettings", json!({}))
                    .await
                    .expect("get settings"),
            ),
            (
                "server.getConfig",
                call(&router, "server.getConfig", json!({}))
                    .await
                    .expect("get config")["settings"]
                    .clone(),
            ),
        ] {
            assert_eq!(
                settings["textGenerators"]["local"]["apiKey"],
                json!(SECRET_REDACTED),
                "case {label} redacts the text generator key"
            );
            assert_eq!(
                settings["cloudSpeechCredentials"]["openai"],
                json!(SECRET_REDACTED),
                "case {label} redacts the speech credential"
            );
            assert_eq!(
                settings["cloudSpeechCredentials"]["xai"],
                json!(""),
                "case {label} keeps an empty credential empty"
            );
            assert_eq!(
                settings["observability"]["otlpTracesUrl"],
                json!(
                    "https://REDACTED:REDACTED@collector.example/v1/traces?tenant=REDACTED&auth=REDACTED#x"
                ),
                "case {label} redacts the configured URL"
            );
            assert_eq!(
                settings["observability"]["otlpMetricsUrl"],
                json!("http://localhost:4318/v1/metrics"),
                "case {label} leaves a plain endpoint alone"
            );
            assert_eq!(
                settings["mcpServers"]["files"]["transport"]["env"][0],
                json!({ "name": "TOKEN", "value": "", "sensitive": true, "valueRedacted": true }),
                "case {label} redacts the sensitive MCP variable"
            );
            assert_eq!(
                settings["providerInstances"]["pi_work"]["environment"],
                json!([
                    { "name": "PI_KEY", "value": "", "sensitive": true, "valueRedacted": true },
                    { "name": "PI_MODE", "value": "fast", "sensitive": false },
                ]),
                "case {label} redacts the sensitive provider environment variable"
            );
            assert_eq!(
                settings["providerInstances"]["og"]["config"]["apiKey"],
                json!(SECRET_REDACTED),
                "case {label} redacts the driver's secret config field"
            );
            assert_eq!(
                settings["mcpServers"]["files"]["transport"]["env"][1]["value"],
                json!("open"),
                "case {label} keeps the open MCP variable"
            );
        }
    }

    /// A patch that echoes the redactions keeps the saved secret, as TS's echo helpers do.
    #[tokio::test]
    async fn an_echoed_secret_keeps_the_saved_value() {
        let dir = tempfile::tempdir().expect("a temp directory");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        call(
            &router,
            "server.updateSettings",
            json!({ "patch": {
                "textGenerators": { "local": {
                    "kind": "openaiCompatible",
                    "baseUrl": "http://127.0.0.1:1/v1",
                    "apiKey": "sk-live-1",
                    "enabled": true,
                } },
                "observability": { "otlpLogsUrl": "https://user:pass@collector.example/v1/logs" },
            } }),
        )
        .await
        .expect("the first update");
        let echoed = call(
            &router,
            "server.updateSettings",
            json!({ "patch": {
                "textGenerators": { "local": { "apiKey": SECRET_REDACTED } },
                "observability": { "otlpLogsUrl": redact_configured_url(
                    "https://user:pass@collector.example/v1/logs",
                ) },
            } }),
        )
        .await
        .expect("the echoed update");
        let saved: Value = serde_json::from_str(
            &std::fs::read_to_string(ctx.paths.state_dir.join("settings.json"))
                .expect("the settings file"),
        )
        .expect("the settings JSON");
        assert_eq!(
            saved["textGenerators"]["local"]["apiKey"],
            json!("sk-live-1"),
            "case the echoed marker keeps the saved key"
        );
        assert_eq!(
            saved["observability"]["otlpLogsUrl"],
            json!("https://user:pass@collector.example/v1/logs"),
            "case the echoed endpoint keeps the saved value"
        );
        assert_eq!(
            echoed["textGenerators"]["local"]["apiKey"],
            json!(SECRET_REDACTED),
            "case the answer is still redacted"
        );
    }

    /// A redacted MCP or provider variable sent back keeps the saved value; a new one replaces it.
    #[test]
    fn echoed_redacted_variables_keep_their_saved_values() {
        let saved = json!({
            "mcpServers": { "files": { "transport": { "type": "stdio", "env": [
                { "name": "TOKEN", "value": "mcp-secret", "sensitive": true },
                { "name": "OTHER", "value": "old", "sensitive": true },
            ] } } },
            "providerInstances": { "pi_work": { "driver": "pi", "environment": [
                { "name": "PI_KEY", "value": "pi-secret", "sensitive": true },
            ] } },
        });
        let mut incoming = redact_settings_for_client(saved.as_object().expect("object"));
        incoming["mcpServers"]["files"]["transport"]["env"][1] =
            json!({ "name": "OTHER", "value": "new", "sensitive": true });
        keep_echoed_secret_variables(saved.as_object().expect("object"), &mut incoming);
        let mut expected = saved.clone();
        expected["mcpServers"]["files"]["transport"]["env"][1]["value"] = json!("new");
        assert_eq!(
            Value::Object(incoming),
            expected,
            "case echoed values restore"
        );
    }

    /// A custom profile resolves each interval override by its own name, whatever the key order.
    #[test]
    fn background_activity_overrides_resolve_by_name() {
        let one = resolve_background_activity(&json!({
            "profile": "custom",
            "overrides": { "pauseWhenOnBattery": true },
        }));
        assert!(one.7, "case the only override is the battery pause");
        assert_eq!(
            one.0,
            background_preset("balanced").0,
            "case the untouched interval keeps its preset"
        );
        let shifted = resolve_background_activity(&json!({
            "profile": "custom",
            "overrides": {
                "automaticGitFetchInterval": 999,
                "providerHealthRefreshInterval": 1234,
                "hostPowerMonitorIdleInterval": 7,
                "pauseWhenOnBattery": false,
            },
        }));
        assert_eq!(
            (shifted.0, shifted.1, shifted.3, shifted.7),
            (999, 1234, 7, false),
            "case each override lands on its own field"
        );
        let reversed = resolve_background_activity(&json!({
            "profile": "custom",
            "overrides": {
                "pauseWhenOnBattery": true,
                "providerHealthRefreshInterval": 4321,
            },
        }));
        assert_eq!(
            (reversed.1, reversed.7),
            (4321, true),
            "case the key order carries no meaning"
        );
    }
}
