//! The Cursor ("Grok Build"), Grok and Muse Code drivers: the recorded TS transcripts under
//! `apps/server/src/orchestration-v2/testkit/fixtures` replayed through the Rust parsers, and the
//! drivers driven end-to-end against child processes that replay those transcripts (or scripted
//! ones) over the real stdio protocols — full turns, resume, tools, usage, approvals, crashes,
//! interrupts and process-group cleanup.

// reason: tests may panic on an unexpected fixture shape or a transport failure.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};

use t3_provider::drivers::cursor_driver::{
    CursorDriver, CursorDriverConfig, CursorFrame, CursorRunResult, CursorRunStatus,
    CursorTurnOutcome, CursorTurnProjector, CursorUpdate, parse_cursor_frame,
};
use t3_provider::drivers::grok_driver::{
    GROK_COST_USD_TICKS_PER_DOLLAR, GROK_RETIRED_MESSAGE, GrokDriver, parse_grok_frame,
};
use t3_provider::drivers::muse_driver::{
    MuseDriver, MuseDriverConfig, MuseFrame, MuseTurnOutcome, MuseTurnProjector, parse_muse_frame,
};
use t3_provider::drivers::{ApprovalBroker, ApprovalDecision};
use t3_provider::traits::{ProviderDriver, ProviderRuntimeEvent, ProviderTurnRequest};

// ---------------------------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------------------------

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../apps/server/src/orchestration-v2/testkit/fixtures")
}

/// Every recorded transcript named `file` (sorted by scenario).
fn transcripts(file: &str) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(fixtures_dir())
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path().join(file);
            path.is_file()
                .then(|| (entry.file_name().to_string_lossy().into_owned(), path))
        })
        .collect();
    found.sort();
    found
}

