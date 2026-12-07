//! Replays `golden/git/checkpoint_cases.json` against the Rust checkpoint store.

use std::path::Path;
use std::process::Command;

use serde_json::Value;
use t3_git::checkpoint::{
    CheckpointError, CheckpointRange, CheckpointStore, DiffFormat, DiffInput,
    checkpoint_ref_for_scope_ordinal,
};
use tempfile::TempDir;

/// Env every git process in the golden run used, so commit ids are reproducible.
fn pinned_env(fixture: &Value) -> Vec<(String, String)> {
    let empty = serde_json::Map::new();
    let dates = fixture["pinnedDates"].as_object().unwrap_or(&empty);
    let mut env: Vec<(String, String)> = dates
        .iter()
        .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_owned()))
        .collect();
    // Keep the host's git configuration out of the run.
    env.push(("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()));
    env.push(("GIT_CONFIG_SYSTEM".to_owned(), "/dev/null".to_owned()));
    env
}

/// Runs `git` in `dir` with `env` and returns trimmed stdout, panicking on failure (test helper).
fn git(dir: &Path, args: &[&str], env: &[(String, String)]) -> String {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1");
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf8 stdout")
        .trim()
        .to_owned()
}

/// Writes one worktree file, creating its parent directories.
fn write_file(dir: &Path, relative: &str, contents: &str) {
    let path = dir.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent");
    }
    std::fs::write(path, contents).expect("write file");
}

/// Every worktree file below `dir`, skipping `.git`, keyed by repository-relative path.
fn worktree_files(dir: &Path) -> std::collections::BTreeMap<String, String> {
    let mut files = std::collections::BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(directory) = stack.pop() {
        for entry in std::fs::read_dir(&directory).expect("read dir") {
            let path = entry.expect("dir entry").path();
            if path.file_name().is_some_and(|name| name == ".git") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                let contents = std::fs::read_to_string(&path).expect("read file");
                files.insert(
                    path.strip_prefix(dir)
                        .expect("inside repo")
                        .to_string_lossy()
                        .replace('\\', "/"),
                    contents,
                );
            }
        }
    }
    files
}

/// The repository state each golden step records in `after`.
fn state(dir: &Path, env: &[(String, String)]) -> Value {
    serde_json::json!({
        "head": git(dir, &["rev-parse", "HEAD"], env),
        "status": git(dir, &["status", "--porcelain=v1", "--untracked-files=all"], env),
        "refs": git(dir, &["for-each-ref", "--format=%(refname)", "refs/t3"], env)
            .lines().filter(|line| !line.is_empty()).collect::<Vec<_>>(),
        "worktree": worktree_files(dir),
    })
}

/// What a capture's checkpoint ref names.
fn describe_ref(dir: &Path, checkpoint_ref: &str, env: &[(String, String)]) -> Value {
    let parents = git(
        dir,
        &["rev-list", "--parents", "-n", "1", checkpoint_ref],
        env,
    );
    serde_json::json!({
        "commit": git(dir, &["rev-parse", checkpoint_ref], env),
        "tree": git(dir, &["rev-parse", &format!("{checkpoint_ref}^{{tree}}")], env),
        "parents": parents.split(' ').skip(1).collect::<Vec<_>>(),
        "message": git(dir, &["log", "-1", "--format=%B", checkpoint_ref], env),
        "files": git(dir, &["ls-tree", "-r", "--name-only", checkpoint_ref], env)
            .lines().filter(|line| !line.is_empty()).collect::<Vec<_>>(),
    })
}

/// Builds the repository the golden fixture describes, down to its initial commit.
fn setup_repo(env: &[(String, String)], initial_head: &str) -> (TempDir, String) {
    let dir = TempDir::new().expect("temp dir");
    let repo = dir.path();
    git(repo, &["init", "-q", "-b", "main"], env);
    git(repo, &["config", "user.email", "test@test.com"], env);
    git(repo, &["config", "user.name", "Test"], env);
    git(repo, &["config", "commit.gpgsign", "false"], env);
    write_file(repo, "a.txt", "one\ntwo\n");
    write_file(repo, "b.txt", "bee\n");
    write_file(repo, "dir/c.txt", "sea\n");
    git(repo, &["add", "-A"], env);
    git(repo, &["commit", "-q", "-m", "init"], env);
    let head = git(repo, &["rev-parse", "HEAD"], env);
    assert_eq!(head, initial_head, "initialHead");
    (dir, head)
}

