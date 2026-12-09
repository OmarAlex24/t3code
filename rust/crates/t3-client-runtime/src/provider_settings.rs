//! Settings → Providers' model, as the web builds it (`ProviderSettingsPanel.tsx`,
//! `ProviderInstanceCard.tsx`, `ProviderSettingsForm.tsx` and `providerStatus.ts`): the instance
//! rows the master list shows, each row's status line, its editable runtime fields, and the
//! `server.updateSettings` `providerInstanceMutation` every edit saves through.

use serde_json::{Map, Value, json};

use crate::view_model::age_label;
use crate::wire::{ProviderAuth, ProviderSummary};

/// How a runtime field is edited (`ProviderSettingsFormControl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldControl {
    /// A text field.
    Text,
    /// A secret the server keeps apart; a saved one never comes back.
    Password,
    /// A dropdown of wire values and labels; an unset one shows its first option.
    Select(&'static [(&'static str, &'static str)]),
}

/// What an emptied field saves (`clearWhenEmpty`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClearWhenEmpty {
    /// The key is dropped from the config.
    Omit,
    /// The empty string is kept.
    Persist,
}

/// One runtime field of a driver's settings schema, in the schema's form order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderField {
    /// The config key.
    pub key: &'static str,
    /// Its title.
    pub label: &'static str,
    /// What it does.
    pub description: &'static str,
    /// The empty field's hint.
    pub placeholder: &'static str,
    /// How it is edited.
    pub control: FieldControl,
    /// What an emptied field saves.
    pub clear_when_empty: ClearWhenEmpty,
    /// Shown only while this other field holds one of these values (or this one holds a value).
    pub visible_when: Option<(&'static str, &'static [&'static str])>,
}

const fn text(
    key: &'static str,
    label: &'static str,
    description: &'static str,
    placeholder: &'static str,
) -> ProviderField {
    ProviderField {
        key,
        label,
        description,
        placeholder,
        control: FieldControl::Text,
        clear_when_empty: ClearWhenEmpty::Omit,
        visible_when: None,
    }
}

/// A provider driver this client knows (`providerClients`), in the web's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderDriver {
    /// The driver kind, which is also its default instance's id.
    pub driver: &'static str,
    /// Its name.
    pub label: &'static str,
    /// Whether it has a default instance (`hasDefaultInstance`).
    pub has_default_instance: bool,
    /// Its warning badge (`badgeLabel`).
    pub badge: Option<&'static str>,
    /// Its runtime fields.
    pub fields: &'static [ProviderField],
}

const IDLE_COMPACTION: [(&str, &str); 4] = [
    ("default", "Use default"),
    ("onReturn", "When you return"),
    ("beforeCacheExpires", "Before the cache expires (beta)"),
    ("off", "Never"),
];

const ANTIGRAVITY_AUTH_METHODS: [(&str, &str); 4] = [
    ("oauth-personal", "Google account"),
    ("oauth-business", "Gemini Enterprise"),
    ("gemini-api-key", "Gemini API key"),
    ("agent-platform", "Agent Platform (Vertex AI)"),
];

const ANTIGRAVITY_GCP: Option<(&str, &[&str])> =
    Some(("authMethod", &["oauth-business", "agent-platform"]));

static CODEX_FIELDS: [ProviderField; 4] = [
    text(
        "binaryPath",
        "Binary path",
        "Path to the Codex binary used by this instance.",
        "codex",
    ),
    text(
        "homePath",
        "CODEX_HOME path",
        "Custom Codex home and config directory.",
        "~/.codex",
    ),
    text(
        "shadowHomePath",
        "Shadow home path",
        "Account-specific Codex home. Keeps auth.json separate while sharing state from \
         CODEX_HOME.",
        "~/.codex-t3/personal",
    ),
    text(
        "launchArgs",
        "Launch arguments",
        "Additional CLI arguments passed to codex app-server on session start.",
        "",
    ),
];

