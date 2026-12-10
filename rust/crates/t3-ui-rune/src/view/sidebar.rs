//! The left sidebar (`Sidebar.tsx`): wordmark, search, the pinned threads, the inbox, the Working,
//! Snoozed and Settled shelves, and the footer. Archived threads live in Settings → Archive.

use std::f32::consts::FRAC_PI_2;

use rune::tok::TextStyle;
use rune::{
    Align, Anim, Color, Cursor, Curve, Drag, Easing, El, HasPopup, Icon, Key, Phase, ScrollFade,
    ScrollSpec, Side, TextEdit, Transition, Tx, col, el, row, text,
};
use rune_kit::TextInput;
use t3_client_runtime::store::{ConnectionStatus, NoticeTone};
use t3_client_runtime::view_model::{
    EnvironmentMachineKind, PullRequestState, RowPullRequest, RowStatus, SidebarModel, SidebarRow,
    SnoozePreset, format_working_duration, snooze_presets, working_duration_next_change,
};

use crate::app::{App, Overlay, Panel, UiCommand};
use crate::icons;
use crate::motion::TRANSITION;
use crate::provider_icons::provider_mark;
use crate::theme::{Palette, metrics, srgb, srgba, type_};
use crate::view::parts::{self, LAPTOP, SERVER};
use crate::view::settings::general::CONFIRMATIONS;
use crate::view::stage_backdrop::{self, Identification};
use crate::view::{ButtonLook, button, control_feel, glyph, monogram};

/// `--workspace-controls-left` off macOS; there [`super::titlebar_lead`] clears the traffic
/// lights while they are drawn.
const CONTROLS_LEFT: f32 = 12.0;
/// `--workspace-titlebar-control-size`.
const CONTROL_SIZE: f32 = 28.0;
/// `--workspace-titlebar-control-gap`.
const CONTROL_GAP: f32 = 12.0;
/// `--sidebar-content-inset`: the gutter around every group.
const INSET: f32 = 8.0;
/// `--sidebar-row-content-inset`: a row's own horizontal padding.
const ROW_INSET: f32 = 10.0;
/// A shelf header's `mx-0.5` inside the group's gutter.
const SHELF_INSET: f32 = INSET + 2.0;
/// `--control-radius`.
const RADIUS: f32 = metrics::RADIUS_MD;
/// The room above a shelf's header, after the rows before it.
const SHELF_GAP: f32 = 8.0;
/// How far the thread list fades at an edge rows hide behind.
const LIST_FADE: f32 = 32.0;
/// `text-2xs font-medium`.
const TINY_MEDIUM: TextStyle = TextStyle::new(11.0, 500.0).lh(16.0);
/// How narrow and how wide the right edge drags the sidebar.
pub const MIN_WIDTH: f32 = 220.0;
/// See [`MIN_WIDTH`].
pub const MAX_WIDTH: f32 = 420.0;
/// The right edge's grip, in flow at the sidebar's edge: it draws the border (which takes no
/// room) and takes the last [`EDGE`] points of every row's right inset, so nothing moves for it.
const RAIL_WIDTH: f32 = 4.0;
/// What the rail takes from each right inset.
const EDGE: f32 = RAIL_WIDTH;
/// The wordmark's width (the 16-point R3 mark, its 6-point gap, then `R3` in
/// [`type_::BRAND`]), which neither the interface font size nor the theme changes.
const BRAND_WIDTH: f32 = 41.0;
/// The key of a row's unsent draft pen (`sidebar-draft-indicator-<thread>`); each row's is this
/// and its thread's id.
const DRAFT_INDICATOR: &str = "sidebar/draft-indicator";
/// The thread menu's and confirmation's entrance and exit.
const POPOVER_MOTION: Curve = Curve::tween(0.13, Easing::EASE_OUT);

/// The sidebar's own interaction state: the open thread menu, an inline rename, the action
/// waiting on a confirmation, and the width the right edge was dragged to.
#[derive(Debug, Clone)]
pub struct SidebarInteractionState {
    /// The thread whose menu is open.
    pub menu: Option<ThreadMenu>,
    /// The thread being renamed in place.
    pub renaming: Option<Renaming>,
    /// The title being typed.
    pub rename_draft: TextEdit,
    /// The action waiting on the user's confirmation.
    pub confirm: Option<PendingConfirm>,
    /// The sidebar's width, in [`MIN_WIDTH`]..=[`MAX_WIDTH`].
    pub sidebar_width: f32,
    /// Whether the right edge is being dragged.
    pub resizing: bool,
    /// The card under the pointer, whose hover controls take its status slot's place in the line.
    pub hovered: Option<String>,
    /// The row whose hover card shows (`ThreadHoverCardTrigger`).
    pub preview: Option<String>,
}

impl Default for SidebarInteractionState {
    fn default() -> Self {
        Self {
            menu: None,
            renaming: None,
            rename_draft: TextEdit::default(),
            confirm: None,
            sidebar_width: metrics::SIDEBAR_WIDTH,
            resizing: false,
            hovered: None,
            preview: None,
        }
    }
}

impl SidebarInteractionState {
    /// Whether a menu, confirmation or rename is open, so it hears Escape first.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.menu.is_some() || self.confirm.is_some() || self.renaming.is_some()
    }

    /// Whether a row's hover card may show: not over an open menu, a rename or a drag.
    fn can_preview(&self) -> bool {
        !self.is_active() && !self.resizing
    }

    /// The pointer reached `thread_id`'s row: an open hover card moves to it at once (the glide)
    /// rather than closing and waiting out the open delay again.
    fn hover_row(&mut self, thread_id: &str) {
        if self
            .preview
            .as_deref()
            .is_some_and(|open| open != thread_id)
            && self.can_preview()
        {
            self.preview = Some(thread_id.to_owned());
        }
    }
}

/// An open thread menu.
#[derive(Debug, Clone, PartialEq)]
pub struct ThreadMenu {
    /// The thread.
    pub thread_id: String,
    /// Where a right-click opened it, in the row's own points; `None` hangs it under the row.
    pub at: Option<(f32, f32)>,
    /// Whether its Snooze item shows the wakes to pick from.
    pub snooze_open: bool,
    /// Whether it is the row's hover Snooze menu (`SnoozeMenuButton`): only the wakes, under
    /// the clock.
    pub snooze_only: bool,
}

/// A thread being renamed in place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renaming {
    /// The thread.
    pub thread_id: String,
    /// The title it started from: committing it unchanged sends nothing.
    pub original: String,
}

/// What a thread menu item does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadAction {
    /// `thread.pin`.
    Pin,
    /// `thread.unpin`, after `confirmThreadUnpin`.
    Unpin,
    /// `thread.settle`.
    Settle,
    /// `thread.unsettle`.
    Unsettle,
    /// Shows the snooze wakes (`thread.snooze`).
    Snooze,
    /// `thread.unsnooze`.
    Wake,
    /// The inline title editor.
    Rename,
    /// The thread id onto the clipboard.
    CopyId,
    /// `thread.archive`, after `confirmThreadArchive`.
    Archive,
    /// `thread.unarchive`.
    Unarchive,
    /// `thread.delete`, after `confirmThreadDelete`.
    Delete,
}

impl ThreadAction {
    /// The item's key segment (`thread-menu/<id>`), the web's `ThreadActionMenuId`.
    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Pin => "pin",
            Self::Unpin => "unpin",
            Self::Settle => "settle",
            Self::Unsettle => "unsettle",
            Self::Snooze => "snooze",
            Self::Wake => "unsnooze",
            Self::Rename => "rename",
            Self::CopyId => "copy-thread-id",
            Self::Archive => "archive",
            Self::Unarchive => "unarchive",
            Self::Delete => "delete",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Pin => "Pin thread",
            Self::Unpin => "Unpin thread",
            Self::Settle => "Settle thread",
            Self::Unsettle => "Un-settle thread",
            Self::Snooze => "Snooze",
            Self::Wake => "Wake thread",
            Self::Rename => "Rename thread",
            Self::CopyId => "Copy thread ID",
            Self::Archive => "Archive thread",
            Self::Unarchive => "Unarchive thread",
            Self::Delete => "Delete",
        }
    }

    fn icon(self) -> &'static Icon {
        match self {
            Self::Pin => &icons::PIN,
            Self::Unpin => &icons::PIN_OFF,
            Self::Settle | Self::Unsettle => &icons::CIRCLE_CHECK,
            Self::Snooze | Self::Wake => &icons::CLOCK,
            Self::Rename => &icons::PENCIL,
            Self::CopyId => &icons::HASH,
            Self::Archive => &icons::ARCHIVE,
            Self::Unarchive => &icons::ARCHIVE_X,
            Self::Delete => &icons::TRASH,
        }
    }

    /// The device setting that asks first.
    fn confirmation(self) -> Option<&'static str> {
        match self {
            Self::Unpin => Some("confirmThreadUnpin"),
            Self::Archive => Some("confirmThreadArchive"),
            Self::Delete => Some("confirmThreadDelete"),
            _ => None,
        }
    }
}

/// An action the user still has to confirm (`api.dialogs.confirm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingConfirm {
    /// The thread.
    pub thread_id: String,
    /// Its title, for the question.
    pub title: String,
    /// What confirming does.
    pub action: ThreadAction,
}

impl PendingConfirm {
    /// The question and what follows it, as the web client words them.
    fn copy(&self) -> (String, Option<&'static str>) {
        let title = &self.title;
        match self.action {
            ThreadAction::Unpin => (
                format!("Unpin thread \"{title}\"?"),
                Some("This will move the thread out of your pinned section."),
            ),
            ThreadAction::Delete => (
                format!("Delete thread \"{title}\"?"),
                Some("This permanently clears conversation history for this thread."),
            ),
            _ => (format!("Archive thread \"{title}\"?"), None),
        }
    }
}

impl App {
    /// The sidebar's width.
    #[must_use]
    pub fn sidebar_width(&self) -> f32 {
        self.sidebar_ui.sidebar_width
    }

    /// Drags the sidebar to `width`, held to [`MIN_WIDTH`]..=[`MAX_WIDTH`].
    pub fn resize_sidebar(&mut self, width: f32) {
        if width.is_finite() {
            self.sidebar_ui.sidebar_width = width.clamp(MIN_WIDTH, MAX_WIDTH);
        }
    }

    /// Back to the default 16rem (the rail's double-click).
    pub fn reset_sidebar_width(&mut self) {
        self.sidebar_ui.sidebar_width = metrics::SIDEBAR_WIDTH;
    }

