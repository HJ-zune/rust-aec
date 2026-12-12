// Scene builder: turns a spec into a `Scene` with known parts.
//
// What a scene is, in the order it is built:
//
//   reference  music on a timeline, at a set level, as sent to the speakers
//   echo       the reference through the room, delayed by the device latency
//   voice      the talker, in the timeline's voice stretches, at a set level
//   noise      the room's noise floor: low rumble plus a weak broadband part
//   mic        echo + voice + noise, sample for sample
//
// Segment convention. `segments` is the timeline as scheduled: music and
// voice are switched on and off at exactly those sample positions (with a
// 5 ms fade). Sound does not stop that neatly at the microphone: the echo
// starts `echo_delay_ms` after the music does and rings on for a few
// hundred milliseconds after it stops, so the first few hundred
// milliseconds of a segment can hold the tail of the one before. A
// consumer that scores a segment should stay about 300 ms inside its edges.
// Inside a voice segment the talker also pauses, between phrases and in
// the long inserted pauses: `voice_activity` on `Scene::voice` tells when
// the talker is really talking.
//
// Levels are absolute (dBFS RMS) because the canceller has absolute level
// thresholds. The defaults are the owner's measurements: loud music at
// -12 dBFS, a room that returns pink noise from the left speaker 19 dB
// down, a voice at -35 dBFS while talking, a noise floor at -57 dBFS that
// is mostly below 40 Hz. The echo level is not set: it follows from the
// music and the room. Pink noise on both speakers comes back at about
// -30 dBFS, some 5 dB over the voice. The default mix has more of its
// energy in the bass, where the room returns the most, and comes back at
// about -27 dBFS, 8 dB over the voice. `with_voice_to_echo_db` sets the
// ratio directly when a sweep needs a particular one.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};

use super::filt::{highpass, highpass4, lowpass4, ramp, soft_limit};
use super::ir::RoomIr;
use super::music::{MusicKind, music_stereo, pink_noise};
use super::private::load_private_voice;
use super::resample::{resample_ppm, resampled_len, resampled_position};
use super::rng::Rng;
use super::voice::{PauseSpec, active_power, insert_pauses, synthetic_voice, voice_activity};
use crate::bench::{SAMPLE_RATE, Scene, Segment, SegmentKind};
use crate::dsp::{db_to_amp, power, power_db};
use crate::wav::{self, SampleFormat, Wav};

const FS: f64 = SAMPLE_RATE as f64;

/// Music level in the reference while it plays, dBFS RMS: the owner's
/// loud-music case.
pub const DEFAULT_MUSIC_DBFS: f64 = -12.0;
/// Voice level at the microphone while talking, dBFS RMS.
pub const DEFAULT_VOICE_DBFS: f64 = -35.0;
/// Noise floor at the microphone, dBFS RMS.
pub const DEFAULT_NOISE_DBFS: f64 = -57.0;
/// Delay from the reference to the direct sound at the microphone.
pub const DEFAULT_ECHO_DELAY_MS: f64 = 20.0;
/// Stereo width of the music (channel correlation about 0.6).
pub const DEFAULT_STEREO_WIDTH: f64 = 0.4;
/// Music and voice fade in and out over this long at their edges.
pub const EDGE_FADE_MS: f64 = 5.0;
/// The echo cross-fades from one room to the other over this long.
pub const ROOM_SWITCH_FADE_MS: f64 = 50.0;
/// The noise floor's rumble sits below this frequency ...
pub const NOISE_RUMBLE_HZ: f64 = 28.0;
/// ... and its broadband part is this far below the rumble.
pub const NOISE_BROADBAND_DB: f64 = -17.0;
/// High-pass applied to the private voice recording: takes out the
/// recording's own rumble, which the scene's noise floor already supplies.
pub const PRIVATE_VOICE_HIGHPASS_HZ: f64 = 60.0;

/// Where the talker's voice comes from.
#[derive(Debug, Clone)]
pub enum VoiceSource {
    /// The synthetic voice, generated from the scene's seed.
    Synthetic,
    /// A recording (48 kHz mono), such as the owner's. If the scene needs
    /// more voice than the recording holds, it starts over.
    Recorded(Arc<Vec<f32>>),
}

/// A change of room part-way through: "the talker moves".
#[derive(Debug, Clone)]
pub struct RoomSwitch {
    /// The room after the switch. It must be on the same time axis and
    /// scale as the first room (as the seated and empty rooms are).
    pub room: RoomIr,
    /// When, in seconds from the start of the scene.
    pub at_s: f64,
}

/// Everything that defines a scene. `SceneSpec::default()` is the
/// synthetic room with the default timeline; change fields as needed and
/// call `build`.
#[derive(Debug, Clone)]
pub struct SceneSpec {
    /// Seed for the music, the synthetic voice, the pauses and the noise.
    pub seed: u64,
    pub music: MusicKind,
    /// 0 = both channels identical, 1 = unrelated channels.
    pub stereo_width: f64,
    /// The room, already calibrated (see `LEFT_PINK_GAIN_DB`).
    pub room: RoomIr,
    /// A second room to change to, if any.
    pub room_switch: Option<RoomSwitch>,
    /// Extra gain on the room in dB: 0 keeps the calibrated level; a
    /// positive value is the speakers turned up (or the microphone closer).
    pub room_gain_db: f64,
    /// Pure delay between the reference and the direct sound at the
    /// microphone, standing for output and capture latency. The echo is
    /// never earlier than the reference. A delay shorter than the room
    /// response's own run-up to its direct sound (2 ms in a measured
    /// response, one sample in the synthetic one) is raised to that.
    pub echo_delay_ms: f64,
    /// Level of the music in the reference while it plays, dBFS RMS over
    /// both channels.
    pub music_dbfs: f64,
    pub voice: VoiceSource,
    /// Voice level at the microphone while talking, dBFS RMS (measured
    /// over voice-active time, pauses left out).
    pub voice_dbfs: f64,
    /// If set, the voice-to-echo ratio in dB is forced to this value by
    /// moving the MUSIC level (reference and echo together); the voice
    /// stays at `voice_dbfs` and `music_dbfs` is ignored. The echo level
    /// is its RMS while music is scheduled.
    pub voice_to_echo_db: Option<f64>,
    /// Long pauses inserted into the voice (`None` leaves it as it is).
    pub voice_pauses: Option<PauseSpec>,
    /// High-pass for a recorded voice that carries its room's rumble.
    pub voice_highpass_hz: Option<f64>,
    /// Noise floor at the microphone, dBFS RMS.
    pub noise_dbfs: f64,
    /// What happens when: kinds and durations in seconds, in order.
    pub timeline: Vec<(SegmentKind, f64)>,
    /// Clock drift: the microphone clock runs this many parts per million
    /// fast (negative: slow) against the reference clock.
    pub drift_ppm: f64,
}

