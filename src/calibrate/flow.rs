// What the Calibrate window does, without the window.
//
// `Flow` is fed the audio the engine taps off, clock ticks and button
// presses. It decides what is on screen (`view`) and what has to happen
// outside it (`take_effect`): run the analysis, save a setting, open the
// report. The Windows side (calibrate_ui.rs) only draws and forwards.
//
// The flow checks every step before and while it runs:
//   - Start stays grey until the step can work: music is really playing
//     for step 1, the speakers are really silent for step 2.
//   - A take that cannot be used (the song ended, something started
//     playing, no voice was heard, the microphone is muted) is dropped on
//     the spot and the screen says why, instead of producing a poor result
//     later.
//   - Nothing is applied without a press on "Use this setting".

use std::collections::VecDeque;
use std::path::PathBuf;

use super::{MUSIC_SECONDS, Outcome, Ranked, Recorder, Take, VOICE_SECONDS};
use crate::aec::{FRAME_SIZE, REF_CHANNELS, SAMPLE_RATE};
use crate::config::Tuning;
use crate::settings_menu::describe;

const FRAMES_PER_S: usize = SAMPLE_RATE / FRAME_SIZE;

/// Bars across the level strip.
pub const BARS: usize = 56;

/// A reference frame above this counts as "something is playing".
const PLAYING_DBFS: f32 = -55.0;
/// A microphone frame below this is a muted, dead or gated microphone,
/// not a quiet room.
const MUTED_DBFS: f32 = -80.0;
/// The quietest a block counts as when judging voice. A noise gate gives
/// digital silence between words; the voice is still far above this.
const GATED_FLOOR_DBFS: f32 = -75.0;

/// How much recent reference decides "playing" and "silent".
const RECENT_FRAMES: usize = 150;
/// Loud frames among the recent ones for "music is playing".
const PLAYING_FRAMES: usize = 100;
/// The speakers count as silent when at most this many of the last
/// second's frames were loud.
const SILENT_SLACK_FRAMES: usize = 5;
/// A muted microphone is reported after this long.
const MUTED_FRAMES: usize = FRAMES_PER_S / 2;

/// Silence in the music longer than this ends the music take. Gaps
/// between two songs are shorter.
const MUSIC_GAP_FRAMES: usize = 3 * FRAMES_PER_S;
/// A muted microphone ends a take after this long.
const MUTED_TAKE_FRAMES: usize = 3 * FRAMES_PER_S / 2;
/// Sound from the speakers for this long ends the voice take. A short
/// notification sound does not.
const INTRUSION_FRAMES: usize = FRAMES_PER_S;

/// No audio from the engine for this long is reported while waiting...
const STARVED_CHECK_S: f64 = 2.5;
/// ...and ends a take.
const STARVED_TAKE_S: f64 = 4.0;
/// When to add a hint to "waiting for music".
const HINT_AFTER_S: f64 = 8.0;

/// The level strip averages the microphone over this many frames while
/// waiting (80 ms a bar, 4.5 s across).
const LIVE_BAR_FRAMES: usize = 8;
/// Voice is judged on blocks of this many frames (100 ms).
const BLOCK_FRAMES: usize = 10;
/// A block this far above the quietest ones is talking.
const VOICE_OVER_FLOOR_DB: f32 = 10.0;
/// Talking needed in the voice take.
const MIN_TALK_S: f64 = 5.0;
/// "Can't hear you" appears after this many quiet blocks in a row.
const QUIET_HINT_BLOCKS: usize = 30;

/// Where the flow is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    MusicCheck,
    MusicTake,
    VoiceCheck,
    VoiceTake,
    Working,
    Result,
    Failed,
}

/// Why a take could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retry {
    MusicStopped,
    MicSilent,
    SoundCutOut,
    SpeakersNotSilent,
    NoVoice,
}

/// What can be pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Primary,
    Secondary,
    OpenReport,
}

/// Work for whoever owns the flow.
#[derive(Debug, PartialEq)]
pub enum Effect {
    /// Both takes are in: analyse them, then call `analysed`.
    Analyse { music: Take, voice: Take },
    /// Save this tuning and have the engine load it.
    Apply(Tuning),
    /// Open the saved report.
    OpenReport(PathBuf),
}