    /// Opens a thread's menu: at a right-click's point in the row, or under its `⋯` trigger.
    /// A rename in progress commits first, as its field's blur would.
    pub fn open_thread_menu(&mut self, thread_id: &str, at: Option<(f32, f32)>) {
        self.commit_rename();
        self.sidebar_ui.confirm = None;
        self.sidebar_ui.menu = Some(ThreadMenu {
            thread_id: thread_id.to_owned(),
            at,
            snooze_open: false,
            snooze_only: false,
        });
    }

    /// Opens a row's hover Snooze menu under its clock, or closes it when it is already open.
    pub fn toggle_snooze_menu(&mut self, thread_id: &str) {
        let open = self
            .sidebar_ui
            .menu
            .as_ref()
            .is_some_and(|menu| menu.snooze_only && menu.thread_id == thread_id);
        self.commit_rename();
        self.sidebar_ui.confirm = None;
        self.sidebar_ui.menu = (!open).then(|| ThreadMenu {
            thread_id: thread_id.to_owned(),
            at: None,
            snooze_open: true,
            snooze_only: true,
        });
    }

    /// Expands or collapses the Snoozed section.
    pub fn toggle_snoozed(&mut self) {
        self.ui.snoozed_open = !self.ui.snoozed_open;
        self.refresh();
    }

    /// Snoozes a thread until `snoozed_until` (an ISO instant).
    pub fn snooze_thread(&mut self, thread_id: &str, snoozed_until: &str) {
        self.sidebar_ui.menu = None;
        self.send(UiCommand::SnoozeThread {
            thread_id: thread_id.to_owned(),
            snoozed_until: snoozed_until.to_owned(),
        });
    }

    /// Wakes a snoozed thread now.
    pub fn wake_thread(&mut self, thread_id: &str) {
        self.sidebar_ui.menu = None;
        self.send(UiCommand::UnsnoozeThread {
            thread_id: thread_id.to_owned(),
        });
    }

    /// Closes the thread menu.
    pub fn close_thread_menu(&mut self) {
        self.sidebar_ui.menu = None;
    }

    /// Whether this device asks before `action` (Settings → Confirmations).
    fn asks_before(&self, action: ThreadAction) -> bool {
        action
            .confirmation()
            .and_then(|key| CONFIRMATIONS.iter().find(|setting| setting.key == key))
            .is_some_and(|setting| setting.value(self).as_bool() == Some(true))
    }

    /// Runs a thread menu item on `thread_id` (titled `title`); copying needs the change's `tx`.
    pub fn thread_action(
        &mut self,
        thread_id: &str,
        title: &str,
        action: ThreadAction,
        tx: &mut Tx,
    ) {
        if action == ThreadAction::Snooze {
            if let Some(menu) = &mut self.sidebar_ui.menu {
                menu.snooze_open = !menu.snooze_open;
            }
            return;
        }
        if action == ThreadAction::CopyId {
            self.sidebar_ui.menu = None;
            tx.copy(thread_id.to_owned());
            return;
        }
        self.request_thread_action(thread_id, title, action);
    }

    /// Runs `action` on `thread_id` (titled `title`), or asks first where the user's
    /// confirmations say to.
    pub fn request_thread_action(&mut self, thread_id: &str, title: &str, action: ThreadAction) {
        self.sidebar_ui.menu = None;
        if self.asks_before(action) {
            self.sidebar_ui.confirm = Some(PendingConfirm {
                thread_id: thread_id.to_owned(),
                title: title.to_owned(),
                action,
            });
            return;
        }
        match action {
            ThreadAction::Rename => self.start_rename(thread_id, title),
            _ => self.run_thread_action(thread_id, action),
        }
    }

    /// Sends what `action` asks of the server.
    fn run_thread_action(&mut self, thread_id: &str, action: ThreadAction) {
        let thread_id = thread_id.to_owned();
        let command = match action {
            ThreadAction::Pin | ThreadAction::Unpin => UiCommand::SetPinned {
                thread_id,
                pinned: action == ThreadAction::Pin,
            },
            ThreadAction::Settle | ThreadAction::Unsettle => UiCommand::SetSettled {
                thread_id,
                settled: action == ThreadAction::Settle,
            },
            ThreadAction::Archive | ThreadAction::Unarchive => UiCommand::ArchiveThread {
                thread_id,
                archived: action == ThreadAction::Archive,
            },
            ThreadAction::Delete => UiCommand::DeleteThread { thread_id },
            ThreadAction::Wake => UiCommand::UnsnoozeThread { thread_id },
            ThreadAction::Rename | ThreadAction::CopyId | ThreadAction::Snooze => return,
        };
        self.send(command);
    }

    /// Confirms the pending action.
    pub fn confirm_thread_action(&mut self) {
        if let Some(pending) = self.sidebar_ui.confirm.take() {
            self.run_thread_action(&pending.thread_id, pending.action);
        }
    }

    /// Drops the pending action.
    pub fn cancel_thread_action(&mut self) {
        self.sidebar_ui.confirm = None;
    }

    /// Turns a row's title into a field holding the whole title, selected.
    pub fn start_rename(&mut self, thread_id: &str, title: &str) {
        self.sidebar_ui.menu = None;
        let mut draft = TextEdit::new(title);
        draft.anchor = 0;
        draft.focus = draft.text.len();
        draft.focused = true;
        self.sidebar_ui.rename_draft = draft;
        self.sidebar_ui.renaming = Some(Renaming {
            thread_id: thread_id.to_owned(),
            original: title.to_owned(),
        });
    }

    /// Saves the typed title (`commitThreadRename`): trimmed, never empty, and only when changed.
    pub fn commit_rename(&mut self) {
        let Some(renaming) = self.sidebar_ui.renaming.take() else {
            return;
        };
        let title = self.sidebar_ui.rename_draft.text.trim().to_owned();
        self.sidebar_ui.rename_draft = TextEdit::default();
        if title.is_empty() {
            self.store.update(|state| {
                state.push_notice(NoticeTone::Error, "Thread title cannot be empty");
            });
        } else if title != renaming.original {
            self.send(UiCommand::RenameThread {
                thread_id: renaming.thread_id,
                title,
            });
        }
    }

    /// Leaves the title as it was.
    pub fn cancel_rename(&mut self) {
        self.sidebar_ui.renaming = None;
        self.sidebar_ui.rename_draft = TextEdit::default();
    }
}

/// Hover lands at once and lets go softly, as a native sidebar does.
fn snappy(control: El) -> El {
    control
        .cursor(Cursor::Pointer)
        .hover_motion(Anim::INSTANT, Curve::tween(0.12, Easing::EASE_OUT))
}

/// `--sidebar-icon-color`: the muted label, a step quieter.
fn icon_ink(palette: &Palette) -> Color {
    palette.muted.alpha(0.85)
}

/// A square `SidebarMenuButton size="icon"`: no chrome until hovered.
fn sidebar_button(
    key: &str,
    label: &str,
    glyph_icon: &'static Icon,
    size: f32,
    palette: &Palette,
) -> El {
    snappy(
        el().key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .size(size, size)
            .radius(RADIUS)
            .center()
            .hover_fill(palette.row_hover)
            .hover_group()
            .child(
                glyph(glyph_icon, 16.0, icon_ink(palette)).group_color(palette.sidebar_foreground),
            ),
    )
}

/// `HistoryNavigationButton`: a 28-point ghost `←` / `→` with a 14-point arrow, dimmed to 64%
/// while its stack is empty.
fn history_button(app: &App, back: bool, palette: &Palette) -> El {
    let (key, label, arrow) = if back {
        ("sidebar/back", "Go back", &icons::ARROW_LEFT)
    } else {
        ("sidebar/forward", "Go forward", &icons::ARROW_RIGHT)
    };
    let control = el()
        .key(key)
        .role("button")
        .label(label)
        .size(CONTROL_SIZE, CONTROL_SIZE)
        .radius(RADIUS)
        .center();
    if !app.can_navigate(back) {
        return control
            .disabled(true)
            .opacity(0.64)
            .child(glyph(arrow, 14.0, icon_ink(palette)));
    }
    parts::tooltip(
        snappy(
            control
                .hover_fill(palette.row_hover)
                .hover_group()
                .on_press(move |app: &mut App| app.navigate_history(back))
                .child(
                    glyph(arrow, 14.0, icon_ink(palette)).group_color(palette.sidebar_foreground),
                ),
        ),
        label,
        Some(if back { "Ctrl [" } else { "Ctrl ]" }),
    )
}

/// Where the header's controls end: the toggle, the wordmark and the history arrows, after the
/// window's control inset.
fn controls_end(titlebar_inset: f32) -> f32 {
    super::titlebar_lead(titlebar_inset, CONTROLS_LEFT + 1.0) + CONTROL_SIZE + CONTROL_GAP - 1.0
        + BRAND_WIDTH
        + 4.0
        + 2.0 * CONTROL_SIZE
}

/// `SidebarChromeHeader`: the toggle at the window's control inset, the wordmark, then the
/// history arrows beside it and, in the badge mode, the Rust badge where it fits: like the web's
/// pill, it stays hidden when the arrows leave no room.
fn wordmark(app: &App, palette: &Palette, titlebar_inset: f32, badge: bool) -> El {
    let room = app.sidebar_width() - EDGE - (12.0 - EDGE) - controls_end(titlebar_inset);
    let badge = (badge && room >= stage_backdrop::BADGE_ROOM)
        .then(|| el().pl(8.0).child(stage_backdrop::edition_badge(palette)));
    row()
        .key("sidebar/top")
        .h(metrics::TOPBAR_HEIGHT)
        .pl(super::titlebar_lead(titlebar_inset, CONTROLS_LEFT + 1.0))
        .pr(12.0 - EDGE)
        .gap(CONTROL_GAP - 1.0)
        .center_y()
        .window_drag()
        .child(parts::tooltip(
            sidebar_button(
                "sidebar/toggle",
                "Hide sidebar",
                &icons::PANEL_LEFT_CLOSE,
                CONTROL_SIZE,
                palette,
            )
            .on_press(App::hide_sidebar),
            "Hide sidebar",
            Some("Ctrl B"),
        ))
        .child(
            row()
                .gap(4.0)
                .center_y()
                .child(parts::tooltip(
                    row()
                        .key("sidebar/brand")
                        .role("img")
                        .label("R3")
                        .h(28.0)
                        .gap(6.0)
                        .center_y()
                        .child(glyph(&icons::R3_MARK, 16.0, palette.foreground))
                        .child(text("R3").font(type_::BRAND).color(palette.foreground)),
                    crate::view::onboarding::UNOFFICIAL,
                    None,
                ))
                .child(
                    row()
                        .key("sidebar/history")
                        .center_y()
                        .child(history_button(app, true, palette))
                        .child(history_button(app, false, palette)),
                )
                .children(badge),
        )
}

