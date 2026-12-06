//! Ported from `packages/contracts/src/server.ts` (Wave 1B lane F1-05).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::auth::ServerAuthDescriptor;
use crate::base::{NonNegativeInt, PositiveInt, TrimmedNonEmptyString};
use crate::environment::ExecutionEnvironmentDescriptor;
use crate::forward_compat::deserialize_bool_with_decoding_default;
use crate::forward_compat::{forward_compatible_array, optional_key, optional_nullable};
use crate::js::JsNumber;

/// The source of an OTLP endpoint's URL, from the TS `OtlpEndpointSource` literals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OtlpEndpointSource {
    /// `environment`
    #[serde(rename = "environment")]
    Environment,
    /// `bootstrap`
    #[serde(rename = "bootstrap")]
    Bootstrap,
    /// `settings`
    #[serde(rename = "settings")]
    Settings,
}

/// Where a server sends traces, metrics and logs, and whether relay tracing is allowed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
// The TypeScript observability schema carries more than three independent booleans.
#[allow(clippy::struct_excessive_bools)]
pub struct ServerObservability {
    /// The log directory.
    pub logs_directory_path: TrimmedNonEmptyString,
    /// Whether local tracing is enabled.
    pub local_tracing_enabled: bool,
    /// The traces endpoint URL; `null` when configured away.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_traces_url: Option<Option<TrimmedNonEmptyString>>,
    /// The source of the traces URL.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_traces_source: Option<Option<OtlpEndpointSource>>,
    /// The variable naming the traces endpoint.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_traces_variable: Option<Option<TrimmedNonEmptyString>>,
    /// Whether traces are enabled.
    pub otlp_traces_enabled: bool,
    /// The metrics endpoint URL; `null` when configured away.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_metrics_url: Option<Option<TrimmedNonEmptyString>>,
    /// The source of the metrics URL.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_metrics_source: Option<Option<OtlpEndpointSource>>,
    /// The variable naming the metrics endpoint.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_metrics_variable: Option<Option<TrimmedNonEmptyString>>,
    /// Whether metrics are enabled.
    pub otlp_metrics_enabled: bool,
    /// The logs endpoint URL; `null` when configured away.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_logs_url: Option<Option<TrimmedNonEmptyString>>,
    /// The source of the logs URL.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_logs_source: Option<Option<OtlpEndpointSource>>,
    /// The variable naming the logs endpoint.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub otlp_logs_variable: Option<Option<TrimmedNonEmptyString>>,
    /// Whether logs are enabled; a missing or `null` value decodes to `false`.
    #[serde(
        default = "crate::forward_compat::decoding_default_false",
        deserialize_with = "deserialize_bool_with_decoding_default"
    )]
    pub otlp_logs_enabled: bool,
    /// Relay tracing policy for browsers opened from this server.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub relay_tracing_allowed: Option<bool>,
}

/// The `T3CODE_FEATURE_FLAGS` booleans a server started with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerFeatureFlags {
    /// Whether secret providers are enabled; unset flags are off.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub secret_providers: Option<bool>,
    /// Whether the TanStack source is enabled; unset flags are off.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub tanstack_source: Option<bool>,
}

/// A stretch where the server's event loop could not run, so it answered nothing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerEventLoopStall {
    /// When the stall was detected.
    pub detected_at: String,
    /// How long the stall lasted, in milliseconds.
    pub duration_ms: NonNegativeInt,
    /// One-minute load average when the stall was seen; absent on Windows, which has none.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub load_average: Option<JsNumber>,
    /// The number of CPUs.
    pub cpu_count: PositiveInt,
}

/// The file manager reveal kinds, from the TS `FileManagerRevealKind` literals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileManagerRevealKind {
    /// `finder`
    #[serde(rename = "finder")]
    Finder,
    /// `file-explorer`
    #[serde(rename = "file-explorer")]
    FileExplorer,
    /// `files`
    #[serde(rename = "files")]
    Files,
}

