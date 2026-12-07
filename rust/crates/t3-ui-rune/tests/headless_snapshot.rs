//! `--headless-snapshot` end to end: a spawned `t3-server` is seeded through the client runtime and
//! the workspace renders to real PNGs and layout trees with Rune's renderer.

use std::path::{Path, PathBuf};
use std::process::Command;

use t3_client_runtime::local_server::locate_server_binary;
use t3_ui_rune::headless::{self, VARIANTS};

/// The `t3-server` binary of this workspace, built first when it is missing.
fn server_binary() -> PathBuf {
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

/// The PNG's pixel size, read from its IHDR chunk.
fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "a PNG signature");
    let word =
        |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    (word(16), word(20))
}

#[test]
fn every_variant_renders_from_a_live_server() {
    let out = tempfile::tempdir().expect("an output dir");
    let written = headless::run(out.path(), server_binary()).expect("rendered");
    assert_eq!(written.len(), VARIANTS.len());
    for (variant, png) in VARIANTS.iter().zip(&written) {
        let bytes = std::fs::read(png).expect("the PNG");
        assert_eq!(
            png_size(&bytes),
            (variant.width * 2, variant.height * 2),
            "case {} renders at 2x",
            variant.name
        );
        assert!(bytes.len() > 50_000, "case {} has content", variant.name);
        let tree: serde_json::Value = serde_json::from_slice(
            &std::fs::read(png.with_extension("json")).expect("the layout tree"),
        )
        .expect("JSON");
        let keys: Vec<&str> = tree["elements"]
            .as_array()
            .expect("elements")
            .iter()
            .filter_map(|element| element["key"].as_str())
            .collect();
        for key in ["sidebar", "header", "timeline", "composer"] {
            assert!(keys.contains(&key), "case {} lays out {key}", variant.name);
        }
        assert_eq!(
            keys.contains(&"terminal"),
            variant.terminal_open,
            "case {} drawer",
            variant.name
        );
        assert_eq!(
            tree["dark_system"], variant.dark,
            "case {} appearance",
            variant.name
        );
    }
    let dark = std::fs::read(&written[0]).expect("dark");
    let light = std::fs::read(&written[1]).expect("light");
    assert_ne!(dark, light, "the appearances differ");
}
