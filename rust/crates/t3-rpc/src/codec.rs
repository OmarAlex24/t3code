//! `RpcSerialization.layerJson` envelope codec: every WebSocket frame is one JSON message or a
//! JSON array of messages, exactly what effect's RPC protocol puts on the wire.

use serde::{Deserialize, Serialize};

/// Failures of the RPC wire codec: bad JSON, unknown or malformed envelopes, wrong direction.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CodecError {
    /// The frame is not valid JSON.
    #[error("invalid JSON frame: {0}")]
    InvalidJson(String),
    /// The frame parsed but is not a known RPC message, or one of its fields is malformed.
    #[error("unknown or malformed message: {0}")]
    Malformed(String),
    /// A message travelled in the wrong direction (client-only or server-only).
    #[error("message is not valid from {0}")]
    WrongDirection(String),
}

/// A request id: a JSON string or a JSON number, preserved exactly as written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    /// A JSON number id.
    Number(serde_json::Number),
    /// A JSON string id.
    String(String),
}

impl From<&str> for RequestId {
    fn from(value: &str) -> Self {
        Self::String(value.to_string())
    }
}

impl From<String> for RequestId {
    fn from(value: String) -> Self {
        Self::String(value)
    }
}

impl From<i64> for RequestId {
    fn from(value: i64) -> Self {
        Self::Number(serde_json::Number::from(value))
    }
}

impl From<u64> for RequestId {
    fn from(value: u64) -> Self {
        Self::Number(serde_json::Number::from(value))
    }
}

/// The transport-encoded exit of an RPC request: a success value or a failure cause list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag")]
pub enum ExitEncoded {
    /// The request completed with a value (`null` for void).
    Success {
        /// The encoded success value.
        value: serde_json::Value,
    },
    /// The request failed with one or more causes.
    Failure {
        /// The encoded causes, in order.
        cause: Vec<CauseEncoded>,
    },
}

/// One encoded failure cause of an RPC exit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag")]
pub enum CauseEncoded {
    /// The handler returned a typed error.
    Fail {
        /// The encoded error.
        error: serde_json::Value,
    },
    /// The handler died with a defect.
    Die {
        /// The encoded defect.
        defect: serde_json::Value,
    },
    /// The request was interrupted; the fiber id may be absent or `null`.
    Interrupt {
        /// The interrupted fiber id, when known.
        #[serde(
            default,
            rename = "fiberId",
            with = "t3_contracts::forward_compat::optional_nullable",
            skip_serializing_if = "Option::is_none"
        )]
        fiber_id: Option<Option<i64>>,
    },
}

/// One transport-encoded RPC protocol message, tagged by `_tag`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "_tag")]
pub enum Message {
    /// A request, sent in both directions.
    Request {
        /// The request id.
        id: RequestId,
        /// The RPC tag naming the endpoint.
        tag: String,
        /// The encoded payload (`null` for void payloads).
        payload: serde_json::Value,
        /// The header pairs, in wire order.
        headers: Vec<(String, String)>,
        /// Set when the request gets no reply.
        #[serde(
            default,
            rename = "isNotification",
            skip_serializing_if = "Option::is_none"
        )]
        is_notification: Option<bool>,
        /// Set for client calls the server answers once and never streams.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        discard: Option<bool>,
        /// The trace id carrying this request.
        #[serde(default, rename = "traceId", skip_serializing_if = "Option::is_none")]
        trace_id: Option<String>,
        /// The span id inside the trace.
        #[serde(default, rename = "spanId", skip_serializing_if = "Option::is_none")]
        span_id: Option<String>,
        /// Whether the trace is sampled.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sampled: Option<bool>,
    },
    /// An acknowledgement of a streamed request's first chunk.
    Ack {
        /// The acknowledged request id.
        #[serde(rename = "requestId")]
        request_id: RequestId,
    },
    /// A request to interrupt an in-flight request.
    Interrupt {
        /// The interrupted request id.
        #[serde(rename = "requestId")]
        request_id: RequestId,
    },
    /// A client-to-server keepalive.
    Ping,
    /// The client has finished sending input for this connection or batch.
    Eof,
    /// A batch of streamed response values.
    Chunk {
        /// The streamed request id.
        #[serde(rename = "requestId")]
        request_id: RequestId,
        /// The chunk values, in order.
        values: Vec<serde_json::Value>,
    },
    /// The terminal response of a request.
    Exit {
        /// The responded request id.
        #[serde(rename = "requestId")]
        request_id: RequestId,
        /// The encoded exit.
        exit: ExitEncoded,
    },
    /// An unhandled defect that terminates the conversation.
    Defect {
        /// The encoded defect.
        defect: serde_json::Value,
    },
    /// A server-to-client keepalive answer.
    Pong,
}

