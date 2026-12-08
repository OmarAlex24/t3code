//! Effect RPC v4.2 server: the method router and the per-connection session loop (lane F1-09A).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::{FutureExt, Stream, StreamExt};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, watch};

use crate::auth::{AuthSession, AuthorizationError, authorization_error, required_scopes_for_call};
use crate::codec::{Message, RequestId, decode_from_client, encode_message};

/// How a handler ends a request other than with a success value.
#[derive(Debug, Clone, PartialEq)]
pub enum RpcFailure {
    /// An expected, typed error: encoded as an `Exit` failure with a `Fail` cause.
    Fail(Value),
    /// An unexpected defect: encoded as an `Exit` failure with a `Die` cause.
    Die(Value),
}

/// What a handler sees of one request.
#[derive(Debug, Clone)]
pub struct RpcRequestContext {
    /// The session that opened the connection.
    pub session: Arc<AuthSession>,
    /// The request payload as sent on the wire.
    pub payload: Value,
    /// The request header pairs, in wire order.
    pub headers: Vec<(String, String)>,
}

/// The future a unary handler returns.
pub type UnaryFuture = Pin<Box<dyn Future<Output = Result<Value, RpcFailure>> + Send>>;
/// The stream a streaming handler returns; an `Err` item ends the stream with that failure.
pub type ValueStream = Pin<Box<dyn Stream<Item = Result<Value, RpcFailure>> + Send>>;

type UnaryFn = dyn Fn(RpcRequestContext) -> UnaryFuture + Send + Sync;
type StreamFn = dyn Fn(RpcRequestContext) -> ValueStream + Send + Sync;
type ValidateFn = dyn Fn(&Value) -> Result<(), String> + Send + Sync;

/// One registered method.
#[derive(Clone)]
pub enum RpcHandler {
    /// Answers with one `Exit`.
    Unary(Arc<UnaryFn>),
    /// Answers with `Chunk`s, each acknowledged by the client, then one `Exit`.
    Stream(Arc<StreamFn>),
}

/// The methods a connection serves, keyed by RPC tag.
#[derive(Clone, Default)]
pub struct RpcRouter {
    handlers: HashMap<String, RpcHandler>,
    validators: HashMap<String, Arc<ValidateFn>>,
    ordered: HashSet<String>,
}

/// Decodes a payload as `Req`; the error text names the method like the Effect schema issue.
fn decode_payload<Req: DeserializeOwned>(method: &str, payload: &Value) -> Result<Req, String> {
    Req::deserialize(payload).map_err(|error| format!("Invalid payload for RPC {method}: {error}"))
}

fn encode_value<T: Serialize>(method: &str, value: T) -> Result<Value, RpcFailure> {
    serde_json::to_value(value).map_err(|error| {
        RpcFailure::Die(Value::String(format!(
            "Failed to encode response for RPC \"{method}\": {error}"
        )))
    })
}

