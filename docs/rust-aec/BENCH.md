# Bench results

What the echo canceller does at different settings, measured offline. The tables at the end are
generated; the text before them is written by hand and explains what they show.

Regenerate with `scripts/full.sh` (or `rust-aec-bench sweep --out docs/rust-aec/BENCH.md`). Only the
tables between the marker comments are replaced. The private tables are rewritten only on a machine
that has the recordings in `testdata/private/`.

## How a row is made

1. A scene is built: music played through a room into the microphone, a talker, and a noise floor, all
   at known levels. The scene keeps the echo, the voice and the noise as separate tracks.
2. The reference and the microphone go through the same per-frame pipeline as the live engine, with
   the row's settings.
3. The meter compares the cleaned output with the separate tracks.

Timeline of every scene: 1 s silence, 30 s music only, 20 s music and talker, 6 s talker only, 12 s
music only. Levels follow the owner's measurements: voice -35 dBFS while talking, noise floor -57 dBFS
(mostly below 40 Hz), pink noise at -12 dBFS from the left speaker arriving at -31 dBFS. The music
level is set so the voice sits 4 dB under the echo (10 dB under in the "louder music" scenes).

## How to read the columns

| Column | Meaning | Better is |
|---|---|---|
| Blocks, Covers | `filter_blocks` and the length of room it models (4 ms per block) | |
| Suppression, Mic delay, Reference | `suppression`, `mic_delay_ms`, `reference` | |
| Echo removed, music only | How much quieter the music is in the output while nobody talks, measured from 150 Hz to 8 kHz over the second half of the music-only time. "(noise limit)" means it reached what the noise floor allows | higher |
| Time to settle | Seconds until the echo removal stays within 3 dB of its final figure. "at once" means it was at its final figure from the start, whether that figure is large or small | lower, read with the column before |
| Echo removed, last music stretch | The same over the whole last music stretch: after the talker has spoken and, in the "moves" scenes, after the room changed | higher |
| Voice kept | Energy of the voice that came through while music played, against what went in. 0 is all of it | closer to 0 |
| Voice kept above 1.3 kHz | The same for the upper part of the voice. Well below "Voice kept" means a muffled voice | closer to 0 |
| Voice steadiness | How steady the voice's level stays from moment to moment (a signal-to-distortion ratio). Low means pumping and gating | higher |
| Voice dropped | Share of the voice cut by more than 10 dB: the dropped words | lower |
| Echo removed while talking | Music removed while the talker speaks. A cautious figure: noise and voice damage count as leftover music | higher |

The bold row is the current default. The first row of each scene runs with a silent reference: the
canceller has nothing to cancel with, so it shows what the pipeline does on its own (nothing in this
band, and the voice comes through whole).

## What the tables say

Row references are "scene: blocks / suppression / mic delay / reference".

1. **On steady noise the filter length is the big lever.** Pink noise, linear filter only
   (`suppression=off`), echo removed while only the noise plays:

   | Blocks | Covers | Synthetic room | Measured room |
   |---|---|---|---|
   | 13 | 52 ms | 5.9 dB | 8.0 dB |
   | 25 (default until v0.5.0) | 100 ms | 11.6 dB | 12.7 dB |
   | 60 (default since v0.5.0) | 240 ms | 32.6 dB | 39.0 dB |
   | 100 | 400 ms | 42.3 dB | 43.0 dB |
   | 150 | 600 ms | 44.1 dB | 43.3 dB |

   The noise floor allows about 44 dB. 100 blocks get there with the linear filter alone; 150 add
   nothing. While the talker speaks, 60 blocks remove 17 to 19 dB where 25 remove 11 to 12 (pink
   scenes, `minimal`).

2. **On the song-like mix the filter length does nothing.** Same rooms, same levels, linear filter
   only: about 11 dB when both speakers play the same signal, about 7 to 8 dB on the stereo mix, for
   every length from 13 to 150 blocks (synthetic 7.2 to 5.4 dB, measured room 8.1 to 7.5 dB: slightly
   worse as the filter grows). Something other than the filter's length holds it back.

3. **Likely cause: the canceller's own delay estimate does not hold still on music.** In a
   diagnostic run the delay it reported stayed at 36 ms on pink noise and moved between 20 and 36 ms
   on the mix (with single readings of 0, 68 and 116 ms). Each move re-aligns the filter, so it never
   finishes learning. A repeating log sweep was hardly cancelled at all (about 1 dB) although its
   delay reading was steady, so notes and tones are also hard for the filter itself. Three of the
   canceller's delay settings were tried (hysteresis, the number of agreeing estimates, pre-echo
   detection) and none steadied it. Switching off its narrow-band protection changed nothing. The
   cause is not pinned down. Whether real music behaves like the synthetic song or like noise is not
   known yet: recordings of real sessions (L2, L3) will show.

4. **A mono reference cannot describe stereo music.** With left and right about 60% alike, the mono
   reference leaves the part that differs between the speakers untouched: 11.0 dB becomes 7.2 dB
   (synthetic, 25 / off / 40 / mono, identical speakers against stereo mix). `reference=stereo`
   removes more music on the stereo mix (15.0 against 8.1 dB in the synthetic room, 13.9 against
   10.3 dB in the measured room, 25 / light / 40). For the voice the two rooms disagree: in the
   synthetic room stereo drops less voice (6% against 14%), in the measured room more (18% against
   7%). On scenes where both speakers play the same signal the stereo rows equal the mono rows.

5. **`suppression=stock` removes the talker with the music.** It removes about 25 to 45 dB of music,
   and drops 35% to 71% of the voice at the owner's levels and 56% to 83% with louder music. This is
   the reason the fork left it.

6. **`light` against `minimal` is a trade at 25 blocks, and no contest with a long filter.**
   - Song-like mix, measured room, 25 blocks: `light` removes 10.3 dB and drops 7% of the voice;
     `minimal` removes 8.7 dB and drops 3%; `off` removes 8.1 dB and drops 2%.
   - With louder music in the measured room `light` drops 13%, `minimal` 6%.
   - Pink noise, 60 blocks: both reach the noise limit while only the noise plays and both remove
     17 to 19 dB while talking, but `light` drops 9% to 16% of the voice and `minimal` 1% to 3%.

7. **`mic_delay_ms` only has to be large enough.** On pink noise 0 ms breaks the canceller (3.7 dB
   and 2.2 dB against 42 and 43 dB) and everything from 10 to 100 ms is the same within 0.1 dB. The
   scene's echo arrives 20 ms after the reference; a real device may be later or earlier, which
   Calibrate measures and warns about. On the song-like mix the rows scatter by several dB with
   no pattern, as everything does there (point 3).

8. **The muffled voice is visible.** At 25 blocks and `light` (the default until v0.5.0), in the
   synthetic room with louder music, the
   voice above 1.3 kHz is 4.4 dB down against 1.8 dB overall and 20% of it is dropped
   (25 / light / 40 / mono). With `minimal`: 2.7 dB, 1.2 dB and 11%.

## Decisions for v0.4.0

| Key | Before | After | Rows that justify it |
|---|---|---|---|
| `filter_blocks` upper limit | 60 | 150 | Pink scenes, `off`: 60 blocks leave 4 to 10 dB that 100 blocks remove (32.6 against 42.3 dB synthetic, 39.0 against 43.0 dB measured room); 150 match 100. 150 blocks still run at 55 to 70 times real time on two cores |
| `filter_blocks` default | 25 | 25 | Not a clear win yet. Pink scenes say 60 (point 1), the song-like scenes say it makes no difference or costs half a dB (point 2), and long filters are the ones clock drift hurts, which the bench does not score before D1 |
| `suppression` default | `light` | `light` | A trade at 25 blocks, not a clear win (point 6). It becomes a clear win for `minimal` once a long filter is in use |
| `mic_delay_ms` default | 40 | 40 | Point 7 |
| `reference` default | `mono` | `mono` | More music removed, but the voice result differs between the two rooms (point 4) |

So the defaults stayed and the limit went up.

## Decision for v0.5.0

| Key | Before | After | Why |
|---|---|---|---|
| `filter_blocks` default | 25 | 60 | The owner compared the settings by ear on his own setup with the tray menus and kept 60 blocks. In these tables, at `light`, 60 blocks remove about 1 dB less than 25 at worst (song-like scenes) and 22 to 26 dB more on steady noise. The open risk was long filters under clock drift, which the bench still does not score: his setup ran 60 blocks on real clocks without trouble |
| `suppression` default | `light` | `light` | He preferred Balanced (`light`) to Cleanest voice (`minimal`) by ear: `minimal` let more music through at times and the leftover music moved around his speech. The meter now scores that movement (leftover music in the gaps of speech) |

The better answer for any one room is no longer a default at all: **Calibrate** in the tray records
that room's music and voice and runs this bench on them (`src/calibrate.rs`). The defaults are what
a new user hears before calibrating.

## Limits of this bench

- The music is synthetic: a song-like mix (drums, bass, chords, lead on a fixed beat) or pink noise.
  They bracket real music; they are not real music. The stereo width (channels about 60% alike) is an
  assumption.
- Clocks are exact. Drift between the DAC and the microphone is not in these tables (D1).
- The "moves" scenes use the song-like mix, on which the filter never settles, so they say little
  about re-learning after a room change. A pink-noise "moves" scene is a follow-up.
- The dropped share is an underestimate when the leftover music is about as loud as the voice, and
  the steadiness figure is then limited by the meter (around 13 dB in the `off` rows on the mix).
- The measured room's four impulse responses share one time origin, so the delay between the two
  speakers is not in the data, and the seat-empty state exists only as a both-speakers measurement.
- Timing of the offline feed is exact: the reference reaches the canceller exactly 20 ms late. Live it
  is 20 to 30 ms.

## Tables: synthetic room

<!-- bench:synthetic:start -->
Generated by `rust-aec-bench sweep`, 42 rows per scene. Do not edit by hand: the next run replaces everything between the markers.

### Synthetic room, the owner's levels

