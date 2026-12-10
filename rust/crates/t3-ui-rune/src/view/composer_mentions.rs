//! The composer's suggestions (`ComposerCommandMenu`): `@` workspace files and folders, `$`
//! skills and `/` commands. The trigger at the caret, what matches it and in which order, the
//! workspace search the runtime thread answers, and the drawer tucked under the composer's top.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rune::{
    Align, Color, Cursor, El, Icon, Key, KeyEvent, ScrollSpec, Shadow, Side, Tx, col, el, row, text,
};
use serde_json::Value;
use t3_client_runtime::ClientError;
use t3_client_runtime::client::{ProjectEntries, ProjectEntryKind};

use crate::app::{App, Overlay, Panel, UiCommand};
use crate::bridge::WakerSlot;
use crate::theme::{Palette, metrics, type_};
use crate::view::glyph;
use crate::view::model_picker::{MatchTiers, score_query_match};
use crate::{icons, motion};

/// How long typing must pause before the workspace is searched (`PROJECT_PATH_SEARCH_DEBOUNCE_MS`).
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(120);
/// How many entries one search asks for (`COMPOSER_PATH_SEARCH_LIMIT`).
pub const SEARCH_LIMIT: u32 = 80;
/// `--chat-composer-drawer-inset`: the drawer is this much narrower than the card on each side.
const DRAWER_INSET: f32 = 22.0;
/// `--chat-composer-attachment-overlap`: how far the drawer tucks under the card's top edge.
const DRAWER_OVERLAP: f32 = 17.0;
/// The list's `max-h-72`.
const LIST_MAX_HEIGHT: f32 = 288.0;
/// A row's label keeps to `max-w-[45%]` of a full-width drawer, leaving its detail the rest.
const LABEL_MAX_WIDTH: f32 = 300.0;

/// Which suggestions a trigger asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerKind {
    /// `@`: files and folders of the workspace.
    Path,
    /// `/`: commands.
    Command,
    /// `$` (any currency sign): skills.
    Skill,
}

/// The token at the caret that opens suggestions: its kind, what follows the sigil, and its byte
/// range in the draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    /// The kind.
    pub kind: TriggerKind,
    /// What is typed after the sigil.
    pub query: String,
    /// Where the token starts (its sigil).
    pub start: usize,
    /// Where it ends (the caret).
    pub end: usize,
}

impl Trigger {
    fn id(&self) -> (TriggerKind, usize) {
        (self.kind, self.start)
    }
}

/// Unicode's currency signs (`\p{Sc}`), each of which opens skills as `$` does.
fn is_currency_sign(c: char) -> bool {
    matches!(
        c,
        '$' | '¢'
            | '£'
            | '¤'
            | '¥'
            | '֏'
            | '؋'
            | '߾'
            | '߿'
            | '৲'
            | '৳'
            | '৻'
            | '૱'
            | '௹'
            | '฿'
            | '៛'
            | '꠸'
            | '﷼'
            | '﹩'
            | '＄'
            | '￠'
            | '￡'
            | '￥'
            | '￦'
    ) || ('\u{20A0}'..='\u{20C0}').contains(&c)
}

/// `$5`, `€9.99` and `$10k.` are money, not skills (`isCurrencyAmountQuery`).
fn is_currency_amount(query: &str) -> bool {
    let bytes = query.as_bytes();
    let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
    let mut at = usize::from(bytes.first() == Some(&b'.'));
    if !digit(at) {
        return false;
    }
    at += 1;
    while bytes
        .get(at)
        .is_some_and(|c| c.is_ascii_digit() || b",._".contains(c))
    {
        at += 1;
    }
    match bytes.get(at) {
        Some(b'k' | b'K' | b'm' | b'M' | b'b' | b'B' | b't' | b'T') => at += 1,
        Some(b'e' | b'E') if digit(at + 1) => {
            at += 1;
            while digit(at) {
                at += 1;
            }
        }
        _ => {}
    }
    bytes[at..].iter().all(|c| b".,;:!?)".contains(c))
}

