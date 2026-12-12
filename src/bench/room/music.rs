// Music-like test signals. Everything is generated from a seed: no
// recorded or copyrighted audio is involved.
//
//   Pink       steady pink noise: every band excited all the time
//   Multitone  many sines, bass-heavy, each one slowly swelling and fading
//   Sweep      log sweeps repeating every couple of seconds
//   Mix        the default "music": drums, bass, chords and a lead on a
//              fixed tempo, so the spectrum and the level move like a song
//
// Every generator returns unit RMS; the scene builder sets the real level.

use std::f64::consts::PI;

use super::filt::{ramp, soft_limit, to_unit_rms};
use super::rng::Rng;
use crate::bench::SAMPLE_RATE;
use crate::dsp::rms;

const FS: f64 = SAMPLE_RATE as f64;

/// Which music-like signal plays on the speakers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MusicKind {
    Pink,
    Multitone,
    Sweep,
    Mix,
}

/// Mono signal of one kind, unit RMS.
pub fn music_mono(kind: MusicKind, seed: u64, len: usize) -> Vec<f32> {
    match kind {
        MusicKind::Pink => pink_noise(seed, len),
        MusicKind::Multitone => multitone(seed, len),
        MusicKind::Sweep => sweep(seed, len),
        MusicKind::Mix => mix(seed, len),
    }
}

/// Interleaved stereo (L, R per frame), each channel unit RMS.
///
/// `width` runs from 0 (both channels identical) to 1 (channels unrelated).
/// The two channels are a common part plus and minus a second, independent
/// signal of the same kind, so their correlation is about `1 - width`.
pub fn music_stereo(kind: MusicKind, seed: u64, width: f64, frames: usize) -> Vec<f32> {
    let width = width.clamp(0.0, 1.0);
    let mid = music_mono(kind, seed, frames);
    let mut out = Vec::with_capacity(frames * 2);
    if width == 0.0 {
        for m in &mid {
            out.push(*m);
            out.push(*m);
        }
        return out;
    }
    let side_seed = Rng::derive(seed, 0x51DE).next_u64();
    let side = match kind {
        MusicKind::Mix => mix_part(side_seed, frames, false),
        _ => music_mono(kind, side_seed, frames),
    };
    let (a, b) = ((1.0 - width / 2.0).sqrt() as f32, (width / 2.0).sqrt() as f32);
    for (m, s) in mid.iter().zip(&side) {
        out.push(a * m + b * s);
        out.push(a * m - b * s);
    }
    out
}

// ---------------------------------------------------------------- pink ----

// Paul Kellet's pink filter: white noise through a sum of one-pole
// sections. (pole, gain) pairs, then a direct and a one-sample-delayed tap.
const PINK_POLES: [(f64, f64); 6] = [
    (0.99886, 0.0555179),
    (0.99332, 0.0750759),
    (0.96900, 0.1538520),
    (0.86650, 0.3104856),
    (0.55000, 0.5329522),
    (-0.7616, -0.0168980),
];
const PINK_DIRECT: f64 = 0.5362;
const PINK_DELAYED: f64 = 0.115926;

fn pink_stream(rng: &mut Rng, len: usize) -> Vec<f64> {
    let mut state = [0.0f64; 6];
    let mut delayed = 0.0f64;
    // Let the slowest section settle so the level is steady from sample 0.
    let warm_up = 8192;
    let mut out = Vec::with_capacity(len);
    for i in 0..len + warm_up {
        let white = rng.gauss();
        let mut v = PINK_DIRECT * white + delayed;
        for (s, (pole, gain)) in state.iter_mut().zip(PINK_POLES) {
            *s = pole * *s + gain * white;
            v += *s;
        }
        delayed = PINK_DELAYED * white;
        if i >= warm_up {
            out.push(v);
        }
    }
    out
}

/// Pink noise: power falls 3 dB per octave. Unit RMS.
pub fn pink_noise(seed: u64, len: usize) -> Vec<f32> {
    to_unit_rms(&pink_stream(&mut Rng::derive(seed, 1), len))
}