/// Asserts the golden `after` state matches the repository.
fn assert_after(dir: &Path, env: &[(String, String)], expected: &Value, label: &str) {
    let actual = state(dir, env);
    assert_eq!(actual, *expected, "after state for {label}");
}

/// Runs one golden `captureCheckpoint` step and asserts its range and the ref it wrote.
fn run_capture(
    store: &CheckpointStore,
    dir: &Path,
    env: &[(String, String)],
    step: &Value,
) -> Result<(), CheckpointError> {
    let checkpoint_ref = step["input"]["checkpointRef"].as_str().unwrap_or_default();
    let range = store.capture_checkpoint(
        dir,
        checkpoint_ref,
        step["input"]["previousCheckpointRef"].as_str(),
    )?;
    let Some(expected) = step["output"].as_object() else {
        assert!(
            range.is_none(),
            "case captureCheckpoint {checkpoint_ref}: expected no range"
        );
        assert_eq!(
            describe_ref(dir, checkpoint_ref, env),
            step["ref"],
            "case captureCheckpoint {checkpoint_ref}"
        );
        return Ok(());
    };
    let CheckpointRange {
        from,
        to,
        from_captured_at,
        start_head,
        end_head,
        unchanged,
    } = range.expect("case captureCheckpoint {checkpoint_ref}: expected a range");
    for (field, key) in [
        (from, "from"),
        (to, "to"),
        (from_captured_at, "fromCapturedAt"),
        (start_head, "startHead"),
        (end_head, "endHead"),
    ] {
        assert_eq!(
            field,
            expected[key].as_str().unwrap_or_default(),
            "case captureCheckpoint {checkpoint_ref} {key}"
        );
    }
    assert_eq!(
        unchanged,
        expected["unchanged"].as_bool().unwrap_or_default(),
        "case captureCheckpoint {checkpoint_ref} unchanged"
    );
    assert_eq!(
        describe_ref(dir, checkpoint_ref, env),
        step["ref"],
        "case captureCheckpoint {checkpoint_ref}"
    );
    Ok(())
}