impl RpcRouter {
    /// An empty router.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a unary method.
    #[must_use]
    pub fn unary<F, Fut>(mut self, method: &str, handler: F) -> Self
    where
        F: Fn(RpcRequestContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Value, RpcFailure>> + Send + 'static,
    {
        let handler: Arc<UnaryFn> = Arc::new(move |context| Box::pin(handler(context)));
        self.handlers
            .insert(method.to_owned(), RpcHandler::Unary(handler));
        self
    }

    /// Registers a streaming method.
    #[must_use]
    pub fn stream<F, S>(mut self, method: &str, handler: F) -> Self
    where
        F: Fn(RpcRequestContext) -> S + Send + Sync + 'static,
        S: Stream<Item = Result<Value, RpcFailure>> + Send + 'static,
    {
        let handler: Arc<StreamFn> = Arc::new(move |context| Box::pin(handler(context)));
        self.handlers
            .insert(method.to_owned(), RpcHandler::Stream(handler));
        self
    }

    /// Registers a unary method whose payload must decode as `Req`. Like the Effect `RpcServer`,
    /// a payload that does not decode is answered with a `Die` exit before the handler (or a
    /// `discard` acknowledgement) runs.
    #[must_use]
    pub fn typed_unary<Req, Res, Err, F, Fut>(mut self, method: &str, handler: F) -> Self
    where
        Req: DeserializeOwned + Send + 'static,
        Res: Serialize + Send + 'static,
        Err: Into<RpcFailure> + Send + 'static,
        F: Fn(RpcRequestContext, Req) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Res, Err>> + Send + 'static,
    {
        self.validators
            .insert(method.to_owned(), validator::<Req>(method));
        let handler = Arc::new(handler);
        let tag = method.to_owned();
        self.unary(method, move |context| {
            let handler = Arc::clone(&handler);
            let tag = tag.clone();
            async move {
                let request = decode_payload::<Req>(&tag, &context.payload)
                    .map_err(|reason| RpcFailure::Die(Value::String(reason)))?;
                let response = handler(context, request).await.map_err(Into::into)?;
                encode_value(&tag, response)
            }
        })
    }

    /// Registers a streaming method whose payload must decode as `Req`, rejected like
    /// [`RpcRouter::typed_unary`].
    #[must_use]
    pub fn typed_stream<Req, Item, Err, F, S>(mut self, method: &str, handler: F) -> Self
    where
        Req: DeserializeOwned + Send + 'static,
        Item: Serialize + Send + 'static,
        Err: Into<RpcFailure> + Send + 'static,
        F: Fn(RpcRequestContext, Req) -> S + Send + Sync + 'static,
        S: Stream<Item = Result<Item, Err>> + Send + 'static,
    {
        self.validators
            .insert(method.to_owned(), validator::<Req>(method));
        let tag = method.to_owned();
        self.stream(method, move |context| -> ValueStream {
            match decode_payload::<Req>(&tag, &context.payload) {
                Err(reason) => Box::pin(futures_util::stream::once(async move {
                    Err(RpcFailure::Die(Value::String(reason)))
                })),
                Ok(request) => {
                    let tag = tag.clone();
                    Box::pin(handler(context, request).map(move |item| match item {
                        Ok(value) => encode_value(&tag, value),
                        Err(error) => Err(error.into()),
                    }))
                }
            }
        })
    }

    /// Checks `payload` against the schema a typed method registered; untyped methods pass.
    ///
    /// # Errors
    /// The decode failure text, which the transport sends as a `Die` exit.
    pub fn validate(&self, method: &str, payload: &Value) -> Result<(), String> {
        self.validators
            .get(method)
            .map_or(Ok(()), |validate| validate(payload))
    }

    /// The handler registered for `method`.
    pub fn get(&self, method: &str) -> Option<&RpcHandler> {
        self.handlers.get(method)
    }

    /// Runs `method`'s requests on one connection one after another, in the order they arrived.
    /// Handlers otherwise run concurrently, so two writes sent back to back could land swapped.
    #[must_use]
    pub fn ordered(mut self, method: &str) -> Self {
        self.ordered.insert(method.to_owned());
        self
    }

    /// The registered method tags, sorted.
    pub fn methods(&self) -> Vec<&str> {
        let mut methods: Vec<&str> = self.handlers.keys().map(String::as_str).collect();
        methods.sort_unstable();
        methods
    }
}

fn validator<Req: DeserializeOwned>(method: &str) -> Arc<ValidateFn> {
    let tag = method.to_owned();
    Arc::new(move |payload| decode_payload::<Req>(&tag, payload).map(drop))
}
/// How many requests one WebSocket connection may run at the same time.
pub const MAX_IN_FLIGHT_PER_CONNECTION: usize = 128;

/// The in-flight map key: a numeric and a string id never collide, and every notification gets a
/// fresh key so two concurrent ones with the same id both run.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RequestKey {
    /// A JSON number request id, kept as written.
    Number(String),
    /// A JSON string request id.
    String(String),
    /// A notification, which is keyed by arrival order instead of by its id.
    Notification(u64),
}

fn request_key(id: &RequestId) -> RequestKey {
    match id {
        RequestId::Number(number) => RequestKey::Number(number.to_string()),
        RequestId::String(text) => RequestKey::String(text.clone()),
    }
}

/// Claims the one terminal response of a request; true for the first caller only.
fn claim_terminal(responded: &AtomicBool) -> bool {
    !responded.swap(true, Ordering::SeqCst)
}

/// One in-flight request: its task handle, its Ack latch, and the guard bookkeeping.
struct InFlight {
    handle: tokio::task::JoinHandle<()>,
    ack_tx: Option<watch::Sender<bool>>,
    token: u64,
    responded: Arc<AtomicBool>,
}

/// The state one WebSocket connection shares with its request tasks.
struct ConnectionState {
    outgoing: mpsc::Sender<String>,
    in_flight: Arc<Mutex<HashMap<RequestKey, InFlight>>>,
    done_tx: mpsc::UnboundedSender<()>,
    router: Arc<RpcRouter>,
    session: Arc<AuthSession>,
    next_notification: Arc<AtomicU64>,
    next_token: Arc<AtomicU64>,
    /// Released when the latest ordered request finishes; the next one waits on it.
    ordered_tail: Mutex<Option<oneshot::Receiver<()>>>,
}