// ------------------------------------------------------------- view ----

/// The colour and meaning of the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Nothing to report yet.
    Idle,
    /// The step can go ahead.
    Good,
    /// Something needs the person's attention.
    Warn,
    /// Recording.
    Live,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub tone: Tone,
    pub text: String,
}

/// One line of the before/after comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct CompareRow {
    pub label: String,
    /// Music removed, dB.
    pub db: f32,
    /// The setting this row stands for.
    pub strong: bool,
}

/// The panel in the middle of the window.
#[derive(Debug, Clone, PartialEq)]
pub enum Strip {
    /// The microphone right now, newest bar last. `ready` when the step
    /// can start.
    Listening { bars: Vec<f32>, ready: bool },
    /// A take filling up from the left; the strip is as wide as the take
    /// is long.
    Recording { bars: Vec<f32> },
    /// The analysis.
    Progress { done: usize, total: usize },
    /// Music removed by the setting in use and by the best one.
    Compare { rows: Vec<CompareRow>, caption: String },
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// The one thing to do next.
    Primary,
    /// The other choice.
    Secondary,
    /// A finished action: shown with a tick, cannot be pressed.
    Done,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    pub label: String,
    pub kind: ButtonKind,
    pub enabled: bool,
    pub action: Action,
}

/// Where the report is.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub lead: String,
    pub path: String,
}

/// Everything on screen, in words. The layout is in screen.rs.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub step: String,
    pub title: String,
    pub body: String,
    /// Seconds left in a take, as "0:32".
    pub countdown: Option<String>,
    pub strip: Strip,
    pub status: Option<Status>,
    pub link: Option<Link>,
    pub buttons: Vec<Button>,
}

// ------------------------------------------------------------- flow ----

pub struct Flow {
    stage: Stage,
    retry: Option<Retry>,
    recorder: Option<Recorder>,
    music: Option<Take>,
    effects: VecDeque<Effect>,

    // Listening.
    heard_audio: bool,
    starved_s: f64,
    waited_s: f64,
    /// Was the reference loud, for the most recent frames.
    recent: VecDeque<bool>,
    muted_run: usize,
    music_gap_run: usize,
    intrusion: usize,

    // Voice.
    block_power: f64,
    block_frames: usize,
    /// Quietest block heard since the voice step began.
    floor_db: Option<f32>,
    take_blocks: Vec<f32>,
    quiet_blocks: usize,

    // The strip.
    live: VecDeque<f32>,
    live_peak: f32,
    live_frames: usize,
    bars: Vec<f32>,
    bar_peak: f32,
    take_frames: usize,
    take_want: usize,

    // The analysis and what came of it.
    progress: (usize, usize),
    outcome: Option<Box<Outcome>>,
    report: Option<PathBuf>,
    applied: bool,
    failure: String,
}

impl Default for Flow {
    fn default() -> Self {
        Self::new()
    }
}

/// Level of a frame in dBFS RMS.
fn level_db(frame: &[f32]) -> f32 {
    let power = frame.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>() / frame.len().max(1) as f64;
    (10.0 * (power + 1e-12).log10()) as f32
}

/// Height of a bar, 0 to 1, for a level: -60 dBFS is flat, -15 dBFS full.
/// The curve keeps a quiet room low, so music and speech stand out of it.
fn bar_height(db: f32) -> f32 {
    ((db + 60.0) / 45.0).clamp(0.0, 1.0).powf(1.4)
}

fn frames_for(seconds: f64) -> usize {
    (seconds * FRAMES_PER_S as f64).ceil() as usize
}