fn read_entries(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

macro_rules! require_node {
    () => {
        if !node_available() {
            eprintln!("skipping: node is not on PATH");
            return;
        }
    };
}

fn request(input: &str, runtime_mode: &str, resume: Option<String>) -> ProviderTurnRequest {
    let mut projection = Map::new();
    projection.insert(
        "thread".to_owned(),
        json!({"runtimeMode": runtime_mode, "interactionMode": "default"}),
    );
    ProviderTurnRequest {
        thread_id: "thread-1".to_owned(),
        run_id: "run-1".to_owned(),
        provider_instance_id: "test".to_owned(),
        driver: "driver".to_owned(),
        cwd: Some(std::env::temp_dir().to_string_lossy().into_owned()),
        input_text: input.to_owned(),
        model: None,
        projection,
        resume,
    }
}

fn is_terminal(event: &ProviderRuntimeEvent) -> bool {
    matches!(
        event,
        ProviderRuntimeEvent::TurnCompleted { .. }
            | ProviderRuntimeEvent::TurnInterrupted
            | ProviderRuntimeEvent::TurnFailed { .. }
    )
}

/// Runs one turn, calling `on_event` for each event (it may interrupt or answer approvals), and
/// returns every event. Fails if the turn does not settle with exactly one, final, terminal event.
async fn run_case<D, F>(
    driver: D,
    request: ProviderTurnRequest,
    mut on_event: F,
) -> Vec<ProviderRuntimeEvent>
where
    D: ProviderDriver + 'static,
    F: FnMut(&ProviderRuntimeEvent, &watch::Sender<bool>),
{
    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let (interrupt_tx, interrupt_rx) = watch::channel(false);
    let task = tokio::spawn(async move { driver.run_turn(request, events_tx, interrupt_rx).await });
    let mut seen = Vec::new();
    let collect = async {
        while let Some(event) = events_rx.recv().await {
            on_event(&event, &interrupt_tx);
            seen.push(event);
        }
    };
    tokio::time::timeout(Duration::from_secs(30), collect)
        .await
        .expect("the turn's event stream did not end");
    tokio::time::timeout(Duration::from_secs(30), task)
        .await
        .expect("the driver did not return")
        .unwrap()
        .unwrap();
    assert_eq!(
        seen.iter().filter(|event| is_terminal(event)).count(),
        1,
        "exactly one terminal event: {seen:#?}"
    );
    assert!(
        is_terminal(seen.last().unwrap()),
        "the terminal event is last: {seen:#?}"
    );
    seen
}

fn assistant_text(events: &[ProviderRuntimeEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ProviderRuntimeEvent::AssistantDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn count<F: Fn(&ProviderRuntimeEvent) -> bool>(events: &[ProviderRuntimeEvent], test: F) -> usize {
    events.iter().filter(|event| test(event)).count()
}

fn log_lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn write_jsonl(dir: &Path, name: &str, entries: &[Value]) -> PathBuf {
    let path = dir.join(name);
    let text = entries
        .iter()
        .map(|entry| entry.to_string() + "\n")
        .collect::<String>();
    std::fs::write(&path, text).unwrap();
    path
}

/// True while `pid` exists and is not a zombie.
fn process_alive(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit(')')
            .next()
            .and_then(|rest| rest.split_whitespace().next())
            != Some("Z")
    })
}

/// Waits (bounded) for an external process to die; process death has no in-process signal.
async fn wait_dead(pid: i32) -> bool {
    for _ in 0..100 {
        if !process_alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// Reads the `mock-pid sleeper-pid` file a mock's `sleeper` step writes.
async fn read_pids(path: &Path) -> (i32, i32) {
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(path) {
            let pids: Vec<i32> = text
                .split_whitespace()
                .filter_map(|pid| pid.parse().ok())
                .collect();
            if pids.len() == 2 {
                return (pids[0], pids[1]);
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the mock never wrote its pid file");
}

/// What both mocks share: stdin as a queue of parsed lines, and the scripted steps `exit` (with
/// stderr), `sleeper` (a grandchild in the mock's process group; both pids go to `pidFile`) and
/// `hang` (never answer again).
const MOCK_PRELUDE: &str = r#"
import fs from "node:fs";
import readline from "node:readline";
import { spawn } from "node:child_process";

const log = (line) => fs.appendFileSync(logPath, line + "\n");
fs.writeFileSync(logPath + ".env", JSON.stringify({ type: "mockEnv", meta: process.env.META_API_KEY ?? null, metaLower: process.env.meta_api_key ?? null }));
const write = (frame) => process.stdout.write(JSON.stringify(frame) + "\n");
const queue = [];
let wake = null;
let ended = false;
const rl = readline.createInterface({ input: process.stdin });
rl.on("close", () => { ended = true; wake?.(); });
async function next(matches) {
  for (;;) {
    const at = queue.findIndex(matches);
    if (at >= 0) return queue.splice(at, 1)[0];
    if (ended) process.exit(0);
    await new Promise((resolve) => { wake = resolve; });
    wake = null;
  }
}
async function special(entry) {
  switch (entry.type) {
    case "exit":
      process.stderr.write(entry.stderr ?? "", () => process.exit(entry.code));
      await new Promise(() => {});
      return true;
    case "sleeper": {
      const sleeper = spawn("sleep", ["60"], { stdio: "ignore" });
      fs.writeFileSync(entry.pidFile, `${process.pid} ${sleeper.pid}`);
      return true;
    }
    case "hang":
      await new Promise(() => {});
      return true;
    case "closeStdin":
      process.stdin.destroy();
      return true;
    case "stderr":
      process.stderr.write(entry.text ?? "");
      return true;
    case "closeStdoutThenStderr":
      process.stdout.end();
      setTimeout(() => {
        process.stderr.write(entry.stderr ?? "", () => process.exit(entry.code));
      }, entry.delay ?? 100);
      await new Promise(() => {});
      return true;
    default:
      return false;
  }
}
async function finish() {
  while (!ended) await new Promise((resolve) => { wake = resolve; });
  process.exit(0);
}
"#;

// ---------------------------------------------------------------------------------------------
// Cursor ("Grok Build")
// ---------------------------------------------------------------------------------------------

/// Replays a recorded `cursor-agent-sdk.local` transcript as the worker protocol: `agent.open` /
/// `run.start` / `run.cancel` / `run.steer` expectations wait for `open` / `send` / `cancel` /
/// `steer` requests, and `agent.opened` / `run.started` / `interaction.update` / `run.completed`
/// become responses, `delta` and `runDone` frames. `skipRuns` resumes at a later run.
const CURSOR_WORKER_MOCK: &str = r#"
const [transcriptPath, logPath, skipRunsArg] = process.argv.slice(2);
//PRELUDE//
const skipRuns = Number(skipRunsArg ?? 0);
let entries = fs.readFileSync(transcriptPath, "utf8").split("\n").filter(Boolean)
  .map((line) => JSON.parse(line)).filter((entry) => entry.type !== "transcript_start");
if (skipRuns > 0) {
  const openAt = entries.findIndex((entry) => entry.frame?.type === "agent.open");
  let seen = 0;
  const cut = entries.findIndex((entry) => entry.frame?.type === "run.completed" && ++seen === skipRuns);
  entries = [...entries.slice(openAt, openAt + 2), ...entries.slice(cut + 1)];
}
rl.on("line", (line) => {
  log(line);
  const request = JSON.parse(line);
  if (request.type === "close") {
    write({ type: "response", id: request.id, ok: true, result: null });
    process.exit(0);
  }
  if (request.type === "cancel") write({ type: "response", id: request.id, ok: true, result: null });
  queue.push(request);
  wake?.();
});
const WORKER = { "agent.open": "open", "run.start": "send", "run.cancel": "cancel", "run.steer": "steer" };
const ids = {};
for (const entry of entries) {
  if (await special(entry)) continue;
  const frame = entry.frame ?? {};
  if (entry.type === "expect_outbound") {
    const type = WORKER[frame.type];
    if (type === undefined) continue;
    ids[type] = (await next((request) => request.type === type)).id;
    continue;
  }
  switch (frame.type) {
    case "agent.opened": write({ type: "response", id: ids.open, ok: true, result: { agentId: frame.agentId } }); break;
    case "agent.open.failed": write({ type: "response", id: ids.open, ok: false, error: frame.error }); break;
    case "run.started": write({ type: "response", id: ids.send, ok: true, result: { runId: frame.runId, agentId: frame.agentId } }); break;
    case "interaction.update": write({ type: "delta", sendId: ids.send, update: frame.update }); break;
    case "run.completed": write({ type: "runDone", sendId: ids.send, ok: true, result: frame.result }); break;
    case "run.steered": write({ type: "response", id: ids.steer, ok: true, result: frame.outcome }); break;
  }
}
await finish();
"#;

struct CursorMock {
    dir: tempfile::TempDir,
    script: PathBuf,
    log: PathBuf,
}

impl CursorMock {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("cursor_worker_mock.mjs");
        std::fs::write(
            &script,
            CURSOR_WORKER_MOCK.replace("//PRELUDE//", MOCK_PRELUDE),
        )
        .unwrap();
        let log = dir.path().join("worker.log");
        Self { dir, script, log }
    }

    fn config(&self, transcript: &Path, skip_runs: usize) -> CursorDriverConfig {
        CursorDriverConfig {
            program: "node".to_owned(),
            args: vec![
                self.script.to_string_lossy().into_owned(),
                transcript.to_string_lossy().into_owned(),
                self.log.to_string_lossy().into_owned(),
                skip_runs.to_string(),
            ],
            ..CursorDriverConfig::default()
        }
    }

    fn driver(&self, transcript: &Path, skip_runs: usize) -> CursorDriver {
        CursorDriver::new(self.config(transcript, skip_runs))
    }

    fn requests(&self) -> Vec<Value> {
        log_lines(&self.log)
    }
}

fn cursor_fixture(scenario: &str) -> PathBuf {
    fixtures_dir()
        .join(scenario)
        .join("cursor_transcript.ndjson")
}

/// The recorded (normalized) `agent.open` options.
fn recorded_open_options(transcript: &Path) -> Value {
    let open = read_entries(transcript)
        .into_iter()
        .find(|entry| entry.pointer("/frame/type") == Some(&json!("agent.open")))
        .unwrap();
    open["frame"]["options"].clone()
}

/// Checks one recorded run's projection against the SDK's own `RunResult`.
fn check_cursor_run(
    scenario: &str,
    projector: &mut CursorTurnProjector,
    events: &mut Vec<ProviderRuntimeEvent>,
    result_frame: &Value,
) {
    let worker = json!({"type": "runDone", "sendId": 2, "ok": true, "result": result_frame});
    let CursorFrame::RunDone { result, .. } = parse_cursor_frame(&worker) else {
        panic!("{scenario}: runDone did not parse");
    };
    let usage = projector.usage();
    let (closing, outcome) = projector.finish(&result, false, None);
    events.extend(closing);
    let result = result.unwrap();
    match result.status {
        CursorRunStatus::Finished => {
            assert_eq!(outcome, CursorTurnOutcome::Completed, "{scenario}");
        }
        CursorRunStatus::Cancelled => {
            assert_eq!(outcome, CursorTurnOutcome::Interrupted, "{scenario}");
        }
        _ => {}
    }
    let started = count(events, |event| {
        matches!(event, ProviderRuntimeEvent::ToolCallStarted { .. })
    });
    let completed = count(events, |event| {
        matches!(event, ProviderRuntimeEvent::ToolCallCompleted { .. })
    });
    assert_eq!(started, completed, "{scenario}: every tool settles once");
    if let Some(answer) = result
        .result
        .as_deref()
        .map(str::trim)
        .filter(|answer| !answer.is_empty())
    {
        assert!(
            assistant_text(events).contains(answer),
            "{scenario}: {answer:?} not in {:?}",
            assistant_text(events)
        );
    }
    // The summed `turn-ended` usage is the SDK's cumulative run usage.
    if let (Some(usage), Some(total)) = (usage, result.usage.as_ref()) {
        assert_eq!(
            json!(usage.input_tokens),
            total["inputTokens"],
            "{scenario}"
        );
        assert_eq!(
            json!(usage.output_tokens),
            total["outputTokens"],
            "{scenario}"
        );
        assert_eq!(
            json!(usage.cache_read_tokens),
            total["cacheReadTokens"],
            "{scenario}"
        );
    }
}

#[test]
fn cursor_parser_replays_every_recorded_transcript() {
    let transcripts = transcripts("cursor_transcript.ndjson");
    assert!(transcripts.len() >= 10, "found {transcripts:?}");
    let mut runs = 0;
    let mut tools = 0;
    let mut plans = 0;
    for (scenario, path) in transcripts {
        let mut projector: Option<CursorTurnProjector> = None;
        let mut events: Vec<ProviderRuntimeEvent> = Vec::new();
        for entry in read_entries(&path) {
            let frame = &entry["frame"];
            match frame["type"].as_str() {
                Some("run.started") => {
                    projector = Some(CursorTurnProjector::new(frame["runId"].as_str().unwrap()));
                    events.clear();
                }
                Some("interaction.update") => {
                    let worker = json!({"type": "delta", "sendId": 2, "update": frame["update"]});
                    let CursorFrame::Delta { send_id: 2, update } = parse_cursor_frame(&worker)
                    else {
                        panic!("{scenario}: a delta did not parse");
                    };
                    events.extend(projector.as_mut().unwrap().apply(&update));
                }
                Some("run.completed") => {
                    runs += 1;
                    check_cursor_run(
                        &scenario,
                        projector.as_mut().unwrap(),
                        &mut events,
                        &frame["result"],
                    );
                    tools += count(&events, |event| {
                        matches!(event, ProviderRuntimeEvent::ToolCallStarted { .. })
                    });
                    plans += count(&events, |event| {
                        matches!(event, ProviderRuntimeEvent::PlanUpdated { .. })
                    });
                }
                _ => {}
            }
        }
    }
    assert_eq!(runs, 14);
    assert!(tools >= 15, "tools projected: {tools}");
    assert!(plans >= 1, "the todo_list transcript projects a plan");
}

#[tokio::test]
async fn cursor_replays_the_simple_turn_end_to_end() {
    require_node!();
    let mock = CursorMock::new();
    let transcript = cursor_fixture("simple");
    let events = run_case(
        mock.driver(&transcript, 0),
        request(
            "Respond with the following text: fixture simple ok",
            "full-access",
            None,
        ),
        |_, _| {},
    )
    .await;
    assert_eq!(
        events[0],
        ProviderRuntimeEvent::SessionReady {
            native_thread_id: "agent-8f8933e5-b50d-4c9b-aaf3-5bd1fadda6f6".to_owned()
        }
    );
    assert_eq!(
        events[1],
        ProviderRuntimeEvent::TurnStarted {
            native_turn_id: "run-42618f51-5137-4daa-8d57-c514aeed4187".to_owned()
        }
    );
    assert!(
        count(&events, |event| matches!(
            event,
            ProviderRuntimeEvent::ReasoningDelta { .. }
        )) > 0
    );
    assert_eq!(assistant_text(&events).trim(), "fixture simple ok");
    assert!(
        count(&events, |event| matches!(
            event,
            ProviderRuntimeEvent::AssistantCompleted { .. }
        )) > 0
    );
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::TokenUsage { usage } if usage["inputTokens"].as_u64().is_some_and(|tokens| tokens > 0)
    )));
    assert!(matches!(
        events.last(),
        Some(ProviderRuntimeEvent::TurnCompleted { .. })
    ));

    // The worker saw open -> send -> close, with the options the TS adapter recorded.
    let requests = mock.requests();
    let types: Vec<&str> = requests
        .iter()
        .map(|request| request["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["open", "send", "close"]);
    let open = &requests[0];
    assert_eq!(open["operation"], "create");
    let recorded = recorded_open_options(&transcript);
    let local = &open["options"]["local"];
    assert_eq!(open["options"]["mode"], recorded["mode"]);
    assert_eq!(local["autoReview"], recorded["local"]["autoReview"]);
    assert_eq!(local["settingSources"], recorded["local"]["settingSources"]);
    assert_eq!(
        local["sandboxOptions"]["enabled"],
        recorded["local"]["sandboxEnabled"]
    );
    assert_eq!(
        local["enableAgentRetries"],
        recorded["local"]["enableAgentRetries"]
    );
    assert_eq!(requests[1]["sessionId"], open["id"]);
    assert_eq!(
        requests[1]["message"],
        "Respond with the following text: fixture simple ok"
    );
}

#[tokio::test]
async fn cursor_projects_recorded_tool_calls_with_typed_kinds() {
    require_node!();
    let mock = CursorMock::new();
    let events = run_case(
        mock.driver(&cursor_fixture("tool_call_read_only"), 0),
        request("inspect the workspace", "full-access", None),
        |_, _| {},
    )
    .await;
    let started: Vec<(String, Option<String>)> = events
        .iter()
        .filter_map(|event| match event {
            ProviderRuntimeEvent::ToolCallStarted { item_key, kind, .. } => {
                Some((item_key.clone(), kind.clone()))
            }
            _ => None,
        })
        .collect();
    assert!(!started.is_empty());
    for (item_key, kind) in &started {
        assert!(
            matches!(kind.as_deref(), Some("read" | "search" | "execute")),
            "{kind:?}"
        );
        assert!(
            events.iter().any(|done| matches!(
                done,
                ProviderRuntimeEvent::ToolCallCompleted { item_key: key, success: true, .. } if key == item_key
            )),
            "{item_key} completes successfully"
        );
    }
    assert!(matches!(
        events.last(),
        Some(ProviderRuntimeEvent::TurnCompleted { .. })
    ));
}

#[tokio::test]
async fn cursor_projects_the_recorded_todo_list_as_a_plan() {
    require_node!();
    let mock = CursorMock::new();
    let events = run_case(
        mock.driver(&cursor_fixture("todo_list"), 0),
        request("make a todo list", "full-access", None),
        |_, _| {},
    )
    .await;
    let last_plan = events
        .iter()
        .rev()
        .find_map(|event| match event {
            ProviderRuntimeEvent::PlanUpdated { entries } => Some(entries.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        last_plan,
        json!([
            {"content": "inspect package.json", "status": "completed"},
            {"content": "inspect tsconfig.json", "status": "completed"},
            {"content": "report completion", "status": "completed"},
        ])
    );
}

#[tokio::test]
async fn cursor_resumes_the_agent_for_the_second_turn() {
    require_node!();
    let transcript = cursor_fixture("multi_turn");
    let first_mock = CursorMock::new();
    let first = run_case(
        first_mock.driver(&transcript, 0),
        request("first", "full-access", None),
        |_, _| {},
    )
    .await;
    let ProviderRuntimeEvent::SessionReady { native_thread_id } = &first[0] else {
        panic!("the first turn opened no session: {first:#?}");
    };
    assert_eq!(assistant_text(&first).trim(), "first fixture turn complete");

    let second_mock = CursorMock::new();
    let second = run_case(
        second_mock.driver(&transcript, 1),
        request("second", "full-access", Some(native_thread_id.clone())),
        |_, _| {},
    )
    .await;
    assert_eq!(
        assistant_text(&second).trim(),
        "second fixture turn complete"
    );
    assert!(matches!(
        second.last(),
        Some(ProviderRuntimeEvent::TurnCompleted { .. })
    ));
    let open = &second_mock.requests()[0];
    assert_eq!(open["type"], "open");
    assert_eq!(open["operation"], "resume");
    assert_eq!(open["agentId"], json!(native_thread_id));
    assert!(open["storeCwd"].is_string());
}

#[tokio::test]
async fn cursor_interrupt_mid_tool_sends_cancel_and_settles_the_tool() {
    require_node!();
    let mock = CursorMock::new();
    let events = run_case(
        mock.driver(&cursor_fixture("turn_interrupt_mid_tool"), 0),
        request("run a long command", "full-access", None),
        |event, interrupt| {
            if matches!(event, ProviderRuntimeEvent::ToolCallStarted { .. }) {
                interrupt.send_replace(true);
            }
        },
    )
    .await;
    assert!(matches!(
        events.last(),
        Some(ProviderRuntimeEvent::TurnInterrupted)
    ));
    let (tool, kind) = events
        .iter()
        .find_map(|event| match event {
            ProviderRuntimeEvent::ToolCallStarted { item_key, kind, .. } => {
                Some((item_key.clone(), kind.clone()))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(kind.as_deref(), Some("execute"));
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ToolCallCompleted { item_key, success: false, .. } if *item_key == tool
    )));
    let requests = mock.requests();
    let send = requests
        .iter()
        .find(|request| request["type"] == "send")
        .unwrap();
    let cancel = requests
        .iter()
        .find(|request| request["type"] == "cancel")
        .unwrap();
    assert_eq!(cancel["sendId"], send["id"]);
    assert_eq!(requests.last().unwrap()["type"], "close");
}

fn cursor_script(steps: &[Value]) -> Vec<Value> {
    let mut entries = vec![
        json!({"type": "expect_outbound", "frame": {"type": "agent.open"}}),
        json!({"type": "emit_inbound", "frame": {"type": "agent.opened", "agentId": "agent-s"}}),
        json!({"type": "expect_outbound", "frame": {"type": "run.start"}}),
        json!({"type": "emit_inbound", "frame": {"type": "run.started", "runId": "run-s", "agentId": "agent-s"}}),
    ];
    entries.extend_from_slice(steps);
    entries
}

fn cursor_update(update: &Value) -> Value {
    json!({"type": "emit_inbound", "frame": {"type": "interaction.update", "update": update}})
}

fn cursor_done(status: &str) -> Value {
    json!({"type": "emit_inbound", "frame": {"type": "run.completed", "result": {"id": "run-s", "status": status}}})
}

#[tokio::test]
async fn cursor_tool_results_usage_and_policy_follow_the_sdk() {
    require_node!();
    let mock = CursorMock::new();
    let script = write_jsonl(
        mock.dir.path(),
        "tools.ndjson",
        &cursor_script(&[
            cursor_update(
                &json!({"type": "tool-call-started", "callId": "c1", "modelCallId": "m",
                "toolCall": {"type": "shell", "args": {"command": "false"}}}),
            ),
            cursor_update(
                &json!({"type": "tool-call-completed", "callId": "c1", "modelCallId": "m",
                "toolCall": {"type": "shell", "args": {"command": "false"},
                    "result": {"status": "success", "value": {"exitCode": 1, "stdout": "", "stderr": "no"}}}}),
            ),
            cursor_update(
                &json!({"type": "tool-call-completed", "callId": "c2", "modelCallId": "m",
                "toolCall": {"type": "mcp",
                    "args": {"providerIdentifier": "t3-code", "toolName": "thread_list", "args": {"limit": 1}},
                    "result": {"status": "success", "value": {"isError": false, "content": [{"text": {"text": "[]"}}]}}}}),
            ),
            cursor_update(&json!({"type": "text-delta", "text": "done"})),
            cursor_update(&json!({"type": "turn-ended", "usage": {
                "inputTokens": 100, "outputTokens": 7, "cacheReadTokens": 40, "cacheWriteTokens": 2, "reasoningTokens": 3}})),
            cursor_done("finished"),
        ]),
    );
    let events = run_case(
        mock.driver(&script, 0),
        request("go", "auto", None),
        |_, _| {},
    )
    .await;
    assert!(events.contains(&ProviderRuntimeEvent::ToolCallStarted {
        item_key: "c1".to_owned(),
        title: "shell".to_owned(),
        input: json!({"command": "false"}),
        kind: Some("execute".to_owned()),
    }));
    // The SDK reports a non-zero exit as success; the projection does not.
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ToolCallCompleted { item_key, success: false, .. } if item_key == "c1"
    )));
    assert!(events.contains(&ProviderRuntimeEvent::ToolCallStarted {
        item_key: "c2".to_owned(),
        title: "mcp__t3-code__thread_list".to_owned(),
        input: json!({"limit": 1}),
        kind: None,
    }));
    assert!(events.contains(&ProviderRuntimeEvent::ToolCallCompleted {
        item_key: "c2".to_owned(),
        output: json!({"isError": false, "content": [{"type": "text", "text": "[]"}]}),
        success: true,
    }));
    assert!(events.contains(&ProviderRuntimeEvent::TokenUsage {
        usage: json!({"inputTokens": 100, "outputTokens": 7, "cachedInputTokens": 40,
            "cacheCreationTokens": 2, "reasoningTokens": 3}),
    }));
    // `auto` keeps Auto-review and the sandbox, and never loads the checkout's own config.
    let open = &mock.requests()[0];
    assert_eq!(open["options"]["local"]["autoReview"], true);
    assert_eq!(open["options"]["local"]["sandboxOptions"]["enabled"], true);
    assert_eq!(
        open["options"]["local"]["settingSources"],
        json!(["user", "team", "mdm", "plugins"])
    );
}

#[tokio::test]
async fn cursor_a_worker_crash_fails_the_turn_with_its_exit_code_and_stderr() {
    require_node!();
    let mock = CursorMock::new();
    let script = write_jsonl(
        mock.dir.path(),
        "crash.ndjson",
        &cursor_script(&[
            cursor_update(&json!({"type": "text-delta", "text": "partial"})),
            json!({"type": "exit", "code": 3, "stderr": "cursor sdk exploded"}),
        ]),
    );
    let events = run_case(
        mock.driver(&script, 0),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    assert_eq!(
        events.last(),
        Some(&ProviderRuntimeEvent::TurnFailed {
            message: "Cursor SDK worker exited unexpectedly (code 3).\ncursor sdk exploded"
                .to_owned()
        })
    );
}

#[tokio::test]
async fn cursor_an_open_failure_surfaces_the_model_rejection_without_the_stack() {
    require_node!();
    let mock = CursorMock::new();
    let script = write_jsonl(
        mock.dir.path(),
        "reject.ndjson",
        &[
            json!({"type": "expect_outbound", "frame": {"type": "agent.open"}}),
            json!({"type": "emit_inbound", "frame": {"type": "agent.open.failed", "error": {
                "method": "open",
                "cause": {"name": "ConfigurationError", "message": "Cannot use this model: grok-x",
                    "stack": "at secret", "sdkErrorKind": "ConfigurationError"}
            }}}),
        ],
    );
    let mut request = request("go", "full-access", None);
    request.model = Some("grok-x".to_owned());
    let events = run_case(mock.driver(&script, 0), request, |_, _| {}).await;
    let Some(ProviderRuntimeEvent::TurnFailed { message }) = events.last() else {
        panic!("{events:#?}");
    };
    assert!(
        message.starts_with("Grok Build cannot run the model \"grok-x\""),
        "{message}"
    );
    assert!(!message.contains("secret"));
}

#[tokio::test]
async fn cursor_an_oversized_frame_fails_the_turn_without_buffering_it() {
    require_node!();
    let mock = CursorMock::new();
    let script = write_jsonl(
        mock.dir.path(),
        "big.ndjson",
        &cursor_script(&[cursor_update(
            &json!({"type": "text-delta", "text": "x".repeat(4096)}),
        )]),
    );
    let config = CursorDriverConfig {
        max_frame_bytes: 1024,
        ..mock.config(&script, 0)
    };
    let events = run_case(
        CursorDriver::new(config),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    let Some(ProviderRuntimeEvent::TurnFailed { message }) = events.last() else {
        panic!("{events:#?}");
    };
    assert!(message.contains("over the 1024-byte limit"), "{message}");
}

#[tokio::test]
async fn cursor_and_muse_oversized_frames_fail_without_waiting_for_a_newline() {
    require_node!();
    let child = "process.stdout.write('x'.repeat(4096)); setInterval(() => {}, 1000);";
    let cursor = run_case(
        CursorDriver::new(CursorDriverConfig {
            program: "node".to_owned(),
            args: vec!["-e".to_owned(), child.to_owned()],
            max_frame_bytes: 1024,
            ..CursorDriverConfig::default()
        }),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    let Some(ProviderRuntimeEvent::TurnFailed { message }) = cursor.last() else {
        panic!("{cursor:#?}");
    };
    assert!(message.contains("over the 1024-byte limit"), "{message}");

    let muse = run_case(
        MuseDriver::new(
            MuseDriverConfig {
                program: "node".to_owned(),
                launch_args: vec!["-e".to_owned(), child.to_owned()],
                max_frame_bytes: 1024,
                ..MuseDriverConfig::default()
            },
            ApprovalBroker::new(),
        ),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    let Some(ProviderRuntimeEvent::TurnFailed { message }) = muse.last() else {
        panic!("{muse:#?}");
    };
    assert!(message.contains("over the 1024-byte limit"), "{message}");
}

#[tokio::test]
async fn cursor_buffers_deltas_that_arrive_before_the_send_ack() {
    require_node!();
    let mock = CursorMock::new();
    let script = write_jsonl(
        mock.dir.path(),
        "preack.ndjson",
        &[
            json!({"type": "expect_outbound", "frame": {"type": "agent.open"}}),
            json!({"type": "emit_inbound", "frame": {"type": "agent.opened", "agentId": "agent-s"}}),
            json!({"type": "expect_outbound", "frame": {"type": "run.start"}}),
            cursor_update(&json!({"type": "text-delta", "text": "early"})),
            json!({"type": "emit_inbound", "frame": {"type": "run.started", "runId": "run-s", "agentId": "agent-s"}}),
            cursor_done("finished"),
        ],
    );
    let events = run_case(
        mock.driver(&script, 0),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    let started = events
        .iter()
        .position(|event| matches!(event, ProviderRuntimeEvent::TurnStarted { .. }))
        .unwrap();
    let delta = events
        .iter()
        .position(|event| matches!(event, ProviderRuntimeEvent::AssistantDelta { text, .. } if text == "early"))
        .unwrap();
    assert!(started < delta, "{events:#?}");
    assert_eq!(assistant_text(&events), "early");
}

#[test]
fn cursor_interrupted_shells_keep_only_the_bounded_streamed_output_tail() {
    let mut projector = CursorTurnProjector::new("run-shell");
    projector.apply(&CursorUpdate::ToolCall {
        phase: t3_provider::drivers::cursor_driver::CursorToolPhase::Started,
        call_id: "shell-1".to_owned(),
        tool_call: json!({"type": "shell", "args": {"command": "yes"}}),
    });
    let alphabet = "abcdefghijklmnopqrstuvwxyz";
    let chunk: String = (0..300_000)
        .map(|index| alphabet.as_bytes()[index % alphabet.len()] as char)
        .collect();
    projector.apply(&CursorUpdate::ShellOutput {
        call_id: Some("shell-1".to_owned()),
        chunk: chunk.clone(),
    });
    let result = Ok(CursorRunResult {
        id: "run-shell".to_owned(),
        status: CursorRunStatus::Cancelled,
        result: None,
        error_message: None,
        usage: None,
    });
    let (events, outcome) = projector.finish(&result, true, None);
    assert_eq!(outcome, CursorTurnOutcome::Interrupted);
    let output = events
        .iter()
        .find_map(|event| match event {
            ProviderRuntimeEvent::ToolCallCompleted {
                item_key, output, ..
            } if item_key == "shell-1" => output.as_str().map(str::to_owned),
            _ => None,
        })
        .unwrap();
    let expected = &chunk[chunk.len() - 256 * 1024..];
    assert_eq!(output.len(), 256 * 1024);
    assert_eq!(output, expected);
}

/// Starts a turn that hangs, waits for its mock to report its pids, then drops the turn.
async fn drop_a_hung_turn<D: ProviderDriver + 'static>(driver: D, pid_file: &Path) -> (i32, i32) {
    let (events_tx, _events_rx) = mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        driver
            .run_turn(request("go", "full-access", None), events_tx, interrupt_rx)
            .await
    });
    let (child, sleeper) = read_pids(pid_file).await;
    assert!(process_alive(child) && process_alive(sleeper));
    task.abort();
    let _ = task.await;
    (child, sleeper)
}

#[tokio::test]
async fn cursor_kills_the_worker_group_after_the_turn_and_on_drop() {
    require_node!();
    let mock = CursorMock::new();
    let pid_file = mock.dir.path().join("pids");
    let script = write_jsonl(
        mock.dir.path(),
        "sleeper.ndjson",
        &cursor_script(&[
            json!({"type": "sleeper", "pidFile": pid_file}),
            cursor_done("finished"),
        ]),
    );
    run_case(
        mock.driver(&script, 0),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    let (worker, sleeper) = read_pids(&pid_file).await;
    assert!(wait_dead(worker).await, "worker {worker} outlived the turn");
    assert!(
        wait_dead(sleeper).await,
        "grandchild {sleeper} outlived the turn"
    );

    let mock = CursorMock::new();
    let pid_file = mock.dir.path().join("pids");
    let script = write_jsonl(
        mock.dir.path(),
        "hang.ndjson",
        &cursor_script(&[
            json!({"type": "sleeper", "pidFile": pid_file}),
            json!({"type": "hang"}),
        ]),
    );
    let (worker, sleeper) = drop_a_hung_turn(mock.driver(&script, 0), &pid_file).await;
    assert!(wait_dead(worker).await, "worker {worker} survived the drop");
    assert!(
        wait_dead(sleeper).await,
        "grandchild {sleeper} survived the drop"
    );
}

// ---------------------------------------------------------------------------------------------
// Grok (retired)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn grok_turns_fail_with_the_typescript_retirement_message() {
    let driver = GrokDriver::new();
    assert_eq!(driver.kind(), "grok");
    let events = run_case(driver, request("hi", "full-access", None), |_, _| {}).await;
    assert_eq!(
        events,
        vec![ProviderRuntimeEvent::TurnFailed {
            message: GROK_RETIRED_MESSAGE.to_owned()
        }]
    );
}

/// `grokTranscriptUsage.test.ts`'s `turnCompleted` line builder.
fn grok_turn_completed(
    model_usage: Option<Value>,
    usage_overrides: &Value,
    prompt_id: Option<&str>,
) -> String {
    let mut usage = json!({
        "inputTokens": 20_272,
        "outputTokens": 272,
        "totalTokens": 20_544,
        "cachedReadTokens": 11_264,
        "cacheCreationTokens": 0,
        "reasoningTokens": 180,
        "costUsdTicks": 230_272_000,
    });
    if let Some(model_usage) = model_usage {
        usage["modelUsage"] = model_usage;
    }
    for (key, value) in usage_overrides.as_object().unwrap() {
        usage[key] = value.clone();
    }
    let mut update =
        json!({"sessionUpdate": "turn_completed", "stop_reason": "end_turn", "usage": usage});
    if let Some(prompt_id) = prompt_id {
        update["prompt_id"] = json!(prompt_id);
    }
    json!({
        "timestamp": 1_786_372_566,
        "method": "_x.ai/session/update",
        "params": {
            "sessionId": "019fec1a-12f7-72f2-9b1f-7778a00aea3c",
            "update": update,
            "_meta": {"eventId": "event-1", "agentTimestampMs": 1_786_372_566_485_u64},
        },
    })
    .to_string()
}

#[test]
fn grok_transcript_usage_matches_the_typescript_parser() {
    let default_models = json!({
        "grok-4.5-build": {
            "inputTokens": 20_272, "outputTokens": 272, "totalTokens": 20_544,
            "cachedReadTokens": 11_264, "cacheCreationTokens": 0, "reasoningTokens": 180,
            "costUsdTicks": 230_272_000,
        }
    });
    let records = parse_grok_frame(&grok_turn_completed(
        Some(default_models),
        &json!({}),
        Some("prompt-1"),
    ));
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.model, "grok-4.5-build");
    assert_eq!(record.session_id, "019fec1a-12f7-72f2-9b1f-7778a00aea3c");
    assert!((record.timestamp_ms - 1_786_372_566_485.0).abs() < f64::EPSILON);
    assert_eq!(record.totals.uncached_input_tokens, 20_272 - 11_264);
    assert_eq!(record.totals.cached_input_tokens, 11_264);
    assert_eq!(record.totals.output_tokens, 272);
    assert_eq!(record.totals.reasoning_tokens, 180);
    let expected_cost = 230_272_000.0 / GROK_COST_USD_TICKS_PER_DOLLAR;
    assert!((record.reported_cost_usd.unwrap() - expected_cost).abs() < 1e-12);
    assert_eq!(
        record.dedupe_key.as_deref(),
        Some("019fec1a-12f7-72f2-9b1f-7778a00aea3c:prompt-1:1786372566485:grok-4.5-build")
    );

    // Two models: the unticked one gets the top-level cost the ticked one left.
    let two = json!({
        "grok-a": {"inputTokens": 1000, "outputTokens": 100, "costUsdTicks": 1_000_000_000},
        "grok-b": {"inputTokens": 3000, "outputTokens": 0},
    });
    let records = parse_grok_frame(&grok_turn_completed(
        Some(two),
        &json!({"costUsdTicks": 5_000_000_000_u64}),
        Some("p"),
    ));
    assert_eq!(records.len(), 2);
    let cost = |model: &str| {
        records
            .iter()
            .find(|record| record.model == model)
            .unwrap()
            .reported_cost_usd
            .unwrap()
    };
    assert!((cost("grok-a") - 0.1).abs() < 1e-12);
    assert!((cost("grok-b") - 0.4).abs() < 1e-12);

    // No per-model split: one `grok` record; no prompt id means no dedupe key.
    let records = parse_grok_frame(&grok_turn_completed(None, &json!({}), None));
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].model, "grok");
    assert_eq!(records[0].dedupe_key, None);

    // Anything but a `turn_completed` with tokens yields nothing.
    assert!(parse_grok_frame("not json").is_empty());
    assert!(
        parse_grok_frame(
            &json!({"params": {"update": {"sessionUpdate": "agent_message_chunk"}}}).to_string()
        )
        .is_empty()
    );
    assert!(
        parse_grok_frame(&grok_turn_completed(
            None,
            &json!({"inputTokens": 0, "outputTokens": 0, "cachedReadTokens": 0}),
            Some("p")
        ))
        .is_empty()
    );
}

// ---------------------------------------------------------------------------------------------
// Muse Code
// ---------------------------------------------------------------------------------------------

/// Replays a recorded `muse.msp-jsonl` transcript as the `muse serve` host. Expected outbound
/// frames wait (in any order) for a client line of the same method (or `response`) and teach the
/// mock the client's own session id, command ids and request ids, which it substitutes into what
/// it emits afterwards.
const MUSE_HOST_MOCK: &str = r#"
const [transcriptPath, logPath] = process.argv.slice(2);
//PRELUDE//
const entries = fs.readFileSync(transcriptPath, "utf8").split("\n").filter(Boolean)
  .map((line) => JSON.parse(line))
  .filter((entry) => entry.type !== "transcript_start" && entry.frame?.type !== "host_start");
rl.on("line", (line) => { log(line); queue.push(JSON.parse(line)); wake?.(); });
const kindOf = (frame) => frame.method ?? "response";
const strings = new Map();
const ids = new Map();
const remap = (frame) => {
  let text = JSON.stringify(frame);
  for (const [from, to] of strings) text = text.split(from).join(to);
  const out = JSON.parse(text);
  if (out.method === undefined && out.id !== undefined && ids.has(out.id)) out.id = ids.get(out.id);
  return out;
};
for (const entry of entries) {
  if (await special(entry)) continue;
  const frame = entry.frame;
  if (entry.type === "expect_outbound") {
    const actual = await next((line) => kindOf(line) === kindOf(frame));
    if (frame.method !== undefined && frame.id !== undefined) ids.set(frame.id, actual.id);
    for (const key of ["sessionId", "commandId"]) {
      const recorded = frame.params?.[key];
      const mine = actual.params?.[key];
      if (typeof recorded === "string" && typeof mine === "string" && recorded !== mine) strings.set(recorded, mine);
    }
  } else if (entry.type === "emit_inbound") {
    write(remap(frame));
  }
}
await finish();
"#;

struct MuseMock {
    dir: tempfile::TempDir,
    script: PathBuf,
    log: PathBuf,
}

impl MuseMock {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("muse_host_mock.mjs");
        std::fs::write(&script, MUSE_HOST_MOCK.replace("//PRELUDE//", MOCK_PRELUDE)).unwrap();
        let log = dir.path().join("host.log");
        Self { dir, script, log }
    }

    fn config(&self, transcript: &Path) -> MuseDriverConfig {
        MuseDriverConfig {
            program: "node".to_owned(),
            launch_args: vec![
                self.script.to_string_lossy().into_owned(),
                transcript.to_string_lossy().into_owned(),
                self.log.to_string_lossy().into_owned(),
            ],
            ..MuseDriverConfig::default()
        }
    }

    /// `muse` is `node <mock> <transcript> <log>`; the driver appends `serve ...`, which the
    /// mock ignores.
    fn driver(&self, transcript: &Path, broker: ApprovalBroker) -> MuseDriver {
        MuseDriver::new(self.config(transcript), broker)
    }

    fn frames(&self) -> Vec<Value> {
        log_lines(&self.log)
    }

    fn env(&self) -> Value {
        let path = self.dir.path().join("host.log.env");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn sent(&self, method: &str) -> Vec<Value> {
        self.frames()
            .into_iter()
            .filter(|frame| frame["method"] == method)
            .collect()
    }
}

fn muse_fixture(scenario: &str) -> PathBuf {
    fixtures_dir().join(scenario).join("muse_transcript.ndjson")
}

fn recorded_outbound(transcript: &Path, method: &str) -> Value {
    read_entries(transcript)
        .into_iter()
        .find(|entry| entry["type"] == "expect_outbound" && entry["frame"]["method"] == method)
        .map(|entry| entry["frame"].clone())
        .unwrap()
}

/// Replays one recorded Muse transcript through the parser and projector; returns the turns
/// settled and the approvals requested.
fn replay_muse_transcript(scenario: &str, path: &Path) -> (usize, usize) {
    let entries = read_entries(path);
    let session_id = entries
        .iter()
        .find(|entry| entry["frame"]["method"] == "session/start")
        .and_then(|entry| entry["frame"]["params"]["sessionId"].as_str())
        .unwrap()
        .to_owned();
    let mut turns = 0;
    let mut approvals = 0;
    let mut projector: Option<MuseTurnProjector> = None;
    let mut events: Vec<ProviderRuntimeEvent> = Vec::new();
    let mut expected_text = String::new();
    for entry in &entries {
        let frame = &entry["frame"];
        if entry["type"] == "expect_outbound" {
            if frame["method"] == "turn/start" {
                let turn_id = frame["params"]["commandId"].as_str().unwrap();
                projector = Some(MuseTurnProjector::new(&session_id, turn_id));
                events.clear();
                expected_text.clear();
            }
            continue;
        }
        if entry["type"] != "emit_inbound" {
            continue;
        }
        let (method, params) = match parse_muse_frame(frame) {
            MuseFrame::Notification { method, params } => (method, params),
            MuseFrame::Invalid(reason) => panic!("{scenario}: {reason}"),
            MuseFrame::Response { .. } | MuseFrame::ServerRequest { .. } => continue,
        };
        let Some(turn) = projector.as_mut() else {
            continue;
        };
        if method == "item/completed"
            && params["item"]["kind"] == "agentMessage"
            && params["item"]["turnId"].as_str() == Some(turn.turn_id())
        {
            expected_text.push_str(params["item"]["text"].as_str().unwrap_or_default());
        }
        let apply = turn.apply(&method, &params);
        events.extend(apply.events);
        approvals += usize::from(apply.approval.is_some());
        let Some(outcome) = apply.outcome else {
            continue;
        };
        turns += 1;
        match params["terminal"].as_str() {
            Some("completed") => assert_eq!(outcome, MuseTurnOutcome::Completed, "{scenario}"),
            Some("cancelled") => assert_eq!(outcome, MuseTurnOutcome::Interrupted, "{scenario}"),
            _ => assert!(matches!(outcome, MuseTurnOutcome::Failed(_)), "{scenario}"),
        }
        assert_eq!(assistant_text(&events), expected_text, "{scenario}");
        let started = count(&events, |event| {
            matches!(event, ProviderRuntimeEvent::ToolCallStarted { .. })
        });
        let completed = count(&events, |event| {
            matches!(event, ProviderRuntimeEvent::ToolCallCompleted { .. })
        });
        assert_eq!(started, completed, "{scenario}: {events:#?}");
        if outcome == MuseTurnOutcome::Completed {
            assert!(
                count(&events, |event| matches!(
                    event,
                    ProviderRuntimeEvent::TokenUsage { .. }
                )) > 0,
                "{scenario}: a completed turn reports usage"
            );
        }
    }
    (turns, approvals)
}

#[test]
fn muse_parser_replays_every_recorded_transcript() {
    let transcripts = transcripts("muse_transcript.ndjson");
    assert!(transcripts.len() >= 8, "found {transcripts:?}");
    let (mut turns, mut approvals) = (0, 0);
    for (scenario, path) in transcripts {
        let (settled, asked) = replay_muse_transcript(&scenario, &path);
        turns += settled;
        approvals += asked;
    }
    assert!(turns >= 10, "turns settled: {turns}");
    assert!(approvals >= 3, "approvals requested: {approvals}");
}

#[tokio::test]
async fn muse_replays_the_simple_turn_end_to_end() {
    require_node!();
    let mock = MuseMock::new();
    let transcript = muse_fixture("simple");
    let mut request = request("Respond with: fixture simple ok", "full-access", None);
    request.model = Some("muse-spark-1.3-contributor".to_owned());
    let events = run_case(
        mock.driver(&transcript, ApprovalBroker::new()),
        request,
        |_, _| {},
    )
    .await;
    let ProviderRuntimeEvent::SessionReady { native_thread_id } = &events[0] else {
        panic!("{events:#?}");
    };
    let ProviderRuntimeEvent::TurnStarted { native_turn_id } = &events[1] else {
        panic!("{events:#?}");
    };
    assert!(!assistant_text(&events).is_empty());
    assert!(
        count(&events, |event| matches!(
            event,
            ProviderRuntimeEvent::AssistantCompleted { .. }
        )) > 0
    );
    assert!(
        count(&events, |event| matches!(
            event,
            ProviderRuntimeEvent::TokenUsage { .. }
        )) > 0
    );
    assert_eq!(
        events.last(),
        Some(&ProviderRuntimeEvent::TurnCompleted {
            stop_reason: "completed".to_owned()
        })
    );

    // The handshake and session/start the TS adapter recorded.
    let frames = mock.frames();
    let methods: Vec<&str> = frames
        .iter()
        .filter_map(|frame| frame["method"].as_str())
        .collect();
    assert_eq!(
        methods,
        ["initialize", "initialized", "session/start", "turn/start"]
    );
    let mut initialize = recorded_outbound(&transcript, "initialize")["params"].clone();
    initialize["capabilities"]["userInputDialogs"] = json!(false);
    assert_eq!(frames[0]["params"], initialize);
    let start = &frames[2]["params"];
    let recorded = &recorded_outbound(&transcript, "session/start")["params"];
    for key in ["modelId", "providerId", "approvalMode", "permissionProfile"] {
        assert_eq!(start[key], recorded[key], "session/start {key}");
    }
    assert_eq!(start["sessionId"], json!(native_thread_id));
    assert_ne!(start["commandId"], start["sessionId"]);
    let turn = &frames[3]["params"];
    assert_eq!(turn["commandId"], json!(native_turn_id));
    assert_eq!(turn["sessionId"], json!(native_thread_id));
    assert_eq!(turn["ifBusy"], "queue");
    assert_eq!(
        turn["input"],
        json!([{"type": "text", "text": "Respond with: fixture simple ok"}])
    );
}

#[tokio::test]
async fn muse_approvals_go_through_the_broker_and_approval_decide() {
    require_node!();
    let mock = MuseMock::new();
    let transcript = muse_fixture("muse_permission");
    let broker = ApprovalBroker::new();
    let answering = broker.clone();
    let events = run_case(
        mock.driver(&transcript, broker),
        request("write the fixture file", "approval-required", None),
        move |event, _| {
            if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } = event {
                assert!(answering.resolve("thread-1", request_id, ApprovalDecision::Accept));
            }
        },
    )
    .await;
    let (approval_id, kind) = events
        .iter()
        .find_map(|event| match event {
            ProviderRuntimeEvent::ApprovalRequested {
                request_id, kind, ..
            } => Some((request_id.clone(), kind.clone())),
            _ => None,
        })
        .unwrap();
    assert_eq!(kind, "command");
    assert!(events.contains(&ProviderRuntimeEvent::ApprovalResolved {
        request_id: approval_id.clone(),
        decision: ApprovalDecision::Accept,
    }));
    assert_eq!(
        count(&events, |event| matches!(
            event,
            ProviderRuntimeEvent::ApprovalResolved { .. }
        )),
        1
    );
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderRuntimeEvent::ToolCallStarted { kind: Some(kind), .. } if kind == "execute"
    )));
    assert!(matches!(
        events.last(),
        Some(ProviderRuntimeEvent::TurnCompleted { .. })
    ));

    // `approval/decide` names the recorded choice; the server request got its `{}` reply.
    let recorded = recorded_outbound(&transcript, "approval/decide")["params"].clone();
    let decide = &mock.sent("approval/decide")[0]["params"];
    assert_eq!(decide["choiceId"], recorded["choiceId"]);
    let native_approval_id = recorded["approvalId"].as_str().unwrap();
    assert!(approval_id.starts_with("muse:thread-1:run-1:"));
    assert!(approval_id.ends_with(native_approval_id));
    assert_eq!(decide["approvalId"], json!(native_approval_id));
    assert_eq!(
        decide["requirementId"]["sourceIndex"],
        recorded["requirementId"]["sourceIndex"]
    );
    let reply = mock
        .frames()
        .into_iter()
        .find(|frame| frame.get("method").is_none() && frame.get("result").is_some())
        .unwrap();
    assert_eq!(reply["result"], json!({}));
    // A non-full-access session asks before unmatched actions.
    let start = &mock.sent("session/start")[0]["params"];
    assert_eq!(start["approvalMode"], "promptUnmatched");
    assert_eq!(start["permissionProfile"], ":ask-me");
}