async fn send_message(outgoing: &mpsc::Sender<String>, message: &Message) -> Result<(), ()> {
    let text = encode_message(message).map_err(|_| ())?;
    outgoing.send(text).await.map_err(|_closed| ())
}

fn die_message(id: RequestId, reason: impl Into<String>) -> Message {
    Message::exit_die(id, Value::String(reason.into()))
}

/// The previous ordered request's release, and this request's own.
type OrderedTurn = (Option<oneshot::Receiver<()>>, oneshot::Sender<()>);

/// Waits for the previous ordered request to end; the returned sender is held while this one runs.
async fn wait_turn(turn: Option<OrderedTurn>) -> Option<oneshot::Sender<()>> {
    let (previous, release) = turn?;
    if let Some(previous) = previous {
        let _ = previous.await;
    }
    Some(release)
}

/// Removes one task's own in-flight entry when it ends, so an aborted stale task can never drop a
/// newer request that reused its id.
struct TaskGuard {
    in_flight: Arc<Mutex<HashMap<RequestKey, InFlight>>>,
    key: RequestKey,
    token: u64,
    done_tx: mpsc::UnboundedSender<()>,
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        {
            let mut in_flight = self
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if in_flight
                .get(&self.key)
                .is_some_and(|entry| entry.token == self.token)
            {
                in_flight.remove(&self.key);
            }
        }
        let _ = self.done_tx.send(());
    }
}

/// Everything one request task needs, moved into the spawned task.
struct HandlerRun {
    handler: RpcHandler,
    context: RpcRequestContext,
    id: RequestId,
    tag: String,
    silent: bool,
    ack_tx: watch::Sender<bool>,
    ack_rx: watch::Receiver<bool>,
    outgoing: mpsc::Sender<String>,
    responded: Arc<AtomicBool>,
}

// A cancelled `serve_session` future must not leave request tasks running.
impl Drop for ConnectionState {
    fn drop(&mut self) {
        self.abort_all();
    }
}

impl ConnectionState {
    fn abort_all(&self) {
        let mut in_flight = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for entry in in_flight.values() {
            entry.handle.abort();
        }
        in_flight.clear();
    }

    fn acknowledge(&self, request_id: &RequestId) {
        let key = request_key(request_id);
        let ack_tx = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .and_then(|entry| entry.ack_tx.clone());
        // One latch: duplicate and early Acks collapse into a single permit.
        if let Some(ack_tx) = ack_tx {
            ack_tx.send_replace(true);
        }
    }