impl Default for SceneSpec {
    fn default() -> Self {
        Self::synthetic()
    }
}

/// The default timeline: 46 s.
pub fn default_timeline() -> Vec<(SegmentKind, f64)> {
    vec![
        // The canceller starts from rest.
        (SegmentKind::Silence, 1.0),
        // It converges; echo removal is scored here.
        (SegmentKind::MusicOnly, 15.0),
        // Voice kept and distortion are scored here.
        (SegmentKind::DoubleTalk, 15.0),
        // The voice alone must pass untouched.
        (SegmentKind::VoiceOnly, 5.0),
        // Does it still cancel after the talking?
        (SegmentKind::MusicOnly, 10.0),
    ]
}

impl SceneSpec {
    /// The synthetic room, synthetic voice, default levels and timeline.
    pub fn synthetic() -> Self {
        Self {
            seed: 1,
            music: MusicKind::Mix,
            stereo_width: DEFAULT_STEREO_WIDTH,
            room: RoomIr::synthetic(),
            room_switch: None,
            room_gain_db: 0.0,
            echo_delay_ms: DEFAULT_ECHO_DELAY_MS,
            music_dbfs: DEFAULT_MUSIC_DBFS,
            voice: VoiceSource::Synthetic,
            voice_dbfs: DEFAULT_VOICE_DBFS,
            voice_to_echo_db: None,
            voice_pauses: Some(PauseSpec::default()),
            voice_highpass_hz: None,
            noise_dbfs: DEFAULT_NOISE_DBFS,
            timeline: default_timeline(),
            drift_ppm: 0.0,
        }
    }

    /// The synthetic room with the talker leaving the seat `at_s` seconds in.
    pub fn synthetic_talker_moves(at_s: f64) -> Self {
        Self { room_switch: Some(RoomSwitch { room: RoomIr::synthetic_moved(), at_s }), ..Self::synthetic() }
    }

    /// The owner's room and voice. `None` when the private files are not
    /// on this machine. Same levels and timeline as the synthetic scene.
    pub fn private() -> Option<Self> {
        Self { room: RoomIr::private()?, ..Self::synthetic() }.with_private_voice()
    }

    /// The owner's room with the talker leaving the seat `at_s` seconds
    /// in, and his voice. The seat-empty room was only measured with both
    /// speakers playing together, so this scene feeds both speakers the
    /// same signal (stereo width 0) and uses the both-speakers responses
    /// for either seat state. `None` without the private files.
    pub fn private_talker_moves(at_s: f64) -> Option<Self> {
        let (seated, empty) = RoomIr::private_seated_and_empty()?;
        Self { room: seated, room_switch: Some(RoomSwitch { room: empty, at_s }), stereo_width: 0.0, ..Self::synthetic() }.with_private_voice()
    }

    /// Swap in the owner's voice recording (with its rumble filtered out).
    /// `None` when it is not on this machine.
    pub fn with_private_voice(mut self) -> Option<Self> {
        self.voice = VoiceSource::Recorded(Arc::new(load_private_voice()?));
        self.voice_highpass_hz = Some(PRIVATE_VOICE_HIGHPASS_HZ);
        Some(self)
    }

    /// The same scene with the microphone clock `ppm` parts per million fast.
    pub fn with_drift_ppm(mut self, ppm: f64) -> Self {
        self.drift_ppm = ppm;
        self
    }

    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    pub fn with_music(mut self, music: MusicKind, stereo_width: f64) -> Self {
        self.music = music;
        self.stereo_width = stereo_width;
        self
    }

    pub fn with_music_dbfs(mut self, dbfs: f64) -> Self {
        self.music_dbfs = dbfs;
        self.voice_to_echo_db = None;
        self
    }

    /// Force the voice-to-echo ratio by moving the music level.
    pub fn with_voice_to_echo_db(mut self, db: f64) -> Self {
        self.voice_to_echo_db = Some(db);
        self
    }

    pub fn with_timeline(mut self, timeline: &[(SegmentKind, f64)]) -> Self {
        self.timeline = timeline.to_vec();
        self
    }

