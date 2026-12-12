// Short-time spectra shared by the voice fit and the band-limited echo
// figures.
//
// Everything the meter measures in the frequency domain is measured between
// about 150 Hz and 8 kHz (bins FIRST_BIN and up, N_BANDS bands). Below that
// the pipeline's own high-pass removes sound whatever the canceller does,
// which would flatter the echo figures; above it there is next to no voice.

use crate::bench::SAMPLE_RATE;
use crate::dsp::{self, Complex};

/// Analysis window: 21.3 ms, 46.9 Hz per bin.
pub(super) const FFT_N: usize = 1024;
/// Half-overlapping Hann windows.
pub(super) const HOP: usize = FFT_N / 2;
/// First bin used: 187.5 Hz. With a Hann window it reaches down to about
/// 150 Hz and is 30 dB down at 90 Hz.
pub(super) const FIRST_BIN: usize = 4;
/// Bins per band: 562.5 Hz.
pub(super) const BAND_BINS: usize = 12;
/// Bands used: up to 8.04 kHz.
pub(super) const N_BANDS: usize = 14;

/// Lower edge of a band in Hz (`band == N_BANDS` gives the upper edge of
/// the last one).
pub(super) fn band_edge_hz(band: usize) -> f64 {
    ((FIRST_BIN + band * BAND_BINS) as f64 - 0.5) * SAMPLE_RATE as f64 / FFT_N as f64
}

pub(super) fn hann(n: usize) -> Vec<f64> {
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos()).collect()
}

/// Windowed spectrum of one frame.
pub(super) fn spectrum(x: &[f32], window: &[f64], buf: &mut [Complex]) {
    for ((b, s), w) in buf.iter_mut().zip(x).zip(window) {
        *b = (*s as f64 * w, 0.0);
    }
    dsp::fft(buf, false);
}

/// Windowed spectra of two frames for the price of one FFT: `x` goes in the
/// real part and `y` in the imaginary part. Read the result with `unpack`.
pub(super) fn spectrum_pair(x: &[f32], y: &[f32], window: &[f64], buf: &mut [Complex]) {
    for (((b, s), t), w) in buf.iter_mut().zip(x).zip(y).zip(window) {
        *b = (*s as f64 * w, *t as f64 * w);
    }
    dsp::fft(buf, false);
}

/// Bin `k` (0 < k < N/2) of the two signals packed by `spectrum_pair`.
pub(super) fn unpack(buf: &[Complex], k: usize) -> (Complex, Complex) {
    let (p, q) = (buf[k], buf[buf.len() - k]);
    // X = (Z[k] + conj(Z[N-k])) / 2 ;  Y = (Z[k] - conj(Z[N-k])) / 2j
    (((p.0 + q.0) * 0.5, (p.1 - q.1) * 0.5), ((p.1 + q.1) * 0.5, (q.0 - p.0) * 0.5))
}

/// Energy of one frame inside the analysed band.
pub(super) fn band_energy(spec: &[Complex]) -> f64 {
    spec[FIRST_BIN..FIRST_BIN + N_BANDS * BAND_BINS].iter().map(|v| v.0 * v.0 + v.1 * v.1).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packed_pair_matches_two_separate_spectra() {
        let x: Vec<f32> = (0..FFT_N).map(|i| (i * 37 % 101) as f32 / 50.0 - 1.0).collect();
        let y: Vec<f32> = (0..FFT_N).map(|i| (i * 53 % 89) as f32 / 40.0 - 1.1).collect();
        let w = hann(FFT_N);
        let mut bx = vec![(0.0, 0.0); FFT_N];
        let mut by = vec![(0.0, 0.0); FFT_N];
        let mut bz = vec![(0.0, 0.0); FFT_N];
        spectrum(&x, &w, &mut bx);
        spectrum(&y, &w, &mut by);
        spectrum_pair(&x, &y, &w, &mut bz);
        for k in 1..FFT_N / 2 {
            let (px, py) = unpack(&bz, k);
            assert!((px.0 - bx[k].0).abs() < 1e-9 && (px.1 - bx[k].1).abs() < 1e-9);
            assert!((py.0 - by[k].0).abs() < 1e-9 && (py.1 - by[k].1).abs() < 1e-9);
        }
        assert!((band_edge_hz(0) - 164.06).abs() < 0.01 && (band_edge_hz(N_BANDS) - 8039.06).abs() < 0.01);
    }
}