#[tokio::test]
async fn muse_interrupt_sends_turn_interrupt_for_the_running_turn() {
    require_node!();
    let mock = MuseMock::new();
    let events = run_case(
        mock.driver(&muse_fixture("turn_interrupt"), ApprovalBroker::new()),
        request("count slowly", "full-access", None),
        |event, interrupt| {
            if matches!(event, ProviderRuntimeEvent::TurnStarted { .. }) {
                interrupt.send_replace(true);
            }
        },
    )
    .await;
    assert_eq!(events.last(), Some(&ProviderRuntimeEvent::TurnInterrupted));
    let ProviderRuntimeEvent::TurnStarted { native_turn_id } = &events[1] else {
        panic!("{events:#?}");
    };
    let interrupt = &mock.sent("turn/interrupt")[0]["params"];
    assert_eq!(interrupt["turnId"], json!(native_turn_id));
    assert!(interrupt["commandId"].is_string());
}

fn muse_host_script(session_method: &str, steps: &[Value]) -> Vec<Value> {
    let mut entries = vec![
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 1, "method": "initialize"}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 1, "result": {
            "schema": {"version": 1, "fingerprint": "sha256:test"}, "grantedCapabilities": ["sessionMcp"]}}}),
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "method": "initialized"}}),
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 2, "method": session_method,
            "params": {"sessionId": "SESSION", "commandId": "SESSION-CMD"}}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 2, "result": {
            "session": {"sessionId": "SESSION", "modelId": "muse-old"}}}}),
    ];
    entries.extend_from_slice(steps);
    entries
}

