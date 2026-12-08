//! The command palette's results: actions, threads and projects matching a query, ranked the way
//! a keyboard user expects (title prefix, then word prefix, then substring, then in-order letters).

use t3_contracts::base::WireString as _;

use crate::store::ClientStore;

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
    /// Cycles System → Light → Dark.
    ToggleTheme,
    /// Opens or closes the terminal drawer.
    ToggleTerminal,
    /// Opens or closes the thread details panel.
    ToggleInspector,
    /// Opens the settings.
    OpenSettings,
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
    /// Threads.
    Threads,
    /// Projects.
    Projects,
}

impl PaletteSection {
    /// The group heading.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Actions => "Actions",
            Self::Threads => "Threads",
            Self::Projects => "Projects",
        }
    }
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
    /// The muted text after it (project, path).
    pub detail: String,
    /// The keyboard shortcut, when it has one.
    pub shortcut: Option<&'static str>,
    /// What choosing it does.
    pub action: PaletteAction,
}

/// What the palette knows about the window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaletteContext {
    /// Whether a thread is open (the terminal and details act on it).
    pub has_thread: bool,
    /// Whether the connection can be retried now.
    pub can_reconnect: bool,
}

/// The most rows the palette lists.
pub const MAX_RESULTS: usize = 40;

/// How many recent threads an empty query lists.
const RECENT_THREADS: usize = 8;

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

fn actions(context: PaletteContext) -> Vec<PaletteItem> {
    let mut items = vec![
        (
            "new-thread",
            "New thread",
            Some("Ctrl Shift N"),
            PaletteAction::NewThread,
        ),
        (
            "add-project",
            "Add project",
            None,
            PaletteAction::AddProject,
        ),
        ("theme", "Toggle theme", None, PaletteAction::ToggleTheme),
        (
            "settings",
            "Open settings",
            Some("Ctrl ,"),
            PaletteAction::OpenSettings,
        ),
        ("mcp", "MCP Servers", None, PaletteAction::OpenMcp),
        (
            "keybindings",
            "Keyboard Shortcuts",
            None,
            PaletteAction::OpenKeybindings,
        ),
        (
            "environments",
            "Switch Environment / Pair",
            None,
            PaletteAction::OpenEnvironments,
        ),
    ];
    if context.has_thread {
        items.push((
            "terminal",
            "Toggle terminal",
            Some("Ctrl J"),
            PaletteAction::ToggleTerminal,
        ));
        items.push((
            "inspector",
            "Toggle thread details",
            Some("Ctrl I"),
            PaletteAction::ToggleInspector,
        ));
        items.push((
            "git",
            "Git & Changes",
            Some("Ctrl Shift G"),
            PaletteAction::OpenGit,
        ));
    }
    if context.can_reconnect {
        items.push(("reconnect", "Reconnect", None, PaletteAction::Reconnect));
    }
    items
        .into_iter()
        .map(|(key, title, shortcut, action)| PaletteItem {
            key: format!("action/{key}"),
            section: PaletteSection::Actions,
            title: title.to_owned(),
            detail: String::new(),
            shortcut,
            action,
        })
        .collect()
}

/// The rows for `query`, best first within each section.
#[must_use]
pub fn palette_items(
    store: &ClientStore,
    context: PaletteContext,
    query: &str,
) -> Vec<PaletteItem> {
    let mut candidates = actions(context);
    let mut threads: Vec<_> = store
        .threads()
        .iter()
        .filter(|thread| thread.deleted_at.is_none())
        .collect();
    threads.sort_by_key(|thread| std::cmp::Reverse(thread.updated_at.epoch_millis()));
    let empty = query.trim().is_empty();
    for (index, thread) in threads.into_iter().enumerate() {
        if empty && index >= RECENT_THREADS {
            break;
        }
        let project = store
            .project(thread.project_id.as_str())
            .map(|project| project.title.as_str().to_owned())
            .unwrap_or_default();
        candidates.push(PaletteItem {
            key: format!("thread/{}", thread.id),
            section: PaletteSection::Threads,
            title: if thread.title.trim().is_empty() {
                "New thread".to_owned()
            } else {
                thread.title.clone()
            },
            detail: project,
            shortcut: None,
            action: PaletteAction::OpenThread(thread.id.to_string()),
        });
    }
    for project in store.projects() {
        candidates.push(PaletteItem {
            key: format!("project/{}", project.id),
            section: PaletteSection::Projects,
            title: format!("New thread in {}", project.title.as_str()),
            detail: project.workspace_root.as_str().to_owned(),
            shortcut: None,
            action: PaletteAction::NewThreadIn(project.id.to_string()),
        });
    }
    let mut scored: Vec<(u32, usize, PaletteItem)> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(order, item)| {
            let rank = match_score(&item.title, query)
                .or_else(|| match_score(&item.detail, query).map(|detail| detail / 2))?;
            Some((rank, order, item))
        })
        .collect();
    scored.sort_by(|left, right| {
        left.2
            .section
            .cmp(&right.2.section)
            .then(right.0.cmp(&left.0))
            .then(left.1.cmp(&right.1))
    });
    scored
        .into_iter()
        .take(MAX_RESULTS)
        .map(|(_, _, item)| item)
        .collect()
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

    #[test]
    fn scores_rank_prefix_word_substring_then_letters() {
        assert_eq!(match_score("Share links", "share"), Some(400));
        assert_eq!(match_score("Add share links", "sha"), Some(300));
        assert_eq!(match_score("reshare", "sha"), Some(200));
        assert_eq!(match_score("Toggle terminal", "tgtm"), Some(100));
        assert_eq!(match_score("Toggle terminal", "zz"), None);
    }

    #[test]
    fn an_empty_query_lists_actions_recent_threads_then_projects() {
        let items = palette_items(&store(), PaletteContext::default(), "");
        let sections: Vec<PaletteSection> = items.iter().map(|item| item.section).collect();
        assert!(
            sections.windows(2).all(|pair| pair[0] <= pair[1]),
            "{sections:?}"
        );
        let threads: Vec<&str> = items
            .iter()
            .filter(|item| item.section == PaletteSection::Threads)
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
        assert!(
            !items
                .iter()
                .any(|item| item.action == PaletteAction::Reconnect),
            "reconnect only shows when it can run"
        );
    }

    #[test]
    fn a_query_filters_every_section() {
        let context = PaletteContext {
            has_thread: true,
            can_reconnect: true,
        };
        let items = palette_items(&store(), context, "share");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].action, PaletteAction::OpenThread("t1".into()));
        let items = palette_items(&store(), context, "term");
        assert_eq!(items[0].action, PaletteAction::ToggleTerminal);
        let items = palette_items(&store(), context, "postplan");
        assert!(
            items
                .iter()
                .any(|item| item.action == PaletteAction::NewThreadIn("p1".into()))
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
    }
}
