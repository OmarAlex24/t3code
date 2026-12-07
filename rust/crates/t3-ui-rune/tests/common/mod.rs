//! Helpers the integration tests share.

use std::path::{Path, PathBuf};
use std::process::Command;

use t3_client_runtime::local_server::locate_server_binary;

/// The `t3-server` binary of this workspace, built first when it is missing.
pub fn server_binary() -> PathBuf {
    if let Some(binary) = locate_server_binary() {
        return binary;
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let status = Command::new(cargo)
        .args([
            "build",
            "-p",
            "t3-server",
            "--bin",
            "t3-server",
            "--manifest-path",
        ])
        .arg(&manifest)
        .status()
        .expect("cargo runs");
    assert!(status.success(), "building t3-server failed");
    locate_server_binary().expect("t3-server next to the test binary")
}
