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
    assert_eq!(pulled.status, "pulled");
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

#[test]
fn a_staged_rename_keeps_its_numstat_and_the_original_path() {
    let (_dir, path) = repository("rename");
    let mut contents = String::new();
    for line in 1..=10 {
        let _ = std::fmt::Write::write_fmt(&mut contents, format_args!("line {line}\n"));
    }
    write(&path, "orig_long.txt", &contents);
    git(&path, &["add", "--", "orig_long.txt"]);
    git(&path, &["commit", "--message", "long"]);
    git(&path, &["mv", "--", "orig_long.txt", "renamed.txt"]);
    write(
        &path,
        "renamed.txt",
        &format!("{contents}more one\nmore two\n"),
    );
    git(&path, &["add", "--", "renamed.txt"]);

    let status = vcs()
        .status(&path, true)
        .unwrap_or_else(|error| panic!("status failed: {}", error.to_wire()));
    let files = &status.working_tree.files;
    let renamed = files
        .iter()
        .find(|file| file.path == "renamed.txt")
        .unwrap_or_else(|| panic!("expected renamed.txt in {files:?}"));
    assert_eq!(renamed.insertions, 2, "case renamed.txt: {files:?}");
    assert_eq!(renamed.deletions, 0, "case renamed.txt: {files:?}");
    let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
    assert!(
        paths.contains(&"orig_long.txt"),
        "case the rename original path: {paths:?}"
    );
    let wire = serde_json::to_value(&status.working_tree.files)
        .unwrap_or_else(|cause| panic!("serialize: {cause}"));
    let entries = wire
        .as_array()
        .unwrap_or_else(|| panic!("expected an array, got {wire}"));
    assert!(!entries.is_empty(), "case expected files, got {wire}");
    for entry in entries {
        assert!(
            entry.get("status").is_none(),
            "case the contract has no status key: {entry}"
        );
        assert_eq!(
            entry
                .as_object()
                .unwrap_or_else(|| panic!("expected an object, got {entry}"))
                .keys()
                .collect::<Vec<&String>>(),
            ["path", "insertions", "deletions"],
            "case the file key order"
        );
    }
}

#[test]
fn branch_status_answers_a_non_repository_without_failing() {
    let dir = TempDir::with_prefix("plain-folder").expect("temp dir");
    let branch = vcs()
        .branch_status(dir.path())
        .unwrap_or_else(|error| panic!("refreshBranch failed: {}", error.to_wire()));
    assert_eq!(
        branch,
        t3_git::vcs::VcsBranchStatus {
            ref_name: None,
            is_repo: false
        },
        "case a folder outside a repository"
    );
}

#[test]
fn list_refs_includes_a_remote_branch_only_when_asked() {
    let root = TempDir::with_prefix("remote-refs").expect("temp dir");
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
    let (_dir, path) = repository("remote-clone");
    let remote_arg = remote.to_str().unwrap_or("remote.git");
    git(&path, &["remote", "add", "origin", remote_arg]);
    git(&path, &["push", "--", "origin", "main"]);

    let driver = vcs();
    let deduped = driver
        .list_refs(&t3_git::vcs::ListRefsInput {
            cwd: path.display().to_string(),
            ref_kind: Some(RefKind::All),
            ..Default::default()
        })
        .unwrap_or_else(|error| panic!("listRefs failed: {}", error.to_wire()));
    let deduped_names: Vec<&str> = deduped.refs.iter().map(|r| r.name.as_str()).collect();
    assert!(
        !deduped_names.contains(&"origin/main"),
        "case the matching remote ref is deduped: {deduped_names:?}"
    );
    let included = driver
        .list_refs(&t3_git::vcs::ListRefsInput {
            cwd: path.display().to_string(),
            ref_kind: Some(RefKind::All),
            include_matching_remote_refs: Some(true),
            ..Default::default()
        })
        .unwrap_or_else(|error| panic!("listRefs failed: {}", error.to_wire()));
    let names: Vec<&str> = included.refs.iter().map(|r| r.name.as_str()).collect();
    assert!(
        names.contains(&"origin/main") && names.contains(&"main"),
        "case includeMatchingRemoteRefs keeps both: {names:?}"
    );
}

