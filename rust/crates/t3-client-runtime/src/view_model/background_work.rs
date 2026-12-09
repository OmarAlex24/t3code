//! The open thread's background work as Nightly shows it at the end of the timeline:
//! `presentPendingBackgroundWork` (`state/threadExecution.ts`) for the line's words,
//! `backgroundWorkNowItem` (`ThreadActivityBanners.tsx`) for its detail and glyph,
//! `BackgroundWorkDetails.tsx` for the dialog behind Details, and
//! `backgroundWorkHoldsCompletion` for whether it waits or only runs.

use serde_json::Value;

use super::subagent_title;
use super::work_log::{command_display_text, one_line};

/// A pending task's kind (`OrchestrationV2PendingBackgroundTask["kind"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundWorkKind {
    /// A subagent the agent started.
    Subagent,
    /// A background shell command.
    Command,
    /// A monitor, or a pull request watch.
    Monitor,
    /// Any other background task.
    BackgroundTask,
}

impl BackgroundWorkKind {
    fn from_wire(kind: Option<&str>) -> Self {
        match kind {
            Some("subagent") => Self::Subagent,
            Some("command") => Self::Command,
            Some("monitor") => Self::Monitor,
            _ => Self::BackgroundTask,
        }
    }

    /// `BACKGROUND_WORK_KINDS[kind].order`.
    fn order(self) -> u8 {
        match self {
            Self::Subagent => 0,
            Self::Command => 1,
            Self::Monitor => 2,
            Self::BackgroundTask => 3,
        }
    }

    /// `BACKGROUND_WORK_KINDS[kind].singular`, also the Details dialog's `kindLabel`.
    #[must_use]
    pub fn singular(self) -> &'static str {
        match self {
            Self::Subagent => "subagent",
            Self::Command => "command",
            Self::Monitor => "monitor",
            Self::BackgroundTask => "background task",
        }
    }

    /// `BACKGROUND_WORK_KINDS[kind].count`: `1 subagent`, `2 monitors`.
    fn count(self, count: usize) -> String {
        let noun = self.singular();
        if count == 1 {
            format!("1 {noun}")
        } else {
            format!("{count} {noun}s")
        }
    }

    /// `backgroundWorkSingleTitle`: one unnamed task.
    fn single_title(self, waiting: bool) -> String {
        let noun = match self {
            Self::BackgroundTask => "a background task".to_owned(),
            kind => format!("a {}", kind.singular()),
        };
        if waiting {
            format!("Waiting on {noun}")
        } else {
            format!("Running {noun}")
        }
    }
}

/// `backgroundWorkKindHoldsCompletion`, or the agent marked it `awaited`: subagents and
/// background tasks hold the run open; commands and monitors are as often a dev server.
#[must_use]
pub fn task_holds(task: &Value) -> bool {
    task.get("awaited").and_then(Value::as_bool) == Some(true)
        || matches!(
            task.get("kind").and_then(Value::as_str),
            Some("subagent" | "background_task")
        )
}

/// `backgroundWorkHoldsCompletion`: whether any task holds the run open.
#[must_use]
pub fn holds_completion(tasks: &[Value]) -> bool {
    tasks.iter().any(task_holds)
}

/// What the background line reads from the turn item that started a task: a command's text, a
/// subagent's progress and when it started. Only the item types background work comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkItemRef {
    id: String,
    native_id: Option<String>,
    command: Option<String>,
    subagent: bool,
    progress: Option<String>,
    started_at: Option<i64>,
    updated_at: i64,
}

