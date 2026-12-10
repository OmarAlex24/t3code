//! The JSON a UI parity export writes per scenario and appearance, and the checks it computes.
//!
//! `t3-ui-rune --ui-parity-export` writes one [`UiParitySnapshot`] per scenario and appearance;
//! `rust/scripts/ui-parity/compare_parity.py` checks them against `rust/parity/`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// One of the canonical UI parity scenarios.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UiParityScenarioId {
    /// A finished reply with a wide Markdown table, file chips, its footer and the details card.
    ChatRichMarkdown,
    /// A running turn's work log and the background line under it.
    ChatActiveTurn,
    /// Inline image chips in the composer's draft and in a sent message.
    ChatComposerImageChips,
    /// Settings → General.
    SettingsGeneral,
    /// Settings → Providers.
    SettingsProviders,
    /// Settings → Environments as the map.
    SettingsEnvironmentsMap,
    /// The issues list with one issue open beside it.
    IssuesSplit,
    /// The pull requests list with one pull request open beside it.
    PullRequestsSplit,
    /// A prompt's four images in a collage above its bubble, its footer, a task delegated to a
    /// linked environment in the lineage, and a failed task's notice heading the run it woke.
    ChatAttachmentsCollage,
    /// The sidebar's shelves: the inbox, Working open, and the slim Snoozed and Settled rows.
    SidebarPopulated,
    /// The command palette over a thread.
    CommandPalette,
    /// The Usage modal on its Cost tab.
    UsageModal,
    /// A sidebar row's hover card beside the sidebar: title, project, machine, branch, worktree,
    /// model and the linked pull requests with a stack and `+N more`.
    SidebarHoverPreview,
    /// The right split pane beside the chat with its `Open a surface` launcher.
    SurfacePickerSplit,
    /// The details card of a thread with 28 linked pull requests, three previous agents and no
    /// project scripts.
    ChatDetailsLinkedPrs,
    /// Six pasted images in the composer's strip with their inline chips.
    ComposerMultiAttachments,
    /// The right split pane's Files surface: the explorer beside a highlighted Rust file.
    SurfaceFiles,
    /// The right split pane's Side chat surface: a side conversation and its own composer.
    SurfaceSideChat,
    /// Settings → Secrets with two 1Password providers.
    SettingsSecrets,
    /// `Add Action` (`+ Add project script`) open over the chat and its details card.
    ProjectScriptModal,
}

impl UiParityScenarioId {
    /// Every scenario, in export order.
    pub const ALL: [Self; 20] = [
        Self::ChatRichMarkdown,
        Self::ChatActiveTurn,
        Self::ChatComposerImageChips,
        Self::SettingsGeneral,
        Self::SettingsProviders,
        Self::SettingsEnvironmentsMap,
        Self::IssuesSplit,
        Self::PullRequestsSplit,
        Self::ChatAttachmentsCollage,
        Self::SidebarPopulated,
        Self::CommandPalette,
        Self::UsageModal,
        Self::SidebarHoverPreview,
        Self::SurfacePickerSplit,
        Self::ChatDetailsLinkedPrs,
        Self::ComposerMultiAttachments,
        Self::SurfaceFiles,
        Self::SurfaceSideChat,
        Self::SettingsSecrets,
        Self::ProjectScriptModal,
    ];

    /// The kebab-case id, as serialized and used in file names.
    pub fn slug(self) -> &'static str {
        match self {
            Self::ChatRichMarkdown => "chat-rich-markdown",
            Self::ChatActiveTurn => "chat-active-turn",
            Self::ChatComposerImageChips => "chat-composer-image-chips",
            Self::SettingsGeneral => "settings-general",
            Self::SettingsProviders => "settings-providers",
            Self::SettingsEnvironmentsMap => "settings-environments-map",
            Self::IssuesSplit => "issues-split",
            Self::PullRequestsSplit => "pull-requests-split",
            Self::ChatAttachmentsCollage => "chat-attachments-collage",
            Self::SidebarPopulated => "sidebar-populated",
            Self::CommandPalette => "command-palette",
            Self::UsageModal => "usage-modal",
            Self::SidebarHoverPreview => "sidebar-hover-preview",
            Self::SurfacePickerSplit => "surface-picker-split",
            Self::ChatDetailsLinkedPrs => "chat-details-linked-prs",
            Self::ComposerMultiAttachments => "composer-multi-attachments",
            Self::SurfaceFiles => "surface-files",
            Self::SurfaceSideChat => "surface-side-chat",
            Self::SettingsSecrets => "settings-secrets",
            Self::ProjectScriptModal => "project-script-modal",
        }
    }

    /// The scenario a [`Self::slug`] names.
    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|scenario| scenario.slug() == slug)
    }
}

