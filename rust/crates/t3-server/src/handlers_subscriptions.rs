//! Wave 4E stream subscriptions, plus the shared hub the Wave 4E handler modules keep their live
//! state in.
//!
//! Every stream answers its first frame from current state (the TS contracts' snapshot frame) and
//! then stays open, fed by a broadcast channel or a cheap poll of the state it mirrors, until the
//! client closes it. `subscribePreviewEvents` is the one exception: `PreviewEvent` has no snapshot
//! variant, so it only relays what the preview owner publishes on [`Wave4eHub::preview_events`].

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use serde_json::{Map, Value, json};
use t3_contracts::DateTimeUtc;
use t3_rpc::server::{RpcFailure, RpcRequestContext, RpcRouter};
use tokio::sync::{Notify, broadcast};

use crate::handlers::ServerContext;

/// `subscribeAuthAccess`.
pub const SUBSCRIBE_AUTH_ACCESS: &str = "subscribeAuthAccess";
/// `subscribeDiscoveredLocalServers`.
pub const SUBSCRIBE_DISCOVERED_LOCAL_SERVERS: &str = "subscribeDiscoveredLocalServers";
/// `subscribeHtmlPreviewTheme`.
pub const SUBSCRIBE_HTML_PREVIEW_THEME: &str = "subscribeHtmlPreviewTheme";
/// `subscribePreviewEvents`.
pub const SUBSCRIBE_PREVIEW_EVENTS: &str = "subscribePreviewEvents";
/// `subscribeProjectClones`.
pub const SUBSCRIBE_PROJECT_CLONES: &str = "subscribeProjectClones";
/// `subscribeResourceTelemetry`.
pub const SUBSCRIBE_RESOURCE_TELEMETRY: &str = "subscribeResourceTelemetry";
/// `subscribeTerminalMetadata`.
pub const SUBSCRIBE_TERMINAL_METADATA: &str = "subscribeTerminalMetadata";
/// `subscribeVcsBranch`.
pub const SUBSCRIBE_VCS_BRANCH: &str = "subscribeVcsBranch";
/// `subscribeVcsStatus`.
pub const SUBSCRIBE_VCS_STATUS: &str = "subscribeVcsStatus";
/// `subscribeWorktreeSetup`.
pub const SUBSCRIBE_WORKTREE_SETUP: &str = "subscribeWorktreeSetup";

const AUTH_ACCESS_POLL: Duration = Duration::from_secs(2);
const LOCAL_SERVERS_POLL: Duration = Duration::from_secs(5);
const TELEMETRY_INTERVAL: Duration = Duration::from_secs(2);
const TERMINAL_METADATA_POLL: Duration = Duration::from_secs(1);
const VCS_POLL: Duration = Duration::from_secs(3);
const CHANNEL_CAPACITY: usize = 256;
const HTML_THEME_COLORS_MAX: usize = 48;
const CONFIGURED_LOCAL_SERVER_URLS_MAX: usize = 32;

// ── Shared helpers for the Wave 4E modules ───────────────────────────

/// A typed `Fail` cause: `{ "_tag": tag, ...fields }`.
pub(crate) fn tagged_fail(tag: &str, fields: Value) -> RpcFailure {
    let mut object = Map::new();
    object.insert("_tag".to_owned(), Value::from(tag));
    if let Value::Object(fields) = fields {
        object.extend(fields);
    }
    RpcFailure::Fail(Value::Object(object))
}

/// An unexpected failure, answered as a `Die` cause.
pub(crate) fn defect(message: impl std::fmt::Display) -> RpcFailure {
    RpcFailure::Die(Value::String(message.to_string()))
}

/// Runs `task` on the blocking pool; a panicked task is a defect.
pub(crate) async fn blocking<T, F>(task: F) -> Result<T, RpcFailure>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(task).await.map_err(defect)
}

/// The wall-clock limit of one helper process (`git`, `gh`, `--version`).
pub(crate) const PROCESS_TIMEOUT: Duration = Duration::from_secs(60);
/// The most stdout or stderr bytes kept from one helper process; the rest is drained unread.
pub(crate) const PROCESS_OUTPUT_MAX: usize = 32 * 1024 * 1024;

async fn read_capped<R>(reader: Option<R>, cap: usize) -> std::io::Result<Vec<u8>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt as _;
    let mut kept = Vec::new();
    let Some(reader) = reader else {
        return Ok(kept);
    };
    let mut limited = reader.take(u64::try_from(cap).unwrap_or(u64::MAX));
    limited.read_to_end(&mut kept).await?;
    // Draining keeps a chatty child from blocking on a full pipe until the deadline.
    tokio::io::copy(&mut limited.into_inner(), &mut tokio::io::sink()).await?;
    Ok(kept)
}

/// Runs `command` to completion with no stdin, each stream capped at `cap` bytes. The child is
/// killed when `timeout` passes or the caller's future is dropped.
pub(crate) async fn run_bounded(
    mut command: tokio::process::Command,
    timeout: Duration,
    cap: usize,
) -> std::io::Result<std::process::Output> {
    use std::process::Stdio;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let run = async move {
        let (stdout, stderr, status) = tokio::join!(
            read_capped(stdout, cap),
            read_capped(stderr, cap),
            child.wait()
        );
        Ok(std::process::Output {
            status: status?,
            stdout: stdout?,
            stderr: stderr?,
        })
    };
    tokio::time::timeout(timeout, run).await.map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!("the command did not finish within {}s", timeout.as_secs()),
        )
    })?
}

/// [`run_bounded`] for synchronous code on the blocking pool (or outside any runtime).
pub(crate) fn run_bounded_blocking(
    command: tokio::process::Command,
    timeout: Duration,
    cap: usize,
) -> std::io::Result<std::process::Output> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle.block_on(run_bounded(command, timeout, cap)),
        Err(_) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(run_bounded(command, timeout, cap)),
    }
}

/// The host clock as an ISO instant.
pub(crate) fn iso_now() -> String {
    t3_pty::manager::now_iso()
}

/// Unix milliseconds as an ISO instant, `None` outside the representable range.
pub(crate) fn iso_from_millis(millis: i64) -> Option<String> {
    DateTimeUtc::from_epoch_millis(millis)
        .ok()
        .map(DateTimeUtc::to_iso_string)
}

/// The host clock in Unix milliseconds.
pub(crate) fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

