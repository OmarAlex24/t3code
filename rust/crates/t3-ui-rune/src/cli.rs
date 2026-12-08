//! The command line: snapshot mode, a remote server, a local server, or Rune's own flags.

use std::path::PathBuf;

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
    /// Open the window; `target` is `None` for an offline window (Rune's own flags still apply).
    Window {
        /// The server to connect to.
        target: Option<Target>,
        /// The flags passed on to Rune (`--snap`, `--tree`, ...).
        rune_args: Vec<String>,
    },
}

/// The usage text.
pub const USAGE: &str = "usage:
  t3-ui-rune --headless-snapshot <out-dir> [--server-bin <path>]
  t3-ui-rune --server <http-origin> --bootstrap-token <token> [rune flags]
  t3-ui-rune --t3-home <scratch-dir> [--server-bin <path>] [rune flags]";

/// Parses the arguments after the program name.
pub fn parse(args: Vec<String>) -> Result<Mode, UiError> {
    let mut snapshot = None;
    let mut server_bin = None;
    let mut origin = None;
    let mut token = None;
    let mut t3_home = None;
    let mut rune_args = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |flag: &str| {
            args.next()
                .ok_or_else(|| UiError::Usage(format!("{flag} needs a value\n{USAGE}")))
        };
        match arg.as_str() {
            "--headless-snapshot" => snapshot = Some(PathBuf::from(value("--headless-snapshot")?)),
            "--server-bin" => server_bin = Some(PathBuf::from(value("--server-bin")?)),
            "--server" => origin = Some(value("--server")?),
            "--bootstrap-token" => token = Some(value("--bootstrap-token")?),
            "--t3-home" => t3_home = Some(PathBuf::from(value("--t3-home")?)),
            _ => rune_args.push(arg),
        }
    }
    if let Some(out_dir) = snapshot {
        return Ok(Mode::HeadlessSnapshot {
            out_dir,
            server_bin,
        });
    }
    let target = match (origin, token, t3_home) {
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
        (None, None, None) => None,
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
    fn no_server_flags_open_an_offline_window() {
        let Mode::Window { target, rune_args } = parse(args(&["--theme", "light"])).unwrap() else {
            panic!("window mode");
        };
        assert!(target.is_none());
        assert_eq!(rune_args, args(&["--theme", "light"]));
    }
}
