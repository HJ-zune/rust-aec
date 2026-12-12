// Finds how far the cleaned output lags behind the microphone.
//
// The pipeline delays its output (microphone delay line, output cushion,
// the canceller's own latency). The meter has to undo that before it
// compares anything.
//
// Method: cross-correlate the cleaned output against two targets and keep
// the one that matches better.
//   - the near end (voice + noise): what a working canceller lets through.
//     It still matches when the echo is almost gone.
//   - the microphone itself: what a canceller that does little lets through.
// The stretches with the most talking are used, because that is where the
// output has the most in common with something known.
//
// Only 500 Hz to 6 kHz takes part. The pipeline delays lower frequencies
// longer (its high-pass and filter bank), which would smear the peak and
// can even flip its sign; in that band the delay is flat. For the same
// reason the peak is taken from the envelope of the correlation, not from
// its raw value.

use crate::bench::{SAMPLE_RATE, Scene};
use crate::dsp::{self, Complex};

/// Samples of target per correlation block (0.68 s).
const BLOCK: usize = 1 << 15;
/// Blocks correlated at most. More would only cost time.
const MAX_BLOCKS: usize = 16;
/// Band that takes part, in Hz.
const BAND_HZ: (f64, f64) = (500.0, 6000.0);

/// Result of the lag search.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LagEstimate {
    /// `cleaned[t + samples]` lines up with `mic[t]`.
    pub samples: usize,
    /// Correlation coefficient at that lag, 0 to 1, between 500 Hz and
    /// 6 kHz: how much of the compared output is a copy of the target.
    /// Above about 0.3 the lag is safe; well below, it may be a guess.
    pub confidence: f64,
}

fn at(x: &[f32], i: usize) -> f32 {
    x.get(i).copied().unwrap_or(0.0)
}

fn energy(x: &[f32]) -> f64 {
    x.iter().map(|v| (*v as f64) * (*v as f64)).sum()
}

/// Bins of an FFT of `n` points that lie inside the band.
fn band_bins(n: usize) -> std::ops::Range<usize> {
    let bin = |hz: f64| (hz * n as f64 / SAMPLE_RATE as f64).round() as usize;
    bin(BAND_HZ.0).max(1)..bin(BAND_HZ.1).min(n / 2)
}

fn band_energy(spec: &[Complex]) -> f64 {
    spec[band_bins(spec.len())].iter().map(|v| v.0 * v.0 + v.1 * v.1).sum()
}

/// Search lags `0..=max_lag` samples. Returns lag 0 with confidence 0 when
/// there is nothing to correlate (empty input, silent output).
pub fn find_lag(scene: &Scene, cleaned: &[f32], max_lag: usize) -> LagEstimate {
    let nothing = LagEstimate { samples: 0, confidence: 0.0 };
    let n = scene.mic.len().min(cleaned.len());
    if n < 2 {
        return nothing;
    }
    let max_lag = max_lag.min(n - 1);
    // Zero-padding the target block to fft_n leaves room for every lag up
    // to fft_n - BLOCK without wrap-around.
    let fft_n = dsp::next_pow2(BLOCK + max_lag);
    let band = band_bins(fft_n);

    let near: Vec<f32> = (0..n).map(|i| at(&scene.voice, i) + at(&scene.noise, i)).collect();
    let mic = &scene.mic[..n];

    // Where to look. For the near end: the blocks with the most voice. For
    // the microphone: the blocks where the most came out, which is where
    // the canceller had done the least (the start of the music, say).
    let starts: Vec<usize> = (0..n).step_by(BLOCK).collect();
    let loudest = |x: &[f32], reach: usize| -> Vec<usize> {
        let mut ranked: Vec<(f64, usize)> =
            starts.iter().map(|&p| (energy(&x[p.min(x.len())..(p + reach).min(x.len())]), p)).collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        ranked.truncate(MAX_BLOCKS);
        ranked.into_iter().filter(|(e, _)| *e > 0.0).map(|(_, p)| p).collect()
    };
    let mut near_blocks = loudest(&scene.voice, BLOCK);
    if near_blocks.is_empty() {
        near_blocks = loudest(&near, BLOCK);
    }
    let mic_blocks = loudest(cleaned, fft_n);

    let mut best = nothing;
    for (target, blocks) in [(&near[..], &near_blocks), (mic, &mic_blocks)] {
        // Cross-spectrum summed over the blocks, positive frequencies inside
        // the band only, so the inverse FFT gives the correlation together
        // with its envelope.
        let mut acc: Vec<Complex> = vec![(0.0, 0.0); fft_n];
        let mut e_target = 0.0f64;
        for &p in blocks {
            let x = dsp::rfft(&target[p..(p + BLOCK).min(n)], fft_n);
            let y = dsp::rfft(&cleaned[p..(p + fft_n).min(cleaned.len())], fft_n);
            for k in band.clone() {
                // conj(x) * y
                acc[k].0 += x[k].0 * y[k].0 + x[k].1 * y[k].1;
                acc[k].1 += x[k].0 * y[k].1 - x[k].1 * y[k].0;
            }
            e_target += band_energy(&x);
        }
        if e_target <= 0.0 {
            continue;
        }
        dsp::fft(&mut acc, true);
        let (mut lag, mut peak) = (0usize, 0.0f64);
        for (d, v) in acc.iter().enumerate().take(max_lag + 1) {
            let m = v.0 * v.0 + v.1 * v.1;
            if m > peak {
                peak = m;
                lag = d;
            }
        }
        // Energy of the output under the same blocks, shifted by the lag.
        let e_out: f64 = blocks
            .iter()
            .map(|&p| {
                let (a, b) = ((p + lag).min(cleaned.len()), (p + BLOCK + lag).min(n + lag).min(cleaned.len()));
                // A shorter FFT is enough here; scale to the long one's units.
                band_energy(&dsp::rfft(&cleaned[a..b.max(a)], BLOCK)) * (fft_n / BLOCK) as f64
            })
            .sum();
        if e_out <= 0.0 {
            continue;
        }
        // The inverse FFT divided by fft_n; the energies above did not.
        let rho = (peak.sqrt() * fft_n as f64 / (e_target * e_out).sqrt()).min(1.0);
        if rho.is_finite() && rho > best.confidence {
            best = LagEstimate { samples: lag, confidence: rho };
        }
    }
    best
}
