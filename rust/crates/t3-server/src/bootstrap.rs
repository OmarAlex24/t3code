//! Startup of the `t3-server` binary: CLI, desktop bootstrap envelope, paths, ownership lock
//! and the persisted environment id (lane F1-09B).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, FdFlag, OFlag};
use nix::unistd;
use t3_contracts::EnvironmentId;
use t3_contracts::base::WireString;
use t3_contracts::desktop_bootstrap::{DesktopBackendBootstrap, SERVER_EXIT_CODE_STATE_DIR_OWNED};
use t3_contracts::js::{js_length, js_trim};

/// The exit code a usage error returns.
pub const EXIT_USAGE: i32 = 2;
/// The exit code any other startup failure returns.
pub const EXIT_FAILURE: i32 = 1;
/// The exit code a clean SIGINT/SIGTERM shutdown returns.
pub const EXIT_OK: i32 = 0;
/// How long a bootstrap fd may stay silent before the server starts without an envelope.
pub const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the ownership lock waits for a probing launcher before it gives up.
pub const OWNERSHIP_LOCK_BUSY_TIMEOUT_MS: &str = "250";
/// How many bytes one bootstrap read asks for.
const ENVELOPE_READ_CHUNK: usize = 4096;
/// How many bytes a bootstrap line may carry before the server treats it as a defect.
pub const ENVELOPE_MAX_BYTES: usize = 1024 * 1024;
/// How long a silent bootstrap fd is polled between two probes.
const ENVELOPE_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Failures of the startup sequence, each carrying the process exit code it implies.
#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    /// The command line is unknown or incomplete, so the server prints the usage and exits 2.
    #[error("{0}")]
    Usage(String),
    /// The bootstrap envelope arrived but is not valid, so the server exits 1.
    #[error("Failed to decode bootstrap envelope: {0}")]
    Envelope(String),
    /// The bootstrap file descriptor could not be read, so the server exits 1.
    #[error("Failed to read bootstrap envelope from file descriptor: {0}")]
    EnvelopeRead(String),
    /// The T3 home is unknown: no `--t3-home` and no envelope `t3Home`.
    #[error("t3-server needs --t3-home or a bootstrap t3Home")]
    MissingT3Home,
    /// Another server already owns the state directory, so the server exits 78.
    #[error(
        "A T3 Code server already owns {state_dir}. Stop that server, or use a separate T3 \
            home and pair with it, then retry. No server was stopped. server-owner.sqlite is the \
            ownership lock; do not delete it while a server is running."
    )]
    AlreadyRunning {
        /// The state directory another server holds.
        state_dir: PathBuf,
    },
    /// The state directory, lock, database or environment id could not be prepared.
    #[error("{message}: {cause}")]
    Startup {
        /// What the server was trying to do.
        message: String,
        /// The underlying failure.
        cause: Box<dyn std::error::Error + Send + Sync>,
    },
}

impl BootstrapError {
    /// The process exit code this failure asks for.
    #[must_use]
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Usage(_) | Self::MissingT3Home => EXIT_USAGE,
            Self::AlreadyRunning { .. } => {
                i32::try_from(SERVER_EXIT_CODE_STATE_DIR_OWNED).unwrap_or(EXIT_FAILURE)
            }
            Self::Envelope(_) | Self::EnvelopeRead(_) | Self::Startup { .. } => EXIT_FAILURE,
        }
    }
}

/// How the server is handed its bootstrap envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Read the given inherited file descriptor.
    Fd(i32),
    /// Read standard input.
    Stdin,
    /// No envelope.
    None,
}

/// An inherited bootstrap file descriptor this process owns: dropping it closes the descriptor.
#[derive(Debug)]
pub struct BootstrapFd(i32);

impl BootstrapFd {
    /// The raw descriptor number.
    #[must_use]
    pub fn raw(&self) -> i32 {
        self.0
    }
}

impl Drop for BootstrapFd {
    fn drop(&mut self) {
        let _ = unistd::close(self.0);
    }
}

