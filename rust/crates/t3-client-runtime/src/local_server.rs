//! Starts a local `t3-server` the way the desktop app does: a desktop bootstrap envelope on stdin
//! with a fresh bootstrap token, then readiness proven by the server's own HMAC proof.

use std::io::Write as _;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use t3_shared::crypto::desktop_readiness_proof::{
    DESKTOP_READINESS_CHALLENGE_PARAM, DESKTOP_READINESS_PROOF_PATH,
    is_valid_desktop_readiness_proof,
};

use serde_json::Value;
use t3_contracts::desktop_bootstrap::SERVER_EXIT_CODE_STATE_DIR_OWNED;
use t3_contracts::environment::ORCHESTRATION_PROTOCOL_VERSION;

use crate::auth::{ServerEndpoint, http_get_capped, http_request};
use crate::error::ClientError;

/// How long one readiness probe may take.
const READY_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a stopping server gets to exit after SIGTERM before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(5);

/// How many ports [`LocalServer::start`] tries.
const START_ATTEMPTS: u32 = 3;

/// How a local server is started.
#[derive(Debug, Clone)]
pub struct LocalServerOptions {
    /// The `t3-server` executable.
    pub binary: PathBuf,
    /// The state directory (`t3Home`); never the user's live `~/.t3`.
    pub t3_home: PathBuf,
    /// The port, or a free one when `None`.
    pub port: Option<u16>,
}

/// A running local server; dropping it stops the process.
pub struct LocalServer {
    child: Option<Child>,
    t3_home: PathBuf,
    endpoint: ServerEndpoint,
    bootstrap_token: String,
    readiness_secret: String,
}

fn random_hex(bytes: usize) -> Result<String, ClientError> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).map_err(|error| ClientError::Process(error.to_string()))?;
    Ok(hex::encode(buffer))
}

fn free_port() -> Result<u16, ClientError> {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|address| address.port())
        .map_err(|error| ClientError::Process(format!("no free port: {error}")))
}

/// The `t3-server` binary: `T3_SERVER_BIN`, else next to the running executable (an app bundle's
/// `Contents/MacOS`, or `target/<profile>` and its `deps`), else the other Cargo profile, else
/// `PATH`.
#[must_use]
pub fn locate_server_binary() -> Option<PathBuf> {
    locate_binary("T3_SERVER_BIN", &["t3-server"], &["t3-server"])
}

/// The Rust `t3` CLI: `T3_CLI_BIN`, else `t3` or `t3-cli` beside the running executable, else
/// `t3-cli` on `PATH`. A bare `t3` on `PATH` may be another T3 Code install, so it is not taken.
#[must_use]
pub fn locate_cli_binary() -> Option<PathBuf> {
    locate_binary("T3_CLI_BIN", &["t3", "t3-cli"], &["t3-cli"])
}

/// A binary of this install: the `env` override, else one of `beside` next to the running
/// executable (or in `target/<profile>`, its `deps` parent, or the other Cargo profile), else one
/// of `on_path` on `PATH`; never the running executable itself.
#[must_use]
pub fn locate_binary(env: &str, beside: &[&str], on_path: &[&str]) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(env).filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let exe = std::env::current_exe().ok();
    let dir = exe.as_deref().and_then(Path::parent);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = dir {
        dirs.push(dir.to_path_buf());
        if let Some(profile) = dir.parent() {
            dirs.push(profile.to_path_buf());
            if let Some(target) = profile.parent() {
                dirs.extend(["release", "debug"].map(|name| target.join(name)));
            }
        }
    }
    let beside = dirs
        .iter()
        .flat_map(|dir| beside.iter().map(move |name| dir.join(name)));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let on_path: Vec<PathBuf> = std::env::split_paths(&path)
        .flat_map(|dir| on_path.iter().map(move |name| dir.join(name)))
        .collect();
    beside
        .chain(on_path)
        .find(|candidate| candidate.is_file() && Some(candidate.as_path()) != exe.as_deref())
}

