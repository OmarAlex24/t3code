//! `t3-cli`: the standalone T3 Code server binary, its `pair` / `auth` / `update` subcommands, and
//! `t3 ui`, which opens the native desktop app.

mod args;
mod auth_cli;
mod launch;
mod pair;
mod update;

use args::{ArgsError, Invocation};
use t3_client_runtime::local_server;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args::parse(args) {
        Ok(Invocation::Serve(server_args)) if server_args.is_empty() => plug_and_play(),
        Ok(Invocation::Serve(server_args)) => serve(args::with_serve_defaults(
            server_args,
            local_server::default_t3_home(),
            launch::locate_web_dist(),
        )),
        Ok(Invocation::Ui(ui_args)) => std::process::exit(launch::open_ui(&ui_args)),
        Ok(Invocation::Version) => println!("{}", t3_server::SERVER_VERSION),
        Ok(Invocation::Pair(pair_args)) => {
            if let Err(error) = pair::pair(&pair_args) {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
        Ok(Invocation::AuthSessionIssue(session_args)) => {
            run_auth(auth_cli::session_issue(&session_args));
        }
        Ok(Invocation::AuthPairingCreate(create_args)) => {
            run_auth(auth_cli::pairing_create(&create_args));
        }
        Ok(Invocation::AuthPairingList(list_args)) => run_auth(auth_cli::pairing_list(&list_args)),
        Ok(Invocation::AuthPairingRevoke(revoke_args)) => {
            run_auth(auth_cli::pairing_revoke(&revoke_args));
        }
        Ok(Invocation::Update(update_args)) => {
            if let Err(error) = update::run(&update_args) {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
        Err(error) => usage_error(&error),
    }
}

fn serve(server_args: Vec<String>) {
    // The bootstrap descriptor is claimed before the runtime opens its own descriptors.
    let prepared = match t3_server::prepare(server_args.into_iter()) {
        Ok(prepared) => prepared,
        Err(error) => std::process::exit(t3_server::report_startup_error(&error)),
    };
    let code = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(t3_server::serve(prepared)),
        Err(error) => {
            eprintln!("failed to start the async runtime: {error}");
            1
        }
    };
    std::process::exit(code);
}

/// `t3` with no arguments: serves the app's state directory on 3773 (or a free port when that is
/// taken) and prints a pairing link once it listens; when a server already runs there, prints a
/// link to it instead of starting a second one.
fn plug_and_play() {
    let Some(home) = local_server::default_t3_home() else {
        eprintln!("t3: set HOME or T3CODE_HOME, or pass --t3-home <dir>");
        std::process::exit(2);
    };
    if let Some(origin) = launch::running_origin(&home) {
        println!(
            "T3 Code is already running at {origin} for {}.",
            home.display()
        );
        launch::announce(&home);
        return;
    }
    let mut server_args =
        args::with_serve_defaults(Vec::new(), Some(home.clone()), launch::locate_web_dist());
    if !launch::port_is_free(launch::DEFAULT_PORT) {
        server_args.extend(["--port".to_owned(), "0".to_owned()]);
    }
    let announced = home.clone();
    std::thread::spawn(move || {
        if launch::wait_until_running(&announced) {
            launch::announce(&announced);
        }
    });
    serve(server_args);
}

fn run_auth(result: Result<(), auth_cli::AuthCliError>) {
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn usage_error(error: &ArgsError) -> ! {
    eprintln!("{error}");
    eprintln!("{}", args::usage());
    std::process::exit(2)
}
