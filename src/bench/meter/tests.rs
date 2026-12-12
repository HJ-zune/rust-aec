// Tests on signals with known answers.
//
// Each test builds a small Scene by hand, then builds the "cleaned" output
// itself (always with a known lag) so the right answer is known before the
// meter runs. Where the answer depends on the signals (a gated or filtered
// voice), it is computed here in the time domain, straight from its
// definition, which is a different route from the meter's short-time fit.
//
// Run with `cargo test meter -- --nocapture` to read the measured figures.

use std::sync::OnceLock;

use super::*;
use crate::bench::{SAMPLE_RATE, Scene, Segment, SegmentKind};
use crate::dsp;

const FS: usize = SAMPLE_RATE;
/// Lag applied to every cleaned signal: 60.27 ms, not a round number.
const LAG: usize = 2893;

// ---------------------------------------------------------------- signals

/// xorshift64*: small, deterministic, good enough for test noise.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn uniform(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.uniform()
    }

    fn gauss(&mut self) -> f64 {
        let (u, v) = (self.uniform().max(1e-12), self.uniform());
        (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
    }
}

fn white(n: usize, seed: u64, rms: f64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    (0..n).map(|_| (rng.gauss() * rms) as f32).collect()
}

fn secs(s: f64) -> usize {
    (s * FS as f64).round() as usize
}

fn scale_to(x: &mut [f32], range: (usize, usize), rms: f64) {
    let g = (rms / dsp::rms(&x[range.0..range.1]).max(1e-12)) as f32;
    x.iter_mut().for_each(|v| *v *= g);
}

/// Music-like echo: noise that is strongest below 700 Hz plus a few held
/// tones, played during `on` and smeared by a 200 ms decaying room.
fn echo_like(n: usize, on: &[(usize, usize)], seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let mut dry = vec![0.0f32; n];
    let pole = (-2.0 * std::f64::consts::PI * 500.0 / FS as f64).exp();
    let tones = [110.0, 220.0, 329.6, 523.3, 1318.5];
    let mut low = 0.0f64;
    for &(a, b) in on {
        for (i, d) in dry.iter_mut().enumerate().take(b).skip(a) {
            let w = rng.gauss();
            low = pole * low + (1.0 - pole) * w;
            let t = i as f64 / FS as f64;
            let chord: f64 = tones.iter().map(|f| (2.0 * std::f64::consts::PI * f * t).sin()).sum();
            *d = (4.0 * low + 0.3 * w + 0.05 * chord) as f32;
        }
    }
    // Direct sound after 1 ms, then a noise tail that loses 60 dB in 300 ms.
    let mut room = vec![0.0f32; FS / 5];
    for (i, h) in room.iter_mut().enumerate().skip(48) {
        *h = (0.25 * rng.gauss() * (-6.9 * i as f64 / (0.3 * FS as f64)).exp()) as f32;
    }
    room[48] = 1.0;
    let mut echo = dsp::convolve(&dry, &room);
    echo.truncate(n);
    echo
}

/// Voice-like signal over `range`: syllables of a gliding harmonic series
/// shaped by two moving resonances, some starting with a hiss, separated by
/// silent gaps. Zero outside the range and in the gaps.
fn voice_like(n: usize, range: (usize, usize), seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let mut out = vec![0.0f32; n];
    let mut pos = range.0;
    let mut syllable = 0;
    while pos < range.1 {
        let len = secs(rng.range(0.14, 0.32));
        let end = (pos + len).min(range.1);
        let f0 = rng.range(95.0, 160.0);
        let glide = rng.range(-0.15, 0.15);
        let (f1, f2) = (rng.range(300.0, 800.0), rng.range(1000.0, 2400.0));
        let hiss = syllable % 3 == 0;
        let mut phase = 0.0f64;
        let mut prev = 0.0f64;
        for i in pos..end {
            let u = (i - pos) as f64 / len as f64;
            let f = f0 * (1.0 + glide * u);
            phase += 2.0 * std::f64::consts::PI * f / FS as f64;
            // 20 ms attack, 40 ms release.
            let t_in = (i - pos) as f64 / FS as f64;
            let t_out = (end - i) as f64 / FS as f64;
            let env = (t_in / 0.02).min(1.0) * (t_out / 0.04).min(1.0);
            let mut s = 0.0f64;
            let mut k = 1.0f64;
            while k * f < 5000.0 {
                let fk = k * f;
                let shape = 1.0 / (1.0 + ((fk - f1) / 150.0).powi(2))
                    + 0.5 / (1.0 + ((fk - f2) / 200.0).powi(2))
                    + 0.03;
                s += shape / k.sqrt() * (k * phase + 0.7 * k * k).sin();
                k += 1.0;
            }
            if hiss && t_in < 0.07 {
                // Differenced noise: energy in the top of the band.
                let w = rng.gauss();
                s += 1.5 * (w - prev);
                prev = w;
            }
            out[i] = (env * s) as f32;
        }
        syllable += 1;
        let gap = if syllable % 5 == 0 { rng.range(0.3, 0.5) } else { rng.range(0.05, 0.2) };
        pos = end + secs(gap);
    }
    out
}

// ----------------------------------------------------------------- scenes

// Timeline of the standard scene, in seconds.
const MUSIC_1: (f64, f64) = (1.0, 7.0);
const TALK: (f64, f64) = (7.0, 13.0);
const ALONE: (f64, f64) = (13.0, 17.0);
const MUSIC_2: (f64, f64) = (17.0, 20.0);
const TOTAL: f64 = 20.0;
const ECHO_RMS: f64 = 0.1;
/// 40 dB below the echo.
const NOISE_RMS: f64 = 0.001;

fn seg(kind: SegmentKind, range: (f64, f64)) -> Segment {
    Segment { kind, start: secs(range.0), end: secs(range.1) }
}

fn assemble(echo: Vec<f32>, voice: Vec<f32>, noise: Vec<f32>, segments: Vec<Segment>) -> Scene {
    let mic: Vec<f32> = (0..echo.len()).map(|i| echo[i] + voice[i] + noise[i]).collect();
    // The meter does not use the reference; any stereo signal of the right
    // length will do.
    let reference = echo.iter().flat_map(|v| [*v, *v]).collect();
    Scene { reference, mic, echo, voice, noise, segments }
}

/// Silence, music only, double talk, voice only, music only. The voice sits
/// `voice_db` dB above the echo during double talk.
fn build_scene(voice_db: f64) -> Scene {
    let n = secs(TOTAL);
    let talk = (secs(TALK.0), secs(TALK.1));
    let mut echo = echo_like(n, &[(secs(MUSIC_1.0), talk.1), (secs(MUSIC_2.0), n)], 11);
    scale_to(&mut echo, talk, ECHO_RMS);
    let mut voice = voice_like(n, (talk.0, secs(ALONE.1)), 22);
    scale_to(&mut voice, talk, ECHO_RMS * dsp::db_to_amp(voice_db));
    let noise = white(n, 33, NOISE_RMS);
    let segments = vec![
        seg(SegmentKind::Silence, (0.0, MUSIC_1.0)),
        seg(SegmentKind::MusicOnly, MUSIC_1),
        seg(SegmentKind::DoubleTalk, TALK),
        seg(SegmentKind::VoiceOnly, ALONE),
        seg(SegmentKind::MusicOnly, MUSIC_2),
    ];
    assemble(echo, voice, noise, segments)
}

/// Voice as loud as the echo.
fn loud() -> &'static Scene {
    static SCENE: OnceLock<Scene> = OnceLock::new();
    SCENE.get_or_init(|| build_scene(0.0))
}

/// The owner's case: voice 10 dB below the echo.
fn quiet() -> &'static Scene {
    static SCENE: OnceLock<Scene> = OnceLock::new();
    SCENE.get_or_init(|| build_scene(-10.0))
}

// ---------------------------------------------------------------- helpers

/// Sum of scaled signals, then delayed by `lag` (same length as the inputs).
fn output(parts: &[(&[f32], f64)], lag: usize) -> Vec<f32> {
    let n = parts[0].0.len();
    let mut out = vec![0.0f32; n];
    for t in 0..n.saturating_sub(lag) {
        out[t + lag] = parts.iter().map(|(x, g)| x[t] as f64 * g).sum::<f64>() as f32;
    }
    out
}

/// The scored part of a segment under the default guard.
fn guarded(range: (f64, f64)) -> (usize, usize) {
    (secs(range.0 + 0.3), secs(range.1 - 0.3))
}

/// Known answers for a processed voice.
struct Truth {
    kept_db: f64,
    kept_high_db: f64,
    sdr_db: f64,
}