#[test]
fn create_worktree_honours_base_ref_name_and_refuses_a_occupied_target() {
    let (_dir, path) = repository("worktree-base");
    let base = TempDir::with_prefix("managed-base").expect("temp dir");
    git(&path, &["checkout", "--quiet", "-b", "base-point"]);
    write(&path, "tracked.txt", "base\n");
    git(&path, &["add", "--", "tracked.txt"]);
    git(&path, &["commit", "--message", "base"]);
    let driver = vcs();

    let created = driver
        .create_worktree(
            &t3_git::vcs::CreateWorktreeInput {
                cwd: path.display().to_string(),
                ref_name: "main".to_string(),
                new_ref_name: Some("from-base".to_string()),
                base_ref_name: Some("base-point".to_string()),
                path: None,
            },
            base.path(),
        )
        .unwrap_or_else(|error| panic!("createWorktree failed: {}", error.to_wire()));
    let worktree = PathBuf::from(&created.worktree.path);
    assert_eq!(
        std::fs::read_to_string(worktree.join("tracked.txt"))
            .unwrap_or_else(|cause| panic!("read: {cause}"))
            .trim(),
        "base",
        "case the branch starts at baseRefName"
    );
    let head = git_stdout(&path, &["rev-parse", "refs/heads/from-base"]);
    let base_head = git_stdout(&path, &["rev-parse", "base-point"]);
    assert_eq!(head.trim(), base_head.trim(), "case refs/heads/from-base");

    let occupied = base.path().join("occupied");
    std::fs::create_dir_all(&occupied).expect("mkdir");
    write(&occupied, "blocker.txt", "no\n");
    let refused = driver
        .create_worktree(
            &t3_git::vcs::CreateWorktreeInput {
                cwd: path.display().to_string(),
                ref_name: "main".to_string(),
                new_ref_name: Some("leaked-branch".to_string()),
                base_ref_name: None,
                path: Some(occupied.display().to_string()),
            },
            base.path(),
        )
        .err()
        .unwrap_or_else(|| panic!("case an occupied target is refused"));
    assert!(
        matches!(refused, VcsOpError::InvalidRef(_)),
        "case an occupied target: {refused:?}"
    );
    assert_eq!(
        git_stdout(&path, &["branch", "--list", "leaked-branch"]).trim(),
        "",
        "case no branch leaked"
    );
    assert!(
        !occupied.join("tracked.txt").exists(),
        "case the occupied target is untouched"
    );

    let missing_base = driver
        .create_worktree(
            &t3_git::vcs::CreateWorktreeInput {
                cwd: path.display().to_string(),
                ref_name: "main".to_string(),
                new_ref_name: Some("no-such-base".to_string()),
                base_ref_name: Some("definitely-missing".to_string()),
                path: None,
            },
            base.path(),
        )
        .err()
        .unwrap_or_else(|| panic!("case a missing base ref is refused"));
    let _ = missing_base;
    assert_eq!(
        git_stdout(&path, &["branch", "--list", "no-such-base"]).trim(),
        "",
        "case no branch leaked for the missing base"
    );
    assert_eq!(
        base.path()
            .read_dir()
            .unwrap_or_else(|cause| panic!("read_dir: {cause}"))
            .filter_map(std::result::Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("no-such-base")
            })
            .count(),
        0,
        "case no directory leaked for the missing base"
    );
}

/// Runs `git` in a test repository and returns stdout, for assertions only.
fn git_stdout(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap_or_else(|cause| panic!("git {args:?}: {cause}"));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn remove_worktree_refuses_paths_that_are_not_worktrees() {
    let (_dir, path) = repository("remove-refusal");
    let driver = vcs();
    let refused = driver
        .remove_worktree(&t3_git::vcs::RemoveWorktreeInput {
            cwd: path.display().to_string(),
            path: "--force".to_string(),
            force: Some(true),
        })
        .err()
        .unwrap_or_else(|| panic!("case '--force' is not a worktree"));
    assert!(
        matches!(refused, VcsOpError::InvalidRef(_)),
        "case '--force': {refused:?}"
    );
    std::fs::create_dir_all(path.join("plain")).expect("mkdir");
    let refused = driver
        .remove_worktree(&t3_git::vcs::RemoveWorktreeInput {
            cwd: path.display().to_string(),
            path: "plain".to_string(),
            force: Some(true),
        })
        .err()
        .unwrap_or_else(|| panic!("case a plain directory is not a worktree"));
    assert!(
        matches!(refused, VcsOpError::InvalidRef(_)),
        "case a plain directory: {refused:?}"
    );
    assert!(
        path.join("plain").is_dir(),
        "case the directory still exists"
    );
    assert_eq!(
        git_stdout(&path, &["worktree", "list", "--porcelain"])
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        1,
        "case only the main worktree is registered"
    );
}