impl Flow {
    pub fn new() -> Self {
        Self {
            stage: Stage::MusicCheck,
            retry: None,
            recorder: None,
            music: None,
            effects: VecDeque::new(),
            heard_audio: false,
            starved_s: 0.0,
            waited_s: 0.0,
            recent: VecDeque::with_capacity(RECENT_FRAMES),
            muted_run: 0,
            music_gap_run: 0,
            intrusion: 0,
            block_power: 0.0,
            block_frames: 0,
            floor_db: None,
            take_blocks: Vec::new(),
            quiet_blocks: 0,
            live: VecDeque::with_capacity(BARS),
            live_peak: 0.0,
            live_frames: 0,
            bars: Vec::with_capacity(BARS),
            bar_peak: 0.0,
            take_frames: 0,
            take_want: 0,
            progress: (0, 0),
            outcome: None,
            report: None,
            applied: false,
            failure: String::new(),
        }
    }

    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// True while the flow needs audio from the engine. The microphone is
    /// only held open for that long.
    pub fn wants_audio(&self) -> bool {
        matches!(self.stage, Stage::MusicCheck | Stage::MusicTake | Stage::VoiceCheck | Stage::VoiceTake)
    }

    /// The next thing to do outside the flow, if any.
    pub fn take_effect(&mut self) -> Option<Effect> {
        self.effects.pop_front()
    }

    // --------------------------------------------------------- inputs --

    /// Time passing, in seconds since the last tick.
    pub fn tick(&mut self, dt: f64) {
        if !self.wants_audio() || !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.starved_s += dt;
        match self.stage {
            Stage::MusicCheck if !self.music_ready() => self.waited_s += dt,
            Stage::MusicTake | Stage::VoiceTake if self.starved_s > STARVED_TAKE_S => {
                self.throw_away(Retry::SoundCutOut);
            }
            _ => {}
        }
    }

    /// Audio from the engine: whole frames, reference interleaved stereo.
    /// `gap` says audio was lost just before these frames.
    pub fn audio(&mut self, reference: &[f32], mic: &[f32], gap: bool) {
        if !self.wants_audio() {
            return;
        }
        if gap && matches!(self.stage, Stage::MusicTake | Stage::VoiceTake) {
            self.throw_away(Retry::SoundCutOut);
        }
        let frames = (mic.len() / FRAME_SIZE).min(reference.len() / (FRAME_SIZE * REF_CHANNELS));
        for i in 0..frames {
            if !self.wants_audio() {
                break;
            }
            let r = &reference[i * FRAME_SIZE * REF_CHANNELS..(i + 1) * FRAME_SIZE * REF_CHANNELS];
            let m = &mic[i * FRAME_SIZE..(i + 1) * FRAME_SIZE];
            self.frame(r, m);
        }
    }

    fn frame(&mut self, reference: &[f32], mic: &[f32]) {
        self.heard_audio = true;
        self.starved_s = 0.0;
        let playing = level_db(reference) > PLAYING_DBFS;
        let mic_db = level_db(mic);

        if self.recent.len() == RECENT_FRAMES {
            self.recent.pop_front();
        }
        self.recent.push_back(playing);
        self.muted_run = if mic_db < MUTED_DBFS { self.muted_run + 1 } else { 0 };

        // The strip while waiting: the microphone, scrolling.
        self.live_peak = self.live_peak.max(bar_height(mic_db));
        self.live_frames += 1;
        if self.live_frames == LIVE_BAR_FRAMES {
            if self.live.len() == BARS {
                self.live.pop_front();
            }
            self.live.push_back(self.live_peak);
            self.live_peak = 0.0;
            self.live_frames = 0;
        }

        // Voice is judged on 100 ms blocks from the voice step on.
        let mut block_db = None;
        if matches!(self.stage, Stage::VoiceCheck | Stage::VoiceTake) {
            self.block_power += f64::from(10f32.powf(mic_db / 10.0));
            self.block_frames += 1;
            if self.block_frames == BLOCK_FRAMES {
                let db = (10.0 * (self.block_power / BLOCK_FRAMES as f64 + 1e-12).log10()) as f32;
                self.block_power = 0.0;
                self.block_frames = 0;
                let db = db.max(GATED_FLOOR_DBFS);
                self.floor_db = Some(self.floor_db.map_or(db, |f| f.min(db)));
                block_db = Some(db);
            }
        }

        match self.stage {
            Stage::MusicTake => {
                self.record(reference, mic, mic_db);
                self.music_gap_run = if playing { 0 } else { self.music_gap_run + 1 };
                if self.music_gap_run >= MUSIC_GAP_FRAMES {
                    self.throw_away(Retry::MusicStopped);
                } else if self.muted_run >= MUTED_TAKE_FRAMES {
                    self.throw_away(Retry::MicSilent);
                } else if self.recorder.as_ref().is_some_and(Recorder::done) {
                    self.music = self.recorder.take().map(Recorder::finish);
                    self.enter(Stage::VoiceCheck);
                }
            }
            Stage::VoiceTake => {
                self.record(reference, mic, mic_db);
                self.intrusion = if playing { self.intrusion + 1 } else { self.intrusion.saturating_sub(1) };
                if let Some(db) = block_db {
                    self.take_blocks.push(db);
                    let talking = self.floor_db.is_some_and(|f| db > f + VOICE_OVER_FLOOR_DB);
                    self.quiet_blocks = if talking { 0 } else { self.quiet_blocks + 1 };
                }
                // A microphone that goes silent between words is normal
                // here (a noise gate does that); a take with no voice in it
                // is caught when it ends.
                if self.intrusion >= INTRUSION_FRAMES {
                    self.throw_away(Retry::SpeakersNotSilent);
                } else if self.recorder.as_ref().is_some_and(Recorder::done) {
                    self.finish_voice();
                }
            }
            _ => {}
        }
    }

