//! `obdkit`: read-only vehicle diagnostics from the command line. See `docs/cli.md`.

use std::process::ExitCode;

fn main() -> ExitCode {
    // Everything is in the library. Nothing is opened until the arguments parse.
    ExitCode::from(obdkit_cli::run(
        std::env::args_os().skip(1),
        &obdkit_cli::session::Env::of_process(),
        obdkit_cli::open_adapter,
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    ))
}
