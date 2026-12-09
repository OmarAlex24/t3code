//! The sidebar's sections, as the web client's `partitionThreadList` places threads: Pinned, the
//! inbox, Working, Snoozed and Settled, each in its own order.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use serde_json::Value;
use t3_contracts::DateTimeUtc;
use t3_contracts::base::WireString as _;
use t3_contracts::environment::EnvironmentMachineKind;
use t3_contracts::orchestration_v2::{
    OrchestrationV2ActivityRunStatus as Activity, OrchestrationV2ProviderInteractionMode,
    OrchestrationV2SettledOverride, OrchestrationV2ShellThreadStatus as Status,
    OrchestrationV2ThreadShell as Thread,
};

use super::background_work::holds_completion;
use super::{
    ProjectBadge, PullRequestState, RowPullRequest, RowStatus, SidebarModel, SidebarRow, UiState,
    age_label, is_subagent, project_title, row_status, status_meta,
};
use crate::store::ClientStore;
use crate::wire::ProviderSummary;

/// What a thread waits on the user for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Approval,
    Input,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Pinned,
    Inbox,
    Working,
    Snoozed,
    Settled,
}

/// `INDEFINITE_SNOOZE_UNTIL` (`9999-12-31T23:59:59.000Z`): a wake that never comes.
const INDEFINITE_SNOOZE_MS: i64 = 253_402_300_799_000;

/// `QUEUED_TURN_START_GRACE_MS`: how long a sent message may wait for its run to start.
const QUEUED_TURN_START_GRACE_MS: i64 = 2 * 60 * 1_000;

fn ms(value: Option<DateTimeUtc>) -> Option<i64> {
    value.map(DateTimeUtc::epoch_millis)
}

fn is_active(status: Status) -> bool {
    matches!(
        status,
        Status::Preparing | Status::Queued | Status::Starting | Status::Running | Status::Waiting
    )
}

fn lineage<'a>(thread: &'a Thread, key: &str) -> Option<&'a str> {
    thread.lineage.get(key).and_then(Value::as_str)
}

fn is_side_chat(thread: &Thread) -> bool {
    thread.lineage.get("sideChat").and_then(Value::as_bool) == Some(true)
}

fn is_subagent_child(thread: &Thread) -> bool {
    lineage(thread, "relationshipToParent") == Some("subagent")
}

/// `hasPendingApprovals` / `hasPendingUserInput`: an auth refresh asks nobody.
fn own_ask(thread: &Thread) -> Option<Ask> {
    let request = thread.pending_runtime_request.as_ref()?;
    match request.get("kind").and_then(Value::as_str) {
        Some("auth_refresh") => None,
        Some("user_input") => Some(Ask::Input),
        _ => Some(Ask::Approval),
    }
}

/// `pendingSubagentRequestsByThread`: a live subagent's approval flags every thread up its
/// subagent chain, and a side chat's request its parent. A coordinator answers its subagents'
/// questions itself, unless the card is for the user only.
fn subagent_asks(threads: &[Thread]) -> HashMap<&str, Ask> {
    let by_id: HashMap<&str, &Thread> = threads.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut asks: HashMap<&str, Ask> = HashMap::new();
    for child in threads {
        let (Some(parent), Some(ask)) = (lineage(child, "parentThreadId"), own_ask(child)) else {
            continue;
        };
        if is_side_chat(child) {
            flag(&mut asks, parent, ask);
            continue;
        }
        let live = thread_live(child);
        let user_only = child
            .pending_runtime_request
            .as_ref()
            .and_then(|request| request.get("userOnly"))
            .and_then(Value::as_bool)
            == Some(true);
        if !is_subagent_child(child) || !live || (ask == Ask::Input && !user_only) {
            continue;
        }
        let mut seen = HashSet::from([child.id.as_str()]);
        let mut next = Some(parent);
        while let Some(id) = next.filter(|id| seen.insert(id)) {
            flag(&mut asks, id, ask);
            next = by_id
                .get(id)
                .filter(|parent| is_subagent_child(parent) || is_side_chat(parent))
                .and_then(|parent| lineage(parent, "parentThreadId"));
        }
    }
    asks
}