/// `SidebarThreadHeader`: the search field and, beside it rather than inside it, the Add project
/// and New thread buttons: a button never nests another.
fn search(palette: &Palette) -> El {
    let open_palette = parts::tooltip(
        snappy(
            row()
                .key("sidebar/search")
                .role("button")
                .label("Search threads and commands")
                .on_press(|app: &mut App| app.open_overlay(Overlay::Palette))
                .h(32.0)
                .grow(1.0)
                .min_w(0.0)
                .px(8.0)
                .gap(8.0)
                .center_y()
                .radius(RADIUS)
                .hover_fill(palette.row_hover)
                .hover_group()
                .child(
                    glyph(&icons::SEARCH, 16.0, icon_ink(palette))
                        .group_color(palette.sidebar_foreground),
                )
                .child(
                    text("Search")
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(palette.muted)
                        .group_color(palette.sidebar_foreground)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        ),
        "Search threads and commands",
        Some("Ctrl K"),
    );
    row()
        .key("sidebar/search-bar")
        .padding(INSET)
        .pr(INSET - EDGE)
        .gap(4.0)
        .center_y()
        .child(open_palette)
        .child(
            // Nightly's project scope trigger (`Projects`, a folder glyph); its Add project entry
            // is the one this client has, so the trigger opens it.
            parts::tooltip(
                sidebar_button(
                    "sidebar/add-project",
                    "Projects",
                    &icons::FOLDER,
                    CONTROL_SIZE,
                    palette,
                )
                .on_press(|app: &mut App| app.toggle_overlay(Overlay::AddProject)),
                "Projects",
                None,
            ),
        )
        .child(parts::tooltip(
            sidebar_button(
                "sidebar/new-thread",
                "New thread",
                &icons::SQUARE_PEN,
                CONTROL_SIZE,
                palette,
            )
            .on_press(App::new_thread),
            "New thread",
            Some("Ctrl N"),
        ))
}

/// Which shelf a row sits on: what its hover offers and how it rests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelf {
    /// Pinned, the inbox and Working: hover offers Settle.
    Active,
    /// Snoozed: quiet, its wake in the corner; hover offers Wake.
    Snoozed,
    /// Settled: quiet until hovered, which offers Un-settle.
    Settled,
}

/// `TOP_STATUS_ICONS` and `runStatus`'s tones: the glyph and ink of a card's status.
fn top_status(item: &SidebarRow, palette: &Palette) -> Option<(&'static Icon, Color)> {
    Some(match item.status {
        RowStatus::Working => (&icons::CIRCLE_DASHED, palette.info),
        RowStatus::Waiting => (&icons::CIRCLE_DOT_DASHED, palette.muted),
        // `text-indigo-600 dark:text-indigo-300`.
        RowStatus::Approval if item.meta == "Input" => (
            &icons::MESSAGE_CIRCLE_QUESTION,
            srgb(if palette.dark { 0xa5_b4fc } else { 0x4f_46e5 }),
        ),
        RowStatus::Approval => (&icons::SHIELD_QUESTION, palette.warning),
        RowStatus::Done => (&icons::CIRCLE_CHECK, palette.success),
        RowStatus::Failed => (&icons::CIRCLE_ALERT, palette.error),
        RowStatus::Idle => return None,
    })
}

/// The card's status slot at rest: a coloured glyph and word, a Working or Waiting status with
/// its live duration (`Working 7s`, `Waiting 4m`), or the quiet age.
fn status_slot(app: &App, item: &SidebarRow, palette: &Palette) -> El {
    let Some((glyph_icon, ink)) = top_status(item, palette) else {
        return text(item.meta.clone())
            .font(palette.ui(type_::SMALL))
            .color(palette.secondary);
    };
    let mut slot = row()
        .key(format!("thread/{}/status", item.thread_id))
        .h(20.0)
        .gap(4.0)
        .center_y()
        .child(glyph(glyph_icon, 14.0, ink))
        .child(
            text(item.meta.clone())
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(ink),
        );
    if let Some(since) = item.status_since {
        slot = slot.child(
            text(format_working_duration(app.now_ms - since))
                .key(format!("thread/{}/duration", item.thread_id))
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(ink),
        );
    }
    slot
}

/// One of a row's hover controls: no chrome, muted ink that turns to the foreground on hover.
fn row_control(key: String, label: &str) -> El {
    snappy(
        row()
            .key(key)
            .role("button")
            .label(label.to_owned())
            .h_full()
            .px(6.0)
            .gap(4.0)
            .center_y()
            .radius(RADIUS)
            .hover_group(),
    )
}

/// The card's hover controls (`SidebarThreadRow`'s status slot): the Snooze clock, which opens
/// the wakes, and `✓ Settle`.
fn hover_controls(item: &SidebarRow, snooze_open: bool, palette: &Palette) -> El {
    let ink = palette.muted;
    let mut group = row().h_full().center_y();
    if item.has_unsent_draft {
        group = group.child(discard_draft(item, palette));
    }
    if item.can_snooze {
        let thread_id = item.thread_id.clone();
        group = group.child(parts::tooltip(
            row_control(format!("thread/{}/snooze", item.thread_id), "Snooze thread")
                .has_popup(HasPopup::Menu)
                .expanded(snooze_open)
                .on_press(move |app: &mut App| app.toggle_snooze_menu(&thread_id))
                .child(glyph(&icons::CLOCK, 12.0, ink).group_color(palette.foreground)),
            "Snooze thread",
            None,
        ));
    }
    let thread_id = item.thread_id.clone();
    group.child(parts::tooltip(
        row_control(format!("thread/{}/settle", item.thread_id), "Settle thread")
            .on_press(move |app: &mut App| app.set_settled(&thread_id, true))
            .child(glyph(&icons::CHECK, 14.0, ink).group_color(palette.foreground))
            .child(
                text("Settle")
                    .font(palette.ui(type_::SMALL))
                    .color(ink)
                    .group_color(palette.foreground),
            ),
        "Settle thread",
        Some("Ctrl Shift S"),
    ))
}

/// A draft row's `Discard draft` (`XIcon`): puts the thread's unsent draft away.
fn discard_draft(item: &SidebarRow, palette: &Palette) -> El {
    let thread_id = item.thread_id.clone();
    parts::tooltip(
        row_control(
            format!("thread/{}/discard-draft", item.thread_id),
            "Discard draft",
        )
        .on_press(move |app: &mut App| app.discard_draft(&thread_id))
        .child(glyph(&icons::X, 14.0, palette.muted).group_color(palette.foreground)),
        "Discard draft",
        None,
    )
}

/// The unsent draft pen (`draftPenClassName`: `size-3` in the warning ink), before the project
/// icon of a row whose thread holds a draft while another thread is open.
fn draft_pen(item: &SidebarRow, palette: &Palette) -> Option<El> {
    item.has_unsent_draft.then(|| {
        parts::tooltip(
            glyph(&icons::SQUARE_PEN, 12.0, palette.warning)
                .key(format!("{DRAFT_INDICATOR}/{}", item.thread_id))
                .role("img")
                .label("Unsent draft"),
            "Unsent draft",
            None,
        )
    })
}

/// The hover controls at rest: pinned out of flow over the status slot, on a backing of the
/// row's own surface, so the frame the pointer arrives in already paints them.
fn hover_actions(item: &SidebarRow, palette: &Palette) -> El {
    let surface = if item.selected {
        palette.row_active
    } else {
        palette.row_hover
    };
    el().pin(None, Some(0.0), Some(-4.0), Some(0.0))
        .fill(palette.sidebar)
        .group_opacity(0.0, 1.0)
        .group_motion(
            Curve::tween(0.15, Easing::EASE_IN_OUT),
            Curve::tween(0.15, Easing::EASE_IN_OUT),
        )
        .child(hover_controls(item, false, palette).pl(8.0).fill(surface))
}

/// The inline title editor (`ThreadRenameInput`): it takes focus through its model
/// ([`App::start_rename`]) with the title selected; Enter saves,
/// Escape keeps the old title, and leaving the field saves too.
fn rename_field(app: &App, palette: &Palette) -> El {
    let draft = &app.sidebar_ui.rename_draft;
    let field = TextInput::new(draft)
        .label("Thread title")
        .plain()
        .width(None)
        .height(20.0)
        .text_style(type_::BODY_MEDIUM)
        .on_edit(|app: &mut App| &mut app.sidebar_ui.rename_draft)
        .on_submit(|app: &mut App, _: &mut Tx| app.commit_rename())
        .on_blur(|app: &mut App, _: &mut Tx| app.commit_rename())
        .on_key(|app: &mut App, event: &rune::KeyEvent, _: &mut Tx| {
            let escape = event.key == Key::Escape;
            if escape {
                app.cancel_rename();
            }
            escape
        })
        .build(&palette.kit());
    row()
        .key("sidebar/rename")
        .h(20.0)
        .grow(1.0)
        .min_w(0.0)
        .radius(metrics::RADIUS_SM)
        .fill(palette.card)
        .border(
            1.0,
            if draft.focused {
                palette.foreground
            } else {
                palette.input
            },
        )
        .center_y()
        .child(field)
}

/// A row's project mark (`ProjectFavicon`): the project's own icon once the server has served
/// it, its monogram until then, and a dashed square for a thread whose project is gone.
fn project_mark(app: &App, item: &SidebarRow, palette: &Palette) -> El {
    match (item.workspace_root.as_deref(), app.favicons.as_deref()) {
        (Some(root), Some(cache)) => {
            crate::favicons::project_icon(cache, root, &item.badge, 16.0, palette)
        }
        (Some(_), None) => monogram(&item.badge, palette),
        (None, _) => crate::favicons::no_project_icon(16.0, palette),
    }
}

/// The card's top line: the project's icon and how the list names it (its repository), the
/// pin, then the status slot. While the card is hovered (or its Snooze menu is open) the hover
/// controls take the slot's place in the line, as the web's `static` swap does, so the name
/// ends in an ellipsis before them instead of running under them.
fn row_top(
    app: &App,
    item: &SidebarRow,
    revealed: bool,
    snooze_open: bool,
    palette: &Palette,
) -> El {
    let mut top = row()
        .key(format!("thread/{}/top", item.thread_id))
        .h(20.0)
        .gap(6.0)
        .center_y()
        .children(draft_pen(item, palette))
        .child(project_mark(app, item, palette))
        .child(
            text(item.repo_slug.clone())
                .key(format!("thread/{}/project", item.thread_id))
                .font(palette.ui(type_::SMALL))
                .color(palette.secondary)
                .truncate()
                .shrink()
                .min_w(0.0),
        );
    // Beside the name, not the status: hover's Settle takes the status slot's place.
    if item.is_pinned {
        top = top.child(pin_mark(item, palette));
    }
    top = top.child(el().grow(1.0).h(1.0));
    if revealed {
        top.child(
            el().pin(None, Some(0.0), Some(0.0), Some(0.0))
                .opacity(0.0)
                .a11y_hidden()
                .child(status_slot(app, item, palette)),
        )
        .child(
            hover_controls(item, snooze_open, palette)
                .key(format!("thread/{}/hover-actions", item.thread_id))
                .mr(-4.0),
        )
    } else {
        top.child(status_slot(app, item, palette))
    }
}