/// The known answers, straight from their definitions, through one long FFT
/// of the whole scored stretch with brick-wall bands (the meter itself works
/// on short windows):
///   kept  = energy out over energy in, inside the analysed band;
///   SDR   = energy of the best per-band scaled copy of the original over
///           the energy of what is left.
fn voice_truth(original: &[f32], processed: &[f32], range: (usize, usize)) -> Truth {
    let n = dsp::next_pow2(range.1 - range.0);
    let v = dsp::rfft(&original[range.0..range.1], n);
    let y = dsp::rfft(&processed[range.0..range.1], n);
    let bin = |hz: f64| (hz * n as f64 / FS as f64).round() as usize;
    let (mut vv, mut yy, mut steady) = (0.0, 0.0, 0.0);
    let (mut vv_high, mut yy_high) = (0.0, 0.0);
    let mut band = 0;
    loop {
        let lo = ANALYSIS_BAND_HZ.0 + band as f64 * BAND_WIDTH_HZ;
        if lo >= ANALYSIS_BAND_HZ.1 - 1.0 {
            break;
        }
        let (mut bvv, mut byy, mut bvy) = (0.0, 0.0, (0.0, 0.0));
        for k in bin(lo)..bin(lo + BAND_WIDTH_HZ) {
            bvv += v[k].0 * v[k].0 + v[k].1 * v[k].1;
            byy += y[k].0 * y[k].0 + y[k].1 * y[k].1;
            bvy.0 += v[k].0 * y[k].0 + v[k].1 * y[k].1;
            bvy.1 += v[k].0 * y[k].1 - v[k].1 * y[k].0;
        }
        vv += bvv;
        yy += byy;
        steady += (bvy.0 * bvy.0 + bvy.1 * bvy.1) / bvv;
        if lo >= MeterOptions::default().high_band_hz {
            vv_high += bvv;
            yy_high += byy;
        }
        band += 1;
    }
    assert_eq!(band, 14);
    Truth {
        kept_db: 10.0 * (yy / vv).log10(),
        kept_high_db: 10.0 * (yy_high / vv_high).log10(),
        sdr_db: 10.0 * (steady / (yy - steady)).log10(),
    }
}

/// Brick-wall filter through one long FFT: keeps `keep_hz.0..keep_hz.1`.
fn brick_wall(x: &[f32], keep_hz: (f64, f64)) -> Vec<f32> {
    let n = dsp::next_pow2(x.len());
    let mut spec = dsp::rfft(x, n);
    let hz = FS as f64 / n as f64;
    for (k, v) in spec.iter_mut().enumerate() {
        let f = k.min(n - k) as f64 * hz;
        if f < keep_hz.0 || f >= keep_hz.1 {
            *v = (0.0, 0.0);
        }
    }
    dsp::fft(&mut spec, true);
    spec.iter().take(x.len()).map(|v| v.0 as f32).collect()
}

fn low_pass(x: &[f32], cutoff_hz: f64) -> Vec<f32> {
    brick_wall(x, (0.0, cutoff_hz))
}

/// The part of a signal inside the band the meter analyses.
fn in_band(x: &[f32]) -> Vec<f32> {
    brick_wall(x, ANALYSIS_BAND_HZ)
}

/// One second-order filter section (direct form 1), coefficients as in the
/// well-known audio EQ cookbook.
fn biquad(x: &mut [f64], b: [f64; 3], a: [f64; 3]) {
    let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
    for v in x.iter_mut() {
        let y = (b[0] * *v + b[1] * x1 + b[2] * x2 - a[1] * y1 - a[2] * y2) / a[0];
        (x2, x1, y2, y1) = (x1, *v, y1, y);
        *v = y;
    }
}

fn high_pass_section(x: &mut [f64], hz: f64, q: f64) {
    let w = 2.0 * std::f64::consts::PI * hz / FS as f64;
    let alpha = w.sin() / (2.0 * q);
    let c = w.cos();
    biquad(x, [(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0], [1.0 + alpha, -2.0 * c, 1.0 - alpha]);
}

fn all_pass_section(x: &mut [f64], hz: f64, q: f64) {
    let w = 2.0 * std::f64::consts::PI * hz / FS as f64;
    let alpha = w.sin() / (2.0 * q);
    let c = w.cos();
    biquad(x, [1.0 - alpha, -2.0 * c, 1.0 + alpha], [1.0 + alpha, -2.0 * c, 1.0 - alpha]);
}

/// A stand-in for the real pipeline's fixed response, which is not a plain
/// delay: a steep high-pass at 90 Hz, low frequencies delayed far longer
/// than high ones (three all-pass sections), 0.4 dB of loss.
fn pipeline_like(x: &[f32]) -> Vec<f32> {
    let mut y: Vec<f64> = x.iter().map(|v| *v as f64 * dsp::db_to_amp(-0.4)).collect();
    high_pass_section(&mut y, 90.0, 0.54);
    high_pass_section(&mut y, 90.0, 1.31);
    all_pass_section(&mut y, 150.0, 1.0);
    all_pass_section(&mut y, 260.0, 1.2);
    all_pass_section(&mut y, 420.0, 1.5);
    y.into_iter().map(|v| v as f32).collect()
}

fn close(name: &str, got: Option<f64>, want: f64, tol: f64) {
    let got = got.unwrap_or_else(|| panic!("{name}: no figure"));
    println!("  {name}: measured {got:.3}, expected {want:.3} (tolerance {tol})");
    assert!((got - want).abs() <= tol, "{name}: measured {got}, expected {want} +-{tol}");
}

fn at_least(name: &str, got: Option<f64>, min: f64) {
    let got = got.unwrap_or_else(|| panic!("{name}: no figure"));
    println!("  {name}: measured {got:.3}, expected at least {min:.3}");
    assert!(got >= min, "{name}: measured {got}, expected at least {min}");
}

fn at_most(name: &str, got: Option<f64>, max: f64) {
    let got = got.unwrap_or_else(|| panic!("{name}: no figure"));
    println!("  {name}: measured {got:.3}, expected at most {max:.3}");
    assert!(got <= max, "{name}: measured {got}, expected at most {max}");
}

fn all_finite(s: &Score) {
    let mut values = vec![
        Some(s.lag_ms),
        Some(s.lag_confidence),
        s.echo_removed_db,
        s.echo_to_noise_db,
        s.echo_removed_band_db,
        s.echo_to_noise_band_db,
        s.convergence_s,
        s.voice_kept_db,
        s.voice_kept_high_db,
        s.voice_sdr_db,
        s.voice_dropped_share,
        s.voice_judged_share,
        s.doubletalk_echo_removed_db,
        s.doubletalk_echo_removed_high_db,
        s.doubletalk_scored_share,
        s.voice_only_kept_db,
        s.voice_only_kept_high_db,
        s.voice_only_sdr_db,
        s.voice_only_dropped_share,
        s.voice_only_judged_share,
        Some(s.music_scored_s),
        Some(s.doubletalk_scored_s),
        Some(s.voice_only_scored_s),
    ];
    for m in &s.music_segments {
        values.extend([m.echo_removed_db, m.echo_to_noise_db, m.echo_removed_band_db]);
        values.extend([m.echo_removed_band_whole_db, m.echo_to_noise_band_db, m.convergence_s]);
        values.extend([Some(m.start_s), Some(m.end_s)]);
    }
    for v in values.into_iter().flatten() {
        assert!(v.is_finite(), "a figure is not finite: {s:?}");
        assert!(v.abs() <= 1e6, "a figure is absurd: {s:?}");
    }
    let shares = [
        s.voice_dropped_share,
        s.voice_judged_share,
        s.doubletalk_scored_share,
        s.voice_only_dropped_share,
        s.voice_only_judged_share,
    ];
    for v in shares.into_iter().flatten() {
        assert!((0.0..=1.0).contains(&v));
    }
    assert!(!s.summary().is_empty());
}

/// Echo removal and its noise bound expected over the second half of every
/// music-only segment when the output there is `echo_gain * echo + noise`.
fn music_truth(echo: &[f32], noise: &[f32], echo_gain: f64) -> (f64, f64) {
    let (mut e, mut c, mut nz) = (0.0, 0.0, 0.0);
    for range in [MUSIC_1, MUSIC_2] {
        let (a, b) = guarded(range);
        let mid = a + (b - a) / 2;
        for t in mid..b.min(echo.len() - LAG) {
            let (ev, nv) = (echo[t] as f64, noise[t] as f64);
            e += ev * ev;
            nz += nv * nv;
            c += (echo_gain * ev + nv).powi(2);
        }
    }
    (10.0 * (e / c).log10(), 10.0 * (e / nz).log10())
}

/// Echo and noise of the standard scene inside the analysed band. Both
/// standard scenes share them, so they are filtered once.
fn band_parts() -> &'static (Vec<f32>, Vec<f32>) {
    static PARTS: OnceLock<(Vec<f32>, Vec<f32>)> = OnceLock::new();
    PARTS.get_or_init(|| (in_band(&loud().echo), in_band(&loud().noise)))
}