    /// Build the scene. The same spec always gives the same scene.
    pub fn build(&self) -> Scene {
        // Timeline to sample positions.
        let mut segments = Vec::with_capacity(self.timeline.len());
        let mut t = 0.0f64;
        for (kind, seconds) in &self.timeline {
            let start = (t * FS).round() as usize;
            t += seconds.max(0.0);
            let end = (t * FS).round() as usize;
            if end > start {
                segments.push(Segment { kind: *kind, start, end });
            }
        }
        let len = segments.last().map_or(0, |s| s.end);
        let has_music = |k: SegmentKind| matches!(k, SegmentKind::MusicOnly | SegmentKind::DoubleTalk);
        let has_voice = |k: SegmentKind| matches!(k, SegmentKind::VoiceOnly | SegmentKind::DoubleTalk);
        let music_runs = runs(&segments, has_music);
        let voice_runs = runs(&segments, has_voice);

        // Reference: music, switched by the timeline, at its level.
        let mut reference = vec![0.0f32; 2 * len];
        if !music_runs.is_empty() {
            reference = music_stereo(self.music, self.seed, self.stereo_width, len);
            let gate = gate(len, &music_runs);
            for (frame, g) in reference.chunks_exact_mut(2).zip(&gate) {
                frame[0] *= g;
                frame[1] *= g;
            }
            set_reference_level(&mut reference, &music_runs, self.music_dbfs);
        }

        // Echo: through the room, direct sound `echo_delay_ms` after the
        // reference. The responses are only ever moved later, never cut,
        // so the shortest delay is the response's own run-up to its direct
        // sound. Both rooms move by the same amount and stay on one time
        // axis.
        let delay = (self.echo_delay_ms.max(0.0) * FS / 1000.0).round() as isize;
        let shift = (delay - self.room.direct_index() as isize).max(0);
        let room_gain = db_to_amp(self.room_gain_db);
        let place = |room: &RoomIr| room.shifted(shift).scaled(room_gain);
        let (room_a, room_b) = (place(&self.room), self.room_switch.as_ref().map(|s| (place(&s.room), s.at_s)));
        let render = |reference: &[f32]| -> Vec<f32> {
            let mut echo = room_a.echo(reference);
            if let Some((room_b, at_s)) = &room_b {
                // The talker moves: fade from the first room's echo to
                // the second's.
                let other = room_b.echo(reference);
                let (at, fade) = (at_s * FS, ROOM_SWITCH_FADE_MS * FS / 1000.0);
                for (i, (e, o)) in echo.iter_mut().zip(&other).enumerate() {
                    let x = ramp((i as f64 - at) / fade) as f32;
                    *e = (1.0 - x) * *e + x * o;
                }
            }
            echo
        };
        let mut echo = render(&reference);
        if let (Some(ratio), Some(echo_now)) = (self.voice_to_echo_db, power_over(&echo, &music_runs)) {
            // Move the music so the echo sits `ratio` under the voice. The
            // echo is linear in the reference, so both take one factor;
            // only if that would push the reference over full scale is it
            // limited and the echo rendered again.
            let factor = db_to_amp(self.voice_dbfs - ratio - power_db(echo_now)) as f32;
            reference.iter_mut().for_each(|v| *v *= factor);
            if reference.iter().any(|v| v.abs() > CEILING) {
                soft_limit(&mut reference, KNEE, CEILING);
                echo = render(&reference);
            } else {
                echo.iter_mut().for_each(|v| *v *= factor);
            }
        }

        // Voice: laid into the voice stretches one after another, then
        // set to its talking level.
        let mut voice = vec![0.0f32; len];
        let needed: usize = voice_runs.iter().map(|(a, b)| b - a).sum();
        if needed > 0 {
            let mut source = match &self.voice {
                VoiceSource::Synthetic => synthetic_voice(self.seed, needed),
                VoiceSource::Recorded(samples) => samples.as_ref().clone(),
            };
            if let Some(hz) = self.voice_highpass_hz {
                source = highpass(&source, hz);
            }
            if let Some(pauses) = &self.voice_pauses {
                source = insert_pauses(&source, self.seed, pauses).samples;
            }
            if !source.is_empty() {
                let gate = gate(len, &voice_runs);
                let mut cursor = 0usize;
                for (start, end) in &voice_runs {
                    for i in *start..*end {
                        voice[i] = source[cursor % source.len()] * gate[i];
                        cursor += 1;
                    }
                }
            }
            if let Some(talking) = active_power(&voice) {
                let gain = (db_to_amp(self.voice_dbfs) / talking.sqrt()) as f32;
                voice.iter_mut().for_each(|v| *v *= gain);
            }
        }

        let mut noise = noise_floor(self.seed, len, self.noise_dbfs);

        // Clock drift: the microphone side is re-read with its own clock.
        // The three parts go through the same resampler, so they stay
        // aligned with each other; segment positions move with them; and
        // both sides are cut to the length they share.
        let mut len = len;
        if self.drift_ppm != 0.0 {
            echo = resample_ppm(&echo, self.drift_ppm);
            voice = resample_ppm(&voice, self.drift_ppm);
            noise = resample_ppm(&noise, self.drift_ppm);
            len = len.min(resampled_len(len, self.drift_ppm));
            for part in [&mut echo, &mut voice, &mut noise] {
                part.truncate(len);
            }
            reference.truncate(2 * len);
            for s in segments.iter_mut() {
                s.start = resampled_position(s.start, self.drift_ppm).min(len);
                s.end = resampled_position(s.end, self.drift_ppm).min(len);
            }
            segments.retain(|s| s.end > s.start);
        }

        let mic: Vec<f32> = (0..len).map(|i| echo[i] + voice[i] + noise[i]).collect();
        Scene { reference, mic, echo, voice, noise, segments }
    }
}

// The reference is kept just under full scale. Music at -12 dBFS RMS only
// touches the limiter on rare peaks.
const KNEE: f32 = 0.9;
const CEILING: f32 = 0.999;

/// Stretches of the timeline where `wanted` holds, neighbours merged.
fn runs(segments: &[Segment], wanted: impl Fn(SegmentKind) -> bool) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for s in segments.iter().filter(|s| wanted(s.kind)) {
        match out.last_mut() {
            Some(last) if last.1 == s.start => last.1 = s.end,
            _ => out.push((s.start, s.end)),
        }
    }
    out
}

/// 1 inside the runs, 0 outside, with a short fade inside each edge so
/// nothing clicks on or off.
fn gate(len: usize, runs: &[(usize, usize)]) -> Vec<f32> {
    let fade = EDGE_FADE_MS * FS / 1000.0;
    let mut g = vec![0.0f32; len];
    for (start, end) in runs {
        let run = end - start;
        for (i, v) in g[*start..*end].iter_mut().enumerate() {
            *v = (ramp(i as f64 / fade) * ramp((run - i) as f64 / fade)) as f32;
        }
    }
    g
}

/// Mean power of `x` over the runs. `None` if they are empty or silent.
fn power_over(x: &[f32], runs: &[(usize, usize)]) -> Option<f64> {
    let (mut sum, mut n) = (0.0f64, 0usize);
    for (start, end) in runs {
        for v in &x[(*start).min(x.len())..(*end).min(x.len())] {
            sum += (*v as f64) * (*v as f64);
            n += 1;
        }
    }
    (n > 0 && sum > 0.0).then(|| sum / n as f64)
}

/// The same for an interleaved stereo signal, both channels together.
fn stereo_power_over(x: &[f32], runs: &[(usize, usize)]) -> Option<f64> {
    let frames: Vec<(usize, usize)> = runs.iter().map(|(a, b)| (2 * a, 2 * b)).collect();
    power_over(x, &frames)
}

/// Scale the reference to its level over the music stretches, keeping it
/// under full scale. Limiting takes a hair off the level, so scale and
/// limit are repeated until they agree.
fn set_reference_level(reference: &mut [f32], music_runs: &[(usize, usize)], dbfs: f64) {
    for _ in 0..4 {
        let Some(p) = stereo_power_over(reference, music_runs) else {
            return;
        };
        let gain = (db_to_amp(dbfs) / p.sqrt()) as f32;
        reference.iter_mut().for_each(|v| *v *= gain);
        if reference.iter().all(|v| v.abs() <= KNEE) {
            return;
        }
        soft_limit(reference, KNEE, CEILING);
    }
}