/// An approval outranks a question already flagged on the same thread.
fn flag<'a>(asks: &mut HashMap<&'a str, Ask>, id: &'a str, ask: Ask) {
    if asks.get(id) != Some(&Ask::Approval) {
        asks.insert(id, ask);
    }
}

/// `isChildRunLive`.
fn thread_live(thread: &Thread) -> bool {
    match thread.activity_run_status {
        Some(activity) => activity.is_some(),
        None => matches!(
            thread.status,
            Status::Preparing | Status::Starting | Status::Running | Status::Waiting
        ),
    }
}

/// `shellRuntime(..).status`: `None` before the first run.
fn runtime_status(thread: &Thread) -> Option<Status> {
    let parked =
        holds_completion(&thread.pending_background_tasks) && thread.status != Status::Failed;
    if parked {
        return Some(Status::Idle);
    }
    // The server reports `idle` only before a first run, so only parked work idles a runtime.
    run_status(thread)
}

/// The open thread's run as the chat view reads it (`derivePhase` of
/// `deriveThreadStructureRuntime`): `(working, live)`. It works while its run prepares, starts,
/// runs or waits; background work that holds the thread parks it only once no run prepares,
/// starts or runs, since `derivePendingBackgroundWork` lists none while one does. It is live
/// unless it waits (`runIsLive`).
pub(super) fn run_phase(thread: &Thread) -> (bool, bool) {
    let status = run_status(thread);
    let active = matches!(
        status,
        Some(Status::Preparing | Status::Starting | Status::Running)
    );
    let parked = !active
        && holds_completion(&thread.pending_background_tasks)
        && thread.status != Status::Failed;
    let working = !parked
        && matches!(
            status,
            Some(
                Status::Preparing
                    | Status::Queued
                    | Status::Starting
                    | Status::Running
                    | Status::Waiting
            )
        );
    (working, working && status != Some(Status::Waiting))
}

/// The run's own status, before background work parks it: the activity run's, else the
/// thread's; `None` before the first run.
fn run_status(thread: &Thread) -> Option<Status> {
    if thread.latest_run_id.is_none() || thread.status == Status::Idle {
        return None;
    }
    Some(match thread.activity_run_status.flatten() {
        Some(Activity::Preparing) => Status::Preparing,
        Some(Activity::Starting) => Status::Starting,
        Some(Activity::Running) => Status::Running,
        Some(Activity::Waiting) => Status::Waiting,
        None => thread.status,
    })
}

/// `isThreadWorking`: a run is going (or parked on background work) and nobody waits on the
/// user; a plan the user still has to act on is not work either.
fn is_working(thread: &Thread, ask: Option<Ask>) -> bool {
    if ask.is_some() {
        return false;
    }
    let runtime = runtime_status(thread);
    if !runtime.is_some_and(is_active) && runtime != Some(Status::Idle) {
        return false;
    }
    let run_settled = thread.latest_run_id.is_some()
        && !is_active(thread.status)
        && thread.active_run_id != thread.latest_run_id;
    !(thread.interaction_mode == OrchestrationV2ProviderInteractionMode::Plan
        && thread.has_actionable_proposed_plan
        && run_settled)
}

/// `resolveThreadListRowStatus`: what the user is asked comes first, then the live run (a run
/// waiting on an auth refresh still reads Working), then how the last run ended.
fn list_status(thread: &Thread, ask: Option<Ask>) -> (RowStatus, Option<&'static str>) {
    let blocked = thread.blocked_on_thread_wait.flatten() == Some(true);
    match (ask, runtime_status(thread)) {
        (Some(Ask::Approval), _) => (RowStatus::Approval, None),
        (Some(Ask::Input), _) => (RowStatus::Approval, Some("Input")),
        // Blocked on another thread, a running turn waits rather than works.
        (None, Some(Status::Running)) if blocked => (RowStatus::Waiting, None),
        (None, Some(Status::Preparing)) => (RowStatus::Working, Some("Setting up")),
        (None, Some(status)) if is_active(status) => (RowStatus::Working, goal_label(thread)),
        (None, Some(Status::Idle)) => (RowStatus::Waiting, None),
        _ => (row_status(thread), None),
    }
}

