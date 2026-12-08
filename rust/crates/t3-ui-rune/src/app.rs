//! The window state: the client store, the view model derived from it, the UI's own selection,
//! overlays and form drafts, and the link that carries user intents to the runtime thread.

use std::collections::{HashMap, HashSet};

use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx};
use serde_json::{Map, Value};
use t3_client_runtime::commands::{
    self, ApprovalDecision, ModelSelection, RuntimeMode, RuntimeResponse,
};
use t3_client_runtime::settings::{
    FieldError, SettingsDraft, server_path_problem, trim_trailing_separators,
};
use t3_client_runtime::view_model::palette::{
    PaletteAction, PaletteContext, PaletteItem, palette_items,
};
use t3_client_runtime::view_model::requests::{InputDraft, InputQuestion, build_answers};
use t3_client_runtime::view_model::{TimelineEntry, ViewModelCache};
use t3_client_runtime::{AppViewModel, ClientStore, StoreHandle, UiState};
use tokio::sync::mpsc;

use crate::theme::metrics;

/// The terminal the drawer opens for a thread.
pub const DRAWER_TERMINAL_ID: &str = "drawer";

/// What the user asked the runtime thread to do.
#[derive(Debug, Clone, PartialEq)]
pub enum UiCommand {
    /// Load a thread's projection and VCS status.
    OpenThread {
        /// The thread.
        thread_id: String,
        /// Its checkout, for the VCS line.
        cwd: Option<String>,
    },
    /// Send a prompt on a thread.
    Send {
        /// The thread.
        thread_id: String,
        /// The prompt.
        text: String,
        /// The model the user picked for it, when it differs from the thread's.
        model: Option<ModelSelection>,
    },
    /// Stop a thread's active run.
    Interrupt {
        /// The thread.
        thread_id: String,
        /// The run to stop.
        run_id: String,
    },
    /// Create a thread (`thread.create`); the window already selected `thread_id`.
    CreateThread {
        /// The new thread's id.
        thread_id: String,
        /// Its project.
        project_id: String,
        /// The model it starts on.
        model: ModelSelection,
        /// The runtime mode it starts in.
        runtime_mode: RuntimeMode,
    },
    /// Add a project (`projects.mutate` `project.create`).
    AddProject {
        /// The new project's id.
        project_id: String,
        /// Its title.
        title: String,
        /// Its folder on the server.
        workspace_root: String,
    },
    /// Answer an approval or a question (`runtime-request.respond`).
    RespondRuntimeRequest {
        /// The thread.
        thread_id: String,
        /// The request.
        request_id: String,
        /// The answer.
        response: RuntimeResponse,
    },
    /// Change a thread's runtime mode (`thread.runtime-mode.set`).
    SetRuntimeMode {
        /// The thread.
        thread_id: String,
        /// The mode.
        mode: RuntimeMode,
    },
    /// Fetch the archived threads (`orchestration.getArchivedShellSnapshot`).
    LoadArchived,
    /// Fetch the server settings (`server.getSettings`).
    LoadSettings,
    /// Save a validated settings patch (`server.updateSettings`).
    SaveSettings {
        /// Only the changed keys.
        patch: Map<String, Value>,
    },
    /// Check the providers again (`server.refreshProviders`).
    RefreshProviders,
    /// Refresh a checkout's VCS status (`vcs.refreshStatus`).
    RefreshVcs {
        /// The checkout.
        cwd: String,
    },
    /// Open (or reattach) a thread's drawer terminal.
    OpenTerminal {
        /// The thread.
        thread_id: String,
        /// The shell's working directory.
        cwd: String,
    },
    /// Type into a thread's drawer terminal (`terminal.write`).
    WriteTerminal {
        /// The thread.
        thread_id: String,
        /// The bytes, as text.
        data: String,
    },
    /// Fit a thread's drawer terminal to the drawer (`terminal.resize`).
    ResizeTerminal {
        /// The thread.
        thread_id: String,
        /// Columns.
        cols: u16,
        /// Rows.
        rows: u16,
    },
    /// Empty a thread's drawer scrollback (`terminal.clear`).
    ClearTerminal {
        /// The thread.
        thread_id: String,
    },
    /// The drawer closed: a reconnect no longer reopens its terminal (the shell keeps running).
    CloseTerminalDrawer,
    /// Retry the connection now.
    Reconnect,
}

