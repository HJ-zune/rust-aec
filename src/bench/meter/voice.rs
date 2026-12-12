// What happened to the voice (and to the echo) while the talker spoke.
//
// During double talk the output is processed voice + leftover echo + noise,
// and the canceller is time-varying and non-linear, so the parts cannot be
// run through it one at a time. The Scene has the voice and the echo
// separately, though, so the output is split by projection instead:
//
//   - short-time spectra of the aligned output C, the voice V and the echo E,
//     between about 150 Hz and 8 kHz (see stft.rs for why);
//   - the time-frequency plane is cut into cells of CELL_FRAMES frames by
//     BAND_BINS bins (21 ms by 562 Hz);
//   - in each cell the least-squares fit C ~ a*V + b*E is solved for the two
//     complex gains together. Together, because over so short a stretch the
//     voice and the echo are never exactly unrelated, and fitting one alone
//     would credit it with part of the other.
//
// `a` is what the canceller did to the voice in that cell, `b` what it did
// to the echo. Every figure below is a sum over cells of those gains,
// weighted by the energy that went in.
//
// The fit also catches a little of whatever else is in the cell (noise,
// leftover echo that is not a scaled copy of the echo). Its expected size is
// known from the part the fit could not explain, and is subtracted, so a
// quiet voice under loud leftovers is not reported as better kept than it is.

use std::borrow::Cow;

use super::stft::{self, BAND_BINS, FFT_N, FIRST_BIN, HOP, N_BANDS};
use super::{MeterOptions, SDR_LIMIT_DB, ratio_db};
use crate::bench::{SAMPLE_RATE, Scene, SegmentKind};
use crate::dsp::Complex;

/// Frames per cell: 2 hops = 21 ms (the two windows span 32 ms).
const CELL_FRAMES: usize = 2;
/// Spectrum values per cell.
const CELL_SIZE: f64 = (CELL_FRAMES * BAND_BINS) as f64;
/// Unrelated energy one fitted gain picks up, in units of the mean energy
/// per spectrum value. It would be 1 if the values were independent;
/// windowing ties neighbouring values together and makes it more. Measured
/// (see the test `capture_constant_matches_noise`).
const CAPTURE: f64 = 1.8;
/// Cells where voice and echo are this alike (squared coherence) cannot be
/// split between the two and are left out.
const MAX_ALIKE: f64 = 0.8;
/// Cells this far below the mean voice energy per cell do not count as voice.
const ACTIVE_BELOW_MEAN: f64 = 1e-5;
/// With less than this share of the voice kept (-30 dB) there is nothing
/// left to judge the distortion of.
const GONE: f64 = 1e-3;
/// Whether one cell was dropped can only be told when what the fit catches
/// by chance is small against the voice in that cell (here 13 dB down, which
/// keeps wrong calls to a few in a hundred). Other cells still count in the
/// energy sums, where the chance part averages out, but not in the dropped
/// share.
const CLEAR_ENOUGH: f64 = 0.05;
/// With less than this share of the voice in such cells no dropped share is
/// given.
const MIN_JUDGED: f64 = 0.1;

struct Cell {
    band: usize,
    /// Energy of voice, echo and output in the cell.
    vv: f64,
    ee: f64,
    cc: f64,
    /// Sum of conj(V)*E, conj(V)*C and conj(E)*C.
    ve: Complex,
    vc: Complex,
    ec: Complex,
}

/// The gains fitted in one cell.
struct Fit {
    a: Complex,
    b: Complex,
    has_voice: bool,
    has_echo: bool,
    /// Unrelated energy expected in |a|^2 * vv (and equally in |b|^2 * ee).
    caught: f64,
    /// Energy in the cell that is neither voice nor a copy of the echo,
    /// corrected for what the fitted gains caught of it.
    unrelated: f64,
}