/// A run toward an active goal reads `Goal` in place of `Working`.
fn goal_label(thread: &Thread) -> Option<&'static str> {
    thread
        .goal
        .as_ref()
        .and_then(Option::as_ref)
        .and_then(|goal| goal.get("status"))
        .and_then(Value::as_str)
        .filter(|status| *status == "active")
        .map(|_| "Goal")
}

/// `resolveThreadWorkingStartedAt`: the activity run's start when the shell reports one, else
/// the latest run's start (or request) while it is the active, unfinished run.
fn working_started_at(thread: &Thread) -> Option<i64> {
    thread.latest_run_id.as_ref()?;
    if let Some(started) = thread.activity_run_started_at {
        return ms(started);
    }
    let unfinished = matches!(thread.latest_run_completed_at, Some(None))
        || (thread.latest_run_completed_at.is_none() && is_active(thread.status));
    (unfinished && thread.active_run_id == thread.latest_run_id)
        .then(|| ms(thread.latest_run_started_at.flatten()).or_else(|| run_requested(thread)))
        .flatten()
}

/// What a row's live duration counts from: a working run's start, a waiting run's end.
fn status_since(thread: &Thread, status: RowStatus) -> Option<i64> {
    match status {
        RowStatus::Working => working_started_at(thread),
        RowStatus::Waiting => run_completed(thread),
        _ => None,
    }
}

/// `runningSubagentCount`, else the subagents among the pending background tasks.
fn running_subagents(thread: &Thread) -> u32 {
    thread
        .running_subagent_count
        .flatten()
        .map_or_else(
            || {
                thread
                    .pending_background_tasks
                    .iter()
                    .filter(|task| task.get("kind").and_then(Value::as_str) == Some("subagent"))
                    .count()
            },
            |count| usize::try_from(count.get()).unwrap_or(usize::MAX),
        )
        .try_into()
        .unwrap_or(u32::MAX)
}

/// Settled: the user (or the server's auto-settlement) settled it. The web list reads
/// `settledOverride` alone; every server path that settles writes both fields, so a `settledAt`
/// left without an override (older or imported data) still settles, as the server's own
/// `unsettledOnly` read counts it, while an explicit `active` override keeps it out.
fn is_settled(thread: &Thread) -> bool {
    match thread.settled_override {
        Some(OrchestrationV2SettledOverride::Settled) => true,
        Some(OrchestrationV2SettledOverride::Active) => false,
        None => thread.settled_at.is_some(),
    }
}

fn request_kind(thread: &Thread) -> Option<&str> {
    thread
        .pending_runtime_request
        .as_ref()
        .and_then(|request| request.get("kind"))
        .and_then(Value::as_str)
}

/// When the pending request was raised.
fn request_at(thread: &Thread) -> Option<i64> {
    thread
        .pending_runtime_request
        .as_ref()
        .and_then(|request| request.get("createdAt"))
        .and_then(Value::as_str)
        .and_then(|raw| DateTimeUtc::parse(raw).ok())
        .map(DateTimeUtc::epoch_millis)
}

fn guests_waiting(thread: &Thread) -> bool {
    thread
        .pending_guest_message_count
        .flatten()
        .is_some_and(|count| count.get() > 0)
}

/// `failureEdgeAt`: when a failed runtime failed; `Some(None)` when it cannot say.
fn failure_edge(thread: &Thread) -> Option<Option<i64>> {
    (runtime_status(thread) == Some(Status::Failed)).then(|| run_completed(thread))
}

/// `threadRaisedHandWhileSnoozed`: only a request for the user or a fresh failure ends a snooze
/// early. A question already pending when the user snoozed means "ask me later".
fn raised_hand_while_snoozed(thread: &Thread, subagent_asks: bool) -> bool {
    let kind = request_kind(thread);
    if thread.pending_runtime_request.is_some() && kind != Some("user_input") {
        return true;
    }
    let snoozed_at = ms(thread.snoozed_at.flatten());
    if kind == Some("user_input") {
        let earlier =
            matches!((request_at(thread), snoozed_at), (Some(asked), Some(at)) if asked <= at);
        if !earlier {
            return true;
        }
    }
    if subagent_asks || guests_waiting(thread) {
        return true;
    }
    failure_edge(thread).is_some_and(|failed| match (snoozed_at, failed) {
        (None, _) => true,
        (Some(at), Some(failed)) => failed > at,
        (Some(_), None) => false,
    })
}