impl WorkItemRef {
    /// The parts of a `command_execution`, `subagent` or `dynamic_tool` item the line reads.
    #[must_use]
    pub fn of(item: &Value) -> Option<Self> {
        let kind = item.get("type").and_then(Value::as_str)?;
        if !matches!(kind, "command_execution" | "subagent" | "dynamic_tool") {
            return None;
        }
        let text = |key: &str| item.get(key).and_then(Value::as_str);
        let at = |key: &str| {
            text(key)
                .and_then(|raw| t3_contracts::DateTimeUtc::parse(raw).ok())
                .map(t3_contracts::DateTimeUtc::epoch_millis)
        };
        Some(Self {
            id: text("id")?.to_owned(),
            native_id: item
                .get("nativeItemRef")
                .and_then(|reference| reference.get("nativeId"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
            command: (kind == "command_execution")
                .then(|| text("input").map(str::to_owned))
                .flatten(),
            subagent: kind == "subagent",
            progress: text("progress")
                .map(one_line)
                .filter(|line| !line.is_empty()),
            started_at: at("startedAt"),
            updated_at: at("updatedAt").unwrap_or_default(),
        })
    }

    /// `nativeItemRef.nativeId || id`: the key a pending task names its item by.
    fn key(&self) -> &str {
        self.native_id.as_deref().unwrap_or(&self.id)
    }
}

/// One pending task, for the line and its Details dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundTask {
    /// The task id.
    pub task_id: String,
    /// Its kind.
    pub kind: BackgroundWorkKind,
    /// The line's words for it (`PendingBackgroundWorkItem.label`).
    pub label: String,
    /// Whether that label is the command it runs, which the line sets in monospace.
    pub label_is_command: bool,
    /// The Details dialog's heading for it: its description, else `Command` or its kind.
    pub title: String,
    /// The command it runs.
    pub command: Option<String>,
    /// Whether it holds the run open: `Waiting`, else `Running`.
    pub holds: bool,
    /// The local thread a subagent runs in, which "Open subagent" opens.
    pub child_thread_id: Option<String>,
    /// A subagent's latest progress, on one line.
    pub activity: Option<String>,
    /// When its item started, in Unix milliseconds.
    pub started_at: Option<i64>,
    updated_at: i64,
    /// Whether the dialog tells more about it than the line (`addsToLine`).
    pub adds_to_line: bool,
}

/// The line at the end of the timeline while background work runs (`backgroundWorkNowItem`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundWork {
    /// `Waiting on 1 subagent and 1 monitor`, `Waiting · Audit share links`, `Running 2 monitors`.
    pub title: String,
    /// Whether the work holds the run open.
    pub waiting: bool,
    /// The muted words after the title: the lone task's progress, the newest progress, or every
    /// task's label.
    pub detail: Option<String>,
    /// Every task a command or monitor: the terminal glyph, else the dashed circle.
    pub commands_only: bool,
    /// When the lone task started, which the line's elapsed time counts from.
    pub started_at: Option<i64>,
    /// Whether Details tells more than the line (`repeatsLine` inverted).
    pub details_add: bool,
    /// The tasks, in the order the server lists them (the dialog's order).
    pub tasks: Vec<BackgroundTask>,
}

impl BackgroundWork {
    /// The task ids, which a Stop waits to see go.
    #[must_use]
    pub fn task_ids(&self) -> Vec<String> {
        self.tasks.iter().map(|task| task.task_id.clone()).collect()
    }
}

/// `joinWithAnd`: `a`, `a and b`, `a, b and c`.
fn join_with_and(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [only] => only.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

fn find<'a>(items: &'a [WorkItemRef], task: &Value) -> Option<&'a WorkItemRef> {
    let text = |key: &str| task.get(key).and_then(Value::as_str);
    if let Some(item_id) = text("itemId") {
        return items.iter().rev().find(|item| item.id == item_id);
    }
    let key = text("nativeItemId").or_else(|| text("taskId"))?;
    items.iter().rev().find(|item| item.key() == key)
}