/// The editors a server can open a thread in, from the TS `EditorId` literals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EditorId {
    /// `cursor`
    #[serde(rename = "cursor")]
    Cursor,
    /// `trae`
    #[serde(rename = "trae")]
    Trae,
    /// `kiro`
    #[serde(rename = "kiro")]
    Kiro,
    /// `vscode`
    #[serde(rename = "vscode")]
    Vscode,
    /// `vscode-insiders`
    #[serde(rename = "vscode-insiders")]
    VscodeInsiders,
    /// `vscodium`
    #[serde(rename = "vscodium")]
    Vscodium,
    /// `zed`
    #[serde(rename = "zed")]
    Zed,
    /// `antigravity`
    #[serde(rename = "antigravity")]
    Antigravity,
    /// `idea`
    #[serde(rename = "idea")]
    Idea,
    /// `aqua`
    #[serde(rename = "aqua")]
    Aqua,
    /// `clion`
    #[serde(rename = "clion")]
    Clion,
    /// `datagrip`
    #[serde(rename = "datagrip")]
    Datagrip,
    /// `dataspell`
    #[serde(rename = "dataspell")]
    Dataspell,
    /// `goland`
    #[serde(rename = "goland")]
    Goland,
    /// `phpstorm`
    #[serde(rename = "phpstorm")]
    Phpstorm,
    /// `pycharm`
    #[serde(rename = "pycharm")]
    Pycharm,
    /// `rider`
    #[serde(rename = "rider")]
    Rider,
    /// `rubymine`
    #[serde(rename = "rubymine")]
    Rubymine,
    /// `rustrover`
    #[serde(rename = "rustrover")]
    Rustrover,
    /// `webstorm`
    #[serde(rename = "webstorm")]
    Webstorm,
    /// `file-manager`
    #[serde(rename = "file-manager")]
    FileManager,
    /// `devin`
    #[serde(rename = "devin")]
    Devin,
}

/// The snapshot `server.getConfig` sends: the environment, its auth policy and the server config.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    /// The environment the config describes.
    pub environment: ExecutionEnvironmentDescriptor,
    /// The server's authentication policy and methods.
    pub auth: ServerAuthDescriptor,
    /// The server's working directory.
    pub cwd: TrimmedNonEmptyString,
    /// The machine's own name; older servers omit it.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub hostname: Option<String>,
    /// The keybindings config path.
    pub keybindings_config_path: TrimmedNonEmptyString,
    /// The resolved keybindings config.
    pub keybindings: Vec<Value>,
    /// The server's configured issues.
    pub issues: Vec<Value>,
    /// The server's configured providers.
    pub providers: Vec<Value>,
    /// The editors the server can open, dropping unknown ids.
    #[serde(with = "forward_compatible_array")]
    pub available_editors: Vec<EditorId>,
    /// The remote-open targets; newer kinds are dropped by the array codec.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote_open_targets: Option<Vec<Value>>,
    /// Direct endpoints; hints only, verify each address answers as this environment.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub direct_endpoints: Option<Vec<Value>>,
    /// The observability configuration.
    pub observability: ServerObservability,
    /// The server's settings.
    pub settings: Map<String, Value>,
    /// Present when an administrator's policy file manages this environment.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub managed_policy: Option<Map<String, Value>>,
    /// Whether the shell resume completion marker is set.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub shell_resume_completion_marker: Option<bool>,
    /// The shell can leave idle subagent children out of snapshots, and the family RPCs serve them.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub shell_thread_families: Option<bool>,
    /// Whether thread link metadata is sent.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_link_metadata: Option<bool>,
    /// The shell can leave older settled threads out of snapshots, and the RPC serves them.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub shell_older_settled: Option<bool>,
    /// Whether the shell can reveal in the file manager.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub shell_reveal_in_file_manager: Option<bool>,
    /// Which file manager reveal kind the shell uses.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub shell_reveal_in_file_manager_kind: Option<FileManagerRevealKind>,
    /// Whether the thread resume completion marker is set.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_resume_completion_marker: Option<bool>,
    /// Send window fields only when advertised.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_snapshot_pagination: Option<bool>,
    /// Whether thread find is supported.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_find: Option<bool>,
    /// Whether thread find is progressive.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub thread_find_progressive: Option<bool>,
    /// The feature flags the server started with.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub feature_flags: Option<ServerFeatureFlags>,
    /// Settings patches may carry `secretProviders`; older servers drop the key without an error.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub secret_provider_settings: Option<bool>,
    /// Secret settings may point at a secret provider; older servers drop the reference.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub secret_references: Option<bool>,
    /// A secret request card may be answered with a secret provider reference.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub secret_request_references: Option<bool>,
    /// The scratch workspace root.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub scratch_workspace_root: Option<TrimmedNonEmptyString>,
    /// The root new projects are created under.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub new_projects_root: Option<TrimmedNonEmptyString>,
    /// The latest stall long enough to notice; clients read it to say why the host stopped answering.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_event_loop_stall: Option<ServerEventLoopStall>,
    /// The host's clock when it built the config.
    #[serde(
        default,
        with = "optional_key",
        skip_serializing_if = "Option::is_none"
    )]
    pub server_time: Option<String>,
    /// Never sent in a config snapshot; the theme stream emits the current set on subscribe.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub environment_themes: Option<Option<Vec<Value>>>,
    /// Stream-only and opt-in; the source stream emits the current set on subscribe.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub usage_limit_sources: Option<Option<Vec<Value>>>,
    /// Stream-only and opt-in, like `usageLimitSources`; absent while there is none.
    #[serde(
        default,
        with = "optional_nullable",
        skip_serializing_if = "Option::is_none"
    )]
    pub host_pressure: Option<Option<Map<String, Value>>>,
}

