//! `t3 update` against a local HTTP server: status, redirects, limits, timeouts and digests.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The binary under test.
const BIN: &str = env!("CARGO_BIN_EXE_t3-cli");
/// The commit and target the binary was built with; integration tests share its build script.
const BUILD_COMMIT: &str = env!("T3_BUILD_COMMIT");
const BUILD_TARGET: &str = env!("T3_BUILD_TARGET");

/// What the mock server does with every connection.
#[derive(Clone)]
enum Reply {
    /// Answers with this status, extra headers and body.
    Respond {
        status: &'static str,
        headers: Vec<String>,
        body: Vec<u8>,
    },
    /// Reads the request and never answers.
    Hang,
}

impl Reply {
    fn json(body: &Value) -> Self {
        Self::Respond {
            status: "200 OK",
            headers: vec!["Content-Type: application/json".to_owned()],
            body: body.to_string().into_bytes(),
        }
    }
}

/// Serves `replies` in order (the last one repeats) and returns the base URL.
fn serve(replies: Vec<Reply>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("case bind the mock server");
    let base = format!("http://{}", listener.local_addr().expect("case mock addr"));
    std::thread::spawn(move || {
        for (index, stream) in listener.incoming().enumerate() {
            let Ok(stream) = stream else { continue };
            let reply = replies[index.min(replies.len() - 1)].clone();
            std::thread::spawn(move || answer(stream, &reply));
        }
    });
    base
}

fn answer(mut stream: TcpStream, reply: &Reply) {
    let mut request = Vec::new();
    let mut buffer = [0_u8; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => request.extend_from_slice(&buffer[..read]),
        }
    }
    match reply {
        Reply::Hang => std::thread::sleep(Duration::from_secs(30)),
        Reply::Respond {
            status,
            headers,
            body,
        } => {
            let mut lines = vec![format!("HTTP/1.1 {status}"), "Connection: close".to_owned()];
            lines.extend(headers.iter().cloned());
            if !headers
                .iter()
                .any(|header| header.starts_with("Transfer-Encoding"))
            {
                lines.push(format!("Content-Length: {}", body.len()));
            }
            let head = lines.join("\r\n") + "\r\n\r\n";
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
        }
    }
}

fn manifest(commit: &str, assets: &Value) -> Value {
    json!({
        "channel": "nightly-rust",
        "version": "0.0.0-nightly.20261207.abcdef0",
        "commit": commit,
        "builtAt": "2026-12-07T00:00:00Z",
        "assets": assets,
    })
}

fn asset(name: &str, sha256: &str) -> Value {
    json!({
        "target": BUILD_TARGET,
        "name": name,
        "url": format!("https://example.invalid/{name}"),
        "sha256": sha256,
        "size": 3,
    })
}

