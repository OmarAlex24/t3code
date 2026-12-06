//! End-to-end checks of the `t3-server` binary (lane F1-09B).

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use t3_contracts::base::WireString as _;
use t3_contracts::environment::ExecutionEnvironmentDescriptor;
use t3_shared::crypto::desktop_readiness_proof::{
    DESKTOP_READINESS_CHALLENGE_MAX_LENGTH, DESKTOP_READINESS_CHALLENGE_PARAM,
    DESKTOP_READINESS_PROOF_PATH, is_valid_desktop_readiness_proof,
};

const BIN: &str = env!("CARGO_BIN_EXE_t3-server");
const READY_TIMEOUT: Duration = Duration::from_secs(30);
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Kills a child when a test ends, so a failing assertion cannot leave a server behind.
struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl ChildGuard {
    /// Asks the child to stop the way a desktop app does.
    fn terminate(&mut self) {
        if let Some(child) = &self.0 {
            let _ = Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status();
        }
    }

    /// Waits for the child to stop, or fails after [`EXIT_TIMEOUT`].
    fn wait_for_exit(&mut self) -> i32 {
        let deadline = Instant::now() + EXIT_TIMEOUT;
        loop {
            let stopped = self
                .0
                .as_mut()
                .and_then(|child| child.try_wait().ok())
                .flatten();
            if let Some(status) = stopped {
                return status.code().unwrap_or(-1);
            }
            assert!(
                Instant::now() < deadline,
                "the server did not exit within {EXIT_TIMEOUT:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A running server: its child, its t3 home and the port the envelope asked for.
struct Running {
    child: ChildGuard,
    port: u16,
    home: PathBuf,
    secret: String,
}

impl Running {
    /// One HTTP GET with the status and the trimmed body of the answer.
    fn get(&self, path: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port))
            .unwrap_or_else(|error| panic!("connect to {}: {error}", self.port));
        stream
            .set_read_timeout(Some(READY_TIMEOUT))
            .expect("the read timeout");
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        )
        .expect("the request");
        let mut raw = String::new();
        stream.read_to_string(&mut raw).expect("the response");
        let (head, body) = raw.split_once("\r\n\r\n").expect("the response head");
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse().ok())
            .expect("the status line");
        (status, body.trim().to_owned())
    }

    /// The `environment-id` file the server published in its state directory.
    fn persisted_environment_id(&self) -> String {
        let path = self.home.join("userdata").join("environment-id");
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
            .trim()
            .to_owned()
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("a free port")
        .local_addr()
        .expect("the local address")
        .port()
}

fn envelope(home: &Path, port: u16, secret: &str) -> String {
    let mut value = envelope_value(port, secret);
    value["t3Home"] = serde_json::json!(home.display().to_string());
    value.to_string()
}

/// The envelope without the optional `t3Home` key, for the CLI-only start.
fn envelope_value(port: u16, secret: &str) -> serde_json::Value {
    serde_json::json!({
        "mode": "desktop",
        "noBrowser": true,
        "port": port,
        "host": "127.0.0.1",
        "desktopBootstrapToken": "bootstrap-token",
        "desktopBootstrapSecret": "bootstrap-secret",
        "desktopReadinessSecret": secret,
        "tailscaleServeEnabled": false,
        "tailscaleServePort": 443,
    })
}

/// Spawns a child and hands it one line on stdin.
fn spawn(line: &str, args: &[&str]) -> ChildGuard {
    let mut command = Command::new(BIN);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command.spawn().expect("spawn t3-server");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.flush())
            .expect("the child takes the envelope");
    }
    ChildGuard(Some(child))
}

