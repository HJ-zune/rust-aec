// The talker: a synthetic voice-like signal, voice activity and level, and
// the insertion of long pauses into any voice.
//
// The synthetic voice is not meant to be understood. It is meant to look
// like speech to an echo canceller: voiced harmonics on a moving pitch,
// moving formants, noisy consonants, a syllable rhythm near 4 per second,
// and real silence between phrases.

use std::f64::consts::PI;

use super::filt::{Biquad, ramp};
use super::rng::Rng;
use crate::bench::SAMPLE_RATE;
use crate::dsp::power_db;

const FS: f64 = SAMPLE_RATE as f64;

// ------------------------------------------------------- activity ----

/// Voice activity is decided in blocks of 10 ms.
pub const ACTIVITY_BLOCK: usize = SAMPLE_RATE / 100;
/// A block counts as talking when its level is within this many dB of the
/// talking level (the margin ITU-T P.56 uses for the active speech level).
const ACTIVITY_MARGIN_DB: f64 = 15.9;
/// Talking continues this long after the last loud block, so the dips
/// between words belong to the talking time (200 ms, as in P.56).
const HANGOVER_BLOCKS: usize = 20;

fn block_powers(x: &[f32]) -> Vec<f64> {
    x.chunks(ACTIVITY_BLOCK).map(|c| c.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / c.len() as f64).collect()
}

/// Which blocks are talking, and the mean power over them.
fn active_blocks(x: &[f32]) -> Option<(Vec<bool>, f64)> {
    let powers = block_powers(x);
    let overall = powers.iter().sum::<f64>() / powers.len().max(1) as f64;
    if overall <= 0.0 {
        return None;
    }
    // The talking level and the threshold depend on each other: start from
    // the overall level and repeat until they agree.
    let mut level = overall;
    let mut active = vec![false; powers.len()];
    for _ in 0..50 {
        let threshold = level * 10f64.powf(-ACTIVITY_MARGIN_DB / 10.0);
        let mut hang = 0usize;
        let (mut sum, mut count) = (0.0f64, 0usize);
        for (a, p) in active.iter_mut().zip(&powers) {
            if *p > threshold {
                hang = HANGOVER_BLOCKS + 1;
            }
            *a = hang > 0;
            if *a {
                sum += p;
                count += 1;
                hang -= 1;
            }
        }
        if count == 0 {
            return None;
        }
        let next = sum / count as f64;
        if (next / level - 1.0).abs() < 1e-9 {
            level = next;
            break;
        }
        level = next;
    }
    Some((active, level))
}

/// Per-sample mask: true while the talker is talking. Short dips between
/// words stay true; pauses longer than 200 ms are false.
pub fn voice_activity(voice: &[f32]) -> Vec<bool> {
    let mut mask = vec![false; voice.len()];
    if let Some((blocks, _)) = active_blocks(voice) {
        for (chunk, active) in mask.chunks_mut(ACTIVITY_BLOCK).zip(blocks) {
            chunk.fill(active);
        }
    }
    mask
}

/// Mean power of a voice while talking (pauses left out). `None` for silence.
pub fn active_power(voice: &[f32]) -> Option<f64> {
    active_blocks(voice).map(|(_, level)| level)
}

/// Level of a voice while talking, in dBFS RMS. `None` for silence.
pub fn active_level_db(voice: &[f32]) -> Option<f64> {
    active_power(voice).map(power_db)
}

// ------------------------------------------------- synthetic voice ----

// Formant frequencies (Hz) of five vowels for a male voice: a, i, u, e, o.
const VOWELS: [[f64; 3]; 5] = [[730.0, 1090.0, 2440.0], [270.0, 2290.0, 3010.0], [300.0, 870.0, 2240.0], [530.0, 1840.0, 2480.0], [570.0, 840.0, 2410.0]];
const FORMANT_WIDTH_HZ: [f64; 3] = [80.0, 100.0, 140.0];