/// The appearance a scenario renders in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiParityAppearance {
    /// The light theme.
    Light,
    /// The dark theme.
    Dark,
}

impl UiParityAppearance {
    /// Both appearances, in export order.
    pub const ALL: [Self; 2] = [Self::Light, Self::Dark];

    /// `light` or `dark`, as serialized and used in file names.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// Whether this is the dark theme.
    pub fn is_dark(self) -> bool {
        self == Self::Dark
    }
}

/// Structured geometry and content metrics of one snapshot. `None` means "not applicable in this
/// scenario" and serializes as `null` (the key is always present).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UiParityMetrics {
    /// The settings route modal, `[x, y, width, height]`.
    pub modal_rect: Option<[f32; 4]>,
    /// The settings navigation's width.
    pub nav_width: Option<f32>,
    /// One settings navigation row's height.
    pub nav_row_height: Option<f32>,
    /// The space between the first navigation group's last row and the next group's heading.
    pub nav_group_gap: Option<f32>,
    /// The settings sections the navigation lists, by slug.
    pub nav_visible_sections: Vec<String>,
    /// The settings header's height, else the workspace topbar's.
    pub header_height: Option<f32>,
    /// The thread details card's width.
    pub details_card_width: Option<f32>,
    /// How far any Markdown table cell reaches past its message lane, in points.
    pub max_table_right_overflow_pt: f32,
    /// Raw attachment or context markers shown outside code (see [`forbidden_leaks`]).
    pub forbidden_leaks: Vec<String>,
    /// The space from a prompt's images down to its bubble; positive when they sit above it.
    pub media_bubble_gap: Option<f32>,
    /// The blank room between a prompt's media frame and its leftmost image.
    pub media_left_gap: Option<f32>,
    /// How far a failed task's notice reaches below the top of the `Worked for` row of the run
    /// it woke; at most 0 when the notice heads that run.
    pub notice_past_worked_for: Option<f32>,
    /// Every row the command palette lists, top to bottom by key, scrolled into view or not;
    /// empty while it is closed.
    pub palette_rows: Vec<String>,
    /// How many of the palette's rows draw their project's favicon while it is open, `None` while
    /// it is closed.
    pub palette_favicons: Option<u32>,
    /// Each option a palette submenu draws, as `<row>><option>`; empty while it is closed.
    pub palette_submenus: Vec<String>,
    /// How far the composer's leftmost attached thumbnail sits right of its strip's left edge;
    /// negative when it is clipped. `None` without attachments.
    #[serde(default)]
    pub attachment_strip_left_gap: Option<f32>,
    /// How many thumbnails the composer's strip draws, `None` without attachments.
    #[serde(default)]
    pub attachment_thumbnails: Option<u32>,
    /// How far the sidebar's hover card reaches past the window's edges (0 when inside), `None`
    /// while it is closed.
    #[serde(default)]
    pub hover_card_overflow: Option<f32>,
    /// The space between the sidebar's right edge and its hover card, `None` while it is closed.
    #[serde(default)]
    pub hover_card_gap: Option<f32>,
}

/// One scenario rendered in one appearance: what `--ui-parity-export` writes as
/// `<scenario>.<appearance>.snapshot.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiParitySnapshot {
    /// The scenario.
    pub scenario: UiParityScenarioId,
    /// The appearance.
    pub appearance: UiParityAppearance,
    /// The window, `[width, height]` in points.
    pub viewport: [u32; 2],
    /// Every keyed element on screen, `[x, y, width, height]` in points.
    pub rects: BTreeMap<String, [f32; 4]>,
    /// The texts on screen, trimmed, each once, in tree order.
    pub visible_texts: Vec<String>,
    /// The geometry audit's problems, one line each.
    pub audit_problems: Vec<String>,
    /// The structured metrics.
    pub metrics: UiParityMetrics,
}

