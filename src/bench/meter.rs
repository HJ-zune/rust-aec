// Meter: scores a bench run (item B3).
//
// Takes a Scene (microphone signal with its known parts: echo, voice, noise)
// and the canceller's output for that microphone signal, and says in plain
// numbers what the canceller did:
//
//   - how much of the music it removed while nobody spoke, and how long it
//     took to get there                                        (echo.rs)
//   - how much of the voice it kept while music and talker ran together,
//     how evenly it kept it, and how much music was left        (voice.rs)
//   - the same voice figures with no music at all, as a baseline
//
// The output is late by the pipeline's latency, so the meter first finds
// that lag (lag.rs) and lines the output up with the Scene. The pipeline
// also delays low frequencies longer than high ones; before the voice is
// scored that fixed phase response is measured and undone (equalise.rs).
//
// The voice figures, the echo figures during double talk and the "band"
// echo figures are measured between ANALYSIS_BAND_HZ only (stft.rs).
//
// Every dB figure is clamped to +-DB_LIMIT (the distortion ratio to
// +-SDR_LIMIT_DB), and a figure that cannot be measured is None, so a Score
// never holds NaN or infinity.

mod echo;
mod equalise;
mod gaps;
mod lag;
mod stft;
#[cfg(test)]
mod tests;
mod voice;

use std::borrow::Cow;
use std::fmt;

use super::{SAMPLE_RATE, Scene, SegmentKind};

pub use lag::{LagEstimate, find_lag};

/// Every level ratio in a Score stays within plus or minus this many dB.
pub const DB_LIMIT: f64 = 100.0;
/// The voice signal-to-distortion ratio stays within plus or minus this.
/// At the upper limit no distortion could be measured.
pub const SDR_LIMIT_DB: f64 = 60.0;

/// The band the frequency-domain figures cover, in Hz (about 150 Hz to
/// 8 kHz). Below it the pipeline's own high-pass removes sound whatever the
/// canceller does.
pub const ANALYSIS_BAND_HZ: (f64, f64) = (164.0625, 8039.0625);
/// Width of the bands the voice is scored in, in Hz.
pub const BAND_WIDTH_HZ: f64 = 562.5;

/// Knobs of the meter. `MeterOptions::default()` is what the bench uses.
#[derive(Debug, Clone, PartialEq)]
pub struct MeterOptions {
    /// Skipped at both ends of every segment, in ms. Segment edges are
    /// approximate: the room rings on after the music stops. Never more
    /// than a quarter of the segment, so short segments keep their middle.
    pub guard_ms: f64,
    /// Lag of the output behind the microphone in samples, when the caller
    /// knows it. The pipeline's nominal latency is good enough: the phase
    /// correction takes up an error of a few hundred samples. `None` makes
    /// the meter search for it.
    pub known_lag: Option<usize>,
    /// Longest lag the search considers, in ms.
    pub max_lag_ms: f64,
    /// Undo the pipeline's fixed phase response before scoring the voice.
    /// Leave on; off is for looking at what it does.
    pub equalise: bool,
    /// Window of the short-time echo removal used for convergence, in ms.
    /// It moves in steps of an eighth of its length.
    pub window_ms: f64,
    /// Converged means within this many dB of the settled figure.
    pub settle_within_db: f64,
    /// Share of the later windows that may dip out again without the
    /// convergence point moving. 0 demands that every later window holds.
    pub dip_tolerance: f64,
    /// A piece of voice counts as dropped when it is cut by more than this
    /// many dB.
    pub drop_db: f64,
    /// The "high" voice band starts at the first band edge at or above
    /// this, in Hz. Bands start at 164 Hz and are 562.5 Hz wide, so the
    /// default 1200 means 1289 Hz.
    pub high_band_hz: f64,
}

impl Default for MeterOptions {
    fn default() -> Self {
        Self {
            guard_ms: 300.0,
            known_lag: None,
            max_lag_ms: 300.0,
            equalise: true,
            window_ms: 400.0,
            settle_within_db: 3.0,
            dip_tolerance: 0.1,
            drop_db: 10.0,
            high_band_hz: 1200.0,
        }
    }
}

