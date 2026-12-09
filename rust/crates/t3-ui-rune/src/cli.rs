//! The command line: snapshot mode, the UI parity export, a remote server, a local server, or
//! Rune's own flags. With none of its own flags the window joins (or starts) the app's own local
//! server.

use std::path::PathBuf;

use crate::autostart::{AutoStart, Plan};
use crate::bridge::Target;
use crate::error::UiError;

/// What the binary was asked to do.
#[derive(Debug, Clone)]
pub enum Mode {
    /// Seed a live server and render the snapshot variants into a directory.
    HeadlessSnapshot {
        /// Where the PNGs and layout trees go.
        out_dir: PathBuf,
        /// The `t3-server` binary, when given.
        server_bin: Option<PathBuf>,
    },
    /// Render the UI parity scenarios offline into a directory (no server).
    UiParityExport {
        /// Where the PNGs and snapshot JSON go.
        out_dir: PathBuf,
    },
    /// Open the window; `target` is `None` for an offline window (`--offline`; Rune's own flags
    /// still apply).
    Window {
        /// The server to connect to.
        target: Option<Target>,
        /// The flags passed on to Rune (`--snap`, `--tree`, ...).
        rune_args: Vec<String>,
    },
}

/// The usage text.
pub const USAGE: &str = "usage:
  t3-ui-rune [--state-dir <dir> | --isolated] [--server-bin <path>] [rune flags]
      joins the server running for <dir> (default: $T3CODE_HOME, else ~/.t3-rune), else starts one
  t3-ui-rune --server <http-origin> --bootstrap-token <token> [rune flags]
  t3-ui-rune --t3-home <scratch-dir> [--server-bin <path>] [rune flags]
  t3-ui-rune --offline [rune flags]
  t3-ui-rune --headless-snapshot <out-dir> [--server-bin <path>]
  t3-ui-rune --ui-parity-export <out-dir>";