/// The pin a pinned row shows (`PinIcon`, muted at 65%).
fn pin_mark(item: &SidebarRow, palette: &Palette) -> El {
    glyph(&icons::PIN, 12.0, palette.muted.alpha(0.65))
        .key(format!("thread/{}/pinned", item.thread_id))
        .label("Pinned")
}

/// The card's title: lighter while the row recedes.
fn row_title(title: &str, recede: bool, palette: &Palette) -> El {
    text(title.to_owned())
        .font(palette.ui(if recede {
            type_::BODY
        } else {
            type_::BODY_MEDIUM
        }))
        .color(if recede {
            palette.foreground.alpha(0.75)
        } else {
            palette.foreground
        })
        .group_color(palette.foreground)
        .truncate()
        .grow(1.0)
        .min_w(0.0)
}

/// `EnvironmentMachineIcon`: the machine the environment says it is; a server by default.
pub(crate) fn machine_icon(kind: Option<EnvironmentMachineKind>) -> &'static Icon {
    match kind {
        Some(EnvironmentMachineKind::Laptop) => &LAPTOP,
        Some(EnvironmentMachineKind::Desktop) => &icons::MONITOR,
        Some(EnvironmentMachineKind::Cloud) => &icons::CLOUD,
        Some(EnvironmentMachineKind::MacMini) => &icons::MAC_MINI,
        Some(EnvironmentMachineKind::MacStudio) => &icons::MAC_STUDIO,
        Some(EnvironmentMachineKind::Server | EnvironmentMachineKind::Linux) | None => &SERVER,
    }
}

/// A pull request state's glyph and tone (`PULL_REQUEST_STATE_PRESENTATION`): emerald open,
/// zinc draft, red closed, violet merged; muted until a snapshot says.
pub(crate) fn pull_request_tone(
    state: Option<PullRequestState>,
    palette: &Palette,
) -> (&'static Icon, Color) {
    let dark = palette.dark;
    match state {
        Some(PullRequestState::Open) => (
            &icons::GIT_PULL_REQUEST_ARROW,
            if dark {
                srgba(0x6e_e7b7, 0.9)
            } else {
                srgb(0x05_9669)
            },
        ),
        Some(PullRequestState::Draft) => (
            &icons::GIT_PULL_REQUEST_DRAFT,
            if dark {
                srgba(0xa1_a1aa, 0.8)
            } else {
                srgb(0x71_717a)
            },
        ),
        Some(PullRequestState::Merged) => (
            &icons::GIT_MERGE,
            if dark {
                srgba(0xc4_b5fd, 0.9)
            } else {
                srgb(0x7c_3aed)
            },
        ),
        Some(PullRequestState::Closed) => (
            &icons::GIT_PULL_REQUEST_CLOSED,
            if dark {
                srgba(0xfc_a5a5, 0.9)
            } else {
                srgb(0xdc_2626)
            },
        ),
        None => (&icons::GIT_PULL_REQUEST_ARROW, palette.muted),
    }
}

/// The pull request badge (`ThreadLinkBadge`): a 12-point glyph and the `text-xs` text 2 points
/// after it, in the state's tone. One pull request reads its number; several read `+N` in their
/// combined state, and one stack its layer count beside the layers glyph.
fn pull_request_badge(thread_id: &str, pull: RowPullRequest, palette: &Palette) -> El {
    let (state_glyph, ink) = pull_request_tone(pull.state(), palette);
    let state = match pull.state() {
        Some(PullRequestState::Open) => "open",
        Some(PullRequestState::Draft) => "draft",
        Some(PullRequestState::Merged) => "merged",
        Some(PullRequestState::Closed) => "closed",
        None => "status pending",
    };
    let (glyph_icon, label) = match pull {
        RowPullRequest::Single { number, .. } => (state_glyph, format!("PR #{number}, {state}")),
        RowPullRequest::Many { count, .. } => (
            state_glyph,
            format!("{count} linked pull requests, {state}"),
        ),
        RowPullRequest::Stack { layers, .. } => (
            &icons::LAYERS,
            format!("Stack of {layers} pull requests, {state}"),
        ),
    };
    row()
        .key(format!("thread/{thread_id}/pull-request"))
        .label(label)
        .h(16.0)
        .gap(2.0)
        .center_y()
        .child(glyph(glyph_icon, 12.0, ink))
        .child(text(pull.text()).font(palette.ui(type_::SMALL)).color(ink))
}

/// The running subagents badge (`subagentsBadge`): the bot in the muted icon ink, then the
/// count in the secondary label.
fn subagents_badge(item: &SidebarRow, palette: &Palette) -> Option<El> {
    let count = item.running_subagents;
    (count > 0).then(|| {
        row()
            .key(format!("thread/{}/subagents", item.thread_id))
            .role("img")
            .label(if count == 1 {
                "1 subagent running".to_owned()
            } else {
                format!("{count} subagents running")
            })
            .help(if count == 1 {
                "1 subagent running".to_owned()
            } else {
                format!("{count} subagents running")
            })
            .h(16.0)
            .gap(4.0)
            .center_y()
            .child(glyph(&icons::BOT, 14.0, palette.icon_muted))
            .child(
                text(count.to_string())
                    .font(palette.ui(type_::SMALL))
                    .color(palette.secondary),
            )
    })
}

/// The card's bottom line (`environment:wide`, a spacer, `subagents`, `pullRequest`, `agents`):
/// the machine and its label, then the running subagents, the pull request and the provider's
/// mark at the end.
fn meta_line(app: &App, item: &SidebarRow, palette: &Palette) -> El {
    let mut line = row()
        .key(format!("thread/{}/meta", item.thread_id))
        .h(16.0)
        .mt(2.0)
        .gap(6.0)
        .center_y()
        .child(glyph(
            machine_icon(item.environment_machine),
            14.0,
            icon_ink(palette),
        ))
        .child(
            text(item.environment_label.clone())
                .font(palette.ui(type_::SMALL))
                .color(palette.secondary)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(el().grow(1.0).h(1.0))
        .children(subagents_badge(item, palette));
    if let Some(pull) = item.pull_request {
        line = line.child(pull_request_badge(&item.thread_id, pull, palette));
    }
    let provider = item.provider_instance.as_deref().and_then(|instance| {
        app.vm
            .settings
            .providers
            .iter()
            .find(|provider| provider.instance_id == instance)
    });
    if let Some(provider) = provider {
        line = line.child(
            el().key(format!("thread/{}/provider", item.thread_id))
                .label(provider.label().to_owned())
                .opacity(0.6)
                .child(provider_mark(provider, 14.0, palette)),
        );
    }
    line
}

/// What a row's menu, rename and confirmation stand at.
struct RowState<'a> {
    menu: Option<&'a ThreadMenu>,
    renaming: bool,
    confirming: bool,
}

impl<'a> RowState<'a> {
    fn of(app: &'a App, item: &SidebarRow) -> Self {
        let ui = &app.sidebar_ui;
        Self {
            menu: ui
                .menu
                .as_ref()
                .filter(|menu| menu.thread_id == item.thread_id),
            renaming: ui
                .renaming
                .as_ref()
                .is_some_and(|renaming| renaming.thread_id == item.thread_id),
            confirming: ui
                .confirm
                .as_ref()
                .is_some_and(|pending| pending.thread_id == item.thread_id),
        }
    }

    fn snooze_open(&self) -> bool {
        self.menu.is_some_and(|menu| menu.snooze_only)
    }
}

/// The row's press surface, shared by cards and slim rows: it opens the thread, a double-click
/// renames it, a right-click opens its menu at the pointer; its fill follows the selection.
fn row_surface(item: &SidebarRow, state: &RowState<'_>, content: El, palette: &Palette) -> El {
    let thread_id = item.thread_id.clone();
    let (menu_id, rename_id, rename_title) =
        (thread_id.clone(), thread_id.clone(), item.title.clone());
    let mut surface = snappy(
        el().key(format!("thread/{}", item.thread_id))
            .role("button")
            .label(item.title.clone())
            .w_full()
            .radius(RADIUS)
            .hover_group()
            .on_press(move |app: &mut App| {
                app.sidebar_ui.preview = None;
                app.select_thread(&thread_id);
            })
            .on_double_press(move |app: &mut App| app.start_rename(&rename_id, &rename_title))
            .on_secondary_press_local(move |app: &mut App, point, _: &mut Tx| {
                app.open_thread_menu(&menu_id, Some((point.x, point.y)));
            })
            .child(content.w_full()),
    );
    // A right-click's menu hangs from the point it was opened at.
    if let Some((x, y)) = state.menu.and_then(|menu| menu.at) {
        surface = surface.child(
            el().key(format!("thread/{}/menu-point", item.thread_id))
                .absolute(x, y)
                .size(1.0, 0.0)
                .a11y_hidden(),
        );
    }
    if item.selected {
        surface = surface.fill(palette.row_active);
        if !palette.dark {
            surface = surface.border(1.0, palette.sidebar_border.alpha(0.7));
        }
    } else if state.menu.is_some() || state.confirming {
        surface = surface.fill(palette.row_hover);
    } else if item.has_unsent_draft {
        // `draftSurfaceClassName`: `bg-warning/4 hover:bg-warning/8`.
        surface = surface
            .fill(palette.warning.alpha(0.04))
            .hover_fill(palette.warning.alpha(0.08));
    } else {
        surface = surface.hover_fill(palette.row_hover);
    }
    surface
}

