//! The read-only RPCs behind the Pull requests, Issues and Usage views and the Files surface (`pullRequests.list`,
//! `issues.list`, `server.getUsageSummary` and the providers' `usageLimits`), decoded leniently
//! so an older or partial server answers an empty view instead of an error, and the [`Feed`]
//! their answers land in for the window.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use t3_contracts::DateTimeUtc;

use crate::client::{ProjectEntries, T3Client};
use crate::error::ClientError;
use crate::peer_links::{self, PeerLinkList};
use crate::project_files::{self, FilePreview};
use crate::store::ClientStore;
use crate::usage_limits::{
    ExternalUsageLink, HttpQuotaSource, LimitPool, UsageLimitSourceSnapshot,
    collect_external_usage_links, collect_http_quota_sources, collect_limit_accounts,
    collect_limit_pools, decode_usage_limit_sources,
};
use crate::wire::ProviderSummary;

/// Rows per repository a listing asks for (`PullRequestListInput.limit`, `IssueListInput.limit`).
pub const LIST_LIMIT: u32 = 50;

/// What a read came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Fetched<T> {
    /// The server answered.
    Ready(T),
    /// The server predates the method: an empty view to explain, not an error to retry.
    Unsupported,
    /// The read failed; the words say why.
    Failed(String),
}

impl<T> Fetched<T> {
    /// Sorts a call's result into an answer, a server without the method, or a failure.
    pub fn from_result(result: Result<T, ClientError>) -> Self {
        match result {
            Ok(value) => Self::Ready(value),
            Err(error) if is_unsupported(&error) => Self::Unsupported,
            Err(error) => Self::Failed(failure_text(&error)),
        }
    }
}

fn error_words(error: &Value) -> String {
    match error {
        Value::String(words) => words.clone(),
        Value::Object(fields) => ["message", "detail", "_tag"]
            .iter()
            .find_map(|key| fields.get(*key).and_then(Value::as_str))
            .map_or_else(|| error.to_string(), str::to_owned),
        other => other.to_string(),
    }
}

/// Whether `error` is a server saying it has no such method (the Rust server's "not served by
/// this server yet", Effect RPC's "Unknown request tag").
#[must_use]
pub fn is_unsupported(error: &ClientError) -> bool {
    let ClientError::Defect { defect, .. } = error else {
        return false;
    };
    let words = error_words(defect);
    words.contains("not served by this server") || words.contains("Unknown request tag")
}

fn failure_text(error: &ClientError) -> String {
    match error {
        ClientError::Failed { error, .. } => error_words(error),
        ClientError::Defect { defect, .. } => error_words(defect),
        other => other.to_string(),
    }
}

/// What wakes the window once an answer lands.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

struct Slot<T> {
    asked: u64,
    pending: bool,
    answer: Option<Fetched<T>>,
    wake: Option<Wake>,
}

/// Where one view's reads land: the newest read asked for and its answer, shared by the window
/// and the runtime thread. An answer to an older read is dropped.
pub struct Feed<T>(Arc<Mutex<Slot<T>>>);

impl<T> Clone for Feed<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> Default for Feed<T> {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Slot {
            asked: 0,
            pending: false,
            answer: None,
            wake: None,
        })))
    }
}

impl<T> Feed<T> {
    fn slot(&self) -> MutexGuard<'_, Slot<T>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks for a new read, superseding any still out; `wake` runs once it is answered.
    pub fn ask(&self, wake: Option<Wake>) -> Ticket<T> {
        let mut slot = self.slot();
        slot.asked += 1;
        slot.pending = true;
        slot.answer = None;
        slot.wake = wake;
        Ticket {
            feed: self.clone(),
            generation: slot.asked,
        }
    }

    /// The newest read's answer, once.
    pub fn take(&self) -> Option<Fetched<T>> {
        self.slot().answer.take()
    }

    /// Whether the newest read is still unanswered.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.slot().pending
    }
}

/// One read on its way to the runtime thread, answered through [`Ticket::answer`].
pub struct Ticket<T> {
    feed: Feed<T>,
    generation: u64,
}

impl<T> Ticket<T> {
    /// Whether no newer read was asked for since.
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.feed.slot().asked == self.generation
    }

    /// Lands `fetched` unless a newer read was asked for, then wakes the window.
    pub fn answer(&self, fetched: Fetched<T>) {
        let wake = {
            let mut slot = self.feed.slot();
            if slot.asked != self.generation {
                return;
            }
            slot.pending = false;
            slot.answer = Some(fetched);
            slot.wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
    }
}

impl<T> Clone for Ticket<T> {
    fn clone(&self) -> Self {
        Self {
            feed: self.feed.clone(),
            generation: self.generation,
        }
    }
}

impl<T> std::fmt::Debug for Ticket<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("Ticket")
            .field(&self.generation)
            .finish()
    }
}

impl<T> PartialEq for Ticket<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.feed.0, &other.feed.0) && self.generation == other.generation
    }
}

/// A read one of the utility views asked the runtime thread for.
#[derive(Debug, Clone, PartialEq)]
pub enum UtilityRequest {
    /// `pullRequests.list` across every project.
    PullRequests {
        /// Which states to list.
        state: PullRequestStateFilter,
        /// Where the answer goes.
        ticket: Ticket<PullRequestList>,
    },
    /// `pullRequests.detail` and `pullRequests.activity` for one pull request.
    PullRequestDetail {
        /// The pull request.
        pull_request: PullRequestRef,
        /// Ask the host again (`pullRequests.invalidate`) instead of a recently shared read.
        refresh: bool,
        /// Where the answer goes.
        ticket: Ticket<PullRequestDetail>,
    },
    /// `pullRequests.comment` on one pull request.
    PullRequestComment {
        /// The pull request.
        pull_request: PullRequestRef,
        /// The comment's Markdown.
        body: String,
        /// Where the answer goes.
        ticket: Ticket<()>,
    },
    /// `issues.list` across every project.
    Issues {
        /// Which states to list.
        state: IssueStateFilter,
        /// Which issues come first.
        sort: IssueSort,
        /// Projects left out of the listing.
        hidden_projects: Vec<String>,
        /// Where the answer goes.
        ticket: Ticket<IssueList>,
    },
    /// `issues.detail` for one issue.
    IssueDetail {
        /// The issue.
        issue: IssueRef,
        /// Read the tracker instead of a recently shared read.
        refresh: bool,
        /// Where the answer goes.
        ticket: Ticket<IssueDetail>,
    },
    /// `issues.comment` on one issue.
    IssueComment {
        /// The issue.
        issue: IssueRef,
        /// The comment's Markdown.
        body: String,
        /// Where the answer goes.
        ticket: Ticket<()>,
    },
    /// `issues.setState`: moves one issue to one of its detail's `states`.
    IssueSetState {
        /// The issue.
        issue: IssueRef,
        /// The name of the state to move to.
        state: String,
        /// Where the answer goes.
        ticket: Ticket<()>,
    },
    /// The providers' limits (`server.getConfig`) and `server.getUsageSummary`.
    Usage {
        /// How many days, ending today, the summary covers.
        days: u16,
        /// The clock the days are counted from, in Unix milliseconds.
        now_ms: i64,
        /// Probe the limits again first (`server.refreshProviders` with `limitsOnly`).
        refresh: bool,
        /// Where the answer goes.
        ticket: Ticket<UsageReport>,
    },
    /// `peerLinks.list`: the connected environment's links to others.
    PeerLinks {
        /// Where the answer goes.
        ticket: Ticket<PeerLinkList>,
    },
    /// `peerLinks.unlink`: forgets the connected environment's link to one environment.
    PeerUnlink {
        /// The linked environment.
        environment_id: String,
        /// Where the answer goes.
        ticket: Ticket<()>,
    },
    /// `projects.listEntries`: one folder of a checkout, for the Files surface.
    ProjectEntries {
        /// The checkout.
        cwd: String,
        /// The folder, `""` for the root.
        directory_path: String,
        /// Where the answer goes.
        ticket: Ticket<ProjectEntries>,
    },
    /// `projects.searchEntries`: the Files surface's filter.
    SearchProjectFiles {
        /// The checkout.
        cwd: String,
        /// What the filter holds.
        query: String,
        /// Where the answer goes.
        ticket: Ticket<ProjectEntries>,
    },
    /// `projects.readFile`: the file the Files surface shows.
    ReadProjectFile {
        /// The checkout.
        cwd: String,
        /// The file, relative to it.
        relative_path: String,
        /// Where the answer goes.
        ticket: Ticket<FilePreview>,
    },
}

impl UtilityRequest {
    /// Runs the read against `client` and answers its ticket, unless a newer read replaced it.
    // One arm per read, so every request's wire stays in one place.
    #[allow(clippy::too_many_lines)]
    pub async fn run(self, client: &T3Client) {
        match self {
            Self::PullRequests { state, ticket } => {
                if ticket.is_current() {
                    ticket.answer(list_pull_requests(client, state).await);
                }
            }
            Self::PullRequestDetail {
                pull_request,
                refresh,
                ticket,
            } => {
                if ticket.is_current() {
                    ticket.answer(load_pull_request_detail(client, &pull_request, refresh).await);
                }
            }
            Self::PullRequestComment {
                pull_request,
                body,
                ticket,
            } => {
                if ticket.is_current() {
                    ticket.answer(comment_on_pull_request(client, &pull_request, &body).await);
                }
            }
            Self::Issues {
                state,
                sort,
                hidden_projects,
                ticket,
            } => {
                if ticket.is_current() {
                    let payload = issues_payload(state, sort, &hidden_projects);
                    ticket.answer(list_issues(client, payload).await);
                }
            }
            Self::IssueDetail {
                issue,
                refresh,
                ticket,
            } => {
                if ticket.is_current() {
                    ticket.answer(load_issue_detail(client, &issue, refresh).await);
                }
            }
            Self::IssueComment {
                issue,
                body,
                ticket,
            } => {
                if ticket.is_current() {
                    ticket.answer(comment_on_issue(client, &issue, &body).await);
                }
            }
            Self::IssueSetState {
                issue,
                state,
                ticket,
            } => {
                if ticket.is_current() {
                    ticket.answer(set_issue_state(client, &issue, &state).await);
                }
            }
            Self::Usage {
                days,
                now_ms,
                refresh,
                ticket,
            } => {
                if ticket.is_current() {
                    ticket.answer(load_usage(client, days, now_ms, refresh).await);
                }
            }
            Self::PeerLinks { ticket } => {
                if ticket.is_current() {
                    ticket.answer(peer_links::list_peer_links(client).await);
                }
            }
            Self::PeerUnlink {
                environment_id,
                ticket,
            } => {
                if ticket.is_current() {
                    ticket.answer(peer_links::unlink_peer(client, &environment_id).await);
                }
            }
            Self::ProjectEntries {
                cwd,
                directory_path,
                ticket,
            } => {
                if ticket.is_current() {
                    ticket.answer(project_files::list_entries(client, &cwd, &directory_path).await);
                }
            }
            Self::SearchProjectFiles { cwd, query, ticket } => {
                if ticket.is_current() {
                    ticket.answer(project_files::search_entries(client, &cwd, &query).await);
                }
            }
            Self::ReadProjectFile {
                cwd,
                relative_path,
                ticket,
            } => {
                if ticket.is_current() {
                    ticket.answer(project_files::read_file(client, &cwd, &relative_path).await);
                }
            }
        }
    }

    /// Answers without asking the server, which is out of reach.
    pub fn refuse(&self, reason: &str) {
        let reason = reason.to_owned();
        match self {
            Self::PullRequests { ticket, .. } => ticket.answer(Fetched::Failed(reason)),
            Self::PullRequestDetail { ticket, .. } => ticket.answer(Fetched::Failed(reason)),
            Self::Issues { ticket, .. } => ticket.answer(Fetched::Failed(reason)),
            Self::IssueDetail { ticket, .. } => ticket.answer(Fetched::Failed(reason)),
            Self::PullRequestComment { ticket, .. }
            | Self::IssueComment { ticket, .. }
            | Self::IssueSetState { ticket, .. }
            | Self::PeerUnlink { ticket, .. } => ticket.answer(Fetched::Failed(reason)),
            Self::Usage { ticket, .. } => ticket.answer(Fetched::Failed(reason)),
            Self::PeerLinks { ticket } => ticket.answer(Fetched::Failed(reason)),
            Self::ProjectEntries { ticket, .. } | Self::SearchProjectFiles { ticket, .. } => {
                ticket.answer(Fetched::Failed(reason));
            }
            Self::ReadProjectFile { ticket, .. } => ticket.answer(Fetched::Failed(reason)),
        }
    }
}

/// An ISO instant as Unix milliseconds; one this client cannot read is `None`, not a failure.
fn instant<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(raw
        .as_ref()
        .and_then(Value::as_str)
        .and_then(|raw| DateTimeUtc::parse(raw).ok())
        .map(DateTimeUtc::epoch_millis))
}

/// The items of `value` this client can read, skipping the rest (`ForwardCompatibleArray`).
fn lenient<T: DeserializeOwned>(value: Option<&Value>) -> Vec<T> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| T::deserialize(item).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn object<'a>(what: &str, value: &'a Value) -> Result<&'a Value, ClientError> {
    if value.is_object() {
        Ok(value)
    } else {
        Err(ClientError::decode(what, "expected an object"))
    }
}

/// A person on a host (`PullRequestActor`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Actor {
    /// Their login.
    pub login: String,
    /// Their name, when the host knows it.
    #[serde(default)]
    pub name: Option<String>,
}

/// A label (`PullRequestLabel`): its name and hex colour (`d73a4a`), when the host has one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Label {
    /// Its name.
    pub name: String,
    /// Its colour, hex without `#`.
    #[serde(default)]
    pub color: Option<String>,
}

/// A failure reading one project, the rest of the listing still answered.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectError {
    /// The project's name.
    pub project_title: String,
    /// What went wrong.
    pub message: String,
}

/// A source-control host or issue tracker the workspace has projects on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSummary {
    /// Its kind: `github`, `gitlab`, `linear`, ... (`kind` for hosts, `tracker` for trackers).
    #[serde(default, alias = "kind")]
    pub tracker: String,
    /// Its host name.
    pub host: String,
    /// How many of the workspace's projects it serves.
    #[serde(default)]
    pub project_count: u64,
    /// Whether its tool and credentials are set up.
    #[serde(default = "yes")]
    pub configured: bool,
    /// Why it is not, when it is not.
    #[serde(default)]
    pub detail: Option<String>,
}