/// One glottal cycle (position 0..1): opens smoothly, closes faster, stays
/// shut. The sharp closure is what gives a voice its harmonics.
fn glottal(pos: f64) -> f64 {
    if pos < 0.40 {
        0.5 * (1.0 - (PI * pos / 0.40).cos())
    } else if pos < 0.48 {
        (PI / 2.0 * (pos - 0.40) / 0.08).cos()
    } else {
        0.0
    }
}

/// A voice-like signal with the talking level at 0 dB (unit RMS while
/// talking). Phrases of 4 to 9 syllables are separated by pauses of 0.35
/// to 0.9 s of exact silence.
pub fn synthetic_voice(seed: u64, len: usize) -> Vec<f32> {
    let mut rng = Rng::derive(seed, 0x70);
    let mut noise = Rng::derive(seed, 0x71);
    let mut out = vec![0.0f64; len];
    let secs = |s: f64| (s * FS) as usize;
    let mut pos = secs(rng.range(0.15, 0.4));
    let mut formants = VOWELS[rng.below(VOWELS.len())];
    while pos < len {
        // Build one phrase's source (glottal pulses and consonant noise)
        // and the formant targets, then filter it.
        let syllables = 4 + rng.below(6);
        let (pitch_from, pitch_to) = (rng.range(125.0, 140.0), rng.range(110.0, 120.0));
        let mut voiced: Vec<f64> = Vec::new();
        let mut unvoiced: Vec<f64> = Vec::new();
        let mut targets: Vec<[f64; 3]> = Vec::new();
        let mut phase = 0.0f64;
        let mut jitter = 1.0f64;
        for syllable in 0..syllables {
            let total = secs(rng.range(0.16, 0.30));
            let consonant = if rng.uniform() < 0.6 { secs(rng.range(0.04, 0.09)).min(total / 2) } else { 0 };
            let rest = secs(rng.range(0.0, 0.03));
            let vowel = total - consonant;
            // Consonant: a burst of band-passed noise (s, sh, f, t ...).
            let mut band = Biquad::bandpass(rng.range(2500.0, 6500.0), rng.range(1.5, 3.0));
            let amp = rng.range(0.5, 1.0);
            for i in 0..consonant {
                let env = ramp(i as f64 / (0.008 * FS)) * ramp((consonant - i) as f64 / (0.012 * FS));
                unvoiced.push(amp * env * band.step(noise.gauss()));
                voiced.push(0.0);
                targets.push(formants);
            }
            // Vowel: pulses at the phrase's falling pitch, formants gliding
            // from the previous vowel to this one.
            let next = VOWELS[rng.below(VOWELS.len())];
            let loud = rng.range(0.6, 1.0);
            let progress = (syllable as f64 + 0.5) / syllables as f64;
            let pitch = pitch_from + (pitch_to - pitch_from) * progress + rng.range(-4.0, 4.0);
            let mut last = 0.0f64;
            for i in 0..vowel {
                phase += pitch.clamp(110.0, 140.0) * jitter / FS;
                if phase >= 1.0 {
                    phase -= 1.0;
                    // Tiny cycle-to-cycle variation, as in a real voice.
                    jitter = 1.0 + 0.008 * noise.gauss();
                }
                let g = glottal(phase);
                let env = ramp(i as f64 / (0.02 * FS)) * ramp((vowel - i) as f64 / (0.05 * FS));
                // Difference of the pulse (how the mouth radiates) plus a little breath.
                voiced.push(loud * env * ((g - last) * 40.0 + 0.02 * noise.gauss()));
                last = g;
                unvoiced.push(0.0);
                let glide = ramp(i as f64 / (0.4 * vowel as f64));
                targets.push([0, 1, 2].map(|f| formants[f] + glide * (next[f] - formants[f])));
            }
            formants = next;
            for _ in 0..rest {
                voiced.push(0.0);
                unvoiced.push(0.0);
                targets.push(formants);
            }
        }
        // Three formant resonators in a row, retuned every sample.
        let mut state = [[0.0f64; 2]; 3];
        let n = voiced.len();
        let edge = 0.01 * FS;
        for i in 0..n {
            let mut v = voiced[i];
            for f in 0..3 {
                let r = (-PI * FORMANT_WIDTH_HZ[f] / FS).exp();
                let c = 2.0 * r * (2.0 * PI * targets[i][f] / FS).cos();
                let y = (1.0 - c + r * r) * v + c * state[f][0] - r * r * state[f][1];
                state[f] = [y, state[f][0]];
                v = y;
            }
            // The phrase is faded at both ends so the pause after it is
            // exact silence, not a resonator ringing out.
            let window = ramp(i as f64 / edge) * ramp((n - i) as f64 / edge);
            if pos + i < len {
                out[pos + i] = window * (v + unvoiced[i]);
            }
        }
        pos += n + secs(rng.range(0.35, 0.9));
    }
    let out: Vec<f32> = out.iter().map(|v| *v as f32).collect();
    let gain = active_power(&out).map_or(1.0, |p| 1.0 / p.sqrt()) as f32;
    out.iter().map(|v| v * gain).collect()
}

