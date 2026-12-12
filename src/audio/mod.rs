// PCM helpers are platform-neutral; the WASAPI modules are Windows-only.
pub mod pcm;

#[cfg(windows)]
pub mod capture;
#[cfg(windows)]
pub mod device;
#[cfg(windows)]
pub mod loopback;
#[cfg(windows)]
pub mod render;
#[cfg(windows)]
pub mod session_monitor;
