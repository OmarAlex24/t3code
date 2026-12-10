//! The runtime thread of a windowed app: it owns the tokio runtime, the client and the servers
//! the window started, applies server state to the store, runs [`UiCommand`]s, switches servers
//! when asked and wakes the window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rune::Waker;
use t3_client_runtime::auth::ServerEndpoint;
use t3_client_runtime::commands;
use t3_client_runtime::local_server::{
    discover_live_t3_server, discover_running_server, is_live_t3_home, probe_environment,
};
use t3_client_runtime::paired_session::{self, PairedSession, SavedPairing};
use t3_client_runtime::session::{
    BearerConnector, BootstrapConnector, Connector, Session, SessionHandle,
};
use t3_client_runtime::store::{
    ConnectionStatus, FailedSend, NoticeTone, ServerLink, ServerLinkKind, VcsOutcome,
};
use t3_client_runtime::wire::TerminalOpenInput;
use t3_client_runtime::{ClientError, ClientStore, StoreHandle, T3Client, sync};
use tokio::sync::{mpsc, oneshot};

use crate::app::{DRAWER_TERMINAL_ID, GitOp, Link, UiCommand};
use crate::autostart::{self, AutoStart, ManagedServer, Plan};
use crate::favicons::{self, FaviconCache, Source};
use crate::view::composer_mentions::{self, SearchTarget};

/// Where the window's server is.
#[derive(Clone, PartialEq, Eq)]
pub enum Target {
    /// A running server and a bootstrap (or one-time pairing) credential for it.
    Remote {
        /// The server's HTTP origin.
        origin: String,
        /// The desktop bootstrap token.
        bootstrap_token: String,
    },
    /// A server this app starts for `t3_home`, the way the desktop app does.
    Local {
        /// The `t3-server` binary.
        binary: PathBuf,
        /// Its state directory.
        t3_home: PathBuf,
    },
    /// The server already running for a state directory, else one this app starts.
    Auto(AutoStart),
    /// A server paired with before, reconnected with the bearer saved in `local`'s state
    /// directory; `local` is the window's own server to fall back to.
    Paired {
        /// The saved session.
        session: PairedSession,
        /// The window's own server.
        local: AutoStart,
    },
}

impl Target {
    /// The plan a local target follows; `None` for a remote one.
    fn auto(&self) -> Option<AutoStart> {
        match self {
            Self::Remote { .. } | Self::Paired { .. } => None,
            Self::Local { binary, t3_home } => Some(AutoStart {
                plan: Plan::Home(t3_home.clone()),
                server_bin: Some(binary.clone()),
                cli_bin: None,
            }),
            Self::Auto(auto) => Some(auto.clone()),
        }
    }

    /// The window's own server: the target's local plan, or a paired target's fallback.
    fn local(&self) -> Option<AutoStart> {
        match self {
            Self::Paired { local, .. } => Some(local.clone()),
            other => other.auto(),
        }
    }

    /// The state directory a pairing is remembered in: the app's own one, never a scratch
    /// (`--isolated`), explicit (`--t3-home`) or `--server` window's.
    fn paired_home(&self) -> Option<PathBuf> {
        match self {
            Self::Auto(AutoStart {
                plan: Plan::Home(home),
                ..
            })
            | Self::Paired {
                local:
                    AutoStart {
                        plan: Plan::Home(home),
                        ..
                    },
                ..
            } if !is_live_t3_home(home) => Some(home.clone()),
            _ => None,
        }
    }

    /// The session saved in the app's state directory, when it has one, else this target.
    fn resume_saved(self) -> Self {
        match (&self, self.paired_home()) {
            (Self::Auto(local), Some(home)) => match paired_session::load(&home) {
                Some(session) => Self::Paired {
                    session,
                    local: local.clone(),
                },
                None => self,
            },
            _ => self,
        }
    }
}

impl std::fmt::Debug for Target {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Remote { origin, .. } => formatter
                .debug_struct("Remote")
                .field("origin", origin)
                .field("bootstrap_token", &"[REDACTED]")
                .finish(),
            Self::Local { binary, t3_home } => formatter
                .debug_struct("Local")
                .field("binary", binary)
                .field("t3_home", t3_home)
                .finish(),
            Self::Auto(auto) => formatter.debug_tuple("Auto").field(auto).finish(),
            Self::Paired { session, local } => formatter
                .debug_struct("Paired")
                .field("session", session)
                .field("local", local)
                .finish(),
        }
    }
}

/// Where the window's waker goes once Rune hands it over (`AppSpec::setup`).
pub type WakerSlot = Arc<Mutex<Option<Waker>>>;

/// Owns the runtime thread: dropping it stops every server the window started and joins the
/// thread, so no `t3-server` outlives the window.
pub struct BridgeGuard {
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for BridgeGuard {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A cache of images read from whichever server the window is connected to.
#[derive(Clone)]
struct Followed {
    cache: Arc<FaviconCache>,
    source: Arc<Mutex<Option<Arc<Source>>>>,
}

impl Followed {
    fn new(waker: &WakerSlot, side: f32, max_bytes: usize) -> Self {
        let source: Arc<Mutex<Option<Arc<Source>>>> = Arc::default();
        let current = Arc::clone(&source);
        let read: Arc<Source> = Arc::new(move |key: &str| {
            let source = current
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()?;
            source(key)
        });
        let waker = Arc::clone(waker);
        let cache = FaviconCache::sized(read, Arc::new(move || wake(&waker)), side, max_bytes);
        Self {
            cache: Arc::new(cache),
            source,
        }
    }

    /// Reads through `source` from now on (nothing while disconnected); a new server forgets
    /// every image, so one server's never show for another's.
    fn follow(&self, source: Option<Arc<Source>>) {
        let connected = source.is_some();
        *self.source.lock().unwrap_or_else(PoisonError::into_inner) = source;
        if connected {
            self.cache.clear();
        }
    }
}

/// The window's project icons and message images, and the server they are read from: each
/// connect (another server's, or the same one's again) asks anew.
#[derive(Clone)]
struct Favicons {
    icons: Followed,
    attachments: Followed,
}

impl Favicons {
    fn new(waker: &WakerSlot) -> Self {
        Self {
            icons: Followed::new(waker, favicons::TILE, favicons::MAX_FAVICON_BYTES),
            attachments: Followed::new(waker, favicons::ATTACHMENT_SIDE, commands::MAX_IMAGE_BYTES),
        }
    }

    /// Reads through `client` from now on.
    fn follow(&self, client: Option<&T3Client>) {
        let runtime = tokio::runtime::Handle::current;
        self.icons
            .follow(client.map(|client| favicons::server_source(client.clone(), runtime())));
        self.attachments
            .follow(client.map(|client| favicons::attachment_source(client.clone(), runtime())));
    }

    fn clear(&self) {
        self.icons.cache.clear();
        self.attachments.cache.clear();
    }
}

/// Starts the runtime thread; returns the link the window sends commands through and the guard
/// that stops it.
#[must_use]
pub fn start(target: Target, store: &StoreHandle, waker: WakerSlot) -> (Link, BridgeGuard) {
    let (commands, received) = mpsc::unbounded_channel();
    let (shutdown, shutdown_rx) = oneshot::channel();
    let favicons = Favicons::new(&waker);
    let link = Link {
        commands,
        waker: Arc::clone(&waker),
        favicons: Some(Arc::clone(&favicons.icons.cache)),
        attachment_images: Some(Arc::clone(&favicons.attachments.cache)),
    };
    let thread_store = store.clone();
    let spawned = std::thread::Builder::new()
        .name("t3-client-runtime".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => runtime.block_on(run_until_shutdown(
                    target,
                    thread_store,
                    received,
                    waker,
                    favicons,
                    shutdown_rx,
                )),
                Err(error) => thread_store.update(|state| {
                    state.set_connection(ConnectionStatus::Offline(error.to_string()));
                }),
            }
        });
    let thread = match spawned {
        Ok(thread) => Some(thread),
        Err(error) => {
            store.update(|state| {
                state.set_connection(ConnectionStatus::Offline(error.to_string()));
            });
            None
        }
    };
    let guard = BridgeGuard {
        shutdown: Some(shutdown),
        thread,
    };
    (link, guard)
}