impl MeterOptions {
    /// Guard for a segment of `len` samples.
    fn guard_samples(&self, len: usize) -> usize {
        // NaN and negative values count as no guard.
        let guard = (self.guard_ms.max(0.0) / 1000.0 * SAMPLE_RATE as f64) as usize;
        guard.min(len / 4)
    }
}

/// Echo removal in one music-only segment. Each figure means the same as
/// the figure of that name in `Score`, for this segment alone.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MusicSegmentScore {
    /// Where the segment starts and ends in the scene, in seconds.
    pub start_s: f64,
    pub end_s: f64,
    /// Echo removed over the second half of the segment, all frequencies,
    /// in dB. Higher is better.
    pub echo_removed_db: Option<f64>,
    /// Echo over noise in the second half, all frequencies, in dB.
    pub echo_to_noise_db: Option<f64>,
    /// Echo removed over the second half, 150 Hz to 8 kHz only, in dB.
    /// Higher is better.
    pub echo_removed_band_db: Option<f64>,
    /// The same over the whole segment (inside the guards). Lower than the
    /// settled figure when the canceller had to (re)learn here.
    pub echo_removed_band_whole_db: Option<f64>,
    /// Echo over noise in the second half, 150 Hz to 8 kHz, in dB: the most
    /// that could be removed there.
    pub echo_to_noise_band_db: Option<f64>,
    /// Seconds from the start of this segment until the echo removal in the
    /// band stays within 3 dB of this segment's settled figure.
    pub convergence_s: Option<f64>,
}