/// `effectiveSnoozed`: snoozed until a wake still ahead, and nothing woke it early.
fn is_snoozed(thread: &Thread, subagent_asks: bool, now_ms: i64) -> bool {
    ms(thread.snoozed_until.flatten()).is_some_and(|wake| wake > now_ms)
        && !raised_hand_while_snoozed(thread, subagent_asks)
}

/// `hasQueuedTurnStart`: a run is about to start, or a fresh message still waits for one.
fn queued_turn_start(thread: &Thread, now_ms: i64) -> bool {
    if matches!(
        runtime_status(thread),
        Some(Status::Preparing | Status::Queued | Status::Starting)
    ) {
        return true;
    }
    let Some(sent) = ms(thread.latest_user_message_at) else {
        return false;
    };
    // Bounded both ways: a sender's clock ahead of this one gives a negative age.
    if (now_ms - sent).abs() > QUEUED_TURN_START_GRACE_MS {
        return false;
    }
    thread.latest_run_id.is_none()
        || [
            run_requested(thread),
            ms(thread.latest_run_started_at.flatten()),
            run_completed(thread),
        ]
        .into_iter()
        .flatten()
        .all(|at| at < sent)
}

/// `canSnooze`: nothing waits on an answer, and no run is about to start.
fn can_snooze(thread: &Thread, subagent_asks: bool, now_ms: i64) -> bool {
    let awaits_answer =
        thread.pending_runtime_request.is_some() && request_kind(thread) != Some("user_input");
    !(awaits_answer || subagent_asks || guests_waiting(thread) || queued_turn_start(thread, now_ms))
}

/// `snoozeWakeLabel`: how long until it wakes, in whole clock minutes, hours or days.
fn snooze_wake_label(wake_ms: i64, now_ms: i64) -> String {
    if wake_ms >= INDEFINITE_SNOOZE_MS {
        return "∞".to_owned();
    }
    if wake_ms <= now_ms {
        return "now".to_owned();
    }
    let minutes = (wake_ms.div_euclid(60_000) - now_ms.div_euclid(60_000)).max(1);
    if minutes < 60 {
        format!("{minutes}m")
    } else if minutes < 24 * 60 {
        format!("{}h", (minutes + 59) / 60)
    } else {
        format!("{}d", (minutes + 24 * 60 - 1) / (24 * 60))
    }
}

/// One row of the snooze menu: what it reads and the wake it sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnoozePreset {
    /// Its stable id (`snoozePresetId`), for keys.
    pub id: &'static str,
    /// What the menu reads.
    pub label: &'static str,
    /// The wake, as `thread.snooze` takes it.
    pub snoozed_until: String,
}

/// The snooze menu, soonest first (`resolveSnoozePresets`): the default durations (and a day,
/// standing in for the local-calendar presets until this client knows the local time zone),
/// then Indefinitely.
#[must_use]
pub fn snooze_presets(now_ms: i64) -> Vec<SnoozePreset> {
    [
        ("after:60", "In 1 hour", Some(60)),
        ("after:180", "In 3 hours", Some(180)),
        ("after:1440", "In 1 day", Some(24 * 60)),
        ("indefinite", "Indefinitely", None),
    ]
    .into_iter()
    .filter_map(|(id, label, minutes)| {
        let wake = minutes.map_or(INDEFINITE_SNOOZE_MS, |minutes: i64| {
            now_ms + minutes * 60_000
        });
        let snoozed_until = DateTimeUtc::from_epoch_millis(wake).ok()?.to_iso_string();
        Some(SnoozePreset {
            id,
            label,
            snoozed_until,
        })
    })
    .collect()
}

/// `resolveThreadListSection`: snoozing outranks settling, settling outranks pinning, and
/// pinning outranks work.
fn section(thread: &Thread, ask: Option<Ask>, subagent_asks: bool, now_ms: i64) -> Section {
    if is_snoozed(thread, subagent_asks, now_ms) {
        Section::Snoozed
    } else if is_settled(thread) {
        Section::Settled
    } else if thread.pinned_at.flatten().is_some() {
        Section::Pinned
    } else if is_working(thread, ask) {
        Section::Working
    } else {
        Section::Inbox
    }
}

