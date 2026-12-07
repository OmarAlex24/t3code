//! Lane F3-03 tests: real temporary repositories driven through `t3_git::vcs`.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use t3_git::vcs::RefKind;
use t3_git::vcs::Vcs;
use t3_git::vcs::VcsOpError;
use tempfile::TempDir;

/// A driver with an isolated global config and deterministic authorship.
fn vcs() -> Vcs {
    Vcs::with_env(vec![
        ("GIT_CONFIG_GLOBAL".to_string(), "/dev/null".to_string()),
        ("GIT_CONFIG_SYSTEM".to_string(), "/dev/null".to_string()),
        ("GIT_AUTHOR_NAME".to_string(), "T3 Test".to_string()),
        (
            "GIT_AUTHOR_EMAIL".to_string(),
            "t3@example.invalid".to_string(),
        ),
        ("GIT_COMMITTER_NAME".to_string(), "T3 Test".to_string()),
        (
            "GIT_COMMITTER_EMAIL".to_string(),
            "t3@example.invalid".to_string(),
        ),
        ("LANGUAGE".to_string(), "C".to_string()),
    ])
}

/// Runs `git` directly in a test repository (setup only, never the code under test).
fn git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(["-c", "safe.bareRepository=explicit"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "T3 Test")
        .env("GIT_AUTHOR_EMAIL", "t3@example.invalid")
        .env("GIT_COMMITTER_NAME", "T3 Test")
        .env("GIT_COMMITTER_EMAIL", "t3@example.invalid")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap_or_else(|cause| panic!("git {args:?}: {cause}"));
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A fresh repository with a committed file and a local identity.
fn repository(name: &str) -> (TempDir, PathBuf) {
    let dir = TempDir::with_prefix(name).unwrap_or_else(|cause| panic!("temp dir: {cause}"));
    let path = dir.path().to_path_buf();
    git(&path, &["init", "--initial-branch=main", "."]);
    git(&path, &["config", "user.name", "T3 Test"]);
    git(&path, &["config", "user.email", "t3@example.invalid"]);
    std::fs::write(path.join("tracked.txt"), "one\n")
        .unwrap_or_else(|cause| panic!("write: {cause}"));
    git(&path, &["add", "--", "tracked.txt"]);
    git(&path, &["commit", "--message", "initial"]);
    (dir, path)
}

fn write(path: &Path, name: &str, contents: &str) {
    std::fs::write(path.join(name), contents).unwrap_or_else(|cause| panic!("write: {cause}"));
}

#[test]
fn init_on_an_empty_directory_then_status_reports_the_unborn_head() {
    let dir = TempDir::with_prefix("unborn").unwrap_or_else(|cause| panic!("temp dir: {cause}"));
    let driver = vcs();
    driver
        .init(dir.path())
        .unwrap_or_else(|error| panic!("init failed: {}", error.to_wire()));
    let status = driver
        .status(dir.path(), true)
        .unwrap_or_else(|error| panic!("status failed: {}", error.to_wire()));
    assert!(status.is_repo, "expected a repository in {:?}", dir.path());
    assert!(
        status.ref_name.is_some(),
        "expected an unborn HEAD branch, got none"
    );
    assert!(
        !status.has_working_tree_changes,
        "expected a clean unborn tree, got {}",
        status.working_tree.files.len()
    );
}

#[test]
fn status_reports_the_changed_file_with_totals() {
    let (_dir, path) = repository("dirty");
    let driver = vcs();
    write(&path, "tracked.txt", "one\ntwo\n");
    let status = driver
        .status(&path, true)
        .unwrap_or_else(|error| panic!("status failed: {}", error.to_wire()));
    assert!(status.has_working_tree_changes, "expected a changed file");
    let files = &status.working_tree.files;
    assert_eq!(files.len(), 1, "expected one changed file: {files:?}");
    assert_eq!(files[0].path, "tracked.txt");
    assert_eq!(files[0].insertions, 1);
    assert_eq!(files[0].deletions, 0);
    assert_eq!(status.working_tree.insertions, 1);
    assert_eq!(
        status.working_tree.root_path.as_deref(),
        Some(path.display().to_string().as_str()),
        "expected the worktree root"
    );
}

#[test]
fn create_ref_then_list_refs_shows_it_and_switch_ref_moves_the_head() {
    let (_dir, path) = repository("refs");
    let driver = vcs();
    let created = driver
        .create_ref(&t3_git::vcs::CreateRefInput {
            cwd: path.display().to_string(),
            ref_name: "feature/added".to_string(),
            switch_ref: Some(true),
        })
        .unwrap_or_else(|error| panic!("createRef failed: {}", error.to_wire()));
    assert_eq!(created.ref_name, "feature/added");
    let listing = driver
        .list_refs(&t3_git::vcs::ListRefsInput {
            cwd: path.display().to_string(),
            ref_kind: Some(RefKind::Local),
            ..Default::default()
        })
        .unwrap_or_else(|error| panic!("listRefs failed: {}", error.to_wire()));
    assert!(listing.is_repo, "expected a repository");
    let names: Vec<&str> = listing.refs.iter().map(|r| r.name.as_str()).collect();
    assert!(
        names.contains(&"feature/added"),
        "expected the new branch in {names:?}"
    );
    let current: Vec<&str> = listing
        .refs
        .iter()
        .filter(|r| r.current)
        .map(|r| r.name.as_str())
        .collect();
    assert_eq!(current, ["feature/added"], "expected the switched branch");
    let branch = driver
        .branch_status(&path)
        .unwrap_or_else(|error| panic!("refreshBranch failed: {}", error.to_wire()));
    assert_eq!(branch.ref_name.as_deref(), Some("feature/added"));
    let status = driver
        .status(&path, true)
        .unwrap_or_else(|error| panic!("status failed: {}", error.to_wire()));
    assert_eq!(status.ref_name.as_deref(), Some("feature/added"));
    assert!(!listing.has_primary_remote, "expected no remote");
    assert_eq!(listing.total_count, u64::try_from(names.len()).unwrap_or(0));
}

#[test]
fn create_worktree_then_remove_worktree_honors_force() {
    let (_dir, path) = repository("worktrees");
    let root = TempDir::with_prefix("managed").unwrap_or_else(|cause| panic!("temp dir: {cause}"));
    let driver = vcs();
    let created = driver
        .create_worktree(
            &t3_git::vcs::CreateWorktreeInput {
                cwd: path.display().to_string(),
                ref_name: "main".to_string(),
                new_ref_name: Some("worktree-branch".to_string()),
                base_ref_name: None,
                path: None,
            },
            root.path(),
        )
        .unwrap_or_else(|error| panic!("createWorktree failed: {}", error.to_wire()));
    let worktree = PathBuf::from(&created.worktree.path);
    assert_eq!(created.worktree.ref_name, "worktree-branch");
    assert!(
        worktree.starts_with(root.path()),
        "expected {} under {:?}",
        worktree.display(),
        root.path()
    );
    assert!(
        worktree.join("tracked.txt").is_file(),
        "expected a checkout"
    );
    let listing = driver
        .list_refs(&t3_git::vcs::ListRefsInput {
            cwd: path.display().to_string(),
            ref_kind: Some(RefKind::Local),
            ..Default::default()
        })
        .unwrap_or_else(|cause| panic!("listRefs failed: {}", cause.to_wire()));
    let worktree_ref = listing
        .refs
        .iter()
        .find(|r| r.name == "worktree-branch")
        .unwrap_or_else(|| panic!("expected the worktree branch in {:?}", listing.refs));
    assert_eq!(
        worktree_ref.worktree_path.as_deref(),
        Some(created.worktree.path.as_str()),
        "expected the occupied worktree path"
    );

    let dirty = t3_git::vcs::RemoveWorktreeInput {
        cwd: path.display().to_string(),
        path: created.worktree.path.clone(),
        force: Some(false),
    };
    write(&worktree, "dirty.txt", "dirty\n");
    let refused = driver
        .remove_worktree(&dirty)
        .err()
        .unwrap_or_else(|| panic!("expected a dirty worktree removal to be refused"));
    assert!(
        refused
            .to_wire()
            .get("_tag")
            .is_some_and(|tag| tag == "GitCommandError"),
        "expected a GitCommandError, got {}",
        refused.to_wire()
    );
    driver
        .remove_worktree(&t3_git::vcs::RemoveWorktreeInput {
            cwd: path.display().to_string(),
            path: created.worktree.path.clone(),
            force: Some(true),
        })
        .unwrap_or_else(|error| panic!("forced removal failed: {}", error.to_wire()));
    assert!(!worktree.exists(), "expected the worktree to be gone");
}

#[test]
fn pull_without_an_upstream_fails_with_a_typed_error() {
    let (_dir, path) = repository("no-upstream");
    let driver = vcs();
    let error = driver
        .pull(&path)
        .err()
        .unwrap_or_else(|| panic!("expected pull without an upstream to fail"));
    let wire = error.to_wire();
    assert_eq!(
        wire.get("_tag").and_then(serde_json::Value::as_str),
        Some("GitCommandError")
    );
    assert!(
        wire.get("detail")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|detail| detail.contains("no upstream")),
        "expected an upstream detail, got {wire}"
    );
}

