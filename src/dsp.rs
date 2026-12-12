// Small DSP helpers shared by the bench, the meter and calibrate.
//
// A radix-2 FFT, FFT convolution, and level helpers. Double precision
// throughout: these run offline, so accuracy matters more than speed.

use std::f64::consts::PI;

/// Complex number as (re, im).
pub type Complex = (f64, f64);

/// Smallest power of two that is >= n (and at least 1).
pub fn next_pow2(n: usize) -> usize {
    n.max(1).next_power_of_two()
}

/// In-place FFT. `data.len()` must be a power of two. `inverse` applies the
/// conjugate transform and divides by N, so `fft(fft(x), inverse)` returns x.
pub fn fft(data: &mut [Complex], inverse: bool) {
    let n = data.len();
    assert!(n.is_power_of_two(), "FFT length must be a power of two");
    if n <= 1 {
        return;
    }
    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            data.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2;
    while len <= n {
        let ang = sign * 2.0 * PI / len as f64;
        let (wr, wi) = (ang.cos(), ang.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f64, 0.0f64);
            for k in 0..len / 2 {
                let (ar, ai) = data[start + k];
                let (br, bi) = data[start + k + len / 2];
                let (tr, ti) = (br * cr - bi * ci, br * ci + bi * cr);
                data[start + k] = (ar + tr, ai + ti);
                data[start + k + len / 2] = (ar - tr, ai - ti);
                let next = (cr * wr - ci * wi, cr * wi + ci * wr);
                cr = next.0;
                ci = next.1;
            }
        }
        len <<= 1;
    }
    if inverse {
        let scale = 1.0 / n as f64;
        for v in data.iter_mut() {
            v.0 *= scale;
            v.1 *= scale;
        }
    }
}

/// Forward FFT of a real signal, zero-padded to `n` (a power of two).
pub fn rfft(signal: &[f32], n: usize) -> Vec<Complex> {
    let mut buf: Vec<Complex> = vec![(0.0, 0.0); n];
    for (b, s) in buf.iter_mut().zip(signal) {
        b.0 = *s as f64;
    }
    fft(&mut buf, false);
    buf
}

/// Full convolution of `signal` with `kernel`: the result has
/// `signal.len() + kernel.len() - 1` samples. Uses overlap-add so a long
/// signal and a long impulse response stay fast.
pub fn convolve(signal: &[f32], kernel: &[f32]) -> Vec<f32> {
    if signal.is_empty() || kernel.is_empty() {
        return Vec::new();
    }
    let out_len = signal.len() + kernel.len() - 1;
    let n = next_pow2(2 * kernel.len()).max(1024);
    let hop = n - kernel.len() + 1;
    let kernel_f = rfft(kernel, n);
    let mut out = vec![0.0f64; out_len + n];
    let mut buf: Vec<Complex> = vec![(0.0, 0.0); n];
    for (block_idx, block) in signal.chunks(hop).enumerate() {
        for v in buf.iter_mut() {
            *v = (0.0, 0.0);
        }
        for (b, s) in buf.iter_mut().zip(block) {
            b.0 = *s as f64;
        }
        fft(&mut buf, false);
        for (b, k) in buf.iter_mut().zip(&kernel_f) {
            *b = (b.0 * k.0 - b.1 * k.1, b.0 * k.1 + b.1 * k.0);
        }
        fft(&mut buf, true);
        let start = block_idx * hop;
        for (o, b) in out[start..start + n].iter_mut().zip(&buf) {
            *o += b.0;
        }
    }
    out.truncate(out_len);
    out.into_iter().map(|v| v as f32).collect()
}

/// Mean power (mean of squares). Zero for an empty slice.
pub fn power(x: &[f32]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    x.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / x.len() as f64
}

/// Root mean square level.
pub fn rms(x: &[f32]) -> f64 {
    power(x).sqrt()
}

/// Power ratio in dB, floored at -200 dB so silence never gives infinity.
pub fn power_db(p: f64) -> f64 {
    10.0 * p.max(1e-20).log10()
}

/// Amplitude ratio to dB.
pub fn amp_db(a: f64) -> f64 {
    20.0 * a.abs().max(1e-10).log10()
}

/// dB to amplitude ratio.
pub fn db_to_amp(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_of_a_sine_peaks_at_its_bin() {
        let n = 256;
        let sig: Vec<f32> = (0..n).map(|i| (2.0 * PI * 10.0 * i as f64 / n as f64).sin() as f32).collect();
        let spec = rfft(&sig, n);
        let mag = |k: usize| (spec[k].0.powi(2) + spec[k].1.powi(2)).sqrt();
        assert!((mag(10) - n as f64 / 2.0).abs() < 1e-3);
        assert!(mag(11) < 1e-3 && mag(9) < 1e-3 && mag(0) < 1e-3);
    }

    #[test]
    fn fft_round_trip() {
        let mut data: Vec<Complex> = (0..64).map(|i| ((i as f64 * 0.37).sin(), (i as f64 * 0.11).cos())).collect();
        let orig = data.clone();
        fft(&mut data, false);
        fft(&mut data, true);
        for (a, b) in data.iter().zip(&orig) {
            assert!((a.0 - b.0).abs() < 1e-12 && (a.1 - b.1).abs() < 1e-12);
        }
    }

    #[test]
    fn convolve_matches_direct_form() {
        // Lengths chosen so the signal spans several overlap-add blocks.
        let signal: Vec<f32> = (0..5000).map(|i| ((i * 7919) % 101) as f32 / 50.0 - 1.0).collect();
        let kernel: Vec<f32> = (0..300).map(|i| ((i * 31) % 17) as f32 / 17.0 - 0.5).collect();
        let fast = convolve(&signal, &kernel);
        assert_eq!(fast.len(), signal.len() + kernel.len() - 1);
        for n in [0usize, 1, 299, 300, 2500, 4999, 5000, 5298] {
            let mut direct = 0.0f64;
            for (k, h) in kernel.iter().enumerate() {
                if n >= k && n - k < signal.len() {
                    direct += *h as f64 * signal[n - k] as f64;
                }
            }
            assert!((fast[n] as f64 - direct).abs() < 1e-4, "sample {n}: {} vs {direct}", fast[n]);
        }
    }

    #[test]
    fn convolve_with_a_delayed_impulse_delays() {
        let mut kernel = vec![0.0f32; 10];
        kernel[3] = 0.5;
        let out = convolve(&[1.0, 2.0, 3.0], &kernel);
        assert!((out[3] - 0.5).abs() < 1e-6 && (out[4] - 1.0).abs() < 1e-6 && (out[5] - 1.5).abs() < 1e-6);
        assert!(out[0].abs() < 1e-6);
    }

    #[test]
    fn level_helpers() {
        assert!((rms(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-9);
        assert!((power_db(0.01) + 20.0).abs() < 1e-9);
        assert!((amp_db(0.1) + 20.0).abs() < 1e-9);
        assert!((db_to_amp(-6.0206) - 0.5).abs() < 1e-4);
        assert_eq!(power(&[]), 0.0);
    }
}