impl UiParitySnapshot {
    /// `<scenario>.<appearance>`.
    pub fn file_stem(&self) -> String {
        format!("{}.{}", self.scenario.slug(), self.appearance.slug())
    }

    /// `<scenario>.<appearance>.snapshot.json`.
    pub fn snapshot_file_name(&self) -> String {
        format!("{}.snapshot.json", self.file_stem())
    }

    /// `<scenario>.<appearance>.png`.
    pub fn png_file_name(&self) -> String {
        format!("{}.png", self.file_stem())
    }

    /// Pretty JSON, as the export writes it.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

/// Markers of a raw attachment or context reference that must never reach the screen outside code.
pub const FORBIDDEN_MARKERS: [&str; 3] = ["ref=image_", "t3-context://", "[Image: "];

/// One run of text on screen; `code` is true inside a code block or inline code span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextRun<'a> {
    /// The text.
    pub text: &'a str,
    /// Whether it is code.
    pub code: bool,
}

/// `text` without its backtick-delimited inline code spans; a lone trailing backtick stays.
fn outside_inline_code(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('`') {
        let Some(close) = rest[open + 1..].find('`') else {
            break;
        };
        kept.push_str(&rest[..open]);
        rest = &rest[open + 1 + close + 1..];
    }
    kept.push_str(rest);
    kept
}

/// Every forbidden marker shown outside code, one line per run and marker, in order.
pub fn forbidden_leaks<'a>(runs: impl IntoIterator<Item = TextRun<'a>>) -> Vec<String> {
    let mut leaks: Vec<String> = Vec::new();
    for run in runs.into_iter().filter(|run| !run.code) {
        let prose = outside_inline_code(run.text);
        for marker in FORBIDDEN_MARKERS {
            if prose.contains(marker) {
                let clipped: String = run.text.chars().take(80).collect();
                let line = format!("{marker} in {clipped:?}");
                if !leaks.contains(&line) {
                    leaks.push(line);
                }
            }
        }
    }
    leaks
}