impl Message {
    /// True for messages the client sends: Request, Ack, Interrupt, Ping, Eof.
    #[must_use]
    pub fn is_from_client(&self) -> bool {
        matches!(
            self,
            Message::Request { .. }
                | Message::Ack { .. }
                | Message::Interrupt { .. }
                | Message::Ping
                | Message::Eof
        )
    }

    /// True for messages the server sends: Chunk, Exit, Defect, Pong.
    #[must_use]
    pub fn is_from_server(&self) -> bool {
        matches!(
            self,
            Message::Chunk { .. } | Message::Exit { .. } | Message::Defect { .. } | Message::Pong
        )
    }

    /// Builds the server's keepalive answer.
    #[must_use]
    pub fn pong() -> Self {
        Self::Pong
    }

    /// Builds a successful terminal response.
    #[must_use]
    pub fn exit_success(id: RequestId, value: serde_json::Value) -> Self {
        Self::Exit {
            request_id: id,
            exit: ExitEncoded::Success { value },
        }
    }

    /// Builds a failure terminal response with one `Fail` cause.
    #[must_use]
    pub fn exit_fail(id: RequestId, error: serde_json::Value) -> Self {
        Self::Exit {
            request_id: id,
            exit: ExitEncoded::Failure {
                cause: vec![CauseEncoded::Fail { error }],
            },
        }
    }

    /// Builds a failure terminal response with one `Die` cause.
    #[must_use]
    pub fn exit_die(id: RequestId, defect: serde_json::Value) -> Self {
        Self::Exit {
            request_id: id,
            exit: ExitEncoded::Failure {
                cause: vec![CauseEncoded::Die { defect }],
            },
        }
    }

    /// Builds an interrupt terminal response; `None` omits the fiber id key.
    #[must_use]
    pub fn exit_interrupt(id: RequestId, fiber_id: Option<i64>) -> Self {
        Self::Exit {
            request_id: id,
            exit: ExitEncoded::Failure {
                cause: vec![CauseEncoded::Interrupt {
                    fiber_id: fiber_id.map(Some),
                }],
            },
        }
    }

    /// Builds a streamed chunk response.
    #[must_use]
    pub fn chunk(id: RequestId, values: Vec<serde_json::Value>) -> Self {
        Self::Chunk {
            request_id: id,
            values,
        }
    }

    /// Builds a conversation-terminating defect message.
    #[must_use]
    pub fn defect(defect: serde_json::Value) -> Self {
        Self::Defect { defect }
    }
}

fn decode_one(value: &serde_json::Value) -> Result<Message, CodecError> {
    serde_json::from_value(value.clone()).map_err(|error| CodecError::Malformed(error.to_string()))
}

/// Decodes one frame: a single JSON message object or a JSON array of message objects.
///
/// # Errors
/// Returns [`CodecError::InvalidJson`] for bad JSON and [`CodecError::Malformed`] for unknown
/// or malformed message envelopes.
pub fn decode_frame(frame: &str) -> Result<Vec<Message>, CodecError> {
    let value: serde_json::Value =
        serde_json::from_str(frame).map_err(|error| CodecError::InvalidJson(error.to_string()))?;
    match value {
        serde_json::Value::Array(items) => {
            items.iter().map(decode_one).collect::<Result<Vec<_>, _>>()
        }
        other => Ok(vec![decode_one(&other)?]),
    }
}

fn check_direction(
    messages: &[Message],
    direction: &str,
    ok: fn(&Message) -> bool,
) -> Result<(), CodecError> {
    for message in messages {
        if !ok(message) {
            return Err(CodecError::WrongDirection(direction.to_string()));
        }
    }
    Ok(())
}