pub(crate) fn wake(slot: &WakerSlot) {
    let waker = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(waker) = waker {
        waker();
    }
}

/// The servers this window started, kept running while it is connected elsewhere so switching
/// back is instant, the plan its own local server follows, and where a pairing is remembered.
struct Servers {
    managed: Vec<ManagedServer>,
    local: Option<AutoStart>,
    paired_home: Option<PathBuf>,
}

impl Servers {
    fn saved(&self) -> SavedHome {
        SavedHome {
            home: self.paired_home.clone(),
            local: self.local.clone(),
        }
    }
}

/// Where the window remembers a pairing, and its own server to fall back to.
#[derive(Clone)]
struct SavedHome {
    home: Option<PathBuf>,
    local: Option<AutoStart>,
}

impl SavedHome {
    fn session(&self) -> Option<PairedSession> {
        paired_session::load(self.home.as_deref()?)
    }

    /// Shows what is saved on disk now.
    fn show(&self, store: &StoreHandle) {
        let saved = self.session().map(|session| SavedPairing::from(&session));
        store.update(|state| state.set_saved_session(saved));
    }

    /// The saved paired session, as a target.
    fn target(&self) -> Option<Target> {
        Some(Target::Paired {
            session: self.session()?,
            local: self.local.clone()?,
        })
    }

    /// Forgets the saved paired session.
    fn forget(&self, store: &StoreHandle) {
        if let Some(home) = &self.home
            && let Err(error) = paired_session::clear(home)
        {
            tracing::warn!(%error, "could not forget the saved pairing");
        }
        store.update(|state| state.set_saved_session(None));
    }
}

/// Looks for the live `~/.t3` server in the background (read-only) and records what it found.
fn discover_live(store: &StoreHandle) {
    let store = store.clone();
    tokio::spawn(async move {
        let live = discover_live_t3_server().await;
        store.update(|state| state.set_live_t3_server(live));
    });
}

/// Serves `target` until the window shuts the bridge down (or drops its link), switching servers
/// when the window asks; then stops every server it started without blocking a runtime thread.
async fn run_until_shutdown(
    target: Target,
    store: StoreHandle,
    mut commands_rx: mpsc::UnboundedReceiver<UiCommand>,
    waker: WakerSlot,
    favicons: Favicons,
    mut shutdown: oneshot::Receiver<()>,
) {
    tokio::spawn({
        let waker = Arc::clone(&waker);
        let mut revisions = store.subscribe();
        async move {
            while revisions.changed().await.is_ok() {
                wake(&waker);
            }
        }
    });
    let mut target = target.resume_saved();
    let mut servers = Servers {
        managed: Vec::new(),
        local: target.local(),
        paired_home: target.paired_home(),
    };
    servers.saved().show(&store);
    discover_live(&store);
    loop {
        let next = tokio::select! {
            next = run(&target, &store, &mut commands_rx, &mut servers, &favicons) => next,
            _ = &mut shutdown => None,
        };
        let Some(next) = next else { break };
        if next != target {
            store.update(ClientStore::reset_for_new_server);
            favicons.clear();
        }
        target = next;
    }
    for server in servers.managed {
        server.shutdown().await;
    }
}

/// The connector for `target`, reusing a server this window already started; a server it starts
/// lands in `servers` as soon as it is up, so shutdown stops it.
async fn connector(
    target: &Target,
    servers: &mut Servers,
) -> Result<(Connector, ServerLink), ClientError> {
    let paired = |endpoint: &ServerEndpoint| ServerLink {
        origin: endpoint.origin().trim_end_matches('/').to_owned(),
        kind: ServerLinkKind::Paired,
    };
    let Some(auto) = target.auto() else {
        return match (target, &servers.paired_home) {
            (
                Target::Remote {
                    origin,
                    bootstrap_token,
                },
                home,
            ) => {
                let endpoint = ServerEndpoint::parse(origin)?;
                let link = paired(&endpoint);
                let connector = BootstrapConnector::new(endpoint, bootstrap_token.clone());
                let connector = match home {
                    Some(home) => connector.remembering(home.clone()),
                    None => connector,
                };
                Ok((Connector::Bootstrap(connector), link))
            }
            (Target::Paired { session, .. }, Some(home)) => {
                let link = paired(&session.endpoint()?);
                let connector = BearerConnector::new(home.clone(), session.clone());
                Ok((Connector::Bearer(connector), link))
            }
            _ => Err(ClientError::Process("no server to connect to".into())),
        };
    };
    servers.managed.retain_mut(|server| !server.has_exited());
    let started = match servers
        .managed
        .iter()
        .find_map(|server| autostart::reuse(server, &auto.plan))
    {
        Some(started) => started,
        None => autostart::start(&auto).await?,
    };
    if let Some(managed) = started.managed {
        servers.managed.push(managed);
    }
    Ok((
        Connector::Bootstrap(BootstrapConnector::new(
            started.endpoint,
            started.bootstrap_token,
        )),
        started.link,
    ))
}

