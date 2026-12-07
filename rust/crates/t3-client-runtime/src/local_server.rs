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

use crate::auth::{ServerEndpoint, http_request};
use crate::error::ClientError;

/// How long one readiness probe may take.
const READY_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a stopping server gets to exit after SIGTERM before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(5);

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

/// The `t3-server` next to the running executable (or one directory up, for test binaries in
/// `target/<profile>/deps`), unless `T3_SERVER_BIN` names one.
#[must_use]
pub fn locate_server_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("T3_SERVER_BIN") {
        return Some(PathBuf::from(path));
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [dir.join("t3-server"), dir.parent()?.join("t3-server")]
        .into_iter()
        .find(|candidate| candidate.is_file())
}

impl LocalServer {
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
        terminate(&child);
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
        terminate(&child);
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

fn terminate(child: &Child) {
    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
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
