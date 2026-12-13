Real-time echo cancellation for Windows: it removes what your speakers play from your microphone and hands the cleaned microphone to Discord, Zoom, Teams, OBS and others as a virtual microphone.

## Install

1. Install [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) (free). It adds two devices: **CABLE Input** and **CABLE Output**.
2. Download the zip below, unzip it anywhere and keep the files together.
3. Run `rust-aec.exe`. It lives in the notification area (tray) with no window. Right-click the icon to pick your microphone and speakers.
4. In your app, set the microphone (input device) to **CABLE Output**.

Windows may show "Windows protected your PC" the first time, because the exe is not signed. Choose **More info**, then **Run anyway**.

## New in v0.4.1

- **Settings in the tray menu.** *Music removal* is one plain choice: Cleanest voice, Balanced, or Least music. *Advanced* holds the four tuning settings (suppression, filter length, mono or stereo reference, microphone delay) and a reset. A click applies at once and is saved; each menu title shows the value in use.
- **Longer filters.** `filter_blocks` now goes up to 150 (was 60), for rooms that ring longer.
- **Prebuilt download.** This zip; no Rust toolchain needed.
- The tray's *Help → GitHub* entry opens this repository.

Also in the zip: `rust-aec-bench.exe`, an offline bench that runs recorded audio through the same canceller and scores the result. It is not needed to use rust-aec. What it found so far is in [BENCH.md](https://github.com/HJ-zune/rust-aec/blob/v0.4.1/docs/rust-aec/BENCH.md).

## Credits

A fork of [DeviesVi/rust-aec](https://github.com/DeviesVi/rust-aec), built on [sonora](https://crates.io/crates/sonora) (WebRTC AEC3 in Rust). MIT licence.
