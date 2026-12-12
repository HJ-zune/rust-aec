// The synthetic room: a pair of impulse responses built in code from the
// measurements in section 7 of the brief. Nothing is stored: the generator
// with its fixed seeds is the room.
//
// Each speaker's response is five parts, each given a share of the energy:
//
//   direct       the direct sound, one arrival
//   reflections  a handful of single early reflections (2 to 40 ms)
//   fast         a dense early field that dies quickly
//   late         the reverberant tail above 100 Hz, decaying at the room's
//                mid decay time (shorter towards the top)
//   bass         the tail below 100 Hz, which rings longer (0.82 s)
//
// The shares are what make the decay curve bend the way the measured one
// does: the direct sound and early parts go quickly, then the tail takes
// over, and the last stretch is the slow bass. One overall filter then
// gives the echo its measured spectrum.
//
// The "seat empty" room is the same room with the talker gone: everything
// below about 90 Hz is sample-for-sample the same (a person is too small to
// matter there), the reflections off the talker are replaced by others, and
// the tail above 90 Hz is partly re-drawn and a little stronger (less
// absorption). It is a different impulse response, not a filtered copy.

use std::sync::OnceLock;

use crate::bench::SAMPLE_RATE;
use crate::dsp::{Complex, fft};

use super::filt::{highpass4, ramp};
use super::ir::{LEFT_PINK_GAIN_DB, Response, RoomIr};
use super::rng::Rng;

const FS: f64 = SAMPLE_RATE as f64;
/// Length of each synthetic response: 1 s.
pub const SYNTHETIC_LEN: usize = SAMPLE_RATE;
const NFFT: usize = 1 << 16;

/// The left speaker is this much stronger than the right at the microphone.
pub const LEFT_OVER_RIGHT_DB: f64 = 9.0;

/// Which state of the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seat {
    /// The talker sits at the microphone: the room as measured.
    Seated,
    /// The talker has left the seat.
    Empty,
}

/// Recipe for one speaker's response.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Speaker {
    pub seed: u64,
    /// Arrival of the direct sound, samples.
    pub delay: usize,
    // Energy shares of the five parts (they are normalised to sum to 1).
    pub direct: f64,
    pub reflections: f64,
    pub fast: f64,
    pub late: f64,
    pub bass: f64,
    /// Decay time of the fast early field, seconds.
    pub fast_decay_s: f64,
}

/// Left speaker. A quarter of its energy is the direct sound; most of the
/// rest arrives early, which is why its echo loses its first 10 dB quickly.
/// The shares of both speakers were found with the `tune_shares` search
/// below, against the measured times to lose 10, 20 and 30 dB.
pub(crate) const LEFT: Speaker =
    Speaker { seed: 0x4C45_4654, delay: 0, direct: 0.25, reflections: 0.10, fast: 0.38, late: 0.26, bass: 0.010, fast_decay_s: 0.30 };

/// Right speaker: 9 dB weaker at the microphone and half a millisecond
/// later. More of its energy is reverberant tail, and the slow bass (which
/// the room returns at about the same absolute level for either speaker)
/// is a larger share of it, so its decay is slower throughout.
pub(crate) const RIGHT: Speaker =
    Speaker { seed: 0x5249_4748, delay: 24, direct: 0.20, reflections: 0.10, fast: 0.20, late: 0.44, bass: 0.058, fast_decay_s: 0.30 };

// ---- the room's decay ----

/// Half-octave bands the tail is built in, centred from 22 Hz to 16 kHz.
const BANDS: usize = 20;
/// Bands up to this one (89 Hz) form the bass part and are the same in
/// both seat states.
const LAST_BASS_BAND: usize = 4;

fn band_centre(k: usize) -> f64 {
    22.4 * 2f64.powf(k as f64 / 2.0)
}

