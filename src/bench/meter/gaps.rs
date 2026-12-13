// Leftover music in the gaps of speech.
//
// While someone talks, the leftover music is mostly hidden under the voice.
// What a listener hears is the music between words and in pauses: if a
// suppressor opens up for the voice, the music swells in exactly those gaps
// and sinks again when the talker stops for longer. This module measures
// the leftover music there, where there is no voice to separate it from:
//
//   removed   echo removed in the gaps of speech, to set against the figure
//             for music with nobody talking
//   wobble    how much that removal moves from one tenth of a second to the
//             next (standard deviation in dB): the pumping
//
// The same wobble is measured on the settled music-only stretches as the
// baseline, since removal always moves a little with the music itself.

use super::stft::{self, FFT_N, HOP};
use super::{MeterOptions, ratio_db};
use crate::bench::room::voice_activity;
use crate::bench::{SAMPLE_RATE, Scene, SegmentKind};

/// Frames pooled into one reading: about a tenth of a second.
const FRAMES_PER_WINDOW: usize = 9;
/// Kept clear of the voice on both sides of a gap frame, in samples (100 ms):
/// the room's tail of the last word must not count as leftover music.
const VOICE_MARGIN: usize = SAMPLE_RATE / 10;
/// Readings needed before a wobble is reported.
const MIN_WINDOWS: usize = 5;

#[derive(Default)]
pub(super) struct GapFigures {
    /// Echo removed in the gaps of speech during double talk, band-limited.
    pub talk_gap_removed_db: Option<f64>,
    /// Standard deviation of the short-time removal there, in dB.
    pub talk_gap_wobble_db: Option<f64>,
    /// The same on the settled music-only stretches.
    pub music_wobble_db: Option<f64>,
    /// Seconds of speech gaps scored.
    pub scored_s: f64,
}

/// Short-time echo removal over `ranges`, one reading per window of frames
/// in which `usable` holds for every frame. Returns the readings in dB and
/// the pooled echo and output energy.
fn readings(
    scene: &Scene,
    cleaned: &[f32],
    ranges: &[(usize, usize)],
    usable: &dyn Fn(usize) -> bool,
) -> (Vec<f64>, f64, f64) {
    let window = stft::hann(FFT_N);
    let mut buf = vec![(0.0, 0.0); FFT_N];
    let (mut db, mut echo_sum, mut out_sum) = (Vec::new(), 0.0, 0.0);
    for &(a, b) in ranges {
        let (mut echo, mut out, mut noise, mut frames) = (0.0, 0.0, 0.0, 0usize);
        let mut t = a;
        while t + FFT_N <= b {
            if usable(t) {
                stft::spectrum(&scene.echo[t..t + FFT_N], &window, &mut buf);
                echo += stft::band_energy(&buf);
                stft::spectrum(&cleaned[t..t + FFT_N], &window, &mut buf);
                out += stft::band_energy(&buf);
                stft::spectrum(&scene.noise[t..t + FFT_N], &window, &mut buf);
                noise += stft::band_energy(&buf);
                frames += 1;
            } else {
                // A window never spans a stretch of speech.
                (echo, out, noise, frames) = (0.0, 0.0, 0.0, 0);
            }
            if frames == FRAMES_PER_WINDOW {
                // With next to no echo in the window there is nothing to
                // measure removal on.
                if echo > 2.0 * noise && echo > 0.0 {
                    if let Some(v) = ratio_db(echo, out) {
                        db.push(v);
                        echo_sum += echo;
                        out_sum += out;
                    }
                }
                (echo, out, noise, frames) = (0.0, 0.0, 0.0, 0);
            }
            t += HOP;
        }
    }
    (db, echo_sum, out_sum)
}