/// The trigger the caret is in, if any (`detectComposerTrigger`): the token from the last
/// whitespace before the caret up to it, led by `/` (not a path such as `/usr/bin`), a currency
/// sign (not an amount) or `@`.
#[must_use]
pub fn detect(text: &str, caret: usize) -> Option<Trigger> {
    let mut caret = caret.min(text.len());
    while !text.is_char_boundary(caret) {
        caret -= 1;
    }
    let before = &text[..caret];
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(at, c)| at + c.len_utf8());
    let token = &text[start..caret];
    let sigil = token.chars().next()?;
    let query = &token[sigil.len_utf8()..];
    let kind = match sigil {
        '/' => {
            let word_end = text[caret..]
                .find(char::is_whitespace)
                .map_or(text.len(), |at| caret + at);
            if text[start + 1..word_end].contains(['/', '\\']) {
                return None;
            }
            TriggerKind::Command
        }
        '@' => TriggerKind::Path,
        sign if is_currency_sign(sign) => {
            if is_currency_amount(query) {
                return None;
            }
            TriggerKind::Skill
        }
        _ => return None,
    };
    Some(Trigger {
        kind,
        query: query.to_owned(),
        start,
        end: caret,
    })
}

/// What a command does when picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandAction {
    /// Start a thread in the active project.
    NewThread,
    /// Open the model picker.
    Model,
    /// Open settings.
    Settings,
    /// Show a panel in the workspace's place.
    Panel(Panel),
    /// Open or close the terminal drawer.
    Terminal,
    /// Leave `/name ` in the draft for the agent to run.
    Prompt,
}

/// One suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MentionItem {
    /// A workspace file or folder.
    Path {
        /// Its path relative to the workspace root.
        path: String,
        /// File or folder.
        kind: ProjectEntryKind,
    },
    /// A command.
    Command {
        /// Its name, without the slash.
        name: String,
        /// What it does.
        description: String,
        /// What picking it does.
        action: CommandAction,
    },
    /// A provider skill.
    Skill {
        /// The name `$name` invokes.
        name: String,
        /// Its display name.
        label: String,
        /// What it does.
        description: String,
        /// Where it comes from (`Repo`, `Personal`, ...).
        source: &'static str,
    },
}

impl MentionItem {
    /// A stable id, for the highlight and the row's key.
    #[must_use]
    pub fn id(&self) -> String {
        match self {
            Self::Path { path, kind } => format!("path:{kind:?}:{path}"),
            Self::Command { name, .. } => format!("slash:{name}"),
            Self::Skill { name, .. } => format!("skill:{name}"),
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Path { path, .. } => basename(path).to_owned(),
            Self::Command { name, .. } => format!("/{name}"),
            Self::Skill { label, .. } => label.clone(),
        }
    }

    fn description(&self) -> &str {
        match self {
            Self::Path { path, .. } => path.rfind('/').map_or("", |at| &path[..at]),
            Self::Command { description, .. } | Self::Skill { description, .. } => description,
        }
    }
}

fn basename(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

/// The commands the window runs itself, then the agent commands always offered.
const UI_COMMANDS: [(&str, &str, CommandAction); 8] = [
    (
        "new",
        "Start a new thread in this project",
        CommandAction::NewThread,
    ),
    (
        "model",
        "Switch response model for this thread",
        CommandAction::Model,
    ),
    ("settings", "Open settings", CommandAction::Settings),
    (
        "git",
        "Open source control",
        CommandAction::Panel(Panel::Git),
    ),
    (
        "terminal",
        "Toggle the terminal drawer",
        CommandAction::Terminal,
    ),
    (
        "mcp",
        "Manage MCP servers",
        CommandAction::Panel(Panel::Mcp),
    ),
    (
        "keybindings",
        "Edit keyboard shortcuts",
        CommandAction::Panel(Panel::Keybindings),
    ),
    (
        "environments",
        "Switch environments and pair devices",
        CommandAction::Panel(Panel::Environments),
    ),
];
const PROMPT_COMMANDS: [(&str, &str); 3] = [
    ("clear", "Clear the conversation and start fresh"),
    ("plan", "Plan the change before editing anything"),
    ("compact", "Summarize the conversation to free up context"),
];

fn command_icon(name: &str, action: CommandAction) -> &'static Icon {
    match (action, name) {
        (CommandAction::NewThread, _) => &icons::SQUARE_PEN,
        (CommandAction::Model, _) => &icons::CPU,
        (CommandAction::Settings, _) => &icons::SETTINGS,
        (CommandAction::Panel(Panel::Git), _) => &icons::GIT_BRANCH,
        (CommandAction::Panel(Panel::Mcp), _) => &icons::PLUG,
        (CommandAction::Panel(Panel::Keybindings), _) => &icons::KEYBOARD,
        (CommandAction::Panel(Panel::Environments), _) => &icons::SERVER,
        (CommandAction::Panel(Panel::PullRequests), _) => &icons::GIT_PULL_REQUEST,
        (CommandAction::Panel(Panel::Issues), _) => &icons::CIRCLE_DOT,
        (CommandAction::Terminal, _) => &icons::TERMINAL,
        (CommandAction::Prompt, "clear") => &icons::ERASER,
        (CommandAction::Prompt, "plan") => &icons::LIST_TODO,
        (CommandAction::Prompt, "compact") => &icons::FOLD_VERTICAL,
        (CommandAction::Prompt, _) => &icons::SQUARE_SLASH,
    }
}

