//! Settings and provider config RPCs (lane F3-07).
//!
//! The eight methods `packages/contracts/src/rpc.ts` exposes in the `server.*` settings group:
//! `server.getSettings`, `server.updateSettings`, `server.refreshProviders`,
//! `server.updateProvider`, `server.upsertKeybinding`, `server.removeKeybinding`,
//! `server.getHostResources` and `server.listTextGeneratorModels`.
//!
//! The settings live in `<stateDir>/settings.json` and the keybindings in
//! `<stateDir>/keybindings.json`; both are edited atomically. This port has no live provider
//! registry and no outbound HTTP client, so `server.refreshProviders` and `server.updateProvider`
//! answer with the static `Replay (dev)` snapshot `server.getConfig` advertises, and
//! `server.listTextGeneratorModels` answers with an empty model list.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use t3_contracts::server::default_server_settings;
use t3_rpc::server::RpcFailure;
use t3_rpc::server::RpcRouter;
use t3_shared::pure::atomic_write::write_file_string_atomically;

use crate::handlers::ServerContext;
use crate::handlers::dev_replay_providers;

/// The failures of the settings, keybinding, provider and host-resource RPCs.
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
    /// The keybindings config could not be read or written.
    #[error("the keybindings config {path}: {detail}")]
    KeybindingsIo {
        /// The keybindings path the operation touched.
        path: PathBuf,
        /// What went wrong, as `KeybindingsConfigError.detail`.
        detail: String,
        /// Why the file operation failed, when there was one.
        cause: Option<std::io::Error>,
    },
    /// The payload did not match what the method accepts.
    #[error("invalid request: {message}")]
    Invalid {
        /// What was wrong with the payload.
        message: String,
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
            Self::KeybindingsIo { path, detail, .. } => json!({
                "_tag": "KeybindingsConfigParseError",
                "configPath": path.display().to_string(),
                "detail": detail,
            }),
            Self::Invalid { message } => json!({
                "_tag": "ServerSettingsError",
                "operation": "normalize",
                "message": message,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_instance_mutation: Option<Value>,
}

/// The `server.upsertKeybinding` payload: `ServerUpsertKeybindingInput`.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertKeybindingInput {
    /// The shortcut key to bind.
    pub key: String,
    /// The command the shortcut runs.
    pub command: String,
    /// The optional `when` context expression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// The existing rule the new one replaces, when the caller names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<KeybindingTarget>,
}

/// The `server.removeKeybinding` payload: `ServerUpsertKeybindingReplaceTarget`.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveKeybindingInput {
    /// The shortcut key to remove.
    pub key: String,
    /// The command whose binding to remove.
    pub command: String,
    /// The optional `when` context expression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

/// A keybinding rule identity, as `KeybindingRule` and the upsert's `replace` target.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeybindingTarget {
    /// The shortcut key.
    pub key: String,
    /// The command.
    pub command: String,
    /// The optional `when` context expression.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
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

/// The `server.updateProvider` payload: `ServerProviderUpdateInput`.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProviderInput {
    /// The provider driver to update.
    pub provider: String,
    /// The version to update to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    /// The instance to update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
}

/// The `server.listTextGeneratorModels` payload: `ListTextGeneratorModelsInput`.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListTextGeneratorModelsInput {
    /// The text-generator instance whose models to list.
    pub id: String,
    /// Unsaved settings to check before saving.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
    /// Skip the cached list and ask the API again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh: Option<bool>,
    /// Prove the key, endpoint and model with a tiny prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<bool>,
    /// With `test`, the model to try.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// The path of the settings file, `<stateDir>/settings.json`.
fn settings_path(ctx: &ServerContext) -> PathBuf {
    ctx.paths.state_dir.join("settings.json")
}

