//! Zero-configuration start: join the server already running for the app's state directory, or
//! start one as a child process the app stops (and reaps) when it closes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use t3_client_runtime::ClientError;
use t3_client_runtime::auth::ServerEndpoint;
use t3_client_runtime::local_server::{
    LocalServer, LocalServerOptions, discover_running_server, is_live_t3_home, locate_cli_binary,
    locate_server_binary, mint_pairing_token,
};
use t3_client_runtime::store::{ServerLink, ServerLinkKind};

/// How long a started server may take to prove it is ready.
const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a window that lost the start race waits for the winner's server to listen.
const JOIN_RACE_WAIT: Duration = Duration::from_secs(3);

/// Where the app's server keeps its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// A state directory: join the server already running for it, else start one.
    Home(PathBuf),
    /// A fresh scratch directory, deleted once its server stops.
    Isolated,
}

/// How the app finds or starts its server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoStart {
    /// Where its state lives.
    pub plan: Plan,
    /// The `t3-server` to start; found beside the app when `None`.
    pub server_bin: Option<PathBuf>,
    /// The `t3` CLI that mints a credential for a running server; found beside the app when
    /// `None`.
    pub cli_bin: Option<PathBuf>,
}

impl AutoStart {
    /// The app's default: its own state directory, binaries found beside it.
    #[must_use]
    pub fn home(t3_home: PathBuf) -> Self {
        Self {
            plan: Plan::Home(t3_home),
            server_bin: None,
            cli_bin: None,
        }
    }
}

/// A server this app started. Dropping it stops the process (SIGTERM, then SIGKILL after five
/// seconds), reaps it, and only then deletes a scratch state directory.
pub struct ManagedServer {
    // Declared first, so it is dropped (stopped) before the directory it writes to goes away.
    server: LocalServer,
    home: PathBuf,
    scratch: Option<tempfile::TempDir>,
}

impl ManagedServer {
    /// Its state directory.
    #[must_use]
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// Whether its state directory is a scratch one.
    #[must_use]
    pub fn is_scratch(&self) -> bool {
        self.scratch.is_some()
    }

    /// The process id, while it runs.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.server.pid()
    }

    /// Where it listens.
    #[must_use]
    pub fn endpoint(&self) -> &ServerEndpoint {
        self.server.endpoint()
    }

    /// The credential the app exchanges for a bearer.
    #[must_use]
    pub fn bootstrap_token(&self) -> &str {
        self.server.bootstrap_token()
    }

    /// Whether it is the server `plan` starts.
    #[must_use]
    pub fn serves(&self, plan: &Plan) -> bool {
        match plan {
            Plan::Home(home) => self.home() == home.as_path(),
            Plan::Isolated => self.is_scratch(),
        }
    }

    /// Whether the process has exited on its own.
    pub fn has_exited(&mut self) -> bool {
        self.server.has_exited()
    }

    /// Stops the server without blocking a runtime thread, then drops the scratch directory.
    pub async fn shutdown(mut self) {
        self.server.shutdown().await;
    }
}

/// A server the app can connect to.
pub struct Started {
    /// Where it listens.
    pub endpoint: ServerEndpoint,
    /// The credential to exchange for a bearer (a desktop bootstrap token, or a one-time pairing
    /// token for a server another process runs).
    pub bootstrap_token: String,
    /// How it was reached.
    pub link: ServerLink,
    /// The server, when this app started it.
    pub managed: Option<ManagedServer>,
}

fn link(endpoint: &ServerEndpoint, kind: ServerLinkKind) -> ServerLink {
    ServerLink {
        origin: endpoint.origin().trim_end_matches('/').to_owned(),
        kind,
    }
}