/// Weight of band `k` at frequency `hz`. Neighbours cross over with a
/// raised cosine, and all weights add up to 1 at every frequency.
fn band_weight(k: usize, hz: f64) -> f64 {
    if hz <= 0.0 {
        return if k == 0 { 1.0 } else { 0.0 };
    }
    let x = (hz / band_centre(k)).log2() / 0.5;
    if (k == 0 && x < 0.0) || (k == BANDS - 1 && x > 0.0) {
        return 1.0;
    }
    if x.abs() >= 1.0 { 0.0 } else { 1.0 - ramp(x.abs()) }
}

/// Decay time (60 dB) of the room at a frequency: about 0.57 s in the
/// mids, longer in the bass, shorter at the top. Straight lines between
/// these points on a log frequency axis.
const DECAY_POINTS: [(f64, f64); 7] = [
    (89.0, 0.82),
    (178.0, 0.66),
    (250.0, 0.58),
    (2000.0, 0.56),
    (4000.0, 0.50),
    (8000.0, 0.42),
    (16_000.0, 0.34),
];

pub(crate) fn decay_time_at(hz: f64) -> f64 {
    let p = &DECAY_POINTS;
    if hz <= p[0].0 {
        return p[0].1;
    }
    for w in p.windows(2) {
        if hz <= w[1].0 {
            let x = (hz / w[0].0).ln() / (w[1].0 / w[0].0).ln();
            return w[0].1 + x * (w[1].1 - w[0].1);
        }
    }
    p[p.len() - 1].1
}

// ---- the echo's spectrum ----

/// Target level of the echo at a frequency, dB: full from 40 to 700 Hz,
/// 10 dB lower from 1 to 6 kHz, falling above that; rolled off below 30 Hz
/// where the speakers stop.
fn spectrum_db(hz: f64) -> f64 {
    let f = hz.max(1.0);
    let low_cut = 10.0 * ((f / 30.0).powi(4) / (1.0 + (f / 30.0).powi(4))).log10();
    let shelf = -10.0 * ramp((f / 700.0).ln() / (1000.0f64 / 700.0).ln());
    let top = -10.0 * (1.0 + (f / 7000.0).powi(4)).log10();
    low_cut + shelf + top
}

/// The spectrum as a minimum-phase filter (its energy comes as early as
/// the magnitude allows, like a speaker's), so shaping never puts sound
/// ahead of the arrival it shapes.
fn shaping() -> &'static [Complex] {
    static SHAPING: OnceLock<Vec<Complex>> = OnceLock::new();
    SHAPING.get_or_init(|| {
        // Fold the cepstrum of the log magnitude onto positive time.
        let mut c: Vec<Complex> = (0..NFFT)
            .map(|k| {
                let f = (if k <= NFFT / 2 { k } else { NFFT - k }) as f64 * FS / NFFT as f64;
                (spectrum_db(f) * std::f64::consts::LN_10 / 20.0, 0.0)
            })
            .collect();
        fft(&mut c, true);
        for (n, v) in c.iter_mut().enumerate() {
            let g = if n == 0 || n == NFFT / 2 { 1.0 } else if n < NFFT / 2 { 2.0 } else { 0.0 };
            *v = (v.0 * g, 0.0);
        }
        fft(&mut c, false);
        c.iter().map(|(re, im)| (re.exp() * im.cos(), re.exp() * im.sin())).collect()
    })
}

fn spectrum_of(x: &[f64]) -> Vec<Complex> {
    let mut buf: Vec<Complex> = vec![(0.0, 0.0); NFFT];
    for (b, v) in buf.iter_mut().zip(x) {
        b.0 = *v;
    }
    fft(&mut buf, false);
    buf
}

/// Apply the echo spectrum to one part.
fn shaped(x: &[f64]) -> Vec<f64> {
    let mut buf = spectrum_of(x);
    for (b, m) in buf.iter_mut().zip(shaping()) {
        *b = (b.0 * m.0 - b.1 * m.1, b.0 * m.1 + b.1 * m.0);
    }
    fft(&mut buf, true);
    buf[..SYNTHETIC_LEN].iter().map(|c| c.0).collect()
}

fn energy(x: &[f64]) -> f64 {
    x.iter().map(|v| v * v).sum()
}

