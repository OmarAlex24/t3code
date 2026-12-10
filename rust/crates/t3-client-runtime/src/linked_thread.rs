//! Reading a thread that lives on a linked environment, through the environment that holds the
//! link: the stream, history pages and single items it serves, the read failures in the user's
//! words, and how a client decides to open such a thread.

use serde::Deserialize;
use serde_json::{Value, json};
use t3_contracts::DateTimeUtc;

use crate::client::T3Client;
use crate::error::ClientError;
use crate::rpc::RpcStream;

/// A thread on a linked environment, read through the environment that holds the link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedThreadTarget {
    /// The environment this client is connected to, which reads the thread over its link.
    pub via_environment_id: String,
    /// The linked environment the thread lives in.
    pub environment_id: String,
    /// The thread.
    pub thread_id: String,
    /// What to call the linked environment and the thread until the first page names them.
    pub label: String,
    /// The thread's title, when the client knows one.
    pub title: Option<String>,
}

/// How a client opens a thread on `environmentId` that a thread or link in `viaEnvironmentId`
/// points at (`LinkedThreadOpen`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedThreadOpen {
    /// This client reads it over its own connection, which can do more than read.
    Direct,
    /// The environment holding the link reads it.
    Linked,
    /// Neither answers; the client says the environment is offline.
    Unavailable,
}

/// `resolveLinkedThreadOpen`: a connection of the client's own always wins, since it can do more
/// than read. Without one, the environment holding the link reads it. A saved environment that
/// neither answers nor is linked still opens directly, where the client says it is offline.
#[must_use]
pub fn resolve_linked_thread_open(
    environment_id: &str,
    via_environment_id: &str,
    own_connected: Option<bool>,
    linked: bool,
) -> LinkedThreadOpen {
    if environment_id == via_environment_id {
        return LinkedThreadOpen::Direct;
    }
    if own_connected == Some(true) {
        return LinkedThreadOpen::Direct;
    }
    if linked {
        return LinkedThreadOpen::Linked;
    }
    if own_connected.is_none() {
        return LinkedThreadOpen::Unavailable;
    }
    LinkedThreadOpen::Direct
}

/// Why a linked read failed (`PeerLinkThreadReadError.reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedThreadReadErrorKind {
    /// Linked environments are off on the linking environment.
    Disabled,
    /// The link no longer exists.
    UnknownLink,
    /// The link's pairing expired.
    Expired,
    /// The linked environment refused the read.
    Rejected,
    /// The linked environment did not answer; reading again can succeed.
    Unreachable,
    /// The thread is gone from the linked environment.
    ThreadNotFound,
    /// The linked environment is too old to read linked threads.
    Incompatible,
}

impl LinkedThreadReadErrorKind {
    /// Parses the `reason` of a `PeerLinkThreadReadError` value.
    #[must_use]
    pub fn parse(value: &Value) -> Option<Self> {
        Some(match value.get("reason").and_then(Value::as_str)? {
            "disabled" => Self::Disabled,
            "unknown_link" => Self::UnknownLink,
            "expired" => Self::Expired,
            "rejected" => Self::Rejected,
            "unreachable" => Self::Unreachable,
            "thread_not_found" => Self::ThreadNotFound,
            "incompatible" => Self::Incompatible,
            _ => return None,
        })
    }
}

/// A failed linked read in the user's words (`LinkedThreadFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedThreadFailure {
    /// The headline.
    pub title: String,
    /// What to do, or what the server said.
    pub detail: String,
    /// Whether reading again can succeed without the user changing something first.
    pub retryable: bool,
}

/// The error value of a failed linked read, when the server answered with a
/// `PeerLinkThreadReadError`.
fn read_error_value(error: &ClientError) -> Option<&Value> {
    let ClientError::Failed { error, .. } = error else {
        return None;
    };
    if error.get("_tag").and_then(Value::as_str) == Some("PeerLinkThreadReadError") {
        Some(error)
    } else {
        None
    }
}

