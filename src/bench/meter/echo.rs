// Echo removal while only music plays, and time to converge.
//
// With the talker silent the output should be silence, so plain power is
// the right measure: echo power that went in over total power that came
// out. It is given twice:
//
//   - over everything (the plain figure);
//   - between about 150 Hz and 8 kHz only. The pipeline's own high-pass
//     removes whatever lies below about 90 Hz, echo and rumble alike, with
//     any settings, so the plain figure flatters the canceller in a room
//     whose echo is strong down there. The band figure does not, and it is
//     the one convergence is timed on.
//
// The noise floor comes out too, so a figure cannot exceed the
// echo-to-noise ratio of the same stretch (for the plain figure: unless the
// high-pass removed the noise). That bound is reported next to each.

use super::stft::{self, FFT_N, HOP};
use super::{MeterOptions, MusicSegmentScore, ratio_db};
use crate::bench::{SAMPLE_RATE, Scene, SegmentKind};

/// Running sum: `sums[i]` covers items `0..i`.
fn running(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut sums = vec![0.0];
    let mut acc = 0.0f64;
    for v in values {
        acc += v;
        sums.push(acc);
    }
    sums
}

fn span(sums: &[f64], a: usize, b: usize) -> f64 {
    if b <= a { 0.0 } else { (sums[b] - sums[a]).max(0.0) }
}

fn squares(x: &[f32], a: usize, b: usize) -> f64 {
    let (a, b) = (a.min(x.len()), b.min(x.len()));
    x[a..b.max(a)].iter().map(|v| (*v as f64) * (*v as f64)).sum()
}

/// Echo, output and noise energy of a stretch.
#[derive(Default, Clone, Copy)]
struct Energies {
    echo: f64,
    clean: f64,
    noise: f64,
}

impl Energies {
    fn add(&mut self, other: Energies) {
        self.echo += other.echo;
        self.clean += other.clean;
        self.noise += other.noise;
    }
}

pub(super) struct MusicFigures {
    pub echo_removed_db: Option<f64>,
    pub echo_to_noise_db: Option<f64>,
    pub echo_removed_band_db: Option<f64>,
    pub echo_to_noise_band_db: Option<f64>,
    pub convergence_s: Option<f64>,
    pub segments: Vec<MusicSegmentScore>,
    pub scored_s: f64,
}

/// `cleaned` is already aligned: `cleaned[t]` belongs to `scene.mic[t]`.
pub(super) fn score_music(scene: &Scene, cleaned: &[f32], opts: &MeterOptions) -> MusicFigures {
    let n = cleaned.len().min(scene.mic.len());
    let fs = SAMPLE_RATE as f64;
    let mut out = MusicFigures {
        echo_removed_db: None,
        echo_to_noise_db: None,
        echo_removed_band_db: None,
        echo_to_noise_band_db: None,
        convergence_s: None,
        segments: Vec::new(),
        scored_s: 0.0,
    };
    let window = stft::hann(FFT_N);
    let mut pair = vec![(0.0, 0.0); FFT_N];
    let mut single = vec![(0.0, 0.0); FFT_N];
    let silence = vec![0.0f32; FFT_N];

    // Pooled over the settled parts of every music-only segment.
    let (mut plain, mut band) = (Energies::default(), Energies::default());
    let mut first = true;
    for seg in scene.segments_of(SegmentKind::MusicOnly) {
        let (s, e) = (seg.start.min(n), seg.end.min(n));
        if e <= s {
            continue;
        }
        let guard = opts.guard_samples(e - s);
        let (a, b) = (s + guard, e - guard);
        // The canceller is still learning at the start of a segment, so the
        // settled figures use the second half only.
        let mid = a + (b - a) / 2;
        let settled = Energies {
            echo: squares(&scene.echo, mid, b),
            clean: squares(cleaned, mid, b),
            noise: squares(&scene.noise, mid, b),
        };

        let mut seg_score = MusicSegmentScore {
            start_s: seg.start.min(scene.mic.len()) as f64 / fs,
            end_s: seg.end.min(scene.mic.len()) as f64 / fs,
            ..Default::default()
        };
        if settled.echo > 0.0 {
            seg_score.echo_removed_db = ratio_db(settled.echo, settled.clean);
            seg_score.echo_to_noise_db = ratio_db(settled.echo, settled.noise);
            plain.add(settled);
            out.scored_s += (b - mid) as f64 / fs;
        }

        // Band energies frame by frame, from the true start of the segment
        // (convergence starts there) to the tail guard.
        if b >= s + FFT_N {
            let frames = (b - s - FFT_N) / HOP + 1;
            let (mut fe, mut fc, mut fnz) = (Vec::new(), Vec::new(), Vec::new());
            for m in 0..frames {
                let p = s + m * HOP;
                // A part shorter than the microphone counts as silent there.
                let echo = scene.echo.get(p..p + FFT_N).unwrap_or(&silence);
                let noise = scene.noise.get(p..p + FFT_N).unwrap_or(&silence);
                stft::spectrum_pair(echo, noise, &window, &mut pair);
                stft::spectrum(&cleaned[p..p + FFT_N], &window, &mut single);
                let (mut e_sum, mut n_sum) = (0.0, 0.0);
                for k in stft::FIRST_BIN..stft::FIRST_BIN + stft::N_BANDS * stft::BAND_BINS {
                    let (x, y) = stft::unpack(&pair, k);
                    e_sum += x.0 * x.0 + x.1 * x.1;
                    n_sum += y.0 * y.0 + y.1 * y.1;
                }
                fe.push(e_sum);
                fnz.push(n_sum);
                fc.push(stft::band_energy(&single));
            }
            let (fe, fc, fnz) = (running(fe.into_iter()), running(fc.into_iter()), running(fnz.into_iter()));
            let energies = |m0: usize, m1: usize| Energies {
                echo: span(&fe, m0, m1),
                clean: span(&fc, m0, m1),
                noise: span(&fnz, m0, m1),
            };
            // Frames that start inside the guarded part, and their second half.
            let m_a = guard.div_ceil(HOP).min(frames);
            let m_mid = m_a + (frames - m_a) / 2;
            let settled = energies(m_mid, frames);
            if settled.echo > 0.0 {
                let whole = energies(m_a, frames);
                seg_score.echo_removed_band_db = ratio_db(settled.echo, settled.clean);
                seg_score.echo_to_noise_band_db = ratio_db(settled.echo, settled.noise);
                seg_score.echo_removed_band_whole_db = ratio_db(whole.echo, whole.clean);
                seg_score.convergence_s = convergence(&energies, frames, settled, opts);
                band.add(settled);
            }
        }
        if first {
            out.convergence_s = seg_score.convergence_s;
            first = false;
        }
        out.segments.push(seg_score);
    }
    if plain.echo > 0.0 {
        out.echo_removed_db = ratio_db(plain.echo, plain.clean);
        out.echo_to_noise_db = ratio_db(plain.echo, plain.noise);
    }
    if band.echo > 0.0 {
        out.echo_removed_band_db = ratio_db(band.echo, band.clean);
        out.echo_to_noise_band_db = ratio_db(band.echo, band.noise);
    }
    out
}