/// Connects to `target` and serves the window until it asks for another server (answered), or
/// goes away (`None`). A server that cannot be reached leaves the window offline, still taking a
/// retry or another server.
async fn run(
    target: &Target,
    store: &StoreHandle,
    commands_rx: &mut mpsc::UnboundedReceiver<UiCommand>,
    servers: &mut Servers,
    favicons: &Favicons,
) -> Option<Target> {
    store.update(|state| state.set_connection(ConnectionStatus::Connecting));
    let (connector, link) = match connector(target, servers).await {
        Ok(connected) => connected,
        Err(error) => {
            store
                .update(|state| state.set_connection(ConnectionStatus::Offline(error.to_string())));
            loop {
                match commands_rx.recv().await? {
                    UiCommand::Reconnect => return Some(target.clone()),
                    UiCommand::Connect(next) => {
                        if let Some(next) = preflight(store, next).await {
                            return Some(next);
                        }
                    }
                    UiCommand::ConnectLocal => return Some(local_target(servers)),
                    UiCommand::DisconnectPaired => {
                        servers.saved().forget(store);
                        if target.auto().is_none() {
                            return Some(local_target(servers));
                        }
                    }
                    UiCommand::ConnectSaved => {
                        if let Some(saved) = servers.saved().target() {
                            return Some(saved);
                        }
                    }
                    UiCommand::DiscoverLive => discover_live(store),
                    command => refuse_offline(store, &command),
                }
            }
        }
    };
    let local = target.auto();
    store.update(|state| state.set_server_link(link.clone()));
    let saved = servers.saved();
    let session = Session::new();
    let handle = session.handle();
    let switch = tokio::select! {
        () = session.run(store, || connector.connect()) => return None,
        next = serve(&handle, store, commands_rx, &saved, favicons, local.is_some()) => next?,
        () = watch_local(store, servers, local.as_ref(), &link) => Switch::Restart,
    };
    match switch {
        Switch::To(next) => Some(*next),
        Switch::Local => Some(local_target(servers)),
        Switch::Restart => Some(target.clone()),
    }
}

/// How often the bridge looks at the local server.
const LOCAL_WATCH_INTERVAL: Duration = Duration::from_secs(1);

/// How many looks in a row a joined server may fail before it counts as gone.
const JOINED_MISSES: u32 = 3;

/// Resolves when the local server this window is connected to is gone, so it is found (or
/// started) again instead of retrying a dead address forever: a server this window started has
/// exited, or a joined one stopped answering while the window is disconnected. While the window
/// is paired elsewhere (`local` is `None`), it never resolves and keeps the local card's status.
async fn watch_local(
    store: &StoreHandle,
    servers: &mut Servers,
    local: Option<&AutoStart>,
    link: &ServerLink,
) {
    let mut misses = 0;
    loop {
        match (local, &link.kind) {
            (None, _) => {
                let live = local_server_live(servers).await;
                store.update(|state| state.set_local_server_live(live));
            }
            (Some(auto), ServerLinkKind::Started { .. }) => {
                let exited = servers
                    .managed
                    .iter_mut()
                    .find(|server| server.serves(&auto.plan))
                    .is_none_or(ManagedServer::has_exited);
                if exited {
                    return;
                }
            }
            (Some(_), ServerLinkKind::Joined { t3_home }) => {
                let connected = store.read(|state| state.connection() == ConnectionStatus::Live);
                misses = if connected || discover_running_server(Path::new(t3_home)).await.is_some()
                {
                    0
                } else {
                    misses + 1
                };
                if misses >= JOINED_MISSES {
                    return;
                }
            }
            (Some(_), ServerLinkKind::Paired) => {}
        }
        tokio::time::sleep(LOCAL_WATCH_INTERVAL).await;
    }
}

/// Whether this computer's own server answers: the one this window started for its plan, else
/// the one another process runs for its state directory.
async fn local_server_live(servers: &mut Servers) -> bool {
    let Some(local) = servers.local.clone() else {
        return false;
    };
    if let Some(server) = servers
        .managed
        .iter_mut()
        .find(|server| server.serves(&local.plan))
    {
        return !server.has_exited();
    }
    match &local.plan {
        Plan::Home(home) => discover_running_server(home).await.is_some(),
        Plan::Isolated => false,
    }
}

/// The window's own local server: the plan it started with, else the app's default directory.
fn local_target(servers: &Servers) -> Target {
    servers
        .local
        .clone()
        .or_else(|| t3_client_runtime::local_server::default_t3_home().map(AutoStart::home))
        .map_or_else(
            || {
                Target::Auto(AutoStart {
                    plan: Plan::Isolated,
                    server_bin: None,
                    cli_bin: None,
                })
            },
            Target::Auto,
        )
}

/// How long a server being paired gets to describe itself.
const PAIR_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Checks that a server the window was asked to pair with answers as a T3 server, before the
/// window forgets the current one and before the pairing token is sent anywhere; a server that
/// does not stays unpaired, with why in the pairing form.
async fn preflight(store: &StoreHandle, next: Target) -> Option<Target> {
    let Target::Remote { origin, .. } = &next else {
        return Some(next);
    };
    let checked = match ServerEndpoint::parse(origin) {
        Ok(endpoint) => probe_environment(&endpoint, PAIR_PROBE_TIMEOUT)
            .await
            .map(drop),
        Err(error) => Err(error),
    };
    match checked {
        Ok(()) => Some(next),
        Err(error) => {
            store.update(|state| state.fail_pairing(error.to_string()));
            None
        }
    }
}