fn run_requested(thread: &Thread) -> Option<i64> {
    thread.latest_run_id.as_ref()?;
    ms(thread.latest_run_requested_at.flatten())
}

/// The latest run's completion; a shell that omits it dates a finished run by its update.
fn run_completed(thread: &Thread) -> Option<i64> {
    thread.latest_run_id.as_ref()?;
    match thread.latest_run_completed_at {
        Some(completed) => ms(completed),
        None => (!is_active(thread.status)).then(|| thread.updated_at.epoch_millis()),
    }
}

/// `resolveThreadActivityTimestamp`: what the row's age counts from.
fn activity(thread: &Thread) -> i64 {
    let run = thread.latest_run_id.as_ref().map(|_| {
        [
            run_requested(thread),
            ms(thread.latest_run_started_at.flatten()),
            run_completed(thread),
        ]
    });
    std::iter::once(ms(thread.latest_user_message_at))
        .chain(run.into_iter().flatten())
        .flatten()
        .max()
        .unwrap_or_else(|| thread.updated_at.epoch_millis())
}

/// `resolveSettledThreadTimestamp`.
fn settled_at(thread: &Thread) -> i64 {
    ms(thread.settled_at).unwrap_or_else(|| activity(thread))
}

/// `sortInboxThreadsByReturn`: newest of creation, un-settling, the run's request and end, and
/// the moment it came back asking (the web client observes that; the request's date is it).
fn returned_at(thread: &Thread) -> i64 {
    [
        Some(thread.created_at.epoch_millis()),
        ms(thread.unsettled_at.flatten()),
        run_requested(thread),
        run_completed(thread),
        request_at(thread),
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(0)
}

/// `sortWorkingThreadsBySend`: by the user's latest message (else the run's request).
fn sent_at(thread: &Thread) -> i64 {
    let sent = match thread.latest_user_authored_message_at {
        Some(authored) => ms(authored),
        None => run_requested(thread),
    };
    thread.created_at.epoch_millis().max(sent.unwrap_or(0))
}

/// `sortSnoozedThreads`: the soonest wake first.
fn sort_snoozed(threads: &mut [&Thread]) {
    threads.sort_by_key(|thread| ms(thread.snoozed_until.flatten()).unwrap_or(0));
}

/// `sortPinnedThreadsByOrderKey`: arranged threads by key, then the rest newest first.
fn sort_pinned(threads: &mut [&Thread]) {
    threads.sort_by(|left, right| {
        let key = |thread: &Thread| {
            thread
                .pin_order_key
                .clone()
                .flatten()
                .map(|key| key.as_str().to_owned())
        };
        match (key(left), key(right)) {
            (Some(left_key), Some(right_key)) => left_key.cmp(&right_key),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => right
                .created_at
                .epoch_millis()
                .cmp(&left.created_at.epoch_millis()),
        }
        .then_with(|| left.id.as_str().cmp(right.id.as_str()))
    });
}

fn newest_first(threads: &mut [&Thread], at: fn(&Thread) -> i64) {
    threads.sort_by_key(|thread| (Reverse(at(thread)), thread.id.as_str().to_owned()));
}

/// The provider a thread runs on: its runtime's once it ran, else the model it will use.
fn provider<'a>(thread: &Thread, providers: &'a [ProviderSummary]) -> Option<&'a ProviderSummary> {
    let instance = if runtime_status(thread).is_some() {
        Some(thread.provider_instance_id.as_ref())
    } else {
        thread
            .model_selection
            .get("instanceId")
            .and_then(Value::as_str)
            .or(Some(thread.provider_instance_id.as_ref()))
    }?;
    providers
        .iter()
        .find(|provider| provider.instance_id == instance)
}

/// `repositoryGroupingDisplayNameOf`: the fork's own name when it has an origin, else the
/// repository's (`owner/name`).
fn repository_name(identity: &serde_json::Map<String, Value>) -> Option<String> {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
    if let Some(origin) = identity.get("origin").and_then(Value::as_object) {
        return text(origin.get("displayName")).or_else(|| text(origin.get("canonicalKey")));
    }
    text(identity.get("displayName")).or_else(|| {
        let owner = text(identity.get("owner"))?;
        let name = text(identity.get("name"))?;
        Some(format!("{owner}/{name}"))
    })
}