const fn yes() -> bool {
    true
}

/// Which pull requests the list asks for (`PullRequestListState`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PullRequestStateFilter {
    /// Open ones.
    #[default]
    Open,
    /// Merged ones.
    Merged,
    /// Closed without merging.
    Closed,
    /// Every state.
    All,
}

impl PullRequestStateFilter {
    /// Every filter, in the web's order.
    pub const ALL: [Self; 4] = [Self::Open, Self::Merged, Self::Closed, Self::All];

    /// As the wire spells it.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Merged => "merged",
            Self::Closed => "closed",
            Self::All => "all",
        }
    }

    /// As the view labels it.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Merged => "Merged",
            Self::Closed => "Closed",
            Self::All => "All",
        }
    }
}

/// Where a pull request stands (`PullRequestState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PullRequestState {
    /// Open for review.
    Open,
    /// Closed without merging.
    Closed,
    /// Merged.
    Merged,
    /// A state this client does not know.
    #[serde(other)]
    Unknown,
}

/// The review verdict (`PullRequestReviewDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewDecision {
    /// Approved.
    Approved,
    /// Changes requested.
    ChangesRequested,
    /// Waiting on a review.
    ReviewRequired,
    /// A verdict this client does not know.
    #[serde(other)]
    Unknown,
}

/// The checks on the head commit (`PullRequestChecksState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChecksState {
    /// Every check passed.
    Passing,
    /// A check failed.
    Failing,
    /// Checks still running.
    Pending,
    /// A state this client does not know.
    #[serde(other)]
    Unknown,
}

/// Whether a pull request merges cleanly (`PullRequestMergeability`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mergeability {
    /// It merges.
    Mergeable,
    /// It conflicts with its base.
    Conflicting,
    /// Not known yet.
    #[default]
    #[serde(other)]
    Unknown,
}

/// One row of `pullRequests.list` (`PullRequestListEntry`), as much of it as the list shows.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestEntry {
    /// `github`, `gitlab`, `bitbucket`, `azure-devops`, ...
    #[serde(default)]
    pub provider: String,
    /// The host it lives on.
    #[serde(default)]
    pub host: String,
    /// The project it was read for.
    pub project_id: String,
    /// That project's name.
    #[serde(default)]
    pub project_title: String,
    /// `owner/repo`.
    pub repository: String,
    /// Its number.
    pub number: u64,
    /// Its title.
    pub title: String,
    /// Where it lives on the host.
    #[serde(default)]
    pub url: String,
    /// Who opened it; `None` for a deleted account.
    #[serde(default)]
    pub author: Option<Actor>,
    /// The branch it merges.
    #[serde(default)]
    pub head_branch: String,
    /// The branch it merges into.
    #[serde(default)]
    pub base_branch: String,
    /// Where it stands.
    pub state: PullRequestState,
    /// Whether it is a draft.
    #[serde(default)]
    pub is_draft: bool,
    /// Whether it merges cleanly.
    #[serde(default)]
    pub mergeability: Mergeability,
    /// Lines added, zero until counted.
    #[serde(default)]
    pub additions: u64,
    /// Lines removed, zero until counted.
    #[serde(default)]
    pub deletions: u64,
    /// When it was opened, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub created_at: Option<i64>,
    /// When it last changed, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub updated_at: Option<i64>,
    /// Whether the signed-in account is asked to review it.
    #[serde(default)]
    pub viewer_review_requested: bool,
    /// Its labels.
    #[serde(default, deserialize_with = "lenient_labels")]
    pub labels: Vec<Label>,
    /// The review verdict, when the host reports one.
    #[serde(default)]
    pub review_decision: Option<ReviewDecision>,
    /// The checks on its head, when the host reports them.
    #[serde(default)]
    pub checks_state: Option<ChecksState>,
}

fn lenient_labels<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Label>, D::Error> {
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(lenient(raw.as_ref()))
}

fn lenient_actors<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Actor>, D::Error> {
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(lenient(raw.as_ref()))
}

fn lenient_items<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    deserializer: D,
) -> Result<Vec<T>, D::Error> {
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(lenient(raw.as_ref()))
}

impl PullRequestEntry {
    /// The key linked threads are found by: `owner/repo#number`, lowercased.
    #[must_use]
    pub fn link_key(&self) -> String {
        pull_request_key(&self.repository, self.number)
    }
}

fn pull_request_key(repository: &str, number: u64) -> String {
    format!("{}#{number}", repository.trim().to_lowercase())
}

/// A section of the pull request list (`groupPullRequestsByInvolvement`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullRequestGroup {
    /// Opened by the signed-in account.
    Authored,
    /// Waiting on the signed-in account's review.
    ReviewRequested,
    /// Everyone else's.
    Others,
}

impl PullRequestGroup {
    /// The sections, in the web's order.
    pub const ALL: [Self; 3] = [Self::Authored, Self::ReviewRequested, Self::Others];

    /// Its heading.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Authored => "Authored",
            Self::ReviewRequested => "Review requested",
            Self::Others => "Others",
        }
    }
}

/// What `pullRequests.list` answered, newest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PullRequestList {
    /// The signed-in login per host.
    pub viewers: HashMap<String, String>,
    /// The pull requests.
    pub entries: Vec<PullRequestEntry>,
    /// Projects that could not be read.
    pub errors: Vec<ProjectError>,
    /// The hosts the workspace has projects on.
    pub hosts: Vec<HostSummary>,
    /// Whether more were left unread.
    pub truncated: bool,
}

impl PullRequestList {
    /// The section `entry` belongs in: the viewer's own, asked of them, or the rest.
    #[must_use]
    pub fn group_of(&self, entry: &PullRequestEntry) -> PullRequestGroup {
        let viewer = self
            .viewers
            .iter()
            .find(|(host, _)| host.eq_ignore_ascii_case(&entry.host))
            .map(|(_, login)| login.as_str());
        let authored = viewer
            .zip(entry.author.as_ref())
            .is_some_and(|(viewer, author)| {
                viewer.trim().eq_ignore_ascii_case(author.login.trim())
            });
        if authored {
            PullRequestGroup::Authored
        } else if entry.viewer_review_requested {
            PullRequestGroup::ReviewRequested
        } else {
            PullRequestGroup::Others
        }
    }

    /// `entries` in their non-empty sections, each keeping its order.
    #[must_use]
    pub fn groups<'a>(
        &self,
        entries: &[&'a PullRequestEntry],
    ) -> Vec<(PullRequestGroup, Vec<&'a PullRequestEntry>)> {
        PullRequestGroup::ALL
            .into_iter()
            .map(|group| {
                let rows = entries
                    .iter()
                    .copied()
                    .filter(|entry| self.group_of(entry) == group)
                    .collect::<Vec<_>>();
                (group, rows)
            })
            .filter(|(_, rows)| !rows.is_empty())
            .collect()
    }
}

/// Decodes a `PullRequestListResult`, skipping rows this client cannot read.
pub fn decode_pull_requests(value: &Value) -> Result<PullRequestList, ClientError> {
    let value = object("pull requests", value)?;
    let mut entries: Vec<PullRequestEntry> = lenient(value.get("entries"));
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
    let viewers = value
        .get("viewers")
        .and_then(Value::as_object)
        .map(|viewers| {
            viewers
                .iter()
                .filter_map(|(host, login)| Some((host.clone(), login.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    Ok(PullRequestList {
        viewers,
        entries,
        errors: lenient(value.get("errors")),
        hosts: lenient(value.get("providers")),
        truncated: value
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// The `pullRequests.list` payload for `state`.
#[must_use]
pub fn pull_requests_payload(state: PullRequestStateFilter) -> Value {
    json!({ "state": state.wire(), "limit": LIST_LIMIT })
}

/// `pullRequests.list` across every project.
pub async fn list_pull_requests(
    client: &T3Client,
    state: PullRequestStateFilter,
) -> Fetched<PullRequestList> {
    let answer = client
        .connection()
        .call("pullRequests.list", pull_requests_payload(state))
        .await;
    Fetched::from_result(answer.and_then(|value| decode_pull_requests(&value)))
}

/// Addresses one pull request (`PullRequestRef`): read through `project_id`'s credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestRef {
    /// The project whose credentials serve the read.
    pub project_id: String,
    /// The host it lives on; omitted from the wire when empty.
    pub host: String,
    /// `owner/repo`.
    pub repository: String,
    /// Its number.
    pub number: u64,
}

impl PullRequestRef {
    /// The pull request a listing row names.
    #[must_use]
    pub fn of(entry: &PullRequestEntry) -> Self {
        Self {
            project_id: entry.project_id.clone(),
            host: entry.host.clone(),
            repository: entry.repository.clone(),
            number: entry.number,
        }
    }

    /// The `PullRequestRef` fields of a payload, in the contract's order.
    fn fields(&self) -> serde_json::Map<String, Value> {
        let mut fields = serde_json::Map::new();
        fields.insert("projectId".into(), json!(self.project_id));
        if !self.host.trim().is_empty() {
            fields.insert("host".into(), json!(self.host.trim()));
        }
        fields.insert("repository".into(), json!(self.repository));
        fields.insert("number".into(), json!(self.number));
        fields
    }
}

/// What the viewer may do (`capabilities` and `viewerPermissions`): a permission the host
/// reports nothing about is granted, so a refusal comes from the host rather than a missing control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Gate {
    comment: bool,
    set_state: bool,
}

/// [`Gate`]'s keys. A derived struct also reads a JSON array by position, where Nightly's schema
/// accepts only an object, so [`Gate`] reads an object first.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GateFields {
    #[serde(default = "yes")]
    comment: bool,
    #[serde(default = "yes")]
    set_state: bool,
}

impl<'de> Deserialize<'de> for Gate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let fields = serde_json::Map::<String, Value>::deserialize(deserializer)?;
        let GateFields { comment, set_state } =
            GateFields::deserialize(Value::Object(fields)).map_err(serde::de::Error::custom)?;
        Ok(Self { comment, set_state })
    }
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            comment: true,
            set_state: true,
        }
    }
}

/// One check on a pull request's head (`PullRequestCheck`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PullRequestCheck {
    /// Its name.
    pub name: String,
    /// `success`, `failure`, `pending`, ... as the host reports it.
    pub status: String,
}

/// One comment in a pull request's conversation (`PullRequestComment`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestComment {
    /// Stable per host.
    pub id: String,
    /// `issue-comment`, `review-comment` or `review`.
    #[serde(default)]
    pub kind: String,
    /// Who wrote it; `None` for a deleted account.
    #[serde(default)]
    pub author: Option<Actor>,
    /// Its Markdown.
    #[serde(default)]
    pub body: String,
    /// When it was written, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub created_at: Option<i64>,
}

/// `pullRequests.detail` (`PullRequestDetail`), as much of it as the detail pane shows, with the
/// conversation `pullRequests.activity` answered beside it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDetail {
    /// `github`, `gitlab`, `bitbucket`, `azure-devops`, ...
    #[serde(default)]
    pub provider: String,
    /// The project it was read for.
    #[serde(default)]
    pub project_id: String,
    /// `owner/repo`.
    pub repository: String,
    /// Its number.
    pub number: u64,
    /// Its title.
    pub title: String,
    /// Its Markdown description.
    #[serde(default)]
    pub body: String,
    /// Where it lives on the host.
    #[serde(default)]
    pub url: String,
    /// Who opened it; `None` for a deleted account.
    #[serde(default)]
    pub author: Option<Actor>,
    /// Where it stands.
    pub state: PullRequestState,
    /// Whether it is a draft.
    #[serde(default)]
    pub is_draft: bool,
    /// Whether it merges cleanly.
    #[serde(default)]
    pub mergeability: Mergeability,
    /// Lines added.
    #[serde(default)]
    pub additions: u64,
    /// Lines removed.
    #[serde(default)]
    pub deletions: u64,
    /// Files changed.
    #[serde(default)]
    pub changed_files: u64,
    /// The branch it merges.
    #[serde(default)]
    pub head_branch: String,
    /// The branch it merges into.
    #[serde(default)]
    pub base_branch: String,
    /// When it was opened, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub created_at: Option<i64>,
    /// When it last changed, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub updated_at: Option<i64>,
    /// Who is asked to review it.
    #[serde(default, deserialize_with = "lenient_actors")]
    pub reviewers: Vec<Actor>,
    /// Its labels.
    #[serde(default, deserialize_with = "lenient_labels")]
    pub labels: Vec<Label>,
    /// The checks on its head.
    #[serde(default, deserialize_with = "lenient_items")]
    pub checks: Vec<PullRequestCheck>,
    #[serde(default)]
    capabilities: Gate,
    #[serde(default)]
    viewer_permissions: Gate,
    /// Its conversation's top-level comments and reviews, newest first (`pullRequests.activity`).
    #[serde(skip)]
    pub comments: Vec<PullRequestComment>,
    /// How many comments it has, including those not read.
    #[serde(skip)]
    pub comment_count: u64,
    /// Whether the conversation could not be read, so `comments` is not it.
    #[serde(skip)]
    pub comments_unavailable: bool,
}

impl PullRequestDetail {
    /// Whether a comment can be left from here: the host and the viewer allow it.
    #[must_use]
    pub fn can_comment(&self) -> bool {
        self.capabilities.comment && self.viewer_permissions.comment
    }

    /// The checks summed up as the list's glyph sums them: failing over running over passing.
    #[must_use]
    pub fn checks_state(&self) -> Option<ChecksState> {
        let any = |statuses: &[&str]| {
            self.checks
                .iter()
                .any(|check| statuses.contains(&check.status.as_str()))
        };
        if self.checks.is_empty() {
            None
        } else if any(&["failure", "cancelled", "action-required"]) {
            Some(ChecksState::Failing)
        } else if any(&["pending"]) {
            Some(ChecksState::Pending)
        } else {
            Some(ChecksState::Passing)
        }
    }

