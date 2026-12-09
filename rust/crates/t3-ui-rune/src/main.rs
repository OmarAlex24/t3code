//! `t3-ui-rune`: T3 Code's native desktop shell.

use std::sync::{Arc, Mutex};

use t3_client_runtime::StoreHandle;
use t3_client_runtime::store::ConnectionStatus;
use t3_ui_rune::app::{App, now_ms};
use t3_ui_rune::cli::{self, Mode};
use t3_ui_rune::{bridge, headless};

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
        Mode::UiParityExport { out_dir } => match headless::export_ui_parity(&out_dir) {
            Ok(written) => {
                for path in written {
                    println!("{}", path.display());
                }
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        },
        Mode::Window { target, rune_args } => {
            let store = StoreHandle::new();
            let (link, bridge) = if let Some(target) = target {
                let (link, guard) = bridge::start(target, &store, Arc::new(Mutex::new(None)));
                (Some(link), Some(guard))
            } else {
                store.update(|state| {
                    state.set_connection(ConnectionStatus::Offline(
                        "offline (--offline): restart without it to connect".into(),
                    ));
                });
                (None, None)
            };
            let ran = t3_ui_rune::app()
                .init(move || {
                    let app = App::new(store, link, now_ms());
                    let app = match t3_ui_rune::theme::AppearancePrefs::default_home() {
                        Some(home) => app.with_appearance_home(home),
                        None => app,
                    };
                    match t3_ui_rune::theme::AppearancePrefs::nightly_home() {
                        Some(home) => app.with_nightly_themes(home),
                        None => app,
                    }
                })
                .args(rune_args)
                .try_run();
            // Stops every server the window started and joins the runtime thread before exiting.
            drop(bridge);
            if let Err(error) = ran {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    }
}