// ---- the five parts ----

/// How much of the seated room's noise a band keeps when the seat empties
/// (1 = the same samples, 0 = all new), and its level change in dB.
fn empty_seat_change(k: usize) -> (f64, f64) {
    match k {
        // Bass: untouched.
        0..=LAST_BASS_BAND => (1.0, 0.0),
        // 126 and 178 Hz: single room modes, which shift the most.
        5 => (0.0, -12.0),
        6 => (0.0, 9.0),
        // 251 Hz to 1.4 kHz: a few dB either way.
        7 | 8 => (0.3, -3.5),
        9 => (0.3, 4.0),
        10 => (0.3, -12.0),
        11 | 12 => (0.3, 4.5),
        // Above: partly new, same level.
        _ => (0.5, 0.0),
    }
}

pub(crate) struct Parts {
    pub direct: Vec<f64>,
    pub reflections: Vec<f64>,
    pub fast: Vec<f64>,
    pub late: Vec<f64>,
    pub bass: Vec<f64>,
}

impl Parts {
    fn energies(&self) -> [f64; 5] {
        [energy(&self.direct), energy(&self.reflections), energy(&self.fast), energy(&self.late), energy(&self.bass)]
    }
}

/// The five parts of one speaker's response, shaped, each at whatever
/// level it comes out (the shares are applied afterwards). Time 0 is the
/// direct sound.
pub(crate) fn parts(speaker: &Speaker, seat: Seat) -> Parts {
    let n = SYNTHETIC_LEN;
    let ms = |t: f64| (t * FS / 1000.0).round() as usize;

    let mut direct = vec![0.0f64; n];
    direct[0] = 1.0;

    // Reflections off the room: the same in both seat states.
    let mut rng = Rng::derive(speaker.seed, 1);
    let mut reflections = vec![0.0f64; n];
    for _ in 0..7 {
        let t = rng.range(2.5, 40.0);
        let sign = if rng.uniform() < 0.5 { -1.0 } else { 1.0 };
        reflections[ms(t)] += sign * rng.range(0.5, 1.0) * (-t / 20.0).exp();
    }
    // Reflections that depend on the seat: off the talker when seated, off
    // the bare chair and desk when not. A body is too small to reflect
    // bass, so these are high-passed (with a causal filter: nothing moves
    // earlier).
    let mut by_seat = vec![0.0f64; n];
    let mut rng = Rng::derive(speaker.seed, 2);
    let spots: [(f64, f64, f64); 2] = match seat {
        Seat::Seated => [(1.0, 1.6, 0.9), (2.0, 2.6, -0.8)],
        Seat::Empty => [(3.2, 4.2, -0.7), (5.0, 6.5, 0.6)],
    };
    for (from, to, amp) in spots {
        by_seat[ms(rng.range(from, to))] += amp;
    }
    highpass4(&mut by_seat, 130.0);
    for (r, s) in reflections.iter_mut().zip(&by_seat) {
        *r += s;
    }

    // Noise for the dense parts. The seated room uses the first draw; the
    // empty one mixes in a second draw band by band.
    let draw = |tag: u64| -> Vec<Complex> {
        let mut rng = Rng::derive(speaker.seed, tag);
        let noise: Vec<f64> = (0..NFFT).map(|_| rng.gauss()).collect();
        spectrum_of(&noise)
    };
    // One band of a noise draw (or of the mix of two), back in time.
    let band = |first: &[Complex], second: Option<&[Complex]>, k: usize| -> Vec<f64> {
        let (keep, gain_db) = if seat == Seat::Empty { empty_seat_change(k) } else { (1.0, 0.0) };
        let gain = 10f64.powf(gain_db / 20.0);
        let (a, b) = (gain * keep, gain * (1.0 - keep * keep).sqrt());
        let mut buf: Vec<Complex> = (0..NFFT)
            .map(|i| {
                let f = (if i <= NFFT / 2 { i } else { NFFT - i }) as f64 * FS / NFFT as f64;
                let w = band_weight(k, f);
                let s = second.map_or((0.0, 0.0), |s| s[i]);
                (w * (a * first[i].0 + b * s.0), w * (a * first[i].1 + b * s.1))
            })
            .collect();
        fft(&mut buf, true);
        buf[..n].iter().map(|c| c.0).collect()
    };
    let second = |tag: u64| if seat == Seat::Empty { Some(draw(tag)) } else { None };

    // Fast early field: one decay time for all bands, starting just after
    // the direct sound.
    let (fast_a, fast_b) = (draw(3), second(4));
    let mut fast = vec![0.0f64; n];
    for k in 0..BANDS {
        for (i, (f, v)) in fast.iter_mut().zip(band(&fast_a, fast_b.as_deref(), k)).enumerate() {
            let t = i as f64 / FS;
            *f += v * (-6.908 * t / speaker.fast_decay_s).exp() * ramp((t - 0.001) / 0.004);
        }
    }

    // Tail: each band dies at the room's decay time for its frequency. It
    // builds up over the first 20 ms, as a reverberant field does.
    let (tail_a, tail_b) = (draw(5), second(6));
    let (mut late, mut bass) = (vec![0.0f64; n], vec![0.0f64; n]);
    for k in 0..BANDS {
        let rate = 6.908 / decay_time_at(band_centre(k));
        let into = if k <= LAST_BASS_BAND { &mut bass } else { &mut late };
        for (i, (o, v)) in into.iter_mut().zip(band(&tail_a, tail_b.as_deref(), k)).enumerate() {
            let t = i as f64 / FS;
            *o += v * (-rate * t).exp() * ramp((t - 0.002) / 0.018);
        }
    }

    Parts { direct: shaped(&direct), reflections: shaped(&reflections), fast: shaped(&fast), late: shaped(&late), bass: shaped(&bass) }
}