/// The canonical default settings object as JSON text, transcribed from the golden fixture.
const SETTINGS_DEFAULTS_JSON: &str = r#"{
  "favorites": null,
  "providerModelPreferences": null,
  "worktreeCleanup": null,
  "storageCleanup": {
    "worktreeKeepWhen": "uncommitted-changes",
    "worktreeAfterDays": null,
    "worktreeSettledAfterDays": null,
    "worktreeOnMerge": false,
    "worktreeOnDelete": false,
    "worktreeUnchanged": false,
    "browserArtifactsAfterDays": null,
    "logsAfterDays": null
  },
  "worktreesDirectory": "",
  "fastWorktreeCheckout": false,
  "previousWorktreesDirectories": [],
  "responseStreamingMode": "paragraph",
  "agentFeedback": {
    "mode": "off"
  },
  "enableProviderUpdateChecks": true,
  "continueThreadsAfterServerUpdate": true,
  "keepAwakeWhileAgentsWork": true,
  "requireConnectDeviceApproval": false,
  "enableAgentBrowserAccess": true,
  "enablePreviewTunnel": true,
  "cloudSpeechCredentials": {
    "openai": "",
    "xai": "",
    "openrouter": ""
  },
  "speechModelId": "handy-computer/parakeet-unified-en-0.6b-gguf",
  "speechAcceleration": "auto",
  "speechModelUnloadTimeout": "min_15",
  "speechProjectCustomWords": [],
  "speechPostProcessingModelSelection": null,
  "projectAgentBrowserAccessOverrides": {

  },
  "defaultAutoPull": false,
  "defaultProjectScripts": [],
  "projectScriptOverrides": {

  },
  "projectAutoPullOverrides": {

  },
  "defaultModelSelection": null,
  "fallbackModelSelection": null,
  "defaultRuntimeMode": "full-access",
  "projectSettingsOverrides": {

  },
  "projectSettingsFolded": false,
  "providerDisplayNamesMigrated": false,
  "enableAgentDeviceAccess": false,
  "enableDeviceSupport": false,
  "deviceOnboardingCompleted": false,
  "githubStarPromptDismissed": false,
  "deviceHosts": [],
  "easDeviceHosts": [],
  "simlockDeviceHosts": [],
  "simlockDeviceHostsEnabled": false,
  "sidebarAutoSettleAfterDays": 7,
  "compactIdleThreads": false,
  "snoozeLimitedThreads": false,
  "autoResumeLimitedThreads": false,
  "snoozePresets": [
    {
      "kind": "after",
      "minutes": 60
    },
    {
      "kind": "after",
      "minutes": 180
    },
    {
      "kind": "at",
      "day": "today",
      "time": "18:00"
    },
    {
      "kind": "at",
      "day": "tomorrow",
      "time": "09:00"
    },
    {
      "kind": "at",
      "day": "monday",
      "time": "09:00"
    }
  ],
  "hiddenThreadTags": [],
  "hideTaggedThreads": false,
  "guestSharingEnabled": false,
  "linkedEnvironmentsEnabled": false,
  "workflowsEnabled": false,
  "workflowSkippedRunsKept": 500,
  "promptSuggestionsEnabled": false,
  "mcpGatewayEnabled": false,
  "sidebarAutoSettleKeepPullRequests": false,
  "sidebarAutoSettleOnMerge": true,
  "backgroundActivity": {
    "schemaVersion": 1,
    "profile": "balanced",
    "overrides": {

    }
  },
  "automaticGitFetchInterval": 30000,
  "providerHealthRefreshInterval": 300000,
  "backgroundActivityProfile": "balanced",
  "defaultTheme": "",
  "defaultThemeSetAt": "",
  "defaultAppearance": "",
  "defaultAppearanceSetAt": "",
  "environmentIcon": null,
  "newWorktreesStartFromOrigin": true,
  "worktreeSubmodules": null,
  "addProjectBaseDirectory": "",
  "ghqCloneLayout": false,
  "textGenerationModelSelection": {
    "instanceId": "codex",
    "model": "gpt-6-luna",
    "options": [
      {
        "id": "reasoningEffort",
        "value": "low"
      }
    ]
  },
  "threadTitleInstructions": "",
  "branchNamingMode": "static",
  "branchNamePrefix": "t3",
  "branchNameInstructions": "",
  "removeAgentCreditsOnMerge": false,
  "sourceControlWritingStyle": {
    "mode": "repo_conventions",
    "customInstructions": "",
    "followChangeRequestTemplates": true
  },
  "sourceControlWriterModelSelection": null,
  "reviewGuidesEnabled": false,
  "reviewGuideModelSelection": null,
  "reviewGuideInstructions": "",
  "pullRequestMergeMethod": null,
  "providerInstances": {

  },
  "observability": {
    "otlpTracesUrl": "",
    "otlpMetricsUrl": "",
    "otlpLogsUrl": ""
  },
  "sourceControlHosts": {

  },
  "offeredSourceControlProviders": {

  },
  "usageLimitSources": {

  },
  "textGenerators": {

  },
  "secretProviders": {

  },
  "usageHistoryRetentionDays": 92,
  "usagePriceOverrides": {

  },
  "usageModelAliases": {

  },
  "mcpServers": {

  },
  "disabledSkills": []
}"#;

