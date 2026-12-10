//! The command palette's results (`CommandPalette.logic.ts`): actions and recent threads at rest;
//! a query searches actions, submenu options (`Change theme: Ember`), threads and settings, ranked
//! the way a keyboard user expects (title prefix, then word prefix, then substring, then in-order
//! letters). `New thread in…`, `Change theme` and `Change appearance` open submenus.

use t3_contracts::DateTimeUtc;
use t3_contracts::base::WireString as _;

use t3_contracts::orchestration_v2::OrchestrationV2ThreadShell;

use crate::store::ClientStore;
use crate::view_model::ProjectBadge;

/// A submenu the palette steps into (`CommandPaletteSubmenuItem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteSubmenu {
    /// `New thread in...`: every project.
    NewThreadIn,
    /// `Change theme`: every theme.
    Theme,
    /// `Change appearance`: System, Light, Dark.
    Appearance,
}

impl PaletteSubmenu {
    /// The submenu row's title, and its options' prefix in a search.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::NewThreadIn => "New thread in...",
            Self::Theme => "Change theme",
            Self::Appearance => "Change appearance",
        }
    }

    /// `buildNestedSearchItems`' prefix: the title less its ellipsis, then `: ` unless it had one.
    fn prefix(self) -> &'static str {
        match self {
            Self::NewThreadIn => "New thread in ",
            Self::Theme => "Change theme: ",
            Self::Appearance => "Change appearance: ",
        }
    }

    fn section(self) -> PaletteSection {
        match self {
            Self::NewThreadIn => PaletteSection::Projects,
            Self::Theme => PaletteSection::Themes,
            Self::Appearance => PaletteSection::Appearance,
        }
    }
}

/// The appearance modes `Change appearance` offers (`APPEARANCE_OPTIONS`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PaletteAppearance {
    /// Follow the system.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

impl PaletteAppearance {
    /// In the order the submenu lists them.
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// Its label.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

/// What choosing a palette item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    /// Opens a thread.
    OpenThread(String),
    /// Starts a thread in the active project.
    NewThread,
    /// Starts a thread in this project.
    NewThreadIn(String),
    /// Opens the Add project form.
    AddProject,
    /// Steps into a submenu.
    OpenSubmenu(PaletteSubmenu),
    /// Draws theme `id`.
    SetTheme(String),
    /// Draws light, dark or the system's.
    SetAppearance(PaletteAppearance),
    /// Collapses or expands the sidebar.
    ToggleSidebar,
    /// Opens or closes the terminal drawer.
    ToggleTerminal,
    /// Opens or closes the thread details panel.
    ToggleInspector,
    /// Opens the composer's model picker.
    OpenModelPicker,
    /// Settles (or brings back) the open thread.
    SettleThread,
    /// Pins (or unpins) the open thread.
    PinThread,
    /// Opens the visible thread before the open one.
    PreviousThread,
    /// Opens the visible thread after the open one.
    NextThread,
    /// Steps back through the opened threads.
    Back,
    /// Steps forward again.
    Forward,
    /// Opens the settings.
    OpenSettings,
    /// Opens the settings on a page (its slug), at a setting (its search id) when one is named.
    OpenSettingsAt {
        /// The page's slug.
        section: String,
        /// The setting's search id.
        setting: Option<String>,
    },
    /// Opens the usage view.
    OpenUsage,
    /// Opens the pull requests view.
    OpenPullRequests,
    /// Opens the issues view.
    OpenIssues,
    /// Reconnects to the server now.
    Reconnect,
    /// Opens the git panel on the open thread's checkout.
    OpenGit,
    /// Opens the MCP servers panel.
    OpenMcp,
    /// Opens the keybindings editor.
    OpenKeybindings,
    /// Opens the environments switcher and pairing form.
    OpenEnvironments,
}

/// The palette group an item belongs to, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PaletteSection {
    /// Commands.
    Actions,
    /// The most recently used threads, with no query.
    RecentThreads,
    /// Submenu options a query names (`nested-search`).
    Suggestions,
    /// Threads a query finds.
    Threads,
    /// Settings a query finds.
    Settings,
    /// `New thread in...`'s projects.
    Projects,
    /// `Change theme`'s themes.
    Themes,
    /// `Change appearance`'s modes.
    Appearance,
}

