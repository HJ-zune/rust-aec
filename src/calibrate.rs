// Calibrate: find the best settings for one room from two short recordings.
//
// The person cannot be played through the speakers, and does not have to
// be. Sound adds up at the microphone, so two takes made on the real setup
// can be added in software, and then every part of the sum is known:
//
//   music take   their music playing, they stay silent: the echo, with their
//                room, their speakers and their clocks in it
//   voice take   speakers silent, they talk: the voice at its real level
//
// From the two a bench scene is built (music alone, then music and voice,
// then voice alone), every candidate setting is run through the same
// per-frame pipeline as the live engine, the meter scores each run, and one
// setting is picked by a rule that is printed with the result.
//
// Everything here is platform-neutral. The live engine only fills a
// `Recorder`; `rust-aec-bench calibrate` runs the same analysis on files.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::aec::{FRAME_SIZE, REF_CHANNELS, REF_CUSHION, SAMPLE_RATE};
use crate::bench::room::{PauseSpec, active_level_db, insert_pauses, voice_activity};
use crate::bench::sweep::{self, Case, Row};
use crate::bench::{Scene, Segment, SegmentKind};
use crate::config::{Suppression, Tuning};
use crate::dsp::{self, power_db};
use crate::settings_menu::describe;
use crate::wav::{self, SampleFormat, Wav};

/// Seconds asked for in the two steps of the guided flow.
pub const MUSIC_SECONDS: f64 = 40.0;
pub const VOICE_SECONDS: f64 = 20.0;

/// Shortest takes the analysis accepts.
const MIN_MUSIC_S: f64 = 15.0;
const MIN_VOICE_S: f64 = 5.0;

/// Folder next to the executable that holds the last calibration: the four
/// WAV files of the two takes and `report.txt`.
pub const FOLDER: &str = "calibration";
pub const REPORT_FILE: &str = "report.txt";

/// The words of the guided flow. Kept here, away from the Win32 code that
/// shows them, so they are read and checked like any other text.
pub mod text {
    pub const TITLE: &str = "rust-aec: Calibrate";

    pub const STEP_MUSIC: &str = "\
Step 1 of 2: music

Play the music you usually play, at your usual volume, and stay quiet.

Press OK and keep it playing for 40 seconds. The next message appears when the recording is done.

Calibrate records your speakers and your microphone to find the best settings for this room. The recordings stay on this computer, in the \"calibration\" folder next to rust-aec.";

    pub const STEP_VOICE: &str = "\
Step 2 of 2: your voice

Pause the music so the speakers are silent.

Press OK, then talk for 20 seconds in your usual voice, from where you usually sit. Read anything aloud.";

    pub const WORKING: &str = "\
Both recordings are done. You can play your music again.

rust-aec is now trying 30 settings on them, which takes up to a minute. Press OK: the result appears in a new message when it is ready.";

    pub const APPLY_QUESTION: &str = "Use the best setting now?";

    pub const KEPT: &str = "The settings were left as they are.";

    pub const SAVED_NOTE: &str = "The full table is in calibration\\report.txt next to rust-aec.";

    pub const ALREADY_RUNNING: &str = "A calibration is already running.";

    /// Shown when a recording could not be made.
    pub fn failed(reason: &str) -> String {
        format!(
            "Calibrate could not finish: {reason}.\n\nCheck that a microphone and speakers are selected in the \
             rust-aec menu, then try again."
        )
    }
}

/// One recording of what the live engine saw.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Take {
    /// The reference as the canceller was given it: interleaved stereo,
    /// after alignment (`AecProcessor::last_reference_frame`).
    pub reference: Vec<f32>,
    /// The microphone before the canceller.
    pub mic: Vec<f32>,
}

impl Take {
    pub fn seconds(&self) -> f64 {
        self.mic.len() as f64 / SAMPLE_RATE as f64
    }
}

/// Collects frames from the engine until a take is full.
#[derive(Debug)]
pub struct Recorder {
    take: Take,
    want: usize,
}

impl Recorder {
    /// A recorder for `seconds` of audio (kept between 0.1 s and 3 minutes).
    pub fn new(seconds: f64) -> Self {
        let seconds = if seconds.is_finite() { seconds.clamp(0.1, 180.0) } else { 0.1 };
        let frames = (seconds * SAMPLE_RATE as f64 / FRAME_SIZE as f64).ceil() as usize;
        let want = frames * FRAME_SIZE;
        Self {
            take: Take { reference: Vec::with_capacity(want * REF_CHANNELS), mic: Vec::with_capacity(want) },
            want,
        }
    }

    /// Add one frame pair. Returns true once the take is full; further
    /// frames are ignored.
    pub fn push(&mut self, reference_frame: &[f32], mic_frame: &[f32]) -> bool {
        if !self.done() {
            self.take.reference.extend_from_slice(reference_frame);
            self.take.mic.extend_from_slice(mic_frame);
        }
        self.done()
    }

    pub fn done(&self) -> bool {
        self.take.mic.len() >= self.want
    }

    /// How full the take is, 0 to 1.
    pub fn fraction(&self) -> f64 {
        (self.take.mic.len() as f64 / self.want.max(1) as f64).min(1.0)
    }

    pub fn finish(self) -> Take {
        self.take
    }
}

/// Levels found in the takes, in dBFS RMS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levels {
    /// The music in the reference.
    pub music_dbfs: f64,
    /// The music as it arrives at the microphone.
    pub echo_dbfs: f64,
    /// The voice while talking.
    pub voice_dbfs: f64,
    /// The room with nothing playing and nobody talking (pauses of the
    /// voice take), when it had pauses.
    pub quiet_dbfs: Option<f64>,
    /// Loudest microphone sample in either take, 0 to 1.
    pub mic_peak: f32,
}

impl Levels {
    pub fn voice_to_echo_db(&self) -> f64 {
        self.voice_dbfs - self.echo_dbfs
    }
}

/// Where the echo sits in time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    /// The echo's strongest arrival at the microphone, in ms after the
    /// reference the canceller is given. Negative: the echo is early.
    pub lag_ms: f64,
    /// The delay the canceller's filter has to bridge with the microphone
    /// delay in use: `lag_ms + mic_delay_ms`. It must stay above zero.
    pub path_ms: f64,
    /// A larger `mic_delay_ms`, when the one in use leaves too little room.
    pub suggested_mic_delay_ms: Option<usize>,
}

