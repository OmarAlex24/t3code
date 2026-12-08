//! What makes `t3` plug and play: finding the web build and the native app beside the binary,
//! telling whether a server already runs for a state directory, and printing the link to open.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use t3_client_runtime::local_server::{discover_running_server, locate_binary};

use crate::args::PairArgs;

/// The port `t3` serves on when it is free.
pub const DEFAULT_PORT: u16 = 3773;

/// How long `t3` waits for its own server before giving up on printing the link.
const ANNOUNCE_WAIT: Duration = Duration::from_secs(30);

/// The built web app to serve: `T3_WEB_DIST`, else `web` beside the binary (or an app bundle's
/// `Resources/web`, or `share/t3code/web`), else the checkout's `apps/web/dist` above a Cargo
/// build. Only a directory holding `index.html` counts.
#[must_use]
pub fn locate_web_dist() -> Option<PathBuf> {
    let usable = |dir: &Path| dir.join("index.html").is_file();
    if let Some(dir) = std::env::var_os("T3_WEB_DIST").map(PathBuf::from) {
        return usable(&dir).then_some(dir);
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let beside = [
        dir.join("web"),
        dir.join("../Resources/web"),
        dir.join("../share/t3code/web"),
    ];
    beside
        .into_iter()
        .chain(dir.ancestors().take(6).map(|up| up.join("apps/web/dist")))
        .find(|candidate| usable(candidate))
}

/// Whether `127.0.0.1:port` can be bound right now.
#[must_use]
pub fn port_is_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn runtime() -> Option<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
}

/// The origin of the server running for `t3_home`, when one answers as that home's environment.
#[must_use]
pub fn running_origin(t3_home: &Path) -> Option<String> {
    runtime()?
        .block_on(discover_running_server(t3_home))
        .map(|running| running.endpoint.origin().trim_end_matches('/').to_owned())
}

/// How long a `t3` that lost the state directory's lock waits for the winner to listen.
const LOST_RACE_WAIT: Duration = Duration::from_secs(3);

/// Waits until this process's own server answers for `t3_home`; false after [`ANNOUNCE_WAIT`],
/// or as soon as the home's runtime record names another process (another `t3` won the race).
#[must_use]
pub fn wait_until_serving_here(t3_home: &Path) -> bool {
    let Some(runtime) = runtime() else {
        return false;
    };
    let record = t3_server::runtime_state::runtime_state_path(&t3_home.join("userdata"));
    let me = i32::try_from(std::process::id()).ok();
    let deadline = Instant::now() + ANNOUNCE_WAIT;
    while Instant::now() < deadline {
        let owner = t3_server::runtime_state::read_runtime_state(&record)
            .ok()
            .flatten()
            .map(|state| state.pid);
        match owner {
            Some(pid) if Some(pid) == me => {
                if runtime.block_on(discover_running_server(t3_home)).is_some() {
                    return true;
                }
            }
            // A live server another process runs for this home: it won the race.
            Some(pid)
                if t3_server::runtime_state::is_process_alive(pid)
                    && runtime.block_on(discover_running_server(t3_home)).is_some() =>
            {
                return false;
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    false
}

/// The origin of the server another process is starting for `t3_home`, once it answers; `None`
/// after [`LOST_RACE_WAIT`].
#[must_use]
pub fn wait_for_running_origin(t3_home: &Path) -> Option<String> {
    let deadline = Instant::now() + LOST_RACE_WAIT;
    loop {
        if let Some(origin) = running_origin(t3_home) {
            return Some(origin);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Whether the server failed to start because its port was taken.
#[must_use]
pub fn is_addr_in_use(error: &t3_server::bootstrap::BootstrapError) -> bool {
    let t3_server::bootstrap::BootstrapError::Startup { cause, .. } = error else {
        return false;
    };
    cause
        .downcast_ref::<std::io::Error>()
        .is_some_and(|cause| cause.kind() == std::io::ErrorKind::AddrInUse)
}

/// Prints the pairing link of the server running for `t3_home`, and how to open the native app.
pub fn announce(t3_home: &Path) {
    let printed = crate::pair::pair(&PairArgs {
        t3_home: t3_home.to_path_buf(),
        base_url: None,
        ttl: None,
        label: Some("Browser".to_owned()),
    });
    if let Err(error) = printed {
        eprintln!("t3: could not mint a pairing link: {error}");
    }
    if locate_web_dist().is_none() {
        println!("No web build is bundled with this t3, so open the native app instead: t3 ui\n");
    } else {
        println!("Open the link above in a browser, or the native app: t3 ui\n");
    }
}

/// `t3 ui`: runs the native app beside this binary with `args`; answers its exit code.
#[must_use]
pub fn open_ui(args: &[String]) -> i32 {
    let Some(app) = locate_binary("T3_UI_BIN", &["t3-ui-rune"], &["t3-ui-rune"]) else {
        eprintln!(
            "t3 ui: no t3-ui-rune beside t3; build it with `cargo build --release -p t3-ui-rune` \
or set T3_UI_BIN"
        );
        return 1;
    };
    match std::process::Command::new(&app).args(args).status() {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("t3 ui: could not run {}: {error}", app.display());
            1
        }
    }
}
