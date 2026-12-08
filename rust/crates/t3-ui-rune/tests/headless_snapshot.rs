//! `--headless-snapshot` end to end: a spawned `t3-server` is seeded through the client runtime and
//! the workspace renders to real PNGs and layout trees with Rune's renderer.

mod common;

use common::server_binary;
use t3_ui_rune::headless::{self, VARIANTS};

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
        let shell: &[&str] = match (variant.panel, variant.width >= 768) {
            (None, _) => &["sidebar", "header", "timeline", "composer"],
            (Some(_), true) => &["sidebar", "header"],
            (Some(_), false) => &["header"],
        };
        for key in shell.iter().chain(variant.expect) {
            assert!(keys.contains(key), "case {} lays out {key}", variant.name);
        }
        assert_eq!(
            keys.contains(&"terminal"),
            variant.terminal_open,
            "case {} drawer",
            variant.name
        );
        assert_eq!(
            keys.contains(&"connection"),
            variant.offline.is_some(),
            "case {} connection banner",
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
    let audit = std::fs::read_to_string(out.path().join("audit.txt")).expect("the audit");
    let audited: Vec<&str> = audit
        .lines()
        .filter(|line| !line.starts_with(' '))
        .collect();
    assert_eq!(
        audited.len(),
        19,
        "every panel variant and the Usage modal is audited:\n{audit}"
    );
    assert!(
        audited.iter().all(|line| line.ends_with(" 0 problems")),
        "no overlaps, offscreen or spilling boxes, or duplicate keys:\n{audit}"
    );
    if let Some(keep) = std::env::var_os("T3_SNAPSHOT_DIR") {
        let keep = std::path::PathBuf::from(keep);
        std::fs::create_dir_all(&keep).expect("the snapshot dir");
        for entry in std::fs::read_dir(out.path()).expect("the output").flatten() {
            std::fs::copy(entry.path(), keep.join(entry.file_name())).expect("a copy");
        }
    }
}