static CLAUDE_FIELDS: [ProviderField; 5] = [
    text(
        "binaryPath",
        "Binary path",
        "Path to the Claude binary used by this instance.",
        "claude",
    ),
    text(
        "homePath",
        "CLAUDE_CONFIG_DIR path",
        "Custom Claude home and config directory. Keeps .claude.json and .claude separate.",
        "~/.claude",
    ),
    text(
        "autoCompactWindow",
        "Auto-compact after",
        "Compact after 100,000 to 1,000,000 tokens. Leave empty to use Claude's default.",
        "e.g. 300000",
    ),
    ProviderField {
        control: FieldControl::Select(&IDLE_COMPACTION),
        ..text(
            "idleCompaction",
            "Compact idle threads",
            "When to compact an idle thread over 200,000 tokens: after you return, just before \
             its prompt cache expires, or never. Overrides the default in Providers > Advanced.",
            "",
        )
    },
    text(
        "launchArgs",
        "Launch arguments",
        "Additional CLI arguments passed on session start.",
        "e.g. --chrome",
    ),
];

static ANTIGRAVITY_FIELDS: [ProviderField; 5] = [
    ProviderField {
        control: FieldControl::Select(&ANTIGRAVITY_AUTH_METHODS),
        ..text(
            "authMethod",
            "Sign-in method",
            "Google account and Gemini Enterprise use your existing plan. Gemini API key and \
             Agent Platform charge per use to your key or Google Cloud project.",
            "",
        )
    },
    ProviderField {
        control: FieldControl::Password,
        visible_when: Some(("authMethod", &["gemini-api-key", "agent-platform"])),
        ..text(
            "apiKey",
            "API key",
            "Gemini or Vertex AI express key. Stored separately on the host.",
            "Optional",
        )
    },
    ProviderField {
        visible_when: ANTIGRAVITY_GCP,
        ..text(
            "gcpProject",
            "GCP project",
            "Required for Gemini Enterprise. Agent Platform uses it when no API key is set.",
            "my-project-id",
        )
    },
    ProviderField {
        visible_when: ANTIGRAVITY_GCP,
        ..text(
            "gcpLocation",
            "GCP location",
            "Region for Gemini Enterprise or Agent Platform.",
            "us-central1",
        )
    },
    ProviderField {
        clear_when_empty: ClearWhenEmpty::Persist,
        ..text(
            "binaryPath",
            "Binary path",
            "Custom ACP executable. Leave empty to select automatically.",
            "Automatic",
        )
    },
];

static FX_FIELDS: [ProviderField; 1] = [text(
    "binaryPath",
    "Binary path",
    "Path to the fx binary. All fx instances on this machine share its fx login.",
    "fx",
)];

static OPENCODE_FIELDS: [ProviderField; 3] = [
    text(
        "binaryPath",
        "Binary path",
        "Path to the OpenCode binary.",
        "opencode",
    ),
    text(
        "serverUrl",
        "Server URL",
        "Leave blank to let T3 Code spawn the server when needed.",
        "http://127.0.0.1:4096",
    ),
    ProviderField {
        control: FieldControl::Password,
        ..text(
            "serverPassword",
            "Server password",
            "Stored separately on the host.",
            "Optional",
        )
    },
];

static KIRO_FIELDS: [ProviderField; 1] = [text(
    "binaryPath",
    "Binary path",
    "Path to the Kiro CLI binary.",
    "kiro-cli",
)];

static MUSE_FIELDS: [ProviderField; 1] = [text(
    "binaryPath",
    "Binary path",
    "Path to the Muse Code binary on this environment. Sign in with muse login on that host.",
    "muse",
)];

static PI_FIELDS: [ProviderField; 2] = [
    text(
        "binaryPath",
        "Binary path",
        "Path to the Pi coding agent binary.",
        "pi",
    ),
    text(
        "launchArgs",
        "Launch arguments",
        "Additional CLI arguments passed to pi --mode rpc on session start.",
        "",
    ),
];