/// Cuts `text` to `max` UTF-16 code units with an ellipsis, never splitting a surrogate pair.
pub(crate) fn clamp_text(text: &str, max: usize) -> String {
    if text.encode_utf16().count() <= max {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut units = 0;
    for ch in text.chars() {
        let width = ch.len_utf16();
        if units + width > max.saturating_sub(1) {
            break;
        }
        units += width;
        out.push(ch);
    }
    out.push('…');
    out
}

/// One live thread row: its project and its projection payload.
#[derive(Debug, Clone)]
pub(crate) struct ThreadRow {
    /// `project_id`.
    pub project_id: String,
    /// `archived_at` is set.
    pub archived: bool,
    /// `payload_json`, parsed.
    pub payload: Value,
}

/// The undeleted thread `thread_id`, if any.
pub(crate) async fn read_thread(
    ctx: &ServerContext,
    thread_id: &str,
) -> Result<Option<ThreadRow>, RpcFailure> {
    let thread_id = thread_id.to_owned();
    ctx.pool
        .read(move |conn| {
            let row = conn.query_row(
                "SELECT project_id, archived_at IS NOT NULL, payload_json \
                 FROM orchestration_v2_projection_threads \
                 WHERE thread_id = ?1 AND deleted_at IS NULL",
                [&thread_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, bool>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            );
            match row {
                Ok((project_id, archived, payload)) => Ok(Some(ThreadRow {
                    project_id,
                    archived,
                    payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
                })),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(other) => Err(t3_sqlite::error::SqliteError::Sqlite(other)),
            }
        })
        .await
        .map_err(defect)
}

/// The undeleted project `project_id`.
pub(crate) async fn read_project(
    ctx: &ServerContext,
    project_id: &str,
) -> Result<Option<t3_sqlite::queries::projects::ProjectRow>, RpcFailure> {
    let project_id = project_id.to_owned();
    let rows = ctx
        .pool
        .read(|conn| t3_sqlite::queries::projects::list_project_rows(conn))
        .await
        .map_err(defect)?;
    Ok(rows
        .into_iter()
        .find(|row| row.project_id == project_id && row.deleted_at.is_none()))
}

/// The first frame, then every value `next` yields, until the client closes the stream.
fn live<S>(first: Vec<Value>, rest: S) -> impl Stream<Item = Result<Value, RpcFailure>> + Send
where
    S: Stream<Item = Value> + Send + 'static,
{
    futures_util::stream::iter(first.into_iter().map(Ok)).chain(rest.map(Ok))
}

/// A broadcast receiver as a stream; a lagging receiver skips what it missed.
fn receiver_stream<T: Clone + Send + 'static>(
    receiver: broadcast::Receiver<T>,
) -> impl Stream<Item = T> + Send {
    futures_util::stream::unfold(receiver, |mut receiver| async move {
        loop {
            match receiver.recv().await {
                Ok(item) => return Some((item, receiver)),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    })
}

/// Polls `read` every `interval`, yielding each result that differs from the last one sent.
fn poll_changes<F, Fut>(
    interval: Duration,
    initial: Value,
    read: F,
) -> impl Stream<Item = Value> + Send
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Option<Value>> + Send,
{
    futures_util::stream::unfold((initial, read), move |(last, read)| async move {
        loop {
            tokio::time::sleep(interval).await;
            if let Some(next) = read().await
                && next != last
            {
                return Some((next.clone(), (next, read)));
            }
        }
    })
}

// ── The shared hub ───────────────────────────────────────────────────

/// One tracked `projectClone` job.
pub(crate) struct TrackedClone {
    /// The `ProjectCloneSnapshot` clients see.
    pub snapshot: Value,
    /// What git is given; never leaves the server.
    pub clone_url: String,
    /// The validated destination folder.
    pub destination: PathBuf,
    /// Wakes the running clone to kill git.
    pub cancel: Arc<Notify>,
    /// Bumped per launch so a superseded run never writes over a newer one.
    pub attempt: u64,
}

/// One thread's worktree setup and the signal that cancels it.
struct WorktreeSetupEntry {
    snapshot: Value,
    cancel: Arc<Notify>,
}

/// Live state the Wave 4E RPCs share, created once per router.
pub struct Wave4eHub {
    clones: Mutex<BTreeMap<String, TrackedClone>>,
    clone_changes: broadcast::Sender<Value>,
    clone_sequence: AtomicU64,
    worktree_setups: Mutex<HashMap<String, WorktreeSetupEntry>>,
    worktree_changes: broadcast::Sender<(String, Value)>,
    /// `PreviewEvent`s the preview owner publishes for `subscribePreviewEvents`.
    pub preview_events: broadcast::Sender<Value>,
    html_themes: Mutex<HashMap<String, Vec<(u64, Value)>>>,
    html_theme_ids: AtomicU64,
    provider_auth: Mutex<HashMap<String, Value>>,
    provider_auth_changes: broadcast::Sender<(String, Value)>,
    provider_install: Mutex<HashMap<String, Value>>,
    provider_install_changes: broadcast::Sender<(String, Value)>,
    /// Pending ACP URL sign-ins by `(instanceId, elicitationId)`.
    acp_url_auth: Mutex<HashMap<(String, String), Value>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Default for Wave4eHub {
    fn default() -> Self {
        Self::new()
    }
}

impl Wave4eHub {
    /// An empty hub.
    #[must_use]
    pub fn new() -> Self {
        Self {
            clones: Mutex::new(BTreeMap::new()),
            clone_changes: broadcast::channel(CHANNEL_CAPACITY).0,
            clone_sequence: AtomicU64::new(0),
            worktree_setups: Mutex::new(HashMap::new()),
            worktree_changes: broadcast::channel(CHANNEL_CAPACITY).0,
            preview_events: broadcast::channel(CHANNEL_CAPACITY).0,
            html_themes: Mutex::new(HashMap::new()),
            html_theme_ids: AtomicU64::new(0),
            provider_auth: Mutex::new(HashMap::new()),
            provider_auth_changes: broadcast::channel(CHANNEL_CAPACITY).0,
            provider_install: Mutex::new(HashMap::new()),
            provider_install_changes: broadcast::channel(CHANNEL_CAPACITY).0,
            acp_url_auth: Mutex::new(HashMap::new()),
        }
    }

    // Project clones.

    /// The next clone snapshot sequence.
    pub(crate) fn next_clone_sequence(&self) -> u64 {
        self.clone_sequence.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Every clone snapshot, in project id order.
    pub(crate) fn clone_list(&self) -> Value {
        Value::Array(
            lock(&self.clones)
                .values()
                .map(|tracked| tracked.snapshot.clone())
                .collect(),
        )
    }

    /// Runs `mutate` on the clone table and publishes the list afterwards.
    pub(crate) fn with_clones<R>(
        &self,
        mutate: impl FnOnce(&mut BTreeMap<String, TrackedClone>) -> R,
    ) -> R {
        let (result, list) = {
            let mut clones = lock(&self.clones);
            let result = mutate(&mut clones);
            let list = Value::Array(
                clones
                    .values()
                    .map(|tracked| tracked.snapshot.clone())
                    .collect(),
            );
            (result, list)
        };
        let _ = self.clone_changes.send(list);
        result
    }

    // Worktree setup.

    /// Records `snapshot` as the thread's current setup, with the signal that cancels it.
    pub fn publish_worktree_setup(&self, thread_id: &str, snapshot: Value, cancel: Arc<Notify>) {
        lock(&self.worktree_setups).insert(
            thread_id.to_owned(),
            WorktreeSetupEntry {
                snapshot: snapshot.clone(),
                cancel,
            },
        );
        let _ = self.worktree_changes.send((thread_id.to_owned(), snapshot));
    }

    /// The thread's current setup snapshot, `null` when none ran.
    #[must_use]
    pub fn worktree_setup(&self, thread_id: &str) -> Value {
        lock(&self.worktree_setups)
            .get(thread_id)
            .map_or(Value::Null, |entry| entry.snapshot.clone())
    }

    /// `worktreeSetup.cancel`: stops a running setup, answering whether one was running.
    pub fn cancel_worktree_setup(&self, thread_id: &str) -> bool {
        let published = {
            let mut setups = lock(&self.worktree_setups);
            let Some(entry) = setups.get_mut(thread_id) else {
                return false;
            };
            if entry.snapshot.get("phase").and_then(Value::as_str) != Some("running") {
                return false;
            }
            entry.cancel.notify_waiters();
            entry.cancel.notify_one();
            let now = iso_now();
            if let Value::Object(snapshot) = &mut entry.snapshot {
                snapshot.insert("phase".to_owned(), Value::from("cancelled"));
                snapshot.insert("endedAt".to_owned(), Value::from(now.clone()));
                let sequence = snapshot
                    .get("sequence")
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                snapshot.insert("sequence".to_owned(), Value::from(sequence + 1));
                if let Some(Value::Array(stages)) = snapshot.get_mut("stages") {
                    for stage in stages.iter_mut().filter_map(Value::as_object_mut) {
                        let status = stage.get("status").and_then(Value::as_str);
                        if matches!(status, Some("running" | "pending")) {
                            stage.insert("status".to_owned(), Value::from("skipped"));
                            stage.insert("endedAt".to_owned(), Value::from(now.clone()));
                        }
                    }
                }
            }
            entry.snapshot.clone()
        };
        let _ = self
            .worktree_changes
            .send((thread_id.to_owned(), published));
        true
    }

    // HTML preview themes.

    /// The newest theme a viewer of `thread_id` holds, for rendering its previews.
    #[must_use]
    pub fn html_preview_theme(&self, thread_id: &str) -> Option<Value> {
        lock(&self.html_themes)
            .get(thread_id)
            .and_then(|themes| themes.last())
            .map(|(_, theme)| theme.clone())
    }

    // Provider auth and install state.

    /// The instance's auth state as last published, if any.
    pub(crate) fn provider_auth_state(&self, instance_id: &str) -> Option<Value> {
        lock(&self.provider_auth).get(instance_id).cloned()
    }

    /// Records and publishes an instance's auth state.
    pub fn publish_provider_auth(&self, instance_id: &str, state: Value) {
        lock(&self.provider_auth).insert(instance_id.to_owned(), state.clone());
        let _ = self
            .provider_auth_changes
            .send((instance_id.to_owned(), state));
    }

    /// A receiver of auth state changes.
    pub(crate) fn provider_auth_receiver(&self) -> broadcast::Receiver<(String, Value)> {
        self.provider_auth_changes.subscribe()
    }

    /// The instance's install state as last published, if any.
    pub(crate) fn provider_install_state(&self, instance_id: &str) -> Option<Value> {
        lock(&self.provider_install).get(instance_id).cloned()
    }

    /// Records and publishes an instance's install state.
    pub(crate) fn publish_provider_install(&self, instance_id: &str, state: Value) {
        lock(&self.provider_install).insert(instance_id.to_owned(), state.clone());
        let _ = self
            .provider_install_changes
            .send((instance_id.to_owned(), state));
    }

    /// A receiver of install state changes.
    pub(crate) fn provider_install_receiver(&self) -> broadcast::Receiver<(String, Value)> {
        self.provider_install_changes.subscribe()
    }

    /// Records a URL sign-in an ACP agent asked for.
    pub fn record_acp_url_auth(&self, instance_id: &str, action: Value) {
        if let Some(elicitation) = action.get("elicitationId").and_then(Value::as_str) {
            lock(&self.acp_url_auth)
                .insert((instance_id.to_owned(), elicitation.to_owned()), action);
        }
    }

    /// Takes a pending ACP URL sign-in, answering whether one was waiting.
    pub(crate) fn take_acp_url_auth(&self, instance_id: &str, elicitation_id: &str) -> bool {
        lock(&self.acp_url_auth)
            .remove(&(instance_id.to_owned(), elicitation_id.to_owned()))
            .is_some()
    }

    /// Forgets every pending ACP URL sign-in of an instance.
    pub(crate) fn clear_acp_url_auth(&self, instance_id: &str) {
        lock(&self.acp_url_auth).retain(|(instance, _), _| instance != instance_id);
    }
}

/// Registers every Wave 4E method: provider/ACP, workspace/review and the subscriptions.
#[must_use]
pub fn register_wave4e(router: RpcRouter, ctx: &Arc<ServerContext>) -> RpcRouter {
    let hub = Arc::new(Wave4eHub::new());
    let router = crate::handlers_providers_acp::register(router, ctx, &hub);
    let router = crate::handlers_workspace_review::register(router, ctx, &hub);
    register(router, ctx, &hub)
}

/// Registers the ten subscriptions.
#[must_use]
pub fn register(router: RpcRouter, ctx: &Arc<ServerContext>, hub: &Arc<Wave4eHub>) -> RpcRouter {
    let auth_ctx = Arc::clone(ctx);
    let telemetry_ctx = Arc::clone(ctx);
    let terminal_ctx = Arc::clone(ctx);
    let clones_hub = Arc::clone(hub);
    let setup_hub = Arc::clone(hub);
    let preview_hub = Arc::clone(hub);
    let theme_hub = Arc::clone(hub);
    router
        .typed_stream(
            SUBSCRIBE_AUTH_ACCESS,
            move |context: RpcRequestContext, _payload: Map<String, Value>| {
                subscribe_auth_access(&auth_ctx, context.session.session_id.clone())
            },
        )
        .typed_stream(
            SUBSCRIBE_DISCOVERED_LOCAL_SERVERS,
            |_context, payload: DiscoveredLocalServersInput| {
                subscribe_discovered_local_servers(&payload)
            },
        )
        .typed_stream(
            SUBSCRIBE_HTML_PREVIEW_THEME,
            move |_context, payload: HtmlPreviewThemeInput| {
                subscribe_html_preview_theme(Arc::clone(&theme_hub), payload)
            },
        )
        .typed_stream(
            SUBSCRIBE_PREVIEW_EVENTS,
            move |_context, _payload: Map<String, Value>| {
                receiver_stream(preview_hub.preview_events.subscribe()).map(Ok::<_, RpcFailure>)
            },
        )
        .typed_stream(
            SUBSCRIBE_PROJECT_CLONES,
            move |_context, _payload: Map<String, Value>| {
                let receiver = clones_hub.clone_changes.subscribe();
                live(vec![clones_hub.clone_list()], receiver_stream(receiver))
            },
        )
        .typed_stream(
            SUBSCRIBE_RESOURCE_TELEMETRY,
            move |_context, _payload: Map<String, Value>| {
                subscribe_resource_telemetry(Arc::clone(&telemetry_ctx))
            },
        )
        .typed_stream(
            SUBSCRIBE_TERMINAL_METADATA,
            move |_context, _payload: Map<String, Value>| {
                subscribe_terminal_metadata(Arc::clone(&terminal_ctx))
            },
        )
        .typed_stream(SUBSCRIBE_VCS_BRANCH, |_context, payload: VcsCwdInput| {
            subscribe_vcs_branch(payload)
        })
        .typed_stream(SUBSCRIBE_VCS_STATUS, |_context, payload: VcsCwdInput| {
            subscribe_vcs_status(payload)
        })
        .typed_stream(
            SUBSCRIBE_WORKTREE_SETUP,
            move |_context, payload: WorktreeSetupSubscribeInput| {
                let thread_id = payload.thread_id;
                let receiver = setup_hub.worktree_changes.subscribe();
                let first = setup_hub.worktree_setup(&thread_id);
                let rest = receiver_stream(receiver).filter_map(move |(thread, snapshot)| {
                    let matches = thread == thread_id;
                    async move { matches.then_some(snapshot) }
                });
                live(vec![first], rest)
            },
        )
}

// ── subscribeAuthAccess ──────────────────────────────────────────────

/// The `AuthAccessSnapshot` of active pairing links and client sessions.
fn auth_access_snapshot(
    conn: &rusqlite::Connection,
    current_session: &str,
) -> Result<Value, t3_sqlite::error::SqliteError> {
    use t3_sqlite::queries::auth;
    let now = iso_from_millis(now_millis()).unwrap_or_default();
    let links = auth::list_active_auth_pairing_links(conn, &now)?;
    let sessions = auth::list_active_auth_sessions(conn, &now, &[])?;
    let iso = |raw: &str| {
        DateTimeUtc::parse(raw).map_or(Value::Null, |at| Value::from(at.to_iso_string()))
    };
    let pairing_links: Vec<Value> = links
        .iter()
        .map(|link| {
            let mut entry = json!({
                "id": link.id,
                "scopes": link.scopes,
                "subject": link.subject,
                "createdAt": iso(&link.created_at),
                "expiresAt": iso(&link.expires_at),
            });
            if let (Some(label), Value::Object(object)) = (&link.label, &mut entry) {
                object.insert("label".to_owned(), Value::from(label.clone()));
            }
            entry
        })
        .collect();
    let client_sessions: Vec<Value> = sessions
        .iter()
        .map(|session| {
            let current = session.session_id == current_session;
            json!({
                "sessionId": session.session_id,
                "subject": session.subject,
                "scopes": session.scopes,
                "method": session.method,
                "client": { "deviceType": "unknown" },
                "issuedAt": iso(&session.issued_at),
                "expiresAt": iso(&session.expires_at),
                "lastConnectedAt": session.last_connected_at.as_deref().map_or(Value::Null, iso),
                "connected": current,
                "current": current,
            })
        })
        .collect();
    Ok(json!({ "pairingLinks": pairing_links, "clientSessions": client_sessions }))
}

fn subscribe_auth_access(
    ctx: &ServerContext,
    session_id: String,
) -> impl Stream<Item = Result<Value, RpcFailure>> + Send + use<> {
    let pool = Arc::clone(&ctx.pool);
    let read = move || {
        let pool = Arc::clone(&pool);
        let session_id = session_id.clone();
        async move {
            pool.read(move |conn| auth_access_snapshot(conn, &session_id))
                .await
                .ok()
        }
    };
    futures_util::stream::once(async move {
        let first = read().await;
        (first, read)
    })
    .flat_map(|(first, read)| {
        let Some(first) = first else {
            let failure = tagged_fail(
                "AuthAccessStreamError",
                json!({ "message": "Could not read the environment's access list." }),
            );
            return futures_util::stream::once(async move { Err(failure) }).boxed();
        };
        let revision = Arc::new(AtomicU64::new(1));
        let frame = move |payload: Value, revision: u64| {
            json!({ "version": 1, "revision": revision, "type": "snapshot", "payload": payload })
        };
        let first_frame = frame(first.clone(), 1);
        let rest = poll_changes(AUTH_ACCESS_POLL, first, read)
            .map(move |payload| frame(payload, revision.fetch_add(1, Ordering::SeqCst) + 1));
        live(vec![first_frame], rest).boxed()
    })
}

// ── subscribeDiscoveredLocalServers ──────────────────────────────────

/// The `subscribeDiscoveredLocalServers` payload.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DiscoveredLocalServersInput {
    #[serde(default)]
    configured_urls: Option<Vec<String>>,
}

/// A listening loopback or wildcard TCP port, with the process that owns its socket.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ListeningPort {
    port: u16,
    pid: Option<u32>,
    process_name: Option<String>,
}

/// Parses `/proc/net/tcp{,6}` lines: listening sockets on loopback or every address.
fn parse_proc_net_tcp(text: &str) -> Vec<(u16, u64)> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let local = fields.get(1)?;
            let state = fields.get(3)?;
            let inode = fields.get(9)?.parse::<u64>().ok()?;
            if *state != "0A" {
                return None;
            }
            let (address, port) = local.split_once(':')?;
            let port = u16::from_str_radix(port, 16).ok()?;
            let loopback_or_any = matches!(
                address,
                "0100007F"
                    | "00000000"
                    | "00000000000000000000000000000000"
                    | "00000000000000000000000001000000"
                    | "0000000000000000FFFF00000100007F"
            );
            loopback_or_any.then_some((port, inode))
        })
        .collect()
}