    /// Lands `pullRequests.activity`'s answer: its comments newest first (the Summary's default
    /// order), or none it could read.
    #[must_use]
    pub fn with_activity(mut self, activity: Option<&Value>) -> Self {
        match activity.filter(|value| value.is_object()) {
            Some(activity) => {
                let mut comments: Vec<PullRequestComment> = lenient(activity.get("comments"));
                comments.sort_by_key(|comment| std::cmp::Reverse(comment.created_at));
                self.comment_count = activity
                    .get("commentCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .max(u64::try_from(comments.len()).unwrap_or(u64::MAX));
                self.comments = comments;
                self.comments_unavailable = false;
            }
            None => self.comments_unavailable = true,
        }
        self
    }
}

/// Decodes a `PullRequestDetail`.
pub fn decode_pull_request_detail(value: &Value) -> Result<PullRequestDetail, ClientError> {
    serde_json::from_value(object("pull request", value)?.clone())
        .map_err(|error| ClientError::decode("pull request", error.to_string()))
}

/// The `pullRequests.detail` and `pullRequests.activity` payload (`PullRequestRef`).
#[must_use]
pub fn pull_request_ref_payload(pull_request: &PullRequestRef) -> Value {
    Value::Object(pull_request.fields())
}

/// The `pullRequests.comment` payload.
#[must_use]
pub fn pull_request_comment_payload(pull_request: &PullRequestRef, body: &str) -> Value {
    let mut fields = pull_request.fields();
    fields.insert("body".into(), json!(body));
    Value::Object(fields)
}

/// `pullRequests.detail` for one pull request, with its conversation from `pullRequests.activity`
/// (a conversation that cannot be read leaves the detail standing); `refresh` asks the host again.
pub async fn load_pull_request_detail(
    client: &T3Client,
    pull_request: &PullRequestRef,
    refresh: bool,
) -> Fetched<PullRequestDetail> {
    let connection = client.connection();
    let payload = pull_request_ref_payload(pull_request);
    if refresh
        && let Err(error) = connection
            .call("pullRequests.invalidate", json!({ "reference": payload }))
            .await
    {
        tracing::debug!(%error, "the pull request refresh failed; reading the shared copy");
    }
    let detail = match connection
        .call("pullRequests.detail", payload.clone())
        .await
    {
        Ok(value) => decode_pull_request_detail(&value),
        Err(error) => Err(error),
    };
    let detail = match detail {
        Ok(detail) => detail,
        Err(error) => return Fetched::from_result(Err(error)),
    };
    let activity = connection.call("pullRequests.activity", payload).await.ok();
    Fetched::Ready(detail.with_activity(activity.as_ref()))
}

/// `pullRequests.comment`: leaves `body` on the pull request.
pub async fn comment_on_pull_request(
    client: &T3Client,
    pull_request: &PullRequestRef,
    body: &str,
) -> Fetched<()> {
    let answer = client
        .connection()
        .call(
            "pullRequests.comment",
            pull_request_comment_payload(pull_request, body),
        )
        .await;
    Fetched::from_result(answer.map(|_| ()))
}

/// Which issues the list asks for (`IssueListState`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IssueStateFilter {
    /// Open ones.
    #[default]
    Open,
    /// Closed ones.
    Closed,
    /// Both.
    All,
}

impl IssueStateFilter {
    /// Every filter, in the web's order.
    pub const ALL: [Self; 3] = [Self::Open, Self::Closed, Self::All];

    /// As the wire spells it.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::All => "all",
        }
    }

    /// As the view labels it.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Closed => "Closed",
            Self::All => "All",
        }
    }
}

/// Which issues a listing puts first (`IssueListSort`), newest first by the named date.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IssueSort {
    /// The most recently updated.
    #[default]
    Updated,
    /// The most recently opened.
    Created,
}

impl IssueSort {
    /// Every order, in the web's order.
    pub const ALL: [Self; 2] = [Self::Updated, Self::Created];

    /// As the wire spells it.
    #[must_use]
    pub fn wire(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::Created => "created",
        }
    }

    /// As the Sort menu labels it (`SORT_OPTIONS`).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Updated => "Recently updated",
            Self::Created => "Newest",
        }
    }
}

/// The category every tracker's states fall in (`IssueStateCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IssueCategory {
    /// Open.
    Open,
    /// Closed.
    Closed,
    /// A category this client does not know, shown as open.
    #[serde(other)]
    Unknown,
}

/// Where an issue stands (`IssueState`): the tracker's own name for it and its category.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueState {
    /// Open or closed.
    pub category: IssueCategory,
    /// The tracker's name for it (`In Review`, `Closed as not planned`).
    #[serde(default)]
    pub name: String,
    /// How a closed state ended: `completed`, or the tracker's word for not done.
    #[serde(default)]
    pub close_reason: Option<String>,
}

impl IssueState {
    /// Closed some other way than done (`not_planned`, `duplicate`).
    #[must_use]
    pub fn closed_undone(&self) -> bool {
        self.category == IssueCategory::Closed
            && self
                .close_reason
                .as_deref()
                .is_some_and(|reason| reason != "completed")
    }
}

/// One row of `issues.list` (`IssueListEntry`), as much of it as the list shows.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueEntry {
    /// `github`, `gitlab`, `linear`, `jira`, ...
    #[serde(default)]
    pub tracker: String,
    /// The host it lives on.
    #[serde(default)]
    pub host: String,
    /// The tracker's container: `owner/repo`, a team key.
    #[serde(default)]
    pub scope: String,
    /// Its native id in the scope.
    pub key: String,
    /// How people write it: `#123`, `ENG-123`.
    pub display_key: String,
    /// Its title.
    pub title: String,
    /// Where it lives on the tracker.
    #[serde(default)]
    pub url: String,
    /// Who opened it.
    #[serde(default)]
    pub author: Option<Actor>,
    /// Where it stands.
    pub state: IssueState,
    /// When it was opened, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub created_at: Option<i64>,
    /// When it last changed, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub updated_at: Option<i64>,
    /// Who it is assigned to.
    #[serde(default, deserialize_with = "lenient_actors")]
    pub assignees: Vec<Actor>,
    /// Its labels.
    #[serde(default, deserialize_with = "lenient_labels")]
    pub labels: Vec<Label>,
    /// How many comments it has.
    #[serde(default)]
    pub comment_count: u64,
    /// The project whose credentials read it.
    pub project_id: String,
    /// That project's name.
    #[serde(default)]
    pub project_title: String,
}

impl IssueEntry {
    /// The key linked threads are found by: `tracker/scope#key`, lowercased.
    #[must_use]
    pub fn link_key(&self) -> String {
        issue_key(&self.tracker, &self.scope, &self.key)
    }
}

fn issue_key(tracker: &str, scope: &str, key: &str) -> String {
    format!(
        "{}/{}#{}",
        tracker.trim().to_lowercase(),
        scope.trim().to_lowercase(),
        key.trim()
    )
}

/// What `issues.list` answered, newest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IssueList {
    /// The issues.
    pub entries: Vec<IssueEntry>,
    /// Projects that could not be read.
    pub errors: Vec<ProjectError>,
    /// The trackers the workspace has projects on.
    pub trackers: Vec<HostSummary>,
}

/// One tracker account's section of the issue list, rows in the listing's order.
#[derive(Debug, Clone, PartialEq)]
pub struct IssueGroup<'a> {
    /// The tracker account.
    pub tracker: HostSummary,
    /// Its issues.
    pub rows: Vec<&'a IssueEntry>,
}

impl IssueList {
    /// `entries` per tracker account (`groupIssues`): every tracker the workspace has, then any a
    /// row names that the listing did not.
    #[must_use]
    pub fn groups<'a>(&self, entries: &[&'a IssueEntry]) -> Vec<IssueGroup<'a>> {
        let same = |tracker: &HostSummary, entry: &IssueEntry| {
            tracker.tracker.eq_ignore_ascii_case(&entry.tracker)
                && tracker.host.eq_ignore_ascii_case(&entry.host)
        };
        let mut groups: Vec<IssueGroup<'a>> = self
            .trackers
            .iter()
            .map(|tracker| IssueGroup {
                tracker: tracker.clone(),
                rows: Vec::new(),
            })
            .collect();
        for entry in entries {
            if let Some(group) = groups.iter_mut().find(|group| same(&group.tracker, entry)) {
                group.rows.push(entry);
            } else {
                groups.push(IssueGroup {
                    tracker: HostSummary {
                        tracker: entry.tracker.clone(),
                        host: entry.host.clone(),
                        project_count: 1,
                        configured: true,
                        detail: None,
                    },
                    rows: vec![entry],
                });
            }
        }
        groups
    }
}

/// Decodes an `IssueListResult`, skipping rows this client cannot read.
pub fn decode_issues(value: &Value) -> Result<IssueList, ClientError> {
    let value = object("issues", value)?;
    let mut entries: Vec<IssueEntry> = lenient(value.get("entries"));
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
    Ok(IssueList {
        entries,
        errors: lenient(value.get("errors")),
        trackers: lenient(value.get("trackers")),
    })
}

/// The `issues.list` payload: `state`, the projects left out, and `sort` unless it is the default.
#[must_use]
pub fn issues_payload(
    state: IssueStateFilter,
    sort: IssueSort,
    hidden_projects: &[String],
) -> Value {
    let mut payload = serde_json::Map::new();
    payload.insert("state".into(), json!(state.wire()));
    if !hidden_projects.is_empty() {
        payload.insert("excludeProjectIds".into(), json!(hidden_projects));
    }
    payload.insert("limit".into(), json!(LIST_LIMIT));
    if sort != IssueSort::Updated {
        payload.insert("sort".into(), json!(sort.wire()));
    }
    Value::Object(payload)
}

/// `issues.list` across every project, asked with an [`issues_payload`].
pub async fn list_issues(client: &T3Client, payload: Value) -> Fetched<IssueList> {
    let answer = client.connection().call("issues.list", payload).await;
    Fetched::from_result(answer.and_then(|value| decode_issues(&value)))
}

/// Addresses one issue (`IssueRef`): read through `project_id`'s credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRef {
    /// The project whose credentials serve the read.
    pub project_id: String,
    /// `github`, `gitlab`, `linear`, ...
    pub tracker: String,
    /// The tracker's host; omitted from the wire when empty (the kind's public host).
    pub host: String,
    /// The tracker's container: `owner/repo`, a team key.
    pub scope: String,
    /// The issue's native id in the scope.
    pub key: String,
}

impl IssueRef {
    /// The issue a listing row names.
    #[must_use]
    pub fn of(entry: &IssueEntry) -> Self {
        Self {
            project_id: entry.project_id.clone(),
            tracker: entry.tracker.clone(),
            host: entry.host.clone(),
            scope: entry.scope.clone(),
            key: entry.key.clone(),
        }
    }

    /// The `IssueRef` fields of a payload; the web lowercases the host (`issuePanelReference`).
    fn fields(&self) -> serde_json::Map<String, Value> {
        let mut fields = serde_json::Map::new();
        fields.insert("projectId".into(), json!(self.project_id));
        fields.insert("tracker".into(), json!(self.tracker));
        if !self.host.trim().is_empty() {
            fields.insert("host".into(), json!(self.host.trim().to_lowercase()));
        }
        fields.insert("scope".into(), json!(self.scope));
        fields.insert("key".into(), json!(self.key));
        fields
    }
}

/// One comment on an issue (`IssueComment`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueComment {
    /// Stable per tracker.
    pub id: String,
    /// Who wrote it; `None` for a deleted account.
    #[serde(default)]
    pub author: Option<Actor>,
    /// Its Markdown.
    #[serde(default)]
    pub body: String,
    /// When it was written, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub created_at: Option<i64>,
}

/// `issues.detail` (`IssueDetail`), as much of it as the detail pane shows.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueDetail {
    /// `github`, `gitlab`, `linear`, `jira`, ...
    #[serde(default)]
    pub tracker: String,
    /// The tracker's container.
    #[serde(default)]
    pub scope: String,
    /// How people write it: `#123`, `ENG-123`.
    pub display_key: String,
    /// Its title.
    pub title: String,
    /// Where it lives on the tracker.
    #[serde(default)]
    pub url: String,
    /// Who opened it.
    #[serde(default)]
    pub author: Option<Actor>,
    /// Where it stands.
    pub state: IssueState,
    /// When it was opened, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub created_at: Option<i64>,
    /// When it last changed, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub updated_at: Option<i64>,
    /// Who it is assigned to.
    #[serde(default, deserialize_with = "lenient_actors")]
    pub assignees: Vec<Actor>,
    /// Its labels.
    #[serde(default, deserialize_with = "lenient_labels")]
    pub labels: Vec<Label>,
    /// How many comments it has, older pages included.
    #[serde(default)]
    pub comment_count: u64,
    /// False for an issue outside every project's scope, read-only through this server.
    #[serde(default)]
    pub writable: bool,
    #[serde(default)]
    capabilities: Gate,
    #[serde(default)]
    viewer_permissions: Gate,
    /// Every state it can be in, in the tracker's order, its own included; empty when its state
    /// cannot be changed from here.
    #[serde(default, deserialize_with = "lenient_items")]
    pub states: Vec<IssueState>,
    /// Its Markdown description.
    #[serde(default)]
    pub body: String,
    /// The newest page of its conversation.
    #[serde(default, deserialize_with = "lenient_comments")]
    pub comments: Vec<IssueComment>,
    /// Where older comments carry on; `None` once the conversation is whole.
    #[serde(default)]
    pub comments_cursor: Option<String>,
}

fn lenient_comments<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<IssueComment>, D::Error> {
    let raw = Option::<Value>::deserialize(deserializer)?;
    Ok(lenient(raw.as_ref()))
}

impl IssueDetail {
    /// Whether a comment can be left from here: a writable issue whose tracker and viewer allow it.
    #[must_use]
    pub fn can_comment(&self) -> bool {
        self.writable && self.capabilities.comment && self.viewer_permissions.comment
    }

    /// The states it can move to from here (`issueWriteAccess`): every one of its `states` but
    /// its own, on a writable issue the viewer may move; empty otherwise.
    #[must_use]
    pub fn other_states(&self) -> Vec<&IssueState> {
        if !self.writable || !self.viewer_permissions.set_state {
            return Vec::new();
        }
        self.states
            .iter()
            .filter(|state| state.name != self.state.name)
            .collect()
    }

    /// Whether its state can be changed from here.
    #[must_use]
    pub fn can_set_state(&self) -> bool {
        !self.other_states().is_empty()
    }
}

/// Decodes an `IssueDetail`.
pub fn decode_issue_detail(value: &Value) -> Result<IssueDetail, ClientError> {
    serde_json::from_value(object("issue", value)?.clone())
        .map_err(|error| ClientError::decode("issue", error.to_string()))
}

/// The `issues.detail` payload; `refresh` reads the tracker instead of a recently shared read.
#[must_use]
pub fn issue_detail_payload(issue: &IssueRef, refresh: bool) -> Value {
    let mut fields = issue.fields();
    if refresh {
        fields.insert("refresh".into(), json!(true));
    }
    Value::Object(fields)
}