/// The project as the list names it: a title the user chose, else its repository, else its
/// title (`deriveProjectGroupLabel`, for the one project).
fn repo_slug(store: &ClientStore, project_id: &str) -> String {
    let Some(project) = store.project(project_id) else {
        return "No project".to_owned();
    };
    let renamed = project.has_custom_title.flatten() == Some(true);
    project
        .repository_identity
        .as_ref()
        .and_then(Option::as_ref)
        .filter(|_| !renamed)
        .and_then(repository_name)
        .unwrap_or_else(|| project.title.as_str().to_owned())
}

fn pull_request_state(snapshot: &Value) -> Option<PullRequestState> {
    if snapshot.get("isDraft").and_then(Value::as_bool) == Some(true) {
        return Some(PullRequestState::Draft);
    }
    match snapshot.get("state").and_then(Value::as_str)? {
        "open" => Some(PullRequestState::Open),
        "merged" => Some(PullRequestState::Merged),
        "closed" => Some(PullRequestState::Closed),
        _ => None,
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// A pull request link's snapshot, once the server synced one.
fn snapshot(link: &Value) -> Option<&Value> {
    link.get("snapshot").filter(|snapshot| !snapshot.is_null())
}

/// `normalizedKeyOf`'s repository part, which ties a stack or a branch chain to one repository.
fn repository_key(link: &Value) -> String {
    format!(
        "{}/{}",
        text(link, "host").unwrap_or_default().to_lowercase(),
        text(link, "repository").unwrap_or_default().to_lowercase()
    )
}

/// `landedBeforeLinked`: a pull request that merged or closed before its parent was linked does
/// not hang under it.
fn landed_before_linked(link: &Value, parent: &Value) -> bool {
    let Some(snapshot) = snapshot(link) else {
        return false;
    };
    if text(snapshot, "state") == Some("open") {
        return false;
    }
    let instant = |raw: Option<&str>| raw.and_then(|raw| DateTimeUtc::parse(raw).ok());
    let landed = instant(text(snapshot, "mergedAt").or_else(|| text(snapshot, "closedAt")));
    let linked = instant(text(parent, "linkedAt"));
    matches!((landed, linked), (Some(landed), Some(linked)) if landed.epoch_millis() < linked.epoch_millis())
}

/// How many chains `resolveThreadPullRequestChains` splits the visible links into: one per native
/// stack, then one per base of the chains their snapshots' head and base branches form, and one
/// for each link no chain took.
fn pull_request_chains(visible: &[&Value]) -> usize {
    let identity = |link: &Value| {
        (
            repository_key(link),
            link.get("number").and_then(Value::as_u64),
        )
    };
    let mut placed = HashSet::new();
    let mut stacks = HashSet::new();
    for link in visible {
        if let Some(stack) = link.get("stack").and_then(|stack| text(stack, "id")) {
            stacks.insert(format!("{}#stack:{stack}", repository_key(link)));
            placed.insert(identity(link));
        }
    }
    let remaining: Vec<&Value> = visible
        .iter()
        .copied()
        .filter(|link| !placed.contains(&identity(link)))
        .collect();
    let branch = |link: &Value, branch: &str| format!("{}:{branch}", repository_key(link));
    let mut by_head: HashMap<String, Option<usize>> = HashMap::new();
    for (index, link) in remaining.iter().enumerate() {
        if let Some(head) = snapshot(link).and_then(|snapshot| text(snapshot, "headBranch")) {
            by_head
                .entry(branch(link, head))
                .and_modify(|slot| *slot = None)
                .or_insert(Some(index));
        }
    }
    let parent_of = |index: usize| {
        let link = remaining[index];
        let base = snapshot(link).and_then(|snapshot| text(snapshot, "baseBranch"))?;
        let parent = (*by_head.get(&branch(link, base))?)?;
        (parent != index && !landed_before_linked(link, remaining[parent])).then_some(parent)
    };
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    for index in 0..remaining.len() {
        if let Some(parent) = parent_of(index) {
            children.entry(parent).or_default().push(index);
        }
    }
    let mut chains = stacks.len();
    for base in (0..remaining.len()).filter(|&index| parent_of(index).is_none()) {
        let mut layers = 0;
        let mut pending = vec![base];
        while let Some(next) = pending.pop() {
            if !placed.insert(identity(remaining[next])) {
                continue;
            }
            layers += 1;
            pending.extend(children.get(&next).into_iter().flatten().rev());
        }
        chains += usize::from(layers > 0);
    }
    chains
        + remaining
            .iter()
            .filter(|link| placed.insert(identity(link)))
            .count()
}

/// The thread's pull request badge (`resolveThreadPullRequestBadge`): several linked pull
/// requests (a dismissed stack member is not one) read as one stack or `+N` in their combined
/// state, one reads its number, and a thread with none falls back to its linked or branch pull
/// request.
fn pull_request(thread: &Thread) -> Option<RowPullRequest> {
    let visible: Vec<&Value> = thread
        .pull_requests
        .as_ref()
        .and_then(Option::as_ref)
        .into_iter()
        .flatten()
        .filter(|link| text(link, "source") != Some("stack-dismissed"))
        .filter(|link| link.get("number").and_then(Value::as_u64).is_some())
        .collect();
    if let [link] = visible.as_slice() {
        return Some(RowPullRequest::Single {
            number: link
                .get("number")
                .and_then(Value::as_u64)
                .unwrap_or_default(),
            state: link.get("snapshot").and_then(pull_request_state),
        });
    }
    if visible.len() > 1 {
        let states: Vec<PullRequestState> = visible
            .iter()
            .map(|link| {
                link.get("snapshot")
                    .and_then(pull_request_state)
                    .unwrap_or(PullRequestState::Open)
            })
            .collect();
        let state = if states.iter().all(|state| *state == PullRequestState::Draft) {
            PullRequestState::Draft
        } else if states
            .iter()
            .any(|state| matches!(state, PullRequestState::Open | PullRequestState::Draft))
        {
            PullRequestState::Open
        } else if states
            .iter()
            .all(|state| *state == PullRequestState::Merged)
        {
            PullRequestState::Merged
        } else {
            PullRequestState::Closed
        };
        return Some(if pull_request_chains(&visible) == 1 {
            RowPullRequest::Stack {
                layers: visible.len(),
                state,
            }
        } else {
            RowPullRequest::Many {
                count: visible.len(),
                state,
            }
        });
    }
    [&thread.linked_pull_request, &thread.branch_pull_request]
        .into_iter()
        .find_map(|link| link.as_ref().and_then(Option::as_ref))
        .and_then(|link| link.get("number").and_then(Value::as_u64))
        .map(|number| RowPullRequest::Single {
            number,
            state: None,
        })
}

struct Rows<'a> {
    store: &'a ClientStore,
    ui: &'a UiState,
    providers: &'a [ProviderSummary],
    asks: HashMap<&'a str, Ask>,
    environment_label: String,
    environment_machine: Option<EnvironmentMachineKind>,
    now_ms: i64,
}

impl Rows<'_> {
    fn ask(&self, thread: &Thread) -> Option<Ask> {
        own_ask(thread).or_else(|| self.subagent_ask(thread))
    }

    /// `pendingSubagentRequest`: a subagent (or side chat) of this thread waits on the user.
    fn subagent_ask(&self, thread: &Thread) -> Option<Ask> {
        self.asks.get(thread.id.as_str()).copied()
    }

    fn section(&self, thread: &Thread) -> Section {
        let subagent_asks = self.subagent_ask(thread).is_some();
        section(thread, self.ask(thread), subagent_asks, self.now_ms)
    }

    fn row(&self, thread: &Thread, section: Option<Section>) -> SidebarRow {
        let thread_id = thread.id.to_string();
        let ask = self.ask(thread);
        let (status, label) = list_status(thread, ask);
        let dated = if section == Some(Section::Settled) {
            settled_at(thread)
        } else {
            activity(thread)
        };
        // Snoozed and Settled rows are slim: their slot reads a time, never a status.
        let meta = match (section, ms(thread.snoozed_until.flatten())) {
            (Some(Section::Snoozed), Some(wake)) => snooze_wake_label(wake, self.now_ms),
            (Some(Section::Snoozed | Section::Settled), _) => age_label(self.now_ms - dated),
            _ => label.map_or_else(|| status_meta(status, dated, self.now_ms), str::to_owned),
        };
        let provider = provider(thread, self.providers);
        SidebarRow {
            selected: self.ui.selected_thread.as_deref() == Some(thread_id.as_str()),
            badge: ProjectBadge::for_name(&project_title(self.store, thread.project_id.as_str())),
            repo_slug: repo_slug(self.store, thread.project_id.as_str()),
            workspace_root: self
                .store
                .project(thread.project_id.as_str())
                .map(|project| project.workspace_root.as_str().to_owned()),
            title: if thread.title.trim().is_empty() {
                "New thread".to_owned()
            } else {
                thread.title.clone()
            },
            environment_label: self.environment_label.clone(),
            environment_machine: self.environment_machine,
            meta,
            status_since: status_since(thread, status),
            running_subagents: running_subagents(thread),
            status,
            is_pinned: thread.pinned_at.flatten().is_some(),
            needs_attention: ask.is_some() || status == RowStatus::Failed,
            can_snooze: can_snooze(thread, self.subagent_ask(thread).is_some(), self.now_ms),
            provider_kind: provider.map(|provider| provider.driver.clone()),
            provider_instance: provider.map(|provider| provider.instance_id.clone()),
            pull_request: pull_request(thread),
            thread_id,
        }
    }

    fn rows(&self, threads: &[&Thread], section: Section) -> Vec<SidebarRow> {
        threads
            .iter()
            .map(|thread| self.row(thread, Some(section)))
            .collect()
    }

    /// A folded section still lists the open thread, so the selection never disappears.
    fn shelf(&self, threads: &[&Thread], section: Section, open: bool) -> Vec<SidebarRow> {
        let selected = self.ui.selected_thread.as_deref();
        threads
            .iter()
            .filter(|thread| open || selected == Some(thread.id.as_str()))
            .map(|thread| self.row(thread, Some(section)))
            .collect()
    }
}