/// Socket inode to owning pid, from `/proc/<pid>/fd`.
fn socket_owners() -> HashMap<u64, u32> {
    let mut owners = HashMap::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return owners;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(fds) = std::fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(target) = std::fs::read_link(fd.path())
                && let Some(inode) = target
                    .to_str()
                    .and_then(|text| text.strip_prefix("socket:["))
                    .and_then(|text| text.strip_suffix(']'))
                    .and_then(|text| text.parse::<u64>().ok())
            {
                owners.insert(inode, pid);
            }
        }
    }
    owners
}

fn process_name(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// Every listening local TCP port other than this server's own. `owners` caches socket owners
/// between scans: walking every process's descriptors only happens when a new socket appears.
fn scan_listening_ports(owners: &Mutex<HashMap<u64, u32>>) -> Vec<ListeningPort> {
    let mut sockets = Vec::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(table) {
            sockets.extend(parse_proc_net_tcp(&text));
        }
    }
    if sockets.is_empty() {
        return Vec::new();
    }
    let mut owners = lock(owners);
    if sockets.iter().any(|(_, inode)| !owners.contains_key(inode)) {
        *owners = socket_owners();
    }
    let own_pid = std::process::id();
    let mut ports: Vec<ListeningPort> = sockets
        .into_iter()
        .filter(|(port, _)| *port > 0)
        .map(|(port, inode)| {
            let pid = owners.get(&inode).copied();
            ListeningPort {
                port,
                pid,
                process_name: pid.and_then(process_name),
            }
        })
        .filter(|entry| entry.pid != Some(own_pid))
        .collect();
    ports.sort();
    ports.dedup_by_key(|entry| entry.port);
    ports
}

