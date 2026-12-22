//! Binary entrypoint for `arcd`.

use std::process::ExitCode;

use arcd::cli::{CliAction, parse_args, usage_text};
use tracing::error;
use tracing_subscriber::EnvFilter;

#[cfg(all(target_os = "linux", target_env = "musl"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> ExitCode {
    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter)
        .with_writer(std::io::stderr)
        .try_init();

    // nosemgrep: rust.lang.security.args.args
    let action = match parse_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(err) => {
            eprintln!("arcd: {err}");
            eprintln!("{}", usage_text());
            return ExitCode::from(2);
        }
    };

    match action {
        CliAction::Version => {
            println!("arcd {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        CliAction::Help => {
            println!("{}", usage_text());
            ExitCode::SUCCESS
        }
        CliAction::Run(opts) => match arcd::run_daemon(opts.into()).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                error!(error = %err, "arcd exited with error");
                eprintln!("arcd: {err:#}");
                ExitCode::FAILURE
            }
        },
    }
}