/// A provider's commands or skills for `cwd`: its workspace snapshot's, else its own
/// (`resolveProviderSkillsForCwd`).
fn provider_list<'a>(provider: &'a Value, field: &str, cwd: Option<&str>) -> &'a [Value] {
    let snapshot = cwd.and_then(|cwd| {
        provider
            .get("workspaceSnapshots")?
            .as_array()?
            .iter()
            .find(|snapshot| snapshot.get("cwd").and_then(Value::as_str) == Some(cwd))
    });
    snapshot
        .and_then(|snapshot| snapshot.get(field))
        .or_else(|| provider.get(field))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn str_field<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// `searchSlashCommandItems`' tiers for a command's name and description.
fn score_command(name: &str, description: &str, query: &str) -> Option<i64> {
    let name = score_query_match(
        &name.to_lowercase(),
        query,
        &MatchTiers {
            exact: 0,
            prefix: Some(2),
            boundary: Some(4),
            includes: Some(6),
            fuzzy: Some(100),
            markers: &['-', '_', '/'],
            ignore_position: false,
        },
    );
    let description = score_query_match(
        &description.to_lowercase(),
        query,
        &MatchTiers {
            exact: 20,
            prefix: Some(22),
            boundary: Some(24),
            includes: Some(26),
            fuzzy: None,
            markers: &[' ', '-', '_', '/'],
            ignore_position: false,
        },
    );
    name.into_iter().chain(description).min()
}

/// The commands for `query`: the window's own, then the agent's (the provider's list, plus
/// `/clear`, `/plan` and `/compact`), best match first. Away from the draft's start only the
/// window's own run (`slashCommandItemsForPromptPosition`).
#[must_use]
pub fn commands(provider_commands: &[Value], query: &str, at_start: bool) -> Vec<MentionItem> {
    let mut items: Vec<MentionItem> = UI_COMMANDS
        .iter()
        .map(|(name, description, action)| MentionItem::Command {
            name: (*name).to_owned(),
            description: (*description).to_owned(),
            action: *action,
        })
        .collect();
    if at_start {
        let mut prompts: Vec<(String, String)> = PROMPT_COMMANDS
            .iter()
            .map(|(name, description)| ((*name).to_owned(), (*description).to_owned()))
            .collect();
        for command in provider_commands {
            let Some(name) = str_field(command, "name") else {
                continue;
            };
            let name = name.trim_start_matches('/');
            if UI_COMMANDS.iter().any(|(own, ..)| *own == name) {
                continue;
            }
            let description = str_field(command, "description")
                .or_else(|| {
                    command
                        .get("input")
                        .and_then(|input| str_field(input, "hint"))
                })
                .unwrap_or("Run provider command")
                .to_owned();
            match prompts.iter_mut().find(|(known, _)| known == name) {
                Some(known) => known.1 = description,
                None => prompts.push((name.to_owned(), description)),
            }
        }
        items.extend(
            prompts
                .into_iter()
                .map(|(name, description)| MentionItem::Command {
                    name,
                    description,
                    action: CommandAction::Prompt,
                }),
        );
    }
    let query = query.trim().trim_start_matches('/').to_lowercase();
    if query.is_empty() {
        return items;
    }
    let mut ranked: Vec<(i64, usize, MentionItem)> = items
        .into_iter()
        .filter_map(|item| {
            let MentionItem::Command {
                name,
                description,
                action,
            } = &item
            else {
                return None;
            };
            let score = score_command(name, description, &query)?;
            let tier = usize::from(*action == CommandAction::Prompt);
            Some((score, tier, item))
        })
        .collect();
    ranked.sort_by(|(a, a_tier, a_item), (b, b_tier, b_item)| {
        (a, a_tier, a_item.label()).cmp(&(b, b_tier, b_item.label()))
    });
    ranked.into_iter().map(|(.., item)| item).collect()
}

