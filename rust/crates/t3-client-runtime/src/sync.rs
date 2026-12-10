//! Keeps a [`StoreHandle`] in step with a server: the shell stream (snapshot, resume, live deltas,
//! `snapshot-required` recovery), thread projections, terminal output and VCS status.

use std::time::Duration;

use t3_contracts::orchestration_v2::{
    OrchestrationV2Actor, OrchestrationV2TurnItem, OrchestrationV2UserMessageInputIntent,
};

use crate::client::T3Client;
use crate::error::ClientError;
use crate::store::{ConnectionStatus, SettingsSave, ShellApply, StoreHandle};
use crate::wire::{ShellStreamItem, SubscribeShellOptions, ThreadHistoryPage};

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

/// Saves a settings patch, with a provider instance's `providerInstanceMutation` when given: the
/// store shows `Saving`, then the stored settings and `Saved`, or `Failed` with the server's
/// reason (the draft stays with the UI to fix and retry). A provider edit then checks the
/// providers again, since this client has no config stream to hear their new status from.
pub async fn save_settings(
    client: &T3Client,
    store: &StoreHandle,
    patch: serde_json::Map<String, serde_json::Value>,
    provider_instance: Option<serde_json::Value>,
) -> Result<(), ClientError> {
    store.update(|store| store.set_settings_save(SettingsSave::Saving));
    let provider_edit = provider_instance.is_some();
    let merged = patch.clone();
    match client.update_settings_with(patch, provider_instance).await {
        Ok(settings) => {
            store.update(|store| {
                store.set_settings(settings);
                store.merge_config_settings(&merged);
                store.set_settings_save(SettingsSave::Saved);
            });
            if provider_edit {
                refresh_providers(client, store).await?;
            }
            Ok(())
        }
        Err(error) => {
            let reason = error.to_string();
            store.update(|store| store.set_settings_save(SettingsSave::Failed(reason)));
            // A window that showed the patch at once reads the server's settings back.
            if let Err(reload) = load_config(client, store).await {
                tracing::warn!(%reload, "server.getConfig after a refused save failed");
            }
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

/// Fetches one thread's projection, a window of its latest history, into the store.
pub async fn load_projection(
    client: &T3Client,
    store: &StoreHandle,
    thread_id: &str,
) -> Result<(), ClientError> {
    let snapshot = client.get_thread_snapshot(thread_id).await?;
    store.update(|store| store.set_thread_snapshot(snapshot));
    Ok(())
}

/// "Load earlier turns": merges the page before the thread's history cursor in front of its
/// timeline. Like the web client, it keeps paging (within [`ContinuationBudget`]) while the
/// pages hold no turn start. A second call while one runs does nothing; a failure stays on the
/// store, where the timeline shows it and offers the load again.
pub async fn load_earlier_history(client: &T3Client, store: &StoreHandle, thread_id: &str) {
    let Some(mut cursor) = store.update(|store| store.begin_history_load(thread_id)) else {
        return;
    };
    let mut budget = ContinuationBudget::default();
    loop {
        let page = match client.get_thread_history_page(thread_id, &cursor).await {
            Ok(page) => page,
            Err(error) => {
                store
                    .update(|store| store.fail_history_load(thread_id, &cursor, error.to_string()));
                return;
            }
        };
        let next = budget.next(&page);
        let next_cursor = page.next_cursor.clone();
        if next.is_some() && next_cursor.as_ref().is_none_or(|next| *next == cursor) {
            let error = "History did not advance.".to_owned();
            store.update(|store| store.fail_history_load(thread_id, &cursor, error));
            return;
        }
        let keep = next.is_some();
        if !store.update(|store| store.prepend_history_page(thread_id, &cursor, page, keep)) {
            return;
        }
        match (next, next_cursor) {
            (Some(next), Some(next_cursor)) => {
                budget = next;
                cursor = next_cursor;
            }
            _ => return,
        }
    }
}

/// `EarlierHistoryContinuationBudget`: how far one "Load earlier turns" press keeps paging.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContinuationBudget {
    pages: usize,
    items: usize,
    bytes: usize,
}

impl ContinuationBudget {
    const MAX_PAGES: usize = 16;
    const MAX_ITEMS: usize = 4_000;
    const MAX_BYTES: usize = 8 * 1_048_576;

    /// `nextEarlierHistoryContinuationBudget`: the budget after `page` when another page should
    /// follow to reach a turn start (a human message, a notification), else `None`.
    #[must_use]
    pub fn next(self, page: &ThreadHistoryPage) -> Option<Self> {
        if page.detached || !page.has_more_history {
            return None;
        }
        let wants_more =
            page.has_earlier_user_message || !page.items.iter().any(|row| starts_turn(&row.item));
        if !wants_more {
            return None;
        }
        let pages = self.pages + 1;
        let items = self.items + page.items.len();
        if pages >= Self::MAX_PAGES || items >= Self::MAX_ITEMS {
            return None;
        }
        let bytes = self.bytes
            + serde_json::to_vec(&page.items).map_or(Self::MAX_BYTES, |encoded| encoded.len());
        (bytes < Self::MAX_BYTES).then_some(Self {
            pages,
            items,
            bytes,
        })
    }
}

/// `startsTurn`, or a human message: steers join a running turn, every other user message and
/// every notification opens one.
fn starts_turn(item: &OrchestrationV2TurnItem) -> bool {
    match item {
        OrchestrationV2TurnItem::Notification(_) => true,
        OrchestrationV2TurnItem::UserMessage(message) => {
            message.created_by == OrchestrationV2Actor::User
                || !matches!(
                    message.input_intent,
                    OrchestrationV2UserMessageInputIntent::Steer
                        | OrchestrationV2UserMessageInputIntent::PromotedQueuedToSteer
                )
        }
        _ => false,
    }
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
    fn one_press_pages_on_only_while_no_turn_starts_and_within_its_budget() {
        use crate::store::tests::page_json;
        let page = |kind: &str, next: Option<&str>| -> ThreadHistoryPage {
            serde_json::from_value(page_json("t1", &["i1", "i2"], kind, next)).unwrap()
        };
        let work = page("assistant_message", Some("cur-2"));
        let mut budget = ContinuationBudget::default();
        let mut pages = 0;
        while let Some(next) = budget.next(&work) {
            budget = next;
            pages += 1;
        }
        assert_eq!(
            pages,
            ContinuationBudget::MAX_PAGES - 1,
            "a press fetches at most 16 pages"
        );
        let fresh = ContinuationBudget::default();
        assert_eq!(
            fresh.next(&page("user_message", Some("cur-2"))),
            None,
            "a turn start ends it"
        );
        assert_eq!(
            fresh.next(&page("assistant_message", None)),
            None,
            "so does the first turn"
        );
        let mut steer = page("user_message", Some("cur-2"));
        steer.has_earlier_user_message = true;
        assert!(
            fresh.next(&steer).is_some(),
            "an earlier human message is still wanted"
        );
    }

    #[test]
    fn resubscribes_back_off_exponentially_up_to_a_cap() {
        let delays: Vec<u128> = (1..=8)
            .map(|attempt| resubscribe_delay(attempt).as_millis())
            .collect();
        assert_eq!(delays, [100, 200, 400, 800, 1600, 3200, 5000, 5000]);
    }
}