fn muse_note(method: &str, params: &Value) -> Value {
    json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "method": method, "params": params}})
}

fn muse_turn_steps(request_id: u64, text: &str) -> Vec<Value> {
    let item = |status: &str, revision: u64, text: &str| {
        json!({"itemId": "item-1", "kind": "agentMessage", "status": status,
            "revision": revision, "turnId": "TURN", "text": text})
    };
    let usage =
        json!({"inputTokens": 50, "outputTokens": 5, "cachedTokens": 10, "reasoningTokens": 1});
    vec![
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": request_id, "method": "turn/start",
            "params": {"sessionId": "SESSION", "commandId": "TURN"}}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": request_id, "result": {"turnId": "TURN"}}}),
        muse_note(
            "turn/started",
            &json!({"sessionId": "SESSION", "turnId": "TURN"}),
        ),
        muse_note(
            "item/started",
            &json!({"sessionId": "SESSION", "item": item("inProgress", 1, "")}),
        ),
        muse_note(
            "item/delta",
            &json!({"sessionId": "SESSION", "itemId": "item-1", "field": "text", "delta": text}),
        ),
        muse_note(
            "item/completed",
            &json!({"sessionId": "SESSION", "item": item("completed", 2, text)}),
        ),
        muse_note(
            "session/tokenUsage",
            &json!({"sessionId": "SESSION", "turnId": "TURN", "promptTokens": 50, "usage": usage}),
        ),
        muse_note(
            "turn/completed",
            &json!({"sessionId": "SESSION", "turnId": "TURN", "terminal": "completed", "usage": usage}),
        ),
    ]
}