/// Where the desktop app keeps its state when nothing names a directory: `T3CODE_HOME`, unless
/// that is the live `~/.t3` of a TypeScript T3 Code install, else `~/.t3-rune`. The Rust server
/// never opens the TypeScript app's state on its own.
#[must_use]
pub fn default_t3_home() -> Option<PathBuf> {
    std::env::var_os("T3CODE_HOME")
        .filter(|home| !home.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
        .filter(|home| !is_live_t3_home(home))
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join(".t3-rune"))
        })
}

/// How long probing an advertised server may take.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);

/// The most an environment descriptor may weigh.
const PROBE_BODY_LIMIT: usize = 64 * 1024;

/// The route a T3 server answers its environment descriptor on.
const ENVIRONMENT_PROBE_PATH: &str = "/.well-known/t3/environment";

/// A server another process runs on a T3 home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningServer {
    /// Where it listens.
    pub endpoint: ServerEndpoint,
    /// The environment it answered as (the home's `environment-id`).
    pub environment_id: String,
    /// Its environment label.
    pub label: String,
    /// Its version, from its descriptor, else its runtime record.
    pub server_version: Option<String>,
}

/// The server a TypeScript T3 Code (Nightly or Stable) runs on the user's live `~/.t3`.
pub type LiveT3Server = RunningServer;

/// The user's live T3 state, `$HOME/.t3`.
#[must_use]
pub fn live_t3_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".t3"))
}

/// The server running on the live `~/.t3` right now, found read-only through
/// [`discover_running_server`]; this app shares it by pairing, never by opening its state.
pub async fn discover_live_t3_server() -> Option<LiveT3Server> {
    discover_running_server(&live_t3_home()?).await
}

/// `<t3Home>/userdata`, where a server keeps its state.
fn state_dir(t3_home: &Path) -> PathBuf {
    t3_home.join("userdata")
}

/// The server `t3_home`'s runtime record advertises, when that origin answers right now as the
/// environment this home owns. The record's pid is never trusted: a stale record, a port another
/// process took, or a server of another home or protocol all fail the probe. It only reads
/// `userdata/server-runtime.json` and `userdata/environment-id`: safe on the live `~/.t3`.
pub async fn discover_running_server(t3_home: &Path) -> Option<RunningServer> {
    let state = state_dir(t3_home);
    let record: Value =
        serde_json::from_str(&std::fs::read_to_string(state.join("server-runtime.json")).ok()?)
            .ok()?;
    let environment_id = std::fs::read_to_string(state.join("environment-id")).ok()?;
    let environment_id = environment_id.trim();
    if record.get("version").and_then(Value::as_i64) != Some(1) || environment_id.is_empty() {
        return None;
    }
    let endpoint = ServerEndpoint::parse(record.get("origin").and_then(Value::as_str)?).ok()?;
    // Auto-connecting mints a credential: it is only ever sent to this machine.
    if !is_loopback(&endpoint) {
        return None;
    }
    let environment = probe_environment(&endpoint, PROBE_TIMEOUT).await.ok()?;
    (environment.environment_id == environment_id).then(|| RunningServer {
        endpoint,
        environment_id: environment.environment_id,
        label: environment.label,
        server_version: environment.server_version.or_else(|| {
            record
                .get("serverVersion")
                .and_then(Value::as_str)
                .filter(|version| !version.trim().is_empty())
                .map(str::to_owned)
        }),
    })
}

/// Whether `endpoint` is on this machine (`127.0.0.1`, `localhost` or `[::1]`).
#[must_use]
pub fn is_loopback(endpoint: &ServerEndpoint) -> bool {
    url::Url::parse(endpoint.origin())
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .is_some_and(|host| matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]"))
}

/// What a T3 server says about itself on `/.well-known/t3/environment`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentDescriptor {
    /// Its environment id.
    pub environment_id: String,
    /// Its label.
    pub label: String,
    /// Its `serverVersion`, when it says.
    pub server_version: Option<String>,
}