    fn record(&mut self, reference: &[f32], mic: &[f32], mic_db: f32) {
        let Some(recorder) = self.recorder.as_mut() else { return };
        recorder.push(reference, mic);
        self.take_frames += 1;
        self.bar_peak = self.bar_peak.max(bar_height(mic_db));
        // Bar k is complete once the take is k+1 bars long.
        while self.bars.len() < BARS && self.take_frames * BARS >= (self.bars.len() + 1) * self.take_want {
            self.bars.push(self.bar_peak);
            self.bar_peak = 0.0;
        }
    }

    fn finish_voice(&mut self) {
        let Some(voice) = self.recorder.take().map(Recorder::finish) else { return };
        if talk_seconds(&self.take_blocks) < MIN_TALK_S {
            self.throw_away(Retry::NoVoice);
            return;
        }
        match self.music.take() {
            Some(music) => {
                self.effects.push_back(Effect::Analyse { music, voice });
                self.progress = (0, 0);
                self.enter(Stage::Working);
            }
            // Cannot happen: the voice step follows a kept music take.
            None => self.restart(),
        }
    }

    /// A button or link was pressed. Presses that do nothing on the
    /// current screen are ignored.
    pub fn press(&mut self, action: Action) {
        match (self.stage, action) {
            (Stage::MusicCheck, Action::Primary) if self.music_ready() => self.start_take(Stage::MusicTake),
            (Stage::VoiceCheck, Action::Primary) if self.voice_ready() => self.start_take(Stage::VoiceTake),
            (Stage::Result, Action::Primary) => {
                let better = self.outcome.as_ref().filter(|o| !o.already_best()).map(|o| o.best.measured.tuning);
                if let (Some(tuning), false) = (better, self.applied) {
                    self.applied = true;
                    self.effects.push_back(Effect::Apply(tuning));
                }
            }
            (Stage::Result, Action::OpenReport) => {
                if let Some(path) = &self.report {
                    self.effects.push_back(Effect::OpenReport(path.clone()));
                }
            }
            (Stage::Result, Action::Secondary) | (Stage::Failed, Action::Primary) => self.restart(),
            _ => {}
        }
    }

    /// The analysis reports how far it is.
    pub fn progress(&mut self, done: usize, total: usize) {
        if self.stage == Stage::Working {
            self.progress = (done.min(total), total);
        }
    }

    /// The analysis is over. `report` is where the report was saved, if it
    /// could be.
    pub fn analysed(&mut self, result: Result<Outcome, String>, report: Option<PathBuf>) {
        if self.stage != Stage::Working {
            return;
        }
        match result {
            Ok(outcome) => {
                self.outcome = Some(Box::new(outcome));
                self.report = report;
                self.applied = false;
                self.stage = Stage::Result;
            }
            Err(reason) => {
                self.failure = reason;
                self.stage = Stage::Failed;
            }
        }
    }

    // ---------------------------------------------------- transitions --

    fn restart(&mut self) {
        let effects = std::mem::take(&mut self.effects);
        *self = Self::new();
        self.effects = effects;
    }

