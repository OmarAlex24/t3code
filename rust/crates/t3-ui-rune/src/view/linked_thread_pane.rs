//! A thread on a linked environment, read through the environment this window is connected to
//! (`LinkedThreadPane`, `linkedThreadView`): a session on the runtime thread follows its
//! `peerLinks.subscribeThread` stream, pages its history and asks for a pairing, landing each in
//! a feed the window drains; the pane draws it read-only beside the workspace.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rune::{Color, Edge, El, ScrollFade, ScrollSpec, col, el, row, text};
use t3_client_runtime::linked_thread::{
    ClientPairing, LinkedThreadFailure, LinkedThreadState, LinkedThreadTarget,
    fetch_linked_thread_history_page, linked_thread_failure, request_linked_client_pairing,
    subscribe_linked_thread,
};
use t3_client_runtime::utility_rpc::Wake;
use t3_client_runtime::view_model::{TimelineEntry, timeline};
use t3_client_runtime::wire::ThreadHistoryPage;
use t3_client_runtime::{ClientError, ClientStore, T3Client};
use t3_contracts::orchestration_v2::{
    OrchestrationV2RunStatus, OrchestrationV2ThreadDetailSnapshot, OrchestrationV2ThreadProjection,
};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::app::App;
use crate::theme::{Palette, metrics, type_};
use crate::view::parts::{self, Badge, Tone};
use crate::view::{ButtonLook, button, glyph, icon_button, timeline as rows};
use crate::{icons, motion};

/// `LINKED_THREAD_RETRY_MS`: how long a read the linked environment did not answer waits before
/// asking again.
pub const RETRY_AFTER: Duration = Duration::from_secs(15);
/// How long live events gather before the stream is read again for a fresh snapshot. This client
/// reduces no thread events of its own; it reloads a thread's snapshot as it changes.
const REFRESH_AFTER: Duration = Duration::from_millis(750);
/// The pane's widest, and the room it leaves the workspace beside it.
const PANE_MAX: f32 = 640.0;
/// The header's height (`h-11`).
const HEADER: f32 = 44.0;

/// What the pane asks of its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    /// Read the thread again now.
    Retry,
    /// Load the page before the oldest row held.
    LoadEarlier,
    /// Ask the connected environment for a pairing with the linked one.
    Connect,
}

/// Where the pane's Connect stands (`useConnectLinkedEnvironment`'s phase).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Pairing {
    /// Nothing asked.
    #[default]
    Idle,
    /// Asking the connected environment for a pairing.
    Connecting,
    /// The linked environment minted none; the user pairs with a code of their own.
    Manual(Option<String>),
    /// The ask failed, so this device cannot reach it this way.
    Unreachable(String),
}

/// Whether earlier rows exist to load, and whether a page of them is on its way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Earlier {
    /// The oldest row held is the thread's first.
    #[default]
    None,
    /// Older rows exist (`historyCursor`).
    More,
    /// A page of them is loading.
    Loading,
}

/// What the session lands and the window reads, behind one lock.
struct Shared {
    /// The last snapshot, the last failure and the history paging, as the stream left them.
    state: LinkedThreadState,
    /// The snapshot with every earlier page merged, as a thread's own store keeps one.
    thread: ClientStore,
    /// The thread's id as its snapshot names it.
    thread_id: Option<String>,
    /// Where Connect stands.
    pairing: Pairing,
    /// A pairing the window has yet to take into the Environments form.
    ready: Option<ClientPairing>,
    /// Bumped by every landing, so the window re-reads only what changed.
    revision: u64,
    /// The pane's asks, taken by the session once it runs.
    controls: Option<mpsc::UnboundedReceiver<Control>>,
    /// Wakes the window after a landing.
    wake: Option<Wake>,
}

type Feed = Arc<Mutex<Shared>>;

fn lock(feed: &Feed) -> MutexGuard<'_, Shared> {
    feed.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Applies `change` and wakes the window.
