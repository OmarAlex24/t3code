//! The window state: the client store, the view model derived from it, the UI's own selection,
//! overlays and form drafts, and the link that carries user intents to the runtime thread.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx};
use serde_json::{Map, Value};
use t3_client_runtime::commands::{
    self, ApprovalDecision, DispatchMode, ModelSelection, RuntimeMode, RuntimeResponse,
};
use t3_client_runtime::context_references::{
    ContextReference, collect_composer_context_references, format_composer_context_reference,
    inline_context_reference_replacement, inline_reference_removals,
};
use t3_client_runtime::local_server::LiveT3Server;
use t3_client_runtime::paired_session::SavedPairing;
use t3_client_runtime::settings::{
    FieldError, SettingsDraft, server_path_problem, trim_trailing_separators,
};
use t3_client_runtime::store::FailedSend;
use t3_client_runtime::view_model::palette::{
    PaletteAction, PaletteAppearance, PaletteContext, PaletteItem, PaletteSetting, PaletteSubmenu,
    PaletteTheme, palette_items,
};
use t3_client_runtime::view_model::requests::{InputDraft, InputQuestion, build_answers};
use t3_client_runtime::view_model::{TimelineEntry, ViewModelCache};
use t3_client_runtime::{AppViewModel, ClientStore, StoreHandle, UiState};
use t3_contracts::base::WireString as _;
use tokio::sync::mpsc;

use crate::attachments::{ComposerAttachments, PendingImageAttachment};
use crate::bridge::Target;
use crate::theme::{AppearancePrefs, EnvironmentTheme, Palette, metrics};
use crate::view::git_panel::{Branch, FileStatus, GitAction, GitFile, GitPanel, RemoteOp, Repo};
use crate::view::keybindings_panel::{Category, Keybinding, KeybindingAction, KeybindingsPanel};
use crate::view::mcp_panel::{Health, McpAction, McpPanel, McpServer, Transport};
use crate::view::onboarding::{
    Access, Connection, Environment, EnvironmentAction, LiveServer, Onboarding, Pairing,
    PairingStatus,
};
use crate::view::{
    issues_panel::IssuesPanel, pull_requests_panel::PullRequestsPanel, usage_modal::UsageView,
};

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
    /// Load the open thread's projection again after it failed.
    RetryThread {
        /// The thread.
        thread_id: String,
    },
    /// Send a prompt on a thread.
    Send {
        /// The thread.
        thread_id: String,
        /// The prompt.
        text: String,
        /// The model the user picked for it, when it differs from the thread's.
        model: Option<ModelSelection>,
        /// The images it carries, uploaded before it is sent.
        images: Vec<PendingImageAttachment>,
        /// The `response` records of the replies its chips name.
        responses: Vec<serde_json::Value>,
        /// Whether it starts a run, or steers or queues behind the one going.
        mode: DispatchMode,
    },
    /// Stop a thread's active run.
    Interrupt {
        /// The thread.
        thread_id: String,
        /// The run to stop.
        run_id: String,
    },
    /// Settle a thread (`thread.settle`), or bring a settled one back (`thread.unsettle`).
    SetSettled {
        /// The thread.
        thread_id: String,
        /// Whether it settles.
        settled: bool,
    },
    /// Snooze a thread until a wake (`thread.snooze`).
    SnoozeThread {
        /// The thread.
        thread_id: String,
        /// The wake, an ISO instant.
        snoozed_until: String,
    },
    /// Wake a snoozed thread now (`thread.unsnooze`).
    UnsnoozeThread {
        /// The thread.
        thread_id: String,
    },
    /// Fork a thread at the end of one of its runs (`thread.fork`), into `target_thread_id`.
    ForkFromRun {
        /// The thread forked.
        source_thread_id: String,
        /// The new thread.
        target_thread_id: String,
        /// The run whose end the fork starts from.
        run_id: String,
        /// The new thread's title.
        title: String,
    },
    /// Pin a thread (`thread.pin`), or unpin it (`thread.unpin`).
    SetPinned {
        /// The thread.
        thread_id: String,
        /// Whether it is pinned.
        pinned: bool,
    },
    /// Retitle a thread (`thread.metadata.update`).
    RenameThread {
        /// The thread.
        thread_id: String,
        /// The new title, trimmed and non-empty.
        title: String,
    },
    /// Archive a thread (`thread.archive`), or bring it back (`thread.unarchive`).
    ArchiveThread {
        /// The thread.
        thread_id: String,
        /// Whether it is archived.
        archived: bool,
    },
    /// Delete a thread and its history (`thread.delete`).
    DeleteThread {
        /// The thread.
        thread_id: String,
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
    /// Load the turns before the oldest one a thread's timeline holds ("Load earlier turns").
    LoadEarlierHistory {
        /// The thread.
        thread_id: String,
    },
    /// Fetch the server settings (`server.getSettings`).
    LoadSettings,
    /// Save a validated settings patch (`server.updateSettings`).
    SaveSettings {
        /// Only the changed keys.
        patch: Map<String, Value>,
        /// The `providerInstanceMutation` saved with it: one provider instance created,
        /// upserted or removed (`provider_settings::upsert`).
        provider_instance: Option<Value>,
    },
    /// Check the providers again (`server.refreshProviders`).
    RefreshProviders,
    /// Update provider CLIs to their latest versions (`server.updateProvider`), as
    /// `(driver, instance id)`, then check them again.
    UpdateProviders {
        /// The instances to update.
        targets: Vec<(String, String)>,
    },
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
    /// Load a checkout's status and branches (`vcs.refreshStatus`, `vcs.listRefs`).
    LoadGit {
        /// The checkout.
        cwd: String,
    },
    /// Run a git command on a checkout, then load it again.
    Git {
        /// The checkout.
        cwd: String,
        /// The command.
        op: GitOp,
    },
    /// Load the MCP servers (`mcpGateway.servers` and `server.getConfig`).
    LoadMcp,
    /// Turn an MCP server on or off (`server.updateSettings`).
    SetMcpEnabled {
        /// The server's name.
        name: String,
        /// Whether agents may use it.
        enabled: bool,
    },
    /// Bind a command (`server.upsertKeybinding`), dropping the user's chord it replaces in the
    /// same write.
    SaveKeybinding {
        /// The command.
        command: String,
        /// The chord, as the config spells it (`mod+shift+g`).
        key: String,
        /// Its `when` clause, the edited row's.
        when: Option<String>,
        /// The user's own chord it replaces, under the same `when`.
        replace: Option<String>,
    },
    /// Drop a command's own rules so its defaults apply again (`server.removeKeybinding`).
    ResetKeybinding {
        /// The command.
        command: String,
        /// Its rules: each chord as the config spells it, and its `when` clause.
        rules: Vec<(String, Option<String>)>,
    },
    /// Leave this server for another one.
    Connect(Target),
    /// Go back to this computer's own server.
    ConnectLocal,
    /// Forget the saved paired session (`paired-session.json`); a window on it goes back to its
    /// own server.
    DisconnectPaired,
    /// Reconnect to the saved paired session.
    ConnectSaved,
    /// Look for the server a TypeScript T3 Code runs on the live `~/.t3` again (read-only).
    DiscoverLive,
    /// Search a checkout's files and folders for the composer's `@` (`projects.searchEntries`),
    /// once typing pauses; the answer lands through `ticket`.
    SearchProjectEntries {
        /// The checkout.
        cwd: String,
        /// What follows the `@`, trimmed.
        query: String,
        /// Where the answer goes.
        ticket: crate::view::composer_mentions::SearchTicket,
    },
    /// A read the Pull requests, Issues or Usage view asked for; the answer lands in its feed.
    Utility(t3_client_runtime::utility_rpc::UtilityRequest),
    /// Fork the open thread into a hidden side chat (`thread.fork` with `sideChat: true`).
    ForkSideChat {
        /// The thread the side chat asks beside.
        source_thread_id: String,
        /// The side chat's id.
        target_thread_id: String,
    },
    /// Keep a side chat's projection loaded beside the open thread's; `None` lets it go.
    WatchSideChat {
        /// The side chat the right split pane shows.
        thread_id: Option<String>,
    },
    /// Follow a thread on a linked environment through the connected one
    /// (`peerLinks.subscribeThread`), paging its history and asking for a pairing as its pane
    /// asks, until the pane closes (`LinkedThreadPane`).
    OpenLinkedThread(crate::view::linked_thread_pane::LinkedThreadSession),
    /// Pin or unpin a project (`projects.mutate` `project.update`), as New thread's picker does.
    SetProjectPinned {
        /// The project.
        project_id: String,
        /// Pinned or not.
        pinned: bool,
    },
    /// Open a checkout in an editor on the server's machine (`shell.openInEditor`).
    OpenInEditor {
        /// The checkout.
        cwd: String,
        /// The editor's id (`zed`, `vscode`, `file-manager`).
        editor: String,
        /// The line and column a file chip points at.
        position: Option<(u32, Option<u32>)>,
    },
}

/// The thread details card's open menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailsMenu {
    /// Open in's editors.
    OpenIn,
    /// The project's scripts.
    Scripts,
    /// The local branches.
    Branch,
    /// `Commit, push & PR`'s actions.
    Git,
}

/// The device setting the Open in picker remembers its editor under (`t3code:last-editor`).
pub const LAST_EDITOR: &str = "lastEditor";

/// A git command the panel runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitOp {
    /// `vcs.switchRef`.
    Checkout(String),
    /// `vcs.pull`.
    Pull,
    /// `vcs.refreshStatus`, which fetches the upstream first.
    Fetch,
    /// `vcs.init`.
    Init,
}

/// A full-height panel shown in the workspace's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    /// Git and the open thread's changes.
    Git,
    /// The MCP servers.
    Mcp,
    /// The keybindings editor.
    Keybindings,
    /// Environments and pairing.
    Environments,
    /// Every project's pull requests.
    PullRequests,
    /// Every project's issues.
    Issues,
}

impl Panel {
    /// Its name in the topbar.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Git => "Source control",
            Self::Mcp => "MCP servers",
            Self::Keybindings => "Keybindings",
            Self::Environments => "Environments",
            Self::PullRequests => "Pull requests",
            Self::Issues => "Issues",
        }
    }
}

/// A surface the right split pane hosts (`RightPanelEmptyState`'s actions), in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Surface {
    /// A web page (desktop only on the web).
    Browser,
    /// The thread's shell.
    Terminal,
    /// The checkout's files.
    Files,
    /// The checkout's changes and source control.
    Diff,
    /// The branch's pull request.
    PullRequest,
    /// The thread's linked pull requests and issues.
    LinkedItems,
    /// A simulator or emulator.
    Device,
    /// The thread's subagents.
    Subagents,
    /// A side question beside the thread.
    SideChat,
}

impl Surface {
    /// Every surface, in the launcher's order.
    pub const ALL: [Self; 9] = [
        Self::Browser,
        Self::Terminal,
        Self::Files,
        Self::Diff,
        Self::PullRequest,
        Self::LinkedItems,
        Self::Device,
        Self::Subagents,
        Self::SideChat,
    ];

    /// Its name in the launcher and on its tab.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Browser => "Browser",
            Self::Terminal => "Terminal",
            Self::Files => "Files",
            Self::Diff => "Diff",
            Self::PullRequest => "Pull request",
            Self::LinkedItems => "Linked items",
            Self::Device => "Device",
            Self::Subagents => "Subagents",
            Self::SideChat => "Side chat",
        }
    }

    /// The key that opens it while the launcher shows.
    #[must_use]
    pub fn shortcut(self) -> char {
        match self {
            Self::Browser => 'B',
            Self::Terminal => 'T',
            Self::Files => 'F',
            Self::Diff => 'D',
            Self::PullRequest => 'P',
            Self::LinkedItems => 'L',
            Self::Device => 'M',
            Self::Subagents => 'A',
            Self::SideChat => 'S',
        }
    }

    /// Its id in element keys.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Terminal => "terminal",
            Self::Files => "files",
            Self::Diff => "diff",
            Self::PullRequest => "pull-request",
            Self::LinkedItems => "linked-items",
            Self::Device => "device",
            Self::Subagents => "subagents",
            Self::SideChat => "side-chat",
        }
    }
}

/// One thread's right split pane (`ThreadRightPanelState` in `useRightPanelStore`'s
/// `byThreadKey`): whether it shows beside the chat, its tabs in order, the one shown (with none
/// shown it offers the surface launcher), and what its Files and Side chat surfaces hold.
#[derive(Clone, Default)]
pub struct RightPanel {
    /// Whether the pane shows.
    pub open: bool,
    /// The open surfaces, in tab order.
    pub tabs: Vec<Surface>,
    /// The surface shown; `None` shows the launcher.
    pub active: Option<Surface>,
    /// Whether the pane fills the workspace.
    pub maximized: bool,
    /// The Files surface: its tree, filter and the file it shows.
    pub files: crate::view::files_surface::FilesSurface,
    /// The side chat it shows, with its own draft.
    pub side_chat: Option<crate::view::side_chat::SideChat>,
    /// Why the last side chat could not start.
    pub side_chat_error: Option<String>,
}

impl RightPanel {
    /// Whether there is nothing to keep for its thread.
    #[must_use]
    pub fn is_pristine(&self) -> bool {
        !self.open && self.tabs.is_empty() && self.side_chat.is_none() && self.files.cwd.is_none()
    }
}

/// Carries [`UiCommand`]s to the runtime thread, which wakes the window through `waker`.
#[derive(Clone)]
pub struct Link {
    /// The command channel.
    pub commands: mpsc::UnboundedSender<UiCommand>,
    /// Where the window's waker goes (`AppSpec::setup`).
    pub waker: crate::bridge::WakerSlot,
    /// The project icons the connected server serves; the bridge follows its client.
    pub favicons: Option<Arc<crate::favicons::FaviconCache>>,
    /// The images messages carry, by attachment id, from the same server.
    pub attachment_images: Option<Arc<crate::favicons::FaviconCache>>,
}

/// `STOP_PENDING_MAX_MS`: how long Stop stays disabled waiting for its run to end before it
/// takes presses again.
pub const STOP_PENDING_MAX_MS: i64 = 10_000;
/// `STOP_LANDED_CLICK_GUARD_MS`.
pub const STOP_LANDED_CLICK_GUARD_MS: i64 = 500;

/// A Stop the user pressed, for the run it stops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopRequest {
    /// The thread.
    pub thread_id: String,
    /// The run.
    pub run_id: String,
    /// When it was pressed, in Unix milliseconds.
    pub at_ms: i64,
}

/// A Stop of the open thread's background work (`BackgroundWorkStopRequest`): it holds
/// "Stopping..." while the tasks it stopped are still listed, for at most
/// [`BACKGROUND_WORK_STOP_RETRY_AFTER_MS`], after which Stop is offered again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundStop {
    /// The thread.
    pub thread_id: String,
    /// The tasks listed when it was pressed.
    pub task_ids: Vec<String>,
    /// When it was pressed, in Unix milliseconds.
    pub at_ms: i64,
}

/// `BACKGROUND_WORK_STOP_RETRY_AFTER_MS`: the Claude adapter forces a stuck query closed after
/// 10 seconds, so a Stop that has not ended the work by then can be pressed again.
pub const BACKGROUND_WORK_STOP_RETRY_AFTER_MS: i64 = 10_000;

/// Where the open thread's Stop stands (`StopPhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopPhase {
    /// Nothing pressed.
    Idle,
    /// Pressed; its run is still going. Stop shows disabled as "Stopping".
    Pending,
    /// Pressed over [`STOP_PENDING_MAX_MS`] ago and the run still goes: Stop takes presses again.
    TimedOut,
}

/// The appearance the user chose (light, dark or the system's).
pub use crate::theme::AppearanceMode as ThemeChoice;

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
    /// Usage limits, activity and spend, in the same route modal as Settings.
    Usage,
    /// The open thread's background work, behind its line's Details (`BackgroundWorkDetails`).
    BackgroundWork,
    /// `Add Action` / `Edit Action` (`ProjectScriptEditorDialog`).
    ProjectScript,
    /// New thread's project picker (`chat.new`, the palette's `New thread in...`): the projects,
    /// No project, and `⌘1`–`⌘9` to pick one at once.
    NewThread,
}

/// The hover tooltip showing (`ui/tooltip.tsx`): what it says, over which control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTooltip {
    /// The key of the control it floats over.
    pub target: String,
    /// What it says.
    pub text: String,
    /// The shortcut its keycap shows, written the portable way (`Ctrl N`).
    pub shortcut: Option<String>,
}

/// What `thread.settle` and `thread.pin` flip on the open thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectedToggle {
    /// Settled or not.
    Settled,
    /// Pinned or not.
    Pinned,
}

/// The character a primary-modifier chord types (⌘ on macOS, Ctrl elsewhere), lowercased.
/// Rune reports most as `Key::Command`, but a chord can also arrive as `Key::Text` with
/// `mods.cmd` (Cmd-Space natively, AltGr on Windows), so both forms are read.
pub(crate) fn command_char(event: &KeyEvent) -> Option<char> {
    match &event.key {
        Key::Command(typed) => Some(typed.to_ascii_lowercase()),
        Key::Text(text) if event.mods.cmd => {
            let mut chars = text.chars();
            let typed = chars.next()?;
            chars.next().is_none().then(|| typed.to_ascii_lowercase())
        }
        _ => None,
    }
}

