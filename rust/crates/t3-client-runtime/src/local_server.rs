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
            if let Ok(answer) =
                http_request(&self.endpoint, hyper::Method::GET, &path, None, Vec::new()).await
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
    /// seconds before killing it.
    pub fn stop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let _ = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// True when `path` is inside the user's live T3 state (`~/.t3`), which a spawned server must
/// never open.
#[must_use]
pub fn is_live_t3_home(path: &Path) -> bool {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".t3"))
        .is_some_and(|live| path.starts_with(live))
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
}
