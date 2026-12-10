//! The settings form: a typed draft of the server settings a native client edits, its
//! validation, and the `server.updateSettings` patch it saves. The server merges a patch key by
//! key without checking it, so a draft that fails validation is never sent.

use serde_json::{Map, Value, json};

use crate::commands::RuntimeMode;
use crate::wire::ServerSettings;

/// `responseStreamingMode` (`ResponseStreamingMode`): how assistant text reaches the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamingMode {
    /// Paragraph by paragraph (the default).
    Paragraph,
    /// Once the turn is complete.
    Turn,
}

impl StreamingMode {
    /// Every mode.
    pub const ALL: [Self; 2] = [Self::Paragraph, Self::Turn];

    /// The wire literal.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Paragraph => "paragraph",
            Self::Turn => "turn",
        }
    }

    /// The label a picker shows.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Paragraph => "By paragraph",
            Self::Turn => "When the turn ends",
        }
    }

    /// Parses a wire literal.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

/// A field of the form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsField {
    /// `defaultRuntimeMode`.
    DefaultRuntimeMode,
    /// `responseStreamingMode`.
    ResponseStreaming,
    /// `keepAwakeWhileAgentsWork`.
    KeepAwake,
    /// `enableProviderUpdateChecks`.
    ProviderUpdateChecks,
    /// `continueThreadsAfterServerUpdate`.
    ContinueAfterUpdate,
    /// `worktreesDirectory`.
    WorktreesDirectory,
}

/// Why a field cannot be saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    /// The field.
    pub field: SettingsField,
    /// What to fix, in the UI's words.
    pub message: String,
}

/// The editable settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsDraft {
    /// The runtime mode new threads start in.
    pub default_runtime_mode: RuntimeMode,
    /// How replies stream.
    pub streaming: StreamingMode,
    /// Keep the machine awake while agents work.
    pub keep_awake: bool,
    /// Check providers for updates.
    pub provider_update_checks: bool,
    /// Continue running threads after a server update.
    pub continue_after_update: bool,
    /// Where new worktrees go; empty means the server's default.
    pub worktrees_directory: String,
}

/// The longest server path a form accepts, in bytes.
pub const MAX_PATH_BYTES: usize = 4_096;

fn is_absolute(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with("~/")
        || path == "~"
        || path.starts_with("\\\\")
        || path.as_bytes().get(..3).is_some_and(|head| {
            head[0].is_ascii_alphabetic()
                && head[1] == b':'
                && (head[2] == b'\\' || head[2] == b'/')
        })
}

/// Why `path` (trimmed, non-empty) is not a usable absolute path on the server, if it is not:
/// what the settings form and the Add project form both check.
#[must_use]
pub fn server_path_problem(path: &str) -> Option<&'static str> {
    if path.chars().any(char::is_control) {
        Some("The path cannot contain control characters.")
    } else if path.len() > MAX_PATH_BYTES {
        Some("The path is too long.")
    } else if !is_absolute(path) {
        Some("Use an absolute path.")
    } else {
        None
    }
}

/// `path` without trailing separators, keeping a root (`/`, `C:\`) whole.
#[must_use]
pub fn trim_trailing_separators(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let drive_root = trimmed.len() == 2 && trimmed.as_bytes()[1] == b':';
    if trimmed.is_empty() || drive_root {
        path
    } else {
        trimmed
    }
}

impl SettingsDraft {
    /// The draft of `settings`; unknown literals fall back to the defaults.
    #[must_use]
    pub fn from_settings(settings: &ServerSettings) -> Self {
        Self {
            default_runtime_mode: RuntimeMode::parse(&settings.default_runtime_mode)
                .unwrap_or(RuntimeMode::FullAccess),
            streaming: StreamingMode::parse(&settings.response_streaming_mode)
                .unwrap_or(StreamingMode::Paragraph),
            keep_awake: settings.keep_awake_while_agents_work,
            provider_update_checks: settings.enable_provider_update_checks,
            continue_after_update: settings.continue_threads_after_server_update,
            worktrees_directory: settings.worktrees_directory.clone(),
        }
    }

