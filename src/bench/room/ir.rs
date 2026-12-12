// Room impulse responses: the pair that takes the two speakers to the
// microphone, and the analysis that reads the room's facts back out of any
// impulse response (also used by calibrate).

use crate::bench::SAMPLE_RATE;
use crate::dsp::{Complex, convolve, fft, next_pow2, power_db};

use super::filt::ramp;
use super::music::pink_power_at;

const FS: f64 = SAMPLE_RATE as f64;

/// Pink noise played at some level from the left speaker reads this much
/// lower at the microphone. Measured on the owner's setup (-12 dBFS RMS at
/// the speaker, about -31 dBFS RMS at the microphone); every room the bench
/// uses is scaled to it, because the canceller has absolute level thresholds.
pub const LEFT_PINK_GAIN_DB: f64 = -19.0;

/// Part of an impulse response counted as "the direct sound and what leads
/// up to it" when measuring from the direct sound: 2 ms.
pub const PRE_SAMPLES: usize = 96;

/// The echo paths of one room: an impulse response per speaker.
///
/// Both responses share one time axis (sample 0 is the same instant for
/// both) and one scale, so the level difference and the arrival-time
/// difference between the speakers are part of the room. Gains are
/// absolute: full scale at a speaker, convolved with its response, is what
/// the microphone records.
#[derive(Debug, Clone, PartialEq)]
pub struct RoomIr {
    /// Left speaker to microphone.
    pub left: Vec<f32>,
    /// Right speaker to microphone.
    pub right: Vec<f32>,
}

impl RoomIr {
    /// A pair from two responses. The shorter one is zero-padded.
    pub fn new(mut left: Vec<f32>, mut right: Vec<f32>) -> Self {
        let len = left.len().max(right.len());
        left.resize(len, 0.0);
        right.resize(len, 0.0);
        Self { left, right }
    }

    /// A room known only by its response to both speakers playing the same
    /// signal. Each speaker gets half of it, so a mono reference (both
    /// channels equal) gives exactly the measured echo. The difference
    /// between the channels gives no echo at all in such a room, so use it
    /// with stereo width 0.
    pub fn from_mono_pair(combined: &[f32]) -> Self {
        let half: Vec<f32> = combined.iter().map(|v| 0.5 * v).collect();
        Self { left: half.clone(), right: half }
    }

    /// Samples in each response.
    pub fn len(&self) -> usize {
        self.left.len()
    }

    pub fn is_empty(&self) -> bool {
        self.left.is_empty()
    }

    /// Response to the same signal on both speakers: left plus right.
    pub fn combined(&self) -> Vec<f32> {
        self.left.iter().zip(&self.right).map(|(l, r)| l + r).collect()
    }

    /// Sample of the first direct sound (the nearer speaker's).
    pub fn direct_index(&self) -> usize {
        direct_sound_index(&self.left).min(direct_sound_index(&self.right))
    }

    /// Both responses times one factor.
    pub fn scaled(&self, factor: f64) -> Self {
        let scale = |h: &[f32]| h.iter().map(|v| (*v as f64 * factor) as f32).collect();
        Self { left: scale(&self.left), right: scale(&self.right) }
    }

    /// Level change of pink noise through the left response, in dB.
    pub fn left_pink_gain_db(&self) -> f64 {
        Response::of(&self.left).pink_gain_db()
    }

    /// The pair scaled by one common factor so that pink noise through the
    /// left response changes level by `gain_db`. The right response keeps
    /// its level against the left.
    pub fn with_left_pink_gain(&self, gain_db: f64) -> Self {
        self.scaled(10f64.powf((gain_db - self.left_pink_gain_db()) / 20.0))
    }

    /// Both responses moved along the time axis by `shift` samples. Later
    /// (positive) pads zeros in front; earlier drops leading samples, which
    /// must be the quiet run-up before the direct sound.
    pub fn shifted(&self, shift: isize) -> Self {
        let move_one = |h: &[f32]| -> Vec<f32> {
            if shift >= 0 {
                let mut v = vec![0.0f32; shift as usize];
                v.extend_from_slice(h);
                v
            } else {
                h[(-shift) as usize..].to_vec()
            }
        };
        Self { left: move_one(&self.left), right: move_one(&self.right) }
    }