/// Runs `t3-cli update` with `args` and returns `(exit code, stdout, stderr)`.
fn update(args: &[&str]) -> (i32, String, String) {
    let output = Command::new(BIN)
        .arg("update")
        .args(args)
        .output()
        .expect("case run t3-cli update");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn check_json(url: &str) -> Value {
    let (code, stdout, stderr) = update(&["--check", "--json", "--manifest-url", url]);
    assert_eq!(code, 0, "stderr: {stderr}");
    serde_json::from_str(&stdout).unwrap_or_else(|error| panic!("{error}: {stdout}"))
}

#[test]
fn same_commit_reports_up_to_date() {
    let base = serve(vec![Reply::json(&manifest(
        BUILD_COMMIT,
        &json!([asset("t3.tar.gz", &"0".repeat(64))]),
    ))]);
    let report = check_json(&format!("{base}/release-manifest.json"));
    assert_eq!(report["status"], "up-to-date");
    assert_eq!(report["current"]["commit"], BUILD_COMMIT);
    assert_eq!(report["current"]["target"], BUILD_TARGET);

    let (code, stdout, _) = update(&["--manifest-url", &format!("{base}/m.json")]);
    assert_eq!(code, 0);
    assert!(stdout.contains("Up to date."), "human output: {stdout}");
}

#[test]
fn newer_commit_reports_the_asset_for_this_target() {
    let base = serve(vec![Reply::json(&manifest(
        "0123456789abcdef0123456789abcdef01234567",
        &json!([
            { "target": "other-target", "name": "x.tar.gz", "url": "u", "sha256": "1".repeat(64) },
            asset("t3-nightly.tar.gz", &"ab".repeat(32)),
        ]),
    ))]);
    let report = check_json(&format!("{base}/release-manifest.json"));
    assert_eq!(report["status"], "update-available");
    assert_eq!(
        report["latest"]["commit"],
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert_eq!(report["asset"]["name"], "t3-nightly.tar.gz");

    let (code, stdout, _) = update(&["--manifest-url", &format!("{base}/m.json")]);
    assert_eq!(code, 0);
    assert!(
        stdout.contains("Update available.") && stdout.contains("t3-nightly.tar.gz"),
        "human output: {stdout}"
    );
}

#[test]
fn redirects_are_followed() {
    let target = serve(vec![Reply::json(&manifest(BUILD_COMMIT, &json!([])))]);
    let redirect = serve(vec![Reply::Respond {
        status: "302 Found",
        headers: vec![format!("Location: {target}/asset")],
        body: Vec::new(),
    }]);
    assert_eq!(
        check_json(&format!("{redirect}/release-manifest.json"))["status"],
        "up-to-date"
    );
}

#[test]
fn a_silent_server_times_out() {
    let base = serve(vec![Reply::Hang]);
    let started = Instant::now();
    let (code, _, stderr) = update(&["--timeout-ms", "300", "--manifest-url", &base]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("timed out after 300 ms"),
        "stderr: {stderr}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "returned promptly"
    );
}

#[test]
fn oversized_bodies_are_rejected() {
    let big = vec![b' '; 300 * 1024];
    let declared = serve(vec![Reply::Respond {
        status: "200 OK",
        headers: Vec::new(),
        body: big.clone(),
    }]);
    let (code, _, stderr) = update(&["--manifest-url", &declared]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("larger than 262144 bytes"),
        "stderr: {stderr}"
    );

    // Chunked, so only the streaming limit can catch it.
    let mut chunked = Vec::new();
    for chunk in big.chunks(16 * 1024) {
        chunked.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        chunked.extend_from_slice(chunk);
        chunked.extend_from_slice(b"\r\n");
    }
    chunked.extend_from_slice(b"0\r\n\r\n");
    let streamed = serve(vec![Reply::Respond {
        status: "200 OK",
        headers: vec!["Transfer-Encoding: chunked".to_owned()],
        body: chunked,
    }]);
    let (code, _, stderr) = update(&["--manifest-url", &streamed]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("larger than 262144 bytes"),
        "stderr: {stderr}"
    );
}

#[test]
fn invalid_json_and_bad_statuses_fail() {
    let garbage = serve(vec![Reply::Respond {
        status: "200 OK",
        headers: Vec::new(),
        body: b"{ not json".to_vec(),
    }]);
    let (code, _, stderr) = update(&["--manifest-url", &garbage]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("release manifest is not valid"),
        "stderr: {stderr}"
    );

    let incomplete = serve(vec![Reply::json(&json!({ "version": "x" }))]);
    let (code, _, stderr) = update(&["--manifest-url", &incomplete]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("release manifest is not valid"),
        "stderr: {stderr}"
    );

    let missing = serve(vec![Reply::Respond {
        status: "404 Not Found",
        headers: Vec::new(),
        body: Vec::new(),
    }]);
    let (code, _, stderr) = update(&["--manifest-url", &missing]);
    assert_eq!(code, 1);
    assert!(stderr.contains("HTTP 404"), "stderr: {stderr}");

    let (code, _, stderr) = update(&["--manifest-url", "file:///etc/passwd"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("only http and https"), "stderr: {stderr}");
}

#[test]
fn verify_checks_the_sha256_against_the_manifest() {
    let dir = tempfile::tempdir().expect("case tempdir");
    let tarball = dir.path().join("t3-nightly.tar.gz");
    std::fs::write(&tarball, b"abc").expect("case write tarball");
    let digest = hex::encode(Sha256::digest(b"abc"));
    assert_eq!(
        digest,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let path = tarball.to_string_lossy().into_owned();

    let good = serve(vec![Reply::json(&manifest(
        BUILD_COMMIT,
        &json!([asset("t3-nightly.tar.gz", &digest)]),
    ))]);
    let (code, stdout, stderr) = update(&["--manifest-url", &good, "--verify", &path, "--json"]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let verified: Value = serde_json::from_str(&stdout).expect("case verify json");
    assert_eq!(verified["verified"], true);
    assert_eq!(verified["sha256"], digest.as_str());
    assert_eq!(verified["target"], BUILD_TARGET);

    let bad = serve(vec![Reply::json(&manifest(
        BUILD_COMMIT,
        &json!([asset("t3-nightly.tar.gz", &"0".repeat(64))]),
    ))]);
    let (code, _, stderr) = update(&["--manifest-url", &bad, "--verify", &path]);
    assert_eq!(code, 1);
    assert!(stderr.contains("SHA-256 mismatch"), "stderr: {stderr}");

    let other = serve(vec![Reply::json(&manifest(
        BUILD_COMMIT,
        &json!([asset("different.tar.gz", &digest)]),
    ))]);
    let (code, _, stderr) = update(&["--manifest-url", &other, "--verify", &path]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("has no asset named t3-nightly.tar.gz"),
        "stderr: {stderr}"
    );
}

#[test]
fn manifests_reject_noncanonical_sha256_digests() {
    let dir = tempfile::tempdir().expect("case tempdir");
    let tarball = dir.path().join("t3-nightly.tar.gz");
    std::fs::write(&tarball, b"abc").expect("case write tarball");
    let path = tarball.to_string_lossy().into_owned();
    let digest = hex::encode(Sha256::digest(b"abc"));
    for (sha256, case) in [
        ("0".repeat(10), "short"),
        (digest.to_uppercase(), "uppercase"),
        (format!(" {digest}"), "leading whitespace"),
        (format!("{}g", &digest[..63]), "non-hex"),
    ] {
        let base = serve(vec![Reply::json(&manifest(
            BUILD_COMMIT,
            &json!([asset("t3-nightly.tar.gz", &sha256)]),
        ))]);
        let (code, _, stderr) = update(&["--manifest-url", &base, "--verify", &path]);
        assert_eq!(code, 1, "case {case}");
        assert!(
            stderr.contains("exactly 64 lowercase ASCII hex characters"),
            "case {case} stderr: {stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn verify_rejects_non_regular_files_before_reading() {
    let mut null_asset = asset("null", &"0".repeat(64));
    null_asset["size"] = json!(0);
    let base = serve(vec![Reply::json(&manifest(
        BUILD_COMMIT,
        &json!([null_asset]),
    ))]);
    let (code, _, stderr) = update(&["--manifest-url", &base, "--verify", "/dev/null"]);
    assert_eq!(code, 1);
    assert!(stderr.contains("not a regular file"), "stderr: {stderr}");
}

#[cfg(unix)]
#[test]
fn verify_rejects_fifos_without_blocking() {
    let dir = tempfile::tempdir().expect("case tempdir");
    let fifo = dir.path().join("t3-nightly.tar.gz");
    nix::unistd::mkfifo(
        &fifo,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .expect("case mkfifo");
    let path = fifo.to_string_lossy().into_owned();
    let mut fifo_asset = asset("t3-nightly.tar.gz", &"0".repeat(64));
    fifo_asset["size"] = json!(0);
    let base = serve(vec![Reply::json(&manifest(
        BUILD_COMMIT,
        &json!([fifo_asset]),
    ))]);
    let started = Instant::now();
    let (code, _, stderr) = update(&["--manifest-url", &base, "--verify", &path]);
    assert_eq!(code, 1);
    assert!(stderr.contains("not a regular file"), "stderr: {stderr}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "fifo verification did not block"
    );
}

#[test]
fn verify_enforces_the_manifest_size_before_hashing() {
    let dir = tempfile::tempdir().expect("case tempdir");
    let tarball = dir.path().join("t3-nightly.tar.gz");
    std::fs::write(&tarball, b"abc").expect("case write tarball");
    let path = tarball.to_string_lossy().into_owned();
    let digest = hex::encode(Sha256::digest(b"abc"));
    let mut wrong_size = asset("t3-nightly.tar.gz", &digest);
    wrong_size["size"] = json!(4);
    let base = serve(vec![Reply::json(&manifest(
        BUILD_COMMIT,
        &json!([wrong_size]),
    ))]);
    let (code, _, stderr) = update(&["--manifest-url", &base, "--verify", &path]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("size mismatch") && stderr.contains("expected 4 bytes, got 3"),
        "stderr: {stderr}"
    );
}

#[test]
fn verify_rejects_foreign_targets_unless_target_is_overridden() {
    let dir = tempfile::tempdir().expect("case tempdir");
    let tarball = dir.path().join("t3-nightly.tar.gz");
    std::fs::write(&tarball, b"abc").expect("case write tarball");
    let path = tarball.to_string_lossy().into_owned();
    let digest = hex::encode(Sha256::digest(b"abc"));
    let mut foreign = asset("t3-nightly.tar.gz", &digest);
    foreign["target"] = json!("other-target");
    let base = serve(vec![Reply::json(&manifest(
        BUILD_COMMIT,
        &json!([foreign]),
    ))]);

    let (code, _, stderr) = update(&["--manifest-url", &base, "--verify", &path]);
    assert_eq!(code, 1);
    assert!(
        stderr.contains("target mismatch") && stderr.contains("asset targets other-target"),
        "stderr: {stderr}"
    );

    let (code, stdout, stderr) = update(&[
        "--manifest-url",
        &base,
        "--verify",
        &path,
        "--target",
        "other-target",
        "--json",
    ]);
    assert_eq!(code, 0, "stderr: {stderr}");
    let verified: Value = serde_json::from_str(&stdout).expect("case verify json");
    assert_eq!(verified["target"], "other-target");
}

#[test]
fn manifest_urls_with_userinfo_are_rejected_and_redacted() {
    let base = serve(vec![Reply::json(&manifest(BUILD_COMMIT, &json!([])))]);
    let credentialed = base.replacen("http://", "http://user:pass@", 1);
    let (code, _, stderr) = update(&["--manifest-url", &credentialed]);
    assert_eq!(code, 1);
    assert!(stderr.contains("userinfo"), "stderr: {stderr}");
    assert!(
        !stderr.contains("user:pass") && !stderr.contains("pass@"),
        "stderr leaks credentials: {stderr}"
    );
}
