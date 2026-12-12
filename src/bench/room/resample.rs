// Clock drift: resample a signal by a few parts per million.
//
// The DAC and the microphone are separate USB devices, each with its own
// clock, so the microphone takes slightly more or fewer samples per second
// than the speakers play. The bench imitates that by re-reading the
// microphone-side signals at a slightly different rate.
//
// The interpolation is a 64-tap windowed sinc. Plain linear interpolation
// would add an error of its own (a level loss that grows with frequency and
// moves with the fractional position), and that error would be mistaken
// for an effect of drift on the canceller.

use std::f64::consts::PI;
use std::sync::OnceLock;

/// Taps on each side of the interpolation point.
const HALF_TAPS: usize = 32;
/// Fractional positions the kernel is tabulated at; values between them
/// are interpolated linearly, which at this density costs nothing audible
/// (under -110 dB at 10 kHz).
const PHASES: usize = 512;
/// Kaiser window shape: stop band about 100 dB down.
const KAISER_BETA: f64 = 10.0;

/// Modified Bessel function of the first kind, order zero.
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0f64, 1.0f64, 1.0f64);
    while term > 1e-17 * sum {
        term *= (x / (2.0 * k)).powi(2);
        sum += term;
        k += 1.0;
    }
    sum
}

/// Kernel value at distance `x` samples from the interpolation point.
fn kernel(x: f64) -> f64 {
    let half = HALF_TAPS as f64;
    if x.abs() >= half {
        return 0.0;
    }
    let sinc = if x.abs() < 1e-12 { 1.0 } else { (PI * x).sin() / (PI * x) };
    sinc * bessel_i0(KAISER_BETA * (1.0 - (x / half).powi(2)).sqrt()) / bessel_i0(KAISER_BETA)
}

/// `table[p][j]` is the weight of input sample `n - HALF_TAPS + 1 + j` when
/// interpolating at `n + p / PHASES`.
fn table() -> &'static Vec<[f64; 2 * HALF_TAPS]> {
    static TABLE: OnceLock<Vec<[f64; 2 * HALF_TAPS]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..=PHASES)
            .map(|p| {
                let frac = p as f64 / PHASES as f64;
                let mut row = [0.0f64; 2 * HALF_TAPS];
                for (j, w) in row.iter_mut().enumerate() {
                    *w = kernel(j as f64 - (HALF_TAPS as f64 - 1.0) - frac);
                }
                row
            })
            .collect()
    })
}

/// Number of output samples `resample_ppm` gives for an input length.
pub fn resampled_len(len: usize, ppm: f64) -> usize {
    if ppm == 0.0 { len } else { (len as f64 * (1.0 + ppm * 1e-6)).floor() as usize }
}

/// Where input sample position `pos` lands in the output of `resample_ppm`.
pub fn resampled_position(pos: usize, ppm: f64) -> usize {
    if ppm == 0.0 { pos } else { (pos as f64 * (1.0 + ppm * 1e-6)).round() as usize }
}