/// The `issues.comment` payload.
#[must_use]
pub fn issue_comment_payload(issue: &IssueRef, body: &str) -> Value {
    let mut fields = issue.fields();
    fields.insert("body".into(), json!(body));
    Value::Object(fields)
}

/// The `issues.setState` payload: the issue and the name of one of its `states`.
#[must_use]
pub fn issue_set_state_payload(issue: &IssueRef, state: &str) -> Value {
    let mut fields = issue.fields();
    fields.insert("state".into(), json!(state));
    Value::Object(fields)
}

/// `issues.detail` for one issue.
pub async fn load_issue_detail(
    client: &T3Client,
    issue: &IssueRef,
    refresh: bool,
) -> Fetched<IssueDetail> {
    let answer = client
        .connection()
        .call("issues.detail", issue_detail_payload(issue, refresh))
        .await;
    Fetched::from_result(answer.and_then(|value| decode_issue_detail(&value)))
}

/// `issues.comment`: leaves `body` on the issue.
pub async fn comment_on_issue(client: &T3Client, issue: &IssueRef, body: &str) -> Fetched<()> {
    let answer = client
        .connection()
        .call("issues.comment", issue_comment_payload(issue, body))
        .await;
    Fetched::from_result(answer.map(|_| ()))
}

/// `issues.setState`: moves the issue to `state`.
pub async fn set_issue_state(client: &T3Client, issue: &IssueRef, state: &str) -> Fetched<()> {
    let answer = client
        .connection()
        .call("issues.setState", issue_set_state_payload(issue, state))
        .await;
    Fetched::from_result(answer.map(|_| ()))
}

/// One usage limit window (`ServerProviderUsageWindow`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitWindow {
    /// Stable per provider.
    pub id: String,
    /// What it is called (`5h limit`, `Weekly`).
    pub label: String,
    /// How much is used, 0 to 100.
    pub used_percent: f64,
    /// When it resets, in Unix milliseconds.
    #[serde(default, deserialize_with = "instant")]
    pub resets_at: Option<i64>,
    /// How long the window runs.
    #[serde(default)]
    pub window_duration_mins: Option<u64>,
}

impl LimitWindow {
    /// How much is left, 0 to 100, rounded as the web rounds it.
    #[must_use]
    pub fn remaining_percent(&self) -> u8 {
        let left = (100.0 - self.used_percent).clamp(0.0, 100.0).round();
        (0u8..=100)
            .find(|percent| f64::from(*percent) >= left)
            .unwrap_or(100)
    }

    /// `Resets in 2h 5m`, or `None` when the window names no reset (or it passed).
    #[must_use]
    pub fn resets_in(&self, now_ms: i64) -> Option<String> {
        let left = self.resets_at? - now_ms;
        if left <= 0 {
            return None;
        }
        let minutes = (left + 59_999) / 60_000;
        let (days, hours, minutes) = (minutes / 1_440, minutes / 60 % 24, minutes % 60);
        Some(match (days, hours) {
            (0, 0) => format!("Resets in {minutes}m"),
            (0, _) if minutes == 0 => format!("Resets in {hours}h"),
            (0, _) => format!("Resets in {hours}h {minutes}m"),
            (_, 0) => format!("Resets in {days}d"),
            _ => format!("Resets in {days}d {hours}h"),
        })
    }
}

/// A provider's limits, as its snapshot carries them (`ServerProvider.usageLimits`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderLimits {
    /// The provider instance.
    pub provider: ProviderSummary,
    /// Its windows, in the provider's order.
    pub windows: Vec<LimitWindow>,
    /// Why there are no bars, when there are none to draw.
    pub note: Option<String>,
    /// When the limits were read, in Unix milliseconds.
    pub checked_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUnavailable {
    #[serde(default)]
    reason: String,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLimits {
    #[serde(default, deserialize_with = "instant")]
    checked_at: Option<i64>,
    #[serde(default)]
    windows: Value,
    #[serde(default)]
    zero_spend_cap: bool,
    #[serde(default)]
    needs_usage_access: Option<bool>,
    #[serde(default)]
    unavailable: Option<RawUnavailable>,
}

/// The limits of every enabled provider whose snapshot reports any, in the config's order.
#[must_use]
pub fn provider_limits(providers: &[Value]) -> Vec<ProviderLimits> {
    providers
        .iter()
        .filter_map(|snapshot| {
            let provider: ProviderSummary = serde_json::from_value(snapshot.clone()).ok()?;
            let raw = RawLimits::deserialize(snapshot.get("usageLimits")?).ok()?;
            if !provider.enabled {
                return None;
            }
            let windows: Vec<LimitWindow> = lenient(Some(&raw.windows));
            let note = if raw.needs_usage_access == Some(true) {
                Some("Allow usage access to read this provider's limits.".to_owned())
            } else if let Some(unavailable) = raw.unavailable.filter(|_| windows.is_empty()) {
                Some(unavailable.message.unwrap_or_else(|| {
                    if unavailable.reason == "unsupported" {
                        "This provider does not report limits.".to_owned()
                    } else {
                        "Could not read the limits.".to_owned()
                    }
                }))
            } else if raw.zero_spend_cap {
                Some("Monthly spend cap is $0.".to_owned())
            } else if windows.is_empty() {
                Some("No limits reported yet.".to_owned())
            } else {
                None
            };
            Some(ProviderLimits {
                provider,
                windows,
                note,
                checked_at: raw.checked_at,
            })
        })
        .collect()
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
struct RawTotals {
    #[serde(default, rename = "uncachedInputTokens")]
    uncached_input: u64,
    #[serde(default, rename = "cachedInputTokens")]
    cached_input: u64,
    #[serde(default, rename = "cacheCreationTokens")]
    cache_creation: u64,
    #[serde(default, rename = "outputTokens")]
    output: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawBucket {
    provider: String,
    #[serde(default)]
    day: String,
    #[serde(default)]
    hour_start: Option<String>,
    #[serde(default)]
    model: String,
    #[serde(default)]
    totals: RawTotals,
    #[serde(default)]
    cost_usd: f64,
    #[serde(default)]
    cache_savings_usd: f64,
    #[serde(default)]
    records: u64,
    #[serde(default)]
    unpriced_records: u64,
    #[serde(default)]
    category_cost_usd: Option<CategoryCost>,
}

/// What the cost went to (`UsageCategoryCost`), in dollars.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryCost {
    /// Uncached input.
    #[serde(default)]
    pub input: f64,
    /// Input served from cache.
    #[serde(default)]
    pub cache_read: f64,
    /// Input written to the cache.
    #[serde(default)]
    pub cache_write: f64,
    /// Output.
    #[serde(default)]
    pub output: f64,
}

impl RawBucket {
    /// Tokens processed: input (cached, uncached and cache writes) and output.
    fn tokens(&self) -> u64 {
        self.totals.uncached_input
            + self.totals.cache_creation
            + self.totals.cached_input
            + self.totals.output
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RawFingerprint {
    #[serde(default)]
    provider: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSource {
    #[serde(default)]
    fingerprint: RawFingerprint,
    #[serde(default)]
    status: String,
    #[serde(default)]
    distinct_sessions: u64,
    #[serde(default)]
    refreshing: Option<bool>,
}

/// One provider's share of the window (`UsageProviderKind`: `claude`, `codex`, ...).
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderUsage {
    /// The usage provider kind.
    pub provider: String,
    /// Tokens processed: input (cached, uncached and cache writes) and output.
    pub tokens: u64,
    /// The API-priced estimate, in dollars.
    pub cost_usd: f64,
    /// Its agent sessions, counted per transcript directory.
    pub sessions: u64,
}

/// One provider's cost and tokens in a [`UsagePeriod`].
#[derive(Debug, Clone, PartialEq)]
pub struct PeriodShare {
    /// The usage provider kind.
    pub provider: String,
    /// The API-priced estimate, in dollars.
    pub cost_usd: f64,
    /// Tokens processed.
    pub tokens: u64,
}

/// A day's or an hour's usage (`DailyTotals`, `HourlyTotals`).
#[derive(Debug, Clone, PartialEq)]
pub struct UsagePeriod {
    /// `YYYY-MM-DD`, or the hour's start in Unix milliseconds as text for an hour.
    pub key: String,
    /// The API-priced estimate, in dollars.
    pub cost_usd: f64,
    /// Tokens processed.
    pub tokens: u64,
    /// Each provider's share, in arrival order.
    pub providers: Vec<PeriodShare>,
}

impl UsagePeriod {
    /// `provider`'s cost (or tokens) in this period.
    #[must_use]
    pub fn of(&self, provider: &str) -> Option<&PeriodShare> {
        self.providers
            .iter()
            .find(|share| share.provider == provider)
    }

    fn add(&mut self, bucket: &RawBucket) {
        let tokens = bucket.tokens();
        self.cost_usd += bucket.cost_usd;
        self.tokens += tokens;
        if let Some(share) = self
            .providers
            .iter_mut()
            .find(|share| share.provider == bucket.provider)
        {
            share.cost_usd += bucket.cost_usd;
            share.tokens += tokens;
        } else {
            self.providers.push(PeriodShare {
                provider: bucket.provider.clone(),
                cost_usd: bucket.cost_usd,
                tokens,
            });
        }
    }
}

/// One model's usage over the window (`ModelTotals`).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelUsage {
    /// The usage provider kind.
    pub provider: String,
    /// The model id as the transcripts name it.
    pub model: String,
    /// The API-priced estimate, in dollars.
    pub cost_usd: f64,
    /// Tokens processed.
    pub tokens: u64,
    /// Usage records counted.
    pub records: u64,
    /// Records no price was known for.
    pub unpriced_records: u64,
}

impl ModelUsage {
    /// `isModelCostUnknown`: every record lacked rates, so the cost is not a dollar figure.
    #[must_use]
    pub fn cost_unknown(&self) -> bool {
        self.records > 0 && self.unpriced_records >= self.records
    }
}

/// What `server.getUsageSummary` reports for the window, totalled.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageTotals {
    /// Tokens processed.
    pub tokens: u64,
    /// Input served from cache.
    pub cached_input: u64,
    /// Input read fresh, cache writes included.
    pub uncached_input: u64,
    /// Input written to the cache, of `uncached_input`.
    pub cache_write: u64,
    /// Output, reasoning included.
    pub output: u64,
    /// The API-priced estimate, in dollars.
    pub cost_usd: f64,
    /// What caching saved, in dollars.
    pub cache_savings_usd: f64,
    /// Agent sessions across every transcript source.
    pub sessions: u64,
    /// Each provider's share, the costliest first.
    pub providers: Vec<ProviderUsage>,
    /// Whether the server answered from its last scan while it reads again.
    pub refreshing: bool,
    /// Providers whose transcripts T3 has not been allowed to read.
    pub access_requests: usize,
    /// Each day with usage, oldest first.
    pub daily: Vec<UsagePeriod>,
    /// Each hour with usage, oldest first; only servers that bucket by hour fill it.
    pub hourly: Vec<UsagePeriod>,
    /// Each model's usage, the costliest first.
    pub models: Vec<ModelUsage>,
    /// What the cost went to, where buckets say.
    pub category_cost: CategoryCost,
}

impl UsageTotals {
    /// Cost no bucket split by type (`categoryCost.unsplit`).
    #[must_use]
    pub fn unsplit_cost(&self) -> f64 {
        let split = self.category_cost;
        (self.cost_usd - split.input - split.cache_read - split.cache_write - split.output).max(0.0)
    }
}

/// Totals a `UsageSummary`, skipping buckets this client cannot read.
pub fn decode_usage_summary(value: &Value) -> Result<UsageTotals, ClientError> {
    let value = object("usage summary", value)?;
    let buckets: Vec<RawBucket> = lenient(value.get("buckets"));
    let sources: Vec<RawSource> = lenient(value.get("sources"));
    let mut totals = UsageTotals {
        sessions: sources.iter().map(|source| source.distinct_sessions).sum(),
        refreshing: sources.iter().any(|source| source.refreshing == Some(true)),
        access_requests: value
            .get("accessRequests")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        ..UsageTotals::default()
    };
    let mut by_provider: HashMap<String, ProviderUsage> = HashMap::new();
    let mut daily: Vec<UsagePeriod> = Vec::new();
    let mut hourly: Vec<UsagePeriod> = Vec::new();
    let mut models: Vec<ModelUsage> = Vec::new();
    for bucket in &buckets {
        let input = bucket.totals.uncached_input + bucket.totals.cache_creation;
        let tokens = input + bucket.totals.cached_input + bucket.totals.output;
        if !bucket.day.is_empty() {
            period(&mut daily, &bucket.day).add(bucket);
        }
        let hour = bucket
            .hour_start
            .as_deref()
            .and_then(|start| DateTimeUtc::parse(start).ok());
        if let Some(hour) = hour {
            period(&mut hourly, &hour.epoch_millis().to_string()).add(bucket);
        }
        if !bucket.model.is_empty() {
            model_usage(&mut models, bucket);
        }
        if let Some(split) = bucket.category_cost_usd {
            let cost = &mut totals.category_cost;
            cost.input += split.input;
            cost.cache_read += split.cache_read;
            cost.cache_write += split.cache_write;
            cost.output += split.output;
        }
        totals.tokens += tokens;
        totals.cached_input += bucket.totals.cached_input;
        totals.uncached_input += input;
        totals.cache_write += bucket.totals.cache_creation;
        totals.output += bucket.totals.output;
        totals.cost_usd += bucket.cost_usd;
        totals.cache_savings_usd += bucket.cache_savings_usd;
        let share = by_provider
            .entry(bucket.provider.clone())
            .or_insert_with(|| ProviderUsage {
                provider: bucket.provider.clone(),
                tokens: 0,
                cost_usd: 0.0,
                sessions: 0,
            });
        share.tokens += tokens;
        share.cost_usd += bucket.cost_usd;
    }
    // Distinct sessions per directory: bucket sums overcount sessions spanning days and models.
    for source in sources.iter().filter(|source| source.status != "missing") {
        if let Some(share) = by_provider.get_mut(&source.fingerprint.provider) {
            share.sessions += source.distinct_sessions;
        }
    }
    totals.providers = by_provider.into_values().collect();
    totals.providers.sort_by(|left, right| {
        right
            .cost_usd
            .total_cmp(&left.cost_usd)
            .then(right.tokens.cmp(&left.tokens))
            .then(left.provider.cmp(&right.provider))
    });
    daily.sort_by(|left, right| left.key.cmp(&right.key));
    hourly.sort_by_key(|hour| hour.key.parse::<i64>().unwrap_or_default());
    models.sort_by(|left, right| {
        right
            .cost_usd
            .total_cmp(&left.cost_usd)
            .then(right.tokens.cmp(&left.tokens))
    });
    totals.daily = daily;
    totals.hourly = hourly;
    totals.models = models;
    Ok(totals)
}

fn period<'a>(periods: &'a mut Vec<UsagePeriod>, key: &str) -> &'a mut UsagePeriod {
    let at = periods
        .iter()
        .position(|period| period.key == key)
        .unwrap_or_else(|| {
            periods.push(UsagePeriod {
                key: key.to_owned(),
                cost_usd: 0.0,
                tokens: 0,
                providers: Vec::new(),
            });
            periods.len() - 1
        });
    &mut periods[at]
}

/// Adds `bucket` to its model, keyed by provider and model as `mergeUsage` does.
fn model_usage(models: &mut Vec<ModelUsage>, bucket: &RawBucket) {
    let at = models
        .iter()
        .position(|model| model.provider == bucket.provider && model.model == bucket.model)
        .unwrap_or_else(|| {
            models.push(ModelUsage {
                provider: bucket.provider.clone(),
                model: bucket.model.clone(),
                cost_usd: 0.0,
                tokens: 0,
                records: 0,
                unpriced_records: 0,
            });
            models.len() - 1
        });
    let model = &mut models[at];
    model.cost_usd += bucket.cost_usd;
    model.tokens += bucket.tokens();
    model.records += bucket.records;
    model.unpriced_records += bucket.unpriced_records;
}

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;

fn utc_day(millis: i64) -> String {
    DateTimeUtc::from_epoch_millis(millis)
        .map(|instant| instant.to_iso_string()[..10].to_owned())
        .unwrap_or_default()
}

/// The UTC days (`YYYY-MM-DD`) a `days`-day window ending at `now_ms` covers.
#[must_use]
pub fn usage_days(now_ms: i64, days: u16) -> (String, String) {
    let window = UsageWindow::new(days, now_ms);
    (window.since_day, window.until_day)
}

/// The window a period reads (`makeWindow`): the UTC days it covers and, for the past 24 hours,
/// the rolling hour buckets it charts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageWindow {
    /// Its first day.
    pub since_day: String,
    /// Its last day.
    pub until_day: String,
    /// Every day from `since_day` to `until_day`, the chart's columns by day.
    pub days: Vec<String>,
    /// The start of each hour, in Unix milliseconds, when the window reads by hour.
    pub hours: Vec<i64>,
}