#[derive(Debug, Clone, Default)]
pub(super) struct VoiceFigures {
    pub kept_db: Option<f64>,
    pub kept_high_db: Option<f64>,
    pub sdr_db: Option<f64>,
    pub dropped_share: Option<f64>,
    pub echo_removed_db: Option<f64>,
    pub echo_removed_high_db: Option<f64>,
    pub scored_share: Option<f64>,
    pub judged_share: Option<f64>,
    pub scored_s: f64,
}

fn padded(x: &[f32], n: usize) -> Cow<'_, [f32]> {
    if x.len() >= n {
        Cow::Borrowed(&x[..n])
    } else {
        let mut v = x.to_vec();
        v.resize(n, 0.0);
        Cow::Owned(v)
    }
}

/// conj(x) * y
fn conj_mul(x: Complex, y: Complex) -> Complex {
    (x.0 * y.0 + x.1 * y.1, x.0 * y.1 - x.1 * y.0)
}

fn mul(x: Complex, y: Complex) -> Complex {
    (x.0 * y.0 - x.1 * y.1, x.0 * y.1 + x.1 * y.0)
}

fn norm2(x: Complex) -> f64 {
    x.0 * x.0 + x.1 * x.1
}

/// Cut every segment of `kind` into cells. Returns the cells and the number
/// of samples they cover.
fn collect(scene: &Scene, cleaned: &[f32], kind: SegmentKind, opts: &MeterOptions) -> (Vec<Cell>, usize) {
    let n = cleaned.len().min(scene.mic.len());
    let voice = padded(&scene.voice, n);
    let echo = padded(&scene.echo, n);
    let window = stft::hann(FFT_N);
    let mut pair = vec![(0.0, 0.0); FFT_N];
    let mut c = vec![(0.0, 0.0); FFT_N];
    let mut cells = Vec::new();
    let mut covered = 0usize;

    for seg in scene.segments_of(kind) {
        let (s, end) = (seg.start.min(n), seg.end.min(n));
        if end <= s {
            continue;
        }
        let guard = opts.guard_samples(end - s);
        let (a, b) = (s + guard, end - guard);
        if b < a + FFT_N {
            continue;
        }
        let frames = (b - a - FFT_N) / HOP + 1;
        for cell_t in 0..frames / CELL_FRAMES {
            let first = cells.len();
            for band in 0..N_BANDS {
                cells.push(Cell { band, vv: 0.0, ee: 0.0, cc: 0.0, ve: (0.0, 0.0), vc: (0.0, 0.0), ec: (0.0, 0.0) });
            }
            for f in 0..CELL_FRAMES {
                let p = a + (cell_t * CELL_FRAMES + f) * HOP;
                stft::spectrum_pair(&voice[p..p + FFT_N], &echo[p..p + FFT_N], &window, &mut pair);
                stft::spectrum(&cleaned[p..p + FFT_N], &window, &mut c);
                for band in 0..N_BANDS {
                    let cell = &mut cells[first + band];
                    let k0 = FIRST_BIN + band * BAND_BINS;
                    for k in k0..k0 + BAND_BINS {
                        let (v, e) = stft::unpack(&pair, k);
                        cell.vv += norm2(v);
                        cell.ee += norm2(e);
                        cell.cc += norm2(c[k]);
                        let (ve, vc, ec) = (conj_mul(v, e), conj_mul(v, c[k]), conj_mul(e, c[k]));
                        cell.ve = (cell.ve.0 + ve.0, cell.ve.1 + ve.1);
                        cell.vc = (cell.vc.0 + vc.0, cell.vc.1 + vc.1);
                        cell.ec = (cell.ec.0 + ec.0, cell.ec.1 + ec.1);
                    }
                }
            }
            covered += CELL_FRAMES * HOP;
        }
    }
    (cells, covered)
}