/// What the canceller did in one bench run. See the field notes for the
/// meaning, unit and good direction of each figure.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Score {
    /// Lag of the output behind the microphone that the figures were
    /// computed with, in samples and in ms. Not a quality figure.
    pub lag_samples: usize,
    pub lag_ms: f64,
    /// How well the output matched at that lag, 0 to 1 (1 when the caller
    /// supplied the lag). A found lag is safe above about 0.3. Below that,
    /// which happens when the canceller left next to nothing of the
    /// microphone signal in a scene without a talker, check it against the
    /// pipeline's nominal latency or supply that as `known_lag`.
    pub lag_confidence: f64,
    /// True when the pipeline's fixed phase response (low frequencies later
    /// than high ones) could be measured and was undone before the voice was
    /// scored. False with voice figures present means they may read too low.
    pub phase_corrected: bool,
    /// Samples of the output that were NaN or infinite. They are scored as
    /// zeros. Anything but 0 means the canceller broke.
    pub bad_samples: usize,

    /// Echo removed while only music plays, all frequencies, in dB: echo
    /// power in over total power out, over the second half of every
    /// music-only segment (the first half is left for learning). Higher is
    /// better; 0 means nothing was removed. Flattered by the pipeline's
    /// high-pass, which removes echo below about 90 Hz with any settings:
    /// compare settings on `echo_removed_band_db`.
    pub echo_removed_db: Option<f64>,
    /// Echo over noise in the same stretches, all frequencies, in dB: what
    /// `echo_removed_db` could reach if the noise came through untouched.
    /// The high-pass also removes rumble, so the figure can exceed this.
    pub echo_to_noise_db: Option<f64>,
    /// Echo removed while only music plays, between 150 Hz and 8 kHz only,
    /// in dB. Same stretches, same reading as `echo_removed_db`, but the
    /// high-pass does not reach this band, so this is the canceller's own
    /// work. Higher is better.
    pub echo_removed_band_db: Option<f64>,
    /// Echo over noise between 150 Hz and 8 kHz in the same stretches, in
    /// dB. `echo_removed_band_db` cannot exceed this while the noise comes
    /// through; within about 3 dB of it the removal is limited by the noise,
    /// not by the canceller.
    pub echo_to_noise_band_db: Option<f64>,
    /// Seconds from the start of the first music-only segment until the
    /// short-time echo removal (400 ms windows, 150 Hz to 8 kHz) comes
    /// within 3 dB of that segment's settled figure and stays there, give or
    /// take brief dips. Lower is better. `None` when there is no music-only
    /// segment or the removal never holds. A value beyond half the segment
    /// means the settled figure itself was still improving.
    pub convergence_s: Option<f64>,
    /// The same figures for each music-only segment, in scene order.
    pub music_segments: Vec<MusicSegmentScore>,

    /// Voice kept during double talk, in dB: energy of the voice that came
    /// through over the energy that went in (150 Hz to 8 kHz). 0 is all of
    /// it; negative is quieter or missing. Closer to 0 is better. The
    /// pipeline itself costs a few tenths of a dB.
    pub voice_kept_db: Option<f64>,
    /// The same for the voice above about 1.3 kHz only (`high_band_hz`).
    /// Well below `voice_kept_db` means the top of the voice is cut: the
    /// muffled, underwater sound.
    pub voice_kept_high_db: Option<f64>,
    /// Voice signal-to-distortion ratio during double talk, in dB. The kept
    /// voice is split into a steady part (each 562 Hz band at its own
    /// long-term gain, as a fixed filter would leave it) and the rest (gain
    /// that jumps from moment to moment: gating, pumping, dropped
    /// syllables). This is steady over rest. Higher is better. Around 0 the
    /// voice is as much distortion as voice; at `SDR_LIMIT_DB` none could be
    /// measured. A voice that is only quieter, later or evenly filtered
    /// scores high: read the level and tone from the two figures above.
    /// `None` when less than a thousandth of the voice was kept.
    pub voice_sdr_db: Option<f64>,
    /// Share of the voice (by energy, 0 to 1) that was cut by more than
    /// 10 dB during double talk: the dropped words. Lower is better. Judged
    /// only on the pieces of voice that stand clear of the leftover music
    /// (see `voice_judged_share`); `None` when hardly any do.
    pub voice_dropped_share: Option<f64>,
    /// Share of the voice energy in double talk that `voice_dropped_share`
    /// was judged on, 0 to 1. The quietest pieces of voice are the ones
    /// that cannot be judged, and the ones a canceller drops first, so with
    /// a low share here the dropped share is an underestimate.
    pub voice_judged_share: Option<f64>,
    /// Echo removed while the talker speaks (150 Hz to 8 kHz), in dB: echo
    /// power in over everything in the output that is not kept voice. Noise
    /// and voice distortion count as leftover echo too, so this is a
    /// cautious figure: the real removal is this or better. Higher is
    /// better. Compare with `echo_removed_band_db`: the music must still be
    /// removed while the talker speaks.
    pub doubletalk_echo_removed_db: Option<f64>,
    /// The same, counting only leftover that is a scaled copy of the echo.
    /// An upper limit, and for a real canceller far too kind (its leftover
    /// is mostly not such a copy): the truth lies between the two, near the
    /// cautious figure unless the voice is badly distorted.
    pub doubletalk_echo_removed_high_db: Option<f64>,
    /// Share of the voice energy in double talk that could be scored, 0 to
    /// 1. It drops when the voice and the echo sound alike.
    pub doubletalk_scored_share: Option<f64>,

    /// Echo removed in the gaps of speech during double talk (between
    /// phrases, where no voice hides the music), in dB, band-limited like
    /// `echo_removed_band_db`. Set it against that figure: clearly lower
    /// means the music comes up around the talker's speech.
    pub talk_gap_echo_removed_db: Option<f64>,
    /// How much the removal in those gaps moves from one tenth of a second
    /// to the next: its standard deviation in dB. High means the leftover
    /// music pumps. Lower is better; compare with `music_wobble_db`.
    pub talk_gap_wobble_db: Option<f64>,
    /// The same wobble on settled music with nobody talking: the baseline,
    /// since removal always moves a little with the music itself.
    pub music_wobble_db: Option<f64>,
    /// Seconds of speech gaps behind the two gap figures.
    pub talk_gap_scored_s: f64,

    /// Voice kept with no music at all, in dB: the baseline, what the
    /// pipeline does to a voice when there is nothing to cancel. Closer to
    /// 0 is better.
    pub voice_only_kept_db: Option<f64>,
    /// The same above about 1.3 kHz only.
    pub voice_only_kept_high_db: Option<f64>,
    /// Voice signal-to-distortion ratio with no music, in dB. Higher is
    /// better.
    pub voice_only_sdr_db: Option<f64>,
    /// Share of the voice cut by more than 10 dB with no music, 0 to 1.
    pub voice_only_dropped_share: Option<f64>,
    /// Share of the voice energy that was judged on, 0 to 1.
    pub voice_only_judged_share: Option<f64>,

    /// Seconds of audio behind the figures of each kind. Figures from less
    /// than a second or two are rough.
    pub music_scored_s: f64,
    pub doubletalk_scored_s: f64,
    pub voice_only_scored_s: f64,
}

