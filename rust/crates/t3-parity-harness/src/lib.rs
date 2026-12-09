//! Loads the TS-generated golden fixtures under `rust/golden/`.
//!
//! Fixtures come from `rust/scripts/export-wave1a-goldens.ts`; regenerate them instead of editing.

pub mod ui_parity;
pub mod vectors;
#[cfg(test)]
mod wire_parity;

use std::path::PathBuf;

pub use ui_parity::{
    FORBIDDEN_MARKERS, TextRun, UiParityAppearance, UiParityMetrics, UiParityScenarioId,
    UiParitySnapshot, forbidden_leaks, right_overflow,
};
pub use vectors::{VectorReport, check_vectors};

use serde::de::DeserializeOwned;

/// Absolute path of `rust/golden/<relative>`.
pub fn golden_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../golden")
        .join(relative)
}

/// Reads and deserializes a golden fixture, panicking with the path on failure (test-only helper).
pub fn load_golden<T: DeserializeOwned>(relative: &str) -> T {
    let path = golden_path(relative);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read golden {}: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("parse golden {}: {error}", path.display()))
}

/// Reads a golden fixture as untyped JSON.
pub fn load_golden_json(relative: &str) -> serde_json::Value {
    load_golden(relative)
}