/// Power response of the pink filter at one frequency (not normalised).
/// The room calibration uses it to predict the level of pink noise through
/// an impulse response without having to play any.
pub fn pink_power_at(hz: f64) -> f64 {
    let w = 2.0 * PI * hz / FS;
    let (c, s) = (w.cos(), w.sin());
    // H = direct + delayed * z^-1 + sum gain / (1 - pole * z^-1)
    let (mut re, mut im) = (PINK_DIRECT + PINK_DELAYED * c, -PINK_DELAYED * s);
    for (pole, gain) in PINK_POLES {
        let (dr, di) = (1.0 - pole * c, pole * s);
        let d = dr * dr + di * di;
        re += gain * dr / d;
        im -= gain * di / d;
    }
    re * re + im * im
}

// ----------------------------------------------------------- multitone ----

/// Lowest and highest multitone partial.
pub const MULTITONE_LO_HZ: f64 = 40.0;
pub const MULTITONE_HI_HZ: f64 = 12_000.0;
/// Number of partials.
pub const MULTITONE_PARTIALS: usize = 36;
/// Partials keep full amplitude up to here, then fall 4.5 dB per octave:
/// the long-term tilt of music.
const MULTITONE_KNEE_HZ: f64 = 200.0;

/// One sine of the multitone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Partial {
    pub freq_hz: f64,
    /// Mean amplitude (before the final scaling to unit RMS).
    pub amp: f64,
}

/// The partials the multitone of this seed is made of: one per slot on a
/// log scale from 40 Hz to 12 kHz, placed at random inside its slot.
pub fn multitone_partials(seed: u64) -> Vec<Partial> {
    let mut rng = Rng::derive(seed, 2);
    let span = MULTITONE_HI_HZ / MULTITONE_LO_HZ;
    (0..MULTITONE_PARTIALS)
        .map(|i| {
            let pos = (i as f64 + rng.range(0.3, 0.7)) / MULTITONE_PARTIALS as f64;
            let freq_hz = MULTITONE_LO_HZ * span.powf(pos);
            let amp = if freq_hz <= MULTITONE_KNEE_HZ { 1.0 } else { (MULTITONE_KNEE_HZ / freq_hz).powf(0.75) };
            Partial { freq_hz, amp }
        })
        .collect()
}

/// Many sines with a bass-heavy spread. Each one swells and fades slowly
/// (0.1 to 0.7 Hz) so the level in every band moves. Unit RMS.
pub fn multitone(seed: u64, len: usize) -> Vec<f32> {
    let mut rng = Rng::derive(seed, 3);
    let mut out = vec![0.0f64; len];
    for p in multitone_partials(seed) {
        let mut carrier = Osc::new(p.freq_hz, rng.range(0.0, 2.0 * PI));
        let mut swell = Osc::new(rng.range(0.1, 0.7), rng.range(0.0, 2.0 * PI));
        for v in out.iter_mut() {
            *v += p.amp * (1.0 + 0.5 * swell.next()) * carrier.next();
        }
    }
    to_unit_rms(&out)
}

/// Sine oscillator stepped by rotation: far cheaper than calling `sin` per
/// sample, and exact enough over the few seconds a note lasts.
struct Osc {
    s: f64,
    c: f64,
    ds: f64,
    dc: f64,
}

impl Osc {
    fn new(hz: f64, phase: f64) -> Self {
        let w = 2.0 * PI * hz / FS;
        Self { s: phase.sin(), c: phase.cos(), ds: w.sin(), dc: w.cos() }
    }

    fn next(&mut self) -> f64 {
        let out = self.s;
        let s = self.s * self.dc + self.c * self.ds;
        self.c = self.c * self.dc - self.s * self.ds;
        self.s = s;
        out
    }
}

// --------------------------------------------------------------- sweep ----

/// Range of the repeating sweep.
pub const SWEEP_LO_HZ: f64 = 40.0;
pub const SWEEP_HI_HZ: f64 = 16_000.0;

/// Log sweeps from 40 Hz to 16 kHz, repeating. The seed sets the period
/// (1.6 to 2.4 s) and where in the sweep the signal starts. Unit RMS.
pub fn sweep(seed: u64, len: usize) -> Vec<f32> {
    let mut rng = Rng::derive(seed, 4);
    let period = (rng.range(1.6, 2.4) * FS).round();
    let offset = rng.range(0.0, period).floor();
    let ratio = SWEEP_HI_HZ / SWEEP_LO_HZ;
    let scale = 2.0 * PI * SWEEP_LO_HZ * (period / FS) / ratio.ln();
    // A short fade at both ends of each sweep hides the jump back to 40 Hz.
    let fade = 0.005 * FS;
    let out: Vec<f64> = (0..len)
        .map(|i| {
            let t = (i as f64 + offset) % period;
            let phase = scale * (ratio.powf(t / period) - 1.0);
            phase.sin() * ramp(t / fade) * ramp((period - t) / fade)
        })
        .collect();
    to_unit_rms(&out)
}