/// Time from the start of a segment until the short-time echo removal (in
/// the band) comes within `settle_within_db` of the settled figure and stays
/// there. `energies(m0, m1)` gives the energies of frames `m0..m1`.
///
/// A window counts as settled when its removal is no more than that many dB
/// short of the settled figure, or of the window's own echo-to-noise ratio
/// when that is lower (a quiet passage cannot be removed below the noise).
/// Windows with almost no echo in them say nothing and are skipped.
///
/// Real convergence is slow and not steady: it can relapse, and settled
/// music still has moments that come out worse. So "stays there" allows
/// `dip_tolerance` of the later windows to fall out again; the answer is the
/// earliest settled window for which that holds.
fn convergence(
    energies: &impl Fn(usize, usize) -> Energies,
    frames: usize,
    settled: Energies,
    opts: &MeterOptions,
) -> Option<f64> {
    let fs = SAMPLE_RATE as f64;
    let window_ms = if opts.window_ms.is_finite() { opts.window_ms.clamp(1.0, 60_000.0) } else { 400.0 };
    let window = ((window_ms / 1000.0 * fs / HOP as f64).round() as usize).max(2);
    let step = (window / 8).max(1);
    if frames < 2 * window {
        return None;
    }
    let within = if opts.settle_within_db.is_finite() { opts.settle_within_db.abs() } else { 3.0 };
    let slack = 10f64.powf(-within / 10.0);
    let count = (frames - window) / step + 1;

    // Some(true) settled, Some(false) not, None nothing to measure.
    let verdicts: Vec<Option<bool>> = (0..count)
        .map(|k| {
            let w = energies(k * step, k * step + window);
            if w.echo <= 0.0 || w.echo < 2.0 * w.noise {
                return None;
            }
            // echo/clean against min(settled figure, echo/noise) * slack,
            // written without dividing by anything that may be zero.
            let meets_settled = w.echo * settled.clean >= slack * settled.echo * w.clean;
            let meets_bound = w.noise >= slack * w.clean;
            Some(meets_settled || meets_bound)
        })
        .collect();

    let tolerance = if opts.dip_tolerance.is_finite() { opts.dip_tolerance.clamp(0.0, 1.0) } else { 0.0 };
    let (mut measured, mut failed) = (0usize, 0usize);
    let mut found = None;
    for k in (0..count).rev() {
        if let Some(ok) = verdicts[k] {
            measured += 1;
            if !ok {
                failed += 1;
            }
            if ok && failed as f64 <= tolerance * measured as f64 {
                found = Some(k);
            }
        }
    }
    // A short-time figure belongs to the middle of its window.
    let window_samples = (window - 1) * HOP + FFT_N;
    found.map(|k| (k * step * HOP + window_samples / 2) as f64 / fs)
}
