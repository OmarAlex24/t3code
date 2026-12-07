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
use tokio::sync::mpsc;

use crate::app::{DRAWER_TERMINAL_ID, Link, UiCommand};

/// Where the window's server is.
#[derive(Debug, Clone)]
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

/// Where the window's waker goes once Rune hands it over (`AppSpec::setup`).
pub type WakerSlot = Arc<Mutex<Option<Waker>>>;

/// Starts the runtime thread; returns the link the window sends commands through.
#[must_use]
pub fn start(target: Target, store: &StoreHandle, waker: WakerSlot) -> Link {
    let (commands, received) = mpsc::unbounded_channel();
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
                Ok(runtime) => runtime.block_on(run(target, thread_store, received, waker)),
                Err(error) => thread_store.update(|state| {
                    state.set_connection(ConnectionStatus::Offline(error.to_string()));
                }),
            }
        });
    if let Err(error) = spawned {
        store.update(|state| state.set_connection(ConnectionStatus::Offline(error.to_string())));
    }
    link
}

fn wake(slot: &WakerSlot) {
    let waker = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
    if let Some(waker) = waker {
        waker();
    }
}

async fn connect(target: Target) -> Result<(T3Client, Option<LocalServer>), ClientError> {
    match target {
        Target::Remote {
            origin,
            bootstrap_token,
        } => {
            let client =
                T3Client::connect_with_bootstrap(ServerEndpoint::parse(&origin)?, &bootstrap_token)
                    .await?;
            Ok((client, None))
        }
        Target::Local { binary, t3_home } => {
            let mut server = LocalServer::spawn(&LocalServerOptions {
                binary,
                t3_home,
                port: None,
            })?;
            server.wait_ready(Duration::from_secs(30)).await?;
            let client = T3Client::connect_with_bootstrap(
                server.endpoint().clone(),
                server.bootstrap_token(),
            )
            .await?;
            Ok((client, Some(server)))
        }
    }
}

async fn run(
    target: Target,
    store: StoreHandle,
    mut commands_rx: mpsc::UnboundedReceiver<UiCommand>,
    waker: WakerSlot,
) {
    let mut revisions = store.subscribe();
    tokio::spawn({
        let waker = Arc::clone(&waker);
        let mut revisions = store.subscribe();
        async move {
            while revisions.changed().await.is_ok() {
                wake(&waker);
            }
        }
    });
    let (client, _server) = match connect(target).await {
        Ok(connected) => connected,
        Err(error) => {
            store
                .update(|state| state.set_connection(ConnectionStatus::Offline(error.to_string())));
            return;
        }
    };
    if let Err(error) = sync::load_config(&client, &store).await {
        tracing::warn!(%error, "server.getConfig failed");
    }
    tokio::spawn({
        let client = client.clone();
        let store = store.clone();
        async move { sync::run_shell_sync(&client, &store).await }
    });
    let mut open: Option<(String, Option<String>)> = None;
    let mut loaded_at: Option<i64> = None;
    let mut terminals: HashSet<String> = HashSet::new();
    loop {
        tokio::select! {
            command = commands_rx.recv() => {
                let Some(command) = command else { return };
                match command {
                    UiCommand::OpenThread { thread_id, cwd } => {
                        loaded_at = None;
                        open = Some((thread_id, cwd));
                        refresh_open(&client, &store, open.as_ref(), &mut loaded_at).await;
                    }
                    UiCommand::Send { thread_id, text } => send(&client, &thread_id, &text).await,
                    UiCommand::OpenTerminal { thread_id, cwd } => {
                        if terminals.insert(thread_id.clone()) {
                            open_terminal(&client, &store, thread_id, cwd).await;
                        }
                    }
                }
            }
            changed = revisions.changed() => {
                if changed.is_err() {
                    return;
                }
                refresh_open(&client, &store, open.as_ref(), &mut loaded_at).await;
            }
        }
    }
}

/// Reloads the open thread's projection when its shell moved past what was loaded.
async fn refresh_open(
    client: &T3Client,
    store: &StoreHandle,
    open: Option<&(String, Option<String>)>,
    loaded_at: &mut Option<i64>,
) {
    let Some((thread_id, cwd)) = open else {
        return;
    };
    let updated = store.read(|state| {
        state
            .thread(thread_id)
            .map(|thread| thread.updated_at.epoch_millis())
    });
    if updated.is_none() || updated == *loaded_at {
        return;
    }
    *loaded_at = updated;
    if let Err(error) = sync::load_projection(client, store, thread_id).await {
        tracing::warn!(%error, "orchestration.getThreadProjection failed");
    }
    if let Some(cwd) = cwd
        && let Err(error) = sync::load_vcs_status(client, store, cwd).await
    {
        tracing::warn!(%error, "vcs.refreshStatus failed");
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

async fn open_terminal(client: &T3Client, store: &StoreHandle, thread_id: String, cwd: String) {
    let input = TerminalOpenInput {
        thread_id: thread_id.clone(),
        terminal_id: DRAWER_TERMINAL_ID.to_owned(),
        cwd,
        cols: Some(120),
        rows: Some(16),
    };
    if let Err(error) = client.terminal_open(&input).await {
        tracing::warn!(%error, "terminal.open failed");
        return;
    }
    let client = client.clone();
    let store = store.clone();
    tokio::spawn(async move {
        if let Err(error) =
            sync::run_terminal_sync(&client, &store, &thread_id, DRAWER_TERMINAL_ID).await
        {
            tracing::warn!(%error, "terminal.observe ended");
        }
    });
}