/// What the meter found for one setting, reduced to what the pick uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measured {
    pub tuning: Tuning,
    /// Music removed with nobody talking, dB.
    pub music_db: Option<f64>,
    /// Music removed in the gaps of speech, dB.
    pub gap_db: Option<f64>,
    /// Music removed while talking (cautious figure), dB.
    pub talk_db: Option<f64>,
    /// Voice kept, dB (0 is all of it), overall and above 1.3 kHz.
    pub voice_kept_db: Option<f64>,
    pub voice_kept_high_db: Option<f64>,
    /// Share of the voice cut by more than 10 dB, 0 to 1.
    pub voice_dropped: Option<f64>,
    /// How much more the leftover music moves in the gaps of speech than
    /// with nobody talking, dB. Zero or less: no pumping.
    pub pumping_db: Option<f64>,
    /// Seconds until the removal settled.
    pub settle_s: Option<f64>,
}

impl Measured {
    pub fn from_row(row: &Row) -> Self {
        let s = &row.score;
        Self {
            tuning: row.case.tuning,
            music_db: s.echo_removed_band_db,
            gap_db: s.talk_gap_echo_removed_db,
            talk_db: s.doubletalk_echo_removed_db,
            voice_kept_db: s.voice_kept_db,
            voice_kept_high_db: s.voice_kept_high_db,
            voice_dropped: s.voice_dropped_share,
            pumping_db: match (s.talk_gap_wobble_db, s.music_wobble_db) {
                (Some(gap), Some(music)) => Some(gap - music),
                _ => None,
            },
            settle_s: s.convergence_s,
        }
    }

    /// Music removed around speech: in its gaps when there were gaps, else
    /// the cautious figure for the talking itself.
    pub fn around_speech_db(&self) -> Option<f64> {
        self.gap_db.or(self.talk_db)
    }
}

/// A measured setting with its verdict.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ranked {
    pub measured: Measured,
    /// False when the setting damages the voice too much to be considered
    /// (rule 3).
    pub voice_ok: bool,
    /// What the setting costs the voice, in dB of score (rule 2).
    pub voice_cost_db: f64,
    /// Music removed less the voice cost and any pumping, in dB; higher is
    /// better. `None` when the run gave nothing to score.
    pub score: Option<f64>,
}

/// The pick's weights and limits, stated in the report.
pub const DROPPED_LIMIT: f64 = 0.15;
pub const DULL_LIMIT_DB: f64 = 6.0;
pub const TIE_DB: f64 = 1.0;

pub const RULE: &str = "\
How the best setting is chosen:
  1. Music removed: the average of the figure with nobody talking and the
     figure around your speech, in dB.
  2. Less what it costs your voice: 1 dB for every point of your voice it
     cuts beyond the gentlest setting, 1 dB for every dB it dulls the upper
     part of your voice beyond the best setting, and any pumping (leftover
     music that moves more around speech than without it).
  3. A setting is out, however much music it removes, if it cuts more than
     15 points beyond the gentlest setting or dulls the upper voice by more
     than 6 dB.
  4. Simpler wins a tie. Among settings within 1 dB of the best score, the
     shortest filter is taken, then mono before stereo, then Balanced before
     Cleanest voice before Least music.";

fn suppression_order(s: Suppression) -> u8 {
    match s {
        Suppression::Light => 0,
        Suppression::Minimal => 1,
        Suppression::Stock => 2,
        Suppression::Off => 3,
    }
}

/// Judge and sort measured settings: settings that stay in (rule 3) first,
/// best score first.
pub fn rank(measured: &[Measured]) -> Vec<Ranked> {
    let least_dropped = measured.iter().filter_map(|m| m.voice_dropped).fold(f64::INFINITY, f64::min);
    let best_kept = measured.iter().filter_map(|m| m.voice_kept_db).fold(f64::NEG_INFINITY, f64::max);
    let best_high = measured.iter().filter_map(|m| m.voice_kept_high_db).fold(f64::NEG_INFINITY, f64::max);

    let mut ranked: Vec<Ranked> = measured
        .iter()
        .map(|m| {
            // Points of the voice cut beyond the gentlest setting. Where the
            // cut share could not be judged (leftover music louder than the
            // voice), each dB of voice lost beyond the best stands in for
            // five points.
            let cut_points = match (m.voice_dropped, m.voice_kept_db) {
                (Some(d), _) => (d - least_dropped).max(0.0) * 100.0,
                (None, Some(k)) => (best_kept - k).max(0.0) * 5.0,
                (None, None) => f64::INFINITY,
            };
            let dull_db = m.voice_kept_high_db.map_or(0.0, |k| (best_high - k).max(0.0));
            let voice_cost_db = cut_points + dull_db;
            let parts: Vec<f64> = [m.music_db, m.around_speech_db()].into_iter().flatten().collect();
            let score = (!parts.is_empty() && voice_cost_db.is_finite()).then(|| {
                parts.iter().sum::<f64>() / parts.len() as f64 - voice_cost_db - m.pumping_db.unwrap_or(0.0).max(0.0)
            });
            let voice_ok = cut_points <= DROPPED_LIMIT * 100.0 && dull_db <= DULL_LIMIT_DB;
            Ranked { measured: *m, voice_ok, voice_cost_db, score }
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.voice_ok
            .cmp(&a.voice_ok)
            .then(b.score.unwrap_or(f64::NEG_INFINITY).total_cmp(&a.score.unwrap_or(f64::NEG_INFINITY)))
    });
    ranked
}

/// The setting to use, from a ranked list (rule 4: simpler wins a tie).
pub fn pick(ranked: &[Ranked]) -> Option<Ranked> {
    let passing: Vec<&Ranked> = ranked.iter().filter(|r| r.voice_ok && r.score.is_some()).collect();
    let best = passing.iter().filter_map(|r| r.score).fold(f64::NEG_INFINITY, f64::max);
    passing
        .into_iter()
        .filter(|r| r.score.is_some_and(|s| s >= best - TIE_DB))
        .min_by_key(|r| {
            let t = r.measured.tuning;
            (t.filter_blocks, t.stereo_reference, suppression_order(t.suppression))
        })
        .copied()
}