/// `resolveProviderSkillSourceKind`'s badge words.
fn skill_source(skill: &Value) -> &'static str {
    let path = str_field(skill, "path")
        .unwrap_or_default()
        .replace('\\', "/");
    if path.contains("/.codex/plugins/") || path.contains("/.agents/plugins/") {
        return "App";
    }
    match str_field(skill, "scope").map(str::to_lowercase).as_deref() {
        Some("repo" | "repository") => "Repo",
        Some("project" | "workspace" | "local") => "Project",
        Some("user" | "personal") => "Personal",
        Some("system") => "System",
        _ => "Provider",
    }
}

/// `scoreProviderSkill`: the name first, then the display name, the descriptions and the scope.
fn score_skill(
    name: &str,
    label: &str,
    short: &str,
    long: &str,
    scope: &str,
    query: &str,
) -> Option<i64> {
    let tiers = |base: i64, fuzzy: Option<i64>, markers: &'static [char]| MatchTiers {
        exact: base,
        prefix: Some(base + 2),
        boundary: Some(base + 4),
        includes: Some(base + 6),
        fuzzy,
        markers,
        ignore_position: false,
    };
    let default = &[' ', '-', '_', '/'];
    [
        score_query_match(
            &name.to_lowercase(),
            query,
            &tiers(0, Some(100), &['-', '_', '/']),
        ),
        score_query_match(&label.to_lowercase(), query, &tiers(1, Some(110), default)),
        score_query_match(&short.to_lowercase(), query, &tiers(20, None, default)),
        score_query_match(&long.to_lowercase(), query, &tiers(30, None, default)),
        score_query_match(
            &scope.to_lowercase(),
            query,
            &MatchTiers {
                boundary: None,
                ..tiers(40, None, default)
            },
        ),
    ]
    .into_iter()
    .flatten()
    .min()
}

/// The skills a user can invoke, once per name, best match for `query` first
/// (`searchProviderSkills`).
#[must_use]
pub fn skills(provider_skills: &[Value], query: &str) -> Vec<MentionItem> {
    let mut seen = std::collections::HashSet::new();
    let usable = provider_skills.iter().filter(|skill| {
        skill.get("enabled").and_then(Value::as_bool) == Some(true)
            && skill.get("userInvocable").and_then(Value::as_bool) != Some(false)
    });
    let query = query
        .trim()
        .trim_start_matches(is_currency_sign)
        .to_lowercase();
    let mut ranked = Vec::new();
    for skill in usable {
        let Some(name) = str_field(skill, "name") else {
            continue;
        };
        if !seen.insert(name.to_lowercase()) {
            continue;
        }
        let label = str_field(skill, "displayName").unwrap_or(name);
        let short = str_field(skill, "shortDescription").unwrap_or_default();
        let long = str_field(skill, "description").unwrap_or_default();
        let skill_scope = str_field(skill, "scope").unwrap_or_default();
        let score = if query.is_empty() {
            0
        } else {
            match score_skill(name, label, short, long, skill_scope, &query) {
                Some(score) => score,
                None => continue,
            }
        };
        let description = [short, long]
            .into_iter()
            .find(|text| !text.is_empty())
            .map_or_else(
                || {
                    if skill_scope.is_empty() {
                        "Run provider skill".to_owned()
                    } else {
                        format!("{skill_scope} skill")
                    }
                },
                str::to_owned,
            );
        let tie = format!("{}\u{0}{name}", label.to_lowercase());
        ranked.push((
            score,
            tie,
            MentionItem::Skill {
                name: name.to_owned(),
                label: label.to_owned(),
                description,
                source: skill_source(skill),
            },
        ));
    }
    if !query.is_empty() {
        ranked.sort_by(|(a, a_tie, _), (b, b_tie, _)| (a, a_tie).cmp(&(b, b_tie)));
    }
    ranked.into_iter().map(|(.., item)| item).collect()
}

/// What the drawer lists for a trigger, and what it says while it lists nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Menu {
    /// The rows.
    pub items: Vec<MentionItem>,
    /// The highlighted row.
    pub active: Option<usize>,
    /// Whether a search for this trigger is still out.
    pub loading: bool,
    /// What shows when there are no rows.
    pub empty: String,
}

/// A workspace search: the folder and what to look for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchTarget {
    /// The folder searched.
    pub cwd: String,
    /// The query, trimmed.
    pub query: String,
}

struct SearchAnswer {
    generation: u64,
    target: SearchTarget,
    result: Result<ProjectEntries, String>,
}