/// Claims inherited descriptor `fd` for reading, or `Ok(None)` when nothing was inherited there.
///
/// # Errors
/// [`BootstrapError::EnvelopeRead`] when the descriptor exists but cannot be prepared.
pub fn claim_bootstrap_fd(fd: i32) -> Result<Option<BootstrapFd>, BootstrapError> {
    match nix::fcntl::fcntl(fd, FcntlArg::F_GETFD) {
        Ok(flags) => {
            fcntl_checked(
                fd,
                FcntlArg::F_SETFD(FdFlag::from_bits_retain(flags) | FdFlag::FD_CLOEXEC),
            )?;
            let status = fcntl_checked(fd, FcntlArg::F_GETFL)?;
            fcntl_checked(
                fd,
                FcntlArg::F_SETFL(OFlag::from_bits_retain(status) | OFlag::O_NONBLOCK),
            )?;
            Ok(Some(BootstrapFd(fd)))
        }
        // TS treats an unusable descriptor like the TS `EBADF`/`ENOENT` case: no envelope.
        Err(Errno::EBADF) => Ok(None),
        Err(cause) => Err(BootstrapError::EnvelopeRead(format!(
            "stat the bootstrap file descriptor {fd}: {cause}"
        ))),
    }
}

fn fcntl_checked(fd: i32, arg: FcntlArg<'_>) -> Result<i32, BootstrapError> {
    nix::fcntl::fcntl(fd, arg).map_err(|cause| {
        BootstrapError::EnvelopeRead(format!(
            "prepare the bootstrap file descriptor {fd}: {cause}"
        ))
    })
}

/// The command line the server understands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    /// The address to bind.
    pub host: String,
    /// The port to bind.
    pub port: u16,
    /// The T3 home the CLI named, when it named one.
    pub t3_home: Option<PathBuf>,
    /// Where the envelope comes from.
    pub delivery: Delivery,
    /// A built `apps/web/dist` directory to serve, when `--web-dist` names one.
    pub web_dist: Option<PathBuf>,
}

/// The files a T3 home holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerPaths {
    /// `<t3Home>/userdata`.
    pub state_dir: PathBuf,
    /// `<stateDir>/statev2.sqlite`.
    pub db_path: PathBuf,
    /// `<stateDir>/server-owner.sqlite`.
    pub ownership_lock_path: PathBuf,
    /// `<stateDir>/keybindings.json`.
    pub keybindings_config_path: PathBuf,
    /// `<stateDir>/environment-id`.
    pub environment_id_path: PathBuf,
    /// `<stateDir>/logs`.
    pub logs_dir: PathBuf,
}

/// `config.ts` `deriveServerPaths`: only the paths this server reads or writes.
#[must_use]
pub fn derive_server_paths(t3_home: &Path) -> ServerPaths {
    let state_dir = t3_home.join("userdata");
    ServerPaths {
        db_path: state_dir.join("statev2.sqlite"),
        ownership_lock_path: state_dir.join("server-owner.sqlite"),
        keybindings_config_path: state_dir.join("keybindings.json"),
        environment_id_path: state_dir.join("environment-id"),
        logs_dir: state_dir.join("logs"),
        state_dir,
    }
}

impl Default for Cli {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port: 3773,
            t3_home: None,
            delivery: Delivery::None,
            web_dist: None,
        }
    }
}