#[tokio::test]
async fn muse_resumes_the_session_for_the_second_turn() {
    require_node!();
    let first_mock = MuseMock::new();
    let first_script = write_jsonl(
        first_mock.dir.path(),
        "first.ndjson",
        &muse_host_script("session/start", &muse_turn_steps(3, "first answer")),
    );
    let first = run_case(
        first_mock.driver(&first_script, ApprovalBroker::new()),
        request("one", "full-access", None),
        |_, _| {},
    )
    .await;
    assert_eq!(assistant_text(&first), "first answer");
    let ProviderRuntimeEvent::SessionReady { native_thread_id } = &first[0] else {
        panic!("{first:#?}");
    };

    let second_mock = MuseMock::new();
    let mut resume_steps = vec![
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 3, "method": "session/setApprovalMode"}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 3, "result": {}}}),
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 4, "method": "session/setModel"}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 4, "result": {}}}),
    ];
    resume_steps.extend(muse_turn_steps(5, "second answer"));
    let second_script = write_jsonl(
        second_mock.dir.path(),
        "second.ndjson",
        &muse_host_script("session/resume", &resume_steps),
    );
    let mut second_request = request("two", "full-access", Some(native_thread_id.clone()));
    second_request.model = Some("muse-new".to_owned());
    let second = run_case(
        second_mock.driver(&second_script, ApprovalBroker::new()),
        second_request,
        |_, _| {},
    )
    .await;
    assert_eq!(
        second[0],
        ProviderRuntimeEvent::SessionReady {
            native_thread_id: native_thread_id.clone()
        }
    );
    assert_eq!(assistant_text(&second), "second answer");
    assert!(second.contains(&ProviderRuntimeEvent::TokenUsage {
        usage: json!({"inputTokens": 50, "outputTokens": 5, "cachedInputTokens": 10, "reasoningTokens": 1}),
    }));
    assert!(matches!(
        second.last(),
        Some(ProviderRuntimeEvent::TurnCompleted { .. })
    ));

    let resume = &second_mock.sent("session/resume")[0]["params"];
    assert_eq!(resume["sessionId"], json!(native_thread_id));
    assert_eq!(resume["excludeItems"], true);
    assert_eq!(resume["permissionProfile"], ":unrestricted");
    assert_eq!(
        second_mock.sent("session/setApprovalMode")[0]["params"]["mode"],
        "allowAll"
    );
    assert_eq!(
        second_mock.sent("session/setModel")[0]["params"]["model"],
        json!({"modelId": "muse-new", "providerId": "meta"})
    );
}