impl UsageWindow {
    /// The `days`-day window ending at `now_ms`; one day reads the past 24 hours by hour.
    #[must_use]
    pub fn new(days: u16, now_ms: i64) -> Self {
        let (since, hours) = if days <= 1 {
            let until = now_ms.div_euclid(60_000) * 60_000;
            let since = until - 24 * HOUR_MS;
            (since, (0..24).map(|hour| since + hour * HOUR_MS).collect())
        } else {
            (now_ms - i64::from(days - 1) * DAY_MS, Vec::new())
        };
        let mut every = Vec::new();
        let mut at = since;
        while utc_day(at) <= utc_day(now_ms) {
            every.push(utc_day(at));
            at += DAY_MS;
        }
        Self {
            since_day: utc_day(since),
            until_day: utc_day(now_ms),
            days: every,
            hours,
        }
    }

    /// The `server.getUsageSummary` payload; a refresh waits for a fresh scan.
    #[must_use]
    pub fn payload(&self, refresh: bool) -> Value {
        let mut payload = json!({
            "sinceDay": self.since_day,
            "untilDay": self.until_day,
            "timeZone": "UTC",
            "provisional": !refresh,
        });
        if let (Some(first), Some(last)) = (self.hours.first(), self.hours.last()) {
            let iso = |millis: i64| {
                DateTimeUtc::from_epoch_millis(millis)
                    .map(DateTimeUtc::to_iso_string)
                    .unwrap_or_default()
            };
            payload["resolution"] = json!("hour");
            payload["sinceTime"] = json!(iso(*first));
            payload["untilTime"] = json!(iso(last + HOUR_MS));
        }
        payload
    }
}

/// The `server.getUsageSummary` payload for the window; a refresh waits for a fresh scan.
#[must_use]
pub fn usage_payload(days: u16, now_ms: i64, refresh: bool) -> Value {
    UsageWindow::new(days, now_ms).payload(refresh)
}

/// What the Usage view shows from the server.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageReport {
    /// The providers' limits.
    pub limits: Vec<ProviderLimits>,
    /// The window's totals; older servers have none.
    pub totals: Fetched<UsageTotals>,
    /// The window the totals cover.
    pub window: UsageWindow,
}

/// What the usage fetch read from the server: the providers, their limit sources, and the
/// window's totals.
struct UsageInputs {
    /// The provider snapshots.
    providers: Vec<Value>,
    /// The config's `usageLimitSources`.
    usage_limit_sources: Value,
    /// The window the totals cover.
    window: UsageWindow,
    /// The usage summary, or why it failed.
    summary: Result<Value, ClientError>,
}

/// The providers' limits and the window's usage; `refresh` probes the limits again first.
pub async fn load_usage(
    client: &T3Client,
    days: u16,
    now_ms: i64,
    refresh: bool,
) -> Fetched<UsageReport> {
    match usage_inputs(client, days, now_ms, refresh).await {
        Err(error) => Fetched::from_result(Err(error)),
        Ok(inputs) => Fetched::Ready(UsageReport {
            limits: provider_limits(&inputs.providers),
            totals: Fetched::from_result(
                inputs
                    .summary
                    .and_then(|value| decode_usage_summary(&value)),
            ),
            window: inputs.window,
        }),
    }
}

/// The usage report plus the pooled limit data the server's usage-limit sources carry.
/// [`UsageReport`] itself stays as it is: the Rune client builds it with exactly its three
/// fields, and this wave cannot edit that crate.
#[derive(Debug, Clone, PartialEq)]
pub struct PooledUsageReport {
    /// The providers' limits, totals and window.
    pub report: UsageReport,
    /// The usage-limit sources the server config carries.
    pub usage_limit_sources: Vec<UsageLimitSourceSnapshot>,
    /// The pooled accounts and windows, by driver.
    pub limit_pools: Vec<LimitPool>,
    /// The HTTP quota sources worth showing.
    pub http_quota_sources: Vec<HttpQuotaSource>,
    /// The providers' external usage dashboards.
    pub external_usage_links: Vec<ExternalUsageLink>,
}

/// As [`load_usage`], with the pooled limit accounts, pools, quota sources and external links
/// the usage-limit sources carry.
pub async fn load_usage_pooled(
    client: &T3Client,
    days: u16,
    now_ms: i64,
    refresh: bool,
) -> Fetched<PooledUsageReport> {
    match usage_inputs(client, days, now_ms, refresh).await {
        Err(error) => Fetched::from_result(Err(error)),
        Ok(inputs) => {
            let sources = decode_usage_limit_sources(Some(&inputs.usage_limit_sources));
            Fetched::Ready(PooledUsageReport {
                report: UsageReport {
                    limits: provider_limits(&inputs.providers),
                    totals: Fetched::from_result(
                        inputs
                            .summary
                            .and_then(|value| decode_usage_summary(&value)),
                    ),
                    window: inputs.window,
                },
                usage_limit_sources: sources.clone(),
                limit_pools: collect_limit_pools(&collect_limit_accounts(
                    &inputs.providers,
                    &sources,
                )),
                http_quota_sources: collect_http_quota_sources(&sources),
                external_usage_links: collect_external_usage_links(&inputs.providers),
            })
        }
    }
}

/// Refreshes the limits when asked, then reads the config and the usage summary.
async fn usage_inputs(
    client: &T3Client,
    days: u16,
    now_ms: i64,
    refresh: bool,
) -> Result<UsageInputs, ClientError> {
    if refresh
        && let Err(error) = client
            .connection()
            .call(
                "server.refreshProviders",
                json!({ "limitsOnly": true, "fresh": true }),
            )
            .await
    {
        tracing::debug!(%error, "the limits refresh failed; showing the last ones");
    }
    let config = client
        .connection()
        .call("server.getConfig", json!({}))
        .await?;
    let providers = config
        .get("providers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let usage_limit_sources = config
        .get("usageLimitSources")
        .cloned()
        .unwrap_or(Value::Null);
    let window = UsageWindow::new(days, now_ms);
    let summary = client
        .connection()
        .call("server.getUsageSummary", window.payload(refresh))
        .await;
    Ok(UsageInputs {
        providers,
        usage_limit_sources,
        window,
        summary,
    })
}

/// The threads linked to each pull request and issue, the most recently updated one per link.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadLinks {
    pull_requests: HashMap<String, (i64, String)>,
    issues: HashMap<String, (i64, String)>,
}

impl ThreadLinks {
    /// The thread linked to `entry`.
    #[must_use]
    pub fn pull_request(&self, entry: &PullRequestEntry) -> Option<&str> {
        self.pull_requests
            .get(&entry.link_key())
            .map(|(_, thread)| thread.as_str())
    }

    /// The thread linked to `entry`.
    #[must_use]
    pub fn issue(&self, entry: &IssueEntry) -> Option<&str> {
        self.issues
            .get(&entry.link_key())
            .map(|(_, thread)| thread.as_str())
    }
}

