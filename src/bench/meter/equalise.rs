// Undoes the pipeline's own fixed phase response before the voice is scored.
//
// The pipeline is not a plain delay. Its filter bank and its high-pass delay
// low frequencies more than high ones (by a hundred samples and more below
// 300 Hz). One lag for the whole signal therefore leaves the low end of the
// voice out of step with the Scene, and a fit over short windows would
// report that as lost voice.
//
// The fix: measure the phase of the path from the voice to the output,
// frequency by frequency, over all the talking in the scene, and turn the
// output back by that phase. Only the phase is touched. What the canceller
// does to levels, steadily or from moment to moment, is left in the signal
// for the meter to find. A lag that is a little off (some hundred samples)
// is put right on the way, since a delay is just a phase that grows with
// frequency.

use super::ANALYSIS_BAND_HZ;
use super::stft::{hann, unpack};
use crate::bench::{SAMPLE_RATE, Scene, SegmentKind};
use crate::dsp::{self, Complex};

/// Length of the correcting filter: 85 ms, 11.7 Hz per bin.
const EQ_N: usize = 4096;
/// Blocks the phase is measured on: short ones normally, long ones when the
/// voice is buried. Neither length is good at everything:
///   - a voice that is being gated changes level inside a long block, which
///     smears it across the block's fine bins in a way that looks like
///     signal, not like noise; short blocks mostly see it either on or off;
///   - sound that the pipeline delays by 150 samples more than the lag sits
///     a little off in its block, and that misfit acts as noise. Against a
///     short block it is only 16 dB down, so music still in the output can
///     drown a quiet voice; against a long block it is 28 dB down.
const SHORT_BLOCK: usize = EQ_N;
const LONG_BLOCK: usize = 4 * EQ_N;
/// Long blocks are used when, over the talk, the voice that went in is this
/// far below what came out (10 dB): the output is then mostly music.
const BURIED: f64 = 0.1;
/// Blocks measured at most.
const MAX_BLOCKS: usize = 200;
/// Talk needed, in seconds (counting a block for what it tells). A phase
/// read from less is worse than none.
const MIN_TALK_S: f64 = 1.0;
/// Neighbouring filter bins averaged on each side: about 35 Hz at the
/// bottom, where the pipeline's phase bends quickly, growing to 190 Hz
/// higher up, where it is straight.
const SMOOTH_MIN: usize = 3;
const SMOOTH_MAX: usize = 16;
/// A bin's phase is used when it is good to this many radians (one standard
/// deviation); the rest are filled in from their neighbours.
const PHASE_TOLERANCE: f64 = 0.15;
/// With less than this share of the voice (inside the analysed band) in
/// bins whose phase could be measured, no correction is made at all.
const MIN_MEASURED_SHARE: f64 = 0.5;

fn at(x: &[f32], i: usize) -> f32 {
    x.get(i).copied().unwrap_or(0.0)
}

fn unit(z: Complex) -> Option<Complex> {
    let m = (z.0 * z.0 + z.1 * z.1).sqrt();
    (m > 0.0 && m.is_finite()).then(|| (z.0 / m, z.1 / m))
}

/// e^(j * 2 pi * k * delay / EQ_N)
fn turn(k: usize, delay: f64) -> Complex {
    let ang = 2.0 * std::f64::consts::PI * k as f64 * delay / EQ_N as f64;
    (ang.cos(), ang.sin())
}

fn mul(x: Complex, y: Complex) -> Complex {
    (x.0 * y.0 - x.1 * y.1, x.0 * y.1 + x.1 * y.0)
}

/// What one block length says about one bin of the filter.
#[derive(Clone, Copy)]
struct Reading {
    /// Unit phasor of the path from voice to output.
    phase: Complex,
    /// Its expected error in radians.
    error: f64,
    /// Voice energy in the bin (arbitrary units).
    voice: f64,
}

