// reason: tests may panic on unexpected fixture or SQLite failures.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use rusqlite::Connection;
use serde_json::Value;
use t3_contracts::orchestration_v2::OrchestrationV2DomainEvent;
use t3_orchestrator::event_sink;
use t3_sqlite::queries::shell::{ShellLocation, read_shell_snapshot};

/// A replayed fixture file: how many runs, events, and equal snapshots it covered.
#[derive(Debug, Default, PartialEq, Eq)]
struct Totals {
    runs: usize,
    events: usize,
    snapshots_equal: usize,
}

fn fresh_database() -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    t3_sqlite::migrations::run_all(&mut conn).unwrap();
    conn
}

/// The path of the first differing key, or `None` when the values are equal.
fn first_difference(expected: &Value, actual: &Value, path: &str) -> Option<String> {
    if expected == actual {
        return None;
    }
    match (expected, actual) {
        (Value::Object(expected), Value::Object(actual)) => {
            for (key, expected_value) in expected {
                match actual.get(key) {
                    Some(actual_value) => {
                        if let Some(difference) =
                            first_difference(expected_value, actual_value, &format!("{path}.{key}"))
                        {
                            return Some(difference);
                        }
                    }
                    None => return Some(format!("{path}.{key}: missing in actual")),
                }
            }
            for key in actual.keys() {
                if !expected.contains_key(key) {
                    return Some(format!("{path}.{key}: extra in actual"));
                }
            }
            None
        }
        (Value::Array(expected), Value::Array(actual)) => {
            for (index, expected_value) in expected.iter().enumerate() {
                match actual.get(index) {
                    Some(actual_value) => {
                        if let Some(difference) = first_difference(
                            expected_value,
                            actual_value,
                            &format!("{path}[{index}]"),
                        ) {
                            return Some(difference);
                        }
                    }
                    None => return Some(format!("{path}[{index}]: missing in actual")),
                }
            }
            if actual.len() > expected.len() {
                return Some(format!("{path}[{}]: extra in actual", expected.len()));
            }
            None
        }
        _ => Some(format!("{path}: expected {expected}, actual {actual}")),
    }
}

/// The whole `std::error::Error` chain, for a diagnosable panic message.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut chain = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        chain.push_str(": ");
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    chain
}

/// Replays every run of one fixture file into a fresh migrated database.
///
/// Every run replays even when an earlier one mismatches; the mismatches come back so the
/// caller can fail with every run name at once.
fn replay(file: &Value, label: &str) -> (Totals, Vec<String>) {
    let runs: Vec<Value> = file
        .get("runs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(!runs.is_empty(), "{label} holds no runs");
    let mut totals = Totals::default();
    let mut failures = Vec::new();
    for run in runs {
        let name = run.get("name").and_then(Value::as_str).unwrap_or("?");
        let stored_events = run
            .get("events")
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("run {name} has no events"));
        let mut conn = fresh_database();
        for (index, stored) in stored_events.iter().enumerate() {
            let sequence = stored
                .get("sequence")
                .and_then(Value::as_i64)
                .unwrap_or_default();
            assert_eq!(
                sequence,
                i64::try_from(index + 1).unwrap_or_default(),
                "run {name}: stored sequence {sequence} is not contiguous at index {index}"
            );
            let event = stored
                .get("event")
                .unwrap_or_else(|| panic!("run {name}: stored event {sequence} has no event"));
            let decoded: OrchestrationV2DomainEvent = serde_json::from_value(event.clone())
                .unwrap_or_else(|error| {
                    panic!("run {name}: event {sequence} failed to decode: {error}")
                });
            let reencoded = serde_json::to_value(&decoded).unwrap_or(Value::Null);
            assert_eq!(
                &reencoded, event,
                "run {name}: event {sequence} did not re-encode byte for byte"
            );
            let occurred_at = event
                .get("occurredAt")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let stored_refs =
                event_sink::write(&mut conn, std::slice::from_ref(event), occurred_at)
                    .unwrap_or_else(|error| {
                        panic!(
                            "run {name}: event {sequence} failed to write: {}",
                            error_chain(&error)
                        )
                    });
            assert_eq!(
                stored_refs.first().map(|stored| stored.sequence),
                Some(sequence),
                "run {name}: the sink reported a different sequence for event {sequence}"
            );
            totals.events += 1;
        }
        let snapshot = read_shell_snapshot(&conn, ShellLocation::All).unwrap_or_else(|error| {
            panic!("run {name}: the shell snapshot failed to read: {error}")
        });
        let expected = run
            .get("shellSnapshot")
            .unwrap_or_else(|| panic!("run {name} has no shellSnapshot"));
        let difference = first_difference(expected, &Value::Object(snapshot), "shellSnapshot");
        if let Some(difference) = difference {
            eprintln!("run {name}: shell snapshot differs at {difference}");
            failures.push(format!("{label} run {name}: {difference}"));
        } else {
            totals.snapshots_equal += 1;
        }
        totals.runs += 1;
        eprintln!(
            "replayed {label} run {name}: {} events",
            stored_events.len()
        );
    }
    (totals, failures)
}

#[test]
fn every_committed_run_replays_to_its_shell_snapshot() {
    let file = t3_parity_harness::load_golden_json("orchestration/transcript_replay.json");
    let (totals, mut failures) = replay(&file, "committed");
    eprintln!(
        "committed totals: runs {} events {} snapshots equal {}",
        totals.runs, totals.events, totals.snapshots_equal
    );
    assert!(totals.runs > 0 && totals.events > 0 && totals.snapshots_equal > 0);

    let full = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../golden/.generated/transcript_replay_full.json");
    if !full.exists() {
        eprintln!(
            "golden/.generated/transcript_replay_full.json is absent; skipping the full file"
        );
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        return;
    }
    let text = std::fs::read_to_string(&full).unwrap();
    let full: Value = serde_json::from_str(&text).unwrap();
    let (full_totals, full_failures) = replay(&full, "full");
    eprintln!(
        "full totals: runs {} events {} snapshots equal {}",
        full_totals.runs, full_totals.events, full_totals.snapshots_equal
    );
    assert!(full_totals.runs > 0 && full_totals.events > 0 && full_totals.snapshots_equal > 0);
    failures.extend(full_failures);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn every_recorded_transcript_file_exists_on_disk() {
    let file = t3_parity_harness::load_golden_json("orchestration/transcript_replay.json");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let files: Vec<Value> = file
        .get("transcriptFiles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(!files.is_empty(), "the fixture lists no transcript files");
    for path in &files {
        let path = path.as_str().unwrap_or_default();
        let on_disk = root.join(path);
        assert!(
            on_disk.exists(),
            "transcript {path} is missing at {}",
            on_disk.display()
        );
    }
    eprintln!("all {} transcript files exist", files.len());
}