/// Solve one cell. `None` when voice and echo are too alike to split.
fn fit(cell: &Cell) -> Option<Fit> {
    let tiny = 1e-10 * (cell.vv + cell.ee + cell.cc) + 1e-30;
    let has_voice = cell.vv > tiny;
    let has_echo = cell.ee > tiny;
    let zero = (0.0, 0.0);
    match (has_voice, has_echo) {
        (false, false) => Some(Fit { a: zero, b: zero, has_voice, has_echo, caught: 0.0, unrelated: cell.cc }),
        (true, false) | (false, true) => {
            let (xx, xc) = if has_voice { (cell.vv, cell.vc) } else { (cell.ee, cell.ec) };
            let g = (xc.0 / xx, xc.1 / xx);
            let unexplained = (cell.cc - norm2(xc) / xx).max(0.0);
            let per_value = unexplained / (CELL_SIZE - CAPTURE);
            let (a, b) = if has_voice { (g, zero) } else { (zero, g) };
            Some(Fit { a, b, has_voice, has_echo, caught: CAPTURE * per_value, unrelated: CELL_SIZE * per_value })
        }
        (true, true) => {
            let alike = norm2(cell.ve) / (cell.vv * cell.ee);
            if alike > MAX_ALIKE {
                return None;
            }
            let det = cell.vv * cell.ee - norm2(cell.ve);
            // vc = a*vv + b*ve ; ec = a*conj(ve) + b*ee
            let ve_ec = mul(cell.ve, cell.ec);
            let a = ((cell.vc.0 * cell.ee - ve_ec.0) / det, (cell.vc.1 * cell.ee - ve_ec.1) / det);
            let cve_vc = conj_mul(cell.ve, cell.vc);
            let b = ((cell.ec.0 * cell.vv - cve_vc.0) / det, (cell.ec.1 * cell.vv - cve_vc.1) / det);
            let explained = conj_mul(a, cell.vc).0 + conj_mul(b, cell.ec).0;
            let unexplained = (cell.cc - explained).max(0.0);
            let per_value = unexplained / (CELL_SIZE - 2.0 * CAPTURE);
            // Two signals that look alike catch more: 1 / (1 - alike).
            let caught = CAPTURE * per_value / (1.0 - alike);
            Some(Fit { a, b, has_voice, has_echo, caught, unrelated: CELL_SIZE * per_value })
        }
    }
}

