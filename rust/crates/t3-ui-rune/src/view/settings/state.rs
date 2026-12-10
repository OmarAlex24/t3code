//! What the settings dialog remembers: the page it shows (`SettingsSidebarNav`'s sections), the
//! search, the open dropdown, this device's own preferences (`device-settings.json`, the web's
//! client settings) and the server settings saved from here since the config arrived.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rune::{Icon, TextEdit};
use serde_json::{Map, Value, json};
use t3_client_runtime::commands::RuntimeMode;
use t3_client_runtime::settings::{SettingsDraft, StreamingMode};

use crate::app::{App, UiCommand};
use crate::icons;
use crate::theme::ThemePreset;
use crate::view::parts::{GLOBE, KEYBOARD, PLUG, SERVER};

/// A page of the settings dialog, in navigation order (`settingsSearch.ts`'s `SettingsPath`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SettingsSection {
    /// Notifications, the sidebar and confirmations.
    #[default]
    General,
    /// Light, dark or the system's, the themes and the interface.
    Appearance,
    /// The composer, follow-ups, side chats and the screen reader.
    Chat,
    /// Diff layout and colours, and pull requests.
    Diffs,
    /// The shortcuts.
    Keybindings,
    /// Dictation and transcription.
    Voice,
    /// Window captures.
    SnapShots,
    /// The configured providers.
    Providers,
    /// The MCP servers agents may use.
    Tools,
    /// New threads, usage limits, auto-settle and text generation.
    Threads,
    /// The built-in browser and agent browser access.
    Browser,
    /// Simulators and emulators.
    Devices,
    /// Prompts that run on a schedule.
    ScheduledTasks,
    /// The projects on this server.
    Projects,
    /// Git hosts, merging and issue trackers.
    SourceControl,
    /// Where worktrees go and how they are cleaned up.
    Worktrees,
    /// This computer, paired servers and pairing.
    Environments,
    /// Who can reach this server.
    Access,
    /// The secret providers provider variables read from.
    Secrets,
    /// Updates, background activity and diagnostics.
    Maintenance,
    /// Experiments.
    Labs,
    /// The app and the server.
    About,
    /// Archived threads.
    Archive,
}

impl SettingsSection {
    /// Every page, in navigation order.
    pub const ALL: [Self; 23] = [
        Self::General,
        Self::Appearance,
        Self::Chat,
        Self::Diffs,
        Self::Keybindings,
        Self::Voice,
        Self::SnapShots,
        Self::Providers,
        Self::Tools,
        Self::Threads,
        Self::Browser,
        Self::Devices,
        Self::ScheduledTasks,
        Self::Projects,
        Self::SourceControl,
        Self::Worktrees,
        Self::Environments,
        Self::Access,
        Self::Secrets,
        Self::Maintenance,
        Self::Labs,
        Self::About,
        Self::Archive,
    ];