/// The current settings: the embedded defaults with the saved file's keys overlaid.
///
/// A missing or unreadable file answers the defaults, like `serverSettings.ts`'s
/// "failed to parse settings.json, using defaults".
fn current_settings(ctx: &ServerContext) -> Result<Map<String, Value>, SettingsError> {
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

/// The saved settings with the patch applied, written back; answers the merged settings.
fn update_settings(
    ctx: &ServerContext,
    input: UpdateSettingsInput,
) -> Result<Value, SettingsError> {
    let mut settings = current_settings(ctx)?;
    if let Some(mutation) = input.provider_instance_mutation.as_ref() {
        apply_provider_instance_mutation(&mut settings, mutation)?;
    }
    settings.extend(input.patch);
    write_settings(ctx, &settings)?;
    Ok(Value::Object(settings))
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

/// The saved keybindings rules, in file order; a missing file is an empty config.
fn read_keybindings(path: &Path) -> Result<Vec<Value>, SettingsError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(path).map_err(|cause| SettingsError::KeybindingsIo {
        path: path.to_path_buf(),
        detail: "the config could not be read".to_owned(),
        cause: Some(cause),
    })?;
    let parsed: Value =
        serde_json::from_str(&text).map_err(|cause| SettingsError::KeybindingsIo {
            path: path.to_path_buf(),
            detail: format!("the config is not valid JSON: {cause}"),
            cause: None,
        })?;
    let Some(entries) = parsed.as_array() else {
        return Err(SettingsError::KeybindingsIo {
            path: path.to_path_buf(),
            detail: "the config is not a JSON array".to_owned(),
            cause: None,
        });
    };
    Ok(entries.clone())
}

/// One rule as the `KeybindingRule` wire object, in schema key order.
fn keybinding_rule(target: &KeybindingTarget) -> Value {
    let mut rule = Map::new();
    rule.insert(
        "key".to_owned(),
        json!(t3_contracts::js::js_trim(&target.key)),
    );
    rule.insert(
        "command".to_owned(),
        json!(t3_contracts::js::js_trim(&target.command)),
    );
    if let Some(when) = target.when.as_deref() {
        let when = t3_contracts::js::js_trim(when);
        if !when.is_empty() {
            rule.insert("when".to_owned(), json!(when));
        }
    }
    Value::Object(rule)
}

/// The trimmed string a saved rule's field carries, or the empty string.
fn rule_field<'a>(entry: &'a Value, name: &str) -> &'a str {
    entry
        .get(name)
        .and_then(Value::as_str)
        .map_or("", t3_contracts::js::js_trim)
}

/// Whether a saved rule matches the trimmed `key`, `command` and `when` identity.
fn is_same_rule(entry: &Value, key: &str, command: &str, when: Option<&str>) -> bool {
    rule_field(entry, "key") == t3_contracts::js::js_trim(key)
        && rule_field(entry, "command") == t3_contracts::js::js_trim(command)
        && rule_field(entry, "when") == when.map_or("", t3_contracts::js::js_trim)
}

/// Writes `rules` to the keybindings path atomically, pretty-printed.
fn write_keybindings(path: &Path, rules: &[Value]) -> Result<(), SettingsError> {
    let encoded = serde_json::to_string_pretty(&Value::Array(rules.to_vec())).map_err(|cause| {
        SettingsError::KeybindingsIo {
            path: path.to_path_buf(),
            detail: cause.to_string(),
            cause: None,
        }
    })?;
    write_file_string_atomically(path, &format!("{encoded}\n")).map_err(|cause| {
        SettingsError::KeybindingsIo {
            path: path.to_path_buf(),
            detail: "the config could not be written".to_owned(),
            cause: Some(cause),
        }
    })
}

/// Saves one rule, dropping the rules it replaces and the one it overrides.
fn upsert_keybinding(
    ctx: &ServerContext,
    input: &UpsertKeybindingInput,
) -> Result<Value, SettingsError> {
    let path = ctx.paths.keybindings_config_path.clone();
    let saved = read_keybindings(&path)?;
    let rule = keybinding_rule(&KeybindingTarget {
        key: input.key.clone(),
        command: input.command.clone(),
        when: input.when.clone(),
    });
    let retained = saved
        .into_iter()
        .filter(|entry| {
            !is_same_rule(entry, &input.key, &input.command, input.when.as_deref())
                && input.replace.as_ref().is_none_or(|replace| {
                    !is_same_rule(
                        entry,
                        &replace.key,
                        &replace.command,
                        replace.when.as_deref(),
                    )
                })
        })
        .collect::<Vec<_>>();
    let mut next = retained;
    next.push(rule);
    write_keybindings(&path, &next)?;
    Ok(keybinding_result(&next))
}