/// `linkedThreadFailure`: a failed read in the user's words. `via` and `label` name the two
/// environments as the client knows them; the server's own label wins once it has answered with
/// one. An error that is not a `PeerLinkThreadReadError` (an environment from before this read
/// answers with an unknown method) reads as retryable.
#[must_use]
pub fn linked_thread_failure(error: &ClientError, via: &str, label: &str) -> LinkedThreadFailure {
    let Some(value) = read_error_value(error) else {
        let server_message = match error {
            ClientError::Failed { error, .. } => error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            other => other.to_string(),
        };
        return LinkedThreadFailure {
            title: format!("Could not read this thread through {via}"),
            detail: if server_message.is_empty() {
                format!("{via} may need an update before it can read linked threads.")
            } else {
                server_message.clone()
            },
            retryable: true,
        };
    };
    let reason = LinkedThreadReadErrorKind::parse(value);
    // Only an unreachable environment can answer the same read again unchanged.
    let retryable = reason == Some(LinkedThreadReadErrorKind::Unreachable);
    let named = value.get("label").and_then(Value::as_str).unwrap_or(label);
    let server_message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (title, detail) = match reason {
        Some(LinkedThreadReadErrorKind::Disabled) => (
            format!("Linked environments is off on {via}"),
            format!(
                "Turn it on in {via}'s Settings → Labs to read threads on the machines it links to."
            ),
        ),
        Some(LinkedThreadReadErrorKind::UnknownLink) => (
            format!("{via} is no longer linked to {named}"),
            format!(
                "Link it again in {via}'s Settings → Connections to read its threads from here."
            ),
        ),
        Some(LinkedThreadReadErrorKind::Expired) => (
            format!("The link from {via} to {named} expired"),
            format!("Link it again in {via}'s Settings → Connections with a new pairing code."),
        ),
        Some(LinkedThreadReadErrorKind::Rejected) => (
            format!("{named} refused the read"),
            server_message.to_owned(),
        ),
        Some(LinkedThreadReadErrorKind::ThreadNotFound) => (
            format!("This thread is no longer on {named}"),
            "It may have been deleted there.".to_owned(),
        ),
        Some(LinkedThreadReadErrorKind::Incompatible) => (
            format!("{named} needs an update"),
            server_message.to_owned(),
        ),
        _ => (
            format!("{named} is not answering {via}"),
            server_message.to_owned(),
        ),
    };
    LinkedThreadFailure {
        title,
        detail,
        retryable,
    }
}

/// A linked thread's snapshot, as its stream reduced it.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkedThreadSnapshot {
    /// The projection the snapshot carries (`OrchestrationV2ThreadProjection` as JSON).
    pub projection: Value,
    /// The snapshot's sequence.
    pub sequence: u64,
    /// Where earlier history continues, when the stream names one.
    pub history_cursor: Option<String>,
}

/// What a linked-thread view holds: the last snapshot, the last failure in the user's words, and
/// the progress of loading earlier turns.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinkedThreadState {
    /// The last snapshot the stream showed.
    pub snapshot: Option<LinkedThreadSnapshot>,
    /// The last failed read; the next snapshot clears it.
    pub failure: Option<LinkedThreadFailure>,
    /// Whether a history page is loading.
    pub history_loading: bool,
    /// Whether the last history page failed.
    pub history_failed: bool,
}

impl LinkedThreadState {
    /// Applies one `peerLinks.subscribeThread` stream item: a snapshot replaces what the view
    /// shows and clears the failure; live events are the view's reducer's job and leave the state
    /// untouched here.
    pub fn apply_stream_item(&mut self, item: &Value) {
        if item.get("kind").and_then(Value::as_str) != Some("snapshot") {
            return;
        }
        self.snapshot = Some(LinkedThreadSnapshot {
            projection: item.get("projection").cloned().unwrap_or(Value::Null),
            sequence: item
                .get("snapshotSequence")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            history_cursor: item
                .get("historyCursor")
                .and_then(Value::as_str)
                .map(str::to_owned),
        });
        self.failure = None;
    }

    /// Records a failed read; the next snapshot clears it.
    pub fn record_failure(&mut self, failure: LinkedThreadFailure) {
        self.failure = Some(failure);
    }
}

/// An open `peerLinks.subscribeThread` stream: the linked thread's items as JSON
/// (`OrchestrationV2ThreadStreamItem`).
pub struct LinkedThreadSubscription(RpcStream);

impl LinkedThreadSubscription {
    /// The next stream item, or `None` once the server ended the stream.
    pub async fn next(&mut self) -> Option<Result<Value, ClientError>> {
        self.0.next().await
    }
}

/// The payload the peer-link thread reads share.
fn thread_payload(target: &LinkedThreadTarget) -> Value {
    json!({ "environmentId": target.environment_id, "threadId": target.thread_id })
}

/// `peerLinks.subscribeThread`: follows the linked environment's thread as its own thread
/// subscription streams it.
pub fn subscribe_linked_thread(
    client: &T3Client,
    target: &LinkedThreadTarget,
) -> Result<LinkedThreadSubscription, ClientError> {
    let stream = client
        .connection()
        .stream("peerLinks.subscribeThread", thread_payload(target))?;
    Ok(LinkedThreadSubscription(stream))
}

/// `peerLinks.threadHistoryPage`: one page of the linked thread's earlier turns.
pub async fn fetch_linked_thread_history_page(
    client: &T3Client,
    target: &LinkedThreadTarget,
    cursor: &str,
) -> Result<Value, ClientError> {
    let payload = json!({
        "environmentId": target.environment_id,
        "threadId": target.thread_id,
        "cursor": cursor,
    });
    client
        .connection()
        .call("peerLinks.threadHistoryPage", payload)
        .await
}

