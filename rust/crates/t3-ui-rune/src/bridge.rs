//! The runtime thread of a windowed app: it owns the tokio runtime, the client and (when asked)
//! the local server, applies server state to the store, runs [`UiCommand`]s and wakes the window.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rune::Waker;
use t3_client_runtime::auth::ServerEndpoint;
use t3_client_runtime::commands;
use t3_client_runtime::local_server::{LocalServer, LocalServerOptions};
use t3_client_runtime::store::ConnectionStatus;
use t3_client_runtime::wire::TerminalOpenInput;
use t3_client_runtime::{ClientError, StoreHandle, T3Client, sync};
use tokio::sync::{mpsc, oneshot};

use crate::app::{DRAWER_TERMINAL_ID, Link, UiCommand};

/// Where the window's server is.
#[derive(Clone)]
pub enum Target {
    /// A running server and a bootstrap credential for it.
    Remote {
        /// The server's HTTP origin.
        origin: String,
        /// The desktop bootstrap token.
        bootstrap_token: String,
    },
    /// A server this app starts, the way the desktop app does.
    Local {
        /// The `t3-server` binary.
        binary: PathBuf,
        /// Its state directory.
        t3_home: PathBuf,
    },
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
        }
    }
}

/// Where the window's waker goes once Rune hands it over (`AppSpec::setup`).
pub type WakerSlot = Arc<Mutex<Option<Waker>>>;

/// Owns the runtime thread: dropping it stops the local server (if any) and joins the thread, so
/// no `t3-server` outlives the window.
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