/// The settings calibrate tries: the three everyday suppression levels,
/// five filter lengths, mono and stereo reference, with the microphone
/// delay in use. The setting in use is always among them.
pub fn candidates(current: Tuning) -> Vec<Tuning> {
    let mut out = Vec::new();
    for suppression in [Suppression::Light, Suppression::Minimal, Suppression::Stock] {
        for filter_blocks in crate::settings_menu::FILTER_BLOCKS {
            for stereo_reference in [false, true] {
                out.push(Tuning { suppression, filter_blocks, stereo_reference, ..current });
            }
        }
    }
    if !out.contains(&current) {
        out.push(current);
    }
    out
}

fn rms_dbfs(x: &[f32]) -> f64 {
    power_db(dsp::power(x))
}

fn fade_out(x: &mut [f32], channels: usize) {
    // 20 ms, so the cut at the end of the music take does not click.
    let frames = (SAMPLE_RATE / 50).min(x.len() / channels);
    let start = x.len() - frames * channels;
    for i in 0..frames {
        let g = 1.0 - (i + 1) as f32 / frames as f32;
        for c in 0..channels {
            x[start + i * channels + c] *= g;
        }
    }
}

/// When the echo's strongest arrival reaches the microphone, in samples
/// after the reference (negative: before). `None` when the two do not
/// correlate clearly.
pub fn echo_lag_samples(reference_stereo: &[f32], mic: &[f32]) -> Option<isize> {
    const N: usize = 1 << 18; // 5.5 s
    let (earliest, latest) = (-(SAMPLE_RATE as isize) / 20, (SAMPLE_RATE as isize) * 3 / 10);
    let frames = (reference_stereo.len() / REF_CHANNELS).min(mic.len());
    if frames < N / 4 {
        return None;
    }
    // Skip the first second when there is room: the start of a take can
    // hold the canceller's own start-up.
    let start = if frames >= N + SAMPLE_RATE { SAMPLE_RATE } else { 0 };
    let len = (frames - start).min(N);
    let mono: Vec<f32> = reference_stereo[start * REF_CHANNELS..(start + len) * REF_CHANNELS]
        .chunks_exact(REF_CHANNELS)
        .map(|f| 0.5 * (f[0] + f[1]))
        .collect();
    let x = dsp::rfft(&mono, N);
    let mut y = dsp::rfft(&mic[start..start + len], N);
    // Cross-correlation, whitened a little so bass-heavy music does not
    // smear the peak over many milliseconds.
    for (yv, xv) in y.iter_mut().zip(&x) {
        let (re, im) = (yv.0 * xv.0 + yv.1 * xv.1, yv.1 * xv.0 - yv.0 * xv.1);
        let mag = (re * re + im * im).sqrt().sqrt().max(1e-12);
        *yv = (re / mag, im / mag);
    }
    dsp::fft(&mut y, true);
    let at = |lag: isize| y[lag.rem_euclid(N as isize) as usize].0.abs();
    let (mut best, mut best_v, mut sum) = (0isize, 0.0f64, 0.0f64);
    for lag in earliest..=latest {
        let v = at(lag);
        sum += v;
        if v > best_v {
            (best, best_v) = (lag, v);
        }
    }
    let mean = sum / (latest - earliest + 1) as f64;
    (best_v > 6.0 * mean).then_some(best)
}

/// What is known before any setting is run.
struct Prepared {
    scene: Scene,
    levels: Levels,
    lag: Option<isize>,
    warnings: Vec<String>,
}