/// Joins the server running for the plan's state directory, or starts one.
pub async fn start(options: &AutoStart) -> Result<Started, ClientError> {
    let home = match &options.plan {
        Plan::Home(home) => home.clone(),
        Plan::Isolated => {
            let scratch = tempfile::Builder::new()
                .prefix("t3-rune-")
                .tempdir()
                .map_err(|error| ClientError::Process(format!("a scratch directory: {error}")))?;
            return spawn(options, scratch.path().to_path_buf(), Some(scratch)).await;
        }
    };
    if is_live_t3_home(&home) {
        return Err(ClientError::Process(format!(
            "{} belongs to the TypeScript T3 Code app; pass --state-dir <dir> or --isolated",
            home.display()
        )));
    }
    if let Some(joined) = join(options, &home).await? {
        return Ok(joined);
    }
    match spawn(options, home.clone(), None).await {
        Ok(started) => Ok(started),
        // Another window started the server for this directory in between: join it once it
        // listens.
        Err(error @ ClientError::StateDirOwned(_)) => {
            let deadline = tokio::time::Instant::now() + JOIN_RACE_WAIT;
            loop {
                if let Some(joined) = join(options, &home).await? {
                    return Ok(joined);
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(error);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        Err(error) => join(options, &home).await?.ok_or(error),
    }
}

/// The server already running for `home`, with a fresh pairing credential minted for it.
async fn join(options: &AutoStart, home: &Path) -> Result<Option<Started>, ClientError> {
    let Some(running) = discover_running_server(home).await else {
        return Ok(None);
    };
    let Some(cli) = options.cli_bin.clone().or_else(locate_cli_binary) else {
        return Err(ClientError::Process(format!(
            "a T3 server is already running for {} at {}; put the `t3` CLI beside the app (or set \
T3_CLI_BIN) to join it, or pass --isolated",
            home.display(),
            running.endpoint.origin()
        )));
    };
    let minted_home = home.to_path_buf();
    let token = tokio::task::spawn_blocking(move || mint_pairing_token(&cli, &minted_home))
        .await
        .map_err(|error| ClientError::Process(error.to_string()))??;
    tracing::info!(
        origin = running.endpoint.origin(),
        "joined the running T3 server"
    );
    Ok(Some(Started {
        link: link(
            &running.endpoint,
            ServerLinkKind::Joined {
                t3_home: home.display().to_string(),
            },
        ),
        endpoint: running.endpoint,
        bootstrap_token: token,
        managed: None,
    }))
}

async fn spawn(
    options: &AutoStart,
    home: PathBuf,
    scratch: Option<tempfile::TempDir>,
) -> Result<Started, ClientError> {
    let binary = options
        .server_bin
        .clone()
        .or_else(locate_server_binary)
        .ok_or_else(|| {
            ClientError::Process(
                "no t3-server beside the app; set T3_SERVER_BIN or pass --server-bin".into(),
            )
        })?;
    // The state holds pairing tokens and sessions: owner-only, the home and its userdata both.
    for dir in [home.clone(), home.join("userdata")] {
        t3_shared::pure::private_fs::create_private_dir_all(&dir)
            .map_err(|error| ClientError::Process(format!("create {}: {error}", dir.display())))?;
    }
    let server = LocalServer::start(
        &LocalServerOptions {
            binary,
            t3_home: home.clone(),
            port: None,
        },
        READY_TIMEOUT,
    )
    .await?;
    tracing::info!(
        origin = server.endpoint().origin(),
        pid = server.pid(),
        "started the app's T3 server"
    );
    let managed = ManagedServer {
        server,
        home: home.clone(),
        scratch,
    };
    Ok(Started {
        endpoint: managed.endpoint().clone(),
        bootstrap_token: managed.bootstrap_token().to_owned(),
        link: link(
            managed.endpoint(),
            ServerLinkKind::Started {
                t3_home: home.display().to_string(),
            },
        ),
        managed: Some(managed),
    })
}

/// A server this app already started for `plan`, reconnected to instead of starting another.
#[must_use]
pub fn reuse(managed: &ManagedServer, plan: &Plan) -> Option<Started> {
    managed.serves(plan).then(|| Started {
        endpoint: managed.endpoint().clone(),
        bootstrap_token: managed.bootstrap_token().to_owned(),
        link: link(
            managed.endpoint(),
            ServerLinkKind::Started {
                t3_home: managed.home().display().to_string(),
            },
        ),
        managed: None,
    })
}