/// Parses the arguments after the program name.
pub fn parse(args: Vec<String>) -> Result<Mode, UiError> {
    let mut snapshot = None;
    let mut parity = None;
    let mut server_bin = None;
    let mut origin = None;
    let mut token = None;
    let mut t3_home = None;
    let mut state_dir = None;
    let mut isolated = false;
    let mut offline = false;
    let mut rune_args = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| {
            args.next()
                .ok_or_else(|| UiError::Usage(format!("{flag} needs a value\n{USAGE}")))
        };
        match arg.as_str() {
            "--headless-snapshot" => snapshot = Some(PathBuf::from(value("--headless-snapshot")?)),
            "--ui-parity-export" => parity = Some(PathBuf::from(value("--ui-parity-export")?)),
            "--server-bin" => server_bin = Some(PathBuf::from(value("--server-bin")?)),
            "--server" => origin = Some(value("--server")?),
            "--bootstrap-token" => token = Some(value("--bootstrap-token")?),
            "--t3-home" => t3_home = Some(PathBuf::from(value("--t3-home")?)),
            "--state-dir" => state_dir = Some(PathBuf::from(value("--state-dir")?)),
            "--isolated" => isolated = true,
            "--offline" => offline = true,
            _ => rune_args.push(arg),
        }
    }
    if let Some(out_dir) = parity {
        if snapshot.is_some() {
            return Err(UiError::Usage(format!(
                "pass one of --headless-snapshot and --ui-parity-export\n{USAGE}"
            )));
        }
        return Ok(Mode::UiParityExport { out_dir });
    }
    if let Some(out_dir) = snapshot {
        return Ok(Mode::HeadlessSnapshot {
            out_dir,
            server_bin,
        });
    }
    let auto = match (state_dir, isolated, offline) {
        (None, false, false) => None,
        (Some(dir), false, false) => Some(Some(Plan::Home(dir))),
        (None, true, false) => Some(Some(Plan::Isolated)),
        (None, false, true) => Some(None),
        _ => {
            return Err(UiError::Usage(format!(
                "pass one of --state-dir, --isolated and --offline\n{USAGE}"
            )));
        }
    };
    let target = match (origin, token, t3_home) {
        (None, None, None) => match auto {
            Some(None) => None,
            Some(Some(plan)) => Some(Target::Auto(AutoStart {
                plan,
                server_bin,
                cli_bin: None,
            })),
            None => Some(Target::Auto(AutoStart {
                plan: t3_client_runtime::local_server::default_t3_home()
                    .map_or(Plan::Isolated, Plan::Home),
                server_bin,
                cli_bin: None,
            })),
        },
        _ if auto.is_some() => {
            return Err(UiError::Usage(format!(
                "--state-dir, --isolated and --offline open the app's own server; drop --server \
and --t3-home\n{USAGE}"
            )));
        }
        (Some(origin), Some(bootstrap_token), None) => Some(Target::Remote {
            origin,
            bootstrap_token,
        }),
        (None, None, Some(t3_home)) => Some(Target::Local {
            binary: server_bin
                .or_else(t3_client_runtime::local_server::locate_server_binary)
                .ok_or_else(|| {
                    UiError::Usage(format!("no t3-server found; pass --server-bin\n{USAGE}"))
                })?,
            t3_home,
        }),
        _ => {
            return Err(UiError::Usage(format!(
                "pass --server with --bootstrap-token, or --t3-home\n{USAGE}"
            )));
        }
    };
    Ok(Mode::Window { target, rune_args })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| (*arg).to_owned()).collect()
    }

    #[test]
    fn snapshot_mode_wins_and_keeps_the_server_binary() {
        let Mode::HeadlessSnapshot {
            out_dir,
            server_bin,
        } = parse(args(&[
            "--headless-snapshot",
            "/tmp/out",
            "--server-bin",
            "/bin/t3",
        ]))
        .unwrap()
        else {
            panic!("snapshot mode");
        };
        assert_eq!(out_dir, PathBuf::from("/tmp/out"));
        assert_eq!(server_bin, Some(PathBuf::from("/bin/t3")));
    }

    #[test]
    fn the_parity_export_needs_its_directory_and_no_snapshot() {
        let Mode::UiParityExport { out_dir } =
            parse(args(&["--ui-parity-export", "/tmp/parity"])).unwrap()
        else {
            panic!("parity export mode");
        };
        assert_eq!(out_dir, PathBuf::from("/tmp/parity"));
        assert!(parse(args(&["--ui-parity-export"])).is_err());
        assert!(
            parse(args(&[
                "--ui-parity-export",
                "/tmp/parity",
                "--headless-snapshot",
                "/tmp/out"
            ]))
            .is_err()
        );
    }

    #[test]
    fn a_remote_server_needs_its_token_and_rune_flags_pass_through() {
        let Mode::Window { target, rune_args } = parse(args(&[
            "--server",
            "http://127.0.0.1:3773",
            "--bootstrap-token",
            "abc",
            "--snap",
            "x.png",
        ]))
        .unwrap() else {
            panic!("window mode");
        };
        assert!(
            matches!(target, Some(Target::Remote { ref origin, .. }) if origin == "http://127.0.0.1:3773")
        );
        assert_eq!(rune_args, args(&["--snap", "x.png"]));
        assert!(parse(args(&["--server", "http://x"])).is_err());
        assert!(parse(args(&["--headless-snapshot"])).is_err());
    }

    #[test]
    fn no_server_flags_join_or_start_the_apps_own_server() {
        let Mode::Window { target, rune_args } = parse(args(&["--theme", "light"])).unwrap() else {
            panic!("window mode");
        };
        assert!(
            matches!(
                target,
                Some(Target::Auto(AutoStart {
                    plan: Plan::Home(_) | Plan::Isolated,
                    ..
                }))
            ),
            "{target:?}"
        );
        assert_eq!(rune_args, args(&["--theme", "light"]));
        let Mode::Window { target, .. } = parse(args(&["--state-dir", "/tmp/t3-state"])).unwrap()
        else {
            panic!("window mode");
        };
        assert!(
            matches!(target, Some(Target::Auto(AutoStart { plan: Plan::Home(ref dir), .. })) if dir == &PathBuf::from("/tmp/t3-state"))
        );
        let Mode::Window { target, .. } = parse(args(&["--isolated"])).unwrap() else {
            panic!("window mode");
        };
        assert!(matches!(
            target,
            Some(Target::Auto(AutoStart {
                plan: Plan::Isolated,
                ..
            }))
        ));
        let Mode::Window { target, .. } = parse(args(&["--offline"])).unwrap() else {
            panic!("window mode");
        };
        assert!(target.is_none(), "--offline keeps the old offline window");
        assert!(parse(args(&["--isolated", "--state-dir", "/tmp/x"])).is_err());
        assert!(
            parse(args(&[
                "--isolated",
                "--server",
                "http://x",
                "--bootstrap-token",
                "t"
            ]))
            .is_err()
        );
    }
}