fn land(feed: &Feed, change: impl FnOnce(&mut Shared)) {
    let wake = {
        let mut shared = lock(feed);
        change(&mut shared);
        shared.revision += 1;
        shared.wake.clone()
    };
    if let Some(wake) = wake {
        wake();
    }
}

/// The runtime thread's half of a pane: what [`crate::app::UiCommand::OpenLinkedThread`]
/// carries. [`LinkedThreadSession::run`] follows the thread until the pane closes.
pub struct LinkedThreadSession {
    target: LinkedThreadTarget,
    via: String,
    feed: Feed,
}

impl Clone for LinkedThreadSession {
    fn clone(&self) -> Self {
        Self {
            target: self.target.clone(),
            via: self.via.clone(),
            feed: Arc::clone(&self.feed),
        }
    }
}

impl PartialEq for LinkedThreadSession {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.feed, &other.feed)
    }
}

impl std::fmt::Debug for LinkedThreadSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LinkedThreadSession")
            .field("target", &self.target)
            .field("via", &self.via)
            .finish_non_exhaustive()
    }
}

/// The next item of `stream`, or never without one.
async fn next_item(
    stream: &mut Option<t3_client_runtime::linked_thread::LinkedThreadSubscription>,
) -> Option<Result<serde_json::Value, ClientError>> {
    match stream {
        Some(stream) => stream.next().await,
        None => std::future::pending().await,
    }
}

/// Resolves at `at`, or never without one.
async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

impl LinkedThreadSession {
    /// Follows the thread: reads its stream (again after live events, a Retry, or
    /// [`RETRY_AFTER`] once an unreachable read failed), pages its history and asks for a
    /// pairing as the pane asks, until the pane closes and drops its end.
    pub async fn run(self, client: T3Client) {
        let Some(mut controls) = lock(&self.feed).controls.take() else {
            return;
        };
        loop {
            let mut stream = match subscribe_linked_thread(&client, &self.target) {
                Ok(stream) => Some(stream),
                Err(error) => {
                    self.fail(&error);
                    None
                }
            };
            let mut refresh_at = None;
            let mut retry_at = stream.is_none().then(|| self.retry_at()).flatten();
            loop {
                tokio::select! {
                    item = next_item(&mut stream) => match item {
                        Some(Ok(item)) => {
                            if self.apply(&item) {
                                refresh_at.get_or_insert_with(|| Instant::now() + REFRESH_AFTER);
                            }
                        }
                        Some(Err(error)) => {
                            self.fail(&error);
                            stream = None;
                            retry_at = self.retry_at();
                        }
                        None => {
                            stream = None;
                            retry_at = Some(Instant::now() + RETRY_AFTER);
                        }
                    },
                    () = until(refresh_at) => break,
                    () = until(retry_at) => break,
                    control = controls.recv() => match control {
                        None => return,
                        Some(Control::Retry) => break,
                        Some(Control::LoadEarlier) => self.load_earlier(&client).await,
                        Some(Control::Connect) => self.pair(&client).await,
                    },
                }
            }
        }
    }

    /// Says why a read failed where no runtime thread can answer (the window is offline).
    pub fn refuse(&self, error: &ClientError) {
        self.fail(error);
    }

    /// When to read again after a failure, if waiting can help.
    fn retry_at(&self) -> Option<Instant> {
        lock(&self.feed)
            .state
            .failure
            .as_ref()
            .filter(|failure| failure.retryable)
            .map(|_| Instant::now() + RETRY_AFTER)
    }

    fn fail(&self, error: &ClientError) {
        let failure = linked_thread_failure(error, &self.via, &self.target.label);
        land(&self.feed, |shared| shared.state.record_failure(failure));
    }