impl Score {
    /// True when the echo removal in the band is within 3 dB of what the
    /// noise floor allows, so the canceller could not have scored higher on
    /// this scene.
    pub fn echo_is_noise_limited(&self) -> bool {
        match (self.echo_removed_band_db, self.echo_to_noise_band_db) {
            (Some(removed), Some(bound)) => removed >= bound - 3.0,
            _ => false,
        }
    }

    /// The score as one short block of text.
    pub fn summary(&self) -> String {
        self.to_string()
    }
}

fn db(v: Option<f64>) -> String {
    v.map_or_else(|| "n/a".to_string(), |v| format!("{v:.1} dB"))
}

fn seconds(v: Option<f64>) -> String {
    v.map_or_else(|| "n/a".to_string(), |v| format!("{v:.2} s"))
}

fn percent(v: Option<f64>) -> String {
    v.map_or_else(|| "n/a".to_string(), |v| format!("{:.0} %", v * 100.0))
}

impl fmt::Display for Score {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "lag            {:.1} ms ({} samples), match {:.2}",
            self.lag_ms, self.lag_samples, self.lag_confidence
        )?;
        if self.bad_samples > 0 {
            writeln!(f, "BROKEN OUTPUT  {} samples were NaN or infinite", self.bad_samples)?;
        }
        writeln!(
            f,
            "echo removed   {} in 150 Hz-8 kHz (noise allows {}{}), settled in {}, from {:.1} s of music",
            db(self.echo_removed_band_db),
            db(self.echo_to_noise_band_db),
            if self.echo_is_noise_limited() { ": at the noise floor" } else { "" },
            seconds(self.convergence_s),
            self.music_scored_s
        )?;
        writeln!(
            f,
            "               {} over all frequencies (noise allows {})",
            db(self.echo_removed_db),
            db(self.echo_to_noise_db)
        )?;
        if self.music_segments.len() > 1 {
            for (i, m) in self.music_segments.iter().enumerate() {
                writeln!(
                    f,
                    "  music {} at {:.1}-{:.1} s: {} settled, {} whole, settled in {}",
                    i + 1,
                    m.start_s,
                    m.end_s,
                    db(m.echo_removed_band_db),
                    db(m.echo_removed_band_whole_db),
                    seconds(m.convergence_s)
                )?;
            }
        }
        writeln!(
            f,
            "double talk    voice kept {} (high band {}), SDR {}, dropped {} (judged on {}), from {:.1} s",
            db(self.voice_kept_db),
            db(self.voice_kept_high_db),
            db(self.voice_sdr_db),
            percent(self.voice_dropped_share),
            percent(self.voice_judged_share),
            self.doubletalk_scored_s
        )?;
        writeln!(
            f,
            "               echo removed {} (at most {}), scored {} of the voice",
            db(self.doubletalk_echo_removed_db),
            db(self.doubletalk_echo_removed_high_db),
            percent(self.doubletalk_scored_share)
        )?;
        if self.talk_gap_echo_removed_db.is_some() {
            writeln!(
                f,
                "               in the gaps of speech: echo removed {}, moving by {} (by {} with nobody talking), from {:.1} s",
                db(self.talk_gap_echo_removed_db),
                db(self.talk_gap_wobble_db),
                db(self.music_wobble_db),
                self.talk_gap_scored_s
            )?;
        }
        if !self.phase_corrected && (self.voice_kept_db.is_some() || self.voice_only_kept_db.is_some()) {
            writeln!(f, "               (phase response not corrected: voice figures may read low)")?;
        }
        write!(
            f,
            "voice alone    voice kept {} (high band {}), SDR {}, dropped {}, from {:.1} s",
            db(self.voice_only_kept_db),
            db(self.voice_only_kept_high_db),
            db(self.voice_only_sdr_db),
            percent(self.voice_only_dropped_share),
            self.voice_only_scored_s
        )
    }
}