/// `localhost` URLs the client configured, validated as `Url` with a loopback host.
fn configured_local_ports(urls: &[String]) -> Result<Vec<(u16, String)>, String> {
    if urls.len() > CONFIGURED_LOCAL_SERVER_URLS_MAX {
        return Err(format!(
            "configuredUrls holds more than {CONFIGURED_LOCAL_SERVER_URLS_MAX} URLs"
        ));
    }
    let mut ports = Vec::new();
    for raw in urls {
        let parsed = url::Url::parse(raw).map_err(|error| format!("invalid URL {raw}: {error}"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            continue;
        }
        let loopback = matches!(
            parsed.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]" | "::1" | "0.0.0.0")
        );
        if let (true, Some(port)) = (loopback, parsed.port_or_known_default()) {
            ports.push((port, raw.clone()));
        }
    }
    Ok(ports)
}

fn local_server_list(
    configured: &[(u16, String)],
    owners: &Mutex<HashMap<u64, u32>>,
) -> Vec<Value> {
    scan_listening_ports(owners)
        .into_iter()
        .map(|entry| {
            let url = configured
                .iter()
                .find(|(port, _)| *port == entry.port)
                .map_or_else(
                    || format!("http://localhost:{}", entry.port),
                    |(_, url)| url.clone(),
                );
            json!({
                "host": "localhost",
                "port": entry.port,
                "url": url,
                "processName": entry.process_name,
                "pid": entry.pid,
                "terminal": null,
            })
        })
        .collect()
}