impl PaletteSection {
    /// The group heading.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Actions => "Actions",
            Self::RecentThreads => "Recent Threads",
            Self::Suggestions => "Suggestions",
            Self::Threads => "Threads",
            Self::Settings => "Settings",
            Self::Projects => "Projects",
            Self::Themes => "Change theme",
            Self::Appearance => "Change appearance",
        }
    }
}

/// What a thread row shows beside its title (`ThreadCommandSubtitle`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteThread {
    /// Its project's title; `None` once the project is gone.
    pub project_title: Option<String>,
    /// Its project's folder, whose icon the row draws.
    pub workspace_root: Option<String>,
    /// Its project's monogram, until the icon loads.
    pub badge: ProjectBadge,
    /// The environment it lives in.
    pub environment_label: String,
    /// Its branch.
    pub branch: Option<String>,
    /// Whether it works in a worktree.
    pub worktree: bool,
    /// The provider instance it runs on.
    pub provider_instance: Option<String>,
    /// Since it was last written in (`5m ago`).
    pub age: String,
    /// Whether it is the open thread.
    pub current: bool,
}

/// One palette row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    /// A stable key for the row.
    pub key: String,
    /// Its group.
    pub section: PaletteSection,
    /// The title.
    pub title: String,
    /// The muted line under it (project, path, `Settings · Appearance`).
    pub detail: String,
    /// More words a query finds it by.
    pub terms: String,
    /// The keyboard shortcut, as `mod+shift+s`, when it has one.
    pub shortcut: Option<&'static str>,
    /// What choosing it does.
    pub action: PaletteAction,
    /// Whether it is the theme or mode in use now (`Current`).
    pub current: bool,
    /// What a thread row shows besides its title.
    pub thread: Option<PaletteThread>,
}

impl PaletteItem {
    fn new(key: String, section: PaletteSection, title: impl Into<String>) -> Self {
        Self {
            key,
            section,
            title: title.into(),
            detail: String::new(),
            terms: String::new(),
            shortcut: None,
            action: PaletteAction::NewThread,
            current: false,
            thread: None,
        }
    }

    fn action(mut self, action: PaletteAction) -> Self {
        self.action = action;
        self
    }

    /// Whether choosing it steps into a submenu (the row ends in a chevron).
    #[must_use]
    pub fn opens_submenu(&self) -> bool {
        matches!(self.action, PaletteAction::OpenSubmenu(_))
    }
}

/// A theme `Change theme` offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteTheme {
    /// Its id.
    pub id: String,
    /// Its name.
    pub label: String,
    /// `For light mode` / `For dark mode` for a theme with one appearance; empty otherwise.
    pub detail: String,
}

/// A setting the palette finds (`settingsSearch.ts`' items).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaletteSetting {
    /// Its search id.
    pub id: &'static str,
    /// Its title.
    pub title: &'static str,
    /// Its page's slug.
    pub section: &'static str,
    /// Its page's name.
    pub section_label: &'static str,
    /// More words it answers to.
    pub terms: &'static str,
}

/// What the palette knows about the window.
#[derive(Debug, Clone, Copy, Default)]
pub struct PaletteContext<'a> {
    /// Whether a thread is open (the terminal, details and thread actions act on it).
    pub has_thread: bool,
    /// Whether the connection can be retried now.
    pub can_reconnect: bool,
    /// The clock the ages read, in Unix milliseconds.
    pub now_ms: i64,
    /// The open thread.
    pub selected_thread: Option<&'a str>,
    /// The submenu shown, if any.
    pub submenu: Option<PaletteSubmenu>,
    /// The theme drawn now.
    pub theme_id: &'a str,
    /// The appearance chosen now.
    pub appearance: PaletteAppearance,
    /// Every theme `Change theme` offers, in order.
    pub themes: &'a [PaletteTheme],
    /// The settings pages (slug and name), in the navigation's order.
    pub settings_sections: &'a [(&'static str, &'static str)],
    /// Every setting a search can find.
    pub settings: &'a [PaletteSetting],
}

/// How many recent threads an empty query lists (`RECENT_THREAD_LIMIT`).
const RECENT_THREADS: usize = 12;
/// How many threads a query lists (`PALETTE_THREAD_LIMIT`).
const THREAD_LIMIT: usize = 20;
/// How many rows a secondary group lists (`PALETTE_SECONDARY_LIMIT`): suggestions always, every
/// group but threads once threads match.
const SECONDARY_LIMIT: usize = 3;