/// The open thread's background work, from its shell's `pendingBackgroundTasks` and the turn
/// items they started; `None` when there is none.
#[must_use]
pub fn background_work(tasks: &[Value], items: &[WorkItemRef]) -> Option<BackgroundWork> {
    let mut rows: Vec<BackgroundTask> = tasks
        .iter()
        .filter_map(|task| task_row(task, items))
        .collect();
    if rows.is_empty() {
        return None;
    }
    let waiting = holds_completion(tasks);
    let dialog_rows = rows.clone();
    // The line lists subagents, commands, monitors, then the rest; the dialog keeps the order.
    rows.sort_by_key(|row| row.kind.order());
    let title = match rows.as_slice() {
        [only] if only.label != only.kind.singular() => {
            let state = if waiting { "Waiting" } else { "Running" };
            format!("{state} · {}", only.label)
        }
        [only] => only.kind.single_title(waiting),
        _ => {
            let mut counts: Vec<(BackgroundWorkKind, usize)> = Vec::new();
            for row in &rows {
                match counts.iter_mut().find(|(kind, _)| *kind == row.kind) {
                    Some((_, count)) => *count += 1,
                    None => counts.push((row.kind, 1)),
                }
            }
            let groups: Vec<String> = counts
                .into_iter()
                .map(|(kind, count)| kind.count(count))
                .collect();
            let groups = join_with_and(&groups);
            if waiting {
                format!("Waiting on {groups}")
            } else {
                format!("Running {groups}")
            }
        }
    };
    let newest = rows
        .iter()
        .filter(|row| row.activity.is_some())
        .max_by_key(|row| row.updated_at);
    let detail = match rows.as_slice() {
        [only] => only.activity.clone(),
        _ => Some(newest.map_or_else(
            || compact_labels(&rows).join(", "),
            |newest| {
                format!(
                    "{}: {}",
                    newest.label,
                    newest.activity.as_deref().unwrap_or_default()
                )
            },
        )),
    };
    let started_at = match rows.as_slice() {
        [only] => only.started_at,
        _ => None,
    };
    let line_label = (rows.len() == 1).then(|| rows[0].label.clone());
    let mut dialog_rows = dialog_rows;
    for row in &mut dialog_rows {
        row.adds_to_line = adds_to_line(row, tasks, line_label.as_deref());
    }
    Some(BackgroundWork {
        title,
        waiting,
        detail,
        commands_only: rows
            .iter()
            .all(|row| row.kind != BackgroundWorkKind::Subagent),
        started_at,
        details_add: dialog_rows.len() != 1 || dialog_rows.iter().any(|row| row.adds_to_line),
        tasks: dialog_rows,
    })
}

const PULL_REQUEST_WATCH: &str = "pull-request-watch:";