    /// Lands one stream item; whether it was a live event, which a fresh snapshot shows.
    fn apply(&self, item: &serde_json::Value) -> bool {
        match item.get("kind").and_then(serde_json::Value::as_str) {
            Some("snapshot") => {
                match serde_json::from_value::<OrchestrationV2ThreadDetailSnapshot>(item.clone()) {
                    Ok(snapshot) => land(&self.feed, |shared| {
                        shared.thread_id = Some(snapshot.projection.thread.id.to_string());
                        shared.state.apply_stream_item(item);
                        shared.thread.set_thread_snapshot(snapshot);
                    }),
                    Err(error) => {
                        let failure = LinkedThreadFailure {
                            title: format!("Could not read this thread on {}", self.target.label),
                            detail: format!(
                                "{} sent a thread this app cannot show: {error}",
                                self.via
                            ),
                            retryable: false,
                        };
                        land(&self.feed, |shared| shared.state.record_failure(failure));
                    }
                }
                false
            }
            Some("event") => true,
            _ => false,
        }
    }

    async fn load_earlier(&self, client: &T3Client) {
        let started = {
            let mut shared = lock(&self.feed);
            let thread_id = shared.thread_id.clone();
            let cursor = thread_id
                .as_deref()
                .and_then(|thread_id| shared.thread.begin_history_load(thread_id));
            if cursor.is_some() {
                shared.state.history_loading = true;
                shared.state.history_failed = false;
                shared.revision += 1;
            }
            thread_id.zip(cursor)
        };
        let Some((thread_id, cursor)) = started else {
            return;
        };
        let page = fetch_linked_thread_history_page(client, &self.target, &cursor)
            .await
            .and_then(|page| {
                serde_json::from_value::<ThreadHistoryPage>(page).map_err(|error| {
                    ClientError::Decode {
                        what: "linked thread history page".to_owned(),
                        message: error.to_string(),
                    }
                })
            });
        land(&self.feed, |shared| {
            shared.state.history_loading = false;
            match page {
                Ok(page) => {
                    shared
                        .thread
                        .prepend_history_page(&thread_id, &cursor, page, false);
                    let next = shared
                        .thread
                        .thread_history(&thread_id)
                        .and_then(|paging| paging.cursor.clone());
                    if let Some(snapshot) = shared.state.snapshot.as_mut() {
                        snapshot.history_cursor = next;
                    }
                }
                Err(error) => {
                    shared
                        .thread
                        .fail_history_load(&thread_id, &cursor, error.to_string());
                    shared.state.history_failed = true;
                }
            }
        });
    }

    async fn pair(&self, client: &T3Client) {
        land(&self.feed, |shared| shared.pairing = Pairing::Connecting);
        let answer = request_linked_client_pairing(client, &self.target.environment_id).await;
        land(&self.feed, |shared| match answer {
            Ok(pairing)
                if pairing.pairing_type == "credential"
                    && pairing.credential.is_some()
                    && !pairing.urls.is_empty() =>
            {
                shared.pairing = Pairing::Idle;
                shared.ready = Some(pairing);
            }
            Ok(pairing) => shared.pairing = Pairing::Manual(pairing.reason),
            Err(error) => shared.pairing = Pairing::Unreachable(error.to_string()),
        });
    }
}

/// The window's half: the thread as last read, and the asks it sends its session.
pub struct LinkedThreadPane {
    /// The thread and where it lives.
    pub target: LinkedThreadTarget,
    /// What the connected environment, which reads it, is called.
    pub via: String,
    feed: Feed,
    controls: mpsc::UnboundedSender<Control>,
    seen: u64,
    /// The read-only timeline: the stream's rows, less the cards that answer the agent.
    pub entries: Vec<TimelineEntry>,
    /// Whether a snapshot arrived.
    pub loaded: bool,
    /// The thread's title, else what the link named it, else where it lives.
    pub title: String,
    /// Whether a run is going on it (`isLinkedThreadWorking`).
    pub working: bool,
    /// Whether earlier rows exist to load, and whether a page is loading.
    pub earlier: Earlier,
    /// Whether the last earlier page failed.
    pub history_failed: bool,
    /// The last failed read.
    pub failure: Option<LinkedThreadFailure>,
    /// Where Connect stands.
    pub pairing: Pairing,
}

