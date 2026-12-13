// AEC processing engine using sonora (pure Rust WebRTC AEC3 port).
//
// Besides wrapping the canceller this owns everything that has to happen per
// 10 ms frame between the rings: reference alignment, the fixed microphone
// delay, and keeping the output ring level steady.

use std::sync::Mutex;

use anyhow::Result;
use sonora::config::{EchoCanceller, Pipeline};
use sonora::{AudioProcessing, Config, StreamConfig};
use sonora_aec3::config::{EchoCanceller3Config, set_default_override};

use crate::align::{Adjust, DelayLine, RefAligner, SampleSource, SampleTrim};
use crate::config::{Suppression, Tuning};
use crate::sync::AudioProducer;

/// Frame size in samples at 48kHz (10ms).
pub const FRAME_SIZE: usize = 480;
/// Number of microphone / output channels.
pub const NUM_CHANNELS: usize = 1;
/// Sample rate in Hz.
pub const SAMPLE_RATE: usize = 48_000;
/// The reference ring always carries interleaved stereo.
pub const REF_CHANNELS: usize = 2;
/// Reference frames kept queued to absorb packet jitter (20 ms).
pub const REF_CUSHION: usize = 2 * FRAME_SIZE;
/// Output samples kept queued for the render thread (10 ms).
pub const OUT_CUSHION: usize = FRAME_SIZE;

/// Held while the tuning hook is installed and the canceller is built.
/// sonora reads the hooked default only inside `build()` (four times: the
/// mono and the multichannel config, for each of its two initialisations)
/// and never again while processing, so this is enough for processors built
/// at the same time, as the bench and the tests do, to each get their own
/// tuning.
static BUILD_LOCK: Mutex<()> = Mutex::new(());

/// Apply rust-aec's tuning to an AEC3 config.
fn apply_tuning(c: &mut EchoCanceller3Config, t: Tuning) {
    // Longer linear filter: the default 13 blocks model only 52 ms of room.
    c.filter.refined.length_blocks = t.filter_blocks;
    c.filter.coarse.length_blocks = t.filter_blocks;

    // Echo-to-nearend ratios (low band, high band) below which a band is left
    // alone / above which it is fully suppressed. The stock values (0.3 / 0.4)
    // assume the talker is much louder than the leftover echo, which is false
    // for a distant microphone next to loud speakers.
    let masks = match t.suppression {
        Suppression::Stock => None,
        Suppression::Light => Some(((8.0, 16.0), (4.0, 8.0))),
        Suppression::Minimal => Some(((32.0, 64.0), (16.0, 32.0))),
        Suppression::Off => Some(((99.0, 100.0), (99.0, 100.0))),
    };
    if let Some((lf, hf)) = masks {
        for tuning in [&mut c.suppressor.normal_tuning, &mut c.suppressor.nearend_tuning] {
            tuning.mask_lf.enr_transparent = lf.0;
            tuning.mask_lf.enr_suppress = lf.1;
            tuning.mask_hf.enr_transparent = hf.0;
            tuning.mask_hf.enr_suppress = hf.1;
            if t.suppression == Suppression::Off {
                tuning.mask_lf.emr_transparent = 100.0;
                tuning.mask_hf.emr_transparent = 100.0;
            }
        }
    }
}

pub struct AecProcessor {
    apm: AudioProcessing,
    stereo: bool,
    aligner: RefAligner,
    mic_delay: DelayLine,
    out_trim: SampleTrim,
    ref_frame: Vec<f32>,
    ref_l: Vec<f32>,
    ref_r: Vec<f32>,
    sink_l: Vec<f32>,
    sink_r: Vec<f32>,
    mic_delayed: Vec<f32>,
    needs_out_cushion: bool,
}

impl AecProcessor {
    /// Build a processor using the tuning keys in rust-aec.cfg.
    pub fn new() -> Result<Self> {
        Self::with_tuning(crate::config::load_tuning())
    }