#[tokio::test]
async fn muse_tool_items_settle_with_their_output_and_failure() {
    require_node!();
    let mock = MuseMock::new();
    let tool = |status: &str, revision: u64, extra: &Value| {
        let mut item = json!({"itemId": "tool-1", "kind": "toolCall", "tool": "edit_file",
            "status": status, "revision": revision, "turnId": "TURN",
            "args": "{\"file_path\":\"a.txt\",\"new_string\":\"x\"}"});
        for (key, value) in extra.as_object().unwrap() {
            item[key] = value.clone();
        }
        item
    };
    let steps = vec![
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 3, "method": "turn/start",
            "params": {"sessionId": "SESSION", "commandId": "TURN"}}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 3, "result": {"turnId": "TURN"}}}),
        muse_note(
            "item/started",
            &json!({"sessionId": "SESSION", "item": tool("inProgress", 1, &json!({}))}),
        ),
        muse_note(
            "item/delta",
            &json!({"sessionId": "SESSION", "itemId": "tool-1", "field": "output", "delta": "partial"}),
        ),
        muse_note(
            "item/completed",
            &json!({"sessionId": "SESSION",
            "item": tool("failed", 2, &json!({"failureReason": "write blocked"}))}),
        ),
        // A stale revision is ignored.
        muse_note(
            "item/updated",
            &json!({"sessionId": "SESSION", "item": tool("inProgress", 1, &json!({}))}),
        ),
        muse_note(
            "session/todoListChanged",
            &json!({"sessionId": "SESSION", "items": [
                {"text": "edit a.txt", "status": "completed"},
                {"text": " ", "status": "pending"},
                {"text": "verify", "status": "inProgress"},
            ]}),
        ),
        // Another session's events never reach this turn.
        muse_note(
            "turn/completed",
            &json!({"sessionId": "OTHER", "turnId": "TURN", "terminal": "failed"}),
        ),
        muse_note(
            "turn/completed",
            &json!({"sessionId": "SESSION", "turnId": "TURN",
            "terminal": "failed", "error": {"message": "Muse quota exhausted"}}),
        ),
    ];
    let script = write_jsonl(
        mock.dir.path(),
        "tools.ndjson",
        &muse_host_script("session/start", &steps),
    );
    let events = run_case(
        mock.driver(&script, ApprovalBroker::new()),
        request("edit", "full-access", None),
        |_, _| {},
    )
    .await;
    assert!(events.contains(&ProviderRuntimeEvent::ToolCallStarted {
        item_key: "tool-1".to_owned(),
        title: "edit_file".to_owned(),
        input: json!({"file_path": "a.txt", "new_string": "x"}),
        kind: Some("edit".to_owned()),
    }));
    assert!(events.contains(&ProviderRuntimeEvent::ToolCallCompleted {
        item_key: "tool-1".to_owned(),
        output: json!({"text": "write blocked"}),
        success: false,
    }));
    assert_eq!(
        count(&events, |event| matches!(
            event,
            ProviderRuntimeEvent::ToolCallCompleted { .. }
        )),
        1
    );
    assert!(events.contains(&ProviderRuntimeEvent::PlanUpdated {
        entries: json!([
            {"content": "edit a.txt", "status": "completed"},
            {"content": "verify", "status": "in_progress"},
        ]),
    }));
    assert_eq!(
        events.last(),
        Some(&ProviderRuntimeEvent::TurnFailed {
            message: "Muse quota exhausted".to_owned()
        })
    );
}