#[test]
fn pull_fast_forwards_from_a_local_bare_remote() {
    let root = TempDir::with_prefix("pull").unwrap_or_else(|cause| panic!("temp dir: {cause}"));
    let remote = root.path().join("remote.git");
    git(
        root.path(),
        &[
            "init",
            "--bare",
            "--initial-branch=main",
            remote.to_str().unwrap_or("remote.git"),
        ],
    );
    let first = root.path().join("first");
    std::fs::create_dir_all(&first).unwrap_or_else(|cause| panic!("mkdir: {cause}"));
    git(
        &first,
        &["clone", "--", remote.to_str().unwrap_or("remote.git"), "."],
    );
    git(&first, &["config", "user.name", "T3 Test"]);
    git(&first, &["config", "user.email", "t3@example.invalid"]);
    write(&first, "tracked.txt", "one\n");
    git(&first, &["add", "--", "tracked.txt"]);
    git(&first, &["commit", "--message", "initial"]);
    git(&first, &["push", "--set-upstream", "origin", "main"]);

    let second = root.path().join("second");
    std::fs::create_dir_all(&second).unwrap_or_else(|cause| panic!("mkdir: {cause}"));
    git(
        &second,
        &["clone", "--", remote.to_str().unwrap_or("remote.git"), "."],
    );
    git(&second, &["config", "user.name", "T3 Test"]);
    git(&second, &["config", "user.email", "t3@example.invalid"]);
    write(&second, "second.txt", "two\n");
    git(&second, &["add", "--", "second.txt"]);
    git(&second, &["commit", "--message", "second"]);
    git(&second, &["push", "--", "origin", "main"]);

    let driver = vcs();
    let before = driver
        .status(&first, false)
        .unwrap_or_else(|error| panic!("status failed: {}", error.to_wire()));
    assert_eq!(before.behind_count, 1, "expected one commit behind");
    let pulled = driver
        .pull(&first)
        .unwrap_or_else(|error| panic!("pull failed: {}", error.to_wire()));
    assert_eq!(pulled.status, "fast-forwarded");
    assert_eq!(pulled.ref_name, "main");
    assert_eq!(pulled.upstream_ref, "origin/main");
    assert!(second.join("second.txt").is_file());
    let after = driver
        .status(&first, false)
        .unwrap_or_else(|error| panic!("status failed: {}", error.to_wire()));
    assert_eq!(after.behind_count, 0);
    assert!(
        first.join("second.txt").is_file(),
        "expected the pulled file"
    );
}