    /// Every problem with the draft; empty when it can be saved.
    #[must_use]
    pub fn validate(&self) -> Vec<FieldError> {
        let mut errors = Vec::new();
        let directory = self.worktrees_directory.trim();
        let problem = if directory.is_empty() {
            None
        } else {
            server_path_problem(directory)
        };
        if let Some(message) = problem {
            errors.push(FieldError {
                field: SettingsField::WorktreesDirectory,
                message: message.to_owned(),
            });
        }
        errors
    }

    /// The `server.updateSettings` patch from `saved` to this draft: only the keys that changed.
    #[must_use]
    pub fn patch(&self, saved: &ServerSettings) -> Map<String, Value> {
        let base = Self::from_settings(saved);
        let mut patch = Map::new();
        if self.default_runtime_mode != base.default_runtime_mode {
            patch.insert(
                "defaultRuntimeMode".into(),
                json!(self.default_runtime_mode.as_str()),
            );
        }
        if self.streaming != base.streaming {
            patch.insert(
                "responseStreamingMode".into(),
                json!(self.streaming.as_str()),
            );
        }
        if self.keep_awake != base.keep_awake {
            patch.insert("keepAwakeWhileAgentsWork".into(), json!(self.keep_awake));
        }
        if self.provider_update_checks != base.provider_update_checks {
            patch.insert(
                "enableProviderUpdateChecks".into(),
                json!(self.provider_update_checks),
            );
        }
        if self.continue_after_update != base.continue_after_update {
            patch.insert(
                "continueThreadsAfterServerUpdate".into(),
                json!(self.continue_after_update),
            );
        }
        let directory = self.worktrees_directory.trim();
        if directory != base.worktrees_directory.trim() {
            patch.insert("worktreesDirectory".into(), json!(directory));
        }
        patch
    }
}

/// The font families a client reads from the server settings (`FontFamilyPreference`: at most
/// 200 characters and no control characters; anything else reads as empty, the system default).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FontFamilyPreferences {
    /// `fontFamilySans`.
    pub sans: String,
    /// `fontFamilyCode`.
    pub code: String,
    /// `fontFamilyComposer`.
    pub composer: String,
    /// `fontFamilyTerminal`.
    pub terminal: String,
}

/// The longest font family a setting accepts, in bytes (`FontFamilyPreference`).
pub const MAX_FONT_FAMILY_BYTES: usize = 200;

/// Sanitizes one font family setting: trimmed, and empty when overlong or holding control
/// characters, so a bad value falls back to the system default instead of breaking the UI.
#[must_use]
pub fn sanitize_font_family(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.chars().any(char::is_control) || trimmed.len() > MAX_FONT_FAMILY_BYTES {
        return String::new();
    }
    trimmed.to_owned()
}

/// The font families the server settings carry, sanitized (`read_font_families`).
#[must_use]
pub fn read_font_families(settings: &ServerSettings) -> FontFamilyPreferences {
    FontFamilyPreferences {
        sans: sanitize_font_family(&settings.font_family_sans),
        code: sanitize_font_family(&settings.font_family_code),
        composer: sanitize_font_family(&settings.font_family_composer),
        terminal: sanitize_font_family(&settings.font_family_terminal),
    }
}