    pub fn with_tuning(tuning: Tuning) -> Result<Self> {
        // sonora builds its AEC3 config from `Default`, so the tuning is
        // installed as a hook on the (vendored) default before building.
        // The hook is process-wide: keep other builders out until this
        // processor has read it.
        let build_guard = BUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_default_override(Some(Box::new(move |c| apply_tuning(c, tuning))));

        let stereo = tuning.stereo_reference;
        let config = Config {
            echo_canceller: Some(EchoCanceller::default()),
            pipeline: Pipeline {
                multi_channel_render: stereo,
                ..Default::default()
            },
            ..Default::default()
        };
        let render_channels = if stereo { 2 } else { 1 };
        let apm = AudioProcessing::builder()
            .config(config)
            .capture_config(StreamConfig::new(SAMPLE_RATE as u32, NUM_CHANNELS as u16))
            .render_config(StreamConfig::new(SAMPLE_RATE as u32, render_channels))
            .build();
        drop(build_guard);

        Ok(Self {
            apm,
            stereo,
            aligner: RefAligner::new(REF_CHANNELS, FRAME_SIZE, REF_CUSHION),
            mic_delay: DelayLine::new(tuning.mic_delay_ms * SAMPLE_RATE / 1000),
            out_trim: SampleTrim::around(2 * OUT_CUSHION, OUT_CUSHION, 10),
            ref_frame: vec![0.0; FRAME_SIZE * REF_CHANNELS],
            ref_l: vec![0.0; FRAME_SIZE],
            ref_r: vec![0.0; FRAME_SIZE],
            sink_l: vec![0.0; FRAME_SIZE],
            sink_r: vec![0.0; FRAME_SIZE],
            mic_delayed: vec![0.0; FRAME_SIZE],
            needs_out_cushion: true,
        })
    }

    /// Drop queued reference audio and restart alignment. Call when capture
    /// (re)starts so audio queued while the microphone was closed is not
    /// mistaken for current playback. The adapted echo filter is kept.
    pub fn restart_alignment(&mut self, reference: &mut impl SampleSource) {
        self.aligner.reset(reference);
        self.mic_delay.reset();
        self.out_trim.reset();
        self.needs_out_cushion = true;
    }

    /// Reference audio queued behind the frame just processed, in ms.
    pub fn ref_backlog_ms(&self) -> usize {
        self.aligner.backlog_frames() * 1000 / SAMPLE_RATE
    }

    /// The reference frame the canceller was given in the last `process`
    /// call: interleaved stereo, after alignment. Calibrate records this
    /// next to the microphone frame, so a recording holds exactly what the
    /// canceller saw.
    pub fn last_reference_frame(&self) -> &[f32] {
        &self.ref_frame
    }

    /// Single-sample drift corrections and hard resyncs applied so far.
    pub fn alignment_stats(&self) -> (u64, u64) {
        (self.aligner.corrections(), self.aligner.resyncs())
    }

    /// Process one 10 ms microphone frame: pull the matching reference from
    /// `reference`, cancel, and push the result to `output`. `out` receives a
    /// copy of what was produced (FRAME_SIZE samples) for diagnostics.
    pub fn process(
        &mut self,
        mic_frame: &[f32],
        reference: &mut impl SampleSource,
        output: &mut AudioProducer,
        out: &mut [f32],
    ) {
        // Reference first. With nothing playing this is silence, and the frame
        // still goes through the canceller so the signal path (and its ~10 ms
        // latency) never changes mid-stream.
        self.aligner.pull(reference, &mut self.ref_frame);
        for (i, lr) in self.ref_frame.chunks_exact(REF_CHANNELS).enumerate() {
            if self.stereo {
                self.ref_l[i] = lr[0];
                self.ref_r[i] = lr[1];
            } else {
                self.ref_l[i] = 0.5 * (lr[0] + lr[1]);
            }
        }
        let rendered = if self.stereo {
            self.apm.process_render_f32(
                &[&self.ref_l, &self.ref_r],
                &mut [&mut self.sink_l, &mut self.sink_r],
            )
        } else {
            self.apm
                .process_render_f32(&[&self.ref_l], &mut [&mut self.sink_l])
        };
        if let Err(e) = rendered {
            eprintln!("[aec] process_render error: {e}");
        }

        // Delay the microphone so the reference always leads the echo.
        self.mic_delay.process(mic_frame, &mut self.mic_delayed);
        if let Err(e) = self.apm.process_capture_f32(&[&self.mic_delayed], &mut [&mut *out]) {
            eprintln!("[aec] process_capture error: {e}");
            // Passthrough mic audio on error.
            out.copy_from_slice(&self.mic_delayed);
        }

        self.push_output(out, output);
    }

    /// Push to the output ring, nudging its level by one sample when the cable
    /// clock runs faster or slower than the microphone clock.
    fn push_output(&mut self, frame: &[f32], output: &mut AudioProducer) {
        if self.needs_out_cushion {
            // Start with 10 ms queued so render-thread jitter does not underrun.
            let silence = [0.0f32; OUT_CUSHION];
            output.push(&silence);
            self.needs_out_cushion = false;
        }
        let n = frame.len();
        match self.out_trim.step(output.available() + n) {
            Adjust::DropOne => {
                output.push(&frame[..n - 1]);
            }
            Adjust::AddOne => {
                output.push(frame);
                output.push(&frame[n - 1..]);
            }
            Adjust::None => {
                output.push(frame);
            }
        }
    }
}