fn link(links: &mut HashMap<String, (i64, String)>, key: String, updated: i64, thread: &str) {
    let newer = links.get(&key).is_none_or(|(seen, _)| updated > *seen);
    if newer {
        links.insert(key, (updated, thread.to_owned()));
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// Indexes the active threads' linked pull requests (`pullRequests`, `linkedPullRequest`) and
/// issues.
#[must_use]
pub fn thread_links(store: &ClientStore) -> ThreadLinks {
    let mut links = ThreadLinks::default();
    for thread in store.threads() {
        let updated = thread.updated_at.epoch_millis();
        let id = thread.id.to_string();
        for pull_request in thread.pull_requests.iter().flatten().flatten() {
            if let (Some(repository), Some(number)) = (
                text(pull_request, "repository"),
                pull_request.get("number").and_then(Value::as_u64),
            ) {
                link(
                    &mut links.pull_requests,
                    pull_request_key(repository, number),
                    updated,
                    &id,
                );
            }
        }
        if let Some(linked) = thread.linked_pull_request.as_ref().and_then(Option::as_ref)
            && let (Some(repository), Some(number)) = (
                linked.get("repository").and_then(Value::as_str),
                linked.get("number").and_then(Value::as_u64),
            )
        {
            link(
                &mut links.pull_requests,
                pull_request_key(repository, number),
                updated,
                &id,
            );
        }
        for issue in thread.issues.iter().flatten().flatten() {
            if let (Some(tracker), Some(scope), Some(key)) = (
                text(issue, "tracker"),
                text(issue, "scope"),
                text(issue, "key"),
            ) {
                link(
                    &mut links.issues,
                    issue_key(tracker, scope, key),
                    updated,
                    &id,
                );
            }
        }
    }
    links
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures_util::{SinkExt as _, StreamExt as _};
    use t3_rpc::codec::{CauseEncoded, ExitEncoded, Message, decode_from_client, encode_message};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::*;
    use crate::auth::ServerEndpoint;
    use crate::rpc::RpcConnection;
    use crate::test_fixtures::{project_json, snapshot, thread_json};
    use crate::wire::ShellStreamItem;

    /// `pullRequests.list` as a TS Nightly server answers it for two GitHub repositories and an
    /// unconfigured GitLab host, with fields this client does not read and one row it cannot.
    fn nightly_pull_requests() -> Value {
        json!({
            "viewers": { "GitHub.com": "T3dotgg" },
            "providers": [
                { "host": "github.com", "kind": "github", "searchesOnHost": true,
                  "actions": ["merge", "close"], "projectCount": 2, "configured": true,
                  "detail": null },
                { "host": "gitlab.example.com", "kind": "gitlab", "searchesOnHost": false,
                  "projectCount": 1, "configured": false, "detail": "glab is not installed" }
            ],
            "entries": [
                { "provider": "github", "host": "github.com", "projectId": "p1",
                  "projectTitle": "t3code", "repository": "pingdotgg/t3code", "number": 48852,
                  "title": "fix(web,mobile): show running subagents badge while thread is Working",
                  "url": "https://github.com/pingdotgg/t3code/pull/48852",
                  "author": { "login": "juliusmarminge", "name": "Julius", "avatarUrl": null },
                  "headBranch": "julius/subagents-badge", "baseBranch": "main",
                  "state": "merged", "isDraft": false, "mergeability": "unknown",
                  "additions": 120, "deletions": 14,
                  "createdAt": "2026-12-06T10:00:00.000Z", "updatedAt": "2026-12-07T18:30:00.000Z",
                  "observedAt": 1_765_132_200_000.0_f64, "viewerReviewRequested": false,
                  "labels": [{ "name": "web", "color": "1d76db", "description": null }],
                  "reviewDecision": "approved", "checksState": "passing" },
                { "provider": "github", "host": "github.com", "projectId": "p1",
                  "projectTitle": "t3code", "repository": "pingdotgg/t3code", "number": 49701,
                  "title": "feat(rust): native pull requests view",
                  "url": "https://github.com/pingdotgg/t3code/pull/49701",
                  "author": null, "headBranch": "feat/rust-prs", "baseBranch": "main",
                  "state": "open", "isDraft": true, "mergeability": "conflicting",
                  "rebaseRequired": true, "additions": 0, "deletions": 0,
                  "createdAt": "2026-12-08T08:00:00.000Z", "updatedAt": "2026-12-08T09:15:00.000Z",
                  "viewerReviewRequested": true,
                  "labels": [{ "name": "bug", "color": "d73a4a" }, { "name": 7 }],
                  "reviewDecision": "review-required", "checksState": "failing",
                  "visibility": "private",
                  "stack": { "number": 49700, "position": 2, "size": 3, "base": "main" } },
                { "provider": "github", "host": "github.com", "projectId": "p2",
                  "projectTitle": "docs", "repository": "pingdotgg/docs", "number": 12,
                  "title": "docs: usage limits", "url": "https://github.com/pingdotgg/docs/pull/12",
                  "author": { "login": "t3dotgg", "name": null, "avatarUrl": null },
                  "headBranch": "usage", "baseBranch": "main", "state": "open",
                  "isDraft": false, "mergeability": "mergeable", "additions": 3, "deletions": 1,
                  "createdAt": "2026-12-01T10:00:00.000Z", "updatedAt": "2026-12-02T10:00:00.000Z",
                  "viewerReviewRequested": false, "labels": [], "checksState": "queued" },
                { "repository": "pingdotgg/t3code", "number": "not a number" }
            ],
            "errors": [{ "projectId": "p3", "projectTitle": "mobile",
                         "message": "gh auth token expired", "reason": "authentication" }],
            "truncated": true,
            "nextCursors": { "github.com/pingdotgg/t3code": "Y3Vyc29yOjI=" }
        })
    }

    #[test]
    fn a_nightly_pull_request_listing_decodes_newest_first() {
        let list = decode_pull_requests(&nightly_pull_requests()).expect("decodes");
        let numbers: Vec<u64> = list.entries.iter().map(|entry| entry.number).collect();
        assert_eq!(
            numbers,
            [49701, 48852, 12],
            "newest first, the unreadable row skipped"
        );
        let draft = &list.entries[0];
        assert_eq!(draft.state, PullRequestState::Open);
        assert!(draft.is_draft && draft.viewer_review_requested);
        assert_eq!(draft.mergeability, Mergeability::Conflicting);
        assert_eq!(draft.author, None);
        assert_eq!(draft.checks_state, Some(ChecksState::Failing));
        assert_eq!(draft.review_decision, Some(ReviewDecision::ReviewRequired));
        assert_eq!(
            draft.labels,
            [Label {
                name: "bug".into(),
                color: Some("d73a4a".into())
            }],
            "a label this client cannot read is skipped, not the row"
        );
        let merged = &list.entries[1];
        assert_eq!(merged.state, PullRequestState::Merged);
        assert_eq!(merged.review_decision, Some(ReviewDecision::Approved));
        assert_eq!(
            merged.author.as_ref().map(|author| author.login.as_str()),
            Some("juliusmarminge")
        );
        assert_eq!(
            merged.updated_at,
            DateTimeUtc::parse("2026-12-07T18:30:00.000Z")
                .ok()
                .map(DateTimeUtc::epoch_millis)
        );
        assert_eq!(merged.link_key(), "pingdotgg/t3code#48852");
        assert_eq!(
            list.entries[2].checks_state,
            Some(ChecksState::Unknown),
            "a future state"
        );
        assert!(list.truncated);
        assert_eq!(list.errors[0].message, "gh auth token expired");
        assert_eq!(list.hosts.len(), 2);
        assert!(!list.hosts[1].configured);
        assert_eq!(
            list.hosts[1].detail.as_deref(),
            Some("glab is not installed")
        );
        assert_eq!(list.hosts[1].tracker, "gitlab");
        let rows: Vec<&PullRequestEntry> = list.entries.iter().collect();
        let groups: Vec<(PullRequestGroup, Vec<u64>)> = list
            .groups(&rows)
            .into_iter()
            .map(|(group, rows)| (group, rows.iter().map(|entry| entry.number).collect()))
            .collect();
        assert_eq!(
            groups,
            [
                (PullRequestGroup::Authored, vec![12]),
                (PullRequestGroup::ReviewRequested, vec![49701]),
                (PullRequestGroup::Others, vec![48852]),
            ],
            "the viewer matches the host and login whatever their case"
        );
    }

    #[test]
    fn a_nightly_issue_listing_decodes_states_labels_and_assignees() {
        let list = decode_issues(&json!({
            "viewers": {},
            "trackers": [{ "tracker": "github", "host": "github.com", "projectCount": 1,
                           "capabilities": null, "configured": true, "detail": null }],
            "entries": [
                { "tracker": "github", "host": "github.com", "scope": "pingdotgg/t3code",
                  "key": "4120", "displayKey": "#4120", "title": "Usage view shows stale limits",
                  "url": "https://github.com/pingdotgg/t3code/issues/4120",
                  "author": { "login": "octocat", "name": "Mona", "avatarUrl": null },
                  "state": { "category": "open", "name": "Open" },
                  "createdAt": "2026-12-01T10:00:00.000Z", "updatedAt": "2026-12-08T07:00:00.000Z",
                  "closedAt": null,
                  "assignees": [{ "login": "juliusmarminge", "name": null, "avatarUrl": null }],
                  "labels": [{ "name": "bug", "color": "d73a4a" }, { "name": "usage", "color": null }],
                  "commentCount": 4, "projectId": "p1", "projectTitle": "t3code" },
                { "tracker": "linear", "host": "linear.app", "scope": "ENG", "key": "ENG-88",
                  "displayKey": "ENG-88", "title": "Ship the native issues list",
                  "url": "https://linear.app/t3/issue/ENG-88", "author": null,
                  "state": { "category": "closed", "name": "Done", "closeReason": "completed" },
                  "createdAt": "2026-11-20T10:00:00.000Z", "updatedAt": "2026-12-05T07:00:00.000Z",
                  "closedAt": "2026-12-05T07:00:00.000Z", "assignees": [], "labels": [],
                  "commentCount": 0, "projectId": "p1", "projectTitle": "t3code" },
                { "tracker": "github", "host": "github.com", "scope": "pingdotgg/t3code",
                  "key": "3999", "displayKey": "#3999", "title": "Dark mode for the terminal",
                  "url": "https://github.com/pingdotgg/t3code/issues/3999", "author": null,
                  "state": { "category": "closed", "name": "Closed as not planned",
                             "closeReason": "not_planned" },
                  "createdAt": "2026-10-01T10:00:00.000Z", "updatedAt": "2026-12-06T07:00:00.000Z",
                  "closedAt": "2026-12-06T07:00:00.000Z", "assignees": [], "labels": [],
                  "commentCount": 1, "projectId": "p1", "projectTitle": "t3code" },
                { "title": "missing everything else" }
            ],
            "errors": [],
            "nextCursors": {}
        }))
        .expect("decodes");
        let keys: Vec<&str> = list
            .entries
            .iter()
            .map(|entry| entry.display_key.as_str())
            .collect();
        assert_eq!(keys, ["#4120", "#3999", "ENG-88"], "newest first");
        let open = &list.entries[0];
        assert_eq!(open.state.category, IssueCategory::Open);
        assert_eq!(open.labels.len(), 2);
        assert_eq!(open.assignees[0].login, "juliusmarminge");
        assert_eq!(open.comment_count, 4);
        assert_eq!(open.link_key(), "github/pingdotgg/t3code#4120");
        assert!(
            list.entries[1].state.closed_undone(),
            "not planned is not done"
        );
        assert!(!list.entries[2].state.closed_undone(), "completed is done");
        assert_eq!(list.trackers[0].host, "github.com");
        let rows: Vec<&IssueEntry> = list.entries.iter().collect();
        let groups = list.groups(&rows);
        let shape: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|group| {
                let keys = group
                    .rows
                    .iter()
                    .map(|row| row.display_key.as_str())
                    .collect();
                (group.tracker.tracker.as_str(), keys)
            })
            .collect();
        assert_eq!(
            shape,
            [
                ("github", vec!["#4120", "#3999"]),
                ("linear", vec!["ENG-88"])
            ],
            "a tracker the listing did not name still gets its section"
        );
    }

    #[test]
    fn every_ts_golden_sample_decodes() {
        let golden = t3_parity_harness::load_golden_json("contracts/generated_schemas.json");
        let samples = |schema: &str| -> Vec<Value> {
            golden["schemas"][format!("packages/contracts/src/{schema}")]["valid"]
                .as_array()
                .map(|samples| {
                    samples
                        .iter()
                        .filter_map(|sample| sample["out"].as_str())
                        .map(|out| serde_json::from_str(out).expect("a json sample"))
                        .collect()
                })
                .unwrap_or_default()
        };
        let pull_requests = samples("pullRequest.ts#PullRequestListResult");
        let issues = samples("issue.ts#IssueListResult");
        let usage = samples("usage.ts#UsageSummary");
        let limits = samples("providerUsageLimits.ts#ServerProviderUsageLimits");
        assert!(!pull_requests.is_empty() && !issues.is_empty() && !usage.is_empty());
        for sample in &pull_requests {
            decode_pull_requests(sample).unwrap_or_else(|error| panic!("{sample}: {error}"));
        }
        for sample in &issues {
            decode_issues(sample).unwrap_or_else(|error| panic!("{sample}: {error}"));
        }
        for sample in &usage {
            decode_usage_summary(sample).unwrap_or_else(|error| panic!("{sample}: {error}"));
        }
        for sample in limits {
            let provider = json!({ "instanceId": "claudeAgent", "driver": "claudeAgent",
                                   "enabled": true, "usageLimits": sample });
            assert_eq!(provider_limits(&[provider]).len(), 1, "{sample}");
        }
    }

    #[test]
    fn empty_and_broken_answers_read_as_empty_views_or_one_failure() {
        assert_eq!(
            decode_pull_requests(&json!({})).expect("empty"),
            PullRequestList::default()
        );
        assert_eq!(
            decode_issues(&json!({ "entries": null })).expect("null"),
            IssueList::default()
        );
        assert_eq!(
            decode_usage_summary(&json!({})).expect("empty"),
            UsageTotals::default()
        );
        assert!(decode_pull_requests(&Value::Null).is_err());
        assert!(decode_issues(&json!([])).is_err());
        let unsupported = ClientError::Defect {
            method: "pullRequests.list".into(),
            defect: json!("RPC method pullRequests.list is not served by this server yet."),
        };
        assert_eq!(
            Fetched::<()>::from_result(Err(unsupported)),
            Fetched::Unsupported
        );
        let unknown = ClientError::Defect {
            method: "issues.list".into(),
            defect: json!("Unknown request tag: issues.list"),
        };
        assert_eq!(
            Fetched::<()>::from_result(Err(unknown)),
            Fetched::Unsupported
        );
        let refused = ClientError::Failed {
            method: "issues.list".into(),
            error: json!({ "_tag": "EnvironmentAuthorizationError",
                           "message": "This session cannot read issues." }),
        };
        assert_eq!(
            Fetched::<()>::from_result(Err(refused)),
            Fetched::Failed("This session cannot read issues.".into())
        );
        assert_eq!(
            Fetched::<()>::from_result(Err(ClientError::Closed)),
            Fetched::Failed("the connection closed".into())
        );
    }

    fn providers() -> Vec<Value> {
        json!([
            { "instanceId": "claudeAgent", "driver": "claudeAgent", "displayName": "Claude",
              "enabled": true, "installed": true, "status": "ready",
              "usageLimits": {
                  "checkedAt": "2026-12-08T10:00:00.000Z",
                  "windows": [
                      { "id": "session", "kind": "session", "label": "5h limit",
                        "usedPercent": 63.4, "resetsAt": "2026-12-08T12:05:00.000Z",
                        "windowDurationMins": 300 },
                      { "id": "weekly", "kind": "weekly", "label": "Weekly", "usedPercent": 12,
                        "resetsAt": "2026-12-11T10:00:00.000Z" },
                      { "id": "broken", "label": "No percentage" }
                  ] } },
            { "instanceId": "codex", "driver": "codex", "enabled": true,
              "usageLimits": { "checkedAt": "2026-12-08T10:00:00.000Z", "windows": [],
                               "needsUsageAccess": true } },
            { "instanceId": "cursor", "driver": "cursor", "enabled": false,
              "usageLimits": { "checkedAt": "2026-12-08T10:00:00.000Z",
                               "windows": [{ "id": "m", "label": "Monthly", "usedPercent": 5 }] } },
            { "instanceId": "opencode", "driver": "opencode", "enabled": true },
            { "instanceId": "grok", "driver": "grok", "enabled": true,
              "usageLimits": { "checkedAt": "2026-12-08T10:00:00.000Z", "windows": [],
                               "unavailable": { "reason": "unsupported" } } }
        ])
        .as_array()
        .cloned()
        .unwrap_or_default()
    }

    #[test]
    fn provider_limits_keep_enabled_reporting_providers_with_their_windows() {
        let now = DateTimeUtc::parse("2026-12-08T10:00:00.000Z")
            .expect("an instant")
            .epoch_millis();
        let limits = provider_limits(&providers());
        let ids: Vec<&str> = limits
            .iter()
            .map(|limit| limit.provider.instance_id.as_str())
            .collect();
        assert_eq!(ids, ["claudeAgent", "codex", "grok"]);
        let claude = &limits[0];
        assert_eq!(claude.note, None);
        assert_eq!(
            claude.windows.len(),
            2,
            "a window without a percentage is skipped"
        );
        assert_eq!(claude.windows[0].remaining_percent(), 37);
        assert_eq!(
            claude.windows[0].resets_in(now).as_deref(),
            Some("Resets in 2h 5m")
        );
        assert_eq!(claude.windows[1].remaining_percent(), 88);
        assert_eq!(
            claude.windows[1].resets_in(now).as_deref(),
            Some("Resets in 3d")
        );
        assert_eq!(
            claude.windows[1].resets_in(now + 4 * 86_400_000),
            None,
            "passed"
        );
        assert_eq!(
            limits[1].note.as_deref(),
            Some("Allow usage access to read this provider's limits.")
        );
        assert_eq!(
            limits[2].note.as_deref(),
            Some("This provider does not report limits.")
        );
    }

    #[test]
    fn a_usage_summary_totals_its_buckets_by_provider() {
        let totals = decode_usage_summary(&json!({
            "contractVersion": 6, "readAt": "2026-12-08T10:00:00.000Z", "timeZone": "UTC",
            "sinceDay": "2026-12-02", "untilDay": "2026-12-08",
            "buckets": [
                { "day": "2026-12-07", "provider": "claude", "model": "claude-opus-5-5",
                  "totals": { "uncachedInputTokens": 1000, "cachedInputTokens": 9000,
                              "cacheCreationTokens": 500, "outputTokens": 2000,
                              "reasoningTokens": 800 },
                  "costUsd": 1.25, "cacheSavingsUsd": 0.5, "costSource": "modelPriced",
                  "records": 10, "unpricedRecords": 0, "sessions": 2 },
                { "day": "2026-12-08", "provider": "claude", "model": "claude-sonnet-5-5",
                  "totals": { "uncachedInputTokens": 100, "cachedInputTokens": 0,
                              "cacheCreationTokens": 0, "outputTokens": 400,
                              "reasoningTokens": 0 },
                  "costUsd": 0.25, "cacheSavingsUsd": 0.0, "costSource": "modelPriced",
                  "records": 2, "unpricedRecords": 0, "sessions": 1 },
                { "day": "2026-12-08", "provider": "codex", "model": "gpt-6",
                  "totals": { "uncachedInputTokens": 50_000, "cachedInputTokens": 0,
                              "cacheCreationTokens": 0, "outputTokens": 5000,
                              "reasoningTokens": 0 },
                  "costUsd": 0.75, "cacheSavingsUsd": 0.0, "costSource": "providerReported",
                  "records": 4, "unpricedRecords": 0, "sessions": 1 },
                { "day": "2026-12-08", "provider": "claude" }
            ],
            "sources": [
                { "fingerprint": {}, "status": "ok", "scannedFiles": 4, "skippedFiles": 0,
                  "malformedRecords": 0, "distinctSessions": 3, "message": null },
                { "fingerprint": {}, "status": "ok", "scannedFiles": 1, "skippedFiles": 0,
                  "malformedRecords": 0, "distinctSessions": 1, "message": null,
                  "refreshing": true }
            ],
            "pricing": { "status": "cached", "source": "models.dev", "fetchedAt": null,
                         "knownModels": 412 },
            "scanDurationMs": 84,
            "accessRequests": [{ "instanceId": "cursor", "driver": "cursor",
                                 "provider": "cursor", "paths": [] }]
        }))
        .expect("decodes");
        assert_eq!(totals.tokens, 12_500 + 500 + 55_000);
        assert_eq!(totals.cached_input, 9000);
        assert_eq!(totals.uncached_input, 1500 + 100 + 50_000);
        assert_eq!(totals.cache_write, 500);
        assert_eq!(totals.output, 7400);
        assert!((totals.cost_usd - 2.25).abs() < 1e-9);
        assert!((totals.cache_savings_usd - 0.5).abs() < 1e-9);
        assert_eq!(
            totals.sessions, 4,
            "distinct sessions come from the sources"
        );
        assert!(totals.refreshing);
        assert_eq!(totals.access_requests, 1);
        let shares: Vec<(&str, u64)> = totals
            .providers
            .iter()
            .map(|share| (share.provider.as_str(), share.tokens))
            .collect();
        assert_eq!(
            totals.providers[0].sessions, 0,
            "a source without a fingerprint counts for no provider"
        );
        assert_eq!(
            shares,
            [("claude", 13_000), ("codex", 55_000)],
            "costliest first"
        );
    }

    #[test]
    fn a_usage_summary_decodes_its_days_hours_and_models() {
        let bucket = |day: &str, hour: Option<&str>, provider: &str, model: &str, cost: f64| {
            let mut bucket = json!({
                "day": day, "provider": provider, "model": model,
                "totals": { "uncachedInputTokens": 100, "cachedInputTokens": 200,
                            "cacheCreationTokens": 50, "outputTokens": 25, "reasoningTokens": 5 },
                "costUsd": cost, "cacheSavingsUsd": 0.0, "costSource": "modelPriced",
                "records": 2, "unpricedRecords": if cost == 0.0 { 2 } else { 0 }, "sessions": 1
            });
            if let Some(hour) = hour {
                bucket["hourStart"] = json!(hour);
            }
            bucket
        };
        let totals = decode_usage_summary(&json!({
            "buckets": [
                bucket("2026-12-08", Some("2026-12-08T10:39:00.000Z"), "codex", "gpt-6", 2.0),
                bucket("2026-12-07", Some("2026-12-07T23:39:00.000Z"), "claude", "opus", 5.0),
                bucket("2026-12-08", Some("2026-12-08T10:39:00Z"), "claude", "opus", 1.0),
                bucket("2026-12-08", None, "claude", "local-llm", 0.0),
                {
                    "day": "2026-12-06", "provider": "codex", "model": "gpt-6",
                    "totals": { "uncachedInputTokens": 0, "cachedInputTokens": 0,
                                "cacheCreationTokens": 0, "outputTokens": 0, "reasoningTokens": 0 },
                    "costUsd": 4.0, "cacheSavingsUsd": 0.0, "costSource": "modelPriced",
                    "categoryCostUsd": { "input": 1.0, "cacheRead": 0.5, "cacheWrite": 0.25,
                                         "output": 1.25 },
                    "records": 1, "unpricedRecords": 0, "sessions": 1
                },
                { "day": "2026-12-08", "provider": "claude", "totals": "garbled" }
            ],
            "sources": []
        }))
        .expect("usage");
        let days: Vec<(&str, u64)> = totals
            .daily
            .iter()
            .map(|day| (day.key.as_str(), day.tokens))
            .collect();
        assert_eq!(
            days,
            [
                ("2026-12-06", 0),
                ("2026-12-07", 375),
                ("2026-12-08", 1_125)
            ],
            "oldest first; the garbled bucket is skipped"
        );
        assert!((totals.category_cost.output - 1.25).abs() < 1e-9);
        assert!(
            (totals.unsplit_cost() - 9.0).abs() < 1e-9,
            "buckets without a split count as unsplit: {}",
            totals.unsplit_cost()
        );
        let today = &totals.daily[2];
        assert!((today.cost_usd - 3.0).abs() < 1e-9);
        assert_eq!(today.of("claude").map(|share| share.tokens), Some(750));
        assert!(
            today
                .of("codex")
                .is_some_and(|share| (share.cost_usd - 2.0).abs() < 1e-9)
        );
        assert_eq!(
            totals.hourly.len(),
            2,
            "two spellings of one instant are one hour"
        );
        assert_eq!(totals.hourly[1].tokens, 750);
        let models: Vec<(&str, &str, u64, bool)> = totals
            .models
            .iter()
            .map(|model| {
                (
                    model.provider.as_str(),
                    model.model.as_str(),
                    model.tokens,
                    model.cost_unknown(),
                )
            })
            .collect();
        assert_eq!(
            models,
            [
                ("claude", "opus", 750, false),
                ("codex", "gpt-6", 375, false),
                ("claude", "local-llm", 375, true),
            ],
            "costliest first, keyed by provider and model"
        );
    }

    #[test]
    fn the_usage_window_counts_utc_days_back_from_today() {
        let now = DateTimeUtc::parse("2026-12-08T23:59:00.000Z")
            .expect("an instant")
            .epoch_millis();
        assert_eq!(
            usage_days(now, 1),
            ("2026-12-07".into(), "2026-12-08".into()),
            "the past 24 hours reach into yesterday"
        );
        assert_eq!(
            usage_days(now, 7),
            ("2026-12-02".into(), "2026-12-08".into())
        );
        assert_eq!(
            usage_payload(30, now, true),
            json!({ "sinceDay": "2026-11-09", "untilDay": "2026-12-08", "timeZone": "UTC",
                    "provisional": false })
        );
        let week = UsageWindow::new(7, now);
        assert_eq!(week.days.len(), 7);
        assert_eq!(week.days.first().map(String::as_str), Some("2026-12-02"));
        assert!(week.hours.is_empty(), "a week reads by day");
        let day = UsageWindow::new(1, now + 30_000);
        assert_eq!(day.hours.len(), 24, "rolling hour buckets");
        assert_eq!(day.days, ["2026-12-07", "2026-12-08"]);
        assert_eq!(
            day.payload(false),
            json!({ "sinceDay": "2026-12-07", "untilDay": "2026-12-08", "timeZone": "UTC",
                    "provisional": true, "resolution": "hour",
                    "sinceTime": "2026-12-07T23:59:00.000Z",
                    "untilTime": "2026-12-08T23:59:00.000Z" }),
            "makeWindow's hour window, floored to the minute"
        );
        assert_eq!(
            pull_requests_payload(PullRequestStateFilter::Merged),
            json!({ "state": "merged", "limit": 50 })
        );
        assert_eq!(
            issues_payload(IssueStateFilter::All, IssueSort::Updated, &[]),
            json!({ "state": "all", "limit": 50 })
        );
        assert_eq!(
            issues_payload(
                IssueStateFilter::Open,
                IssueSort::Created,
                &["p2".to_owned()]
            ),
            json!({ "state": "open", "excludeProjectIds": ["p2"], "limit": 50, "sort": "created" }),
            "a hidden project and the Newest order ride the wire"
        );
    }

    #[test]
    fn a_feed_keeps_only_the_newest_reads_answer_and_wakes_once() {
        let feed = Feed::<u8>::default();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wake: Wake = {
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        };
        let old = feed.ask(Some(Arc::clone(&wake)));
        let new = feed.ask(Some(wake));
        assert_ne!(old, new);
        assert!(!old.is_current() && new.is_current());
        assert!(feed.is_pending());
        old.answer(Fetched::Ready(1));
        assert_eq!(feed.take(), None, "a superseded read lands nowhere");
        assert_eq!(wakes.load(Ordering::SeqCst), 0);
        assert!(feed.is_pending(), "still waiting on the newest read");
        new.answer(Fetched::Ready(2));
        assert!(!feed.is_pending());
        assert_eq!(feed.take(), Some(Fetched::Ready(2)));
        assert_eq!(feed.take(), None, "taken once");
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        let offline = UtilityRequest::Issues {
            state: IssueStateFilter::Open,
            sort: IssueSort::Updated,
            hidden_projects: Vec::new(),
            ticket: Feed::<IssueList>::default().ask(None),
        };
        offline.refuse("Not connected.");
        if let UtilityRequest::Issues { ticket, .. } = offline {
            assert_eq!(
                ticket.feed.take(),
                Some(Fetched::Failed("Not connected.".into()))
            );
        }
    }

    /// A server that answers each request with the next of `exits`, recording what it was asked.
    async fn fake_server(
        exits: Vec<ExitEncoded>,
    ) -> (T3Client, tokio::task::JoinHandle<Vec<(String, Value)>>) {
        let (client_io, server_io) = tokio::io::duplex(1 << 16);
        let server = tokio::spawn(async move {
            let mut socket = WebSocketStream::from_raw_socket(server_io, Role::Server, None).await;
            let mut asked = Vec::new();
            for exit in exits {
                let (id, tag, payload) = loop {
                    let frame = socket.next().await.expect("a frame").expect("readable");
                    let Ok(text) = frame.into_text() else {
                        continue;
                    };
                    let messages = decode_from_client(&text).expect("a client frame");
                    if let Some(Message::Request {
                        id, tag, payload, ..
                    }) = messages.into_iter().next()
                    {
                        break (id, tag, payload);
                    }
                };
                asked.push((tag, payload));
                let frame = encode_message(&Message::Exit {
                    request_id: id,
                    exit,
                })
                .expect("encodes");
                socket.send(frame.into()).await.expect("sent");
            }
            asked
        });
        let socket = WebSocketStream::from_raw_socket(client_io, Role::Client, None).await;
        let client = T3Client::from_connection(
            ServerEndpoint::parse("http://127.0.0.1:1").expect("an endpoint"),
            RpcConnection::from_socket(socket),
        );
        (client, server)
    }

    #[tokio::test]
    async fn requests_answer_their_tickets_over_the_wire() {
        let (client, server) = fake_server(vec![
            ExitEncoded::Success {
                value: nightly_pull_requests(),
            },
            ExitEncoded::Failure {
                cause: vec![CauseEncoded::Die {
                    defect: json!("RPC method issues.list is not served by this server yet."),
                }],
            },
            ExitEncoded::Success {
                value: json!({ "providers": [] }),
            },
            ExitEncoded::Success {
                value: json!({ "providers": providers() }),
            },
            ExitEncoded::Failure {
                cause: vec![CauseEncoded::Fail {
                    error: json!({ "_tag": "UsageReadError", "reason": "scanFailed",
                                   "detail": "Could not read ~/.claude" }),
                }],
            },
        ])
        .await;
        let pull_requests = Feed::<PullRequestList>::default();
        UtilityRequest::PullRequests {
            state: PullRequestStateFilter::Open,
            ticket: pull_requests.ask(None),
        }
        .run(&client)
        .await;
        let Some(Fetched::Ready(list)) = pull_requests.take() else {
            panic!("pull requests answered");
        };
        assert_eq!(list.entries.len(), 3);
        let issues = Feed::<IssueList>::default();
        UtilityRequest::Issues {
            state: IssueStateFilter::Closed,
            sort: IssueSort::Updated,
            hidden_projects: Vec::new(),
            ticket: issues.ask(None),
        }
        .run(&client)
        .await;
        assert_eq!(
            issues.take(),
            Some(Fetched::Unsupported),
            "an empty state, not an error"
        );
        let usage = Feed::<UsageReport>::default();
        let now = DateTimeUtc::parse("2026-12-08T10:00:00.000Z")
            .expect("an instant")
            .epoch_millis();
        UtilityRequest::Usage {
            days: 7,
            now_ms: now,
            refresh: true,
            ticket: usage.ask(None),
        }
        .run(&client)
        .await;
        let Some(Fetched::Ready(report)) = usage.take() else {
            panic!("usage answered");
        };
        assert_eq!(report.limits.len(), 3);
        assert_eq!(
            report.totals,
            Fetched::Failed("Could not read ~/.claude".into()),
            "the limits still show when the scan fails"
        );
        let asked = server.await.expect("the fake server answered");
        let tags: Vec<&str> = asked.iter().map(|(tag, _)| tag.as_str()).collect();
        assert_eq!(
            tags,
            [
                "pullRequests.list",
                "issues.list",
                "server.refreshProviders",
                "server.getConfig",
                "server.getUsageSummary"
            ]
        );
        assert_eq!(asked[1].1, json!({ "state": "closed", "limit": 50 }));
        assert_eq!(asked[2].1, json!({ "limitsOnly": true, "fresh": true }));
        assert_eq!(asked[4].1["sinceDay"], json!("2026-12-02"));
    }

    #[tokio::test]
    async fn an_issue_detail_and_a_comment_ride_the_wire_by_their_ref() {
        let detail = json!({
            "tracker": "github", "host": "github.com", "scope": "pingdotgg/t3code", "key": "946",
            "displayKey": "#946", "title": "Sidebar loses its scroll fade",
            "url": "https://github.com/pingdotgg/t3code/issues/946",
            "author": { "login": "octocat", "name": null, "avatarUrl": null },
            "state": { "category": "open", "name": "Open" },
            "createdAt": "2026-11-14T10:00:00.000Z", "updatedAt": "2026-12-08T07:00:00.000Z",
            "closedAt": null, "assignees": [{ "login": "t3dotgg" }],
            "labels": [{ "name": "bug", "color": "d73a4a" }], "commentCount": 2,
            "projectId": "p1", "projectTitle": "t3code", "writable": true,
            "capabilities": { "comment": true, "setState": true },
            "viewerPermissions": { "setState": true, "comment": false, "edit": false,
                                   "labels": false, "assignees": false },
            "states": [], "viewer": "t3dotgg", "body": "## Steps\n\n- open the sidebar",
            "comments": [
                { "id": "c1", "author": null, "body": "Seen on Linux too.",
                  "createdAt": "2026-12-01T09:00:00.000Z", "url": null },
                { "id": 7 }
            ],
            "commentsCursor": null, "events": [], "linkedPullRequests": []
        });
        let (client, server) = fake_server(vec![
            ExitEncoded::Success { value: detail },
            ExitEncoded::Success { value: Value::Null },
        ])
        .await;
        let issue = IssueRef {
            project_id: "p1".into(),
            tracker: "github".into(),
            host: "GitHub.com".into(),
            scope: "pingdotgg/t3code".into(),
            key: "946".into(),
        };
        let details = Feed::<IssueDetail>::default();
        UtilityRequest::IssueDetail {
            issue: issue.clone(),
            refresh: true,
            ticket: details.ask(None),
        }
        .run(&client)
        .await;
        let Some(Fetched::Ready(detail)) = details.take() else {
            panic!("the detail answered");
        };
        assert_eq!(detail.display_key, "#946");
        assert_eq!(detail.created_at, Some(1_794_650_400_000));
        assert_eq!(detail.comments.len(), 1, "an unreadable comment is skipped");
        assert!(
            detail.writable && !detail.can_comment(),
            "the viewer may not comment"
        );
        let comments = Feed::<()>::default();
        UtilityRequest::IssueComment {
            issue,
            body: "On it.".into(),
            ticket: comments.ask(None),
        }
        .run(&client)
        .await;
        assert_eq!(comments.take(), Some(Fetched::Ready(())));
        let asked = server.await.expect("the fake server answered");
        let reference = json!({ "projectId": "p1", "tracker": "github", "host": "github.com",
                                "scope": "pingdotgg/t3code", "key": "946" });
        let mut detail_payload = reference.clone();
        detail_payload["refresh"] = json!(true);
        let mut comment_payload = reference;
        comment_payload["body"] = json!("On it.");
        assert_eq!(
            asked,
            [
                ("issues.detail".to_owned(), detail_payload),
                ("issues.comment".to_owned(), comment_payload)
            ]
        );
    }

    /// `pullRequests.detail` as a TS Nightly server answers it, with fields this client skips.
    fn nightly_pull_request_detail() -> Value {
        json!({
            "provider": "github",
            "capabilities": { "comment": true, "reviewers": { "request": true } },
            "viewerPermissions": { "comment": true, "merge": false },
            "projectId": "p1", "projectTitle": "t3code", "workspaceRoot": "/w/t3code",
            "repository": "pingdotgg/t3code", "number": 49701,
            "title": "feat(rust): native pull requests view",
            "body": "## Summary\n\n- a split view",
            "url": "https://github.com/pingdotgg/t3code/pull/49701",
            "author": { "login": "t3dotgg", "name": "Theo", "avatarUrl": null },
            "state": "open", "isDraft": false, "mergeability": "conflicting",
            "additions": 1204, "deletions": 87, "changedFiles": 14,
            "headBranch": "feat/rust-prs", "baseBranch": "main",
            "createdAt": "2026-12-06T10:00:00.000Z", "updatedAt": "2026-12-08T09:15:00.000Z",
            "mergedAt": null, "closedAt": null,
            "reviewers": [{ "login": "juliusmarminge", "name": null, "avatarUrl": null }, 3],
            "labels": [{ "name": "rust", "color": "dea584" }],
            "checks": [
                { "name": "check", "status": "success", "description": null, "url": null },
                { "name": "test", "status": "pending", "description": null, "url": null }
            ],
            "mergeCapabilities": { "methods": ["squash"] },
            "visibility": "public"
        })
    }

    #[test]
    fn a_nightly_pull_request_detail_decodes_and_takes_its_activity() {
        let detail = decode_pull_request_detail(&nightly_pull_request_detail()).expect("decodes");
        assert_eq!(
            (detail.number, detail.changed_files, detail.additions),
            (49701, 14, 1204)
        );
        assert_eq!(
            (detail.head_branch.as_str(), detail.base_branch.as_str()),
            ("feat/rust-prs", "main")
        );
        assert_eq!(detail.mergeability, Mergeability::Conflicting);
        assert_eq!(
            detail.reviewers.len(),
            1,
            "an unreadable reviewer is skipped"
        );
        assert_eq!(detail.checks_state(), Some(ChecksState::Pending));
        assert!(detail.can_comment());
        assert_eq!(
            detail.created_at,
            DateTimeUtc::parse("2026-12-06T10:00:00.000Z")
                .ok()
                .map(DateTimeUtc::epoch_millis)
        );
        let activity = json!({
            "comments": [
                { "id": "c2", "kind": "review", "author": null, "body": "Looks good.",
                  "createdAt": "2026-12-08T09:00:00.000Z", "url": null, "path": null,
                  "reviewState": "APPROVED" },
                { "id": "c1", "kind": "issue-comment",
                  "author": { "login": "octocat", "name": null, "avatarUrl": null },
                  "body": "Nice.", "createdAt": "2026-12-07T09:00:00.000Z", "url": null,
                  "path": null, "reviewState": null },
                { "kind": "broken" }
            ],
            "commentCount": 5, "commentsTruncated": true, "reviewThreads": []
        });
        let read = detail.clone().with_activity(Some(&activity));
        let ids: Vec<&str> = read
            .comments
            .iter()
            .map(|comment| comment.id.as_str())
            .collect();
        assert_eq!(
            ids,
            ["c2", "c1"],
            "newest first, the unreadable one skipped"
        );
        assert_eq!(read.comment_count, 5);
        assert!(!read.comments_unavailable);
        let unread = detail.with_activity(None);
        assert!(unread.comments_unavailable && unread.comments.is_empty());
        let refused = decode_pull_request_detail(&json!({ "commentCount": 1 }));
        assert!(refused.is_err(), "a detail without its number and title");
    }

    #[tokio::test]
    async fn a_pull_request_detail_comment_and_an_issue_state_ride_the_wire() {
        let (client, server) = fake_server(vec![
            ExitEncoded::Success { value: Value::Null },
            ExitEncoded::Success {
                value: nightly_pull_request_detail(),
            },
            ExitEncoded::Failure {
                cause: vec![CauseEncoded::Fail {
                    error: json!({ "_tag": "PullRequestHostError", "message": "rate limited" }),
                }],
            },
            ExitEncoded::Success { value: Value::Null },
            ExitEncoded::Success { value: Value::Null },
        ])
        .await;
        let pull_request = PullRequestRef {
            project_id: "p1".into(),
            host: "github.com".into(),
            repository: "pingdotgg/t3code".into(),
            number: 49701,
        };
        let details = Feed::<PullRequestDetail>::default();
        UtilityRequest::PullRequestDetail {
            pull_request: pull_request.clone(),
            refresh: true,
            ticket: details.ask(None),
        }
        .run(&client)
        .await;
        let Some(Fetched::Ready(detail)) = details.take() else {
            panic!("the detail answered");
        };
        assert_eq!(detail.title, "feat(rust): native pull requests view");
        assert!(
            detail.comments_unavailable,
            "a conversation that failed leaves the detail standing"
        );
        let comments = Feed::<()>::default();
        UtilityRequest::PullRequestComment {
            pull_request,
            body: "Shipping it.".into(),
            ticket: comments.ask(None),
        }
        .run(&client)
        .await;
        assert_eq!(comments.take(), Some(Fetched::Ready(())));
        let moved = Feed::<()>::default();
        UtilityRequest::IssueSetState {
            issue: IssueRef {
                project_id: "p1".into(),
                tracker: "linear".into(),
                host: String::new(),
                scope: "ENG".into(),
                key: "ENG-88".into(),
            },
            state: "In Review".into(),
            ticket: moved.ask(None),
        }
        .run(&client)
        .await;
        assert_eq!(moved.take(), Some(Fetched::Ready(())));
        let asked = server.await.expect("the fake server answered");
        let reference = json!({ "projectId": "p1", "host": "github.com",
                                "repository": "pingdotgg/t3code", "number": 49701 });
        let mut comment = reference.clone();
        comment["body"] = json!("Shipping it.");
        assert_eq!(
            asked,
            [
                (
                    "pullRequests.invalidate".to_owned(),
                    json!({ "reference": reference })
                ),
                ("pullRequests.detail".to_owned(), reference.clone()),
                ("pullRequests.activity".to_owned(), reference),
                ("pullRequests.comment".to_owned(), comment),
                (
                    "issues.setState".to_owned(),
                    json!({ "projectId": "p1", "tracker": "linear", "scope": "ENG",
                            "key": "ENG-88", "state": "In Review" })
                ),
            ]
        );
    }

    #[test]
    fn an_issue_detail_offers_its_states_only_where_they_can_be_set() {
        let detail = |extra: Value| {
            let mut value = json!({
                "displayKey": "ENG-88", "title": "Ship it", "projectId": "p1",
                "state": { "category": "open", "name": "Todo" }, "writable": true,
                "states": [
                    { "category": "open", "name": "Todo" },
                    { "category": "open", "name": "In Review" },
                    { "category": "closed", "name": "Done", "closeReason": "completed" },
                    { "name": "no category" }
                ]
            });
            for (key, field) in extra.as_object().into_iter().flatten() {
                value[key] = field.clone();
            }
            decode_issue_detail(&value).expect("decodes")
        };
        let open = detail(json!({}));
        let names: Vec<&str> = open
            .states
            .iter()
            .map(|state| state.name.as_str())
            .collect();
        assert_eq!(names, ["Todo", "In Review", "Done"]);
        let others: Vec<&str> = open
            .other_states()
            .into_iter()
            .map(|state| state.name.as_str())
            .collect();
        assert_eq!(
            others,
            ["In Review", "Done"],
            "its own state is not offered"
        );
        assert!(open.can_set_state(), "unreported permissions are granted");
        assert!(!detail(json!({ "writable": false })).can_set_state());
        assert!(!detail(json!({ "states": [] })).can_set_state());
        assert!(
            !detail(json!({ "states": [{ "category": "open", "name": "Todo" }] })).can_set_state(),
            "nowhere else to move"
        );
        assert!(
            !detail(json!({ "viewerPermissions": { "setState": false, "comment": true } }))
                .can_set_state()
        );
    }

    #[test]
    fn links_come_from_the_synced_shell() {
        let link = json!([{ "host": "github.com", "repository": "PingDotGG/T3Code",
                            "number": 48852, "url": "https://github.com/pingdotgg/t3code/pull/48852",
                            "source": "manual", "linkedAt": "2026-12-07T10:00:00.000Z",
                            "snapshot": null, "stack": null }]);
        let threads = [
            thread_json(
                "t-new",
                "p1",
                "Badge fix",
                &json!({ "status": "running", "latestRunId": "run-1",
                         "updatedAt": "2026-12-08T10:00:00.000Z", "visibleItemCount": 12,
                         "pullRequests": link,
                         "issues": [{ "tracker": "github", "host": "github.com",
                                      "scope": "pingdotgg/t3code", "key": "4120",
                                      "projectId": "p1", "url": "https://x", "source": "manual",
                                      "linkedAt": "2026-12-07T10:00:00.000Z",
                                      "displayKey": "#4120", "title": "Usage" }] }),
            ),
            thread_json(
                "t-old",
                "p1",
                "Older",
                &json!({ "updatedAt": "2026-12-01T10:00:00.000Z", "visibleItemCount": 3,
                         "latestRunId": null, "pullRequests": link }),
            ),
        ];
        let mut store = ClientStore::new();
        store.apply_shell_item(ShellStreamItem::Snapshot(Box::new(snapshot(
            3,
            &[project_json("p1", "t3code", "/w/t3code")],
            &threads,
        ))));
        let links = thread_links(&store);
        let pull_request = decode_pull_requests(&nightly_pull_requests())
            .expect("decodes")
            .entries
            .into_iter()
            .find(|entry| entry.number == 48852)
            .expect("the merged pull request");
        assert_eq!(
            links.pull_request(&pull_request),
            Some("t-new"),
            "the newest thread"
        );
        let issue: IssueEntry = serde_json::from_value(json!({
            "tracker": "github", "scope": "pingdotgg/t3code", "key": "4120", "displayKey": "#4120",
            "title": "Usage", "state": { "category": "open", "name": "Open" }, "projectId": "p1"
        }))
        .expect("an issue");
        assert_eq!(links.issue(&issue), Some("t-new"));
    }

    #[tokio::test]
    async fn the_pooled_usage_read_carries_the_limit_sources() {
        let (client, server) = fake_server(vec![
            ExitEncoded::Success { value: json!({}) },
            ExitEncoded::Success {
                value: json!({
                    "providers": [{
                        "instanceId": "claude", "driver": "claudeAgent", "label": "Claude",
                        "enabled": true, "installed": true, "availability": "available",
                        "usageLimits": {
                            "checkedAt": "2026-12-08T09:00:00.000Z",
                            "windows": [{ "id": "primary", "kind": "session", "label": "5h limit", "usedPercent": 25 }],
                        },
                    }],
                    "usageLimitSources": [{
                        "id": "hub", "kind": "cliproxy", "label": "Hub",
                        "accounts": [{ "id": "a.json", "driver": "claudeAgent", "email": "dev@example.com",
                            "usageLimits": {
                                "checkedAt": "2026-12-08T09:00:00.000Z",
                                "windows": [{ "id": "primary", "kind": "session", "label": "5h limit", "usedPercent": 10 }],
                            } }],
                    }],
                }),
            },
            ExitEncoded::Success {
                value: json!({ "buckets": [], "sources": [] }),
            },
        ]).await;
        let pooled = match load_usage_pooled(&client, 7, 1_733_654_400_000, true).await {
            Fetched::Ready(report) => report,
            other => panic!("expected a report, got {other:?}"),
        };
        assert_eq!(
            pooled.usage_limit_sources.len(),
            1,
            "the config's sources decode"
        );
        assert_eq!(pooled.report.limits.len(), 1, "the provider row survives");
        assert_eq!(pooled.limit_pools.len(), 1, "the accounts pool by driver");
        let asked = server.await.expect("the server answered");
        assert_eq!(asked[0].1, json!({ "limitsOnly": true, "fresh": true }));
    }
}
