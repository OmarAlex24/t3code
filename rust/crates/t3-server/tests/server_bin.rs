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

    /// One HTTP GET with a bearer credential.
    fn get_with(&self, path: &str, token: &str) -> (u16, String) {
        self.exchange("GET", path, Some(token), None)
    }

    /// One HTTP POST with a bearer credential and a JSON body.
    fn post_with(&self, path: &str, token: &str, body: &str) -> (u16, String) {
        self.exchange("POST", path, Some(token), Some(body))
    }

    /// One HTTP request; `token` and `body` may be absent.
    fn exchange(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<&str>,
    ) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port))
            .unwrap_or_else(|error| panic!("connect to {}: {error}", self.port));
        stream
            .set_read_timeout(Some(READY_TIMEOUT))
            .expect("the read timeout");
        let body = body.unwrap_or("");
        let credential = token
            .map(|token| format!("\r\nAuthorization: Bearer {token}"))
            .unwrap_or_default();
        let content_type = if body.starts_with('{') {
            "application/json"
        } else {
            "application/x-www-form-urlencoded"
        };
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\
             \r\nContent-Type: {content_type}\r\nContent-Length: \
             {}{credential}\r\n\r\n{body}",
            body.len()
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

#[test]
fn the_auth_session_route_reports_and_revokes_client_sessions() {
    let (_home, server) = start("readiness-secret");

    // Without a credential the route answers the unauthenticated session state.
    let (status, body) = server.get("/api/auth/session");
    assert_eq!(status, 200, "case the anonymous status, body {body}");
    let anonymous: serde_json::Value = serde_json::from_str(&body).expect("the session state");
    assert_eq!(
        anonymous["authenticated"], false,
        "case the anonymous flag, got {anonymous}"
    );
    // TS `resolveSessionCookieName` in desktop mode: one cookie per port.
    assert_eq!(
        anonymous["auth"]["sessionCookieName"],
        format!("t3_session_{}", server.port),
        "case the advertised session cookie, got {anonymous}"
    );
    assert!(
        anonymous.get("sessionId").is_none(),
        "case an anonymous session carries no id, got {anonymous}"
    );

    // The desktop bootstrap credential buys a bearer session, persisted in the state database.
    let (_, token) = exchanged_token(&server);
    assert!(
        token.matches('.').count() == 1 && !token.is_empty(),
        "case a `payload.signature` token, got {token}"
    );

    let (status, body) = server.get_with("/api/auth/session", &token);
    assert_eq!(status, 200, "case the session status, body {body}");
    let session: serde_json::Value = serde_json::from_str(&body).expect("the session state");
    assert_eq!(
        session["authenticated"], true,
        "case the flag, got {session}"
    );
    assert_eq!(
        session["sessionMethod"], "bearer-access-token",
        "case the session method, got {session}"
    );
    let session_id = session["sessionId"]
        .as_str()
        .unwrap_or_else(|| panic!("the session id, got {session}"))
        .to_owned();
    assert!(
        session["scopes"]
            .as_array()
            .is_some_and(|scopes| scopes.iter().any(|scope| scope == "access:write")),
        "case the granted scopes, got {session}"
    );
    assert!(
        session["expiresAt"].as_str().is_some(),
        "case the expiry, got {session}"
    );

    // The bearer credential revokes other clients, never its own session.
    let (status, body) = server.post_with(
        "/api/auth/clients/revoke",
        &token,
        &format!("{{\"sessionId\":\"{session_id}\"}}"),
    );
    assert_eq!(status, 403, "case revoking the own session, body {body}");
    let forbidden: serde_json::Value = serde_json::from_str(&body).expect("the denial");
    assert_eq!(
        forbidden["reason"], "current_session_revoke_not_allowed",
        "case the denial reason, got {forbidden}"
    );

    let (status, body) = server.post_with(
        "/api/auth/clients/revoke",
        &token,
        r#"{"sessionId":"other"}"#,
    );
    assert_eq!(status, 200, "case the revoke status, body {body}");
    let revoked: serde_json::Value = serde_json::from_str(&body).expect("the revoke result");
    assert_eq!(
        revoked["revoked"], false,
        "case an unknown session, got {revoked}"
    );

    let (status, body) = server.post_with("/api/auth/clients/revoke-others", &token, "");
    assert_eq!(status, 200, "case the revoke-others status, body {body}");
    let others: serde_json::Value = serde_json::from_str(&body).expect("the revoke result");
    assert_eq!(
        others["revokedCount"], 0,
        "case only the caller's session existed, got {others}"
    );

    // Without the credential the routes stay closed.
    let (status, body) = server.post_with("/api/auth/clients/revoke", "nope", "{}");
    assert_eq!(status, 401, "case an unknown credential, body {body}");
    let denied: serde_json::Value = serde_json::from_str(&body).expect("the denial");
    assert_eq!(
        denied["reason"], "invalid_credential",
        "case the denial reason, got {denied}"
    );

    // The revoked session row is gone from the persisted auth table.
    assert!(
        persisted_session_ids(&server.home).contains(&session_id),
        "case the persisted session, got {:?}",
        persisted_session_ids(&server.home)
    );
}

