//! Real PTY behaviour of the terminal session manager.

use std::time::Duration;

use t3_pty::manager::{ManagerError, TerminalManager};
use t3_pty::protocol::{
    TerminalClearInput, TerminalCloseInput, TerminalEvent, TerminalOpenInput,
    TerminalSessionSnapshot, TerminalSessionStatus, TerminalWriteInput,
};

/// The id the TS contracts use for a first terminal.
const TERMINAL_ID: &str = "term-1";
/// How long a test waits for the shell to answer.
const BUDGET: Duration = Duration::from_secs(20);

/// An open payload for `thread_id` inside `cwd`.
fn open_input(thread_id: &str, cwd: &str, terminal_id: &str) -> TerminalOpenInput {
    serde_json::from_value(serde_json::json!({
        "threadId": thread_id,
        "terminalId": terminal_id,
        "cwd": cwd,
    }))
    .expect("an open payload")
}

/// A write payload of `data`.
fn write_input(thread_id: &str, data: &str) -> TerminalWriteInput {
    serde_json::from_value(serde_json::json!({
        "threadId": thread_id,
        "terminalId": TERMINAL_ID,
        "data": data,
    }))
    .expect("a write payload")
}

/// The next event carrying `needle`, or a failure once the budget runs out.
async fn wait_for_event(
    receiver: &mut tokio::sync::broadcast::Receiver<TerminalEvent>,
    needle: &str,
) -> TerminalEvent {
    let deadline = tokio::time::Instant::now() + BUDGET;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, receiver.recv())
            .await
            .expect("the terminal answered in time")
            .expect("the session is still open");
        let found = match &event {
            TerminalEvent::Output { data, .. } => data.contains(needle),
            _ => false,
        };
        if found {
            return event;
        }
    }
}

/// Waits until the session's history carries `needle`.
async fn wait_for_history(manager: &TerminalManager, thread_id: &str, needle: &str) -> String {
    let deadline = tokio::time::Instant::now() + BUDGET;
    loop {
        let history = manager
            .observe(thread_id, TERMINAL_ID)
            .expect("the session is open")
            .history();
        if history.contains(needle) {
            return history;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            tokio::time::Instant::now() < deadline,
            "the history never carried {needle}"
        );
    }
}