/// The hand-parsed command line: `--host`, `--port`, `--t3-home`, `--bootstrap-delivery` and
/// `--bootstrap-fd`.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Cli, BootstrapError> {
    let mut cli = Cli::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| -> Result<String, BootstrapError> {
            args.next()
                .ok_or_else(|| BootstrapError::Usage(format!("missing value for {flag}")))
        };
        match arg.as_str() {
            "--host" => cli.host = value("--host")?,
            "--port" => {
                let raw = value("--port")?;
                cli.port = raw.parse::<u16>().map_err(|_| {
                    BootstrapError::Usage(format!("--port expects a port number, got {raw}"))
                })?;
            }
            "--t3-home" => cli.t3_home = Some(PathBuf::from(value("--t3-home")?)),
            "--web-dist" => cli.web_dist = Some(PathBuf::from(value("--web-dist")?)),
            "--bootstrap-fd" => {
                let raw = value("--bootstrap-fd")?;
                cli.delivery = Delivery::Fd(parse_descriptor(&raw)?);
            }
            "--bootstrap-delivery" => {
                let raw = value("--bootstrap-delivery")?;
                cli.delivery = match raw.as_str() {
                    "fd3" => Delivery::Fd(3),
                    "stdin" => Delivery::Stdin,
                    "none" => Delivery::None,
                    _ => {
                        return Err(BootstrapError::Usage(format!(
                            "--bootstrap-delivery expects fd3, stdin or none, got {raw}"
                        )));
                    }
                };
            }
            "--help" | "-h" => {
                return Err(BootstrapError::Usage(usage()));
            }
            _ => return Err(BootstrapError::Usage(format!("unknown argument {arg}"))),
        }
    }
    Ok(cli)
}

/// The usage text an unknown flag prints.
#[must_use]
pub fn usage() -> String {
    "usage: t3-server [--host <host>] [--port <port>] [--t3-home <dir>] \
     [--bootstrap-delivery fd3|stdin|none] [--bootstrap-fd <n>] [--web-dist <dir>]"
        .to_string()
}

fn parse_descriptor(raw: &str) -> Result<i32, BootstrapError> {
    let descriptor = raw.parse::<i32>().map_err(|_| {
        BootstrapError::Usage(format!(
            "--bootstrap-fd expects a non-negative file descriptor number, got {raw}"
        ))
    })?;
    if descriptor < 0 {
        return Err(BootstrapError::Usage(format!(
            "--bootstrap-fd expects a non-negative file descriptor number, got {raw}"
        )));
    }
    Ok(descriptor)
}

/// Reads the one bootstrap line a delivery carries, or `None` when nothing arrives.
pub fn read_bootstrap_envelope(
    delivery: Delivery,
) -> Result<Option<DesktopBackendBootstrap>, BootstrapError> {
    match delivery {
        Delivery::None => Ok(None),
        Delivery::Stdin => match read_stdin_line() {
            Some(line) => decode_envelope_line(line.as_bytes()),
            None => Ok(None),
        },
        Delivery::Fd(fd) => {
            let claimed = claim_bootstrap_fd(fd)?;
            match claimed {
                Some(claimed) => read_envelope_from_fd(&claimed, BOOTSTRAP_TIMEOUT),
                None => Ok(None),
            }
        }
    }
}

/// Reads one bootstrap line from an inherited descriptor, or `Ok(None)` when the descriptor stays
/// silent until `timeout` passes.
///
/// # Errors
/// [`BootstrapError::EnvelopeRead`] or [`BootstrapError::Envelope`] when the line is unusable.
pub fn read_envelope_from_fd(
    fd: &BootstrapFd,
    timeout: Duration,
) -> Result<Option<DesktopBackendBootstrap>, BootstrapError> {
    let deadline = Instant::now() + timeout;
    let mut line = Vec::new();
    let mut chunk = [0u8; ENVELOPE_READ_CHUNK];
    loop {
        match unistd::read(fd.raw(), &mut chunk) {
            // EOF before any byte is the TS `close` without a line: no envelope.
            Ok(0) if line.is_empty() => return Ok(None),
            Ok(0) => return decode_envelope_line(&line),
            Ok(read) => {
                if line.len().saturating_add(read) > ENVELOPE_MAX_BYTES {
                    return Err(BootstrapError::EnvelopeRead(format!(
                        "the bootstrap line on fd {} exceeds {ENVELOPE_MAX_BYTES} bytes",
                        fd.raw()
                    )));
                }
                line.extend_from_slice(&chunk[..read]);
                if let Some(end) = line.iter().position(|byte| *byte == b'\n') {
                    return decode_envelope_line(&line[..end]);
                }
            }
            Err(cause) => match cause {
                Errno::EAGAIN => {
                    if Instant::now() >= deadline {
                        return Ok(None);
                    }
                    std::thread::sleep(ENVELOPE_POLL_INTERVAL);
                }
                // A signal interrupted the read, so the line is still on its way.
                Errno::EINTR => {}
                other => {
                    return Err(BootstrapError::EnvelopeRead(format!(
                        "read the bootstrap file descriptor {}: {other}",
                        fd.raw()
                    )));
                }
            },
        }
    }
}