    /// Both responses shifted so the first direct sound lands on sample
    /// `direct`.
    pub fn with_direct_at(&self, direct: usize) -> Self {
        self.shifted(direct as isize - self.direct_index() as isize)
    }

    /// The echo of an interleaved stereo reference at the microphone: left
    /// channel through the left response plus right through the right. One
    /// output sample per reference frame; the tail past the end is dropped.
    pub fn echo(&self, reference: &[f32]) -> Vec<f32> {
        let frames = reference.len() / 2;
        let left: Vec<f32> = reference.iter().step_by(2).copied().collect();
        let right: Vec<f32> = reference.iter().skip(1).step_by(2).copied().collect();
        let mut out = convolve(&left, &self.left);
        out.resize(frames, 0.0);
        // A mono-fed pair (identical channels and responses) needs one pass.
        if left == right && self.left == self.right {
            out.iter_mut().for_each(|v| *v *= 2.0);
            return out;
        }
        for (o, r) in out.iter_mut().zip(convolve(&right, &self.right)) {
            *o += r;
        }
        out
    }
}

// ------------------------------------------------------------ analysis ----

/// Sample of the direct sound: the strongest sample within half a
/// millisecond of the first one that comes within 12 dB of the peak. (The
/// overall peak can be a later reflection; the direct sound is the first
/// arrival of comparable size.)
pub fn direct_sound_index(ir: &[f32]) -> usize {
    let peak = ir.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if peak == 0.0 {
        return 0;
    }
    let onset = ir.iter().position(|v| v.abs() >= 0.25 * peak).unwrap_or(0);
    let end = (onset + SAMPLE_RATE / 2000).min(ir.len());
    let mut best = onset;
    for i in onset..end {
        if ir[i].abs() > ir[best].abs() {
            best = i;
        }
    }
    best
}

/// Energy still to come, in dB against all of it, at each sample counted
/// from the direct sound (the backward-integrated decay curve). "All of
/// it" starts `PRE_SAMPLES` before the direct sound so its run-up counts.
pub fn energy_decay_db(ir: &[f32]) -> Vec<f64> {
    let direct = direct_sound_index(ir);
    let start = direct.saturating_sub(PRE_SAMPLES);
    let mut remaining = vec![0.0f64; ir.len() - start + 1];
    for i in (start..ir.len()).rev() {
        remaining[i - start] = remaining[i - start + 1] + (ir[i] as f64) * (ir[i] as f64);
    }
    let total = remaining[0].max(f64::MIN_POSITIVE);
    remaining[direct - start..].iter().map(|e| power_db(e / total)).collect()
}

/// Milliseconds after the direct sound at which the remaining echo energy
/// has dropped by `drop_db`. `None` if the response ends before that.
pub fn decay_time_ms(ir: &[f32], drop_db: f64) -> Option<f64> {
    let curve = energy_decay_db(ir);
    let i = curve.iter().position(|d| *d <= -drop_db)?;
    if i == 0 {
        return Some(0.0);
    }
    // Straight line between the two samples around the crossing.
    let (a, b) = (curve[i - 1], curve[i]);
    let frac = if a > b { (a + drop_db) / (a - b) } else { 1.0 };
    Some((i as f64 - 1.0 + frac) * 1000.0 / FS)
}

/// Frequency response of an impulse response, for band levels.
#[derive(Debug, Clone)]
pub struct Response {
    /// Power per bin, bins 0 to Nyquist.
    power: Vec<f64>,
    bin_hz: f64,
}

impl Response {
    pub fn of(ir: &[f32]) -> Self {
        let n = next_pow2(ir.len()).max(1 << 16);
        let spec = crate::dsp::rfft(ir, n);
        let power = spec[..n / 2 + 1].iter().map(|c| c.0 * c.0 + c.1 * c.1).collect();
        Self { power, bin_hz: FS / n as f64 }
    }

