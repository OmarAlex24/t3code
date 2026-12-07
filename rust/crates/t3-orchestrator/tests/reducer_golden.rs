//! Golden parity for `orchestration/reducer_cases.json`: the real `OrchestratorV2.dispatch` and
//! `planProjectCommand` outcomes, replayed through the pure reducer.

// reason: tests may panic on unexpected fixture shapes.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use t3_orchestrator::reducer::{
    Decision, OrchestratorError, ProjectState, ReducerContext, ThreadState, decide, decide_project,
};

fn fixture() -> Value {
    t3_parity_harness::load_golden_json("orchestration/reducer_cases.json")
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_owned())
        .collect()
}

/// The fixture's context plus what the TS harness supplied implicitly: one Codex adapter.
fn context(case: &Value) -> ReducerContext {
    ReducerContext {
        now: case["context"]["now"].as_str().unwrap().to_owned(),
        event_ids: strings(&case["context"]["eventIds"]),
        effect_ids: strings(&case["context"]["effectIds"]),
        provider_drivers: BTreeMap::from([("codex".to_owned(), "codex".to_owned())]),
        workspace_cwd: None,
    }
}

fn object(value: &Value) -> Option<Map<String, Value>> {
    value.as_object().cloned()
}

/// The first JSON path where two values differ, key order included.
fn first_diff(actual: &Value, expected: &Value, path: &str) -> Option<String> {
    match (actual, expected) {
        (Value::Object(a), Value::Object(b)) => {
            let keys_a: Vec<&String> = a.keys().collect();
            let keys_b: Vec<&String> = b.keys().collect();
            for key in b.keys() {
                if let Some(diff) = first_diff(
                    a.get(key).unwrap_or(&Value::Null),
                    &b[key],
                    &format!("{path}.{key}"),
                ) {
                    return Some(diff);
                }
            }
            (keys_a != keys_b).then(|| format!("{path}: keys {keys_a:?} != {keys_b:?}"))
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a
            .iter()
            .zip(b)
            .enumerate()
            .find_map(|(index, (x, y))| first_diff(x, y, &format!("{path}[{index}]"))),
        _ => (actual != expected).then(|| format!("{path}: {actual} != {expected}")),
    }
}

fn check_ok(name: &str, decision: &Decision, expected: &Value, failures: &mut Vec<String>) {
    let actual = serde_json::json!({ "events": decision.events, "effects": decision.effects });
    let wanted =
        serde_json::json!({ "events": expected["events"], "effects": expected["effects"] });
    if serde_json::to_string(&actual).unwrap() != serde_json::to_string(&wanted).unwrap() {
        failures.push(format!(
            "{name}: {}",
            first_diff(&actual, &wanted, "").unwrap_or_else(|| "differs".into())
        ));
    }
}

fn check_error(
    name: &str,
    error: &OrchestratorError,
    expected: &Value,
    failures: &mut Vec<String>,
) {
    for (field, actual) in [
        ("tag", error.tag().to_owned()),
        ("message", error.message()),
        ("receiptError", error.receipt_error()),
    ] {
        if expected[field].as_str() != Some(actual.as_str()) {
            failures.push(format!("{name}: {field} {actual:?} != {}", expected[field]));
        }
    }
}

#[test]
fn thread_cases_match_the_fixture() {
    let fixture = fixture();
    let cases = fixture["threadCases"].as_array().unwrap();
    let mut failures = Vec::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let state = ThreadState {
            thread: object(&case["state"]["thread"]),
        };
        let outcome = decide(&state, &case["command"], &context(case));
        match (
            &outcome,
            case["expected"].get("ok"),
            case["expected"].get("error"),
        ) {
            (Ok(decision), Some(ok), _) => check_ok(name, decision, ok, &mut failures),
            (Err(error), _, Some(expected)) => check_error(name, error, expected, &mut failures),
            (Ok(decision), None, _) => failures.push(format!(
                "{name}: expected an error, got {} events",
                decision.events.len()
            )),
            (Err(error), _, None) => {
                failures.push(format!(
                    "{name}: expected events, got {}: {error}",
                    error.tag()
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(cases.len(), 33, "every thread case ran");
}

#[test]
fn project_cases_match_the_fixture() {
    let fixture = fixture();
    let cases = fixture["projectCases"].as_array().unwrap();
    let mut failures = Vec::new();
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let state = ProjectState {
            project: object(&case["state"]["project"]),
            workspace_owner: object(&case["state"]["workspaceOwner"]),
        };
        match (
            decide_project(&state, &case["command"], &context(case)),
            case["expected"].get("ok"),
        ) {
            (Ok(event), Some(ok)) => {
                if serde_json::to_string(&event).unwrap()
                    != serde_json::to_string(&ok["event"]).unwrap()
                {
                    failures.push(format!(
                        "{name}: {}",
                        first_diff(&event, &ok["event"], "").unwrap_or_default()
                    ));
                }
            }
            (Err(error), None) => {
                let expected = &case["expected"]["error"];
                if expected["tag"].as_str() != Some(error.tag())
                    || expected["message"].as_str() != Some(error.message().as_str())
                {
                    failures.push(format!(
                        "{name}: {} {:?} != {expected}",
                        error.tag(),
                        error.message()
                    ));
                }
            }
            (Ok(_), None) => failures.push(format!("{name}: expected an error")),
            (Err(error), Some(_)) => failures.push(format!("{name}: unexpected {error}")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(cases.len(), 11, "every project case ran");
}

#[test]
fn decide_never_panics_without_a_projection() {
    let fixture = fixture();
    for case in fixture["threadCases"].as_array().unwrap() {
        let outcome = decide(&ThreadState::default(), &case["command"], &context(case));
        let is_create = case["command"]["type"] == "thread.create";
        assert!(
            is_create || matches!(outcome, Err(OrchestratorError::Projection { .. })),
            "case {}: {outcome:?}",
            case["name"]
        );
    }
}

#[test]
fn the_same_inputs_give_the_same_decision() {
    let fixture = fixture();
    for case in fixture["threadCases"].as_array().unwrap() {
        let state = ThreadState {
            thread: object(&case["state"]["thread"]),
        };
        let first = decide(&state, &case["command"], &context(case));
        let second = decide(&state, &case["command"], &context(case));
        assert_eq!(first, second, "case {}", case["name"]);
    }
}

#[test]
fn a_context_short_of_ids_is_an_error_not_a_panic() {
    let fixture = fixture();
    let case = fixture["threadCases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["name"] == "message.dispatch queue on idle thread")
        .unwrap();
    let state = ThreadState {
        thread: object(&case["state"]["thread"]),
    };
    let mut short = context(case);
    short.event_ids.truncate(3);
    assert!(matches!(
        decide(&state, &case["command"], &short),
        Err(OrchestratorError::MissingContext(_))
    ));
    let mut no_effect_ids = context(case);
    no_effect_ids.effect_ids.clear();
    assert!(matches!(
        decide(&state, &case["command"], &no_effect_ids),
        Err(OrchestratorError::MissingContext(_))
    ));
    let mut extra = context(case);
    extra.event_ids.push("event:extra".into());
    assert!(matches!(
        decide(&state, &case["command"], &extra),
        Err(OrchestratorError::MissingContext(_))
    ));
}
