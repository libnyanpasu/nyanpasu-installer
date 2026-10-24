//! Offline installer packaging CLI.

use clap::{Parser, Subcommand};
use nyanpasu_bundler::{PackArgs, pack};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Pack a precompiled Tauri application and bare installer stub.
    Pack(PackArgs),
}

fn main() -> snafu::Report<nyanpasu_bundler::pack::Error> {
    snafu::Report::capture(|| {
        let Cli {
            command: Command::Pack(args),
        } = Cli::parse();
        let output = pack(&args)?;
        println!("{}", output.setup.display());
        if let Some(requirement) = output.manifest.vc_runtime {
            println!(
                "VC++ requirement: {} ({})",
                requirement.minimum,
                requirement.architecture.label()
            );
        }
        if let Some(zip) = output.updater_zip {
            println!("{}", zip.display());
        }
        Ok(())
    })
}