    fn bins(&self, lo_hz: f64, hi_hz: f64) -> (usize, usize) {
        let a = ((lo_hz / self.bin_hz).ceil() as usize).min(self.power.len() - 1);
        let b = ((hi_hz / self.bin_hz).floor() as usize + 1).min(self.power.len());
        (a, b.max(a + 1))
    }

    /// Mean level of the response between two frequencies, in dB. This is
    /// the height of the frequency response curve, not the band's total:
    /// a flat response reads the same in a narrow and in a wide band.
    pub fn band_level_db(&self, lo_hz: f64, hi_hz: f64) -> f64 {
        let (a, b) = self.bins(lo_hz, hi_hz);
        power_db(self.power[a..b].iter().sum::<f64>() / (b - a) as f64)
    }

    /// Level around `centre_hz`, averaged over `octaves` (1/3 for the usual
    /// third-octave smoothing).
    pub fn smoothed_db(&self, centre_hz: f64, octaves: f64) -> f64 {
        let half = 2f64.powf(octaves / 2.0);
        self.band_level_db(centre_hz / half, centre_hz * half)
    }

    /// Level change of pink noise played through the response, in dB.
    pub fn pink_gain_db(&self) -> f64 {
        let (mut out, mut inp) = (0.0f64, 0.0f64);
        for (k, p) in self.power.iter().enumerate().skip(1) {
            let w = pink_power_at(k as f64 * self.bin_hz);
            out += w * p;
            inp += w;
        }
        power_db(out / inp)
    }
}

/// The part of an impulse response between two frequencies, in place on
/// the same time axis. The band edges roll off over a quarter octave. The
/// filter has no delay; it rings a little on both sides of every arrival.
pub fn band_of(ir: &[f32], lo_hz: f64, hi_hz: f64) -> Vec<f32> {
    // Room on both sides so the filter's ringing does not wrap around.
    let pad = 1 << 13;
    let n = next_pow2(ir.len() + 2 * pad);
    let mut buf: Vec<Complex> = vec![(0.0, 0.0); n];
    for (b, v) in buf[pad..].iter_mut().zip(ir) {
        b.0 = *v as f64;
    }
    fft(&mut buf, false);
    let edge = 2f64.powf(0.25);
    for (k, b) in buf.iter_mut().enumerate() {
        let f = (if k <= n / 2 { k } else { n - k }) as f64 * FS / n as f64;
        let g = if f <= 0.0 {
            0.0
        } else {
            ramp((f / (lo_hz / edge)).log2() / 0.25) * ramp((hi_hz * edge / f).log2() / 0.25)
        };
        *b = (b.0 * g, b.1 * g);
    }
    fft(&mut buf, true);
    buf[pad..pad + ir.len()].iter().map(|c| c.0 as f32).collect()
}

/// Decay time (the time to fall 60 dB) between two frequencies, from a
/// straight-line fit of the band's energy decay curve between 5 and 35 dB
/// down (the long fit steadies narrow bass bands, whose curves wobble).
/// `None` if the band never falls that far.
pub fn band_decay_time_s(ir: &[f32], lo_hz: f64, hi_hz: f64) -> Option<f64> {
    decay_fit_s(&band_of(ir, lo_hz, hi_hz), 5.0, 35.0)
}

/// Decay time from a least-squares line through an energy decay curve
/// between `from_db` and `to_db` below its start.
pub fn decay_fit_s(ir: &[f32], from_db: f64, to_db: f64) -> Option<f64> {
    let mut remaining = vec![0.0f64; ir.len() + 1];
    for i in (0..ir.len()).rev() {
        remaining[i] = remaining[i + 1] + (ir[i] as f64) * (ir[i] as f64);
    }
    let total = remaining[0];
    if total <= 0.0 {
        return None;
    }
    let db: Vec<f64> = remaining.iter().map(|e| power_db(e / total)).collect();
    let a = db.iter().position(|d| *d <= -from_db)?;
    let b = db.iter().position(|d| *d <= -to_db)?;
    if b <= a + 1 {
        return None;
    }
    let n = (b - a) as f64;
    let (mut sx, mut sy, mut sxx, mut sxy) = (0.0, 0.0, 0.0, 0.0);
    for (i, d) in db[a..b].iter().enumerate() {
        let x = i as f64 / FS;
        sx += x;
        sy += d;
        sxx += x * x;
        sxy += x * d;
    }
    let slope = (n * sxy - sx * sy) / (n * sxx - sx * sx);
    if slope >= 0.0 { None } else { Some(-60.0 / slope) }
}