/// Carries [`UiCommand`]s to the runtime thread, which wakes the window through `waker`.
#[derive(Clone)]
pub struct Link {
    /// The command channel.
    pub commands: mpsc::UnboundedSender<UiCommand>,
    /// Where the window's waker goes (`AppSpec::setup`).
    pub waker: crate::bridge::WakerSlot,
}

/// The appearance the user chose.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    /// Follow the system.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

impl ThemeChoice {
    /// Whether to draw dark when the system says `system_dark`.
    #[must_use]
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::System => system_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }

    /// The label a picker shows.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// Every choice.
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];
}

/// The one overlay open at a time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Overlay {
    /// Nothing over the workspace.
    #[default]
    None,
    /// The command palette (`Ctrl/Cmd+K`).
    Palette,
    /// The settings dialog.
    Settings,
    /// The composer's provider and model picker.
    ModelPicker,
    /// The composer's runtime mode menu.
    RuntimeMode,
    /// The sidebar's Add project form.
    AddProject,
}

/// Points one terminal cell takes in the drawer's monospace face.
pub const TERMINAL_CELL: (f32, f32) = (7.2, 18.0);

/// The PTY sizes `t3-pty` accepts.
const TERMINAL_COLS: std::ops::RangeInclusive<u16> = 2..=1000;
const TERMINAL_ROWS: std::ops::RangeInclusive<u16> = 2..=500;

/// The window state Rune renders.
pub struct App {
    /// The client store the runtime thread fills.
    pub store: StoreHandle,
    /// The store revision `vm` was derived at.
    pub seen_revision: u64,
    /// The store's view revision `vm` was derived at (everything but terminal output).
    pub seen_view_revision: u64,
    /// What the views show.
    pub vm: AppViewModel,
    /// What derivations reuse between frames.
    pub cache: ViewModelCache,
    /// The UI's selection.
    pub ui: UiState,
    /// The user's own sidebar choice; `None` follows the window (folded below the breakpoint).
    pub sidebar_choice: Option<bool>,
    /// The appearance.
    pub theme: ThemeChoice,
    /// The open overlay.
    pub overlay: Overlay,
    /// The composer's draft.
    pub draft: TextEdit,
    /// The palette's query.
    pub palette_query: TextEdit,
    /// The palette's rows for the query.
    pub palette_items: Vec<PaletteItem>,
    /// The highlighted palette row.
    pub palette_index: usize,
    /// The settings form, once the settings arrived.
    pub settings_draft: Option<SettingsDraft>,
    /// The worktrees directory field.
    pub settings_directory: TextEdit,
    /// Why the settings form cannot be saved.
    pub settings_errors: Vec<FieldError>,
    /// The Add project path field.
    pub project_path: TextEdit,
    /// Why the Add project form cannot be submitted.
    pub project_error: Option<String>,
    /// The model picked per thread, applied with its next message.
    pub model_choices: HashMap<String, ModelSelection>,
    /// The requests answered but not yet resolved by the server.
    pub responding: HashSet<String>,
    /// Question answers in progress, by request and question.
    pub input_drafts: HashMap<String, HashMap<String, InputDraft>>,
    /// Typed answers in progress, by `request/question`.
    pub input_text: HashMap<String, TextEdit>,
    /// The size last sent with `terminal.resize`.
    pub terminal_size: Option<(String, u16, u16)>,
    /// Whether the drawer's scrollback has focus, so plain control keys go to the shell.
    pub terminal_focused: bool,
    /// Threads asked for with `thread.create` and not yet in the shell, with the selection
    /// before each, restored if the server refuses it.
    pub creating: HashMap<String, Option<String>>,
    /// The project an Add project submit is waiting on; the path field clears once it arrives.
    pub pending_project: Option<String>,
    /// Whether the connection was live at the last refresh, to reload what waited on it.
    pub was_live: bool,
    /// The runtime link; `None` for a static (headless) state.
    pub link: Option<Link>,
    /// The clock the age labels read, in Unix milliseconds.
    pub now_ms: i64,
}

impl Default for App {
    fn default() -> Self {
        Self::new(StoreHandle::new(), None, now_ms())
    }
}

/// The wall clock in Unix milliseconds.
#[must_use]
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

