//! The one error type of the client runtime.

use serde_json::Value;

/// Everything a client call can fail with: transport, auth, protocol, decode and RPC failures.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ClientError {
    /// The server URL is not an `http://` or `https://` origin this client can reach.
    #[error("invalid server url: {0}")]
    InvalidUrl(String),
    /// An HTTP exchange failed before an answer arrived.
    #[error("http request failed: {0}")]
    Http(String),
    /// The server refused the credential exchange.
    #[error("authentication refused with status {status}: {body}")]
    Auth {
        /// The HTTP status.
        status: u16,
        /// The answer body.
        body: String,
    },
    /// The WebSocket could not be opened or broke.
    #[error("websocket failed: {0}")]
    WebSocket(String),
    /// A frame could not be encoded or decoded.
    #[error("rpc codec failed: {0}")]
    Codec(String),
    /// The connection closed while the call was pending.
    #[error("the connection closed")]
    Closed,
    /// The handler answered with a typed failure.
    #[error("{method} failed: {error}")]
    Failed {
        /// The RPC method.
        method: String,
        /// The encoded error.
        error: Value,
    },
    /// The handler died with a defect.
    #[error("{method} died: {defect}")]
    Defect {
        /// The RPC method.
        method: String,
        /// The encoded defect.
        defect: Value,
    },
    /// The call was interrupted.
    #[error("{method} was interrupted")]
    Interrupted {
        /// The RPC method.
        method: String,
    },
    /// A success value did not have the shape the contract promises.
    #[error("could not decode {what}: {message}")]
    Decode {
        /// What was being decoded.
        what: String,
        /// The decoder's message.
        message: String,
    },
    /// A wait ran out of time.
    #[error("timed out waiting for {0}")]
    Timeout(String),
    /// The local server process could not be started or stopped.
    #[error("local server: {0}")]
    Process(String),
    /// A local server exited because another server already owns its state directory.
    #[error("another T3 server already owns {0}")]
    StateDirOwned(String),
    /// The paired server refused the saved bearer and no credential is left to exchange; only
    /// the user can pair again, so retrying is pointless.
    #[error(
        "Saved pairing session expired or was revoked. Pair again or switch to your local server."
    )]
    SessionRevoked,
}

impl ClientError {
    /// A decode failure of `what`.
    pub(crate) fn decode(what: &str, error: impl std::fmt::Display) -> Self {
        Self::Decode {
            what: what.to_owned(),
            message: error.to_string(),
        }
    }
}

impl From<t3_rpc::codec::CodecError> for ClientError {
    fn from(error: t3_rpc::codec::CodecError) -> Self {
        Self::Codec(error.to_string())
    }
}