/// Answers a command the server never got because the window is offline.
fn refuse_offline(store: &StoreHandle, command: &UiCommand) {
    // A keystroke after `@` is no error worth a notice; the drawer says it.
    if let UiCommand::SearchProjectEntries { cwd, query, ticket } = command {
        let target = SearchTarget {
            cwd: cwd.clone(),
            query: query.clone(),
        };
        ticket.answer(target, Err(ClientError::Closed));
        return;
    }
    // The view says it inline, with its own Retry.
    if let UiCommand::Utility(read) = command {
        read.refuse("Not connected to the server yet; try again once it is live.");
        return;
    }
    // The window asks again once it is live.
    if matches!(command, UiCommand::WatchSideChat { .. }) {
        return;
    }
    // The pane says it inline, with its own Try again, and reads again once the window is live.
    if let UiCommand::OpenLinkedThread(session) = command {
        session.refuse(&ClientError::Closed);
        return;
    }
    store.update(|state| {
        state.push_notice(
            NoticeTone::Error,
            "Not connected to the server yet; try again once it is live.",
        );
    });
    match command {
        UiCommand::RespondRuntimeRequest { request_id, .. } => {
            store.update(|state| state.fail_response(request_id));
        }
        UiCommand::CreateThread { thread_id, .. } => {
            store.update(|state| state.fail_thread_create(thread_id));
        }
        UiCommand::ForkSideChat {
            target_thread_id, ..
        } => {
            store.update(|state| state.fail_side_chat(target_thread_id));
        }
        UiCommand::Git { cwd, .. } => store.update(|state| {
            state.push_vcs_outcome(VcsOutcome {
                cwd: cwd.clone(),
                result: Err("Not connected to the server.".into()),
            });
        }),
        _ => {}
    }
}

/// Where the window asked to go next.
enum Switch {
    /// Another server.
    To(Box<Target>),
    /// The window's own local server.
    Local,
    /// The same local server, found (or started) again.
    Restart,
}

/// What the command loop keeps between commands.
#[derive(Default)]
struct Open {
    /// The open thread and its checkout.
    thread: Option<(String, Option<String>)>,
    /// The sequence its projection was loaded at.
    loaded_sequence: Option<u64>,
    /// The sequence its projection last failed to load at; shell ticks below it do not retry.
    failed_sequence: Option<u64>,
    /// The drawer terminal asked for, reattached after a reconnect.
    drawer: Option<(String, String)>,
    /// The drawer terminals observed on the current connection, by thread.
    terminals: HashMap<String, tokio::task::JoinHandle<()>>,
    /// The drawer's last size, so a reopened terminal starts at it.
    size: Option<(u16, u16)>,
    /// The side chat shown beside the open thread, its projection kept loaded the same way.
    side_chat: Option<String>,
    /// The sequence the side chat's projection was loaded at.
    side_loaded: Option<u64>,
    /// The sequence its projection last failed to load at.
    side_failed: Option<u64>,
}

fn notice(store: &StoreHandle, what: &str, error: &ClientError) {
    let text = format!("{what}: {error}");
    store.update(|state| state.push_notice(NoticeTone::Error, text));
}

/// Runs commands against whichever client the session holds, and follows reconnects. A retry
/// of a `local` server finds (or starts) it again, since the one it reached may be gone.
async fn serve(
    handle: &SessionHandle,
    store: &StoreHandle,
    commands_rx: &mut mpsc::UnboundedReceiver<UiCommand>,
    saved: &SavedHome,
    favicons: &Favicons,
    local: bool,
) -> Option<Switch> {
    let mut clients = handle.subscribe();
    let mut revisions = store.subscribe();
    let mut open = Open::default();
    let mut archive_load: Option<tokio::task::JoinHandle<()>> = None;
    let writes = spawn_terminal_writer(handle.clone(), store.clone());
    loop {
        tokio::select! {
            command = commands_rx.recv() => {
                match command? {
                    UiCommand::Connect(next) => {
                        if let Some(next) = preflight(store, next).await {
                            return Some(Switch::To(Box::new(next)));
                        }
                    }
                    UiCommand::ConnectLocal => return Some(Switch::Local),
                    UiCommand::DisconnectPaired => {
                        saved.forget(store);
                        if !local {
                            return Some(Switch::Local);
                        }
                    }
                    UiCommand::ConnectSaved => {
                        if let Some(saved) = saved.target() {
                            return Some(Switch::To(Box::new(saved)));
                        }
                    }
                    UiCommand::DiscoverLive => discover_live(store),
                    UiCommand::WatchSideChat { thread_id } => {
                        watch_side_chat(handle, store, &mut open, thread_id).await;
                    }
                    UiCommand::Reconnect if local => return Some(Switch::Restart),
                    command => command_step(handle, store, &mut open, &writes, command).await,
                }
            }
            changed = clients.changed() => {
                if changed.is_err() {
                    return None;
                }
                for (_, observer) in open.terminals.drain() {
                    observer.abort();
                }
                open.loaded_sequence = None;
                open.failed_sequence = None;
                open.side_loaded = None;
                open.side_failed = None;
                favicons.follow(handle.client().as_ref());
                if let Some(client) = handle.client() {
                    // A pairing saves its session as it connects; a followed server moved it.
                    saved.show(store);
                    refresh_open(&client, store, &mut open).await;
                    refresh_side_chat(&client, store, &mut open).await;
                    if let Some((thread_id, cwd)) = open.drawer.clone()
                        && let Some(observer) =
                            open_terminal(&client, store, &thread_id, cwd, open.size).await
                    {
                        open.terminals.insert(thread_id, observer);
                    }
                }
            }
            changed = revisions.changed() => {
                if changed.is_err() {
                    return None;
                }
                let Some(client) = handle.client() else { continue };
                refresh_open(&client, store, &mut open).await;
                refresh_side_chat(&client, store, &mut open).await;
                if store.read(ClientStore::archive_stale)
                    && archive_load.as_ref().is_none_or(tokio::task::JoinHandle::is_finished)
                {
                    archive_load = Some(spawn_logged(&client, store, "archived threads", |client, store| async move {
                        sync::load_archived(&client, &store).await
                    }));
                }
            }
        }
    }
}

/// Runs `work` in the background; a failure becomes a notice naming `what`.
fn spawn_logged<F, Fut>(
    client: &T3Client,
    store: &StoreHandle,
    what: &'static str,
    work: F,
) -> tokio::task::JoinHandle<()>
where
    F: FnOnce(T3Client, StoreHandle) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Result<(), ClientError>> + Send + 'static,
{
    let (client, store) = (client.clone(), store.clone());
    tokio::spawn(async move {
        if let Err(error) = work(client, store.clone()).await {
            notice(&store, &format!("Could not load {what}"), &error);
        }
    })
}

/// Dispatches `command` in the background; a refusal becomes a notice.
fn dispatch(
    client: &T3Client,
    store: &StoreHandle,
    what: &'static str,
    command: serde_json::Value,
) {
    let (client, store) = (client.clone(), store.clone());
    tokio::spawn(async move {
        if let Err(error) = client.dispatch_command(command).await {
            notice(&store, what, &error);
        }
    });
}