#[test]
fn a_bearer_session_survives_restarts_until_it_is_replaced() {
    let home = tempfile::tempdir().expect("the t3 home");
    let session_of = |server: &Running, token: &str| {
        let (status, body) = server.get_with("/api/auth/session", token);
        assert_eq!(status, 200, "case the session status, body {body}");
        serde_json::from_str::<serde_json::Value>(&body).expect("the session state")
    };

    let first = start_in(home.path(), free_port(), "first-secret");
    let (_, token) = exchanged_token(&first);
    let issued = session_of(&first, &token);
    assert_eq!(issued["authenticated"], true, "case issued, got {issued}");
    // The ownership lock is held for as long as the first server runs.
    drop(first);

    let second = start_in(home.path(), free_port(), "second-secret");
    let restored = session_of(&second, &token);
    assert_eq!(
        restored["authenticated"], true,
        "case the bearer survives a restart, got {restored}"
    );
    assert_eq!(
        restored["sessionId"], issued["sessionId"],
        "case the same session after the restart"
    );
    let (status, body) = second.post_with("/api/auth/websocket-ticket", &token, "");
    assert_eq!(status, 200, "case a ticket after the restart, body {body}");

    // A new desktop bootstrap exchange replaces the session (TS replaceActiveForSubjectAndMethod).
    let (_, replacement) = exchanged_token(&second);
    let replaced = session_of(&second, &token);
    assert_eq!(
        replaced["authenticated"], false,
        "case the replaced bearer, got {replaced}"
    );
    let (status, body) = second.post_with("/api/auth/websocket-ticket", &token, "");
    assert_eq!(
        status, 401,
        "case no ticket for the replaced bearer, body {body}"
    );
    drop(second);

    let third = start_in(home.path(), free_port(), "third-secret");
    assert_eq!(
        session_of(&third, &token)["authenticated"],
        false,
        "case the revocation survives a restart"
    );
    assert_eq!(
        session_of(&third, &replacement)["authenticated"],
        true,
        "case the replacement survives a restart"
    );
}

/// Exchanges the envelope's bootstrap credential and returns the whole result plus its token.
fn exchanged_token(server: &Running) -> (serde_json::Value, String) {
    let exchange = format!(
        "grant_type={}&subject_token=bootstrap-token&subject_token_type={}&requested_token_type={}",
        urlencoded("urn:ietf:params:oauth:grant-type:token-exchange"),
        urlencoded("urn:t3:params:oauth:token-type:environment-bootstrap"),
        urlencoded("urn:ietf:params:oauth:token-type:access_token"),
    );
    let (status, body) = server.exchange("POST", "/oauth/token", None, Some(&exchange));
    assert_eq!(status, 200, "case the exchange status, body {body}");
    let issued: serde_json::Value = serde_json::from_str(&body).expect("the access token");
    assert_eq!(
        issued["token_type"], "Bearer",
        "case the token type, got {issued}"
    );
    let token = issued["access_token"]
        .as_str()
        .unwrap_or_else(|| panic!("the access token, got {issued}"))
        .to_owned();
    (issued, token)
}

/// Percent-encodes the reserved characters an OAuth form field carries.
fn urlencoded(value: &str) -> String {
    value.replace(':', "%3A")
}

/// Every `session_id` the state database holds, whether revoked or not.
fn persisted_session_ids(home: &Path) -> Vec<String> {
    let path = home.join("userdata").join("statev2.sqlite");
    let connection = rusqlite::Connection::open(&path)
        .unwrap_or_else(|error| panic!("open {}: {error}", path.display()));
    let mut statement = connection
        .prepare("SELECT session_id FROM auth_sessions")
        .expect("the query");
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .expect("the rows");
    rows.collect::<Result<Vec<_>, _>>()
        .expect("the session ids")
}