/// Every setting the settings search finds, as the palette lists them.
fn palette_settings() -> &'static [PaletteSetting] {
    static SETTINGS: std::sync::OnceLock<Vec<PaletteSetting>> = std::sync::OnceLock::new();
    SETTINGS.get_or_init(|| {
        crate::view::settings::search::ITEMS
            .iter()
            .map(|item| PaletteSetting {
                id: item.id,
                title: item.title,
                section: item.section.slug(),
                section_label: item.section.label(),
                terms: item.terms,
            })
            .collect()
    })
}

/// Points one terminal cell takes in the drawer's monospace face.
pub const TERMINAL_CELL: (f32, f32) = (7.2, 18.0);

/// The PTY sizes `t3-pty` accepts.
const TERMINAL_COLS: std::ops::RangeInclusive<u16> = 2..=1000;
const TERMINAL_ROWS: std::ops::RangeInclusive<u16> = 2..=500;

/// A thread's unsent composer content (`ComposerThreadDraftState`), held while another thread
/// shows: its text with chips, its images and the responses it replies to.
#[derive(Default)]
pub struct ComposerDraft {
    /// The text, chips included.
    pub draft: TextEdit,
    /// The attached images.
    pub images: Vec<crate::attachments::ComposerImage>,
    /// The responses its chips reply to.
    pub responses: Vec<t3_client_runtime::context_references::ResponseContext>,
}

impl ComposerDraft {
    /// Whether there is nothing to keep (`composerDraftHasUserContent`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.draft.text.trim().is_empty() && self.images.is_empty() && self.responses.is_empty()
    }
}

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
    /// The sidebar's thread menu, inline rename, pending confirmation and dragged width.
    pub sidebar_ui: crate::view::sidebar::SidebarInteractionState,
    /// The appearance.
    pub theme: ThemeChoice,
    /// The theme's id: a built-in (`ThemePreset::id`) or one the server publishes.
    pub theme_id: String,
    /// The themes the connected server publishes (`ServerConfig.environmentThemes`).
    pub environment_themes: Vec<EnvironmentTheme>,
    /// The theme files in `<appearance_home>/themes`, which resolve ahead of the server's.
    pub custom_themes: Vec<EnvironmentTheme>,
    /// Where the look is remembered (`appearance.json`); `None` keeps it in memory only.
    pub appearance_home: Option<std::path::PathBuf>,
    /// Nightly's state folder, whose `themes/*.json` the picker also lists, read-only.
    pub nightly_home: Option<std::path::PathBuf>,
    /// The open overlay.
    pub overlay: Overlay,
    /// The composer's draft.
    pub draft: TextEdit,
    /// The Stop last pressed, until its run ends (`useStopPhase`).
    pub stop_request: Option<StopRequest>,
    /// The background line's Stop last pressed.
    pub background_stop: Option<BackgroundStop>,
    /// When the stopped run ended: the action taking Stop's place ignores presses for
    /// [`STOP_LANDED_CLICK_GUARD_MS`] after, so a repeated Stop click cannot send.
    pub stop_landed_at: Option<i64>,
    /// Messages the server never took, by thread, until the composer shows that thread again.
    pub failed_sends: HashMap<String, FailedSend>,
    /// The composer's `@` / `$` / `/` suggestions.
    pub composer_mentions: crate::view::composer_mentions::ComposerMentionState,
    /// The palette's query.
    pub palette_query: TextEdit,
    /// The palette's rows for the query.
    pub palette_items: Vec<PaletteItem>,
    /// The highlighted palette row.
    pub palette_index: usize,
    /// The palette submenu shown (`Change theme`, `New thread in...`), if any.
    pub palette_submenu: Option<PaletteSubmenu>,
    /// The settings dialog: its page, search, open dropdown and this device's preferences.
    pub settings_ui: crate::view::settings::SettingsModalState,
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
    /// The model picker's search, tab, highlight and open menus.
    pub model_picker: crate::view::model_picker::ModelPickerState,
    /// The requests answered but not yet resolved by the server, each with its thread.
    pub responding: HashMap<String, String>,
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
    /// A fork sent `(fork, source)`: the fork opens once its thread reaches the shell, if the
    /// source thread is still the one open.
    pub forking: Option<(String, String)>,
    /// The responses the draft replies to (`ResponseContextRecord`), by chip.
    pub responses: Vec<t3_client_runtime::context_references::ResponseContext>,
    /// Whether the connection was live at the last refresh, to reload what waited on it.
    pub was_live: bool,
    /// The panel shown in the workspace's place.
    pub panel: Option<Panel>,
    /// The right split pane beside the open thread's chat.
    pub right_panel: RightPanel,
    /// The other threads' right split panes, by thread id (`byThreadKey`), each restored as its
    /// thread opens again.
    pub right_panels: HashMap<String, RightPanel>,
    /// The side chat whose projection the runtime thread keeps loaded.
    pub watched_side_chat: Option<String>,
    /// The project script dialog's form, while it is open.
    pub script_form: Option<crate::view::project_script::ProjectScriptForm>,
    /// The git panel and the checkout it shows.
    pub git: GitPanel,
    /// The checkout the git panel shows.
    pub git_cwd: Option<String>,
    /// The MCP panel.
    pub mcp: McpPanel,
    /// The keybindings editor.
    pub keys: KeybindingsPanel,
    /// The Pull requests view.
    pub pull_requests: PullRequestsPanel,
    /// The Issues view.
    pub issues: IssuesPanel,
    /// The Usage view.
    pub usage: UsageView,
    /// The project icons the sidebar draws; `None` without a server to read them from.
    pub favicons: Option<Arc<crate::favicons::FaviconCache>>,
    /// The images messages carry; `None` without a server to read them from.
    pub attachment_images: Option<Arc<crate::favicons::FaviconCache>>,
    /// The server's rules behind `keys.bindings`, row for row, as the config spells them: off
    /// macOS `ctrl` and `mod` share one key cap, so a cap never names the rule to remove.
    pub key_rows: Vec<t3_client_runtime::view_model::keybindings::KeybindingRow>,
    /// The environments switcher.
    pub environments: Onboarding,
    /// Settings → Environments' map, list and links.
    pub environments_map: crate::view::settings::environments::EnvironmentsUi,
    /// The origin of this computer's server, once the window was connected to it.
    pub local_origin: Option<String>,
    /// Whether key caps read the macOS way (⌘ for `mod`).
    pub mac: bool,
    /// The runtime link; `None` for a static (headless) state.
    pub link: Option<Link>,
    /// The clock the age labels read, in Unix milliseconds.
    pub now_ms: i64,
    /// Open work rows and turn folds, unwrapped code blocks and the last copy.
    pub timeline_ui: crate::view::timeline::TimelineUiState,
    /// The images the next message carries.
    pub attachments: ComposerAttachments,
    /// The other threads' unsent drafts, by thread id (`""` before any thread is open).
    pub composer_drafts: HashMap<String, ComposerDraft>,
    /// The threads opened before the open one, the latest last (`navigation.back`).
    pub back_stack: Vec<String>,
    /// The threads stepped back from, the latest last (`navigation.forward`).
    pub forward_stack: Vec<String>,
    /// The window's width at the last render, for the sidebar toggle's default.
    pub window_width: Cell<f32>,
    /// The chat canvas's size at the last render, which decides whether the details card fits
    /// inline.
    pub canvas: Cell<(f32, f32)>,
    /// The chat lane's width at the last render (`--chat-content-max-width` in the canvas):
    /// replies lay their tables out in it.
    pub lane_width: Cell<f32>,
    /// Where the open thread's user turns sat at the last render, for the turn minimap.
    pub minimap: std::cell::RefCell<crate::view::minimap::MinimapLayout>,
    /// The glyphs drawn ahead of chat links, rasterized once per ink.
    pub link_images: rune::ImageCache,
    /// The thumbnails inline image chips draw, in the draft and in sent messages.
    pub chip_thumbnails: Arc<std::sync::Mutex<crate::attachments::ChipThumbnails>>,
    /// The details card's open menu.
    pub details_menu: Option<DetailsMenu>,
    /// The threads whose inline details card was closed this session (`inlineOpen: false`).
    pub details_closed: HashSet<String>,
    /// The hover tooltip showing, once its control was rested on ([`crate::view::parts::tooltip`]).
    pub tooltip: Option<ActiveTooltip>,
    /// The read-only pane on a thread of a linked environment, while it is open.
    pub linked_thread: Option<crate::view::linked_thread_pane::LinkedThreadPane>,
    /// New thread's project picker: its search, highlight and the scratch project it waits on.
    pub new_thread: crate::view::overlays::NewThreadPicker,
}

impl Default for App {
    fn default() -> Self {
        Self::new(StoreHandle::new(), None, now_ms())
    }
}

/// Wakes the window from another thread, once `AppSpec::setup` handed the link its waker.
fn window_waker(link: Option<&Link>) -> rune::Waker {
    let slot = link.map(|link| Arc::clone(&link.waker));
    Arc::new(move || {
        if let Some(slot) = &slot {
            crate::bridge::wake(slot);
        }
    })
}

/// The instant [`now_ms`] answers once pinned: the offline UI parity export reads a fixed clock
/// so every relative label renders the same on every run.
static PINNED_CLOCK: std::sync::OnceLock<i64> = std::sync::OnceLock::new();

/// Pins [`now_ms`] to `at_ms` for the rest of the process; the first pin wins.
pub fn pin_clock(at_ms: i64) {
    let _ = PINNED_CLOCK.set(at_ms);
}