impl LinkedThreadPane {
    /// A pane on `target`, read through `via`, and the session that feeds it; `wake` wakes the
    /// window as answers land.
    #[must_use]
    pub fn open(
        target: LinkedThreadTarget,
        via: String,
        wake: Option<Wake>,
    ) -> (Self, LinkedThreadSession) {
        let (controls, receiver) = mpsc::unbounded_channel();
        let feed = Arc::new(Mutex::new(Shared {
            state: LinkedThreadState::default(),
            thread: ClientStore::new(),
            thread_id: None,
            pairing: Pairing::Idle,
            ready: None,
            revision: 0,
            controls: Some(receiver),
            wake,
        }));
        let title = target
            .title
            .clone()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| format!("Thread on {}", target.label));
        let session = LinkedThreadSession {
            target: target.clone(),
            via: via.clone(),
            feed: Arc::clone(&feed),
        };
        let pane = Self {
            target,
            via,
            feed,
            controls,
            seen: 0,
            entries: Vec::new(),
            loaded: false,
            title,
            working: false,
            earlier: Earlier::None,
            history_failed: false,
            failure: None,
            pairing: Pairing::Idle,
        };
        (pane, session)
    }

    /// Takes what the session landed since the last read; whether anything did, and a pairing
    /// ready for the Environments form.
    pub fn take_updates(&mut self) -> (bool, Option<ClientPairing>) {
        let mut shared = lock(&self.feed);
        if shared.revision == self.seen {
            return (false, None);
        }
        self.seen = shared.revision;
        let projection = shared
            .thread_id
            .as_deref()
            .and_then(|thread_id| shared.thread.projection(thread_id));
        self.loaded = projection.is_some();
        if let Some(projection) = projection {
            self.entries = timeline(projection, None)
                .into_iter()
                .filter(|entry| {
                    !matches!(
                        entry,
                        TimelineEntry::Approval(_) | TimelineEntry::UserInput(_)
                    )
                })
                .collect();
            self.working = working(projection);
            let title = projection.thread.title.to_string();
            if !title.trim().is_empty() {
                self.title = title;
            }
        }
        let more = shared
            .thread_id
            .as_deref()
            .and_then(|thread_id| shared.thread.thread_history(thread_id))
            .is_some_and(|paging| paging.cursor.is_some());
        self.earlier = match (more, shared.state.history_loading) {
            (_, true) => Earlier::Loading,
            (true, false) => Earlier::More,
            (false, false) => Earlier::None,
        };
        self.history_failed = shared.state.history_failed;
        self.failure.clone_from(&shared.state.failure);
        self.pairing.clone_from(&shared.pairing);
        (true, shared.ready.take())
    }

    fn ask(&self, control: Control) {
        let _ = self.controls.send(control);
    }

    /// Reads the thread again now.
    pub fn retry(&self) {
        self.ask(Control::Retry);
    }

    /// Loads the page before the oldest row held.
    pub fn load_earlier(&self) {
        if self.earlier == Earlier::More {
            self.ask(Control::LoadEarlier);
        }
    }

    /// Asks the connected environment for a pairing with the linked one.
    pub fn connect(&self) {
        if self.pairing != Pairing::Connecting {
            self.ask(Control::Connect);
        }
    }

    /// `On Studio via Boat`.
    #[must_use]
    pub fn location(&self) -> String {
        format!("On {} via {}", self.target.label, self.via)
    }
}

/// `isLinkedThreadWorking`: a run of it is under way.
fn working(projection: &OrchestrationV2ThreadProjection) -> bool {
    projection.runs.iter().any(|run| {
        matches!(
            run.status,
            OrchestrationV2RunStatus::Preparing
                | OrchestrationV2RunStatus::Queued
                | OrchestrationV2RunStatus::Starting
                | OrchestrationV2RunStatus::Running
                | OrchestrationV2RunStatus::Waiting
        )
    })
}

/// A spinning loader in `ink`.
fn spinner(size: f32, ink: Color) -> El {
    motion::spin(glyph(&icons::LOADER, size, ink))
}

