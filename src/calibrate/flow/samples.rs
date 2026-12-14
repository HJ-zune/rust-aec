// Every screen of the Calibrate window, reached the way a person reaches
// it: by feeding a `Flow` made-up audio and presses. Used by the tests and
// by the picture of each screen the Windows build can draw
// (`rust-aec --render-calibrate <folder>`).

use std::path::PathBuf;

use super::{Action, Effect, Flow, View};
use crate::aec::{FRAME_SIZE, REF_CHANNELS, SAMPLE_RATE};
use crate::calibrate::{Levels, MUSIC_SECONDS, Measured, Outcome, Ranked, VOICE_SECONDS, rank};
use crate::config::{Suppression, Tuning};

/// A small repeatable noise source.
struct Noise(u32);

impl Noise {
    /// Uniform in -1..1.
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / 8_388_608.0 - 1.0
    }
}

/// Made-up audio for driving a flow: what the speakers play and what the
/// microphone hears, in the shapes real music, a room and a voice have.
pub struct Feed {
    noise: Noise,
    at: usize,
}

/// What is going on in the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    /// Nothing plays, nobody talks.
    Quiet,
    /// Music from the speakers.
    Music,
    /// Somebody talking, speakers silent.
    Talking,
    /// Somebody talking into a microphone with a noise gate: digital
    /// silence between phrases.
    TalkingGated,
    /// Music from the speakers, microphone muted.
    MusicMuted,
    /// A muted microphone, speakers silent.
    Muted,
}

impl Default for Feed {
    fn default() -> Self {
        Self::new()
    }
}

impl Feed {
    pub fn new() -> Self {
        Self { noise: Noise(7), at: 0 }
    }

    /// Feed `seconds` of `sound` to the flow, a frame at a time with the
    /// clock ticking, as the window does.
    pub fn play(&mut self, flow: &mut Flow, sound: Sound, seconds: f64) {
        let frames = (seconds * (SAMPLE_RATE / FRAME_SIZE) as f64).round() as usize;
        let mut reference = vec![0.0f32; FRAME_SIZE * REF_CHANNELS];
        let mut mic = vec![0.0f32; FRAME_SIZE];
        for _ in 0..frames {
            for i in 0..FRAME_SIZE {
                let t = (self.at + i) as f32 / SAMPLE_RATE as f32;
                // Two tones under a beat twice a second, swelling and
                // falling back over a few seconds like a song does.
                let beat = 0.35 + 0.65 * (1.0 - (t * 2.0).fract()).powi(3);
                let swell = 0.3 + 0.7 * (t * 0.83).sin().powi(2) * (0.6 + 0.4 * (t * 0.29).cos());
                let music = 0.3 * beat * swell * ((t * 220.0 * 6.283).sin() + 0.6 * (t * 554.0 * 6.283).sin());
                // Syllables four times a second, a breath every third second.
                let syllable = (t * 4.0 * 3.1416).sin().abs().powi(2);
                let phrase = if (t / 3.0).fract() < 0.78 { 1.0 } else { 0.0 };
                let voice = 0.11 * syllable * phrase * self.noise.next();
                let room = 0.002 * self.noise.next();
                let (r, m) = match sound {
                    Sound::Quiet => (0.0, room),
                    Sound::Music => (music, 0.12 * music + room),
                    Sound::Talking => (0.0, voice + room),
                    Sound::TalkingGated => (0.0, if phrase > 0.0 { voice + room } else { 0.0 }),
                    Sound::MusicMuted => (music, 0.0),
                    Sound::Muted => (0.0, 0.0),
                };
                reference[i * REF_CHANNELS] = r;
                reference[i * REF_CHANNELS + 1] = r;
                mic[i] = m;
            }
            self.at += FRAME_SIZE;
            flow.audio(&reference, &mic, false);
            flow.tick(FRAME_SIZE as f64 / SAMPLE_RATE as f64);
        }
    }
}

fn tuning(suppression: Suppression, filter_blocks: usize, stereo_reference: bool) -> Tuning {
    Tuning { suppression, stereo_reference, filter_blocks, ..Tuning::default() }
}

fn measured(t: Tuning, removed_db: f64, kept_db: f64, dropped: f64) -> Measured {
    Measured {
        tuning: t,
        music_db: Some(removed_db + 0.3),
        gap_db: Some(removed_db - 0.3),
        talk_db: Some(removed_db - 2.0),
        voice_kept_db: Some(kept_db),
        voice_kept_high_db: Some(kept_db - 0.4),
        voice_dropped: Some(dropped),
        pumping_db: Some(0.0),
        settle_s: Some(2.0),
    }
}