fn command_id() -> Option<String> {
    commands::new_id("cmd").ok()
}

async fn command_step(
    handle: &SessionHandle,
    store: &StoreHandle,
    open: &mut Open,
    writes: &mpsc::UnboundedSender<(String, String)>,
    command: UiCommand,
) {
    if command == UiCommand::Reconnect {
        handle.reconnect();
        return;
    }
    if let UiCommand::WriteTerminal { thread_id, data } = command {
        let _ = writes.send((thread_id, data));
        return;
    }
    if command == UiCommand::CloseTerminalDrawer {
        open.drawer = None;
        return;
    }
    let Some(client) = handle.client() else {
        refuse_offline(store, &command);
        return;
    };
    let Some(command_id) = command_id() else {
        return;
    };
    match command {
        UiCommand::OpenThread { thread_id, cwd } => {
            open.loaded_sequence = None;
            open.failed_sequence = None;
            open.thread = Some((thread_id, cwd));
            refresh_open(&client, store, open).await;
        }
        UiCommand::RetryThread { thread_id } => {
            if open
                .thread
                .as_ref()
                .is_some_and(|(open_id, _)| *open_id == thread_id)
            {
                open.loaded_sequence = None;
                open.failed_sequence = None;
                refresh_open(&client, store, open).await;
            }
        }
        UiCommand::CreateThread { ref thread_id, .. } => {
            open.loaded_sequence = None;
            open.failed_sequence = None;
            open.thread = Some((thread_id.clone(), None));
            dispatch_command(&client, store, &command_id, command);
        }
        UiCommand::OpenTerminal { thread_id, cwd } => {
            open.drawer = Some((thread_id.clone(), cwd.clone()));
            // A shell that exited (or whose observer ended) starts again on reopen.
            let ended = store.read(|state| {
                state
                    .terminal(&thread_id, DRAWER_TERMINAL_ID)
                    .is_some_and(|terminal| {
                        terminal.status != "running" && terminal.status != "starting"
                    })
            });
            let observed = open
                .terminals
                .get(&thread_id)
                .is_some_and(|observer| !observer.is_finished());
            if (!observed || ended)
                && let Some(observer) =
                    open_terminal(&client, store, &thread_id, cwd, open.size).await
                && let Some(previous) = open.terminals.insert(thread_id, observer)
            {
                previous.abort();
            }
        }
        UiCommand::ResizeTerminal { cols, rows, .. } => {
            open.size = Some((cols, rows));
            request(&client, store, command_id, command);
        }
        UiCommand::LoadEarlierHistory { thread_id } => {
            let store = store.clone();
            tokio::spawn(async move {
                sync::load_earlier_history(&client, &store, &thread_id).await;
            });
        }
        UiCommand::Send { .. }
        | UiCommand::Interrupt { .. }
        | UiCommand::SetSettled { .. }
        | UiCommand::SnoozeThread { .. }
        | UiCommand::UnsnoozeThread { .. }
        | UiCommand::SetPinned { .. }
        | UiCommand::ForkFromRun { .. }
        | UiCommand::RenameThread { .. }
        | UiCommand::ArchiveThread { .. }
        | UiCommand::DeleteThread { .. }
        | UiCommand::SetRuntimeMode { .. }
        | UiCommand::RespondRuntimeRequest { .. } => {
            dispatch_command(&client, store, &command_id, command);
        }
        UiCommand::Utility(read) => {
            tokio::spawn(async move { read.run(&client).await });
        }
        UiCommand::OpenInEditor {
            cwd,
            editor,
            position,
        } => open_in_editor(client, store, cwd, editor, position),
        command => request(&client, store, command_id, command),
    }
}

/// `shell.openInEditor` in the background; a launcher that fails says so in a notice.
fn open_in_editor(
    client: T3Client,
    store: &StoreHandle,
    cwd: String,
    editor: String,
    position: Option<(u32, Option<u32>)>,
) {
    let store = store.clone();
    tokio::spawn(async move {
        if let Err(error) = client.open_in_editor_at(&cwd, &editor, position).await {
            notice(&store, "Could not open the editor", &error);
        }
    });
}

/// The sidebar's thread actions: what the notice says if the server refuses one, and its wire.
fn thread_action(
    command_id: &str,
    command: UiCommand,
) -> Option<(&'static str, serde_json::Value)> {
    Some(match command {
        UiCommand::SetSettled { thread_id, settled } => (
            "Could not move the thread",
            if settled {
                commands::thread_settle(command_id, &thread_id)
            } else {
                commands::thread_unsettle(command_id, &thread_id)
            },
        ),
        UiCommand::SnoozeThread {
            thread_id,
            snoozed_until,
        } => (
            "Could not snooze the thread",
            commands::thread_snooze(command_id, &thread_id, &snoozed_until),
        ),
        UiCommand::UnsnoozeThread { thread_id } => (
            "Could not wake the thread",
            commands::thread_unsnooze(command_id, &thread_id),
        ),
        UiCommand::SetPinned { thread_id, pinned } => (
            if pinned {
                "Could not pin the thread"
            } else {
                "Could not unpin the thread"
            },
            if pinned {
                commands::thread_pin(command_id, &thread_id)
            } else {
                commands::thread_unpin(command_id, &thread_id)
            },
        ),
        UiCommand::RenameThread { thread_id, title } => (
            "Failed to rename thread",
            commands::thread_rename(command_id, &thread_id, &title),
        ),
        UiCommand::ArchiveThread {
            thread_id,
            archived,
        } => (
            if archived {
                "Failed to archive thread"
            } else {
                "Failed to unarchive thread"
            },
            if archived {
                commands::thread_archive(command_id, &thread_id)
            } else {
                commands::thread_unarchive(command_id, &thread_id)
            },
        ),
        UiCommand::DeleteThread { thread_id } => (
            "Failed to delete thread",
            commands::thread_delete(command_id, &thread_id),
        ),
        UiCommand::ForkFromRun {
            source_thread_id,
            target_thread_id,
            run_id,
            title,
        } => (
            "Failed to fork this response.",
            commands::thread_fork(
                command_id,
                &source_thread_id,
                &target_thread_id,
                &run_id,
                &title,
            ),
        ),
        _ => return None,
    })
}

/// A prompt on its way out, waiting on its images' uploads.
struct OutgoingMessage {
    command_id: String,
    thread_id: String,
    message_id: String,
    text: String,
    model: Option<commands::ModelSelection>,
    responses: Vec<serde_json::Value>,
    mode: commands::DispatchMode,
}

