//! Keeps a [`StoreHandle`] in step with a server: the shell stream (snapshot, resume, live deltas,
//! `snapshot-required` recovery), thread projections, terminal output and VCS status.

use std::time::Duration;

use crate::client::T3Client;
use crate::error::ClientError;
use crate::store::{ConnectionStatus, SettingsSave, ShellApply, StoreHandle};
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
/// `resume` is the sequence the store already holds (see [`crate::ClientStore::resume_cursor`]):
/// the server replays only the deltas after it. With no cursor, or after `snapshot-required`, it
/// subscribes for a full snapshot, backing off between attempts, so the store converges on the
/// server's shell. The caller owns the connection status once the stream ends (see
/// [`crate::session::Session`]).
pub async fn run_shell_sync(
    client: &T3Client,
    store: &StoreHandle,
    resume: Option<u64>,
) -> ShellSyncEnd {
    store.update(|store| store.set_connection(ConnectionStatus::Connecting));
    let mut options = SubscribeShellOptions {
        after_sequence: resume,
        request_completion_marker: Some(true),
        omit_idle_subagents: Some(true),
    };
    let mut snapshot_required = 0u32;
    loop {
        let mut subscription = match client.subscribe_shell(&options) {
            Ok(subscription) => subscription,
            Err(error) => return ShellSyncEnd::Failed(error.to_string()),
        };
        let mut resubscribe = false;
        while let Some(item) = subscription.next().await {
            let item = match item {
                Ok(item) => item,
                Err(error) => return ShellSyncEnd::Failed(error.to_string()),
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
            return ShellSyncEnd::Ended;
        }
        snapshot_required += 1;
        if snapshot_required > MAX_SNAPSHOT_REQUIRED {
            return ShellSyncEnd::Failed("the server kept asking for a fresh snapshot".to_owned());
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

/// Fetches the server config into the store.
pub async fn load_config(client: &T3Client, store: &StoreHandle) -> Result<(), ClientError> {
    let config = client.get_config().await?;
    store.update(|store| store.set_config(config));
    Ok(())
}

/// Fetches the server settings into the store.
pub async fn load_settings(client: &T3Client, store: &StoreHandle) -> Result<(), ClientError> {
    let settings = client.get_settings().await?;
    store.update(|store| store.set_settings(settings));
    Ok(())
}

/// Saves a settings patch: the store shows `Saving`, then the stored settings and `Saved`, or
/// `Failed` with the server's reason (the draft stays with the UI to fix and retry).
pub async fn save_settings(
    client: &T3Client,
    store: &StoreHandle,
    patch: serde_json::Map<String, serde_json::Value>,
) -> Result<(), ClientError> {
    store.update(|store| store.set_settings_save(SettingsSave::Saving));
    match client.update_settings(patch).await {
        Ok(settings) => {
            store.update(|store| {
                store.set_settings(settings);
                store.set_settings_save(SettingsSave::Saved);
            });
            Ok(())
        }
        Err(error) => {
            let reason = error.to_string();
            store.update(|store| store.set_settings_save(SettingsSave::Failed(reason)));
            Err(error)
        }
    }
}

/// Asks the server to check its providers again and records the answer.
pub async fn refresh_providers(client: &T3Client, store: &StoreHandle) -> Result<(), ClientError> {
    let providers = client.refresh_providers().await?;
    store.update(|store| store.set_providers(providers));
    Ok(())
}

/// Fetches the archive into the store, for its count and the Archived section.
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

/// Fetches a checkout's VCS status and branches into the store.
pub async fn load_vcs(
    client: &T3Client,
    store: &StoreHandle,
    cwd: &str,
) -> Result<(), ClientError> {
    let (status, refs) = tokio::join!(client.vcs_refresh_status(cwd), client.vcs_list_refs(cwd));
    let (status, refs) = (status?, refs?);
    store.update(|store| {
        store.set_vcs_status(cwd, status);
        store.set_vcs_refs(cwd, refs);
    });
    Ok(())
}

/// Fetches the MCP gateway's servers and the config they come from into the store.
pub async fn load_mcp(client: &T3Client, store: &StoreHandle) -> Result<(), ClientError> {
    let (gateway, config) = tokio::join!(client.mcp_gateway_servers(), client.get_config());
    let (gateway, config) = (gateway?, config?);
    store.update(|store| {
        store.set_config(config);
        store.set_mcp_gateway(gateway);
    });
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