impl App {
    /// A window over `store`.
    #[must_use]
    pub fn new(store: StoreHandle, link: Option<Link>, now_ms: i64) -> Self {
        let ui = UiState {
            terminal_id: DRAWER_TERMINAL_ID.to_owned(),
            ..UiState::default()
        };
        let mut cache = ViewModelCache::default();
        let (vm, seen_revision, seen_view_revision) = store.read(|state| {
            (
                AppViewModel::derive_cached(state, &ui, now_ms, &mut cache),
                state.revision(),
                state.view_revision(),
            )
        });
        Self {
            store,
            seen_revision,
            seen_view_revision,
            vm,
            cache,
            ui,
            sidebar_choice: None,
            theme: ThemeChoice::System,
            overlay: Overlay::None,
            draft: TextEdit::default(),
            palette_query: TextEdit::default(),
            palette_items: Vec::new(),
            palette_index: 0,
            settings_draft: None,
            settings_directory: TextEdit::default(),
            settings_errors: Vec::new(),
            project_path: TextEdit::default(),
            project_error: None,
            model_choices: HashMap::new(),
            responding: HashSet::new(),
            input_drafts: HashMap::new(),
            input_text: HashMap::new(),
            terminal_size: None,
            terminal_focused: false,
            creating: HashMap::new(),
            pending_project: None,
            was_live: false,
            link,
            now_ms,
        }
    }

    /// Re-derives the view model from the store and the UI state.
    pub fn refresh(&mut self) {
        self.settle_creates();
        self.ui.model_choice = self
            .ui
            .selected_thread
            .as_ref()
            .and_then(|thread_id| self.model_choices.get(thread_id).cloned());
        let ui = self.ui.clone();
        let now = self.now_ms;
        let cache = &mut self.cache;
        let (vm, revision, view_revision) = self.store.read(|state| {
            (
                AppViewModel::derive_cached(state, &ui, now, cache),
                state.revision(),
                state.view_revision(),
            )
        });
        self.vm = vm;
        self.seen_revision = revision;
        self.seen_view_revision = view_revision;
        let failed = self.store.update(ClientStore::take_failed_responses);
        for request_id in failed {
            self.responding.remove(&request_id);
        }
        self.settle_project();
        self.reload_after_reconnect();
        self.settle_requests();
        self.sync_settings_draft();
        if self.overlay == Overlay::Palette {
            self.refresh_palette();
        }
    }

    /// Re-reads only the terminal drawer: what PTY output changes.
    pub fn refresh_terminal(&mut self) {
        let ui = &self.ui;
        let vm = &mut self.vm;
        self.seen_revision = self.store.read(|state| {
            vm.refresh_terminal(state, ui);
            state.revision()
        });
    }

    /// Puts back the selection a refused `thread.create` replaced; forgets the ones that landed.
    fn settle_creates(&mut self) {
        if self.creating.is_empty() {
            return;
        }
        let failed = self.store.update(ClientStore::take_failed_thread_creates);
        for thread_id in failed {
            let previous = self.creating.remove(&thread_id).flatten();
            if self.ui.selected_thread.as_deref() == Some(thread_id.as_str()) {
                self.ui.selected_thread = previous;
            }
        }
        let store = &self.store;
        self.creating
            .retain(|thread_id, _| store.read(|state| state.thread(thread_id).is_none()));
    }

    fn settle_project(&mut self) {
        if let Some(project_id) = &self.pending_project
            && self.store.read(|state| state.project(project_id).is_some())
        {
            self.pending_project = None;
            self.project_path.clear();
        }
    }

    /// What the window asked for while offline, asked again once the server is live.
    fn reload_after_reconnect(&mut self) {
        let live = self.vm.connection == t3_client_runtime::store::ConnectionStatus::Live;
        if live && !self.was_live {
            let (archive, settings) = self.store.read(|state| {
                (
                    state.archived_threads().is_none(),
                    state.settings().is_none(),
                )
            });
            if self.ui.archived_open && archive {
                self.send(UiCommand::LoadArchived);
            }
            if self.overlay == Overlay::Settings && settings {
                self.send(UiCommand::LoadSettings);
            }
        }
        self.was_live = live;
    }

    /// Forgets "responding" marks of requests the server no longer holds open.
    fn settle_requests(&mut self) {
        if self.responding.is_empty() {
            return;
        }
        let open: HashSet<&str> = self
            .vm
            .conversation
            .iter()
            .flat_map(|conversation| conversation.entries.iter())
            .filter_map(|entry| match entry {
                TimelineEntry::Approval(card) if card.state.is_open() => {
                    Some(card.request_id.as_str())
                }
                TimelineEntry::UserInput(card) if card.state.is_open() => {
                    Some(card.request_id.as_str())
                }
                _ => None,
            })
            .collect();
        self.responding
            .retain(|request| open.contains(request.as_str()));
    }