/// Uploads each image, then sends the prompt carrying them, each bound to the chip naming it in
/// the text by the message's `context`. An upload that fails sends nothing and says which image
/// it was, so a message never goes out without the images it showed. A failed upload or
/// dispatch hands the text, images and model back to the composer.
fn send_message(
    client: &T3Client,
    store: &StoreHandle,
    message: OutgoingMessage,
    images: Vec<crate::attachments::PendingImageAttachment>,
) {
    let (client, store) = (client.clone(), store.clone());
    tokio::spawn(async move {
        let mut uploaded = Vec::with_capacity(images.len());
        let mut failure = None;
        for image in &images {
            match client
                .upload_image_attachment(&image.name, &image.mime_type, &image.bytes)
                .await
            {
                Ok(attachment) => uploaded.push(commands::BoundImageAttachment {
                    attachment,
                    context_id: image.context_id(),
                }),
                Err(error) => {
                    let what = format!(
                        "Could not upload {}, so the message was not sent",
                        image.name
                    );
                    failure = Some((what, error));
                    break;
                }
            }
        }
        if failure.is_none() {
            let mut wire = commands::message_dispatch(
                &message.command_id,
                &message.thread_id,
                &message.message_id,
                &message.text,
                &uploaded,
                message.model.as_ref(),
                message.mode,
            );
            commands::append_context_records(&mut wire, &message.responses);
            if let Err(error) = client.dispatch_command(wire).await {
                failure = Some(("Could not send the message".to_owned(), error));
            }
        }
        if let Some((what, error)) = failure {
            notice(&store, &what, &error);
            store.update(|state| {
                state.fail_send(FailedSend {
                    thread_id: message.thread_id,
                    text: message.text,
                    model: message.model,
                    images,
                });
            });
        }
    });
}

/// The orchestration commands: built and dispatched in the background; a refusal is a notice.
fn dispatch_command(client: &T3Client, store: &StoreHandle, command_id: &str, command: UiCommand) {
    let (what, wire) = match command {
        UiCommand::Send {
            thread_id,
            text,
            model,
            images,
            responses,
            mode,
        } => {
            let Ok(message_id) = commands::new_id("message") else {
                return;
            };
            let message = OutgoingMessage {
                command_id: command_id.to_owned(),
                thread_id,
                message_id,
                text,
                model,
                responses,
                mode,
            };
            send_message(client, store, message, images);
            return;
        }
        UiCommand::Interrupt { thread_id, run_id } => (
            "Could not stop the run",
            commands::run_interrupt(command_id, &thread_id, &run_id),
        ),
        UiCommand::SetSettled { .. }
        | UiCommand::SnoozeThread { .. }
        | UiCommand::UnsnoozeThread { .. }
        | UiCommand::SetPinned { .. }
        | UiCommand::ForkFromRun { .. }
        | UiCommand::RenameThread { .. }
        | UiCommand::ArchiveThread { .. }
        | UiCommand::DeleteThread { .. } => {
            let Some(thread_action) = thread_action(command_id, command) else {
                return;
            };
            thread_action
        }
        UiCommand::CreateThread {
            thread_id,
            project_id,
            model,
            runtime_mode,
        } => {
            let wire = commands::thread_create(
                command_id,
                &thread_id,
                &project_id,
                "New thread",
                &model,
                runtime_mode,
            );
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                if let Err(error) = client.dispatch_command(wire).await {
                    store.update(|state| state.fail_thread_create(&thread_id));
                    notice(&store, "Could not create the thread", &error);
                }
            });
            return;
        }
        UiCommand::SetRuntimeMode { thread_id, mode } => (
            "Could not change the runtime mode",
            commands::thread_runtime_mode_set(command_id, &thread_id, mode),
        ),
        UiCommand::RespondRuntimeRequest {
            thread_id,
            request_id,
            response,
        } => {
            let wire =
                commands::runtime_request_respond(command_id, &thread_id, &request_id, &response);
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                if let Err(error) = client.dispatch_command(wire).await {
                    store.update(|state| state.fail_response(&request_id));
                    notice(&store, "The server could not take your answer", &error);
                }
            });
            return;
        }
        _ => return,
    };
    dispatch(client, store, what, wire);
}

/// `projects.mutate` `project.update` with `pinned`, in the background; a refusal is a notice.
fn set_project_pinned(
    client: &T3Client,
    store: &StoreHandle,
    command_id: String,
    project_id: String,
    pinned: bool,
) {
    let (client, store) = (client.clone(), store.clone());
    tokio::spawn(async move {
        let mutation = serde_json::json!({
            "type": "project.update",
            "commandId": command_id,
            "projectId": project_id,
            "pinned": pinned,
        });
        if let Err(error) = client.mutate_project(mutation).await {
            let what = if pinned {
                "Could not pin the project"
            } else {
                "Could not unpin the project"
            };
            notice(&store, what, &error);
        }
    });
}

