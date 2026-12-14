// rust-aec-bench: console front end of the offline bench. Works on any OS.
//
// This file only dispatches subcommands; parsing and processing live in the
// library (rust_aec::bench). To add a subcommand, write its `cmd_*` function
// and add one arm to `dispatch`.

use std::process::ExitCode;

use anyhow::{Result, bail};
use rust_aec::bench::offline::{self, cli};
use rust_aec::bench::sweep;
use rust_aec::calibrate;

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
        Some("sweep") => cmd_sweep(&args[1..]),
        Some("make") => cmd_make(&args[1..]),
        Some("calibrate") => cmd_calibrate(&args[1..]),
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

/// `sweep`: the tuning sweep; tables to stdout or into a markdown file.
fn cmd_sweep(args: &[String]) -> Result<()> {
    if wants_help(args) {
        print!("{}", cli::USAGE);
        return Ok(());
    }
    let parsed = sweep::parse_sweep_args(args)?;
    let output = sweep::run_sweep(&parsed, &|line| eprintln!("{line}"))?;
    match &parsed.out {
        Some(path) => {
            // A missing file starts empty; any other read error must not
            // lead to the document being overwritten.
            let doc = match std::fs::read_to_string(path) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => bail!("reading {}: {e}", path.display()),
            };
            std::fs::write(path, sweep::update_document(&doc, &output))?;
            println!("tables written to {}", path.display());
            // Tables from private recordings stay with the recordings.
            if let (Some(text), Some(dir)) = (sweep::private_document(&output), rust_aec::bench::room::private_dir()) {
                let private = dir.join(sweep::PRIVATE_DOCUMENT);
                std::fs::write(&private, text)?;
                println!("private tables written to {}", private.display());
            }
        }
        None => {
            for text in [&output.synthetic, &output.private].into_iter().flatten() {
                println!("{text}");
            }
        }
    }
    if let Some(path) = &parsed.csv {
        std::fs::write(path, &output.csv)?;
        println!("every figure written to {}", path.display());
    }
    Ok(())
}

/// `make`: write one bench scene as WAV files for listening.
fn cmd_make(args: &[String]) -> Result<()> {
    if wants_help(args) {
        print!("{}", cli::USAGE);
        return Ok(());
    }
    let parsed = sweep::parse_make_args(args)?;
    let (def, files) = sweep::make_scene(&parsed)?;
    println!("{}\n{}", def.title, def.note);
    for file in files {
        println!("  {}", file.display());
    }
    Ok(())
}

/// `calibrate`: the tray's Calibrate analysis, run on the WAV files of a
/// calibration folder.
fn cmd_calibrate(args: &[String]) -> Result<()> {
    if wants_help(args) {
        print!("{}", cli::USAGE);
        return Ok(());
    }
    let parsed = calibrate::parse_cli_args(args)?;
    let (music, voice) = calibrate::load_takes(&parsed.dir)?;
    let opts = calibrate::Options { current: parsed.current, threads: parsed.threads };
    let outcome = calibrate::analyse(&music, &voice, &opts, &|done, total| {
        if done % 5 == 0 || done == total {
            eprintln!("  {done} of {total} settings");
        }
    })?;
    let report = outcome.report();
    print!("{report}");
    if let Some(path) = &parsed.report {
        std::fs::write(path, &report)?;
    }
    Ok(())
}