#[derive(Default)]
struct SearchSlot {
    /// The newest search asked for, and its number.
    asked: Option<SearchTarget>,
    generation: u64,
    /// The newest answer.
    answer: Option<SearchAnswer>,
    /// Whether an answer landed since the window last looked.
    fresh: bool,
    waker: Option<WakerSlot>,
}

/// The workspace search the window and the runtime thread share: the newest search asked for
/// and the newest answer, with the window's waker so an answer redraws it.
#[derive(Clone, Default)]
pub struct EntrySearch(Arc<Mutex<SearchSlot>>);

impl EntrySearch {
    fn slot(&self) -> std::sync::MutexGuard<'_, SearchSlot> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks for `target` unless it is already the newest search; the ticket goes to the runtime
    /// thread.
    fn ask(&self, target: SearchTarget, waker: Option<WakerSlot>) -> Option<SearchTicket> {
        let mut slot = self.slot();
        if slot.asked.as_ref() == Some(&target) {
            return None;
        }
        slot.asked = Some(target);
        slot.generation += 1;
        slot.waker = waker;
        Some(SearchTicket {
            search: self.clone(),
            generation: slot.generation,
        })
    }

    /// Whether an answer landed since the last call.
    fn take_fresh(&self) -> bool {
        std::mem::take(&mut self.slot().fresh)
    }
}

/// One search on its way to the runtime thread, which answers it through
/// [`SearchTicket::answer`]. Equal only to itself.
#[derive(Clone)]
pub struct SearchTicket {
    search: EntrySearch,
    generation: u64,
}

impl SearchTicket {
    /// Whether no newer search was asked for since, so this one is still worth running.
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.search.slot().generation == self.generation
    }

    /// Lands the answer unless a newer one already did, then wakes the window.
    pub fn answer(&self, target: SearchTarget, result: Result<ProjectEntries, ClientError>) {
        let waker = {
            let mut slot = self.search.slot();
            if slot
                .answer
                .as_ref()
                .is_some_and(|answer| answer.generation > self.generation)
            {
                return;
            }
            slot.answer = Some(SearchAnswer {
                generation: self.generation,
                target,
                result: result.map_err(|error| error.to_string()),
            });
            slot.fresh = true;
            slot.waker.clone()
        };
        let waker =
            waker.and_then(|slot| slot.lock().unwrap_or_else(PoisonError::into_inner).clone());
        if let Some(waker) = waker {
            waker();
        }
    }
}

impl std::fmt::Debug for SearchTicket {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("SearchTicket")
            .field(&self.generation)
            .finish()
    }
}

impl PartialEq for SearchTicket {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.search.0, &other.search.0) && self.generation == other.generation
    }
}

/// The suggestions' own state: which trigger an edit opened, which one Escape closed, the
/// highlighted row and the workspace search.
#[derive(Default)]
pub struct ComposerMentionState {
    opened: Option<(TriggerKind, usize)>,
    dismissed: Option<(TriggerKind, usize)>,
    /// The highlighted row's id, with the trigger and query it was highlighted for.
    highlighted: Option<(TriggerKind, String, String)>,
    search: EntrySearch,
}

impl ComposerMentionState {
    /// Whether a search answer landed since the window last looked (`AppSpec::poll`).
    pub fn take_answer(&mut self) -> bool {
        self.search.take_fresh()
    }

    /// Forgets the open, dismissed and highlighted trigger when another thread's draft takes
    /// the composer; the workspace search stays.
    pub(crate) fn close_for_switch(&mut self) {
        self.opened = None;
        self.dismissed = None;
        self.highlighted = None;
    }
}

/// The text a pick leaves in the draft for a path: `@path `, quoted when it has spaces.
fn path_mention(path: &str) -> String {
    if path.contains(char::is_whitespace) {
        format!("@\"{path}\" ")
    } else {
        format!("@{path} ")
    }
}

impl App {
    /// The trigger whose suggestions show: the one at the caret, when an edit opened it and
    /// Escape has not closed it, while the composer has focus and nothing covers it.
    #[must_use]
    pub fn mention_trigger(&self) -> Option<Trigger> {
        if self.overlay != Overlay::None
            || !self.draft.focused
            || self.draft.anchor != self.draft.focus
            || self.vm.conversation.is_none()
        {
            return None;
        }
        let trigger = detect(&self.draft.text, self.draft.focus)?;
        let state = &self.composer_mentions;
        (state.opened == Some(trigger.id()) && state.dismissed != Some(trigger.id()))
            .then_some(trigger)
    }

