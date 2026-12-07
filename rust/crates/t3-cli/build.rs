//! Embeds the build's commit and target triple so `t3 update` can compare against a release.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=T3_BUILD_COMMIT");
    let commit = std::env::var("T3_BUILD_COMMIT")
        .ok()
        .filter(|commit| !commit.trim().is_empty())
        .or_else(git_head)
        .unwrap_or_else(|| String::from("unknown"));
    println!("cargo:rustc-env=T3_BUILD_COMMIT={}", commit.trim());
    let target = std::env::var("TARGET").unwrap_or_else(|_| String::from("unknown"));
    println!("cargo:rustc-env=T3_BUILD_TARGET={target}");
}

/// `git rev-parse HEAD`, rerunning the build script whenever HEAD moves.
fn git_head() -> Option<String> {
    let git = |args: &[&str]| {
        let output = Command::new("git").args(args).output().ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let head = git(&["rev-parse", "HEAD"])?;
    if let Some(git_dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        println!("cargo:rerun-if-changed={git_dir}/HEAD");
        println!("cargo:rerun-if-changed={git_dir}/logs/HEAD");
    }
    Some(head)
}