/// How far, in points, the rightmost of `children` reaches past `container`'s right edge; 0 when none does.
pub fn right_overflow(container: [f32; 4], children: impl IntoIterator<Item = [f32; 4]>) -> f32 {
    let edge = container[0] + container[2];
    children
        .into_iter()
        .map(|child| child[0] + child[2] - edge)
        .fold(0.0, f32::max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn scenario_slugs_round_trip() {
        let unique: std::collections::HashSet<_> = UiParityScenarioId::ALL.iter().collect();
        assert_eq!(unique.len(), UiParityScenarioId::ALL.len());
        for id in UiParityScenarioId::ALL {
            assert_eq!(
                serde_json::to_value(id).unwrap(),
                Value::String(id.slug().into())
            );
            assert_eq!(UiParityScenarioId::from_slug(id.slug()), Some(id));
        }
        assert_eq!(UiParityScenarioId::from_slug("nope"), None);
        for appearance in UiParityAppearance::ALL {
            assert_eq!(
                serde_json::to_value(appearance).unwrap(),
                Value::String(appearance.slug().into())
            );
            assert_eq!(
                serde_json::from_value::<UiParityAppearance>(Value::String(
                    appearance.slug().into()
                ))
                .unwrap(),
                appearance
            );
        }
        assert!(UiParityAppearance::Dark.is_dark() && !UiParityAppearance::Light.is_dark());
    }

    #[test]
    fn snapshot_json_has_the_exact_keys() {
        let snapshot = UiParitySnapshot {
            scenario: UiParityScenarioId::ChatRichMarkdown,
            appearance: UiParityAppearance::Dark,
            viewport: [1440, 900],
            rects: BTreeMap::from([("sidebar".to_owned(), [0.0, 0.0, 256.0, 900.0])]),
            visible_texts: vec!["Hello".into()],
            audit_problems: Vec::new(),
            metrics: UiParityMetrics {
                nav_width: Some(240.0),
                ..UiParityMetrics::default()
            },
        };
        let value = serde_json::to_value(&snapshot).unwrap();
        let keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "scenario",
                "appearance",
                "viewport",
                "rects",
                "visible_texts",
                "audit_problems",
                "metrics"
            ]
        );
        let metric_keys: Vec<&str> = value["metrics"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            metric_keys,
            [
                "modal_rect",
                "nav_width",
                "nav_row_height",
                "nav_group_gap",
                "nav_visible_sections",
                "header_height",
                "details_card_width",
                "max_table_right_overflow_pt",
                "forbidden_leaks",
                "media_bubble_gap",
                "media_left_gap",
                "notice_past_worked_for",
                "palette_rows",
                "palette_favicons",
                "palette_submenus",
                "attachment_strip_left_gap",
                "attachment_thumbnails",
                "hover_card_overflow",
                "hover_card_gap"
            ]
        );
        assert_eq!(value["scenario"], "chat-rich-markdown");
        assert_eq!(value["appearance"], "dark");
        assert!(value["metrics"]["modal_rect"].is_null());
        assert_eq!(value["metrics"]["nav_width"], 240.0);
        assert!(value["metrics"]["palette_favicons"].is_null());
        assert_eq!(
            value["metrics"]["palette_submenus"],
            Value::Array(Vec::new())
        );
        assert_eq!(snapshot.file_stem(), "chat-rich-markdown.dark");
        assert_eq!(
            snapshot.snapshot_file_name(),
            "chat-rich-markdown.dark.snapshot.json"
        );
        assert_eq!(snapshot.png_file_name(), "chat-rich-markdown.dark.png");
        let decoded: UiParitySnapshot =
            serde_json::from_str(&snapshot.to_json_pretty().unwrap()).unwrap();
        assert_eq!(decoded, snapshot);
    }

    fn prose(text: &str) -> TextRun<'_> {
        TextRun { text, code: false }
    }

    #[test]
    fn leaks_flag_raw_markers_outside_code_only() {
        let legacy = forbidden_leaks([prose("[Image: old.png; ref=image_old]")]);
        assert_eq!(legacy.len(), 2, "{legacy:?}");
        assert!(legacy[0].starts_with("ref=image_ in "), "{legacy:?}");
        assert!(legacy[1].starts_with("[Image:  in "), "{legacy:?}");
        let reference = "![a.png](t3-context://v1/image/x)";
        let leaked = forbidden_leaks([prose(reference)]);
        assert_eq!(leaked.len(), 1);
        assert!(leaked[0].starts_with("t3-context:// in "));
        assert!(
            forbidden_leaks([TextRun {
                text: reference,
                code: true
            }])
            .is_empty()
        );
        assert!(forbidden_leaks([prose("see `t3-context://v1/file/f` here")]).is_empty());
        assert_eq!(
            forbidden_leaks([prose("a `b` then t3-context://v1/x")]).len(),
            1
        );
        assert!(forbidden_leaks([prose("Copy · Fork · Reply")]).is_empty());
        assert_eq!(
            forbidden_leaks([prose(reference), prose(reference)]).len(),
            1,
            "deduplicated"
        );
        assert_eq!(
            forbidden_leaks([prose("an unmatched ` then t3-context://v1/x")]).len(),
            1,
            "a lone backtick opens no code span"
        );
    }

    #[test]
    fn right_overflow_measures_the_rightmost_spill() {
        let lane = [100.0, 0.0, 600.0, 400.0];
        assert_eq!(
            right_overflow(
                lane,
                [[120.0, 0.0, 200.0, 20.0], [400.0, 30.0, 300.0, 20.0]]
            ),
            0.0
        );
        assert_eq!(right_overflow(lane, [[500.0, 10.0, 212.5, 20.0]]), 12.5);
        assert_eq!(right_overflow(lane, []), 0.0);
        assert_eq!(right_overflow(lane, [[50.0, 0.0, 10.0, 10.0]]), 0.0);
    }
}