/// Measure the phase of the path from voice to output with blocks of
/// `block` samples. One reading per filter bin 1..EQ_N/2, or `None` when
/// there is too little talk.
fn measure(scene: &Scene, aligned: &[f32], n: usize, block: usize) -> Option<Vec<Option<Reading>>> {
    let half = EQ_N / 2;
    let fine = block / EQ_N;
    let fine_half = block / 2;

    // Half-overlapping blocks over every stretch with the talker in it.
    let mut starts = Vec::new();
    for seg in &scene.segments {
        if !matches!(seg.kind, SegmentKind::DoubleTalk | SegmentKind::VoiceOnly) {
            continue;
        }
        let (s, e) = (seg.start.min(n), seg.end.min(n));
        let mut p = s;
        while p + block <= e {
            starts.push(p);
            p += block / 2;
        }
    }
    if starts.is_empty() {
        return None;
    }
    let step = starts.len().div_ceil(MAX_BLOCKS);
    let starts: Vec<usize> = starts.into_iter().step_by(step).collect();

    // Long-term spectra of voice, echo and output, bin by bin. A block
    // counts for more the more of its output is voice: voice alone tells the
    // phase far better than voice under loud music.
    let window = hann(block);
    let mut pair = vec![(0.0, 0.0); block];
    let mut y = vec![(0.0, 0.0); block];
    let mut svy: Vec<Complex> = vec![(0.0, 0.0); fine_half + 1];
    let mut sve: Vec<Complex> = vec![(0.0, 0.0); fine_half + 1];
    let mut sey: Vec<Complex> = vec![(0.0, 0.0); fine_half + 1];
    let mut svv = vec![0.0f64; fine_half + 1];
    let mut see = vec![0.0f64; fine_half + 1];
    let mut syy = vec![0.0f64; fine_half + 1];
    let (mut weights, mut weights_squared) = (0.0f64, 0.0f64);
    for &p in &starts {
        let (mut ev, mut ey) = (0.0f64, 0.0f64);
        for i in 0..block {
            pair[i] = (at(&scene.voice, p + i) as f64 * window[i], at(&scene.echo, p + i) as f64 * window[i]);
            y[i] = (aligned[p + i] as f64 * window[i], 0.0);
            ev += pair[i].0 * pair[i].0;
            ey += y[i].0 * y[i].0;
        }
        if ev <= 0.0 || ey <= 0.0 {
            continue;
        }
        let w = (ev / ey).min(4.0);
        weights += w;
        weights_squared += w * w;
        dsp::fft(&mut pair, false);
        dsp::fft(&mut y, false);
        for k in 1..fine_half {
            let (v, e) = unpack(&pair, k);
            let c = y[k];
            svy[k] = (svy[k].0 + w * (v.0 * c.0 + v.1 * c.1), svy[k].1 + w * (v.0 * c.1 - v.1 * c.0));
            sve[k] = (sve[k].0 + w * (v.0 * e.0 + v.1 * e.1), sve[k].1 + w * (v.0 * e.1 - v.1 * e.0));
            sey[k] = (sey[k].0 + w * (e.0 * c.0 + e.1 * c.1), sey[k].1 + w * (e.0 * c.1 - e.1 * c.0));
            svv[k] += w * (v.0 * v.0 + v.1 * v.1);
            see[k] += w * (e.0 * e.0 + e.1 * e.1);
            syy[k] += w * (c.0 * c.0 + c.1 * c.1);
        }
    }
    if weights <= 0.0 {
        return None;
    }
    // Number of equally weighted blocks that would tell as much.
    let blocks = weights * weights / weights_squared;
    if blocks * (block / 2) as f64 / (SAMPLE_RATE as f64) < MIN_TALK_S {
        return None;
    }

    // The path from voice to output with the echo accounted for: the output
    // is fitted as (gain * voice + gain * echo) in every bin, both gains at
    // once, so music that is still in the output does not blur the voice's
    // phase. What is kept per bin is the cross-spectrum between the output
    // and the part of the voice that is unlike the echo, and the two powers
    // that go with it.
    let mut sxy: Vec<Complex> = vec![(0.0, 0.0); fine_half + 1];
    let mut sxx = vec![0.0f64; fine_half + 1];
    for k in 1..fine_half {
        if see[k] > 1e-12 * (svv[k] + syy[k]) {
            let through_echo = mul(sve[k], sey[k]);
            sxy[k] = (svy[k].0 - through_echo.0 / see[k], svy[k].1 - through_echo.1 / see[k]);
            sxx[k] = (svv[k] - (sve[k].0 * sve[k].0 + sve[k].1 * sve[k].1) / see[k]).max(0.0);
            syy[k] = (syy[k] - (sey[k].0 * sey[k].0 + sey[k].1 * sey[k].1) / see[k]).max(0.0);
        } else {
            sxy[k] = svy[k];
            sxx[k] = svv[k];
        }
    }

    // Phase at each bin of the filter, steadied by the measurement bins
    // around it. The phase can turn quickly from bin to bin (that is what a
    // delay is), so the neighbours are first turned by the local phase step,
    // itself read from the pairs of adjacent bins; averaging them as they
    // are would pull the result towards whichever neighbour is strongest.
    let mut readings: Vec<Option<Reading>> = vec![None; half + 1];
    for (k, slot) in readings.iter_mut().enumerate().take(half).skip(1) {
        let centre = k * fine;
        let reach = (k / 16).clamp(SMOOTH_MIN, SMOOTH_MAX) * fine;
        let (lo, hi) = (centre.saturating_sub(reach).max(1), (centre + reach).min(fine_half - 1));
        let mut step = (0.0, 0.0);
        for j in lo..hi {
            let (a, b) = (sxy[j], sxy[j + 1]);
            step = (step.0 + b.0 * a.0 + b.1 * a.1, step.1 + b.1 * a.0 - b.0 * a.1);
        }
        let per_bin = if step == (0.0, 0.0) { 0.0 } else { step.1.atan2(step.0) };
        let (mut cross, mut px, mut py) = ((0.0, 0.0), 0.0, 0.0);
        for j in lo..=hi {
            let ang = -per_bin * (j as f64 - centre as f64);
            let turned = mul(sxy[j], (ang.cos(), ang.sin()));
            cross = (cross.0 + turned.0, cross.1 + turned.1);
            px += sxx[j];
            py += syy[j];
        }
        let (v_lo, v_hi) = ((centre - fine / 2).max(1), (centre + fine.div_ceil(2)).min(fine_half));
        let voice = svv[v_lo..v_hi].iter().sum::<f64>();
        let Some(phase) = unit(cross).filter(|_| px > 0.0 && py > 0.0) else {
            *slot = Some(Reading { phase: (1.0, 0.0), error: f64::INFINITY, voice });
            continue;
        };
        // Phase error (standard deviation) of an average over this many
        // independent values at this coherence. Windowing and overlap tie
        // neighbouring values together: about one in three is independent.
        let coherence = ((cross.0 * cross.0 + cross.1 * cross.1) / (px * py)).min(1.0);
        let independent = blocks * (hi - lo + 1) as f64 / 3.0;
        let error = ((1.0 - coherence) / (2.0 * coherence * independent).max(1e-300)).sqrt();
        *slot = Some(Reading { phase, error, voice });
    }
    Some(readings)
}