/// `peerLinks.threadItem`: one turn item of the linked thread, at `revision` when the client
/// holds one.
pub async fn fetch_linked_thread_item(
    client: &T3Client,
    target: &LinkedThreadTarget,
    item_id: &str,
    revision: Option<&str>,
) -> Result<Value, ClientError> {
    let mut payload = json!({
        "environmentId": target.environment_id,
        "threadId": target.thread_id,
        "itemId": item_id,
    });
    if let Some(revision) = revision {
        payload["revision"] = json!(revision);
    }
    client
        .connection()
        .call("peerLinks.threadItem", payload)
        .await
}

/// The answer to `peerLinks.pairClient` (`PeerLinkClientPairingResult`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClientPairing {
    /// `credential` when the environment minted a pairing, `unsupported` when it could not.
    #[serde(rename = "type")]
    pub pairing_type: String,
    /// What the linked environment is called.
    pub label: String,
    /// The addresses to try, in the linking environment's order of preference.
    pub urls: Vec<String>,
    /// The one-time credential, for a `credential` pairing.
    pub credential: Option<String>,
    /// When the credential expires, in Unix milliseconds.
    #[serde(default, rename = "expiresAt", deserialize_with = "instant")]
    pub expires_at_ms: Option<i64>,
    /// Why the environment could not mint one, for an `unsupported` pairing.
    pub reason: Option<String>,
}

/// `peerLinks.pairClient`: asks the environment this client is connected to for a one-time
/// pairing with `environment_id`, so this client can pair with it directly instead of by hand.
pub async fn request_linked_client_pairing(
    client: &T3Client,
    environment_id: &str,
) -> Result<ClientPairing, ClientError> {
    let value = client
        .connection()
        .call(
            "peerLinks.pairClient",
            json!({ "environmentId": environment_id }),
        )
        .await?;
    serde_json::from_value(value).map_err(|error| ClientError::decode("client pairing", error))
}