/// Asks `endpoint` for its environment descriptor; fails unless it answers as a T3 server
/// speaking this client's orchestration protocol. Nothing is sent but a `GET`, so it is safe
/// before a credential goes anywhere.
pub async fn probe_environment(
    endpoint: &ServerEndpoint,
    timeout: Duration,
) -> Result<EnvironmentDescriptor, ClientError> {
    let not_t3 = |why: &str| {
        ClientError::Http(format!(
            "{} is not a T3 Code server this app can use: {why}",
            endpoint.authority()
        ))
    };
    let answer =
        http_get_capped(endpoint, ENVIRONMENT_PROBE_PATH, timeout, PROBE_BODY_LIMIT).await?;
    if answer.status != 200 {
        return Err(not_t3(&format!("it answered {}", answer.status)));
    }
    let descriptor: Value =
        serde_json::from_str(&answer.body).map_err(|_| not_t3("no environment descriptor"))?;
    let protocol = descriptor
        .get("orchestrationProtocolVersion")
        .and_then(Value::as_i64)
        .unwrap_or(1);
    if protocol != ORCHESTRATION_PROTOCOL_VERSION {
        return Err(not_t3(&format!("it speaks protocol {protocol}")));
    }
    let environment_id = descriptor
        .get("environmentId")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| not_t3("no environment id"))?
        .to_owned();
    let label = descriptor
        .get("label")
        .and_then(Value::as_str)
        .filter(|label| !label.trim().is_empty())
        .unwrap_or("T3 Code")
        .to_owned();
    let server_version = descriptor
        .get("serverVersion")
        .and_then(Value::as_str)
        .filter(|version| !version.trim().is_empty())
        .map(str::to_owned);
    Ok(EnvironmentDescriptor {
        environment_id,
        label,
        server_version,
    })
}

/// Mints a one-time pairing credential for the server running on `t3_home` with `t3 pair` (the
/// CLI owns that home's auth store) and returns it, ready to exchange for a bearer.
pub fn mint_pairing_token(cli: &Path, t3_home: &Path) -> Result<String, ClientError> {
    let output = Command::new(cli)
        .arg("pair")
        .arg("--t3-home")
        .arg(t3_home)
        .args(["--label", "T3 Code desktop", "--ttl", "5m"])
        .stdin(Stdio::null())
        .output()
        .map_err(|error| ClientError::Process(format!("run {}: {error}", cli.display())))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr.lines().next().unwrap_or("no output").trim();
        return Err(ClientError::Process(format!(
            "t3 pair exited {}: {reason}",
            output.status
        )));
    }
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("Token: "))
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| ClientError::Process("t3 pair printed no token".into()))
}