    /// Starts the settings form once the settings arrive (never over the user's edits).
    fn sync_settings_draft(&mut self) {
        if self.settings_draft.is_none()
            && let Some(settings) = self.store.read(|state| state.settings().cloned())
        {
            let draft = SettingsDraft::from_settings(&settings);
            self.settings_directory = TextEdit::new(&draft.worktrees_directory);
            self.settings_draft = Some(draft);
        }
    }

    fn send(&self, command: UiCommand) {
        if let Some(link) = &self.link {
            let _ = link.commands.send(command);
        }
    }

    /// Opens a thread.
    pub fn select_thread(&mut self, thread_id: &str) {
        self.ui.selected_thread = Some(thread_id.to_owned());
        self.ui.inspector_file = None;
        self.terminal_size = None;
        self.refresh();
        let cwd = self
            .vm
            .conversation
            .as_ref()
            .and_then(|conversation| conversation.cwd.clone());
        self.send(UiCommand::OpenThread {
            thread_id: thread_id.to_owned(),
            cwd,
        });
        if self.ui.terminal_open {
            self.open_terminal();
        }
    }

    fn open_terminal(&self) {
        let Some(conversation) = &self.vm.conversation else {
            return;
        };
        let Some(cwd) = conversation.cwd.clone() else {
            return;
        };
        self.send(UiCommand::OpenTerminal {
            thread_id: conversation.thread_id.clone(),
            cwd,
        });
    }

    /// Opens or closes the terminal drawer; it only opens on a thread.
    pub fn toggle_terminal(&mut self) {
        if !self.ui.terminal_open && self.vm.conversation.is_none() {
            return;
        }
        self.ui.terminal_open = !self.ui.terminal_open;
        self.terminal_size = None;
        self.refresh();
        if self.ui.terminal_open {
            self.open_terminal();
        } else {
            self.terminal_focused = false;
            self.send(UiCommand::CloseTerminalDrawer);
        }
    }

    /// Opens or closes the thread details panel; it only opens on a thread.
    pub fn toggle_inspector(&mut self) {
        if !self.ui.inspector_open && self.vm.conversation.is_none() {
            return;
        }
        self.ui.inspector_open = !self.ui.inspector_open;
        self.refresh();
        if self.ui.inspector_open
            && let Some(cwd) = self
                .vm
                .conversation
                .as_ref()
                .and_then(|conversation| conversation.cwd.clone())
        {
            self.send(UiCommand::RefreshVcs { cwd });
        }
    }

    /// Shows a changed file's diff in the details panel (again: hides it).
    pub fn select_inspector_file(&mut self, path: &str) {
        self.ui.inspector_file = if self.ui.inspector_file.as_deref() == Some(path) {
            None
        } else {
            Some(path.to_owned())
        };
        self.refresh();
    }

    /// Whether the sidebar shows in a window `width` points wide.
    #[must_use]
    pub fn sidebar_visible(&self, width: f32) -> bool {
        self.sidebar_choice
            .unwrap_or(width >= metrics::SIDEBAR_BREAKPOINT)
    }

    /// Shows the sidebar, at any width.
    pub fn show_sidebar(&mut self) {
        self.sidebar_choice = Some(true);
    }

    /// Hides the sidebar, at any width.
    pub fn hide_sidebar(&mut self) {
        self.sidebar_choice = Some(false);
    }

    /// Expands or collapses the Settled section.
    pub fn toggle_settled(&mut self) {
        self.ui.settled_open = !self.ui.settled_open;
        self.refresh();
    }

    /// Expands or collapses the Archived section, fetching the archive on the way in.
    pub fn toggle_archived(&mut self) {
        self.ui.archived_open = !self.ui.archived_open;
        self.refresh();
        if self.ui.archived_open {
            self.send(UiCommand::LoadArchived);
        }
    }

    /// Stops the open thread's run; the draft stays for the next send.
    pub fn interrupt(&mut self) {
        let Some(thread_id) = self.ui.selected_thread.clone() else {
            return;
        };
        let run_id = self.store.read(|state| {
            state
                .thread(&thread_id)
                .and_then(|thread| thread.active_run_id.as_ref().map(ToString::to_string))
        });
        if let Some(run_id) = run_id {
            self.send(UiCommand::Interrupt { thread_id, run_id });
        }
    }