/// A thread card (`SidebarThreadRow`, the default card layout) on Pinned, the inbox and Working:
/// the project and the status or time, the title, then the environment, running subagents, the
/// pull request and the provider. A row with nothing new for the user recedes to a lighter title
/// that comes back on hover, and a working one also dims. Hover offers Snooze and Settle;
/// right-click opens its menu, and a double-click renames it in place.
fn thread_row(app: &App, item: &SidebarRow, shelf: Shelf, palette: &Palette) -> El {
    if shelf != Shelf::Active {
        return slim_row(app, item, shelf, palette);
    }
    let state = RowState::of(app, item);
    let recede = !item.selected
        && !item.needs_attention
        && matches!(
            item.status,
            RowStatus::Working | RowStatus::Waiting | RowStatus::Idle
        );
    let hovered = app.sidebar_ui.hovered.as_deref() == Some(item.thread_id.as_str());
    let revealed = !state.renaming && (hovered || state.snooze_open());
    let mut top = row_top(app, item, revealed, state.snooze_open(), palette);
    if !state.renaming && !revealed {
        top = top.child(hover_actions(item, palette));
    }
    let title = if state.renaming {
        rename_field(app, palette)
    } else {
        row_title(&item.title, recede, palette)
    };
    let mut card = col()
        .px(ROW_INSET)
        .py(INSET)
        .child(top)
        .child(row().h(20.0).mt(4.0).center_y().child(title))
        .child(meta_line(app, item, palette));
    if recede && item.status == RowStatus::Working {
        card = card.group_opacity(0.7, 1.0);
    }
    let hover_id = item.thread_id.clone();
    let surface = row_surface(item, &state, card, palette).on_hover_change(
        move |app: &mut App, inside: bool, _: &mut Tx| {
            if inside {
                app.sidebar_ui.hover_row(&hover_id);
            }
            let hovered = &mut app.sidebar_ui.hovered;
            if inside {
                *hovered = Some(hover_id.clone());
            } else if hovered.as_deref() == Some(hover_id.as_str()) {
                *hovered = None;
            }
        },
    );
    // `py-0.5` around each card, inside the list's 1-point gap.
    glide(hover_card_trigger(
        el().w_full()
            .pl(INSET)
            .pr(INSET - EDGE)
            .py(2.0)
            .child(surface),
        &item.thread_id,
    ))
}

/// A one-line row (`SidebarThreadRow`'s `slim` variant) on the Snoozed and Settled shelves: the
/// project icon at 40% until hovered, the title in the secondary label, then the slot: when a
/// snoozed thread wakes, in the info ink after an alarm clock, or when a settled one settled.
/// Hover swaps the slot for Wake (`AlarmClockOff`) or Un-settle (`Undo2`).
fn slim_row(app: &App, item: &SidebarRow, shelf: Shelf, palette: &Palette) -> El {
    let state = RowState::of(app, item);
    let quiet = !item.selected;
    let title = if state.renaming {
        rename_field(app, palette)
    } else {
        text(item.title.clone())
            .font(palette.ui(type_::BODY))
            .color(if quiet {
                palette.secondary
            } else {
                palette.foreground
            })
            .group_color(palette.foreground)
            .truncate()
            .grow(1.0)
            .min_w(0.0)
    };
    let mark = el()
        .group_opacity(if quiet { 0.4 } else { 1.0 }, 1.0)
        .group_motion(TRANSITION, TRANSITION)
        .child(project_mark(app, item, palette));
    let mut line = row()
        .h(36.0)
        .px(ROW_INSET)
        .gap(10.0)
        .center_y()
        .children(draft_pen(item, palette))
        .child(mark)
        .child(title);
    if item.is_pinned {
        line = line.child(pin_mark(item, palette));
    }
    let rest = if shelf == Shelf::Snoozed {
        row()
            .gap(4.0)
            .center_y()
            .child(glyph(&icons::ALARM_CLOCK, 12.0, palette.info))
            .child(
                text(item.meta.clone())
                    .font(palette.ui(type_::SMALL))
                    .color(palette.info),
            )
    } else {
        text(item.meta.clone())
            .font(palette.ui(type_::SMALL))
            .color(palette.secondary)
    };
    let mut slot = row()
        .key(format!("thread/{}/slot", item.thread_id))
        .h(24.0)
        .min_w(32.0)
        .center_y()
        .justify_end()
        .child(
            rest.group_opacity(1.0, 0.0)
                .group_motion(TRANSITION, TRANSITION),
        );
    if !state.renaming {
        slot = slot.child(slim_action(item, shelf, palette));
    }
    line = line.child(slot);
    let hover_id = item.thread_id.clone();
    let surface = row_surface(item, &state, line, palette).on_hover_change(
        move |app: &mut App, inside: bool, _: &mut Tx| {
            if inside {
                app.sidebar_ui.hover_row(&hover_id);
            }
        },
    );
    glide(hover_card_trigger(
        el().w_full().pl(INSET).pr(INSET - EDGE).child(surface),
        &item.thread_id,
    ))
}

/// The slim row's hover control over its slot: Wake on the Snoozed shelf, Un-settle on Settled.
fn slim_action(item: &SidebarRow, shelf: Shelf, palette: &Palette) -> El {
    let ink = palette.muted;
    let thread_id = item.thread_id.clone();
    let control = if shelf == Shelf::Snoozed {
        parts::tooltip(
            row_control(
                format!("thread/{}/unsnooze", item.thread_id),
                "Wake thread now",
            )
            .on_press(move |app: &mut App| app.wake_thread(&thread_id))
            .child(glyph(&icons::ALARM_CLOCK_OFF, 12.0, ink).group_color(palette.foreground)),
            "Wake thread now",
            None,
        )
    } else {
        parts::tooltip(
            row_control(
                format!("thread/{}/unsettle", item.thread_id),
                "Un-settle thread",
            )
            .on_press(move |app: &mut App| app.set_settled(&thread_id, false))
            .child(glyph(&icons::UNDO_2, 14.0, ink).group_color(palette.foreground)),
            "Un-settle thread",
            None,
        )
    };
    el().pin(None, Some(0.0), Some(-4.0), Some(0.0))
        .group_opacity(0.0, 1.0)
        .group_motion(
            Curve::tween(0.15, Easing::EASE_IN_OUT),
            Curve::tween(0.15, Easing::EASE_IN_OUT),
        )
        .child(control)
}

/// `SharedTooltip`'s open delay: a row's hover card shows once the pointer rests on it.
const HOVER_CARD_OPEN: std::time::Duration = std::time::Duration::from_millis(600);
/// How long the pointer may be between rows before the card closes, so a move to the next row
/// glides the open card there instead.
const HOVER_CARD_LEAVE: std::time::Duration = std::time::Duration::from_millis(120);
/// `HOVER_CARD_CLASS_NAME`'s `max-w-80`.
const HOVER_CARD_WIDTH: f32 = 320.0;
/// `LINKED_ITEMS_PREVIEW_LIMIT`: the pull requests the card lists before `+N more`.
const HOVER_CARD_PULL_REQUESTS: usize = 8;
/// The card's `text-xs`, and its title's `leading-tight` medium.
const CARD_TEXT: TextStyle = TextStyle::new(12.0, 400.0).lh(16.0);
const CARD_TITLE: TextStyle = TextStyle::new(12.0, 500.0).lh(15.0);
/// `text-3xs`: a chain's `stack · N` tag.
const CARD_TAG: TextStyle = TextStyle::new(10.0, 400.0).lh(12.0);

/// A list entry whose resting pointer opens its thread's hover card (`ThreadHoverCardTrigger`).
fn hover_card_trigger(entry: El, thread_id: &str) -> El {
    let thread_id = thread_id.to_owned();
    entry
        .on_hover_change(move |app: &mut App, inside: bool, tx: &mut Tx| {
            tx.local_only();
            let ui = &mut app.sidebar_ui;
            if inside {
                if ui.can_preview() {
                    ui.preview = Some(thread_id.clone());
                }
            } else if ui.preview.as_deref() == Some(thread_id.as_str()) {
                ui.preview = None;
            }
        })
        .hover_delays(HOVER_CARD_OPEN, HOVER_CARD_LEAVE)
}

/// One `icon  words` line of the card (`grid gap-1.5`, the words at 75%).
fn card_line(glyph_el: El, words: El) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(glyph_el)
        .child(words)
}

fn card_words(words: String, palette: &Palette) -> El {
    text(words)
        .font(palette.ui(CARD_TEXT))
        .color(palette.foreground.alpha(0.75))
        .truncate()
        .shrink()
        .min_w(0.0)
}

/// `formatWorktreePathForDisplay`: the worktree folder's own name.
fn worktree_name(path: &str) -> String {
    let trimmed = path.trim().replace('\\', "/");
    let trimmed = trimmed.trim_end_matches('/');
    trimmed
        .rsplit('/')
        .next()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(trimmed)
        .to_owned()
}

/// One pull request of the card's footer (`LinkedPullRequestMiniListItem`).
fn card_pull_request(
    line: &t3_client_runtime::view_model::pull_requests::PullRequestLine,
    palette: &Palette,
) -> El {
    let (state_icon, tone) = pull_request_tone(line.state, palette);
    let mut item = row()
        .key(format!("sidebar/hover-card/pr/{}", line.number))
        .w_full()
        .min_w(0.0)
        .pl(f32::from(u8::try_from(line.depth.min(3)).unwrap_or(3)) * 12.0)
        .gap(8.0)
        .center_y()
        .child(
            glyph(state_icon, 12.0, tone)
                .key(format!("sidebar/hover-card/pr/{}/state", line.number)),
        )
        .child(
            text(format!("#{}", line.number))
                .font(palette.ui(CARD_TEXT.mono()))
                .color(palette.muted)
                .font_features([(*b"tnum", 1)]),
        )
        .child(card_words(line.title.clone(), palette).grow(1.0));
    if let Some(stack) = line.stack {
        let kind = match stack.kind {
            t3_client_runtime::view_model::pull_requests::ChainKind::Native => "stack",
            t3_client_runtime::view_model::pull_requests::ChainKind::Derived => "chain",
        };
        item = item.child(
            text(format!("{kind} · {}", stack.size))
                .key(format!("sidebar/hover-card/pr/{}/stack", line.number))
                .font(palette.ui(CARD_TAG))
                .color(palette.muted)
                .pl(4.0),
        );
    }
    item
}

/// The card's footer (`ThreadPullRequestsMiniList`): the first eight linked pull requests under a
/// hairline, chains tagged, then `+N more`.
fn card_pull_requests(
    lines: &[t3_client_runtime::view_model::pull_requests::PullRequestLine],
    palette: &Palette,
) -> Option<El> {
    if lines.is_empty() {
        return None;
    }
    let hidden = lines.len().saturating_sub(HOVER_CARD_PULL_REQUESTS);
    let mut list = col()
        .key("sidebar/hover-card/pull-requests")
        .w_full()
        .min_w(0.0)
        .pt(8.0)
        .pl(2.0)
        .gap(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], palette.border.alpha(0.6))
        .children(
            lines
                .iter()
                .take(HOVER_CARD_PULL_REQUESTS)
                .map(|line| card_pull_request(line, palette)),
        );
    if hidden > 0 {
        list = list.child(
            text(format!("+{hidden} more"))
                .key("sidebar/hover-card/more")
                .font(palette.ui(CARD_TEXT))
                .color(palette.muted)
                .px(4.0)
                .pt(4.0),
        );
    }
    Some(list)
}

/// What the card reads off the thread's shell that the row does not carry.
struct CardFacts {
    branch: Option<String>,
    worktree: Option<String>,
    model: Option<String>,
    pull_requests: Vec<t3_client_runtime::view_model::pull_requests::PullRequestLine>,
}