impl LocalServer {
    /// Spawns the server on a free port and waits until it proves it is ready; a server that
    /// exits early (another process took the port in between) is started again on another one.
    pub async fn start(
        options: &LocalServerOptions,
        timeout: Duration,
    ) -> Result<Self, ClientError> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut server = Self::spawn(options)?;
            match server.wait_ready(timeout).await {
                Ok(()) => return Ok(server),
                Err(ClientError::Process(reason))
                    if options.port.is_none() && attempt < START_ATTEMPTS =>
                {
                    tracing::warn!(%reason, "the local server exited while starting; retrying");
                    server.shutdown().await;
                }
                Err(error) => {
                    server.shutdown().await;
                    return Err(error);
                }
            }
        }
    }

    /// Spawns the server; call [`LocalServer::wait_ready`] before connecting.
    pub fn spawn(options: &LocalServerOptions) -> Result<Self, ClientError> {
        if is_live_t3_home(&options.t3_home) {
            return Err(ClientError::Process(format!(
                "{} is the live T3 state; use a scratch t3Home",
                options.t3_home.display()
            )));
        }
        let port = match options.port {
            Some(port) => port,
            None => free_port()?,
        };
        let bootstrap_token = random_hex(32)?;
        let readiness_secret = random_hex(32)?;
        let envelope = serde_json::json!({
            "mode": "desktop",
            "noBrowser": true,
            "port": port,
            "host": "127.0.0.1",
            "t3Home": options.t3_home.display().to_string(),
            "desktopBootstrapToken": bootstrap_token,
            "desktopBootstrapSecret": random_hex(32)?,
            "desktopReadinessSecret": readiness_secret,
            "tailscaleServeEnabled": false,
            "tailscaleServePort": 443,
        });
        let mut child = Command::new(&options.binary)
            .args(["--bootstrap-delivery", "stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                ClientError::Process(format!("spawn {}: {error}", options.binary.display()))
            })?;
        let mut server = Self {
            child: None,
            t3_home: options.t3_home.clone(),
            endpoint: ServerEndpoint::parse(&format!("http://127.0.0.1:{port}"))?,
            bootstrap_token,
            readiness_secret,
        };
        let written = child.stdin.take().map(|mut stdin| {
            stdin
                .write_all(format!("{envelope}\n").as_bytes())
                .and_then(|()| stdin.flush())
        });
        server.child = Some(child);
        match written {
            Some(Ok(())) => Ok(server),
            Some(Err(error)) => Err(ClientError::Process(format!("write envelope: {error}"))),
            None => Err(ClientError::Process("the server has no stdin".into())),
        }
    }

    /// Waits until the server answers its readiness proof, or fails after `timeout`.
    pub async fn wait_ready(&mut self, timeout: Duration) -> Result<(), ClientError> {
        let challenge = random_hex(8)?;
        let path = format!(
            "{DESKTOP_READINESS_PROOF_PATH}?{DESKTOP_READINESS_CHALLENGE_PARAM}={challenge}"
        );
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(child) = self.child.as_mut()
                && let Ok(Some(status)) = child.try_wait()
            {
                // Another server took the state directory first; another port would not help.
                if status.code().map(i64::from) == Some(SERVER_EXIT_CODE_STATE_DIR_OWNED) {
                    return Err(ClientError::StateDirOwned(
                        self.t3_home.display().to_string(),
                    ));
                }
                return Err(ClientError::Process(format!("the server exited: {status}")));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(ClientError::Timeout("the local server".into()));
            }
            let attempt = remaining.min(READY_ATTEMPT_TIMEOUT);
            if let Ok(answer) = http_request(
                &self.endpoint,
                hyper::Method::GET,
                &path,
                None,
                Vec::new(),
                attempt,
            )
            .await
                && answer.status == 200
                && is_valid_desktop_readiness_proof(
                    &self.readiness_secret,
                    &challenge,
                    answer.body.trim(),
                )
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(ClientError::Timeout("the local server".into()));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Where the server listens.
    #[must_use]
    pub fn endpoint(&self) -> &ServerEndpoint {
        &self.endpoint
    }

    /// The bootstrap credential to exchange for a bearer.
    #[must_use]
    pub fn bootstrap_token(&self) -> &str {
        &self.bootstrap_token
    }

    /// Whether the process has exited (a stopped server counts).
    pub fn has_exited(&mut self) -> bool {
        self.child
            .as_mut()
            .is_none_or(|child| matches!(child.try_wait(), Ok(Some(_))))
    }

    /// The server's process id.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// Asks the server to stop (SIGTERM, so it closes its terminals) and waits up to five
    /// seconds before killing it. Blocks the thread; async callers use [`LocalServer::shutdown`].
    pub fn stop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if !terminate(&mut child) {
            return;
        }
        let deadline = Instant::now() + STOP_GRACE;
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        kill(&mut child);
    }

    /// [`LocalServer::stop`] without blocking a runtime thread.
    pub async fn shutdown(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        if !terminate(&mut child) {
            return;
        }
        let deadline = Instant::now() + STOP_GRACE;
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        kill(&mut child);
    }
}

/// Asks `child` to stop; false when it had already exited (and is now reaped), so nothing was
/// signalled. Until this process reaps it, the child's pid cannot be reused by another process.
fn terminate(child: &mut Child) -> bool {
    if matches!(child.try_wait(), Ok(Some(_))) {
        return false;
    }
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, kill};
        if let Ok(pid) = i32::try_from(child.id()) {
            let _ = kill(nix::unistd::Pid::from_raw(pid), Signal::SIGTERM);
            return true;
        }
    }
    let _ = child.kill();
    true
}