/// One speaker's response: the parts of the wanted seat state, each scaled
/// by the factor that gives the seated room its energy shares. Using the
/// seated factors for both states is what keeps the bass identical and
/// lets the empty room be a little louder where it should be.
pub(crate) fn assemble(speaker: &Speaker, seated: &Parts, wanted: &Parts) -> Vec<f64> {
    let shares = [speaker.direct, speaker.reflections, speaker.fast, speaker.late, speaker.bass];
    let sum: f64 = shares.iter().sum();
    let energies = seated.energies();
    let mut out = vec![0.0f64; SYNTHETIC_LEN + speaker.delay];
    for ((part, share), e) in [&wanted.direct, &wanted.reflections, &wanted.fast, &wanted.late, &wanted.bass].iter().zip(shares).zip(energies) {
        let g = (share / sum / e).sqrt();
        for (o, v) in out[speaker.delay..].iter_mut().zip(part.iter()) {
            *o += g * v;
        }
    }
    out.truncate(SYNTHETIC_LEN);
    // Close the response smoothly instead of cutting the tail off.
    let fade = SAMPLE_RATE / 50;
    for (i, v) in out[SYNTHETIC_LEN - fade..].iter_mut().enumerate() {
        *v *= 1.0 - ramp(i as f64 / fade as f64);
    }
    out
}

fn to_f32(x: &[f64], gain: f64) -> Vec<f32> {
    x.iter().map(|v| (v * gain) as f32).collect()
}

/// Both seat states of the synthetic room, built once.
fn rooms() -> &'static (RoomIr, RoomIr) {
    static ROOMS: OnceLock<(RoomIr, RoomIr)> = OnceLock::new();
    ROOMS.get_or_init(|| {
        let build = |speaker: &Speaker| -> (Vec<f64>, Vec<f64>) {
            let seated = parts(speaker, Seat::Seated);
            let empty = parts(speaker, Seat::Empty);
            (assemble(speaker, &seated, &seated), assemble(speaker, &seated, &empty))
        };
        let (left_seated, left_empty) = build(&LEFT);
        let (right_seated, right_empty) = build(&RIGHT);
        // Levels come from the seated room and are applied to both states:
        // right 9 dB under left for pink noise, then the pair scaled so
        // the left path has the measured gain.
        let pink = |h: &[f64]| Response::of(&to_f32(h, 1.0)).pink_gain_db();
        let right_gain = 10f64.powf((pink(&left_seated) - LEFT_OVER_RIGHT_DB - pink(&right_seated)) / 20.0);
        let common = 10f64.powf((LEFT_PINK_GAIN_DB - pink(&left_seated)) / 20.0);
        let pair = |l: &[f64], r: &[f64]| RoomIr::new(to_f32(l, common), to_f32(r, common * right_gain));
        (pair(&left_seated, &right_seated), pair(&left_empty, &right_empty))
    })
}