/// What the bench and calibrate need to know about an impulse response.
#[derive(Debug, Clone, PartialEq)]
pub struct IrFacts {
    /// Sample of the direct sound.
    pub direct_index: usize,
    /// The same as a delay in milliseconds from sample 0.
    pub direct_ms: f64,
    /// Milliseconds after the direct sound for the remaining echo energy to
    /// fall 10, 20 and 30 dB. `None` where the response is too short.
    pub decay_ms: [Option<f64>; 3],
    /// Decay time at 50 to 80 Hz, seconds.
    pub bass_decay_s: Option<f64>,
    /// Decay time in the mids (500 Hz to 2 kHz), seconds.
    pub mid_decay_s: Option<f64>,
    /// Level of the response from 40 to 700 Hz, dB.
    pub low_level_db: f64,
    /// Level from 1 to 6 kHz, dB.
    pub mid_level_db: f64,
    /// Level from 8 to 16 kHz, dB.
    pub high_level_db: f64,
    /// Level change of pink noise through the response, dB.
    pub pink_gain_db: f64,
}

/// Measure an impulse response.
pub fn analyze(ir: &[f32]) -> IrFacts {
    let direct_index = direct_sound_index(ir);
    let response = Response::of(ir);
    IrFacts {
        direct_index,
        direct_ms: direct_index as f64 * 1000.0 / FS,
        decay_ms: [decay_time_ms(ir, 10.0), decay_time_ms(ir, 20.0), decay_time_ms(ir, 30.0)],
        bass_decay_s: band_decay_time_s(ir, 50.0, 80.0),
        mid_decay_s: band_decay_time_s(ir, 500.0, 2000.0),
        low_level_db: response.band_level_db(40.0, 700.0),
        mid_level_db: response.band_level_db(1000.0, 6000.0),
        high_level_db: response.band_level_db(8000.0, 16_000.0),
        pink_gain_db: response.pink_gain_db(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::room::rng::Rng;

    /// White noise dying at a set rate after a unit spike at `direct`.
    fn toy_ir(direct: usize, decay_s: f64, tail_gain: f64) -> Vec<f32> {
        let mut rng = Rng::new(5);
        let mut ir = vec![0.0f32; 48_000];
        for (i, v) in ir.iter_mut().enumerate().skip(direct + 1) {
            let t = (i - direct) as f64 / FS;
            *v = (tail_gain * rng.gauss() * (-6.908 * t / decay_s).exp()) as f32;
        }
        ir[direct] = 1.0;
        ir
    }

    #[test]
    fn finds_the_direct_sound_and_not_a_later_bigger_reflection() {
        let mut ir = vec![0.0f32; 4800];
        ir[240] = 0.5;
        ir[241] = -0.3;
        ir[900] = 1.0; // a reflection twice as strong
        assert_eq!(direct_sound_index(&ir), 240);
        assert_eq!(direct_sound_index(&[0.0; 16]), 0);
    }

    #[test]
    fn decay_times_of_a_known_exponential() {
        // No direct spike to speak of: the energy is all tail, falling
        // 60 dB in 0.6 s, so 10 dB every 100 ms.
        let ir = toy_ir(100, 0.6, 30.0);
        let got: Vec<f64> = [10.0, 20.0, 30.0].iter().map(|d| decay_time_ms(&ir, *d).unwrap()).collect();
        println!("exponential with 0.6 s decay: -10/-20/-30 dB at {:.1} / {:.1} / {:.1} ms", got[0], got[1], got[2]);
        for (g, want) in got.iter().zip([100.0, 200.0, 300.0]) {
            assert!((g - want).abs() < 0.06 * want);
        }
        let fit = decay_fit_s(&ir, 5.0, 25.0).unwrap();
        println!("fitted decay time {fit:.3} s");
        assert!((fit - 0.6).abs() < 0.03);
        assert_eq!(decay_time_ms(&ir, 300.0), None);
    }

    #[test]
    fn direct_sound_holding_ninety_percent_gives_a_ten_db_step() {
        // Tail energy = 1/9 of the spike: the curve steps to -10 dB right
        // after the direct sound.
        let mut ir = toy_ir(480, 0.5, 1.0);
        let tail: f64 = ir[481..].iter().map(|v| (*v as f64).powi(2)).sum();
        let g = (1.0 / 9.0 / tail).sqrt() as f32;
        ir[481..].iter_mut().for_each(|v| *v *= g);
        let curve = energy_decay_db(&ir);
        println!("curve at the direct sound {:.2} dB, one sample later {:.2} dB", curve[0], curve[1]);
        assert!(curve[0].abs() < 1e-9 && (curve[1] + 10.0).abs() < 0.01);
        let facts = analyze(&ir);
        assert_eq!(facts.direct_index, 480);
        assert!((facts.direct_ms - 10.0).abs() < 1e-9);
    }

    #[test]
    fn band_levels_and_band_decay() {
        // A spike is flat: every band reads 0 dB and pink noise keeps its level.
        let mut spike = vec![0.0f32; 4096];
        spike[10] = 1.0;
        let r = Response::of(&spike);
        assert!(r.band_level_db(40.0, 700.0).abs() < 1e-6 && r.smoothed_db(1000.0, 1.0 / 3.0).abs() < 1e-6);
        assert!(r.pink_gain_db().abs() < 1e-6);
        // Half the amplitude: 6 dB down everywhere.
        let half: Vec<f32> = spike.iter().map(|v| 0.5 * v).collect();
        assert!((Response::of(&half).pink_gain_db() + 6.02).abs() < 0.01);
        // A band keeps the decay of the whole when the whole decays evenly.
        let ir = toy_ir(0, 0.5, 30.0);
        let mid = band_decay_time_s(&ir, 500.0, 2000.0).unwrap();
        println!("0.5 s noise decay read in the 500-2000 Hz band: {mid:.3} s");
        assert!((mid - 0.5).abs() < 0.04);
        // And the band filter keeps what is inside, drops what is outside.
        let mut centred = vec![0.0f32; 4096];
        centred[2048] = 1.0;
        let inside = Response::of(&band_of(&centred, 500.0, 2000.0));
        let (kept, dropped) = (inside.band_level_db(600.0, 1800.0), inside.band_level_db(4000.0, 8000.0));
        println!("band filter 500-2000 Hz: inside {kept:+.3} dB, outside {dropped:+.1} dB");
        assert!(kept.abs() < 0.05 && dropped < -60.0);
    }

    #[test]
    fn pair_helpers() {
        let room = RoomIr::new(vec![0.0, 0.0, 1.0, 0.5], vec![0.0, 0.0, 0.0, 0.0, 0.25]);
        assert_eq!(room.len(), 5);
        assert_eq!(room.combined(), vec![0.0, 0.0, 1.0, 0.5, 0.25]);
        assert_eq!(room.direct_index(), 2);
        assert_eq!(room.with_direct_at(5).direct_index(), 5);
        assert_eq!(room.with_direct_at(5).len(), 8);
        assert_eq!(room.with_direct_at(0).left[..2], [1.0, 0.5]);
        let cal = room.with_left_pink_gain(-19.0);
        assert!((cal.left_pink_gain_db() + 19.0).abs() < 1e-3);
        // Right keeps its level against left.
        assert!((cal.right[4] / cal.left[2] - 0.25).abs() < 1e-6);
        // Echo: left channel delayed by 2, right by 4 at a quarter.
        let echo = room.echo(&[1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(echo.len(), 6);
        assert!((echo[2] - 1.0).abs() < 1e-6 && (echo[3] - 0.5).abs() < 1e-6 && (echo[5] - 0.25).abs() < 1e-6);
        // A mono-fed pair gives the combined response for equal channels.
        let pair = RoomIr::from_mono_pair(&[0.0, 0.8]);
        let echo = pair.echo(&[1.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
        assert!((echo[1] - 0.8).abs() < 1e-6);
    }
}