    /// Move to a waiting stage with fresh detectors.
    fn enter(&mut self, stage: Stage) {
        self.stage = stage;
        self.recorder = None;
        self.waited_s = 0.0;
        self.starved_s = 0.0;
        self.music_gap_run = 0;
        self.intrusion = 0;
        self.block_power = 0.0;
        self.block_frames = 0;
        self.take_blocks.clear();
        self.quiet_blocks = 0;
        self.bars.clear();
        self.bar_peak = 0.0;
        self.take_frames = 0;
    }

    fn start_take(&mut self, stage: Stage) {
        let seconds = if stage == Stage::MusicTake { MUSIC_SECONDS } else { VOICE_SECONDS };
        let floor = self.floor_db;
        self.enter(stage);
        // What the room sounded like while waiting still counts.
        self.floor_db = floor;
        self.retry = None;
        self.take_want = frames_for(seconds);
        self.recorder = Some(Recorder::new(seconds));
    }

    /// Drop the take being recorded and go back to waiting, saying why.
    fn throw_away(&mut self, why: Retry) {
        let back_to = match self.stage {
            Stage::MusicTake => Stage::MusicCheck,
            Stage::VoiceTake => Stage::VoiceCheck,
            _ => return,
        };
        self.enter(back_to);
        self.floor_db = None;
        self.retry = Some(why);
    }

    // ------------------------------------------------------ questions --

    fn starved(&self) -> bool {
        self.starved_s > STARVED_CHECK_S
    }

    fn muted(&self) -> bool {
        self.muted_run >= MUTED_FRAMES
    }

    fn music_playing(&self) -> bool {
        self.recent.iter().filter(|p| **p).count() >= PLAYING_FRAMES
    }

    fn speakers_silent(&self) -> bool {
        self.recent.len() >= FRAMES_PER_S
            && self.recent.iter().rev().take(FRAMES_PER_S).filter(|p| **p).count() <= SILENT_SLACK_FRAMES
    }

    fn listening(&self) -> bool {
        self.heard_audio && !self.starved()
    }

    /// Music is playing and the microphone hears it. A microphone that is
    /// silent while nothing plays may just be gated.
    fn music_ready(&self) -> bool {
        self.listening() && self.music_playing() && !self.muted()
    }

    fn voice_ready(&self) -> bool {
        self.listening() && self.speakers_silent()
    }

    fn seconds_left(&self) -> usize {
        self.take_want.saturating_sub(self.take_frames).div_ceil(FRAMES_PER_S)
    }

    // ----------------------------------------------------------- view --

    pub fn view(&self) -> View {
        match self.stage {
            Stage::MusicCheck => self.view_music_check(),
            Stage::MusicTake => self.view_take(
                "Step 1 of 2",
                "Recording the music",
                "Stay quiet and let it play.",
                Status { tone: Tone::Live, text: "Recording".into() },
            ),
            Stage::VoiceCheck => self.view_voice_check(),
            Stage::VoiceTake => {
                let status = if self.quiet_blocks >= QUIET_HINT_BLOCKS {
                    Status { tone: Tone::Warn, text: "Can't hear you. Keep talking.".into() }
                } else {
                    Status { tone: Tone::Live, text: "Recording".into() }
                };
                self.view_take("Step 2 of 2", "Recording your voice", "Keep talking until the countdown ends.", status)
            }
            Stage::Working => self.view_working(),
            Stage::Result => self.view_result(),
            Stage::Failed => self.view_failed(),
        }
    }

    /// The trouble that stops either waiting screen, if any.
    fn trouble(&self) -> Option<Status> {
        if !self.heard_audio && !self.starved() {
            Some(Status { tone: Tone::Idle, text: "Opening the microphone...".into() })
        } else if self.starved() {
            Some(Status { tone: Tone::Warn, text: "No sound is arriving. Check Microphone in the tray menu.".into() })
        } else {
            None
        }
    }

    fn start_button(&self, enabled: bool) -> Vec<Button> {
        vec![Button { label: "Start".into(), kind: ButtonKind::Primary, enabled, action: Action::Primary }]
    }