fn muse_turn_start() -> Vec<Value> {
    vec![
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 3, "method": "turn/start",
            "params": {"sessionId": "SESSION", "commandId": "TURN"}}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 3, "result": {"turnId": "TURN"}}}),
    ]
}

fn muse_approval_params(approval_id: &str, source_index: u64, choice_id: &str) -> Value {
    json!({
        "sessionId": "SESSION",
        "turnId": "TURN",
        "approvalId": approval_id,
        "currentRequirementId": {"approvalId": approval_id, "sourceIndex": source_index},
        "availableChoices": [
            {"choiceId": choice_id, "label": "Allow", "decision": "approved", "scope": "once"},
            {"choiceId": "abort", "label": "Abort", "decision": "abort", "scope": "once"},
        ],
        "subject": {"kind": "shell", "command": "touch approved.txt"},
    })
}

fn muse_completion() -> Value {
    muse_note(
        "turn/completed",
        &json!({"sessionId": "SESSION", "turnId": "TURN", "terminal": "completed"}),
    )
}

fn muse_approval_exchange_steps(approval_id: &str) -> Vec<Value> {
    let mut steps = muse_turn_start();
    steps.extend([
        muse_note(
            "approval/requested",
            &muse_approval_params(approval_id, 0, "allow_once"),
        ),
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 4, "method": "approval/decide"}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 4, "result": {}}}),
        muse_note(
            "approval/resolved",
            &json!({"sessionId": "SESSION", "turnId": "TURN", "approvalId": approval_id, "decision": "approved"}),
        ),
        muse_completion(),
    ]);
    steps
}

#[tokio::test]
async fn muse_immediate_approval_resolution_wins_the_registration_race_100_times() {
    require_node!();
    let resolutions = Arc::new(Mutex::new(0usize));
    for _ in 0..100 {
        let mock = MuseMock::new();
        let script = write_jsonl(
            mock.dir.path(),
            "approval.ndjson",
            &muse_host_script("session/start", &muse_approval_exchange_steps("apr-1")),
        );
        let broker = ApprovalBroker::new();
        let answering = broker.clone();
        let resolutions = Arc::clone(&resolutions);
        let events = run_case(
            mock.driver(&script, broker),
            request("approve", "approval-required", None),
            move |event, _| {
                if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } = event
                    && answering.resolve("thread-1", request_id, ApprovalDecision::Accept)
                {
                    *resolutions.lock().unwrap() += 1;
                }
            },
        )
        .await;
        assert!(matches!(
            events.last(),
            Some(ProviderRuntimeEvent::TurnCompleted { .. })
        ));
    }
    assert_eq!(*resolutions.lock().unwrap(), 100);
}

#[tokio::test]
async fn muse_concurrent_turns_namespace_identical_native_approval_ids() {
    require_node!();
    let broker = ApprovalBroker::new();
    let ids = Arc::new(Mutex::new(Vec::new()));
    let mut mocks = Vec::new();
    let mut scripts = Vec::new();
    for suffix in ["a", "b"] {
        let mock = MuseMock::new();
        let script = write_jsonl(
            mock.dir.path(),
            "approval.ndjson",
            &muse_host_script("session/start", &muse_approval_exchange_steps("apr-1")),
        );
        mocks.push(mock);
        scripts.push((suffix, script));
    }
    let run_one = |suffix: &'static str, script: PathBuf, mock: &MuseMock| {
        let broker = broker.clone();
        let ids = Arc::clone(&ids);
        let mut case = request("approve", "approval-required", None);
        case.thread_id = format!("thread-{suffix}");
        case.run_id = format!("run-{suffix}");
        let thread_id = case.thread_id.clone();
        let other_thread = format!("thread-{}", if suffix == "a" { "b" } else { "a" });
        run_case(
            mock.driver(&script, broker.clone()),
            case,
            move |event, _| {
                if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } = event {
                    ids.lock().unwrap().push(request_id.clone());
                    assert!(!broker.resolve(&other_thread, request_id, ApprovalDecision::Accept));
                    assert!(broker.resolve(&thread_id, request_id, ApprovalDecision::Accept));
                }
            },
        )
    };
    let (first, second) = tokio::join!(
        run_one("a", scripts[0].1.clone(), &mocks[0]),
        run_one("b", scripts[1].1.clone(), &mocks[1]),
    );
    for events in [&first, &second] {
        assert!(matches!(
            events.last(),
            Some(ProviderRuntimeEvent::TurnCompleted { .. })
        ));
    }
    let ids = ids.lock().unwrap();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert!(ids.iter().all(|id| id.ends_with(":apr-1")));
    assert!(ids[0].starts_with("muse:thread-") && ids[1].starts_with("muse:thread-"));
    drop(ids);
    for mock in &mocks {
        assert_eq!(
            mock.sent("approval/decide")[0]["params"]["approvalId"],
            json!("apr-1")
        );
    }
}

#[tokio::test]
async fn muse_approval_updates_change_the_decided_requirement_and_choice() {
    require_node!();
    let mock = MuseMock::new();
    let mut steps = muse_turn_start();
    steps.extend([
        muse_note(
            "approval/requested",
            &muse_approval_params("apr-1", 0, "allow_stage_one"),
        ),
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 4, "method": "approval/decide"}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 4, "result": {}}}),
        muse_note(
            "approval/updated",
            &muse_approval_params("apr-1", 1, "allow_stage_two"),
        ),
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 5, "method": "approval/decide"}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 5, "result": {}}}),
        muse_note(
            "approval/resolved",
            &json!({"sessionId": "SESSION", "turnId": "TURN", "approvalId": "apr-1", "decision": "approved"}),
        ),
        muse_completion(),
    ]);
    let script = write_jsonl(
        mock.dir.path(),
        "updated.ndjson",
        &muse_host_script("session/start", &steps),
    );
    let broker = ApprovalBroker::new();
    let answering = broker.clone();
    let events = run_case(
        mock.driver(&script, broker),
        request("approve", "approval-required", None),
        move |event, _| {
            if let ProviderRuntimeEvent::ApprovalRequested { request_id, .. } = event {
                assert!(answering.resolve("thread-1", request_id, ApprovalDecision::Accept));
            }
        },
    )
    .await;
    assert_eq!(
        count(&events, |event| matches!(
            event,
            ProviderRuntimeEvent::ApprovalRequested { .. }
        )),
        2
    );
    let decides = mock.sent("approval/decide");
    assert_eq!(decides.len(), 2);
    assert_eq!(decides[0]["params"]["choiceId"], json!("allow_stage_one"));
    assert_eq!(
        decides[0]["params"]["requirementId"]["sourceIndex"],
        json!(0)
    );
    assert_eq!(decides[1]["params"]["choiceId"], json!("allow_stage_two"));
    assert_eq!(
        decides[1]["params"]["requirementId"]["sourceIndex"],
        json!(1)
    );
    assert!(matches!(
        events.last(),
        Some(ProviderRuntimeEvent::TurnCompleted { .. })
    ));
}

#[tokio::test]
async fn muse_turn_completion_resolves_every_pending_approval() {
    require_node!();
    let mock = MuseMock::new();
    let mut steps = muse_turn_start();
    steps.extend([
        muse_note(
            "approval/requested",
            &muse_approval_params("apr-1", 0, "allow_once"),
        ),
        muse_note(
            "approval/requested",
            &muse_approval_params("apr-2", 0, "allow_once"),
        ),
        muse_completion(),
    ]);
    let script = write_jsonl(
        mock.dir.path(),
        "pending.ndjson",
        &muse_host_script("session/start", &steps),
    );
    let broker = ApprovalBroker::new();
    let events = run_case(
        mock.driver(&script, broker.clone()),
        request("approve", "approval-required", None),
        |_, _| {},
    )
    .await;
    let mut cancelled: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            ProviderRuntimeEvent::ApprovalResolved {
                request_id,
                decision: ApprovalDecision::Cancel,
            } => Some(request_id.clone()),
            _ => None,
        })
        .collect();
    cancelled.sort();
    assert_eq!(cancelled.len(), 2);
    assert!(cancelled[0].ends_with(":apr-1"));
    assert!(cancelled[1].ends_with(":apr-2"));
    assert!(broker.pending_ids().is_empty());
    assert!(matches!(
        events.last(),
        Some(ProviderRuntimeEvent::TurnCompleted { .. })
    ));
}

#[tokio::test]
async fn muse_dropping_a_turn_mid_approval_forgets_the_broker_key() {
    require_node!();
    let mock = MuseMock::new();
    let mut steps = muse_turn_start();
    steps.extend([
        muse_note(
            "approval/requested",
            &muse_approval_params("apr-1", 0, "allow_once"),
        ),
        json!({"type": "hang"}),
    ]);
    let script = write_jsonl(
        mock.dir.path(),
        "drop.ndjson",
        &muse_host_script("session/start", &steps),
    );
    let broker = ApprovalBroker::new();
    let driver = mock.driver(&script, broker.clone());
    let (events_tx, mut events_rx) = mpsc::unbounded_channel();
    let (_interrupt_tx, interrupt_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        driver
            .run_turn(
                request("approve", "approval-required", None),
                events_tx,
                interrupt_rx,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events_rx.recv().await {
                Some(ProviderRuntimeEvent::ApprovalRequested { .. }) => break,
                Some(_) => {}
                None => panic!("the approval never arrived"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(broker.pending_ids().len(), 1);
    task.abort();
    let _ = task.await;
    assert!(broker.pending_ids().is_empty());
}

#[tokio::test]
async fn muse_user_input_requests_are_rejected_instead_of_deadlocking() {
    require_node!();
    for method in ["userInput/request", "userInput/requested"] {
        let mock = MuseMock::new();
        let mut steps = muse_turn_start();
        if method == "userInput/request" {
            steps.extend([
                json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 99, "method": method,
                    "params": {"sessionId": "SESSION", "turnId": "TURN", "prompt": "need input"}}}),
                json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 99}}),
            ]);
        } else {
            steps.push(muse_note(
                method,
                &json!({"sessionId": "SESSION", "turnId": "TURN", "prompt": "need input"}),
            ));
        }
        steps.push(muse_completion());
        let script = write_jsonl(
            mock.dir.path(),
            "input.ndjson",
            &muse_host_script("session/start", &steps),
        );
        let events = run_case(
            mock.driver(&script, ApprovalBroker::new()),
            request("input", "full-access", None),
            |_, _| {},
        )
        .await;
        assert_eq!(
            events.last(),
            Some(&ProviderRuntimeEvent::TurnFailed {
                message: "Muse requested user input, which this client does not support".to_owned()
            }),
            "{method}"
        );
        if method == "userInput/request" {
            assert!(mock.frames().iter().any(|frame| {
                frame.pointer("/error/code") == Some(&json!(-32601)) && frame["id"] == json!(99)
            }));
        }
    }
}