#[test]
fn injection_like_ref_names_are_rejected_and_create_nothing() {
    let (_dir, path) = repository("injection");
    let root = TempDir::with_prefix("managed-injection")
        .unwrap_or_else(|cause| panic!("temp dir: {cause}"));
    let driver = vcs();
    let hostile = [
        "--upload-pack=evil",
        "-x",
        "a..b",
        "a\u{0001}b",
        "../x",
        "refs/../../x",
        "refs/heads/main.lock",
        "trailing ",
        "star*name",
        "back\\slash",
    ];
    for candidate in hostile {
        let error = driver
            .create_ref(&t3_git::vcs::CreateRefInput {
                cwd: path.display().to_string(),
                ref_name: candidate.to_string(),
                switch_ref: None,
            })
            .err()
            .unwrap_or_else(|| panic!("expected '{candidate}' to be rejected"));
        assert!(
            matches!(error, VcsOpError::InvalidRef(_)),
            "expected an invalid-ref error for '{candidate}', got {error:?}"
        );
        let switched = driver
            .switch_ref(&t3_git::vcs::SwitchRefInput {
                cwd: path.display().to_string(),
                ref_name: candidate.to_string(),
            })
            .err()
            .unwrap_or_else(|| panic!("expected switchRef '{candidate}' to be rejected"));
        assert!(
            matches!(switched, VcsOpError::InvalidRef(_)),
            "expected an invalid-ref error for '{candidate}', got {switched:?}"
        );
        let worktree = driver
            .create_worktree(
                &t3_git::vcs::CreateWorktreeInput {
                    cwd: path.display().to_string(),
                    ref_name: candidate.to_string(),
                    new_ref_name: None,
                    base_ref_name: None,
                    path: Some(root.path().join("hostile").display().to_string()),
                },
                root.path(),
            )
            .err()
            .unwrap_or_else(|| panic!("expected createWorktree '{candidate}' to be rejected"));
        assert!(
            matches!(worktree, VcsOpError::InvalidRef(_)),
            "expected an invalid-ref error for '{candidate}', got {worktree:?}"
        );
    }
    assert!(
        !root.path().join("hostile").exists(),
        "expected no worktree directory"
    );
    let heads = Command::new("git")
        .current_dir(&path)
        .args(["for-each-ref", "--format=%(refname)", "refs/heads"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap_or_else(|cause| panic!("for-each-ref: {cause}"));
    let heads = String::from_utf8_lossy(&heads.stdout);
    assert_eq!(
        heads.trim(),
        "refs/heads/main",
        "expected no new branch, got {heads:?}"
    );
}

#[test]
fn status_decodes_a_non_utf8_file_name_lossily() {
    let (_dir, path) = repository("non-utf8");
    let name = OsStr::from_bytes(b"raw-\xff\xfe.txt");
    std::fs::write(path.join(name), b"content\n").unwrap_or_else(|cause| panic!("write: {cause}"));
    let status = vcs()
        .status(&path, true)
        .unwrap_or_else(|error| panic!("status failed: {}", error.to_wire()));
    let names: Vec<&str> = status
        .working_tree
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert!(
        names.iter().any(|name| name.starts_with("raw-")),
        "expected the non-UTF-8 name, got {names:?}"
    );
    assert!(
        &status
            .working_tree
            .files
            .iter()
            .any(|file| file.path.contains('\u{fffd}')),
        "expected a replacement character, got {names:?}"
    );
}
