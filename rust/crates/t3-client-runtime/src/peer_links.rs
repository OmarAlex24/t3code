//! Linked environments (`peerLinks.list`, `peerLinks.unlink`): the links the connected server
//! holds to other T3 Code environments, decoded leniently so a link this client cannot read is
//! skipped instead of failing the list, and the health each one shows (`peerLinkHealth`).

use serde::Deserialize;
use serde_json::{Value, json};
use t3_contracts::DateTimeUtc;

use crate::client::T3Client;
use crate::error::ClientError;
use crate::utility_rpc::Fetched;

/// A link nearer its end than this many days says when it ends (`EXPIRY_WARNING_DAYS`).
const EXPIRY_WARNING_DAYS: i64 = 5;
const DAY_MS: i64 = 86_400_000;

/// What a link's agents may do on the linked environment (`AuthMcpClientAccess`), least first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PeerAccess {
    /// Read projects and threads.
    ReadOnly,
    /// Ask before commands and file changes.
    ApprovalRequired,
    /// Auto-approve edits, ask before other actions.
    AutoAcceptEdits,
    /// Providers approve routine actions.
    Auto,
    /// Commands and edits without prompts.
    FullAccess,
}

impl PeerAccess {
    /// Every level, least first.
    pub const ALL: [Self; 5] = [
        Self::ReadOnly,
        Self::ApprovalRequired,
        Self::AutoAcceptEdits,
        Self::Auto,
        Self::FullAccess,
    ];

    /// Its words (`accessConfig[access].label`).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read only",
            Self::ApprovalRequired => "Supervised",
            Self::AutoAcceptEdits => "Auto-accept edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full access",
        }
    }

    /// What it allows (`accessConfig[access].description`).
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::ReadOnly => {
                "Read projects and threads. Cannot start, message or change anything."
            }
            Self::ApprovalRequired => "Ask before commands and file changes.",
            Self::AutoAcceptEdits => "Auto-approve edits, ask before other actions.",
            Self::Auto => "Supported providers approve routine actions; others still ask.",
            Self::FullAccess => "Allow commands and edits without prompts.",
        }
    }

    /// Its rank, 0 for read only to 4 for full access (`accessLevel`).
    #[must_use]
    pub fn level(self) -> usize {
        self as usize
    }
}

/// Whether a link could be used when it was listed (`PeerLinkStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PeerLinkStatus {
    /// The peer answered.
    Reachable,
    /// The peer did not answer.
    Unreachable,
    /// The link ran out.
    Expired,
}

/// One link from the connected environment to another (`PeerLinkSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerLink {
    /// The linked environment.
    pub environment_id: String,
    /// What the connected environment calls it.
    pub label: String,
    /// Where it was linked at, tried in order.
    pub urls: Vec<String>,
    /// What the link's agents may do there.
    pub access: PeerAccess,
    /// When it was linked, in Unix milliseconds.
    pub linked_at_ms: i64,
    /// When it stops working, in Unix milliseconds.
    pub expires_at_ms: i64,
    /// When a call over it last got through.
    pub last_reached_at_ms: Option<i64>,
    /// Why the last call over it failed, until one succeeds.
    pub last_error: Option<String>,
    /// How it was doing when listed.
    pub status: PeerLinkStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WirePeerLink {
    environment_id: String,
    label: String,
    #[serde(default)]
    urls: Vec<String>,
    access: PeerAccess,
    linked_at: String,
    expires_at: String,
    #[serde(default)]
    last_reached_at: Option<String>,
    #[serde(default)]
    last_error: Option<String>,
    status: PeerLinkStatus,
}

fn millis(raw: &str) -> Option<i64> {
    DateTimeUtc::parse(raw).ok().map(DateTimeUtc::epoch_millis)
}

impl WirePeerLink {
    fn read(self) -> Option<PeerLink> {
        Some(PeerLink {
            environment_id: self.environment_id,
            label: self.label,
            urls: self.urls,
            access: self.access,
            linked_at_ms: millis(&self.linked_at)?,
            expires_at_ms: millis(&self.expires_at)?,
            last_reached_at_ms: self.last_reached_at.as_deref().and_then(millis),
            last_error: self.last_error,
            status: self.status,
        })
    }
}

