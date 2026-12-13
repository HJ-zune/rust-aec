// rust-aec library.
//
// The platform-neutral core (echo canceller wrapper, reference alignment,
// config parsing, ring buffers, PCM helpers) builds and tests on any OS, so
// the bench and the unit tests run on Linux and macOS as well as Windows.
//
// Everything that talks to Windows (WASAPI threads, the engine that owns
// them, the tray icon, autostart) is compiled only on Windows.

pub mod aec;
pub mod align;
pub mod audio;
pub mod bench;
pub mod calibrate;
pub mod config;
pub mod dsp;
pub mod settings_menu;
pub mod sync;
pub mod wav;

#[cfg(windows)]
pub mod autostart;
#[cfg(windows)]
pub mod calibrate_ui;
#[cfg(windows)]
pub mod engine;
#[cfg(windows)]
pub mod tray;
