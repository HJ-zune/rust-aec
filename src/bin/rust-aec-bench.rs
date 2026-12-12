// rust-aec-bench: console front end of the offline bench. Works on any OS.
//
// This file only dispatches subcommands; parsing and processing live in the
// library (rust_aec::bench). To add a subcommand, write its `cmd_*` function
// and add one arm to `dispatch`.

use std::process::ExitCode;

use anyhow::{Result, bail};
use rust_aec::bench::offline::{self, cli};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            eprintln!("Run `rust-aec-bench --help` for usage.");
            ExitCode::from(2)
        }
    }
}

fn wants_help(args: &[String]) -> bool {
    args.iter().any(|a| a == "--help" || a == "-h")
}

fn dispatch(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        None | Some("--help" | "-h" | "help") => {
            print!("{}", cli::USAGE);
            Ok(())
        }
        Some("run") => cmd_run(&args[1..]),
        Some(other) => bail!("unknown subcommand '{other}'"),
    }
}

/// `run`: reference WAV + microphone WAV in, cleaned WAV out.
fn cmd_run(args: &[String]) -> Result<()> {
    if wants_help(args) {
        print!("{}", cli::USAGE);
        return Ok(());
    }
    let run = cli::parse_run_args(args)?;
    let tuning = run.tuning.resolve()?;
    let report = offline::process_files(&run.reference, &run.mic, &run.out, tuning)?;
    print!("{}", cli::run_summary(&run, &report));
    Ok(())
}