    /// Sends the draft on the open thread, with the model the user picked for it.
    pub fn submit(&mut self) {
        let text = self.draft.text.trim().to_owned();
        let Some(thread_id) = self.ui.selected_thread.clone() else {
            return;
        };
        if text.is_empty() || !self.vm.composer.enabled {
            return;
        }
        let model = self.model_choices.remove(&thread_id);
        self.send(UiCommand::Send {
            thread_id,
            text,
            model,
        });
        self.draft.clear();
        self.refresh();
    }

    /// The project a new thread goes to: the open thread's, else the first.
    fn active_project(&self) -> Option<String> {
        self.store.read(|state| {
            self.ui
                .selected_thread
                .as_deref()
                .and_then(|thread_id| state.thread_or_archived(thread_id))
                .map(|thread| thread.project_id.to_string())
                .or_else(|| {
                    state
                        .projects()
                        .first()
                        .map(|project| project.id.to_string())
                })
        })
    }

    /// Starts a thread in the active project and opens it.
    pub fn new_thread(&mut self) {
        if let Some(project_id) = self.active_project() {
            self.new_thread_in(&project_id);
        }
    }

    /// Starts a thread in `project_id` on the open thread's model (else the first provider's),
    /// in the server's default runtime mode, and opens it.
    pub fn new_thread_in(&mut self, project_id: &str) {
        let Some(model) = self
            .vm
            .composer
            .model
            .clone()
            .filter(|model| !model.model.is_empty())
            .or_else(|| {
                self.vm.settings.providers.iter().find_map(|provider| {
                    let first = provider.models.first().filter(|_| provider.enabled)?;
                    Some(ModelSelection {
                        instance_id: provider.instance_id.clone(),
                        model: first.slug.clone(),
                    })
                })
            })
        else {
            self.store.update(|state| {
                state.push_notice(
                    t3_client_runtime::store::NoticeTone::Error,
                    "No provider is ready to start a thread.",
                );
            });
            return;
        };
        let runtime_mode = self
            .store
            .read(|state| {
                state
                    .settings()
                    .and_then(|settings| RuntimeMode::parse(&settings.default_runtime_mode))
            })
            .unwrap_or(RuntimeMode::FullAccess);
        let Ok(thread_id) = commands::new_id("thread") else {
            return;
        };
        self.overlay = Overlay::None;
        self.send(UiCommand::CreateThread {
            thread_id: thread_id.clone(),
            project_id: project_id.to_owned(),
            model,
            runtime_mode,
        });
        let previous = self.ui.selected_thread.replace(thread_id.clone());
        self.creating.insert(thread_id, previous);
        self.ui.inspector_file = None;
        self.refresh();
    }

    /// Opens or closes `overlay`.
    pub fn toggle_overlay(&mut self, overlay: Overlay) {
        if self.overlay == overlay {
            self.close_overlay();
        } else {
            self.open_overlay(overlay);
        }
    }

    /// Opens `overlay`, closing any other.
    pub fn open_overlay(&mut self, overlay: Overlay) {
        self.overlay = overlay;
        match overlay {
            Overlay::Palette => {
                self.palette_query.clear();
                self.palette_index = 0;
                self.refresh_palette();
            }
            Overlay::Settings => {
                self.settings_draft = None;
                self.settings_errors.clear();
                self.store.update(|state| {
                    state.set_settings_save(t3_client_runtime::store::SettingsSave::Idle);
                });
                self.sync_settings_draft();
                self.send(UiCommand::LoadSettings);
            }
            // The path survives a refused submit, to fix and retry.
            Overlay::AddProject => self.project_error = None,
            Overlay::ModelPicker | Overlay::RuntimeMode | Overlay::None => {}
        }
    }

    /// Closes the open overlay.
    pub fn close_overlay(&mut self) {
        self.overlay = Overlay::None;
    }

    /// Recomputes the palette's rows for its query.
    pub fn refresh_palette(&mut self) {
        let context = PaletteContext {
            has_thread: self.vm.conversation.is_some(),
            can_reconnect: self.vm.connection.can_reconnect(),
        };
        let query = self.palette_query.text.clone();
        self.palette_items = self
            .store
            .read(|state| palette_items(state, context, &query));
        self.palette_index = self
            .palette_index
            .min(self.palette_items.len().saturating_sub(1));
    }