// ----------------------------------------------------------------- mix ----

/// Tempo of the mix: 120 beats per minute.
const BEAT: usize = SAMPLE_RATE / 2;
/// A section is two bars; what plays changes from section to section.
const SECTION_BEATS: usize = 8;

// Note pools (Hz): E minor pentatonic.
const BASS_NOTES: [f64; 6] = [41.20, 49.00, 55.00, 61.74, 73.42, 82.41];
const CHORD_NOTES: [f64; 8] = [164.81, 196.00, 220.00, 246.94, 293.66, 329.63, 392.00, 440.00];
const LEAD_NOTES: [f64; 8] = [440.00, 493.88, 587.33, 659.25, 783.99, 880.00, 987.77, 1174.66];

/// A note: harmonics of one pitch with a pluck-and-hold envelope. The start
/// phase is random so two seeds that pick the same pitch stay unrelated.
#[allow(clippy::too_many_arguments)]
fn add_note(out: &mut [f64], phase: f64, start: usize, len: usize, hz: f64, amp: f64, harmonics: usize, attack_s: f64, decay_s: f64, sustain: f64) {
    let end = (start + len).min(out.len());
    if start >= end {
        return;
    }
    let release = (0.02 * FS).min(len as f64 / 4.0);
    let decay = (-1.0 / (decay_s * FS)).exp();
    for h in 1..=harmonics {
        let f = hz * h as f64;
        if f > 18_000.0 {
            break;
        }
        let mut osc = Osc::new(f, phase * h as f64);
        let a = amp / h as f64;
        let mut d = 1.0f64;
        for (i, v) in out[start..end].iter_mut().enumerate() {
            let t = i as f64;
            let env = (t / (attack_s * FS)).min(1.0) * (sustain + (1.0 - sustain) * d) * ((len as f64 - t) / release).min(1.0);
            d *= decay;
            *v += a * env * osc.next();
        }
    }
}

/// Kick drum: a sine dropping from 120 to 45 Hz that dies in a quarter second.
fn add_kick(out: &mut [f64], start: usize, amp: f64) {
    let end = (start + SAMPLE_RATE / 4).min(out.len());
    for (i, v) in out[start.min(end)..end].iter_mut().enumerate() {
        let t = i as f64 / FS;
        let phase = 2.0 * PI * (45.0 * t + 75.0 * 0.03 * (1.0 - (-t / 0.03).exp()));
        *v += amp * phase.sin() * (-t / 0.09).exp() * (t / 0.002).min(1.0);
    }
}

/// A burst of noise that dies away. `bright` picks hi-hat (true) or snare.
fn add_burst(out: &mut [f64], rng: &mut Rng, start: usize, amp: f64, bright: bool, body: bool) {
    let (len, tau) = if bright { (0.10, 0.02) } else { (0.30, 0.06) };
    let end = (start + (len * FS) as usize).min(out.len());
    let (mut prev, mut low) = (0.0f64, 0.0f64);
    for (i, v) in out[start.min(end)..end].iter_mut().enumerate() {
        let t = i as f64 / FS;
        let white = rng.gauss();
        let shaped = if bright {
            // Difference: tilts the noise towards the top octaves.
            let d = white - prev;
            prev = white;
            d * 0.7
        } else {
            // One-pole low-pass plus a body tone at 180 Hz.
            low += 0.35 * (white - low);
            low * 1.6 + if body { 0.8 * (2.0 * PI * 180.0 * t).sin() } else { 0.0 }
        };
        *v += amp * shaped * (-t / tau).exp() * (t / 0.001).min(1.0);
    }
}

/// The default "music": kick, snare, hi-hat, bass line, chords and a lead
/// on a fixed 120 BPM grid, over a very quiet pink bed. Sections of two
/// bars drop instruments in and out, so the level and the spectrum move the
/// way a song does. The seed picks the notes, the noise and the sections;
/// the tempo is fixed so two seeds still share their beats. Unit RMS.
pub fn mix(seed: u64, len: usize) -> Vec<f32> {
    mix_part(seed, len, true)
}

