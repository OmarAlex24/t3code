//! `t3-cli`: the standalone T3 Code server binary and its `pair` / `auth` / `update` subcommands.

mod args;
mod auth_cli;
mod pair;
mod update;

use args::{ArgsError, Invocation};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args::parse(args) {
        Ok(Invocation::Serve(server_args)) => serve(server_args),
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
