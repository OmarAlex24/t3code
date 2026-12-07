//! Keeps a [`StoreHandle`] in step with a server: the shell stream (snapshot, resume, live deltas,
//! `snapshot-required` recovery), thread projections, terminal output and VCS status.

use crate::client::T3Client;
use crate::error::ClientError;
use crate::store::{ConnectionStatus, ShellApply, StoreHandle};
use crate::wire::{ShellStreamItem, SubscribeShellOptions};

/// How a shell stream ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellSyncEnd {
    /// The server ended the stream.
    Ended,
    /// The stream failed.
    Failed(String),
}

/// Subscribes to the shell and applies every item to `store` until the stream ends.
///
/// The first subscription asks for a full snapshot; after `snapshot-required` it resubscribes
/// without a cursor, so the store always converges on the server's shell.
pub async fn run_shell_sync(client: &T3Client, store: &StoreHandle) -> ShellSyncEnd {
    store.update(|store| store.set_connection(ConnectionStatus::Connecting));
    let mut options = SubscribeShellOptions {
        after_sequence: None,
        request_completion_marker: Some(true),
        omit_idle_subagents: Some(true),
    };
    loop {
        let mut subscription = match client.subscribe_shell(&options) {
            Ok(subscription) => subscription,
            Err(error) => return offline(store, &error),
        };
        let mut resubscribe = false;
        while let Some(item) = subscription.next().await {
            let item = match item {
                Ok(item) => item,
                Err(error) => return offline(store, &error),
            };
            let synchronized = matches!(item, ShellStreamItem::Synchronized);
            match store.update(|store| store.apply_shell_item(item)) {
                ShellApply::NeedsSnapshot => {
                    resubscribe = true;
                    break;
                }
                ShellApply::Applied | ShellApply::Ignored => {}
            }
            if synchronized {
                store.update(|store| store.set_connection(ConnectionStatus::Live));
            }
        }
        if !resubscribe {
            store.update(|store| store.set_connection(ConnectionStatus::Offline("ended".into())));
            return ShellSyncEnd::Ended;
        }
        options.after_sequence = None;
    }
}

fn offline(store: &StoreHandle, error: &ClientError) -> ShellSyncEnd {
    let reason = error.to_string();
    store.update(|store| store.set_connection(ConnectionStatus::Offline(reason.clone())));
    ShellSyncEnd::Failed(reason)
}

/// Fetches the server config into the store.
pub async fn load_config(client: &T3Client, store: &StoreHandle) -> Result<(), ClientError> {
    let config = client.get_config().await?;
    store.update(|store| store.set_config(config));
    Ok(())
}

/// Fetches one thread's projection into the store.
pub async fn load_projection(
    client: &T3Client,
    store: &StoreHandle,
    thread_id: &str,
) -> Result<(), ClientError> {
    let projection = client.get_thread_projection(thread_id).await?;
    store.update(|store| store.set_projection(projection));
    Ok(())
}

/// Fetches a checkout's VCS status into the store.
pub async fn load_vcs_status(
    client: &T3Client,
    store: &StoreHandle,
    cwd: &str,
) -> Result<(), ClientError> {
    let status = client.vcs_refresh_status(cwd).await?;
    store.update(|store| store.set_vcs_status(cwd, status));
    Ok(())
}

/// Applies one terminal session's events to the store until the session's stream ends.
pub async fn run_terminal_sync(
    client: &T3Client,
    store: &StoreHandle,
    thread_id: &str,
    terminal_id: &str,
) -> Result<(), ClientError> {
    let mut events = client.terminal_observe(thread_id, terminal_id)?;
    while let Some(event) = events.next().await {
        let event = event?;
        store.update(|store| store.apply_terminal_event(thread_id, terminal_id, event));
    }
    Ok(())
}