/// Build the bench scene from the two takes: music alone, then music and
/// voice, then voice alone.
fn prepare(music: &Take, voice: &Take) -> Result<Prepared> {
    let fs = SAMPLE_RATE;
    let mut warnings = Vec::new();

    // Whole frames only, and reference and microphone of equal length.
    let whole = |take: &Take| {
        let n = take.mic.len().min(take.reference.len() / REF_CHANNELS);
        n - n % FRAME_SIZE
    };
    let (lm, lv) = (whole(music), whole(voice));
    if (lm as f64) < MIN_MUSIC_S * fs as f64 {
        bail!("the music take is too short ({:.0} s; at least {MIN_MUSIC_S:.0} s are needed)", lm as f64 / fs as f64);
    }
    if (lv as f64) < MIN_VOICE_S * fs as f64 {
        bail!("the voice take is too short ({:.0} s; at least {MIN_VOICE_S:.0} s are needed)", lv as f64 / fs as f64);
    }

    let music_dbfs = rms_dbfs(&music.reference[..lm * REF_CHANNELS]);
    if music_dbfs < -65.0 {
        bail!("no music was playing during the music step (the reference is silent)");
    }
    let echo_dbfs = rms_dbfs(&music.mic[..lm]);

    let voice_mic = &voice.mic[..lv];
    let Some(voice_dbfs) = active_level_db(voice_mic) else {
        bail!("no voice was heard during the voice step");
    };
    let talking = voice_activity(voice_mic);
    let quiet: Vec<f32> = voice_mic.iter().zip(&talking).filter(|(_, on)| !**on).map(|(v, _)| *v).collect();
    let quiet_dbfs = (quiet.len() >= fs / 2).then(|| rms_dbfs(&quiet));
    let mic_peak = music.mic.iter().chain(&voice.mic).fold(0.0f32, |a, v| a.max(v.abs()));
    let levels = Levels { music_dbfs, echo_dbfs, voice_dbfs, quiet_dbfs, mic_peak };

    if mic_peak >= 0.99 {
        warnings.push("The microphone clipped. Lower its gain and calibrate again.".to_string());
    }
    if rms_dbfs(&voice.reference[..lv * REF_CHANNELS]) > -55.0 {
        warnings.push(
            "Something was still playing during the voice step. Pause all sound for that step and calibrate again."
                .to_string(),
        );
    }
    if let Some(q) = quiet_dbfs {
        if echo_dbfs < q + 6.0 {
            warnings.push(format!(
                "The music is barely louder than the room at the microphone ({echo_dbfs:.0} against {q:.0} dBFS). \
                 Play it at your usual level; with this little echo the settings hardly differ."
            ));
        }
        if voice_dbfs < q + 10.0 {
            warnings.push("Your voice is close to the room's noise level, so the voice figures are rough.".to_string());
        }
    }

    // The voice with a pause every few seconds, so the meter can listen to
    // the leftover music between phrases.
    let pauses = PauseSpec { min_s: 1.0, max_s: 1.5, every_min_s: 3.0, every_max_s: 5.0, ..PauseSpec::default() };
    let spoken = insert_pauses(voice_mic, 1, &pauses).samples;
    let alone = (6 * fs).min(spoken.len() / 3);
    let together = (spoken.len() - alone).min(lm / 2);
    let music_only = lm - together;
    if music_only < 8 * fs {
        bail!("the music take is too short to learn the room before the voice comes in");
    }
    let n = lm + alone;

    let mut echo = music.mic[..lm].to_vec();
    fade_out(&mut echo, 1);
    echo.resize(n, 0.0);

    // The recorded reference already sat behind the aligner's 20 ms
    // cushion. The offline pipeline adds that cushion again, so the
    // reference is moved 20 ms earlier here: the canceller then sees the
    // same timing it saw live.
    let skip = REF_CUSHION * REF_CHANNELS;
    let mut reference = music.reference[skip..lm * REF_CHANNELS].to_vec();
    reference.resize(lm * REF_CHANNELS, 0.0);
    fade_out(&mut reference, REF_CHANNELS);
    reference.resize(n * REF_CHANNELS, 0.0);

    let mut voice_track = vec![0.0f32; n];
    voice_track[music_only..music_only + together + alone].copy_from_slice(&spoken[..together + alone]);

    let mic: Vec<f32> = echo.iter().zip(&voice_track).map(|(e, v)| e + v).collect();
    let scene = Scene {
        reference,
        mic,
        echo,
        voice: voice_track,
        noise: vec![0.0; n],
        segments: vec![
            Segment { kind: SegmentKind::MusicOnly, start: 0, end: music_only },
            Segment { kind: SegmentKind::DoubleTalk, start: music_only, end: lm },
            Segment { kind: SegmentKind::VoiceOnly, start: lm, end: n },
        ],
    };
    let lag = echo_lag_samples(&music.reference[..lm * REF_CHANNELS], &music.mic[..lm]);
    Ok(Prepared { scene, levels, lag, warnings })
}

/// Build only the scene (for listening to it, or scoring it elsewhere).
pub fn build_scene(music: &Take, voice: &Take) -> Result<Scene> {
    Ok(prepare(music, voice)?.scene)
}

/// How to run the analysis.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// The tuning in use. Its microphone delay is kept for every candidate.
    pub current: Tuning,
    pub threads: usize,
}

/// Result of a calibration.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub levels: Levels,
    pub timing: Option<Timing>,
    /// Every setting tried, best first.
    pub ranked: Vec<Ranked>,
    /// The setting to use.
    pub best: Ranked,
    /// The setting that was in use, as measured.
    pub current: Option<Ranked>,
    pub warnings: Vec<String>,
    /// Lengths of the scene's three parts, seconds.
    pub music_only_s: f64,
    pub together_s: f64,
    pub alone_s: f64,
}