static ACP_REGISTRY_FIELDS: [ProviderField; 4] = [
    ProviderField {
        control: FieldControl::Select(&[("registry", "ACP Registry"), ("local", "Local command")]),
        ..text("source", "ACP source", "", "")
    },
    ProviderField {
        clear_when_empty: ClearWhenEmpty::Persist,
        ..text(
            "agentId",
            "Registry agent ID",
            "Agent identifier from the official ACP Registry, for example 'devin'.",
            "devin",
        )
    },
    text(
        "commandPath",
        "Executable override",
        "Executable on this environment. For registry agents, this overrides the distribution \
         executable while keeping its arguments and environment.",
        "Registry default",
    ),
    text(
        "authMethodId",
        "Authentication method",
        "Optional ACP authentication method ID. By default, the first agent-managed method is \
         selected.",
        "auto",
    ),
];

const fn driver(
    driver: &'static str,
    label: &'static str,
    fields: &'static [ProviderField],
) -> ProviderDriver {
    ProviderDriver {
        driver,
        label,
        has_default_instance: true,
        badge: None,
        fields,
    }
}

/// The drivers, in `providerClients`' order.
pub static PROVIDER_DRIVERS: [ProviderDriver; 10] = [
    driver("codex", "Codex", &CODEX_FIELDS),
    driver("claudeAgent", "Claude", &CLAUDE_FIELDS),
    driver("cursor", "Grok Build", &[]),
    driver("fx", "fx", &FX_FIELDS),
    driver("opencode", "OpenCode", &OPENCODE_FIELDS),
    driver("antigravity", "Antigravity", &ANTIGRAVITY_FIELDS),
    ProviderDriver {
        badge: Some("Early Access"),
        ..driver("kiro", "Kiro", &KIRO_FIELDS)
    },
    driver("muse", "Muse Code", &MUSE_FIELDS),
    driver("pi", "Pi", &PI_FIELDS),
    ProviderDriver {
        has_default_instance: false,
        ..driver("acpRegistry", "ACP Registry", &ACP_REGISTRY_FIELDS)
    },
];

/// The driver `kind` names, when this client knows it.
#[must_use]
pub fn provider_driver(kind: &str) -> Option<&'static ProviderDriver> {
    PROVIDER_DRIVERS.iter().find(|driver| driver.driver == kind)
}

/// Drivers off until turned on (`DEFAULT_DISABLED_PROVIDER_DRIVERS`).
const DEFAULT_DISABLED: [&str; 7] = [
    "cursor",
    "fx",
    "kiro",
    "muse",
    "pi",
    "opencode",
    "antigravity",
];

/// Drivers whose usage T3 Code can read (`PROVIDER_PRESENTATION`).
const USAGE_DRIVERS: [&str; 8] = [
    "codex",
    "claudeAgent",
    "grok",
    "cursor",
    "opencode",
    "antigravity",
    "pi",
    "muse",
];

fn string_at<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// An instance's driver kind.
#[must_use]
pub fn instance_driver(instance: &Value) -> &str {
    string_at(instance, "driver").unwrap_or_default()
}

/// Whether an instance is on (`resolveProviderInstanceEnabled`): its own `enabled`, else its
/// config's, else its driver's default.
#[must_use]
pub fn instance_enabled(instance: &Value) -> bool {
    let driver = instance_driver(instance);
    if driver == "grok" {
        return false;
    }
    let own = instance.get("enabled").and_then(Value::as_bool);
    let config = instance
        .get("config")
        .and_then(|config| config.get("enabled"))
        .and_then(Value::as_bool);
    if own == Some(false) || config == Some(false) {
        return false;
    }
    own.or(config)
        .unwrap_or_else(|| !DEFAULT_DISABLED.contains(&driver))
}

/// The name an instance shows: its display name, else its driver's (`providerInstanceName`).
#[must_use]
pub fn instance_name(instance: &Value) -> String {
    let driver = instance_driver(instance);
    string_at(instance, "displayName")
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| provider_driver(driver).map_or(driver, |known| known.label))
        .to_owned()
}

/// Whether Usage access applies to `driver`.
#[must_use]
pub fn reads_usage(driver: &str) -> bool {
    USAGE_DRIVERS.contains(&driver)
}