fn kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// True when `path` is inside the user's live T3 state (`~/.t3`), which a spawned server must
/// never open, however it is spelled: relative, through `..`, or through a symlink.
#[must_use]
pub fn is_live_t3_home(path: &Path) -> bool {
    let Some(home) = std::env::var_os("HOME") else {
        return false;
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    is_inside(path, &PathBuf::from(home).join(".t3"), &cwd)
}

/// Whether `path` (relative to `cwd`) lies in `root`, lexically or once symlinks resolve.
fn is_inside(path: &Path, root: &Path, cwd: &Path) -> bool {
    let path = lexical_absolute(path, cwd);
    let root = lexical_absolute(root, cwd);
    let resolved_root = resolve_existing(&root);
    let resolved_path = resolve_existing(&path);
    [&path, &resolved_path]
        .iter()
        .any(|candidate| candidate.starts_with(&root) || candidate.starts_with(&resolved_root))
}

/// `path` made absolute against `cwd`, with `.` and `..` collapsed by name.
fn lexical_absolute(path: &Path, cwd: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in cwd.join(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Canonicalizes the nearest existing ancestor of `path` and re-appends the part that does not
/// exist yet, so a symlink anywhere above a future directory still resolves.
fn resolve_existing(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        if let Ok(resolved) = existing.canonicalize() {
            return missing
                .iter()
                .rev()
                .fold(resolved, |resolved, part| resolved.join(part));
        }
        match existing.file_name() {
            Some(name) => {
                missing.push(name.to_owned());
                existing.pop();
            }
            None => return path.to_path_buf(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_hex_has_the_asked_length() {
        let hex = random_hex(16).unwrap();
        assert_eq!(hex.len(), 32);
        assert!(hex.chars().all(|char| char.is_ascii_hexdigit()));
    }

    /// A reaped child's pid may already belong to another process: it is never signalled.
    #[cfg(unix)]
    #[test]
    fn an_exited_child_is_not_signalled_and_a_running_one_stops() {
        let mut exited = Command::new("true").spawn().unwrap();
        exited.wait().unwrap();
        assert!(!terminate(&mut exited), "an exited child gets no signal");

        let mut server = LocalServer {
            child: Some(Command::new("sleep").arg("30").spawn().unwrap()),
            t3_home: PathBuf::new(),
            endpoint: ServerEndpoint::parse("http://127.0.0.1:9").unwrap(),
            bootstrap_token: String::new(),
            readiness_secret: String::new(),
        };
        let started = Instant::now();
        server.stop();
        assert!(server.has_exited(), "stopped and reaped");
        assert!(started.elapsed() < STOP_GRACE, "SIGTERM stopped it");
    }

    #[test]
    fn the_live_state_directory_is_recognised() {
        if let Some(home) = std::env::var_os("HOME") {
            assert!(is_live_t3_home(&PathBuf::from(&home).join(".t3/userdata")));
            assert!(!is_live_t3_home(&PathBuf::from(&home).join("scratch/t3")));
        }
    }

    #[cfg(unix)]
    #[test]
    fn every_spelling_of_the_live_state_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let live = home.join(".t3");
        std::fs::create_dir_all(live.join("userdata")).unwrap();
        std::fs::create_dir_all(home.join("scratch")).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let link = elsewhere.path().join("sym_t3_live");
        std::os::unix::fs::symlink(&live, &link).unwrap();
        let cases = [
            ("relative", PathBuf::from(".t3/userdata")),
            ("dot-dot", home.join("scratch/../.t3/userdata")),
            ("symlink", link.clone()),
            ("symlink child", link.join("userdata")),
            ("missing symlink child", link.join("not/yet")),
        ];
        for (name, path) in &cases {
            assert!(
                is_inside(path, &live, &home),
                "case {name}: {}",
                path.display()
            );
        }
        assert!(!is_inside(Path::new("scratch/t3"), &live, &home));
        assert!(!is_inside(&home.join(".t3-scratch"), &live, &home));
    }

    #[cfg(unix)]
    #[test]
    fn a_live_state_that_does_not_exist_yet_is_matched_by_name() {
        let home = tempfile::tempdir().unwrap();
        let live = home.path().join(".t3");
        assert!(is_inside(&live.join("userdata"), &live, home.path()));
        assert!(is_inside(Path::new("./.t3"), &live, home.path()));
        assert!(!is_inside(Path::new("scratch"), &live, home.path()));
    }
}