/// Expected echo removal and noise bound inside the analysed band.
fn music_truth_band(echo_gain: f64) -> (f64, f64) {
    let (echo, noise) = band_parts();
    music_truth(echo, noise, echo_gain)
}

fn with_lag(lag: usize) -> MeterOptions {
    MeterOptions { known_lag: Some(lag), ..Default::default() }
}

// ------------------------------------------------------------------ tests

#[test]
fn pass_through_scores_zero_everywhere() {
    let scene = loud();
    let cleaned = output(&[(&scene.mic, 1.0)], LAG);
    let s = score(scene, &cleaned);
    println!("pass-through\n{s}");
    assert_eq!(s.lag_samples, LAG);
    assert!(s.phase_corrected);
    close("lag_ms", Some(s.lag_ms), 60.27, 0.01);
    at_least("lag_confidence", Some(s.lag_confidence), 0.999);
    // Output = echo + noise with the noise 40 dB down: -0.0004 dB.
    close("echo_removed_db", s.echo_removed_db, 0.0, 0.01);
    close("echo_removed_band_db", s.echo_removed_band_db, 0.0, 0.01);
    close("echo_to_noise_db", s.echo_to_noise_db, music_truth(&scene.echo, &scene.noise, 1.0).1, 0.01);
    close("echo_to_noise_band_db", s.echo_to_noise_band_db, music_truth_band(1.0).1, 0.1);
    assert!(!s.echo_is_noise_limited());
    close("voice_kept_db", s.voice_kept_db, 0.0, 0.05);
    close("voice_kept_high_db", s.voice_kept_high_db, 0.0, 0.05);
    at_least("voice_sdr_db", s.voice_sdr_db, 40.0);
    close("voice_dropped_share", s.voice_dropped_share, 0.0, 0.001);
    close("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, 0.0, 0.05);
    close("doubletalk_echo_removed_db", s.doubletalk_echo_removed_db, 0.0, 0.05);
    close("voice_only_kept_db", s.voice_only_kept_db, 0.0, 0.05);
    at_least("voice_only_sdr_db", s.voice_only_sdr_db, 40.0);
    close("voice_only_dropped_share", s.voice_only_dropped_share, 0.0, 0.001);
    // Nothing changed over time, so the first window is already settled.
    close("convergence_s", s.convergence_s, 0.2, 0.01);
    all_finite(&s);
}

#[test]
fn echo_down_20_db_voice_untouched() {
    let scene = loud();
    let cleaned = output(&[(&scene.voice, 1.0), (&scene.echo, 0.1), (&scene.noise, 1.0)], LAG);
    let s = score(scene, &cleaned);
    println!("echo down 20 dB\n{s}");
    assert_eq!(s.lag_samples, LAG);
    // 0.01 of the echo power plus the noise: just under 20 dB.
    let (want, bound) = music_truth(&scene.echo, &scene.noise, 0.1);
    close("echo_removed_db", s.echo_removed_db, want, 0.01);
    close("echo_removed_db against 20", s.echo_removed_db, 20.0, 0.1);
    close("echo_to_noise_db", s.echo_to_noise_db, bound, 0.01);
    let (want, bound) = music_truth_band(0.1);
    close("echo_removed_band_db", s.echo_removed_band_db, want, 0.05);
    close("echo_removed_band_db against 20", s.echo_removed_band_db, 20.0, 0.1);
    close("echo_to_noise_band_db", s.echo_to_noise_band_db, bound, 0.1);
    assert!(!s.echo_is_noise_limited());
    close("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, 20.0, 0.2);
    close("doubletalk_echo_removed_db", s.doubletalk_echo_removed_db, 20.0, 0.2);
    close("voice_kept_db", s.voice_kept_db, 0.0, 0.05);
    at_least("voice_sdr_db", s.voice_sdr_db, 40.0);
    close("voice_dropped_share", s.voice_dropped_share, 0.0, 0.001);
    close("voice_only_kept_db", s.voice_only_kept_db, 0.0, 0.05);
    assert_eq!(s.music_segments.len(), 2);
    all_finite(&s);
}

#[test]
fn scaled_voice_is_quieter_but_not_distorted() {
    let scene = loud();
    let cleaned = output(&[(&scene.voice, 0.5), (&scene.echo, 0.1)], LAG);
    let s = score(scene, &cleaned);
    println!("voice at half amplitude\n{s}");
    assert_eq!(s.lag_samples, LAG);
    close("voice_kept_db", s.voice_kept_db, -6.02, 0.05);
    close("voice_kept_high_db", s.voice_kept_high_db, -6.02, 0.05);
    at_least("voice_sdr_db", s.voice_sdr_db, 40.0);
    close("voice_dropped_share", s.voice_dropped_share, 0.0, 0.001);
    close("voice_only_kept_db", s.voice_only_kept_db, -6.02, 0.05);
    close("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, 20.0, 0.2);
    // No noise in the output at all: exactly the echo gain.
    close("echo_removed_db", s.echo_removed_db, 20.0, 0.01);
    close("echo_removed_band_db", s.echo_removed_band_db, 20.0, 0.01);
    all_finite(&s);
}

/// Tolerances of one "the voice was processed like this" case.
struct Tolerance {
    kept: f64,
    sdr: f64,
    dropped: f64,
}

/// Runs one such case on a scene: echo down 20 dB, noise passed, and the
/// voice replaced by `processed`. Checks kept and SDR, in double talk and
/// alone, against the long-FFT truth.
fn processed_voice_case(label: &str, scene: &Scene, processed: &[f32], dropped: (f64, f64), tol: Tolerance) -> Score {
    let cleaned = output(&[(processed, 1.0), (&scene.echo, 0.1), (&scene.noise, 1.0)], LAG);
    let s = score(scene, &cleaned);
    println!("{label}\n{s}");
    assert_eq!(s.lag_samples, LAG);
    let truth = voice_truth(&scene.voice, processed, guarded(TALK));
    close("voice_kept_db", s.voice_kept_db, truth.kept_db, tol.kept);
    close("voice_kept_high_db", s.voice_kept_high_db, truth.kept_high_db.max(-40.0), tol.kept.max(1.0));
    close("voice_sdr_db", s.voice_sdr_db, truth.sdr_db.min(SDR_LIMIT_DB), tol.sdr);
    close("voice_dropped_share", s.voice_dropped_share, dropped.0, tol.dropped);
    let truth = voice_truth(&scene.voice, processed, guarded(ALONE));
    close("voice_only_kept_db", s.voice_only_kept_db, truth.kept_db, tol.kept);
    close("voice_only_sdr_db", s.voice_only_sdr_db, truth.sdr_db.min(SDR_LIMIT_DB), tol.sdr);
    close("voice_only_dropped_share", s.voice_only_dropped_share, dropped.1, tol.dropped);
    // The music was still removed by 20 dB under the damaged voice. The
    // copy-only figure reads exactly that. The cautious figure also counts
    // what the damage did to the voice as leftover, so it reads lower, by
    // more the louder the voice; it must never read higher.
    close("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, 20.0, 0.5);
    let cautious = s.doubletalk_echo_removed_db.unwrap();
    println!("  doubletalk_echo_removed_db: measured {cautious:.3}, expected 15 to 20.2");
    assert!((15.0..=20.2).contains(&cautious), "cautious figure {cautious}");
    close("echo_removed_band_db", s.echo_removed_band_db, 20.0, 0.1);
    all_finite(&s);
    s
}

const GATE_PERIOD_S: f64 = 0.4;

/// Every other 200 ms of the voice zeroed: the dropped words.
fn gated(voice: &[f32]) -> Vec<f32> {
    let period = secs(GATE_PERIOD_S);
    voice.iter().enumerate().map(|(i, v)| if i % period < period / 2 { *v } else { 0.0 }).collect()
}

/// Share of the voice energy (inside the analysed band) that falls in the
/// zeroed halves of the gate.
fn gated_share(voice_in_band: &[f32], range: (usize, usize)) -> f64 {
    let period = secs(GATE_PERIOD_S);
    let energy = |keep: &dyn Fn(usize) -> bool| -> f64 {
        (range.0..range.1).filter(|i| keep(*i)).map(|i| (voice_in_band[i] as f64).powi(2)).sum()
    };
    energy(&|i| i % period >= period / 2) / energy(&|_| true)
}

#[test]
fn gated_voice_matches_its_known_loss() {
    let scene = loud();
    let processed = gated(&scene.voice);
    let band = in_band(&scene.voice);
    let dropped = (gated_share(&band, guarded(TALK)), gated_share(&band, guarded(ALONE)));
    println!("gate: {:.1} % / {:.1} % of the voice energy falls in the zeroed halves", dropped.0 * 100.0, dropped.1 * 100.0);
    let tol = Tolerance { kept: 0.35, sdr: 0.7, dropped: 0.05 };
    processed_voice_case("voice gated 200 ms on, 200 ms off", scene, &processed, dropped, tol);
}

#[test]
fn low_passed_voice_is_quieter_and_muffled_but_steady() {
    let scene = loud();
    let processed = low_pass(&scene.voice, 1000.0);
    // What is gone is exactly what is not kept.
    let lost = |range| 1.0 - 10f64.powf(voice_truth(&scene.voice, &processed, range).kept_db / 10.0);
    let dropped = (lost(guarded(TALK)), lost(guarded(ALONE)));
    println!("low-pass: {:.1} % / {:.1} % of the voice energy lies above 1 kHz", dropped.0 * 100.0, dropped.1 * 100.0);
    // A fixed filter is not time-varying damage, so the truth for the SDR is
    // "none" except in the one band the cut-off runs through.
    let cleaned = output(&[(&processed, 1.0), (&scene.echo, 0.1), (&scene.noise, 1.0)], LAG);
    let s = score(scene, &cleaned);
    println!("voice low-passed at 1 kHz\n{s}");
    let truth = voice_truth(&scene.voice, &processed, guarded(TALK));
    close("voice_kept_db", s.voice_kept_db, truth.kept_db, 0.2);
    close("voice_dropped_share", s.voice_dropped_share, dropped.0, 0.04);
    at_least("voice_sdr_db", s.voice_sdr_db, 15.0);
    let truth = voice_truth(&scene.voice, &processed, guarded(ALONE));
    close("voice_only_kept_db", s.voice_only_kept_db, truth.kept_db, 0.2);
    close("voice_only_dropped_share", s.voice_only_dropped_share, dropped.1, 0.04);
    // Nothing above 1.3 kHz survives: the muffled, underwater voice.
    at_most("voice_kept_high_db", s.voice_kept_high_db, -25.0);
    at_most("voice_only_kept_high_db", s.voice_only_kept_high_db, -25.0);
    close("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, 20.0, 0.5);
    all_finite(&s);
}

#[test]
fn tremolo_voice_matches_its_known_loss() {
    let scene = loud();
    // Gain swinging between 0.4 and 1.6 four times a second.
    let processed: Vec<f32> = scene
        .voice
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let g = 1.0 + 0.6 * (2.0 * std::f64::consts::PI * 4.0 * i as f64 / FS as f64).sin();
            (*v as f64 * g) as f32
        })
        .collect();
    // The gain never falls 10 dB, so nothing counts as dropped.
    let tol = Tolerance { kept: 0.15, sdr: 0.3, dropped: 0.01 };
    processed_voice_case("voice with 4 Hz tremolo", scene, &processed, (0.0, 0.0), tol);
}

#[test]
fn quiet_voice_under_loud_echo_is_still_measured() {
    let scene = quiet();
    println!(
        "voice {:.1} dB against the echo in double talk",
        dsp::power_db(dsp::power(&scene.voice[secs(TALK.0)..secs(TALK.1)]))
            - dsp::power_db(dsp::power(&scene.echo[secs(TALK.0)..secs(TALK.1)]))
    );
    // Nothing removed at all: the hardest case for telling voice from echo.
    let cleaned = output(&[(&scene.mic, 1.0)], LAG);
    let s = score(scene, &cleaned);
    println!("quiet voice, pass-through\n{s}");
    assert_eq!(s.lag_samples, LAG);
    close("voice_kept_db", s.voice_kept_db, 0.0, 0.05);
    at_least("voice_sdr_db", s.voice_sdr_db, 40.0);
    close("voice_dropped_share", s.voice_dropped_share, 0.0, 0.001);
    close("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, 0.0, 0.05);
    at_least("doubletalk_scored_share", s.doubletalk_scored_share, 0.9);

    // Echo down 20 dB and the voice gated: same answers as for a loud voice.
    let processed = gated(&scene.voice);
    let band = in_band(&scene.voice);
    let dropped = (gated_share(&band, guarded(TALK)), gated_share(&band, guarded(ALONE)));
    let tol = Tolerance { kept: 0.35, sdr: 0.7, dropped: 0.05 };
    processed_voice_case("quiet voice, gated", scene, &processed, dropped, tol);
}

#[test]
fn leftover_echo_that_is_not_a_copy_does_not_fool_the_voice_figures() {
    // A real canceller leaves echo that is not a scaled copy of the echo
    // (the late part of the room, for one). Model it as unrelated music-like
    // sound 15 dB below the echo. The voice is 10 dB below the echo and
    // comes out halved, so the leftover is 1 dB ABOVE the voice it hides.
    let scene = quiet();
    let n = scene.len();
    let talk = (secs(TALK.0), secs(TALK.1));
    let mut stray = echo_like(n, &[(secs(MUSIC_1.0), talk.1), (secs(MUSIC_2.0), n)], 77);
    scale_to(&mut stray, talk, ECHO_RMS * dsp::db_to_amp(-15.0));

    let half: Vec<f32> = scene.voice.iter().map(|v| 0.5 * v).collect();
    let cleaned = output(&[(&half, 1.0), (&stray, 1.0), (&scene.noise, 1.0)], LAG);
    let s = score(scene, &cleaned);
    println!("quiet voice halved, unrelated leftover 15 dB under the echo\n{s}");
    assert_eq!(s.lag_samples, LAG);
    close("voice_kept_db", s.voice_kept_db, -6.02, 0.2);
    at_least("voice_sdr_db", s.voice_sdr_db, 15.0);
    at_most("voice_dropped_share", s.voice_dropped_share, 0.05);
    // The cautious figure sees the leftover; the copy-only figure cannot,
    // and reads far higher. The truth (15 dB over all frequencies, a little
    // different inside the band) is the cautious one here.
    let (echo_band, _) = band_parts();
    let in_talk = |x: &[f32]| dsp::power(&x[guarded(TALK).0..guarded(TALK).1]);
    let truth = dsp::power_db(in_talk(echo_band)) - dsp::power_db(in_talk(&in_band(&stray)));
    close("doubletalk_echo_removed_db", s.doubletalk_echo_removed_db, truth, 0.5);
    at_least("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, truth + 8.0);
    close("echo_removed_db", s.echo_removed_db, 15.0, 0.3);

    at_least("voice_judged_share", s.voice_judged_share, 0.9);

    // Voice removed entirely under the same leftover: it must read as gone,
    // not as "partly kept" because the fit caught some of the leftover.
    let cleaned = output(&[(&stray, 1.0), (&scene.noise, 1.0)], LAG);
    let s = score_with(scene, &cleaned, &with_lag(LAG));
    println!("quiet voice removed, same leftover\n{s}");
    at_most("voice_kept_db", s.voice_kept_db, -20.0);
    at_least("voice_dropped_share", s.voice_dropped_share, 0.95);
    assert_eq!(s.voice_sdr_db, None);
    all_finite(&s);

    // Ten dB more leftover: now it is 11 dB above the halved voice. The
    // energy sums still hold, but single pieces of voice can no longer be
    // told from the leftover, so no dropped share is given rather than a
    // wrong one (unjudged, it would read 35 %).
    scale_to(&mut stray, talk, ECHO_RMS * dsp::db_to_amp(-5.0));
    let cleaned = output(&[(&half, 1.0), (&stray, 1.0), (&scene.noise, 1.0)], LAG);
    let s = score(scene, &cleaned);
    println!("quiet voice halved, unrelated leftover 5 dB under the echo\n{s}");
    assert_eq!(s.lag_samples, LAG);
    close("voice_kept_db", s.voice_kept_db, -6.02, 0.5);
    at_most("voice_judged_share", s.voice_judged_share, 0.1);
    assert_eq!(s.voice_dropped_share, None);
    all_finite(&s);
}

#[test]
fn pipeline_that_is_not_a_plain_delay_scores_as_untouched() {
    // The real pipeline has a steep high-pass and delays low frequencies
    // much longer than high ones, so its output is not "the microphone,
    // later". None of that is damage to the voice.
    let scene = quiet();
    let through: Vec<f32> = pipeline_like(&scene.voice);
    let truth = voice_truth(&scene.voice, &through, guarded(TALK));
    let truth_alone = voice_truth(&scene.voice, &through, guarded(ALONE));
    println!("the filter alone keeps {:.2} dB of the voice ({:.2} dB above 1.3 kHz)", truth.kept_db, truth.kept_high_db);

    // Everything through the pipeline, echo down 20 dB first.
    let sum: Vec<f32> = (0..scene.len()).map(|i| scene.voice[i] + 0.1 * scene.echo[i] + scene.noise[i]).collect();
    let cleaned = output(&[(&pipeline_like(&sum), 1.0)], LAG);
    let s = score(scene, &cleaned);
    println!("pipeline-like filter, echo down 20 dB\n{s}");
    // The high end of the filter is delayed a few samples more than the
    // plain lag; the search finds that, not LAG itself.
    assert!(s.lag_samples >= LAG && s.lag_samples <= LAG + 30, "lag {}", s.lag_samples);
    close("voice_kept_db", s.voice_kept_db, truth.kept_db, 0.1);
    close("voice_kept_high_db", s.voice_kept_high_db, truth.kept_high_db, 0.1);
    at_least("voice_sdr_db", s.voice_sdr_db, 28.0);
    close("voice_dropped_share", s.voice_dropped_share, 0.0, 0.005);
    close("voice_only_kept_db", s.voice_only_kept_db, truth_alone.kept_db, 0.1);
    at_least("voice_only_sdr_db", s.voice_only_sdr_db, 28.0);
    close("voice_only_dropped_share", s.voice_only_dropped_share, 0.0, 0.005);
    // 20 dB plus the filter's own 0.4 dB.
    close("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, 20.4, 0.5);
    close("echo_removed_band_db", s.echo_removed_band_db, 20.4, 0.3);
    // The high-pass takes the bottom of the echo away on top of that, which
    // flatters the all-frequency figure.
    at_least("echo_removed_db", s.echo_removed_db, s.echo_removed_band_db.unwrap() + 0.3);
    all_finite(&s);

    // The same with the voice gated before the pipeline: the gate is found,
    // with the same answers as without the filter (plus its 0.4 dB).
    let processed = gated(&scene.voice);
    let sum: Vec<f32> = (0..scene.len()).map(|i| processed[i] + 0.1 * scene.echo[i] + scene.noise[i]).collect();
    let cleaned = output(&[(&pipeline_like(&sum), 1.0)], LAG);
    let g = score(scene, &cleaned);
    println!("pipeline-like filter, voice gated\n{g}");
    let gate = voice_truth(&scene.voice, &processed, guarded(TALK));
    close("voice_kept_db, gated", g.voice_kept_db, gate.kept_db + truth.kept_db, 0.4);
    close("voice_sdr_db, gated", g.voice_sdr_db, gate.sdr_db, 0.7);

    // A voice 20 dB under music that is not removed at all, and no stretch
    // of voice alone to learn the pipeline's phase from: the hardest case
    // for the correction (it switches to long measuring blocks here).
    let mut buried = build_scene(-20.0);
    buried.segments.retain(|s| s.kind != SegmentKind::VoiceOnly);
    let cleaned = output(&[(&pipeline_like(&buried.mic), 1.0)], LAG);
    let b = score(&buried, &cleaned);
    println!("voice 20 dB under the music, nothing removed, no voice-only stretch\n{b}");
    assert!(b.phase_corrected);
    close("voice_kept_db, buried", b.voice_kept_db, truth.kept_db, 0.15);
    close("doubletalk_echo_removed_db, buried", b.doubletalk_echo_removed_db, 0.4, 0.2);
    assert!(b.voice_only_kept_db.is_none());

    // Without the phase correction the same untouched voice reads as
    // damaged. This is why the correction exists.
    let cleaned = output(&[(&pipeline_like(&scene.mic), 1.0)], LAG);
    let raw = score_with(scene, &cleaned, &MeterOptions { equalise: false, ..Default::default() });
    let fixed = score(scene, &cleaned);
    println!("pass-through pipeline, correction off\n{raw}\ncorrection on\n{fixed}");
    assert!(fixed.phase_corrected && !raw.phase_corrected);
    close("voice_kept_db", fixed.voice_kept_db, truth.kept_db, 0.1);
    close("doubletalk_echo_removed_high_db", fixed.doubletalk_echo_removed_high_db, 0.4, 0.2);
    at_most("voice_kept_db with the correction off", raw.voice_kept_db, truth.kept_db - 0.5);
}

/// Low rumble: noise below 40 Hz only, 26 dB under the echo, as in the
/// owner's room.
fn rumble_scene() -> Scene {
    let mut scene = quiet().clone();
    let mut rumble = low_pass(&white(scene.len(), 44, 1.0), 40.0);
    scale_to(&mut rumble, (0, scene.len()), ECHO_RMS * dsp::db_to_amp(-26.0));
    for i in 0..scene.len() {
        scene.mic[i] += rumble[i] - scene.noise[i];
    }
    scene.noise = rumble;
    scene
}

#[test]
fn rumble_and_the_high_pass_do_not_fool_the_echo_figures() {
    let scene = rumble_scene();
    for (label, gain, db) in [("20 dB", 0.1, 20.0), ("40 dB", 0.01, 40.0)] {
        let sum: Vec<f32> =
            (0..scene.len()).map(|i| scene.voice[i] + (gain * scene.echo[i] as f64) as f32 + scene.noise[i]).collect();
        let cleaned = output(&[(&pipeline_like(&sum), 1.0)], LAG);
        let s = score(&scene, &cleaned);
        println!("rumble at -26 dB, pipeline-like filter, echo down {label}\n{s}");
        assert!(s.lag_samples >= LAG && s.lag_samples <= LAG + 30, "lag {}", s.lag_samples);
        // All frequencies: the rumble bounds the figure at 26 dB on paper...
        close("echo_to_noise_db", s.echo_to_noise_db, 26.0, 0.5);
        // ...but none of the rumble is inside the band, so the band figure
        // is the canceller's own work: the echo gain plus the filter's 0.4.
        at_least("echo_to_noise_band_db", s.echo_to_noise_band_db, 60.0);
        close("echo_removed_band_db", s.echo_removed_band_db, db + 0.4, 0.3);
        assert!(!s.echo_is_noise_limited());
        // The high-pass removes the rumble and the bottom of the echo, so
        // the all-frequency figure reads higher than the canceller earned,
        // and can pass its own noise bound.
        at_least("echo_removed_db", s.echo_removed_db, db + 0.7);
        close("convergence_s", s.convergence_s, 0.2, 0.01);
        close("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, db + 0.4, 1.0);
        close("voice_kept_db", s.voice_kept_db, -0.4, 0.15);
        at_least("voice_sdr_db", s.voice_sdr_db, 28.0);
        all_finite(&s);
    }
}

/// A music-only scene of `total` seconds whose output is
/// `gain(seconds into the music) * echo + noise`, delayed by LAG.
fn music_only_run(total: f64, gain: impl Fn(f64) -> f64) -> (Scene, Vec<f32>) {
    let n = secs(total + 1.0);
    let music = (secs(0.5), secs(total + 0.5));
    let mut echo = echo_like(n, &[music], 5);
    scale_to(&mut echo, music, ECHO_RMS);
    let noise = white(n, 6, NOISE_RMS);
    let segments = vec![
        Segment { kind: SegmentKind::Silence, start: 0, end: music.0 },
        Segment { kind: SegmentKind::MusicOnly, start: music.0, end: music.1 },
        Segment { kind: SegmentKind::Silence, start: music.1, end: n },
    ];
    let scene = assemble(echo, vec![0.0; n], noise, segments);
    let residual: Vec<f32> = (0..n)
        .map(|t| (scene.echo[t] as f64 * gain(t.saturating_sub(music.0) as f64 / FS as f64)) as f32)
        .collect();
    let cleaned = output(&[(&residual, 1.0), (&scene.noise, 1.0)], LAG);
    (scene, cleaned)
}

#[test]
fn convergence_time_and_settled_figure() {
    // Ten seconds of music. The echo gain in the output falls in a straight
    // line from 1 to 0.05 over the first three seconds and stays there.
    let (scene, cleaned) = music_only_run(10.0, |t| 1.0 - 0.95 * (t / 3.0).min(1.0));
    let s = score(&scene, &cleaned);
    println!("convergence ramp\n{s}");
    assert_eq!(s.lag_samples, LAG, "no voice here: the lag comes from the noise");
    // Settled: gain 0.05 is 26.02 dB; with the noise at -40 dB it is
    // 10*log10(1 / (0.0025 + 0.0001)) = 25.85 dB.
    close("echo_removed_db", s.echo_removed_db, 25.85, 0.1);
    close("echo_to_noise_db", s.echo_to_noise_db, 40.0, 0.2);
    close("echo_removed_band_db", s.echo_removed_band_db, 25.9, 0.15);
    assert!(!s.echo_is_noise_limited());
    // The average over the whole segment is far lower: that is not reported
    // as the headline.
    let whole = s.music_segments[0].echo_removed_band_whole_db;
    at_most("echo_removed_band_whole_db", whole, 16.0);
    // The gain reaches its final value 3.0 s in. A 400 ms window centred a
    // little earlier is already within 3 dB; steps are 43 ms.
    close("convergence_s", s.convergence_s, 3.0, 0.1);
    assert!(s.voice_kept_db.is_none() && s.voice_only_kept_db.is_none());
    all_finite(&s);

    // The strict rule (no dips allowed) gives the same answer on a clean ramp.
    let strict = score_with(&scene, &cleaned, &MeterOptions { dip_tolerance: 0.0, ..Default::default() });
    assert_eq!(strict.convergence_s, s.convergence_s);
}

#[test]
fn slow_convergence_with_a_relapse_and_a_dip() {
    // Forty seconds of music, as a long echo filter needs. The echo gain
    // comes down in steps, relapses once on the way, reaches its final 0.05
    // after 18 s, and later has one bad 300 ms (a loud passage, say).
    let gain = |t: f64| match t {
        t if t < 2.0 => 1.0,
        t if t < 5.0 => 0.3,
        t if t < 7.0 => 0.6,
        t if t < 12.0 => 0.2,
        t if t < 18.0 => 0.1,
        t if (30.0..30.3).contains(&t) => 0.3,
        _ => 0.05,
    };
    let (scene, cleaned) = music_only_run(40.0, gain);
    let s = score(&scene, &cleaned);
    println!("slow, uneven convergence\n{s}");
    assert_eq!(s.lag_samples, LAG);
    // Within 3 dB of the settled figure means a gain of 0.07 or less: from
    // 18 s on. The window that first qualifies straddles the step.
    close("convergence_s", s.convergence_s, 18.0, 0.15);
    // The settled half holds the 0.3 s dip: 20 s at 0.05 with 0.3 s at 0.3
    // is 10*log10(1 / (0.0026 + 0.3/19.7 * (0.09 - 0.0025))) = 24.1 dB.
    close("echo_removed_band_db", s.echo_removed_band_db, 24.1, 0.4);
    // Whole segment: (1.7*1 + 3*0.09 + 2*0.36 + 5*0.04 + 6*0.01 + 21.4*0.0025
    // + 0.3*0.09) / 39.4 plus the noise is 0.0770, or 11.1 dB.
    close("echo_removed_band_whole_db", s.music_segments[0].echo_removed_band_whole_db, 11.1, 0.3);

    // Demanding that every later window holds moves the answer past the dip.
    let strict = score_with(&scene, &cleaned, &MeterOptions { dip_tolerance: 0.0, ..Default::default() });
    // The first window clear of the dip starts at 30.3 s; its middle is 0.2 s on.
    close("convergence_s, no dips allowed", strict.convergence_s, 30.5, 0.1);

    // Still getting worse at the end: it never holds.
    let (scene, cleaned) = music_only_run(12.0, |t| if t < 9.0 { 0.05 } else { 0.5 });
    let s = score(&scene, &cleaned);
    println!("diverging at the end\n{s}");
    assert_eq!(s.convergence_s, None);
}

#[test]
fn noise_limited_removal_equals_the_bound() {
    let scene = loud();
    // Echo gone completely; voice and noise untouched.
    let cleaned = output(&[(&scene.voice, 1.0), (&scene.noise, 1.0)], LAG);
    let s = score(scene, &cleaned);
    println!("echo fully removed\n{s}");
    assert_eq!(s.lag_samples, LAG);
    let bound = music_truth(&scene.echo, &scene.noise, 0.0).1;
    close("echo_to_noise_db", s.echo_to_noise_db, bound, 0.01);
    close("echo_removed_db", s.echo_removed_db, bound, 0.01);
    let bound = music_truth_band(0.0).1;
    close("echo_to_noise_band_db", s.echo_to_noise_band_db, bound, 0.1);
    close("echo_removed_band_db", s.echo_removed_band_db, s.echo_to_noise_band_db.unwrap(), 0.01);
    assert!(s.echo_is_noise_limited());
    at_least("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, 45.0);
    close("voice_kept_db", s.voice_kept_db, 0.0, 0.05);
    all_finite(&s);
}

#[test]
fn each_music_segment_is_scored_on_its_own() {
    let scene = loud();
    // 10 dB removed before the talking, 30 dB after it.
    let split = secs(ALONE.0);
    let residual: Vec<f32> =
        scene.echo.iter().enumerate().map(|(t, e)| e * if t < split { 0.316_227_77 } else { 0.031_622_78 }).collect();
    let cleaned = output(&[(&scene.voice, 1.0), (&residual, 1.0)], LAG);
    let s = score(scene, &cleaned);
    println!("10 dB before the talker, 30 dB after\n{s}");
    assert_eq!(s.music_segments.len(), 2);
    let (first, second) = (&s.music_segments[0], &s.music_segments[1]);
    close("music 1 echo_removed_db", first.echo_removed_db, 10.0, 0.01);
    close("music 1 echo_removed_band_db", first.echo_removed_band_db, 10.0, 0.01);
    close("music 1 echo_removed_band_whole_db", first.echo_removed_band_whole_db, 10.0, 0.01);
    close("music 2 echo_removed_db", second.echo_removed_db, 30.0, 0.01);
    close("music 2 echo_removed_band_db", second.echo_removed_band_db, 30.0, 0.01);
    close("music 1 start_s", Some(first.start_s), MUSIC_1.0, 1e-9);
    close("music 2 end_s", Some(second.end_s), MUSIC_2.1, 1e-9);
    close("music 2 convergence_s", second.convergence_s, 0.2, 0.01);
    // The headline pools both settled halves, so it sits between the two.
    let pooled = s.echo_removed_band_db.unwrap();
    assert!(pooled > 10.0 && pooled < 30.0, "pooled {pooled}");
    close("doubletalk_echo_removed_high_db", s.doubletalk_echo_removed_high_db, 10.0, 0.2);
    all_finite(&s);
}

#[test]
fn lag_is_found_when_the_echo_is_almost_gone() {
    let scene = quiet();
    let reach = secs(0.3);
    // Echo down 60 dB, voice at a third, no noise passed through.
    let cleaned = output(&[(&scene.voice, 0.3), (&scene.echo, 0.001)], LAG);
    let found = find_lag(scene, &cleaned, reach);
    println!("echo down 60 dB: lag {} samples, match {:.3}", found.samples, found.confidence);
    assert_eq!(found.samples, LAG);
    assert!(found.confidence > 0.9);

    // Other lags across the search range (mic_delay_ms 0 to 100 gives 910
    // to 5710 samples), including none at all and the very end.
    for lag in [0usize, 1, 910, 2830, 5710, 9600, 14_400] {
        let cleaned = output(&[(&scene.voice, 0.3), (&scene.echo, 0.001)], lag);
        assert_eq!(find_lag(scene, &cleaned, reach).samples, lag);
        assert_eq!(score(scene, &cleaned).lag_samples, lag, "the default search reaches 300 ms");
    }

    // Voice gated and band-limited, residual echo unrelated to the echo:
    // still the right lag.
    let processed = low_pass(&gated(&scene.voice), 1500.0);
    let stray = white(scene.len(), 9, 0.01);
    let cleaned = output(&[(&processed, 1.0), (&stray, 1.0)], LAG);
    let found = find_lag(scene, &cleaned, reach);
    println!("damaged voice plus unrelated residue: lag {}, match {:.3}", found.samples, found.confidence);
    // With only 500 Hz to 1.5 kHz of voice left the peak is a millisecond
    // wide. A sample or two either way is put right later by the phase
    // correction.
    assert!(found.samples.abs_diff(LAG) <= 2, "lag {}", found.samples);

    // Polarity flipped: the envelope of the correlation does not care.
    let cleaned = output(&[(&scene.voice, -1.0), (&scene.echo, -0.1)], LAG);
    assert_eq!(find_lag(scene, &cleaned, reach).samples, LAG);
    let flipped = score(scene, &cleaned);
    close("voice_kept_db, polarity flipped", flipped.voice_kept_db, 0.0, 0.05);
    at_least("voice_sdr_db, polarity flipped", flipped.voice_sdr_db, 40.0);
}

#[test]
fn a_known_lag_gives_the_same_score_and_a_wrong_one_shows() {
    let scene = loud();
    let processed = gated(&scene.voice);
    let cleaned = output(&[(&processed, 1.0), (&scene.echo, 0.1), (&scene.noise, 1.0)], LAG);
    let searched = score(scene, &cleaned);
    let known = score_with(scene, &cleaned, &with_lag(LAG));
    assert_eq!(known.lag_confidence, 1.0);
    let mut same = known.clone();
    same.lag_confidence = searched.lag_confidence;
    assert_eq!(same, searched, "a supplied lag must not change any figure");

    // A supplied lag that is a little off (here 3 samples and 2 ms, as when
    // the caller only knows the nominal latency) is put right by the phase
    // correction: the figures barely move.
    let clean_voice = output(&[(&scene.voice, 1.0), (&scene.echo, 0.1), (&scene.noise, 1.0)], LAG);
    for off in [3usize, 96] {
        let near = score_with(scene, &clean_voice, &with_lag(LAG + off));
        println!("lag off by {off} samples\n{near}");
        close("voice_kept_db", near.voice_kept_db, 0.0, 0.1);
        at_least("voice_sdr_db", near.voice_sdr_db, 30.0);
        close("doubletalk_echo_removed_high_db", near.doubletalk_echo_removed_high_db, 20.0, 0.3);
        close("echo_removed_band_db", near.echo_removed_band_db, 20.0, 0.1);
    }

    // A lag that is plainly wrong (100 ms off) shows: the voice does not
    // line up with anything and is not reported as kept.
    let wrong = score_with(scene, &clean_voice, &with_lag(LAG + 4800));
    println!("lag off by 100 ms\n{wrong}");
    at_most("voice_kept_db with a wrong lag", wrong.voice_kept_db, -10.0);
}

#[test]
fn capture_constant_matches_noise() {
    // Voice, echo and output are three unrelated signals, so whatever the
    // fit credits to the voice was caught by chance. The correction assumes
    // it catches CAPTURE (1.8) times the mean unexplained energy per
    // spectrum value; here that number is measured.
    let n = secs(6.0);
    let segments = vec![Segment { kind: SegmentKind::DoubleTalk, start: 0, end: n }];
    let noise_scene = assemble(white(n, 1, 0.1), white(n, 2, 0.1), white(n, 3, 0.001), segments);
    let on_noise = voice::probe::measured_capture(&noise_scene, &white(n, 4, 0.1), SegmentKind::DoubleTalk);
    let real = quiet();
    let on_voice = voice::probe::measured_capture(real, &white(real.len(), 4, 0.1), SegmentKind::DoubleTalk);
    let stray = echo_like(real.len(), &[(0, real.len())], 77);
    let on_music = voice::probe::measured_capture(real, &stray, SegmentKind::DoubleTalk);
    println!("capture constant: {on_noise:.3} all noise, {on_voice:.3} voice-like under noise, {on_music:.3} voice-like under music-like");
    for measured in [on_noise, on_voice, on_music] {
        assert!((measured - 1.8).abs() < 0.15, "measured {measured}");
    }

    // And with it the figure for "none of the voice came through" is far
    // down, not the -11 dB or so an uncorrected fit would report.
    let s = score_with(&noise_scene, &white(n, 4, 0.1), &with_lag(0));
    println!("{s}");
    at_most("voice_kept_db for unrelated output", s.voice_kept_db, -22.0);
}

#[test]
fn odd_inputs_do_not_panic() {
    let scene = loud();
    let pass = output(&[(&scene.mic, 1.0)], LAG);

    // Nothing at all.
    let s = score(&Scene::default(), &[]);
    assert_eq!(s, Score::default());
    all_finite(&s);
    all_finite(&score(&Scene::default(), &pass[..1000]));
    all_finite(&score(scene, &[]));

    // Output shorter than the microphone: the end of the scene is not scored.
    let s = score(scene, &pass[..secs(10.0)]);
    println!("output cut at 10 s\n{s}");
    assert_eq!(s.lag_samples, LAG);
    close("echo_removed_db", s.echo_removed_db, 0.0, 0.01);
    close("voice_kept_db", s.voice_kept_db, 0.0, 0.05);
    assert!(s.voice_only_kept_db.is_none());
    assert!(s.doubletalk_scored_s < 3.0);
    all_finite(&s);
    for cut in [1usize, 2, 100, LAG, LAG + 1, secs(1.0), secs(1.2), secs(7.31), secs(7.5)] {
        all_finite(&score(scene, &pass[..cut]));
    }
    // Output longer than the microphone.
    let mut long = pass.clone();
    long.extend(std::iter::repeat_n(0.1f32, 5000));
    assert_eq!(score(scene, &long).lag_samples, LAG);

    // Silent output: everything was removed, voice included.
    let s = score(scene, &vec![0.0; scene.len()]);
    println!("silent output\n{s}");
    assert_eq!(s.lag_confidence, 0.0);
    assert_eq!(s.echo_removed_db, Some(DB_LIMIT));
    assert_eq!(s.echo_removed_band_db, Some(DB_LIMIT));
    assert_eq!(s.voice_kept_db, Some(-DB_LIMIT));
    assert_eq!(s.voice_sdr_db, None, "nothing left to judge the distortion of");
    assert_eq!(s.voice_dropped_share, Some(1.0));
    assert!(!s.phase_corrected);
    all_finite(&s);

    // A silent scene with segments, and a scene with no segments.
    let n = secs(3.0);
    let segments = vec![
        Segment { kind: SegmentKind::MusicOnly, start: 0, end: n / 2 },
        Segment { kind: SegmentKind::DoubleTalk, start: n / 2, end: n },
    ];
    let silent = assemble(vec![0.0; n], vec![0.0; n], vec![0.0; n], segments);
    let s = score(&silent, &vec![0.0; n]);
    assert!(s.echo_removed_db.is_none() && s.voice_kept_db.is_none() && s.convergence_s.is_none());
    all_finite(&s);
    all_finite(&score(&silent, &pass[..n]));
    let mut bare = scene.clone();
    bare.segments.clear();
    let s = score(&bare, &pass);
    assert_eq!(s.lag_samples, LAG);
    assert!(s.echo_removed_db.is_none() && s.voice_kept_db.is_none() && s.music_segments.is_empty());

    // Segments that are empty, backwards, too short to analyse or past the end.
    let mut odd = scene.clone();
    odd.segments = vec![
        Segment { kind: SegmentKind::MusicOnly, start: 5000, end: 5000 },
        Segment { kind: SegmentKind::MusicOnly, start: 9000, end: 8000 },
        Segment { kind: SegmentKind::MusicOnly, start: secs(2.0), end: secs(2.0) + 700 },
        Segment { kind: SegmentKind::DoubleTalk, start: secs(8.0), end: secs(8.0) + 300 },
        Segment { kind: SegmentKind::VoiceOnly, start: secs(14.0), end: secs(14.0) + 2000 },
        Segment { kind: SegmentKind::DoubleTalk, start: secs(9.0), end: secs(9.0) + 9000 },
        Segment { kind: SegmentKind::MusicOnly, start: secs(19.9), end: secs(500.0) },
        Segment { kind: SegmentKind::DoubleTalk, start: usize::MAX - 5, end: usize::MAX },
    ];
    all_finite(&score(&odd, &pass));

    // Parts of the scene shorter than the microphone.
    let mut ragged = scene.clone();
    ragged.voice.truncate(secs(9.0));
    ragged.echo.truncate(secs(5.0));
    ragged.noise.clear();
    all_finite(&score(&ragged, &pass));

    // A canceller that blew up.
    let mut broken = pass.clone();
    broken[secs(8.0)] = f32::NAN;
    broken[secs(8.5)] = f32::INFINITY;
    broken[secs(3.0)] = f32::NEG_INFINITY;
    let s = score(scene, &broken);
    assert_eq!(s.bad_samples, 3);
    assert!(s.summary().contains("BROKEN OUTPUT"));
    all_finite(&s);

    // Options at silly values.
    let silly = MeterOptions {
        guard_ms: -5.0,
        known_lag: Some(usize::MAX),
        max_lag_ms: f64::NAN,
        equalise: true,
        window_ms: 0.0,
        settle_within_db: f64::NAN,
        dip_tolerance: f64::NAN,
        drop_db: f64::INFINITY,
        high_band_hz: f64::NAN,
    };
    all_finite(&score_with(scene, &pass, &silly));
    let silly = MeterOptions { known_lag: None, guard_ms: f64::NAN, ..silly };
    all_finite(&score_with(scene, &pass, &silly));
    let silly = MeterOptions { guard_ms: 1e12, max_lag_ms: 1e12, window_ms: 1e12, ..silly };
    all_finite(&score_with(scene, &pass, &silly));
}

#[test]
fn a_minute_is_scored_in_a_couple_of_seconds() {
    // Three copies of the standard scene end to end: 60 s.
    let scene = loud();
    let n = scene.len();
    let mut long = Scene::default();
    for copy in 0..3 {
        long.reference.extend_from_slice(&scene.reference);
        long.mic.extend_from_slice(&scene.mic);
        long.echo.extend_from_slice(&scene.echo);
        long.voice.extend_from_slice(&scene.voice);
        long.noise.extend_from_slice(&scene.noise);
        long.segments.extend(scene.segments.iter().map(|s| Segment {
            kind: s.kind,
            start: s.start + copy * n,
            end: s.end + copy * n,
        }));
    }
    let cleaned = output(&[(&long.voice, 1.0), (&long.echo, 0.1), (&long.noise, 1.0)], LAG);
    let started = std::time::Instant::now();
    let s = score(&long, &cleaned);
    let took = started.elapsed().as_secs_f64();
    println!("60 s scene scored in {took:.2} s\n{s}");
    assert_eq!(s.lag_samples, LAG);
    assert_eq!(s.music_segments.len(), 6);
    close("doubletalk_scored_s", Some(s.doubletalk_scored_s), 3.0 * 5.4, 0.1);
    close("voice_kept_db", s.voice_kept_db, 0.0, 0.05);
    // Generous: the machine is shared. Alone it takes about a second.
    assert!(took < 6.0, "scoring took {took:.2} s");
}

// ------------------------------------------------- the real canceller

/// Runs a scene through the real canceller the way the live engine does,
/// frame by frame. No output cushion here, so the nominal lag is the
/// microphone delay plus the canceller's own 430 samples or so.
fn through_canceller(scene: &Scene, tuning: crate::config::Tuning) -> Vec<f32> {
    use crate::aec::{AecProcessor, FRAME_SIZE};
    let mut aec = AecProcessor::with_tuning(tuning).unwrap();
    let (mut ref_tx, mut ref_rx) = crate::sync::AudioRingBuf::new(FS).split();
    let (mut out_tx, mut out_rx) = crate::sync::AudioRingBuf::new(FS).split();
    let mut cleaned = Vec::with_capacity(scene.len());
    let mut out = vec![0.0f32; FRAME_SIZE];
    let mut sink = vec![0.0f32; 4 * FRAME_SIZE];
    for (i, mic) in scene.mic.chunks_exact(FRAME_SIZE).enumerate() {
        ref_tx.push(&scene.reference[i * 2 * FRAME_SIZE..(i + 1) * 2 * FRAME_SIZE]);
        aec.process(mic, &mut ref_rx, &mut out_tx, &mut out);
        cleaned.extend_from_slice(&out);
        while out_rx.pop(&mut sink) > 0 {}
    }
    cleaned
}

/// Not part of the normal run: the canceller's tuning is installed through
/// one process-wide hook, so this must not run next to other tests that
/// build a canceller. Run it alone:
///   cargo test --locked --lib meter::tests::real_canceller -- --ignored --nocapture
#[test]
#[ignore = "builds the real canceller, whose tuning hook is process-wide; run alone"]
fn real_canceller_output_is_scored_sensibly() {
    use crate::config::{Suppression, Tuning};

    // A voice with nothing to cancel. The real pipeline is not a plain delay
    // (high-pass, low frequencies later than high ones, 0.4 dB of loss), yet
    // the voice must score as untouched.
    let n = secs(12.0);
    let mut voice = voice_like(n, (secs(1.0), n), 22);
    scale_to(&mut voice, (secs(1.0), n), 0.1);
    let segments = vec![Segment { kind: SegmentKind::VoiceOnly, start: secs(1.0), end: n }];
    let mut alone = assemble(vec![0.0; n], voice, white(n, 33, NOISE_RMS), segments);
    alone.reference = vec![0.0; 2 * n];
    let cleaned = through_canceller(&alone, Tuning::default());
    let s = score(&alone, &cleaned);
    println!("real canceller, voice alone\n{s}");
    assert!(s.lag_samples.abs_diff(40 * 48 + 430) <= 20, "lag {}", s.lag_samples);
    at_least("lag_confidence", Some(s.lag_confidence), 0.9);
    assert!(s.phase_corrected);
    close("voice_only_kept_db", s.voice_only_kept_db, -0.4, 0.3);
    at_least("voice_only_sdr_db", s.voice_only_sdr_db, 30.0);
    close("voice_only_dropped_share", s.voice_only_dropped_share, 0.0, 0.005);
    // Without the phase correction the same output reads as damaged.
    let raw = score_with(&alone, &cleaned, &MeterOptions { equalise: false, ..Default::default() });
    println!("the same with the phase correction off\n{raw}");
    at_most("voice_only_sdr_db, correction off", raw.voice_only_sdr_db, s.voice_only_sdr_db.unwrap() - 10.0);
    at_most("voice_only_kept_db, correction off", raw.voice_only_kept_db, s.voice_only_kept_db.unwrap() - 0.2);
    // A lag supplied from the nominal latency alone is good enough.
    let nominal = score_with(&alone, &cleaned, &with_lag(40 * 48 + 430));
    close("voice_only_kept_db, nominal lag", nominal.voice_only_kept_db, s.voice_only_kept_db.unwrap(), 0.05);

    // Music through a half-second room, then a quiet talker over it (10 dB
    // under the music), then the talker alone, then music again.
    let n = secs(40.0);
    let music = [(secs(1.0), secs(19.0)), (secs(27.0), n)];
    let talk = (secs(12.0), secs(19.0));
    let mut rng = Rng::new(11);
    let mut dry = vec![0.0f32; n];
    let pole = (-2.0 * std::f64::consts::PI * 500.0 / FS as f64).exp();
    let mut low = 0.0f64;
    for &(a, b) in &music {
        for d in dry.iter_mut().take(b).skip(a) {
            let w = rng.gauss();
            low = pole * low + (1.0 - pole) * w;
            *d = (4.0 * low + 0.3 * w) as f32;
        }
    }
    scale_to(&mut dry, talk, 0.2);
    let mut room = vec![0.0f32; FS / 2];
    for (i, h) in room.iter_mut().enumerate().skip(480) {
        *h = (0.12 * rng.gauss() * (-6.9 * (i - 480) as f64 / (0.5 * FS as f64)).exp()) as f32;
    }
    room[480] = 1.0;
    let mut echo = dsp::convolve(&dry, &room);
    echo.truncate(n);
    scale_to(&mut echo, talk, ECHO_RMS);
    let mut voice = voice_like(n, (talk.0, secs(27.0)), 22);
    scale_to(&mut voice, talk, ECHO_RMS * dsp::db_to_amp(-10.0));
    let segments = vec![
        seg(SegmentKind::Silence, (0.0, 1.0)),
        seg(SegmentKind::MusicOnly, (1.0, 12.0)),
        seg(SegmentKind::DoubleTalk, (12.0, 19.0)),
        seg(SegmentKind::VoiceOnly, (19.0, 27.0)),
        seg(SegmentKind::MusicOnly, (27.0, 40.0)),
    ];
    let mut scene = assemble(echo, voice, white(n, 33, NOISE_RMS), segments);
    scene.reference = dry.iter().flat_map(|v| [*v, *v]).collect();

    let run = |suppression| {
        let cleaned = through_canceller(&scene, Tuning { suppression, ..Default::default() });
        let s = score(&scene, &cleaned);
        println!("real canceller, suppression {suppression:?}\n{s}");
        all_finite(&s);
        s
    };
    let (off, light, stock) = (run(Suppression::Off), run(Suppression::Light), run(Suppression::Stock));
    // Linear cancelling only: the quiet voice comes through whole.
    close("off: voice_kept_db", off.voice_kept_db, -0.4, 0.5);
    at_most("off: voice_dropped_share", off.voice_dropped_share, 0.05);
    at_least("off: voice_sdr_db", off.voice_sdr_db, 15.0);
    // The stock suppressor removes the music and the quiet talker with it:
    // the failure this meter exists to show.
    at_least("stock: echo_removed_band_db", stock.echo_removed_band_db, off.echo_removed_band_db.unwrap() + 10.0);
    at_most("stock: voice_kept_db", stock.voice_kept_db, -15.0);
    at_least("stock: voice_dropped_share", stock.voice_dropped_share, 0.9);
    // Light sits between the two on every voice figure.
    let between = |name: &str, a: Option<f64>, x: Option<f64>, b: Option<f64>| {
        let (a, x, b) = (a.unwrap(), x.unwrap(), b.unwrap());
        println!("  {name}: stock {a:.2}, light {x:.2}, off {b:.2}");
        assert!(a.min(b) <= x && x <= a.max(b), "{name}: {x} not between {a} and {b}");
    };
    between("voice_kept_db", stock.voice_kept_db, light.voice_kept_db, off.voice_kept_db);
    between("voice_kept_high_db", stock.voice_kept_high_db, light.voice_kept_high_db, off.voice_kept_high_db);
    between("voice_dropped_share", stock.voice_dropped_share, light.voice_dropped_share, off.voice_dropped_share);
    // With nothing to cancel every setting leaves the voice alone.
    for s in [&off, &light, &stock] {
        close("voice_only_kept_db", s.voice_only_kept_db, -0.4, 0.3);
        at_least("voice_only_sdr_db", s.voice_only_sdr_db, 30.0);
    }
    // While the talker speaks the cautious echo figure is in line with what
    // the music-only stretch after the talking shows; the copy-only figure
    // is far above both.
    let after = off.music_segments[1].echo_removed_band_db.unwrap();
    println!(
        "  off: echo removed {:.1} dB during talk (at most {:.1}), {:.1} dB in the music after it",
        off.doubletalk_echo_removed_db.unwrap(),
        off.doubletalk_echo_removed_high_db.unwrap(),
        after
    );
    assert!(off.doubletalk_echo_removed_db.unwrap() <= off.doubletalk_echo_removed_high_db.unwrap());
}
