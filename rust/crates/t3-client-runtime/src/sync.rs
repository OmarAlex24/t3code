//! Keeps a [`StoreHandle`] in step with a server: the shell stream (snapshot, resume, live deltas,
//! `snapshot-required` recovery), thread projections, terminal output and VCS status.

use std::time::Duration;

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

/// How many `snapshot-required` answers in a row end the sync instead of resubscribing.
pub const MAX_SNAPSHOT_REQUIRED: u32 = 5;

/// The wait before the first resubscribe; it doubles up to [`MAX_RESUBSCRIBE_DELAY`].
const FIRST_RESUBSCRIBE_DELAY: Duration = Duration::from_millis(100);
const MAX_RESUBSCRIBE_DELAY: Duration = Duration::from_secs(5);

/// Subscribes to the shell and applies every item to `store` until the stream ends.
///
/// The first subscription asks for a full snapshot; after `snapshot-required` it shows
/// `Connecting`, backs off and resubscribes without a cursor, so the store converges on the
/// server's shell. A server that keeps asking ends the sync offline.
pub async fn run_shell_sync(client: &T3Client, store: &StoreHandle) -> ShellSyncEnd {
    store.update(|store| store.set_connection(ConnectionStatus::Connecting));
    let mut options = SubscribeShellOptions {
        after_sequence: None,
        request_completion_marker: Some(true),
        omit_idle_subagents: Some(true),
    };
    let mut snapshot_required = 0u32;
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
                snapshot_required = 0;
                store.update(|store| store.set_connection(ConnectionStatus::Live));
            }
        }
        if !resubscribe {
            store.update(|store| store.set_connection(ConnectionStatus::Offline("ended".into())));
            return ShellSyncEnd::Ended;
        }
        snapshot_required += 1;
        if snapshot_required > MAX_SNAPSHOT_REQUIRED {
            let reason = "the server kept asking for a fresh snapshot".to_owned();
            store.update(|store| store.set_connection(ConnectionStatus::Offline(reason.clone())));
            return ShellSyncEnd::Failed(reason);
        }
        store.update(|store| store.set_connection(ConnectionStatus::Connecting));
        tokio::time::sleep(resubscribe_delay(snapshot_required)).await;
        options.after_sequence = None;
    }
}

/// The exponential backoff before the `attempt`-th resubscribe (1-based).
fn resubscribe_delay(attempt: u32) -> Duration {
    FIRST_RESUBSCRIBE_DELAY
        .saturating_mul(1 << attempt.saturating_sub(1).min(16))
        .min(MAX_RESUBSCRIBE_DELAY)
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

/// Fetches the archive into the store, for its count.
pub async fn load_archived(client: &T3Client, store: &StoreHandle) -> Result<(), ClientError> {
    let archive = client.get_archived_shell_snapshot().await?;
    store.update(|store| store.set_archived(&archive));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resubscribes_back_off_exponentially_up_to_a_cap() {
        let delays: Vec<u128> = (1..=8)
            .map(|attempt| resubscribe_delay(attempt).as_millis())
            .collect();
        assert_eq!(delays, [100, 200, 400, 800, 1600, 3200, 5000, 5000]);
    }
}