fn subscribe_discovered_local_servers(
    input: &DiscoveredLocalServersInput,
) -> impl Stream<Item = Result<Value, RpcFailure>> + Send + use<> {
    let configured = configured_local_ports(input.configured_urls.as_deref().unwrap_or_default());
    futures_util::stream::once(async move { configured }).flat_map(|configured| match configured {
        Err(reason) => futures_util::stream::once(async move { Err(defect(reason)) }).boxed(),
        Ok(configured) => {
            let configured = Arc::new(configured);
            let owners = Arc::new(Mutex::new(HashMap::new()));
            let scan = move || {
                let configured = Arc::clone(&configured);
                let owners = Arc::clone(&owners);
                async move {
                    tokio::task::spawn_blocking(move || local_server_list(&configured, &owners))
                        .await
                        .ok()
                }
            };
            futures_util::stream::once(async move {
                let servers = scan().await.unwrap_or_default();
                (servers, scan)
            })
            .flat_map(|(servers, scan)| {
                let first = json!({
                    "servers": servers,
                    "scannedAt": iso_now(),
                    "configuredUrlProbing": true,
                });
                let rest = poll_changes(LOCAL_SERVERS_POLL, Value::Array(servers), move || {
                    let scan = scan.clone();
                    async move { scan().await.map(Value::Array) }
                })
                .map(|servers| json!({ "servers": servers, "scannedAt": iso_now() }));
                live(vec![first], rest)
            })
            .boxed()
        }
    })
}

// ── subscribeHtmlPreviewTheme ────────────────────────────────────────

/// The `subscribeHtmlPreviewTheme` payload.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct HtmlPreviewThemeInput {
    thread_id: String,
    theme: HtmlPreviewTheme,
}

/// `HtmlPreviewTheme`.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct HtmlPreviewTheme {
    appearance: String,
    colors: BTreeMap<String, String>,
}

fn is_css_variable(name: &str) -> bool {
    name.strip_prefix("--").is_some_and(|rest| {
        (1..=40).contains(&rest.len())
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    })
}

fn is_preview_color(value: &str) -> bool {
    if value.is_empty() || value.len() > 96 {
        return false;
    }
    if let Some(hex) = value.strip_prefix('#') {
        return (3..=8).contains(&hex.len()) && hex.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    if value.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    let functions = [
        "rgb", "rgba", "hsl", "hsla", "oklch", "oklab", "lch", "lab", "hwb", "color",
    ];
    functions.iter().any(|function| {
        lower
            .strip_prefix(function)
            .and_then(|rest| rest.strip_prefix('('))
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|inner| {
                !inner.is_empty()
                    && inner.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric()
                            || matches!(byte, b'.' | b',' | b'%' | b'+' | b' ' | b'/' | b'-')
                    })
            })
    })
}

fn validate_theme(input: &HtmlPreviewThemeInput) -> Result<(), String> {
    if t3_contracts::js::js_trim(&input.thread_id).is_empty() {
        return Err("threadId must not be empty".to_owned());
    }
    if !matches!(input.theme.appearance.as_str(), "dark" | "light") {
        return Err("theme.appearance must be dark or light".to_owned());
    }
    if input.theme.colors.len() > HTML_THEME_COLORS_MAX {
        return Err(format!(
            "theme.colors holds more than {HTML_THEME_COLORS_MAX} entries"
        ));
    }
    for (name, value) in &input.theme.colors {
        if !is_css_variable(name) || !is_preview_color(value) {
            return Err(format!("theme.colors[{name}] is not a CSS color variable"));
        }
    }
    Ok(())
}

/// Removes a viewer's theme when its stream is dropped.
struct ThemeRegistration {
    hub: Arc<Wave4eHub>,
    thread_id: String,
    id: u64,
}

impl Drop for ThemeRegistration {
    fn drop(&mut self) {
        let mut themes = lock(&self.hub.html_themes);
        if let Some(active) = themes.get_mut(&self.thread_id) {
            active.retain(|(id, _)| *id != self.id);
            if active.is_empty() {
                themes.remove(&self.thread_id);
            }
        }
    }
}

fn subscribe_html_preview_theme(
    hub: Arc<Wave4eHub>,
    input: HtmlPreviewThemeInput,
) -> impl Stream<Item = Result<Value, RpcFailure>> + Send {
    if let Err(reason) = validate_theme(&input) {
        return futures_util::stream::once(async move { Err(defect(reason)) }).boxed();
    }
    let id = hub.html_theme_ids.fetch_add(1, Ordering::SeqCst);
    let theme = serde_json::to_value(&input.theme).unwrap_or(Value::Null);
    lock(&hub.html_themes)
        .entry(input.thread_id.clone())
        .or_default()
        .push((id, theme));
    let registration = ThemeRegistration {
        hub,
        thread_id: input.thread_id,
        id,
    };
    futures_util::stream::once(async { Ok(Value::Bool(true)) })
        .chain(futures_util::stream::pending())
        .map(move |item| {
            let _held = &registration;
            item
        })
        .boxed()
}

// ── subscribeResourceTelemetry ───────────────────────────────────────

/// What `/proc` reports for one process.
#[derive(Debug, Clone)]
struct ProcSample {
    pid: u32,
    ppid: u32,
    name: String,
    /// The fixed provider label of a script runtime (`node`, `bun`, `deno`); never raw argv.
    provider_label: Option<&'static str>,
    status: String,
    cpu_ticks: u64,
    start_ticks: u64,
    resident_bytes: u64,
    peak_resident_bytes: u64,
    virtual_bytes: u64,
    io: Option<(u64, u64)>,
}

const CLOCK_TICKS_PER_SECOND: u64 = 100;
/// The most processes one telemetry sample retains.
const TELEMETRY_PROCESS_MAX: usize = 2048;

fn read_proc_sample(pid: u32) -> Option<ProcSample> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?.to_owned();
    let rest: Vec<&str> = stat.get(close + 2..)?.split_whitespace().collect();
    let field = |index: usize| rest.get(index).and_then(|value| value.parse::<u64>().ok());
    let status_letter = rest.first().copied().unwrap_or("?").to_owned();
    let parent = u32::try_from(field(1)?).ok()?;
    let cpu_ticks = field(11)?.saturating_add(field(12)?);
    let start_ticks = field(19)?;
    let status_text = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let kib = |key: &str| {
        status_text
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .and_then(|value| value.split_whitespace().next())
            .and_then(|value| value.parse::<u64>().ok())
            .map_or(0, |value| value.saturating_mul(1024))
    };
    let io = std::fs::read_to_string(format!("/proc/{pid}/io"))
        .ok()
        .and_then(|text| {
            let value = |key: &str| {
                text.lines()
                    .find_map(|line| line.strip_prefix(key))
                    .and_then(|value| value.trim().parse::<u64>().ok())
            };
            Some((value("read_bytes:")?, value("write_bytes:")?))
        });
    let provider_label = if is_script_runtime(&name) {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .ok()
            .and_then(|bytes| provider_group(&String::from_utf8_lossy(&bytes)))
    } else {
        None
    };
    Some(ProcSample {
        pid,
        ppid: parent,
        name,
        provider_label,
        status: status_letter,
        cpu_ticks,
        start_ticks,
        resident_bytes: kib("VmRSS:"),
        peak_resident_bytes: kib("VmHWM:"),
        virtual_bytes: kib("VmSize:"),
        io,
    })
}