/// What Usage access lets T3 Code read for `driver` (`UsageAccessReads`).
#[must_use]
pub fn usage_access_reads(driver: &str) -> &'static str {
    match driver {
        "claudeAgent" => {
            "Reads its session history, and its sign-in to match limits to your account and ask \
             Anthropic for your reset credits."
        }
        "opencode" => {
            "Reads its usage database, and its Go key to ask OpenCode for your Go limits."
        }
        "antigravity" => "Reads its conversation history.",
        "cursor" => "Asks Grok Build for your account's usage, using the API key you gave T3 Code.",
        _ => "Reads its session history.",
    }
}

/// One row of the master list: an instance the settings name, or a driver's default slot.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRow {
    /// The instance id.
    pub instance_id: String,
    /// The driver kind.
    pub driver: String,
    /// Its saved config; `None` for a default slot the user never configured.
    pub explicit: Option<Value>,
    /// Whether it is its driver's default instance.
    pub is_default: bool,
    /// Whether a default instance has saved settings to reset.
    pub is_dirty: bool,
}

impl ProviderRow {
    /// Its config, the driver's defaults for an unconfigured slot.
    #[must_use]
    pub fn instance(&self) -> Value {
        self.explicit
            .clone()
            .unwrap_or_else(|| json!({ "driver": self.driver }))
    }

    /// Whether it is on.
    #[must_use]
    pub fn enabled(&self) -> bool {
        instance_enabled(&self.instance())
    }

    /// Its name.
    #[must_use]
    pub fn name(&self) -> String {
        instance_name(&self.instance())
    }
}

/// The master list's rows (`EnvironmentProviderSettings`' `rows`): each known driver's default
/// slot when it is Codex or Claude, configured or on, then that driver's other instances, then
/// instances of drivers this client does not know. Grok Build shows only once the server lists it.
#[must_use]
pub fn provider_rows(instances: &Map<String, Value>, live: &[ProviderSummary]) -> Vec<ProviderRow> {
    let visible: Vec<&ProviderDriver> = PROVIDER_DRIVERS
        .iter()
        .filter(|known| {
            known.driver != "cursor"
                || live
                    .iter()
                    .any(|provider| provider.instance_id == known.driver)
        })
        .collect();
    let mut rows = Vec::new();
    for known in &visible {
        let explicit = instances.get(known.driver).cloned();
        let is_dirty = explicit.is_some();
        let has_slot = known.has_default_instance || is_dirty;
        let instance = explicit
            .clone()
            .unwrap_or_else(|| json!({ "driver": known.driver }));
        if has_slot
            && (matches!(known.driver, "codex" | "claudeAgent")
                || is_dirty
                || instance_enabled(&instance))
        {
            rows.push(ProviderRow {
                instance_id: known.driver.to_owned(),
                driver: known.driver.to_owned(),
                explicit,
                is_default: true,
                is_dirty,
            });
        }
        for (id, instance) in instances {
            if id != known.driver && instance_driver(instance) == known.driver {
                rows.push(ProviderRow {
                    instance_id: id.clone(),
                    driver: known.driver.to_owned(),
                    explicit: Some(instance.clone()),
                    is_default: false,
                    is_dirty: false,
                });
            }
        }
    }
    for (id, instance) in instances {
        let driver = instance_driver(instance);
        if visible.iter().any(|known| known.driver == driver) {
            continue;
        }
        rows.push(ProviderRow {
            instance_id: id.clone(),
            driver: driver.to_owned(),
            explicit: Some(instance.clone()),
            is_default: PROVIDER_DRIVERS.iter().any(|known| known.driver == id),
            is_dirty: false,
        });
    }
    rows
}

/// A status's tone (`ProviderStatusKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusKey {
    /// Turned off.
    Disabled,
    /// Failed its checks.
    Error,
    /// Installed, sign-in not checked.
    Neutral,
    /// Ready.
    Ready,
    /// Needs attention.
    Warning,
}