/// Whether usage bars show the used amount instead of the remaining (`usageLimitsShowUsed`);
/// false by default.
#[must_use]
pub fn usage_limits_show_used(settings: &ServerSettings) -> bool {
    settings.usage_limits_show_used.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_patch_holds_only_changed_keys() {
        let saved = ServerSettings::default();
        let mut draft = SettingsDraft::from_settings(&saved);
        assert!(
            draft.patch(&saved).is_empty(),
            "an untouched draft saves nothing"
        );
        draft.default_runtime_mode = RuntimeMode::ApprovalRequired;
        draft.keep_awake = false;
        draft.worktrees_directory = "  /srv/worktrees  ".into();
        let patch = draft.patch(&saved);
        assert_eq!(
            Value::Object(patch),
            json!({
                "defaultRuntimeMode": "approval-required",
                "keepAwakeWhileAgentsWork": false,
                "worktreesDirectory": "/srv/worktrees",
            })
        );
    }

    #[test]
    fn worktree_paths_must_be_absolute_and_clean() {
        let mut draft = SettingsDraft::from_settings(&ServerSettings::default());
        for ok in [
            "",
            "/srv/w",
            "~/worktrees",
            "C:\\worktrees",
            "\\\\host\\share",
        ] {
            draft.worktrees_directory = ok.into();
            assert!(draft.validate().is_empty(), "case {ok:?}");
        }
        for bad in ["relative/dir", "/tmp/a\u{0}b", "/tmp/a\nb"] {
            draft.worktrees_directory = bad.into();
            let errors = draft.validate();
            assert_eq!(errors.len(), 1, "case {bad:?}");
            assert_eq!(errors[0].field, SettingsField::WorktreesDirectory);
        }
        draft.worktrees_directory = format!("/{}", "a".repeat(MAX_PATH_BYTES));
        assert_eq!(draft.validate().len(), 1, "an overlong path");
    }

    #[test]
    fn server_paths_keep_their_roots_and_refuse_lookalikes() {
        for ok in ["/", "/srv/a", "~/code", "C:\\code", "\\\\host\\share"] {
            assert_eq!(server_path_problem(ok), None, "case {ok:?}");
        }
        for bad in ["1:not-a-drive", "C:relative", "code/a", "/a\u{0}b"] {
            assert!(server_path_problem(bad).is_some(), "case {bad:?}");
        }
        let trimmed: Vec<&str> = ["/", "/srv/a//", "C:\\", "C:\\code\\", "\\\\host\\share\\"]
            .into_iter()
            .map(trim_trailing_separators)
            .collect();
        assert_eq!(
            trimmed,
            ["/", "/srv/a", "C:\\", "C:\\code", "\\\\host\\share"]
        );
    }

    #[test]
    fn font_families_sanitize_to_the_system_default() {
        let mut settings = ServerSettings::default();
        assert_eq!(
            read_font_families(&settings),
            FontFamilyPreferences::default(),
            "empty means the system default"
        );
        settings.font_family_sans = "  Inter, system-ui  ".into();
        settings.font_family_code = "JetBrains Mono".into();
        settings.font_family_composer = "a".repeat(MAX_FONT_FAMILY_BYTES + 1);
        settings.font_family_terminal = "has\u{0}control".into();
        let families = read_font_families(&settings);
        assert_eq!(families.sans, "Inter, system-ui", "trimmed");
        assert_eq!(families.code, "JetBrains Mono");
        assert!(
            families.composer.is_empty(),
            "an overlong family falls back"
        );
        assert!(families.terminal.is_empty(), "control characters fall back");
    }

    #[test]
    fn usage_bars_show_used_only_when_asked() {
        let settings = ServerSettings::default();
        assert!(!usage_limits_show_used(&settings), "off by default");
        let mut settings = settings;
        settings.usage_limits_show_used = crate::wire::UsageLimitsShowUsed(true);
        assert!(usage_limits_show_used(&settings));
    }

    #[test]
    fn unknown_literals_fall_back_to_defaults() {
        let settings = ServerSettings {
            default_runtime_mode: "weird".into(),
            response_streaming_mode: "turn".into(),
            ..ServerSettings::default()
        };
        let draft = SettingsDraft::from_settings(&settings);
        assert_eq!(draft.default_runtime_mode, RuntimeMode::FullAccess);
        assert_eq!(draft.streaming, StreamingMode::Turn);
    }
}
