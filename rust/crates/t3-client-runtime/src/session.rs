//! A client session that survives a dropped socket: it connects, syncs the shell and, when the
//! connection ends, retries with bounded exponential backoff, resuming the shell stream after the
//! last sequence the store applied (the server answers a too-old cursor with a fresh snapshot).
//! After [`MAX_AUTO_RETRIES`] failures in a row it stops at `Offline` until the user asks again;
//! a revoked saved session stops there at once.
//! The session owns the connection status from the first attempt on.

use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{Notify, watch};

use crate::auth::{AccessToken, ServerEndpoint, exchange_bootstrap_token};
use crate::client::T3Client;
use crate::config_stream;
use crate::error::ClientError;
use crate::local_server::{
    PROBE_TIMEOUT, discover_live_t3_server, discover_running_server, is_loopback, live_t3_home,
    probe_environment,
};
use crate::paired_session::{self, PairedSession};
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
    remember_in: Option<PathBuf>,
}

impl BootstrapConnector {
    /// A connector for `endpoint` that has not exchanged yet.
    #[must_use]
    pub fn new(endpoint: ServerEndpoint, bootstrap_token: String) -> Self {
        Self {
            endpoint,
            bootstrap_token,
            bearer: Mutex::new(None),
            remember_in: None,
        }
    }

    /// Saves the bearer a one-time pairing credential earns as the [`PairedSession`] of
    /// `state_home`, so the next launch reconnects without pairing again.
    #[must_use]
    pub fn remembering(mut self, state_home: PathBuf) -> Self {
        self.remember_in = Some(state_home);
        self
    }

    /// Opens a client, exchanging the bootstrap credential when there is no usable bearer.
    pub async fn connect(&self) -> Result<T3Client, ClientError> {
        let cached = self
            .bearer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(bearer) = &cached {
            match T3Client::connect(self.endpoint.clone(), bearer).await {
                Err(ClientError::Auth { status: 401, .. }) => {
                    // The bearer is revoked: forget it even if the exchange below fails.
                    *self.bearer.lock().unwrap_or_else(PoisonError::into_inner) = None;
                }
                connected => return connected,
            }
        }
        // The descriptor is read right before the credential goes out, so the session saved
        // below names the environment that issued its bearer.
        let environment = match &self.remember_in {
            Some(_) => Some(probe_environment(&self.endpoint, PROBE_TIMEOUT).await?),
            None => None,
        };
        let bearer = match exchange_bootstrap_token(&self.endpoint, &self.bootstrap_token).await {
            Ok(bearer) => bearer,
            // A one-time pairing credential is spent once its bearer worked: nothing is left to
            // exchange, and only the user can pair again.
            Err(ClientError::Auth { .. }) if self.remember_in.is_some() && cached.is_some() => {
                if let (Some(home), Some(revoked)) = (&self.remember_in, &cached) {
                    forget(home, &revoked.token);
                }
                return Err(ClientError::SessionRevoked);
            }
            Err(error) => return Err(error),
        };
        *self.bearer.lock().unwrap_or_else(PoisonError::into_inner) = Some(bearer.clone());
        let client = T3Client::connect(self.endpoint.clone(), &bearer).await?;
        if let (Some(home), Some(environment)) = (&self.remember_in, environment) {
            let mut remembered = self.endpoint.clone();
            if !is_loopback(&self.endpoint)
                && let Some(live) = discover_live_t3_server().await
                && live.environment_id == environment.environment_id
            {
                remembered = live.endpoint;
            }
            let session = PairedSession::new(
                &remembered,
                &environment.environment_id,
                &environment.label,
                &bearer,
            );
            if let Err(error) = paired_session::save(home, &session) {
                tracing::warn!(%error, "could not remember the pairing");
            }
        }
        Ok(client)
    }
}

fn forget(state_home: &std::path::Path, access_token: &str) {
    if let Err(error) = paired_session::clear_token(state_home, access_token) {
        tracing::warn!(%error, "could not forget the revoked pairing");
    }
}

/// Reconnects with a saved [`PairedSession`]'s bearer, without any exchange. The bearer only goes
/// to a server that first answers as the session's environment: a port another process took
/// never sees it. A server that moved is followed through the live `~/.t3`'s runtime record,
/// which only ever names a loopback address of the same environment, and the session remembers
/// where it went.
pub struct BearerConnector {
    state_home: PathBuf,
    session: Mutex<PairedSession>,
    live_home: Option<PathBuf>,
}

impl BearerConnector {
    /// A connector for `session`, saved in `state_home`, following the live `~/.t3`.
    #[must_use]
    pub fn new(state_home: PathBuf, session: PairedSession) -> Self {
        Self {
            state_home,
            session: Mutex::new(session),
            live_home: live_t3_home(),
        }
    }