/// The room's noise floor at a level: rumble below about 30 Hz carrying
/// nearly all the energy, plus a pink part 17 dB under it. This is what
/// the owner's room measures like (most of its noise is below 40 Hz).
pub fn noise_floor(seed: u64, len: usize, dbfs: f64) -> Vec<f32> {
    if len == 0 {
        return Vec::new();
    }
    let mut rng = Rng::derive(seed, 0x4015E);
    // Run the filters in before the first sample so the rumble is steady
    // from the start.
    let lead = SAMPLE_RATE;
    let mut rumble: Vec<f64> = (0..len + lead).map(|_| rng.gauss()).collect();
    lowpass4(&mut rumble, NOISE_RUMBLE_HZ);
    highpass4(&mut rumble, 5.0);
    let rumble = &rumble[lead..];
    let rumble_rms = (rumble.iter().map(|v| v * v).sum::<f64>() / len as f64).sqrt().max(f64::MIN_POSITIVE);
    let broadband = pink_noise(Rng::derive(seed, 0x4015F).next_u64(), len);
    let mix: Vec<f64> = rumble.iter().zip(&broadband).map(|(r, b)| r / rumble_rms + db_to_amp(NOISE_BROADBAND_DB) * *b as f64).collect();
    let rms = (mix.iter().map(|v| v * v).sum::<f64>() / len as f64).sqrt().max(f64::MIN_POSITIVE);
    let gain = db_to_amp(dbfs) / rms;
    mix.iter().map(|v| (v * gain) as f32).collect()
}

/// The levels a scene actually has, measured from its parts.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneLevels {
    /// Reference while music is scheduled, dBFS RMS over both channels.
    pub music_dbfs: Option<f64>,
    /// Echo at the microphone while music is scheduled, dBFS RMS.
    pub echo_dbfs: Option<f64>,
    /// Voice at the microphone while talking, dBFS RMS.
    pub voice_dbfs: Option<f64>,
    /// Noise floor over the whole scene, dBFS RMS.
    pub noise_dbfs: f64,
    /// Voice level minus echo level, dB.
    pub voice_to_echo_db: Option<f64>,
}

/// Measure a scene's levels. Music and echo are measured over the music
/// segments as scheduled; the voice over its voice-active time.
pub fn scene_levels(scene: &Scene) -> SceneLevels {
    let music_runs = runs(&scene.segments, |k| matches!(k, SegmentKind::MusicOnly | SegmentKind::DoubleTalk));
    let music_dbfs = stereo_power_over(&scene.reference, &music_runs).map(power_db);
    let echo_dbfs = power_over(&scene.echo, &music_runs).map(power_db);
    let voice_dbfs = active_power(&scene.voice).map(power_db);
    SceneLevels {
        music_dbfs,
        echo_dbfs,
        voice_dbfs,
        noise_dbfs: power_db(power(&scene.noise)),
        voice_to_echo_db: voice_dbfs.zip(echo_dbfs).map(|(v, e)| v - e),
    }
}

/// Per-sample mask of a scene: true while the talker is talking.
pub fn scene_voice_activity(scene: &Scene) -> Vec<bool> {
    voice_activity(&scene.voice)
}