impl RoomIr {
    /// The synthetic room with the talker seated: the room the brief's
    /// measurements describe. Always the same samples.
    pub fn synthetic() -> Self {
        rooms().0.clone()
    }

    /// The same synthetic room with the seat empty ("the talker moved").
    pub fn synthetic_moved() -> Self {
        rooms().1.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::room::ir::{analyze, band_of, decay_time_ms};

    fn times(ir: &[f32]) -> [f64; 3] {
        [10.0, 20.0, 30.0].map(|d| decay_time_ms(ir, d).unwrap())
    }

    /// Not a check: prints how close a recipe comes, and searches the
    /// shares around it. Run with `--ignored --nocapture` when retuning.
    #[test]
    #[ignore]
    fn tune_shares() {
        for (name, base, want) in [("left", LEFT, [66.0, 156.0, 255.0]), ("right", RIGHT, [84.0, 181.0, 310.0])] {
            for fast_decay_s in [0.2, 0.3, 0.4] {
                let p = parts(&Speaker { fast_decay_s, ..base }, Seat::Seated);
                for direct in [0.15, 0.2, 0.25] {
                    let mut best = (f64::MAX, base, [0.0; 3]);
                    for fast in (0..=30).map(|i| 0.02 * i as f64) {
                        for bass in (0..=30).map(|i| 0.004 + 0.006 * i as f64) {
                            let late = 1.0 - direct - base.reflections - fast - bass;
                            if late < 0.05 {
                                continue;
                            }
                            let s = Speaker { fast_decay_s, fast, late, bass, direct, ..base };
                            let ir = to_f32(&assemble(&s, &p, &p), 1.0);
                            let got = times(&ir);
                            let err: f64 = got.iter().zip(want).map(|(g, w)| (g / w).ln().powi(2)).sum();
                            if err < best.0 {
                                best = (err, s, got);
                            }
                        }
                    }
                    let s = best.1;
                    println!("{name}: err {:.5} times {:.0?} direct {:.2} fast {:.2} ({:.2} s) late {:.2} bass {:.3}", best.0, best.2, s.direct, s.fast, s.fast_decay_s, s.late, s.bass);
                }
            }
        }
    }

    fn row(fact: &str, target: &str, measured: f64, unit: &str, ok: bool) {
        println!("{fact:<46} target {target:<16} measured {measured:>8.2} {unit:<3} {}", if ok { "ok" } else { "MISS" });
    }

    #[test]
    fn synthetic_room_matches_the_measured_facts() {
        let room = RoomIr::synthetic();
        let both = room.combined();
        let mut all_ok = true;
        let mut check = |fact: &str, target: &str, measured: f64, unit: &str, ok: bool| {
            row(fact, target, measured, unit, ok);
            all_ok &= ok;
        };

        // Echo energy left after the direct sound. Tolerance: 10% of the time.
        for (name, ir, want) in [("both speakers", &both, [65.0, 160.0, 263.0]), ("left speaker", &room.left, [66.0, 156.0, 255.0]), ("right speaker", &room.right, [84.0, 181.0, 310.0])] {
            for ((drop, got), want) in [10, 20, 30].iter().zip(times(ir)).zip(want) {
                check(&format!("{name}: time to lose {drop} dB"), &format!("{want:.0} ms +-10%"), got, "ms", (got / want - 1.0).abs() <= 0.10);
            }
        }

        // Decay time. The measured ranges are the tolerance.
        for (name, ir) in [("both", &both), ("left", &room.left), ("right", &room.right)] {
            let f = analyze(ir);
            let (mid, bass) = (f.mid_decay_s.unwrap(), f.bass_decay_s.unwrap());
            check(&format!("{name}: decay time, 500 Hz to 2 kHz"), "0.5 to 0.6 s", mid, "s", (0.5..=0.6).contains(&mid));
            check(&format!("{name}: decay time, 50 to 80 Hz"), "0.75 to 0.9 s", bass, "s", (0.75..=0.9).contains(&bass));
        }

        // Echo spectrum, on both speakers together.
        let r = Response::of(&both);
        let (low, mid) = (r.band_level_db(40.0, 700.0), r.band_level_db(1000.0, 6000.0));
        check("1-6 kHz below 40-700 Hz", "10 dB +-2", low - mid, "dB", (low - mid - 10.0).abs() <= 2.0);
        for k in 0..4 {
            let (lo, hi) = (40.0 * 2f64.powi(k), 80.0 * 2f64.powi(k));
            let over = r.band_level_db(lo, hi) - mid;
            check(&format!("{lo:.0}-{hi:.0} Hz above 1-6 kHz (strongest region)"), ">= 6 dB", over, "dB", over >= 6.0);
        }
        let (top_a, top_b) = (r.band_level_db(6000.0, 12_000.0), r.band_level_db(12_000.0, 20_000.0));
        check("6-12 kHz below 1-6 kHz (falling)", ">= 2 dB", mid - top_a, "dB", mid - top_a >= 2.0);
        check("12-20 kHz below 6-12 kHz (falling)", ">= 4 dB", top_a - top_b, "dB", top_a - top_b >= 4.0);

        // Left against right, and the calibrated level.
        let (left, right) = (analyze(&room.left), analyze(&room.right));
        let pink = left.pink_gain_db - right.pink_gain_db;
        check("left over right, pink noise", "9 dB +-0.5", pink, "dB", (pink - 9.0).abs() <= 0.5);
        let flat = 10.0 * (room.left.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / room.right.iter().map(|v| (*v as f64).powi(2)).sum::<f64>()).log10();
        check("left over right, total energy", "9 dB +-2", flat, "dB", (flat - 9.0).abs() <= 2.0);
        check("pink noise through the left path", "-19 dB +-0.1", left.pink_gain_db, "dB", (left.pink_gain_db - LEFT_PINK_GAIN_DB).abs() <= 0.1);

        // Arrival: left at once, right half a millisecond later; each
        // direct sound is the biggest sample of its response.
        println!("direct sound at sample {} (left) and {} (right)", left.direct_index, right.direct_index);
        assert!(left.direct_index <= 2 && (RIGHT.delay..=RIGHT.delay + 2).contains(&right.direct_index));
        for ir in [&room.left, &room.right] {
            let peak = ir.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert_eq!(ir[crate::bench::room::ir::direct_sound_index(ir)].abs(), peak);
        }
        assert_eq!(room.len(), SYNTHETIC_LEN);
        assert!(all_ok, "a fact is outside its tolerance: see the table above");
    }

    #[test]
    fn empty_seat_room_differs_where_the_talker_matters() {
        let (seated, empty) = (RoomIr::synthetic().combined(), RoomIr::synthetic_moved().combined());
        let (a, b) = (Response::of(&seated), Response::of(&empty));
        // Third-octave levels on a twelfth-octave grid: (max, mean) of the
        // absolute difference between the two rooms in a frequency range.
        let spread = |lo: f64, hi: f64| -> (f64, f64) {
            let (mut max, mut sum, mut n) = (0.0f64, 0.0f64, 0usize);
            let mut f = lo;
            while f <= hi {
                let d = (b.smoothed_db(f, 1.0 / 3.0) - a.smoothed_db(f, 1.0 / 3.0)).abs();
                max = max.max(d);
                sum += d;
                n += 1;
                f *= 2f64.powf(1.0 / 12.0);
            }
            (max, sum / n as f64)
        };
        let (bass_max, _) = spread(25.0, 55.0);
        let (modes_max, modes_mean) = spread(100.0, 250.0);
        let (mids_max, mids_mean) = spread(250.0, 1500.0);
        println!("below 55 Hz:        largest difference {bass_max:.2} dB (target: the same, under 1 dB)");
        println!("100 to 250 Hz:      largest {modes_max:.2} dB, mean {modes_mean:.2} dB (target: up to 10 dB; largest 6 to 11)");
        println!("250 Hz to 1.5 kHz:  largest {mids_max:.2} dB, mean {mids_mean:.2} dB (target: 2 to 5 dB; mean 2 to 5, largest under 7)");
        assert!(bass_max < 1.0);
        assert!((6.0..=11.0).contains(&modes_max));
        assert!((2.0..=5.0).contains(&mids_mean) && mids_max < 7.0);

        // A different impulse response, not a re-equalised copy: band by
        // band, what is left after subtracting one from the other is as
        // big as the response itself, except in the bass where the two
        // are the same samples.
        let residual = |lo: f64, hi: f64| -> f64 {
            let (x, y) = (band_of(&seated, lo, hi), band_of(&empty, lo, hi));
            let diff: f64 = x.iter().zip(&y).map(|(p, q)| ((p - q) as f64).powi(2)).sum();
            10.0 * (diff / x.iter().map(|p| (*p as f64).powi(2)).sum::<f64>()).log10()
        };
        let (r_bass, r_modes, r_mids, r_top) = (residual(20.0, 50.0), residual(100.0, 250.0), residual(250.0, 1500.0), residual(2000.0, 8000.0));
        println!("empty minus seated, against seated: {r_bass:.1} dB below 50 Hz, {r_modes:.1} dB at 100-250 Hz, {r_mids:.1} dB at 250-1500 Hz, {r_top:.1} dB at 2-8 kHz");
        assert!(r_bass < -20.0);
        assert!(r_modes > -6.0 && r_mids > -6.0);
        // Same room otherwise: same arrival, same overall decay within 10%.
        let moved = RoomIr::synthetic_moved();
        assert_eq!(moved.direct_index(), RoomIr::synthetic().direct_index());
        let (t_seated, t_empty) = (times(&seated), times(&empty));
        println!("time to lose 10/20/30 dB: seated {t_seated:.0?} ms, empty {t_empty:.0?} ms");
        for (s, e) in t_seated.iter().zip(t_empty) {
            assert!((e / s - 1.0).abs() < 0.10);
        }
        let level = analyze(&moved.left).pink_gain_db - LEFT_PINK_GAIN_DB;
        println!("left path with the seat empty: {level:+.2} dB against seated");
        assert!(level.abs() < 3.0);
    }

    #[test]
    fn the_generator_is_deterministic_and_causal() {
        let a = parts(&LEFT, Seat::Empty);
        let b = parts(&LEFT, Seat::Empty);
        assert!(a.late == b.late && a.fast == b.fast && a.reflections == b.reflections && a.bass == b.bass);
        // The direct part is the shaping filter itself: it starts at sample
        // 0 and nearly all of its energy is in the first 50 ms.
        let total = energy(&a.direct);
        let early = energy(&a.direct[..SAMPLE_RATE / 20]);
        println!("direct sound: {:.4}% of its energy in the first 50 ms", 100.0 * early / total);
        assert!(early / total > 0.999);
        // Decay times are as tabulated and the band weights are complete.
        assert!((decay_time_at(60.0) - 0.82).abs() < 1e-9 && (decay_time_at(1000.0) - 0.57).abs() < 0.011);
        for hz in [10.0, 40.0, 100.0, 333.0, 1000.0, 9000.0, 20_000.0] {
            let sum: f64 = (0..BANDS).map(|k| band_weight(k, hz)).sum();
            assert!((sum - 1.0).abs() < 1e-9, "weights at {hz} Hz sum to {sum}");
        }
    }
}