/// An ISO instant as Unix milliseconds; one this client cannot read is `None`, not a failure.
fn instant<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(raw
        .as_ref()
        .and_then(Value::as_str)
        .and_then(|raw| DateTimeUtc::parse(raw).ok())
        .map(DateTimeUtc::epoch_millis))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn target() -> LinkedThreadTarget {
        LinkedThreadTarget {
            via_environment_id: "boat".to_owned(),
            environment_id: "studio".to_owned(),
            thread_id: "thread-1".to_owned(),
            label: "Studio".to_owned(),
            title: Some("Wave 13".to_owned()),
        }
    }

    fn peer_error(reason: &str, label: Option<&str>, message: Option<&str>) -> ClientError {
        let mut error = json!({ "_tag": "PeerLinkThreadReadError", "reason": reason });
        if let Some(label) = label {
            error["label"] = json!(label);
        }
        if let Some(message) = message {
            error["message"] = json!(message);
        }
        ClientError::Failed {
            method: "peerLinks.threadHistoryPage".to_owned(),
            error,
        }
    }

    #[test]
    fn the_open_resolves_to_the_client_s_own_connection_first() {
        use LinkedThreadOpen::{Direct, Linked, Unavailable};
        assert_eq!(
            resolve_linked_thread_open("studio", "studio", None, false),
            Direct,
            "the client's own environment always wins"
        );
        assert_eq!(
            resolve_linked_thread_open("studio", "boat", Some(true), false),
            Direct
        );
        assert_eq!(
            resolve_linked_thread_open("studio", "boat", None, true),
            Linked
        );
        assert_eq!(
            resolve_linked_thread_open("studio", "boat", None, false),
            Unavailable,
            "a saved environment that neither answers nor is linked is unavailable"
        );
        assert_eq!(
            resolve_linked_thread_open("studio", "boat", Some(false), false),
            Direct,
            "a saved but offline environment opens directly, where the client says it is offline"
        );
    }

    #[test]
    fn failures_say_what_to_do_in_the_user_s_words() {
        let failure = linked_thread_failure(&peer_error("disabled", None, None), "Boat", "Studio");
        assert_eq!(failure.title, "Linked environments is off on Boat");
        assert!(failure.detail.contains("Settings → Labs"));
        assert!(!failure.retryable);

        let failure =
            linked_thread_failure(&peer_error("unknown_link", None, None), "Boat", "Studio");
        assert_eq!(failure.title, "Boat is no longer linked to Studio");
        assert!(failure.detail.contains("Settings → Connections"));

        let failure = linked_thread_failure(&peer_error("expired", None, None), "Boat", "Studio");
        assert_eq!(failure.title, "The link from Boat to Studio expired");

        let failure = linked_thread_failure(
            &peer_error("rejected", None, Some("no thanks")),
            "Boat",
            "Studio",
        );
        assert_eq!(failure.title, "Studio refused the read");
        assert_eq!(failure.detail, "no thanks");

        let failure = linked_thread_failure(
            &peer_error("thread_not_found", None, None),
            "Boat",
            "Studio",
        );
        assert_eq!(failure.title, "This thread is no longer on Studio");
        assert_eq!(failure.detail, "It may have been deleted there.");

        let failure = linked_thread_failure(
            &peer_error("incompatible", None, Some("too old")),
            "Boat",
            "Studio",
        );
        assert_eq!(failure.title, "Studio needs an update");
        assert_eq!(failure.detail, "too old");
    }

    #[test]
    fn only_an_unreachable_environment_reads_as_retryable() {
        let failure =
            linked_thread_failure(&peer_error("unreachable", None, None), "Boat", "Studio");
        assert_eq!(failure.title, "Studio is not answering Boat");
        assert!(failure.retryable);

        let failure = linked_thread_failure(&peer_error("expired", None, None), "Boat", "Studio");
        assert!(
            !failure.retryable,
            "an expired link needs a new pairing first"
        );

        // The server's own label wins once it has answered with one.
        let failure = linked_thread_failure(
            &peer_error("thread_not_found", Some("The Workshop"), None),
            "Boat",
            "Studio",
        );
        assert_eq!(failure.title, "This thread is no longer on The Workshop");
    }

    #[test]
    fn an_error_that_is_not_a_peer_read_failure_reads_as_retryable() {
        let unknown_method = ClientError::Failed {
            method: "peerLinks.threadHistoryPage".to_owned(),
            error: json!({ "_tag": "UnknownRequestTag" }),
        };
        let failure = linked_thread_failure(&unknown_method, "Boat", "Studio");
        assert_eq!(failure.title, "Could not read this thread through Boat");
        assert!(failure.detail.contains("may need an update"));
        assert!(failure.retryable);
    }

    #[test]
    fn a_snapshot_replaces_the_view_and_clears_the_failure() {
        let mut state = LinkedThreadState::default();
        state.record_failure(LinkedThreadFailure {
            title: "gone".to_owned(),
            detail: String::new(),
            retryable: false,
        });
        state.apply_stream_item(&json!({
            "kind": "snapshot",
            "snapshotSequence": 7,
            "projection": { "thread": { "id": "thread-1" } },
            "historyCursor": "cursor-2",
        }));
        let snapshot = state.snapshot.as_ref().expect("a snapshot");
        assert_eq!(snapshot.sequence, 7);
        assert_eq!(snapshot.history_cursor.as_deref(), Some("cursor-2"));
        assert!(state.failure.is_none(), "the snapshot clears the failure");

        state.apply_stream_item(&json!({ "kind": "event", "sequence": 8 }));
        assert_eq!(
            state.snapshot.as_ref().expect("a snapshot").sequence,
            7,
            "events leave the state"
        );
    }

    #[test]
    fn pairings_decode_their_two_shapes() {
        let credential: ClientPairing = serde_json::from_value(json!({
            "type": "credential",
            "label": "Studio",
            "urls": ["https://studio.example", "http://10.0.0.2:4731"],
            "credential": "once",
            "expiresAt": "2026-12-08T10:05:00.000Z",
        }))
        .expect("decodes");
        assert_eq!(credential.pairing_type, "credential");
        assert_eq!(credential.credential.as_deref(), Some("once"));
        assert_eq!(credential.urls.len(), 2);
        assert!(credential.expires_at_ms.is_some());

        let unsupported: ClientPairing = serde_json::from_value(json!({
            "type": "unsupported",
            "label": "Studio",
            "urls": [],
            "reason": "link_access",
        }))
        .expect("decodes");
        assert_eq!(unsupported.pairing_type, "unsupported");
        assert_eq!(unsupported.reason.as_deref(), Some("link_access"));
    }

    #[test]
    fn the_read_error_kinds_parse_their_reasons() {
        assert_eq!(
            LinkedThreadReadErrorKind::parse(&json!({ "reason": "thread_not_found" })),
            Some(LinkedThreadReadErrorKind::ThreadNotFound)
        );
        assert_eq!(
            LinkedThreadReadErrorKind::parse(&json!({ "reason": "newOne" })),
            None
        );
        assert_eq!(LinkedThreadReadErrorKind::parse(&json!({})), None);
    }

    #[test]
    fn the_peer_link_payloads_carry_their_target() {
        let payload = thread_payload(&target());
        assert_eq!(
            payload,
            json!({ "environmentId": "studio", "threadId": "thread-1" })
        );
    }
}