/// The connected environment's links (`peerLinks.list`'s `{ links }`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeerLinkList {
    /// Each link once, in the order the server listed them.
    pub links: Vec<PeerLink>,
}

/// Decodes `peerLinks.list`'s answer, skipping links this client cannot read.
pub fn decode_peer_links(value: &Value) -> Result<PeerLinkList, ClientError> {
    let links = value
        .get("links")
        .and_then(Value::as_array)
        .ok_or_else(|| ClientError::decode("peer links", "expected { links: [...] }"))?;
    Ok(PeerLinkList {
        links: links
            .iter()
            .filter_map(|link| WirePeerLink::deserialize(link).ok()?.read())
            .collect(),
    })
}

/// `peerLinks.list`: the links the connected environment holds. Listing probes each peer.
pub async fn list_peer_links(client: &T3Client) -> Fetched<PeerLinkList> {
    let answer = client.connection().call("peerLinks.list", json!({})).await;
    Fetched::from_result(answer.and_then(|value| decode_peer_links(&value)))
}

/// `peerLinks.unlink`: forgets the connected environment's link to `environment_id`.
pub async fn unlink_peer(client: &T3Client, environment_id: &str) -> Fetched<()> {
    let answer = client
        .connection()
        .call(
            "peerLinks.unlink",
            json!({ "environmentId": environment_id }),
        )
        .await;
    Fetched::from_result(answer.map(|_| ()))
}

/// How a link is doing now (`PeerLinkHealth`). Listing only checks that the peer answers, so a
/// link whose last call failed is `Failing` with its reason until a call gets through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerLinkHealth {
    /// It answers; `expires_in_days` once its end is near.
    Reachable {
        /// Days left, when five or fewer.
        expires_in_days: Option<i64>,
    },
    /// The peer did not answer.
    Unreachable {
        /// The last failure, when one was recorded.
        detail: Option<String>,
    },
    /// The peer answers but the last call over the link failed.
    Failing {
        /// Why.
        detail: String,
    },
    /// It ran out.
    Expired,
}

impl PeerLinkHealth {
    /// `peerLinkHealth`: `link` as of `now_ms`.
    #[must_use]
    pub fn of(link: &PeerLink, now_ms: i64) -> Self {
        if link.status == PeerLinkStatus::Expired || link.expires_at_ms <= now_ms {
            return Self::Expired;
        }
        if link.status == PeerLinkStatus::Unreachable {
            return Self::Unreachable {
                detail: link.last_error.clone(),
            };
        }
        if let Some(detail) = &link.last_error {
            return Self::Failing {
                detail: detail.clone(),
            };
        }
        let days = (link.expires_at_ms - now_ms + DAY_MS - 1) / DAY_MS;
        Self::Reachable {
            expires_in_days: (days <= EXPIRY_WARNING_DAYS).then_some(days),
        }
    }

    /// Anything but reachable with time left (`linkNeedsAttention`).
    #[must_use]
    pub fn needs_attention(&self) -> bool {
        !matches!(
            self,
            Self::Reachable {
                expires_in_days: None
            }
        )
    }

    /// Worst first: expired, failing, not answering, expiring soon, fine (`linkTroubleRank`).
    #[must_use]
    pub fn trouble_rank(&self) -> u8 {
        match self {
            Self::Expired => 0,
            Self::Failing { .. } => 1,
            Self::Unreachable { .. } => 2,
            Self::Reachable {
                expires_in_days: Some(_),
            } => 3,
            Self::Reachable {
                expires_in_days: None,
            } => 4,
        }
    }