fn open(manager: &TerminalManager, thread_id: &str, cwd: &str) -> TerminalSessionSnapshot {
    manager
        .open(&open_input(thread_id, cwd, TERMINAL_ID))
        .expect("the terminal opens")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_a_terminal_starts_a_shell() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    let snapshot = open(&manager, "thread-open", &cwd);
    assert_eq!(snapshot.status, TerminalSessionStatus::Running);
    assert_eq!(snapshot.cwd, cwd);
    assert_eq!(snapshot.cols, Some(120));
    assert_eq!(snapshot.rows, Some(30));
    assert_eq!(snapshot.label, "Terminal 1");
    assert_eq!(snapshot.thread_id, "thread-open");
    assert_eq!(snapshot.terminal_id, TERMINAL_ID);
    assert_eq!(snapshot.supports_conditional_writes, Some(true));
    assert!(snapshot.pid.is_some_and(|pid| pid > 0));
    assert_eq!(snapshot.exit_code, None);
    // Re-opening a running terminal reports it again without starting a second shell.
    let again = open(&manager, "thread-open", &cwd);
    assert_eq!(again.pid, snapshot.pid);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writes_reach_the_shell_and_come_back_as_output() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    open(&manager, "thread-echo", &cwd);
    let (snapshot, mut receiver) = manager
        .subscribe("thread-echo", TERMINAL_ID, true)
        .expect("the session subscribes");
    assert!(snapshot.sequence.is_some());
    manager
        .write(&write_input("thread-echo", "echo T3_PTY_MARKER\r"))
        .expect("the write lands");
    let event = wait_for_event(&mut receiver, "T3_PTY_MARKER").await;
    let TerminalEvent::Output { data, target } = &event else {
        panic!("an output event, got {event:?}");
    };
    assert!(target.sequence.is_some());
    assert!(data.contains("T3_PTY_MARKER"));
    let history = wait_for_history(&manager, "thread-echo", "T3_PTY_MARKER").await;
    assert!(history.contains("T3_PTY_MARKER"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resize_and_a_clear_both_report_on_the_snapshot() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    open(&manager, "thread-grid", &cwd);
    manager
        .write(&write_input("thread-grid", "echo T3_PTY_CLEARED\r"))
        .expect("the write lands");
    wait_for_history(&manager, "thread-grid", "T3_PTY_CLEARED").await;
    let resize = serde_json::from_value(serde_json::json!({
        "threadId": "thread-grid",
        "terminalId": TERMINAL_ID,
        "cols": 100,
        "rows": 40,
    }))
    .expect("a resize payload");
    manager.resize(&resize).expect("the resize lands");
    let snapshot = manager
        .observe("thread-grid", TERMINAL_ID)
        .expect("the session is open")
        .snapshot(true);
    assert_eq!(snapshot.cols, Some(100));
    assert_eq!(snapshot.rows, Some(40));
    assert!(!snapshot.history.is_empty());
    let clear = serde_json::from_value::<TerminalClearInput>(serde_json::json!({
        "threadId": "thread-grid",
        "terminalId": TERMINAL_ID,
    }))
    .expect("a clear payload");
    manager.clear(&clear).expect("the clear lands");
    let cleared = manager
        .observe("thread-grid", TERMINAL_ID)
        .expect("the session is open")
        .snapshot(true);
    assert_eq!(cleared.history, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_terminal_kills_its_shell() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    let snapshot = open(&manager, "thread-close", &cwd);
    let pid = snapshot.pid.expect("a shell pid");
    assert!(alive(pid), "the shell runs before the close");
    manager.close(&close("thread-close", Some(TERMINAL_ID)));
    assert_eq!(
        manager.observe("thread-close", TERMINAL_ID).err(),
        Some(ManagerError::SessionLookup {
            thread_id: "thread-close".to_owned(),
            terminal_id: TERMINAL_ID.to_owned(),
        })
    );
    let deadline = tokio::time::Instant::now() + BUDGET;
    while alive(pid) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            tokio::time::Instant::now() < deadline,
            "the shell survived its close"
        );
    }
    assert!(!alive(pid));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exited_shell_reports_its_exit_code() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    open(&manager, "thread-exit", &cwd);
    let (snapshot, mut receiver) = manager
        .subscribe("thread-exit", TERMINAL_ID, true)
        .expect("the session subscribes");
    let pid = snapshot.pid.expect("a shell pid");
    manager
        .write(&write_input("thread-exit", "exit 7\r"))
        .expect("the write lands");
    let deadline = tokio::time::Instant::now() + BUDGET;
    loop {
        let event = tokio::time::timeout(
            deadline.saturating_duration_since(tokio::time::Instant::now()),
            receiver.recv(),
        )
        .await
        .expect("the shell exits")
        .expect("an event");
        let TerminalEvent::Exited {
            exit_code,
            exit_signal,
            ..
        } = event
        else {
            continue;
        };
        assert_eq!(exit_code, Some(7));
        assert_eq!(exit_signal, None);
        break;
    }
    assert!(!alive(pid));
    // Writing to a terminal whose shell is gone is a no-op, like `Manager.ts`.
    assert_eq!(
        manager.write(&write_input("thread-exit", "echo late\r")),
        Ok(())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conditional_write_against_a_gone_process_is_rejected() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    let snapshot = open(&manager, "thread-pid", &cwd);
    let mut input = write_input("thread-pid", "echo hi\r");
    input.expected_pid = Some(snapshot.pid.expect("a pid") + 1);
    assert_eq!(manager.write(&input), Err(ManagerError::ProcessChanged));
    let mut input = write_input("thread-pid", "echo hi\r");
    input.expected_pid = snapshot.pid;
    assert_eq!(manager.write(&input), Ok(()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_terminal_is_never_opened_by_a_follow_up_call() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    let missing = || ManagerError::SessionLookup {
        thread_id: "thread-missing".to_owned(),
        terminal_id: TERMINAL_ID.to_owned(),
    };
    assert_eq!(
        manager.observe("thread-missing", TERMINAL_ID).err(),
        Some(missing())
    );
    assert_eq!(
        manager
            .write(&write_input("thread-missing", "echo hi\r"))
            .err(),
        Some(missing())
    );
    let resize = serde_json::from_value(serde_json::json!({
        "threadId": "thread-missing",
        "terminalId": TERMINAL_ID,
        "cols": 80,
        "rows": 24,
    }))
    .expect("a resize payload");
    // A resize of an unknown terminal is a no-op, so the session stays unknown.
    assert_eq!(manager.resize(&resize), Ok(()));
    assert_eq!(
        manager.observe("thread-missing", TERMINAL_ID).err(),
        Some(missing())
    );
    let attach = serde_json::from_value(serde_json::json!({
        "threadId": "thread-missing",
        "terminalId": TERMINAL_ID,
    }))
    .expect("an attach payload");
    assert_eq!(
        manager.attach(&attach).err(),
        Some(missing()),
        "an attach without a cwd cannot open a terminal"
    );
    let attach = serde_json::from_value(serde_json::json!({
        "threadId": "thread-missing",
        "terminalId": TERMINAL_ID,
        "cwd": cwd,
    }))
    .expect("an attach payload");
    let session = manager.attach(&attach).expect("the attach opens");
    assert!(session.pid().is_some());
    // Closing a thread that holds no terminal is a no-op.
    manager.close(&close("thread-missing", None));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_folder_stops_the_open() {
    let manager = TerminalManager::new();
    assert_eq!(
        manager
            .open(&open_input(
                "thread-gone",
                "/definitely/not/here",
                TERMINAL_ID
            ))
            .err(),
        Some(ManagerError::CwdNotFound {
            cwd: "/definitely/not/here".to_owned(),
        })
    );
    let workspace = tempfile::tempdir().expect("a workspace");
    let file = workspace.path().join("file");
    std::fs::write(&file, "x").expect("write");
    assert_eq!(
        manager
            .open(&open_input(
                "thread-file",
                &file.display().to_string(),
                TERMINAL_ID
            ))
            .err(),
        Some(ManagerError::CwdNotDirectory {
            cwd: file.display().to_string(),
        })
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_manager_kills_the_shells_it_held() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let pids = {
        let manager = TerminalManager::new();
        open(&manager, "thread-drop", &cwd)
            .pid
            .expect("a shell pid")
    };
    let deadline = tokio::time::Instant::now() + BUDGET;
    while alive(pids) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            tokio::time::Instant::now() < deadline,
            "the shell survived its manager"
        );
    }
    assert!(!alive(pids));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_terminals_of_one_thread_close_with_the_thread() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    open(&manager, "thread-all", &cwd);
    manager
        .open(&open_input("thread-all", &cwd, "term-2"))
        .expect("the second terminal opens");
    open(&manager, "thread-other", &cwd);
    manager.close(&close("thread-all", None));
    assert_eq!(
        manager
            .observe("thread-all", TERMINAL_ID)
            .err()
            .map(|error| format!("{error}")),
        Some("unknown terminal thread: thread-all, terminal: term-1".to_owned())
    );
    assert_eq!(
        manager
            .observe("thread-all", "term-2")
            .err()
            .map(|error| format!("{error}")),
        Some("unknown terminal thread: thread-all, terminal: term-2".to_owned())
    );
    assert!(manager.observe("thread-other", TERMINAL_ID).is_ok());
    manager.close(&close("thread-other", Some(TERMINAL_ID)));
    assert!(manager.observe("thread-other", TERMINAL_ID).is_err());
}

/// A close payload for `thread_id`, for one terminal or for the whole thread.
fn close(thread_id: &str, terminal_id: Option<&str>) -> TerminalCloseInput {
    let payload = match terminal_id {
        Some(terminal_id) => serde_json::json!({
            "threadId": thread_id,
            "terminalId": terminal_id,
        }),
        None => serde_json::json!({ "threadId": thread_id }),
    };
    serde_json::from_value(payload).expect("a close payload")
}

/// Whether `pid` still names a process, which a signal-zero `kill` answers. A zombie is gone:
/// an orphaned grandchild of a killed shell can stay one when nobody reaps it.
fn alive(pid: i64) -> bool {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    kill(Pid::from_raw(pid), None).is_ok() && !reaped_zombie(pid.into())
}

/// Whether `pid` reads as a zombie in `procfs`, the reaper-less case `kill` still answers for.
fn reaped_zombie(pid: i64) -> bool {
    let Ok(raw) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // The state follows the command name, which may itself hold spaces and parentheses.
    raw.rsplit_once(')')
        .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
}

/// A clear payload placeholder for the compiler's unused-import check.
#[allow(dead_code)]
fn unused(clear: TerminalClearInput) -> TerminalClearInput {
    clear
}

/// A list of pids every one of which is killed when the guard goes away, so a failing assertion
/// never leaves a shell or a job behind.
#[derive(Default)]
struct PidGuard(Vec<i64>);

impl PidGuard {
    /// Adds `pid` to the list the guard kills.
    fn push(&mut self, pid: i64) {
        self.0.push(pid);
    }
}

impl Drop for PidGuard {
    fn drop(&mut self) {
        for pid in &self.0 {
            let Ok(raw) = i32::try_from(*pid) else {
                continue;
            };
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(raw),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }
}

/// The number a `LABEL123` line carries, read from the first line whose last label is followed
/// by digits only. The typed line echoes the label with a `$` after it, and output that lands
/// after a redrawn prompt shares its line, so neither a prefix nor the first label is enough.
fn job_pid(history: &str, label: &str) -> Option<i64> {
    history.lines().find_map(|line| {
        let line = line.trim();
        let digits = &line[line.rfind(label)? + label.len()..];
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        digits.parse::<i64>().ok()
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_terminal_kills_its_background_jobs() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    let mut guard = PidGuard::default();
    let snapshot = open(&manager, "thread-jobs", &cwd);
    let shell = snapshot.pid.expect("a shell pid");
    guard.push(shell);
    // An interactive shell gives a background job its own process group.
    manager
        .write(&write_input(
            "thread-jobs",
            "sleep 300 & echo JOB_PID=$!; setsid sh -c 'echo DAEMON_PID=$$; exec sleep 301' &\n",
        ))
        .expect("the write lands");
    let deadline = tokio::time::Instant::now() + BUDGET;
    let jobs = loop {
        let history = wait_for_history(&manager, "thread-jobs", "DAEMON_PID=").await;
        if let (Some(job), Some(daemon)) = (
            job_pid(&history, "JOB_PID="),
            job_pid(&history, "DAEMON_PID="),
        ) {
            guard.push(job);
            guard.push(daemon);
            break [job, daemon];
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "no job pids in {history}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(
        jobs.iter().all(|pid| alive(*pid)),
        "the jobs run before the close"
    );
    let started = tokio::time::Instant::now();
    manager.close(&close("thread-jobs", Some(TERMINAL_ID)));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a daemon holding the PTY must not stall the close"
    );
    let deadline = tokio::time::Instant::now() + BUDGET;
    while alive(shell) || alive(jobs[0]) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            tokio::time::Instant::now() < deadline,
            "a background job survived its terminal: shell {} job {}",
            alive(shell),
            alive(jobs[0])
        );
    }
    // The daemon left the shell's session on purpose; only its captured pid is cleaned up.
    let Ok(raw) = i32::try_from(jobs[1]) else {
        panic!("the daemon pid does not fit a raw pid");
    };
    let _ = nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(raw),
        nix::sys::signal::Signal::SIGKILL,
    );
    let deadline = tokio::time::Instant::now() + BUDGET;
    while alive(jobs[1]) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            tokio::time::Instant::now() < deadline,
            "the daemon survived its cleanup"
        );
    }
}

/// Writes `data` and waits for the shell to report its exit.
async fn wait_for_exit(manager: &TerminalManager, thread_id: &str, data: &str) {
    let session = manager
        .observe(thread_id, TERMINAL_ID)
        .expect("the session is open");
    let (_snapshot, mut receiver) = manager
        .subscribe(thread_id, TERMINAL_ID, false)
        .expect("the session subscribes");
    manager
        .write(&write_input(thread_id, data))
        .expect("the write lands");
    let deadline = tokio::time::Instant::now() + BUDGET;
    loop {
        let event = tokio::time::timeout(
            deadline.saturating_duration_since(tokio::time::Instant::now()),
            receiver.recv(),
        )
        .await
        .expect("the shell exits")
        .expect("an event");
        if matches!(event, TerminalEvent::Exited { .. }) {
            break;
        }
    }
    assert_eq!(session.pid(), None, "case a reaped shell carries no pid");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restarted_session_waits_for_its_new_reader() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    let first = open(&manager, "thread-reader", &cwd);
    let mut guard = PidGuard::default();
    guard.push(first.pid.expect("a shell pid"));
    wait_for_exit(&manager, "thread-reader", "exit\r").await;
    let restarted = open(&manager, "thread-reader", &cwd);
    assert_eq!(restarted.status, TerminalSessionStatus::Running);
    assert_ne!(
        restarted.pid, first.pid,
        "case the restart spawns a new shell"
    );
    guard.push(restarted.pid.expect("the restarted shell pid"));
    let (_snapshot, mut receiver) = manager
        .subscribe("thread-reader", TERMINAL_ID, false)
        .expect("the session subscribes");
    manager
        .write(&write_input("thread-reader", "echo T3_RESTART_MARKER\r"))
        .expect("the write lands");
    manager
        .write(&write_input("thread-reader", "exit\r"))
        .expect("the write lands");
    let deadline = tokio::time::Instant::now() + BUDGET;
    let mut saw_output = false;
    loop {
        let event = tokio::time::timeout(
            deadline.saturating_duration_since(tokio::time::Instant::now()),
            receiver.recv(),
        )
        .await
        .expect("the restarted shell answers")
        .expect("an event");
        match event {
            TerminalEvent::Output { data, .. } if data.contains("T3_RESTART_MARKER") => {
                saw_output = true;
            }
            TerminalEvent::Exited { .. } => break,
            _ => {}
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the restarted shell never exited"
        );
    }
    assert!(
        saw_output,
        "case the restarted reader drains before the exit"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_of_another_folder_restarts_the_session() {
    let first_workspace = tempfile::tempdir().expect("a workspace");
    let second_workspace = tempfile::tempdir().expect("another workspace");
    let first_cwd = first_workspace.path().display().to_string();
    let second_cwd = second_workspace.path().display().to_string();
    let manager = TerminalManager::new();
    let mut guard = PidGuard::default();
    let first = open(&manager, "thread-cwd", &first_cwd);
    guard.push(first.pid.expect("a shell pid"));
    let moved = manager
        .open(&TerminalOpenInput {
            cwd: second_cwd.clone(),
            ..open_input("thread-cwd", &first_cwd, TERMINAL_ID)
        })
        .expect("the moved terminal opens");
    guard.push(moved.pid.expect("the restarted shell pid"));
    assert_eq!(
        moved.cwd, second_cwd,
        "case the snapshot carries the new cwd"
    );
    assert_ne!(
        moved.pid, first.pid,
        "case a changed cwd restarts the shell"
    );
    assert_eq!(moved.history, "", "case the old history is dropped");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_of_another_grid_resizes_a_running_session() {
    let workspace = tempfile::tempdir().expect("a workspace");
    let cwd = workspace.path().display().to_string();
    let manager = TerminalManager::new();
    let mut guard = PidGuard::default();
    let first = open(&manager, "thread-grid-open", &cwd);
    guard.push(first.pid.expect("a shell pid"));
    let resized = manager
        .open(&TerminalOpenInput {
            cols: Some(100),
            rows: Some(40),
            ..open_input("thread-grid-open", &cwd, TERMINAL_ID)
        })
        .expect("the resized terminal opens");
    assert_eq!(resized.pid, first.pid, "case a grid change keeps the shell");
    assert_eq!(
        resized.cols,
        Some(100),
        "case the snapshot carries the columns"
    );
    assert_eq!(resized.rows, Some(40), "case the snapshot carries the rows");
}