/// The settings subset `server.getConfig` sends when nothing is configured, decoded from `{}`.
pub fn default_server_settings() -> Result<Value, serde_json::Error> {
    serde_json::from_str(SETTINGS_DEFAULTS_JSON)
}

#[cfg(test)]
mod tests {
    use super::{ServerConfig, default_server_settings};
    use crate::js::JsNumber;
    use serde_json::{Value, json};

    #[test]
    fn embedded_server_settings_defaults_parse_to_non_empty_object() {
        let value = default_server_settings().expect("embedded defaults parse");
        let object = value.as_object().expect("defaults are a JSON object");
        assert!(!object.is_empty(), "defaults object is non-empty");
    }

    #[test]
    fn server_config_round_trips_last_event_loop_stall() {
        let golden = t3_parity_harness::load_golden_json("contracts/auth_server.json");
        let base = &golden["schemas"]["ServerConfig"]["samples"][0]["input"];
        let stall = json!({
            "detectedAt": "2025-01-01T00:00:00.000Z",
            "durationMs": 250,
            "loadAverage": 1.5,
            "cpuCount": 8
        });

        let mut input = base.clone();
        input
            .as_object_mut()
            .expect("sample input is an object")
            .insert("lastEventLoopStall".to_owned(), stall.clone());
        let config: ServerConfig =
            serde_json::from_value(input.clone()).expect("decode with stall");
        let decoded = config
            .last_event_loop_stall
            .as_ref()
            .expect("stall decodes");
        assert_eq!(decoded.detected_at, "2025-01-01T00:00:00.000Z");
        assert_eq!(decoded.duration_ms.get(), 250);
        assert_eq!(decoded.load_average, Some(JsNumber(1.5)));
        assert_eq!(decoded.cpu_count.get(), 8);

        let encoded = serde_json::to_value(&config).expect("encode with stall");
        assert_eq!(encoded["lastEventLoopStall"], stall, "stall round-trips");

        let mut bad: Value = input;
        bad.as_object_mut()
            .expect("sample input is an object")
            .insert("lastEventLoopStall".to_owned(), json!({ "bogus": 1 }));
        assert!(
            serde_json::from_value::<ServerConfig>(bad).is_err(),
            "stall with missing required fields fails to decode"
        );
    }
}