The synthetic room built from the measured facts, music-like stereo mix (left and right about 60% alike), synthetic voice. Music -16 dBFS in the reference, echo -31 dBFS, voice -35 dBFS while talking (voice -4 dB against the echo), noise floor -57 dBFS, echo delay 20 ms, 69 s long.
The noise floor allows at most about 42 dB of echo removal between 150 Hz and 8 kHz.

**Nothing to cancel with (silent reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 40 ms | silent | 0.2 | at once | 0.2 | -0.3 | -0.5 | 60.0 | 0 | 0.2 |

**Filter length and suppression (mic delay 40 ms, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 13 | 52 ms | stock | 40 ms | mono | 34.9 | at once | 35.4 | -4.4 | -17.7 | 1.9 | 45 | 12.8 |
| 13 | 52 ms | light | 40 ms | mono | 8.8 | 23.3 | 8.5 | -1.7 | -5.6 | 7.5 | 16 | 6.6 |
| 13 | 52 ms | minimal | 40 ms | mono | 7.4 | at once | 6.8 | -1.0 | -1.9 | 10.5 | 8 | 5.2 |
| 13 | 52 ms | off | 40 ms | mono | 7.2 | at once | 6.4 | -0.7 | -1.2 | 13.2 | 4 | 4.9 |
| 25 | 100 ms | stock | 40 ms | mono | 29.6 | at once | 27.1 | -3.4 | -9.6 | 3.2 | 37 | 12.4 |
| 25 | 100 ms | light | 40 ms | mono | 8.1 | 23.3 | 7.9 | -1.4 | -3.3 | 8.0 | 14 | 6.1 |
| 25 | 100 ms | minimal | 40 ms | mono | 7.3 | at once | 6.7 | -0.9 | -1.5 | 10.6 | 8 | 5.2 |
| 25 | 100 ms | off | 40 ms | mono | 7.2 | at once | 6.5 | -0.7 | -1.2 | 13.4 | 4 | 5.0 |
| 40 | 160 ms | stock | 40 ms | mono | 30.8 | at once | 23.0 | -3.5 | -8.8 | 3.2 | 36 | 12.3 |
| 40 | 160 ms | light | 40 ms | mono | 7.5 | at once | 8.2 | -1.4 | -3.5 | 8.0 | 15 | 5.8 |
| 40 | 160 ms | minimal | 40 ms | mono | 6.8 | at once | 6.6 | -0.9 | -1.4 | 10.6 | 7 | 5.0 |
| 40 | 160 ms | off | 40 ms | mono | 6.7 | at once | 6.3 | -0.7 | -1.2 | 13.1 | 4 | 4.7 |
| 60 | 240 ms | stock | 40 ms | mono | 30.8 | at once | 30.4 | -3.4 | -8.2 | 3.4 | 35 | 12.0 |
| **60** | 240 ms | light | 40 ms | mono | 7.2 | at once | 7.6 | -1.4 | -3.9 | 8.1 | 14 | 5.6 |
| 60 | 240 ms | minimal | 40 ms | mono | 6.5 | at once | 6.2 | -0.9 | -1.4 | 10.7 | 7 | 4.8 |
| 60 | 240 ms | off | 40 ms | mono | 6.4 | at once | 6.0 | -0.7 | -1.2 | 13.2 | 4 | 4.6 |
| 80 | 320 ms | stock | 40 ms | mono | 26.1 | at once | 24.9 | -3.3 | -7.7 | 3.5 | 35 | 11.9 |
| 80 | 320 ms | light | 40 ms | mono | 6.8 | at once | 7.2 | -1.3 | -3.7 | 8.0 | 14 | 5.4 |
| 80 | 320 ms | minimal | 40 ms | mono | 6.2 | at once | 6.1 | -0.9 | -1.4 | 10.5 | 8 | 4.8 |
| 80 | 320 ms | off | 40 ms | mono | 6.1 | at once | 5.9 | -0.7 | -1.2 | 13.2 | 4 | 4.6 |
| 100 | 400 ms | stock | 40 ms | mono | 26.1 | at once | 24.6 | -3.5 | -7.7 | 3.3 | 36 | 12.0 |
| 100 | 400 ms | light | 40 ms | mono | 6.2 | at once | 7.4 | -1.4 | -3.5 | 8.1 | 14 | 5.5 |
| 100 | 400 ms | minimal | 40 ms | mono | 5.7 | at once | 6.2 | -0.9 | -1.4 | 10.6 | 7 | 4.9 |
| 100 | 400 ms | off | 40 ms | mono | 5.6 | at once | 6.0 | -0.7 | -1.2 | 13.1 | 4 | 4.7 |
| 120 | 480 ms | stock | 40 ms | mono | 26.9 | at once | 25.1 | -3.4 | -7.4 | 3.2 | 37 | 11.9 |
| 120 | 480 ms | light | 40 ms | mono | 5.8 | at once | 7.0 | -1.3 | -3.8 | 8.0 | 14 | 5.3 |
| 120 | 480 ms | minimal | 40 ms | mono | 5.3 | at once | 6.0 | -0.9 | -1.4 | 10.6 | 7 | 4.6 |
| 120 | 480 ms | off | 40 ms | mono | 5.2 | at once | 5.8 | -0.7 | -1.2 | 13.1 | 4 | 4.4 |
| 150 | 600 ms | stock | 40 ms | mono | 24.4 | at once | 22.9 | -3.4 | -7.5 | 3.3 | 36 | 12.1 |
| 150 | 600 ms | light | 40 ms | mono | 5.9 | at once | 6.7 | -1.4 | -3.2 | 8.0 | 14 | 5.4 |
| 150 | 600 ms | minimal | 40 ms | mono | 5.5 | at once | 5.7 | -0.9 | -1.4 | 10.6 | 7 | 4.7 |
| 150 | 600 ms | off | 40 ms | mono | 5.4 | at once | 5.5 | -0.7 | -1.2 | 13.0 | 4 | 4.4 |

**Microphone delay (default filter length and suppression, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 0 ms | mono | 5.4 | at once | 7.1 | -0.9 | -2.8 | 12.6 | 5 | 4.3 |
| 60 | 240 ms | light | 10 ms | mono | 7.5 | at once | 8.5 | -0.9 | -2.0 | 11.9 | 6 | 3.9 |
| 60 | 240 ms | light | 20 ms | mono | 7.5 | 17.9 | 8.0 | -1.3 | -2.3 | 8.5 | 12 | 5.8 |
| **60** | 240 ms | light | 40 ms | mono | 7.2 | at once | 7.6 | -1.4 | -3.9 | 8.1 | 14 | 5.6 |
| 60 | 240 ms | light | 60 ms | mono | 7.6 | at once | 8.2 | -1.3 | -2.7 | 8.5 | 13 | 6.4 |
| 60 | 240 ms | light | 100 ms | mono | 6.8 | at once | 9.1 | -0.7 | -2.4 | 14.5 | 3 | 6.1 |

**Stereo reference (light suppression, mic delay 40 ms)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 25 | 100 ms | light | 40 ms | stereo | 15.0 | 17.4 | 14.5 | -0.9 | -2.8 | 11.9 | 6 | 9.3 |
| 60 | 240 ms | light | 40 ms | stereo | 14.6 | 17.4 | 14.1 | -0.8 | -2.1 | 13.5 | 3 | 9.1 |
| 100 | 400 ms | light | 40 ms | stereo | 14.0 | 17.4 | 13.1 | -0.8 | -1.7 | 13.4 | 4 | 9.2 |

### Synthetic room, the same music in both speakers

The same scene with identical left and right channels, so a mono reference describes the echo completely. The difference to the first scene is what a mono reference costs on stereo music. Music -16 dBFS in the reference, echo -31 dBFS, voice -35 dBFS while talking (voice -4 dB against the echo), noise floor -57 dBFS, echo delay 20 ms, 69 s long.
The noise floor allows at most about 43 dB of echo removal between 150 Hz and 8 kHz.

**Nothing to cancel with (silent reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 40 ms | silent | 0.2 | at once | 0.2 | -0.3 | -0.5 | 60.0 | 0 | 0.2 |

**Filter length and suppression (mic delay 40 ms, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 13 | 52 ms | stock | 40 ms | mono | 41.2 (noise limit) | at once | 43.9 | -4.8 | -19.0 | 0.8 | 51 | 13.4 |
| 13 | 52 ms | light | 40 ms | mono | 16.8 | at once | 13.7 | -2.2 | -5.5 | 4.9 | 25 | 8.0 |
| 13 | 52 ms | minimal | 40 ms | mono | 13.2 | at once | 12.1 | -1.4 | -2.9 | 7.7 | 14 | 6.9 |
| 13 | 52 ms | off | 40 ms | mono | 11.3 | at once | 10.6 | -0.9 | -1.3 | 9.9 | 9 | 6.2 |
| 25 | 100 ms | stock | 40 ms | mono | 40.8 (noise limit) | at once | 43.2 | -4.5 | -13.0 | 1.1 | 48 | 13.1 |
| 25 | 100 ms | light | 40 ms | mono | 15.0 | at once | 13.8 | -2.0 | -4.6 | 5.2 | 24 | 8.0 |
| 25 | 100 ms | minimal | 40 ms | mono | 12.6 | at once | 12.1 | -1.4 | -2.6 | 7.9 | 14 | 7.0 |
| 25 | 100 ms | off | 40 ms | mono | 11.0 | at once | 10.8 | -1.0 | -1.3 | 10.1 | 9 | 6.2 |
| 40 | 160 ms | stock | 40 ms | mono | 40.9 (noise limit) | at once | 43.3 | -4.5 | -13.2 | 1.1 | 48 | 13.2 |
| 40 | 160 ms | light | 40 ms | mono | 15.0 | at once | 13.9 | -2.1 | -4.2 | 5.2 | 24 | 8.1 |
| 40 | 160 ms | minimal | 40 ms | mono | 12.7 | at once | 12.2 | -1.4 | -2.5 | 7.9 | 14 | 6.9 |
| 40 | 160 ms | off | 40 ms | mono | 11.2 | at once | 10.8 | -1.0 | -1.2 | 10.1 | 9 | 6.2 |
| 60 | 240 ms | stock | 40 ms | mono | 40.9 (noise limit) | at once | 43.2 | -4.5 | -12.4 | 1.0 | 47 | 12.9 |
| **60** | 240 ms | light | 40 ms | mono | 15.4 | at once | 14.2 | -2.0 | -4.2 | 5.2 | 24 | 8.0 |
| 60 | 240 ms | minimal | 40 ms | mono | 12.8 | at once | 12.3 | -1.4 | -2.4 | 7.9 | 14 | 6.9 |
| 60 | 240 ms | off | 40 ms | mono | 11.3 | at once | 10.9 | -0.9 | -1.2 | 10.1 | 9 | 6.2 |
| 80 | 320 ms | stock | 40 ms | mono | 40.7 (noise limit) | at once | 32.1 | -4.4 | -12.3 | 1.2 | 47 | 12.8 |
| 80 | 320 ms | light | 40 ms | mono | 15.2 | at once | 13.7 | -2.1 | -3.9 | 5.2 | 24 | 8.0 |
| 80 | 320 ms | minimal | 40 ms | mono | 12.8 | at once | 12.2 | -1.3 | -2.2 | 8.0 | 13 | 7.0 |
| 80 | 320 ms | off | 40 ms | mono | 11.1 | at once | 10.8 | -0.9 | -1.2 | 10.1 | 9 | 6.3 |
| 100 | 400 ms | stock | 40 ms | mono | 40.8 (noise limit) | at once | 43.4 | -4.6 | -12.2 | 0.9 | 49 | 13.0 |
| 100 | 400 ms | light | 40 ms | mono | 15.0 | at once | 13.9 | -2.0 | -4.4 | 5.2 | 24 | 7.9 |
| 100 | 400 ms | minimal | 40 ms | mono | 12.7 | at once | 12.1 | -1.4 | -2.3 | 7.9 | 14 | 6.9 |
| 100 | 400 ms | off | 40 ms | mono | 10.9 | at once | 10.7 | -0.9 | -1.3 | 10.1 | 9 | 6.1 |
| 120 | 480 ms | stock | 40 ms | mono | 40.8 (noise limit) | at once | 41.4 | -4.6 | -12.3 | 1.0 | 49 | 13.1 |
| 120 | 480 ms | light | 40 ms | mono | 15.2 | at once | 13.8 | -2.0 | -4.2 | 5.2 | 24 | 7.8 |
| 120 | 480 ms | minimal | 40 ms | mono | 12.8 | at once | 12.3 | -1.4 | -2.4 | 7.9 | 14 | 6.8 |
| 120 | 480 ms | off | 40 ms | mono | 11.1 | at once | 10.9 | -0.9 | -1.2 | 10.1 | 9 | 6.1 |
| 150 | 600 ms | stock | 40 ms | mono | 40.7 (noise limit) | at once | 43.0 | -4.6 | -12.2 | 0.9 | 48 | 12.7 |
| 150 | 600 ms | light | 40 ms | mono | 15.3 | at once | 13.3 | -2.1 | -4.3 | 5.1 | 24 | 8.0 |
| 150 | 600 ms | minimal | 40 ms | mono | 12.9 | at once | 11.9 | -1.4 | -2.5 | 8.0 | 14 | 6.9 |
| 150 | 600 ms | off | 40 ms | mono | 11.2 | at once | 10.6 | -0.9 | -1.2 | 10.1 | 9 | 6.2 |

**Microphone delay (default filter length and suppression, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 0 ms | mono | 7.7 | 24.8 | 6.9 | -1.4 | -3.2 | 8.2 | 14 | 5.1 |
| 60 | 240 ms | light | 10 ms | mono | 16.0 | 19.4 | 17.3 | -1.4 | -3.0 | 8.6 | 12 | 8.5 |
| 60 | 240 ms | light | 20 ms | mono | 10.0 | at once | 16.2 | -1.6 | -2.4 | 7.0 | 17 | 8.4 |
| **60** | 240 ms | light | 40 ms | mono | 15.4 | at once | 14.2 | -2.0 | -4.2 | 5.2 | 24 | 8.0 |
| 60 | 240 ms | light | 60 ms | mono | 13.8 | at once | 12.8 | -1.3 | -4.4 | 8.7 | 12 | 9.1 |
| 60 | 240 ms | light | 100 ms | mono | 15.2 | at once | 16.4 | -1.1 | -2.6 | 10.4 | 8 | 12.4 |

**Stereo reference (light suppression, mic delay 40 ms)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 25 | 100 ms | light | 40 ms | stereo | 15.0 | at once | 13.8 | -2.0 | -4.6 | 5.2 | 24 | 8.0 |
| 60 | 240 ms | light | 40 ms | stereo | 15.4 | at once | 14.2 | -2.0 | -4.2 | 5.2 | 24 | 8.0 |
| 100 | 400 ms | light | 40 ms | stereo | 15.0 | at once | 13.9 | -2.0 | -4.4 | 5.2 | 24 | 7.9 |

### Synthetic room, pink noise in both speakers

Steady pink noise in place of the song-like mix, identical in both speakers. The canceller's own delay estimate holds still on noise, so this scene shows what the filter length can do when it does. Music -12 dBFS in the reference, echo -31 dBFS, voice -35 dBFS while talking (voice -4 dB against the echo), noise floor -57 dBFS, echo delay 20 ms, 69 s long.
The noise floor allows at most about 44 dB of echo removal between 150 Hz and 8 kHz.

**Nothing to cancel with (silent reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 40 ms | silent | 0.2 | at once | 0.2 | -0.3 | -0.5 | 60.0 | 0 | 0.2 |

**Filter length and suppression (mic delay 40 ms, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 13 | 52 ms | stock | 40 ms | mono | 41.9 (noise limit) | at once | 44.9 | -4.6 | -29.0 | 2.4 | 42 | 15.1 |
| 13 | 52 ms | light | 40 ms | mono | 6.7 | at once | 6.7 | -0.6 | -5.8 | 21.3 | 1 | 6.2 |
| 13 | 52 ms | minimal | 40 ms | mono | 5.9 | at once | 6.0 | -0.5 | -0.8 | 23.8 | 0 | 5.6 |
| 13 | 52 ms | off | 40 ms | mono | 5.9 | at once | 6.0 | -0.5 | -0.5 | 23.9 | 0 | 5.6 |
| 25 | 100 ms | stock | 40 ms | mono | 42.1 (noise limit) | at once | 45.2 | -3.8 | -26.1 | 3.7 | 35 | 16.1 |
| 25 | 100 ms | light | 40 ms | mono | 16.4 | 4.2 | 16.8 | -0.8 | -6.7 | 16.7 | 2 | 12.1 |
| 25 | 100 ms | minimal | 40 ms | mono | 11.9 | 3.6 | 12.1 | -0.5 | -1.9 | 21.0 | 0 | 10.7 |
| 25 | 100 ms | off | 40 ms | mono | 11.6 | 3.5 | 11.7 | -0.5 | -0.5 | 22.0 | 0 | 10.6 |
| 40 | 160 ms | stock | 40 ms | mono | 42.3 (noise limit) | at once | 45.4 | -3.3 | -22.9 | 4.7 | 33 | 16.5 |
| 40 | 160 ms | light | 40 ms | mono | 39.4 | 13.2 | 41.2 | -1.2 | -6.8 | 12.0 | 6 | 16.2 |
| 40 | 160 ms | minimal | 40 ms | mono | 23.1 | 5.1 | 23.2 | -0.5 | -3.1 | 21.0 | 0 | 15.3 |
| 40 | 160 ms | off | 40 ms | mono | 19.0 | 4.9 | 19.2 | -0.4 | -0.5 | 23.5 | 0 | 14.8 |
| 60 | 240 ms | stock | 40 ms | mono | 42.5 (noise limit) | at once | 45.5 | -3.0 | -21.2 | 5.2 | 30 | 16.9 |
| **60** | 240 ms | light | 40 ms | mono | 42.5 (noise limit) | 4.9 | 45.5 | -1.3 | -6.1 | 10.2 | 9 | 18.2 |
| 60 | 240 ms | minimal | 40 ms | mono | 42.1 (noise limit) | 5.8 | 41.9 | -0.7 | -3.3 | 16.8 | 1 | 17.4 |
| 60 | 240 ms | off | 40 ms | mono | 32.6 | 6.1 | 30.8 | -0.4 | -0.6 | 25.0 | 0 | 17.7 |
| 80 | 320 ms | stock | 40 ms | mono | 42.9 (noise limit) | at once | 45.5 | -2.8 | -21.1 | 5.5 | 28 | 17.2 |
| 80 | 320 ms | light | 40 ms | mono | 42.9 (noise limit) | 5.0 | 45.5 | -1.3 | -6.2 | 10.0 | 10 | 18.9 |
| 80 | 320 ms | minimal | 40 ms | mono | 42.9 (noise limit) | 5.9 | 44.2 | -0.8 | -3.6 | 14.5 | 3 | 18.4 |
| 80 | 320 ms | off | 40 ms | mono | 40.7 | 6.4 | 36.2 | -0.4 | -0.6 | 25.7 | 0 | 19.1 |
| 100 | 400 ms | stock | 40 ms | mono | 43.5 (noise limit) | at once | 45.6 | -2.9 | -23.0 | 5.2 | 29 | 17.1 |
| 100 | 400 ms | light | 40 ms | mono | 43.5 (noise limit) | 5.3 | 45.6 | -1.4 | -7.2 | 9.7 | 11 | 18.9 |
| 100 | 400 ms | minimal | 40 ms | mono | 43.5 (noise limit) | 6.4 | 35.5 | -0.8 | -3.9 | 14.7 | 3 | 18.5 |
| 100 | 400 ms | off | 40 ms | mono | 42.3 (noise limit) | 7.5 | 30.7 | -0.3 | -0.7 | 26.2 | 0 | 19.3 |
| 120 | 480 ms | stock | 40 ms | mono | 45.0 (noise limit) | at once | 45.6 | -3.1 | -22.3 | 4.4 | 32 | 17.4 |
| 120 | 480 ms | light | 40 ms | mono | 45.0 (noise limit) | 5.8 | 45.6 | -1.5 | -7.0 | 8.4 | 15 | 18.9 |
| 120 | 480 ms | minimal | 40 ms | mono | 45.0 (noise limit) | 6.8 | 42.1 | -0.9 | -3.9 | 13.4 | 4 | 18.5 |
| 120 | 480 ms | off | 40 ms | mono | 43.9 (noise limit) | 8.4 | 34.1 | -0.4 | -0.7 | 25.1 | 0 | 19.4 |
| 150 | 600 ms | stock | 40 ms | mono | 45.3 (noise limit) | at once | 45.6 | -3.1 | -21.5 | 4.3 | 33 | 17.3 |
| 150 | 600 ms | light | 40 ms | mono | 45.3 (noise limit) | 6.8 | 45.6 | -1.6 | -6.3 | 8.3 | 15 | 19.0 |
| 150 | 600 ms | minimal | 40 ms | mono | 45.3 (noise limit) | 8.4 | 42.9 | -0.9 | -3.9 | 13.2 | 4 | 18.4 |
| 150 | 600 ms | off | 40 ms | mono | 44.1 (noise limit) | 9.7 | 34.6 | -0.4 | -0.7 | 24.8 | 0 | 19.7 |

**Microphone delay (default filter length and suppression, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 0 ms | mono | 3.7 | at once | 3.8 | -0.5 | -1.6 | 25.0 | 0 | 3.7 |
| 60 | 240 ms | light | 10 ms | mono | 42.4 (noise limit) | 4.6 | 45.5 | -1.4 | -6.1 | 10.0 | 10 | 18.1 |
| 60 | 240 ms | light | 20 ms | mono | 42.5 (noise limit) | 4.8 | 45.5 | -1.3 | -6.1 | 10.5 | 9 | 18.0 |
| **60** | 240 ms | light | 40 ms | mono | 42.5 (noise limit) | 4.9 | 45.5 | -1.3 | -6.1 | 10.2 | 9 | 18.2 |
| 60 | 240 ms | light | 60 ms | mono | 42.5 (noise limit) | 5.0 | 45.5 | -1.3 | -6.3 | 10.5 | 9 | 18.0 |
| 60 | 240 ms | light | 100 ms | mono | 42.5 (noise limit) | 4.5 | 45.4 | -1.4 | -6.1 | 9.9 | 10 | 18.1 |

**Stereo reference (light suppression, mic delay 40 ms)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 25 | 100 ms | light | 40 ms | stereo | 16.4 | 4.2 | 16.8 | -0.8 | -6.7 | 16.7 | 2 | 12.1 |
| 60 | 240 ms | light | 40 ms | stereo | 42.5 (noise limit) | 4.9 | 45.5 | -1.3 | -6.1 | 10.2 | 9 | 18.2 |
| 100 | 400 ms | light | 40 ms | stereo | 43.5 (noise limit) | 5.3 | 45.6 | -1.4 | -7.2 | 9.7 | 11 | 18.9 |

### Synthetic room, louder music

The same scene with the music 6 dB louder. Music -10 dBFS in the reference, echo -25 dBFS, voice -35 dBFS while talking (voice -10 dB against the echo), noise floor -57 dBFS, echo delay 20 ms, 69 s long.
The noise floor allows at most about 48 dB of echo removal between 150 Hz and 8 kHz.

**Nothing to cancel with (silent reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 40 ms | silent | 0.2 | at once | 0.2 | -0.3 | -0.5 | 60.0 | 0 | 0.2 |

**Filter length and suppression (mic delay 40 ms, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 13 | 52 ms | stock | 40 ms | mono | 41.1 | at once | 41.4 | -7.0 | -24.6 | -1.5 | 63 | 18.9 |
| 13 | 52 ms | light | 40 ms | mono | 8.9 | 23.3 | 10.7 | -2.0 | -7.7 | 6.1 | 23 | 7.2 |
| 13 | 52 ms | minimal | 40 ms | mono | 7.4 | at once | 8.3 | -1.2 | -3.0 | 8.7 | 12 | 5.6 |
| 13 | 52 ms | off | 40 ms | mono | 7.3 | at once | 7.9 | -0.8 | -1.5 | 10.7 | 8 | 5.3 |
| 25 | 100 ms | stock | 40 ms | mono | 35.0 | at once | 33.0 | -6.5 | -21.2 | -1.5 | 62 | 18.5 |
| 25 | 100 ms | light | 40 ms | mono | 8.3 | at once | 10.0 | -1.8 | -4.4 | 6.7 | 20 | 6.7 |
| 25 | 100 ms | minimal | 40 ms | mono | 7.3 | at once | 8.4 | -1.2 | -2.7 | 9.0 | 11 | 5.5 |
| 25 | 100 ms | off | 40 ms | mono | 7.2 | at once | 8.1 | -0.8 | -1.4 | 10.8 | 8 | 5.2 |
| 40 | 160 ms | stock | 40 ms | mono | 34.9 | at once | 32.7 | -6.1 | -15.9 | -1.1 | 60 | 18.6 |
| 40 | 160 ms | light | 40 ms | mono | 8.2 | 23.1 | 9.8 | -1.8 | -4.3 | 6.7 | 19 | 6.7 |
| 40 | 160 ms | minimal | 40 ms | mono | 7.2 | at once | 8.3 | -1.2 | -2.4 | 8.8 | 12 | 5.6 |
| 40 | 160 ms | off | 40 ms | mono | 7.1 | at once | 8.1 | -0.8 | -1.5 | 10.7 | 8 | 5.3 |
| 60 | 240 ms | stock | 40 ms | mono | 33.0 | at once | 31.2 | -6.0 | -13.9 | -0.8 | 57 | 17.1 |
| **60** | 240 ms | light | 40 ms | mono | 7.5 | at once | 9.2 | -1.6 | -3.8 | 7.0 | 19 | 6.0 |
| 60 | 240 ms | minimal | 40 ms | mono | 6.8 | at once | 8.0 | -1.0 | -2.2 | 9.6 | 10 | 5.1 |
| 60 | 240 ms | off | 40 ms | mono | 6.6 | at once | 7.8 | -0.7 | -1.5 | 11.0 | 8 | 4.9 |
| 80 | 320 ms | stock | 40 ms | mono | 32.6 | at once | 34.2 | -6.2 | -14.1 | -1.1 | 59 | 17.4 |
| 80 | 320 ms | light | 40 ms | mono | 6.9 | at once | 9.0 | -1.6 | -4.5 | 6.8 | 20 | 6.2 |
| 80 | 320 ms | minimal | 40 ms | mono | 6.3 | at once | 7.8 | -1.1 | -2.3 | 8.9 | 12 | 5.2 |
| 80 | 320 ms | off | 40 ms | mono | 6.2 | at once | 7.6 | -0.7 | -1.4 | 11.0 | 8 | 5.0 |
| 100 | 400 ms | stock | 40 ms | mono | 33.1 | 18.6 | 33.0 | -6.1 | -14.0 | -0.8 | 57 | 18.0 |
| 100 | 400 ms | light | 40 ms | mono | 6.7 | at once | 8.7 | -1.6 | -3.8 | 6.9 | 20 | 5.9 |
| 100 | 400 ms | minimal | 40 ms | mono | 6.1 | at once | 7.6 | -1.1 | -2.4 | 9.3 | 11 | 4.9 |
| 100 | 400 ms | off | 40 ms | mono | 6.0 | at once | 7.4 | -0.7 | -1.4 | 11.0 | 8 | 4.7 |
| 120 | 480 ms | stock | 40 ms | mono | 29.3 | at once | 29.5 | -6.3 | -13.4 | -0.9 | 57 | 16.6 |
| 120 | 480 ms | light | 40 ms | mono | 6.4 | at once | 8.9 | -1.6 | -3.7 | 6.8 | 19 | 6.0 |
| 120 | 480 ms | minimal | 40 ms | mono | 6.0 | at once | 7.7 | -1.1 | -2.6 | 9.1 | 13 | 5.1 |
| 120 | 480 ms | off | 40 ms | mono | 5.9 | at once | 7.5 | -0.7 | -1.5 | 11.1 | 9 | 4.8 |
| 150 | 600 ms | stock | 40 ms | mono | 26.7 | at once | 25.9 | -6.1 | -14.2 | -0.7 | 56 | 16.0 |
| 150 | 600 ms | light | 40 ms | mono | 6.5 | at once | 8.6 | -1.6 | -3.6 | 6.8 | 20 | 6.0 |
| 150 | 600 ms | minimal | 40 ms | mono | 6.0 | at once | 7.3 | -1.1 | -2.4 | 9.0 | 12 | 5.0 |
| 150 | 600 ms | off | 40 ms | mono | 5.9 | at once | 7.1 | -0.7 | -1.5 | 10.8 | 8 | 4.8 |

**Microphone delay (default filter length and suppression, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 0 ms | mono | 5.6 | at once | 6.5 | -1.3 | -5.2 | 9.3 | 12 | 5.2 |
| 60 | 240 ms | light | 10 ms | mono | 7.5 | at once | 8.3 | -1.8 | -3.5 | 4.9 | 27 | 6.5 |
| 60 | 240 ms | light | 20 ms | mono | 7.6 | 17.9 | 8.2 | -1.3 | -3.3 | 8.6 | 13 | 7.9 |
| **60** | 240 ms | light | 40 ms | mono | 7.5 | at once | 9.2 | -1.6 | -3.8 | 7.0 | 19 | 6.0 |
| 60 | 240 ms | light | 60 ms | mono | 7.8 | 24.2 | 9.0 | -1.3 | -4.3 | 7.6 | 17 | 6.4 |
| 60 | 240 ms | light | 100 ms | mono | 6.7 | at once | 8.6 | -2.1 | -4.5 | 5.3 | 27 | 7.2 |

**Stereo reference (light suppression, mic delay 40 ms)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 25 | 100 ms | light | 40 ms | stereo | 14.2 | 19.4 | 20.3 | -1.3 | -4.6 | 9.3 | 12 | 9.8 |
| 60 | 240 ms | light | 40 ms | stereo | 13.9 | 19.4 | 20.0 | -1.3 | -4.3 | 9.6 | 11 | 9.1 |
| 100 | 400 ms | light | 40 ms | stereo | 13.9 | 19.4 | 19.5 | -1.2 | -3.6 | 9.8 | 11 | 8.6 |

### Synthetic room, the talker moves

The room changes to its seat-empty variant at 52 s, while only the talker is heard, so the last music stretch shows the canceller learning the changed room. Music -16 dBFS in the reference, echo -31 dBFS, voice -35 dBFS while talking (voice -4 dB against the echo), noise floor -57 dBFS, echo delay 20 ms, 69 s long.
The noise floor allows at most about 43 dB of echo removal between 150 Hz and 8 kHz.

**Nothing to cancel with (silent reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 40 ms | silent | 0.2 | at once | 0.4 | -0.3 | -0.5 | 60.0 | 0 | 0.2 |

**Filter length and suppression (mic delay 40 ms, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 13 | 52 ms | stock | 40 ms | mono | 37.1 | at once | 36.9 | -5.3 | -18.4 | -0.6 | 57 | 12.5 |
| 13 | 52 ms | light | 40 ms | mono | 9.4 | 23.3 | 12.4 | -1.9 | -4.6 | 6.1 | 20 | 5.0 |
| 13 | 52 ms | minimal | 40 ms | mono | 8.1 | at once | 9.6 | -1.3 | -3.0 | 7.6 | 15 | 4.2 |
| 13 | 52 ms | off | 40 ms | mono | 7.7 | at once | 8.6 | -1.0 | -2.0 | 10.1 | 9 | 3.8 |
| 25 | 100 ms | stock | 40 ms | mono | 28.8 | at once | 23.0 | -4.6 | -10.6 | 0.4 | 51 | 12.1 |
| 25 | 100 ms | light | 40 ms | mono | 9.0 | 24.3 | 11.8 | -1.8 | -3.3 | 6.3 | 19 | 4.8 |
| 25 | 100 ms | minimal | 40 ms | mono | 8.0 | at once | 9.3 | -1.3 | -2.5 | 7.6 | 15 | 4.2 |
| 25 | 100 ms | off | 40 ms | mono | 7.8 | at once | 8.6 | -1.0 | -2.0 | 10.1 | 9 | 3.8 |
| 40 | 160 ms | stock | 40 ms | mono | 27.1 | at once | 22.8 | -4.4 | -9.6 | 0.7 | 48 | 11.8 |
| 40 | 160 ms | light | 40 ms | mono | 8.6 | at once | 11.1 | -1.8 | -3.3 | 6.4 | 19 | 4.8 |
| 40 | 160 ms | minimal | 40 ms | mono | 7.7 | at once | 8.9 | -1.3 | -2.5 | 7.6 | 15 | 4.3 |
| 40 | 160 ms | off | 40 ms | mono | 7.6 | at once | 8.5 | -1.0 | -2.0 | 10.1 | 9 | 3.9 |
| 60 | 240 ms | stock | 40 ms | mono | 26.8 | at once | 26.5 | -4.5 | -8.0 | 0.5 | 50 | 11.9 |
| **60** | 240 ms | light | 40 ms | mono | 7.9 | at once | 11.2 | -1.8 | -3.1 | 6.4 | 19 | 4.6 |
| 60 | 240 ms | minimal | 40 ms | mono | 7.2 | at once | 8.7 | -1.4 | -2.4 | 7.6 | 15 | 4.1 |
| 60 | 240 ms | off | 40 ms | mono | 7.0 | at once | 8.3 | -1.0 | -2.0 | 10.1 | 9 | 3.8 |
| 80 | 320 ms | stock | 40 ms | mono | 30.9 | at once | 33.4 | -4.5 | -7.6 | 0.6 | 49 | 11.1 |
| 80 | 320 ms | light | 40 ms | mono | 7.6 | at once | 10.8 | -1.8 | -3.1 | 6.3 | 19 | 4.7 |
| 80 | 320 ms | minimal | 40 ms | mono | 6.9 | at once | 8.7 | -1.3 | -2.4 | 7.6 | 15 | 4.2 |
| 80 | 320 ms | off | 40 ms | mono | 6.8 | at once | 8.3 | -1.0 | -2.0 | 10.1 | 9 | 3.9 |
| 100 | 400 ms | stock | 40 ms | mono | 31.4 | at once | 33.3 | -4.4 | -7.8 | 0.8 | 49 | 10.9 |
| 100 | 400 ms | light | 40 ms | mono | 7.5 | at once | 10.5 | -1.8 | -3.0 | 6.3 | 19 | 4.8 |
| 100 | 400 ms | minimal | 40 ms | mono | 6.9 | at once | 8.5 | -1.3 | -2.4 | 7.6 | 15 | 4.2 |
| 100 | 400 ms | off | 40 ms | mono | 6.7 | at once | 8.1 | -1.0 | -2.0 | 10.1 | 9 | 3.9 |
| 120 | 480 ms | stock | 40 ms | mono | 28.9 | at once | 31.0 | -4.4 | -7.5 | 0.7 | 49 | 11.2 |
| 120 | 480 ms | light | 40 ms | mono | 7.2 | at once | 10.5 | -1.8 | -3.2 | 6.4 | 19 | 4.9 |
| 120 | 480 ms | minimal | 40 ms | mono | 6.6 | at once | 8.5 | -1.3 | -2.5 | 7.6 | 15 | 4.3 |
| 120 | 480 ms | off | 40 ms | mono | 6.6 | at once | 8.1 | -1.0 | -2.0 | 10.2 | 9 | 4.0 |
| 150 | 600 ms | stock | 40 ms | mono | 29.9 | at once | 31.5 | -4.5 | -8.0 | 0.5 | 51 | 11.4 |
| 150 | 600 ms | light | 40 ms | mono | 6.8 | at once | 10.6 | -1.7 | -3.1 | 6.4 | 19 | 4.8 |
| 150 | 600 ms | minimal | 40 ms | mono | 6.3 | at once | 8.7 | -1.3 | -2.5 | 7.6 | 15 | 4.2 |
| 150 | 600 ms | off | 40 ms | mono | 6.2 | at once | 8.1 | -1.0 | -2.0 | 10.2 | 9 | 3.9 |

**Microphone delay (default filter length and suppression, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 0 ms | mono | 6.2 | at once | 9.2 | -0.8 | -3.0 | 12.7 | 5 | 4.1 |
| 60 | 240 ms | light | 10 ms | mono | 8.1 | at once | 10.3 | -0.8 | -2.3 | 12.3 | 5 | 3.8 |
| 60 | 240 ms | light | 20 ms | mono | 8.3 | 17.9 | 9.8 | -1.3 | -2.8 | 8.7 | 12 | 5.6 |
| **60** | 240 ms | light | 40 ms | mono | 7.9 | at once | 11.2 | -1.8 | -3.1 | 6.4 | 19 | 4.6 |
| 60 | 240 ms | light | 60 ms | mono | 8.1 | at once | 10.3 | -1.3 | -3.9 | 9.0 | 12 | 5.8 |
| 60 | 240 ms | light | 100 ms | mono | 6.9 | at once | 8.8 | -0.9 | -2.7 | 12.9 | 4 | 6.5 |

**Stereo reference (light suppression, mic delay 40 ms)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 25 | 100 ms | light | 40 ms | stereo | 13.2 | 18.5 | 9.5 | -0.9 | -2.6 | 11.8 | 5 | 9.1 |
| 60 | 240 ms | light | 40 ms | stereo | 12.8 | 18.5 | 9.2 | -0.8 | -2.0 | 13.5 | 4 | 8.9 |
| 100 | 400 ms | light | 40 ms | stereo | 12.7 | 17.4 | 9.7 | -0.8 | -1.7 | 13.1 | 4 | 9.1 |
<!-- bench:synthetic:end -->

## Tables: measured room

Scores of the bench on the owner's measured impulse responses and recorded voice. The recordings
themselves are not in the repo.

<!-- bench:private:start -->
Generated by `rust-aec-bench sweep`, 42 rows per scene. Do not edit by hand: the next run replaces everything between the markers.

### Measured room and recorded voice

The measured impulse responses (left and right speaker) and the recorded voice with 2 to 3 s pauses inserted, music-like stereo mix (left and right about 60% alike). Music -18 dBFS in the reference, echo -31 dBFS, voice -35 dBFS while talking (voice -4 dB against the echo), noise floor -57 dBFS, echo delay 20 ms, 69 s long.
The noise floor allows at most about 41 dB of echo removal between 150 Hz and 8 kHz.

**Nothing to cancel with (silent reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 40 ms | silent | 0.1 | at once | 0.1 | -0.2 | -0.5 | 36.2 | 0 | 0.1 |

**Filter length and suppression (mic delay 40 ms, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 13 | 52 ms | stock | 40 ms | mono | 39.1 (noise limit) | at once | 39.7 | -5.1 | -6.4 | 1.1 | 51 | 11.9 |
| 13 | 52 ms | light | 40 ms | mono | 11.0 | 23.3 | 10.8 | -1.2 | -1.9 | 9.7 | 9 | 7.6 |
| 13 | 52 ms | minimal | 40 ms | mono | 8.7 | at once | 8.9 | -0.7 | -1.1 | 13.0 | 4 | 7.0 |
| 13 | 52 ms | off | 40 ms | mono | 8.1 | at once | 8.4 | -0.5 | -0.8 | 14.3 | 2 | 6.8 |
| 25 | 100 ms | stock | 40 ms | mono | 34.1 | 11.5 | 28.0 | -4.1 | -5.0 | 2.4 | 41 | 11.2 |
| 25 | 100 ms | light | 40 ms | mono | 10.3 | 11.9 | 9.8 | -1.1 | -1.4 | 10.3 | 7 | 7.7 |
| 25 | 100 ms | minimal | 40 ms | mono | 8.7 | at once | 9.0 | -0.6 | -0.9 | 13.0 | 3 | 7.1 |
| 25 | 100 ms | off | 40 ms | mono | 8.1 | at once | 8.7 | -0.5 | -0.8 | 14.5 | 2 | 6.9 |
| 40 | 160 ms | stock | 40 ms | mono | 28.7 | at once | 26.3 | -4.0 | -5.5 | 2.3 | 42 | 11.4 |
| 40 | 160 ms | light | 40 ms | mono | 10.4 | 28.9 | 9.8 | -1.0 | -1.3 | 10.3 | 8 | 7.4 |
| 40 | 160 ms | minimal | 40 ms | mono | 8.7 | 11.9 | 8.9 | -0.6 | -0.9 | 13.0 | 3 | 6.8 |
| 40 | 160 ms | off | 40 ms | mono | 8.1 | at once | 8.7 | -0.5 | -0.8 | 14.4 | 2 | 6.7 |
| 60 | 240 ms | stock | 40 ms | mono | 27.0 | at once | 23.2 | -4.0 | -4.7 | 2.3 | 42 | 11.5 |
| **60** | 240 ms | light | 40 ms | mono | 9.8 | 28.4 | 9.2 | -1.0 | -1.3 | 10.2 | 7 | 7.5 |
| 60 | 240 ms | minimal | 40 ms | mono | 8.2 | at once | 8.5 | -0.6 | -0.9 | 12.9 | 3 | 6.9 |
| 60 | 240 ms | off | 40 ms | mono | 7.7 | at once | 8.3 | -0.5 | -0.8 | 14.4 | 2 | 6.8 |
| 80 | 320 ms | stock | 40 ms | mono | 26.6 | 3.4 | 24.5 | -4.2 | -5.1 | 2.2 | 42 | 11.3 |
| 80 | 320 ms | light | 40 ms | mono | 9.5 | 29.2 | 9.1 | -1.1 | -1.3 | 10.0 | 7 | 6.9 |
| 80 | 320 ms | minimal | 40 ms | mono | 8.2 | 12.0 | 8.4 | -0.6 | -0.9 | 12.7 | 4 | 6.5 |
| 80 | 320 ms | off | 40 ms | mono | 7.7 | at once | 8.2 | -0.5 | -0.8 | 14.2 | 2 | 6.3 |
| 100 | 400 ms | stock | 40 ms | mono | 26.7 | 4.5 | 24.9 | -4.0 | -4.9 | 2.4 | 41 | 11.3 |
| 100 | 400 ms | light | 40 ms | mono | 9.6 | 29.3 | 8.8 | -1.1 | -1.3 | 10.3 | 7 | 6.9 |
| 100 | 400 ms | minimal | 40 ms | mono | 8.1 | at once | 8.2 | -0.6 | -0.9 | 13.1 | 4 | 6.4 |
| 100 | 400 ms | off | 40 ms | mono | 7.6 | at once | 8.0 | -0.5 | -0.8 | 14.6 | 2 | 6.3 |
| 120 | 480 ms | stock | 40 ms | mono | 25.9 | 3.5 | 26.2 | -4.2 | -4.8 | 2.3 | 43 | 11.4 |
| 120 | 480 ms | light | 40 ms | mono | 9.4 | 29.2 | 8.8 | -1.0 | -1.3 | 10.4 | 7 | 6.6 |
| 120 | 480 ms | minimal | 40 ms | mono | 8.1 | 11.0 | 8.2 | -0.6 | -0.9 | 12.5 | 4 | 6.1 |
| 120 | 480 ms | off | 40 ms | mono | 7.5 | at once | 8.0 | -0.5 | -0.8 | 14.3 | 2 | 5.9 |
| 150 | 600 ms | stock | 40 ms | mono | 27.3 | 10.2 | 23.2 | -4.0 | -4.6 | 2.4 | 41 | 11.4 |
| 150 | 600 ms | light | 40 ms | mono | 9.4 | never | 9.0 | -1.0 | -1.3 | 10.7 | 7 | 7.0 |
| 150 | 600 ms | minimal | 40 ms | mono | 8.0 | 11.1 | 8.4 | -0.6 | -0.9 | 13.0 | 3 | 6.5 |
| 150 | 600 ms | off | 40 ms | mono | 7.5 | at once | 8.2 | -0.5 | -0.8 | 14.5 | 2 | 6.4 |

**Microphone delay (default filter length and suppression, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 0 ms | mono | 8.2 | 14.7 | 9.5 | -0.6 | -0.7 | 15.4 | 0 | 7.9 |
| 60 | 240 ms | light | 10 ms | mono | 8.1 | at once | 9.4 | -0.5 | -0.6 | 16.0 | 1 | 7.9 |
| 60 | 240 ms | light | 20 ms | mono | 8.0 | 14.7 | 8.8 | -0.6 | -0.7 | 15.8 | 0 | 7.2 |
| **60** | 240 ms | light | 40 ms | mono | 9.8 | 28.4 | 9.2 | -1.0 | -1.3 | 10.2 | 7 | 7.5 |
| 60 | 240 ms | light | 60 ms | mono | 9.5 | never | 9.7 | -0.8 | -1.1 | 12.2 | 4 | 7.7 |
| 60 | 240 ms | light | 100 ms | mono | 11.2 | never | 9.6 | -0.6 | -0.9 | 14.2 | 1 | 7.5 |

**Stereo reference (light suppression, mic delay 40 ms)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 25 | 100 ms | light | 40 ms | stereo | 13.9 | 15.4 | 19.6 | -1.8 | -2.8 | 6.8 | 18 | 8.7 |
| 60 | 240 ms | light | 40 ms | stereo | 13.7 | 15.4 | 18.7 | -1.7 | -2.6 | 6.8 | 18 | 8.0 |
| 100 | 400 ms | light | 40 ms | stereo | 13.3 | 15.4 | 16.6 | -1.7 | -2.5 | 6.8 | 18 | 8.0 |

### Measured room, pink noise in both speakers

Steady pink noise in place of the song-like mix, identical in both speakers (the both-speakers measurement), recorded voice. Music -15 dBFS in the reference, echo -31 dBFS, voice -35 dBFS while talking (voice -4 dB against the echo), noise floor -57 dBFS, echo delay 20 ms, 69 s long.
The noise floor allows at most about 45 dB of echo removal between 150 Hz and 8 kHz.

**Nothing to cancel with (silent reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 40 ms | silent | 0.2 | at once | 0.2 | -0.2 | -0.5 | 33.9 | 0 | 0.2 |

**Filter length and suppression (mic delay 40 ms, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 13 | 52 ms | stock | 40 ms | mono | 42.8 (noise limit) | at once | 45.7 | -10.7 | -20.8 | -3.0 | 80 | 20.4 |
| 13 | 52 ms | light | 40 ms | mono | 11.5 | at once | 11.4 | -0.8 | -3.4 | 14.7 | 2 | 9.7 |
| 13 | 52 ms | minimal | 40 ms | mono | 8.2 | at once | 8.1 | -0.3 | -0.6 | 20.0 | 0 | 7.9 |
| 13 | 52 ms | off | 40 ms | mono | 8.0 | at once | 7.9 | -0.3 | -0.4 | 20.1 | 0 | 7.7 |
| 25 | 100 ms | stock | 40 ms | mono | 42.9 (noise limit) | at once | 45.9 | -5.6 | -14.7 | 0.9 | 52 | 18.1 |
| 25 | 100 ms | light | 40 ms | mono | 20.8 | 4.2 | 21.3 | -1.1 | -3.4 | 11.7 | 8 | 14.0 |
| 25 | 100 ms | minimal | 40 ms | mono | 13.6 | 3.6 | 13.5 | -0.3 | -1.0 | 21.3 | 0 | 12.1 |
| 25 | 100 ms | off | 40 ms | mono | 12.7 | 3.5 | 12.7 | -0.3 | -0.4 | 22.9 | 0 | 11.7 |
| 40 | 160 ms | stock | 40 ms | mono | 43.1 (noise limit) | at once | 46.0 | -4.6 | -11.4 | 2.6 | 43 | 18.3 |
| 40 | 160 ms | light | 40 ms | mono | 42.9 (noise limit) | 4.3 | 45.6 | -1.6 | -3.6 | 9.0 | 12 | 17.9 |
| 40 | 160 ms | minimal | 40 ms | mono | 30.4 | 4.5 | 30.3 | -0.6 | -1.8 | 18.0 | 1 | 17.2 |
| 40 | 160 ms | off | 40 ms | mono | 22.2 | 4.4 | 22.1 | -0.3 | -0.5 | 26.3 | 0 | 16.7 |
| 60 | 240 ms | stock | 40 ms | mono | 43.2 (noise limit) | at once | 46.1 | -4.3 | -11.4 | 3.0 | 41 | 18.5 |
| **60** | 240 ms | light | 40 ms | mono | 43.2 (noise limit) | 4.2 | 46.1 | -1.7 | -3.8 | 8.1 | 16 | 19.1 |
| 60 | 240 ms | minimal | 40 ms | mono | 43.2 (noise limit) | 5.0 | 45.7 | -0.7 | -2.4 | 15.3 | 3 | 18.6 |
| 60 | 240 ms | off | 40 ms | mono | 39.0 | 5.8 | 38.0 | -0.3 | -0.7 | 25.8 | 0 | 19.2 |
| 80 | 320 ms | stock | 40 ms | mono | 43.3 (noise limit) | at once | 46.1 | -4.2 | -11.3 | 3.1 | 41 | 18.5 |
| 80 | 320 ms | light | 40 ms | mono | 43.3 (noise limit) | 4.2 | 46.1 | -1.7 | -3.6 | 8.1 | 16 | 19.2 |
| 80 | 320 ms | minimal | 40 ms | mono | 43.3 (noise limit) | 5.1 | 45.5 | -0.6 | -2.2 | 17.0 | 2 | 19.2 |
| 80 | 320 ms | off | 40 ms | mono | 42.3 (noise limit) | 5.9 | 39.4 | -0.3 | -0.7 | 26.6 | 0 | 19.7 |
| 100 | 400 ms | stock | 40 ms | mono | 43.6 (noise limit) | at once | 46.1 | -4.2 | -11.6 | 3.2 | 40 | 18.5 |
| 100 | 400 ms | light | 40 ms | mono | 43.6 (noise limit) | 4.5 | 46.1 | -1.8 | -3.7 | 7.7 | 17 | 19.4 |
| 100 | 400 ms | minimal | 40 ms | mono | 43.6 (noise limit) | 5.7 | 45.8 | -0.6 | -2.3 | 16.3 | 2 | 19.1 |
| 100 | 400 ms | off | 40 ms | mono | 43.0 (noise limit) | 6.6 | 41.7 | -0.3 | -0.7 | 25.8 | 0 | 19.6 |
| 120 | 480 ms | stock | 40 ms | mono | 43.8 (noise limit) | at once | 46.1 | -4.1 | -11.6 | 3.4 | 40 | 18.7 |
| 120 | 480 ms | light | 40 ms | mono | 43.8 (noise limit) | 4.7 | 46.1 | -1.7 | -4.0 | 7.8 | 18 | 19.7 |
| 120 | 480 ms | minimal | 40 ms | mono | 43.8 (noise limit) | 6.1 | 45.9 | -0.8 | -2.4 | 15.1 | 2 | 19.0 |
| 120 | 480 ms | off | 40 ms | mono | 43.2 (noise limit) | 7.2 | 41.5 | -0.3 | -0.7 | 26.1 | 0 | 20.1 |
| 150 | 600 ms | stock | 40 ms | mono | 43.8 (noise limit) | at once | 46.1 | -4.2 | -11.7 | 3.3 | 40 | 18.6 |
| 150 | 600 ms | light | 40 ms | mono | 43.8 (noise limit) | 5.5 | 46.1 | -1.7 | -3.9 | 7.9 | 17 | 19.6 |
| 150 | 600 ms | minimal | 40 ms | mono | 43.8 (noise limit) | 6.8 | 45.9 | -0.7 | -2.4 | 15.2 | 2 | 19.2 |
| 150 | 600 ms | off | 40 ms | mono | 43.3 (noise limit) | 8.4 | 41.5 | -0.3 | -0.8 | 25.6 | 0 | 20.1 |

**Microphone delay (default filter length and suppression, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 0 ms | mono | 2.2 | at once | 2.2 | -0.2 | -0.8 | 17.9 | 0 | 2.2 |
| 60 | 240 ms | light | 10 ms | mono | 43.1 (noise limit) | 3.8 | 46.0 | -1.6 | -3.7 | 8.2 | 15 | 19.0 |
| 60 | 240 ms | light | 20 ms | mono | 43.2 (noise limit) | 4.2 | 46.1 | -1.7 | -3.7 | 8.0 | 18 | 19.1 |
| **60** | 240 ms | light | 40 ms | mono | 43.2 (noise limit) | 4.2 | 46.1 | -1.7 | -3.8 | 8.1 | 16 | 19.1 |
| 60 | 240 ms | light | 60 ms | mono | 43.2 (noise limit) | 4.2 | 46.1 | -1.8 | -3.7 | 7.8 | 18 | 19.3 |
| 60 | 240 ms | light | 100 ms | mono | 43.2 (noise limit) | 4.0 | 46.1 | -1.7 | -3.6 | 8.1 | 16 | 18.8 |

**Stereo reference (light suppression, mic delay 40 ms)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 25 | 100 ms | light | 40 ms | stereo | 20.8 | 4.2 | 21.3 | -1.1 | -3.4 | 11.7 | 8 | 14.0 |
| 60 | 240 ms | light | 40 ms | stereo | 43.2 (noise limit) | 4.2 | 46.1 | -1.7 | -3.8 | 8.1 | 16 | 19.1 |
| 100 | 400 ms | light | 40 ms | stereo | 43.6 (noise limit) | 4.5 | 46.1 | -1.8 | -3.7 | 7.7 | 17 | 19.4 |

### Measured room and recorded voice, louder music

The same scene with the music 6 dB louder. Music -12 dBFS in the reference, echo -25 dBFS, voice -35 dBFS while talking (voice -10 dB against the echo), noise floor -57 dBFS, echo delay 20 ms, 69 s long.
The noise floor allows at most about 47 dB of echo removal between 150 Hz and 8 kHz.

**Nothing to cancel with (silent reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 40 ms | silent | 0.1 | at once | 0.1 | -0.2 | -0.5 | 36.1 | 0 | 0.1 |

**Filter length and suppression (mic delay 40 ms, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 13 | 52 ms | stock | 40 ms | mono | 45.3 (noise limit) | at once | 48.0 | -10.7 | -16.6 | -4.8 | 83 | 21.0 |
| 13 | 52 ms | light | 40 ms | mono | 11.5 | never | 12.5 | -1.9 | -3.6 | 6.6 | 16 | 9.7 |
| 13 | 52 ms | minimal | 40 ms | mono | 8.9 | at once | 9.4 | -0.8 | -1.8 | 9.5 | 6 | 8.6 |
| 13 | 52 ms | off | 40 ms | mono | 8.1 | at once | 8.7 | -0.6 | -1.1 | 10.7 | 5 | 8.3 |
| 25 | 100 ms | stock | 40 ms | mono | 30.3 | 4.5 | 30.5 | -9.1 | -12.8 | -2.5 | 76 | 18.0 |
| 25 | 100 ms | light | 40 ms | mono | 10.5 | 23.3 | 10.1 | -1.5 | -2.6 | 7.7 | 13 | 9.0 |
| 25 | 100 ms | minimal | 40 ms | mono | 8.8 | at once | 9.3 | -0.8 | -1.4 | 10.1 | 6 | 8.3 |
| 25 | 100 ms | off | 40 ms | mono | 8.1 | at once | 8.9 | -0.6 | -1.1 | 10.8 | 5 | 8.1 |
| 40 | 160 ms | stock | 40 ms | mono | 31.5 | at once | 28.0 | -9.1 | -12.2 | -2.5 | 75 | 19.0 |
| 40 | 160 ms | light | 40 ms | mono | 10.6 | never | 10.1 | -1.4 | -2.5 | 7.5 | 13 | 8.6 |
| 40 | 160 ms | minimal | 40 ms | mono | 8.8 | at once | 9.2 | -0.7 | -1.3 | 10.1 | 6 | 7.9 |
| 40 | 160 ms | off | 40 ms | mono | 8.2 | at once | 8.9 | -0.5 | -1.1 | 10.7 | 5 | 7.8 |
| 60 | 240 ms | stock | 40 ms | mono | 28.0 | 4.9 | 23.2 | -8.7 | -10.7 | -1.4 | 70 | 18.5 |
| **60** | 240 ms | light | 40 ms | mono | 10.1 | 29.1 | 9.5 | -1.2 | -2.2 | 8.0 | 11 | 8.1 |
| 60 | 240 ms | minimal | 40 ms | mono | 8.5 | at once | 8.8 | -0.6 | -1.2 | 9.8 | 6 | 7.5 |
| 60 | 240 ms | off | 40 ms | mono | 7.9 | at once | 8.6 | -0.5 | -0.9 | 10.6 | 5 | 7.4 |
| 80 | 320 ms | stock | 40 ms | mono | 27.2 | 4.9 | 23.0 | -8.7 | -10.6 | -1.7 | 69 | 18.7 |
| 80 | 320 ms | light | 40 ms | mono | 9.8 | 29.2 | 9.3 | -1.1 | -2.1 | 8.0 | 11 | 7.9 |
| 80 | 320 ms | minimal | 40 ms | mono | 8.3 | at once | 8.6 | -0.6 | -1.1 | 9.8 | 6 | 7.4 |
| 80 | 320 ms | off | 40 ms | mono | 7.8 | at once | 8.5 | -0.4 | -1.0 | 10.6 | 5 | 7.3 |
| 100 | 400 ms | stock | 40 ms | mono | 26.9 | 4.9 | 22.0 | -8.6 | -9.7 | -1.9 | 71 | 18.2 |
| 100 | 400 ms | light | 40 ms | mono | 9.7 | never | 9.1 | -1.3 | -2.1 | 7.9 | 11 | 7.1 |
| 100 | 400 ms | minimal | 40 ms | mono | 8.2 | at once | 8.5 | -0.6 | -1.3 | 9.9 | 6 | 6.8 |
| 100 | 400 ms | off | 40 ms | mono | 7.8 | at once | 8.4 | -0.5 | -1.0 | 10.6 | 5 | 6.6 |
| 120 | 480 ms | stock | 40 ms | mono | 26.3 | at once | 22.9 | -9.1 | -11.4 | -2.1 | 74 | 18.8 |
| 120 | 480 ms | light | 40 ms | mono | 9.6 | never | 9.0 | -1.1 | -1.9 | 8.2 | 11 | 6.7 |
| 120 | 480 ms | minimal | 40 ms | mono | 8.1 | at once | 8.4 | -0.5 | -1.2 | 10.2 | 6 | 6.3 |
| 120 | 480 ms | off | 40 ms | mono | 7.6 | at once | 8.2 | -0.4 | -1.0 | 10.9 | 5 | 6.2 |
| 150 | 600 ms | stock | 40 ms | mono | 25.7 | at once | 25.0 | -8.5 | -10.6 | -1.6 | 70 | 18.0 |
| 150 | 600 ms | light | 40 ms | mono | 9.4 | never | 9.1 | -1.1 | -2.0 | 8.5 | 9 | 7.0 |
| 150 | 600 ms | minimal | 40 ms | mono | 8.0 | at once | 8.4 | -0.6 | -1.2 | 10.2 | 6 | 6.7 |
| 150 | 600 ms | off | 40 ms | mono | 7.5 | at once | 8.3 | -0.6 | -1.0 | 10.8 | 5 | 6.6 |

**Microphone delay (default filter length and suppression, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 0 ms | mono | 8.2 | at once | 9.6 | -0.7 | -1.2 | 12.3 | 2 | 8.7 |
| 60 | 240 ms | light | 10 ms | mono | 8.2 | at once | 9.5 | -0.6 | -1.0 | 12.2 | 3 | 8.5 |
| 60 | 240 ms | light | 20 ms | mono | 8.1 | at once | 9.1 | -0.8 | -1.1 | 10.8 | 3 | 7.9 |
| **60** | 240 ms | light | 40 ms | mono | 10.1 | 29.1 | 9.5 | -1.2 | -2.2 | 8.0 | 11 | 8.1 |
| 60 | 240 ms | light | 60 ms | mono | 9.8 | never | 8.6 | -1.8 | -2.2 | 6.2 | 18 | 7.9 |
| 60 | 240 ms | light | 100 ms | mono | 10.1 | never | 8.9 | -2.1 | -2.4 | 3.8 | 30 | 8.1 |

**Stereo reference (light suppression, mic delay 40 ms)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 25 | 100 ms | light | 40 ms | stereo | 14.4 | 22.8 | 20.4 | -1.8 | -2.2 | 6.5 | 18 | 8.8 |
| 60 | 240 ms | light | 40 ms | stereo | 14.0 | 22.7 | 18.0 | -1.7 | -2.0 | 6.7 | 17 | 8.6 |
| 100 | 400 ms | light | 40 ms | stereo | 13.8 | 22.7 | 17.1 | -1.8 | -2.0 | 6.6 | 18 | 8.3 |

### Measured room, seat taken then empty

Both speakers play the same signal (the seat-empty state was measured that way only). The room changes from seat taken to seat empty at 52 s. Music -19 dBFS in the reference, echo -31 dBFS, voice -35 dBFS while talking (voice -4 dB against the echo), noise floor -57 dBFS, echo delay 20 ms, 69 s long.
The noise floor allows at most about 41 dB of echo removal between 150 Hz and 8 kHz.

**Nothing to cancel with (silent reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 40 ms | silent | 0.1 | at once | 0.1 | -0.2 | -0.5 | 36.6 | 0 | 0.1 |

**Filter length and suppression (mic delay 40 ms, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 13 | 52 ms | stock | 40 ms | mono | 38.9 (noise limit) | at once | 38.2 | -7.9 | -14.4 | -1.9 | 71 | 14.3 |
| 13 | 52 ms | light | 40 ms | mono | 16.4 | 20.8 | 17.4 | -2.3 | -3.5 | 5.5 | 23 | 7.8 |
| 13 | 52 ms | minimal | 40 ms | mono | 13.0 | 23.4 | 13.0 | -1.4 | -2.2 | 9.1 | 10 | 6.5 |
| 13 | 52 ms | off | 40 ms | mono | 11.3 | 22.8 | 10.4 | -0.7 | -1.1 | 13.1 | 3 | 6.2 |
| 25 | 100 ms | stock | 40 ms | mono | 38.6 (noise limit) | at once | 36.0 | -5.4 | -10.3 | -0.1 | 57 | 13.0 |
| 25 | 100 ms | light | 40 ms | mono | 15.7 | 23.3 | 16.1 | -1.6 | -2.5 | 7.7 | 13 | 7.3 |
| 25 | 100 ms | minimal | 40 ms | mono | 12.3 | 23.4 | 13.2 | -1.0 | -1.7 | 10.3 | 8 | 6.4 |
| 25 | 100 ms | off | 40 ms | mono | 11.0 | 23.4 | 11.2 | -0.7 | -1.1 | 12.9 | 3 | 5.9 |
| 40 | 160 ms | stock | 40 ms | mono | 35.2 | at once | 30.5 | -5.8 | -10.2 | -0.2 | 59 | 13.0 |
| 40 | 160 ms | light | 40 ms | mono | 15.7 | 23.3 | 15.7 | -1.6 | -2.3 | 7.9 | 12 | 7.1 |
| 40 | 160 ms | minimal | 40 ms | mono | 12.6 | 23.4 | 13.0 | -1.0 | -1.5 | 10.2 | 8 | 6.3 |
| 40 | 160 ms | off | 40 ms | mono | 11.1 | 22.8 | 11.0 | -0.7 | -1.0 | 13.0 | 3 | 5.9 |
| 60 | 240 ms | stock | 40 ms | mono | 34.8 | at once | 29.8 | -5.8 | -9.9 | -0.4 | 59 | 13.4 |
| **60** | 240 ms | light | 40 ms | mono | 15.5 | 20.8 | 14.9 | -1.5 | -2.4 | 7.9 | 13 | 7.2 |
| 60 | 240 ms | minimal | 40 ms | mono | 12.3 | 22.8 | 12.6 | -1.0 | -1.7 | 10.1 | 8 | 6.2 |
| 60 | 240 ms | off | 40 ms | mono | 10.9 | 22.8 | 10.8 | -0.7 | -1.1 | 12.9 | 3 | 5.8 |
| 80 | 320 ms | stock | 40 ms | mono | 34.5 | at once | 28.6 | -5.8 | -10.4 | -0.2 | 59 | 12.9 |
| 80 | 320 ms | light | 40 ms | mono | 14.9 | 20.8 | 13.6 | -1.6 | -2.8 | 7.8 | 13 | 7.2 |
| 80 | 320 ms | minimal | 40 ms | mono | 12.1 | 23.4 | 11.9 | -1.0 | -1.8 | 10.4 | 8 | 6.3 |
| 80 | 320 ms | off | 40 ms | mono | 10.9 | 22.8 | 10.2 | -0.7 | -1.1 | 13.0 | 3 | 5.9 |
| 100 | 400 ms | stock | 40 ms | mono | 32.6 | at once | 26.9 | -6.0 | -9.9 | -0.4 | 61 | 13.1 |
| 100 | 400 ms | light | 40 ms | mono | 14.7 | 20.8 | 13.3 | -1.6 | -2.8 | 7.8 | 13 | 7.0 |
| 100 | 400 ms | minimal | 40 ms | mono | 11.9 | 22.8 | 11.6 | -1.0 | -1.7 | 10.2 | 8 | 6.2 |
| 100 | 400 ms | off | 40 ms | mono | 10.6 | 22.8 | 10.0 | -0.7 | -1.1 | 13.1 | 3 | 5.7 |
| 120 | 480 ms | stock | 40 ms | mono | 32.1 | at once | 26.5 | -5.5 | -9.6 | 0.0 | 56 | 12.9 |
| 120 | 480 ms | light | 40 ms | mono | 14.6 | 21.0 | 13.6 | -1.6 | -2.7 | 7.7 | 14 | 7.3 |
| 120 | 480 ms | minimal | 40 ms | mono | 11.8 | 22.8 | 11.8 | -1.0 | -1.7 | 10.1 | 8 | 6.4 |
| 120 | 480 ms | off | 40 ms | mono | 10.6 | 22.8 | 10.2 | -0.8 | -1.0 | 13.1 | 3 | 6.0 |
| 150 | 600 ms | stock | 40 ms | mono | 31.5 | at once | 25.9 | -6.0 | -10.6 | -0.4 | 60 | 12.4 |
| 150 | 600 ms | light | 40 ms | mono | 14.7 | 20.8 | 13.4 | -1.6 | -2.8 | 7.9 | 13 | 6.8 |
| 150 | 600 ms | minimal | 40 ms | mono | 11.9 | 23.4 | 11.7 | -1.0 | -1.7 | 10.1 | 8 | 6.1 |
| 150 | 600 ms | off | 40 ms | mono | 10.7 | 23.4 | 10.0 | -0.7 | -1.0 | 12.8 | 3 | 5.7 |

**Microphone delay (default filter length and suppression, mono reference)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 60 | 240 ms | light | 0 ms | mono | 11.1 | at once | 12.2 | -0.7 | -0.8 | 16.4 | 1 | 10.2 |
| 60 | 240 ms | light | 10 ms | mono | 20.5 | 23.3 | 14.0 | -0.7 | -0.9 | 15.1 | 1 | 12.5 |
| 60 | 240 ms | light | 20 ms | mono | 13.1 | 19.3 | 11.2 | -0.8 | -1.4 | 12.4 | 4 | 8.5 |
| **60** | 240 ms | light | 40 ms | mono | 15.5 | 20.8 | 14.9 | -1.5 | -2.4 | 7.9 | 13 | 7.2 |
| 60 | 240 ms | light | 60 ms | mono | 13.6 | 18.7 | 11.9 | -2.2 | -2.7 | 5.5 | 23 | 9.0 |
| 60 | 240 ms | light | 100 ms | mono | 13.2 | 24.9 | 12.8 | -1.5 | -1.9 | 8.7 | 13 | 9.5 |

**Stereo reference (light suppression, mic delay 40 ms)**

| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 25 | 100 ms | light | 40 ms | stereo | 15.7 | 23.3 | 16.1 | -1.6 | -2.5 | 7.7 | 13 | 7.3 |
| 60 | 240 ms | light | 40 ms | stereo | 15.5 | 20.8 | 14.9 | -1.5 | -2.4 | 7.9 | 13 | 7.2 |
| 100 | 400 ms | light | 40 ms | stereo | 14.7 | 20.8 | 13.3 | -1.6 | -2.8 | 7.8 | 13 | 7.0 |
<!-- bench:private:end -->