    /// The draft changed: the trigger at the caret opens (unless Escape closed it), and an `@`
    /// searches the workspace for what follows it (`useComposerTriggerState.setTrigger`).
    pub fn composer_edited(&mut self) {
        let trigger = detect(&self.draft.text, self.draft.focus);
        let id = trigger.as_ref().map(Trigger::id);
        let state = &mut self.composer_mentions;
        if id.is_some() && state.dismissed == id {
            state.opened = None;
            return;
        }
        state.dismissed = None;
        state.opened = id;
        if let Some(trigger) = trigger.filter(|trigger| trigger.kind == TriggerKind::Path)
            && let Some(cwd) = self.checkout()
        {
            let target = SearchTarget {
                cwd,
                query: trigger.query.trim().to_owned(),
            };
            let waker = self.link.as_ref().map(|link| link.waker.clone());
            if let Some(ticket) = self.composer_mentions.search.ask(target.clone(), waker) {
                self.send(UiCommand::SearchProjectEntries {
                    cwd: target.cwd,
                    query: target.query,
                    ticket,
                });
            }
        }
    }

    /// The selected provider's raw snapshot (`ServerConfig.providers`), for its commands and skills.
    fn mention_provider_list(&self, field: &str, cwd: Option<&str>) -> Vec<Value> {
        let instance = self
            .vm
            .composer
            .model
            .as_ref()
            .map(|model| model.instance_id.as_str());
        self.store.read(|state| {
            state
                .config()
                .and_then(|config| {
                    config.providers.iter().find(|provider| {
                        provider.get("instanceId").and_then(Value::as_str) == instance
                    })
                })
                .map(|provider| provider_list(provider, field, cwd).to_vec())
                .unwrap_or_default()
        })
    }

    /// What the drawer lists for `trigger`, with the row the highlight is on.
    #[must_use]
    pub fn mention_menu(&self, trigger: &Trigger) -> Menu {
        let (items, loading, empty) = match trigger.kind {
            TriggerKind::Path => {
                let cwd = self.checkout();
                let slot = self.composer_mentions.search.slot();
                let answer = slot
                    .answer
                    .as_ref()
                    .filter(|answer| Some(&answer.target.cwd) == cwd.as_ref());
                let loading =
                    cwd.is_some() && slot.asked.as_ref() != answer.map(|answer| &answer.target);
                let (items, empty) = match answer.map(|answer| &answer.result) {
                    Some(Ok(found)) => (
                        found
                            .entries
                            .iter()
                            .map(|entry| MentionItem::Path {
                                path: entry.path.clone(),
                                kind: entry.kind,
                            })
                            .collect(),
                        "No matching files or folders.".to_owned(),
                    ),
                    Some(Err(error)) => (Vec::new(), format!("Could not search files: {error}")),
                    None if cwd.is_none() => (
                        Vec::new(),
                        "This thread has no workspace to search.".to_owned(),
                    ),
                    None => (Vec::new(), "No matching files or folders.".to_owned()),
                };
                (items, loading, empty)
            }
            TriggerKind::Command => {
                let cwd = self.checkout();
                let provider = self.mention_provider_list("slashCommands", cwd.as_deref());
                (
                    commands(&provider, &trigger.query, trigger.start == 0),
                    false,
                    "No matching command.".to_owned(),
                )
            }
            TriggerKind::Skill => {
                let cwd = self.checkout();
                let provider = self.mention_provider_list("skills", cwd.as_deref());
                (
                    skills(&provider, &trigger.query),
                    false,
                    "No skills found. Try / to browse provider commands.".to_owned(),
                )
            }
        };
        let active = (!items.is_empty()).then(|| {
            self.composer_mentions
                .highlighted
                .as_ref()
                .filter(|(kind, query, _)| *kind == trigger.kind && *query == trigger.query)
                .and_then(|(.., id)| items.iter().position(|item| item.id() == *id))
                .unwrap_or(0)
        });
        Menu {
            items,
            active,
            loading,
            empty,
        }
    }

    /// Highlights `item` for `trigger` (the pointer, or ↑ ↓).
    pub fn mention_highlight(&mut self, trigger: &Trigger, item: &MentionItem) {
        self.composer_mentions.highlighted = Some((trigger.kind, trigger.query.clone(), item.id()));
    }