    /// The query changed: the first row is highlighted again.
    pub fn palette_edited(&mut self) {
        self.palette_index = 0;
        self.refresh_palette();
    }

    /// Moves the palette highlight by `step`, wrapping.
    pub fn palette_move(&mut self, step: isize) {
        let count = self.palette_items.len();
        if count == 0 {
            return;
        }
        let at = isize::try_from(self.palette_index).unwrap_or(0) + step;
        let count = isize::try_from(count).unwrap_or(1);
        self.palette_index = usize::try_from(at.rem_euclid(count)).unwrap_or(0);
    }

    /// Runs the highlighted palette row.
    pub fn palette_activate(&mut self) {
        if let Some(item) = self.palette_items.get(self.palette_index).cloned() {
            self.run_palette_action(&item.action);
        }
    }

    /// Runs one palette action; the palette closes first.
    pub fn run_palette_action(&mut self, action: &PaletteAction) {
        self.close_overlay();
        match action {
            PaletteAction::OpenThread(thread_id) => self.select_thread(thread_id),
            PaletteAction::NewThread => self.new_thread(),
            PaletteAction::NewThreadIn(project_id) => self.new_thread_in(project_id),
            PaletteAction::AddProject => self.open_overlay(Overlay::AddProject),
            PaletteAction::ToggleTheme => self.cycle_theme(),
            PaletteAction::ToggleTerminal => self.toggle_terminal(),
            PaletteAction::ToggleInspector => self.toggle_inspector(),
            PaletteAction::OpenSettings => self.open_overlay(Overlay::Settings),
            PaletteAction::Reconnect => self.reconnect(),
        }
    }

    /// System → Light → Dark → System.
    pub fn cycle_theme(&mut self) {
        self.theme = match self.theme {
            ThemeChoice::System => ThemeChoice::Light,
            ThemeChoice::Light => ThemeChoice::Dark,
            ThemeChoice::Dark => ThemeChoice::System,
        };
    }

    /// Retries the connection now.
    pub fn reconnect(&mut self) {
        self.send(UiCommand::Reconnect);
    }

    /// Hides the notice on screen.
    pub fn dismiss_notice(&mut self) {
        if let Some(notice) = &self.vm.notice {
            let id = notice.id;
            self.store.update(|state| state.dismiss_notice(id));
        }
    }

    /// Answers an approval request on the open thread.
    pub fn respond(&mut self, request_id: &str, decision: ApprovalDecision) {
        self.respond_with(request_id, RuntimeResponse::Decision(decision));
    }

    fn respond_with(&mut self, request_id: &str, response: RuntimeResponse) {
        let Some(thread_id) = self.ui.selected_thread.clone() else {
            return;
        };
        if !self.responding.insert(request_id.to_owned()) {
            return;
        }
        self.send(UiCommand::RespondRuntimeRequest {
            thread_id,
            request_id: request_id.to_owned(),
            response,
        });
    }

    /// What is typed for a question so far: the field's text, else its initial answer.
    #[must_use]
    pub fn typed_answer(&self, request_id: &str, question: &InputQuestion) -> String {
        self.input_text
            .get(&format!("{request_id}/{}", question.id))
            .map(|edit| edit.text.clone())
            .or_else(|| question.initial_answer.clone())
            .unwrap_or_default()
    }

    /// Chooses (or toggles) an option of a question; the typed answer empties.
    pub fn choose_option(&mut self, request_id: &str, question: &InputQuestion, value: &str) {
        self.input_text
            .insert(format!("{request_id}/{}", question.id), TextEdit::default());
        self.input_drafts
            .entry(request_id.to_owned())
            .or_default()
            .entry(question.id.clone())
            .or_default()
            .choose(question, value);
    }

    /// The answers of a question card, once every required question has one.
    #[must_use]
    pub fn input_answers(
        &self,
        request_id: &str,
        questions: &[InputQuestion],
    ) -> Option<Map<String, Value>> {
        let mut drafts = self
            .input_drafts
            .get(request_id)
            .cloned()
            .unwrap_or_default();
        for question in questions {
            drafts.entry(question.id.clone()).or_default().custom =
                self.typed_answer(request_id, question);
        }
        build_answers(questions, &drafts)
    }

    /// Submits a question card.
    pub fn submit_input(&mut self, request_id: &str, questions: &[InputQuestion]) {
        if let Some(answers) = self.input_answers(request_id, questions) {
            self.respond_with(request_id, RuntimeResponse::Answers(answers));
        }
    }

