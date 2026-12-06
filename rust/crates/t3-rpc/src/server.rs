//! Effect RPC v4.2 server: the method router and the per-connection session loop (lane F1-09A).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::Stream;
use serde_json::Value;

use crate::auth::AuthSession;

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

    /// The handler registered for `method`.
    pub fn get(&self, method: &str) -> Option<&RpcHandler> {
        self.handlers.get(method)
    }

    /// The registered method tags, sorted.
    pub fn methods(&self) -> Vec<&str> {
        let mut methods: Vec<&str> = self.handlers.keys().map(String::as_str).collect();
        methods.sort_unstable();
        methods
    }
}