fn std_dev(values: &[f64]) -> Option<f64> {
    if values.len() < MIN_WINDOWS {
        return None;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let var = values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / values.len() as f64;
    Some(var.sqrt())
}

/// `cleaned` is already aligned: `cleaned[t]` belongs to `scene.mic[t]`.
pub(super) fn score_gaps(scene: &Scene, cleaned: &[f32], opts: &MeterOptions) -> GapFigures {
    let n = cleaned.len().min(scene.mic.len()).min(scene.echo.len()).min(scene.voice.len()).min(scene.noise.len());
    if n < FFT_N {
        return GapFigures::default();
    }
    let ranges_of = |kind: SegmentKind, settled_half: bool| -> Vec<(usize, usize)> {
        scene
            .segments_of(kind)
            .filter_map(|seg| {
                let (s, e) = (seg.start.min(n), seg.end.min(n));
                if e <= s {
                    return None;
                }
                let guard = opts.guard_samples(e - s);
                let (a, b) = (s + guard, e - guard);
                Some((if settled_half { a + (b - a) / 2 } else { a }, b))
            })
            .collect()
    };

    // Baseline: music with nobody talking, settled part.
    let (music_db, _, _) = readings(scene, cleaned, &ranges_of(SegmentKind::MusicOnly, true), &|_| true);

    // Gaps of speech: frames with no voice in them or within the margin.
    // A running count of talking samples answers "any voice in this span?"
    let talking = voice_activity(&scene.voice[..n]);
    let mut count = vec![0u32; n + 1];
    for (i, on) in talking.iter().enumerate() {
        count[i + 1] = count[i] + *on as u32;
    }
    let clear = |t: usize| -> bool {
        let (a, b) = (t.saturating_sub(VOICE_MARGIN), (t + FFT_N + VOICE_MARGIN).min(n));
        count[b] == count[a]
    };
    let (gap_db, echo, out) = readings(scene, cleaned, &ranges_of(SegmentKind::DoubleTalk, false), &clear);
    let window_s = (FRAMES_PER_WINDOW * HOP) as f64 / SAMPLE_RATE as f64;

    GapFigures {
        talk_gap_removed_db: if gap_db.is_empty() { None } else { ratio_db(echo, out) },
        talk_gap_wobble_db: std_dev(&gap_db),
        music_wobble_db: std_dev(&music_db),
        scored_s: gap_db.len() as f64 * window_s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::Segment;

    fn noise(seed: u32, len: usize, amp: f32) -> Vec<f32> {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32 - 0.5) * 2.0 * amp
            })
            .collect()
    }

    /// 6 s of music only, then 12 s of double talk in which the talker is on
    /// for a second and off for a second.
    fn scene() -> Scene {
        let fs = SAMPLE_RATE;
        let n = 18 * fs;
        let echo = noise(1, n, 0.1);
        let mut voice = noise(2, n, 0.08);
        for (i, v) in voice.iter_mut().enumerate() {
            let talking = i >= 6 * fs && ((i - 6 * fs) / fs) % 2 == 0;
            if !talking {
                *v = 0.0;
            }
        }
        let floor = noise(3, n, 0.0005);
        let mic: Vec<f32> = (0..n).map(|i| echo[i] + voice[i] + floor[i]).collect();
        Scene {
            reference: vec![0.0; 2 * n],
            mic,
            echo,
            voice,
            noise: floor,
            segments: vec![
                Segment { kind: SegmentKind::MusicOnly, start: 0, end: 6 * fs },
                Segment { kind: SegmentKind::DoubleTalk, start: 6 * fs, end: n },
            ],
        }
    }

    fn cleaned(scene: &Scene, echo_gain: &dyn Fn(usize) -> f32) -> Vec<f32> {
        (0..scene.len()).map(|i| scene.voice[i] + echo_gain(i) * scene.echo[i] + scene.noise[i]).collect()
    }

    #[test]
    fn steady_leftover_reads_the_same_in_gaps_as_in_music() {
        let s = scene();
        let g = score_gaps(&s, &cleaned(&s, &|_| 0.1), &MeterOptions::default());
        let removed = g.talk_gap_removed_db.unwrap();
        println!("removed in gaps {removed:.2} dB, wobble {:.2} dB, music wobble {:.2} dB, {:.1} s", g.talk_gap_wobble_db.unwrap(), g.music_wobble_db.unwrap(), g.scored_s);
        assert!((removed - 20.0).abs() < 0.3, "{removed}");
        assert!(g.talk_gap_wobble_db.unwrap() < 0.5);
        assert!(g.music_wobble_db.unwrap() < 0.5);
        // Six one-second pauses less the margins and the guard.
        assert!(g.scored_s > 2.0 && g.scored_s < 6.0, "{}", g.scored_s);
    }

    #[test]
    fn music_that_comes_up_around_speech_shows_as_less_removed_in_the_gaps() {
        let s = scene();
        let fs = SAMPLE_RATE;
        // 20 dB removed with nobody talking, 10.5 dB during the talker's turn.
        let g = score_gaps(&s, &cleaned(&s, &|i| if i < 6 * fs { 0.1 } else { 0.3 }), &MeterOptions::default());
        let removed = g.talk_gap_removed_db.unwrap();
        println!("removed in gaps {removed:.2} dB (expected 10.46)");
        assert!((removed - 10.46).abs() < 0.3, "{removed}");
        assert!(g.talk_gap_wobble_db.unwrap() < 0.5);
    }

    #[test]
    fn pumping_shows_as_wobble() {
        let s = scene();
        let fs = SAMPLE_RATE;
        // The leftover jumps between 20 dB and 8 dB removed every 300 ms.
        let pump = |i: usize| if (i / (3 * fs / 10)) % 2 == 0 { 0.1 } else { 0.4 };
        let g = score_gaps(&s, &cleaned(&s, &pump), &MeterOptions::default());
        let (gap, music) = (g.talk_gap_wobble_db.unwrap(), g.music_wobble_db.unwrap());
        println!("wobble in gaps {gap:.2} dB, in music {music:.2} dB");
        // Two levels 12 dB apart give 6 dB if every reading sat on one level;
        // readings that straddle a jump pull it down.
        assert!(gap > 3.5 && gap < 6.2, "{gap}");
        assert!(music > 3.5 && music < 6.2, "{music}");
    }

    #[test]
    fn nothing_to_score_gives_none() {
        let mut s = scene();
        let out = cleaned(&s, &|_| 0.1);
        // A talker who never pauses leaves no gaps.
        s.voice = noise(2, s.len(), 0.08);
        let g = score_gaps(&s, &out, &MeterOptions::default());
        assert!(g.talk_gap_removed_db.is_none() && g.talk_gap_wobble_db.is_none() && g.scored_s == 0.0);
        assert!(g.music_wobble_db.is_some());
        // Empty and tiny inputs do not panic.
        let empty = score_gaps(&Scene::default(), &[], &MeterOptions::default());
        assert!(empty.talk_gap_removed_db.is_none() && empty.music_wobble_db.is_none());
        let short = score_gaps(&s, &out[..100], &MeterOptions::default());
        assert!(short.talk_gap_removed_db.is_none());
    }
}