/// The header: the title, where the thread lives, whether it works, then Load earlier and Close.
fn header(pane: &LinkedThreadPane, palette: &Palette) -> El {
    let mut bar = row()
        .key("linked-thread/header")
        .w_full()
        .h(HEADER)
        .pl(16.0)
        .pr(8.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], palette.border)
        .child(
            text(pane.title.clone())
                .key("linked-thread/title")
                .role("heading")
                .font(palette.ui(type_::BODY_MEDIUM))
                .color(palette.foreground)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(parts::badge(
            Some("linked-thread/environment".to_owned()),
            &pane.location(),
            Badge::Outline,
            palette,
        ));
    if pane.working {
        bar = bar.child(
            row()
                .key("linked-thread/working")
                .gap(4.0)
                .center_y()
                .child(spinner(12.0, palette.info))
                .child(
                    text("Working")
                        .font(palette.ui(type_::SMALL_MEDIUM))
                        .color(palette.info),
                ),
        );
    }
    bar = bar.child(el().grow(1.0).h(1.0));
    if pane.earlier != Earlier::None {
        let loading = pane.earlier == Earlier::Loading;
        let label = if loading {
            "Loading…"
        } else {
            "Load earlier"
        };
        let control = button(
            "linked-thread/load-earlier",
            label,
            ButtonLook::Ghost,
            palette,
        );
        bar = bar.child(parts::tooltip(
            parts::when_enabled(control, !loading, |app: &mut App| {
                if let Some(pane) = &app.linked_thread {
                    pane.load_earlier();
                }
            }),
            "Load earlier turns",
            None,
        ));
    }
    bar.child(parts::tooltip(
        icon_button("linked-thread/close", "Close", &icons::X, palette)
            .on_press(App::close_linked_thread),
        "Close",
        Some("Esc"),
    ))
}

/// The read failure as an alert: an error before anything was read, a warning over what was.
fn failure_alert(pane: &LinkedThreadPane, palette: &Palette) -> Option<El> {
    let failure = pane.failure.as_ref()?;
    let (tone, detail) = if pane.loaded {
        (
            Tone::Warning,
            format!("{} Showing what was read before.", failure.detail)
                .trim()
                .to_owned(),
        )
    } else {
        (Tone::Error, failure.detail.clone())
    };
    let mut alert = col()
        .key("linked-thread/failure")
        .w_full()
        .gap(8.0)
        .child(parts::banner(
            "linked-thread/failure/banner",
            tone,
            &failure.title,
            &detail,
            palette,
        ));
    if failure.retryable {
        alert = alert.child(
            row().w_full().justify_end().child(
                button(
                    "linked-thread/retry",
                    "Try again",
                    ButtonLook::Outline,
                    palette,
                )
                .on_press(|app: &mut App| {
                    if let Some(pane) = &app.linked_thread {
                        pane.retry();
                    }
                }),
            ),
        );
    }
    Some(alert)
}

/// The pairing's notice over the read-only bar (`connectNotice`).
fn pairing_notice(pane: &LinkedThreadPane, palette: &Palette) -> Option<El> {
    let label = &pane.target.label;
    let notice = match &pane.pairing {
        Pairing::Idle => return None,
        Pairing::Connecting => row()
            .key("linked-thread/pairing")
            .role("status")
            .w_full()
            .gap(8.0)
            .center_y()
            .child(spinner(14.0, palette.muted))
            .child(
                text(format!("Connecting to {label}…"))
                    .font(palette.ui(type_::SMALL))
                    .color(palette.muted),
            ),
        Pairing::Manual(reason) => col()
            .key("linked-thread/pairing")
            .w_full()
            .gap(8.0)
            .child(parts::banner(
                "linked-thread/pairing/banner",
                Tone::Info,
                &format!("{label} needs a pairing code"),
                reason
                    .as_deref()
                    .unwrap_or("Create one on it, then add it to this device as an environment."),
                palette,
            ))
            .child(
                row().w_full().justify_end().child(
                    button(
                        "linked-thread/enter-code",
                        "Enter code",
                        ButtonLook::Ghost,
                        palette,
                    )
                    .on_press(App::pair_linked_environment_by_hand),
                ),
            ),
        Pairing::Unreachable(detail) => parts::banner(
            "linked-thread/pairing",
            Tone::Warning,
            &format!("{label} is not reachable from this device"),
            &format!(
                "Join a network it is on, such as its Tailscale network, and try again. You can \
                 keep reading here. ({detail})"
            ),
            palette,
        ),
    };
    Some(notice)
}