/// Starts a server for `home` on `port` and waits until the port answers.
fn start_in(home: &Path, port: u16, secret: &str) -> Running {
    // A free port can be taken by a parallel test's server, so readiness is this server's own
    // proof under a secret no other server shares, not just an accepted connection.
    let secret = &format!("{secret}:{}", home.display());
    let child = spawn(
        &envelope(home, port, secret),
        &[
            "--bootstrap-delivery",
            "stdin",
            "--t3-home",
            &home.display().to_string(),
        ],
    );
    let running = Running {
        child,
        port,
        home: home.to_path_buf(),
        secret: secret.to_owned(),
    };
    let deadline = Instant::now() + READY_TIMEOUT;
    let challenge = "ready";
    while Instant::now() < deadline {
        if TcpStream::connect(("127.0.0.1", running.port)).is_ok() {
            let (status, proof) = running.get(&format!(
                "{DESKTOP_READINESS_PROOF_PATH}?{DESKTOP_READINESS_CHALLENGE_PARAM}={challenge}"
            ));
            if status == 200 && is_valid_desktop_readiness_proof(secret, challenge, &proof) {
                return running;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the server did not listen on {}", running.port);
}

/// Starts a server in a fresh t3 home; the returned directory keeps it alive.
fn start(secret: &str) -> (tempfile::TempDir, Running) {
    let home = tempfile::tempdir().expect("the t3 home");
    let port = free_port();
    let running = start_in(home.path(), port, secret);
    let id = running.persisted_environment_id();
    assert_eq!(id.len(), 36, "case the environment id is a uuid, got {id}");
    (home, running)
}

fn challenge_path(challenge: &str) -> String {
    format!("{DESKTOP_READINESS_PROOF_PATH}?{DESKTOP_READINESS_CHALLENGE_PARAM}={challenge}")
}

#[test]
fn the_readiness_proof_route_answers_the_desktop_challenge() {
    let (_home, server) = start("readiness-secret");
    let challenge = "0123456789abcdef";
    let (status, body) = server.get(&challenge_path(challenge));
    assert_eq!(status, 200, "case the proof status, body {body}");
    assert!(
        is_valid_desktop_readiness_proof(&server.secret, challenge, &body),
        "case a valid proof, got {body:?}"
    );

    let (status, body) = server.get(DESKTOP_READINESS_PROOF_PATH);
    assert_eq!(status, 404, "case the missing challenge");
    assert!(body.is_empty(), "case the 404 body is empty");

    let long = "a".repeat(DESKTOP_READINESS_CHALLENGE_MAX_LENGTH + 1);
    let (status, _) = server.get(&challenge_path(&long));
    assert_eq!(status, 404, "case a {}-unit challenge", long.len());

    let (status, _) = server.get(&format!(
        "{DESKTOP_READINESS_PROOF_PATH}?{DESKTOP_READINESS_CHALLENGE_PARAM}="
    ));
    assert_eq!(status, 404, "case an empty challenge");

    let (status, _) = server.get("/not-a-route");
    assert_eq!(status, 404, "case an unknown route");
}

#[test]
fn the_environment_descriptor_route_serves_the_persisted_environment_id() {
    let (_home, server) = start("readiness-secret");
    let (status, body) = server.get("/.well-known/t3/environment");
    assert_eq!(status, 200, "case the descriptor status, body {body}");
    let descriptor: ExecutionEnvironmentDescriptor =
        serde_json::from_str(&body).expect("the descriptor decodes");
    assert_eq!(
        descriptor.environment_id.as_str(),
        server.persisted_environment_id(),
        "case the served environment id"
    );
    assert_eq!(
        descriptor.capabilities.shell_thread_families, None,
        "case optional capability flags stay unadvertised"
    );
}

#[test]
fn a_restart_reuses_persisted_environment_id() {
    let home = tempfile::tempdir().expect("the t3 home");
    let first = start_in(home.path(), free_port(), "first-secret");
    let id = first.persisted_environment_id();
    // The ownership lock is held for as long as the first server runs.
    drop(first);

    let restarted = start_in(home.path(), free_port(), "second-secret");
    let (status, body) = restarted.get("/.well-known/t3/environment");
    assert_eq!(
        status, 200,
        "case the restarted descriptor status, body {body}"
    );
    let descriptor: ExecutionEnvironmentDescriptor =
        serde_json::from_str(&body).expect("the descriptor decodes");
    assert_eq!(
        descriptor.environment_id.as_str(),
        id,
        "case the persisted id survives the restart"
    );
}

#[test]
fn a_second_server_on_the_same_t3_home_exits_with_the_state_dir_code() {
    let first_home = tempfile::tempdir().expect("the first t3 home");
    let first = start_in(first_home.path(), free_port(), "secret");

    let mut second = spawn(
        &envelope(first_home.path(), free_port(), "secret"),
        &[
            "--bootstrap-delivery",
            "stdin",
            "--t3-home",
            &first_home.path().display().to_string(),
        ],
    );
    assert_eq!(second.wait_for_exit(), 78, "case the state-dir exit code");
    assert_eq!(
        first.get("/.well-known/t3/environment").0,
        200,
        "case the first server keeps serving"
    );
}

#[test]
fn a_terminated_server_exits_cleanly() {
    let (_home, mut server) = start("readiness-secret");
    assert_eq!(
        server.get("/.well-known/t3/environment").0,
        200,
        "case the server answers before the signal"
    );
    server.child.terminate();
    assert_eq!(
        server.child.wait_for_exit(),
        0,
        "case the exit code after SIGTERM"
    );
}

#[test]
fn a_missing_t3_home_is_a_usage_error_and_a_bad_envelope_is_a_failure() {
    let mut missing = spawn(
        &serde_json::to_string(&envelope_value(3773, "secret")).expect("encode"),
        &["--bootstrap-delivery", "stdin"],
    );
    assert_eq!(missing.wait_for_exit(), 2, "case the usage exit code");

    let home = tempfile::tempdir().expect("the t3 home");
    let mut broken = spawn(
        "{not json}",
        &[
            "--bootstrap-delivery",
            "stdin",
            "--t3-home",
            &home.path().display().to_string(),
        ],
    );
    assert_eq!(
        broken.wait_for_exit(),
        1,
        "case the envelope failure exit code"
    );
}