/// Power ratio in dB, clamped to +-DB_LIMIT. `None` when there is nothing
/// on either side or the inputs are not numbers.
fn ratio_db(num: f64, den: f64) -> Option<f64> {
    if !num.is_finite() || !den.is_finite() || (num <= 0.0 && den <= 0.0) {
        None
    } else if den <= 0.0 {
        Some(DB_LIMIT)
    } else if num <= 0.0 {
        Some(-DB_LIMIT)
    } else {
        Some((10.0 * (num / den).log10()).clamp(-DB_LIMIT, DB_LIMIT))
    }
}

/// Score `cleaned`, the canceller's output for `scene.mic`, with the default
/// options. Never panics; whatever cannot be measured is `None`.
pub fn score(scene: &Scene, cleaned: &[f32]) -> Score {
    score_with(scene, cleaned, &MeterOptions::default())
}

/// Score with explicit options.
pub fn score_with(scene: &Scene, cleaned: &[f32], opts: &MeterOptions) -> Score {
    // A broken canceller can emit NaN. Count it, then score it as silence so
    // the sums stay finite.
    let bad_samples = cleaned.iter().filter(|v| !v.is_finite()).count();
    let cleaned: Cow<'_, [f32]> = if bad_samples == 0 {
        Cow::Borrowed(cleaned)
    } else {
        Cow::Owned(cleaned.iter().map(|v| if v.is_finite() { *v } else { 0.0 }).collect())
    };

    let found = match opts.known_lag {
        Some(samples) => LagEstimate { samples: samples.min(cleaned.len()), confidence: 1.0 },
        None => {
            let max_ms = if opts.max_lag_ms.is_finite() { opts.max_lag_ms.clamp(0.0, 10_000.0) } else { 300.0 };
            find_lag(scene, &cleaned, (max_ms / 1000.0 * SAMPLE_RATE as f64) as usize)
        }
    };
    // From here on aligned[t] belongs to scene.mic[t].
    let aligned = cleaned.get(found.samples..).unwrap_or(&[]);
    let music = echo::score_music(scene, aligned, opts);

    // The voice fit needs every frequency in step, not just on average.
    let in_step = if opts.equalise { equalise::equalise(scene, aligned) } else { None };
    let phase_corrected = in_step.is_some();
    let in_step = in_step.as_deref().unwrap_or(aligned);
    let talk = voice::score_voice(scene, in_step, SegmentKind::DoubleTalk, opts);
    let alone = voice::score_voice(scene, in_step, SegmentKind::VoiceOnly, opts);
    let gap = gaps::score_gaps(scene, aligned, opts);

    Score {
        lag_samples: found.samples,
        lag_ms: found.samples as f64 * 1000.0 / SAMPLE_RATE as f64,
        lag_confidence: found.confidence,
        phase_corrected,
        bad_samples,
        echo_removed_db: music.echo_removed_db,
        echo_to_noise_db: music.echo_to_noise_db,
        echo_removed_band_db: music.echo_removed_band_db,
        echo_to_noise_band_db: music.echo_to_noise_band_db,
        convergence_s: music.convergence_s,
        music_segments: music.segments,
        voice_kept_db: talk.kept_db,
        voice_kept_high_db: talk.kept_high_db,
        voice_sdr_db: talk.sdr_db,
        voice_dropped_share: talk.dropped_share,
        voice_judged_share: talk.judged_share,
        doubletalk_echo_removed_db: talk.echo_removed_db,
        doubletalk_echo_removed_high_db: talk.echo_removed_high_db,
        doubletalk_scored_share: talk.scored_share,
        talk_gap_echo_removed_db: gap.talk_gap_removed_db,
        talk_gap_wobble_db: gap.talk_gap_wobble_db,
        music_wobble_db: gap.music_wobble_db,
        talk_gap_scored_s: gap.scored_s,
        voice_only_kept_db: alone.kept_db,
        voice_only_kept_high_db: alone.kept_high_db,
        voice_only_sdr_db: alone.sdr_db,
        voice_only_dropped_share: alone.dropped_share,
        voice_only_judged_share: alone.judged_share,
        music_scored_s: music.scored_s,
        doubletalk_scored_s: talk.scored_s,
        voice_only_scored_s: alone.scored_s,
    }
}
