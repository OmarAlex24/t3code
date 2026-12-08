//! A client session that survives a dropped socket: it connects, syncs the shell and, when the
//! connection ends, retries with bounded exponential backoff, resuming the shell stream after the
//! last sequence the store applied (the server answers a too-old cursor with a fresh snapshot).
//! After [`MAX_AUTO_RETRIES`] failures in a row it stops at `Offline` until the user asks again.
//! The session owns the connection status from the first attempt on.

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{Notify, watch};

use crate::auth::{AccessToken, ServerEndpoint, exchange_bootstrap_token};
use crate::client::T3Client;
use crate::error::ClientError;
use crate::store::{ClientStore, ConnectionStatus, StoreHandle};
use crate::sync::{self, ShellSyncEnd};

/// The wait before the first retry; it doubles up to [`MAX_RETRY_DELAY`].
pub const FIRST_RETRY_DELAY: Duration = Duration::from_millis(500);

/// The longest wait between retries.
pub const MAX_RETRY_DELAY: Duration = Duration::from_secs(15);

/// How many failures in a row the session retries on its own before it waits for the user.
pub const MAX_AUTO_RETRIES: u32 = 8;

/// How long a connection must stay live before its drop no longer counts toward
/// [`MAX_AUTO_RETRIES`]: a socket that upgrades and then drops (or loses its bearer to another
/// window's exchange) right away is a failure, not a recovery.
pub const STABLE_CONNECTION: Duration = Duration::from_secs(10);

/// The wait before retry `attempt` (1-based).
#[must_use]
pub fn retry_delay(attempt: u32) -> Duration {
    FIRST_RETRY_DELAY
        .saturating_mul(1 << attempt.saturating_sub(1).min(16))
        .min(MAX_RETRY_DELAY)
}

/// Connects with a desktop bootstrap credential, reusing the bearer it exchanged for until the
/// server refuses it, then exchanging again: every exchange of the credential revokes the bearers
/// before it (`replaceActiveForSubjectAndMethod`), so another window's exchange ends this one's.
pub struct BootstrapConnector {
    endpoint: ServerEndpoint,
    bootstrap_token: String,
    bearer: Mutex<Option<AccessToken>>,
}

impl BootstrapConnector {
    /// A connector for `endpoint` that has not exchanged yet.
    #[must_use]
    pub fn new(endpoint: ServerEndpoint, bootstrap_token: String) -> Self {
        Self {
            endpoint,
            bootstrap_token,
            bearer: Mutex::new(None),
        }
    }

    /// Opens a client, exchanging the bootstrap credential when there is no usable bearer.
    pub async fn connect(&self) -> Result<T3Client, ClientError> {
        let cached = self
            .bearer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(bearer) = cached {
            match T3Client::connect(self.endpoint.clone(), &bearer).await {
                Err(ClientError::Auth { status: 401, .. }) => {
                    // The bearer is revoked: forget it even if the exchange below fails.
                    *self.bearer.lock().unwrap_or_else(PoisonError::into_inner) = None;
                }
                connected => return connected,
            }
        }
        let bearer = exchange_bootstrap_token(&self.endpoint, &self.bootstrap_token).await?;
        *self.bearer.lock().unwrap_or_else(PoisonError::into_inner) = Some(bearer.clone());
        T3Client::connect(self.endpoint.clone(), &bearer).await
    }
}

/// What the rest of the app holds of a running session: the live client, when there is one, and
/// the manual reconnect trigger.
#[derive(Clone)]
pub struct SessionHandle {
    reconnect: Arc<Notify>,
    client: watch::Receiver<Option<T3Client>>,
}

impl SessionHandle {
    /// The connected client; `None` while (re)connecting.
    #[must_use]
    pub fn client(&self) -> Option<T3Client> {
        self.client.borrow().clone()
    }

    /// Watches the client: it changes on every connect and disconnect.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<Option<T3Client>> {
        self.client.clone()
    }

    /// Retries now: skips a pending backoff, or wakes a session that gave up. A no-op while
    /// connected, so a stale request never cuts a later backoff short.
    pub fn reconnect(&self) {
        if self.client.borrow().is_none() {
            self.reconnect.notify_one();
        }
    }
}

/// Runs the connection loop of one server.
pub struct Session {
    reconnect: Arc<Notify>,
    client: watch::Sender<Option<T3Client>>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    /// A session that has not connected yet.
    #[must_use]
    pub fn new() -> Self {
        let (client, _) = watch::channel(None);
        Self {
            reconnect: Arc::new(Notify::new()),
            client,
        }
    }

    /// The handle the rest of the app uses.
    #[must_use]
    pub fn handle(&self) -> SessionHandle {
        SessionHandle {
            reconnect: Arc::clone(&self.reconnect),
            client: self.client.subscribe(),
        }
    }