/// What a provider's status says (`getProviderSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderStatus {
    /// Its tone.
    pub key: StatusKey,
    /// The headline (`Authenticated · Google account`, `Disabled`, `Not found`, ...).
    pub headline: String,
    /// More on it, when the server said more.
    pub detail: Option<String>,
}

impl ProviderStatus {
    /// Whether it shows a warning or error dot.
    #[must_use]
    pub fn needs_attention(&self) -> bool {
        matches!(self.key, StatusKey::Warning | StatusKey::Error)
    }

    /// The master list's second line: the headline, and the detail when it needs attention.
    #[must_use]
    pub fn list_line(&self) -> String {
        match &self.detail {
            Some(detail) if self.needs_attention() => format!("{} · {detail}", self.headline),
            _ => self.headline.clone(),
        }
    }
}

/// How the auth row names a sign-in (`providerAuthLabel`): a custom endpoint in the app's words,
/// else the server's label or kind.
#[must_use]
pub fn auth_label(auth: &ProviderAuth) -> Option<String> {
    if auth.kind.as_deref() == Some("customEndpoint") {
        return Some("Custom API endpoint".to_owned());
    }
    auth.label.clone().or_else(|| auth.kind.clone())
}

fn antigravity_sign_in_unchecked(provider: &ProviderSummary) -> bool {
    provider.driver == "antigravity"
        && provider.installed
        && provider.status == "warning"
        && provider.auth.status == "unknown"
        && matches!(
            provider.auth.kind.as_deref(),
            None | Some("oauth-personal" | "oauth-business")
        )
}

/// What a row says about `live`, the server's snapshot, while the settings turn it `enabled`
/// (the card overrides the snapshot's `enabled` with the settings').
#[must_use]
pub fn provider_status(live: Option<&ProviderSummary>, enabled: bool) -> ProviderStatus {
    let status = |key, headline: &str, detail: Option<String>| ProviderStatus {
        key,
        headline: headline.to_owned(),
        detail,
    };
    if !enabled {
        return status(StatusKey::Disabled, "Disabled", None);
    }
    let Some(provider) = live else {
        return status(
            StatusKey::Warning,
            "Checking provider status",
            Some(
                "Waiting for the server to report installation and authentication details."
                    .to_owned(),
            ),
        );
    };
    let message = provider.message.clone();
    let key = if antigravity_sign_in_unchecked(provider) {
        StatusKey::Neutral
    } else {
        match provider.status.as_str() {
            "ready" => StatusKey::Ready,
            "error" => StatusKey::Error,
            "disabled" => StatusKey::Disabled,
            _ => StatusKey::Warning,
        }
    };
    let or = |fallback: &str| Some(message.clone().unwrap_or_else(|| fallback.to_owned()));
    if provider.status == "disabled" {
        return status(
            key,
            "Disabled",
            or("This provider is installed but disabled for new sessions in T3 Code."),
        );
    }
    if !provider.installed {
        return status(key, "Not found", or("CLI not detected on PATH."));
    }
    if provider.auth.status == "unauthenticated" {
        let headline = auth_label(&provider.auth).map_or_else(
            || "Not authenticated".to_owned(),
            |method| format!("Not authenticated · {method}"),
        );
        return status(key, &headline, message);
    }
    if key == StatusKey::Neutral {
        return status(key, "Installed · Sign-in not checked", message);
    }
    match provider.status.as_str() {
        "warning" => status(
            key,
            "Needs attention",
            or("The provider is installed, but the server could not fully verify it."),
        ),
        "error" => status(
            key,
            "Unavailable",
            or("The provider failed its startup checks."),
        ),
        _ if provider.auth.status == "authenticated" => {
            let headline = auth_label(&provider.auth).map_or_else(
                || "Authenticated".to_owned(),
                |method| format!("Authenticated · {method}"),
            );
            status(key, &headline, message)
        }
        _ => status(key, "Available", message),
    }
}

