// The guided Calibrate flow: message boxes around two recordings and the
// analysis in calibrate.rs.
//
// Runs on its own thread so the tray stays responsive. It talks to the
// engine only through commands: `Record` for the two takes, and
// `ReloadTuning` if the person accepts the result.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Sender, bounded};
use windows::Win32::UI::WindowsAndMessaging::{
    IDOK, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_OKCANCEL, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
    MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::core::PCWSTR;

use crate::calibrate::{self, Take, text};
use crate::config;
use crate::engine::EngineCommand;

/// One calibration at a time.
static RUNNING: AtomicBool = AtomicBool::new(false);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Show a message box on top of other windows and return the button pressed.
fn message(body: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let body = wide(body);
    let title = wide(text::TITLE);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            style | MB_SETFOREGROUND | MB_TOPMOST,
        )
    }
}

/// Ask the engine for a take and wait for it.
fn record(cmd_tx: &Sender<EngineCommand>, seconds: f64) -> Result<Take, String> {
    let (reply, take) = bounded(1);
    cmd_tx
        .send(EngineCommand::Record { seconds, reply })
        .map_err(|_| "rust-aec is shutting down".to_string())?;
    // The engine gives up by itself 15 s after the take should be full;
    // this only guards against an engine that never answers.
    match take.recv_timeout(Duration::from_secs_f64(seconds + 30.0)) {
        Ok(result) => result,
        Err(_) => Err("the recording did not finish".to_string()),
    }
}

/// Start the guided flow unless one is already running.
pub fn start(cmd_tx: Sender<EngineCommand>) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        message(text::ALREADY_RUNNING, MB_OK | MB_ICONINFORMATION);
        return;
    }
    let spawned = thread::Builder::new().name("calibrate".into()).spawn(move || {
        run(&cmd_tx);
        RUNNING.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

fn run(cmd_tx: &Sender<EngineCommand>) {
    // Step 1: music playing, person silent.
    if message(text::STEP_MUSIC, MB_OKCANCEL | MB_ICONINFORMATION) != IDOK {
        return;
    }
    let music = match record(cmd_tx, calibrate::MUSIC_SECONDS) {
        Ok(take) => take,
        Err(reason) => {
            message(&text::failed(&reason), MB_OK | MB_ICONERROR);
            return;
        }
    };

    // Step 2: speakers silent, person talking.
    if message(text::STEP_VOICE, MB_OKCANCEL | MB_ICONINFORMATION) != IDOK {
        return;
    }
    let voice = match record(cmd_tx, calibrate::VOICE_SECONDS) {
        Ok(take) => take,
        Err(reason) => {
            message(&text::failed(&reason), MB_OK | MB_ICONERROR);
            return;
        }
    };

    // Keep the takes: they can be replayed with rust-aec-bench calibrate.
    let folder: Option<PathBuf> = config::exe_dir().map(|dir| dir.join(calibrate::FOLDER));
    if let Some(folder) = &folder {
        let _ = calibrate::save_takes(folder, &music, &voice);
    }

    // The analysis runs while the "working" message is on screen; the
    // result follows whether or not that message was closed.
    let current = config::load_tuning();
    // Half the cores: the live engine keeps running next to the analysis.
    let threads = thread::available_parallelism().map_or(1, |n| n.get() / 2).max(1);
    let analysis = thread::spawn(move || {
        calibrate::analyse(&music, &voice, &calibrate::Options { current, threads }, &|_, _| {})
    });
    message(text::WORKING, MB_OK | MB_ICONINFORMATION);
    let outcome = match analysis.join() {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(e)) => {
            message(&text::failed(&format!("{e:#}")), MB_OK | MB_ICONERROR);
            return;
        }
        Err(_) => {
            message(&text::failed("the analysis stopped unexpectedly"), MB_OK | MB_ICONERROR);
            return;
        }
    };

    let mut saved_note = "";
    if let Some(folder) = &folder {
        if std::fs::write(folder.join(calibrate::REPORT_FILE), outcome.report()).is_ok() {
            saved_note = text::SAVED_NOTE;
        }
    }

    let summary = outcome.summary();
    if outcome.already_best() {
        message(&format!("{summary}\n{saved_note}"), MB_OK | MB_ICONINFORMATION);
        return;
    }
    let question = format!("{summary}\n{}\n\n{saved_note}", text::APPLY_QUESTION);
    if message(&question, MB_YESNO | MB_ICONINFORMATION) == IDYES {
        config::save_tuning(outcome.best.measured.tuning);
        let _ = cmd_tx.send(EngineCommand::ReloadTuning);
    } else {
        message(text::KEPT, MB_OK | MB_ICONINFORMATION);
    }
}