/// Analyse two takes with the standard candidates.
pub fn analyse(
    music: &Take,
    voice: &Take,
    opts: &Options,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<Outcome> {
    analyse_with(music, voice, opts, &candidates(opts.current), progress)
}

/// Analyse two takes with a given list of settings.
pub fn analyse_with(
    music: &Take,
    voice: &Take,
    opts: &Options,
    settings: &[Tuning],
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<Outcome> {
    let Prepared { scene, levels, lag, mut warnings } = prepare(music, voice)?;
    let cases: Vec<Case> =
        settings.iter().map(|t| Case { group: "calibrate", tuning: *t, silent_reference: false }).collect();
    let rows = sweep::run_cases(&scene, &cases, opts.threads.max(1), progress)?;
    let measured: Vec<Measured> = rows.iter().map(Measured::from_row).collect();
    let ranked = rank(&measured);
    let best = pick(&ranked).context("no setting could be scored on these takes")?;
    let current = ranked.iter().find(|r| r.measured.tuning == opts.current).copied();

    let timing = lag.map(|lag| {
        let lag_ms = lag as f64 * 1000.0 / SAMPLE_RATE as f64;
        let path_ms = lag_ms + opts.current.mic_delay_ms as f64;
        // The canceller needs the echo a little after its reference. Below
        // 5 ms of room, move the microphone back in steps of 10 ms.
        let suggested = (path_ms < 5.0).then(|| {
            let need = (5.0 - lag_ms).max(0.0);
            (((need / 10.0).ceil() * 10.0) as usize).min(100)
        });
        Timing { lag_ms, path_ms, suggested_mic_delay_ms: suggested.filter(|ms| *ms != opts.current.mic_delay_ms) }
    });
    if let Some(Timing { suggested_mic_delay_ms: Some(ms), path_ms, .. }) = timing {
        warnings.push(format!(
            "The echo reaches the canceller only {path_ms:.0} ms after its reference, which is too tight. \
             Set Advanced, Microphone delay to {ms} ms and calibrate again."
        ));
    }

    let seconds = |kind: SegmentKind| {
        scene.segments_of(kind).map(|s| s.end - s.start).sum::<usize>() as f64 / SAMPLE_RATE as f64
    };
    Ok(Outcome {
        levels,
        timing,
        ranked,
        best,
        current,
        warnings,
        music_only_s: seconds(SegmentKind::MusicOnly),
        together_s: seconds(SegmentKind::DoubleTalk),
        alone_s: seconds(SegmentKind::VoiceOnly),
    })
}

fn db(v: Option<f64>) -> String {
    v.map_or("n/a".to_string(), |v| format!("{v:.0} dB"))
}

fn percent(v: Option<f64>) -> String {
    v.map_or("n/a".to_string(), |v| format!("{:.0}%", v * 100.0))
}

fn line_for(r: &Ranked) -> String {
    let m = &r.measured;
    format!(
        "music removed {} with nobody talking and {} around your speech; voice {} quieter, {} of it cut",
        db(m.music_db),
        db(m.around_speech_db()),
        m.voice_kept_db.map_or("n/a".to_string(), |k| format!("{:.1} dB", -k)),
        percent(m.voice_dropped),
    )
}

impl Outcome {
    /// True when the best setting is the one already in use.
    pub fn already_best(&self) -> bool {
        self.current.is_some_and(|c| c.measured.tuning == self.best.measured.tuning)
    }

    /// A few lines for a message box.
    pub fn summary(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "Best for this room: {}", describe(self.best.measured.tuning));
        let _ = writeln!(out, "  {}", line_for(&self.best));
        if self.already_best() {
            let _ = writeln!(out, "\nThat is the setting already in use.");
        } else if let Some(current) = &self.current {
            let _ = writeln!(out, "\nIn use now: {}", describe(current.measured.tuning));
            let _ = writeln!(out, "  {}", line_for(current));
            if !current.voice_ok {
                let _ = writeln!(out, "  (it damages your voice more than the rule allows)");
            }
        }
        for w in &self.warnings {
            let _ = writeln!(out, "\nNote: {w}");
        }
        out
    }

    /// The full report as plain text.
    pub fn report(&self) -> String {
        let mut out = String::from("rust-aec calibration\n====================\n\n");
        let l = &self.levels;
        let _ = writeln!(out, "What the microphone hears");
        let _ = writeln!(out, "  music   {:.0} dBFS (played at {:.0} dBFS)", l.echo_dbfs, l.music_dbfs);
        let _ = writeln!(
            out,
            "  voice   {:.0} dBFS while talking: {:.0} dB {} the music",
            l.voice_dbfs,
            l.voice_to_echo_db().abs(),
            if l.voice_to_echo_db() < 0.0 { "under" } else { "over" }
        );
        if let Some(q) = l.quiet_dbfs {
            let _ = writeln!(out, "  room    {q:.0} dBFS with nothing playing");
        }
        match &self.timing {
            Some(t) => {
                let _ = writeln!(
                    out,
                    "  timing  the echo arrives {:.0} ms after the reference; with the microphone delay the \
                     canceller bridges {:.0} ms{}",
                    t.lag_ms,
                    t.path_ms,
                    if t.suggested_mic_delay_ms.is_some() { " (too tight)" } else { " (fine)" }
                );
            }
            None => {
                let _ = writeln!(out, "  timing  the echo's arrival could not be found clearly");
            }
        }
        let _ = writeln!(
            out,
            "\nScored on {:.0} s of music alone, {:.0} s of music with your voice and {:.0} s of your voice alone.",
            self.music_only_s, self.together_s, self.alone_s
        );

        let _ = writeln!(out, "\n{}", self.summary().trim_end());

        let _ = writeln!(out, "\nEvery setting tried, best first");
        let _ = writeln!(
            out,
            "  {:<44} {:>5} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7}",
            "setting", "score", "music", "speech", "voice", "upper", "cut", "pump", "cost"
        );
        for r in &self.ranked {
            let m = &r.measured;
            let num = |v: Option<f64>| v.map_or("n/a".to_string(), |v| format!("{v:.1}"));
            let _ = writeln!(
                out,
                "  {:<44} {:>5} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7}{}{}",
                describe(m.tuning),
                num(r.score),
                num(m.music_db),
                num(m.around_speech_db()),
                num(m.voice_kept_db),
                num(m.voice_kept_high_db),
                percent(m.voice_dropped),
                num(m.pumping_db.map(|p| p.max(0.0))),
                num(Some(r.voice_cost_db).filter(|c| c.is_finite())),
                if r.voice_ok { "" } else { "  out (rule 3)" },
                if m.tuning == self.best.measured.tuning { "  <- best" } else { "" },
            );
        }
        let _ = writeln!(
            out,
            "\n  score   see the rule below (dB)\n  music   music removed with nobody talking (dB)\n  speech  \
             music removed around your speech (dB)\n  voice   your voice against what went in (dB, 0 is all of \
             it)\n  upper   the same above 1.3 kHz: well below \"voice\" sounds muffled\n  cut     share of \
             your voice cut by more than 10 dB\n  pump    how much more the leftover music moves around speech \
             (dB)\n  cost    what the setting costs your voice, in dB of score (rule 2)"
        );
        let _ = writeln!(out, "\n{RULE}");
        out
    }
}

const FILES: [&str; 4] = ["music-reference.wav", "music-mic.wav", "voice-reference.wav", "voice-mic.wav"];

/// Write the two takes as four WAV files in `dir`.
pub fn save_takes(dir: &Path, music: &Take, voice: &Take) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let stereo = |s: &[f32]| Wav { sample_rate: SAMPLE_RATE as u32, channels: REF_CHANNELS as u16, samples: s.to_vec() };
    let mono = |s: &[f32]| Wav::mono(SAMPLE_RATE as u32, s.to_vec());
    wav::write(dir.join(FILES[0]), &stereo(&music.reference), SampleFormat::Float32)?;
    wav::write(dir.join(FILES[1]), &mono(&music.mic), SampleFormat::Float32)?;
    wav::write(dir.join(FILES[2]), &stereo(&voice.reference), SampleFormat::Float32)?;
    wav::write(dir.join(FILES[3]), &mono(&voice.mic), SampleFormat::Float32)?;
    Ok(())
}

/// Read the takes `save_takes` wrote.
pub fn load_takes(dir: &Path) -> Result<(Take, Take)> {
    let read = |name: &str, channels: u16| -> Result<Vec<f32>> {
        let w = wav::read(dir.join(name))?;
        if w.sample_rate != SAMPLE_RATE as u32 || w.channels != channels {
            bail!("{name}: expected {SAMPLE_RATE} Hz and {channels} channel(s)");
        }
        Ok(w.samples)
    };
    let music = Take { reference: read(FILES[0], 2)?, mic: read(FILES[1], 1)? };
    let voice = Take { reference: read(FILES[2], 2)?, mic: read(FILES[3], 1)? };
    Ok((music, voice))
}