/// A match score: higher is better, `None` when `query` does not match `text`.
#[must_use]
pub fn match_score(text: &str, query: &str) -> Option<u32> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let text = text.to_lowercase();
    if text.starts_with(&query) {
        return Some(400);
    }
    if text
        .split(|glyph: char| !glyph.is_alphanumeric())
        .any(|word| word.starts_with(&query))
    {
        return Some(300);
    }
    if text.contains(&query) {
        return Some(200);
    }
    let mut letters = text.chars();
    query
        .chars()
        .filter(|glyph| !glyph.is_whitespace())
        .all(|wanted| letters.any(|glyph| glyph == wanted))
        .then_some(100)
}

/// `relativeElapsedLabel`: `just now`, `5m ago`, `3h ago`, `2d ago`.
#[must_use]
pub fn relative_age(millis: i64) -> String {
    let minutes = millis.max(0) / 60_000;
    if minutes < 1 {
        "just now".to_owned()
    } else if minutes < 60 {
        format!("{minutes}m ago")
    } else if minutes < 60 * 24 {
        format!("{}h ago", minutes / 60)
    } else {
        format!("{}d ago", minutes / (60 * 24))
    }
}

/// A command: its key, title, shortcut (as `mod+shift+s`), extra search words and action.
type Command = (
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static str,
    PaletteAction,
);

fn command((key, title, shortcut, terms, action): Command) -> PaletteItem {
    PaletteItem {
        shortcut,
        terms: terms.to_owned(),
        ..PaletteItem::new(format!("action/{key}"), PaletteSection::Actions, title).action(action)
    }
}

fn submenu(menu: PaletteSubmenu, key: &'static str, terms: &'static str) -> Command {
    (
        key,
        menu.title(),
        None,
        terms,
        PaletteAction::OpenSubmenu(menu),
    )
}

/// The commands that need no open thread, after `New thread in…`.
fn window_commands() -> [Command; 11] {
    [
        (
            "add-project",
            "Add project",
            None,
            "add project open folder directory",
            PaletteAction::AddProject,
        ),
        submenu(
            PaletteSubmenu::Theme,
            "change-theme",
            "change theme appearance colors palette",
        ),
        submenu(
            PaletteSubmenu::Appearance,
            "change-appearance",
            "change appearance light dark system mode toggle",
        ),
        (
            "pull-requests",
            "Open pull requests",
            None,
            "pull requests prs review",
            PaletteAction::OpenPullRequests,
        ),
        (
            "issues",
            "Open issues",
            None,
            "issues bugs tracker",
            PaletteAction::OpenIssues,
        ),
        (
            "usage",
            "Open usage",
            Some("mod+u"),
            "usage use tokens cost spend limits stats analytics",
            PaletteAction::OpenUsage,
        ),
        (
            "settings",
            "Open settings",
            Some("mod+,"),
            "settings preferences configuration",
            PaletteAction::OpenSettings,
        ),
        (
            "sidebar",
            "Toggle sidebar",
            Some("mod+b"),
            "sidebar hide show collapse",
            PaletteAction::ToggleSidebar,
        ),
        (
            "mcp",
            "MCP Servers",
            None,
            "mcp servers tools",
            PaletteAction::OpenMcp,
        ),
        (
            "keybindings",
            "Keyboard Shortcuts",
            None,
            "keybindings shortcuts keys",
            PaletteAction::OpenKeybindings,
        ),
        (
            "environments",
            "Switch Environment / Pair",
            None,
            "environments pair connect remote",
            PaletteAction::OpenEnvironments,
        ),
    ]
}

/// The commands on the open thread.
fn thread_commands() -> [Command; 6] {
    [
        (
            "terminal",
            "Toggle terminal",
            Some("mod+j"),
            "terminal shell console",
            PaletteAction::ToggleTerminal,
        ),
        (
            "inspector",
            "Toggle thread details",
            Some("mod+i"),
            "thread details panel inspector",
            PaletteAction::ToggleInspector,
        ),
        (
            "model",
            "Change model",
            Some("mod+shift+m"),
            "model picker provider",
            PaletteAction::OpenModelPicker,
        ),
        (
            "git",
            "Git & Changes",
            Some("mod+shift+g"),
            "git changes diff commit",
            PaletteAction::OpenGit,
        ),
        (
            "settle",
            "Settle thread",
            Some("mod+shift+s"),
            "settle done archive",
            PaletteAction::SettleThread,
        ),
        (
            "pin",
            "Pin thread",
            Some("mod+shift+p"),
            "pin unpin",
            PaletteAction::PinThread,
        ),
    ]
}