/// Write a scene's signals as 32-bit float WAV files into `dir` (created
/// if missing) for listening: `reference.wav` (stereo), `mic.wav`,
/// `echo.wav`, `voice.wav`, `noise.wav`. Returns the paths written.
pub fn write_scene_wavs(scene: &Scene, dir: impl AsRef<Path>) -> Result<Vec<PathBuf>> {
    let dir = dir.as_ref();
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut written = Vec::new();
    let reference = Wav { sample_rate: SAMPLE_RATE as u32, channels: 2, samples: scene.reference.clone() };
    let path = dir.join("reference.wav");
    wav::write(&path, &reference, SampleFormat::Float32)?;
    written.push(path);
    for (name, part) in [("mic.wav", &scene.mic), ("echo.wav", &scene.echo), ("voice.wav", &scene.voice), ("noise.wav", &scene.noise)] {
        let path = dir.join(name);
        wav::write(&path, &Wav::mono(SAMPLE_RATE as u32, part.clone()), SampleFormat::Float32)?;
        written.push(path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::room::filt::Spectrum;
    use crate::bench::room::ir::LEFT_PINK_GAIN_DB;
    use crate::dsp::{Complex, fft, rms};
    use std::sync::OnceLock;

    /// The default scene, built once for all the tests that read it.
    fn default_scene() -> &'static Scene {
        static SCENE: OnceLock<Scene> = OnceLock::new();
        SCENE.get_or_init(|| SceneSpec::default().build())
    }

    fn dbfs(x: &[f32]) -> f64 {
        power_db(power(x))
    }

    fn secs(s: f64) -> usize {
        (s * FS).round() as usize
    }

    #[test]
    fn default_spec_is_the_documented_one() {
        let spec = SceneSpec::default();
        assert_eq!(spec.music, MusicKind::Mix);
        assert_eq!((spec.music_dbfs, spec.voice_dbfs, spec.noise_dbfs), (-12.0, -35.0, -57.0));
        assert_eq!((spec.echo_delay_ms, spec.room_gain_db, spec.drift_ppm), (20.0, 0.0, 0.0));
        assert!(spec.room_switch.is_none() && spec.voice_to_echo_db.is_none() && spec.voice_pauses.is_some());
        assert_eq!(spec.room, RoomIr::synthetic());
        let total: f64 = spec.timeline.iter().map(|(_, s)| s).sum();
        assert_eq!(total, 46.0);
        let moved = SceneSpec::synthetic_talker_moves(20.0);
        let switch = moved.room_switch.unwrap();
        assert_eq!((switch.at_s, switch.room), (20.0, RoomIr::synthetic_moved()));
        assert_eq!(SceneSpec::synthetic().with_drift_ppm(-50.0).drift_ppm, -50.0);
    }

    #[test]
    fn mic_is_the_sum_of_its_parts_and_lengths_agree() {
        let s = default_scene();
        assert_eq!(s.len(), 46 * SAMPLE_RATE);
        assert_eq!(s.reference.len(), 2 * s.mic.len());
        assert!(s.echo.len() == s.len() && s.voice.len() == s.len() && s.noise.len() == s.len());
        for i in 0..s.len() {
            assert!(s.mic[i] == s.echo[i] + s.voice[i] + s.noise[i], "sample {i}");
        }
        assert!(s.reference.iter().chain(&s.mic).all(|v| v.is_finite()));
    }

    #[test]
    fn segments_are_ordered_and_say_what_sounds() {
        let s = default_scene();
        let kinds: Vec<SegmentKind> = s.segments.iter().map(|g| g.kind).collect();
        assert_eq!(kinds, [SegmentKind::Silence, SegmentKind::MusicOnly, SegmentKind::DoubleTalk, SegmentKind::VoiceOnly, SegmentKind::MusicOnly]);
        // In order, touching, covering the scene.
        assert_eq!(s.segments[0].start, 0);
        assert_eq!(s.segments.last().unwrap().end, s.len());
        for pair in s.segments.windows(2) {
            assert!(pair[0].start < pair[0].end && pair[0].end == pair[1].start);
        }
        let levels = scene_levels(s);
        let echo_level = levels.echo_dbfs.unwrap();
        // The guard a consumer should keep inside each edge.
        let guard = secs(0.3);
        for seg in &s.segments {
            let (a, b) = (seg.start, seg.end);
            let (music, talk) = (matches!(seg.kind, SegmentKind::MusicOnly | SegmentKind::DoubleTalk), matches!(seg.kind, SegmentKind::VoiceOnly | SegmentKind::DoubleTalk));
            let reference = dbfs(&s.reference[2 * a..2 * b]);
            let echo = dbfs(&s.echo[a + guard..b - guard]);
            let voice = dbfs(&s.voice[a..b]);
            println!("{:?} {:.1}-{:.1} s: reference {reference:.1} dBFS, echo inside the guard {echo:.1} dBFS, voice {voice:.1} dBFS", seg.kind, a as f64 / FS, b as f64 / FS);
            if music {
                assert!((reference + 12.0).abs() < 3.0);
                assert!((echo - echo_level).abs() < 6.0, "echo should be present");
            } else {
                // Speakers silent: the reference is exactly zero, and past
                // the guard the echo tail is at least 30 dB down.
                assert!(s.reference[2 * a..2 * b].iter().all(|v| *v == 0.0));
                assert!(echo < echo_level - 30.0);
            }
            if talk {
                assert!(voice > -50.0);
            } else {
                assert!(s.voice[a..b].iter().all(|v| *v == 0.0));
            }
        }
        // Before any music has played the echo is nothing at all.
        assert!(dbfs(&s.echo[..s.segments[0].end]) < -150.0);
        // Music fades in and out at its edges instead of clicking.
        let (on, off) = (s.segments[1].start, s.segments[2].end);
        assert!(s.reference[2 * on].abs() < 1e-3 && s.reference[2 * off - 1].abs() < 1e-3);
        let seam = s.segments[1].end;
        assert!(rms(&s.reference[2 * seam - 200..2 * seam + 200]) > 1e-3, "music must run on from music-only into double talk");
        assert_eq!(s.segments_of(SegmentKind::MusicOnly).count(), 2);
    }

    #[test]
    fn levels_are_the_calibrated_defaults() {
        let s = default_scene();
        let levels = scene_levels(s);
        println!("{levels:?}");
        // Music in the reference: -12 dBFS RMS, under full scale.
        assert!((levels.music_dbfs.unwrap() + 12.0).abs() < 0.5);
        let peak = s.reference.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        println!("reference peak {:.2} dBFS", 20.0 * peak.log10());
        assert!(peak < 1.0);
        // Voice: -35 dBFS over the time the talker is talking, measured
        // here from the activity mask.
        let mask = scene_voice_activity(s);
        let talking: Vec<f32> = s.voice.iter().zip(&mask).filter(|(_, m)| **m).map(|(v, _)| *v).collect();
        let voice = dbfs(&talking);
        println!("voice while talking {voice:.2} dBFS over {:.1} s", talking.len() as f64 / FS);
        assert!((voice + 35.0).abs() < 0.5);
        assert!((levels.voice_dbfs.unwrap() - voice).abs() < 0.01);
        // Noise: -57 dBFS in all, most of it below 40 Hz, the rest 15 to
        // 20 dB under the rumble.
        let noise = dbfs(&s.noise);
        let spectrum = Spectrum::of(&s.noise, 1 << 16);
        let low = spectrum.band(0.0, 40.0) / spectrum.total();
        let rest = power_db(spectrum.band(40.0, 24_000.0) / spectrum.band(0.0, 40.0));
        println!("noise {noise:.2} dBFS, {:.1}% below 40 Hz, the rest {rest:.1} dB under it", 100.0 * low);
        assert!((noise + 57.0).abs() < 0.5);
        assert!(low > 0.9);
        assert!((-21.0..=-14.0).contains(&rest));
        // The echo follows from music and room. The default mix is bass
        // heavy and the room returns bass best, so it comes back a few dB
        // hotter than pink noise would (-31 dBFS from the left speaker).
        let (echo, ratio) = (levels.echo_dbfs.unwrap(), levels.voice_to_echo_db.unwrap());
        println!("echo while music plays {echo:.2} dBFS, voice against echo {ratio:+.2} dB");
        assert!((-30.0..=-24.0).contains(&echo));
        assert!((ratio - (-35.0 - echo)).abs() < 0.01 && (-11.0..=-5.0).contains(&ratio));
    }

    #[test]
    fn pink_noise_from_the_left_speaker_reads_19_db_down() {
        // The owner's measurement, replayed: pink noise at -12 dBFS RMS on
        // the left speaker only reads about -31 dBFS at the microphone.
        let frames = 12 * SAMPLE_RATE;
        let mut pink = pink_noise(8, frames);
        pink.iter_mut().for_each(|v| *v *= db_to_amp(-12.0) as f32);
        let mut reference = vec![0.0f32; 2 * frames];
        for (frame, p) in reference.chunks_exact_mut(2).zip(&pink) {
            frame[0] = *p;
        }
        let echo = RoomIr::synthetic().echo(&reference);
        // Leave out the first second while the room fills.
        let (played, heard) = (dbfs(&pink[SAMPLE_RATE..]), dbfs(&echo[SAMPLE_RATE..]));
        println!("pink at {played:.2} dBFS on the left speaker reads {heard:.2} dBFS at the microphone");
        assert!((heard - (played + LEFT_PINK_GAIN_DB)).abs() < 0.5);
        assert!((heard + 31.0).abs() < 0.5);
    }

    /// The impulse response that takes `reference` to `echo`, estimated by
    /// dividing their spectra; returns its first `lags` samples.
    fn estimate_path(reference: &[f32], echo: &[f32], lags: usize) -> Vec<f64> {
        let n = crate::dsp::next_pow2(reference.len());
        let (r, e) = (crate::dsp::rfft(reference, n), crate::dsp::rfft(echo, n));
        let floor = r.iter().map(|c| c.0 * c.0 + c.1 * c.1).sum::<f64>() / n as f64 * 1e-3;
        let mut h: Vec<Complex> = r.iter().zip(&e).map(|(r, e)| {
            let d = r.0 * r.0 + r.1 * r.1 + floor;
            ((e.0 * r.0 + e.1 * r.1) / d, (e.1 * r.0 - e.0 * r.1) / d)
        }).collect();
        fft(&mut h, true);
        h[..lags].iter().map(|c| c.0).collect()
    }

    #[test]
    fn echo_is_causal_and_arrives_after_the_stated_delay() {
        for delay_ms in [20.0, 35.0, 0.0] {
            let spec = SceneSpec { echo_delay_ms: delay_ms, ..SceneSpec::synthetic().with_music(MusicKind::Pink, 0.0).with_timeline(&[(SegmentKind::Silence, 0.5), (SegmentKind::MusicOnly, 4.0)]) };
            let s = spec.build();
            let mono: Vec<f32> = s.reference.iter().step_by(2).copied().collect();
            let path = estimate_path(&mono, &s.echo, 4800);
            let peak = (0..path.len()).max_by(|a, b| path[*a].abs().partial_cmp(&path[*b].abs()).unwrap()).unwrap();
            let want = secs(delay_ms / 1000.0);
            // Next to nothing of the estimated path comes before the direct
            // sound (what is there is the estimate's own noise).
            let early: f64 = path[..peak.saturating_sub(3)].iter().map(|v| v * v).sum();
            let all: f64 = path.iter().map(|v| v * v).sum();
            println!("echo delay {delay_ms} ms: direct sound found at sample {peak} (wanted {want}), path energy before it {:.1} dB", power_db(early / all));
            assert!(peak.abs_diff(want) <= 1);
            assert!(early / all < 1e-2);
            // And the echo itself is silent until the music has started
            // and the delay has passed.
            let first_sound = secs(0.5) + want;
            assert!(dbfs(&s.echo[..first_sound.saturating_sub(2)]) < -150.0);
            assert!(dbfs(&s.echo[first_sound..first_sound + 4800]) > -60.0);
        }
    }

    #[test]
    fn room_switch_changes_the_echo_path_after_the_switch_and_not_before() {
        let base = SceneSpec::synthetic().with_music(MusicKind::Pink, 0.4).with_timeline(&[(SegmentKind::MusicOnly, 6.0)]);
        let seated = base.build();
        let switched = SceneSpec { room_switch: Some(RoomSwitch { room: RoomIr::synthetic_moved(), at_s: 3.0 }), ..base.clone() }.build();
        let empty = SceneSpec { room: RoomIr::synthetic_moved(), ..base.clone() }.build();
        let (at, fade) = (secs(3.0), secs(ROOM_SWITCH_FADE_MS / 1000.0));
        // Same reference throughout: only the path changes.
        assert_eq!(seated.reference, switched.reference);
        // Before the switch: the seated room's echo, bit for bit.
        assert_eq!(seated.echo[..at], switched.echo[..at]);
        // After the cross-fade: the empty room's echo.
        let after = at + fade;
        let worst = switched.echo[after..].iter().zip(&empty.echo[after..]).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(worst < 1e-6, "after the switch the echo should be the second room's");
        // And that is a different echo: what a filter adapted to the
        // seated room would leave behind is as large as the echo itself.
        let left_over: Vec<f32> = switched.echo[after..].iter().zip(&seated.echo[after..]).map(|(a, b)| a - b).collect();
        let change = dbfs(&left_over) - dbfs(&seated.echo[after..]);
        let during: Vec<f32> = switched.echo[at..after].iter().zip(&seated.echo[at..after]).map(|(a, b)| a - b).collect();
        println!("echo change after the talker moves: {change:+.1} dB against the echo; during the {ROOM_SWITCH_FADE_MS} ms fade {:+.1} dB", dbfs(&during) - dbfs(&seated.echo[at..after]));
        assert!(change > -6.0);
        // The path estimated from each half is the room of that half.
        let mono = |s: &Scene, from: usize, to: usize| -> Vec<f32> { s.reference[2 * from..2 * to].chunks_exact(2).map(|f| 0.5 * (f[0] + f[1])).collect() };
        let before = estimate_path(&mono(&switched, 0, at), &switched.echo[..at], 2400);
        let later = estimate_path(&mono(&switched, after, switched.len()), &switched.echo[after..], 2400);
        let differ: f64 = before.iter().zip(&later).map(|(a, b)| (a - b).powi(2)).sum::<f64>() / before.iter().map(|a| a * a).sum::<f64>();
        println!("estimated path before against after the switch: difference {:.1} dB", power_db(differ));
        assert!(differ > 0.05);
    }

    /// Lag (in samples, fractional) by which `b` trails `a`, from the peak
    /// of their cross-correlation over +-`max_lag`.
    fn lag_between(a: &[f32], b: &[f32], max_lag: isize) -> f64 {
        let n = a.len().min(b.len()) as isize;
        let corr = |lag: isize| -> f64 {
            let (lo, hi) = (max_lag, n - max_lag);
            (lo..hi).map(|i| a[i as usize] as f64 * b[(i + lag) as usize] as f64).sum()
        };
        let values: Vec<f64> = (-max_lag + 1..max_lag).map(corr).collect();
        let k = (1..values.len() - 1).max_by(|x, y| values[*x].partial_cmp(&values[*y]).unwrap()).unwrap();
        // Parabola through the peak and its neighbours.
        let (l, c, r) = (values[k - 1], values[k], values[k + 1]);
        (k as isize - max_lag + 1) as f64 + 0.5 * (l - r) / (l - 2.0 * c + r)
    }

    #[test]
    fn drift_moves_the_microphone_side_and_keeps_it_together() {
        let base = SceneSpec::synthetic().with_music(MusicKind::Pink, 0.0).with_timeline(&[(SegmentKind::MusicOnly, 6.0), (SegmentKind::DoubleTalk, 4.5), (SegmentKind::Silence, 0.5)]);
        let still = base.build();
        let n = still.len();
        // 0 ppm is the plain scene, bit for bit.
        assert_eq!(base.clone().with_drift_ppm(0.0).build().mic, still.mic);
        for ppm in [100.0, -100.0] {
            let s = base.clone().with_drift_ppm(ppm).build();
            // Lengths: both sides cut to what they share.
            let want_len = n.min(resampled_len(n, ppm));
            assert_eq!(s.len(), want_len);
            assert_eq!(s.reference.len(), 2 * s.mic.len());
            assert!(s.echo.len() == want_len && s.voice.len() == want_len && s.noise.len() == want_len);
            assert_eq!(s.reference[..], still.reference[..2 * want_len]);
            // Still the exact sum of its parts.
            assert!((0..want_len).all(|i| s.mic[i] == s.echo[i] + s.voice[i] + s.noise[i]));
            // Segment edges moved with the audio.
            assert_eq!(s.segments.len(), 3);
            assert_eq!(s.segments[0].end, resampled_position(secs(6.0), ppm));
            assert_eq!(s.segments[1].start, s.segments[0].end);
            assert_eq!(s.segments.last().unwrap().end, want_len.min(resampled_position(n, ppm)));
            // Each part trails (or leads) by time * ppm. Windows of 0.4 s
            // around 2 s and 9 s; echo and voice move together.
            for (name, part, reference, at_s) in [("echo", &s.echo, &still.echo, 2.0), ("echo", &s.echo, &still.echo, 9.0), ("voice", &s.voice, &still.voice, 7.0)] {
                let (a, b) = (secs(at_s), secs(at_s + 0.4));
                let lag = lag_between(&reference[a..b], &part[a..b], 100);
                let want = (at_s + 0.2) * FS * ppm * 1e-6;
                println!("{ppm:+.0} ppm: {name} at {:.1} s is {lag:+.2} samples late (expected {want:+.2})", at_s + 0.2);
                assert!((lag - want).abs() < 0.5);
            }
            // Levels survive.
            let (before, after) = (scene_levels(&still), scene_levels(&s));
            assert!((before.echo_dbfs.unwrap() - after.echo_dbfs.unwrap()).abs() < 0.1);
            assert!((before.voice_dbfs.unwrap() - after.voice_dbfs.unwrap()).abs() < 0.1);
            assert!((before.noise_dbfs - after.noise_dbfs).abs() < 0.1);
        }
    }

    #[test]
    fn same_spec_same_scene_and_seeds_differ() {
        let spec = SceneSpec::synthetic().with_timeline(&[(SegmentKind::MusicOnly, 2.0), (SegmentKind::DoubleTalk, 3.0)]);
        let (a, b, c) = (spec.build(), spec.build(), spec.clone().with_seed(2).build());
        assert!(a.reference == b.reference && a.mic == b.mic && a.voice == b.voice && a.noise == b.noise && a.segments == b.segments);
        assert!(a.reference != c.reference && a.voice != c.voice && a.noise != c.noise);
        // An empty timeline is an empty scene, not a panic.
        let empty = spec.with_timeline(&[]).build();
        assert!(empty.is_empty() && empty.reference.is_empty() && empty.segments.is_empty());
    }

    #[test]
    fn voice_to_echo_ratio_moves_the_music_and_leaves_the_voice() {
        let timeline = [(SegmentKind::MusicOnly, 3.0), (SegmentKind::DoubleTalk, 6.0)];
        let plain = scene_levels(&SceneSpec::synthetic().with_timeline(&timeline).build());
        let quiet = scene_levels(&SceneSpec::synthetic().with_timeline(&timeline).with_voice_to_echo_db(2.0).build());
        println!("default: music {:.2}, echo {:.2}, voice {:.2} dBFS, voice to echo {:+.2} dB", plain.music_dbfs.unwrap(), plain.echo_dbfs.unwrap(), plain.voice_dbfs.unwrap(), plain.voice_to_echo_db.unwrap());
        println!("forced +2 dB: music {:.2}, echo {:.2}, voice {:.2} dBFS, voice to echo {:+.2} dB", quiet.music_dbfs.unwrap(), quiet.echo_dbfs.unwrap(), quiet.voice_dbfs.unwrap(), quiet.voice_to_echo_db.unwrap());
        assert!((quiet.voice_to_echo_db.unwrap() - 2.0).abs() < 0.5);
        assert!((quiet.voice_dbfs.unwrap() + 35.0).abs() < 0.5 && (plain.voice_dbfs.unwrap() + 35.0).abs() < 0.5);
        // The music moved by as much as the echo did.
        let moved = quiet.music_dbfs.unwrap() - plain.music_dbfs.unwrap();
        assert!((moved - (quiet.echo_dbfs.unwrap() - plain.echo_dbfs.unwrap())).abs() < 0.05);
        assert!(moved < -2.0);
        // Setting the music level directly: the echo follows dB for dB.
        let softer = scene_levels(&SceneSpec::synthetic().with_timeline(&timeline).with_music_dbfs(-18.0).build());
        println!("music at -18 dBFS: echo {:.2} dBFS, voice to echo {:+.2} dB", softer.echo_dbfs.unwrap(), softer.voice_to_echo_db.unwrap());
        assert!((softer.music_dbfs.unwrap() + 18.0).abs() < 0.5);
        assert!((softer.echo_dbfs.unwrap() - plain.echo_dbfs.unwrap() + 6.0).abs() < 0.1);
        // Pink noise as the music, both speakers: the echo is the owner's
        // -31 dBFS "and a little more", the voice 4 to 6 dB under it.
        let pink = scene_levels(&SceneSpec::synthetic().with_music(MusicKind::Pink, DEFAULT_STEREO_WIDTH).with_timeline(&timeline).build());
        println!("pink noise as music: echo {:.2} dBFS, voice to echo {:+.2} dB", pink.echo_dbfs.unwrap(), pink.voice_to_echo_db.unwrap());
        assert!((-31.5..=-29.0).contains(&pink.echo_dbfs.unwrap()));
        assert!((-6.0..=-3.5).contains(&pink.voice_to_echo_db.unwrap()));
        // A ratio that needs more than full scale: the reference is held
        // under it and the scene still adds up.
        let loud = SceneSpec::synthetic().with_timeline(&[(SegmentKind::MusicOnly, 2.0)]).with_voice_to_echo_db(-25.0).build();
        assert!(loud.reference.iter().all(|v| v.abs() < 1.0));
        assert!((0..loud.len()).all(|i| loud.mic[i] == loud.echo[i] + loud.voice[i] + loud.noise[i]));
    }

    /// Runs of exact zeros in `x[a..b]` that last at least `min` samples.
    fn silences(x: &[f32], a: usize, b: usize, min: usize) -> Vec<usize> {
        let (mut out, mut run) = (Vec::new(), 0usize);
        for v in &x[a..b] {
            if *v == 0.0 {
                run += 1;
            } else {
                if run >= min {
                    out.push(run);
                }
                run = 0;
            }
        }
        if run >= min {
            out.push(run);
        }
        out
    }

    #[test]
    fn long_pauses_are_inserted_into_the_talking() {
        // The default scene has 20 s of talker's turn (double talk, then
        // voice only): one pause of 2 to 3 s falls inside it.
        let s = default_scene();
        let (a, b) = (s.segments[2].start, s.segments[3].end);
        let long = silences(&s.voice, a, b, 2 * SAMPLE_RATE);
        println!("pauses of 2 s or more in the talker's turn: {:.2?} s", long.iter().map(|n| *n as f64 / FS).collect::<Vec<_>>());
        assert!(!long.is_empty() && long.len() <= 2);
        // Not counted as talking: 200 ms after the last word at most.
        let mask = scene_voice_activity(s);
        let active = mask[a..b].iter().filter(|m| **m).count() as f64 / FS;
        println!("talking for {active:.1} s of the 20 s turn");
        assert!(active < 18.0 && active > 10.0);
        // Without pauses the same voice only has its own short gaps.
        let plain = SceneSpec { voice_pauses: None, ..SceneSpec::synthetic().with_timeline(&[(SegmentKind::VoiceOnly, 14.0)]) }.build();
        assert!(silences(&plain.voice, 0, plain.len(), 2 * SAMPLE_RATE).is_empty());
        assert!(!silences(&plain.voice, 0, plain.len(), SAMPLE_RATE / 4).is_empty());
    }

    #[test]
    fn scene_wavs_are_written_outside_the_repo_and_read_back() {
        let scene = SceneSpec::synthetic().with_timeline(&[(SegmentKind::MusicOnly, 0.5), (SegmentKind::DoubleTalk, 1.0)]).build();
        let dir = std::env::temp_dir().join(format!("rust-aec-room-scene-{}", std::process::id()));
        let written = write_scene_wavs(&scene, &dir).unwrap();
        assert_eq!(written.len(), 5);
        let reference = wav::read(dir.join("reference.wav")).unwrap();
        assert_eq!((reference.sample_rate, reference.channels), (48_000, 2));
        assert_eq!(reference.samples, scene.reference);
        for (name, part) in [("mic.wav", &scene.mic), ("echo.wav", &scene.echo), ("voice.wav", &scene.voice), ("noise.wav", &scene.noise)] {
            let file = wav::read(dir.join(name)).unwrap();
            assert_eq!(file.channels, 1);
            assert_eq!(&file.samples, part);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // The tests below use the private room and voice. They print nothing
    // measured from them: only that they passed or were skipped.

    #[test]
    fn private_scene_builds_with_the_same_levels() {
        let Some(spec) = SceneSpec::private() else {
            println!("skipped: no private room and voice on this machine");
            return;
        };
        assert!(matches!(spec.voice, VoiceSource::Recorded(_)) && spec.voice_highpass_hz == Some(PRIVATE_VOICE_HIGHPASS_HZ));
        let s = spec.with_timeline(&[(SegmentKind::Silence, 0.5), (SegmentKind::MusicOnly, 3.0), (SegmentKind::DoubleTalk, 14.0), (SegmentKind::VoiceOnly, 3.0)]).build();
        assert_eq!(s.reference.len(), 2 * s.mic.len());
        assert!((0..s.len()).all(|i| s.mic[i] == s.echo[i] + s.voice[i] + s.noise[i]));
        let levels = scene_levels(&s);
        assert!((levels.music_dbfs.unwrap() + 12.0).abs() < 0.5);
        assert!((levels.voice_dbfs.unwrap() + 35.0).abs() < 0.5);
        assert!((levels.noise_dbfs + 57.0).abs() < 0.5);
        assert!(levels.echo_dbfs.is_some());
        // A long pause was found and inserted in 17 s of his talking.
        let (a, b) = (s.segments[2].start, s.segments[3].end);
        assert!(!silences(&s.voice, a, b, 2 * SAMPLE_RATE).is_empty(), "no pause inserted into the private voice");
        // Pink noise at -12 dBFS on the left speaker reads -31 dBFS.
        let frames = 8 * SAMPLE_RATE;
        let mut reference = vec![0.0f32; 2 * frames];
        for (frame, p) in reference.chunks_exact_mut(2).zip(pink_noise(8, frames)) {
            frame[0] = p * db_to_amp(-12.0) as f32;
        }
        let heard = dbfs(&RoomIr::private().unwrap().echo(&reference)[2 * SAMPLE_RATE..]);
        assert!((heard + 31.0).abs() < 0.5, "private left path is not at the calibrated gain");
        println!("private scene: built, levels as calibrated");
    }

    #[test]
    fn private_talker_moves_scene_switches_rooms() {
        let Some(spec) = SceneSpec::private_talker_moves(2.0) else {
            println!("skipped: no private room and voice on this machine");
            return;
        };
        assert_eq!(spec.stereo_width, 0.0);
        let spec = spec.with_timeline(&[(SegmentKind::MusicOnly, 5.0)]);
        let switched = spec.build();
        let seated = SceneSpec { room_switch: None, ..spec.clone() }.build();
        // Mono-fed pair: both reference channels are the same signal.
        assert!(switched.reference.chunks_exact(2).all(|f| f[0] == f[1]));
        let at = secs(2.0);
        assert_eq!(switched.echo[..at], seated.echo[..at]);
        let after = at + secs(ROOM_SWITCH_FADE_MS / 1000.0);
        let left_over: Vec<f32> = switched.echo[after..].iter().zip(&seated.echo[after..]).map(|(a, b)| a - b).collect();
        assert!(dbfs(&left_over) - dbfs(&seated.echo[after..]) > -20.0, "the empty-seat room should give a different echo");
        println!("private talker-moves scene: built, echo path changes at the switch");
    }
}