/// A CLI version as rows show it (`getProviderVersionLabel`): `v2.1.340`, or an Antigravity
/// build's date.
#[must_use]
pub fn version_label(version: Option<&str>) -> Option<String> {
    let version = version.filter(|version| !version.is_empty())?;
    if let Some(build) = version.strip_prefix("agy_acp_server_") {
        let mut parts = build.splitn(3, '_');
        let date = parts.next().unwrap_or_default();
        let number = parts.next().unwrap_or_default();
        let candidate = parts.next();
        if date.len() == 8
            && date.bytes().all(|byte| byte.is_ascii_digit())
            && !number.is_empty()
            && number.bytes().all(|byte| byte.is_ascii_digit())
        {
            let day = format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..]);
            return Some(match candidate {
                Some(candidate) => format!("{day} {candidate}"),
                None => day,
            });
        }
    }
    Some(if version.starts_with(|c: char| c.is_ascii_digit()) {
        format!("v{version}")
    } else {
        version.to_owned()
    })
}

/// An update the server found (`getProviderVersionAdvisoryPresentation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAdvisory {
    /// `Update available`.
    pub title: String,
    /// What to install.
    pub detail: String,
    /// The command that updates it by hand.
    pub update_command: Option<String>,
}

/// The update `provider` has waiting, if any.
#[must_use]
pub fn update_advisory(provider: &ProviderSummary) -> Option<UpdateAdvisory> {
    let advisory = provider.version_advisory.as_ref()?;
    if matches!(advisory.status.as_str(), "" | "current" | "unknown") {
        return None;
    }
    let detail = advisory.message.clone().unwrap_or_else(|| {
        version_label(advisory.latest_version.as_deref()).map_or_else(
            || "Update available: install the latest provider version.".to_owned(),
            |version| format!("Update available: install {version}."),
        )
    });
    Some(UpdateAdvisory {
        title: "Update available".to_owned(),
        detail,
        update_command: advisory.update_command.clone(),
    })
}

/// Whether `server.updateProvider` can update `provider` in one step
/// (`isProviderSettingsUpdateCandidate`).
#[must_use]
pub fn can_update(provider: &ProviderSummary) -> bool {
    provider.enabled
        && provider.version_advisory.as_ref().is_some_and(|advisory| {
            advisory.status == "behind_latest"
                && advisory.can_update
                && advisory.latest_version.is_some()
        })
}

/// What Update all updates: one instance per driver that can update in one step, as
/// `(driver, instance id)`.
#[must_use]
pub fn update_candidates(providers: &[ProviderSummary]) -> Vec<(String, String)> {
    let mut candidates: Vec<(String, String)> = Vec::new();
    for provider in providers.iter().filter(|provider| can_update(provider)) {
        if !candidates
            .iter()
            .any(|(driver, _)| driver == &provider.driver)
        {
            candidates.push((provider.driver.clone(), provider.instance_id.clone()));
        }
    }
    candidates
}

/// When the server last checked any provider, in epoch milliseconds.
#[must_use]
pub fn last_checked_ms(providers: &[ProviderSummary]) -> Option<i64> {
    providers
        .iter()
        .filter_map(|provider| provider.checked_at.as_deref())
        .filter_map(|raw| t3_contracts::DateTimeUtc::parse(raw).ok())
        .map(t3_contracts::DateTimeUtc::epoch_millis)
        .max()
}

/// The refresh button's words (`ProviderLastChecked`): `Checked just now`, `Checked 5m ago`.
#[must_use]
pub fn checked_label(checked_ms: i64, now_ms: i64) -> String {
    match age_label(now_ms - checked_ms).as_str() {
        "now" => "Checked just now".to_owned(),
        age => format!("Checked {age} ago"),
    }
}

