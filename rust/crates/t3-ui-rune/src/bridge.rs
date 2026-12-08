//! The runtime thread of a windowed app: it owns the tokio runtime, the client and (when asked)
//! the local server, applies server state to the store, runs [`UiCommand`]s and wakes the window.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rune::Waker;
use t3_client_runtime::auth::ServerEndpoint;
use t3_client_runtime::commands;
use t3_client_runtime::local_server::{LocalServer, LocalServerOptions};
use t3_client_runtime::session::{BootstrapConnector, Session, SessionHandle};
use t3_client_runtime::store::{ConnectionStatus, NoticeTone};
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

/// The connector for `target`; a local server lands in `server` as soon as it spawns, so
/// shutdown can stop it even while it is still starting.
async fn connector(
    target: Target,
    server: &mut Option<LocalServer>,
) -> Result<BootstrapConnector, ClientError> {
    match target {
        Target::Remote {
            origin,
            bootstrap_token,
        } => Ok(BootstrapConnector::new(
            ServerEndpoint::parse(&origin)?,
            bootstrap_token,
        )),
        Target::Local { binary, t3_home } => {
            let local = server.insert(LocalServer::spawn(&LocalServerOptions {
                binary,
                t3_home,
                port: None,
            })?);
            local.wait_ready(Duration::from_secs(30)).await?;
            Ok(BootstrapConnector::new(
                local.endpoint().clone(),
                local.bootstrap_token().to_owned(),
            ))
        }
    }
}

async fn run(
    target: Target,
    store: &StoreHandle,
    commands_rx: mpsc::UnboundedReceiver<UiCommand>,
    waker: &WakerSlot,
    server: &mut Option<LocalServer>,
) {
    tokio::spawn({
        let waker = Arc::clone(waker);
        let mut revisions = store.subscribe();
        async move {
            while revisions.changed().await.is_ok() {
                wake(&waker);
            }
        }
    });
    store.update(|state| state.set_connection(ConnectionStatus::Connecting));
    let connector = match connector(target, server).await {
        Ok(connector) => connector,
        Err(error) => {
            store
                .update(|state| state.set_connection(ConnectionStatus::Offline(error.to_string())));
            return;
        }
    };
    let session = Session::new();
    let handle = session.handle();
    tokio::select! {
        () = session.run(store, || connector.connect()) => {}
        () = serve(&handle, store, commands_rx) => {}
    }
}

/// What the command loop keeps between commands.
#[derive(Default)]
struct Open {
    /// The open thread and its checkout.
    thread: Option<(String, Option<String>)>,
    /// The sequence its projection was loaded at.
    loaded_sequence: Option<u64>,
    /// The drawer terminal asked for, reattached after a reconnect.
    drawer: Option<(String, String)>,
    /// The drawer terminals observed on the current connection, by thread.
    terminals: HashMap<String, tokio::task::JoinHandle<()>>,
    /// The drawer's last size, so a reopened terminal starts at it.
    size: Option<(u16, u16)>,
}

fn notice(store: &StoreHandle, what: &str, error: &ClientError) {
    let text = format!("{what}: {error}");
    store.update(|state| state.push_notice(NoticeTone::Error, text));
}

/// Runs commands against whichever client the session holds, and follows reconnects.
async fn serve(
    handle: &SessionHandle,
    store: &StoreHandle,
    mut commands_rx: mpsc::UnboundedReceiver<UiCommand>,
) {
    let mut clients = handle.subscribe();
    let mut revisions = store.subscribe();
    let mut open = Open::default();
    let mut archive_load: Option<tokio::task::JoinHandle<()>> = None;
    let writes = spawn_terminal_writer(handle.clone(), store.clone());
    loop {
        tokio::select! {
            command = commands_rx.recv() => {
                let Some(command) = command else { return };
                command_step(handle, store, &mut open, &writes, command).await;
            }
            changed = clients.changed() => {
                if changed.is_err() {
                    return;
                }
                for (_, observer) in open.terminals.drain() {
                    observer.abort();
                }
                open.loaded_sequence = None;
                if let Some(client) = handle.client() {
                    refresh_open(&client, store, &mut open).await;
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
                    return;
                }
                let Some(client) = handle.client() else { continue };
                refresh_open(&client, store, &mut open).await;
                if store.read(t3_client_runtime::ClientStore::archive_stale)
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
        store.update(|state| {
            state.push_notice(
                NoticeTone::Error,
                "Not connected to the server yet; try again once it is live.",
            );
        });
        match &command {
            UiCommand::RespondRuntimeRequest { request_id, .. } => {
                store.update(|state| state.fail_response(request_id));
            }
            UiCommand::CreateThread { thread_id, .. } => {
                store.update(|state| state.fail_thread_create(thread_id));
            }
            _ => {}
        }
        return;
    };
    let Some(command_id) = command_id() else {
        return;
    };
    match command {
        UiCommand::OpenThread { thread_id, cwd } => {
            open.loaded_sequence = None;
            open.thread = Some((thread_id, cwd));
            refresh_open(&client, store, open).await;
        }
        UiCommand::CreateThread { ref thread_id, .. } => {
            open.loaded_sequence = None;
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
        UiCommand::Send { .. }
        | UiCommand::Interrupt { .. }
        | UiCommand::SetRuntimeMode { .. }
        | UiCommand::RespondRuntimeRequest { .. } => {
            dispatch_command(&client, store, &command_id, command);
        }
        command => request(&client, store, command_id, command),
    }
}

/// The orchestration commands: built and dispatched in the background; a refusal is a notice.
fn dispatch_command(client: &T3Client, store: &StoreHandle, command_id: &str, command: UiCommand) {
    let (what, wire) = match command {
        UiCommand::Send {
            thread_id,
            text,
            model,
        } => {
            let Ok(message_id) = commands::new_id("message") else {
                return;
            };
            (
                "Could not send the message",
                commands::message_dispatch(
                    command_id,
                    &thread_id,
                    &message_id,
                    &text,
                    model.as_ref(),
                ),
            )
        }
        UiCommand::Interrupt { thread_id, run_id } => (
            "Could not stop the run",
            commands::run_interrupt(command_id, &thread_id, &run_id),
        ),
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

/// The other requests, each in the background; a failure the user should see is a notice.
fn request(client: &T3Client, store: &StoreHandle, command_id: String, command: UiCommand) {
    match command {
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
        UiCommand::LoadArchived => {
            spawn_logged(
                client,
                store,
                "archived threads",
                |client, store| async move { sync::load_archived(&client, &store).await },
            );
        }
        UiCommand::LoadSettings => {
            spawn_logged(client, store, "the settings", |client, store| async move {
                sync::load_settings(&client, &store).await
            });
        }
        UiCommand::SaveSettings { patch } => {
            let (client, store) = (client.clone(), store.clone());
            tokio::spawn(async move {
                // The store shows why a save failed; the form stays open to fix it.
                let _ = sync::save_settings(&client, &store, patch).await;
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
        _ => {}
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
    if open
        .loaded_sequence
        .is_some_and(|loaded| loaded >= sequence)
    {
        return;
    }
    match sync::load_projection(client, store, thread_id).await {
        Ok(()) => open.loaded_sequence = Some(sequence),
        Err(error) => tracing::warn!(%error, "orchestration.getThreadProjection failed"),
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