    /// Its title in the navigation and the breadcrumb (`SETTINGS_SECTION_LABELS`).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Chat => "Chat",
            Self::Diffs => "Diffs & pull requests",
            Self::Keybindings => "Keybindings",
            Self::Voice => "Voice",
            Self::SnapShots => "SnapShots",
            Self::Providers => "Providers",
            Self::Tools => "Tools",
            Self::Threads => "Threads",
            Self::Browser => "Browser",
            Self::Devices => "Devices",
            Self::ScheduledTasks => "Scheduled tasks",
            Self::Projects => "Projects",
            Self::SourceControl => "Source control & issues",
            Self::Worktrees => "Worktrees",
            Self::Environments => "Environments",
            Self::Access => "Sharing & access",
            Self::Secrets => "Secrets",
            Self::Maintenance => "Maintenance",
            Self::Labs => "Labs",
            Self::About => "About",
            Self::Archive => "Archive",
        }
    }

    /// The page `slug` names.
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|section| section.slug() == slug)
    }

    /// The web route's last segment (`/settings/<slug>`), which keys its navigation row.
    #[must_use]
    pub fn slug(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Chat => "chat",
            Self::Diffs => "diffs",
            Self::Keybindings => "keybindings",
            Self::Voice => "voice",
            Self::SnapShots => "snap-shot",
            Self::Providers => "providers",
            Self::Tools => "tools",
            Self::Threads => "threads",
            Self::Browser => "browser",
            Self::Devices => "devices",
            Self::ScheduledTasks => "scheduled-tasks",
            Self::Projects => "projects",
            Self::SourceControl => "source-control",
            Self::Worktrees => "worktrees",
            Self::Environments => "connections",
            Self::Access => "access",
            Self::Secrets => "secrets",
            Self::Maintenance => "maintenance",
            Self::Labs => "labs",
            Self::About => "about",
            Self::Archive => "archived",
        }
    }

    /// Its icon (`SETTINGS_SECTION_ICONS`).
    #[must_use]
    pub fn glyph(self) -> &'static Icon {
        match self {
            Self::General => &icons::SETTINGS_2,
            Self::Appearance => &icons::PALETTE,
            Self::Chat => &icons::MESSAGE_SQUARE_TEXT,
            Self::Diffs => &icons::FILE_DIFF,
            Self::Keybindings => &KEYBOARD,
            Self::Voice => &icons::MIC,
            Self::SnapShots => &icons::SNAP_SHOT,
            Self::Providers => &icons::BOT,
            Self::Tools => &PLUG,
            Self::Threads => &icons::MESSAGES_SQUARE,
            Self::Browser => &GLOBE,
            Self::Devices => &icons::SMARTPHONE,
            Self::ScheduledTasks => &icons::CALENDAR_CLOCK,
            Self::Projects => &icons::PANELS_TOP_LEFT,
            Self::SourceControl => &icons::GIT_BRANCH,
            Self::Worktrees => &icons::FOLDER_TREE,
            Self::Environments => &SERVER,
            Self::Access => &icons::SHIELD_CHECK,
            Self::Secrets => &icons::KEY_ROUND,
            Self::Maintenance => &icons::WRENCH,
            Self::Labs => &icons::FLASK,
            Self::About => &icons::INFO,
            Self::Archive => &icons::ARCHIVE,
        }
    }
}

/// A navigation group: its heading (`None` where the web hides it) and pages.
pub type NavGroup = (Option<&'static str>, &'static [SettingsSection]);

/// The navigation's groups (`ALL_SETTINGS_NAV_GROUPS`).
pub const NAV_GROUPS: [NavGroup; 5] = [
    (
        None,
        &[
            SettingsSection::General,
            SettingsSection::Appearance,
            SettingsSection::Chat,
            SettingsSection::Diffs,
            SettingsSection::Keybindings,
            SettingsSection::Voice,
            SettingsSection::SnapShots,
        ],
    ),
    (
        Some("Agents"),
        &[
            SettingsSection::Providers,
            SettingsSection::Tools,
            SettingsSection::Threads,
            SettingsSection::Browser,
            SettingsSection::Devices,
            SettingsSection::ScheduledTasks,
        ],
    ),
    (
        Some("Code"),
        &[
            SettingsSection::Projects,
            SettingsSection::SourceControl,
            SettingsSection::Worktrees,
        ],
    ),
    (
        Some("Connections"),
        &[
            SettingsSection::Environments,
            SettingsSection::Access,
            SettingsSection::Secrets,
        ],
    ),
    (
        None,
        &[
            SettingsSection::Maintenance,
            SettingsSection::Labs,
            SettingsSection::About,
            SettingsSection::Archive,
        ],
    ),
];

/// Where a setting is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// On this device (`device-settings.json`), as the web keeps its client settings.
    Device,
    /// On the connected server (`server.updateSettings`).
    Server,
}

/// The file this device's preferences live in, beside `appearance.json`.
pub const DEVICE_SETTINGS_FILE: &str = "device-settings.json";

/// The optional sidebar links a device hides (`t3code.hiddenNavigationEntries`), by
/// `OPTIONAL_NAVIGATION_ENTRIES` id; every link shows by default.
pub const HIDDEN_NAVIGATION_ENTRIES: &str = "hiddenNavigationEntries";

/// This device's preferences: only the keys that differ from their defaults.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeviceSettings {
    values: Map<String, Value>,
}

