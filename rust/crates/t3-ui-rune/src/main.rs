//! `t3-ui-rune`: T3 Code's native desktop shell.

use std::sync::{Arc, Mutex};

use rune::App as RuneApp;
use t3_client_runtime::StoreHandle;
use t3_client_runtime::store::ConnectionStatus;
use t3_ui_rune::app::{App, now_ms};
use t3_ui_rune::cli::{self, Mode};
use t3_ui_rune::{bridge, headless, spec};

fn main() {
    let mode = match cli::parse(std::env::args().skip(1).collect()) {
        Ok(mode) => mode,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    match mode {
        Mode::HeadlessSnapshot {
            out_dir,
            server_bin,
        } => {
            let Some(server_bin) =
                server_bin.or_else(t3_client_runtime::local_server::locate_server_binary)
            else {
                eprintln!("no t3-server found; pass --server-bin\n{}", cli::USAGE);
                std::process::exit(2);
            };
            match headless::run(&out_dir, server_bin) {
                Ok(written) => {
                    for path in written {
                        println!("{}", path.display());
                    }
                }
                Err(error) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
        }
        Mode::Window { target, rune_args } => {
            let store = StoreHandle::new();
            let (link, bridge) = if let Some(target) = target {
                let (link, guard) = bridge::start(target, &store, Arc::new(Mutex::new(None)));
                (Some(link), Some(guard))
            } else {
                store.update(|state| {
                    state.set_connection(ConnectionStatus::Offline(
                        "no server; pass --server or --t3-home".into(),
                    ));
                });
                (None, None)
            };
            let ran = RuneApp::new(spec())
                .init(move || App::new(store, link, now_ms()))
                .args(rune_args)
                .try_run();
            // Stops the local server and joins the runtime thread before the process exits.
            drop(bridge);
            if let Err(error) = ran {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    }
}