/// `compactBackgroundWorkLabels`: two or more pull request watches read as one
/// "Watching pull requests #12 and #34" where the first of them sits.
fn compact_labels(rows: &[BackgroundTask]) -> Vec<String> {
    let watches: Vec<(&str, &str)> = rows
        .iter()
        .filter(|row| row.kind == BackgroundWorkKind::Monitor)
        .filter(|row| row.task_id.starts_with(PULL_REQUEST_WATCH))
        .filter_map(|row| {
            let at = row.task_id.rfind('#')?;
            let digits = &row.task_id[at + 1..];
            (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
                .then(|| (row.task_id.as_str(), &row.task_id[at..]))
        })
        .collect();
    if rows.len() < 2 || watches.len() < 2 {
        return rows.iter().map(|row| row.label.clone()).collect();
    }
    let numbers: Vec<String> = watches
        .iter()
        .map(|(_, number)| (*number).to_owned())
        .collect();
    let unique = numbers
        .iter()
        .collect::<std::collections::HashSet<_>>()
        .len()
        == numbers.len();
    let references = if unique {
        numbers
    } else {
        watches
            .iter()
            .map(|(task_id, _)| task_id[PULL_REQUEST_WATCH.len()..].to_owned())
            .collect()
    };
    let label = format!("Watching pull requests {}", join_with_and(&references));
    let first = watches[0].0;
    rows.iter()
        .filter_map(|row| {
            if row.task_id == first {
                Some(label.clone())
            } else if watches.iter().any(|(task_id, _)| *task_id == row.task_id) {
                None
            } else {
                Some(row.label.clone())
            }
        })
        .collect()
}

/// `addsToLine`: the dialog names it apart from the line, shows its command, or opens its
/// subagent.
fn adds_to_line(row: &BackgroundTask, tasks: &[Value], line_label: Option<&str>) -> bool {
    let description = tasks
        .iter()
        .find(|task| task.get("taskId").and_then(Value::as_str) == Some(&row.task_id))
        .and_then(|task| task.get("description"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|description| !description.is_empty());
    let command = row.command.as_deref().map(str::trim);
    let described_apart = description.is_some_and(|description| Some(description) != command);
    (described_apart && description != line_label)
        || command.is_some_and(|command| Some(command) != line_label)
        || row.child_thread_id.is_some()
}

fn task_row(task: &Value, items: &[WorkItemRef]) -> Option<BackgroundTask> {
    let text = |key: &str| task.get(key).and_then(Value::as_str);
    let task_id = text("taskId").filter(|id| !id.is_empty())?.to_owned();
    let kind = BackgroundWorkKind::from_wire(text("kind"));
    let description = text("description")
        .map(str::trim)
        .filter(|description| !description.is_empty());
    let label = description
        .map(|description| match kind {
            BackgroundWorkKind::Subagent => subagent_title(description).trim().to_owned(),
            BackgroundWorkKind::Command | BackgroundWorkKind::Monitor => {
                command_display_text(description)
            }
            BackgroundWorkKind::BackgroundTask => description.to_owned(),
        })
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| kind.singular().to_owned());
    let item = find(items, task);
    let command = text("command")
        .map(str::to_owned)
        .or_else(|| item.and_then(|item| item.command.clone()));
    let described_apart = description
        .is_some_and(|description| Some(description) != command.as_deref().map(str::trim));
    let title = match (described_apart, &command) {
        (true, _) => description.unwrap_or_default().to_owned(),
        (false, Some(_)) => "Command".to_owned(),
        (false, None) => kind.singular().to_owned(),
    };
    let label_is_command = item
        .and_then(|item| item.command.as_deref())
        .is_some_and(|command| command_display_text(command) == label);
    let subagent = item.filter(|item| item.subagent);
    Some(BackgroundTask {
        child_thread_id: (kind == BackgroundWorkKind::Subagent)
            .then(|| text("childThreadId").map(str::to_owned))
            .flatten(),
        activity: subagent.and_then(|item| item.progress.clone()),
        started_at: item.and_then(|item| item.started_at),
        updated_at: subagent.map_or(0, |item| item.updated_at),
        holds: task_holds(task),
        adds_to_line: false,
        task_id,
        kind,
        label,
        label_is_command,
        title,
        command,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn titles(tasks: &Value) -> String {
        let tasks = tasks.as_array().expect("tasks").clone();
        background_work(&tasks, &[]).expect("work").title
    }

    #[test]
    fn the_line_counts_what_it_waits_on_as_nightly_words_it() {
        assert_eq!(
            titles(&json!([{ "taskId": "a", "kind": "subagent" }])),
            "Waiting on a subagent"
        );
        assert_eq!(
            titles(
                &json!([{ "taskId": "a", "kind": "subagent", "description": "Subagent: /root/fix_ci_job" }])
            ),
            "Waiting · Fix Ci Job"
        );
        assert_eq!(
            titles(&json!([
                { "taskId": "m", "kind": "monitor", "description": "tail -f dev.log" },
                { "taskId": "a", "kind": "subagent", "description": "Audit share links" },
            ])),
            "Waiting on 1 subagent and 1 monitor",
            "subagents count first and a subagent holds the run"
        );
        assert_eq!(
            titles(&json!([
                { "taskId": "a", "kind": "subagent" },
                { "taskId": "b", "kind": "subagent" },
            ])),
            "Waiting on 2 subagents"
        );
        assert_eq!(
            titles(&json!([
                { "taskId": "a", "kind": "monitor" },
                { "taskId": "b", "kind": "monitor" },
            ])),
            "Running 2 monitors",
            "monitors run without holding the run unless awaited"
        );
        assert_eq!(
            titles(&json!([
                { "taskId": "a", "kind": "command", "awaited": true },
                { "taskId": "b", "kind": "monitor" },
                { "taskId": "c", "kind": "background_task" },
            ])),
            "Waiting on 1 command, 1 monitor and 1 background task"
        );
        assert_eq!(
            titles(
                &json!([{ "taskId": "c", "kind": "command", "description": "bash -lc 'vp run dev'" }])
            ),
            "Running · vp run dev"
        );
    }

    #[test]
    fn the_line_shows_progress_and_the_dialog_what_the_line_cannot() {
        let tasks = vec![
            json!({ "taskId": "pull-request-watch:github.com/acme/app#3625", "kind": "monitor",
                    "description": "Watching pull request #3625", "awaited": true }),
            json!({ "taskId": "task-1", "kind": "subagent", "description": "Audit share links",
                    "childThreadId": "child-1" }),
        ];
        let items = [WorkItemRef::of(&json!({
            "id": "item-1", "type": "subagent", "status": "running",
            "nativeItemRef": { "nativeId": "task-1" },
            "progress": "Reading\n  lifecycle.ts",
            "startedAt": "2026-12-09T10:00:00.000Z", "updatedAt": "2026-12-09T10:05:00.000Z",
        }))
        .expect("a subagent item")];
        let work = background_work(&tasks, &items).expect("work");
        assert_eq!(work.title, "Waiting on 1 subagent and 1 monitor");
        assert_eq!(
            work.detail.as_deref(),
            Some("Audit share links: Reading lifecycle.ts")
        );
        assert!(!work.commands_only);
        assert!(work.details_add);
        assert_eq!(work.tasks[0].title, "Watching pull request #3625");
        assert!(work.tasks[0].holds);
        assert_eq!(work.tasks[1].child_thread_id.as_deref(), Some("child-1"));
        assert_eq!(
            work.task_ids(),
            vec![
                "pull-request-watch:github.com/acme/app#3625".to_owned(),
                "task-1".to_owned()
            ]
        );

        let lone = vec![json!({ "taskId": "cmd", "kind": "command", "itemId": "c1" })];
        let items = [WorkItemRef::of(&json!({
            "id": "c1", "type": "command_execution", "status": "running", "input": "vp run dev",
            "startedAt": "2026-12-09T10:00:00.000Z",
        }))
        .expect("a command item")];
        let work = background_work(&lone, &items).expect("work");
        assert_eq!(work.title, "Running a command");
        assert!(work.commands_only);
        assert_eq!(work.tasks[0].title, "Command");
        assert_eq!(work.tasks[0].command.as_deref(), Some("vp run dev"));
        assert!(work.details_add, "its command is more than the line says");
        assert!(work.started_at.is_some());
        assert_eq!(background_work(&[], &items), None);
    }

    #[test]
    fn pull_request_watches_read_as_one() {
        let watch = |number: u32| {
            json!({ "taskId": format!("pull-request-watch:github.com/acme/app#{number}"),
                    "kind": "monitor", "description": format!("Watching pull request #{number}") })
        };
        let tasks = vec![
            watch(12),
            json!({ "taskId": "c", "kind": "command", "description": "vp run dev" }),
            watch(34),
        ];
        let work = background_work(&tasks, &[]).expect("work");
        assert_eq!(work.title, "Running 1 command and 2 monitors");
        assert_eq!(
            work.detail.as_deref(),
            Some("vp run dev, Watching pull requests #12 and #34")
        );
    }
}