impl DeviceSettings {
    /// `<home>/device-settings.json`; missing or malformed reads as every default.
    #[must_use]
    pub fn load(home: &Path) -> Self {
        let values = std::fs::read(home.join(DEVICE_SETTINGS_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| match value {
                Value::Object(values) => Some(values),
                _ => None,
            })
            .unwrap_or_default();
        Self { values }
    }

    /// Writes `<home>/device-settings.json` in one rename, creating the home owner-only.
    pub fn save(&self, home: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let refused = |what: &str| std::io::Error::other(format!("{what} is a symlink"));
        if home.is_symlink() {
            return Err(refused("the state directory"));
        }
        t3_shared::pure::private_fs::create_private_dir_all(home)?;
        let file = home.join(DEVICE_SETTINGS_FILE);
        if file.is_symlink() {
            return Err(refused(DEVICE_SETTINGS_FILE));
        }
        let body = serde_json::to_vec_pretty(&self.values).map_err(std::io::Error::other)?;
        let mut temp = tempfile::NamedTempFile::new_in(home)?;
        temp.write_all(&body)?;
        temp.as_file().sync_all()?;
        temp.persist(&file).map_err(|error| error.error)?;
        Ok(())
    }

    /// The value of `key`, else `default`.
    #[must_use]
    pub fn get(&self, key: &str, default: &Value) -> Value {
        self.values
            .get(key)
            .cloned()
            .unwrap_or_else(|| default.clone())
    }

    /// Sets `key`; a value equal to its default is forgotten.
    pub fn set(&mut self, key: &str, value: Value, default: &Value) {
        if &value == default {
            self.values.remove(key);
        } else {
            self.values.insert(key.to_owned(), value);
        }
    }

    /// The ids of the sidebar links this device hides.
    #[must_use]
    pub fn hidden_navigation_entries(&self) -> Vec<String> {
        self.values
            .get(HIDDEN_NAVIGATION_ENTRIES)
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn shows_navigation_entry(&self, entry: &str) -> bool {
        !self
            .hidden_navigation_entries()
            .iter()
            .any(|hidden| hidden == entry)
    }

    /// Whether the sidebar shows its Pull requests link.
    #[must_use]
    pub fn nav_pull_requests(&self) -> bool {
        self.shows_navigation_entry("pullRequests")
    }

    /// Whether the sidebar shows its Issues link.
    #[must_use]
    pub fn nav_issues(&self) -> bool {
        self.shows_navigation_entry("issues")
    }

    /// Whether the sidebar shows its Usage link.
    #[must_use]
    pub fn nav_usage(&self) -> bool {
        self.shows_navigation_entry("usage")
    }

    /// Whether every preference is at its default.
    #[must_use]
    pub fn is_default(&self) -> bool {
        self.values.is_empty()
    }

    /// Back to every default.
    pub fn clear(&mut self) {
        self.values.clear();
    }
}

/// The settings dialog's state.
#[derive(Debug, Clone, Default)]
pub struct SettingsModalState {
    /// The page shown.
    pub section: SettingsSection,
    /// The navigation's search query.
    pub search: TextEdit,
    /// The highlighted search result.
    pub result: usize,
    /// The setting whose dropdown is open.
    pub menu: Option<&'static str>,
    /// The setting a search result jumped to, outlined until the next page.
    pub highlight: Option<&'static str>,
    /// This device's preferences.
    pub device: DeviceSettings,
    /// Where they are remembered; `None` keeps them in memory only.
    pub home: Option<PathBuf>,
    /// Server settings saved from here (the config's copy is not re-fetched).
    pub server: Map<String, Value>,
    /// Why this device's preferences could not be written.
    pub device_error: Option<String>,
    /// Text fields being typed in, by setting id; a field shows the saved value otherwise.
    pub fields: HashMap<&'static str, TextEdit>,
    /// Why a text field's value was not saved, by setting id.
    pub field_errors: HashMap<&'static str, String>,
    /// Settings → Providers' selection, fields and confirmations.
    pub providers: super::providers::ProvidersUi,
    /// Settings → Secrets' dialog, confirmation and revealed accounts.
    pub secrets: super::secrets::SecretsUi,
    /// The shown page's list filter (Keybindings' and Archive's search).
    pub filter: TextEdit,
}

impl SettingsModalState {
    /// The dialog over this device's preferences in `home`.
    #[must_use]
    pub fn with_home(home: PathBuf) -> Self {
        Self {
            device: DeviceSettings::load(&home),
            home: Some(home),
            ..Self::default()
        }
    }

    /// The dialog opens on General with an empty search, as `/settings` redirects there.
    pub fn reset(&mut self) {
        self.section = SettingsSection::General;
        self.search.clear();
        self.result = 0;
        self.menu = None;
        self.highlight = None;
        self.fields.clear();
        self.field_errors.clear();
        self.providers.reset();
        self.secrets = super::secrets::SecretsUi::default();
        self.filter.clear();
    }
}

/// The settings the typed draft holds, as their wire keys.
const DRAFT_KEYS: [&str; 6] = [
    "defaultRuntimeMode",
    "responseStreamingMode",
    "keepAwakeWhileAgentsWork",
    "enableProviderUpdateChecks",
    "continueThreadsAfterServerUpdate",
    "worktreesDirectory",
];

fn draft_value(draft: &SettingsDraft, key: &str) -> Option<Value> {
    Some(match key {
        "defaultRuntimeMode" => json!(draft.default_runtime_mode.as_str()),
        "responseStreamingMode" => json!(draft.streaming.as_str()),
        "keepAwakeWhileAgentsWork" => json!(draft.keep_awake),
        "enableProviderUpdateChecks" => json!(draft.provider_update_checks),
        "continueThreadsAfterServerUpdate" => json!(draft.continue_after_update),
        "worktreesDirectory" => json!(draft.worktrees_directory),
        _ => return None,
    })
}

fn apply_to_draft(draft: &mut SettingsDraft, key: &str, value: &Value) {
    match (key, value) {
        ("defaultRuntimeMode", Value::String(mode)) => {
            if let Some(mode) = RuntimeMode::parse(mode) {
                draft.default_runtime_mode = mode;
            }
        }
        ("responseStreamingMode", Value::String(mode)) => {
            if let Some(mode) = StreamingMode::parse(mode) {
                draft.streaming = mode;
            }
        }
        ("keepAwakeWhileAgentsWork", Value::Bool(on)) => draft.keep_awake = *on,
        ("enableProviderUpdateChecks", Value::Bool(on)) => draft.provider_update_checks = *on,
        ("continueThreadsAfterServerUpdate", Value::Bool(on)) => {
            draft.continue_after_update = *on;
        }
        _ => {}
    }
}

impl App {
    /// Shows `section`, loading what it lists.
    pub fn open_settings_section(&mut self, section: SettingsSection) {
        let ui = &mut self.settings_ui;
        ui.section = section;
        ui.menu = None;
        ui.highlight = None;
        ui.filter.clear();
        match section {
            SettingsSection::Environments => {
                self.send(UiCommand::DiscoverLive);
                super::environments::load(self);
            }
            SettingsSection::Archive => {
                self.ui.archived_open = true;
                self.send(UiCommand::LoadArchived);
            }
            SettingsSection::Tools => self.send(UiCommand::LoadMcp),
            _ => {}
        }
    }

    /// Whether the server's settings arrived, so server-kept rows can show and save.
    #[must_use]
    pub fn server_settings_ready(&self) -> bool {
        self.settings_draft.is_some()
    }

    /// A setting's value: this device's, or the server's as last saved from here, else as the
    /// config holds it, else `default`.
    #[must_use]
    pub fn setting(&self, key: &str, scope: Scope, default: &Value) -> Value {
        match scope {
            Scope::Device => self.settings_ui.device.get(key, default),
            Scope::Server => self
                .settings_draft
                .as_ref()
                .and_then(|draft| draft_value(draft, key))
                .or_else(|| self.settings_ui.server.get(key).cloned())
                .or_else(|| {
                    self.store.read(|state| {
                        state
                            .config()
                            .and_then(|config| config.settings.get(key).cloned())
                    })
                })
                .filter(|value| !value.is_null())
                .or_else(|| (key == "idleCompaction").then(|| self.legacy_idle_compaction()))
                .unwrap_or_else(|| default.clone()),
        }
    }

    /// `globalIdleCompaction` before `idleCompaction` existed: the legacy switch's mode.
    fn legacy_idle_compaction(&self) -> Value {
        let legacy = self
            .settings_ui
            .server
            .get("compactIdleThreads")
            .cloned()
            .or_else(|| {
                self.store.read(|state| {
                    state
                        .config()
                        .and_then(|config| config.settings.get("compactIdleThreads").cloned())
                })
            });
        match legacy {
            Some(Value::String(mode)) => Value::String(mode),
            Some(Value::Bool(true)) => json!("beforeCacheExpires"),
            _ => json!("onReturn"),
        }
    }

    /// A boolean setting.
    #[must_use]
    pub fn setting_on(&self, key: &str, scope: Scope, default: bool) -> bool {
        self.setting(key, scope, &Value::Bool(default))
            .as_bool()
            .unwrap_or(default)
    }

    /// Sets a setting and saves it at once: on this device, or with `server.updateSettings`.
    pub fn set_setting(&mut self, key: &str, scope: Scope, value: Value, default: &Value) {
        self.settings_ui.menu = None;
        match scope {
            Scope::Device => {
                self.settings_ui.device.set(key, value, default);
                self.save_device_settings();
            }
            Scope::Server if DRAFT_KEYS.contains(&key) => {
                self.edit_settings(|draft| apply_to_draft(draft, key, &value));
                self.save_settings();
            }
            Scope::Server => {
                let mut patch = Map::new();
                // `withIdleCompaction`: the legacy switch shipped clients still read goes along.
                if key == "idleCompaction" {
                    patch.insert(
                        "compactIdleThreads".to_owned(),
                        Value::Bool(value.as_str() == Some("beforeCacheExpires")),
                    );
                }
                patch.insert(key.to_owned(), value);
                for (key, value) in &patch {
                    self.settings_ui.server.insert(key.clone(), value.clone());
                }
                self.send(UiCommand::SaveSettings {
                    patch,
                    provider_instance: None,
                });
            }
        }
    }

    /// A slider's value on this device: shown at once, written when the drag ends.
    pub fn slide_device_setting(&mut self, key: &str, value: Value, default: &Value, done: bool) {
        self.settings_ui.device.set(key, value, default);
        if done {
            self.save_device_settings();
        }
    }

    /// The text field of setting `id`, starting from the saved value of `key`.
    pub fn settings_field(&mut self, id: &'static str, key: &'static str) -> &mut TextEdit {
        let saved = (!self.settings_ui.fields.contains_key(id)).then(|| {
            match self.setting(key, Scope::Server, &Value::Null) {
                Value::String(text) => text,
                Value::Null => String::new(),
                other => other.to_string(),
            }
        });
        self.settings_ui
            .fields
            .entry(id)
            .or_insert_with(|| TextEdit::new(saved.unwrap_or_default()))
    }

    /// Saves text field `id` as `key` (Enter, or leaving it) once its value is valid.
    pub fn commit_settings_field(&mut self, id: &'static str, key: &'static str) {
        let Some(edit) = self.settings_ui.fields.get(id) else {
            return;
        };
        let typed = edit.text.trim().to_owned();
        let value = match field_value(key, &typed) {
            Ok(value) => value,
            Err(problem) => {
                self.settings_ui.field_errors.insert(id, problem.to_owned());
                return;
            }
        };
        self.settings_ui.field_errors.remove(id);
        let saved = self.setting(key, Scope::Server, &Value::Null);
        self.settings_ui.fields.remove(id);
        if saved != value {
            self.set_setting(key, Scope::Server, value, &Value::Null);
        }
    }

    /// Reads the server's settings and providers again.
    pub fn reload_server_settings(&mut self) {
        self.settings_ui.server.clear();
        self.send(UiCommand::LoadSettings);
        self.send(UiCommand::RefreshProviders);
    }

    fn save_device_settings(&mut self) {
        // The sidebar reads the Working section setting through the view model.
        self.refresh();
        let Some(home) = &self.settings_ui.home else {
            return;
        };
        self.settings_ui.device_error = match self.settings_ui.device.save(home) {
            Ok(()) => None,
            Err(error) => {
                tracing::warn!(%error, "could not remember this device's settings");
                Some(error.to_string())
            }
        };
    }

    /// Whether Restore device defaults has anything to restore.
    #[must_use]
    pub fn device_settings_changed(&self) -> bool {
        !self.settings_ui.device.is_default()
            || self.theme != crate::app::ThemeChoice::System
            || self.theme_id != ThemePreset::T3Code.id()
    }

    /// This device's preferences, light-or-dark and the theme back to their defaults.
    pub fn restore_device_defaults(&mut self) {
        self.settings_ui.menu = None;
        self.settings_ui.device.clear();
        self.save_device_settings();
        if self.theme_id != ThemePreset::T3Code.id() {
            self.set_theme(ThemePreset::T3Code.id());
        }
        if self.theme != crate::app::ThemeChoice::System {
            self.set_appearance_mode(crate::app::ThemeChoice::System);
        }
    }

    /// Opens the dropdown of setting `id` (again: closes it).
    pub fn toggle_settings_menu(&mut self, id: &'static str) {
        let ui = &mut self.settings_ui;
        ui.menu = if ui.menu == Some(id) { None } else { Some(id) };
    }

    /// Closes the open dropdown.
    pub fn close_settings_menu(&mut self) {
        self.settings_ui.menu = None;
    }

    /// Saves the worktrees directory field (Enter or leaving it), once it validates.
    pub fn commit_worktrees_directory(&mut self) {
        let Some(draft) = &self.settings_draft else {
            return;
        };
        let mut candidate = draft.clone();
        self.settings_directory
            .text
            .trim()
            .clone_into(&mut candidate.worktrees_directory);
        self.settings_errors = candidate.validate();
        if self.settings_errors.is_empty() {
            let typed = candidate.worktrees_directory;
            if draft.worktrees_directory.trim() != typed {
                self.edit_settings(|draft| draft.worktrees_directory = typed);
                self.save_settings();
            }
        }
    }
}

/// The value a text field saves as `key`, or why it can't.
fn field_value(key: &str, typed: &str) -> Result<Value, &'static str> {
    match key {
        "sidebarAutoSettleAfterDays" => typed
            .parse::<u32>()
            .ok()
            .filter(|days| (1..=90).contains(days))
            .map(Value::from)
            .ok_or("Enter a whole number of days from 1 to 90."),
        "branchNamePrefix" if typed.contains(char::is_whitespace) => {
            Err("A branch prefix cannot contain spaces.")
        }
        "addProjectBaseDirectory" if !typed.is_empty() => {
            t3_client_runtime::settings::server_path_problem(typed)
                .map_or_else(|| Ok(Value::String(typed.to_owned())), Err)
        }
        _ => Ok(Value::String(typed.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_settings_keep_only_what_differs_and_survive_a_reload() {
        let home = tempfile::tempdir().expect("a home");
        let mut device = DeviceSettings::default();
        device.set("confirmThreadDelete", json!(false), &json!(true));
        device.set("notificationMode", json!("off"), &json!("off"));
        assert!(!device.is_default());
        device.save(home.path()).expect("saved");
        let loaded = DeviceSettings::load(home.path());
        assert_eq!(loaded, device);
        assert_eq!(
            loaded.get("confirmThreadDelete", &json!(true)),
            json!(false)
        );
        assert_eq!(loaded.get("notificationMode", &json!("off")), json!("off"));
        let mut restored = loaded;
        restored.set("confirmThreadDelete", json!(true), &json!(true));
        assert!(restored.is_default(), "a default value is forgotten");
    }

    #[test]
    fn navigation_entries_all_show_until_one_is_hidden() {
        let mut device = DeviceSettings::default();
        assert!(device.nav_pull_requests() && device.nav_issues() && device.nav_usage());
        device.set(HIDDEN_NAVIGATION_ENTRIES, json!(["usage"]), &json!([]));
        assert!(device.nav_pull_requests() && device.nav_issues());
        assert!(!device.nav_usage());
        assert_eq!(device.hidden_navigation_entries(), ["usage"]);
    }

    #[test]
    fn every_section_has_a_unique_route_and_a_nav_slot() {
        let mut slugs: Vec<&str> = SettingsSection::ALL.iter().map(|s| s.slug()).collect();
        slugs.sort_unstable();
        slugs.dedup();
        assert_eq!(slugs.len(), 23);
        let listed: usize = NAV_GROUPS.iter().map(|(_, pages)| pages.len()).sum();
        assert_eq!(listed, 23, "every page is in the navigation");
    }
}
