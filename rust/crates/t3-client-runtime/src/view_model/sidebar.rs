//! The sidebar's sections, as the web client's `partitionThreadList` places threads: Pinned, the
//! inbox, Working and Settled, each in its own order.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use serde_json::Value;
use t3_contracts::DateTimeUtc;
use t3_contracts::base::WireString as _;
use t3_contracts::orchestration_v2::{
    OrchestrationV2ActivityRunStatus as Activity, OrchestrationV2ProviderInteractionMode,
    OrchestrationV2SettledOverride, OrchestrationV2ShellThreadStatus as Status,
    OrchestrationV2ThreadShell as Thread,
};

use super::{
    ProjectBadge, RowStatus, SidebarModel, SidebarRow, UiState, is_subagent, project_title,
    row_status, status_meta,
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
    Settled,
}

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

/// `backgroundWorkHoldsCompletion`: commands and monitors are often a dev server, so only
/// subagents, background tasks and work the agent marked awaited hold a run open.
fn holds_completion(tasks: &[Value]) -> bool {
    tasks.iter().any(|task| {
        task.get("awaited").and_then(Value::as_bool) == Some(true)
            || matches!(
                task.get("kind").and_then(Value::as_str),
                Some("subagent" | "background_task")
            )
    })
}

/// `shellRuntime(..).status`: `None` before the first run.
fn runtime_status(thread: &Thread) -> Option<Status> {
    let parked =
        holds_completion(&thread.pending_background_tasks) && thread.status != Status::Failed;
    if parked {
        return Some(Status::Idle);
    }
    // The server reports `idle` only before a first run, so only parked work idles a runtime.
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
    match (ask, runtime_status(thread)) {
        (Some(Ask::Approval), _) => (RowStatus::Approval, None),
        (Some(Ask::Input), _) => (RowStatus::Approval, Some("Input")),
        (None, Some(Status::Preparing)) => (RowStatus::Working, Some("Setting up")),
        (None, Some(status)) if is_active(status) => (RowStatus::Working, None),
        (None, Some(Status::Idle)) => (RowStatus::Waiting, None),
        _ => (row_status(thread), None),
    }
}

/// `resolveThreadListSection`: settling outranks pinning, and pinning outranks work.
fn section(thread: &Thread, ask: Option<Ask>) -> Section {
    if thread.settled_override == Some(OrchestrationV2SettledOverride::Settled) {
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
    let asked = thread
        .pending_runtime_request
        .as_ref()
        .and_then(|request| request.get("createdAt"))
        .and_then(Value::as_str)
        .and_then(|raw| DateTimeUtc::parse(raw).ok());
    [
        Some(thread.created_at.epoch_millis()),
        ms(thread.unsettled_at.flatten()),
        run_requested(thread),
        run_completed(thread),
        ms(asked),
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
fn provider_kind(thread: &Thread, providers: &[ProviderSummary]) -> Option<String> {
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
        .map(|provider| provider.driver.clone())
}

struct Rows<'a> {
    store: &'a ClientStore,
    ui: &'a UiState,
    providers: &'a [ProviderSummary],
    asks: HashMap<&'a str, Ask>,
    now_ms: i64,
}

impl Rows<'_> {
    fn ask(&self, thread: &Thread) -> Option<Ask> {
        own_ask(thread).or_else(|| self.asks.get(thread.id.as_str()).copied())
    }

    fn row(&self, thread: &Thread, section: Option<Section>) -> SidebarRow {
        let thread_id = thread.id.to_string();
        let project = project_title(self.store, thread.project_id.as_str());
        let ask = self.ask(thread);
        let (status, label) = list_status(thread, ask);
        let dated = if section == Some(Section::Settled) {
            settled_at(thread)
        } else {
            activity(thread)
        };
        SidebarRow {
            selected: self.ui.selected_thread.as_deref() == Some(thread_id.as_str()),
            badge: ProjectBadge::for_name(&project),
            project_title: project,
            title: if thread.title.trim().is_empty() {
                "New thread".to_owned()
            } else {
                thread.title.clone()
            },
            branch: thread.branch.as_ref().map(ToString::to_string),
            meta: label.map_or_else(|| status_meta(status, dated, self.now_ms), str::to_owned),
            status,
            is_pinned: thread.pinned_at.flatten().is_some(),
            needs_attention: ask.is_some() || status == RowStatus::Failed,
            provider_kind: provider_kind(thread, self.providers),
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
    let rows = Rows {
        store,
        ui,
        providers,
        asks: subagent_asks(store.threads()),
        now_ms,
    };
    let (mut pinned, mut inbox, mut working, mut settled) = (vec![], vec![], vec![], vec![]);
    for thread in store
        .threads()
        .iter()
        .filter(|thread| !is_subagent(thread) && thread.deleted_at.is_none())
    {
        match section(thread, rows.ask(thread)) {
            Section::Pinned => pinned.push(thread),
            Section::Inbox => inbox.push(thread),
            Section::Working if ui.working_shelf_off => inbox.push(thread),
            Section::Working => working.push(thread),
            Section::Settled => settled.push(thread),
        }
    }
    sort_pinned(&mut pinned);
    newest_first(&mut inbox, returned_at);
    newest_first(&mut working, sent_at);
    newest_first(&mut settled, settled_at);
    let pinned = rows.rows(&pinned, Section::Pinned);
    let inbox = rows.rows(&inbox, Section::Inbox);
    let all_working = rows.rows(&working, Section::Working);
    let archived = store
        .archived_threads()
        .filter(|_| ui.archived_open)
        .map_or_else(Vec::new, |threads| {
            let mut threads: Vec<&Thread> = threads
                .iter()
                .filter(|thread| !is_subagent(thread) && thread.deleted_at.is_none())
                .collect();
            threads.sort_by_key(|thread| Reverse(thread.updated_at.epoch_millis()));
            threads
                .iter()
                .map(|thread| rows.row(thread, None))
                .collect()
        });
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
        settled_count: settled.len(),
        settled: rows.shelf(&settled, Section::Settled, ui.settled_open),
        archived_count: store.archived_count(),
        archived_loading: ui.archived_open && store.archived_threads().is_none(),
        archived,
        has_projects: !store.projects().is_empty(),
    }
}