/// `node`, `bun` or `deno` (TS `SCRIPT_RUNTIME`): their name hides which provider they run.
fn is_script_runtime(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let base = lower.strip_suffix(".exe").unwrap_or(&lower);
    matches!(base, "node" | "bun" | "deno")
}

/// The fixed provider label a script runtime's command line matches (TS `PROVIDER_GROUPS`).
fn provider_group(command: &str) -> Option<&'static str> {
    let lower = command.to_lowercase();
    [
        ("codex", "codex"),
        ("claude", "claude"),
        ("cursor", "cursor"),
        ("opencode", "opencode"),
        ("grok", "grok"),
        ("antigravity", "antigravity"),
        ("gemini", "antigravity"),
    ]
    .into_iter()
    .find_map(|(needle, label)| lower.contains(needle).then_some(label))
}

/// The wire `command`: the process name, or a script runtime's fixed provider label. Raw
/// arguments never leave the server; they can carry tokens and API keys.
fn redacted_command(sample: &ProcSample) -> String {
    sample
        .provider_label
        .map_or_else(|| sample.name.clone(), str::to_owned)
}

/// The parent pid `/proc/<pid>/stat` names.
fn read_parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let close = stat.rfind(')')?;
    stat.get(close + 2..)?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// This server and every process below it, parents before children, with their depth. Only the
/// tree's own processes are read in full; the rest of `/proc` costs one `stat` read each.
fn sample_process_tree(root: u32) -> (Vec<(ProcSample, u64)>, usize, usize) {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut scanned = 0;
    let mut inaccessible = 0;
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            match read_parent(pid) {
                Some(parent) => {
                    scanned += 1;
                    children.entry(parent).or_default().push(pid);
                }
                None => inaccessible += 1,
            }
        }
    }
    let mut tree = Vec::new();
    let mut visited = std::collections::HashSet::new();
    let mut frontier = vec![(root, 0_u64)];
    while let Some((pid, depth)) = frontier.pop() {
        if tree.len() >= TELEMETRY_PROCESS_MAX || !visited.insert(pid) {
            continue;
        }
        let Some(sample) = read_proc_sample(pid) else {
            inaccessible += 1;
            continue;
        };
        for child in children.get(&pid).into_iter().flatten() {
            frontier.push((*child, depth + 1));
        }
        tree.push((sample, depth));
    }
    (tree, scanned, inaccessible)
}

fn boot_time_millis() -> u64 {
    std::fs::read_to_string("/proc/stat")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("btime "))
                .and_then(|value| value.trim().parse::<u64>().ok())
        })
        .map_or(0, |seconds| seconds.saturating_mul(1000))
}

/// The telemetry sampler's memory between samples.
#[derive(Default)]
struct TelemetryState {
    previous: HashMap<u32, (u64, Option<(u64, u64)>)>,
    first_seen: HashMap<u32, String>,
    previous_at: Option<std::time::Instant>,
    starts: u64,
    exits: u64,
}

fn aggregate(processes: &[Value], starts: u64, exits: u64) -> Value {
    let total_int = |key: &str| {
        processes
            .iter()
            .filter_map(|process| process.get(key).and_then(Value::as_u64))
            .sum::<u64>()
    };
    let total_float = |key: &str| {
        processes
            .iter()
            .filter_map(|process| process.get(key).and_then(Value::as_f64))
            .sum::<f64>()
    };
    json!({
        "processCount": processes.len(),
        "currentCpuPercent": total_float("cpuPercent"),
        "cpuTimeMs": total_int("cpuTimeMs"),
        "currentRssBytes": total_int("residentBytes"),
        "peakRssBytes": total_int("peakResidentBytes"),
        "ioReadBytes": total_int("ioReadBytes"),
        "ioWriteBytes": total_int("ioWriteBytes"),
        "ioReadBytesPerSecond": total_float("ioReadBytesPerSecond"),
        "ioWriteBytesPerSecond": total_float("ioWriteBytesPerSecond"),
        "processStarts": starts,
        "processExits": exits,
    })
}

fn empty_aggregate() -> Value {
    aggregate(&[], 0, 0)
}

fn effect_option(value: Option<Value>) -> Value {
    value.map_or_else(
        || json!({ "_tag": "None" }),
        |value| json!({ "_tag": "Some", "value": value }),
    )
}

/// One `ResourceTelemetrySnapshot` of this server's process tree.
// reason: one snapshot builder mirrors one flat wire struct; splitting it scatters the fields.
#[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
fn telemetry_snapshot(state: &mut TelemetryState, terminal_pids: &[i64]) -> Value {
    let started = std::time::Instant::now();
    let read_at = iso_now();
    let (tree, scanned, inaccessible) = sample_process_tree(std::process::id());
    let boot = boot_time_millis();
    let elapsed = state
        .previous_at
        .map_or(0.0, |at| started.duration_since(at).as_secs_f64());
    let tick_ms = 1000 / CLOCK_TICKS_PER_SECOND;
    let mut processes = Vec::new();
    let mut seen = HashMap::new();
    for (sample, depth) in &tree {
        let cpu_time_ms = sample.cpu_ticks.saturating_mul(tick_ms);
        let previous = state.previous.get(&sample.pid);
        if previous.is_none() && state.previous_at.is_some() {
            state.starts += 1;
        }
        let rate = |now: u64, before: Option<u64>| match before {
            Some(before) if elapsed > 0.0 => now.saturating_sub(before) as f64 / elapsed,
            _ => 0.0,
        };
        let cpu_percent = match previous {
            Some((before, _)) if elapsed > 0.0 => {
                (cpu_time_ms.saturating_sub(*before) as f64 / (elapsed * 1000.0)) * 100.0
            }
            _ => 0.0,
        };
        let before_io = previous.and_then(|(_, io)| *io);
        let (io_read, io_write) = sample.io.unwrap_or((0, 0));
        let first_seen = state
            .first_seen
            .entry(sample.pid)
            .or_insert_with(|| read_at.clone())
            .clone();
        let start_ms = boot.saturating_add(sample.start_ticks.saturating_mul(tick_ms));
        let run_time_ms = u64::try_from(now_millis())
            .unwrap_or_default()
            .saturating_sub(start_ms);
        let category = if *depth == 0 {
            "server"
        } else if terminal_pids.contains(&i64::from(sample.pid)) {
            "terminal-root"
        } else {
            "server-child"
        };
        let child_pids: Vec<u32> = tree
            .iter()
            .filter(|(candidate, _)| candidate.ppid == sample.pid)
            .map(|(candidate, _)| candidate.pid)
            .collect();
        processes.push(json!({
            "identity": { "pid": sample.pid, "startTimeMs": start_ms },
            "ppid": sample.ppid,
            "childPids": child_pids,
            "depth": depth,
            "name": sample.name,
            "command": redacted_command(sample),
            "status": sample.status,
            "category": category,
            "cpuPercent": cpu_percent,
            "cpuTimeMs": cpu_time_ms,
            "residentBytes": sample.resident_bytes,
            "peakResidentBytes": sample.peak_resident_bytes.max(sample.resident_bytes),
            "virtualBytes": sample.virtual_bytes,
            "ioReadBytes": io_read,
            "ioWriteBytes": io_write,
            "ioReadBytesPerSecond": rate(io_read, before_io.map(|(read, _)| read)),
            "ioWriteBytesPerSecond": rate(io_write, before_io.map(|(_, write)| write)),
            "ioSemantics": if sample.io.is_some() { "storage" } else { "unavailable" },
            "runTimeMs": run_time_ms,
            "firstSeenAt": first_seen,
            "lastSeenAt": read_at,
        }));
        seen.insert(sample.pid, (cpu_time_ms, sample.io));
    }
    if state.previous_at.is_some() {
        let exited = state
            .previous
            .keys()
            .filter(|pid| !seen.contains_key(pid))
            .count();
        state.exits += u64::try_from(exited).unwrap_or_default();
    }
    state.first_seen.retain(|pid, _| seen.contains_key(pid));
    state.previous = seen;
    state.previous_at = Some(started);
    let backend = aggregate(&processes, state.starts, state.exits);
    let available = !processes.is_empty();
    let collection_micros = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    json!({
        "readAt": read_at,
        "sampleIntervalMs": u64::try_from(TELEMETRY_INTERVAL.as_millis()).unwrap_or_default(),
        "processes": processes,
        "groups": {
            "backend": backend,
            "electron": empty_aggregate(),
            "monitor": empty_aggregate(),
            "allT3": backend,
        },
        "power": {
            "source": "unknown",
            "idle": "unknown",
            "idleSeconds": null,
            "locked": "unknown",
            "suspended": false,
            "onBattery": "unknown",
            "lowPowerMode": "unknown",
            "thermalState": "unknown",
            "stale": true,
            "updatedAt": read_at,
        },
        "speedLimitPercent": effect_option(None),
        "attribution": { "readAt": read_at, "entries": [] },
        "health": {
            "native": {
                "status": if available { "healthy" } else { "unavailable" },
                "lastSampleAt": effect_option(available.then(|| Value::from(read_at.clone()))),
                "lastError": effect_option((!available).then(|| {
                    Value::from("This host does not expose /proc process statistics.")
                })),
            },
            "desktop": {
                "status": "unavailable",
                "lastSampleAt": effect_option(None),
                "lastError": effect_option(None),
            },
            "sidecarVersion": effect_option(None),
            "sidecarPid": effect_option(None),
            "restartCount": 0,
            "collectionDurationMicros": collection_micros,
            "scannedProcessCount": scanned,
            "retainedProcessCount": tree.len(),
            "inaccessibleProcessCount": inaccessible,
        },
    })
}