    /// Follows a moved server through the runtime record of `live_home` instead.
    #[must_use]
    pub fn following(mut self, live_home: Option<PathBuf>) -> Self {
        self.live_home = live_home;
        self
    }

    /// The session as it stands (its origin follows a moved server).
    #[must_use]
    pub fn session(&self) -> PairedSession {
        self.session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Opens a client with the saved bearer once the server proved it is the saved environment.
    /// A refused bearer forgets the session ([`ClientError::SessionRevoked`]); a server that is
    /// down or not the saved one keeps it, since the real one may just be stopped.
    pub async fn connect(&self) -> Result<T3Client, ClientError> {
        let saved = self.session();
        let endpoint = saved.endpoint()?;
        let endpoint = match probe_environment(&endpoint, PROBE_TIMEOUT).await {
            Ok(environment) if environment.environment_id == saved.environment_id => endpoint,
            answered => {
                let refusal = match answered {
                    Ok(environment) => ClientError::Http(format!(
                        "{} now answers as another T3 environment ({}); the saved session was \
not sent to it",
                        endpoint.authority(),
                        environment.label
                    )),
                    Err(error) => error,
                };
                self.follow(&saved, &endpoint).await.ok_or(refusal)?
            }
        };
        match T3Client::connect(endpoint, &saved.token()).await {
            Err(ClientError::Auth { status: 401, .. }) => {
                forget(&self.state_home, &saved.access_token);
                Err(ClientError::SessionRevoked)
            }
            connected => connected,
        }
    }

    /// The saved environment's verified loopback address, read from the live `~/.t3`.
    async fn follow(&self, saved: &PairedSession, from: &ServerEndpoint) -> Option<ServerEndpoint> {
        let live = discover_running_server(self.live_home.as_deref()?).await?;
        if live.environment_id != saved.environment_id || &live.endpoint == from {
            return None;
        }
        let mut moved = saved.clone();
        live.endpoint
            .origin()
            .trim_end_matches('/')
            .clone_into(&mut moved.origin);
        if paired_session::load(&self.state_home)
            .is_some_and(|on_disk| on_disk.access_token == saved.access_token)
            && let Err(error) = paired_session::save(&self.state_home, &moved)
        {
            tracing::warn!(%error, "could not remember where the paired server moved");
        }
        tracing::info!(origin = %moved.origin, "followed the paired server to its new port");
        *self.session.lock().unwrap_or_else(PoisonError::into_inner) = moved;
        Some(live.endpoint)
    }
}

/// How a session gets its client: a credential to exchange, or a saved bearer.
pub enum Connector {
    /// [`BootstrapConnector`].
    Bootstrap(BootstrapConnector),
    /// [`BearerConnector`].
    Bearer(BearerConnector),
}

impl Connector {
    /// Opens a client.
    pub async fn connect(&self) -> Result<T3Client, ClientError> {
        match self {
            Self::Bootstrap(connector) => connector.connect().await,
            Self::Bearer(connector) => connector.connect().await,
        }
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
                Err(error @ ClientError::SessionRevoked) => {
                    store.update(|state| {
                        state.set_saved_session(None);
                        state.set_connection(ConnectionStatus::Offline(error.to_string()));
                    });
                    self.reconnect.notified().await;
                    failures = 0;
                    continue;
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
        // The config stream is the shell sync's live companion; it ends with the connection.
        let config_stream = tokio::spawn(config_stream::follow_server_config(
            client.clone(),
            store.clone(),
        ));
        let end = sync::run_shell_sync(client, store, resume).await;
        config_stream.abort();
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

    /// A revoked saved session goes `Offline` at once with the reason, without the retry loop,
    /// and forgets the saved session in the store.
    #[tokio::test(start_paused = true)]
    async fn a_revoked_session_stops_offline_after_one_attempt() {
        let store = StoreHandle::new();
        store.update(|state| {
            state.set_saved_session(Some(paired_session::SavedPairing {
                origin: "http://127.0.0.1:1".into(),
                environment_id: "env".into(),
                label: "Nightly".into(),
            }));
        });
        let session = Session::new();
        let attempts = Arc::new(AtomicU32::new(0));
        let counted = Arc::clone(&attempts);
        let run = tokio::spawn({
            let store = store.clone();
            async move {
                session
                    .run(&store, || {
                        counted.fetch_add(1, Ordering::SeqCst);
                        async { Err(ClientError::SessionRevoked) }
                    })
                    .await;
            }
        });
        status_after(&store, |status| {
            matches!(status, ConnectionStatus::Offline(why) if why.contains("expired or was revoked"))
        })
        .await;
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "no automatic retries");
        assert!(store.read(|state| state.saved_session().is_none()));
        run.abort();
    }

    /// A loopback server that records every request head; it describes itself as
    /// `environment_id` and answers any other request (the socket upgrade) with `upgrade_status`.
    struct Mock {
        endpoint: ServerEndpoint,
        heads: Arc<Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Mock {
        async fn start(environment_id: &str, upgrade_status: u16) -> Self {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let heads = Arc::new(Mutex::new(Vec::new()));
            let descriptor = serde_json::json!({
                "environmentId": environment_id,
                "label": "Mock",
                "serverVersion": "9.9.9",
                "orchestrationProtocolVersion":
                    t3_contracts::environment::ORCHESTRATION_PROTOCOL_VERSION,
            })
            .to_string();
            let task = tokio::spawn({
                let heads = Arc::clone(&heads);
                async move {
                    while let Ok((mut socket, _)) = listener.accept().await {
                        let mut head = Vec::new();
                        let mut byte = [0u8; 1];
                        while !head.ends_with(b"\r\n\r\n")
                            && socket.read(&mut byte).await.unwrap_or(0) == 1
                        {
                            head.push(byte[0]);
                        }
                        let head = String::from_utf8_lossy(&head).into_owned();
                        let answer = if head.starts_with("GET /.well-known/t3/environment") {
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
content-length: {}\r\nconnection: close\r\n\r\n{descriptor}",
                                descriptor.len()
                            )
                        } else {
                            format!(
                                "HTTP/1.1 {upgrade_status} Refused\r\ncontent-length: 0\r\n\
connection: close\r\n\r\n"
                            )
                        };
                        heads.lock().unwrap().push(head);
                        let _ = socket.write_all(answer.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    }
                }
            });
            Self {
                endpoint: ServerEndpoint::parse(&format!("http://127.0.0.1:{port}")).unwrap(),
                heads,
                task,
            }
        }

        fn heads(&self) -> Vec<String> {
            self.heads.lock().unwrap().clone()
        }
    }

    impl Drop for Mock {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    const BEARER: &str = "saved-bearer-secret";

    fn saved(endpoint: &ServerEndpoint, state_home: &std::path::Path) -> PairedSession {
        paired(endpoint, state_home, "env-saved", BEARER)
    }

    fn paired(
        endpoint: &ServerEndpoint,
        state_home: &std::path::Path,
        environment_id: &str,
        bearer: &str,
    ) -> PairedSession {
        let session = PairedSession::new(
            endpoint,
            environment_id,
            "Nightly",
            &AccessToken {
                token: bearer.into(),
                expires_in: None,
                scope: String::new(),
            },
        );
        paired_session::save(state_home, &session).unwrap();
        session
    }

    fn write_live_home(
        live_home: &std::path::Path,
        endpoint: &ServerEndpoint,
        environment_id: &str,
    ) {
        std::fs::create_dir_all(live_home.join("userdata")).unwrap();
        std::fs::write(
            live_home.join("userdata/server-runtime.json"),
            serde_json::json!({ "version": 1, "origin": endpoint.origin() }).to_string(),
        )
        .unwrap();
        std::fs::write(
            live_home.join("userdata/environment-id"),
            format!("{environment_id}\n"),
        )
        .unwrap();
    }

    fn closed_non_loopback() -> ServerEndpoint {
        let local = std::net::UdpSocket::bind("0.0.0.0:0")
            .and_then(|socket| {
                socket.connect("192.0.2.1:80")?;
                socket.local_addr()
            })
            .ok()
            .map(|address| address.ip())
            .filter(|ip| ip.is_ipv4() && !ip.is_loopback() && !ip.is_unspecified());
        if let Some(ip) = local
            && let Ok(listener) = std::net::TcpListener::bind((ip, 0))
        {
            let port = listener.local_addr().unwrap().port();
            return ServerEndpoint::parse(&format!("http://{ip}:{port}")).unwrap();
        }
        ServerEndpoint::parse("http://192.0.2.1:3773").unwrap()
    }

    fn carries_bearer(heads: &[String]) -> bool {
        heads.iter().any(|head| head.contains(BEARER))
    }

    /// Another process holding the saved port never sees the bearer, and the session is kept for
    /// when the real server is back.
    #[tokio::test]
    async fn a_server_of_another_environment_never_gets_the_saved_bearer() {
        let impostor = Mock::start("env-other", 101).await;
        let state = tempfile::tempdir().unwrap();
        let session = saved(&impostor.endpoint, state.path());
        let connector =
            BearerConnector::new(state.path().to_path_buf(), session.clone()).following(None);
        let refused = connector.connect().await.err().expect("refused");
        assert!(
            matches!(&refused, ClientError::Http(why) if why.contains("another T3 environment")),
            "{refused:?}"
        );
        let heads = impostor.heads();
        assert_eq!(
            heads.len(),
            1,
            "only the descriptor was asked for: {heads:?}"
        );
        assert!(heads[0].starts_with("GET /.well-known/t3/environment"));
        assert!(!carries_bearer(&heads), "{heads:?}");
        assert_eq!(paired_session::load(state.path()), Some(session), "kept");
    }

    /// The saved server answers, then refuses the bearer: the session is forgotten and the error
    /// is the terminal one.
    #[tokio::test]
    async fn a_refused_bearer_forgets_the_session() {
        let server = Mock::start("env-saved", 401).await;
        let state = tempfile::tempdir().unwrap();
        let session = saved(&server.endpoint, state.path());
        let connector = BearerConnector::new(state.path().to_path_buf(), session).following(None);
        let refused = connector.connect().await.err().expect("refused");
        assert!(
            matches!(refused, ClientError::SessionRevoked),
            "{refused:?}"
        );
        assert!(
            carries_bearer(&server.heads()),
            "the verified server got it"
        );
        assert_eq!(paired_session::load(state.path()), None, "forgotten");
    }

    /// A stopped loopback server whose environment now runs on another port (per the live
    /// home's runtime record) is followed there, and the session remembers the new origin.
    #[tokio::test]
    async fn a_moved_loopback_server_is_followed_through_the_live_home() {
        let gone = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            ServerEndpoint::parse(&format!("http://127.0.0.1:{port}")).unwrap()
        };
        let moved = Mock::start("env-saved", 503).await;
        let live = tempfile::tempdir().unwrap();
        write_live_home(live.path(), &moved.endpoint, "env-saved");
        let state = tempfile::tempdir().unwrap();
        let session = saved(&gone, state.path());
        let connector = BearerConnector::new(state.path().to_path_buf(), session)
            .following(Some(live.path().to_path_buf()));
        let answered = connector
            .connect()
            .await
            .err()
            .expect("the mock refuses the upgrade");
        assert!(
            matches!(answered, ClientError::Auth { status: 503, .. }),
            "{answered:?}"
        );
        assert!(
            carries_bearer(&moved.heads()),
            "sent to the followed server"
        );
        let origin = moved.endpoint.origin().trim_end_matches('/').to_owned();
        assert_eq!(connector.session().origin, origin);
        assert_eq!(
            paired_session::load(state.path()).map(|saved| saved.origin),
            Some(origin),
            "the new origin is saved"
        );
    }

    /// A saved LAN origin whose server is unreachable is followed back to the same environment's
    /// verified loopback server; a live server of another environment is never followed.
    #[tokio::test]
    async fn a_lan_origin_is_followed_to_loopback_only_for_the_same_environment() {
        let lan = closed_non_loopback();
        assert!(!is_loopback(&lan), "the test premise is non-loopback");
        let server = Mock::start("env-saved", 503).await;
        let live = tempfile::tempdir().unwrap();
        write_live_home(live.path(), &server.endpoint, "env-saved");

        let state = tempfile::tempdir().unwrap();
        let session = saved(&lan, state.path());
        let connector = BearerConnector::new(state.path().to_path_buf(), session)
            .following(Some(live.path().to_path_buf()));
        let answered = connector
            .connect()
            .await
            .err()
            .expect("the mock refuses the upgrade");
        assert!(
            matches!(answered, ClientError::Auth { status: 503, .. }),
            "{answered:?}"
        );
        assert!(
            carries_bearer(&server.heads()),
            "sent to the followed loopback server"
        );
        let origin = server.endpoint.origin().trim_end_matches('/').to_owned();
        assert_eq!(connector.session().origin, origin);
        assert_eq!(
            paired_session::load(state.path()).map(|saved| saved.origin),
            Some(origin),
            "the loopback origin is saved"
        );

        let other_state = tempfile::tempdir().unwrap();
        let other = paired(&lan, other_state.path(), "env-other", "other-bearer-secret");
        let connector = BearerConnector::new(other_state.path().to_path_buf(), other.clone())
            .following(Some(live.path().to_path_buf()));
        let refused = connector.connect().await.err().expect("not followed");
        assert!(
            matches!(refused, ClientError::Http(_) | ClientError::Timeout(_)),
            "the original probe failure is kept: {refused:?}"
        );
        assert_eq!(connector.session(), other, "the session is unmoved");
        assert_eq!(
            paired_session::load(other_state.path()),
            Some(other),
            "the saved LAN origin is kept"
        );
        assert!(
            !server
                .heads()
                .iter()
                .any(|head| head.contains("other-bearer-secret")),
            "the mismatched environment never gets the bearer"
        );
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