/// Moving between threads.
fn navigation_commands() -> [Command; 4] {
    [
        (
            "previous-thread",
            "Previous thread",
            Some("mod+shift+["),
            "previous thread up",
            PaletteAction::PreviousThread,
        ),
        (
            "next-thread",
            "Next thread",
            Some("mod+shift+]"),
            "next thread down",
            PaletteAction::NextThread,
        ),
        (
            "back",
            "Go back",
            Some("mod+["),
            "back history navigation",
            PaletteAction::Back,
        ),
        (
            "forward",
            "Go forward",
            Some("mod+]"),
            "forward history navigation",
            PaletteAction::Forward,
        ),
    ]
}

/// The commands, in the web's order where it has them; the thread commands while one is open.
fn actions(store: &ClientStore, context: PaletteContext<'_>) -> Vec<PaletteItem> {
    let active_project = context
        .selected_thread
        .and_then(|thread_id| store.thread_or_archived(thread_id))
        .and_then(|thread| store.project(thread.project_id.as_str()))
        .or_else(|| store.projects().first())
        .map(|project| project.title.as_str().to_owned());
    let mut items = Vec::new();
    if let Some(project) = active_project {
        items.push(PaletteItem {
            title: format!("New thread in {project}"),
            ..command((
                "new-thread",
                "",
                Some("mod+shift+n"),
                "new thread chat create draft",
                PaletteAction::NewThread,
            ))
        });
        items.push(command(submenu(
            PaletteSubmenu::NewThreadIn,
            "new-thread-in",
            "new thread project pick choose select",
        )));
    }
    items.extend(window_commands().map(command));
    if context.has_thread {
        items.extend(thread_commands().map(command));
    }
    items.extend(navigation_commands().map(command));
    if context.can_reconnect {
        items.push(command((
            "reconnect",
            "Reconnect",
            None,
            "reconnect retry connection",
            PaletteAction::Reconnect,
        )));
    }
    items
}

/// A submenu's options.
fn submenu_items(
    store: &ClientStore,
    context: PaletteContext<'_>,
    menu: PaletteSubmenu,
) -> Vec<PaletteItem> {
    let section = menu.section();
    match menu {
        PaletteSubmenu::NewThreadIn => store
            .projects()
            .iter()
            .map(|project| PaletteItem {
                detail: project.workspace_root.as_str().to_owned(),
                ..PaletteItem::new(
                    format!("project/{}", project.id),
                    section,
                    project.title.as_str(),
                )
                .action(PaletteAction::NewThreadIn(project.id.to_string()))
            })
            .collect(),
        PaletteSubmenu::Theme => context
            .themes
            .iter()
            .map(|theme| PaletteItem {
                detail: theme.detail.clone(),
                current: theme.id == context.theme_id,
                ..PaletteItem::new(format!("theme/{}", theme.id), section, theme.label.clone())
                    .action(PaletteAction::SetTheme(theme.id.clone()))
            })
            .collect(),
        PaletteSubmenu::Appearance => PaletteAppearance::ALL
            .into_iter()
            .map(|mode| PaletteItem {
                current: mode == context.appearance,
                ..PaletteItem::new(
                    format!("appearance/{}", mode.label().to_lowercase()),
                    section,
                    mode.label(),
                )
                .action(PaletteAction::SetAppearance(mode))
            })
            .collect(),
    }
}