/// `LinkedThreadComposer` (`ReadOnlyComposerBar`): where a composer would stand, the eye and
/// `Read-only`, where the thread lives and whether it works, and Connect.
fn read_only_bar(pane: &LinkedThreadPane, palette: &Palette) -> El {
    let status = if pane.working {
        format!("{} · Working", pane.location())
    } else {
        pane.location()
    };
    let connecting = pane.pairing == Pairing::Connecting;
    let connect = row()
        .key("linked-thread/connect")
        .role("button")
        .label("Connect to interact")
        .h(metrics::CONTROL_HEIGHT_SM)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(metrics::CONTROL_RADIUS)
        .child(glyph(&icons::PLUG, 14.0, palette.icon_muted))
        .child(
            text("Connect to interact")
                .font(palette.ui(type_::SMALL_MEDIUM))
                .color(palette.foreground),
        );
    let connect = parts::when_enabled(
        crate::view::button_chrome(connect, ButtonLook::Outline, palette),
        !connecting,
        |app: &mut App| {
            if let Some(pane) = &app.linked_thread {
                pane.connect();
            }
        },
    );
    col()
        .key("linked-thread/footer")
        .w_full()
        .px(16.0)
        .pt(8.0)
        .pb(16.0)
        .gap(8.0)
        .children(pairing_notice(pane, palette))
        .child(
            row()
                .key("linked-thread/read-only")
                .w_full()
                .min_h(48.0)
                .pl(14.0)
                .pr(8.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .radius(metrics::RADIUS_LG)
                .fill(palette.card)
                .border(1.0, palette.border)
                .child(glyph(&icons::EYE, 16.0, palette.muted))
                .child(
                    text("Read-only")
                        .font(palette.ui(type_::BODY_MEDIUM))
                        .color(palette.foreground),
                )
                .child(
                    text(status)
                        .key("linked-thread/status")
                        .role("status")
                        .font(palette.ui(type_::SMALL))
                        .color(palette.muted)
                        .truncate()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(parts::tooltip(
                    connect,
                    "Pair this device with it to send messages",
                    None,
                )),
        )
}

/// The body: the read-only timeline once read, else what the read is doing.
fn body(app: &App, pane: &LinkedThreadPane, palette: &Palette) -> El {
    let mut content = col()
        .key("linked-thread/timeline")
        .role("log")
        .label(pane.title.clone())
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(18.0);
    if pane.loaded {
        if pane.history_failed {
            content = content.child(
                text("Could not load earlier turns. Try again.")
                    .key("linked-thread/history-error")
                    .font(palette.ui(type_::SMALL))
                    .color(palette.error),
            );
        }
        let kit = palette.kit();
        content = content.children(rows::thread_rows(
            app,
            &pane.entries,
            pane.working.then_some(None),
            &kit,
            palette,
        ));
    } else if pane.failure.is_none() {
        content = content.child(
            row()
                .key("linked-thread/reading")
                .gap(8.0)
                .center_y()
                .child(spinner(14.0, palette.muted))
                .child(
                    text(format!("Reading from {}…", pane.target.label))
                        .font(palette.ui(type_::BODY))
                        .color(palette.muted),
                ),
        );
    }
    content = content.children(failure_alert(pane, palette));
    col()
        .key("linked-thread/scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_fade(ScrollFade::strength(16.0))
        .child(content)
}

/// The pane: a sheet along the window's right edge over its own dimmed backdrop. Escape, a
/// press outside or Close puts it away, and with it the stream.
pub fn pane(app: &App, palette: &Palette, window: (f32, f32)) -> Option<[El; 2]> {
    let pane = app.linked_thread.as_ref()?;
    let width = PANE_MAX.min(window.0 * 0.6).max(window.0.min(360.0));
    let sheet = col()
        .key("linked-thread/pane")
        .role("dialog")
        .label(pane.title.clone())
        .w(width)
        .h_full()
        .fill(palette.background)
        .border_sides([0.0, 0.0, 0.0, 1.0], palette.border)
        .shadow(
            24.0,
            48.0,
            Color::BLACK.alpha(if palette.dark { 0.5 } else { 0.2 }),
        )
        .modal(true, App::close_linked_thread)
        .child(header(pane, palette))
        .child(body(app, pane, palette))
        .child(read_only_bar(pane, palette));
    Some([
        motion::dialog_backdrop(palette.backdrop("linked-thread/scrim")),
        motion::panel_slide(
            row()
                .key("linked-thread/layer")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .justify_end()
                .child(sheet),
            Edge::Trailing,
        ),
    ])
}

#[cfg(test)]
mod tests {
    use rune::Env;
    use serde_json::json;
    use t3_client_runtime::ClientError;

    use crate::app::UiCommand;
    use crate::app::tests::{app, config, golden, sent, settle};
    use crate::view::links::ThreadLink;

    #[test]
    fn a_remote_subagent_opens_read_only_through_this_environment() {
        let (mut app, mut receiver) = app();
        app.store.update(|state| {
            state.set_config(config(|config| {
                config["environment"]["environmentId"] = json!("boat");
                config["environment"]["label"] = json!("Boat");
            }));
        });
        app.refresh();
        sent(&mut receiver);
        app.open_thread_link(&ThreadLink {
            environment_id: Some("studio".to_owned()),
            thread_id: "remote-1".to_owned(),
        });
        let commands = sent(&mut receiver);
        let [UiCommand::OpenLinkedThread(session)] = commands.as_slice() else {
            panic!("the pane asks its session to read the thread: {commands:?}");
        };
        let session = session.clone();
        assert_eq!(session.target.via_environment_id, "boat");
        assert!(app.vm.notice.is_none(), "no dead-end toast");

        let mut runtime = crate::app()
            .init(move || app)
            .headless_runtime((1300.0, 800.0), Env::new(true, 1.0));
        settle(&mut runtime);
        assert!(runtime.presented("linked-thread/reading").is_some());
        assert!(runtime.presented("linked-thread/connect").is_some());

        let mut projection = golden("OrchestrationV2ThreadProjection", "withTurnItems");
        projection["thread"]["id"] = json!("remote-1");
        projection["thread"]["title"] = json!("Survey the parity gaps");
        session.apply(&json!({
            "kind": "snapshot", "snapshotSequence": 4, "projection": projection,
            "historyCursor": "cursor-1", "hasMoreHistory": true,
        }));
        settle(&mut runtime);
        let pane = runtime.state.linked_thread.as_ref().expect("the pane");
        assert!(
            pane.loaded && !pane.entries.is_empty(),
            "its rows read through"
        );
        assert_eq!(pane.title, "Survey the parity gaps");
        assert!(runtime.presented("linked-thread/load-earlier").is_some());
        let status = runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("linked-thread/status"))
            .and_then(|element| element.text)
            .expect("the read-only bar");
        assert!(status.starts_with("On studio via Boat"), "{status}");

        session.refuse(&ClientError::Closed);
        settle(&mut runtime);
        assert!(
            runtime.presented("linked-thread/retry").is_some(),
            "a read that can succeed again offers Try again over what was read"
        );

        runtime.update(|app, _| app.close_linked_thread());
        settle(&mut runtime);
        assert!(runtime.presented("linked-thread/pane").is_none());
    }
}