/// A made-up result, in the shape of a real one. `current` is the setting
/// in use. The figures are invented: nobody's room is in here.
pub fn outcome(current: Tuning) -> Outcome {
    let best_tuning = tuning(Suppression::Light, 100, false);
    let mut all = vec![
        measured(best_tuning, 21.0, -0.5, 0.01),
        measured(tuning(Suppression::Minimal, 100, false), 18.0, -0.4, 0.0),
        measured(tuning(Suppression::Light, 60, false), 12.0, -0.2, 0.0),
        measured(tuning(Suppression::Stock, 60, false), 19.0, -2.7, 0.14),
    ];
    if !all.iter().any(|m| m.tuning == current) {
        all.push(measured(current, 11.0, -0.2, 0.0));
    }
    let ranked = rank(&all);
    let find = |t: Tuning| ranked.iter().find(|r| r.measured.tuning == t).copied();
    let best: Ranked = find(best_tuning).unwrap_or(ranked[0]);
    Outcome {
        levels: Levels { music_dbfs: -18.0, echo_dbfs: -35.0, voice_dbfs: -30.0, quiet_dbfs: Some(-60.0), mic_peak: 0.4 },
        timing: None,
        current: find(current),
        best,
        ranked,
        warnings: Vec::new(),
        music_only_s: 22.0,
        together_s: 18.0,
        alone_s: 6.0,
    }
}

fn report_path() -> PathBuf {
    PathBuf::from(r"C:\Apps\rust-aec\calibration\report.txt")
}

/// A flow with both takes made, waiting for the analysis.
fn working(feed: &mut Feed) -> Flow {
    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Music, MUSIC_SECONDS);
    feed.play(&mut flow, Sound::Quiet, 1.5);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Talking, VOICE_SECONDS);
    flow
}

/// A flow showing a result for someone using `current`.
fn result(feed: &mut Feed, current: Tuning) -> Flow {
    let mut flow = working(feed);
    while let Some(effect) = flow.take_effect() {
        debug_assert!(matches!(effect, Effect::Analyse { .. }));
    }
    flow.analysed(Ok(outcome(current)), Some(report_path()));
    flow
}

/// Every screen, in the order a person meets them, then the ones for takes
/// that cannot be used. The names are file names for the pictures.
pub fn screens() -> Vec<(&'static str, View)> {
    let mut out = Vec::new();
    let mut feed = Feed::new();
    let default = Tuning::default();

    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::Quiet, 3.0);
    out.push(("01-music-waiting", flow.view()));
    feed.play(&mut flow, Sound::Music, 4.0);
    out.push(("02-music-ready", flow.view()));
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Music, 17.3);
    out.push(("03-music-recording", flow.view()));
    feed.play(&mut flow, Sound::Music, MUSIC_SECONDS - 17.3);
    feed.play(&mut flow, Sound::Music, 2.0);
    out.push(("04-voice-music-still-on", flow.view()));
    feed.play(&mut flow, Sound::Quiet, 4.0);
    out.push(("05-voice-ready", flow.view()));
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Talking, 8.6);
    out.push(("06-voice-recording", flow.view()));
    feed.play(&mut flow, Sound::Talking, VOICE_SECONDS - 8.6);
    flow.progress(12, 30);
    out.push(("07-working", flow.view()));

    let mut flow = result(&mut feed, default);
    out.push(("08-result", flow.view()));
    flow.press(Action::Primary);
    out.push(("09-applied", flow.view()));

    let flow = result(&mut feed, outcome(default).best.measured.tuning);
    out.push(("10-already-best", flow.view()));

    // Takes that cannot be used.
    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Music, 9.0);
    feed.play(&mut flow, Sound::Quiet, 5.5);
    out.push(("11-music-stopped", flow.view()));

    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::Music, 2.0);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Music, MUSIC_SECONDS);
    feed.play(&mut flow, Sound::Quiet, 1.5);
    flow.press(Action::Primary);
    feed.play(&mut flow, Sound::Quiet, 6.0);
    out.push(("12-voice-cant-hear-you", flow.view()));
    feed.play(&mut flow, Sound::Quiet, VOICE_SECONDS - 6.0 + 2.0);
    out.push(("13-voice-didnt-hear-you", flow.view()));

    let mut flow = Flow::new();
    feed.play(&mut flow, Sound::MusicMuted, 3.0);
    out.push(("14-microphone-muted", flow.view()));

    let mut flow = working(&mut feed);
    flow.analysed(Err("no setting could be scored on these takes".into()), None);
    out.push(("15-failed", flow.view()));

    out
}