/// `buildNestedSearchItems`: every submenu option as one row (`Change theme: Ember`), unless the
/// query only names the submenu, which wants the submenu row itself.
fn suggestions(store: &ClientStore, context: PaletteContext<'_>, query: &str) -> Vec<PaletteItem> {
    let folded = query.trim().to_lowercase();
    [
        PaletteSubmenu::NewThreadIn,
        PaletteSubmenu::Theme,
        PaletteSubmenu::Appearance,
    ]
    .into_iter()
    .filter(|menu| {
        let stem = menu.title().trim_end_matches("...").to_lowercase();
        !stem.starts_with(&folded)
    })
    .flat_map(|menu| {
        submenu_items(store, context, menu)
            .into_iter()
            .map(move |item| PaletteItem {
                key: format!("suggestion/{}", item.key),
                section: PaletteSection::Suggestions,
                title: format!("{}{}", menu.prefix(), item.title),
                detail: String::new(),
                ..item
            })
    })
    .collect()
}

/// Every thread but deleted ones and subagents, the most recently used first.
fn threads(
    store: &ClientStore,
    context: PaletteContext<'_>,
    section: PaletteSection,
) -> Vec<PaletteItem> {
    let environment_label = store.config().map_or_else(
        || "This computer".to_owned(),
        |config| config.environment.label.as_str().to_owned(),
    );
    let mut threads: Vec<_> = store
        .threads()
        .iter()
        .filter(|thread| thread.deleted_at.is_none() && super::is_listed_lineage(thread))
        .collect();
    // The row's age is when it was last written in (`latestUserMessageAt ?? updatedAt`); the
    // order also counts later activity, which is what this client knows of recent use.
    let written = |thread: &OrchestrationV2ThreadShell| {
        thread.latest_user_message_at.map_or_else(
            || thread.updated_at.epoch_millis(),
            DateTimeUtc::epoch_millis,
        )
    };
    threads.sort_by_key(|thread| {
        std::cmp::Reverse(written(thread).max(thread.updated_at.epoch_millis()))
    });
    threads
        .into_iter()
        .map(|thread| {
            let project = store.project(thread.project_id.as_str());
            let project_title = project.map(|project| project.title.as_str().to_owned());
            let instance = thread
                .model_selection
                .get("instanceId")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(thread.provider_instance_id.as_ref());
            let current = context.selected_thread == Some(thread.id.as_str());
            PaletteItem {
                detail: project_title.clone().unwrap_or_default(),
                thread: Some(PaletteThread {
                    badge: ProjectBadge::for_name(project_title.as_deref().unwrap_or("No project")),
                    workspace_root: project
                        .map(|project| project.workspace_root.as_str().to_owned()),
                    project_title,
                    environment_label: environment_label.clone(),
                    branch: thread
                        .branch
                        .as_ref()
                        .map(|branch| branch.as_str().to_owned()),
                    worktree: thread.worktree_path.is_some(),
                    provider_instance: (!instance.is_empty()).then(|| instance.to_owned()),
                    age: relative_age(context.now_ms - written(thread)),
                    current,
                }),
                ..PaletteItem::new(
                    format!("thread/{}", thread.id),
                    section,
                    if thread.title.trim().is_empty() {
                        "New thread".to_owned()
                    } else {
                        thread.title.clone()
                    },
                )
                .action(PaletteAction::OpenThread(thread.id.to_string()))
            }
        })
        .collect()
}

/// Every settings page (`Settings: Appearance`) and setting (`Settings · Appearance`).
fn settings(context: PaletteContext<'_>) -> Vec<PaletteItem> {
    let pages = context
        .settings_sections
        .iter()
        .map(|&(slug, label)| PaletteItem {
            detail: "Settings".to_owned(),
            terms: format!("settings preferences {label}"),
            ..PaletteItem::new(
                format!("settings/{slug}"),
                PaletteSection::Settings,
                format!("Settings: {label}"),
            )
            .action(PaletteAction::OpenSettingsAt {
                section: slug.to_owned(),
                setting: None,
            })
        });
    let rows = context.settings.iter().map(|setting| PaletteItem {
        detail: format!("Settings · {}", setting.section_label),
        terms: format!("{} {}", setting.section_label, setting.terms),
        ..PaletteItem::new(
            format!("setting/{}", setting.id),
            PaletteSection::Settings,
            setting.title,
        )
        .action(PaletteAction::OpenSettingsAt {
            section: setting.section.to_owned(),
            setting: Some(setting.id.to_owned()),
        })
    });
    pages.chain(rows).collect()
}

/// The best of the title's score and, halved, the detail's and the extra words'.
fn score(item: &PaletteItem, query: &str) -> Option<u32> {
    match_score(&item.title, query).or_else(|| {
        let detail = match_score(&item.detail, query);
        let terms = match_score(&item.terms, query);
        detail.max(terms).map(|score| score / 2)
    })
}