/// One line a delivery carried, decoded like the TS `readline` plus `decodeJsonResult`: every
/// line must decode, so an empty or blank line fails closed like TS `BootstrapEnvelopeDecodeError`.
fn decode_envelope_line(line: &[u8]) -> Result<Option<DesktopBackendBootstrap>, BootstrapError> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let trimmed = line.strip_suffix(b"\r").unwrap_or(line);
    let text = std::str::from_utf8(trimmed).map_err(|cause| {
        BootstrapError::Envelope(format!(
            "the bootstrap envelope is not valid UTF-8: {cause}"
        ))
    })?;
    serde_json::from_str::<DesktopBackendBootstrap>(text)
        .map(Some)
        .map_err(|cause| BootstrapError::Envelope(cause.to_string()))
}

fn read_stdin_line() -> Option<String> {
    // `Stdin` itself is not `Send`, so the blocking thread locks it there.
    read_line_on_thread(|line| std::io::stdin().read_line(line))
}

/// Reads one line on a blocking thread and gives up after [`BOOTSTRAP_TIMEOUT`].
fn read_line_on_thread<F>(read: F) -> Option<String>
where
    F: FnOnce(&mut String) -> std::io::Result<usize> + Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("t3-bootstrap".to_owned())
        .spawn(move || {
            let mut line = String::new();
            if read(&mut line).is_ok_and(|read| read > 0) {
                let _ = sender.send(line);
            }
        })
        .ok()?;
    let line = receiver.recv_timeout(BOOTSTRAP_TIMEOUT).ok();
    // A timed-out reader stays blocked on its fd; the line is already gone either way.
    drop(worker);
    line
}

/// The T3 home the envelope and the CLI agree on: the envelope wins over the default only.
#[must_use]
pub fn resolve_t3_home(cli: &Cli, envelope: Option<&DesktopBackendBootstrap>) -> Option<PathBuf> {
    cli.t3_home.clone().or_else(|| {
        envelope
            .and_then(|envelope| envelope.t3_home.as_ref())
            .map(PathBuf::from)
    })
}

/// `ServerEnvironment.ts`: read and trim the persisted id, or publish a fresh UUID v4.
pub fn read_or_create_environment_id(path: &Path) -> Result<EnvironmentId, BootstrapError> {
    // An id an older build published world-readable is tightened; new ones are written 0o600.
    #[cfg(unix)]
    if path.is_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(
            path,
            std::fs::Permissions::from_mode(t3_shared::pure::private_fs::PRIVATE_FILE_MODE),
        );
    }
    if let Some(id) = read_environment_id(path)? {
        return Ok(id);
    }
    let generated = uuid_v4()?;
    // Publish with `link` so a concurrent initializer keeps its own id.
    match publish_environment_id(path, &generated, false) {
        Ok(()) => {}
        Err(BootstrapError::Startup { .. }) if path.exists() => {}
        Err(error) => return Err(error),
    }
    if let Some(id) = read_environment_id(path)? {
        return Ok(id);
    }
    // A blank or unusable file still has to be replaced, like the TS `recover` mode.
    publish_environment_id(path, &generated, true)?;
    read_environment_id(path)?.ok_or_else(|| BootstrapError::Startup {
        message: format!(
            "server environment ID file is missing or empty after initialization at '{}'",
            path.display()
        ),
        cause: Box::new(std::io::Error::other("initialize")),
    })
}

