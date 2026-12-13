# rust-aec

<img src="resources/icon.svg" width="80" align="right" alt="rust-aec icon">

Real-time Acoustic Echo Cancellation for Windows. Removes speaker echo from your microphone and outputs clean audio to a virtual microphone that other apps (Discord, Zoom, Teams, OBS) can use.

Runs as a **system tray application** with a notification area icon for device selection.

## How It Works

```
Physical Mic ──► [AEC Engine] ──► CABLE Input (virtual speaker)
Speaker Output ──► [reference] ──┘        │
                                          ▼
                                   CABLE Output  ◄── Discord / Zoom / Teams / OBS
                                   (virtual mic)
```

1. Captures your microphone and speaker output simultaneously.
2. Runs WebRTC AEC3 echo cancellation to remove the speaker signal from the mic.
3. Writes the clean audio to the CABLE Input virtual device.
4. Other apps select CABLE Output as their microphone input.

## Requirements

- Windows 10/11
- Rust toolchain (`cargo`), only if you build from source
- A virtual audio cable driver (see [Setup](#setup))

## Setup

### 1. Install a Virtual Audio Cable

Install [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) (free).

It creates two Windows audio devices:
- **CABLE Input** — a virtual speaker (rust-aec writes clean audio here)
- **CABLE Output** — a virtual microphone (your apps read from here)

### 2. Get rust-aec

Download the latest zip from the [Releases page](https://github.com/HJ-zune/rust-aec/releases), unzip it
anywhere, and keep the files together. No installer and no Rust toolchain needed.

Windows may show "Windows protected your PC" the first time, because the exe is not signed. Choose
**More info**, then **Run anyway**.

To build it yourself instead: `cargo build --release` (the exe lands in `target/release/`).

### 3. Run

Double-click `rust-aec.exe`. It runs as a tray icon with no window.

```sh
# Verbose mode — opens a dedicated console window with diagnostics
rust-aec.exe --verbose
```

The program starts immediately even if no devices are detected (e.g. when launched at startup before audio drivers are ready, or via Remote Desktop). It waits silently and starts the AEC pipeline automatically when all required devices become available — on session unlock or physical console login.

Device selections made via the tray menu are saved to `rust-aec.cfg` (next to the executable) and restored on the next launch.

### 4. Set the Virtual Mic in Your App

In Discord, Zoom, Teams, OBS, or any app:

- Go to **audio / voice settings**
- Set **Input Device** (microphone) to **CABLE Output**

Your app now receives echo-cancelled audio.

## Usage

```
rust-aec.exe [--verbose] [mic_name] [speaker_name] [output_name]
```

### Flags

| Flag | Description |
|---|---|
| `--verbose`, `-v` | Open a dedicated console window for diagnostic output (device lists, buffer levels, peak levels every 2s). Ctrl+C in that window exits the app. |

### Positional Arguments

All positional arguments are optional. Each is a case-insensitive substring matched against the device's friendly name. If an argument is omitted, the last saved choice from `rust-aec.cfg` is used (if the device is still present), then auto-detection, then wait.

| Argument | Default | Example |
|---|---|---|
| `mic_name` | First real (non-cable) microphone | `"Realtek"` |
| `speaker_name` | Windows default speakers | `"Speakers"` |
| `output_name` | Device with "cable input" in name | `"CABLE Input"` |

**Examples:**

```sh
# Use all defaults (auto-detect everything, tray icon only)
rust-aec.exe

# Verbose mode with all defaults
rust-aec.exe --verbose

# Specify microphone only
rust-aec.exe "Realtek Microphone"

# Specify all three devices with verbose output
rust-aec.exe --verbose "Realtek" "Speakers (Realtek)" "CABLE Input"
```

## System Tray

The application runs in the Windows notification area (system tray). Right-click the tray icon to:

- **Microphone** — Select which capture device to use (radio-button selection; shows "No devices found" if none are active)
- **Speaker (Loopback)** — Select which render device to capture system audio from
- **Output (Cable)** — Select which render device to write clean audio to (typically CABLE Input)
- **Music removal** — How hard leftover music is cut: *Cleanest voice*, *Balanced*, or *Least music* (which can cut quiet speech). The menu title shows the choice in use
- **Advanced** — The four tuning settings one by one (suppression, filter length, mono or stereo reference, microphone delay) and *Reset to defaults*. See [Far-field tuning](#far-field-tuning-speakers--distant-microphone)
- **Start with Windows** — Toggle automatic startup (adds/removes a registry entry in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`)
- **Exit** — Stop the AEC engine and quit

Device and settings changes take effect immediately — the audio pipeline restarts with the new choice. Device lists are refreshed each time the menu is opened. **Selections are saved to `rust-aec.cfg`** next to the executable and restored on the next launch.

### Remote Desktop & Startup Behaviour

- When launched with no audio devices available (e.g. Remote Desktop, early autostart), the app starts silently with a tray icon and waits.
- On **session unlock** or **physical console login**, it re-enumerates devices and starts the pipeline automatically.
- No error dialogs or crashes — the app is always running and ready.

## Project Structure

```
src/
  main.rs              # CLI parsing, device selection, tray + engine startup
  engine.rs            # AEC processing loop + audio thread management
  tray.rs              # Win32 system tray icon and context menus
  config.rs            # Load/save device selections to rust-aec.cfg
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

## Config File

Device selections are automatically saved to `rust-aec.cfg` in the same directory as the executable whenever you change a device from the tray menu. On the next launch the saved IDs are restored (if the devices are still present), falling back to auto-detection otherwise.

```ini
mic=<WASAPI endpoint ID>
speaker=<WASAPI endpoint ID>
output=<WASAPI endpoint ID>
```

Priority order: **CLI argument > saved config > auto-detect > wait**.

You can delete `rust-aec.cfg` to reset all devices to auto-detect.

## Far-field tuning (speakers + distant microphone)

The stock WebRTC AEC3 settings assume a microphone close to the mouth. With
loud speakers and a microphone that is as far from you as from the speakers,
your voice can be 10-20 dB *quieter* than the echo at the microphone, and the
stock suppressor then gates the talker along with the music. This fork changes
the defaults for that situation and makes them adjustable.

Set them from the tray menu (**Music removal** for the suppression level,
**Advanced** for all four): a click applies at once and is saved. They are
stored as lines in `rust-aec.cfg` (next to the executable), which can also be
edited by hand, followed by a restart. They survive device changes made from
the tray menu.

| Key | Values | Default | What it does |
|---|---|---|---|
| `suppression` | `stock`, `light`, `minimal`, `off` | `light` | How hard the non-linear stage may cut what the linear filter leaves. `stock` is the original behaviour. Go towards `off` if your voice still drops out; go towards `stock` if too much music is left. |
| `reference` | `mono`, `stereo` | `mono` | `stereo` models each speaker separately. It removes more music but, in simulation, cut more speech too; try it once `suppression` is settled. |
| `filter_blocks` | `13`-`150` | `25` | Length of the linear echo model, 4 ms of room per block. Longer covers more reverb but copes worse with clock drift between the DAC and the microphone. In the bench (`docs/rust-aec/BENCH.md`) 60 to 100 blocks removed far more steady noise than 25 in a room with a half-second decay, and made no difference on song-like music. |
| `mic_delay_ms` | `0`-`100` | `40` | Fixed microphone delay so the speaker reference always arrives before its echo. Adds the same latency to your voice. |

Other changes in this fork:

- **Reference alignment.** Reference audio queued while the microphone was
  opening is dropped, a 20 ms cushion absorbs packet jitter, and clock drift
  between devices is corrected one sample at a time instead of in 10 ms slips.
- **No bypass.** Frames always pass through the canceller (with a silent
  reference when nothing is playing), so the signal path and its latency never
  change mid-stream.
- **Stereo loopback capture**, so `reference=stereo` is possible.

`--verbose` now prints `ref_ms` (reference queued behind the current frame,
normally 20), `trims` (single-sample drift corrections so far) and `resyncs`
(hard realignments). `trims` rising by more than a few per second means the
DAC and microphone clocks differ a lot, which limits how much the linear
filter can remove.

## Troubleshooting

**No tray menu submenus show a device**
- The cable or mic drivers may not have initialised yet. Wait a moment and right-click again — the list refreshes each time.
- Alternatively, lock and unlock the session to trigger an automatic device refresh.

**No echo cancellation effect**
- Make sure the correct speaker device is selected under **Speaker (Loopback)** — it must be the device actually playing audio.
- Make sure **Output (Cable)** is set to **CABLE Input**.

**Other app still hears echo**
- Confirm the app's input device is set to **CABLE Output**, not your physical microphone.

**Tray icon not visible**
- Check the Windows notification area overflow (click the ^ arrow in the taskbar).
- Run with `--verbose` to see console output and verify the program is running.

**Works via Remote Desktop but not physically (or vice versa)**
- Lock and unlock the session — this triggers a device refresh and restarts the pipeline.