/// Re-read `x` with a clock running `ppm` parts per million fast.
///
/// Output sample `k` is the input at position `k / (1 + ppm / 1e6)`. A
/// positive `ppm` is a fast clock: it takes more samples over the same
/// sound, so everything arrives later in sample count (after 30 s at +100
/// ppm, 144 samples later) and the output is longer. Negative is a slow
/// clock. `ppm == 0` returns the input unchanged, bit for bit. Beyond the
/// ends the input counts as silence.
pub fn resample_ppm(x: &[f32], ppm: f64) -> Vec<f32> {
    if ppm == 0.0 {
        return x.to_vec();
    }
    let table = table();
    let step = 1.0 / (1.0 + ppm * 1e-6);
    let n = resampled_len(x.len(), ppm);
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        let pos = k as f64 * step;
        let base = pos.floor();
        let scaled = (pos - base) * PHASES as f64;
        let phase = (scaled.floor() as usize).min(PHASES - 1);
        let blend = scaled - phase as f64;
        let (row_a, row_b) = (&table[phase], &table[phase + 1]);
        let first = base as isize - (HALF_TAPS as isize - 1);
        let mut acc = 0.0f64;
        if first >= 0 && first as usize + 2 * HALF_TAPS <= x.len() {
            let window = &x[first as usize..first as usize + 2 * HALF_TAPS];
            for ((s, a), b) in window.iter().zip(row_a).zip(row_b) {
                acc += *s as f64 * (a + blend * (b - a));
            }
        } else {
            for j in 0..2 * HALF_TAPS {
                let i = first + j as isize;
                if i >= 0 && (i as usize) < x.len() {
                    acc += x[i as usize] as f64 * (row_a[j] + blend * (row_b[j] - row_a[j]));
                }
            }
        }
        out.push(acc as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::SAMPLE_RATE;
    use crate::dsp::{power, power_db};

    const FS: f64 = SAMPLE_RATE as f64;

    #[test]
    fn zero_ppm_is_the_input_bit_for_bit() {
        let x: Vec<f32> = (0..10_000).map(|i| ((i * 7919) % 1013) as f32 / 500.0 - 1.0).collect();
        assert_eq!(resample_ppm(&x, 0.0), x);
        assert_eq!(resampled_len(10_000, 0.0), 10_000);
        assert_eq!(resampled_position(1234, 0.0), 1234);
    }

    #[test]
    fn tones_keep_their_level_and_match_the_exact_answer() {
        // The exact answer for a tone is the same tone evaluated at the
        // re-read positions. Tolerances: level within 0.001 dB, error at
        // least 90 dB below the tone.
        for ppm in [100.0, -100.0, 37.0] {
            for hz in [1000.0, 10_000.0, 19_000.0] {
                let n = SAMPLE_RATE * 2;
                let x: Vec<f32> = (0..n).map(|i| (0.5 * (2.0 * PI * hz * i as f64 / FS).sin()) as f32).collect();
                let y = resample_ppm(&x, ppm);
                assert_eq!(y.len(), resampled_len(n, ppm));
                let step = 1.0 / (1.0 + ppm * 1e-6);
                // Leave out the ends, where the kernel hangs over the edge.
                let (a, b) = (1000, y.len().min(n) - 1000);
                let exact: Vec<f32> = (a..b).map(|k| (0.5 * (2.0 * PI * hz * k as f64 * step / FS).sin()) as f32).collect();
                let error: Vec<f32> = y[a..b].iter().zip(&exact).map(|(p, q)| p - q).collect();
                let level = power_db(power(&y[a..b]) / power(&exact));
                let error_db = power_db(power(&error) / power(&exact));
                println!("{ppm:+.0} ppm, {hz:>5.0} Hz tone: level {level:+.5} dB, error {error_db:.1} dB");
                assert!(level.abs() < 0.001);
                assert!(error_db < -90.0);
            }
        }
    }

    #[test]
    fn linear_interpolation_would_not_pass() {
        // Why the sinc is there: the same 10 kHz tone through a two-point
        // interpolator misses the exact answer by far more.
        let (hz, ppm) = (10_000.0, 100.0);
        let n = SAMPLE_RATE * 2;
        let x: Vec<f32> = (0..n).map(|i| (0.5 * (2.0 * PI * hz * i as f64 / FS).sin()) as f32).collect();
        let step = 1.0 / (1.0 + ppm * 1e-6);
        let mut err = 0.0f64;
        for k in 1000..n - 1000 {
            let pos = k as f64 * step;
            let (i, f) = (pos.floor() as usize, pos - pos.floor());
            let linear = x[i] as f64 * (1.0 - f) + x[i + 1] as f64 * f;
            err += (linear - 0.5 * (2.0 * PI * hz * pos / FS).sin()).powi(2);
        }
        let error_db = power_db(err / (n - 2000) as f64 / 0.125);
        println!("two-point interpolation, 10 kHz at +100 ppm: error {error_db:.1} dB");
        assert!(error_db > -40.0);
    }

    /// Position of a short click in a signal, to a fraction of a sample
    /// (centre of energy around the peak).
    fn click_position(y: &[f32]) -> f64 {
        let peak = (0..y.len()).max_by(|a, b| y[*a].abs().partial_cmp(&y[*b].abs()).unwrap()).unwrap();
        let (mut num, mut den) = (0.0f64, 0.0f64);
        for (i, v) in y.iter().enumerate().skip(peak - 40).take(81) {
            let e = (*v as f64).powi(2);
            num += i as f64 * e;
            den += e;
        }
        num / den
    }

    #[test]
    fn drift_of_100_ppm_moves_30_seconds_by_144_samples() {
        // A smooth click 30 s in: 30 * 48000 * 100e-6 = 144 samples.
        let at = 30 * SAMPLE_RATE;
        let mut x = vec![0.0f32; at + SAMPLE_RATE];
        for i in -20i32..=20 {
            x[(at as i32 + i) as usize] = (-(i as f32 / 6.0).powi(2)).exp();
        }
        let fast = click_position(&resample_ppm(&x, 100.0)) - at as f64;
        let slow = click_position(&resample_ppm(&x, -100.0)) - at as f64;
        println!("click at 30 s: {fast:+.2} samples at +100 ppm, {slow:+.2} samples at -100 ppm");
        assert!((fast - 144.0).abs() < 0.05);
        assert!((slow + 144.0).abs() < 0.05);
        assert_eq!(resampled_position(at, 100.0), at + 144);
        assert_eq!(resampled_position(at, -100.0), at - 144);
        assert_eq!(resampled_len(x.len(), 100.0), x.len() + 148);
        assert_eq!(resampled_len(x.len(), -100.0), x.len() - 149);
    }

    #[test]
    fn resampling_is_linear() {
        // Parts resampled one by one add up to the whole resampled: this
        // is what keeps mic = echo + voice + noise under drift.
        let a: Vec<f32> = (0..20_000).map(|i| ((i * 31) % 97) as f32 / 97.0 - 0.5).collect();
        let b: Vec<f32> = (0..20_000).map(|i| ((i * 17) % 89) as f32 / 89.0 - 0.5).collect();
        let sum: Vec<f32> = a.iter().zip(&b).map(|(p, q)| p + q).collect();
        let (ra, rb, rs) = (resample_ppm(&a, 250.0), resample_ppm(&b, 250.0), resample_ppm(&sum, 250.0));
        let worst = ra.iter().zip(&rb).zip(&rs).map(|((p, q), s)| (p + q - s).abs()).fold(0.0f32, f32::max);
        println!("largest difference between summed parts and resampled sum: {worst:e}");
        assert!(worst < 1e-6);
    }
}