/// The other requests, each in the background; a failure the user should see is a notice.
fn request(client: &T3Client, store: &StoreHandle, command_id: String, command: UiCommand) {
    match command {
        UiCommand::ForkSideChat {
            source_thread_id,
            target_thread_id,
        } => fork_side_chat(
            client,
            store,
            &command_id,
            &source_thread_id,
            target_thread_id,
        ),
        UiCommand::AddProject {
            project_id,
            title,
            workspace_root,
        } => {
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                let mutation =
                    commands::project_create(&command_id, &project_id, &title, &workspace_root);
                match client.mutate_project(mutation).await {
                    Ok(_) => store.update(|state| {
                        state.push_notice(NoticeTone::Info, format!("Added {title}."));
                    }),
                    Err(error) => notice(&store, "Could not add the project", &error),
                }
            });
        }
        UiCommand::SetProjectPinned { project_id, pinned } => {
            set_project_pinned(client, store, command_id, project_id, pinned);
        }
        UiCommand::OpenLinkedThread(session) => drop(tokio::spawn(session.run(client.clone()))),
        UiCommand::LoadArchived => {
            spawn_logged(
                client,
                store,
                "archived threads",
                |client, store| async move { sync::load_archived(&client, &store).await },
            );
        }
        UiCommand::RefreshVcs { cwd } => {
            spawn_logged(
                client,
                store,
                "git status",
                move |client, store| async move { sync::load_vcs_status(&client, &store, &cwd).await },
            );
        }
        UiCommand::ResizeTerminal {
            thread_id,
            cols,
            rows,
        } => {
            let client = client.clone();
            tokio::spawn(async move {
                if let Err(error) = client
                    .terminal_resize(&thread_id, DRAWER_TERMINAL_ID, cols, rows)
                    .await
                {
                    tracing::debug!(%error, "terminal.resize failed");
                }
            });
        }
        UiCommand::ClearTerminal { thread_id } => {
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                if let Err(error) = client.terminal_clear(&thread_id, DRAWER_TERMINAL_ID).await {
                    notice(&store, "Could not clear the terminal", &error);
                }
            });
        }
        UiCommand::SearchProjectEntries { cwd, query, ticket } => {
            let client = client.clone();
            tokio::spawn(async move {
                // Debounced: a newer keystroke's search replaces this one before it goes out.
                tokio::time::sleep(composer_mentions::SEARCH_DEBOUNCE).await;
                if !ticket.is_current() {
                    return;
                }
                let result = client
                    .search_project_entries(&cwd, &query, composer_mentions::SEARCH_LIMIT)
                    .await;
                ticket.answer(SearchTarget { cwd, query }, result);
            });
        }
        command @ (UiCommand::LoadSettings
        | UiCommand::SaveSettings { .. }
        | UiCommand::RefreshProviders
        | UiCommand::UpdateProviders { .. }) => settings_request(client, store, command),
        command @ (UiCommand::LoadGit { .. }
        | UiCommand::Git { .. }
        | UiCommand::LoadMcp
        | UiCommand::SetMcpEnabled { .. }
        | UiCommand::SaveKeybinding { .. }
        | UiCommand::ResetKeybinding { .. }) => panel_request(client, store, command),
        _ => {}
    }
}

/// The settings dialog's requests (the settings and the providers), each in the background.
fn settings_request(client: &T3Client, store: &StoreHandle, command: UiCommand) {
    match command {
        UiCommand::LoadSettings => {
            spawn_logged(client, store, "the settings", |client, store| async move {
                sync::load_settings(&client, &store).await
            });
        }
        UiCommand::SaveSettings {
            patch,
            provider_instance: mutation,
        } => {
            let (client, store) = (client.clone(), store.clone());
            // The store shows why a save failed; the form stays open to fix it.
            tokio::spawn(async move {
                let _ = sync::save_settings(&client, &store, patch, mutation).await;
            });
        }
        UiCommand::UpdateProviders { targets } => {
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                for (driver, instance_id) in targets {
                    if let Err(error) = client.update_provider(&driver, &instance_id).await {
                        notice(&store, "Could not update the provider", &error);
                    }
                }
                if let Err(error) = sync::refresh_providers(&client, &store).await {
                    notice(&store, "Could not refresh providers", &error);
                }
            });
        }
        UiCommand::RefreshProviders => {
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                match sync::refresh_providers(&client, &store).await {
                    Ok(()) => store.update(|state| {
                        state.push_notice(NoticeTone::Info, "Providers checked again.");
                    }),
                    Err(error) => notice(&store, "Could not refresh providers", &error),
                }
            });
        }
        _ => {}
    }
}

/// The panels' requests (git, MCP, keybindings), each in the background.
fn panel_request(client: &T3Client, store: &StoreHandle, command: UiCommand) {
    match command {
        UiCommand::LoadGit { cwd } => {
            spawn_logged(
                client,
                store,
                "git status",
                move |client, store| async move { sync::load_vcs(&client, &store, &cwd).await },
            );
        }
        UiCommand::Git { cwd, op } => {
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                let result = run_git(&client, &cwd, &op).await;
                // The panel shows the checkout as it is now, whatever the command did.
                let _ = sync::load_vcs(&client, &store, &cwd).await;
                store.update(|state| {
                    state.push_vcs_outcome(VcsOutcome {
                        cwd,
                        result: result.map_err(|error| error.to_string()),
                    });
                });
            });
        }
        UiCommand::LoadMcp => {
            spawn_logged(
                client,
                store,
                "the MCP servers",
                |client, store| async move { sync::load_mcp(&client, &store).await },
            );
        }
        UiCommand::SetMcpEnabled { name, enabled } => {
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                let saved = client.set_mcp_server_enabled(&name, enabled).await;
                if let Err(error) = &saved {
                    notice(&store, &format!("Could not update {name}"), error);
                }
                if let Err(error) = sync::load_mcp(&client, &store).await {
                    notice(&store, "Could not load the MCP servers", &error);
                }
            });
        }
        UiCommand::SaveKeybinding {
            command,
            key,
            when,
            replace,
        } => {
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                // One write saves the new chord and drops the one it replaces, under its `when`.
                let saved = client
                    .upsert_keybinding(
                        &key,
                        &command,
                        when.as_deref(),
                        replace.as_deref().map(|old| (old, when.as_deref())),
                    )
                    .await;
                match saved {
                    Ok(snapshot) => store.update(|state| state.set_keybindings(snapshot)),
                    Err(error) => notice(&store, "Could not save the shortcut", &error),
                }
            });
        }
        UiCommand::ResetKeybinding { command, rules } => {
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                let mut last = None;
                for (key, when) in rules {
                    match client
                        .remove_keybinding(&key, &command, when.as_deref())
                        .await
                    {
                        Ok(snapshot) => last = Some(snapshot),
                        Err(error) => {
                            notice(&store, "Could not reset the shortcut", &error);
                            break;
                        }
                    }
                }
                if let Some(snapshot) = last {
                    store.update(|state| state.set_keybindings(snapshot));
                }
            });
        }
        _ => {}
    }
}

/// Runs one git command the panel asked for; answers what the user reads on success.
async fn run_git(client: &T3Client, cwd: &str, op: &GitOp) -> Result<String, ClientError> {
    match op {
        GitOp::Checkout(branch) => client
            .vcs_switch_ref(cwd, branch)
            .await
            .map(|()| format!("Switched to {branch}.")),
        GitOp::Pull => client.vcs_pull(cwd).await.map(|pulled| {
            if pulled.status == "skipped_up_to_date" {
                format!("{} is up to date.", pulled.ref_name)
            } else {
                format!("Pulled {} into {}.", pulled.upstream_ref, pulled.ref_name)
            }
        }),
        // `vcs.refreshStatus` fetches the upstream before it reads the status.
        GitOp::Fetch => client
            .vcs_refresh_status(cwd)
            .await
            .map(|_| "Fetched.".to_owned()),
        GitOp::Init => client
            .vcs_init(cwd)
            .await
            .map(|()| "Initialized a git repository.".to_owned()),
    }
}