fn subscribe_resource_telemetry(
    ctx: Arc<ServerContext>,
) -> impl Stream<Item = Result<Value, RpcFailure>> + Send {
    let state = Arc::new(Mutex::new(TelemetryState::default()));
    futures_util::stream::unfold((state, ctx, true), |(state, ctx, first)| async move {
        if !first {
            tokio::time::sleep(TELEMETRY_INTERVAL).await;
        }
        let terminal_pids: Vec<i64> = ctx
            .terminals
            .metadata_snapshots()
            .iter()
            .filter_map(|snapshot| snapshot.pid)
            .collect();
        let sampler = Arc::clone(&state);
        let snapshot = tokio::task::spawn_blocking(move || {
            telemetry_snapshot(&mut lock(&sampler), &terminal_pids)
        })
        .await
        .map_err(defect);
        Some((snapshot, (state, ctx, false)))
    })
}

// ── subscribeTerminalMetadata ────────────────────────────────────────

fn has_running_subprocess(pid: Option<i64>) -> bool {
    let Some(pid) = pid else {
        return false;
    };
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
        .is_ok_and(|children| !children.trim().is_empty())
}

/// `TerminalSummary` for every open terminal, keyed by `(threadId, terminalId)`.
fn terminal_summaries(ctx: &ServerContext) -> BTreeMap<(String, String), Value> {
    ctx.terminals
        .metadata_snapshots()
        .into_iter()
        .map(|snapshot| {
            let key = (snapshot.thread_id.clone(), snapshot.terminal_id.clone());
            let summary = json!({
                "threadId": snapshot.thread_id,
                "terminalId": snapshot.terminal_id,
                "cwd": snapshot.cwd,
                "worktreePath": snapshot.worktree_path,
                "status": snapshot.status,
                "pid": snapshot.pid,
                "exitCode": snapshot.exit_code,
                "exitSignal": snapshot.exit_signal,
                "hasRunningSubprocess": has_running_subprocess(snapshot.pid),
                "label": snapshot.label,
                "updatedAt": snapshot.updated_at,
            });
            (key, summary)
        })
        .collect()
}

fn subscribe_terminal_metadata(
    ctx: Arc<ServerContext>,
) -> impl Stream<Item = Result<Value, RpcFailure>> + Send {
    futures_util::stream::once(async move {
        let reader = Arc::clone(&ctx);
        let first = blocking(move || terminal_summaries(&reader))
            .await
            .unwrap_or_default();
        (first, ctx)
    })
    .flat_map(|(first, ctx)| {
        let snapshot = json!({
            "type": "snapshot",
            "terminals": first.values().cloned().collect::<Vec<_>>(),
        });
        let diffs = futures_util::stream::unfold((first, ctx), |(last, ctx)| async move {
            loop {
                tokio::time::sleep(TERMINAL_METADATA_POLL).await;
                let reader = Arc::clone(&ctx);
                let Ok(next) = blocking(move || terminal_summaries(&reader)).await else {
                    continue;
                };
                let mut events = Vec::new();
                for (key, summary) in &next {
                    if last.get(key) != Some(summary) {
                        events.push(json!({ "type": "upsert", "terminal": summary }));
                    }
                }
                for (thread_id, terminal_id) in last.keys().filter(|key| !next.contains_key(*key)) {
                    events.push(json!({
                        "type": "remove",
                        "threadId": thread_id,
                        "terminalId": terminal_id,
                    }));
                }
                if !events.is_empty() {
                    return Some((futures_util::stream::iter(events), (next, ctx)));
                }
            }
        })
        .flatten();
        live(vec![snapshot], diffs)
    })
}

// ── subscribeVcsBranch / subscribeVcsStatus ──────────────────────────

/// `VcsStatusInput` / `VcsStatusSubscriptionInput`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct VcsCwdInput {
    cwd: String,
    #[serde(default)]
    #[allow(dead_code)]
    // reason: passive observers share the same poll; there is no remote refresh loop to retain.
    include_remote: Option<bool>,
}

fn vcs_cwd(input: &VcsCwdInput) -> Result<PathBuf, RpcFailure> {
    let trimmed = t3_contracts::js::js_trim(&input.cwd);
    if trimmed.is_empty() {
        return Err(defect("Invalid payload: cwd must not be blank"));
    }
    Ok(PathBuf::from(trimmed))
}

fn vcs_failure(error: &t3_git::vcs::VcsOpError) -> RpcFailure {
    RpcFailure::Fail(error.to_wire())
}

fn branch_status(cwd: &Path) -> Result<Value, RpcFailure> {
    let status = t3_git::vcs::Vcs::new()
        .branch_status(cwd)
        .map_err(|error| vcs_failure(&error))?;
    serde_json::to_value(status).map_err(defect)
}