/// Runs one golden `diffCheckpoints` step and asserts the rendered diff.
fn run_diff(
    store: &CheckpointStore,
    dir: &Path,
    input: &Value,
    step: &Value,
) -> Result<(), CheckpointError> {
    let file_paths = input["filePaths"].as_array().map(|paths| {
        paths
            .iter()
            .map(|path| path.as_str().unwrap_or_default().to_owned())
            .collect::<Vec<String>>()
    });
    let output = store.diff_checkpoints(
        dir,
        &DiffInput {
            from: input["fromCheckpointRef"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            to: input["toCheckpointRef"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            ignore_whitespace: input["ignoreWhitespace"].as_bool().unwrap_or_default(),
            format: if input["format"].as_str() == Some("numstat") {
                DiffFormat::Numstat
            } else {
                DiffFormat::Patch
            },
            file_paths,
        },
    )?;
    assert_eq!(
        output,
        step["output"].as_str().unwrap_or_default(),
        "case diffCheckpoints"
    );
    Ok(())
}

/// Runs one golden `hasCheckpointRef` or `restoreCheckpoint` step and asserts the boolean result.
fn run_flag_step(store: &CheckpointStore, dir: &Path, step: &Value) -> Result<(), CheckpointError> {
    let checkpoint_ref = step["input"]["checkpointRef"].as_str().unwrap_or_default();
    let expected = step["output"].as_bool().unwrap_or_default();
    let actual = match step["op"].as_str().unwrap_or_default() {
        "hasCheckpointRef" => store.has_checkpoint_ref(dir, checkpoint_ref)?,
        _ => store.restore_checkpoint(dir, checkpoint_ref)?,
    };
    assert_eq!(
        actual,
        expected,
        "case {} {checkpoint_ref}",
        step["op"].as_str().unwrap_or_default()
    );
    Ok(())
}

/// Runs one golden step and asserts the repository state it recorded in `after`.
fn run_step(
    store: &CheckpointStore,
    dir: &Path,
    env: &[(String, String)],
    step: &Value,
) -> Result<(), CheckpointError> {
    match step["op"].as_str().unwrap_or_default() {
        "captureCheckpoint" => run_capture(store, dir, env, step)?,
        "diffCheckpoints" => run_diff(store, dir, &step["input"], step)?,
        "hasCheckpointRef" | "restoreCheckpoint" => run_flag_step(store, dir, step)?,
        "deleteCheckpointRefs" => {
            let refs = step["input"]["checkpointRefs"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .map(|value| value.as_str().unwrap_or_default().to_owned())
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default();
            store.delete_checkpoint_refs(dir, &refs)?;
        }
        other => panic!("unknown golden op {other}"),
    }
    assert_after(
        dir,
        env,
        &step["after"],
        step["op"].as_str().unwrap_or_default(),
    );
    Ok(())
}

#[test]
fn checkpoint_steps_match_the_golden_fixture() {
    let fixture = t3_parity_harness::load_golden_json("git/checkpoint_cases.json");
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("skipping checkpoint golden: git is not installed");
        return;
    }
    let env = pinned_env(&fixture);
    let (dir, _head) = setup_repo(&env, fixture["initialHead"].as_str().unwrap_or_default());
    let store = CheckpointStore::with_env(env.clone());

    for expected in fixture["refNames"].as_array().expect("refNames") {
        let scope_id = expected["scopeId"].as_str().unwrap_or_default();
        let ordinal = expected["ordinalWithinScope"].as_u64().unwrap_or_default();
        assert_eq!(
            checkpoint_ref_for_scope_ordinal(scope_id, ordinal),
            expected["ref"].as_str().unwrap_or_default(),
            "case {scope_id} ordinal {ordinal}"
        );
    }

    let steps = fixture["steps"].as_array().expect("steps");
    assert!(!steps.is_empty(), "fixture has no steps");
    for (index, step) in steps.iter().enumerate() {
        let label = format!(
            "step {index} {}",
            step["input"]["checkpointRef"]
                .as_str()
                .unwrap_or(step["op"].as_str().unwrap_or_default())
        );
        run_step(&store, dir.path(), &env, step)
            .unwrap_or_else(|error| panic!("case {label}: {error}"));
        // The fixture rewrites the worktree between the two captures; see its `notes`.
        if index == 0 {
            write_file(dir.path(), "a.txt", "one\nTWO\nthree\n");
            std::fs::remove_file(dir.path().join("b.txt")).expect("remove b.txt");
            write_file(dir.path(), "new.txt", "fresh\n");
            write_file(dir.path(), "dir/d.txt", "dee\n");
        }
    }
}

#[test]
fn empty_file_paths_diff_is_empty() {
    let fixture = t3_parity_harness::load_golden_json("git/checkpoint_cases.json");
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("skipping checkpoint golden: git is not installed");
        return;
    }
    let env = pinned_env(&fixture);
    let (dir, _head) = setup_repo(&env, fixture["initialHead"].as_str().unwrap_or_default());
    let store = CheckpointStore::with_env(env.clone());
    let checkpoint_ref = checkpoint_ref_for_scope_ordinal("scope:thread-1", 0);
    store
        .capture_checkpoint(dir.path(), &checkpoint_ref, None)
        .expect("capture");
    let output = store
        .diff_checkpoints(
            dir.path(),
            &DiffInput {
                from: checkpoint_ref.clone(),
                to: checkpoint_ref.clone(),
                ignore_whitespace: false,
                format: DiffFormat::Patch,
                file_paths: Some(Vec::new()),
            },
        )
        .expect("diff");
    assert_eq!(output, "");
    assert_eq!(
        store.list_checkpoint_refs(dir.path()).expect("list"),
        vec![checkpoint_ref]
    );
}
