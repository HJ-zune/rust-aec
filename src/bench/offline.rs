// Offline bench (B2): run a reference and a microphone signal through the
// same per-frame pipeline as the live engine, without any audio device.
//
// The live engine (src/engine.rs) has three clocks: the loopback thread
// fills the reference ring, the engine pops 10 ms microphone frames and
// calls `AecProcessor::process`, and the render thread empties the output
// ring. Here one loop plays all three roles with exact clocks:
//
//   per 10 ms frame:
//     push one 10 ms reference packet into the reference ring   (loopback)
//     AecProcessor::process(mic frame, reference ring, output ring)  (engine)
//     pop 10 ms from the output ring into the result             (render)
//
// The rings, the aligner, the microphone delay line and the output cushion
// are the real ones, so the timing below is the engine's own.
//
// Timing, in samples at 48 kHz (480 = 10 ms):
//
//   reference: the aligner waits for its cushion (REF_CUSHION, 20 ms) before
//     it hands anything out, so the canceller sees reference sample n while
//     it sees microphone frame position n + 960.
//   microphone: the delay line holds it back by mic_delay_ms.
//
//   So for an echo that reaches the microphone D ms after the reference was
//   sent to the speakers, the echo path the canceller has to model is
//
//       D + mic_delay_ms - 20 ms        (`echo_path_delay_ms`)
//
//   With the default mic_delay_ms = 40 that is D + 20 ms. It has to stay
//   above zero: at zero or below the echo does not arrive after its
//   reference and nothing is cancelled (measured: 0 ms fails, 2 ms works).
//   AEC3's own delay estimator removes the bulk of that delay, the linear
//   filter (filter_blocks * 4 ms) covers what follows the first arrival.
//
//   output: `process` returns the raw pipeline output. A microphone sample
//   comes out `latency_samples` later: microphone delay line, plus the
//   canceller's own delay, plus the 10 ms output cushion the render thread
//   keeps queued. Nothing is shifted back.

pub mod cli;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::aec::{AecProcessor, FRAME_SIZE, OUT_CUSHION, REF_CHANNELS, REF_CUSHION, SAMPLE_RATE};
use crate::audio::pcm::{resample_into, resample_stereo_into};
use crate::config::Tuning;
use crate::sync::AudioRingBuf;
use crate::wav::{self, SampleFormat, Wav};

/// Delay of sonora's capture path at 48 kHz, in samples (about 9 ms: the
/// three-band split and merge plus AEC3's 64-sample block framing at
/// 16 kHz). Measured with a silent reference as the cross-correlation peak
/// for speech-band noise; a test holds it to +/- 2 samples. The path is not
/// linear-phase: the delay is 431 to 442 samples between 500 Hz and 6 kHz
/// and grows below 300 Hz, where sonora's high-pass (about 90 Hz) acts.
pub const CANCELLER_DELAY: usize = 430;

/// Ring size used by the live engine (`RefPipeline::new`): 200 ms.
const RING_FRAMES: usize = SAMPLE_RATE / 5;

/// Shortest filter the vendored AEC3 can be built with: its reverb estimator
/// subtracts three blocks from the length without checking.
pub const MIN_FILTER_BLOCKS: usize = 4;

/// Longest microphone delay a run accepts. Only a guard against a typo
/// allocating a huge delay line; the live config stops at 100.
pub const MAX_MIC_DELAY_MS: usize = 1000;

/// What happened during a run. On exact clocks every counter except
/// `frames` and `elapsed` must be zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Stats {
    /// 10 ms frames processed.
    pub frames: usize,
    /// Single-sample trims of the reference (`AecProcessor::alignment_stats`).
    pub corrections: u64,
    /// Hard reference resyncs (`AecProcessor::alignment_stats`).
    pub resyncs: u64,
    /// Frames where the output ring did not hold exactly cushion + one
    /// frame, i.e. the output trim added or dropped a sample.
    pub output_trims: u64,
    /// Time spent in the pipeline (not reading or writing files).
    pub elapsed: Duration,
}

impl Stats {
    /// True when the reference and the output were never trimmed or resynced.
    pub fn untouched(&self) -> bool {
        self.corrections == 0 && self.resyncs == 0 && self.output_trims == 0
    }

    /// Seconds of audio processed per second of wall time.
    pub fn speed(&self) -> f64 {
        let audio = (self.frames * FRAME_SIZE) as f64 / SAMPLE_RATE as f64;
        audio / self.elapsed.as_secs_f64().max(1e-9)
    }
}

