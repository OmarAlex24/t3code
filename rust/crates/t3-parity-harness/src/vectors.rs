//! Checks a Rust type against the Wave 1B schema vector format (`samples` + `mutations`).
//!
//! See the `notes` of `rust/golden/contracts/auth_server.json` for the format.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

/// Outcome of checking one schema's vectors: how many ran and every mismatch.
#[derive(Debug, Default)]
pub struct VectorReport {
    /// Cases evaluated.
    pub checked: usize,
    /// One line per failing case, prefixed with the schema label and case name.
    pub failures: Vec<String>,
}

impl VectorReport {
    /// Merges another report into this one.
    pub fn absorb(&mut self, other: VectorReport) {
        self.checked += other.checked;
        self.failures.extend(other.failures);
    }

    /// Panics listing every failure (at most 40) unless clean and non-empty (test-only helper).
    pub fn assert_clean(&self) {
        assert!(self.checked > 0, "no vectors were checked");
        if !self.failures.is_empty() {
            let shown: Vec<&String> = self.failures.iter().take(40).collect();
            panic!(
                "{} of {} vectors failed:\n{}",
                self.failures.len(),
                self.checked,
                shown
                    .iter()
                    .map(|line| line.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
    }
}

fn clip(text: &str) -> String {
    const LIMIT: usize = 400;
    if text.len() <= LIMIT {
        return text.to_string();
    }
    let mut end = LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

fn decode_encode<T: DeserializeOwned + Serialize>(input: &Value) -> Result<Value, String> {
    let decoded: T = serde_json::from_value(input.clone()).map_err(|error| error.to_string())?;
    serde_json::to_value(&decoded).map_err(|error| format!("encode: {error}"))
}

/// Records the outcome of one case; `compare` returns a diff message when outputs differ.
fn judge(
    report: &mut VectorReport,
    case: &str,
    ok: bool,
    result: Result<Value, String>,
    compare: impl FnOnce(&Value) -> Option<String>,
) {
    report.checked += 1;
    match (result, ok) {
        (Ok(actual), true) => {
            if let Some(diff) = compare(&actual) {
                report
                    .failures
                    .push(format!("{case}: output differs\n{diff}"));
            }
        }
        (Ok(actual), false) => report.failures.push(format!(
            "{case}: TS rejects this input but Rust accepted it as {}",
            clip(&actual.to_string())
        )),
        (Err(error), true) => report.failures.push(format!(
            "{case}: TS accepts this input but Rust failed: {}",
            clip(&error)
        )),
        (Err(_), false) => {}
    }
}

fn diff_text(expected: &str, actual: &str) -> Option<String> {
    (expected != actual)
        .then(|| format!("  expected {}\n  actual   {}", clip(expected), clip(actual)))
}

/// The mutated input and expected output of one mutation case.
fn apply_mutation(base: &Value, mutation: &Value) -> (Value, Value) {
    let key = mutation.get("key").and_then(Value::as_str).unwrap_or("");
    let mut input = base
        .get("input")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if mutation.get("omit").is_some() {
        input.shift_remove(key);
    } else {
        input.insert(
            key.to_string(),
            mutation.get("set").cloned().unwrap_or(Value::Null),
        );
    }
    let mut expected: Map<String, Value> = base
        .get("output")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(set) = mutation.get("outputSet").and_then(Value::as_object) {
        for (k, v) in set {
            expected.insert(k.clone(), v.clone());
        }
    }
    if let Some(omit) = mutation.get("outputOmit").and_then(Value::as_array) {
        for k in omit.iter().filter_map(Value::as_str) {
            expected.shift_remove(k);
        }
    }
    (Value::Object(input), Value::Object(expected))
}

/// Runs every sample (byte-for-byte) and mutation (order-insensitive) in `vectors` through `T`.
pub fn check_vectors<T: DeserializeOwned + Serialize>(
    label: &str,
    vectors: &Value,
) -> VectorReport {
    let mut report = VectorReport::default();
    let empty = Vec::new();
    let samples = vectors
        .get("samples")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    for sample in samples {
        let name = sample.get("name").and_then(Value::as_str).unwrap_or("?");
        let input = sample.get("input").unwrap_or(&Value::Null);
        let ok = sample.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let expected =
            serde_json::to_string(sample.get("output").unwrap_or(&Value::Null)).unwrap_or_default();
        judge(
            &mut report,
            &format!("{label}/{name}"),
            ok,
            decode_encode::<T>(input),
            |actual| {
                diff_text(
                    &expected,
                    &serde_json::to_string(actual).unwrap_or_default(),
                )
            },
        );
    }
    let mutations = vectors
        .get("mutations")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    for mutation in mutations {
        let name = mutation.get("name").and_then(Value::as_str).unwrap_or("?");
        let case = format!("{label}/{name}");
        let Some(base) = mutation
            .get("base")
            .and_then(Value::as_u64)
            .and_then(|index| samples.get(usize::try_from(index).ok()?))
        else {
            report.checked += 1;
            report.failures.push(format!("{case}: bad base index"));
            continue;
        };
        let (input, expected) = apply_mutation(base, mutation);
        let ok = mutation.get("ok").and_then(Value::as_bool).unwrap_or(false);
        judge(
            &mut report,
            &case,
            ok,
            decode_encode::<T>(&input),
            |actual| {
                (*actual != expected)
                    .then(|| diff_text(&expected.to_string(), &actual.to_string()))
                    .flatten()
            },
        );
    }
    report
}