fn card_facts(app: &App, thread_id: &str) -> Option<CardFacts> {
    use t3_contracts::base::WireString as _;
    let providers = &app.vm.settings.providers;
    app.store.read(|state| {
        let thread = state.thread_or_archived(thread_id)?;
        let model = t3_client_runtime::commands::ModelSelection::from_wire(&thread.model_selection)
            .map(|selection| {
                providers
                    .iter()
                    .find(|provider| provider.instance_id == selection.instance_id)
                    .and_then(|provider| {
                        let model = provider
                            .models
                            .iter()
                            .find(|model| model.slug == selection.model)?;
                        Some(crate::view::model_picker::trigger_name(provider, model))
                    })
                    .unwrap_or(selection.model)
            });
        Some(CardFacts {
            branch: thread
                .branch
                .as_ref()
                .map(|branch| branch.as_str().to_owned()),
            worktree: thread
                .worktree_path
                .as_ref()
                .map(|path| worktree_name(path.as_str())),
            model,
            pull_requests: t3_client_runtime::view_model::pull_requests::list_lines(thread),
        })
    })
}

/// `SidebarThreadTooltip` in `ThreadHoverCard`: the full title, the project, the machine, the
/// branch, the worktree and the model, then the linked pull requests (the first eight, chains
/// tagged, `+N more`), floating `sideOffset` 4 right of the row. It glides from row to row: its
/// anchor slides on a 150 ms spring to each row the pointer reaches while it is open, and rests
/// (no frames) once there.
pub fn hover_card(app: &App, row_rect: [f32; 4], palette: &Palette) -> Option<[El; 2]> {
    let thread_id = app.sidebar_ui.preview.as_deref()?;
    if !app.sidebar_ui.can_preview() {
        return None;
    }
    let (item, _) = find_row(&app.vm.sidebar, thread_id)?;
    let facts = card_facts(app, thread_id)?;
    let icon_ink = palette.muted;
    let project = match (item.workspace_root.as_deref(), app.favicons.as_deref()) {
        (Some(root), Some(cache)) => {
            crate::favicons::project_icon(cache, root, &item.badge, 12.0, palette)
        }
        _ => crate::favicons::no_project_icon(12.0, palette),
    };
    let mut lines = col()
        .key("sidebar/hover-card/lines")
        .w_full()
        .min_w(0.0)
        .pl(2.0)
        .gap(6.0)
        .child(card_line(
            project,
            card_words(item.repo_slug.clone(), palette),
        ))
        .child(card_line(
            glyph(machine_icon(item.environment_machine), 12.0, icon_ink),
            card_words(item.environment_label.clone(), palette),
        ));
    if let Some(branch) = facts.branch {
        lines = lines.child(card_line(
            glyph(&icons::GIT_BRANCH, 12.0, icon_ink),
            card_words(branch, palette).elide_middle(),
        ));
    }
    if let Some(worktree) = facts.worktree {
        lines = lines.child(card_line(
            glyph(&icons::FOLDER_GIT_2, 12.0, icon_ink),
            card_words(worktree, palette).elide_middle(),
        ));
    }
    let provider = item.provider_instance.as_deref().and_then(|instance| {
        app.vm
            .settings
            .providers
            .iter()
            .find(|provider| provider.instance_id == instance)
    });
    if let (Some(provider), Some(model)) = (provider, facts.model) {
        lines = lines.child(card_line(
            el().opacity(0.6)
                .child(provider_mark(provider, 12.0, palette)),
            card_words(model, palette),
        ));
    }
    let mut card = col()
        .key("sidebar/hover-card")
        .role("tooltip")
        .label(item.title.clone())
        .max_w(HOVER_CARD_WIDTH)
        .px(12.0)
        .py(12.0)
        .gap(8.0)
        .radius(metrics::RADIUS_MD)
        .fill(palette.popover.alpha(0.836))
        .backdrop_blur(12.0)
        .border(1.0, palette.wash(0.1))
        .shadow(12.0, 24.0, Color::BLACK.alpha(0.25))
        .child(
            text(item.title.clone())
                .key("sidebar/hover-card/title")
                .font(palette.ui(CARD_TITLE))
                .color(palette.foreground)
                .truncate()
                .min_w(0.0),
        )
        .child(lines);
    if let Some(list) = card_pull_requests(&facts.pull_requests, palette) {
        card = card.child(list);
    }
    let anchor = crate::motion::cut(
        el().key("sidebar/hover-anchor")
            .absolute(row_rect[0] + row_rect[2] - 1.0, row_rect[1])
            .size(1.0, row_rect[3].max(1.0))
            .motion(crate::motion::SPRING)
            .a11y_hidden(),
    );
    let card = crate::motion::popover_surface(
        card.anchored("sidebar/hover-anchor", Side::Right, Align::Start, 4.0),
        Side::Right,
        Align::Start,
    );
    Some([anchor, card])
}

/// A list entry's motion: it glides to a new place on the web's 150 ms `transition` curve when
/// a shelf opens or closes above it, and fades in and out on the same beat.
fn glide(entry: El) -> El {
    entry
        .frame_motion(TRANSITION)
        .transition(Transition::opacity())
        .transition_motion(TRANSITION, Curve::tween(0.12, Easing::EASE_IN))
}

/// The rows the list shows, top to bottom, each with its shelf: pinned, the inbox, then each
/// shelf's rows (a folded shelf holds only the open thread).
pub fn visible_rows(model: &SidebarModel) -> impl Iterator<Item = (&SidebarRow, Shelf)> {
    let active = model
        .pinned
        .iter()
        .chain(&model.inbox)
        .chain(&model.working)
        .map(|item| (item, Shelf::Active));
    let snoozed = model.snoozed.iter().map(|item| (item, Shelf::Snoozed));
    let settled = model.settled.iter().map(|item| (item, Shelf::Settled));
    active.chain(snoozed).chain(settled)
}

/// When the next Working or Waiting duration the list shows changes after `now_ms`; `None`
/// while no row counts one, so an idle list never wakes.
#[must_use]
pub fn next_duration_change(model: &SidebarModel, now_ms: i64) -> Option<i64> {
    visible_rows(model)
        .filter(|(_, shelf)| *shelf == Shelf::Active)
        .filter_map(|(item, _)| item.status_since)
        .map(|since| working_duration_next_change(since, now_ms))
        .min()
}

/// Where a thread is listed, and how.
fn find_row<'a>(model: &'a SidebarModel, thread_id: &str) -> Option<(&'a SidebarRow, Shelf)> {
    visible_rows(model).find(|(item, _)| item.thread_id == thread_id)
}

/// One menu item (`contextMenuFallback`'s row): a muted icon and the label, accent on hover; a
/// destructive item in the error ink, tinted on hover; a disabled one dimmed.
fn menu_item(item: &SidebarRow, action: ThreadAction, disabled: bool, palette: &Palette) -> El {
    menu_entry(item, action, disabled, None, palette)
}

/// [`menu_item`], with the Snooze item's disclosure state.
fn menu_entry(
    item: &SidebarRow,
    action: ThreadAction,
    disabled: bool,
    snooze_open: Option<bool>,
    palette: &Palette,
) -> El {
    let destructive = action == ThreadAction::Delete;
    let (ink, icon_ink) = if destructive {
        (palette.error, palette.error)
    } else {
        (palette.foreground, palette.muted)
    };
    let (thread_id, title) = (item.thread_id.clone(), item.title.clone());
    let mut entry = row()
        .key(format!("thread-menu/{}", action.id()))
        .role("menuitem")
        .label(action.label())
        .disabled(disabled)
        .w_full()
        .min_h(28.0)
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .child(glyph(action.icon(), 16.0, icon_ink))
        // At its natural width: the menu is as wide as its longest label (`max-content`).
        .child(
            text(action.label())
                .font(palette.ui(type_::BODY))
                .color(ink),
        );
    if let Some(open) = snooze_open.filter(|_| action == ThreadAction::Snooze) {
        entry = entry
            .has_popup(HasPopup::Menu)
            .expanded(open)
            .child(el().grow(1.0).h(1.0))
            .child(
                glyph(&icons::CHEVRON_RIGHT, 14.0, palette.muted)
                    .rotate(if open { FRAC_PI_2 } else { 0.0 })
                    .rotate_motion(TRANSITION),
            );
    }
    if disabled {
        return entry.opacity(0.64);
    }
    entry = entry
        .cursor(Cursor::Pointer)
        .hover_motion(Anim::INSTANT, Anim::INSTANT)
        .hover_fill(if destructive {
            palette.destructive.alpha(0.1)
        } else {
            palette.accent
        })
        .on_press_tx(move |app: &mut App, tx: &mut Tx| {
            app.thread_action(&thread_id, &title, action, tx);
        });
    entry
}

/// A wake (`snooze:<id>`): indented under the thread menu's Snooze item, or flush in the hover
/// Snooze menu.
fn snooze_item(item: &SidebarRow, preset: SnoozePreset, indent: f32, palette: &Palette) -> El {
    let thread_id = item.thread_id.clone();
    let until = preset.snoozed_until;
    row()
        .key(format!("thread-menu/snooze:{}", preset.id))
        .role("menuitem")
        .label(preset.label)
        .w_full()
        .min_h(28.0)
        .pl(indent)
        .pr(8.0)
        .py(4.0)
        .center_y()
        .radius(metrics::RADIUS_SM)
        .cursor(Cursor::Pointer)
        .hover_motion(Anim::INSTANT, Anim::INSTANT)
        .hover_fill(palette.accent)
        .on_press(move |app: &mut App| app.snooze_thread(&thread_id, &until))
        .child(
            text(preset.label)
                .font(palette.ui(type_::BODY))
                .color(palette.foreground),
        )
}

/// `contextMenuFallback`'s hairline between groups.
fn menu_separator(palette: &Palette) -> El {
    el().h(1.0)
        .mx(8.0)
        .my(4.0)
        .fill(palette.border)
        .a11y_hidden()
}

/// The thread menu's popover, hung from a right-click's point or, for the hover Snooze menu,
/// under the row's clock; it grows out of there over 130 ms and fades back the same way.
fn menu_panel(menu: &ThreadMenu, item: &SidebarRow, palette: &Palette) -> El {
    let label = if menu.snooze_only {
        format!("Snooze {}", item.title)
    } else {
        format!("Actions for {}", item.title)
    };
    let panel = palette
        .popover(
            col()
                .key("thread-menu")
                .role("menu")
                .label(label)
                .min_w(128.0)
                .max_w(384.0)
                .padding(4.0),
        )
        .modal(true, App::close_thread_menu)
        .raise()
        .transition(Transition::scale(0.98))
        .transition_motion(POPOVER_MOTION, POPOVER_MOTION);
    match (menu.snooze_only, menu.at) {
        (false, Some(_)) => panel
            .anchored_fit(
                format!("thread/{}/menu-point", item.thread_id),
                Side::Bottom,
                Align::Start,
                0.0,
            )
            .origin(0.0, 0.0),
        (true, _) => panel
            .anchored_fit(
                format!("thread/{}/snooze", item.thread_id),
                Side::Bottom,
                Align::End,
                4.0,
            )
            .origin(1.0, 0.0),
        (false, None) => panel
            .anchored_fit(
                format!("thread/{}", item.thread_id),
                Side::Bottom,
                Align::End,
                4.0,
            )
            .origin(1.0, 0.0),
    }
}

