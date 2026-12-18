# rust-aec

<img src="resources/icon.svg" width="80" align="right" alt="rust-aec icon">

Echo cancellation for Windows that lets you talk on a microphone while your speakers play. rust-aec
removes what the speakers play from the microphone and offers the cleaned result as a virtual
microphone to Discord, Zoom, Teams, OBS or anything else.

It is built for the hard case: loud speakers, a microphone on the desk or on a boom, and a voice that
is quieter than the music by the time both reach the microphone.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/how-it-works-dark.svg">
  <img src="docs/images/how-it-works-light.svg" alt="The microphone hears your voice and the music. rust-aec takes what the speakers play out of it and sends just your voice to CABLE Output, which Discord, Zoom, Teams or OBS use as their microphone.">
</picture>

## Quick start

1. **Install [VB-Audio Virtual Cable](https://vb-audio.com/Cable/)** (free). It adds two devices,
   *CABLE Input* and *CABLE Output*.
2. **Download rust-aec** from the [Releases page](https://github.com/HJ-zune/rust-aec/releases).
   Unzip it anywhere and keep the files together. There is no installer.
3. **Run `rust-aec.exe`.** It has no window: it lives in the notification area (the tray).
   Right-click its icon to check the microphone and speakers it picked.
4. **In your app, choose *CABLE Output* as the microphone.**

Then right-click the tray icon and choose **Calibrate for this room...** once. It takes about two
minutes and finds the best settings for your room, speakers and voice.

> Windows may show "Windows protected your PC" the first time, because the exe is not signed.
> Choose **More info**, then **Run anyway**.

## The tray menu

| Entry | What it does |
|---|---|
| **Microphone** | The microphone to clean. Default: the first real microphone |
| **Speaker (Loopback)** | The speakers whose sound is removed. Default: the Windows default output |
| **Output (Cable)** | Where the cleaned microphone goes. Default: *CABLE Input* |
| **Music removal** | How hard leftover music is cut: *Cleanest voice*, *Balanced* or *Least music* |
| **Advanced** | The four settings behind it, one by one, and *Reset to defaults* |
| **Calibrate for this room...** | Tries every setting on your own room and voice and offers the best |
| **Start with Windows** | Start rust-aec when you sign in |
| **Help** | Links to VB-Cable and to this page |
| **Exit** | Stop rust-aec |

A change applies at once and is remembered. Each settings menu shows the choice in use in its title.
The microphone is only open while some program is listening to *CABLE Output*.

## Calibrate

No two rooms cancel alike, and comparing settings by ear while the music keeps changing is hard.
Calibrate measures instead. Right-click the tray icon and choose **Calibrate for this room...**; a
small window walks you through it in about a minute and a half.

<p>
  <img src="docs/images/calibrate-music.png" width="270" alt="Step 1: the window is recording the music, with a waveform and a countdown">
  <img src="docs/images/calibrate-voice.png" width="270" alt="Step 2: the window is ready to record the voice">
  <img src="docs/images/calibrate-result.png" width="270" alt="The result: music removed now and with the best setting, and two buttons">
</p>

1. **Play some music.** Put on a song at your usual volume. **Start** lights up once the window
   hears it. Stay quiet for 40 seconds while the waveform fills.
2. **Now your voice.** Pause the music. **Start** lights up once the speakers are silent. Talk for
   20 seconds from where you usually sit; counting out loud works.
3. **The result.** A few seconds later the window shows how much music the setting in use removes
   and how much the best one does. **Use this setting** switches to it; **Calibrate again** starts
   over. Closing the window changes nothing.

The window checks each recording as it is made. If the song ends early, something plays during
the voice step, the microphone is muted or no voice is heard, it says so and you repeat only that
step.

Behind the scenes the two recordings are added together, which is what the microphone hears when
you talk over music, except that now the music and the voice are known separately. Thirty settings
are run through the same canceller the live program uses, and each is scored on how much music it
removes and how much of your voice it costs.

The recordings and a report stay on your computer, in a `calibration` folder next to
`rust-aec.exe`. Nothing is sent anywhere. The report names the recommended settings, lists every
setting tried and gives the rule used to choose, so you can overrule it from the menu if your ears
disagree. Calibrate again after moving the microphone or the speakers.

## Settings

**Music removal** is the one to reach for first.

| Choice | Use it when |
|---|---|
| **Cleanest voice** | Your voice must stay untouched and a little leftover music is fine |
| **Balanced** (default) | The usual case |
| **Least music** | Your microphone is close to your mouth. With a distant microphone it cuts quiet speech |

**Advanced** holds the four settings as they are stored in `rust-aec.cfg` next to the exe:

| Menu | Key in `rust-aec.cfg` | Default | What it does |
|---|---|---|---|
| Suppression | `suppression` = `stock`, `light`, `minimal`, `off` | `light` | How hard the leftover is cut after the echo model has done its part. *Music removal* sets this |
| Filter length | `filter_blocks` = `13` to `150` | `60` (240 ms) | How much of the room's echo the model covers, 4 ms per block. Rooms that ring longer need more |
| Reference | `reference` = `mono`, `stereo` | `mono` | `stereo` models each speaker on its own. It can remove more of wide stereo music and can cost more voice |
| Microphone delay | `mic_delay_ms` = `0` to `100` | `40` | Holds the microphone back so the speakers' signal always arrives first. It only has to be large enough |

The file can be edited by hand; restart rust-aec afterwards. Deleting it resets everything.

## Checking that it works

Run `rust-aec.exe --verbose`. A console window opens and prints a line every two seconds:

- `mic_peak` and `out_peak`: the microphone before and after. With music playing and nobody
  talking, `out_peak` should be far below `mic_peak`.
- `ref_ms`: normally 20.
- `trims`: rising by more than a few per second means the speakers and the microphone run on
  clocks that differ a lot, which limits what can be removed.
- `resyncs`: should stay flat.

Ctrl+C in that window exits rust-aec.

## Troubleshooting

| Problem | Try |
|---|---|
| The other side still hears the music | Check that the app's microphone is *CABLE Output*, and that **Speaker (Loopback)** is the device actually playing |
| My voice sounds dull or drops out | **Music removal → Cleanest voice**, or run **Calibrate** |
| Too much music left | Run **Calibrate**. By hand: a longer **Filter length**, then **Music removal → Balanced** |
| A menu shows "No devices found" | Wait a moment and open the menu again; the lists refresh each time. Locking and unlocking Windows also refreshes them |
| No tray icon | Look in the tray's overflow (the ^ arrow). `--verbose` shows whether it is running |
| It works over Remote Desktop but not at the desk, or the other way round | Lock and unlock Windows: rust-aec then looks for devices again |

## Command line

```
rust-aec.exe [--verbose] [mic_name] [speaker_name] [output_name]
```

Each name is optional and matches any part of a device's name, ignoring case:
`rust-aec.exe "Realtek" "Speakers" "CABLE Input"`. Without a name, rust-aec uses the last choice
from the tray, then its own pick, and otherwise waits for the device to appear.

## The bench

The zip also holds `rust-aec-bench.exe`, an offline tool that runs recordings through the same
canceller and scores the result. It is not needed to use rust-aec.

```
rust-aec-bench calibrate --dir calibration       # score every setting on a saved calibration
rust-aec-bench run --ref ref.wav --mic mic.wav --out clean.wav
rust-aec-bench sweep                              # the settings table on synthetic rooms
```

What it has found so far, with tables, is in [docs/rust-aec/BENCH.md](docs/rust-aec/BENCH.md).

## Build from source

```
cargo build --release
```

Needs the Rust toolchain on Windows. The exe lands in `target/release/`. The tests and the bench
also build on Linux and macOS: `cargo test`. How the code is laid out is in
[docs/rust-aec/ARCHITECTURE.md](docs/rust-aec/ARCHITECTURE.md).

## Good to know

- Windows 10 or 11.
- The cleaned microphone is about 60 ms behind the real one (the microphone delay plus the
  canceller).
- VB-Cable is a separate download from VB-Audio. rust-aec does not include it.

## Credits and licence

A fork of [DeviesVi/rust-aec](https://github.com/DeviesVi/rust-aec), which built the tray app and
the audio pipeline. The canceller is [sonora](https://crates.io/crates/sonora), a Rust port of
WebRTC's AEC3. This fork adds the settings for distant microphones, the bench, the tray settings
and Calibrate.

MIT licence: see [LICENSE](LICENSE). sonora is BSD-3-Clause; its notice and those of the other
libraries inside the programs are in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