/// Decodes a frame every message of which the client may send.
///
/// # Errors
/// As [`decode_frame`], plus [`CodecError::WrongDirection`] for a server-only message.
pub fn decode_from_client(frame: &str) -> Result<Vec<Message>, CodecError> {
    let messages = decode_frame(frame)?;
    check_direction(&messages, "client", Message::is_from_client)?;
    Ok(messages)
}

/// Decodes a frame every message of which the server may send.
///
/// # Errors
/// As [`decode_frame`], plus [`CodecError::WrongDirection`] for a client-only message.
pub fn decode_from_server(frame: &str) -> Result<Vec<Message>, CodecError> {
    let messages = decode_frame(frame)?;
    check_direction(&messages, "server", Message::is_from_server)?;
    Ok(messages)
}

/// Serializes one message the way `RpcSerialization.layerJson` writes it: compact JSON with
/// `_tag` first and TS field order.
///
/// # Errors
/// Returns [`CodecError::Malformed`] if the message cannot serialize (unreachable for decoded
/// messages).
pub fn encode_message(message: &Message) -> Result<String, CodecError> {
    serde_json::to_string(message).map_err(|error| CodecError::Malformed(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_id_preserves_kind() {
        let string_id: RequestId = serde_json::from_str("\"18446744073709551615\"").unwrap();
        assert_eq!(string_id, RequestId::from("18446744073709551615"));
        let number_id: RequestId = serde_json::from_str("2").unwrap();
        assert_eq!(serde_json::to_string(&number_id).unwrap(), "2");
    }

    #[test]
    fn round_trips_fixture_shapes() {
        let frame = "{\"_tag\":\"Request\",\"id\":\"1\",\"tag\":\"echo\",\"payload\":{\"a\":1},\"headers\":[[\"x-a\",\"b\"]]}";
        let messages = decode_from_client(frame).unwrap();
        assert_eq!(encode_message(&messages[0]).unwrap(), frame);
        assert!(messages[0].is_from_client());
        assert!(!messages[0].is_from_server());
    }

    #[test]
    fn wrong_direction_fails() {
        assert!(decode_from_client("{\"_tag\":\"Pong\"}").is_err());
        assert!(decode_from_server("{\"_tag\":\"Ping\"}").is_err());
        assert!(decode_frame("{\"_tag\":\"Hello\"}").is_err());
        assert!(decode_frame("not json").is_err());
    }

    #[test]
    fn batch_decodes_in_order() {
        let frame = "[{\"_tag\":\"Request\",\"id\":\"3\",\"tag\":\"echo\",\"payload\":{},\"headers\":[]},{\"_tag\":\"Ping\"}]";
        let messages = decode_from_client(frame).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(
            encode_message(&messages[0]).unwrap(),
            "{\"_tag\":\"Request\",\"id\":\"3\",\"tag\":\"echo\",\"payload\":{},\"headers\":[]}"
        );
    }

    #[test]
    fn constructors_emit_wire_bytes() {
        assert_eq!(
            encode_message(&Message::pong()).unwrap(),
            "{\"_tag\":\"Pong\"}"
        );
        assert_eq!(
            encode_message(&Message::exit_success(
                RequestId::from("8"),
                serde_json::Value::Null
            ))
            .unwrap(),
            "{\"_tag\":\"Exit\",\"requestId\":\"8\",\"exit\":{\"_tag\":\"Success\",\"value\":null}}"
        );
        assert_eq!(
            encode_message(&Message::exit_interrupt(RequestId::from("9"), Some(33))).unwrap(),
            "{\"_tag\":\"Exit\",\"requestId\":\"9\",\"exit\":{\"_tag\":\"Failure\",\"cause\":[{\"_tag\":\"Interrupt\",\"fiberId\":33}]}}"
        );
        assert_eq!(
            encode_message(&Message::exit_interrupt(RequestId::from("9"), None)).unwrap(),
            "{\"_tag\":\"Exit\",\"requestId\":\"9\",\"exit\":{\"_tag\":\"Failure\",\"cause\":[{\"_tag\":\"Interrupt\"}]}}"
        );
        assert_eq!(
            encode_message(&Message::chunk(
                RequestId::from(2i64),
                vec![serde_json::json!(1)]
            ))
            .unwrap(),
            "{\"_tag\":\"Chunk\",\"requestId\":2,\"values\":[1]}"
        );
    }
}