/// The thread menu (`buildThreadActionMenuItems`, the actions this client models): Pin, Settle,
/// Snooze (its wakes unfold under it) or Wake, Rename, Copy thread ID, then Archive and Delete;
/// or, opened from the row's clock, only the wakes.
fn thread_menu(
    app: &App,
    menu: &ThreadMenu,
    item: &SidebarRow,
    shelf: Shelf,
    palette: &Palette,
) -> El {
    let running = matches!(
        item.status,
        RowStatus::Working | RowStatus::Waiting | RowStatus::Approval
    );
    let mut panel = menu_panel(menu, item, palette);
    // `SnoozeMenuButton`: the wakes alone, under the row's clock.
    if menu.snooze_only {
        return panel.children(
            snooze_presets(app.now_ms)
                .into_iter()
                .map(|preset| snooze_item(item, preset, 8.0, palette)),
        );
    }
    panel = panel
        .child(menu_item(
            item,
            if item.is_pinned {
                ThreadAction::Unpin
            } else {
                ThreadAction::Pin
            },
            false,
            palette,
        ))
        .child(menu_item(
            item,
            if shelf == Shelf::Settled {
                ThreadAction::Unsettle
            } else {
                ThreadAction::Settle
            },
            false,
            palette,
        ));
    if shelf == Shelf::Snoozed {
        panel = panel.child(menu_item(item, ThreadAction::Wake, false, palette));
    } else {
        panel = panel.child(menu_entry(
            item,
            ThreadAction::Snooze,
            !item.can_snooze,
            Some(menu.snooze_open),
            palette,
        ));
        if menu.snooze_open && item.can_snooze {
            for preset in snooze_presets(app.now_ms) {
                panel = panel.child(snooze_item(item, preset, 32.0, palette));
            }
        }
    }
    panel
        .child(menu_separator(palette))
        .child(menu_item(item, ThreadAction::Rename, false, palette))
        .child(menu_separator(palette))
        .child(menu_item(item, ThreadAction::CopyId, false, palette))
        .child(menu_separator(palette))
        // Archive rejects a thread whose provider is attached.
        .child(menu_item(item, ThreadAction::Archive, running, palette))
        .child(menu_item(item, ThreadAction::Delete, false, palette))
}

/// The confirmation (`ConfirmDialogHost`'s question, its detail, then Cancel and Confirm), held
/// under the row it is about, as wide as the row, and modal like the web's dialog.
fn confirm_card(pending: &PendingConfirm, width: f32, palette: &Palette) -> El {
    let (question, detail) = pending.copy();
    let destructive = pending.action == ThreadAction::Delete;
    let confirm = if destructive {
        control_feel(
            row()
                .key("thread-confirm/confirm")
                .role("button")
                .label("Confirm")
                .h(metrics::CONTROL_HEIGHT_SM)
                .px(10.0)
                .center()
                .radius(metrics::CONTROL_RADIUS)
                .fill(palette.destructive)
                .hover_fill(palette.destructive.alpha(0.9))
                .child(
                    text("Confirm")
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(Color::WHITE),
                ),
        )
    } else {
        button(
            "thread-confirm/confirm",
            "Confirm",
            ButtonLook::Primary,
            palette,
        )
    };
    let mut card = palette
        .popover(
            col()
                .key("thread-confirm")
                .role("alertdialog")
                .label(question.clone())
                .w((width - 2.0 * INSET).max(0.0))
                .padding(12.0)
                .gap(6.0),
        )
        .modal(true, App::cancel_thread_action)
        .raise()
        .anchored_fit(
            format!("thread/{}", pending.thread_id),
            Side::Bottom,
            Align::Start,
            4.0,
        )
        .origin(0.0, 0.0)
        .transition(Transition::scale(0.98))
        .transition_motion(POPOVER_MOTION, POPOVER_MOTION)
        .child(
            text(question)
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground)
                .wrap(),
        );
    if let Some(detail) = detail {
        card = card.child(
            text(detail)
                .font(palette.ui(type_::SMALL))
                .color(palette.muted)
                .wrap(),
        );
    }
    card.child(
        row()
            .mt(6.0)
            .gap(8.0)
            .center_y()
            .child(el().grow(1.0).h(1.0))
            .child(
                button(
                    "thread-confirm/cancel",
                    "Cancel",
                    ButtonLook::Outline,
                    palette,
                )
                .on_press(App::cancel_thread_action),
            )
            .child(confirm.on_press(App::confirm_thread_action)),
    )
}

/// The right edge (`SidebarRail`): a 4 pt column-resize grip that draws the sidebar's border,
/// with a 2 pt hairline over it on hover and while dragging. Dragging moves the edge with the
/// pointer, held to [`MIN_WIDTH`]..=[`MAX_WIDTH`]; a double-click puts back the default width.
fn resize_rail(app: &App, palette: &Palette) -> El {
    let dragging = app.sidebar_ui.resizing;
    el().key("sidebar/resize")
        .label("Resize sidebar")
        .w(RAIL_WIDTH)
        .h_full()
        .border_sides([0.0, 1.0, 0.0, 0.0], palette.border)
        .cursor(Cursor::ResizeColumn)
        .hover_group()
        .on_drag(
            |app: &mut App, drag: &mut Drag, _: &mut Tx| match drag.phase {
                Phase::Down => {
                    drag.data = app.sidebar_ui.sidebar_width;
                    app.sidebar_ui.resizing = true;
                }
                Phase::Move => app.resize_sidebar(drag.data + drag.dx),
                Phase::Up => {
                    if drag.cancelled() {
                        app.resize_sidebar(drag.data);
                    }
                    app.sidebar_ui.resizing = false;
                }
            },
        )
        .on_double_press(App::reset_sidebar_width)
        .child(
            el().pin(None, Some(0.0), Some(0.0), Some(0.0))
                .w(2.0)
                .fill(palette.sidebar_border)
                .group_opacity(if dragging { 1.0 } else { 0.0 }, 1.0)
                .group_motion(TRANSITION, TRANSITION),
        )
}

/// `CollapsibleSectionHeader`: the shelf's name, its count and a chevron that turns when open.
/// The chevron is the web's `chevron-down`, turned -90° while closed, on its
/// `transition-transform` curve; the header glides with the list.
fn section(key: &str, name: &str, count: usize, open: bool, palette: &Palette) -> El {
    glide(snappy(
        row()
            .key(key.to_owned())
            .role("button")
            .label(format!("{name} ({count})"))
            .expanded(open)
            .h(32.0)
            .ml(SHELF_INSET)
            .mr(SHELF_INSET - EDGE)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(RADIUS)
            .hover_fill(palette.row_hover)
            .hover_group()
            .child(
                text(name.to_owned())
                    .font(palette.ui(type_::SMALL_MEDIUM))
                    .color(palette.sidebar_muted)
                    .group_color(palette.sidebar_foreground)
                    .truncate()
                    .min_w(0.0),
            )
            .child(row().grow(1.0).h(1.0))
            .child(
                text(count.to_string())
                    .font(palette.ui(type_::SMALL))
                    .color(palette.sidebar_muted)
                    .group_color(palette.sidebar_foreground),
            )
            .child(
                glyph(&icons::CHEVRON_DOWN, 12.0, palette.sidebar_muted)
                    .key(format!("{key}/chevron"))
                    .group_color(palette.sidebar_foreground)
                    .rotate(if open { 0.0 } else { -FRAC_PI_2 })
                    .rotate_motion(TRANSITION),
            ),
    ))
}

/// The Pinned label over the pinned rows, drawn as the web client's section boundary: the name,
/// its count, and a hairline.
fn pinned_label(count: usize, palette: &Palette) -> El {
    let ink = palette.sidebar_foreground.alpha(0.8);
    row()
        .key("sidebar/pinned")
        .label(format!("Pinned ({count})"))
        .h(24.0)
        .ml(SHELF_INSET)
        .mr(SHELF_INSET - EDGE)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .child(glyph(&icons::PIN, 12.0, ink))
        .child(
            text("Pinned")
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(ink),
        )
        .child(
            text(count.to_string())
                .font(palette.ui(type_::SMALL))
                .color(palette.sidebar_muted),
        )
        .child(
            el().grow(1.0)
                .h(1.0)
                .fill(palette.sidebar_foreground.alpha(0.25)),
        )
}

/// A footer utility button (`SidebarUtilityItem`): `SidebarMenuButton size="icon"`, lit while
/// what it opens is open.
fn utility_button(
    key: &str,
    label: &str,
    glyph_icon: &'static Icon,
    open: bool,
    palette: &Palette,
) -> El {
    let ink = if open {
        palette.foreground
    } else {
        icon_ink(palette)
    };
    let button = snappy(
        el().key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .size(32.0, 32.0)
            .radius(RADIUS)
            .center()
            .checked(open)
            .hover_group()
            .child(glyph(glyph_icon, 16.0, ink).group_color(palette.sidebar_foreground)),
    );
    if open {
        button.fill(palette.row_active)
    } else {
        button.hover_fill(palette.row_hover)
    }
}