pub(super) fn sidebar(
    store: &ClientStore,
    ui: &UiState,
    providers: &[ProviderSummary],
    now_ms: i64,
) -> SidebarModel {
    let config = store.config();
    let rows = Rows {
        store,
        ui,
        providers,
        asks: subagent_asks(store.threads()),
        environment_label: config.map_or_else(
            || "This computer".to_owned(),
            |config| config.environment.label.as_str().to_owned(),
        ),
        environment_machine: config.and_then(|config| config.environment.platform.machine),
        now_ms,
    };
    let (mut pinned, mut inbox, mut working) = (vec![], vec![], vec![]);
    let (mut snoozed, mut settled) = (vec![], vec![]);
    for thread in store
        .threads()
        .iter()
        .filter(|thread| !is_subagent(thread) && thread.deleted_at.is_none())
    {
        match rows.section(thread) {
            Section::Pinned => pinned.push(thread),
            Section::Inbox => inbox.push(thread),
            Section::Working if ui.working_shelf_off => inbox.push(thread),
            Section::Working => working.push(thread),
            Section::Snoozed => snoozed.push(thread),
            Section::Settled => settled.push(thread),
        }
    }
    sort_pinned(&mut pinned);
    newest_first(&mut inbox, returned_at);
    newest_first(&mut working, sent_at);
    sort_snoozed(&mut snoozed);
    newest_first(&mut settled, settled_at);
    let pinned = rows.rows(&pinned, Section::Pinned);
    let inbox = rows.rows(&inbox, Section::Inbox);
    let all_working = rows.rows(&working, Section::Working);
    SidebarModel {
        rows: [pinned.as_slice(), &inbox, &all_working].concat(),
        working_count: working.len(),
        working: if ui.working_open {
            all_working
        } else {
            rows.shelf(&working, Section::Working, false)
        },
        pinned,
        inbox,
        snoozed_count: snoozed.len(),
        next_snooze_wake: snoozed
            .iter()
            .find_map(|thread| ms(thread.snoozed_until.flatten())),
        snoozed: rows.shelf(&snoozed, Section::Snoozed, ui.snoozed_open),
        settled_count: settled.len(),
        settled: rows.shelf(&settled, Section::Settled, ui.settled_open),
        archived_count: store.archived_count(),
        has_projects: !store.projects().is_empty(),
    }
}