#[tokio::test]
async fn muse_broken_pipes_still_emit_the_single_correct_terminal_event() {
    require_node!();
    let mock = MuseMock::new();
    let mut steps = muse_turn_start();
    steps.extend([json!({"type": "closeStdin"}), json!({"type": "hang"})]);
    let script = write_jsonl(
        mock.dir.path(),
        "pipe-interrupt.ndjson",
        &muse_host_script("session/start", &steps),
    );
    let events = run_case(
        mock.driver(&script, ApprovalBroker::new()),
        request("go", "full-access", None),
        |event, interrupt| {
            if matches!(event, ProviderRuntimeEvent::TurnStarted { .. }) {
                interrupt.send_replace(true);
            }
        },
    )
    .await;
    assert_eq!(events.last(), Some(&ProviderRuntimeEvent::TurnInterrupted));

    let mock = MuseMock::new();
    let mut steps = muse_initialize(1);
    steps.extend([
        json!({"type": "closeStdin"}),
        json!({"type": "stderr", "text": "muse startup detail\n"}),
        json!({"type": "hang"}),
    ]);
    let script = write_jsonl(mock.dir.path(), "pipe-start.ndjson", &steps);
    let events = run_case(
        mock.driver(&script, ApprovalBroker::new()),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    let Some(ProviderRuntimeEvent::TurnFailed { message }) = events.last() else {
        panic!("{events:#?}");
    };
    assert!(message.contains("muse startup detail"), "{message}");
}

#[tokio::test]
async fn muse_buffers_notifications_that_arrive_before_the_turn_start_ack() {
    require_node!();
    let mock = MuseMock::new();
    let item = json!({"itemId": "item-1", "kind": "agentMessage", "status": "inProgress",
        "revision": 1, "turnId": "TURN", "text": ""});
    let steps = vec![
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 3, "method": "turn/start",
            "params": {"sessionId": "SESSION", "commandId": "TURN"}}}),
        muse_note(
            "item/started",
            &json!({"sessionId": "SESSION", "item": item}),
        ),
        muse_note(
            "item/delta",
            &json!({"sessionId": "SESSION", "turnId": "TURN", "itemId": "item-1", "field": "text", "delta": "early"}),
        ),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 3, "result": {"turnId": "TURN"}}}),
        muse_note(
            "item/completed",
            &json!({"sessionId": "SESSION", "item": {"itemId": "item-1", "kind": "agentMessage",
                "status": "completed", "revision": 2, "turnId": "TURN", "text": "early"}}),
        ),
        muse_completion(),
    ];
    let script = write_jsonl(
        mock.dir.path(),
        "preack.ndjson",
        &muse_host_script("session/start", &steps),
    );
    let events = run_case(
        mock.driver(&script, ApprovalBroker::new()),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    let started = events
        .iter()
        .position(|event| matches!(event, ProviderRuntimeEvent::TurnStarted { .. }))
        .unwrap();
    let delta = events
        .iter()
        .position(|event| matches!(event, ProviderRuntimeEvent::AssistantDelta { text, .. } if text == "early"))
        .unwrap();
    assert!(started < delta, "{events:#?}");
    assert_eq!(assistant_text(&events), "early");
}

#[tokio::test]
async fn muse_rejects_plan_mode_and_filters_meta_api_key_from_configured_env() {
    require_node!();
    let mut plan = request("plan", "full-access", None);
    plan.projection.get_mut("thread").unwrap()["interactionMode"] = json!("plan");
    let events = run_case(
        MuseDriver::new(
            MuseDriverConfig {
                program: "missing-muse-binary".to_owned(),
                ..MuseDriverConfig::default()
            },
            ApprovalBroker::new(),
        ),
        plan,
        |_, _| {},
    )
    .await;
    assert_eq!(
        events.last(),
        Some(&ProviderRuntimeEvent::TurnFailed {
            message: "Muse does not support dedicated Plan mode".to_owned()
        })
    );

    let mock = MuseMock::new();
    let script = write_jsonl(
        mock.dir.path(),
        "env.ndjson",
        &muse_host_script("session/start", &muse_turn_steps(3, "ok")),
    );
    let config = MuseDriverConfig {
        env: vec![
            ("META_API_KEY".to_owned(), "secret".to_owned()),
            ("meta_api_key".to_owned(), "secret".to_owned()),
        ],
        ..mock.config(&script)
    };
    run_case(
        MuseDriver::new(config, ApprovalBroker::new()),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    let env = mock.env();
    assert_eq!(env["meta"], json!(null));
    assert_eq!(env["metaLower"], json!(null));
}

#[tokio::test]
async fn muse_waits_for_trailing_stderr_before_reporting_a_crash() {
    require_node!();
    let mock = MuseMock::new();
    let mut steps = muse_initialize(1);
    steps.extend([
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 2, "method": "session/start"}}),
        json!({"type": "closeStdoutThenStderr", "code": 2, "stderr": "late muse crash detail", "delay": 100}),
    ]);
    let script = write_jsonl(mock.dir.path(), "late-stderr.ndjson", &steps);
    let events = run_case(
        mock.driver(&script, ApprovalBroker::new()),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    assert_eq!(
        events.last(),
        Some(&ProviderRuntimeEvent::TurnFailed {
            message: "Muse connection closed unexpectedly\nlate muse crash detail".to_owned()
        })
    );
}

fn muse_initialize(version: u64) -> Vec<Value> {
    vec![
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 1, "method": "initialize"}}),
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 1, "result": {
            "schema": {"version": version, "fingerprint": "f"}}}}),
    ]
}

#[tokio::test]
async fn muse_a_host_crash_fails_the_turn_with_its_stderr() {
    require_node!();
    let mock = MuseMock::new();
    let mut steps = muse_initialize(1);
    steps.push(
        json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "method": "session/start"}}),
    );
    steps.push(json!({"type": "exit", "code": 2, "stderr": "muse: not signed in"}));
    let script = write_jsonl(mock.dir.path(), "crash.ndjson", &steps);
    let events = run_case(
        mock.driver(&script, ApprovalBroker::new()),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    assert_eq!(
        events.last(),
        Some(&ProviderRuntimeEvent::TurnFailed {
            message: "Muse connection closed unexpectedly\nmuse: not signed in".to_owned()
        })
    );
}

#[tokio::test]
async fn muse_rejects_an_unsupported_protocol_envelope_and_a_foreign_session() {
    require_node!();
    let mock = MuseMock::new();
    let script = write_jsonl(mock.dir.path(), "schema.ndjson", &muse_initialize(2));
    let events = run_case(
        mock.driver(&script, ApprovalBroker::new()),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    assert_eq!(
        events.last(),
        Some(&ProviderRuntimeEvent::TurnFailed {
            message: "Muse SDK returned an unsupported protocol envelope version.".to_owned()
        })
    );

    let mock = MuseMock::new();
    let mut steps = muse_initialize(1);
    steps.push(json!({"type": "expect_outbound", "frame": {"jsonrpc": "2.0", "id": 2, "method": "session/start"}}));
    steps.push(
        json!({"type": "emit_inbound", "frame": {"jsonrpc": "2.0", "id": 2, "result": {
        "session": {"sessionId": "someone-else"}}}}),
    );
    let script = write_jsonl(mock.dir.path(), "foreign.ndjson", &steps);
    let events = run_case(
        mock.driver(&script, ApprovalBroker::new()),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    assert_eq!(
        events.last(),
        Some(&ProviderRuntimeEvent::TurnFailed {
            message: "Muse returned a different session identity".to_owned()
        })
    );
}

#[tokio::test]
async fn muse_kills_the_host_group_after_the_turn_and_on_drop() {
    require_node!();
    let mock = MuseMock::new();
    let pid_file = mock.dir.path().join("pids");
    let mut steps = vec![json!({"type": "sleeper", "pidFile": pid_file})];
    steps.extend(muse_turn_steps(3, "ok"));
    let script = write_jsonl(
        mock.dir.path(),
        "sleeper.ndjson",
        &muse_host_script("session/start", &steps),
    );
    run_case(
        mock.driver(&script, ApprovalBroker::new()),
        request("go", "full-access", None),
        |_, _| {},
    )
    .await;
    let (host, sleeper) = read_pids(&pid_file).await;
    assert!(wait_dead(host).await, "host {host} outlived the turn");
    assert!(
        wait_dead(sleeper).await,
        "grandchild {sleeper} outlived the turn"
    );

    let mock = MuseMock::new();
    let pid_file = mock.dir.path().join("pids");
    let script = write_jsonl(
        mock.dir.path(),
        "hang.ndjson",
        &[
            json!({"type": "sleeper", "pidFile": pid_file}),
            json!({"type": "hang"}),
        ],
    );
    let (host, sleeper) =
        drop_a_hung_turn(mock.driver(&script, ApprovalBroker::new()), &pid_file).await;
    assert!(wait_dead(host).await, "host {host} survived the drop");
    assert!(
        wait_dead(sleeper).await,
        "grandchild {sleeper} survived the drop"
    );
}