/// Score every segment of `kind`. `cleaned` is already aligned and has had
/// the pipeline's phase response removed.
pub(super) fn score_voice(scene: &Scene, cleaned: &[f32], kind: SegmentKind, opts: &MeterOptions) -> VoiceFigures {
    let (cells, covered) = collect(scene, cleaned, kind, opts);
    let mut out = VoiceFigures { scored_s: covered as f64 / SAMPLE_RATE as f64, ..Default::default() };
    if cells.is_empty() {
        return out;
    }
    let mean_vv = cells.iter().map(|c| c.vv).sum::<f64>() / cells.len() as f64;
    let active_floor = ACTIVE_BELOW_MEAN * mean_vv;
    let drop_db = if opts.drop_db.is_finite() { opts.drop_db.abs() } else { 10.0 };
    let drop_gain = 10f64.powf(-drop_db / 10.0);
    let is_high = |band: usize| stft::band_edge_hz(band) >= opts.high_band_hz;

    /// Sums over the voice cells of one band.
    #[derive(Default, Clone, Copy)]
    struct Band {
        /// Voice energy in, and the sum of gain * energy.
        energy: f64,
        gain: Complex,
        /// Sum of energy * (what the fit caught by chance).
        caught: f64,
    }
    let mut bands = [Band::default(); N_BANDS];
    let (mut voice_all, mut voice_in, mut voice_kept) = (0.0f64, 0.0f64, 0.0f64);
    let (mut voice_judged, mut voice_dropped) = (0.0f64, 0.0f64);
    let (mut high_in, mut high_kept) = (0.0f64, 0.0f64);
    let (mut echo_in, mut echo_left, mut not_voice) = (0.0f64, 0.0f64, 0.0f64);
    for cell in &cells {
        let Some(f) = fit(cell) else {
            if cell.vv > active_floor {
                voice_all += cell.vv;
            }
            continue;
        };
        if f.has_voice && cell.vv > active_floor {
            let kept = norm2(f.a) * cell.vv - f.caught;
            voice_all += cell.vv;
            voice_in += cell.vv;
            voice_kept += kept;
            if f.caught <= CLEAR_ENOUGH * cell.vv {
                voice_judged += cell.vv;
                if kept < drop_gain * cell.vv {
                    voice_dropped += cell.vv;
                }
            }
            if is_high(cell.band) {
                high_in += cell.vv;
                high_kept += kept;
            }
            let band = &mut bands[cell.band];
            band.energy += cell.vv;
            band.gain = (band.gain.0 + f.a.0 * cell.vv, band.gain.1 + f.a.1 * cell.vv);
            band.caught += f.caught * cell.vv;
        }
        // Echo-shaped leftover, and everything that is not voice. Neither
        // is clamped per cell: the corrections are right on average only.
        let copy_left = if f.has_echo { norm2(f.b) * cell.ee - f.caught } else { 0.0 };
        echo_in += cell.ee;
        echo_left += copy_left;
        not_voice += copy_left + f.unrelated;
    }

    if voice_in > 0.0 {
        out.kept_db = ratio_db(voice_kept, voice_in);
        if voice_judged >= MIN_JUDGED * voice_in {
            out.dropped_share = Some((voice_dropped / voice_judged).clamp(0.0, 1.0));
        }
        out.scored_share = Some((voice_in / voice_all).clamp(0.0, 1.0));
        out.judged_share = Some((voice_judged / voice_all).clamp(0.0, 1.0));
        if high_in > 0.0 {
            out.kept_high_db = ratio_db(high_kept, high_in);
        }
        // The kept energy splits into a steady part and the rest. Steady:
        // every band scaled by its own long-term gain (and phase), which is
        // what a fixed filter does and what the ear gets used to. The rest
        // is gain that moves from moment to moment: the distortion.
        let steady: f64 = bands
            .iter()
            .filter(|b| b.energy > 0.0)
            .map(|b| (norm2(b.gain) - b.caught) / b.energy)
            .sum();
        let distortion = voice_kept - steady;
        out.sdr_db = if voice_kept < GONE * voice_in {
            // Too little came through to say how evenly.
            None
        } else if steady <= 0.0 {
            Some(-SDR_LIMIT_DB)
        } else if distortion <= 0.0 {
            Some(SDR_LIMIT_DB)
        } else {
            Some((10.0 * (steady / distortion).log10()).clamp(-SDR_LIMIT_DB, SDR_LIMIT_DB))
        };
    }
    if kind == SegmentKind::DoubleTalk && echo_in > 0.0 {
        out.echo_removed_db = ratio_db(echo_in, not_voice);
        out.echo_removed_high_db = ratio_db(echo_in, echo_left);
    }
    out
}

#[cfg(test)]
pub(super) mod probe {
    //! Lets the tests measure the capture constant.
    use super::*;

    /// The value CAPTURE should have for this scene, when `cleaned` has
    /// nothing to do with its voice or echo: whatever the fit credits to the
    /// voice was then caught by chance.
    pub fn measured_capture(scene: &Scene, cleaned: &[f32], kind: SegmentKind) -> f64 {
        let (cells, _) = collect(scene, cleaned, kind, &MeterOptions::default());
        let (mut credited, mut unexplained) = (0.0, 0.0);
        for cell in &cells {
            let Some(f) = fit(cell) else { continue };
            if !(f.has_voice && f.has_echo) {
                continue;
            }
            let alike = norm2(cell.ve) / (cell.vv * cell.ee);
            credited += norm2(f.a) * cell.vv * (1.0 - alike);
            unexplained += f.unrelated / CELL_SIZE * (CELL_SIZE - 2.0 * CAPTURE);
        }
        // credited = c * unexplained / (CELL_SIZE - 2c), solved for c.
        let r = credited / unexplained;
        r * CELL_SIZE / (1.0 + 2.0 * r)
    }
}
