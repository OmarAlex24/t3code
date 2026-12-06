//! `t3-server`: the Rust T3 Code server binary (lane F1-09B).

use std::sync::OnceLock;

use tokio::runtime::Runtime;

/// The multi-thread runtime, built once; a failure to build it is fatal and unrecoverable.
fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap_or_else(|cause| {
                eprintln!("t3-server could not start its runtime: {cause}");
                std::process::exit(1);
            })
    })
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    // The bootstrap envelope is read before the runtime exists: its own descriptors would reuse
    // the descriptor number the desktop app passes.
    let prepared = match t3_server::prepare(std::env::args().skip(1)) {
        Ok(prepared) => prepared,
        Err(error) => std::process::exit(t3_server::report_startup_error(&error)),
    };
    let code = runtime().block_on(t3_server::serve(prepared));
    std::process::exit(code);
}