/// Starts the runtime thread; returns the link the window sends commands through and the guard
/// that stops it.
#[must_use]
pub fn start(target: Target, store: &StoreHandle, waker: WakerSlot) -> (Link, BridgeGuard) {
    let (commands, received) = mpsc::unbounded_channel();
    let (shutdown, shutdown_rx) = oneshot::channel();
    let link = Link {
        commands,
        waker: Arc::clone(&waker),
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

fn wake(slot: &WakerSlot) {
    let waker = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(waker) = waker {
        waker();
    }
}

/// Runs the session until the window shuts the bridge down (or drops its link), then stops the
/// local server without blocking a runtime thread.
async fn run_until_shutdown(
    target: Target,
    store: StoreHandle,
    commands_rx: mpsc::UnboundedReceiver<UiCommand>,
    waker: WakerSlot,
    shutdown: oneshot::Receiver<()>,
) {
    let mut server = None;
    tokio::select! {
        () = run(target, &store, commands_rx, &waker, &mut server) => {}
        _ = shutdown => {}
    }
    if let Some(mut server) = server {
        server.shutdown().await;
    }
}

/// Connects; a local server lands in `server` as soon as it spawns, so shutdown can stop it
/// even while it is still starting.
async fn connect(
    target: Target,
    server: &mut Option<LocalServer>,
) -> Result<T3Client, ClientError> {
    match target {
        Target::Remote {
            origin,
            bootstrap_token,
        } => {
            T3Client::connect_with_bootstrap(ServerEndpoint::parse(&origin)?, &bootstrap_token)
                .await
        }
        Target::Local { binary, t3_home } => {
            let local = server.insert(LocalServer::spawn(&LocalServerOptions {
                binary,
                t3_home,
                port: None,
            })?);
            local.wait_ready(Duration::from_secs(30)).await?;
            T3Client::connect_with_bootstrap(local.endpoint().clone(), local.bootstrap_token())
                .await
        }
    }
}

async fn run(
    target: Target,
    store: &StoreHandle,
    mut commands_rx: mpsc::UnboundedReceiver<UiCommand>,
    waker: &WakerSlot,
    server: &mut Option<LocalServer>,
) {
    let mut revisions = store.subscribe();
    tokio::spawn({
        let waker = Arc::clone(waker);
        let mut revisions = store.subscribe();
        async move {
            while revisions.changed().await.is_ok() {
                wake(&waker);
            }
        }
    });
    let client = match connect(target, server).await {
        Ok(client) => client,
        Err(error) => {
            store
                .update(|state| state.set_connection(ConnectionStatus::Offline(error.to_string())));
            return;
        }
    };
    if let Err(error) = sync::load_config(&client, store).await {
        tracing::warn!(%error, "server.getConfig failed");
    }
    tokio::spawn({
        let client = client.clone();
        let store = store.clone();
        async move { sync::run_shell_sync(&client, &store).await }
    });
    let mut open: Option<(String, Option<String>)> = None;
    let mut loaded_sequence: Option<u64> = None;
    let mut terminals: HashSet<String> = HashSet::new();
    let mut archive_load: Option<tokio::task::JoinHandle<()>> = None;
    loop {
        tokio::select! {
            command = commands_rx.recv() => {
                let Some(command) = command else { return };
                match command {
                    UiCommand::OpenThread { thread_id, cwd } => {
                        loaded_sequence = None;
                        open = Some((thread_id, cwd));
                        refresh_open(&client, store, open.as_ref(), &mut loaded_sequence).await;
                    }
                    UiCommand::Send { thread_id, text } => send(&client, &thread_id, &text).await,
                    UiCommand::Interrupt { thread_id, run_id } => {
                        interrupt(&client, &thread_id, &run_id).await;
                    }
                    UiCommand::OpenTerminal { thread_id, cwd } => {
                        if !terminals.contains(&thread_id)
                            && open_terminal(&client, store, &thread_id, cwd).await
                        {
                            terminals.insert(thread_id);
                        }
                    }
                }
            }
            changed = revisions.changed() => {
                if changed.is_err() {
                    return;
                }
                refresh_open(&client, store, open.as_ref(), &mut loaded_sequence).await;
                if store.read(t3_client_runtime::ClientStore::archive_stale)
                    && archive_load.as_ref().is_none_or(tokio::task::JoinHandle::is_finished)
                {
                    archive_load = Some(tokio::spawn({
                        let client = client.clone();
                        let store = store.clone();
                        async move {
                            if let Err(error) = sync::load_archived(&client, &store).await {
                                tracing::warn!(%error, "orchestration.getArchivedShellSnapshot failed");
                            }
                        }
                    }));
                }
            }
        }
    }
}

/// Reloads the open thread's projection when a shell delta at a newer sequence touched it; the
/// VCS line refreshes in the background so `git status` never holds up a send.
async fn refresh_open(
    client: &T3Client,
    store: &StoreHandle,
    open: Option<&(String, Option<String>)>,
    loaded_sequence: &mut Option<u64>,
) {
    let Some((thread_id, cwd)) = open else {
        return;
    };
    let Some(sequence) = store.read(|state| state.thread_sequence(thread_id)) else {
        return;
    };
    if loaded_sequence.is_some_and(|loaded| loaded >= sequence) {
        return;
    }
    match sync::load_projection(client, store, thread_id).await {
        Ok(()) => *loaded_sequence = Some(sequence),
        Err(error) => tracing::warn!(%error, "orchestration.getThreadProjection failed"),
    }
    if let Some(cwd) = cwd.clone() {
        let client = client.clone();
        let store = store.clone();
        tokio::spawn(async move {
            if let Err(error) = sync::load_vcs_status(&client, &store, &cwd).await {
                tracing::warn!(%error, "vcs.refreshStatus failed");
            }
        });
    }
}

async fn send(client: &T3Client, thread_id: &str, text: &str) {
    let ids = commands::new_id("cmd")
        .and_then(|command| commands::new_id("message").map(|message| (command, message)));
    let Ok((command_id, message_id)) = ids else {
        return;
    };
    let command = commands::message_dispatch(&command_id, thread_id, &message_id, text);
    if let Err(error) = client.dispatch_command(command).await {
        tracing::warn!(%error, "message.dispatch failed");
    }
}

async fn interrupt(client: &T3Client, thread_id: &str, run_id: &str) {
    let Ok(command_id) = commands::new_id("cmd") else {
        return;
    };
    let command = commands::run_interrupt(&command_id, thread_id, run_id);
    if let Err(error) = client.dispatch_command(command).await {
        tracing::warn!(%error, "run.interrupt failed");
    }
}

/// Opens the drawer terminal and observes it; false (with the failure in the store) when the
/// server refused, so a later toggle tries again.
async fn open_terminal(
    client: &T3Client,
    store: &StoreHandle,
    thread_id: &str,
    cwd: String,
) -> bool {
    let input = TerminalOpenInput {
        thread_id: thread_id.to_owned(),
        terminal_id: DRAWER_TERMINAL_ID.to_owned(),
        cwd,
        cols: Some(120),
        rows: Some(16),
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
        return false;
    }
    let client = client.clone();
    let store = store.clone();
    let thread_id = thread_id.to_owned();
    tokio::spawn(async move {
        if let Err(error) =
            sync::run_terminal_sync(&client, &store, &thread_id, DRAWER_TERMINAL_ID).await
        {
            tracing::warn!(%error, "terminal.observe ended");
        }
    });
    true
}