/// `centre` false leaves out the parts that sound the same for every seed
/// (the kick and the snare's body tone). The stereo builder uses that for
/// its difference signal: as on a record, those stay in the middle.
fn mix_part(seed: u64, len: usize, centre: bool) -> Vec<f32> {
    let mut rng = Rng::derive(seed, 5);
    let mut noise_rng = Rng::derive(seed, 6);
    let mut out = vec![0.0f64; len];
    let beats = len.div_ceil(BEAT);
    // What plays in the current section: (drums, bass, chords, lead).
    let mut playing = (true, true, true, true);
    let mut chord = [0usize; 3];
    for beat in 0..beats {
        let start = beat * BEAT;
        if beat % SECTION_BEATS == 0 {
            // The first section is always full; later ones vary.
            playing = match if beat == 0 { 0 } else { rng.below(5) } {
                0 | 1 => (true, true, true, true),
                2 => (true, true, false, false),
                3 => (false, true, true, true),
                _ => (false, false, true, true),
            };
        }
        if beat % 4 == 0 {
            // A new chord each bar: three different notes of the pool.
            let root = rng.below(CHORD_NOTES.len() - 4);
            chord = [root, root + 2, root + 4];
        }
        if playing.0 {
            if centre {
                add_kick(&mut out, start, 0.8);
            }
            if beat % 2 == 1 {
                add_burst(&mut out, &mut noise_rng, start, 0.30, false, centre);
            }
            for eighth in 0..2 {
                let amp = if eighth == 1 { 0.16 } else { 0.08 };
                add_burst(&mut out, &mut noise_rng, start + eighth * BEAT / 2, amp, true, false);
            }
        }
        if playing.1 {
            let hz = BASS_NOTES[rng.below(BASS_NOTES.len())];
            add_note(&mut out, rng.range(0.0, 2.0 * PI), start, BEAT, hz, 0.55, 4, 0.008, 0.15, 0.5);
        }
        if playing.2 && beat % 4 == 0 {
            for n in chord {
                add_note(&mut out, rng.range(0.0, 2.0 * PI), start, 4 * BEAT, CHORD_NOTES[n], 0.16, 6, 0.04, 0.8, 0.45);
            }
        }
        if playing.3 {
            for half in 0..2 {
                // Rests keep the lead from being a steady tone.
                if rng.uniform() < 0.3 {
                    continue;
                }
                let hz = LEAD_NOTES[rng.below(LEAD_NOTES.len())];
                add_note(&mut out, rng.range(0.0, 2.0 * PI), start + half * BEAT / 2, BEAT / 2, hz, 0.14, 8, 0.005, 0.12, 0.15);
            }
        }
    }
    // The bed keeps every band from ever being exactly silent.
    let bed = pink_stream(&mut Rng::derive(seed, 7), len);
    for (v, b) in out.iter_mut().zip(&bed) {
        *v += 0.004 * b;
    }
    // Mastering: hold the peaks to about 11 dB over the RMS level, as on a
    // finished record, so loud playback levels fit under full scale.
    let mut out = to_unit_rms(&out);
    for _ in 0..3 {
        soft_limit(&mut out, MIX_KNEE, MIX_CEILING);
        let g = 1.0 / rms(&out).max(1e-12) as f32;
        out.iter_mut().for_each(|v| *v *= g);
    }
    soft_limit(&mut out, MIX_KNEE, MIX_CEILING);
    out
}

