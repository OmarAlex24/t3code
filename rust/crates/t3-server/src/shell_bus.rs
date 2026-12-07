//! Live shell delta fanout for `orchestration.subscribeShell` (lane F2-07).
//!
//! A committed command answers with the `sequence` of its last event, then every open stream needs
//! that one delta. `ShellStream` in `apps/server` keeps a bounded in-memory log of the deltas it
//! published and a channel per subscriber: a stream that resumes at or after the log's floor gets
//! every delta it missed from the log, and a stream that resumed before that floor learns that only
//! a snapshot can catch it up.

use std::collections::VecDeque;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::{Mutex, MutexGuard, broadcast};

/// How many published deltas the replay buffer keeps.
pub const REPLAY_CAPACITY: usize = 1024;

/// How far a lagging subscriber's buffer may fall behind before the bus drops its oldest deltas.
const LAG_CAPACITY: usize = REPLAY_CAPACITY;

/// What a subscriber's `afterSequence` meant against the replay buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayCoverage {
    /// Every delta after `after_sequence` is in the buffer, so the replay is complete.
    Complete,
    /// `after_sequence` predates the buffer's floor, so a snapshot is required.
    BehindBuffer,
}

/// The deltas of one bus, in publication order.
///
/// A clone shares the log, the channel and the dispatch lock.
#[derive(Debug, Clone)]
pub struct ShellBus {
    sender: broadcast::Sender<Value>,
    history: Arc<Mutex<VecDeque<Value>>>,
    log: Arc<Mutex<ReplayLog>>,
    dispatch: Arc<Mutex<()>>,
}

/// The sequences a replay buffer can prove it covers.
#[derive(Debug, Default)]
struct ReplayLog {
    /// The greatest sequence the buffer has dropped or that precedes its oldest delta; `None` when
    /// nothing has been published yet, which means the buffer owes no earlier delta.
    floor: Option<i64>,
    /// The sequence of the most recently published delta.
    last: Option<i64>,
}

/// Fans committed shell deltas out to open `subscribeShell` streams.
impl ShellBus {
    /// An empty bus: no deltas buffered, one channel and one dispatch lock.
    #[must_use]
    pub fn new() -> Self {
        // A bus is one process-wide fanout, so every clone of the sender must be able to keep up.
        let (sender, _) = broadcast::channel(LAG_CAPACITY);
        Self {
            sender,
            history: Arc::new(Mutex::new(VecDeque::with_capacity(REPLAY_CAPACITY))),
            log: Arc::new(Mutex::new(ReplayLog::default())),
            dispatch: Arc::new(Mutex::new(())),
        }
    }

    /// The dispatch lock: one command's read, decide, commit and publish is one critical section,
    /// so two commands never interleave their sequences.
    pub async fn dispatch(&self) -> MutexGuard<'_, ()> {
        self.dispatch.lock().await
    }

    /// Buffers and sends `items`, in order. An item without a numeric `sequence` cannot be
    /// replayed by sequence, so it is not published.
    ///
    /// The number of items sent is returned; a subscriber whose buffer fell behind drops the
    /// deltas it missed and resyncs from the next snapshot.
    pub async fn publish(&self, items: &[Value]) -> usize {
        self.publish_after(None, items).await
    }

    /// [`Self::publish`] for one commit that started after `committed_after`: the first commit a
    /// bus sees sets its floor there, since every earlier commit predates this bus and only a
    /// snapshot (never the buffer) can cover a cursor before it.
    pub async fn publish_after(&self, committed_after: Option<i64>, items: &[Value]) -> usize {
        let mut history = self.history.lock().await;
        let mut log = self.log.lock().await;
        if log.floor.is_none() {
            log.floor = committed_after;
        }
        let mut sent = 0;
        for item in items {
            let Some(sequence) = item.get("sequence").and_then(Value::as_i64) else {
                continue;
            };
            // A delta the buffer drops raises the floor, so a subscriber that resumes before it
            // learns that only a snapshot can catch it up.
            while history.len() == REPLAY_CAPACITY {
                let dropped = history
                    .pop_front()
                    .and_then(|dropped| dropped.get("sequence").and_then(Value::as_i64));
                log.floor = dropped;
            }
            history.push_back((*item).clone());
            log.last = Some(sequence);
            // A lagging receiver is dropped by the channel, which is the only way its gap is ever
            // noticed: the caller falls back to a snapshot when a receive lags.
            if self.sender.send((*item).clone()).is_ok() {
                sent += 1;
            }
        }
        sent
    }

    /// Subscribes before the head sequence is read, then returns the buffered deltas after
    /// `after_sequence`, the subscriber's channel, and how much of the gap the buffer covers.
    pub async fn subscribe(
        &self,
        after_sequence: i64,
    ) -> (Vec<Value>, broadcast::Receiver<Value>, ReplayCoverage) {
        let receiver = self.sender.subscribe();
        let history = self.history.lock().await;
        let log = self.log.lock().await;
        let replayed = history
            .iter()
            .filter(|item| {
                item.get("sequence")
                    .and_then(Value::as_i64)
                    .is_some_and(|sequence| sequence > after_sequence)
            })
            .cloned()
            .collect();
        // A bus that has published nothing owes nothing; otherwise its floor is either the head before
        // its first commit or the newest delta it dropped, and a cursor below it missed a delta.
        let coverage = if log.floor.is_some_and(|floor| after_sequence < floor) {
            ReplayCoverage::BehindBuffer
        } else {
            ReplayCoverage::Complete
        };
        (replayed, receiver, coverage)
    }

    /// The highest sequence in the replay buffer, when there is one.
    pub async fn head_sequence(&self) -> Option<i64> {
        let log = self.log.lock().await;
        log.last
    }

    /// The oldest sequence the replay buffer still holds.
    pub async fn floor_sequence(&self) -> Option<i64> {
        let history = self.history.lock().await;
        history
            .front()
            .and_then(|item| item.get("sequence"))
            .and_then(Value::as_i64)
    }

    /// The number of subscribers of the channel.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.sender.receiver_count()
    }
}

impl Default for ShellBus {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn a_cursor_from_before_this_bus_first_commit_is_behind_the_buffer() {
        let bus = ShellBus::new();
        let (replayed, _receiver, coverage) = bus.subscribe(50).await;
        assert!(replayed.is_empty(), "case nothing published yet");
        assert_eq!(
            coverage,
            ReplayCoverage::Complete,
            "case an idle bus owes nothing"
        );

        // The server restarted at head 100; its first commit lands at 105.
        let item = json!({ "kind": "thread.updated", "sequence": 105 });
        bus.publish_after(Some(100), std::slice::from_ref(&item))
            .await;
        let (replayed, _receiver, coverage) = bus.subscribe(50).await;
        assert_eq!(
            coverage,
            ReplayCoverage::BehindBuffer,
            "case 51..=100 predate the bus, so only a snapshot covers them"
        );
        assert_eq!(replayed, vec![item.clone()], "case the buffered tail");
        let (replayed, _receiver, coverage) = bus.subscribe(100).await;
        assert_eq!(
            coverage,
            ReplayCoverage::Complete,
            "case a cursor at the old head"
        );
        assert_eq!(replayed, vec![item], "case exactly the missed delta");

        // A later commit never lowers the floor the first one set.
        let later = json!({ "kind": "thread.updated", "sequence": 107 });
        bus.publish_after(Some(105), std::slice::from_ref(&later))
            .await;
        let (_, _receiver, coverage) = bus.subscribe(99).await;
        assert_eq!(
            coverage,
            ReplayCoverage::BehindBuffer,
            "case the floor stays at 100"
        );
    }
}