// --------------------------------------------------------- pauses ----

/// How pauses are inserted into a voice.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PauseSpec {
    /// Shortest and longest inserted silence, seconds.
    pub min_s: f64,
    pub max_s: f64,
    /// A pause goes in after this much voice at the earliest ...
    pub every_min_s: f64,
    /// ... and, if a quiet point can be found, at the latest after this much.
    pub every_max_s: f64,
    /// A cut may only be made where the short-time level is at least this
    /// far below the talking level, so no word is cut in two.
    pub quiet_db: f64,
    /// Fade out before and fade in after each inserted silence.
    pub fade_ms: f64,
}

impl Default for PauseSpec {
    /// Silences of 2 to 3 s, one for every 8 to 12 s of voice.
    fn default() -> Self {
        Self { min_s: 2.0, max_s: 3.0, every_min_s: 8.0, every_max_s: 12.0, quiet_db: 20.0, fade_ms: 5.0 }
    }
}

/// A voice with pauses inserted.
#[derive(Debug, Clone, PartialEq)]
pub struct Paused {
    /// The voice with the silences in it.
    pub samples: Vec<f32>,
    /// Where each inserted silence lies in `samples`: `start..end`.
    pub gaps: Vec<(usize, usize)>,
    /// Where the original voice was cut (positions in the input).
    pub cuts: Vec<usize>,
}