    /// Picks the model the open thread's next message runs on.
    pub fn pick_model(&mut self, selection: ModelSelection) {
        self.close_overlay();
        let Some(thread_id) = self.ui.selected_thread.clone() else {
            return;
        };
        let current = self.store.read(|state| {
            state.thread_or_archived(&thread_id).and_then(|thread| {
                Some(ModelSelection {
                    instance_id: thread
                        .model_selection
                        .get("instanceId")?
                        .as_str()?
                        .to_owned(),
                    model: thread.model_selection.get("model")?.as_str()?.to_owned(),
                })
            })
        });
        if current.as_ref() == Some(&selection) {
            self.model_choices.remove(&thread_id);
        } else {
            self.model_choices.insert(thread_id, selection);
        }
        self.refresh();
    }

    /// Sets the open thread's runtime mode.
    pub fn set_runtime_mode(&mut self, mode: RuntimeMode) {
        self.close_overlay();
        if let Some(thread_id) = self.ui.selected_thread.clone()
            && mode != self.vm.composer.runtime_mode
        {
            self.send(UiCommand::SetRuntimeMode { thread_id, mode });
        }
    }

    /// Applies a settings form edit and re-validates it.
    pub fn edit_settings(&mut self, edit: impl FnOnce(&mut SettingsDraft)) {
        if let Some(draft) = &mut self.settings_draft {
            edit(draft);
            draft
                .worktrees_directory
                .clone_from(&self.settings_directory.text);
            self.settings_errors = draft.validate();
        }
    }

    /// Saves the settings form, if it validates and changed anything.
    pub fn save_settings(&mut self) {
        self.edit_settings(|_| {});
        let Some(draft) = &self.settings_draft else {
            return;
        };
        if !self.settings_errors.is_empty() {
            return;
        }
        let Some(saved) = self.store.read(|state| state.settings().cloned()) else {
            return;
        };
        let patch = draft.patch(&saved);
        if patch.is_empty() {
            self.store.update(|state| {
                state.set_settings_save(t3_client_runtime::store::SettingsSave::Saved);
            });
            return;
        }
        self.send(UiCommand::SaveSettings { patch });
    }

    /// Asks the server to check its providers again.
    pub fn refresh_providers(&mut self) {
        self.send(UiCommand::RefreshProviders);
    }

    /// Submits the Add project form: an absolute folder on the server.
    pub fn submit_project(&mut self) {
        let typed = self.project_path.text.trim();
        let problem = if typed.is_empty() {
            Some("Enter the folder's absolute path on the server.")
        } else {
            server_path_problem(typed)
        };
        if let Some(problem) = problem {
            self.project_error = Some(problem.to_owned());
            return;
        }
        let path = trim_trailing_separators(typed).to_owned();
        let title = path
            .rsplit(['/', '\\'])
            .find(|part| !part.is_empty())
            .unwrap_or(&path)
            .to_owned();
        let Ok(project_id) = commands::new_id("project") else {
            return;
        };
        self.pending_project = Some(project_id.clone());
        self.send(UiCommand::AddProject {
            project_id,
            title,
            workspace_root: path,
        });
        self.close_overlay();
    }

    /// The drawer's thread, while the drawer is open.
    fn drawer_thread(&self) -> Option<String> {
        self.ui
            .selected_thread
            .clone()
            .filter(|_| self.ui.terminal_open)
    }

    /// The drawer terminal's thread, when the drawer shows a shell session.
    fn terminal_thread(&self) -> Option<String> {
        self.drawer_thread().filter(|_| self.vm.terminal.is_some())
    }

    /// Forwards a key to the drawer's shell; true when it was sent.
    pub fn terminal_key(&mut self, event: &KeyEvent) -> bool {
        let Some(thread_id) = self.terminal_thread() else {
            return false;
        };
        let Some(data) = terminal_bytes(event) else {
            return false;
        };
        self.send(UiCommand::WriteTerminal { thread_id, data });
        true
    }