    /// Connects with `connect` and keeps `store` in step with the server until the future is
    /// dropped. `connect` runs for the first connection and for every retry.
    pub async fn run<F, Fut>(&self, store: &StoreHandle, mut connect: F)
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T3Client, ClientError>>,
    {
        let mut failures = 0u32;
        loop {
            store.update(|state| {
                if failures == 0 {
                    state.set_connection(ConnectionStatus::Connecting);
                }
            });
            let reason = match connect().await {
                Ok(client) => {
                    let started = tokio::time::Instant::now();
                    let (reason, ended_live) = self.connected(&client, store).await;
                    if ended_live && started.elapsed() >= STABLE_CONNECTION {
                        failures = 0;
                    }
                    reason
                }
                Err(error) => error.to_string(),
            };
            failures += 1;
            if failures <= MAX_AUTO_RETRIES {
                store.update(|state| {
                    state.set_connection(ConnectionStatus::Reconnecting {
                        attempt: failures,
                        reason: reason.clone(),
                    });
                });
                tokio::select! {
                    () = tokio::time::sleep(retry_delay(failures)) => {}
                    () = self.reconnect.notified() => failures = 0,
                }
            } else {
                store.update(|state| state.set_connection(ConnectionStatus::Offline(reason)));
                self.reconnect.notified().await;
                failures = 0;
            }
        }
    }

    /// Serves one connection until its shell stream ends; answers why it ended and whether the
    /// shell was live when it did.
    async fn connected(&self, client: &T3Client, store: &StoreHandle) -> (String, bool) {
        if let Err(error) = sync::load_config(client, store).await {
            tracing::warn!(%error, "server.getConfig failed");
        }
        let resume = store.read(ClientStore::resume_cursor);
        self.client.send_replace(Some(client.clone()));
        let end = sync::run_shell_sync(client, store, resume).await;
        self.client.send_replace(None);
        let ended_live = store.read(ClientStore::connection) == ConnectionStatus::Live;
        let reason = match end {
            ShellSyncEnd::Ended => "the server ended the shell stream".to_owned(),
            ShellSyncEnd::Failed(reason) => reason,
        };
        (reason, ended_live)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[test]
    fn retries_back_off_exponentially_up_to_a_cap() {
        let delays: Vec<u128> = (1..=7)
            .map(|attempt| retry_delay(attempt).as_millis())
            .collect();
        assert_eq!(delays, [500, 1_000, 2_000, 4_000, 8_000, 15_000, 15_000]);
    }

    async fn status_after(store: &StoreHandle, mut matches: impl FnMut(&ConnectionStatus) -> bool) {
        let mut revisions = store.subscribe();
        while !matches(&store.read(ClientStore::connection)) {
            revisions.changed().await.expect("the store lives");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn failures_retry_with_backoff_then_stop_offline_until_asked() {
        let store = StoreHandle::new();
        let session = Session::new();
        let handle = session.handle();
        let attempts = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&attempts);
        let run = tokio::spawn({
            let store = store.clone();
            async move {
                session
                    .run(&store, || {
                        counted.fetch_add(1, Ordering::SeqCst);
                        async { Err(ClientError::WebSocket("connection refused".into())) }
                    })
                    .await;
            }
        });
        status_after(&store, |status| {
            matches!(status, ConnectionStatus::Reconnecting { attempt: 1, reason } if reason.contains("refused"))
        })
        .await;
        assert!(handle.client().is_none());
        status_after(&store, |status| {
            matches!(status, ConnectionStatus::Offline(_))
        })
        .await;
        let given_up = attempts.load(Ordering::SeqCst);
        assert_eq!(
            given_up,
            MAX_AUTO_RETRIES + 1,
            "the first try and every retry"
        );
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            given_up,
            "offline waits for the user"
        );
        // Yielding never lets paused time advance, so these attempts skipped every wait.
        let attempted = |count: u32| {
            let attempts = Arc::clone(&attempts);
            async move {
                for _ in 0..1_000 {
                    if attempts.load(Ordering::SeqCst) >= count {
                        return true;
                    }
                    tokio::task::yield_now().await;
                }
                false
            }
        };
        let paused_at = tokio::time::Instant::now();
        handle.reconnect();
        assert!(
            attempted(given_up + 1).await,
            "reconnect wakes an offline session at once"
        );
        status_after(&store, |status| {
            matches!(status, ConnectionStatus::Reconnecting { attempt: 1, .. })
        })
        .await;
        handle.reconnect();
        assert!(
            attempted(given_up + 2).await,
            "a reconnect during a backoff skips the wait"
        );
        assert_eq!(tokio::time::Instant::now(), paused_at, "no backoff elapsed");
        run.abort();
    }

    /// A socket that upgrades and then drops at once (a bearer another window's exchange revoked,
    /// a proxy that closes after the handshake) is a failure: it backs off and settles `Offline`.
    #[tokio::test(start_paused = true)]
    async fn connections_that_drop_right_after_the_upgrade_still_back_off_to_offline() {
        use tokio_tungstenite::WebSocketStream;
        use tokio_tungstenite::tungstenite::protocol::Role;

        let store = StoreHandle::new();
        let session = Session::new();
        let attempts = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&attempts);
        let run = tokio::spawn({
            let store = store.clone();
            async move {
                session
                    .run(&store, || {
                        counted.fetch_add(1, Ordering::SeqCst);
                        async {
                            let (client, server) = tokio::io::duplex(1 << 12);
                            drop(server);
                            let socket =
                                WebSocketStream::from_raw_socket(client, Role::Client, None).await;
                            Ok(T3Client::from_connection(
                                ServerEndpoint::parse("http://127.0.0.1:1").expect("endpoint"),
                                crate::rpc::RpcConnection::from_socket(socket),
                            ))
                        }
                    })
                    .await;
            }
        });
        status_after(&store, |status| {
            matches!(status, ConnectionStatus::Offline(_))
        })
        .await;
        assert_eq!(attempts.load(Ordering::SeqCst), MAX_AUTO_RETRIES + 1);
        run.abort();
    }
}