/// The wall clock in Unix milliseconds, or the pinned instant.
#[must_use]
pub fn now_ms() -> i64 {
    if let Some(at_ms) = PINNED_CLOCK.get() {
        return *at_ms;
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// A new window's UI state: the details card starts open where it fits inline
/// (`DEFAULT_THREAD_PANEL_VISIBILITY`).
fn initial_ui() -> UiState {
    UiState {
        terminal_id: DRAWER_TERMINAL_ID.to_owned(),
        working_open: true,
        inspector_open: true,
        ..UiState::default()
    }
}

impl App {
    /// A window over `store`.
    #[must_use]
    pub fn new(store: StoreHandle, link: Option<Link>, now_ms: i64) -> Self {
        let ui = initial_ui();
        let mut cache = ViewModelCache::default();
        let (vm, seen_revision, seen_view_revision) = store.read(|state| {
            (
                AppViewModel::derive_cached(state, &ui, now_ms, &mut cache),
                state.revision(),
                state.view_revision(),
            )
        });
        // A window over a live store has nothing to reload until the connection drops.
        let was_live = vm.connection == t3_client_runtime::store::ConnectionStatus::Live;
        Self {
            store,
            seen_revision,
            seen_view_revision,
            vm,
            cache,
            ui,
            sidebar_choice: None,
            sidebar_ui: crate::view::sidebar::SidebarInteractionState::default(),
            theme: ThemeChoice::System,
            theme_id: crate::theme::ThemePreset::T3Code.id().to_owned(),
            environment_themes: Vec::new(),
            custom_themes: Vec::new(),
            appearance_home: None,
            nightly_home: None,
            overlay: Overlay::None,
            draft: TextEdit::default(),
            stop_request: None,
            background_stop: None,
            stop_landed_at: None,
            failed_sends: HashMap::new(),
            composer_mentions: crate::view::composer_mentions::ComposerMentionState::default(),
            palette_query: TextEdit::default(),
            palette_items: Vec::new(),
            palette_index: 0,
            palette_submenu: None,
            settings_ui: crate::view::settings::SettingsModalState::default(),
            settings_draft: None,
            settings_directory: TextEdit::default(),
            settings_errors: Vec::new(),
            project_path: TextEdit::default(),
            project_error: None,
            model_choices: HashMap::new(),
            model_picker: crate::view::model_picker::ModelPickerState::default(),
            responding: HashMap::new(),
            input_drafts: HashMap::new(),
            input_text: HashMap::new(),
            terminal_size: None,
            terminal_focused: false,
            creating: HashMap::new(),
            pending_project: None,
            forking: None,
            responses: Vec::new(),
            was_live,
            panel: None,
            right_panel: RightPanel::default(),
            right_panels: HashMap::new(),
            watched_side_chat: None,
            script_form: None,
            git: GitPanel {
                read_only: true,
                ..GitPanel::default()
            },
            git_cwd: None,
            mcp: McpPanel::default(),
            pull_requests: PullRequestsPanel::default(),
            issues: IssuesPanel::default(),
            usage: UsageView::default(),
            favicons: link.as_ref().and_then(|link| link.favicons.clone()),
            attachment_images: link
                .as_ref()
                .and_then(|link| link.attachment_images.clone()),
            keys: KeybindingsPanel::default(),
            key_rows: Vec::new(),
            environments: Onboarding::default(),
            environments_map: crate::view::settings::environments::EnvironmentsUi::default(),
            local_origin: None,
            mac: cfg!(target_os = "macos"),
            attachments: ComposerAttachments::new(window_waker(link.as_ref())),
            composer_drafts: HashMap::new(),
            link_images: rune::ImageCache::new(window_waker(link.as_ref())),
            chip_thumbnails: Arc::default(),
            details_closed: HashSet::new(),
            link,
            now_ms,
            timeline_ui: crate::view::timeline::TimelineUiState::default(),
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            window_width: Cell::new(1440.0),
            canvas: Cell::new((0.0, 0.0)),
            lane_width: Cell::new(0.0),
            minimap: std::cell::RefCell::default(),
            details_menu: None,
            tooltip: None,
            linked_thread: None,
            new_thread: crate::view::overlays::NewThreadPicker::default(),
        }
    }

    /// Remembers the look in `<home>/appearance.json`, starting from what it saved.
    #[must_use]
    pub fn with_appearance_home(mut self, home: std::path::PathBuf) -> Self {
        let saved = AppearancePrefs::load(&home);
        self.theme = saved.mode;
        self.theme_id = saved.theme;
        self.settings_ui = crate::view::settings::SettingsModalState::with_home(home.clone());
        self.appearance_home = Some(home);
        self.reload_custom_themes();
        self
    }

    /// Also lists Nightly's theme files (`<nightly_home>/themes/*.json`), read-only.
    #[must_use]
    pub fn with_nightly_themes(mut self, home: std::path::PathBuf) -> Self {
        self.nightly_home = Some(home);
        self.reload_custom_themes();
        self
    }

    /// Re-reads the theme files in `<appearance_home>/themes`, then Nightly's; the first of any
    /// id wins.
    fn reload_custom_themes(&mut self) {
        let mut themes: Vec<EnvironmentTheme> = Vec::new();
        for home in [&self.appearance_home, &self.nightly_home]
            .into_iter()
            .flatten()
        {
            for theme in crate::theme::load_custom_themes(home) {
                if themes.iter().all(|kept| kept.id != theme.id) {
                    themes.push(theme);
                }
            }
        }
        self.custom_themes = themes;
    }

    /// The themes beyond the built-ins in the order they resolve: the theme files, then the
    /// server's (less any whose id a file already took).
    pub fn themes(&self) -> impl Iterator<Item = &EnvironmentTheme> + Clone {
        let custom = &self.custom_themes;
        custom.iter().chain(
            self.environment_themes
                .iter()
                .filter(move |theme| custom.iter().all(|own| own.id != theme.id)),
        )
    }

    /// The palette this window draws when the system says `system_dark`, with the device's
    /// Appearance tuning: its contrast applied, its type sizes and chat width carried.
    #[must_use]
    pub fn palette(&self, system_dark: bool) -> Palette {
        let tuning = crate::view::settings::appearance::tuning(self);
        Palette {
            tuning,
            ..crate::theme::resolve(
                &self.theme_id,
                self.theme.is_dark(system_dark),
                self.themes(),
            )
            .with_contrast(tuning.contrast_boost)
        }
    }

    /// Draws light, dark or the system's, and remembers it.
    pub fn set_appearance_mode(&mut self, mode: ThemeChoice) {
        self.theme = mode;
        self.save_appearance();
    }

    /// Draws theme `id`, and remembers it.
    pub fn set_theme(&mut self, id: &str) {
        id.clone_into(&mut self.theme_id);
        self.save_appearance();
    }

    fn save_appearance(&self) {
        let Some(home) = &self.appearance_home else {
            return;
        };
        let prefs = AppearancePrefs {
            mode: self.theme,
            theme: self.theme_id.clone(),
        };
        if let Err(error) = prefs.save(home) {
            tracing::warn!(%error, "could not remember the appearance");
        }
    }

    /// Re-derives the view model from the store and the UI state.
    pub fn refresh(&mut self) {
        self.settle_creates();
        self.settle_fork();
        self.settle_stop();
        self.settle_side_chat();
        self.restore_failed_sends();
        self.ui.side_chat = self
            .right_panel
            .side_chat
            .as_ref()
            .filter(|_| self.right_panel.open && self.right_panel.active == Some(Surface::SideChat))
            .map(|side| side.thread_id.clone());
        let working = &crate::view::settings::general::WORKING_SECTION;
        self.ui.working_shelf_off = !self.setting_on(working.key, working.scope, true);
        self.ui.model_choice = self
            .ui
            .selected_thread
            .as_ref()
            .and_then(|thread_id| self.model_choices.get(thread_id).cloned());
        let ui = self.ui.clone();
        let now = self.now_ms;
        let cache = &mut self.cache;
        let (vm, revision, view_revision, themes) = self.store.read(|state| {
            (
                AppViewModel::derive_cached(state, &ui, now, cache),
                state.revision(),
                state.view_revision(),
                state
                    .config()
                    .and_then(|config| config.environment_themes.as_ref())
                    .and_then(Option::as_deref)
                    .map(EnvironmentTheme::parse_all)
                    .unwrap_or_default(),
            )
        });
        self.vm = vm;
        let drafts = &self.composer_drafts;
        self.vm.sidebar.mark_unsent_drafts(|thread_id| {
            drafts.get(thread_id).is_some_and(|draft| !draft.is_empty())
        });
        self.seen_revision = revision;
        self.seen_view_revision = view_revision;
        self.environment_themes = themes;
        let failed = self.store.update(ClientStore::take_failed_responses);
        for request_id in failed {
            self.responding.remove(&request_id);
        }

        if let Some(reason) = self.store.update(ClientStore::take_pairing_failure) {
            self.environments.pairing.status = PairingStatus::Failed(reason);
        }
        if self.watched_side_chat != self.ui.side_chat {
            self.watched_side_chat.clone_from(&self.ui.side_chat);
            self.send(UiCommand::WatchSideChat {
                thread_id: self.ui.side_chat.clone(),
            });
        }
        self.settle_project();
        self.settle_scratch();
        self.reload_after_reconnect();
        self.settle_requests();
        self.sync_settings_draft();
        self.sync_panels();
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
                self.ui.inspector_open = previous
                    .as_ref()
                    .is_none_or(|previous| !self.details_closed.contains(previous));
                self.switch_composer_draft(previous.as_deref());
                self.switch_right_panel(previous.as_deref());
                self.ui.selected_thread = previous;
            }
        }
        let store = &self.store;
        self.creating
            .retain(|thread_id, _| store.read(|state| state.thread(thread_id).is_none()));
    }

    /// The reply footer's Reply (`onReplyToResponse`): a chip citing the response's opening at
    /// the caret, whose `response` record goes out with the next message.
    pub fn reply_to_response(
        &mut self,
        source: &t3_client_runtime::view_model::ReplySource,
        item_id: &str,
        body: &str,
    ) {
        let Some(environment_id) = self.store.read(|state| {
            state
                .config()
                .map(|config| config.environment.environment_id.to_string())
        }) else {
            return;
        };
        let Some(reply) = t3_client_runtime::context_references::response_context(
            &environment_id,
            &source.thread_id,
            &source.message_id,
            item_id,
            body,
        ) else {
            return;
        };
        let (context_id, label) = (reply.context_id.clone(), reply.label.clone());
        if !self
            .responses
            .iter()
            .any(|held| held.context_id == context_id)
        {
            self.responses.push(reply);
        }
        self.draft.insert_pill(context_id, &label);
        self.draft.insert(" ");
        self.composer_edited();
    }

    /// Opens a sent fork once its thread reaches the shell (`waitForThreadShell`), unless the
    /// user moved off the thread it forked.
    fn settle_fork(&mut self) {
        let Some((target, source)) = self.forking.clone() else {
            return;
        };
        if self.ui.selected_thread.as_deref() != Some(source.as_str()) {
            self.forking = None;
        } else if self.store.read(|state| state.thread(&target).is_some()) {
            self.forking = None;
            self.select_thread(&target);
        }
    }

    /// The reply footer's Fork (`onForkFromRun`): forks `source`'s thread at the end of its run
    /// into `"<title> fork"`, and opens the fork once it lands.
    pub fn fork_reply(&mut self, source: &t3_client_runtime::view_model::ReplySource) {
        let Some(run_id) = source.run_id.clone() else {
            return;
        };
        let Ok(target_thread_id) = commands::new_id("thread") else {
            return;
        };
        let title = self
            .store
            .read(|state| {
                state
                    .thread_or_archived(&source.thread_id)
                    .map(|thread| thread.title.trim().to_owned())
            })
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "Thread".to_owned());
        let source_thread = self.ui.selected_thread.clone().unwrap_or_default();
        self.forking = Some((target_thread_id.clone(), source_thread));
        self.send(UiCommand::ForkFromRun {
            source_thread_id: source.thread_id.clone(),
            target_thread_id,
            run_id,
            title: format!("{title} fork"),
        });
    }

    fn settle_project(&mut self) {
        if let Some(project_id) = &self.pending_project
            && self.store.read(|state| state.project(project_id).is_some())
        {
            self.pending_project = None;
            self.project_path.clear();
        }
    }

    /// Starts No project's thread once the scratch project it added reached the shell.
    fn settle_scratch(&mut self) {
        if let Some(project_id) = self.new_thread.pending_scratch.clone()
            && self
                .store
                .read(|state| state.project(&project_id).is_some())
        {
            self.new_thread.pending_scratch = None;
            self.new_thread_in(&project_id);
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
            // The composer reads the default mode and the starred models from them too.
            if settings {
                self.send(UiCommand::LoadSettings);
            }
            if let Some(panel) = self.panel {
                self.load_panel(panel);
            }
            // Watched again at the next refresh.
            self.watched_side_chat = None;
            // A session on the old connection died with it; read through the new one.
            if let Some(pane) = self.linked_thread.take() {
                self.open_linked_thread(pane.target);
            }
        }
        self.was_live = live;
    }

    /// Forgets "responding" marks of the shown thread's requests the server no longer holds
    /// open. Another thread's marks stay until their answer lands or fails: switching threads
    /// says nothing about them.
    fn settle_requests(&mut self) {
        if self.responding.is_empty() {
            return;
        }
        let Some(conversation) = &self.vm.conversation else {
            return;
        };
        let thread_id = conversation.thread_id.as_str();
        if !self
            .store
            .read(|state| state.projection(thread_id).is_some())
        {
            return;
        }
        let open: HashSet<&str> = conversation
            .entries
            .iter()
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
        self.responding.retain(|request, thread| {
            thread.as_str() != thread_id || open.contains(request.as_str())
        });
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

    pub(crate) fn send(&self, command: UiCommand) {
        if let Some(link) = &self.link {
            let _ = link.commands.send(command);
        }
    }

    /// Opens a thread; the one it replaces is a step back.
    pub fn select_thread(&mut self, thread_id: &str) {
        self.remember_selection(thread_id);
        self.open_thread(thread_id);
    }

    /// Pushes the open thread onto the back stack before `next` replaces it.
    fn remember_selection(&mut self, next: &str) {
        if let Some(current) = self.ui.selected_thread.clone()
            && current != next
        {
            self.back_stack.push(current);
            self.forward_stack.clear();
        }
    }

    /// Opens the thread the back (or forward) stack holds, skipping any gone since; the open
    /// thread goes on the other stack.
    pub fn navigate_history(&mut self, back: bool) {
        let (from, to) = if back {
            (&mut self.back_stack, &mut self.forward_stack)
        } else {
            (&mut self.forward_stack, &mut self.back_stack)
        };
        let store = &self.store;
        let current = self.ui.selected_thread.as_deref();
        let Some(next) = std::iter::from_fn(|| from.pop()).find(|thread_id| {
            Some(thread_id.as_str()) != current
                && store.read(|state| state.thread_or_archived(thread_id).is_some())
        }) else {
            return;
        };
        if let Some(current) = self.ui.selected_thread.clone() {
            to.push(current);
        }
        self.open_thread(&next);
    }

    /// Whether `navigation.back` (or `navigation.forward`) has somewhere to go.
    #[must_use]
    pub fn can_navigate(&self, back: bool) -> bool {
        let stack = if back {
            &self.back_stack
        } else {
            &self.forward_stack
        };
        !stack.is_empty()
    }

    /// Puts the composer's content away under the open thread and takes out `next`'s
    /// (`draftsByThreadKey`), so each thread keeps its own unsent text, images and replies.
    fn switch_composer_draft(&mut self, next: Option<&str>) {
        let current = self.ui.selected_thread.clone().unwrap_or_default();
        let next = next.unwrap_or_default();
        if current == next {
            return;
        }
        let focused = self.draft.focused;
        let held = ComposerDraft {
            draft: std::mem::take(&mut self.draft),
            images: std::mem::take(&mut self.attachments.images),
            responses: std::mem::take(&mut self.responses),
        };
        if held.is_empty() {
            self.composer_drafts.remove(&current);
        } else {
            self.composer_drafts.insert(current, held);
        }
        let restored = self.composer_drafts.remove(next).unwrap_or_default();
        self.draft = restored.draft;
        self.draft.focused = focused;
        self.attachments.images = restored.images;
        self.responses = restored.responses;
        self.composer_mentions.close_for_switch();
    }

    /// Puts the right split pane away under the open thread and takes out `next`'s
    /// (`byThreadKey`), so each thread keeps its own tabs, shown surface and their state.
    fn switch_right_panel(&mut self, next: Option<&str>) {
        let current = self.ui.selected_thread.clone().unwrap_or_default();
        let next = next.unwrap_or_default();
        if current == next {
            return;
        }
        let held = std::mem::take(&mut self.right_panel);
        if held.is_pristine() {
            self.right_panels.remove(&current);
        } else {
            self.right_panels.insert(current, held);
        }
        self.right_panel = self.right_panels.remove(next).unwrap_or_default();
        self.ui.right_panel_open = self.right_panel.open;
    }

    fn open_thread(&mut self, thread_id: &str) {
        let switched = self.ui.selected_thread.as_deref() != Some(thread_id);
        self.switch_composer_draft(Some(thread_id));
        self.switch_right_panel(Some(thread_id));
        self.ui.selected_thread = Some(thread_id.to_owned());
        self.ui.inspector_open = !self.details_closed.contains(thread_id);
        self.details_menu = None;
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
        if switched
            && self.right_panel.open
            && let Some(surface) = self.right_panel.active
            && surface != Surface::Terminal
        {
            self.mount_surface(surface);
            self.refresh();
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

    /// Whether the details card fits inline on the canvas as it was last laid out.
    #[must_use]
    pub fn details_inline(&self) -> bool {
        crate::view::inspector::card_placement(self.canvas.get()).is_some()
    }

    /// Whether the details card shows: inline where it fits, else as the popover.
    #[must_use]
    pub fn details_open(&self) -> bool {
        if self.details_inline() {
            self.ui.inspector_open
        } else {
            self.ui.inspector_popover
        }
    }

    /// Opens or closes the thread details card (`threadPanel.toggle`) in the presentation the
    /// canvas has room for; it only opens on a thread.
    pub fn toggle_inspector(&mut self) {
        if !self.details_open() && self.vm.conversation.is_none() {
            return;
        }
        if self.details_inline() {
            self.ui.inspector_open = !self.ui.inspector_open;
            if let Some(thread_id) = self.ui.selected_thread.clone() {
                if self.ui.inspector_open {
                    self.details_closed.remove(&thread_id);
                } else {
                    self.details_closed.insert(thread_id);
                }
            }
        } else {
            self.ui.inspector_popover = !self.ui.inspector_popover;
        }
        self.details_menu = None;
        self.refresh();
        if self.details_open()
            && let Some(cwd) = self.details_cwd()
        {
            self.send(UiCommand::RefreshVcs { cwd });
        }
    }

    /// Closes the details popover (Escape, or a press outside it).
    pub fn close_details_popover(&mut self) {
        self.ui.inspector_popover = false;
        self.details_menu = None;
        self.refresh();
    }

    fn details_cwd(&self) -> Option<String> {
        self.vm
            .conversation
            .as_ref()
            .and_then(|conversation| conversation.cwd.clone())
    }

    /// Opens `menu` in the details card (again: closes it); the branch menu reads the branches.
    pub fn toggle_details_menu(&mut self, menu: DetailsMenu) {
        if self.details_menu == Some(menu) {
            self.details_menu = None;
            return;
        }
        self.details_menu = Some(menu);
        if menu == DetailsMenu::Branch
            && let Some(cwd) = self.details_cwd()
        {
            self.send(UiCommand::LoadGit { cwd });
        }
    }

    /// Closes the details card's menu.
    pub fn close_details_menu(&mut self) {
        self.details_menu = None;
    }

    /// `usePreferredEditor`: the editor this device last chose while the server can still open
    /// it, else the first it can.
    #[must_use]
    pub fn preferred_editor(&self) -> Option<t3_client_runtime::editors::EditorId> {
        let saved = self
            .settings_ui
            .device
            .get(LAST_EDITOR, &serde_json::Value::Null);
        t3_client_runtime::editors::preferred(&self.available_editors(), saved.as_str())
    }

    /// The editors the server can open a checkout in (`availableEditors`).
    #[must_use]
    pub fn available_editors(&self) -> Vec<t3_client_runtime::editors::EditorId> {
        // The card's model holds them while it shows; a file link can open with it closed.
        self.vm.inspector.as_ref().map_or_else(
            || {
                self.store.read(|state| {
                    state
                        .config()
                        .map(|config| config.available_editors.clone())
                        .unwrap_or_default()
                })
            },
            |inspector| inspector.editors.clone(),
        )
    }

    /// `MarkdownThreadLink`'s press: opens a thread of this environment; one on a linked
    /// environment opens read-only in its pane, read through this one (`resolveLinkedThreadOpen`:
    /// this client has no connection of its own there); otherwise says why it cannot.
    pub fn open_thread_link(&mut self, link: &crate::view::links::ThreadLink) {
        let (here, known, via, linking) = self.store.read(|state| {
            let config = state.config();
            let environment = config.map(|config| config.environment.environment_id.to_string());
            let here = match (&link.environment_id, &environment) {
                (Some(linked), Some(environment)) => linked == environment,
                _ => true,
            };
            (
                here,
                here && state.thread_or_archived(&link.thread_id).is_some(),
                environment,
                config
                    .is_some_and(|config| config.environment.capabilities.peer_links == Some(true)),
            )
        });
        if known {
            self.select_thread(&link.thread_id);
            return;
        }
        if let (false, true, Some(via), Some(environment_id)) =
            (here, linking, via, link.environment_id.clone())
        {
            let (label, title) = self.linked_names(&environment_id, &link.thread_id);
            self.open_linked_thread(t3_client_runtime::linked_thread::LinkedThreadTarget {
                via_environment_id: via,
                environment_id,
                thread_id: link.thread_id.clone(),
                label,
                title,
            });
            return;
        }
        let text = if here {
            "Thread no longer available"
        } else {
            "Thread on another machine"
        };
        self.store.update(|state| {
            state.push_notice(t3_client_runtime::store::NoticeTone::Info, text);
        });
    }

    /// What to call a linked environment and its thread until the first snapshot names them:
    /// the subagent card or lineage row that pointed there, else the environment's id.
    fn linked_names(&self, environment_id: &str, thread_id: &str) -> (String, Option<String>) {
        let card = self.vm.conversation.as_ref().and_then(|conversation| {
            conversation.entries.iter().find_map(|entry| match entry {
                TimelineEntry::Subagent(card) => card
                    .remote
                    .as_ref()
                    .filter(|remote| {
                        remote.thread_id == thread_id && remote.environment_id == environment_id
                    })
                    .map(|remote| (remote.label.clone(), Some(card.title.clone()))),
                _ => None,
            })
        });
        let agent = || {
            self.vm.inspector.as_ref().and_then(|inspector| {
                inspector
                    .agents
                    .iter()
                    .find(|agent| agent.thread_id == thread_id)
                    .map(|agent| {
                        (
                            agent
                                .environment_label
                                .clone()
                                .unwrap_or_else(|| environment_id.to_owned()),
                            Some(agent.title.clone()),
                        )
                    })
            })
        };
        card.or_else(agent)
            .unwrap_or_else(|| (environment_id.to_owned(), None))
    }

    /// Opens `target` read-only in the linked thread pane and starts its session; the pane it
    /// replaces lets its own session go.
    pub fn open_linked_thread(
        &mut self,
        target: t3_client_runtime::linked_thread::LinkedThreadTarget,
    ) {
        let via = self
            .store
            .read(|state| {
                state
                    .config()
                    .map(|config| config.environment.label.as_str().to_owned())
            })
            .unwrap_or_else(|| "this environment".to_owned());
        let (pane, session) = crate::view::linked_thread_pane::LinkedThreadPane::open(
            target,
            via,
            crate::view::workspace::utility_wake(self),
        );
        self.close_overlay();
        self.tooltip = None;
        self.linked_thread = Some(pane);
        self.send(UiCommand::OpenLinkedThread(session));
    }

    /// Closes the linked thread pane; its session ends with it, and so does a tooltip over one
    /// of its controls.
    pub fn close_linked_thread(&mut self) {
        self.linked_thread = None;
        if self
            .tooltip
            .as_ref()
            .is_some_and(|tip| tip.target.starts_with("linked-thread/"))
        {
            self.tooltip = None;
        }
    }

    /// Takes what the linked thread's session landed; whether the pane changed. A pairing the
    /// linked environment minted fills the Environments form, where the user pairs with it.
    fn take_linked_thread(&mut self) -> bool {
        let Some(pane) = self.linked_thread.as_mut() else {
            return false;
        };
        let (changed, ready) = pane.take_updates();
        if let Some(pairing) = ready {
            let label = pane.target.label.clone();
            self.environments.pairing.server_url =
                TextEdit::new(pairing.urls.first().map_or("", String::as_str));
            self.environments.pairing.token =
                TextEdit::new(pairing.credential.as_deref().unwrap_or_default());
            self.close_linked_thread();
            self.open_panel(Panel::Environments);
            self.store.update(|state| {
                state.push_notice(
                    t3_client_runtime::store::NoticeTone::Info,
                    format!("{label} is ready to pair. Connect to it here to send messages."),
                );
            });
        }
        changed
    }

    /// `Enter code`: the linked environment minted no pairing, so the user pairs by hand.
    pub fn pair_linked_environment_by_hand(&mut self) {
        self.close_linked_thread();
        self.open_panel(Panel::Environments);
        env_dispatch(self, EnvironmentAction::FocusPairing);
    }

    /// `MarkdownFileLink`'s press: opens `target` (a path with its `:line` position) in the
    /// editor Open in uses at that line, or copies it when the server can open none.
    pub fn open_file_link(&mut self, target: &str, tx: &mut Tx) {
        let position = crate::view::links::split_file_position(target);
        if let Some(editor) = self.preferred_editor() {
            self.send(UiCommand::OpenInEditor {
                cwd: position.path.trim_end_matches('/').to_owned(),
                editor: t3_client_runtime::editors::wire_id(editor).to_owned(),
                position: position.line.map(|line| (line, position.column)),
            });
            return;
        }
        let path = position.path;
        tx.copy(path.clone());
        self.store.update(|state| {
            state.push_notice(t3_client_runtime::store::NoticeTone::Info, "Path copied");
        });
    }

    fn remember_editor(&mut self, editor: t3_client_runtime::editors::EditorId) {
        let id = t3_client_runtime::editors::wire_id(editor);
        self.set_setting(
            LAST_EDITOR,
            crate::view::settings::state::Scope::Device,
            serde_json::Value::String(id.to_owned()),
            &serde_json::Value::Null,
        );
    }

    /// Opens the thread's checkout in `editor`, or the preferred one, and remembers it.
    pub fn open_in_editor(&mut self, editor: Option<t3_client_runtime::editors::EditorId>) {
        let Some(editor) = editor.or_else(|| self.preferred_editor()) else {
            return;
        };
        let Some(cwd) = self.details_cwd() else {
            return;
        };
        self.details_menu = None;
        self.send(UiCommand::OpenInEditor {
            cwd,
            editor: t3_client_runtime::editors::wire_id(editor).to_owned(),
            position: None,
        });
        self.remember_editor(editor);
    }

    /// Makes `editor` the one Open in opens (the panel picker only chooses it).
    pub fn choose_editor(&mut self, editor: t3_client_runtime::editors::EditorId) {
        self.details_menu = None;
        self.remember_editor(editor);
    }

    /// Runs a project script in the thread's terminal drawer, opening it first.
    pub fn run_project_script(&mut self, command: &str) {
        self.details_menu = None;
        let Some(thread_id) = self
            .vm
            .conversation
            .as_ref()
            .map(|conversation| conversation.thread_id.clone())
        else {
            return;
        };
        if !self.ui.terminal_open {
            self.toggle_terminal();
        }
        self.send(UiCommand::WriteTerminal {
            thread_id,
            data: format!("{command}\r"),
        });
    }

    /// Checks out `branch` in the thread's checkout.
    pub fn checkout_branch(&mut self, branch: &str) {
        self.details_menu = None;
        if let Some(cwd) = self.details_cwd() {
            self.send(UiCommand::Git {
                cwd,
                op: GitOp::Checkout(branch.to_owned()),
            });
        }
    }

    /// `Commit, push & PR`'s primary half: a pull runs here; committing, pushing and opening a
    /// change request happen in the Git panel.
    pub fn run_git_quick_action(&mut self) {
        self.details_menu = None;
        let pull = self.vm.inspector.as_ref().is_some_and(|model| {
            model.quick_action.kind == t3_client_runtime::view_model::details::GitActionKind::Pull
        });
        match self.details_cwd() {
            Some(cwd) if pull => self.send(UiCommand::Git {
                cwd,
                op: GitOp::Pull,
            }),
            _ => self.open_panel(Panel::Git),
        }
    }

    /// The `Changes` row: the Git panel with the checkout's changed files.
    pub fn open_changes(&mut self) {
        self.details_menu = None;
        if self.vm.conversation.is_some() {
            self.open_surface(Surface::Diff);
        } else {
            self.open_panel(Panel::Git);
        }
    }

    /// Shows or hides the right split pane (`rightPanel.toggle`); it only opens on a thread.
    pub fn toggle_right_panel(&mut self) {
        if !self.right_panel.open && self.vm.conversation.is_none() {
            return;
        }
        self.right_panel.open = !self.right_panel.open;
        if self.right_panel.open {
            if let Some(surface) = self.right_panel.active {
                self.mount_surface(surface);
            }
        } else {
            self.right_panel.maximized = false;
            if self.right_panel.active == Some(Surface::Terminal) && self.ui.terminal_open {
                self.toggle_terminal();
            }
        }
        self.ui.right_panel_open = self.right_panel.open;
        self.refresh();
    }

    /// Opens `surface` in the right split pane, as a new tab unless one shows it already.
    pub fn open_surface(&mut self, surface: Surface) {
        if self.vm.conversation.is_none() {
            return;
        }
        self.details_menu = None;
        self.right_panel.open = true;
        self.ui.right_panel_open = true;
        if !self.right_panel.tabs.contains(&surface) {
            self.right_panel.tabs.push(surface);
        }
        self.right_panel.active = Some(surface);
        self.mount_surface(surface);
        self.refresh();
    }

    /// What a surface needs once it shows: the checkout's git, or the thread's shell.
    fn mount_surface(&mut self, surface: Surface) {
        match surface {
            Surface::Diff => {
                self.git_cwd = self.checkout();
                self.git.error = None;
                self.load_panel(Panel::Git);
            }
            Surface::Terminal if !self.ui.terminal_open => self.toggle_terminal(),
            Surface::Files => crate::view::files_surface::mount(self),
            Surface::SideChat => self.start_side_chat(),
            _ => {}
        }
    }

    /// Opens the thread's side chat: a fork of it (`forkSideChat`) unless it has one already,
    /// carrying the model its composer has now.
    fn start_side_chat(&mut self) {
        let gone = self.right_panel.side_chat.as_ref().is_some_and(|side| {
            self.store.read(|state| {
                state
                    .thread_or_archived(&side.thread_id)
                    .is_some_and(|thread| thread.deleted_at.is_some())
            }) || self
                .vm
                .side_chat
                .as_ref()
                .is_some_and(|model| model.thread_id == side.thread_id && model.deleted)
        });
        if gone {
            self.right_panel.side_chat = None;
        }
        if self.right_panel.side_chat.is_some()
            || crate::view::side_chat::unavailable_reason(self).is_some()
        {
            return;
        }
        let Some(source_thread_id) = self
            .vm
            .conversation
            .as_ref()
            .map(|conversation| conversation.thread_id.clone())
        else {
            return;
        };
        let Ok(target_thread_id) = commands::new_id("thread") else {
            return;
        };
        self.right_panel.side_chat_error = None;
        self.right_panel.side_chat = Some(crate::view::side_chat::SideChat {
            thread_id: target_thread_id.clone(),
            draft: TextEdit::default(),
            model: self.vm.composer.model.clone(),
        });
        self.send(UiCommand::ForkSideChat {
            source_thread_id,
            target_thread_id,
        });
    }

    /// Drops a side chat whose fork the server refused, saying why in its pane.
    fn settle_side_chat(&mut self) {
        let failed = self.store.update(ClientStore::take_failed_side_chats);
        for thread_id in failed {
            for panel in
                std::iter::once(&mut self.right_panel).chain(self.right_panels.values_mut())
            {
                if panel
                    .side_chat
                    .as_ref()
                    .is_some_and(|side| side.thread_id == thread_id)
                {
                    panel.side_chat = None;
                    panel.side_chat_error = Some("Could not start a side chat.".to_owned());
                }
            }
        }
    }

    /// Whether the side chat's composer holds a message to send.
    #[must_use]
    pub fn can_send_side_chat(&self) -> bool {
        self.vm.connection == t3_client_runtime::store::ConnectionStatus::Live
            && self
                .vm
                .side_chat
                .as_ref()
                .is_some_and(|model| model.conversation.is_some() && !model.deleted)
            && self
                .right_panel
                .side_chat
                .as_ref()
                .is_some_and(|side| !side.draft.text.trim().is_empty())
    }

    /// Sends the side chat's draft on the side chat; the open thread's draft stays as it is.
    pub fn submit_side_chat(&mut self) {
        if !self.can_send_side_chat() {
            return;
        }
        let Some(model) = self.vm.side_chat.as_ref() else {
            return;
        };
        let follow_up = &crate::view::settings::sections::CHAT[0];
        let default = if follow_up.value(self).as_str() == Some("queue") {
            DispatchMode::Queue
        } else {
            DispatchMode::Steer
        };
        let mode = DispatchMode::resolve(model.running, default, false, model.can_steer);
        let Some(side) = self.right_panel.side_chat.as_mut() else {
            return;
        };
        let text = side.draft.text.trim().to_owned();
        side.draft.clear();
        let command = UiCommand::Send {
            thread_id: side.thread_id.clone(),
            text,
            model: side.model.take(),
            images: Vec::new(),
            responses: Vec::new(),
            mode,
        };
        self.send(command);
        self.refresh();
    }

    /// Deletes the side chat (`thread.delete`), asking first as the thread menu would; its tab
    /// closes once the server drops it.
    pub fn delete_side_chat(&mut self) {
        let Some(model) = self.vm.side_chat.as_ref() else {
            return;
        };
        let (thread_id, title) = (model.thread_id.clone(), model.title.clone());
        self.request_thread_action(
            &thread_id,
            &title,
            crate::view::sidebar::ThreadAction::Delete,
        );
    }

    /// Closes `surface`'s tab; the tab before it shows next, else the launcher.
    pub fn close_surface(&mut self, surface: Surface) {
        let Some(at) = self.right_panel.tabs.iter().position(|tab| *tab == surface) else {
            return;
        };
        self.right_panel.tabs.remove(at);
        if self.right_panel.active == Some(surface) {
            self.right_panel.active = self
                .right_panel
                .tabs
                .get(at.saturating_sub(1))
                .or_else(|| self.right_panel.tabs.first())
                .copied();
        }
        if surface == Surface::Terminal && self.ui.terminal_open {
            self.toggle_terminal();
        }
        if let Some(next) = self.right_panel.active {
            self.mount_surface(next);
        }
        self.refresh();
    }

    /// Shows a surface's tab.
    pub fn activate_surface(&mut self, surface: Surface) {
        self.right_panel.active = Some(surface);
        self.mount_surface(surface);
        self.refresh();
    }

    /// The tab bar's `+`: the launcher, to open another surface.
    pub fn show_surface_launcher(&mut self) {
        self.right_panel.active = None;
    }

    /// Fills the workspace with the pane, or gives the chat its room back.
    pub fn toggle_right_panel_maximized(&mut self) {
        self.right_panel.maximized = !self.right_panel.maximized;
    }

    /// `+ Add project script`: the `Add Action` dialog for the open thread's project.
    pub fn add_project_script(&mut self) {
        self.details_menu = None;
        crate::view::project_script::open(self, None);
    }

    /// `Initialize Git` in a folder that is no repository.
    pub fn init_details_repo(&mut self) {
        if let Some(cwd) = self.details_cwd() {
            self.send(UiCommand::Git {
                cwd,
                op: GitOp::Init,
            });
        }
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

    /// Settles a thread, or (`settled: false`) brings a settled one back to the inbox.
    pub fn set_settled(&mut self, thread_id: &str, settled: bool) {
        let thread_id = thread_id.to_owned();
        self.send(UiCommand::SetSettled { thread_id, settled });
    }

    /// Stops the open thread's run; the draft stays for the next send. Stop then waits on its
    /// run, disabled, so a second press cannot stack another interrupt.
    pub fn interrupt(&mut self) {
        let Some(thread_id) = self.ui.selected_thread.clone() else {
            return;
        };
        if self.stop_phase() == StopPhase::Pending {
            return;
        }
        let run_id = self.store.read(|state| {
            state
                .thread(&thread_id)
                .and_then(|thread| thread.active_run_id.as_ref().map(ToString::to_string))
        });
        if let Some(run_id) = run_id {
            self.stop_request = Some(StopRequest {
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
                at_ms: now_ms().max(self.now_ms),
            });
            self.send(UiCommand::Interrupt { thread_id, run_id });
        }
    }

    /// Stops the open thread's background work (`handleStopBackgroundWork`): it interrupts the
    /// thread's run, the active one, else the latest that left the work running. Once pressed,
    /// it waits on the work it stopped (see [`App::background_stopping`]).
    pub fn stop_background_work(&mut self) {
        if self.background_stopping() {
            return;
        }
        let Some(conversation) = self.vm.conversation.as_ref() else {
            return;
        };
        let (thread_id, task_ids) = match &conversation.background_work {
            Some(work) if !conversation.run_live => {
                (conversation.thread_id.clone(), work.task_ids())
            }
            _ => return,
        };
        let run_id = self.store.read(|state| {
            state.thread(&thread_id).and_then(|thread| {
                thread
                    .active_run_id
                    .as_ref()
                    .or(thread.latest_run_id.as_ref())
                    .map(ToString::to_string)
            })
        });
        let Some(run_id) = run_id else {
            return;
        };
        self.background_stop = Some(BackgroundStop {
            thread_id: thread_id.clone(),
            task_ids,
            at_ms: now_ms().max(self.now_ms),
        });
        self.send(UiCommand::Interrupt { thread_id, run_id });
    }

    /// `isBackgroundWorkStopPending`: the open thread's background Stop still waits on the work
    /// it stopped, for at most [`BACKGROUND_WORK_STOP_RETRY_AFTER_MS`].
    #[must_use]
    pub fn background_stopping(&self) -> bool {
        let (Some(stop), Some(conversation)) = (&self.background_stop, &self.vm.conversation)
        else {
            return false;
        };
        stop.thread_id == conversation.thread_id
            && self.now_ms < stop.at_ms + BACKGROUND_WORK_STOP_RETRY_AFTER_MS
            && conversation.background_work.as_ref().is_some_and(|work| {
                work.tasks
                    .iter()
                    .any(|task| stop.task_ids.contains(&task.task_id))
            })
    }

    /// Where the open thread's Stop stands: pending while the run it stopped still goes, for at
    /// most [`STOP_PENDING_MAX_MS`].
    #[must_use]
    pub fn stop_phase(&self) -> StopPhase {
        let composer = &self.vm.composer;
        match &self.stop_request {
            Some(stop)
                if composer.running
                    && self.ui.selected_thread.as_deref() == Some(stop.thread_id.as_str())
                    && composer.run_id.as_deref() == Some(stop.run_id.as_str()) =>
            {
                if self.now_ms - stop.at_ms < STOP_PENDING_MAX_MS {
                    StopPhase::Pending
                } else {
                    StopPhase::TimedOut
                }
            }
            _ => StopPhase::Idle,
        }
    }

    /// Whether the composer holds a message to send: text, images or both.
    #[must_use]
    pub fn can_send(&self) -> bool {
        self.has_sendable_content() && self.vm.composer.enabled
    }

    /// `hasSendableContent`: typed text or an attached image.
    #[must_use]
    pub fn has_sendable_content(&self) -> bool {
        !self.draft.text.trim().is_empty() || !self.attachments.is_empty()
    }

    /// How a send meets the open thread's run (`resolveComposerDispatchMode`); `alternate` is the
    /// `⌘`/`Ctrl` held with it, which does the other of Settings → Follow-up behavior.
    #[must_use]
    pub fn dispatch_mode(&self, alternate: bool) -> DispatchMode {
        let follow_up = &crate::view::settings::sections::CHAT[0];
        let default = if follow_up.value(self).as_str() == Some("queue") {
            DispatchMode::Queue
        } else {
            DispatchMode::Steer
        };
        let composer = &self.vm.composer;
        DispatchMode::resolve(composer.running, default, alternate, composer.can_steer)
    }

    /// Sends the draft and its images on the open thread, with the model the user picked for it.
    pub fn submit(&mut self) {
        self.submit_as(false);
    }

    /// [`App::submit`]; while a run goes, `alternate` queues a message that would steer, and
    /// steers one that would queue. A press just after a Stop landed is ignored.
    pub fn submit_as(&mut self, alternate: bool) {
        let Some(thread_id) = self.ui.selected_thread.clone() else {
            return;
        };
        if !self.can_send()
            || self
                .stop_landed_at
                .is_some_and(|landed| now_ms() - landed < STOP_LANDED_CLICK_GUARD_MS)
        {
            return;
        }
        let mode = self.dispatch_mode(alternate);
        let text = self.composer_prompt().trim().to_owned();
        let model = self.model_choices.remove(&thread_id);
        let images = self.attachments.take();
        let named: HashSet<&str> = self.draft.pills().map(|(_, id)| id).collect();
        let responses = self
            .responses
            .iter()
            .filter(|reply| named.contains(reply.context_id.as_str()))
            .map(|reply| reply.record.clone())
            .collect();
        self.send(UiCommand::Send {
            thread_id,
            text,
            model,
            images,
            responses,
            mode,
        });
        self.responses.clear();
        self.draft.clear();
        self.refresh();
    }

    /// Ends a Stop whose run is over, starting the click guard; a new run forgets it.
    fn settle_stop(&mut self) {
        let Some(stop) = &self.stop_request else {
            return;
        };
        let still_going = self.store.read(|state| {
            state.thread(&stop.thread_id).is_some_and(|thread| {
                thread
                    .active_run_id
                    .as_ref()
                    .is_some_and(|run| run.to_string() == stop.run_id)
            })
        });
        if !still_going {
            self.stop_request = None;
            self.stop_landed_at = Some(now_ms());
        }
    }

    /// Takes back the messages the server never took. The open thread's goes into the composer
    /// at once (`restoreComposerDraft`): after anything typed since, its images after the ones
    /// attached, and the model picked for it unless another was picked since. Another thread's
    /// waits until that thread is open.
    fn restore_failed_sends(&mut self) {
        for failed in self.store.update(ClientStore::take_failed_sends) {
            match self.failed_sends.get_mut(&failed.thread_id) {
                Some(held) => {
                    held.text = merge_draft_text(&held.text, &failed.text);
                    held.images.extend(failed.images);
                    held.model = held.model.take().or(failed.model);
                }
                None => {
                    self.failed_sends.insert(failed.thread_id.clone(), failed);
                }
            }
        }
        let Some(thread_id) = self.ui.selected_thread.as_deref() else {
            return;
        };
        let Some(failed) = self.failed_sends.remove(thread_id) else {
            return;
        };
        for image in failed.images {
            self.attachments.add(image);
        }
        if self.draft.text.trim().is_empty() {
            let mut draft = TextEdit::new("");
            draft.focused = self.draft.focused;
            self.draft = draft;
        } else if !failed.text.is_empty() {
            self.draft.set_caret(self.draft.text.len());
            self.draft.insert("\n\n");
        }
        self.write_prompt(&failed.text);
        if let Some(model) = failed.model {
            self.model_choices.entry(failed.thread_id).or_insert(model);
        }
    }

    /// Attaches the images a paste into the composer holds, naming them with chips at the caret;
    /// false leaves a text paste to the field.
    pub fn paste_images(&mut self, content: &rune::ClipboardContent) -> bool {
        let first = self.attachments.images.len();
        let Some(refused) = self.attachments.paste(content) else {
            return false;
        };
        self.chip_attached_from(first);
        self.refuse_attachments(refused);
        true
    }

    /// Attaches the images a background read (a pick or a pasted file) brought, naming them as a
    /// paste does; true when any landed.
    fn take_attachment_arrivals(&mut self) -> bool {
        let first = self.attachments.images.len();
        let Some(refused) = self.attachments.take_arrivals() else {
            return false;
        };
        self.chip_attached_from(first);
        self.refuse_attachments(refused);
        true
    }

    /// Names the images attached from index `first` on with inline chips at the caret, as the
    /// web composer does for images added beside words already typed (`imageAttachmentsGetChips`,
    /// `inlineContextReferenceReplacement`); added to a draft without words they stay
    /// thumbnails alone.
    fn chip_attached_from(&mut self, first: usize) {
        let Some(added) = self.attachments.images.get(first..) else {
            return;
        };
        if added.is_empty() || draft_words(&self.draft).trim().is_empty() {
            return;
        }
        let named: Vec<(String, String)> = added
            .iter()
            .map(|image| (image.attachment.context_id(), image.attachment.name.clone()))
            .collect();
        let references: Vec<ContextReference<'_>> = named
            .iter()
            .map(|(context_id, name)| ContextReference {
                kind: "image",
                context_id,
                label: name,
            })
            .collect();
        let (start, end) = self.draft.range();
        let edit = inline_context_reference_replacement(&self.draft.text, start..end, &references);
        self.draft.set_selection(edit.start, edit.end);
        self.write_prompt(&edit.text);
    }

    /// Writes `prompt` over the draft's selection: each reference to an attached image as its
    /// chip, everything else as typed.
    fn write_prompt(&mut self, prompt: &str) {
        let mut at = 0;
        for reference in collect_composer_context_references(prompt) {
            let Some(image) = self
                .attachments
                .images
                .iter()
                .find(|image| image.attachment.context_id() == reference.context_id)
            else {
                continue;
            };
            let label = crate::attachments::chip_label(&image.attachment);
            if at < reference.start {
                self.draft.insert(&prompt[at..reference.start]);
            }
            self.draft.insert_pill(reference.context_id, &label);
            at = reference.end;
        }
        if at < prompt.len() {
            self.draft.insert(&prompt[at..]);
        }
    }

    /// The draft as the message's text: each image chip written as its reference
    /// (`![name](t3-context://v1/image/<id>)`), as the web serializes its chips.
    #[must_use]
    pub fn composer_prompt(&self) -> String {
        let text = &self.draft.text;
        let mut prompt = String::with_capacity(text.len());
        let mut at = 0;
        for (range, id) in self.draft.pills() {
            prompt.push_str(&text[at..range.start]);
            match self
                .attachments
                .images
                .iter()
                .find(|image| image.attachment.context_id() == id)
            {
                Some(image) => prompt.push_str(&format_composer_context_reference(
                    "image",
                    id,
                    &image.attachment.name,
                )),
                None => match self.responses.iter().find(|reply| reply.context_id == id) {
                    Some(reply) => prompt.push_str(&format_composer_context_reference(
                        "response",
                        id,
                        &reply.label,
                    )),
                    None => prompt.push_str(&text[range.clone()]),
                },
            }
            at = range.end;
        }
        prompt.push_str(&text[at..]);
        prompt
    }

    /// Drops the image keyed `key` and every chip naming it, each with a neighbouring space
    /// (`removeImage`, `removeInlineContextReference`).
    pub fn remove_image(&mut self, key: u64) {
        let Some(image) = self
            .attachments
            .images
            .iter()
            .find(|image| image.key == key)
        else {
            return;
        };
        let context_id = image.attachment.context_id();
        let chips: Vec<std::ops::Range<usize>> = self
            .draft
            .pills()
            .filter(|(_, id)| *id == context_id)
            .map(|(range, _)| range)
            .collect();
        if !chips.is_empty() {
            let (removals, caret) = inline_reference_removals(&self.draft.text, &chips);
            for removal in removals {
                self.draft.set_selection(removal.start, removal.end);
                self.draft.insert("");
            }
            self.draft.set_caret(caret);
        }
        self.attachments.remove(key);
    }

    /// Shows why images could not be attached.
    pub(crate) fn refuse_attachments(&self, reasons: Vec<String>) {
        if reasons.is_empty() {
            return;
        }
        self.store.update(|state| {
            for reason in reasons {
                state.push_notice(t3_client_runtime::store::NoticeTone::Error, reason);
            }
        });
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

    /// `chat.new`: New thread's project picker ([`Overlay::NewThread`]).
    pub fn new_thread(&mut self) {
        self.open_overlay(Overlay::NewThread);
    }

    /// `chat.newLocal`: starts a thread in the active project at once.
    pub fn new_thread_here(&mut self) {
        if let Some(project_id) = self.active_project() {
            self.new_thread_in(&project_id);
        }
    }

    /// `chat.newWithoutProject` (No project): a thread in the server's scratch project, adding
    /// that project at the server's scratch root first when it has none yet.
    pub fn new_thread_without_project(&mut self) {
        let (root, existing) = self.store.read(|state| {
            let root = state
                .config()
                .and_then(|config| config.scratch_workspace_root.as_ref())
                .map(ToString::to_string);
            let existing = root.as_deref().and_then(|root| {
                state
                    .projects()
                    .iter()
                    .find(|project| project.workspace_root.as_str() == root)
                    .map(|project| project.id.to_string())
            });
            (root, existing)
        });
        if let Some(project_id) = existing {
            self.new_thread_in(&project_id);
            return;
        }
        let Some(root) = root else {
            self.store.update(|state| {
                state.push_notice(
                    t3_client_runtime::store::NoticeTone::Info,
                    "This server has no place for threads without a project.",
                );
            });
            return;
        };
        let Ok(project_id) = commands::new_id("project") else {
            return;
        };
        self.close_overlay();
        self.new_thread.pending_scratch = Some(project_id.clone());
        self.send(UiCommand::AddProject {
            project_id,
            title: crate::view::overlays::NO_PROJECT.to_owned(),
            workspace_root: root,
        });
    }

    /// Pins or unpins a project, as New thread's picker toggles it.
    pub fn set_project_pinned(&mut self, project_id: &str, pinned: bool) {
        self.send(UiCommand::SetProjectPinned {
            project_id: project_id.to_owned(),
            pinned,
        });
    }

    /// Puts a thread's stored draft away (`Discard draft`).
    pub fn discard_draft(&mut self, thread_id: &str) {
        if self.composer_drafts.remove(thread_id).is_some() {
            self.tooltip = None;
            self.refresh();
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
                    Some(ModelSelection::new(
                        provider.instance_id.clone(),
                        first.slug.clone(),
                    ))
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
        self.remember_selection(&thread_id);
        self.switch_composer_draft(Some(&thread_id));
        self.switch_right_panel(Some(&thread_id));
        let previous = self.ui.selected_thread.replace(thread_id.clone());
        self.creating.insert(thread_id, previous);
        self.details_menu = None;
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
        self.tooltip = None;
        match overlay {
            Overlay::Palette => {
                self.palette_query.clear();
                self.palette_index = 0;
                self.palette_submenu = None;
                self.refresh_palette();
            }
            Overlay::Settings => {
                self.settings_ui.reset();
                self.settings_draft = None;
                self.settings_errors.clear();
                self.store.update(|state| {
                    state.set_settings_save(t3_client_runtime::store::SettingsSave::Idle);
                });
                self.sync_settings_draft();
                self.send(UiCommand::LoadSettings);
                self.reload_custom_themes();
            }
            // The path survives a refused submit, to fix and retry.
            Overlay::AddProject => self.project_error = None,
            Overlay::ModelPicker => self.model_picker_opened(),
            Overlay::RuntimeMode => self.model_picker.preview_mode = None,
            Overlay::Usage => crate::view::usage_modal::load(self, false),
            Overlay::NewThread => {
                self.new_thread.query.clear();
                self.new_thread.index = 0;
            }
            Overlay::BackgroundWork | Overlay::ProjectScript | Overlay::None => {}
        }
    }

    /// Closes the open overlay.
    pub fn close_overlay(&mut self) {
        if self.overlay == Overlay::ProjectScript {
            self.script_form = None;
        }
        self.overlay = Overlay::None;
    }

    /// Recomputes the palette's rows for its query.
    pub fn refresh_palette(&mut self) {
        let themes: Vec<PaletteTheme> = crate::theme::ThemePreset::ALL
            .into_iter()
            .map(|preset| PaletteTheme {
                id: preset.id().to_owned(),
                label: preset.label().to_owned(),
                detail: String::new(),
            })
            .chain(self.themes().map(|theme| PaletteTheme {
                id: theme.id.clone(),
                label: theme.label.clone(),
                detail: match (theme.light.is_some(), theme.dark.is_some()) {
                    (true, false) => "For light mode".to_owned(),
                    (false, true) => "For dark mode".to_owned(),
                    _ => String::new(),
                },
            }))
            .collect();
        let theme_id = crate::theme::ThemePreset::from_id(&self.theme_id)
            .filter(|_| self.themes().all(|theme| theme.id != self.theme_id))
            .map_or(self.theme_id.as_str(), |preset| preset.id());
        // `useAvailableSettingsSearchItems`: a page the navigation hides is no result either.
        let shown = |section: crate::view::settings::SettingsSection| {
            crate::view::settings::shown(self, section)
        };
        let sections: Vec<(&'static str, &'static str)> =
            crate::view::settings::SettingsSection::ALL
                .into_iter()
                .filter(|section| shown(*section))
                .map(|section| (section.slug(), section.label()))
                .collect();
        let settings: Vec<PaletteSetting> = palette_settings()
            .iter()
            .filter(|setting| {
                crate::view::settings::SettingsSection::from_slug(setting.section).is_none_or(shown)
            })
            .copied()
            .collect();
        let context = PaletteContext {
            has_thread: self.vm.conversation.is_some(),
            can_reconnect: self.vm.connection.can_reconnect(),
            now_ms: self.now_ms,
            selected_thread: self.ui.selected_thread.as_deref(),
            submenu: self.palette_submenu,
            theme_id,
            appearance: match self.theme {
                ThemeChoice::System => PaletteAppearance::System,
                ThemeChoice::Light => PaletteAppearance::Light,
                ThemeChoice::Dark => PaletteAppearance::Dark,
            },
            themes: &themes,
            settings_sections: &sections,
            settings: &settings,
        };
        let query = self.palette_query.text.clone();
        let items = self
            .store
            .read(|state| palette_items(state, context, &query));
        self.palette_items = items;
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

    /// The highlighted row's key, to scroll it into view.
    #[must_use]
    pub fn palette_highlight_key(&self) -> Option<String> {
        self.palette_items
            .get(self.palette_index)
            .map(|item| format!("palette/{}", item.key))
    }

    /// Runs the highlighted palette row.
    pub fn palette_activate(&mut self, tx: &mut Tx) {
        if let Some(item) = self.palette_items.get(self.palette_index).cloned() {
            self.run_palette_action(&item.action, tx);
        }
    }

    /// Steps out of the submenu, back to the root list (`popView`); whether there was one.
    pub fn palette_back(&mut self) -> bool {
        if self.palette_submenu.take().is_none() {
            return false;
        }
        self.palette_query.clear();
        self.palette_index = 0;
        self.refresh_palette();
        true
    }

    /// Runs one palette action; the palette closes first, unless it steps into a submenu.
    pub fn run_palette_action(&mut self, action: &PaletteAction, tx: &mut Tx) {
        if let PaletteAction::OpenSubmenu(menu) = action {
            self.palette_submenu = Some(*menu);
            self.palette_query.clear();
            self.palette_index = 0;
            self.refresh_palette();
            return;
        }
        self.close_overlay();
        match action {
            PaletteAction::OpenThread(thread_id) => self.select_thread(thread_id),
            PaletteAction::NewThread => self.new_thread(),
            PaletteAction::NewThreadIn(project_id) => self.new_thread_in(project_id),
            PaletteAction::AddProject => self.open_overlay(Overlay::AddProject),
            PaletteAction::OpenSubmenu(_) => {}
            PaletteAction::SetTheme(id) => self.set_theme(id),
            PaletteAction::SetAppearance(mode) => self.set_appearance_mode(match mode {
                PaletteAppearance::System => ThemeChoice::System,
                PaletteAppearance::Light => ThemeChoice::Light,
                PaletteAppearance::Dark => ThemeChoice::Dark,
            }),
            PaletteAction::ToggleSidebar => self.toggle_sidebar(),
            PaletteAction::ToggleTerminal => self.toggle_terminal(),
            PaletteAction::ToggleInspector => self.toggle_inspector(),
            PaletteAction::OpenModelPicker => self.open_overlay(Overlay::ModelPicker),
            PaletteAction::SettleThread => self.toggle_selected(SelectedToggle::Settled),
            PaletteAction::PinThread => self.toggle_selected(SelectedToggle::Pinned),
            PaletteAction::PreviousThread => self.step_thread(false),
            PaletteAction::NextThread => self.step_thread(true),
            PaletteAction::Back => self.navigate_history(true),
            PaletteAction::Forward => self.navigate_history(false),
            PaletteAction::OpenSettings => self.open_overlay(Overlay::Settings),
            PaletteAction::OpenSettingsAt { section, setting } => {
                self.open_overlay(Overlay::Settings);
                if let Some(section) = crate::view::settings::SettingsSection::from_slug(section) {
                    self.open_settings_section(section);
                }
                if let Some(id) = setting {
                    crate::view::settings::reveal_setting(self, id, tx);
                }
            }
            PaletteAction::OpenUsage => self.open_overlay(Overlay::Usage),
            PaletteAction::OpenPullRequests => self.open_panel(Panel::PullRequests),
            PaletteAction::OpenIssues => self.open_panel(Panel::Issues),
            PaletteAction::Reconnect => self.reconnect(),
            PaletteAction::OpenGit => self.open_panel(Panel::Git),
            PaletteAction::OpenMcp => self.open_panel(Panel::Mcp),
            PaletteAction::OpenKeybindings => self.open_panel(Panel::Keybindings),
            PaletteAction::OpenEnvironments => self.open_panel(Panel::Environments),
        }
    }

    /// System → Light → Dark → System.
    pub fn cycle_theme(&mut self) {
        self.set_appearance_mode(match self.theme {
            ThemeChoice::System => ThemeChoice::Light,
            ThemeChoice::Light => ThemeChoice::Dark,
            ThemeChoice::Dark => ThemeChoice::System,
        });
    }

    /// Retries the connection now.
    pub fn reconnect(&mut self) {
        self.send(UiCommand::Reconnect);
    }

    /// Clears the notice once its lifetime has passed (`dismissAfterVisibleMs`); whether it
    /// did. [`poll`] calls it and asks to wake when the shown notice is due, never sooner.
    fn expire_notices(&mut self) -> bool {
        let now = now_ms();
        self.store.update(|state| state.expire_notice_if_due(now))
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
        if self.responding.contains_key(request_id) {
            return;
        }
        self.responding
            .insert(request_id.to_owned(), thread_id.clone());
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
        self.send(UiCommand::SaveSettings {
            patch,
            provider_instance: None,
        });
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

    /// The window-wide shortcuts (`packages/shared/src/keybindings.ts`' defaults), heard before
    /// whatever has focus. While the drawer's shell has focus, plain Ctrl+J/K/I are its own
    /// control keys and the `!terminalFocus` chords stay off; Ctrl+Shift (or Cmd) still works.
    pub fn shortcut(&mut self, event: &KeyEvent) -> bool {
        if self.panel == Some(Panel::Keybindings) && self.keys.recording.is_some() {
            return self.record_key(event);
        }
        if self.overlay == Overlay::ProjectScript
            && self.script_form.as_ref().is_some_and(|form| form.capturing)
        {
            return crate::view::project_script::capture(self, event);
        }
        if event.key == Key::Escape {
            // An open thread menu, confirmation or rename takes its own Escape first.
            if self.overlay == Overlay::None && self.panel.is_some() && !self.sidebar_ui.is_active()
            {
                // An open Sort, Filters or state menu goes first, the page after it.
                if !self.close_utility_menu() {
                    self.close_panel();
                }
                return true;
            }
            return false;
        }
        let Some(typed) = command_char(event) else {
            return false;
        };
        // `rightPanel.toggle` (mod+alt+b) and `rightPanel.toggleMaximized` (mod+alt+e).
        if event.mods.alt && self.overlay == Overlay::None {
            match typed {
                'n' if !self.terminal_focused => self.new_thread_without_project(),
                'b' => self.toggle_right_panel(),
                'e' if self.right_panel.open => self.toggle_right_panel_maximized(),
                _ => return false,
            }
            return true;
        }
        let shift = event.mods.shift;
        let shell_keys =
            self.terminal_focused && event.mods.ctrl && !shift && self.terminal_thread().is_some();
        let free = !self.terminal_focused;
        let bare = self.overlay == Overlay::None;
        match (typed, shift) {
            ('k', _) if !shell_keys => self.toggle_overlay(Overlay::Palette),
            (',', _) => self.toggle_overlay(Overlay::Settings),
            ('j', _) if !shell_keys && bare => self.toggle_terminal(),
            ('i', _) if !shell_keys && bare => self.toggle_inspector(),
            ('d', false) | ('b', true) if free && bare => self.toggle_inspector(),
            ('b', false) if !shell_keys => self.toggle_sidebar(),
            ('n', false) | ('o', true) if free && bare => self.new_thread(),
            ('n', true) if bare => self.new_thread_here(),
            ('g', true) => self.toggle_panel(Panel::Git),
            ('u', false) if free => self.toggle_overlay(Overlay::Usage),
            ('m', true) if free && matches!(self.overlay, Overlay::None | Overlay::ModelPicker) => {
                self.toggle_overlay(Overlay::ModelPicker);
            }
            ('s', true) if free => self.toggle_selected(SelectedToggle::Settled),
            ('p', true) if free => self.toggle_selected(SelectedToggle::Pinned),
            ('[' | '{', true) => self.step_thread(false),
            (']' | '}', true) => self.step_thread(true),
            ('[', false) if free => self.navigate_history(true),
            (']', false) if free => self.navigate_history(false),
            ('1'..='9', false) if bare => {
                let index = typed as usize - '1' as usize;
                self.jump_to_thread(index);
            }
            _ => return false,
        }
        true
    }

    /// The threads the sidebar shows, top to bottom (pinned, the inbox, then each shelf's rows:
    /// a folded shelf shows only the open thread).
    pub fn visible_threads(&self) -> impl Iterator<Item = &str> {
        crate::view::sidebar::visible_rows(&self.vm.sidebar).map(|(row, _)| row.thread_id.as_str())
    }

    /// Opens the sidebar's `index`th visible thread (`thread.jump.N`).
    pub fn jump_to_thread(&mut self, index: usize) {
        let thread_id = self.visible_threads().nth(index).map(str::to_owned);
        if let Some(thread_id) = thread_id {
            self.select_thread(&thread_id);
        }
    }

    /// Opens the visible thread after (or before) the open one (`thread.next` / `thread.previous`,
    /// `resolveAdjacentThreadId`): with none open, the first (or last); at either end, nothing.
    pub fn step_thread(&mut self, forward: bool) {
        let threads: Vec<&str> = self.visible_threads().collect();
        let target = match self.ui.selected_thread.as_deref() {
            None if forward => threads.first(),
            None => threads.last(),
            Some(current) => {
                let Some(at) = threads.iter().position(|thread| *thread == current) else {
                    return;
                };
                if forward {
                    threads.get(at + 1)
                } else {
                    at.checked_sub(1).and_then(|before| threads.get(before))
                }
            }
        };
        if let Some(thread_id) = target.map(|thread| (*thread).to_owned()) {
            self.select_thread(&thread_id);
        }
    }

    /// Collapses or expands the sidebar (`sidebar.toggle`).
    pub fn toggle_sidebar(&mut self) {
        if self.sidebar_visible(self.window_width.get()) {
            self.hide_sidebar();
        } else {
            self.show_sidebar();
        }
    }

    /// Settles or brings back (`thread.settle`), or pins or unpins (`thread.pin`), the open
    /// thread, asking first where the thread menu would.
    pub fn toggle_selected(&mut self, what: SelectedToggle) {
        use crate::view::sidebar::{Shelf, ThreadAction};
        let Some(thread_id) = self.ui.selected_thread.clone() else {
            return;
        };
        let Some((row, listed_on)) = crate::view::sidebar::visible_rows(&self.vm.sidebar)
            .find(|(row, _)| row.thread_id == thread_id)
        else {
            return;
        };
        let action = match what {
            SelectedToggle::Settled if listed_on == Shelf::Settled => ThreadAction::Unsettle,
            SelectedToggle::Settled => ThreadAction::Settle,
            SelectedToggle::Pinned if row.is_pinned => ThreadAction::Unpin,
            SelectedToggle::Pinned => ThreadAction::Pin,
        };
        let title = row.title.clone();
        self.request_thread_action(&thread_id, &title, action);
    }

    /// Records the chord a key event holds for the keybinding being recorded: Escape cancels,
    /// a modifier alone waits for the key.
    fn record_key(&mut self, event: &KeyEvent) -> bool {
        use t3_client_runtime::view_model::keybindings::key_cap;
        let key = match &event.key {
            Key::Escape if !event.mods.ctrl && !event.mods.alt && !event.mods.shift => {
                self.keys.recording = None;
                return true;
            }
            Key::Command(letter) => letter.to_ascii_lowercase().to_string(),
            Key::Text(text) => text.to_lowercase(),
            Key::Enter => "enter".to_owned(),
            Key::Tab => "tab".to_owned(),
            Key::Escape => "escape".to_owned(),
            Key::Backspace => "backspace".to_owned(),
            Key::Up => "arrowup".to_owned(),
            Key::Down => "arrowdown".to_owned(),
            Key::Left => "arrowleft".to_owned(),
            Key::Right => "arrowright".to_owned(),
            _ => return true,
        };
        let mods = event.mods;
        let mut tokens = Vec::new();
        // `cmd` is the primary modifier: ⌘ on macOS, Ctrl elsewhere (where `ctrl` comes with it).
        if mods.cmd {
            tokens.push("mod");
        }
        if self.mac && mods.ctrl {
            tokens.push("ctrl");
        }
        if mods.alt {
            tokens.push("alt");
        }
        if mods.shift {
            tokens.push("shift");
        }
        let mut captured: Vec<String> = tokens
            .into_iter()
            .map(|token| key_cap(token, self.mac))
            .collect();
        captured.push(key_cap(&key, self.mac));
        if let Some(recording) = &mut self.keys.recording {
            recording.captured = captured;
        }
        true
    }

    /// Shows `panel` in the workspace's place (again: hides it).
    pub fn toggle_panel(&mut self, panel: Panel) {
        if self.panel == Some(panel) {
            self.close_panel();
        } else {
            self.open_panel(panel);
        }
    }

    /// Shows `panel` in the workspace's place and loads what it shows.
    pub fn open_panel(&mut self, panel: Panel) {
        self.close_overlay();
        self.panel = Some(panel);
        if panel == Panel::Git {
            self.git_cwd = self.checkout();
            self.git.error = None;
            self.git.busy = None;
        }
        if panel == Panel::Keybindings {
            self.keys.recording = None;
        }
        self.load_panel(panel);
        crate::view::workspace::load_utility(self, panel);
        self.refresh();
    }

    /// Closes the Pull requests or Issues view's open menu; whether one was open.
    fn close_utility_menu(&mut self) -> bool {
        let issues = self.issues.menu.take().is_some();
        let pull_requests = std::mem::take(&mut self.pull_requests.sort_open);
        issues || pull_requests
    }

    /// Hides the panel; the thread shows again.
    pub fn close_panel(&mut self) {
        self.panel = None;
        self.keys.recording = None;
    }

    fn load_panel(&self, panel: Panel) {
        match panel {
            Panel::Git => {
                if let Some(cwd) = self.git_cwd.clone() {
                    self.send(UiCommand::LoadGit { cwd });
                }
            }
            Panel::Mcp => self.send(UiCommand::LoadMcp),
            Panel::Environments => self.send(UiCommand::DiscoverLive),
            Panel::Keybindings | Panel::PullRequests | Panel::Issues => {}
        }
    }

    /// The checkout the git panel opens on: the open thread's, else the active project's.
    pub(crate) fn checkout(&self) -> Option<String> {
        self.vm
            .conversation
            .as_ref()
            .and_then(|conversation| conversation.cwd.clone())
            .or_else(|| {
                let project_id = self.active_project()?;
                self.store.read(|state| {
                    state
                        .project(&project_id)
                        .map(|project| project.workspace_root.to_string())
                })
            })
    }

    /// Derives the panels' server-backed parts from the store; their own state (filters, drafts,
    /// what is expanded or being recorded) stays.
    fn sync_panels(&mut self) {
        self.sync_git();
        self.sync_mcp();
        self.sync_keybindings();
        self.sync_environments();
    }

    fn sync_git(&mut self) {
        let outcomes = self.store.update(ClientStore::take_vcs_outcomes);
        let Some(cwd) = self.git_cwd.clone() else {
            self.git.repo = None;
            return;
        };
        for outcome in outcomes.into_iter().filter(|outcome| outcome.cwd == cwd) {
            self.git.busy = None;
            match outcome.result {
                Ok(done) => {
                    self.git.error = None;
                    self.store.update(|state| {
                        state.push_notice(t3_client_runtime::store::NoticeTone::Info, done);
                    });
                }
                Err(error) => self.git.error = Some(error),
            }
        }
        let repo = self.store.read(|state| {
            let status = state.vcs_status(&cwd)?;
            if !status.is_repo {
                return Some(None);
            }
            let refs = state.vcs_refs(&cwd);
            let upstream = refs.and_then(|refs| {
                refs.refs
                    .iter()
                    .find(|branch| branch.current && branch.is_remote != Some(true))
                    .and_then(|branch| branch.upstream_ref.clone())
            });
            Some(Some(Repo {
                branch: status.ref_name.clone(),
                upstream,
                ahead: u32::try_from(status.ahead_count).unwrap_or(u32::MAX),
                behind: u32::try_from(status.behind_count).unwrap_or(u32::MAX),
                branches: refs
                    .map(|refs| {
                        refs.refs
                            .iter()
                            .map(|branch| Branch {
                                name: branch.name.clone(),
                                remote: branch.is_remote == Some(true),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                staged: Vec::new(),
                unstaged: status
                    .working_tree
                    .files
                    .iter()
                    .map(|file| GitFile {
                        path: file.path.clone(),
                        status: FileStatus::Modified,
                        additions: u32::try_from(file.insertions).unwrap_or(u32::MAX),
                        deletions: u32::try_from(file.deletions).unwrap_or(u32::MAX),
                    })
                    .collect(),
                pull_request: None,
            }))
        });
        if let Some(repo) = repo {
            self.git.repo = repo;
        }
    }

    fn sync_mcp(&mut self) {
        let servers = self.store.read(|state| {
            let gateway = state.mcp_gateway()?;
            let configured = state
                .config()
                .and_then(|config| config.settings.get("mcpServers"))
                .and_then(Value::as_object);
            Some(
                gateway
                    .servers
                    .iter()
                    .map(|server| {
                        let config = configured.and_then(|servers| servers.get(&server.name));
                        let transport = match config
                            .and_then(|config| config.pointer("/transport/type"))
                            .and_then(Value::as_str)
                        {
                            Some("http") => Transport::Http,
                            Some("sse") => Transport::Sse,
                            _ => Transport::Stdio,
                        };
                        // The gateway names one reason, `runs-locally` before `turned-off`, so
                        // a server's own `enabled` decides whether it is off.
                        let enabled = config
                            .and_then(|config| config.get("enabled"))
                            .and_then(Value::as_bool)
                            .unwrap_or(true);
                        let health = match server.unavailable.as_deref() {
                            _ if !enabled => Health::Disabled,
                            Some("turned-off") => Health::Disabled,
                            Some("insecure-address") => Health::Degraded(
                                "Agents only send credentials over https or to this machine."
                                    .to_owned(),
                            ),
                            _ => Health::Connected,
                        };
                        McpServer {
                            id: server.name.clone(),
                            name: server.name.clone(),
                            transport,
                            endpoint: server.summary.clone(),
                            project_override: false,
                            health,
                            tools: Vec::new(),
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        });
        if let Some(servers) = servers {
            self.mcp.servers = servers;
        }
    }

    fn sync_keybindings(&mut self) {
        use t3_client_runtime::view_model::keybindings::{key_cap, keybinding_rows};
        let mac = self.mac;
        let synced = self.store.read(|state| {
            let config = state.config()?;
            let caps = |tokens: &[String]| -> Vec<String> {
                tokens.iter().map(|token| key_cap(token, mac)).collect()
            };
            let rows = keybinding_rows(&config.keybindings);
            let bindings: Vec<Keybinding> = rows
                .iter()
                .map(|row| Keybinding {
                    title: command_title(&row.command),
                    category: command_category(&row.command),
                    keys: caps(&row.keys),
                    default_keys: caps(&row.default_keys),
                    when: row.when.clone(),
                    command: row.command.clone(),
                })
                .collect();
            let error = config.issues.first().map(|issue| {
                issue
                    .get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| issue.to_string(), str::to_owned)
            });
            Some((rows, bindings, error))
        });
        if let Some((rows, bindings, error)) = synced {
            self.key_rows = rows;
            self.keys.bindings = bindings;
            self.keys.config_error = error;
        }
    }

    /// A pairing under way ends once the window is live on the paired server, or fails with why
    /// it could not get there.
    fn settle_pairing(&mut self, paired: bool) {
        use t3_client_runtime::store::ConnectionStatus;
        if self.environments.pairing.status != PairingStatus::Connecting {
            return;
        }
        match &self.vm.connection {
            ConnectionStatus::Live if paired => self.environments.pairing = Pairing::default(),
            ConnectionStatus::Offline(reason) | ConnectionStatus::Reconnecting { reason, .. } => {
                self.environments.pairing.status = PairingStatus::Failed(reason.clone());
            }
            _ => {}
        }
    }

    /// This computer's environment id while the window is on a paired server: the live `~/.t3`
    /// server's, when it is the one this computer runs.
    fn local_environment_id(&self) -> Option<String> {
        let origin = self.local_origin.as_deref()?;
        self.store
            .read(|state| state.live_t3_server().cloned())
            .filter(|live| live.endpoint.origin().trim_end_matches('/') == origin)
            .map(|live| live.environment_id)
    }

    fn sync_environments(&mut self) {
        use t3_client_runtime::store::{ConnectionStatus, ServerLinkKind};
        let (link, label, environment_id, projects, running) = self.store.read(|state| {
            (
                state.server_link().cloned(),
                state
                    .config()
                    .map(|config| config.environment.label.to_string()),
                state
                    .config()
                    .map(|config| config.environment.environment_id.to_string()),
                u32::try_from(state.projects().len()).unwrap_or(u32::MAX),
                u32::try_from(
                    state
                        .threads()
                        .iter()
                        .filter(|thread| thread.active_run_id.is_some())
                        .count(),
                )
                .unwrap_or(u32::MAX),
            )
        });
        let paired = link
            .as_ref()
            .is_some_and(|link| link.kind == ServerLinkKind::Paired);
        let connection = match &self.vm.connection {
            ConnectionStatus::Live => Connection::Live,
            ConnectionStatus::Connecting | ConnectionStatus::Reconnecting { .. } => {
                Connection::Reconnecting
            }
            ConnectionStatus::Offline(_) => Connection::Offline,
        };
        self.settle_pairing(paired);
        if let Some(link) = link.as_ref().filter(|_| !paired) {
            self.local_origin = Some(link.origin.clone());
        }
        let host = |origin: &str| {
            origin
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .to_owned()
        };
        let mut environments = vec![Environment {
            id: "local".to_owned(),
            environment_id: if paired {
                self.local_environment_id()
            } else {
                environment_id.clone()
            },
            name: if paired {
                "This computer".to_owned()
            } else {
                label.clone().unwrap_or_else(|| "This computer".to_owned())
            },
            host: self
                .local_origin
                .as_deref()
                .map_or_else(|| "Starts on demand".to_owned(), host),
            local: true,
            connection: if paired {
                if self.local_origin.is_some() && self.store.read(ClientStore::local_server_live) {
                    Connection::Live
                } else {
                    Connection::Offline
                }
            } else {
                connection
            },
            latency_ms: None,
            projects: if paired { 0 } else { projects },
            active_threads: if paired { 0 } else { running },
            access: Access::Full,
            current: !paired,
            saved: false,
        }];
        if let Some(link) = link.as_ref().filter(|_| paired) {
            environments.push(Environment {
                id: "remote".to_owned(),
                environment_id,
                name: label.unwrap_or_else(|| host(&link.origin)),
                host: host(&link.origin),
                local: false,
                connection,
                latency_ms: None,
                projects,
                active_threads: running,
                access: Access::Full,
                current: true,
                saved: false,
            });
        }
        self.environments.environments = environments;
        self.sync_saved_session(connection);
        crate::view::settings::environments::follow_connection(self);
    }

    /// Marks the paired environment whose session is saved, lists a saved one the window is not
    /// on, and offers the live `~/.t3` server unless the window is on it.
    fn sync_saved_session(&mut self, connection: Connection) {
        let (link, environment_id, saved, live) = self.store.read(|state| {
            (
                state.server_link().cloned(),
                state
                    .config()
                    .map(|config| config.environment.environment_id.to_string()),
                state.saved_session().cloned(),
                state.live_t3_server().cloned(),
            )
        });
        let remote = self
            .environments
            .environments
            .iter_mut()
            .find(|environment| !environment.local && environment.current);
        let on_saved = match (remote, &saved) {
            (Some(remote), Some(saved)) => {
                remote.saved = environment_id.as_deref().map_or_else(
                    || {
                        link.as_ref()
                            .is_some_and(|link| link.origin == saved.origin)
                    },
                    |id| id == saved.environment_id,
                );
                remote.saved
            }
            _ => false,
        };
        if let Some(saved) = saved.as_ref().filter(|_| !on_saved) {
            let host = saved.origin.trim_start_matches("http://").to_owned();
            self.environments
                .environments
                .push(saved_environment(saved, host));
        }
        let current = environment_id.filter(|_| connection == Connection::Live);
        self.environments.live = live_card(live, current.as_deref(), saved.as_ref());
    }
}

/// A saved paired session the window is not on, ready to connect to (or forget).
fn saved_environment(saved: &SavedPairing, host: String) -> Environment {
    Environment {
        id: "saved".to_owned(),
        environment_id: Some(saved.environment_id.clone()),
        name: saved.label.clone(),
        host,
        local: false,
        connection: Connection::Idle,
        latency_ms: None,
        projects: 0,
        active_threads: 0,
        access: Access::Full,
        current: false,
        saved: true,
    }
}

/// The live `~/.t3` server's card, unless the window is on it (`current`) or already has its
/// saved session.
fn live_card(
    live: Option<LiveT3Server>,
    current: Option<&str>,
    saved: Option<&SavedPairing>,
) -> Option<LiveServer> {
    live.filter(|live| {
        current != Some(live.environment_id.as_str())
            && saved.is_none_or(|saved| saved.environment_id != live.environment_id)
    })
    .map(|live| LiveServer {
        label: live.label,
        origin: live.endpoint.origin().trim_end_matches('/').to_owned(),
        version: live.server_version,
    })
}

/// A command's words: `commandPalette.toggle` reads "Command palette toggle".
#[must_use]
pub fn command_title(command: &str) -> String {
    let mut words = String::new();
    for (index, glyph) in command.chars().enumerate() {
        match glyph {
            '.' => words.push(' '),
            upper if upper.is_ascii_uppercase() => {
                words.push(' ');
                words.push(upper.to_ascii_lowercase());
            }
            other if index == 0 => words.extend(other.to_uppercase()),
            other => words.push(other),
        }
    }
    words
}

/// The category a command lists under.
#[must_use]
pub fn command_category(command: &str) -> Category {
    let group = command.split('.').next().unwrap_or_default();
    match group {
        _ if !t3_client_runtime::view_model::keybindings::is_default_command(command) => {
            Category::Custom
        }
        "terminal" => Category::Terminal,
        "chat" | "thread" => Category::Threads,
        "composer" | "editor" | "modelPicker" => Category::Editor,
        _ => Category::Navigation,
    }
}

/// The git panel's actions: the panel keeps what it handles itself; the rest run on the server.
pub fn git_dispatch(app: &mut App, action: GitAction) {
    if !app.git.reduce(&action) {
        return;
    }
    let Some(cwd) = app.git_cwd.clone() else {
        return;
    };
    let op = match action {
        GitAction::Remote(RemoteOp::Fetch) => GitOp::Fetch,
        GitAction::Remote(RemoteOp::Pull) => GitOp::Pull,
        GitAction::Checkout(branch) => {
            app.git.busy = Some(RemoteOp::Fetch);
            GitOp::Checkout(branch)
        }
        GitAction::Init => GitOp::Init,
        // A read-only panel never shows these.
        GitAction::Remote(RemoteOp::Push)
        | GitAction::Stage(_)
        | GitAction::Unstage(_)
        | GitAction::StageAll
        | GitAction::Commit(_)
        | GitAction::OpenPullRequest(_)
        | GitAction::DismissError => {
            app.git.busy = None;
            return;
        }
    };
    app.send(UiCommand::Git { cwd, op });
}

/// The MCP panel's actions.
pub fn mcp_dispatch(app: &mut App, action: McpAction) {
    if !app.mcp.reduce(&action) {
        return;
    }
    match action {
        McpAction::SetEnabled(name, enabled) => {
            app.send(UiCommand::SetMcpEnabled { name, enabled });
        }
        McpAction::Reload(_) => app.send(UiCommand::LoadMcp),
        McpAction::AddServer => {
            let path = app.store.read(|state| {
                state.config().map(|config| {
                    std::path::Path::new(&config.keybindings_config_path.to_string())
                        .with_file_name("settings.json")
                        .display()
                        .to_string()
                })
            });
            let text = path.map_or_else(
                || "Add servers under mcpServers in the server's settings.json.".to_owned(),
                |path| format!("Add servers under mcpServers in {path}, then reload."),
            );
            app.store.update(|state| {
                state.push_notice(t3_client_runtime::store::NoticeTone::Info, text);
            });
        }
        McpAction::Toggle(_) => {}
    }
}

/// The keybindings editor's actions.
pub fn keys_dispatch(app: &mut App, action: KeybindingAction) {
    use t3_client_runtime::view_model::keybindings::{cap_token, key_text, parse_key};
    if !app.keys.reduce(&action) {
        return;
    }
    match action {
        KeybindingAction::Save(index, caps) => {
            let Some(row) = app.key_rows.get(index).cloned() else {
                return;
            };
            let tokens: Vec<String> = caps.iter().map(|cap| cap_token(cap, app.mac)).collect();
            // The edited row's chord goes in the same write; a default the file lacks is a no-op.
            app.send(UiCommand::SaveKeybinding {
                key: key_text(&parse_key(&key_text(&tokens))),
                replace: Some(key_text(&row.keys)),
                when: row.when,
                command: row.command,
            });
        }
        KeybindingAction::Reset(index) => {
            let Some(command) = app.key_rows.get(index).map(|row| row.command.clone()) else {
                return;
            };
            // A rebound command's rules are all the user's; removing one the file lacks is a no-op.
            let rules = app
                .key_rows
                .iter()
                .filter(|row| row.command == command)
                .map(|row| (key_text(&row.keys), row.when.clone()))
                .collect();
            app.send(UiCommand::ResetKeybinding { command, rules });
        }
        KeybindingAction::OpenConfig => {
            let path = app.store.read(|state| {
                state
                    .config()
                    .map(|config| config.keybindings_config_path.to_string())
            });
            if let Some(path) = path {
                app.store.update(|state| {
                    state.push_notice(
                        t3_client_runtime::store::NoticeTone::Info,
                        format!("The keybindings live in {path} on the server."),
                    );
                });
            }
        }
        KeybindingAction::SelectCategory(_)
        | KeybindingAction::Record(_)
        | KeybindingAction::CancelRecording => {}
    }
}

/// The environments panel's actions.
pub fn env_dispatch(app: &mut App, action: EnvironmentAction) {
    if !app.environments.reduce(&action) {
        return;
    }
    match action {
        EnvironmentAction::Connect(target) => app.send(UiCommand::Connect(Target::Remote {
            origin: target.url,
            bootstrap_token: target.token,
        })),
        EnvironmentAction::Switch(id) | EnvironmentAction::Reconnect(id) if id == "local" => {
            let current_local = app
                .environments
                .environments
                .iter()
                .any(|environment| environment.local && environment.current);
            app.send(if current_local {
                UiCommand::Reconnect
            } else {
                UiCommand::ConnectLocal
            });
        }
        EnvironmentAction::Switch(id) if id == "saved" => app.send(UiCommand::ConnectSaved),
        EnvironmentAction::Reconnect(_) => app.send(UiCommand::Reconnect),
        EnvironmentAction::Unlink(_) | EnvironmentAction::StartLocal => {
            app.send(UiCommand::ConnectLocal);
        }
        EnvironmentAction::ForgetSaved => app.send(UiCommand::DisconnectPaired),
        EnvironmentAction::Switch(_)
        | EnvironmentAction::UseLiveServer(_)
        | EnvironmentAction::FocusPairing => {}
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

/// The draft's own words: its text without the chips in it (`stripInlineContextReferences`).
fn draft_words(draft: &TextEdit) -> String {
    let mut words = String::with_capacity(draft.text.len());
    let mut at = 0;
    for (range, _) in draft.pills() {
        words.push_str(&draft.text[at..range.start]);
        at = range.end;
    }
    words.push_str(&draft.text[at..]);
    words
}

/// A failed send's text written back after anything typed since (`restoreComposerDraft`).
fn merge_draft_text(current: &str, failed: &str) -> String {
    if current.trim().is_empty() {
        failed.to_owned()
    } else if failed.is_empty() {
        current.to_owned()
    } else {
        format!("{current}\n\n{failed}")
    }
}

/// `AppSpec::poll`: re-derives when the runtime thread changed the store; PTY output alone
/// re-reads only the drawer.
pub fn poll(app: &mut App, clock: f64, tx: &mut Tx) -> bool {
    let attached = app.take_attachment_arrivals();
    app.expire_notices();
    // One wake when the shown notice is due; none while no notice counts down.
    if let Some(due) = app.store.read(ClientStore::notice_expires_at_ms) {
        let left = u64::try_from(due.saturating_sub(now_ms())).unwrap_or(0);
        tx.wake_after(std::time::Duration::from_millis(left));
    }
    let copied = app.timeline_ui.tick(clock, tx)
        | crate::view::timeline::tick_clock(app, tx)
        | app.composer_mentions.take_answer()
        | crate::view::workspace::take_utility_answers(app)
        | app.take_linked_thread()
        | attached;
    let (revision, view_revision) = app
        .store
        .read(|state| (state.revision(), state.view_revision()));
    // A snooze that ends changes no store, so its wake re-sorts the list.
    if revision == app.seen_revision
        && app
            .vm
            .sidebar
            .next_snooze_wake
            .is_some_and(|wake| now_ms() >= wake)
    {
        app.now_ms = now_ms();
        app.refresh();
        return true;
    }
    if revision == app.seen_revision {
        return copied;
    }
    if view_revision == app.seen_view_revision {
        app.refresh_terminal();
    } else {
        crate::view::timeline::hold_history_anchor(app, tx);
        let notice = app.vm.notice.as_ref().map(|notice| notice.id);
        app.now_ms = now_ms();
        app.refresh();
        // A poll is no input, so its commit would mount the toast without its rise.
        if app.vm.notice.as_ref().map(|notice| notice.id) != notice {
            tx.animated();
        }
    }
    true
}

/// `App::on_key_capture`: the shortcuts first, wherever focus is; the open Usage view's own
/// before the window's.
pub fn on_key_capture(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    crate::view::usage_modal::shortcut(app, event, tx.text_focused())
        || crate::view::surfaces::shortcut(app, event, tx.text_focused())
        || app.shortcut(event)
}

/// The window: sidebar, workspace, the details panel and the open overlay.
pub fn root(app: &App, cx: &mut Cx<App>) -> El {
    crate::view::root(app, cx)
}

#[cfg(test)]
pub(crate) mod tests {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};
    use serde_json::{Value, json};
    use t3_client_runtime::StoreHandle;
    use t3_client_runtime::store::ConnectionStatus;
    use t3_client_runtime::wire::ShellStreamItem;
    use tokio::sync::mpsc;

    use rune::TextEdit;
    use t3_client_runtime::store::FailedSend;

    use super::{App, Link, Overlay, UiCommand};
    use crate::attachments::PendingImageAttachment;

    const PNG: &[u8] = include_bytes!("../../../../apps/web/public/favicon-32x32.png");

    pub(crate) fn golden(schema: &str, name: &str) -> Value {
        let golden = t3_parity_harness::load_golden_json("contracts/orchestration_v2.json");
        golden["schemas"][schema]["samples"]
            .as_array()
            .and_then(|samples| samples.iter().find(|sample| sample["name"] == name))
            .map(|sample| sample["output"].clone())
            .expect("a golden sample")
    }

    pub(crate) fn thread(id: &str, updated: &str, extra: &Value) -> Value {
        let mut thread = golden("OrchestrationV2ThreadShell", "composedA");
        for (key, value) in [
            ("id", json!(id)),
            ("projectId", json!("p1")),
            ("title", json!(format!("Thread {id}"))),
            ("status", json!("idle")),
            (
                "lineage",
                json!({ "parentThreadId": null, "rootThreadId": id }),
            ),
            (
                "modelSelection",
                json!({ "instanceId": "claudeAgent", "model": "claude-opus-5-5" }),
            ),
            ("worktreePath", Value::Null),
            ("settledOverride", Value::Null),
            ("settledAt", Value::Null),
            ("archivedAt", Value::Null),
            ("deletedAt", Value::Null),
            ("pinnedAt", Value::Null),
            ("snoozedUntil", Value::Null),
            ("pendingRuntimeRequest", Value::Null),
            ("pendingGuestMessageCount", Value::Null),
            ("pendingBackgroundTasks", json!([])),
            ("latestRunId", Value::Null),
            ("updatedAt", json!(updated)),
            ("latestUserAuthoredMessageAt", json!(updated)),
        ] {
            thread[key] = value;
        }
        for (key, value) in extra.as_object().into_iter().flatten() {
            thread[key] = value.clone();
        }
        thread
    }

    /// One thread on each shelf: pinned, two in the inbox, working, snoozed and settled.
    pub(crate) fn store() -> StoreHandle {
        let mut project = golden("OrchestrationProjectShell", "sample0");
        project["id"] = json!("p1");
        project["title"] = json!("t3code");
        project["workspaceRoot"] = json!("/w/t3code");
        let running = json!({
            "status": "running", "latestRunId": "run", "activeRunId": "run",
            "latestRunRequestedAt": "2026-12-08T09:00:00.000Z",
        });
        let snapshot = ShellStreamItem::decode(&json!({
            "kind": "snapshot",
            "snapshot": {
                "schemaVersion": 1, "snapshotSequence": 3,
                "threads": [
                    thread("pin", "2026-12-08T07:00:00.000Z",
                           &json!({ "pinnedAt": "2026-12-08T07:00:00.000Z" })),
                    thread("old", "2026-12-08T08:00:00.000Z", &json!({})),
                    thread("new", "2026-12-08T09:30:00.000Z", &json!({})),
                    thread("work", "2026-12-08T09:00:00.000Z", &running),
                    thread("nap", "2026-12-08T06:00:00.000Z",
                           &json!({ "snoozedUntil": "9999-12-31T23:59:59.000Z",
                                    "snoozedAt": "2026-12-08T06:00:00.000Z" })),
                    thread("done", "2026-12-08T05:00:00.000Z",
                           &json!({ "settledOverride": "settled",
                                    "settledAt": "2026-12-08T05:00:00.000Z" })),
                ],
                "archivedThreads": [],
                "projects": [project],
            }
        }))
        .expect("a snapshot");
        let store = StoreHandle::new();
        store.update(|state| {
            state.apply_shell_item(snapshot);
            state.set_connection(ConnectionStatus::Live);
        });
        store
    }

    pub(crate) fn now() -> i64 {
        t3_contracts::DateTimeUtc::parse("2026-12-08T10:00:00.000Z")
            .expect("an instant")
            .epoch_millis()
    }

    /// The `minimal` server config, with linked environments read through it and `edit` applied.
    pub(crate) fn config(edit: impl FnOnce(&mut Value)) -> t3_contracts::server::ServerConfig {
        let golden = t3_parity_harness::load_golden_json("contracts/auth_server.json");
        let mut config = golden["schemas"]["ServerConfig"]["samples"]
            .as_array()
            .and_then(|samples| samples.iter().find(|sample| sample["name"] == "minimal"))
            .map(|sample| sample["output"].clone())
            .expect("a minimal server config");
        config["environment"]["capabilities"]["peerLinks"] = json!(true);
        edit(&mut config);
        serde_json::from_value(config).expect("the server config decodes")
    }

    pub(crate) fn app() -> (App, mpsc::UnboundedReceiver<UiCommand>) {
        let (commands, sent) = mpsc::unbounded_channel();
        let link = Link {
            commands,
            waker: std::sync::Arc::default(),
            favicons: None,
            attachment_images: None,
        };
        (App::new(store(), Some(link), now()), sent)
    }

    pub(crate) fn sent(receiver: &mut mpsc::UnboundedReceiver<UiCommand>) -> Vec<UiCommand> {
        std::iter::from_fn(|| receiver.try_recv().ok()).collect()
    }

    pub(crate) fn cmd(typed: char, shift: bool) -> KeyEvent {
        KeyEvent {
            key: Key::Command(typed),
            mods: Mods {
                cmd: true,
                shift,
                ..Mods::default()
            },
        }
    }

    fn selected(app: &App) -> Option<&str> {
        app.ui.selected_thread.as_deref()
    }

    #[test]
    fn cmd_digits_jump_to_the_visible_rows_skipping_folded_shelves() {
        let (mut app, _sent) = app();
        assert!(app.ui.working_open, "Working starts open, as on Nightly");
        app.ui.working_open = false;
        app.refresh();
        let visible: Vec<&str> = app.visible_threads().collect();
        assert_eq!(
            visible,
            ["pin", "new", "old"],
            "the folded shelves show nothing"
        );

        assert!(app.shortcut(&cmd('1', false)));
        assert_eq!(selected(&app), Some("pin"));
        assert!(app.shortcut(&cmd('3', false)));
        assert_eq!(selected(&app), Some("old"));
        assert!(app.shortcut(&cmd('9', false)), "taken even with no 9th row");
        assert_eq!(selected(&app), Some("old"));

        // A folded shelf still lists the open thread; an expanded one lists every row.
        app.ui.working_open = true;
        app.ui.settled_open = true;
        app.refresh();
        let visible: Vec<&str> = app.visible_threads().collect();
        assert_eq!(visible, ["pin", "new", "old", "work", "done"]);
        // Rune can report a chord as `Text` with `cmd` held too.
        let text_digit = KeyEvent {
            key: Key::Text("5".into()),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        };
        assert!(app.shortcut(&text_digit));
        assert_eq!(selected(&app), Some("done"));

        app.open_overlay(Overlay::ModelPicker);
        assert!(
            !app.shortcut(&cmd('1', false)),
            "the open picker keeps its digits"
        );
        assert_eq!(selected(&app), Some("done"));
    }

    #[test]
    fn cmd_shift_brackets_step_through_the_visible_rows_without_wrapping() {
        let (mut app, _sent) = app();
        app.ui.working_open = false;
        app.refresh();
        assert!(app.shortcut(&cmd(']', true)), "nothing open: the first row");
        assert_eq!(selected(&app), Some("pin"));
        // US layouts type `{` / `}` with Shift held.
        assert!(app.shortcut(&cmd('}', true)));
        assert_eq!(selected(&app), Some("new"));
        assert!(app.shortcut(&cmd(']', true)));
        assert_eq!(selected(&app), Some("old"));
        assert!(app.shortcut(&cmd(']', true)), "at the end: nothing");
        assert_eq!(selected(&app), Some("old"));
        assert!(app.shortcut(&cmd('{', true)));
        assert_eq!(selected(&app), Some("new"));
        assert!(app.shortcut(&cmd('[', true)));
        assert_eq!(selected(&app), Some("pin"));
    }

    #[test]
    fn cmd_brackets_walk_the_thread_history() {
        let (mut app, _sent) = app();
        assert!(!app.can_navigate(true) && !app.can_navigate(false));
        app.select_thread("pin");
        app.select_thread("new");
        app.select_thread("old");
        assert!(app.can_navigate(true));

        assert!(app.shortcut(&cmd('[', false)));
        assert_eq!(selected(&app), Some("new"));
        assert!(app.shortcut(&cmd('[', false)));
        assert_eq!(selected(&app), Some("pin"));
        assert!(!app.can_navigate(true));
        assert!(app.shortcut(&cmd(']', false)));
        assert_eq!(selected(&app), Some("new"));
        assert!(app.can_navigate(false));

        // A new step drops what was ahead.
        app.select_thread("work");
        assert!(!app.can_navigate(false));
        assert!(app.shortcut(&cmd('[', false)));
        assert_eq!(selected(&app), Some("new"));

        app.terminal_focused = true;
        assert!(!app.shortcut(&cmd('[', false)), "the shell keeps them");
        assert_eq!(selected(&app), Some("new"));
    }

    #[test]
    fn the_history_arrows_render_beside_the_wordmark_and_go_back() {
        let (mut app, _sent) = app();
        app.select_thread("pin");
        app.select_thread("old");
        let mut runtime = crate::app()
            .init(move || app)
            .headless_runtime((1300.0, 800.0), Env::new(true, 1.0));
        settle(&mut runtime);
        let brand = rect(&runtime, "sidebar/brand");
        let back = rect(&runtime, "sidebar/back");
        let forward = rect(&runtime, "sidebar/forward");
        assert!(back[0] > brand[0] + brand[2], "after the wordmark");
        assert!(forward[0] > back[0]);
        assert!((back[2] - 28.0).abs() < 0.5, "a 28-point control");
        runtime.click("sidebar/back");
        settle(&mut runtime);
        assert_eq!(runtime.state.ui.selected_thread.as_deref(), Some("pin"));
        assert!(runtime.state.can_navigate(false));
        // Through the window's key capture, with the composer focused.
        runtime.click("composer/editor");
        runtime.key(cmd('3', false));
        settle(&mut runtime);
        assert_eq!(runtime.state.ui.selected_thread.as_deref(), Some("old"));
        assert!(
            runtime.state.draft.text.is_empty(),
            "the digit never reached the draft"
        );
        runtime.key(cmd('[', false));
        settle(&mut runtime);
        assert_eq!(runtime.state.ui.selected_thread.as_deref(), Some("pin"));
    }

    #[test]
    fn the_remaining_nightly_chords_do_what_they_name() {
        let (mut app, mut receiver) = app();
        app.select_thread("new");
        sent(&mut receiver);

        assert!(app.sidebar_visible(app.window_width.get()));
        assert!(app.shortcut(&cmd('b', false)));
        assert!(!app.sidebar_visible(app.window_width.get()));
        assert!(app.shortcut(&cmd('b', false)));
        assert!(app.sidebar_visible(app.window_width.get()));

        assert!(app.shortcut(&cmd('s', true)));
        assert!(app.shortcut(&cmd('p', true)));
        assert_eq!(
            sent(&mut receiver),
            [
                UiCommand::SetSettled {
                    thread_id: "new".into(),
                    settled: true
                },
                UiCommand::SetPinned {
                    thread_id: "new".into(),
                    pinned: true
                },
            ]
        );
        app.ui.settled_open = true;
        app.refresh();
        app.select_thread("done");
        sent(&mut receiver);
        assert!(app.shortcut(&cmd('s', true)));
        assert_eq!(
            sent(&mut receiver),
            [UiCommand::SetSettled {
                thread_id: "done".into(),
                settled: false
            }],
            "a settled thread comes back"
        );

        assert!(app.shortcut(&cmd('m', true)));
        assert_eq!(app.overlay, Overlay::ModelPicker);
        assert!(app.shortcut(&cmd('m', true)));
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.shortcut(&cmd('u', false)));
        assert_eq!(app.overlay, Overlay::Usage);
        assert!(app.shortcut(&cmd('u', false)));
        assert_eq!(app.overlay, Overlay::None);

        // Never laid out, the canvas has no room for the card, so it opens as the popover.
        assert!(!app.details_open());
        assert!(app.shortcut(&cmd('d', false)));
        assert!(app.details_open() && app.ui.inspector_popover);
        assert!(app.shortcut(&cmd('b', true)), "⌘⇧B is threadPanel.toggle");
        assert!(!app.details_open());

        sent(&mut receiver);
        for chord in [cmd('n', false), cmd('o', true)] {
            app.select_thread("new");
            assert!(app.shortcut(&chord));
            assert_eq!(
                app.overlay,
                Overlay::NewThread,
                "{chord:?} (chat.new) opens New thread's project picker"
            );
            app.close_overlay();
        }
        app.select_thread("new");
        assert!(app.shortcut(&cmd('n', true)));
        let created = sent(&mut receiver)
            .into_iter()
            .filter(|command| matches!(command, UiCommand::CreateThread { .. }))
            .count();
        assert_eq!(
            created, 1,
            "only ⌘⇧N (chat.newLocal) starts a thread in the open thread's project at once"
        );

        app.terminal_focused = true;
        for chord in [
            cmd('n', false),
            cmd('s', true),
            cmd('p', true),
            cmd('m', true),
            cmd('u', false),
            cmd('d', false),
            cmd('b', true),
        ] {
            assert!(!app.shortcut(&chord), "{chord:?} stays off in the shell");
        }
    }

    pub(crate) fn settle(runtime: &mut Runtime<App>) {
        for _ in 0..60 {
            runtime.frame(1.0 / 60.0);
        }
    }

    pub(crate) fn rect(runtime: &Runtime<App>, key: &str) -> [f32; 4] {
        runtime
            .presented(key)
            .unwrap_or_else(|| panic!("{key} is on screen"))
            .0
    }

    #[test]
    fn an_attached_image_shows_as_a_removable_thumbnail_and_sends_without_text() {
        let (mut app, mut receiver) = app();
        app.select_thread("new");
        let image = PendingImageAttachment::from_bytes("image.png", PNG.to_vec()).expect("png");
        app.attachments.add(image.clone());
        app.attachments.add(image.clone());
        assert!(app.draft.text.is_empty());
        assert!(app.can_send(), "images alone are a message");
        sent(&mut receiver);
        let mut runtime = crate::app()
            .init(move || app)
            .headless_runtime((1300.0, 800.0), Env::new(true, 1.0));
        settle(&mut runtime);

        let tile = rect(&runtime, "composer/attachment/1");
        let remove = rect(&runtime, "composer/attachment/1/remove");
        let editor = rect(&runtime, "composer/editor");
        assert!((tile[2] - 64.0).abs() < 0.5 && (tile[3] - 64.0).abs() < 0.5);
        assert!(tile[1] + tile[3] <= editor[1] + 0.5, "above the draft");
        assert!(
            (remove[0] + remove[2] - (tile[0] + tile[2] - 4.0)).abs() < 0.5
                && (remove[1] - (tile[1] + 4.0)).abs() < 0.5,
            "the × sits in the top-right corner: {remove:?} in {tile:?}"
        );
        let removed = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("composer/attachment/1/remove"))
            .expect("the remove button");
        assert_eq!(removed.label.as_deref(), Some("Remove image.png"));

        runtime.click("composer/attachment/1/remove");
        settle(&mut runtime);
        assert_eq!(runtime.state.attachments.images.len(), 1);
        assert!(runtime.presented("composer/attachment/1").is_none());

        runtime.click("composer/send");
        settle(&mut runtime);
        assert!(runtime.state.attachments.is_empty());
        let sends: Vec<UiCommand> = sent(&mut receiver)
            .into_iter()
            .filter(|command| matches!(command, UiCommand::Send { .. }))
            .collect();
        assert_eq!(
            sends,
            [UiCommand::Send {
                thread_id: "new".into(),
                text: String::new(),
                model: None,
                images: vec![image],
                responses: Vec::new(),
                mode: t3_client_runtime::commands::DispatchMode::Auto,
            }]
        );
    }

    #[test]
    fn a_screenshot_pasted_into_words_lands_as_an_inline_chip_and_sends_as_its_reference() {
        let (mut app, mut receiver) = app();
        app.select_thread("new");
        sent(&mut receiver);
        let screenshot = || {
            rune::ClipboardContent::new("")
                .with_image(rune::ClipboardImage::from_png(PNG).expect("png"))
        };
        // Into an empty draft it stays a thumbnail, as on the web.
        assert!(app.paste_images(&screenshot()));
        assert_eq!(app.draft.pills().count(), 0);
        app.remove_image(app.attachments.images[0].key);
        assert!(app.attachments.is_empty());

        app.draft = TextEdit::new("Compare with the design");
        app.draft.set_caret("Compare ".len());
        assert!(app.paste_images(&screenshot()));
        let image = app.attachments.images[0].attachment.clone();
        let label = crate::attachments::chip_label(&image);
        assert!(
            label.starts_with("image.png ") && label.ends_with(" KB"),
            "{label}"
        );
        let chips: Vec<(std::ops::Range<usize>, String)> = app
            .draft
            .pills()
            .map(|(range, id)| (range, id.to_owned()))
            .collect();
        let at = "Compare ".len();
        assert_eq!(chips, [(at..at + label.len(), image.context_id())]);
        assert_eq!(app.draft.text, format!("Compare {label} with the design"));
        assert!(!app.draft.text.contains("ref=") && !app.draft.text.contains("t3-context"));
        let reference = format!("![image.png](t3-context://v1/image/{})", image.context_id());
        assert_eq!(
            app.composer_prompt(),
            format!("Compare {reference} with the design")
        );

        // Mid-word, a second one gets a space before it too.
        app.draft.set_caret("Compare".len() - 2);
        assert!(app.paste_images(&screenshot()));
        let second = app.attachments.images[1].attachment.clone();
        assert_eq!(
            app.composer_prompt(),
            format!(
                "Compa ![image.png](t3-context://v1/image/{}) re {reference} with the design",
                second.context_id()
            ),
            "the space after the chip takes the place of none"
        );

        // Removing its thumbnail takes the chip and a space beside it.
        app.remove_image(app.attachments.images[1].key);
        assert_eq!(app.draft.text, format!("Compa re {label} with the design"));

        app.submit();
        let sends: Vec<UiCommand> = sent(&mut receiver)
            .into_iter()
            .filter(|command| matches!(command, UiCommand::Send { .. }))
            .collect();
        assert_eq!(
            sends,
            [UiCommand::Send {
                thread_id: "new".into(),
                text: format!("Compa re {reference} with the design"),
                model: None,
                images: vec![image.clone()],
                responses: Vec::new(),
                mode: t3_client_runtime::commands::DispatchMode::Auto,
            }]
        );
        assert!(app.draft.text.is_empty() && app.attachments.is_empty());

        // A send the server refused comes back with its chip.
        app.store.update(|state| {
            state.fail_send(FailedSend {
                thread_id: "new".into(),
                text: format!("Compa re {reference} with the design"),
                model: None,
                images: vec![image.clone()],
            });
        });
        app.refresh();
        assert_eq!(app.draft.text, format!("Compa re {label} with the design"));
        assert_eq!(
            app.draft
                .pills()
                .map(|(_, id)| id.to_owned())
                .collect::<Vec<_>>(),
            [image.context_id()]
        );
        assert_eq!(
            app.composer_prompt(),
            format!("Compa re {reference} with the design")
        );
    }

    #[test]
    fn a_pasted_screenshot_attaches_and_a_text_paste_is_left_to_the_field() {
        let (mut app, _sent) = app();
        let screenshot = rune::ClipboardContent::new("")
            .with_image(rune::ClipboardImage::from_png(PNG).expect("png"));
        assert!(app.paste_images(&screenshot));
        assert_eq!(app.attachments.images.len(), 1);
        assert_eq!(app.attachments.images[0].attachment.mime_type, "image/png");
        assert!(!app.paste_images(&rune::ClipboardContent::new("plain words")));
        assert_eq!(app.attachments.images.len(), 1);
    }

    #[test]
    fn nightlys_theme_files_join_the_pickers_after_the_apps_own() {
        let write = |home: &std::path::Path, id: &str, name: &str| {
            let folder = home.join(crate::theme::THEMES_DIR);
            std::fs::create_dir_all(&folder).expect("the themes folder");
            let file = json!({
                "version": 1, "id": id, "name": name, "appearance": "light",
                "colors": {
                    "canvas": "oklch(0.973528 0.026053 90.095)",
                    "chrome": "oklch(0.949516 0.026206 90.1)",
                    "accent": "oklch(0.55 0.12 60)",
                },
            });
            std::fs::write(folder.join(format!("{id}.json")), file.to_string()).expect("written");
        };
        let (own, nightly) = (
            tempfile::tempdir().expect("a home"),
            tempfile::tempdir().expect("Nightly's"),
        );
        write(own.path(), "solarized-warm", "Mine");
        write(nightly.path(), "solarized-warm", "Solarized");
        write(nightly.path(), "nightly-only", "Nightly only");
        let app = App::new(StoreHandle::new(), None, 0)
            .with_appearance_home(own.path().to_path_buf())
            .with_nightly_themes(nightly.path().to_path_buf());
        let listed: Vec<(&str, &str)> = app
            .themes()
            .map(|theme| (theme.id.as_str(), theme.label.as_str()))
            .collect();
        assert_eq!(
            listed,
            [("solarized-warm", "Mine"), ("nightly-only", "Nightly only")],
            "the app's own file wins an id; Nightly's others follow"
        );
        let canvas = crate::theme::resolve("nightly-only", false, app.themes()).background;
        let wanted =
            crate::theme::parse_css_color("oklch(0.973528 0.026053 90.095)").expect("oklch");
        assert_eq!(
            [canvas.r, canvas.g, canvas.b].map(|channel| (channel * 255.0).round()),
            [wanted.r, wanted.g, wanted.b].map(|channel| (channel * 255.0).round()),
            "the warm canvas reads from its oklch()"
        );
    }
}