    /// Moves the highlight `step` rows, wrapping; answers the row it lands on.
    pub fn mention_move(&mut self, step: isize) -> Option<MentionItem> {
        let trigger = self.mention_trigger()?;
        let menu = self.mention_menu(&trigger);
        let count = isize::try_from(menu.items.len())
            .ok()
            .filter(|count| *count > 0)?;
        let from = isize::try_from(menu.active.unwrap_or(0)).unwrap_or(0);
        let to = usize::try_from((from + step).rem_euclid(count)).unwrap_or(0);
        let item = menu.items.get(to)?.clone();
        self.mention_highlight(&trigger, &item);
        Some(item)
    }

    /// Replaces `start..end` of the draft with `replacement`, swallowing one space after it when
    /// the replacement ends in one (`extendReplacementRangeForTrailingSpace`).
    fn replace_trigger(&mut self, start: usize, end: usize, replacement: &str) {
        let end = if replacement.ends_with(' ') && self.draft.text[end..].starts_with(' ') {
            end + 1
        } else {
            end
        };
        self.draft.set_selection(start, end);
        self.draft.insert(replacement);
    }

    /// Picks `item` for `trigger`: a path or skill goes into the draft, a command runs or goes in.
    pub fn pick_mention(&mut self, trigger: &Trigger, item: &MentionItem) {
        self.composer_mentions.highlighted = None;
        self.composer_mentions.opened = None;
        match item {
            MentionItem::Path { path, .. } => {
                self.replace_trigger(trigger.start, trigger.end, &path_mention(path));
            }
            MentionItem::Skill { name, .. } => {
                self.replace_trigger(trigger.start, trigger.end, &format!("${name} "));
            }
            MentionItem::Command { name, action, .. } => {
                if *action == CommandAction::Prompt {
                    self.replace_trigger(trigger.start, trigger.end, &format!("/{name} "));
                    return;
                }
                self.replace_trigger(trigger.start, trigger.end, "");
                match action {
                    CommandAction::NewThread => self.new_thread(),
                    CommandAction::Model => self.open_overlay(Overlay::ModelPicker),
                    CommandAction::Settings => self.open_overlay(Overlay::Settings),
                    CommandAction::Panel(panel) => self.open_panel(*panel),
                    CommandAction::Terminal => self.toggle_terminal(),
                    CommandAction::Prompt => {}
                }
            }
        }
    }
}

/// The composer's keys while suggestions show (`composerCommandKeyHandler`): ↑ ↓ move the
/// highlight, Enter or Tab pick it, Escape closes the drawer; the caret keeps its focus.
pub fn keys(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if app.draft.is_composing() {
        return false;
    }
    let Some(trigger) = app.mention_trigger() else {
        return false;
    };
    let mods = event.mods;
    match event.key {
        Key::Escape => {
            app.composer_mentions.dismissed = Some(trigger.id());
            true
        }
        Key::Up | Key::Down if !mods.shift && !mods.alt && !mods.ctrl && !mods.cmd => {
            let step = if event.key == Key::Up { -1 } else { 1 };
            match app.mention_move(step) {
                Some(item) => {
                    tx.scroll_into_view(row_key(&item));
                    true
                }
                None => false,
            }
        }
        Key::Enter | Key::Tab if !mods.shift => {
            let menu = app.mention_menu(&trigger);
            let Some(item) = menu.active.and_then(|at| menu.items.get(at)).cloned() else {
                return false;
            };
            app.pick_mention(&trigger, &item);
            true
        }
        _ => false,
    }
}

fn row_key(item: &MentionItem) -> String {
    format!("composer/mention/{}", item.id())
}

fn item_icon(item: &MentionItem) -> Option<&'static Icon> {
    match item {
        MentionItem::Path {
            kind: ProjectEntryKind::Directory,
            ..
        } => Some(&icons::FOLDER),
        MentionItem::Path { .. } => Some(&icons::FILE),
        MentionItem::Command { name, action, .. } => Some(command_icon(name, *action)),
        MentionItem::Skill { .. } => None,
    }
}