/// Limiter settings of the mix, as multiples of its RMS level.
const MIX_KNEE: f32 = 2.4;
const MIX_CEILING: f32 = 3.6;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::room::filt::Spectrum;
    use crate::dsp::{power, power_db};

    fn db(p: f64) -> f64 {
        power_db(p)
    }

    fn correlation(stereo: &[f32]) -> f64 {
        let (mut lr, mut ll, mut rr) = (0.0f64, 0.0f64, 0.0f64);
        for f in stereo.chunks_exact(2) {
            lr += f[0] as f64 * f[1] as f64;
            ll += f[0] as f64 * f[0] as f64;
            rr += f[1] as f64 * f[1] as f64;
        }
        lr / (ll * rr).sqrt()
    }

    #[test]
    fn pink_noise_falls_three_db_per_octave() {
        let x = pink_noise(11, 48_000 * 20);
        assert!((rms(&x) - 1.0).abs() < 1e-3);
        let s = Spectrum::of(&x, 1 << 15);
        // Equal power per octave is the same thing as -3 dB per octave in
        // power per hertz. Octaves from 40 Hz to 10.24 kHz.
        let octaves: Vec<f64> = (0..8).map(|k| db(s.band(40.0 * 2f64.powi(k), 80.0 * 2f64.powi(k)))).collect();
        let mean = octaves.iter().sum::<f64>() / octaves.len() as f64;
        for (k, o) in octaves.iter().enumerate() {
            println!("pink octave from {:>6.0} Hz: {:+.2} dB against the mean", 40.0 * 2f64.powi(k as i32), o - mean);
            assert!((o - mean).abs() < 1.0, "octave {k} is {:.2} dB off", o - mean);
        }
        // Slope of power per hertz across the whole range: 8 octaves.
        let slope = (octaves[7] - octaves[0]) / 7.0 - 3.01;
        println!("pink slope: {slope:.2} dB per octave (power per hertz)");
        assert!((slope + 3.01).abs() < 0.3);
    }

    #[test]
    fn pink_filter_formula_matches_the_generated_noise() {
        let x = pink_noise(5, 48_000 * 20);
        let s = Spectrum::of(&x, 1 << 15);
        let predicted = |lo: f64, hi: f64| -> f64 {
            let mut sum = 0.0;
            let mut f = lo;
            while f < hi {
                sum += pink_power_at(f);
                f += 1.0;
            }
            sum
        };
        let measured = db(s.band(100.0, 200.0)) - db(s.band(3200.0, 6400.0));
        let formula = db(predicted(100.0, 200.0)) - db(predicted(3200.0, 6400.0));
        println!("pink 100-200 Hz against 3.2-6.4 kHz: measured {measured:.2} dB, formula {formula:.2} dB");
        assert!((measured - formula).abs() < 0.5);
    }

    #[test]
    fn multitone_energy_sits_on_its_partials() {
        let seed = 3;
        let x = multitone(seed, 1 << 19);
        let partials = multitone_partials(seed);
        assert_eq!(partials.len(), MULTITONE_PARTIALS);
        assert!(partials.first().unwrap().freq_hz >= MULTITONE_LO_HZ && partials.last().unwrap().freq_hz <= MULTITONE_HI_HZ);
        let s = Spectrum::of(&x, 1 << 17);
        // Everything within 2 Hz of a partial (the slow swell puts its
        // sidebands within 1 Hz; the rest is the analysis window).
        let on_partials: f64 = partials.iter().map(|p| s.band(p.freq_hz - 2.0, p.freq_hz + 2.0)).sum();
        let share = on_partials / s.total();
        println!("multitone: {:.3}% of the energy within 2 Hz of a partial", 100.0 * share);
        assert!(share > 0.995 && share < 1.0001);
        // The band shares follow the amplitudes that were asked for. With
        // a swell of depth 0.5 every partial carries amp^2 * (1 + 0.125) / 2.
        let want = |lo: f64, hi: f64| -> f64 { partials.iter().filter(|p| p.freq_hz >= lo && p.freq_hz < hi).map(|p| p.amp * p.amp).sum() };
        let all = want(0.0, 24_000.0);
        for (lo, hi) in [(40.0, 200.0), (200.0, 1000.0), (1000.0, 4000.0), (4000.0, 12_000.0)] {
            let got = db(s.band(lo, hi) / s.total());
            let expected = db(want(lo, hi) / all);
            println!("multitone {lo:>5.0}-{hi:<5.0} Hz: {got:+.2} dB of total, specified {expected:+.2} dB");
            assert!((got - expected).abs() < 1.0);
        }
        // Bass heavy: the bottom band outweighs the top one by a wide margin.
        assert!(db(s.band(40.0, 200.0)) - db(s.band(4000.0, 12_000.0)) > 8.0);
        // The level moves: the swell is slow, so 1 s averages differ.
        let levels: Vec<f64> = x.chunks(48_000).map(|c| db(power(c))).collect();
        let spread = levels.iter().cloned().fold(f64::MIN, f64::max) - levels.iter().cloned().fold(f64::MAX, f64::min);
        println!("multitone: 1 s levels span {spread:.2} dB");
        assert!(spread > 0.3);
    }

    #[test]
    fn sweep_covers_its_range() {
        let x = sweep(9, 48_000 * 12);
        let s = Spectrum::of(&x, 1 << 15);
        // A log sweep spends the same time in every octave.
        let octaves: Vec<f64> = (0..8).map(|k| db(s.band(50.0 * 2f64.powi(k), 100.0 * 2f64.powi(k)))).collect();
        let mean = octaves.iter().sum::<f64>() / octaves.len() as f64;
        for (k, o) in octaves.iter().enumerate() {
            println!("sweep octave from {:>6.0} Hz: {:+.2} dB against the mean", 50.0 * 2f64.powi(k as i32), o - mean);
            assert!((o - mean).abs() < 1.5);
        }
        let inside = s.band(SWEEP_LO_HZ * 0.9, SWEEP_HI_HZ * 1.1) / s.total();
        println!("sweep: {:.2}% of the energy inside 40 Hz to 16 kHz", 100.0 * inside);
        assert!(inside > 0.99);
        assert!(s.band(0.0, 20.0) / s.total() < 1e-3 && s.band(20_000.0, 24_000.0) / s.total() < 1e-3);
    }

    #[test]
    fn mix_has_a_music_like_spectrum_and_moving_level() {
        let x = mix(1, 48_000 * 24);
        assert!((rms(&x) - 1.0).abs() < 0.01);
        let s = Spectrum::of(&x, 1 << 14);
        let bands = [(40.0, 160.0), (160.0, 640.0), (640.0, 2560.0), (2560.0, 10_240.0)];
        let levels: Vec<f64> = bands.iter().map(|(lo, hi)| db(s.band(*lo, *hi) / s.total())).collect();
        for ((lo, hi), l) in bands.iter().zip(&levels) {
            println!("mix {lo:>5.0}-{hi:<6.0} Hz: {l:+.1} dB of total");
        }
        // Falls with frequency, two octaves at a time, like music does.
        assert!(levels[0] > levels[1] && levels[1] > levels[2] && levels[2] > levels[3]);
        let tilt = levels[0] - levels[3];
        assert!((12.0..40.0).contains(&tilt), "bass to treble {tilt:.1} dB");
        // Dynamics: 50 ms levels move by many dB, yet it never goes silent.
        let mut short: Vec<f64> = x.chunks_exact(2400).map(|c| db(power(c))).collect();
        short.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let (p10, p90, min) = (short[short.len() / 10], short[short.len() * 9 / 10], short[0]);
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        println!("mix 50 ms level: 10th percentile {p10:+.1} dB, 90th {p90:+.1} dB, lowest {min:+.1} dB; crest factor {:.1} dB", 20.0 * peak.log10());
        assert!(p90 - p10 > 6.0);
        assert!(min > -45.0);
        assert!(peak <= MIX_CEILING);
    }

    #[test]
    fn same_seed_same_signal_and_seeds_differ() {
        for kind in [MusicKind::Pink, MusicKind::Multitone, MusicKind::Sweep, MusicKind::Mix] {
            let a = music_stereo(kind, 42, 0.5, 30_000);
            let b = music_stereo(kind, 42, 0.5, 30_000);
            let c = music_stereo(kind, 43, 0.5, 30_000);
            assert_eq!(a, b, "{kind:?} is not reproducible");
            assert_ne!(a, c, "{kind:?} ignores its seed");
            assert_eq!(a.len(), 60_000);
        }
    }

    #[test]
    fn stereo_width_sets_the_channel_correlation() {
        for kind in [MusicKind::Pink, MusicKind::Multitone, MusicKind::Sweep, MusicKind::Mix] {
            let frames = 48_000 * 8;
            let narrow = music_stereo(kind, 7, 0.0, frames);
            assert!(narrow.chunks_exact(2).all(|f| f[0] == f[1]), "{kind:?}: width 0 must give identical channels");
            let half = correlation(&music_stereo(kind, 7, 0.5, frames));
            let wide = correlation(&music_stereo(kind, 7, 1.0, frames));
            println!("{kind:?}: correlation at width 0.5 {half:+.3}, at width 1 {wide:+.3}");
            assert!(wide.abs() < 0.15, "{kind:?}: width 1 correlation {wide}");
            assert!((half - 0.5).abs() < 0.15, "{kind:?}: width 0.5 correlation {half}");
            // Both channels keep the level.
            let stereo = music_stereo(kind, 7, 1.0, frames);
            let left: Vec<f32> = stereo.iter().step_by(2).copied().collect();
            assert!((20.0 * rms(&left).log10()).abs() < 1.0);
        }
    }
}