    /// Its words on a card or a row (`healthLabel`).
    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Expired => "Expired".to_owned(),
            Self::Unreachable { .. } => "Not answering".to_owned(),
            Self::Failing { .. } => "Failing".to_owned(),
            Self::Reachable {
                expires_in_days: None,
            } => "Reachable".to_owned(),
            Self::Reachable {
                expires_in_days: Some(1),
            } => "Expires in 1 day".to_owned(),
            Self::Reachable {
                expires_in_days: Some(days),
            } => format!("Expires in {days} days"),
        }
    }

    /// Its full status, with what to do (`peerLinkStatusText`).
    #[must_use]
    pub fn status_text(&self) -> String {
        match self {
            Self::Expired => "Expired. Link it again with a new pairing code.".to_owned(),
            Self::Unreachable { detail } => detail
                .clone()
                .unwrap_or_else(|| "Not answering right now.".to_owned()),
            Self::Failing { detail } => detail.clone(),
            Self::Reachable {
                expires_in_days: Some(1),
            } => "Expires in 1 day. Link it again to renew.".to_owned(),
            Self::Reachable {
                expires_in_days: Some(days),
            } => format!("Expires in {days} days. Link it again to renew."),
            Self::Reachable {
                expires_in_days: None,
            } => "Reachable".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_649_600_000;

    fn wire(id: &str, status: &str, expires_at: &str, last_error: Option<&str>) -> Value {
        json!({
            "environmentId": id,
            "label": id,
            "urls": [format!("https://{id}.example")],
            "access": "full-access",
            "linkedAt": "2026-12-01T00:00:00.000Z",
            "expiresAt": expires_at,
            "lastReachedAt": null,
            "lastError": last_error,
            "status": status,
        })
    }

    #[test]
    fn the_list_decodes_and_skips_links_it_cannot_read() {
        let mut odd = wire("odd", "reachable", "2027-01-01T00:00:00.000Z", None);
        odd["access"] = json!("root");
        let list = decode_peer_links(&json!({ "links": [
            wire("boat", "reachable", "2027-01-01T00:00:00.000Z", None),
            odd,
            wire("insta", "unreachable", "2027-01-01T00:00:00.000Z", Some("timed out")),
        ]}))
        .expect("a list");
        let ids: Vec<_> = list
            .links
            .iter()
            .map(|link| link.environment_id.as_str())
            .collect();
        assert_eq!(ids, ["boat", "insta"]);
        assert_eq!(list.links[0].access, PeerAccess::FullAccess);
        assert_eq!(list.links[1].last_error.as_deref(), Some("timed out"));
        assert!(decode_peer_links(&json!([])).is_err());
        assert_eq!(
            decode_peer_links(&json!({ "links": [] })).expect("empty"),
            PeerLinkList::default()
        );
    }

    #[test]
    fn health_follows_status_error_and_expiry_as_the_web_reads_it() {
        let link = |status: &str, expires: &str, error: Option<&str>| {
            decode_peer_links(&json!({ "links": [wire("m", status, expires, error)] }))
                .expect("a list")
                .links
                .remove(0)
        };
        let far = "2027-06-01T00:00:00.000Z";
        let fine = PeerLinkHealth::of(&link("reachable", far, None), NOW);
        assert_eq!(
            fine,
            PeerLinkHealth::Reachable {
                expires_in_days: None
            }
        );
        assert!(!fine.needs_attention());
        let failing = PeerLinkHealth::of(&link("reachable", far, Some("revoked")), NOW);
        assert_eq!(failing.label(), "Failing");
        assert!(failing.needs_attention());
        let down = PeerLinkHealth::of(&link("unreachable", far, None), NOW);
        assert_eq!(down, PeerLinkHealth::Unreachable { detail: None });
        let soon = PeerLinkHealth::of(&link("reachable", "2026-12-12T00:00:00.000Z", None), NOW);
        assert_eq!(soon.label(), "Expires in 5 days");
        assert!(soon.needs_attention());
        let past = PeerLinkHealth::of(&link("reachable", "2026-12-01T00:00:00.000Z", None), NOW);
        assert_eq!(past, PeerLinkHealth::Expired);
        let mut ranks = [fine, failing, down, soon, past].map(|health| health.trouble_rank());
        ranks.sort_unstable();
        assert_eq!(ranks, [0, 1, 2, 3, 4]);
    }
}