    async fn interrupt(&self, request_id: RequestId) -> Result<(), ()> {
        let key = request_key(&request_id);
        let Some(entry) = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key)
        else {
            // The Effect server ignores an Interrupt for a request it never started.
            return Ok(());
        };
        if entry.responded.swap(true, Ordering::SeqCst) {
            // The task is already writing its own terminal Exit; let it finish.
            return Ok(());
        }
        entry.handle.abort();
        send_message(&self.outgoing, &Message::exit_interrupt(request_id, None)).await
    }

    /// Answers a call that never reaches its handler, unless `silent` says a notification.
    ///
    /// Returns `true` when the call was rejected, so `handle_request` can stop.
    async fn pre_call_failure(
        &self,
        id: RequestId,
        tag: &str,
        payload: &Value,
        silent: bool,
    ) -> Result<bool, ()> {
        match required_scopes_for_call(tag, payload) {
            Ok(scopes) => {
                let missing = scopes
                    .iter()
                    .find(|scope| !self.session.scopes.contains(scope));
                if let Some(scope) = missing {
                    if !silent {
                        send_message(
                            &self.outgoing,
                            &Message::exit_fail(id.clone(), authorization_error(*scope)),
                        )
                        .await?;
                    }
                    return Ok(true);
                }
            }
            Err(error) => {
                let reason = match error {
                    AuthorizationError::Unsupported(_) => {
                        format!("RPC method {tag} is not served by this server yet.")
                    }
                    AuthorizationError::InvalidPayload(reason) => reason,
                    AuthorizationError::UnknownMethod(_) => format!("Unknown request tag: {tag}"),
                };
                if !silent {
                    send_message(&self.outgoing, &die_message(id.clone(), reason)).await?;
                }
                return Ok(true);
            }
        }
        if self.router.get(tag).is_none() {
            if !silent {
                send_message(
                    &self.outgoing,
                    &die_message(
                        id.clone(),
                        format!("RPC method {tag} is not served by this server yet."),
                    ),
                )
                .await?;
            }
            return Ok(true);
        }
        if let Err(reason) = self.router.validate(tag, payload) {
            if !silent {
                send_message(&self.outgoing, &die_message(id.clone(), reason)).await?;
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// This request's place in the connection's chain when `tag` is ordered: the previous ordered
    /// request to wait for, and the sender whose drop releases the next one, interrupted or not.
    fn ordered_turn(&self, tag: &str) -> Option<OrderedTurn> {
        self.router.ordered.contains(tag).then(|| {
            let (release, next) = oneshot::channel::<()>();
            let previous = self
                .ordered_tail
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .replace(next);
            (previous, release)
        })
    }

    async fn handle_request(
        &self,
        id: RequestId,
        tag: &str,
        payload: &Value,
        headers: Vec<(String, String)>,
        is_notification: bool,
        discard: bool,
    ) -> Result<(), ()> {
        let key = if is_notification {
            RequestKey::Notification(self.next_notification.fetch_add(1, Ordering::SeqCst))
        } else {
            request_key(&id)
        };
        // Admission is decided under one short lock, then the lock is released before any await.
        let capped = {
            let in_flight_map = self
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !is_notification && in_flight_map.contains_key(&key) {
                return Ok(());
            }
            !is_notification && in_flight_map.len() >= MAX_IN_FLIGHT_PER_CONNECTION
        };
        if capped {
            send_message(
                &self.outgoing,
                &die_message(id, "Too many concurrent requests on this connection"),
            )
            .await?;
            return Ok(());
        }
        // A discarded call still answers its pre-handler failures; only a notification stays quiet.
        if self
            .pre_call_failure(id.clone(), tag, payload, is_notification)
            .await?
        {
            return Ok(());
        }
        let Some(handler) = self.router.get(tag).cloned() else {
            // `pre_call_failure` already answered this; keep the exhaustiveness honest.
            return Ok(());
        };
        let responded = Arc::new(AtomicBool::new(false));
        if discard && !is_notification && claim_terminal(&responded) {
            send_message(
                &self.outgoing,
                &Message::exit_success(id.clone(), Value::Null),
            )
            .await?;
        }
        let context = RpcRequestContext {
            session: Arc::clone(&self.session),
            payload: payload.clone(),
            headers,
        };
        let (ack_tx, ack_rx) = watch::channel(false);
        let is_stream = matches!(handler, RpcHandler::Stream(_));
        let run = HandlerRun {
            handler,
            context,
            id: id.clone(),
            tag: tag.to_owned(),
            silent: is_notification || discard,
            ack_tx: ack_tx.clone(),
            ack_rx,
            outgoing: self.outgoing.clone(),
            responded: Arc::clone(&responded),
        };
        let in_flight = Arc::clone(&self.in_flight);
        let done_tx = self.done_tx.clone();
        let next_token = Arc::clone(&self.next_token);
        let key_for_task = key.clone();
        let ordered_turn = self.ordered_turn(tag);
        // Hold the map while spawning: a task that finishes at once must find its own entry
        // to remove, or the stale entry would block `Eof` and the request id forever.
        let mut in_flight_map = self
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let token = next_token.fetch_add(1, Ordering::SeqCst) + 1;
        let handle = tokio::spawn(async move {
            let _guard = TaskGuard {
                in_flight: in_flight.clone(),
                key: key_for_task,
                token,
                done_tx,
            };
            let _release = wait_turn(ordered_turn).await;
            run.run().await;
        });
        in_flight_map.insert(
            key,
            InFlight {
                handle,
                ack_tx: is_stream.then_some(ack_tx),
                token,
                responded,
            },
        );
        Ok(())
    }
}

impl HandlerRun {
    /// Runs the handler and sends its responses, turning a handler panic into a `Die` exit.
    async fn run(self) {
        let Self {
            handler,
            context,
            id,
            tag,
            silent,
            ack_tx,
            mut ack_rx,
            outgoing,
            responded,
        } = self;
        let panic_id = id.clone();
        let run_outgoing = outgoing.clone();
        let run_responded = Arc::clone(&responded);
        let panicked = std::panic::AssertUnwindSafe(async move {
            match handler {
                RpcHandler::Unary(handler) => {
                    let message = match handler(context).await {
                        Ok(value) => Message::exit_success(id, value),
                        Err(RpcFailure::Fail(error)) => Message::exit_fail(id, error),
                        Err(RpcFailure::Die(defect)) => Message::exit_die(id, defect),
                    };
                    if !silent && claim_terminal(&responded) {
                        let _ = send_message(&outgoing, &message).await;
                    }
                }
                RpcHandler::Stream(handler) => {
                    let mut stream = handler(context);
                    let mut ended = false;
                    while !ended {
                        match stream.next().await {
                            None => {
                                ended = true;
                                if !silent && claim_terminal(&responded) {
                                    let _ = send_message(
                                        &outgoing,
                                        &Message::exit_success(id.clone(), Value::Null),
                                    )
                                    .await;
                                }
                            }
                            Some(Ok(value)) => {
                                if silent {
                                    continue;
                                }
                                // Reset the latch first, so a stale Ack cannot release two chunks.
                                ack_tx.send_replace(false);
                                if send_message(&outgoing, &Message::chunk(id.clone(), vec![value]))
                                    .await
                                    .is_err()
                                    || ack_rx.wait_for(|acked| *acked).await.is_err()
                                {
                                    ended = true;
                                }
                            }
                            Some(Err(RpcFailure::Fail(error))) => {
                                ended = true;
                                if !silent && claim_terminal(&responded) {
                                    let _ = send_message(
                                        &outgoing,
                                        &Message::exit_fail(id.clone(), error),
                                    )
                                    .await;
                                }
                            }
                            Some(Err(RpcFailure::Die(defect))) => {
                                ended = true;
                                if !silent && claim_terminal(&responded) {
                                    let _ = send_message(
                                        &outgoing,
                                        &Message::exit_die(id.clone(), defect),
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                }
            }
        })
        .catch_unwind()
        .await
        .is_err();
        if panicked && !silent && claim_terminal(&run_responded) {
            let _ = send_message(
                &run_outgoing,
                &die_message(panic_id, format!("RPC handler for {tag} panicked")),
            )
            .await;
        }
    }
}

/// Runs one Effect RPC v4.2 connection: decodes each incoming text frame, authorizes and
/// dispatches requests through `router`, and answers through `outgoing`. The function returns
/// when the input ends, the output closes, or an `Eof` leaves nothing in flight; every spawned
/// task is aborted before returning.
///
/// # Panics
/// Never; a poisoned in-flight map is recovered from.
pub async fn serve_session<I>(
    router: Arc<RpcRouter>,
    session: Arc<AuthSession>,
    incoming: I,
    outgoing: mpsc::Sender<String>,
) where
    I: Stream<Item = String> + Unpin + Send,
{
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<()>();
    let state = ConnectionState {
        outgoing: outgoing.clone(),
        in_flight: Arc::new(Mutex::new(HashMap::new())),
        done_tx,
        router,
        session,
        next_notification: Arc::new(AtomicU64::new(0)),
        ordered_tail: Mutex::new(None),
        next_token: Arc::new(AtomicU64::new(0)),
    };
    let mut incoming = incoming;
    let mut ended = false;
    loop {
        if ended
            && state
                .in_flight
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        {
            return;
        }
        tokio::select! {
            frame = incoming.next() => {
                let Some(frame) = frame else {
                    state.abort_all();
                    return;
                };
                let messages = match decode_from_client(&frame) {
                    Ok(messages) => messages,
                    Err(error) => {
                        if send_message(&state.outgoing, &Message::defect(Value::String(error.to_string()))).await.is_err() {
                            state.abort_all();
                            return;
                        }
                        continue;
                    }
                };
                for message in messages {
                    match message {
                        Message::Ping => {
                            if send_message(&state.outgoing, &Message::pong()).await.is_err() {
                                state.abort_all();
                                return;
                            }
                        }
                        Message::Request {
                            id,
                            tag,
                            payload,
                            headers,
                            is_notification,
                            discard,
                            ..
                        } => {
                            if ended {
                                continue;
                            }
                            if state
                                .handle_request(
                                    id,
                                    &tag,
                                    &payload,
                                    headers,
                                    is_notification.is_some(),
                                    discard.is_some(),
                                )
                                .await
                                .is_err()
                            {
                                state.abort_all();
                                return;
                            }
                        }
                        Message::Ack { request_id } => state.acknowledge(&request_id),
                        Message::Interrupt { request_id } => {
                            if state.interrupt(request_id).await.is_err() {
                                state.abort_all();
                                return;
                            }
                        }
                        Message::Eof => ended = true,
                        _ => {}
                    }
                }
            }
            _ = done_rx.recv() => {}
        }
    }
}