/// Splits a merged `VcsStatus` into its local and remote halves.
fn status_halves(cwd: &Path) -> Result<(Value, Value), RpcFailure> {
    let status = t3_git::vcs::Vcs::new()
        .status(cwd, false)
        .map_err(|error| vcs_failure(&error))?;
    let Value::Object(mut merged) = serde_json::to_value(status).map_err(defect)? else {
        return Err(defect("the status is not an object"));
    };
    merged.remove("refsDigest");
    let is_repo = merged
        .get("isRepo")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut remote = Map::new();
    for key in ["hasUpstream", "aheadCount", "behindCount", "pr"] {
        if let Some(value) = merged.remove(key) {
            remote.insert(key.to_owned(), value);
        }
    }
    let remote = if is_repo {
        Value::Object(remote)
    } else {
        Value::Null
    };
    Ok((Value::Object(merged), remote))
}

fn subscribe_vcs_branch(
    input: VcsCwdInput,
) -> impl Stream<Item = Result<Value, RpcFailure>> + Send {
    futures_util::stream::once(async move {
        let cwd = vcs_cwd(&input)?;
        let reader = cwd.clone();
        let first = blocking(move || branch_status(&reader)).await??;
        Ok::<_, RpcFailure>((first, cwd))
    })
    .flat_map(|result| match result {
        Err(failure) => futures_util::stream::once(async move { Err(failure) }).boxed(),
        Ok((first, cwd)) => {
            let rest = poll_changes(VCS_POLL, first.clone(), move || {
                let cwd = cwd.clone();
                async move {
                    blocking(move || branch_status(&cwd))
                        .await
                        .ok()
                        .and_then(Result::ok)
                }
            });
            live(vec![first], rest).boxed()
        }
    })
}

fn subscribe_vcs_status(
    input: VcsCwdInput,
) -> impl Stream<Item = Result<Value, RpcFailure>> + Send {
    futures_util::stream::once(async move {
        let cwd = vcs_cwd(&input)?;
        let reader = cwd.clone();
        let first = blocking(move || status_halves(&reader)).await??;
        Ok::<_, RpcFailure>((first, cwd))
    })
    .flat_map(|result| match result {
        Err(failure) => futures_util::stream::once(async move { Err(failure) }).boxed(),
        Ok(((local, remote), cwd)) => {
            let snapshot = json!({ "_tag": "snapshot", "local": local, "remote": remote });
            let updates = futures_util::stream::unfold(
                (local, remote, cwd),
                |(local, remote, cwd)| async move {
                    loop {
                        tokio::time::sleep(VCS_POLL).await;
                        let reader = cwd.clone();
                        let Ok(Ok((next_local, next_remote))) =
                            blocking(move || status_halves(&reader)).await
                        else {
                            continue;
                        };
                        let mut events = Vec::new();
                        if next_local != local {
                            events.push(json!({ "_tag": "localUpdated", "local": next_local }));
                        }
                        if next_remote != remote {
                            events.push(json!({ "_tag": "remoteUpdated", "remote": next_remote }));
                        }
                        if !events.is_empty() {
                            return Some((
                                futures_util::stream::iter(events),
                                (next_local, next_remote, cwd),
                            ));
                        }
                    }
                },
            )
            .flatten();
            live(vec![snapshot], updates).boxed()
        }
    })
}

// ── subscribeWorktreeSetup ───────────────────────────────────────────

/// `WorktreeSetupSubscribeInput`.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeSetupSubscribeInput {
    thread_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_sockets_parse_from_proc_net_tcp() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
            0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1\n\
            1: 0100007F:1F91 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1000        0 4243 1\n\
            2: 0A000001:0050 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4244 1\n";
        assert_eq!(parse_proc_net_tcp(table), vec![(8080, 4242)]);
    }

    #[test]
    fn preview_colors_follow_the_contract_pattern() {
        for good in [
            "#fff",
            "#11223344",
            "red",
            "rgb(1, 2, 3)",
            "oklch(0.5 0.1 20 / 50%)",
        ] {
            assert!(is_preview_color(good), "case {good}");
        }
        for bad in ["", "#ff", "url(x)", "rgb(1;2)", "expression(alert(1))"] {
            assert!(!is_preview_color(bad), "case {bad}");
        }
        assert!(is_css_variable("--bg-1"));
        assert!(!is_css_variable("--Bg"));
        assert!(!is_css_variable("bg"));
    }

    #[test]
    fn clamp_text_counts_utf16_units() {
        assert_eq!(clamp_text("abc", 3), "abc");
        assert_eq!(clamp_text("abcdef", 4), "abc…");
        assert_eq!(clamp_text("a😀b", 3), "a…");
    }

    #[test]
    fn worktree_setup_cancel_marks_running_stages_skipped() {
        let hub = Wave4eHub::new();
        assert!(!hub.cancel_worktree_setup("thread-1"));
        hub.publish_worktree_setup(
            "thread-1",
            json!({
                "threadId": "thread-1", "phase": "running", "sequence": 3,
                "stages": [{ "id": "fetch", "status": "done" }, { "id": "checkout", "status": "running" }],
            }),
            Arc::new(Notify::new()),
        );
        assert!(hub.cancel_worktree_setup("thread-1"));
        let snapshot = hub.worktree_setup("thread-1");
        assert_eq!(snapshot["phase"], "cancelled");
        assert_eq!(snapshot["sequence"], 4);
        assert_eq!(snapshot["stages"][0]["status"], "done");
        assert_eq!(snapshot["stages"][1]["status"], "skipped");
        assert!(!hub.cancel_worktree_setup("thread-1"));
    }

    #[test]
    fn telemetry_commands_never_carry_arguments() {
        let sample = |name: &str, provider_label| ProcSample {
            pid: 1,
            ppid: 0,
            name: name.to_owned(),
            provider_label,
            status: "S".to_owned(),
            cpu_ticks: 0,
            start_ticks: 0,
            resident_bytes: 0,
            peak_resident_bytes: 0,
            virtual_bytes: 0,
            io: None,
        };
        assert!(is_script_runtime("node") && is_script_runtime("Bun.exe"));
        assert!(!is_script_runtime("nodemon"));
        assert_eq!(
            provider_group("node\0/opt/claude-code/cli.js\0--api-key=sk-secret"),
            Some("claude")
        );
        assert_eq!(provider_group("node\0server.js\0--token=x"), None);
        assert_eq!(redacted_command(&sample("node", Some("claude"))), "claude");
        assert_eq!(redacted_command(&sample("node", None)), "node");
        assert_eq!(redacted_command(&sample("python3", None)), "python3");
    }

    #[tokio::test]
    async fn bounded_runs_time_out_cap_output_and_kill() {
        let mut slow = tokio::process::Command::new("sh");
        slow.args(["-c", "sleep 30"]);
        let started = std::time::Instant::now();
        let error = run_bounded(slow, Duration::from_millis(200), 1024)
            .await
            .expect_err("timed out");
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));

        let mut loud = tokio::process::Command::new("sh");
        loud.args(["-c", "head -c 1000000 /dev/zero; echo done >&2"]);
        let output = run_bounded(loud, Duration::from_secs(30), 10)
            .await
            .expect("ran");
        assert!(
            output.status.success(),
            "case the drained child still exits"
        );
        assert_eq!(output.stdout.len(), 10);
        assert_eq!(output.stderr, b"done\n");
    }

    #[test]
    fn bounded_runs_work_outside_a_runtime() {
        let mut echo = tokio::process::Command::new("sh");
        echo.args(["-c", "printf ok"]);
        let output = run_bounded_blocking(echo, Duration::from_secs(30), 64).expect("ran");
        assert_eq!(output.stdout, b"ok");
    }
}