/// Ranks `candidates` for `query` within their sections, cut to each section's limit.
fn rank(
    candidates: Vec<PaletteItem>,
    query: &str,
    limits: impl Fn(PaletteSection) -> usize,
) -> Vec<PaletteItem> {
    let mut scored: Vec<(u32, usize, PaletteItem)> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(order, item)| Some((score(&item, query)?, order, item)))
        .collect();
    // `rankSearchGroups`: the group with the better best match first, equal ones in their order.
    // Groups compare by match class, where a title's first word and a later one are both word
    // matches: "terminal" keeps Toggle terminal ahead of the Terminal settings.
    let mut best: std::collections::BTreeMap<PaletteSection, u32> =
        std::collections::BTreeMap::new();
    for (score, _, item) in &scored {
        let top = best.entry(item.section).or_default();
        *top = (*top).max((*score).min(300));
    }
    let group = |item: &PaletteItem| {
        (
            std::cmp::Reverse(best.get(&item.section).copied().unwrap_or_default()),
            item.section,
        )
    };
    scored.sort_by(|left, right| {
        group(&left.2)
            .cmp(&group(&right.2))
            .then(right.0.cmp(&left.0))
            .then(left.1.cmp(&right.1))
    });
    let mut shown: std::collections::BTreeMap<PaletteSection, usize> =
        std::collections::BTreeMap::new();
    scored
        .into_iter()
        .filter(|(_, _, item)| {
            let count = shown.entry(item.section).or_default();
            *count += 1;
            *count <= limits(item.section)
        })
        .map(|(_, _, item)| item)
        .collect()
}

