//! Emits the `serverVersion` the TS server reports: `apps/server/package.json`'s `version`.

use std::path::PathBuf;

/// The TypeScript server package the version comes from, relative to this crate's manifest.
const PACKAGE_JSON: &str = "../../../apps/server/package.json";

fn main() {
    let manifest_dir =
        std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let package_json = manifest_dir.join(PACKAGE_JSON);
    println!("cargo:rerun-if-changed={}", package_json.display());
    println!(
        "cargo:rustc-env=T3_SERVER_VERSION={}",
        package_version(&package_json)
    );
}

/// The `version` string of the TS server package, or `CARGO_PKG_VERSION` when it is missing.
fn package_version(package_json: &std::path::Path) -> String {
    match read_version(package_json) {
        Some(version) => version,
        None => std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| String::from("0.0.0")),
    }
}

fn read_version(package_json: &std::path::Path) -> Option<String> {
    let raw = std::fs::read_to_string(package_json).ok()?;
    let parsed = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    let version = parsed.get("version")?.as_str()?.trim();
    if version.is_empty() {
        return None;
    }
    Some(version.to_owned())
}
