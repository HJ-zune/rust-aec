# How rust-aec is built

Technical notes for people reading or changing the code. For using rust-aec, see the
[README](../../README.md). For agents working in this repository, see [AGENTS.md](../../AGENTS.md).

## Source layout

```
src/
  lib.rs               # Library root: platform-neutral modules build on any OS
  main.rs              # CLI parsing, device selection, tray + engine startup (Windows)
  engine.rs            # AEC processing loop + audio thread management (Windows)
  tray.rs              # Win32 system tray icon and context menus (Windows)
  settings_menu.rs     # What the tray's settings menus show and what a click does
  calibrate.rs         # Calibrate: recorder, scene from two takes, scoring, the pick
  calibrate_ui.rs      # Calibrate's guided message boxes (Windows)
  config.rs            # rust-aec.cfg: device selections and tuning keys
  wav.rs, dsp.rs       # WAV files, FFT, convolution
  bench/               # Offline bench: offline run, meter, room model, sweep
  bin/rust-aec-bench.rs  # The bench as a command-line tool
  autostart.rs         # Windows registry autostart (HKCU Run key)
  audio/
    device.rs          # WASAPI device enumeration, cable filtering
    capture.rs         # Microphone capture thread
    loopback.rs        # Speaker loopback capture thread
    pcm.rs             # Reusable PCM conversion/resampling scratch helpers
    render.rs          # Clean audio output thread (writes to virtual cable)
    session_monitor.rs # WASAPI session callbacks → Resume/Pause mic on demand
  align.rs             # Reference alignment, drift trimming, mic delay line
  aec/
    mod.rs             # AEC processor (sonora WebRTC AEC3) + tuning + per-frame pipeline
  sync/
    mod.rs             # Lock-free ring buffers for inter-thread audio
build.rs               # Embeds app.ico via Windows resource compiler
resources/
  icon.svg             # Application icon (source SVG)
  app.ico              # Application icon (compiled from icon.svg)
  app.rc               # Windows resource script
vendor/
  sonora-aec3/         # Patched fork of sonora-aec3 (off-by-one fix in adaptive_fir_filter.rs,
                       # default-config override hook in config.rs)
```

## Technical Details

| Property | Value |
|---|---|
| Audio API | WASAPI (Windows Audio Session API) |
| AEC Engine | [sonora](https://crates.io/crates/sonora) — pure Rust WebRTC AEC3 |
| Sample rate | 48 kHz |
| Frame size | 480 samples (10ms) |
| Channels | Mono (downmixed internally) |
| Format support | f32 and i16 PCM |
| Buffer size | 200ms ring buffers |
| Added voice latency | ~50 ms (40 ms microphone delay + ~10 ms filter bank) |
| Rust edition | 2024 |

### Architecture

```
Main thread:       Win32 message pump + system tray icon
Session monitor:   WASAPI session callbacks → Resume/Pause commands
Engine thread:     AEC processing loop
  loopback-capture:  speaker capture → reference buffer   ┐
  render:            output buffer → virtual cable        ├─ ref pipeline stays warm across Pause
  mic-capture:       microphone → mic buffer              ┘   mic still stops on Pause
```

Commands flow from the tray to the engine via a crossbeam channel (`SetMicDevice`, `SetSpeakerDevice`, `SetOutputDevice`, `RefreshDevices`, `Shutdown`). Device changes trigger a full pipeline restart. `RefreshDevices` is sent automatically on Windows session unlock and console connect events (via `WTSRegisterSessionNotification`).

The session monitor resolves the `PKEY_Device_ContainerId` of the configured output device (CABLE Input) at startup — a GUID shared by all endpoints of the same virtual audio device. It registers `IAudioSessionNotification` only on the matching capture endpoint (CABLE Output), ignoring all unrelated microphones and webcams. Existing and newly created session callbacks are deduplicated by session-instance ID, and expired/disconnected callback keepers are pruned so long recording-session churn does not grow memory usage over time. When any external program opens CABLE Output for recording, the callback fires instantly (~0 ms), the engine resumes AEC processing and starts mic capture if needed. When all recording sessions end, the microphone is released immediately while the reference pipeline stays warm; the paused render thread writes silence via `AUDCLNT_BUFFERFLAGS_SILENT`, loopback discards data, and the engine blocks on the next command instead of polling.

Since v0.4.1 the tray also sends `ReloadTuning` (a settings change) and `Record` (a calibrate take).

## Checks

- `scripts/quick.sh`: unit tests and a scan that no private audio, secret or unexpected workflow file
  is committed.
- `scripts/full.sh`: every test, the whole bench, and the tables in [BENCH.md](BENCH.md) regenerated.
- `.github/workflows/windows.yml`: builds and tests on Windows when the Windows build is affected, and
  drafts a Release for a new version.