/// Nominal delay, in samples, from a microphone sample to the same sample in
/// the output of `process`.
pub fn latency_samples(tuning: Tuning) -> usize {
    tuning.mic_delay_ms * SAMPLE_RATE / 1000 + CANCELLER_DELAY + OUT_CUSHION
}

/// Delay of the echo path as the canceller sees it, in ms, for an echo that
/// reaches the microphone `acoustic_delay_ms` after its reference sample.
/// Negative means the echo arrives before its reference: not cancellable.
pub fn echo_path_delay_ms(acoustic_delay_ms: f64, tuning: Tuning) -> f64 {
    let cushion_ms = (REF_CUSHION * 1000 / SAMPLE_RATE) as f64;
    acoustic_delay_ms + tuning.mic_delay_ms as f64 - cushion_ms
}

/// Shift a `process` output back by the nominal latency so it lines up with
/// the microphone signal it was made from. Same length; the tail that the
/// run never produced is zero.
pub fn compensate_latency(output: &[f32], tuning: Tuning) -> Vec<f32> {
    let lat = latency_samples(tuning).min(output.len());
    let mut aligned = output[lat..].to_vec();
    aligned.resize(output.len(), 0.0);
    aligned
}

/// Refuse the few tunings that would crash the canceller or the delay line.
/// Nothing is clamped: `Tuning::parse` does that for the live config, and
/// the bench may want to go past its limits.
pub fn check_tuning(tuning: Tuning) -> Result<()> {
    if tuning.filter_blocks < MIN_FILTER_BLOCKS {
        bail!(
            "filter_blocks = {} is too short: the canceller needs at least {MIN_FILTER_BLOCKS}",
            tuning.filter_blocks
        );
    }
    if tuning.mic_delay_ms > MAX_MIC_DELAY_MS {
        bail!(
            "mic_delay_ms = {} is too long: the bench accepts at most {MAX_MIC_DELAY_MS}",
            tuning.mic_delay_ms
        );
    }
    Ok(())
}

/// Run `mic` (mono) against `reference_stereo` (interleaved L, R) and return
/// the cleaned signal: exactly `mic.len()` samples, not latency-compensated.
pub fn process(reference_stereo: &[f32], mic: &[f32], tuning: Tuning) -> Result<Vec<f32>> {
    Ok(process_with_stats(reference_stereo, mic, tuning)?.0)
}

/// `process`, plus what the aligner and the output trim did along the way.
pub fn process_with_stats(
    reference_stereo: &[f32],
    mic: &[f32],
    tuning: Tuning,
) -> Result<(Vec<f32>, Stats)> {
    check_tuning(tuning)?;
    let mut aec = AecProcessor::with_tuning(tuning)?;
    process_with(&mut aec, reference_stereo, mic)
}

/// Run a signal pair through a processor that already exists. The processor
/// keeps its adapted echo filter, so a second call continues the session the
/// way the live engine does after a pause: alignment restarts, the filter
/// stays.
pub fn process_with(
    aec: &mut AecProcessor,
    reference_stereo: &[f32],
    mic: &[f32],
) -> Result<(Vec<f32>, Stats)> {
    process_tapped(aec, reference_stereo, mic, &mut |_, _| {})
}

/// `process_with`, calling `tap` after every frame with the reference frame
/// the canceller was given (interleaved stereo, after alignment) and the
/// microphone frame. This is the same pair the live engine records for
/// calibrate, so a test can make a "live" recording without a device.
pub fn process_tapped(
    aec: &mut AecProcessor,
    reference_stereo: &[f32],
    mic: &[f32],
    tap: &mut dyn FnMut(&[f32], &[f32]),
) -> Result<(Vec<f32>, Stats)> {
    if reference_stereo.len() % REF_CHANNELS != 0 {
        bail!("the reference must be interleaved stereo (an even number of samples)");
    }
    let started = Instant::now();
    let (corrections_before, resyncs_before) = aec.alignment_stats();

    // Same rings as the live engine.
    let (mut ref_prod, mut ref_cons) = AudioRingBuf::new(RING_FRAMES * REF_CHANNELS).split();
    let (mut out_prod, mut out_cons) = AudioRingBuf::new(RING_FRAMES).split();

    // The engine does this before the first microphone frame.
    aec.restart_alignment(&mut ref_cons);

    let frames = mic.len().div_ceil(FRAME_SIZE);
    let mut ref_packet = vec![0.0f32; FRAME_SIZE * REF_CHANNELS];
    let mut mic_frame = vec![0.0f32; FRAME_SIZE];
    let mut out_frame = vec![0.0f32; FRAME_SIZE];
    let mut rendered = vec![0.0f32; FRAME_SIZE];
    let mut result = Vec::with_capacity(frames * FRAME_SIZE);
    let mut output_trims = 0u64;

    for f in 0..frames {
        // Loopback thread: the 10 ms the speakers played while this
        // microphone frame was being captured. A reference that ends early
        // continues as silence, which is also what the aligner hands the
        // canceller when a live device stops delivering packets.
        copy_padded(reference_stereo, f * FRAME_SIZE * REF_CHANNELS, &mut ref_packet);
        ref_prod.push(&ref_packet);

        // Engine thread.
        copy_padded(mic, f * FRAME_SIZE, &mut mic_frame);
        aec.process(&mic_frame, &mut ref_cons, &mut out_prod, &mut out_frame);
        tap(aec.last_reference_frame(), &mic_frame);

        // Render thread: a steady device takes exactly one frame and leaves
        // the cushion queued. Any other level means the output was trimmed.
        if out_cons.available() != OUT_CUSHION + FRAME_SIZE {
            output_trims += 1;
        }
        let got = out_cons.pop(&mut rendered);
        rendered[got..].fill(0.0);
        result.extend_from_slice(&rendered);
    }
    result.truncate(mic.len());

    let (corrections, resyncs) = aec.alignment_stats();
    let stats = Stats {
        frames,
        corrections: corrections - corrections_before,
        resyncs: resyncs - resyncs_before,
        output_trims,
        elapsed: started.elapsed(),
    };
    Ok((result, stats))
}

