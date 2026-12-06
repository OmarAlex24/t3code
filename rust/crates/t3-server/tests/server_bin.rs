//! End-to-end checks of the `t3-server` binary (lane F1-09B).

use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use command_fds::{CommandFdExt as _, FdMapping};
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

/// One GET of a port that may not be listening yet; `None` means the connection failed.
fn status_of(port: u16, path: &str) -> Option<u16> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let _ = write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    );
    let mut raw = String::new();
    stream.read_to_string(&mut raw).ok()?;
    let head = raw.split_once("\r\n\r\n")?.0;
    head.split_whitespace().nth(1)?.parse().ok()
}

/// Polls `port` until `path` answers `expected`, or panics after [`READY_TIMEOUT`].
fn wait_for_status(port: u16, path: &str, expected: u16) {
    let deadline = Instant::now() + READY_TIMEOUT;
    while Instant::now() < deadline {
        if status_of(port, path) == Some(expected) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("port {port} never answered {expected} on {path}");
}

/// Spawns `t3-server` with one inherited descriptor at fd 3, `args` and no stdio beyond null.
fn spawn_with_fd(end: OwnedFd, args: &[&str]) -> ChildGuard {
    let mut command = Command::new(BIN);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .fd_mappings(vec![FdMapping {
            parent_fd: end,
            child_fd: 3,
        }])
        .expect("the descriptor mapping");
    ChildGuard(Some(command.spawn().expect("spawn t3-server")))
}

/// Waits until the readiness proof of `secret` answers for a running server.
fn wait_ready(running: &Running, secret: &str) {
    let challenge = "ready";
    let path =
        format!("{DESKTOP_READINESS_PROOF_PATH}?{DESKTOP_READINESS_CHALLENGE_PARAM}={challenge}");
    let deadline = Instant::now() + READY_TIMEOUT;
    while Instant::now() < deadline {
        if status_of(running.port, &path) == Some(200) {
            let (_, proof) = running.get(&path);
            if is_valid_desktop_readiness_proof(secret, challenge, &proof) {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the server did not listen on {}", running.port);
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
    wait_ready(&running, secret);
    running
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

#[test]
fn an_inherited_socketpair_fd3_carries_the_bootstrap_envelope() {
    let home = tempfile::tempdir().expect("the t3 home");
    let port = free_port();
    let secret = format!("socketpair-secret:{}", home.path().display());
    let (mut writer, child) = std::os::unix::net::UnixStream::pair().expect("a socketpair");
    writeln!(writer, "{}", envelope(home.path(), port, &secret)).expect("the envelope line");
    drop(writer);
    let child = spawn_with_fd(
        OwnedFd::from(child),
        &[
            "--bootstrap-fd",
            "3",
            "--t3-home",
            &home.path().display().to_string(),
        ],
    );
    let running = Running {
        child,
        port,
        home: home.path().to_path_buf(),
        secret: secret.clone(),
    };
    wait_ready(&running, &secret);
    let challenge = "0123456789abcdef";
    let (status, proof) = running.get(&challenge_path(challenge));
    assert_eq!(status, 200, "case the proof status, body {proof}");
    assert!(
        is_valid_desktop_readiness_proof(&secret, challenge, &proof),
        "case a valid proof from the socketpair envelope, got {proof:?}"
    );
    assert_eq!(
        running.persisted_environment_id().len(),
        36,
        "case the server used the envelope t3 home"
    );
}

#[test]
fn an_inherited_pipe3_carries_the_bootstrap_envelope() {
    let home = tempfile::tempdir().expect("the t3 home");
    let port = free_port();
    let secret = format!("pipe-secret:{}", home.path().display());
    let (reader, mut writer) = std::io::pipe().expect("a pipe");
    writeln!(writer, "{}", envelope(home.path(), port, &secret)).expect("the envelope line");
    drop(writer);
    let child = spawn_with_fd(
        OwnedFd::from(reader),
        &[
            "--bootstrap-fd",
            "3",
            "--t3-home",
            &home.path().display().to_string(),
        ],
    );
    let running = Running {
        child,
        port,
        home: home.path().to_path_buf(),
        secret: secret.clone(),
    };
    wait_ready(&running, &secret);
    let challenge = "0123456789abcdef";
    let (status, proof) = running.get(&challenge_path(challenge));
    assert_eq!(status, 200, "case the proof status, body {proof}");
    assert!(
        is_valid_desktop_readiness_proof(&secret, challenge, &proof),
        "case a valid proof from the pipe envelope, got {proof:?}"
    );
}

/// The desktop app's own hand-off: Node spawns the server with a piped fd 3.
const NODE_SPAWN_SCRIPT: &str = r#"
const { spawn } = require("node:child_process");
const child = spawn(process.env.T3_SERVER_BIN, ["--bootstrap-fd", "3"], {
  stdio: ["ignore", "pipe", "pipe", "pipe"],
});
child.stdout.resume();
child.stderr.resume();
child.stdio[3].end(process.env.T3_ENVELOPE + "\n");
const url =
  "http://127.0.0.1:" + process.env.T3_PORT + "/.well-known/t3/desktop-readiness?challenge=ready";
const deadline = Date.now() + 20000;
(async () => {
  while (Date.now() < deadline) {
    try {
      const response = await fetch(url);
      if (response.status === 200) {
        console.log("READY " + response.status);
        child.kill();
        process.exit(0);
        return;
      }
    } catch {}
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  console.log("NOT_READY");
  child.kill();
  process.exit(1);
})();
"#;

#[test]
fn node_spawns_the_server_with_a_piped_fd3_like_the_desktop_app() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipping the Node hand-off test: node is not on PATH");
        return;
    }
    let home = tempfile::tempdir().expect("the t3 home");
    let port = free_port();
    let secret = format!("node-secret:{}", home.path().display());
    let mut node = Command::new("node");
    node.arg("-e")
        .arg(NODE_SPAWN_SCRIPT)
        .env("T3_SERVER_BIN", BIN)
        .env("T3_PORT", port.to_string())
        .env("T3_ENVELOPE", envelope(home.path(), port, &secret));
    let output = node.output().expect("the node hand-off ran");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    assert!(
        stdout.contains("READY 200"),
        "case the Node hand-off readiness, stdout {stdout:?} stderr {stderr:?}"
    );
}

#[test]
fn a_blank_bootstrap_line_is_a_failure() {
    let home = tempfile::tempdir().expect("the t3 home");
    let (mut writer, child) = std::os::unix::net::UnixStream::pair().expect("a socketpair");
    writeln!(writer, "   ").expect("the blank line");
    drop(writer);
    let mut child = spawn_with_fd(
        OwnedFd::from(child),
        &[
            "--bootstrap-fd",
            "3",
            "--t3-home",
            &home.path().display().to_string(),
        ],
    );
    assert_eq!(child.wait_for_exit(), 1, "case the blank line exit code");
}

#[test]
fn a_missing_descriptor_3_starts_the_server_without_an_envelope() {
    let home = tempfile::tempdir().expect("the t3 home");
    let port = free_port();
    let mut child = Command::new(BIN);
    child
        .args([
            "--bootstrap-fd",
            "3",
            "--t3-home",
            &home.path().display().to_string(),
            "--port",
            &port.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = ChildGuard(Some(child.spawn().expect("spawn t3-server")));
    wait_for_status(port, "/.well-known/t3/environment", 200);
    let running = Running {
        child,
        port,
        home: home.path().to_path_buf(),
        secret: String::new(),
    };
    let (status, body) = running.get("/.well-known/t3/environment");
    assert_eq!(status, 200, "case the descriptor status, body {body}");
    let descriptor: ExecutionEnvironmentDescriptor =
        serde_json::from_str(&body).expect("the descriptor decodes");
    assert_eq!(
        descriptor.environment_id.as_str(),
        running.persisted_environment_id(),
        "case the served environment id"
    );
}

#[test]
fn a_silent_descriptor_times_out_and_the_server_starts_without_an_envelope() {
    let home = tempfile::tempdir().expect("the t3 home");
    let port = free_port();
    let (_silent, child) = std::os::unix::net::UnixStream::pair().expect("a socketpair");
    let child = spawn_with_fd(
        OwnedFd::from(child),
        &[
            "--bootstrap-fd",
            "3",
            "--t3-home",
            &home.path().display().to_string(),
            "--port",
            &port.to_string(),
        ],
    );
    wait_for_status(port, "/.well-known/t3/environment", 200);
    let running = Running {
        child,
        port,
        home: home.path().to_path_buf(),
        secret: String::new(),
    };
    assert_eq!(
        running.get("/.well-known/t3/environment").0,
        200,
        "case the descriptor answers after the timeout"
    );
    // The readiness route has no secret, so the launch really carried no envelope.
    assert_eq!(
        status_of(port, &challenge_path("ready")),
        Some(404),
        "case no readiness secret"
    );
}