/// Insert long silences into a voice at natural quiet points.
///
/// A talker who never stops gives the bench no stretch of music alone
/// between words, so silences are put in: the voice is cut at points where
/// its short-time level is well below the talking level (between words or
/// phrases), about one cut per `every_min_s..every_max_s` of voice, and
/// `min_s..max_s` of digital zero is inserted at each. Nothing is removed
/// and nothing is reordered; the only change to the voice itself is a fade
/// of `fade_ms` on each side of a cut, at a point that was quiet already.
/// If no quiet point turns up in a window, the search runs on until one
/// does. The lengths of the silences come from the seed.
pub fn insert_pauses(voice: &[f32], seed: u64, spec: &PauseSpec) -> Paused {
    let unchanged = || Paused { samples: voice.to_vec(), gaps: Vec::new(), cuts: Vec::new() };
    let Some(talking) = active_power(voice) else {
        return unchanged();
    };
    let secs = |s: f64| (s * FS) as usize;
    // Short-time level: 10 ms blocks averaged over 50 ms.
    let powers = block_powers(voice);
    let smooth: Vec<f64> = (0..powers.len())
        .map(|b| {
            let (lo, hi) = (b.saturating_sub(2), (b + 3).min(powers.len()));
            powers[lo..hi].iter().sum::<f64>() / (hi - lo) as f64
        })
        .collect();
    let quiet = talking * 10f64.powf(-spec.quiet_db / 10.0);

    let mut cuts: Vec<usize> = Vec::new();
    let mut last = 0usize;
    loop {
        let (from, to) = ((last + secs(spec.every_min_s)) / ACTIVITY_BLOCK, (last + secs(spec.every_max_s)) / ACTIVITY_BLOCK);
        // Leave at least a second of voice after the last cut.
        let end = powers.len().saturating_sub(secs(1.0) / ACTIVITY_BLOCK);
        if from >= end {
            break;
        }
        // Quietest block of the window; failing that, the first quiet
        // block after it.
        let window = from..to.min(end);
        let best = window.clone().filter(|b| smooth[*b] < quiet).min_by(|a, b| smooth[*a].partial_cmp(&smooth[*b]).unwrap());
        let Some(block) = best.or_else(|| (window.end..end).find(|b| smooth[*b] < quiet)) else {
            break;
        };
        // Cut in the middle of the quiet stretch around it.
        let mut lo = block;
        while lo > from && smooth[lo - 1] < quiet {
            lo -= 1;
        }
        let mut hi = block;
        while hi + 1 < end && smooth[hi + 1] < quiet {
            hi += 1;
        }
        let cut = (lo + hi + 1) * ACTIVITY_BLOCK / 2;
        cuts.push(cut);
        last = cut;
    }
    if cuts.is_empty() {
        return unchanged();
    }

    let mut rng = Rng::derive(seed, 0x9A05E);
    let fade = secs(spec.fade_ms / 1000.0).max(1);
    let mut samples: Vec<f32> = Vec::with_capacity(voice.len() + cuts.len() * secs(spec.max_s));
    let mut gaps = Vec::with_capacity(cuts.len());
    let mut prev = 0usize;
    for cut in &cuts {
        samples.extend_from_slice(&voice[prev..*cut]);
        let n = samples.len();
        for (i, v) in samples[n - fade.min(*cut - prev)..].iter_mut().rev().enumerate() {
            *v *= ramp(i as f64 / fade as f64) as f32;
        }
        let silence = secs(rng.range(spec.min_s, spec.max_s));
        gaps.push((n, n + silence));
        samples.resize(n + silence, 0.0);
        prev = *cut;
        // Fade the next piece in.
        let piece_end = (prev + fade).min(voice.len());
        samples.extend(voice[prev..piece_end].iter().enumerate().map(|(i, v)| v * ramp(i as f64 / fade as f64) as f32));
        prev = piece_end;
    }
    samples.extend_from_slice(&voice[prev..]);
    Paused { samples, gaps, cuts }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::room::filt::Spectrum;
    use crate::dsp::power;

    #[test]
    fn activity_and_level_of_a_known_signal() {
        // 1 s of tone at 0.1 RMS, 1 s of silence, 1 s of tone, with a
        // 100 ms dip inside the first second.
        let tone = |i: usize| (0.1 * 2f64.sqrt() * (2.0 * PI * 200.0 * i as f64 / FS).sin()) as f32;
        let mut x: Vec<f32> = (0..3 * SAMPLE_RATE).map(tone).collect();
        x[SAMPLE_RATE..2 * SAMPLE_RATE].fill(0.0);
        x[SAMPLE_RATE / 2..SAMPLE_RATE / 2 + 4800].fill(0.0);
        let mask = voice_activity(&x);
        let active = mask.iter().filter(|m| **m).count() as f64 / FS;
        let level = active_level_db(&x).unwrap();
        println!("active for {active:.2} s of 3 s, level while talking {level:.2} dBFS");
        // The dip is bridged, the long pause is not (only its first 200 ms).
        assert!(mask[SAMPLE_RATE / 2 + 2400] && !mask[SAMPLE_RATE + SAMPLE_RATE / 2]);
        assert!((active - 2.2).abs() < 0.03);
        // 1.9 s of tone spread over 2.2 s of talking time.
        assert!((level - (-20.0 + 10.0 * (1.9f64 / 2.2).log10())).abs() < 0.1);
        assert_eq!(active_level_db(&[0.0; 1000]), None);
        assert!(voice_activity(&[0.0; 1000]).iter().all(|m| !m));
        // Scale does not change who is talking.
        let louder: Vec<f32> = x.iter().map(|v| v * 3.0).collect();
        assert_eq!(voice_activity(&louder), mask);
    }

    #[test]
    fn synthetic_voice_looks_like_speech() {
        let v = synthetic_voice(4, SAMPLE_RATE * 30);
        assert_eq!(v, synthetic_voice(4, SAMPLE_RATE * 30));
        assert_ne!(v, synthetic_voice(5, SAMPLE_RATE * 30));
        let level = active_level_db(&v).unwrap();
        assert!(level.abs() < 0.01, "talking level {level}");

        // Real silent gaps: runs of exact zeros of at least 300 ms.
        let (mut gaps, mut run, mut longest) = (0, 0usize, 0usize);
        for s in &v {
            if *s == 0.0 {
                run += 1;
            } else {
                if run >= SAMPLE_RATE * 3 / 10 {
                    gaps += 1;
                }
                longest = longest.max(run);
                run = 0;
            }
        }
        let talking = voice_activity(&v).iter().filter(|m| **m).count() as f64 / v.len() as f64;
        println!("voice: {gaps} silent gaps in 30 s, longest {:.2} s, talking {:.0}% of the time", longest as f64 / FS, 100.0 * talking);
        assert!((8..=25).contains(&gaps));
        assert!((0.5..0.9).contains(&talking));

        // Spectrum: speech band, harmonics of a pitch between 110 and 140 Hz.
        let s = Spectrum::of(&v, 1 << 15);
        let share = |lo: f64, hi: f64| power_db(s.band(lo, hi) / s.total());
        println!("voice energy: under 100 Hz {:+.1} dB, 100-1000 Hz {:+.1} dB, 1-4 kHz {:+.1} dB, 4-10 kHz {:+.1} dB of total", share(0.0, 100.0), share(100.0, 1000.0), share(1000.0, 4000.0), share(4000.0, 10_000.0));
        assert!(share(100.0, 4000.0) > -1.5 && share(0.0, 100.0) < -15.0);
        assert!((-30.0..-8.0).contains(&share(4000.0, 10_000.0)), "consonant noise should be present but not dominant");
        // Pitch from the autocorrelation of a loud 50 ms stretch.
        let frame = 2400;
        let start = (0..v.len() - 2 * frame).step_by(frame).max_by(|a, b| power(&v[*a..*a + frame]).partial_cmp(&power(&v[*b..*b + frame])).unwrap()).unwrap();
        let x = &v[start..start + 2 * frame];
        let corr = |lag: usize| -> f64 { (0..frame).map(|i| x[i] as f64 * x[i + lag] as f64).sum() };
        let lag = (240..600).max_by(|a, b| corr(*a).partial_cmp(&corr(*b)).unwrap()).unwrap();
        let pitch = FS / lag as f64;
        println!("voice pitch in its loudest stretch: {pitch:.1} Hz");
        assert!((105.0..=145.0).contains(&pitch));

        // Syllable rhythm: the envelope's strongest modulation is near 4 Hz.
        let envelope: Vec<f32> = v.chunks_exact(480).map(|c| power(c).sqrt() as f32).collect();
        let mean = envelope.iter().sum::<f32>() / envelope.len() as f32;
        let centred: Vec<f32> = envelope.iter().map(|e| e - mean).collect();
        let spec = crate::dsp::rfft(&centred, 4096);
        let hz = |k: usize| k as f64 * 100.0 / 4096.0;
        let band_power = |lo: f64, hi: f64| -> f64 { (1..2048).filter(|k| hz(*k) >= lo && hz(*k) < hi).map(|k| spec[k].0.powi(2) + spec[k].1.powi(2)).sum() };
        let (slow, syllabic, quick) = (band_power(0.2, 2.0), band_power(2.0, 8.0), band_power(8.0, 30.0));
        println!("envelope modulation: 0.2-2 Hz {:.1} dB, 2-8 Hz {:.1} dB, 8-30 Hz {:.1} dB", power_db(slow), power_db(syllabic), power_db(quick));
        assert!(syllabic > quick && syllabic > 0.3 * slow);
    }

    #[test]
    fn pauses_go_in_at_quiet_points_and_keep_every_sample() {
        // A little steady noise under the voice, as a recording has: the
        // cut points are then quiet but not zero, so the fades have work to do.
        let mut hiss = Rng::new(77);
        let voice: Vec<f32> = synthetic_voice(21, SAMPLE_RATE * 45).iter().map(|v| v + 0.003 * hiss.gauss() as f32).collect();
        let spec = PauseSpec::default();
        let paused = insert_pauses(&voice, 3, &spec);
        assert_eq!(paused, insert_pauses(&voice, 3, &spec));
        assert_ne!(paused.gaps, insert_pauses(&voice, 4, &spec).gaps);
        let lengths: Vec<f64> = paused.gaps.iter().map(|(a, b)| (b - a) as f64 / FS).collect();
        let at: Vec<f64> = paused.cuts.iter().map(|c| *c as f64 / FS).collect();
        println!("45 s of voice: cuts at {at:.1?} s, inserted silences of {lengths:.2?} s");
        // One pause per 8 to 12 s of voice: 3 to 5 in 45 s.
        assert!((3..=5).contains(&paused.gaps.len()));
        let mut prev = 0.0;
        for t in &at {
            assert!((8.0..=12.0).contains(&(t - prev)), "cut spacing {:.2} s", t - prev);
            prev = *t;
        }
        let fade = (spec.fade_ms / 1000.0 * FS) as usize;
        let talking = active_power(&voice).unwrap();
        for ((start, end), len) in paused.gaps.iter().zip(&lengths) {
            assert!((2.0..=3.0).contains(len));
            // Digital silence inside, and no step at either edge.
            assert!(paused.samples[*start..*end].iter().all(|v| *v == 0.0));
            let edge = paused.samples[start - 1].abs().max(paused.samples[*end].abs()) as f64;
            assert!(edge < 1e-3 * talking.sqrt(), "step of {edge} at a pause edge");
        }
        // The cut points were quiet: 50 ms around each is far below the talking level.
        for cut in &paused.cuts {
            let around = power(&voice[cut - 1200..cut + 1200]);
            assert!(power_db(around / talking) < -spec.quiet_db + 3.0);
        }
        // Taking the silences back out gives the input: exactly, except
        // inside the fades, where it can only be quieter.
        let mut restored: Vec<f32> = Vec::new();
        let mut pos = 0;
        for (start, end) in &paused.gaps {
            restored.extend_from_slice(&paused.samples[pos..*start]);
            pos = *end;
        }
        restored.extend_from_slice(&paused.samples[pos..]);
        assert_eq!(restored.len(), voice.len());
        let mut changed = 0usize;
        for (i, (r, v)) in restored.iter().zip(&voice).enumerate() {
            if r != v {
                changed += 1;
                assert!(r.abs() <= v.abs());
                assert!(paused.cuts.iter().any(|c| i + fade >= *c && i < c + fade), "sample {i} changed outside a fade");
            }
        }
        println!("samples changed by the fades: {changed} of {}", voice.len());
        assert!(changed > 0 && changed <= 2 * fade * paused.cuts.len());
        assert_eq!(paused.samples.len(), voice.len() + paused.gaps.iter().map(|(a, b)| b - a).sum::<usize>());
    }

    #[test]
    fn a_voice_without_quiet_points_is_left_alone() {
        let steady: Vec<f32> = (0..SAMPLE_RATE * 30).map(|i| (2.0 * PI * 150.0 * i as f64 / FS).sin() as f32).collect();
        let paused = insert_pauses(&steady, 1, &PauseSpec::default());
        assert!(paused.gaps.is_empty() && paused.samples == steady);
        assert!(insert_pauses(&[0.0; 4800], 1, &PauseSpec::default()).gaps.is_empty());
        // A single late quiet point is still found after the window.
        let mut late = steady.clone();
        late[SAMPLE_RATE * 20..SAMPLE_RATE * 20 + 9600].fill(0.0);
        let paused = insert_pauses(&late, 1, &PauseSpec::default());
        assert_eq!(paused.cuts.len(), 1);
        assert!((paused.cuts[0] as f64 / FS - 20.1).abs() < 0.03);
    }
}
