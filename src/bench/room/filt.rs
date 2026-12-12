// Small filters and spectrum helpers used by the room model.

use std::f64::consts::PI;

use crate::bench::SAMPLE_RATE;
use crate::dsp::{Complex, fft, next_pow2};

const FS: f64 = SAMPLE_RATE as f64;

/// One second-order filter section (direct form 1).
#[derive(Debug, Clone)]
pub struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    x: [f64; 2],
    y: [f64; 2],
}

impl Biquad {
    fn new(b: [f64; 3], a: [f64; 3]) -> Self {
        Self { b: [b[0] / a[0], b[1] / a[0], b[2] / a[0]], a: [a[1] / a[0], a[2] / a[0]], x: [0.0; 2], y: [0.0; 2] }
    }

    pub fn lowpass(hz: f64, q: f64) -> Self {
        let w = 2.0 * PI * hz / FS;
        let (alpha, c) = (w.sin() / (2.0 * q), w.cos());
        Self::new([(1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0], [1.0 + alpha, -2.0 * c, 1.0 - alpha])
    }

    pub fn highpass(hz: f64, q: f64) -> Self {
        let w = 2.0 * PI * hz / FS;
        let (alpha, c) = (w.sin() / (2.0 * q), w.cos());
        Self::new([(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0], [1.0 + alpha, -2.0 * c, 1.0 - alpha])
    }

    /// Resonator with unity gain at its centre frequency.
    pub fn bandpass(hz: f64, q: f64) -> Self {
        let w = 2.0 * PI * hz / FS;
        let (alpha, c) = (w.sin() / (2.0 * q), w.cos());
        Self::new([alpha, 0.0, -alpha], [1.0 + alpha, -2.0 * c, 1.0 - alpha])
    }

    pub fn step(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1] - self.a[0] * self.y[0] - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

// Q of the two sections of a fourth-order Butterworth filter.
const BUTTER4_Q: [f64; 2] = [0.541_196_100_146_197, 1.306_562_964_876_376_5];

/// Fourth-order Butterworth high-pass, in place. Causal, so nothing it
/// filters can appear earlier than it was.
pub fn highpass4(x: &mut [f64], hz: f64) {
    for q in BUTTER4_Q {
        let mut s = Biquad::highpass(hz, q);
        for v in x.iter_mut() {
            *v = s.step(*v);
        }
    }
}

/// Fourth-order Butterworth low-pass, in place.
pub fn lowpass4(x: &mut [f64], hz: f64) {
    for q in BUTTER4_Q {
        let mut s = Biquad::lowpass(hz, q);
        for v in x.iter_mut() {
            *v = s.step(*v);
        }
    }
}

/// Fourth-order high-pass of an f32 signal: used to take a recording's own
/// rumble out before the scene adds its noise floor.
pub fn highpass(x: &[f32], hz: f64) -> Vec<f32> {
    let mut y: Vec<f64> = x.iter().map(|v| *v as f64).collect();
    highpass4(&mut y, hz);
    y.into_iter().map(|v| v as f32).collect()
}

/// Scale to unit RMS (left alone when silent).
pub fn to_unit_rms(x: &[f64]) -> Vec<f32> {
    let p = x.iter().map(|v| v * v).sum::<f64>() / x.len().max(1) as f64;
    let g = if p > 0.0 { 1.0 / p.sqrt() } else { 1.0 };
    x.iter().map(|v| (v * g) as f32).collect()
}

/// Soft limiter, in place: samples below `knee` pass untouched, larger
/// ones bend over so nothing exceeds `ceiling`.
pub fn soft_limit(x: &mut [f32], knee: f32, ceiling: f32) {
    let room = ceiling - knee;
    for v in x.iter_mut() {
        let a = v.abs();
        if a > knee {
            *v = v.signum() * (knee + room * ((a - knee) / room).tanh());
        }
    }
}

/// Raised-cosine ramp: 0 at `x <= 0`, 1 at `x >= 1`.
pub fn ramp(x: f64) -> f64 {
    if x <= 0.0 {
        0.0
    } else if x >= 1.0 {
        1.0
    } else {
        0.5 - 0.5 * (PI * x).cos()
    }
}

/// Power spectrum of a signal: the average of Hann-windowed blocks of
/// `nfft` samples, half overlapped. Bin `k` is at `k * 48000 / nfft` Hz.
/// Scaled so the sum over all bins equals the signal's mean power.
#[derive(Debug, Clone)]
pub struct Spectrum {
    pub power: Vec<f64>,
    pub bin_hz: f64,
}

impl Spectrum {
    pub fn of(x: &[f32], nfft: usize) -> Self {
        let nfft = next_pow2(nfft);
        let window: Vec<f64> = (0..nfft).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / nfft as f64).cos()).collect();
        let wsum: f64 = window.iter().map(|w| w * w).sum();
        let mut power = vec![0.0f64; nfft / 2 + 1];
        let mut blocks = 0usize;
        let mut buf: Vec<Complex> = vec![(0.0, 0.0); nfft];
        let mut start = 0usize;
        loop {
            for (i, b) in buf.iter_mut().enumerate() {
                *b = (x.get(start + i).copied().unwrap_or(0.0) as f64 * window[i], 0.0);
            }
            fft(&mut buf, false);
            for (k, p) in power.iter_mut().enumerate() {
                let e = buf[k].0 * buf[k].0 + buf[k].1 * buf[k].1;
                // Bins other than 0 and Nyquist stand for both halves.
                *p += if k == 0 || k == nfft / 2 { e } else { 2.0 * e };
            }
            blocks += 1;
            start += nfft / 2;
            if start + nfft > x.len() {
                break;
            }
        }
        let scale = 1.0 / (blocks as f64 * wsum * nfft as f64);
        for p in power.iter_mut() {
            *p *= scale;
        }
        Self { power, bin_hz: FS / nfft as f64 }
    }

    /// Power between two frequencies (sum of the bins in `lo..hi`).
    pub fn band(&self, lo_hz: f64, hi_hz: f64) -> f64 {
        let a = (lo_hz / self.bin_hz).ceil().max(0.0) as usize;
        let b = ((hi_hz / self.bin_hz).ceil() as usize).min(self.power.len());
        if a >= b { 0.0 } else { self.power[a..b].iter().sum() }
    }

    /// All power.
    pub fn total(&self) -> f64 {
        self.power.iter().sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, n: usize) -> Vec<f64> {
        (0..n).map(|i| (2.0 * PI * hz * i as f64 / FS).sin()).collect()
    }

    fn rms64(x: &[f64]) -> f64 {
        (x.iter().map(|v| v * v).sum::<f64>() / x.len() as f64).sqrt()
    }

    #[test]
    fn butterworth_sections_pass_and_stop() {
        // 3 dB down at the corner, 24 dB per octave beyond it.
        for (f, want_db) in [(100.0, -3.01), (50.0, -24.1), (400.0, 0.0)] {
            let mut x = tone(f, 48_000);
            highpass4(&mut x, 100.0);
            let got = 20.0 * (rms64(&x[24_000..]) * 2f64.sqrt()).log10();
            println!("highpass4 100 Hz at {f} Hz: {got:.2} dB");
            assert!((got - want_db).abs() < 0.3);
        }
        for (f, want_db) in [(100.0, -3.01), (200.0, -24.1), (25.0, 0.0)] {
            let mut x = tone(f, 48_000);
            lowpass4(&mut x, 100.0);
            let got = 20.0 * (rms64(&x[24_000..]) * 2f64.sqrt()).log10();
            println!("lowpass4 100 Hz at {f} Hz: {got:.2} dB");
            assert!((got - want_db).abs() < 0.3);
        }
    }

    #[test]
    fn spectrum_sums_to_the_power_and_finds_a_tone() {
        let x: Vec<f32> = tone(1000.0, 96_000).iter().map(|v| 0.5 * *v as f32).collect();
        let s = Spectrum::of(&x, 8192);
        println!("total {:.5}, in 900..1100 Hz {:.5}", s.total(), s.band(900.0, 1100.0));
        assert!((s.total() - 0.125).abs() < 0.002);
        assert!(s.band(900.0, 1100.0) / s.total() > 0.999);
    }

    #[test]
    fn ramp_ends() {
        assert_eq!(ramp(-1.0), 0.0);
        assert_eq!(ramp(2.0), 1.0);
        assert!((ramp(0.5) - 0.5).abs() < 1e-12);
    }
}