/// A skill's source (`SkillSourceBadge`: a `secondary` badge, its name with `Skill` after it).
fn source_badge(source: &str, palette: &Palette) -> El {
    row()
        .h(18.0)
        .px(5.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .fill(palette.surface_secondary)
        .child(
            text(format!("{source} Skill"))
                .font(type_::SMALL_MEDIUM)
                .color(palette.secondary_foreground),
        )
}

/// One row (`ComposerCommandMenuItem`): the icon, the label in the foreground, then the muted
/// detail (a path's folder, what a command or skill does). The pointer moves the highlight.
fn item_row(trigger: &Trigger, item: &MentionItem, active: bool, palette: &Palette) -> El {
    let label = item.label();
    let (pointed, picked) = (item.clone(), item.clone());
    let (hover_trigger, press_trigger) = (trigger.clone(), trigger.clone());
    let mut words = row()
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(
            text(label.clone())
                .font(type_::SMALL_MEDIUM)
                .color(palette.foreground)
                .truncate()
                .max_w(LABEL_MAX_WIDTH)
                .shrink(),
        )
        .child(
            text(item.description().to_owned())
                .font(type_::SMALL)
                .color(palette.secondary)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if let MentionItem::Skill { source, .. } = item {
        words = words.child(source_badge(source, palette));
    }
    let mut item_row = row()
        .key(row_key(item))
        .role("option")
        .label(label)
        .checked(active)
        .w_full()
        .min_h(28.0)
        .px(8.0)
        .py(6.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_MD)
        .cursor(Cursor::Pointer)
        .on_hover(move |app: &mut App| app.mention_highlight(&hover_trigger, &pointed))
        .on_press(move |app: &mut App| app.pick_mention(&press_trigger, &picked));
    if let Some(icon) = item_icon(item) {
        item_row = item_row.child(glyph(icon, 16.0, palette.icon_muted));
    }
    item_row = item_row.child(words);
    if active {
        item_row = item_row.fill(palette.accent);
    }
    item_row
}

/// `--chat-composer-outline`, which the drawer's hairline shares with the card.
fn outline(palette: &Palette) -> Color {
    if palette.dark {
        Color::WHITE.alpha(0.05)
    } else {
        Color::BLACK.alpha(0.08)
    }
}

/// The drawer (`ComposerCommandMenuLayer` over `ComposerBanner.Surface`): inset from the card's
/// sides, its bottom tucked under the card's top, the rows scrolling past `max-h-72`. Pinned
/// out of flow so it floats over the timeline; the card comes later in the tree and paints over
/// the tuck. Presses keep the caret in the draft.
#[must_use]
pub fn drawer(app: &App, palette: &Palette) -> Option<El> {
    let trigger = app.mention_trigger()?;
    let menu = app.mention_menu(&trigger);
    let title = match trigger.kind {
        TriggerKind::Path => "Files and folders",
        TriggerKind::Command => "Commands",
        TriggerKind::Skill => "Skills",
    };
    let body = if menu.items.is_empty() {
        let words = if menu.loading {
            match trigger.kind {
                TriggerKind::Path => "Searching workspace files...",
                _ => "Searching workspace skills...",
            }
        } else {
            menu.empty.as_str()
        };
        el().key("composer/mentions/empty")
            .w_full()
            .px(20.0)
            .pt(14.0)
            .pb(11.0)
            .child(
                text(words.to_owned())
                    .font(type_::SMALL)
                    .color(palette.secondary),
            )
    } else {
        let mut list = col()
            .key("composer/mentions/list")
            .role("listbox")
            .label(title)
            .w_full()
            .padding(8.0);
        for (index, item) in menu.items.iter().enumerate() {
            list = list.child(item_row(
                &trigger,
                item,
                menu.active == Some(index),
                palette,
            ));
        }
        list.scroll(ScrollSpec::default())
            .max_h(LIST_MAX_HEIGHT)
            .shrink()
    };
    let shadow = if palette.dark {
        Shadow {
            y: 14.0,
            blur: 32.0,
            spread: -18.0,
            color: Color::BLACK.alpha(0.75),
            ..Shadow::default()
        }
    } else {
        Shadow {
            y: 1.0,
            blur: 2.0,
            color: Color::BLACK.alpha(0.05),
            ..Shadow::default()
        }
    };
    let surface = col()
        .key("composer/mentions")
        .label(title)
        .pin(
            Some(DRAWER_INSET),
            None,
            Some(DRAWER_INSET),
            Some(-DRAWER_OVERLAP),
        )
        .pb(DRAWER_OVERLAP)
        .corners([16.0, 16.0, 0.0, 0.0])
        .fill(palette.card)
        .border(1.0, outline(palette))
        .box_shadow(shadow)
        .preserve_focus_on_press(true)
        .instant_changes()
        .child(body);
    Some(motion::popover_surface(surface, Side::Top, Align::Center).enter_in_instant())
}

#[cfg(test)]
mod tests;
