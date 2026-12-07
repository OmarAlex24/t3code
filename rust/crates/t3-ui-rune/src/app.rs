//! The window state: the client store, the view model derived from it, the UI's own selection and
//! the link that carries user intents to the runtime thread.

use rune::{Cx, El, TextEdit, Tx, row};
use t3_client_runtime::{AppViewModel, StoreHandle, UiState};
use tokio::sync::mpsc;

use crate::theme::{Palette, metrics};
use crate::view;

/// The terminal the drawer opens for a thread.
pub const DRAWER_TERMINAL_ID: &str = "drawer";

/// What the user asked the runtime thread to do.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    },
    /// Stop a thread's active run.
    Interrupt {
        /// The thread.
        thread_id: String,
        /// The run to stop.
        run_id: String,
    },
    /// Open (or reattach) a thread's drawer terminal.
    OpenTerminal {
        /// The thread.
        thread_id: String,
        /// The shell's working directory.
        cwd: String,
    },
}

/// Carries [`UiCommand`]s to the runtime thread, which wakes the window through `waker`.
#[derive(Clone)]
pub struct Link {
    /// The command channel.
    pub commands: mpsc::UnboundedSender<UiCommand>,
    /// Where the window's waker goes (`AppSpec::setup`).
    pub waker: crate::bridge::WakerSlot,
}

/// The window state Rune renders.
pub struct App {
    /// The client store the runtime thread fills.
    pub store: StoreHandle,
    /// The store revision `vm` was derived at.
    pub seen_revision: u64,
    /// What the views show.
    pub vm: AppViewModel,
    /// The UI's selection.
    pub ui: UiState,
    /// The user's own sidebar choice; `None` follows the window (folded below the breakpoint).
    pub sidebar_choice: Option<bool>,
    /// The composer's draft.
    pub draft: TextEdit,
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
            selected_thread: None,
            terminal_open: false,
            terminal_id: DRAWER_TERMINAL_ID.to_owned(),
        };
        let (vm, seen_revision) =
            store.read(|state| (AppViewModel::derive(state, &ui, now_ms), state.revision()));
        Self {
            store,
            seen_revision,
            vm,
            ui,
            sidebar_choice: None,
            draft: TextEdit::default(),
            link,
            now_ms,
        }
    }

    /// Re-derives the view model from the store and the UI state.
    pub fn refresh(&mut self) {
        let ui = self.ui.clone();
        let now = self.now_ms;
        let (vm, revision) = self
            .store
            .read(|state| (AppViewModel::derive(state, &ui, now), state.revision()));
        self.vm = vm;
        self.seen_revision = revision;
    }

    fn send(&self, command: UiCommand) {
        if let Some(link) = &self.link {
            let _ = link.commands.send(command);
        }
    }

    /// Opens a thread.
    pub fn select_thread(&mut self, thread_id: &str) {
        self.ui.selected_thread = Some(thread_id.to_owned());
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
        self.refresh();
        if self.ui.terminal_open {
            self.open_terminal();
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

    /// Sends the draft on the open thread.
    pub fn submit(&mut self) {
        let text = self.draft.text.trim().to_owned();
        let Some(thread_id) = self.ui.selected_thread.clone() else {
            return;
        };
        if text.is_empty() || !self.vm.composer.enabled {
            return;
        }
        self.send(UiCommand::Send { thread_id, text });
        self.draft.clear();
    }
}

/// `AppSpec::poll`: re-derives when the runtime thread changed the store.
pub fn poll(app: &mut App, _: f64, _: &mut Tx) -> bool {
    if app.store.revision() == app.seen_revision {
        return false;
    }
    app.now_ms = now_ms();
    app.refresh();
    true
}

/// The window: sidebar and workspace, in the system appearance.
pub fn root(app: &App, cx: &mut Cx<App>) -> El {
    let palette = Palette::new(cx.system_dark());
    let (width, _) = cx.window_size();
    let sidebar_visible = app.sidebar_visible(width);
    let mut shell = row()
        .key("shell")
        .w_full()
        .h_full()
        .fill(palette.background);
    if sidebar_visible {
        shell = shell.child(view::sidebar::sidebar(app, &palette));
    }
    shell.child(view::workspace::workspace(app, &palette, sidebar_visible))
}