/// Writes `<id>\n` to a temp file in the state directory and publishes it over `path`.
fn publish_environment_id(path: &Path, value: &str, recover: bool) -> Result<(), BootstrapError> {
    use std::fs::OpenOptions;
    use std::io::Write;
    let state_dir = path.parent().unwrap_or(Path::new("."));
    let temp_path = state_dir.join(format!(".environment-id-{}", uuid_v4()?));
    {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(
            &mut options,
            t3_shared::pure::private_fs::PRIVATE_FILE_MODE,
        );
        let mut temp = options
            .open(&temp_path)
            .map_err(|cause| BootstrapError::Startup {
                message: format!("write the server environment id {}", temp_path.display()),
                cause: Box::new(cause),
            })?;
        temp.write_all(format!("{value}\n").as_bytes())
            .map_err(|cause| BootstrapError::Startup {
                message: format!("write the server environment id {}", temp_path.display()),
                cause: Box::new(cause),
            })?;
    }
    let published = if recover {
        std::fs::rename(&temp_path, path)
    } else {
        std::fs::hard_link(&temp_path, path).or_else(|cause| {
            // Another process published first; its id wins.
            if cause.kind() == std::io::ErrorKind::AlreadyExists {
                return Ok(());
            }
            Err(cause)
        })
    };
    let _ = std::fs::remove_file(&temp_path);
    published.map_err(|cause| BootstrapError::Startup {
        message: format!("write the server environment id {}", path.display()),
        cause: Box::new(cause),
    })
}

fn read_environment_id(path: &Path) -> Result<Option<EnvironmentId>, BootstrapError> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(BootstrapError::Startup {
                message: format!("read the server environment id {}", path.display()),
                cause: Box::new(error),
            });
        }
    };
    let trimmed = js_trim(&raw);
    if trimmed.is_empty() {
        return Ok(None);
    }
    EnvironmentId::decode(trimmed)
        .map(Some)
        .map_err(|cause| BootstrapError::Startup {
            message: format!("the server environment id {} is not valid", path.display()),
            cause: Box::new(cause),
        })
}

/// A random UUID v4 string, in the lowercase hyphenated form `crypto.randomUUID` prints.
pub fn uuid_v4() -> Result<String, BootstrapError> {
    use std::fmt::Write as _;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|cause| BootstrapError::Startup {
        message: "generate an environment id".to_owned(),
        cause: Box::new(cause),
    })?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(hex, "{byte:02x}").map_err(|cause| BootstrapError::Startup {
            message: "format the server environment id".to_owned(),
            cause: Box::new(cause),
        })?;
    }
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

/// `serverOwnership.ts`: hold an exclusive transaction on `<stateDir>/server-owner.sqlite` for as
/// long as the returned connection lives. The caller must keep it alive for the whole process.
pub fn acquire_ownership_lock(paths: &ServerPaths) -> Result<rusqlite::Connection, BootstrapError> {
    t3_shared::pure::private_fs::create_private_dir_all(&paths.state_dir).map_err(|cause| {
        BootstrapError::Startup {
            message: format!("create the state directory {}", paths.state_dir.display()),
            cause: Box::new(cause),
        }
    })?;
    t3_shared::pure::private_fs::ensure_private_file(&paths.ownership_lock_path).map_err(
        |cause| BootstrapError::Startup {
            message: format!(
                "create the ownership lock {}",
                paths.ownership_lock_path.display()
            ),
            cause: Box::new(cause),
        },
    )?;
    let conn = rusqlite::Connection::open(&paths.ownership_lock_path).map_err(|cause| {
        BootstrapError::Startup {
            message: format!(
                "open the ownership lock {}",
                paths.ownership_lock_path.display()
            ),
            cause: Box::new(cause),
        }
    })?;
    conn.execute_batch(&format!(
        "PRAGMA busy_timeout = {OWNERSHIP_LOCK_BUSY_TIMEOUT_MS}; BEGIN EXCLUSIVE;"
    ))
    .and_then(|()| {
        // A fresh lock file has no schema yet: no rows still means the query ran.
        match conn.query_row("SELECT 1 FROM sqlite_schema", [], |row| {
            row.get::<_, i64>(0)
        }) {
            Ok(_) | Err(rusqlite::Error::QueryReturnedNoRows) => Ok(()),
            Err(cause) => Err(cause),
        }
    })
    .map_err(|cause| {
        if is_sqlite_busy(&cause) {
            BootstrapError::AlreadyRunning {
                state_dir: paths.state_dir.clone(),
            }
        } else {
            BootstrapError::Startup {
                message: format!("acquire ownership of {}", paths.state_dir.display()),
                cause: Box::new(cause),
            }
        }
    })?;
    Ok(conn)
}