/// Options of `rust-aec-bench calibrate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    /// Folder holding the four WAV files of a calibration.
    pub dir: std::path::PathBuf,
    /// Where to write the report as text, besides printing it.
    pub report: Option<std::path::PathBuf>,
    pub threads: usize,
    /// The setting to report as "in use".
    pub current: Tuning,
}

/// Parse `--dir <folder> [--report <file>] [--threads N] [tuning flags]`.
pub fn parse_cli_args(args: &[String]) -> Result<CliArgs> {
    let (flags, rest) = crate::bench::offline::cli::take_tuning_flags(args)?;
    let (mut dir, mut report) = (None, None);
    let mut threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    for (name, value) in rest {
        match name.as_str() {
            "dir" => dir = Some(std::path::PathBuf::from(value)),
            "report" => report = Some(std::path::PathBuf::from(value)),
            "threads" => {
                threads = value.parse().ok().filter(|n| *n >= 1).with_context(|| format!("--threads: '{value}' is not a count"))?
            }
            _ => bail!("unknown flag --{name}"),
        }
    }
    Ok(CliArgs { dir: dir.context("--dir is required")?, report, threads, current: flags.resolve()? })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aec::AecProcessor;
    use crate::bench::offline;
    use crate::bench::room::{MusicKind, SceneSpec};

    fn measured(blocks: usize, suppression: Suppression, stereo: bool, music: f64, speech: f64, dropped: f64, high: f64) -> Measured {
        Measured {
            tuning: Tuning { filter_blocks: blocks, suppression, stereo_reference: stereo, mic_delay_ms: 40 },
            music_db: Some(music),
            gap_db: Some(speech),
            talk_db: Some(speech - 3.0),
            voice_kept_db: Some(high / 2.0),
            voice_kept_high_db: Some(high),
            voice_dropped: Some(dropped),
            pumping_db: Some(0.0),
            settle_s: Some(2.0),
        }
    }

    #[test]
    fn the_strongest_setting_loses_when_it_cuts_the_voice() {
        let list = [
            measured(60, Suppression::Stock, false, 40.0, 30.0, 0.45, -9.0),
            measured(60, Suppression::Light, false, 26.0, 18.0, 0.06, -1.5),
            measured(60, Suppression::Minimal, false, 20.0, 13.0, 0.02, -0.8),
        ];
        let ranked = rank(&list);
        let of = |s: Suppression| *ranked.iter().find(|r| r.measured.tuning.suppression == s).unwrap();
        // Stock: 43 points beyond the gentlest and 8.2 dB duller: out.
        assert!(!of(Suppression::Stock).voice_ok);
        assert_eq!(ranked[2].measured.tuning.suppression, Suppression::Stock, "settings that are out come last");
        // Light: 22 dB of music, less 4 points and 0.7 dB of dullness.
        let light = of(Suppression::Light);
        assert!(light.voice_ok && (light.voice_cost_db - 4.7).abs() < 1e-9 && (light.score.unwrap() - 17.3).abs() < 1e-9);
        // Minimal is the gentlest: no cost, 16.5 dB.
        assert_eq!((of(Suppression::Minimal).voice_cost_db, of(Suppression::Minimal).score), (0.0, Some(16.5)));
        // 0.8 dB apart is a tie; Balanced comes before Cleanest voice.
        assert_eq!(pick(&ranked).unwrap().measured.tuning.suppression, Suppression::Light);
    }

    #[test]
    fn simpler_wins_a_tie_and_a_clear_gain_beats_simpler() {
        // Same voice everywhere, so the score is the music removed.
        // 100 blocks buys 0.6 dB over 60: not worth it. 60 buys 5 dB over 25.
        let list = [
            measured(25, Suppression::Light, false, 14.0, 10.0, 0.04, -1.0),
            measured(60, Suppression::Light, false, 20.0, 14.0, 0.04, -1.0),
            measured(100, Suppression::Light, false, 20.8, 14.4, 0.04, -1.0),
            measured(60, Suppression::Light, true, 20.4, 14.2, 0.04, -1.0),
            measured(60, Suppression::Minimal, false, 20.2, 14.2, 0.04, -1.0),
        ];
        let ranked = rank(&list);
        assert!(ranked.iter().all(|r| r.voice_ok && r.voice_cost_db == 0.0));
        assert_eq!(ranked[0].measured.tuning.filter_blocks, 100, "best score first");
        let best = pick(&ranked).unwrap().measured.tuning;
        assert_eq!((best.filter_blocks, best.stereo_reference, best.suppression), (60, false, Suppression::Light));
    }

    #[test]
    fn pumping_costs_score_and_a_muffled_voice_is_out() {
        let mut pumping = measured(60, Suppression::Minimal, false, 22.0, 18.0, 0.02, -1.0);
        pumping.pumping_db = Some(5.0);
        let steady = measured(60, Suppression::Light, false, 21.0, 16.0, 0.03, -1.2);
        let muffled = measured(100, Suppression::Light, false, 40.0, 35.0, 0.04, -9.0);
        let ranked = rank(&[pumping, steady, muffled]);
        let find = |m: &Measured| *ranked.iter().find(|r| r.measured == *m).unwrap();
        // 20 dB of music less 5 dB of pumping.
        assert!((find(&pumping).score.unwrap() - 15.0).abs() < 1e-9);
        // 18.5 dB of music less 1 point and 0.2 dB of dullness.
        assert!((find(&steady).score.unwrap() - 17.3).abs() < 1e-9);
        assert!(!find(&muffled).voice_ok, "8 dB duller than the best is past the 6 dB limit");
        assert_eq!(pick(&ranked).unwrap().measured, steady);
        // Negative "pumping" (steadier around speech) earns nothing.
        let mut calm = steady;
        calm.pumping_db = Some(-3.0);
        assert_eq!(rank(&[calm])[0].score, Some(18.5));
        // A voice the meter could not judge at all gets no score.
        let mut blind = steady;
        (blind.voice_dropped, blind.voice_kept_db) = (None, None);
        assert_eq!(rank(&[blind])[0].score, None);
        assert!(pick(&rank(&[blind])).is_none());
    }

    #[test]
    fn candidates_cover_the_menu_and_keep_the_setting_in_use() {
        let current = Tuning { mic_delay_ms: 60, ..Tuning::default() };
        let all = candidates(current);
        assert_eq!(all.len(), 3 * 5 * 2);
        assert!(all.contains(&current) && all.iter().all(|t| t.mic_delay_ms == 60));
        let odd = Tuning { filter_blocks: 33, suppression: Suppression::Off, ..Tuning::default() };
        let with_odd = candidates(odd);
        assert_eq!(with_odd.len(), 31);
        assert_eq!(with_odd.last(), Some(&odd));
    }

    #[test]
    fn the_recorder_fills_and_then_ignores() {
        let mut r = Recorder::new(0.095); // rounds up to 10 frames
        let (rf, mf) = (vec![0.5f32; FRAME_SIZE * REF_CHANNELS], vec![0.25f32; FRAME_SIZE]);
        assert!(!r.push(&rf, &mf) && !r.done());
        assert!((r.fraction() - 0.1).abs() < 1e-9);
        for _ in 0..8 {
            assert!(!r.push(&rf, &mf));
        }
        assert!(r.push(&rf, &mf) && r.done());
        assert!(r.push(&rf, &mf), "a full recorder stays done");
        let take = r.finish();
        assert_eq!((take.mic.len(), take.reference.len()), (10 * FRAME_SIZE, 10 * FRAME_SIZE * REF_CHANNELS));
        assert!((take.seconds() - 0.1).abs() < 1e-9);
        assert!(Recorder::new(f64::NAN).want > 0 && Recorder::new(1e9).want <= 180 * SAMPLE_RATE);
    }

    /// A "live" recording made without a device: run a scene through the
    /// pipeline and record what the canceller is given, as the engine does.
    fn record(reference: &[f32], mic: &[f32], tuning: Tuning) -> (Take, Vec<f32>) {
        let mut aec = AecProcessor::with_tuning(tuning).unwrap();
        let mut rec = Recorder::new(mic.len() as f64 / SAMPLE_RATE as f64);
        let (out, _) = offline::process_tapped(&mut aec, reference, mic, &mut |r, m| {
            rec.push(r, m);
        })
        .unwrap();
        (rec.finish(), out)
    }

    fn takes(music_s: f64, voice_s: f64) -> (Take, Take) {
        let tuning = Tuning::default();
        let music_scene = SceneSpec::synthetic()
            .with_music(MusicKind::Pink, 0.0)
            .with_timeline(&[(SegmentKind::MusicOnly, music_s)])
            .build();
        let (music, _) = record(&music_scene.reference, &music_scene.mic, tuning);
        let voice_scene = SceneSpec::synthetic().with_timeline(&[(SegmentKind::VoiceOnly, voice_s)]).build();
        let (voice, _) = record(&voice_scene.reference, &voice_scene.mic, tuning);
        (music, voice)
    }

    #[test]
    fn a_replayed_recording_is_cancelled_like_the_live_run() {
        // The check on the 20 ms move of the reference: replaying a take
        // offline must give the canceller the timing it had live, so it
        // must remove the echo as well as the live run did.
        let scene = SceneSpec::synthetic()
            .with_music(MusicKind::Pink, 0.0)
            .with_timeline(&[(SegmentKind::MusicOnly, 16.0)])
            .build();
        let tuning = Tuning::default();
        let (take, live_out) = record(&scene.reference, &scene.mic, tuning);
        assert_eq!(take.mic, scene.mic[..take.mic.len()]);

        let skip = REF_CUSHION * REF_CHANNELS;
        let mut moved = take.reference[skip..].to_vec();
        moved.resize(take.reference.len(), 0.0);
        let replay_out = offline::process(&moved, &take.mic, tuning).unwrap();
        // Without the move the echo would reach the canceller 20 ms sooner
        // against its reference than it did live.
        let unmoved_out = offline::process(&take.reference, &take.mic, tuning).unwrap();

        let last = |x: &[f32]| dsp::power(&x[x.len() - 4 * SAMPLE_RATE..]);
        let removed = |out: &[f32]| power_db(last(&scene.mic) / last(out));
        let (live, replay, unmoved) = (removed(&live_out), removed(&replay_out), removed(&unmoved_out));
        println!("echo removed: live {live:.1} dB, replay {replay:.1} dB, replay without the move {unmoved:.1} dB");
        assert!((live - replay).abs() < 1.0, "live {live:.1} dB, replay {replay:.1} dB");
        // And sample for sample once both have settled.
        let n = live_out.len();
        let diff: Vec<f32> = (n - 4 * SAMPLE_RATE..n).map(|i| live_out[i] - replay_out[i]).collect();
        let residual = power_db(dsp::power(&diff) / last(&live_out));
        println!("replay against live output: {residual:.1} dB");
        assert!(residual < -20.0, "{residual:.1} dB");
    }

    #[test]
    fn finds_when_the_echo_arrives() {
        let scene = SceneSpec::synthetic()
            .with_music(MusicKind::Mix, 0.4)
            .with_timeline(&[(SegmentKind::MusicOnly, 8.0)])
            .build();
        // The scene's echo arrives 20 ms after the reference.
        let lag = echo_lag_samples(&scene.reference, &scene.mic).unwrap();
        println!("lag {lag} samples");
        assert!((lag - 960).abs() <= 48, "{lag}");
        // A recording sits behind the 20 ms cushion: the echo arrives with it.
        let (take, _) = record(&scene.reference, &scene.mic, Tuning::default());
        let recorded = echo_lag_samples(&take.reference, &take.mic).unwrap();
        assert!(recorded.abs() <= 48, "{recorded}");
        // Unrelated signals give no answer; so does too little audio.
        let other = SceneSpec::synthetic()
            .with_seed(9)
            .with_music(MusicKind::Pink, 0.0)
            .with_timeline(&[(SegmentKind::MusicOnly, 8.0)])
            .build();
        assert_eq!(echo_lag_samples(&other.reference, &scene.mic), None);
        assert_eq!(echo_lag_samples(&scene.reference[..2000], &scene.mic[..1000]), None);
    }

    #[test]
    fn two_takes_become_a_scene_whose_parts_add_up() {
        let (music, voice) = takes(16.0, 9.0);
        let scene = build_scene(&music, &voice).unwrap();
        assert_eq!(scene.reference.len(), 2 * scene.len());
        for i in (0..scene.len()).step_by(997) {
            assert!((scene.mic[i] - scene.echo[i] - scene.voice[i]).abs() < 1e-6);
        }
        let kinds: Vec<SegmentKind> = scene.segments.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [SegmentKind::MusicOnly, SegmentKind::DoubleTalk, SegmentKind::VoiceOnly]);
        let (m, d, v) = (scene.segments[0], scene.segments[1], scene.segments[2]);
        assert!(m.start == 0 && m.end == d.start && d.end == v.start && v.end == scene.len());
        assert!(m.end >= 8 * SAMPLE_RATE);
        // Voice only where it should be, echo and reference gone in the last part.
        assert!(scene.voice[..m.end].iter().all(|x| *x == 0.0));
        assert!(dsp::power(&scene.voice[d.start..d.end]) > 0.0);
        assert!(scene.echo[v.start..].iter().all(|x| *x == 0.0));
        assert!(scene.reference[2 * v.start..].iter().all(|x| *x == 0.0));
    }

    #[test]
    fn bad_takes_are_refused_in_plain_words() {
        let (music, voice) = takes(16.0, 9.0);
        let err = |m: &Take, v: &Take| format!("{:#}", build_scene(m, v).unwrap_err());
        let short = Take { reference: music.reference[..2 * 48_000].to_vec(), mic: music.mic[..48_000].to_vec() };
        assert!(err(&short, &voice).contains("music take is too short"));
        assert!(err(&music, &short).contains("voice take is too short"));
        let silent = Take { reference: vec![0.0; music.reference.len()], mic: music.mic.clone() };
        assert!(err(&silent, &voice).contains("no music was playing"));
        let mute = Take { reference: voice.reference.clone(), mic: vec![0.0; voice.mic.len()] };
        assert!(err(&music, &mute).contains("no voice was heard"));
    }

    #[test]
    fn analysis_picks_a_setting_and_explains_it() {
        let (music, voice) = takes(20.0, 9.0);
        let current = Tuning { filter_blocks: 25, ..Tuning::default() };
        let settings = [
            current,
            Tuning { filter_blocks: 60, ..current },
            Tuning { filter_blocks: 60, suppression: Suppression::Stock, ..current },
        ];
        let opts = Options { current, threads: 2 };
        let outcome = analyse_with(&music, &voice, &opts, &settings, &|_, _| {}).unwrap();
        let report = outcome.report();
        println!("{report}");
        assert_eq!(outcome.ranked.len(), 3);
        // Pink noise in the synthetic room: the longer filter removes far
        // more music than it costs the voice, and the stock suppressor
        // damages the quiet voice past the limit.
        assert_eq!(outcome.best.measured.tuning, settings[1]);
        assert!(!outcome.already_best());
        let stock = outcome.ranked.iter().find(|r| r.measured.tuning.suppression == Suppression::Stock).unwrap();
        assert!(!stock.voice_ok, "stock: {:?}", stock.measured);
        assert_eq!(outcome.current.unwrap().measured.tuning, current);
        let timing = outcome.timing.unwrap();
        assert!(timing.lag_ms.abs() < 2.0 && (timing.path_ms - 40.0).abs() < 2.0, "{timing:?}");
        assert!(timing.suggested_mic_delay_ms.is_none());
        assert!((outcome.levels.voice_to_echo_db() - (-4.0)).abs() < 3.0, "{:?}", outcome.levels);
        for needle in ["Best for this room: Balanced, filter 240 ms, mono", "In use now: Balanced, filter 100 ms, mono", "<- best", "out (rule 3)", "Simpler wins a tie"] {
            assert!(report.contains(needle), "report lacks '{needle}'");
        }
        assert!(outcome.summary().lines().count() <= 8);
    }

    #[test]
    fn the_guided_flow_says_what_the_code_does() {
        // The two steps name the seconds the engine is asked to record.
        assert!(text::STEP_MUSIC.contains(&format!("{MUSIC_SECONDS:.0} seconds")));
        assert!(text::STEP_VOICE.contains(&format!("{VOICE_SECONDS:.0} seconds")));
        assert!(text::WORKING.contains(&format!("{} settings", candidates(Tuning::default()).len())));
        assert!(text::STEP_MUSIC.contains(FOLDER) && text::SAVED_NOTE.contains(REPORT_FILE));
        assert!(text::failed("no audio arrived").starts_with("Calibrate could not finish: no audio arrived."));
    }

    #[test]
    fn command_line_arguments() {
        let strings = |a: &[&str]| a.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let a = parse_cli_args(&strings(&["--dir", "takes", "--threads", "3", "--filter-blocks", "25", "--report=r.txt"])).unwrap();
        assert_eq!(a.dir, std::path::PathBuf::from("takes"));
        assert_eq!((a.threads, a.current.filter_blocks), (3, 25));
        assert_eq!(a.report, Some(std::path::PathBuf::from("r.txt")));
        assert_eq!(parse_cli_args(&strings(&["--dir", "d"])).unwrap().current, Tuning::default());
        for bad in [&["--threads", "2"][..], &["--dir", "d", "--threads", "0"], &["--dir", "d", "--nope", "1"]] {
            assert!(parse_cli_args(&strings(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn takes_survive_a_round_trip_through_files() {
        let music = Take { reference: vec![0.1, -0.1, 0.2, -0.2], mic: vec![0.3, 0.4] };
        let voice = Take { reference: vec![0.0; 4], mic: vec![-0.5, 0.5] };
        let dir = std::env::temp_dir().join(format!("rust-aec-calibrate-test-{}", std::process::id()));
        save_takes(&dir, &music, &voice).unwrap();
        assert_eq!(load_takes(&dir).unwrap(), (music, voice));
        // A missing file is named.
        std::fs::remove_file(dir.join("voice-mic.wav")).unwrap();
        assert!(format!("{:#}", load_takes(&dir).unwrap_err()).contains("voice-mic.wav"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