    fn view_music_check(&self) -> View {
        let (title, body) = match self.retry {
            Some(Retry::MusicStopped) => (
                "The music stopped",
                "That recording can't be used. Put on something that keeps playing for 40 seconds, then press Start.",
            ),
            Some(Retry::MicSilent) => (
                "The microphone went silent",
                "That recording can't be used. Check that your microphone is not muted, then press Start.",
            ),
            Some(_) => (
                "The sound cut out",
                "That recording can't be used. Check Microphone and Speaker in the tray menu, then press Start.",
            ),
            None => (
                "Play some music",
                "Put on a song at your usual volume. Calibrate records 40 seconds of it, then 20 seconds of your \
                 voice. Both recordings stay on this computer.",
            ),
        };
        let ready = self.music_ready();
        let status = self.trouble().unwrap_or_else(|| {
            if ready {
                Status { tone: Tone::Good, text: "Music is playing. Press Start, then stay quiet.".into() }
            } else if self.music_playing() {
                Status {
                    tone: Tone::Warn,
                    text: "Music is playing, but your microphone hears nothing. Is it muted?".into(),
                }
            } else if self.waited_s > HINT_AFTER_S {
                Status {
                    tone: Tone::Warn,
                    text: "Still no music. If a song is playing, check Speaker in the tray menu.".into(),
                }
            } else {
                Status { tone: Tone::Idle, text: "Waiting for music...".into() }
            }
        });
        View {
            step: "Step 1 of 2".into(),
            title: title.into(),
            body: body.into(),
            countdown: None,
            strip: Strip::Listening { bars: self.live.iter().copied().collect(), ready },
            status: Some(status),
            link: None,
            buttons: self.start_button(ready),
        }
    }

    fn view_voice_check(&self) -> View {
        let (title, body) = match self.retry {
            Some(Retry::SpeakersNotSilent) => (
                "Something was playing",
                "That recording can't be used. Your voice has to be recorded on its own: pause all sound, then \
                 press Start.",
            ),
            Some(Retry::NoVoice) => (
                "Didn't hear you",
                "There was not enough talking in that recording. Press Start and keep talking until the countdown \
                 ends.",
            ),
            Some(_) => (
                "The sound cut out",
                "That recording can't be used. Check Microphone and Speaker in the tray menu, then press Start.",
            ),
            None => (
                "Now your voice",
                "Pause the music. Then press Start and talk for 20 seconds from where you usually sit. Counting \
                 out loud works.",
            ),
        };
        let ready = self.voice_ready();
        let status = self.trouble().unwrap_or_else(|| {
            if ready {
                Status { tone: Tone::Good, text: "It's quiet. Press Start, then talk.".into() }
            } else {
                Status { tone: Tone::Warn, text: "Something is still playing. Pause it first.".into() }
            }
        });
        View {
            step: "Step 2 of 2".into(),
            title: title.into(),
            body: body.into(),
            countdown: None,
            strip: Strip::Listening { bars: self.live.iter().copied().collect(), ready },
            status: Some(status),
            link: None,
            buttons: self.start_button(ready),
        }
    }

    fn view_take(&self, step: &str, title: &str, body: &str, status: Status) -> View {
        let left = self.seconds_left();
        View {
            step: step.into(),
            title: title.into(),
            body: body.into(),
            countdown: Some(format!("{}:{:02}", left / 60, left % 60)),
            strip: Strip::Recording { bars: self.bars.clone() },
            status: Some(status),
            link: None,
            buttons: Vec::new(),
        }
    }

    fn view_working(&self) -> View {
        let (done, total) = self.progress;
        let text = if total == 0 { "Getting ready...".to_string() } else { format!("{done} of {total} settings tried") };
        View {
            step: "Almost done".into(),
            title: "Finding the best setting".into(),
            body: "Trying every setting on your two recordings. You can play your music again.".into(),
            countdown: None,
            strip: Strip::Progress { done, total },
            status: Some(Status { tone: Tone::Idle, text }),
            link: None,
            buttons: Vec::new(),
        }
    }

