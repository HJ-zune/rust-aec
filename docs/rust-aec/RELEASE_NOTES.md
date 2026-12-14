Echo cancellation for Windows that lets you talk on a microphone while your speakers play. rust-aec removes what the speakers play from the microphone and offers the cleaned result as a virtual microphone to Discord, Zoom, Teams, OBS and others.

## Install

1. Install [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) (free). It adds two devices: **CABLE Input** and **CABLE Output**.
2. Download the zip below, unzip it anywhere and keep the files together.
3. Run `rust-aec.exe`. It lives in the notification area (tray) with no window. Right-click the icon to check the microphone and speakers it picked.
4. In your app, set the microphone to **CABLE Output**.
5. Right-click the icon and choose **Calibrate for this room...** once.

Windows may show "Windows protected your PC" the first time, because the exe is not signed. Choose **More info**, then **Run anyway**.

Updating: exit rust-aec from the tray, replace `rust-aec.exe`, start it again. Your `rust-aec.cfg` is kept.

## New in v0.5.1

**Calibrate has a window of its own.** In v0.5.0 it was a row of message boxes that gave no sign a recording was running. Now:

- You see the microphone's level live, a waveform filling up during each recording, and a countdown.
- **Start** only lights up when the step can work: when music is really playing for step 1, and when the speakers are really silent for step 2.
- Each recording is checked as it is made. If it cannot be used (the music stopped, something played during the voice step, no voice was heard, the microphone is muted), the window says why at once and only that step is repeated.
- The result is two bars (music removed now, and with the best setting) and two buttons: **Use this setting** and **Calibrate again**. Closing the window changes nothing.
- The report in the `calibration` folder now names the recommended settings as tray menu choices and as `rust-aec.cfg` keys.

Nothing else changed: the canceller, the defaults and your settings are the same as in v0.5.0.

## In v0.5.0

- **Calibrate for this room.** A tray entry. It records 40 seconds of your music while you stay quiet and 20 seconds of your voice with the speakers silent, adds the two in software, tries 30 settings on the result and offers the best one. The recordings and a full report stay on your computer in a `calibration` folder next to the exe.
- **Longer default filter.** The default filter length is 240 ms (was 100 ms). It removes far more of steady sound in rooms that ring, and was preferred by ear on real music.
- **Settings in the tray** (since v0.4.1). *Music removal*: Cleanest voice, Balanced, Least music. *Advanced*: the four settings one by one, and a reset.

Also in the zip: `rust-aec-bench.exe`, an offline bench that runs recordings through the same canceller and scores them, including `rust-aec-bench calibrate --dir calibration` for a saved calibration. It is not needed to use rust-aec. What the bench has found is in [BENCH.md](https://github.com/HJ-zune/rust-aec/blob/v0.5.1/docs/rust-aec/BENCH.md).

## Known limits

- Loud passages can still leak a little: speakers that distort at peaks cannot be modelled by any setting.
- The Calibrate window is drawn by the program itself, so screen readers cannot read it.

## Credits

A fork of [DeviesVi/rust-aec](https://github.com/DeviesVi/rust-aec), built on [sonora](https://crates.io/crates/sonora) (WebRTC AEC3 in Rust). MIT licence.