/// The output with the pipeline's phase response removed, or `None` when
/// there is too little talk to measure it from, or the voice in the output
/// is too faint (the caller then uses the output as it is). `aligned[t]`
/// must already belong to `scene.mic[t]`.
pub(super) fn equalise(scene: &Scene, aligned: &[f32]) -> Option<Vec<f32>> {
    let n = aligned.len().min(scene.mic.len());
    let half = EQ_N / 2;
    let hz = SAMPLE_RATE as f64 / EQ_N as f64;

    // How deep the voice is buried in the output decides the block length.
    let (mut voice_in, mut all_out) = (0.0f64, 0.0f64);
    for seg in &scene.segments {
        if matches!(seg.kind, SegmentKind::DoubleTalk | SegmentKind::VoiceOnly) {
            for i in seg.start.min(n)..seg.end.min(n) {
                voice_in += (at(&scene.voice, i) as f64).powi(2);
                all_out += (aligned[i] as f64).powi(2);
            }
        }
    }
    if voice_in <= 0.0 || all_out <= 0.0 {
        return None;
    }
    let block = if voice_in < BURIED * all_out { LONG_BLOCK } else { SHORT_BLOCK };
    let readings = measure(scene, aligned, n, block)?;

    // A bin's phase is used when it is sure enough.
    let mut phase: Vec<Option<Complex>> = vec![None; half + 1];
    let (mut voice_total, mut voice_measured) = (0.0f64, 0.0f64);
    for (k, slot) in phase.iter_mut().enumerate().take(half).skip(1) {
        let Some(reading) = readings[k] else { continue };
        let in_band = (ANALYSIS_BAND_HZ.0..ANALYSIS_BAND_HZ.1).contains(&(k as f64 * hz));
        if in_band {
            voice_total += reading.voice;
        }
        if reading.error <= PHASE_TOLERANCE {
            *slot = Some(reading.phase);
            if in_band {
                voice_measured += reading.voice;
            }
        }
    }
    if voice_measured <= 0.0 || voice_measured < MIN_MEASURED_SHARE * voice_total {
        return None;
    }
    let known: Vec<usize> = (1..half).filter(|&k| phase[k].is_some()).collect();
    if known.is_empty() {
        return None;
    }

    // Whatever plain delay the lag search left over, from the phase step
    // between neighbouring bins where the pipeline's delay is flat.
    let mut step_sum = (0.0, 0.0);
    for pair in known.windows(2) {
        let (k0, k1) = (pair[0], pair[1]);
        if k1 == k0 + 1 && k0 as f64 * hz >= 500.0 && (k1 as f64) * hz <= 6000.0 {
            let (a, b) = (phase[k0].unwrap(), phase[k1].unwrap());
            // b * conj(a)
            step_sum = (step_sum.0 + b.0 * a.0 + b.1 * a.1, step_sum.1 + b.1 * a.0 - b.0 * a.1);
        }
    }
    let delay = -step_sum.1.atan2(step_sum.0) * EQ_N as f64 / (2.0 * std::f64::consts::PI);
    let delay = if delay.is_finite() { delay } else { 0.0 };

    // With that delay taken out the phase changes slowly, so bins that could
    // not be measured are filled in from their measured neighbours.
    let flat: Vec<Option<Complex>> = (0..=half).map(|k| phase[k].map(|u| mul(u, turn(k, delay)))).collect();
    let mut filled: Vec<Complex> = vec![(1.0, 0.0); half + 1];
    let (first, last) = (known[0], known[known.len() - 1]);
    let mut next = 0usize;
    for (k, slot) in filled.iter_mut().enumerate() {
        *slot = if k <= first {
            flat[first].unwrap()
        } else if k >= last {
            flat[last].unwrap()
        } else {
            while known[next + 1] < k {
                next += 1;
            }
            let (k0, k1) = (known[next], known[next + 1]);
            if k == k1 {
                flat[k1].unwrap()
            } else {
                let w = (k - k0) as f64 / (k1 - k0) as f64;
                let (a, b) = (flat[k0].unwrap(), flat[k1].unwrap());
                unit((a.0 * (1.0 - w) + b.0 * w, a.1 * (1.0 - w) + b.1 * w)).unwrap_or(a)
            }
        };
    }

    // The correcting filter: unit gain, opposite phase.
    let mut spec: Vec<Complex> = vec![(0.0, 0.0); EQ_N];
    for k in 1..half {
        let u = mul(filled[k], turn(k, -delay));
        spec[k] = (u.0, -u.1);
        spec[EQ_N - k] = u;
    }
    spec[0] = (1.0, 0.0);
    spec[half] = (if filled[half].0 < 0.0 { -1.0 } else { 1.0 }, 0.0);
    dsp::fft(&mut spec, true);
    // Its response sits around time zero; shift it to the middle so it can
    // be applied as an ordinary filter, then drop the shift again.
    let kernel: Vec<f32> = (0..EQ_N).map(|i| spec[(i + half) % EQ_N].0 as f32).collect();
    let out = dsp::convolve(&aligned[..n], &kernel);
    Some(out[half..half + n].to_vec())
}
