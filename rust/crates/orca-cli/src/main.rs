//! Native Rust `orca` CLI generated from `src/cli/specs` (T80).

mod cli_tree;
mod commands;
mod error;
mod generated_specs;
mod transport;

use std::process::ExitCode;

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().collect();
    let json_hint = raw_args.iter().any(|a| a == "--json");

    let matches = match cli_tree::build_root_command().try_get_matches_from(&raw_args) {
        Ok(m) => m,
        Err(err) => {
            use clap::error::ErrorKind;
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) {
                let _ = err.print();
                return ExitCode::SUCCESS;
            }
            if json_hint {
                error::CliError::new("invalid_argument", err.to_string().trim()).report(true);
            } else {
                let _ = err.print();
            }
            return ExitCode::from(1);
        }
    };

    let mut invocation = cli_tree::extract_invocation(&matches);
    if !invocation.known && json_hint {
        // Clap stops parsing global flags once an external/unknown subcommand starts.
        invocation.json = true;
    }
    commands::dispatch(&invocation)
}