/// `SidebarUtilityMenu`'s Back on a utility page: the arrow and `Back` across the footer, back to
/// the chat the page replaced.
fn back_button(palette: &Palette) -> El {
    let back = snappy(
        row()
            .key("sidebar/footer/back")
            .role("button")
            .label("Back")
            .h(32.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .grow(1.0)
            .min_w(0.0)
            .radius(RADIUS)
            .hover_group()
            .hover_fill(palette.row_hover)
            .child(
                glyph(&icons::ARROW_LEFT, 16.0, icon_ink(palette))
                    .group_color(palette.sidebar_foreground),
            )
            .child(
                text("Back")
                    .font(palette.ui(type_::BODY_MEDIUM))
                    .color(palette.sidebar_muted.alpha(palette.sidebar_muted.a * 0.8))
                    .group_color(palette.sidebar_foreground)
                    .truncate()
                    .min_w(0.0),
            ),
    )
    .on_press(App::close_panel);
    parts::tooltip(back, "Back", Some("Esc"))
}

/// `SidebarChromeFooter`: Settings, then the Pull requests, Issues and Usage entries this device
/// left on (`SidebarUtilityMenu`), then Refresh at the end, which retries the connection now and
/// wears a status dot only while the window is not live. On a utility page (a panel in the
/// workspace's place) the entries give way to Back.
fn footer(app: &App, palette: &Palette) -> El {
    let update = update_control(app, palette);
    let device = &app.settings_ui.device;
    let footer = row()
        .key("sidebar/footer")
        .pl(INSET)
        .pr(INSET - EDGE)
        .pt(4.0)
        .pb(INSET)
        .gap(4.0)
        .center_y();
    if app.panel.is_some() {
        return footer.child(back_button(palette)).child(update);
    }
    let mut footer = footer.child(parts::tooltip(
        utility_button(
            "sidebar/settings",
            "Settings",
            &icons::SETTINGS,
            app.overlay == Overlay::Settings,
            palette,
        )
        .on_press(|app: &mut App| app.open_overlay(Overlay::Settings)),
        "Settings",
        Some("Ctrl ,"),
    ));
    if device.nav_pull_requests() {
        footer = footer.child(parts::tooltip(
            utility_button(
                "sidebar/pull-requests",
                "Pull requests",
                &icons::GIT_PULL_REQUEST_ARROW,
                app.panel == Some(Panel::PullRequests),
                palette,
            )
            .on_press(|app: &mut App| app.open_panel(Panel::PullRequests)),
            "Pull requests",
            None,
        ));
    }
    if device.nav_issues() {
        footer = footer.child(parts::tooltip(
            utility_button(
                "sidebar/issues",
                "Issues",
                &icons::CIRCLE_DOT,
                app.panel == Some(Panel::Issues),
                palette,
            )
            .on_press(|app: &mut App| app.open_panel(Panel::Issues)),
            "Issues",
            None,
        ));
    }
    if device.nav_usage() {
        footer = footer.child(parts::tooltip(
            utility_button(
                "sidebar/usage",
                "Usage",
                &icons::CHART_NO_AXES_COLUMN,
                app.overlay == Overlay::Usage,
                palette,
            )
            .on_press(|app: &mut App| app.open_overlay(Overlay::Usage)),
            "Usage",
            Some("Ctrl U"),
        ));
    }
    footer.child(row().grow(1.0).h(1.0)).child(update)
}

/// `SidebarUpdatePill` at the footer's end: `Update everything` (`CircleArrowUp`) while a
/// provider CLI can update in one step, else `Check for updates` (`RefreshCw`), which checks the
/// providers again.
fn update_control(app: &App, palette: &Palette) -> El {
    let candidates =
        t3_client_runtime::provider_settings::update_candidates(&app.vm.settings.providers);
    if candidates.is_empty() {
        let control = utility_button(
            "sidebar/update",
            "Check for updates",
            &icons::REFRESH,
            false,
            palette,
        )
        .radius(16.0)
        .on_press(App::refresh_providers);
        return parts::tooltip(control, "Check for updates", None);
    }
    let names = candidates
        .iter()
        .map(|(driver, _)| {
            t3_client_runtime::provider_settings::provider_driver(driver)
                .map_or(driver.as_str(), |known| known.label)
        })
        .collect::<Vec<_>>()
        .join(", ");
    let control = utility_button(
        "sidebar/update",
        "Update everything",
        &icons::CIRCLE_ARROW_UP,
        false,
        palette,
    )
    .radius(16.0)
    .on_press(move |app: &mut App| {
        app.send(UiCommand::UpdateProviders {
            targets: candidates.clone(),
        });
    });
    parts::tooltip(control, format!("Update {names}"), None)
}

/// The list's empty state: one quiet centred line, and the way to a first project.
fn empty(has_projects: bool, palette: &Palette) -> El {
    let ink = palette.muted.alpha(0.6);
    let words = if has_projects {
        "No threads yet"
    } else {
        "No projects yet"
    };
    let mut block = col()
        .key("sidebar/empty")
        .ml(INSET)
        .mr(INSET - EDGE)
        .px(8.0)
        .py(24.0)
        .gap(8.0)
        .items_center()
        .child(
            text(words)
                .font(palette.ui(type_::SMALL))
                .color(ink)
                .align(Align::Center),
        );
    if !has_projects {
        block = block.child(snappy(
            row()
                .key("sidebar/empty-add-project")
                .role("button")
                .label("Add project")
                .h(24.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(RADIUS)
                .border(1.0, palette.border)
                .hover_fill(palette.row_hover)
                .on_press(|app: &mut App| app.toggle_overlay(Overlay::AddProject))
                .child(glyph(&icons::PLUS, 12.0, palette.muted))
                .child(
                    text("Add project")
                        .font(palette.ui(TINY_MEDIUM))
                        .color(palette.muted),
                ),
        ));
    }
    block
}

/// The scrolling thread list, as the web client's: pinned threads, the inbox, then the shelves
/// (Working, Snoozed, Settled) right below it, each a small gap after what came before.
fn thread_list(app: &App, palette: &Palette) -> El {
    let model = &app.vm.sidebar;
    let mut list = col().key("sidebar/threads").gap(1.0).pb(INSET);
    // Before the shell is live an empty list means "not loaded", which the banner says.
    if model.rows.is_empty()
        && model.snoozed_count == 0
        && model.settled_count == 0
        && app.vm.connection == ConnectionStatus::Live
    {
        list = list.child(empty(model.has_projects, palette));
    }
    if !model.pinned.is_empty() {
        list = list.child(pinned_label(model.pinned.len(), palette));
        for item in &model.pinned {
            list = list.child(thread_row(app, item, Shelf::Active, palette));
        }
        list = list.child(el().h(6.0));
    }
    for item in &model.inbox {
        list = list.child(thread_row(app, item, Shelf::Active, palette));
    }
    let shelf_gap = |key: &str| el().key(format!("{key}/gap")).h(SHELF_GAP);
    if model.working_count > 0 {
        list = list.child(shelf_gap("sidebar/working")).child(
            section(
                "sidebar/working",
                "Working",
                model.working_count,
                app.ui.working_open,
                palette,
            )
            .on_press(|app: &mut App| {
                app.ui.working_open = !app.ui.working_open;
                app.refresh();
            }),
        );
        for item in &model.working {
            list = list.child(thread_row(app, item, Shelf::Active, palette));
        }
    }
    if model.snoozed_count > 0 {
        list = list.child(shelf_gap("sidebar/snoozed")).child(
            section(
                "sidebar/snoozed",
                "Snoozed",
                model.snoozed_count,
                app.ui.snoozed_open,
                palette,
            )
            .on_press(App::toggle_snoozed),
        );
        for item in &model.snoozed {
            list = list.child(thread_row(app, item, Shelf::Snoozed, palette));
        }
    }
    if model.settled_count > 0 {
        list = list.child(shelf_gap("sidebar/settled")).child(
            section(
                "sidebar/settled",
                "Settled",
                model.settled_count,
                app.ui.settled_open,
                palette,
            )
            .on_press(App::toggle_settled),
        );
        for item in &model.settled {
            list = list.child(thread_row(app, item, Shelf::Settled, palette));
        }
    }
    list.on_hover_change(|app: &mut App, inside: bool, tx: &mut Tx| {
        // A card that glided onto a row the pointer left before resting on it closes here.
        if !inside {
            tx.local_only();
            app.sidebar_ui.preview = None;
        }
    })
    .hover_delays(std::time::Duration::ZERO, HOVER_CARD_LEAVE)
    .scroll(ScrollSpec::default())
    // `virtualized-scroll-fade`: rows fade under the search bar and above the footer while
    // more hide there, so none is cut off at a hard edge.
    .scroll_fade(ScrollFade::strength(LIST_FADE).linear())
    .scroll_margin(LIST_FADE)
    .grow(1.0)
    .min_h(0.0)
}

/// The sidebar column: the wordmark, search, the thread list and the footer.
pub fn sidebar(app: &App, palette: &Palette, titlebar_inset: f32) -> El {
    let model = &app.vm.sidebar;
    let width = app.sidebar_width();
    let identification = Identification::from_device(&app.settings_ui.device);
    let mut body = col()
        .key("sidebar/body")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(wordmark(
            app,
            palette,
            titlebar_inset,
            identification == Identification::Badge,
        ))
        .child(search(palette))
        .child(thread_list(app, palette))
        .child(footer(app, palette));
    if identification == Identification::Artwork {
        // The body's own paint, under every child and outside hit testing.
        body = body
            .test_id(stage_backdrop::ARTWORK_TEST_ID)
            .shape_with(stage_backdrop::art(palette, controls_end(titlebar_inset)));
    }
    let mut column = row()
        .key("sidebar")
        .role("navigation")
        .label("Threads")
        .w(width)
        .h_full()
        .fill(palette.sidebar)
        .child(body)
        .child(resize_rail(app, palette));
    // Outside the scrolling list, so nothing clips them; raised over the workspace.
    if let Some(menu) = &app.sidebar_ui.menu
        && let Some((item, shelf)) = find_row(model, &menu.thread_id)
    {
        column = column.child(thread_menu(app, menu, item, shelf, palette));
    }
    if let Some(pending) = &app.sidebar_ui.confirm {
        column = column.child(confirm_card(pending, width, palette));
    }
    column
}

#[cfg(test)]
mod tests {
    use rune::{Env, TextEdit};

    use crate::app::tests::{app, rect, settle};

    #[test]
    fn another_threads_draft_shows_its_pen_and_discarding_it_clears_the_row() {
        let (mut app, _sent) = app();
        app.select_thread("old");
        app.draft = TextEdit::new("Half a thought");
        app.select_thread("new");
        assert!(
            app.vm
                .sidebar
                .inbox
                .iter()
                .any(|row| row.thread_id == "old" && row.has_unsent_draft),
            "the thread left with a draft is marked"
        );
        let mut runtime = crate::app()
            .init(move || app)
            .headless_runtime((1300.0, 800.0), Env::new(true, 1.0));
        settle(&mut runtime);
        let pen = rect(&runtime, "sidebar/draft-indicator/old");
        let project = rect(&runtime, "thread/old/project");
        assert!(pen[0] < project[0], "the pen leads the top line");
        assert!(runtime.presented("sidebar/draft-indicator/new").is_none());
        let row = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("thread/old"))
            .expect("the row");
        assert!(row.fill.a > 0.0, "the draft's warm surface");

        runtime.update(|app, _| app.discard_draft("old"));
        settle(&mut runtime);
        assert!(runtime.presented("sidebar/draft-indicator/old").is_none());
        runtime.click("thread/old");
        settle(&mut runtime);
        assert!(runtime.state.draft.text.is_empty(), "the draft is gone");

        let brand = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("sidebar/brand"))
            .expect("the wordmark");
        assert_eq!(brand.label.as_deref(), Some("R3"));
    }
}