/// One task writes typed input in order, sending what queued up while a write was in flight
/// as one `terminal.write`.
fn spawn_terminal_writer(
    handle: SessionHandle,
    store: StoreHandle,
) -> mpsc::UnboundedSender<(String, String)> {
    let (writes, mut queued) = mpsc::unbounded_channel::<(String, String)>();
    tokio::spawn(async move {
        while let Some((thread_id, mut data)) = queued.recv().await {
            let mut next = None;
            while let Ok((more_thread, more)) = queued.try_recv() {
                if more_thread == thread_id {
                    data.push_str(&more);
                } else {
                    next = Some((more_thread, more));
                    break;
                }
            }
            for (thread_id, data) in std::iter::once((thread_id, data)).chain(next) {
                let Some(client) = handle.client() else {
                    continue;
                };
                if let Err(error) = client
                    .terminal_write(&thread_id, DRAWER_TERMINAL_ID, &data)
                    .await
                {
                    notice(&store, "Could not type into the terminal", &error);
                }
            }
        }
    });
    writes
}

/// `forkSideChat` in the background; a refusal drops the side chat the window waits on.
fn fork_side_chat(
    client: &T3Client,
    store: &StoreHandle,
    command_id: &str,
    source_thread_id: &str,
    target_thread_id: String,
) {
    let wire = commands::thread_fork_side_chat(command_id, source_thread_id, &target_thread_id);
    let (client, store) = (client.clone(), store.clone());
    tokio::spawn(async move {
        if let Err(error) = client.dispatch_command(wire).await {
            store.update(|state| state.fail_side_chat(&target_thread_id));
            notice(&store, "Could not start a side chat", &error);
        }
    });
}

/// Follows the side chat the window shows; kept while offline too, so a reconnect loads it.
async fn watch_side_chat(
    handle: &SessionHandle,
    store: &StoreHandle,
    open: &mut Open,
    thread_id: Option<String>,
) {
    open.side_loaded = None;
    open.side_failed = None;
    open.side_chat = thread_id;
    if let Some(client) = handle.client() {
        refresh_side_chat(&client, store, open).await;
    }
}

/// Reloads the side chat's projection when a shell delta at a newer sequence touched it, as
/// [`refresh_open`] does the open thread's.
async fn refresh_side_chat(client: &T3Client, store: &StoreHandle, open: &mut Open) {
    let Some(thread_id) = open.side_chat.clone() else {
        return;
    };
    let Some(sequence) = store.read(|state| {
        state
            .thread_sequence(&thread_id)
            .or_else(|| state.thread_or_archived(&thread_id).map(|_| 0))
    }) else {
        return;
    };
    let reached = |at: Option<u64>| at.is_some_and(|at| at >= sequence);
    if reached(open.side_loaded) || reached(open.side_failed) {
        return;
    }
    store.update(|state| state.clear_projection_error(&thread_id));
    match sync::load_projection(client, store, &thread_id).await {
        Ok(()) => {
            open.side_loaded = Some(sequence);
            open.side_failed = None;
        }
        Err(error) => {
            tracing::warn!(%error, thread_id, "side chat snapshot load failed");
            open.side_failed = Some(sequence);
            store.update(|state| state.set_projection_error(&thread_id, error.to_string()));
        }
    }
}

/// Reloads the open thread's projection when a shell delta at a newer sequence touched it; the
/// VCS line refreshes in the background so `git status` never holds up a send.
async fn refresh_open(client: &T3Client, store: &StoreHandle, open: &mut Open) {
    let Some((thread_id, cwd)) = &open.thread else {
        return;
    };
    // An archived thread gets no shell deltas: its projection loads once.
    let Some(sequence) = store.read(|state| {
        state
            .thread_sequence(thread_id)
            .or_else(|| state.thread_or_archived(thread_id).map(|_| 0))
    }) else {
        return;
    };
    let reached = |at: Option<u64>| at.is_some_and(|at| at >= sequence);
    if reached(open.loaded_sequence) || reached(open.failed_sequence) {
        return;
    }
    store.update(|state| state.clear_projection_error(thread_id));
    match sync::load_projection(client, store, thread_id).await {
        Ok(()) => {
            open.loaded_sequence = Some(sequence);
            open.failed_sequence = None;
        }
        Err(error) => {
            tracing::warn!(%error, thread_id, "thread snapshot load failed");
            open.failed_sequence = Some(sequence);
            store.update(|state| state.set_projection_error(thread_id, error.to_string()));
        }
    }
    let cwd = cwd.clone().or_else(|| {
        store.read(|state| {
            let thread = state.thread_or_archived(thread_id)?;
            thread
                .worktree_path
                .as_ref()
                .map(ToString::to_string)
                .or_else(|| {
                    state
                        .project(thread.project_id.as_ref())
                        .map(|project| project.workspace_root.to_string())
                })
        })
    });
    if let Some(cwd) = cwd {
        let client = client.clone();
        let store = store.clone();
        tokio::spawn(async move {
            if let Err(error) = sync::load_vcs_status(&client, &store, &cwd).await {
                tracing::warn!(%error, "vcs.refreshStatus failed");
            }
        });
    }
}

/// Opens the drawer terminal and observes it, answering the observer; `None` (with the failure
/// in the store) when the server refused, so a later toggle tries again.
async fn open_terminal(
    client: &T3Client,
    store: &StoreHandle,
    thread_id: &str,
    cwd: String,
    size: Option<(u16, u16)>,
) -> Option<tokio::task::JoinHandle<()>> {
    let (cols, rows) = size.unwrap_or((120, 16));
    let input = TerminalOpenInput {
        thread_id: thread_id.to_owned(),
        terminal_id: DRAWER_TERMINAL_ID.to_owned(),
        cwd,
        cols: Some(cols),
        rows: Some(rows),
    };
    if let Err(error) = client.terminal_open(&input).await {
        tracing::warn!(%error, "terminal.open failed");
        store.update(|state| {
            state.fail_terminal(
                thread_id,
                DRAWER_TERMINAL_ID,
                &input.cwd,
                &format!("Could not start the shell: {error}"),
            );
        });
        return None;
    }
    let client = client.clone();
    let store = store.clone();
    let thread_id = thread_id.to_owned();
    Some(tokio::spawn(async move {
        if let Err(error) =
            sync::run_terminal_sync(&client, &store, &thread_id, DRAWER_TERMINAL_ID).await
        {
            tracing::warn!(%error, "terminal.observe ended");
        }
    }))
}