/// A config's string at `key`, empty when unset.
#[must_use]
pub fn config_string(instance: &Value, key: &str) -> String {
    instance
        .get("config")
        .and_then(|config| config.get(key))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Whether a secret field holds a saved value (`SECRET_REDACTED`, a reference or a string).
#[must_use]
pub fn config_has_value(instance: &Value, key: &str) -> bool {
    instance
        .get("config")
        .and_then(|config| config.get(key))
        .is_some_and(|value| match value {
            Value::String(text) => !text.is_empty(),
            Value::Null => false,
            _ => true,
        })
}

/// A dropdown field's value: what is saved, else its first option.
#[must_use]
pub fn select_value(instance: &Value, field: &ProviderField) -> String {
    let saved = config_string(instance, field.key);
    match field.control {
        FieldControl::Select(options) if saved.is_empty() => options
            .first()
            .map(|(value, _)| (*value).to_owned())
            .unwrap_or_default(),
        _ => saved,
    }
}

/// The runtime fields `driver` shows for `instance` (`deriveProviderSettingsFields`): a field
/// that depends on another shows while that one selects it, or while it still holds a value; a
/// local ACP command shows only its source and executable.
#[must_use]
pub fn visible_fields(driver: &ProviderDriver, instance: &Value) -> Vec<&'static ProviderField> {
    let local_acp = driver.driver == "acpRegistry" && config_string(instance, "source") == "local";
    let fields: &'static [ProviderField] = match driver.driver {
        "codex" => &CODEX_FIELDS,
        "claudeAgent" => &CLAUDE_FIELDS,
        "antigravity" => &ANTIGRAVITY_FIELDS,
        "fx" => &FX_FIELDS,
        "opencode" => &OPENCODE_FIELDS,
        "kiro" => &KIRO_FIELDS,
        "muse" => &MUSE_FIELDS,
        "pi" => &PI_FIELDS,
        "acpRegistry" => &ACP_REGISTRY_FIELDS,
        _ => &[],
    };
    fields
        .iter()
        .filter(|field| {
            if local_acp && !matches!(field.key, "source" | "commandPath") {
                return false;
            }
            let Some((controller, values)) = field.visible_when else {
                return true;
            };
            if config_has_value(instance, field.key) {
                return true;
            }
            let controller = fields.iter().find(|candidate| candidate.key == controller);
            controller.is_some_and(|controller| {
                values.contains(&select_value(instance, controller).as_str())
            })
        })
        .collect()
}

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// `instance` turned on or off.
#[must_use]
pub fn with_enabled(instance: &Value, enabled: bool) -> Value {
    let mut next = object(instance);
    next.insert("enabled".to_owned(), Value::Bool(enabled));
    Value::Object(next)
}

/// `instance` renamed to `typed`, trimmed; empty drops the name.
#[must_use]
pub fn with_display_name(instance: &Value, typed: &str) -> Value {
    let mut next = object(instance);
    let trimmed = typed.trim();
    if trimmed.is_empty() {
        next.remove("displayName");
    } else {
        next.insert("displayName".to_owned(), Value::String(trimmed.to_owned()));
    }
    Value::Object(next)
}

/// `instance` with Usage access allowed or denied.
#[must_use]
pub fn with_usage_access(instance: &Value, allowed: bool) -> Value {
    let mut next = object(instance);
    next.insert(
        "usageAccess".to_owned(),
        json!(if allowed { "allowed" } else { "denied" }),
    );
    Value::Object(next)
}

/// `instance` with runtime field `field` set to `typed` (`nextProviderConfigWithFieldValue`): an
/// emptied field the schema omits is dropped, and an empty config leaves the instance.
#[must_use]
pub fn with_config_value(instance: &Value, field: &ProviderField, typed: &str) -> Value {
    let mut config = instance.get("config").map(object).unwrap_or_default();
    if field.clear_when_empty == ClearWhenEmpty::Omit && typed.trim().is_empty() {
        config.remove(field.key);
    } else {
        config.insert(field.key.to_owned(), Value::String(typed.to_owned()));
    }
    let mut next = object(instance);
    if config.is_empty() {
        next.remove("config");
    } else {
        next.insert("config".to_owned(), Value::Object(config));
    }
    Value::Object(next)
}

/// `providerInstanceMutation` saving `instance` as `instance_id`.
#[must_use]
pub fn upsert(instance_id: &str, instance: Value) -> Value {
    let mut mutation = json!({ "operation": "upsert", "instanceId": instance_id });
    mutation["instance"] = instance;
    mutation
}