/// Drops every saved rule matching the target.
fn remove_keybinding(
    ctx: &ServerContext,
    input: RemoveKeybindingInput,
) -> Result<Value, SettingsError> {
    let path = ctx.paths.keybindings_config_path.clone();
    let saved = read_keybindings(&path)?;
    let target = KeybindingTarget {
        key: input.key,
        command: input.command,
        when: input.when,
    };
    let next = saved
        .into_iter()
        .filter(|entry| !is_same_rule(entry, &target.key, &target.command, target.when.as_deref()))
        .collect::<Vec<_>>();
    write_keybindings(&path, &next)?;
    Ok(keybinding_result(&next))
}

/// The `ServerUpsertKeybindingResult` of a saved config.
///
/// This port has no default-keybinding catalogue to merge with, so `keybindings` carries the
/// saved rules as written; `issues` stays empty, like a clean TS write.
fn keybinding_result(rules: &[Value]) -> Value {
    json!({
        "keybindings": rules,
        "issues": [],
    })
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

/// The `ServerProviderUpdatedPayload` of a provider mutation this port cannot perform live.
fn providers_payload() -> Value {
    json!({ "providers": dev_replay_providers() })
}

/// Adds this module's methods to `router`.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let get_settings_ctx = Arc::clone(ctx);
    let update_settings_ctx = Arc::clone(ctx);
    let upsert_keybinding_ctx = Arc::clone(ctx);
    let remove_keybinding_ctx = Arc::clone(ctx);
    router
        .typed_unary("server.getSettings", move |_context, _payload: Value| {
            let ctx = Arc::clone(&get_settings_ctx);
            async move { current_settings(&ctx).map(Value::Object) }
        })
        .typed_unary(
            "server.updateSettings",
            move |_context, payload: UpdateSettingsInput| {
                let ctx = Arc::clone(&update_settings_ctx);
                async move { update_settings(&ctx, payload) }
            },
        )
        .typed_unary(
            "server.refreshProviders",
            |_context, _payload: RefreshProvidersInput| async move {
                Ok::<Value, SettingsError>(providers_payload())
            },
        )
        .typed_unary(
            "server.updateProvider",
            |_context, _payload: UpdateProviderInput| async move {
                Ok::<Value, SettingsError>(providers_payload())
            },
        )
        .typed_unary(
            "server.upsertKeybinding",
            move |_context, payload: UpsertKeybindingInput| {
                let ctx = Arc::clone(&upsert_keybinding_ctx);
                async move { upsert_keybinding(&ctx, &payload) }
            },
        )
        .typed_unary(
            "server.removeKeybinding",
            move |_context, payload: RemoveKeybindingInput| {
                let ctx = Arc::clone(&remove_keybinding_ctx);
                async move { remove_keybinding(&ctx, payload) }
            },
        )
        .typed_unary(
            "server.getHostResources",
            |_context, _payload: Value| async move {
                Ok::<Value, SettingsError>(host_resources_snapshot())
            },
        )
        .typed_unary(
            "server.listTextGeneratorModels",
            |_context, _payload: ListTextGeneratorModelsInput| async move {
                // This port has no outbound HTTP client, so the catalog stays empty and no model
                // can answer a `test` prompt.
                Ok::<Value, SettingsError>(json!({ "models": [] }))
            },
        )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::handlers::rpc_router;
    use crate::test_support::{call, test_context};

    use super::*;

    /// The eight methods this lane owns.
    const METHODS: [&str; 8] = [
        "server.getSettings",
        "server.updateSettings",
        "server.refreshProviders",
        "server.updateProvider",
        "server.upsertKeybinding",
        "server.removeKeybinding",
        "server.getHostResources",
        "server.listTextGeneratorModels",
    ];

    #[test]
    fn every_settings_method_is_registered() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let methods = router.methods();
        assert!(
            METHODS.iter().all(|method| methods.contains(method)),
            "case the eight settings methods register, got {methods:?}"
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
            json!({ "patch": { "theme": "dark", "environmentIcon": "server" } }),
        )
        .await
        .expect("update settings");
        assert_eq!(
            value["theme"], "dark",
            "case the patch key lands in the reply"
        );
        let path = ctx.paths.state_dir.join("settings.json");
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read settings.json"))
                .expect("parse settings.json");
        assert_eq!(
            saved["theme"], "dark",
            "case the patch persists to settings.json"
        );
        let again = call(&router, "server.getSettings", json!({}))
            .await
            .expect("get settings");
        assert_eq!(
            again["theme"], "dark",
            "case the saved patch survives a re-read"
        );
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
    async fn keybindings_upsert_and_remove_edit_the_config_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let upserted = call(
            &router,
            "server.upsertKeybinding",
            json!({ "key": "ctrl+k", "command": "thread.new" }),
        )
        .await
        .expect("upsert keybinding");
        assert_eq!(
            upserted["keybindings"],
            json!([{ "key": "ctrl+k", "command": "thread.new" }]),
            "case the upserted rule answers in keybindings"
        );
        assert_eq!(
            upserted["issues"],
            json!([]),
            "case a clean write has no issues"
        );
        let replaced = call(
            &router,
            "server.upsertKeybinding",
            json!({
                "key": "ctrl+j",
                "command": "thread.new",
                "replace": { "key": "ctrl+k", "command": "thread.new" }
            }),
        )
        .await
        .expect("replace keybinding");
        assert_eq!(
            replaced["keybindings"],
            json!([{ "key": "ctrl+j", "command": "thread.new" }]),
            "case the replace target is dropped"
        );
        let removed = call(
            &router,
            "server.removeKeybinding",
            json!({ "key": "ctrl+j", "command": "thread.new" }),
        )
        .await
        .expect("remove keybinding");
        assert_eq!(
            removed["keybindings"],
            json!([]),
            "case the removal empties the config"
        );
        let path = ctx.paths.keybindings_config_path.clone();
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read keybindings.json"))
                .expect("parse keybindings.json");
        assert_eq!(saved, json!([]), "case the empty config persists");
    }

    #[tokio::test]
    async fn a_broken_keybindings_file_fails_as_a_keybindings_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let path = ctx.paths.keybindings_config_path.clone();
        std::fs::create_dir_all(path.parent().expect("config parent")).expect("create userdata");
        std::fs::write(&path, "{ not json").expect("write broken keybindings");
        let router = rpc_router(&ctx);
        let failure = call(
            &router,
            "server.upsertKeybinding",
            json!({ "key": "ctrl+k", "command": "thread.new" }),
        )
        .await
        .expect_err("a broken config fails");
        let RpcFailure::Fail(wire) = failure else {
            panic!("case the failure carries a Fail wire, got {failure:?}");
        };
        assert_eq!(
            wire["_tag"], "KeybindingsConfigParseError",
            "case the wire tag matches KeybindingsConfigError"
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
        for (method, payload) in [
            ("server.refreshProviders", json!({})),
            (
                "server.updateProvider",
                json!({ "provider": "acpRegistry" }),
            ),
        ] {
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

    #[tokio::test]
    async fn text_generator_models_answer_an_empty_catalog() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(dir.path());
        let router = rpc_router(&ctx);
        let value = call(
            &router,
            "server.listTextGeneratorModels",
            json!({ "id": "devReplay" }),
        )
        .await
        .expect("text generator models");
        assert_eq!(value["models"], json!([]), "case the catalog stays empty");
        assert!(
            value.get("testedModel").is_none(),
            "case no model answers a test prompt"
        );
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
            "models": [],
            "slashCommands": [],
            "skills": [],
        }]);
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
}