/// Copy `src[start..]` into `dst`, zero-filling whatever `src` cannot cover.
fn copy_padded(src: &[f32], start: usize, dst: &mut [f32]) {
    let have = src.len().saturating_sub(start).min(dst.len());
    if have > 0 {
        dst[..have].copy_from_slice(&src[start..start + have]);
    }
    dst[have..].fill(0.0);
}

/// One input file as it was found on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputInfo {
    pub sample_rate: u32,
    pub channels: u16,
    /// Frames after conversion to 48 kHz.
    pub frames: usize,
}

/// What `process_files` did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileReport {
    pub reference: InputInfo,
    pub mic: InputInfo,
    /// Frames written: always the microphone's frame count at 48 kHz.
    pub out_frames: usize,
    pub tuning: Tuning,
    pub latency_samples: usize,
    pub stats: Stats,
}

/// Read a reference WAV and a microphone WAV, run them through `process` and
/// write the cleaned signal as a 48 kHz mono 32-bit float WAV.
///
/// A mono reference is duplicated to stereo, a stereo microphone is mixed to
/// mono, and a file that is not 48 kHz is resampled (linear, as the live
/// capture threads do) with a note on stderr.
pub fn process_files(reference: &Path, mic: &Path, out: &Path, tuning: Tuning) -> Result<FileReport> {
    let ref_wav = wav::read(reference).context("reference")?;
    let mic_wav = wav::read(mic).context("microphone")?;

    let mut ref_stereo = ref_wav.to_stereo_interleaved();
    if ref_wav.sample_rate as usize != SAMPLE_RATE {
        eprintln!(
            "note: resampling the reference from {} Hz to {SAMPLE_RATE} Hz",
            ref_wav.sample_rate
        );
        let (mut l, mut r, mut scratch, mut resampled) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        resample_stereo_into(
            &ref_stereo,
            ref_wav.sample_rate as usize,
            SAMPLE_RATE,
            &mut l,
            &mut r,
            &mut scratch,
            &mut resampled,
        );
        ref_stereo = resampled;
    }

    let mut mic_mono = mic_wav.to_mono();
    if mic_wav.sample_rate as usize != SAMPLE_RATE {
        eprintln!(
            "note: resampling the microphone from {} Hz to {SAMPLE_RATE} Hz",
            mic_wav.sample_rate
        );
        let mut resampled = Vec::new();
        resample_into(&mic_mono, mic_wav.sample_rate as usize, SAMPLE_RATE, &mut resampled);
        mic_mono = resampled;
    }

    let (cleaned, stats) = process_with_stats(&ref_stereo, &mic_mono, tuning)?;
    let out_frames = cleaned.len();
    wav::write(out, &Wav::mono(SAMPLE_RATE as u32, cleaned), SampleFormat::Float32)?;

    Ok(FileReport {
        reference: InputInfo {
            sample_rate: ref_wav.sample_rate,
            channels: ref_wav.channels,
            frames: ref_stereo.len() / REF_CHANNELS,
        },
        mic: InputInfo {
            sample_rate: mic_wav.sample_rate,
            channels: mic_wav.channels,
            frames: mic_mono.len(),
        },
        out_frames,
        tuning,
        latency_samples: latency_samples(tuning),
        stats,
    })
}