    /// Fits the shell to the drawer's scrollback area, `rect` in points. It may run before the
    /// session answers; the runtime thread opens the terminal first and reuses the size.
    pub fn terminal_resized(&mut self, rect: [f32; 4]) {
        let Some(thread_id) = self.drawer_thread() else {
            return;
        };
        let (cell_w, cell_h) = TERMINAL_CELL;
        let fit = |extent: f32, cell: f32, range: std::ops::RangeInclusive<u16>| {
            let cells = ((extent - 28.0) / cell).floor().max(1.0);
            // Bounded above by the cast: a drawer is never 65 535 cells wide.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let cells = cells.min(f32::from(u16::MAX)) as u16;
            cells.clamp(*range.start(), *range.end())
        };
        let (cols, rows) = (
            fit(rect[2], cell_w, TERMINAL_COLS),
            fit(rect[3], cell_h, TERMINAL_ROWS),
        );
        let next = Some((thread_id.clone(), cols, rows));
        if self.terminal_size != next {
            self.terminal_size = next;
            self.send(UiCommand::ResizeTerminal {
                thread_id,
                cols,
                rows,
            });
        }
    }

    /// Empties the drawer's scrollback.
    pub fn clear_terminal(&mut self) {
        if let Some(thread_id) = self.terminal_thread() {
            self.send(UiCommand::ClearTerminal { thread_id });
        }
    }

    /// The window-wide shortcuts, heard before whatever has focus. While the drawer's shell has
    /// focus, plain Ctrl+J/K/I are its own control keys; Ctrl+Shift (or Cmd) still works.
    pub fn shortcut(&mut self, event: &KeyEvent) -> bool {
        let shell_keys = self.terminal_focused
            && event.mods.ctrl
            && !event.mods.shift
            && self.terminal_thread().is_some();
        match event.key {
            Key::Command('k') if !shell_keys => self.toggle_overlay(Overlay::Palette),
            Key::Command(',') => self.toggle_overlay(Overlay::Settings),
            Key::Command('j') if !shell_keys && self.overlay == Overlay::None => {
                self.toggle_terminal();
            }
            Key::Command('i') if !shell_keys && self.overlay == Overlay::None => {
                self.toggle_inspector();
            }
            Key::Command('n') if self.overlay == Overlay::None && event.mods.shift => {
                self.new_thread();
            }
            _ => return false,
        }
        true
    }
}

/// The bytes a key sends to a shell, `None` for keys a terminal ignores.
#[must_use]
pub fn terminal_bytes(event: &KeyEvent) -> Option<String> {
    let text = match &event.key {
        Key::Text(text) => text.clone(),
        Key::Enter => "\r".to_owned(),
        Key::Backspace => "\u{7f}".to_owned(),
        Key::Tab if event.mods.shift => "\u{1b}[Z".to_owned(),
        Key::Tab => "\t".to_owned(),
        Key::Escape => "\u{1b}".to_owned(),
        Key::Up => "\u{1b}[A".to_owned(),
        Key::Down => "\u{1b}[B".to_owned(),
        Key::Right => "\u{1b}[C".to_owned(),
        Key::Left => "\u{1b}[D".to_owned(),
        Key::Home => "\u{1b}[H".to_owned(),
        Key::End => "\u{1b}[F".to_owned(),
        Key::Delete => "\u{1b}[3~".to_owned(),
        Key::PageUp => "\u{1b}[5~".to_owned(),
        Key::PageDown => "\u{1b}[6~".to_owned(),
        // Control letters: Ctrl+C interrupts, Ctrl+D ends input, as in any terminal.
        Key::Command(letter) if event.mods.ctrl && letter.is_ascii_alphabetic() => {
            char::from(letter.to_ascii_lowercase() as u8 - b'a' + 1).to_string()
        }
        _ => return None,
    };
    Some(text)
}

/// `AppSpec::poll`: re-derives when the runtime thread changed the store; PTY output alone
/// re-reads only the drawer.
pub fn poll(app: &mut App, _: f64, _: &mut Tx) -> bool {
    let (revision, view_revision) = app
        .store
        .read(|state| (state.revision(), state.view_revision()));
    if revision == app.seen_revision {
        return false;
    }
    if view_revision == app.seen_view_revision {
        app.refresh_terminal();
    } else {
        app.now_ms = now_ms();
        app.refresh();
    }
    true
}

/// `App::on_key_capture`: the shortcuts first, wherever focus is.
pub fn on_key_capture(app: &mut App, event: &KeyEvent, _: &mut Tx) -> bool {
    app.shortcut(event)
}

/// The window: sidebar, workspace, the details panel and the open overlay.
pub fn root(app: &App, cx: &mut Cx<App>) -> El {
    crate::view::root(app, cx)
}
