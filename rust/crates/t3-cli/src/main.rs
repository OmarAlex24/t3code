//! `t3-cli`: the standalone T3 Code server binary and its `pair` / `auth` subcommands.

mod args;

fn main() {
    let args::Invocation::Serve(server_args) = args::parse(std::env::args().skip(1).collect());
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