/// The rows for `query`: the groups by their best match, each best first.
#[must_use]
pub fn palette_items(
    store: &ClientStore,
    context: PaletteContext<'_>,
    query: &str,
) -> Vec<PaletteItem> {
    if let Some(menu) = context.submenu {
        let options = rank(submenu_items(store, context, menu), query, |_| usize::MAX);
        // A query no option matches searches everything instead.
        if !options.is_empty() || query.trim().is_empty() {
            return options;
        }
        return palette_items(
            store,
            PaletteContext {
                submenu: None,
                ..context
            },
            query,
        );
    }
    if query.trim().is_empty() {
        let mut items = actions(store, context);
        items.extend(
            threads(store, context, PaletteSection::RecentThreads)
                .into_iter()
                .take(RECENT_THREADS),
        );
        return items;
    }
    let mut candidates = actions(store, context);
    candidates.extend(suggestions(store, context, query));
    candidates.extend(threads(store, context, PaletteSection::Threads));
    candidates.extend(settings(context));
    let threads_match = candidates
        .iter()
        .any(|item| item.section == PaletteSection::Threads && score(item, query).is_some());
    rank(candidates, query, |section| match section {
        PaletteSection::Threads => THREAD_LIMIT,
        PaletteSection::Suggestions => SECONDARY_LIMIT,
        _ if threads_match => SECONDARY_LIMIT,
        _ => usize::MAX,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_fixtures::{project_json, snapshot, thread_json};
    use crate::wire::ShellStreamItem;

    fn store() -> ClientStore {
        let mut store = ClientStore::new();
        store.apply_shell_item(ShellStreamItem::Snapshot(Box::new(snapshot(
            4,
            &[project_json("p1", "postplan", "/w/postplan")],
            &[
                thread_json("t1", "p1", "Add expiring draft share links", &json!({})),
                thread_json(
                    "t2",
                    "p1",
                    "Require login for uploads",
                    &json!({"updatedAt": "2026-12-07T11:00:00.000Z"}),
                ),
            ],
        ))));
        store
    }

    const SECTIONS: [(&str, &str); 3] = [
        ("general", "General"),
        ("appearance", "Appearance"),
        ("keybindings", "Keybindings"),
    ];

    const SETTINGS: [PaletteSetting; 1] = [PaletteSetting {
        id: "time-format",
        title: "Time format",
        section: "general",
        section_label: "General",
        terms: "clock 24 hour",
    }];

    fn themes() -> Vec<PaletteTheme> {
        ["T3 Code", "Ember", "Grove", "Ocean", "Iris", "T3 Chat"]
            .into_iter()
            .map(|label| PaletteTheme {
                id: label.to_lowercase().replace(' ', "-"),
                label: label.to_owned(),
                detail: String::new(),
            })
            .collect()
    }

    fn context(themes: &[PaletteTheme]) -> PaletteContext<'_> {
        PaletteContext {
            theme_id: "t3-code",
            themes,
            settings_sections: &SECTIONS,
            settings: &SETTINGS,
            ..PaletteContext::default()
        }
    }

    #[test]
    fn scores_rank_prefix_word_substring_then_letters() {
        assert_eq!(match_score("Share links", "share"), Some(400));
        assert_eq!(match_score("Add share links", "sha"), Some(300));
        assert_eq!(match_score("reshare", "sha"), Some(200));
        assert_eq!(match_score("Toggle terminal", "tgtm"), Some(100));
        assert_eq!(match_score("Toggle terminal", "zz"), None);
        assert_eq!(relative_age(30_000), "just now");
        assert_eq!(relative_age(5 * 60_000), "5m ago");
        assert_eq!(relative_age(3 * 3_600_000), "3h ago");
        assert_eq!(relative_age(50 * 3_600_000), "2d ago");
    }

    #[test]
    fn an_empty_query_lists_actions_then_recent_threads() {
        let themes = themes();
        let items = palette_items(&store(), context(&themes), "");
        let sections: Vec<PaletteSection> = items.iter().map(|item| item.section).collect();
        assert!(
            sections.windows(2).all(|pair| pair[0] <= pair[1]),
            "{sections:?}"
        );
        assert_eq!(items[0].title, "New thread in postplan");
        let threads: Vec<&str> = items
            .iter()
            .filter(|item| item.section == PaletteSection::RecentThreads)
            .map(|item| item.title.as_str())
            .collect();
        assert_eq!(
            threads,
            [
                "Require login for uploads",
                "Add expiring draft share links"
            ],
            "most recently updated first"
        );
        let thread = items
            .iter()
            .find_map(|item| item.thread.as_ref())
            .expect("a thread row");
        assert_eq!(thread.project_title.as_deref(), Some("postplan"));
        assert_eq!(thread.workspace_root.as_deref(), Some("/w/postplan"));
        assert!(
            !items
                .iter()
                .any(|item| item.action == PaletteAction::Reconnect),
            "reconnect only shows when it can run"
        );
        assert!(
            !items
                .iter()
                .any(|item| item.section == PaletteSection::Settings),
            "only a search lists settings"
        );
        let shortcut = |action: PaletteAction| {
            items
                .iter()
                .find(|item| item.action == action)
                .and_then(|item| item.shortcut)
        };
        assert_eq!(shortcut(PaletteAction::ToggleSidebar), Some("mod+b"));
        assert_eq!(shortcut(PaletteAction::OpenUsage), Some("mod+u"));
        assert_eq!(shortcut(PaletteAction::OpenSettings), Some("mod+,"));
        assert_eq!(shortcut(PaletteAction::PreviousThread), Some("mod+shift+["));
        assert_eq!(shortcut(PaletteAction::Back), Some("mod+["));
        assert_eq!(
            shortcut(PaletteAction::SettleThread),
            None,
            "thread commands wait for an open thread"
        );
    }

    #[test]
    fn a_query_filters_every_section() {
        let themes = themes();
        let context = PaletteContext {
            has_thread: true,
            can_reconnect: true,
            ..context(&themes)
        };
        let items = palette_items(&store(), context, "share");
        assert_eq!(items[0].action, PaletteAction::OpenThread("t1".into()));
        let ranked = rank(
            vec![
                PaletteItem::new("a".into(), PaletteSection::Actions, "Toggle terminal"),
                PaletteItem::new("t".into(), PaletteSection::Threads, "Trm notes"),
            ],
            "trm",
            |_| usize::MAX,
        );
        assert_eq!(
            ranked.iter().map(|item| item.section).collect::<Vec<_>>(),
            [PaletteSection::Threads, PaletteSection::Actions],
            "a group whose best row matches better comes first"
        );
        let ranked = rank(
            vec![
                PaletteItem::new("a".into(), PaletteSection::Actions, "Toggle terminal"),
                PaletteItem::new("s".into(), PaletteSection::Settings, "Terminal font"),
            ],
            "terminal",
            |_| usize::MAX,
        );
        assert_eq!(
            ranked[0].section,
            PaletteSection::Actions,
            "word matches tie, so commands keep their place"
        );
        let items = palette_items(&store(), context, "term");
        assert_eq!(items[0].action, PaletteAction::ToggleTerminal);
        let items = palette_items(&store(), context, "postplan");
        assert!(
            items.iter().any(
                |item| item.action == PaletteAction::NewThreadIn("p1".into())
                    && item.title == "New thread in postplan"
            ),
            "{items:?}"
        );
        assert!(
            items
                .iter()
                .any(|item| item.action == PaletteAction::OpenThread("t2".into())),
            "threads match on their project too"
        );
        assert_eq!(
            palette_items(&store(), context, "reconn")[0].action,
            PaletteAction::Reconnect
        );
        let items = palette_items(&store(), context, "settle");
        assert_eq!(
            (items[0].action.clone(), items[0].shortcut),
            (PaletteAction::SettleThread, Some("mod+shift+s"))
        );
    }

    #[test]
    fn a_search_lists_settings_pages_and_theme_suggestions() {
        let themes = themes();
        let items = palette_items(&store(), context(&themes), "appear");
        let titles: Vec<(PaletteSection, &str)> = items
            .iter()
            .map(|item| (item.section, item.title.as_str()))
            .collect();
        assert!(
            titles.contains(&(PaletteSection::Settings, "Settings: Appearance")),
            "{titles:?}"
        );
        assert!(
            titles.contains(&(PaletteSection::Actions, "Change appearance")),
            "a query naming the submenu lists the submenu row: {titles:?}"
        );
        let page = items
            .iter()
            .find(|item| item.title == "Settings: Appearance")
            .expect("the page");
        assert_eq!(
            page.action,
            PaletteAction::OpenSettingsAt {
                section: "appearance".into(),
                setting: None
            }
        );
        let items = palette_items(&store(), context(&themes), "ember");
        assert_eq!(items[0].section, PaletteSection::Suggestions);
        assert_eq!(items[0].title, "Change theme: Ember");
        assert_eq!(items[0].action, PaletteAction::SetTheme("ember".into()));
        let items = palette_items(&store(), context(&themes), "dark");
        assert!(
            items
                .iter()
                .any(|item| item.title == "Change appearance: Dark"
                    && item.action == PaletteAction::SetAppearance(PaletteAppearance::Dark)),
            "{items:?}"
        );
        let items = palette_items(&store(), context(&themes), "24 hour");
        assert_eq!(
            items[0].action,
            PaletteAction::OpenSettingsAt {
                section: "general".into(),
                setting: Some("time-format".into())
            },
            "a setting answers to its search words"
        );
        assert_eq!(items[0].detail, "Settings · General");
    }

    #[test]
    fn submenus_list_their_options_with_the_current_one_marked() {
        let themes = themes();
        let in_menu = |menu| PaletteContext {
            submenu: Some(menu),
            appearance: PaletteAppearance::Dark,
            ..context(&themes)
        };
        let items = palette_items(&store(), in_menu(PaletteSubmenu::Theme), "");
        let labels: Vec<&str> = items.iter().map(|item| item.title.as_str()).collect();
        assert_eq!(
            labels,
            ["T3 Code", "Ember", "Grove", "Ocean", "Iris", "T3 Chat"]
        );
        assert!(items[0].current && !items[1].current, "T3 Code is drawn");
        assert!(
            items
                .iter()
                .all(|item| item.section == PaletteSection::Themes)
        );
        let items = palette_items(&store(), in_menu(PaletteSubmenu::Appearance), "");
        let current: Vec<&str> = items
            .iter()
            .filter(|item| item.current)
            .map(|item| item.title.as_str())
            .collect();
        assert_eq!(current, ["Dark"]);
        let items = palette_items(&store(), in_menu(PaletteSubmenu::Theme), "oce");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].action, PaletteAction::SetTheme("ocean".into()));
        let items = palette_items(&store(), in_menu(PaletteSubmenu::Theme), "uploads");
        assert_eq!(
            items[0].action,
            PaletteAction::OpenThread("t2".into()),
            "no theme matches, so the whole palette is searched"
        );
    }
}