/// `providerInstanceMutation` adding `instance` as `instance_id`.
#[must_use]
pub fn create(instance_id: &str, instance: Value) -> Value {
    let mut mutation = json!({ "operation": "create", "instanceId": instance_id });
    mutation["instance"] = instance;
    mutation
}

/// `providerInstanceMutation` dropping `instance_id`'s saved settings.
#[must_use]
pub fn remove(instance_id: &str) -> Value {
    json!({ "operation": "remove", "instanceId": instance_id })
}

/// The settings patch that goes with turning `instance_id` off: the text generation model falls
/// back to its default when it ran on that instance (`updateInstance`'s `shouldClearTextGen`).
#[must_use]
pub fn disable_patch(settings: &Map<String, Value>, instance_id: &str) -> Map<String, Value> {
    let selected = settings
        .get("textGenerationModelSelection")
        .and_then(|selection| string_at(selection, "instanceId"))
        .unwrap_or("codex");
    let mut patch = Map::new();
    if selected == instance_id {
        patch.insert(
            "textGenerationModelSelection".to_owned(),
            json!({
                "instanceId": "codex",
                "model": "gpt-6-luna",
                "options": [{ "id": "reasoningEffort", "value": "low" }],
            }),
        );
    }
    patch
}

/// A new instance of `driver` as Add provider saves it, under the first free id
/// (`deriveAvailableInstanceId`): the driver's own, else `<driver>_2`, `<driver>_3`, ...
#[must_use]
pub fn new_instance(driver: &str, taken: &[&str]) -> (String, Value) {
    let base = if driver == "acpRegistry" {
        format!("{driver}_custom")
    } else {
        driver.to_owned()
    };
    let mut id = base.clone();
    let mut suffix = 2;
    while taken.contains(&id.as_str()) {
        id = format!("{base}_{suffix}");
        suffix += 1;
    }
    let mut instance = json!({ "driver": driver, "enabled": true });
    if driver == "codex" {
        instance["config"] = json!({ "setupMode": "existing" });
    }
    (id, instance)
}

/// A usage source's row (`UsageProviderSettings`): its id, title and the line under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSourceRow {
    /// The source's id.
    pub id: String,
    /// Its label, else its URL.
    pub title: String,
    /// Its kind, whether it is off, and its URL when the title is a label.
    pub detail: String,
}

/// The usage sources the settings hold, as Usage providers lists them.
#[must_use]
pub fn usage_source_rows(sources: &Map<String, Value>) -> Vec<UsageSourceRow> {
    sources
        .iter()
        .map(|(id, source)| {
            let url = string_at(source, "url").unwrap_or_default();
            let title = string_at(source, "label")
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .unwrap_or(url)
                .to_owned();
            let kind = if string_at(source, "kind") == Some("http") {
                "HTTP quota source"
            } else {
                "CLI Proxy"
            };
            let enabled = source
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut detail = if enabled {
                kind.to_owned()
            } else {
                format!("{kind} · Disabled")
            };
            if title != url {
                detail.push_str(" · ");
                detail.push_str(url);
            }
            UsageSourceRow {
                id: id.clone(),
                title,
                detail,
            }
        })
        .collect()
}

/// A usage source's id for `url` (`sourceIdFromUrl`): a saved source's of the same kind and URL,
/// else `<kind>-<host>`, numbered past the ids taken.
#[must_use]
pub fn usage_source_id(url: &str, kind: &str, sources: &Map<String, Value>) -> String {
    if let Some((id, _)) = sources.iter().find(|(_, source)| {
        string_at(source, "kind") == Some(kind) && string_at(source, "url") == Some(url)
    }) {
        return id.clone();
    }
    let host = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default();
    let mut slug = String::new();
    for c in host.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    let base = format!("{kind}-{}", if slug.is_empty() { "source" } else { slug });
    let mut id = base.clone();
    let mut suffix = 2;
    while sources.contains_key(&id) {
        id = format!("{base}-{suffix}");
        suffix += 1;
    }
    id
}

#[cfg(test)]
mod tests;