fn is_sqlite_busy(cause: &rusqlite::Error) -> bool {
    matches!(
        cause,
        rusqlite::Error::SqliteFailure(error, _)
            if matches!(error.code, rusqlite::ffi::ErrorCode::DatabaseBusy)
    )
}

/// The `server.getConfig` `hostname`: `/etc/hostname`, `$HOSTNAME`, or `localhost`.
#[must_use]
pub fn hostname_label() -> String {
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = js_trim(&raw);
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    match std::env::var("HOSTNAME") {
        Ok(raw) if !js_trim(&raw).is_empty() => js_trim(&raw).to_owned(),
        _ => "localhost".to_owned(),
    }
}

/// Challenges are measured in UTF-16 code units, like `String.prototype.length` in TypeScript.
#[must_use]
pub fn challenge_too_long(challenge: &str) -> bool {
    js_length(challenge)
        > t3_shared::crypto::desktop_readiness_proof::DESKTOP_READINESS_CHALLENGE_MAX_LENGTH
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::os::unix::io::AsRawFd as _;

    use t3_contracts::desktop_bootstrap::{DesktopBackendBootstrap, DesktopBackendBootstrapMode};

    use super::*;

    fn envelope(t3_home: Option<&str>) -> DesktopBackendBootstrap {
        let mut value = serde_json::json!({
            "mode": "desktop",
            "noBrowser": true,
            "port": 4001,
            "host": "127.0.0.1",
            "desktopBootstrapToken": "token",
            "desktopReadinessSecret": "secret",
            "tailscaleServeEnabled": false,
            "tailscaleServePort": 443,
        });
        // `t3Home` is an optional key: a present `null` must not be sent at all.
        if let Some(t3_home) = t3_home {
            value["t3Home"] = serde_json::json!(t3_home);
        }
        serde_json::from_value(value).expect("envelope")
    }

    #[test]
    fn the_defaults_match_the_typescript_defaults() {
        let cli = parse_args(Vec::<String>::new()).expect("no arguments");
        assert_eq!(cli.host, "127.0.0.1", "case default host");
        assert_eq!(cli.port, 3773, "case default port");
        assert_eq!(cli.t3_home, None, "case default t3 home");
        assert_eq!(cli.delivery, Delivery::None, "case default delivery");
    }

    #[test]
    fn flags_are_parsed_and_unknown_flags_are_usage_errors() {
        let cli = parse_args(
            [
                "--host",
                "0.0.0.0",
                "--port",
                "9000",
                "--t3-home",
                "/tmp/home",
                "--bootstrap-delivery",
                "fd3",
                "--bootstrap-fd",
                "7",
            ]
            .map(str::to_owned),
        )
        .expect("flags");
        assert_eq!(cli.host, "0.0.0.0", "case host");
        assert_eq!(cli.port, 9000, "case port");
        assert_eq!(
            cli.t3_home,
            Some(PathBuf::from("/tmp/home")),
            "case t3 home"
        );
        // `--bootstrap-fd` comes last, so it is the delivery the server reads.
        assert_eq!(cli.delivery, Delivery::Fd(7), "case delivery");
        let fd3 = parse_args(["--bootstrap-delivery".to_owned(), "fd3".to_owned()])
            .expect("fd3 delivery")
            .delivery;
        assert_eq!(fd3, Delivery::Fd(3), "case fd3 delivery");
        let bad = parse_args(["--bootstrap-fd".to_owned(), "-1".to_owned()])
            .expect_err("negative descriptor");
        assert_eq!(bad.exit_code(), EXIT_USAGE, "case negative descriptor");
        let bad = parse_args(["--bootstrap-fd".to_owned(), "x".to_owned()])
            .expect_err("non numeric descriptor");
        assert_eq!(bad.exit_code(), EXIT_USAGE, "case non numeric descriptor");
        let unknown = parse_args(["--nope".to_owned()]).expect_err("unknown flag");
        assert_eq!(
            unknown.exit_code(),
            EXIT_USAGE,
            "case unknown flag exit code"
        );
        let missing = parse_args(["--port".to_owned()]).expect_err("missing value");
        assert_eq!(
            missing.exit_code(),
            EXIT_USAGE,
            "case missing value exit code"
        );
    }

    #[test]
    fn the_missing_t3_home_is_a_usage_error_and_the_envelope_supplies_it() {
        let cli = Cli::default();
        assert_eq!(resolve_t3_home(&cli, None), None, "case no t3 home");
        assert!(
            BootstrapError::MissingT3Home.exit_code() == EXIT_USAGE,
            "case missing t3 home exit code"
        );
        let from_envelope = resolve_t3_home(&cli, Some(&envelope(Some("/tmp/envelope-home"))));
        assert_eq!(
            from_envelope,
            Some(PathBuf::from("/tmp/envelope-home")),
            "case envelope t3 home"
        );
        let cli = Cli {
            t3_home: Some(PathBuf::from("/tmp/cli-home")),
            ..Cli::default()
        };
        assert_eq!(
            resolve_t3_home(&cli, Some(&envelope(Some("/tmp/envelope-home")))),
            Some(PathBuf::from("/tmp/cli-home")),
            "case cli t3 home wins"
        );
    }

    #[test]
    fn the_paths_follow_the_typescript_layout() {
        let paths = derive_server_paths(Path::new("/tmp/t3home"));
        assert_eq!(paths.state_dir, PathBuf::from("/tmp/t3home/userdata"));
        assert_eq!(
            paths.db_path,
            PathBuf::from("/tmp/t3home/userdata/statev2.sqlite")
        );
        assert_eq!(
            paths.ownership_lock_path,
            PathBuf::from("/tmp/t3home/userdata/server-owner.sqlite")
        );
        assert_eq!(
            paths.keybindings_config_path,
            PathBuf::from("/tmp/t3home/userdata/keybindings.json")
        );
        assert_eq!(
            paths.environment_id_path,
            PathBuf::from("/tmp/t3home/userdata/environment-id")
        );
    }

    #[test]
    fn a_missing_delivery_reads_no_envelope() {
        assert_eq!(
            read_bootstrap_envelope(Delivery::None).expect("no delivery"),
            None,
            "case no delivery"
        );
    }

    #[test]
    fn an_unusable_descriptor_is_no_envelope_and_a_closed_one_is_not_a_read_error() {
        // A descriptor this process never inherited: the server starts without an envelope.
        let closed = 4095;
        let _ = nix::unistd::close(closed);
        assert!(
            claim_bootstrap_fd(closed)
                .expect("no inherited descriptor")
                .is_none(),
            "case EBADF means nothing was inherited"
        );
        assert_eq!(
            read_bootstrap_envelope(Delivery::Fd(closed)).expect("closed descriptor"),
            None,
            "case a closed descriptor reads no envelope"
        );
    }

    #[test]
    fn an_inherited_descriptor_carries_one_envelope_line() {
        let (mut parent, child) = std::os::unix::net::UnixStream::pair().expect("a socketpair");
        let claimed = claim_bootstrap_fd(child.as_raw_fd())
            .expect("the descriptor is inherited")
            .expect("a claimed descriptor");
        // The claimed value owns the number; hand the socket end to it before it drops.
        std::mem::forget(child);
        writeln!(
            parent,
            "{}",
            serde_json::to_string(&envelope(Some("/tmp/fd-home"))).expect("encode")
        )
        .expect("the line");
        drop(parent);
        let decoded = read_envelope_from_fd(&claimed, Duration::from_secs(1))
            .expect("the envelope reads")
            .expect("an envelope arrived");
        assert_eq!(
            decoded.mode,
            DesktopBackendBootstrapMode::Desktop,
            "case mode"
        );
        assert_eq!(decoded.port.get(), 4001, "case port");
    }

    #[test]
    fn a_silent_descriptor_gives_up_and_a_blank_line_is_a_decode_failure() {
        let (parent, child) = std::os::unix::net::UnixStream::pair().expect("a socketpair");
        let claimed = claim_bootstrap_fd(child.as_raw_fd())
            .expect("the descriptor is inherited")
            .expect("a claimed descriptor");
        std::mem::forget(child);
        let started = Instant::now();
        assert_eq!(
            read_envelope_from_fd(&claimed, Duration::from_millis(50)).expect("timeout"),
            None,
            "case a silent descriptor times out"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(50),
            "case the read waits for the timeout"
        );
        drop(parent);

        let (mut parent, child) = std::os::unix::net::UnixStream::pair().expect("a socketpair");
        let claimed = claim_bootstrap_fd(child.as_raw_fd())
            .expect("the descriptor is inherited")
            .expect("a claimed descriptor");
        std::mem::forget(child);
        writeln!(parent, "   ").expect("the blank line");
        drop(parent);
        let blank = read_envelope_from_fd(&claimed, Duration::from_secs(1))
            .expect_err("a blank line does not decode");
        assert!(
            matches!(blank, BootstrapError::Envelope(_)),
            "case a blank line is a decode failure, got {blank:?}"
        );
        assert_eq!(blank.exit_code(), EXIT_FAILURE, "case blank line exit code");

        let (parent, child) = std::os::unix::net::UnixStream::pair().expect("a socketpair");
        let claimed = claim_bootstrap_fd(child.as_raw_fd())
            .expect("the descriptor is inherited")
            .expect("a claimed descriptor");
        std::mem::forget(child);
        drop(parent);
        assert_eq!(
            read_envelope_from_fd(&claimed, Duration::from_secs(1)).expect("eof"),
            None,
            "case EOF with zero bytes is no envelope"
        );
    }

    #[test]
    fn the_environment_id_is_persisted_trimmed_and_reused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("environment-id");
        let first = read_or_create_environment_id(&path).expect("first id");
        assert_eq!(first.as_str().len(), 36, "case uuid length");
        assert!(
            std::fs::read_to_string(&path)
                .expect("read id")
                .ends_with('\n'),
            "case trailing newline"
        );
        std::fs::write(&path, format!("  {}  \n", first.as_str())).expect("rewrite id");
        assert_eq!(
            read_or_create_environment_id(&path).expect("second id"),
            first,
            "case persisted id is reused"
        );
        std::fs::write(&path, "   \n").expect("blank id");
        let regenerated = read_or_create_environment_id(&path).expect("regenerated id");
        assert_ne!(regenerated, first, "case blank id is replaced");
    }

    #[test]
    fn a_held_lock_blocks_a_second_server() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = derive_server_paths(dir.path());
        let holder = acquire_ownership_lock(&paths).expect("first lock");
        let second = acquire_ownership_lock(&paths).expect_err("second lock");
        assert!(
            matches!(second, BootstrapError::AlreadyRunning { .. }),
            "case busy lock, got {second:?}"
        );
        assert_eq!(second.exit_code(), 78, "case busy lock exit code");
        drop(holder);
        assert!(
            acquire_ownership_lock(&paths).is_ok(),
            "case lock is released with the connection"
        );
    }

    #[test]
    fn challenges_are_measured_in_utf16_units() {
        assert!(!challenge_too_long(&"a".repeat(128)), "case 128 units fit");
        assert!(
            challenge_too_long(&"a".repeat(129)),
            "case 129 units do not fit"
        );
        assert!(
            challenge_too_long("\u{1f600}".repeat(65).as_str()),
            "case surrogate pairs count as two units"
        );
    }

    #[test]
    fn the_bootstrap_mode_literal_decodes() {
        assert_eq!(
            envelope(None).mode,
            DesktopBackendBootstrapMode::Desktop,
            "case envelope mode"
        );
    }

    #[test]
    fn empty_and_blank_envelope_lines_fail_closed_like_ts() {
        for line in ["", "\n", "\r\n", "   ", "   \n"] {
            assert!(
                matches!(
                    decode_envelope_line(line.as_bytes()),
                    Err(BootstrapError::Envelope(_))
                ),
                "case {line:?}"
            );
        }
    }
}