    fn view_result(&self) -> View {
        let Some(outcome) = self.outcome.as_deref() else { return self.view_failed() };
        let best = &outcome.best;
        let name = describe(best.measured.tuning);
        let again = Button {
            label: "Calibrate again".into(),
            kind: ButtonKind::Secondary,
            enabled: true,
            action: Action::Secondary,
        };
        let row = |label: &str, r: &Ranked, strong: bool| {
            r.measured.removed_db().map(|db| CompareRow { label: label.into(), db: db as f32, strong })
        };
        let caption = "Music taken out of your microphone. More is better.".to_string();

        let (title, body, rows, buttons) = if outcome.already_best() {
            (
                "Already on the best setting".to_string(),
                format!("{name}. Nothing to change, so you can close this window."),
                vec![row("Now", best, true)],
                vec![again],
            )
        } else {
            let before = outcome.current.as_ref();
            if self.applied {
                (
                    "Setting applied".to_string(),
                    format!("rust-aec now uses {name}. You can close this window."),
                    vec![before.and_then(|c| row("Before", c, false)), row("Now", best, true)],
                    vec![
                        Button {
                            label: "Applied".into(),
                            kind: ButtonKind::Done,
                            enabled: false,
                            action: Action::Primary,
                        },
                        again,
                    ],
                )
            } else {
                (
                    "Found a better setting".to_string(),
                    format!("{name}. {}", voice_note(best)),
                    vec![before.and_then(|c| row("Now", c, false)), row("New", best, true)],
                    vec![
                        Button {
                            label: "Use this setting".into(),
                            kind: ButtonKind::Primary,
                            enabled: true,
                            action: Action::Primary,
                        },
                        again,
                    ],
                )
            }
        };

        // One thing went wrong enough to say so here; the report has the rest.
        let (status, link) = match (outcome.warnings.first(), &self.report) {
            (Some(warning), _) => (Some(Status { tone: Tone::Warn, text: warning.clone() }), None),
            (None, Some(path)) => (
                None,
                Some(Link {
                    lead: "Report saved, with the recommended settings:".into(),
                    path: path.display().to_string(),
                }),
            ),
            (None, None) => (Some(Status { tone: Tone::Idle, text: "The report could not be saved.".into() }), None),
        };

        View {
            step: "Result".into(),
            title,
            body,
            countdown: None,
            strip: Strip::Compare { rows: rows.into_iter().flatten().collect(), caption },
            status,
            link,
            buttons,
        }
    }

    fn view_failed(&self) -> View {
        let mut reason = self.failure.trim().trim_end_matches('.').to_string();
        if reason.is_empty() {
            reason = "something went wrong".into();
        }
        let reason = capitalise(&reason);
        View {
            step: "No result".into(),
            title: "Calibration didn't finish".into(),
            body: format!("{reason}. Check Microphone and Speaker in the tray menu, then try again."),
            countdown: None,
            strip: Strip::Empty,
            status: None,
            link: None,
            buttons: vec![Button {
                label: "Try again".into(),
                kind: ButtonKind::Primary,
                enabled: true,
                action: Action::Primary,
            }],
        }
    }
}

fn capitalise(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// What the best setting does to the voice, in one sentence.
fn voice_note(best: &Ranked) -> String {
    let cut = best.measured.voice_dropped.unwrap_or(0.0) * 100.0;
    let lost_db = -best.measured.voice_kept_db.unwrap_or(0.0);
    if cut < 3.0 && lost_db < 1.5 {
        "Your voice is left as it is.".to_string()
    } else if cut >= 3.0 {
        format!("It trims about {cut:.0}% of your voice.")
    } else {
        format!("Your voice comes out {lost_db:.0} dB quieter.")
    }
}

/// Seconds of talking in a voice take, from its 100 ms block levels:
/// blocks well above the quietest ones. A take of steady room noise has
/// none, however loud the room is; so has a muted microphone.
fn talk_seconds(blocks: &[f32]) -> f64 {
    if blocks.is_empty() {
        return 0.0;
    }
    let mut sorted: Vec<f32> = blocks.iter().map(|db| db.max(GATED_FLOOR_DBFS)).collect();
    sorted.sort_by(f32::total_cmp);
    let floor = sorted[sorted.len() / 20];
    let talking = sorted.iter().filter(|db| **db > floor + VOICE_OVER_FLOOR_DB).count();
    talking as f64 * BLOCK_FRAMES as f64 / FRAMES_PER_S as f64
}

#[cfg(test)]
mod tests;
pub mod samples;
