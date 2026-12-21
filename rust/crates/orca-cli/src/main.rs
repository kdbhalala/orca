//! Orca command-line interface.

use clap::Parser;

#[derive(Debug, Parser)]
#[command(name = "orca", version, about = "Orca CLI")]
struct Cli {}

fn main() {
    let _cli = Cli::parse();
}
