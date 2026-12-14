// Tuning sweep (bench item B5): run the bench across the tuning keys and
// write the results as tables.
//
// For each scene (room + music + talker at known levels) every case (one
// combination of filter_blocks, suppression, mic_delay_ms and mono or stereo
// reference) goes through the offline pipeline and the meter. The tables go
// into docs/rust-aec/BENCH.md between marker comments, so the text around
// them (how to read the table, which rows justify which default) is kept
// when the tables are regenerated.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail};

use super::meter::{self, Score};
use super::offline::{self, Stats};
use super::room::{MusicKind, SceneSpec, scene_levels, write_scene_wavs};
use super::{SAMPLE_RATE, Scene, SegmentKind};
use crate::config::{Suppression, Tuning};

/// One combination of settings to run.
#[derive(Debug, Clone, PartialEq)]
pub struct Case {
    /// Which part of the sweep this row belongs to (shown as a sub-heading).
    pub group: &'static str,
    pub tuning: Tuning,
    /// Run with a silent reference: the canceller has nothing to cancel
    /// with, so the row shows what the pipeline does on its own.
    pub silent_reference: bool,
}

/// One scene of the sweep, built and ready to run.
pub struct SceneDef {
    /// Short stable name, used in the marker comments and on the command line.
    pub key: &'static str,
    pub title: String,
    /// One or two plain sentences on what the scene is.
    pub note: String,
    pub scene: Scene,
}

/// Result of one case on one scene.
#[derive(Debug, Clone)]
pub struct Row {
    pub case: Case,
    pub score: Score,
    pub stats: Stats,
}

pub const GROUP_BASELINE: &str = "Nothing to cancel with (silent reference)";
pub const GROUP_GRID: &str = "Filter length and suppression (mic delay 40 ms, mono reference)";
pub const GROUP_DELAY: &str = "Microphone delay (default filter length and suppression, mono reference)";
pub const GROUP_STEREO: &str = "Stereo reference (light suppression, mic delay 40 ms)";

/// Filter lengths of the full sweep, in blocks of 4 ms.
pub const SWEEP_BLOCKS: [usize; 8] = [13, 25, 40, 60, 80, 100, 120, 150];
pub const SWEEP_SUPPRESSION: [Suppression; 4] =
    [Suppression::Stock, Suppression::Light, Suppression::Minimal, Suppression::Off];
pub const SWEEP_MIC_DELAY_MS: [usize; 6] = [0, 10, 20, 40, 60, 100];
pub const SWEEP_STEREO_BLOCKS: [usize; 3] = [25, 60, 100];

/// Timeline of the sweep scenes. The first music-only stretch is long
/// because long filters need 15 to 20 s to converge; the last one shows the
/// canceller after the talker has spoken (and, in the "talker moves" scenes,
/// after the room has changed).
pub fn sweep_timeline(quick: bool) -> Vec<(SegmentKind, f64)> {
    if quick {
        vec![
            (SegmentKind::Silence, 0.5),
            (SegmentKind::MusicOnly, 5.0),
            (SegmentKind::DoubleTalk, 4.0),
            (SegmentKind::VoiceOnly, 2.0),
            (SegmentKind::MusicOnly, 3.0),
        ]
    } else {
        vec![
            (SegmentKind::Silence, 1.0),
            (SegmentKind::MusicOnly, 30.0),
            (SegmentKind::DoubleTalk, 20.0),
            (SegmentKind::VoiceOnly, 6.0),
            (SegmentKind::MusicOnly, 12.0),
        ]
    }
}

/// When the talker moves in the "talker moves" scenes: one second into the
/// voice-only stretch, so the canceller meets the changed room when the
/// music comes back.
fn move_time_s(timeline: &[(SegmentKind, f64)]) -> f64 {
    let mut t = 0.0;
    for (kind, seconds) in timeline {
        if *kind == SegmentKind::VoiceOnly {
            return t + 1.0f64.min(seconds / 2.0);
        }
        t += seconds;
    }
    t / 2.0
}

/// A measured case: pink noise at -12 dBFS reads -31 dBFS at the
/// microphone and the voice -35 dBFS, so the voice sits 4 dB under the echo.
pub const VOICE_TO_ECHO_DB: f64 = -4.0;
/// A louder-music case: the voice 10 dB under the echo.
pub const VOICE_TO_ECHO_LOUD_DB: f64 = -10.0;

fn describe(spec: &SceneSpec, scene: &Scene, what: &str) -> String {
    let levels = scene_levels(scene);
    let level = |v: Option<f64>| v.map_or("n/a".to_string(), |v| format!("{v:.0}"));
    format!(
        "{what} Music {} dBFS in the reference, echo {} dBFS, voice {} dBFS while talking \
         (voice {} dB against the echo), noise floor {:.0} dBFS, echo delay {:.0} ms, {:.0} s long.",
        level(levels.music_dbfs),
        level(levels.echo_dbfs),
        level(levels.voice_dbfs),
        levels.voice_to_echo_db.map_or("n/a".to_string(), |v| format!("{v:+.0}")),
        levels.noise_dbfs,
        spec.echo_delay_ms,
        scene.len() as f64 / SAMPLE_RATE as f64,
    )
}

fn scene_def(key: &'static str, title: &str, what: &str, spec: SceneSpec) -> SceneDef {
    let scene = spec.build();
    SceneDef { key, title: title.to_string(), note: describe(&spec, &scene, what), scene }
}

/// Scenes on the synthetic room. They need nothing outside the repo.
pub fn synthetic_scenes(quick: bool) -> Vec<SceneDef> {
    let timeline = sweep_timeline(quick);
    let base = || SceneSpec::synthetic().with_timeline(&timeline);
    let mut scenes = vec![scene_def(
        "synthetic",
        "Synthetic room, standard levels",
        "The synthetic room, music-like stereo mix (left and right \
         about 60% alike), synthetic voice.",
        base().with_voice_to_echo_db(VOICE_TO_ECHO_DB),
    )];
    if !quick {
        scenes.push(scene_def(
            "synthetic-mono",
            "Synthetic room, the same music in both speakers",
            "The same scene with identical left and right channels, so a mono reference describes \
             the echo completely. The difference to the first scene is what a mono reference \
             costs on stereo music.",
            base().with_music(MusicKind::Mix, 0.0).with_voice_to_echo_db(VOICE_TO_ECHO_DB),
        ));
        scenes.push(scene_def(
            "synthetic-pink",
            "Synthetic room, pink noise in both speakers",
            "Steady pink noise in place of the song-like mix, identical in both speakers. The \
             canceller's own delay estimate holds still on noise, so this scene shows what the \
             filter length can do when it does.",
            base().with_music(MusicKind::Pink, 0.0).with_voice_to_echo_db(VOICE_TO_ECHO_DB),
        ));
        scenes.push(scene_def(
            "synthetic-loud",
            "Synthetic room, louder music",
            "The same scene with the music 6 dB louder.",
            base().with_voice_to_echo_db(VOICE_TO_ECHO_LOUD_DB),
        ));
        let at = move_time_s(&timeline);
        scenes.push(scene_def(
            "synthetic-moves",
            "Synthetic room, the talker moves",
            &format!(
                "The room changes to its seat-empty variant at {at:.0} s, while only the talker is \
                 heard, so the last music stretch shows the canceller learning the changed room."
            ),
            SceneSpec::synthetic_talker_moves(at)
                .with_timeline(&timeline)
                .with_voice_to_echo_db(VOICE_TO_ECHO_DB),
        ));
    }
    scenes
}

/// The measured room as a both-speakers response (each speaker gets half of
/// it), seat taken, with the recorded voice.
fn private_both_speakers() -> Option<SceneSpec> {
    let mut spec = SceneSpec::private_talker_moves(0.0)?;
    spec.room_switch = None;
    Some(spec)
}

/// Scenes on the private room and voice. `None` when the files are absent.
pub fn private_scenes(quick: bool) -> Option<Vec<SceneDef>> {
    let timeline = sweep_timeline(quick);
    let mut scenes = vec![scene_def(
        "private",
        "Measured room and recorded voice",
        "The measured impulse responses (left and right speaker) and the recorded voice with \
         2 to 3 s pauses inserted, music-like stereo mix (left and right about 60% alike).",
        SceneSpec::private()?.with_timeline(&timeline).with_voice_to_echo_db(VOICE_TO_ECHO_DB),
    )];
    if !quick {
        scenes.push(scene_def(
            "private-pink",
            "Measured room, pink noise in both speakers",
            "Steady pink noise in place of the song-like mix, identical in both speakers \
             (the both-speakers measurement), recorded voice.",
            private_both_speakers()?
                .with_timeline(&timeline)
                .with_music(MusicKind::Pink, 0.0)
                .with_voice_to_echo_db(VOICE_TO_ECHO_DB),
        ));
        scenes.push(scene_def(
            "private-loud",
            "Measured room and recorded voice, louder music",
            "The same scene with the music 6 dB louder.",
            SceneSpec::private()?.with_timeline(&timeline).with_voice_to_echo_db(VOICE_TO_ECHO_LOUD_DB),
        ));
        let at = move_time_s(&timeline);
        scenes.push(scene_def(
            "private-moves",
            "Measured room, seat taken then empty",
            &format!(
                "Both speakers play the same signal (the seat-empty state was measured that way \
                 only). The room changes from seat taken to seat empty at {at:.0} s."
            ),
            SceneSpec::private_talker_moves(at)?
                .with_timeline(&timeline)
                .with_voice_to_echo_db(VOICE_TO_ECHO_DB),
        ));
    }
    Some(scenes)
}

/// The cases of the sweep, in table order. `quick` is a three-row smoke run.
pub fn cases(quick: bool) -> Vec<Case> {
    let d = Tuning::default();
    let grid = |filter_blocks, suppression| Case {
        group: GROUP_GRID,
        tuning: Tuning { filter_blocks, suppression, ..d },
        silent_reference: false,
    };
    let mut out = vec![Case { group: GROUP_BASELINE, tuning: d, silent_reference: true }];
    if quick {
        out.push(grid(d.filter_blocks, d.suppression));
        out.push(grid(40, Suppression::Off));
        return out;
    }
    for blocks in SWEEP_BLOCKS {
        for suppression in SWEEP_SUPPRESSION {
            out.push(grid(blocks, suppression));
        }
    }
    for mic_delay_ms in SWEEP_MIC_DELAY_MS {
        out.push(Case { group: GROUP_DELAY, tuning: Tuning { mic_delay_ms, ..d }, silent_reference: false });
    }
    for filter_blocks in SWEEP_STEREO_BLOCKS {
        out.push(Case {
            group: GROUP_STEREO,
            tuning: Tuning { filter_blocks, stereo_reference: true, ..d },
            silent_reference: false,
        });
    }
    out
}

/// Run one case on one scene.
pub fn run_case(scene: &Scene, case: &Case) -> Result<Row> {
    let silent;
    let reference: &[f32] = if case.silent_reference {
        silent = vec![0.0f32; scene.reference.len()];
        &silent
    } else {
        &scene.reference
    };
    let (cleaned, stats) = offline::process_with_stats(reference, &scene.mic, case.tuning)?;
    if !stats.untouched() {
        bail!("the offline run trimmed or resynced audio: {stats:?}");
    }
    // The pipeline's latency is known exactly, so the meter is told rather
    // than left to search: with most of the echo gone a search has little
    // to hold on to.
    let opts = meter::MeterOptions {
        known_lag: Some(offline::latency_samples(case.tuning)),
        ..Default::default()
    };
    let score = meter::score_with(scene, &cleaned, &opts);
    Ok(Row { case: case.clone(), score, stats })
}

/// Run every case on one scene, on `threads` worker threads. Rows come back
/// in case order. `progress` is called after each finished case.
pub fn run_cases(
    scene: &Scene,
    cases: &[Case],
    threads: usize,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<Vec<Row>> {
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Result<Row>>>> = Mutex::new((0..cases.len()).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..threads.clamp(1, cases.len().max(1)) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= cases.len() {
                        break;
                    }
                    let row = run_case(scene, &cases[i]);
                    results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(row);
                    progress(done.fetch_add(1, Ordering::Relaxed) + 1, cases.len());
                }
            });
        }
    });
    let results = results.into_inner().unwrap_or_else(|e| e.into_inner());
    results.into_iter().map(|r| r.expect("every case was run")).collect()
}

fn suppression_name(s: Suppression) -> &'static str {
    match s {
        Suppression::Stock => "stock",
        Suppression::Light => "light",
        Suppression::Minimal => "minimal",
        Suppression::Off => "off",
    }
}

fn db(v: Option<f64>) -> String {
    v.map_or("n/a".to_string(), |v| format!("{v:.1}"))
}

fn seconds(v: Option<f64>) -> String {
    match v {
        None => "never".to_string(),
        // The meter's shortest answer is its first window: the removal was
        // already at its final figure, whether that figure is large or small.
        Some(v) if v < 0.5 => "at once".to_string(),
        Some(v) => format!("{v:.1}"),
    }
}

fn percent(v: Option<f64>) -> String {
    v.map_or("n/a".to_string(), |v| format!("{:.0}", v * 100.0))
}

const TABLE_HEAD: &str = "\
| Blocks | Covers | Suppression | Mic delay | Reference | Echo removed, music only (dB) | Time to settle (s) | Echo removed, last music stretch (dB) | Voice kept (dB) | Voice kept above 1.3 kHz (dB) | Voice steadiness (dB) | Voice dropped (%) | Echo removed while talking (dB) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
";

fn table_row(row: &Row) -> String {
    let t = row.case.tuning;
    let s = &row.score;
    let last = s.music_segments.last().filter(|_| s.music_segments.len() > 1);
    let is_default = t == Tuning::default() && !row.case.silent_reference;
    let mark = if is_default { "**" } else { "" };
    format!(
        "| {mark}{}{mark} | {} ms | {} | {} ms | {} | {}{} | {} | {} | {} | {} | {} | {} | {} |\n",
        t.filter_blocks,
        t.filter_blocks * 4,
        suppression_name(t.suppression),
        t.mic_delay_ms,
        if row.case.silent_reference {
            "silent"
        } else if t.stereo_reference {
            "stereo"
        } else {
            "mono"
        },
        db(s.echo_removed_band_db),
        if s.echo_is_noise_limited() { " (noise limit)" } else { "" },
        seconds(s.convergence_s),
        db(last.and_then(|m| m.echo_removed_band_whole_db)),
        db(s.voice_kept_db),
        db(s.voice_kept_high_db),
        db(s.voice_sdr_db),
        percent(s.voice_dropped_share),
        db(s.doubletalk_echo_removed_db),
    )
}

/// The tables of one scene as markdown: a heading, the scene note, then one
/// table per group of cases.
pub fn render_scene(def: &SceneDef, rows: &[Row]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "### {}\n", def.title);
    let _ = writeln!(out, "{}", def.note);
    let ceiling = rows.iter().find_map(|r| r.score.echo_to_noise_band_db);
    if let Some(c) = ceiling {
        let _ = writeln!(
            out,
            "The noise floor allows at most about {c:.0} dB of echo removal between 150 Hz and 8 kHz."
        );
    }
    let mut group = "";
    for row in rows {
        if row.case.group != group {
            group = row.case.group;
            let _ = write!(out, "\n**{group}**\n\n{TABLE_HEAD}");
        }
        out.push_str(&table_row(row));
    }
    out
}

/// Full detail of every row as CSV, for looking closer than the tables allow.
pub fn render_csv(results: &[(&SceneDef, Vec<Row>)]) -> String {
    let mut out = String::from(
        "scene,group,filter_blocks,suppression,mic_delay_ms,reference,echo_removed_db,echo_removed_band_db,\
         echo_to_noise_band_db,convergence_s,first_music_whole_db,last_music_settled_db,last_music_whole_db,\
         last_music_convergence_s,voice_kept_db,voice_kept_high_db,voice_sdr_db,voice_dropped_share,\
         voice_judged_share,doubletalk_echo_removed_db,doubletalk_echo_removed_high_db,voice_only_kept_db,\
         voice_only_kept_high_db,voice_only_sdr_db,voice_only_dropped_share,talk_gap_echo_removed_db,\
         talk_gap_wobble_db,music_wobble_db,lag_samples,speed_x\n",
    );
    let f = |v: Option<f64>| v.map_or(String::new(), |v| format!("{v:.2}"));
    for (def, rows) in results {
        for row in rows {
            let (t, s) = (row.case.tuning, &row.score);
            let first = s.music_segments.first();
            let last = s.music_segments.last().filter(|_| s.music_segments.len() > 1);
            let reference = if row.case.silent_reference {
                "silent"
            } else if t.stereo_reference {
                "stereo"
            } else {
                "mono"
            };
            let _ = writeln!(
                out,
                "{},\"{}\",{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{:.0}",
                def.key,
                row.case.group,
                t.filter_blocks,
                suppression_name(t.suppression),
                t.mic_delay_ms,
                reference,
                f(s.echo_removed_db),
                f(s.echo_removed_band_db),
                f(s.echo_to_noise_band_db),
                f(s.convergence_s),
                f(first.and_then(|m| m.echo_removed_band_whole_db)),
                f(last.and_then(|m| m.echo_removed_band_db)),
                f(last.and_then(|m| m.echo_removed_band_whole_db)),
                f(last.and_then(|m| m.convergence_s)),
                f(s.voice_kept_db),
                f(s.voice_kept_high_db),
                f(s.voice_sdr_db),
                f(s.voice_dropped_share),
                f(s.voice_judged_share),
                f(s.doubletalk_echo_removed_db),
                f(s.doubletalk_echo_removed_high_db),
                f(s.voice_only_kept_db),
                f(s.voice_only_kept_high_db),
                f(s.voice_only_sdr_db),
                f(s.voice_only_dropped_share),
                f(s.talk_gap_echo_removed_db),
                f(s.talk_gap_wobble_db),
                f(s.music_wobble_db),
                s.lag_samples,
                row.stats.speed(),
            );
        }
    }
    out
}

/// Which scenes a sweep covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneSet {
    /// Synthetic scenes, plus the private ones when the files are present.
    All,
    Synthetic,
    Private,
}

/// Options of `rust-aec-bench sweep`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepArgs {
    /// Markdown file whose table blocks are replaced. `None` prints them.
    pub out: Option<PathBuf>,
    /// Where to write every figure of every row as CSV.
    pub csv: Option<PathBuf>,
    pub quick: bool,
    pub threads: usize,
    pub scenes: SceneSet,
}

fn flag_pairs(args: &[String], switches: &[&str]) -> Result<Vec<(String, Option<String>)>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let Some(body) = arg.strip_prefix("--") else {
            bail!("unexpected argument '{arg}'");
        };
        if let Some((name, value)) = body.split_once('=') {
            out.push((name.to_string(), Some(value.to_string())));
        } else if switches.contains(&body) {
            out.push((body.to_string(), None));
        } else {
            let value = args.get(i + 1).with_context(|| format!("--{body} needs a value"))?;
            out.push((body.to_string(), Some(value.clone())));
            i += 1;
        }
        i += 1;
    }
    Ok(out)
}

pub fn parse_sweep_args(args: &[String]) -> Result<SweepArgs> {
    let mut parsed = SweepArgs { out: None, csv: None, quick: false, threads: default_threads(), scenes: SceneSet::All };
    for (name, value) in flag_pairs(args, &["quick"])? {
        let value = value.unwrap_or_default();
        match name.as_str() {
            "out" => parsed.out = Some(PathBuf::from(value)),
            "csv" => parsed.csv = Some(PathBuf::from(value)),
            "quick" => parsed.quick = true,
            "threads" => {
                parsed.threads = value.parse().ok().filter(|n| *n >= 1).with_context(|| format!("--threads: '{value}' is not a count"))?
            }
            "scenes" => {
                parsed.scenes = match value.as_str() {
                    "all" => SceneSet::All,
                    "synthetic" => SceneSet::Synthetic,
                    "private" => SceneSet::Private,
                    _ => bail!("--scenes: '{value}' is not all, synthetic or private"),
                }
            }
            _ => bail!("unknown flag --{name}"),
        }
    }
    Ok(parsed)
}

/// Options of `rust-aec-bench make`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MakeArgs {
    pub out_dir: PathBuf,
    pub scene: String,
}

pub fn parse_make_args(args: &[String]) -> Result<MakeArgs> {
    let (mut out_dir, mut scene) = (None, "synthetic".to_string());
    for (name, value) in flag_pairs(args, &[])? {
        match name.as_str() {
            "out-dir" => out_dir = value.map(PathBuf::from),
            "scene" => scene = value.unwrap_or_default(),
            _ => bail!("unknown flag --{name}"),
        }
    }
    Ok(MakeArgs { out_dir: out_dir.context("--out-dir is required")?, scene })
}

/// Build one sweep scene by name and write its parts as WAV files.
pub fn make_scene(args: &MakeArgs) -> Result<(SceneDef, Vec<PathBuf>)> {
    let mut scenes = synthetic_scenes(false);
    if args.scene.starts_with("private") {
        scenes = private_scenes(false).context("the private recordings are not on this machine")?;
    }
    let names: Vec<&str> = scenes.iter().map(|s| s.key).collect();
    let def = scenes
        .into_iter()
        .find(|s| s.key == args.scene)
        .with_context(|| format!("no scene named '{}' (there are: {})", args.scene, names.join(", ")))?;
    let files = write_scene_wavs(&def.scene, &args.out_dir)?;
    Ok((def, files))
}

fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// What a sweep produced.
pub struct SweepOutput {
    /// Markdown of the synthetic scenes, when they were run.
    pub synthetic: Option<String>,
    /// Markdown of the private scenes, when they were run.
    pub private: Option<String>,
    pub csv: String,
}

fn block_header(quick: bool, rows: usize) -> String {
    format!(
        "Generated by `rust-aec-bench sweep{}`, {rows} rows per scene. \
         Do not edit by hand: the next run replaces everything between the markers.\n\n",
        if quick { " --quick" } else { "" },
    )
}

/// Run the sweep. `log` receives one line per step.
pub fn run_sweep(args: &SweepArgs, log: &(dyn Fn(&str) + Sync)) -> Result<SweepOutput> {
    let all_cases = cases(args.quick);
    let mut output = SweepOutput { synthetic: None, private: None, csv: String::new() };
    let mut results: Vec<(SceneDef, Vec<Row>)> = Vec::new();
    let mut run_set = |name: &str, scenes: Vec<SceneDef>| -> Result<String> {
        let mut text = block_header(args.quick, all_cases.len());
        for def in scenes {
            log(&format!("{name}: {} ({} cases)", def.title, all_cases.len()));
            let rows = run_cases(&def.scene, &all_cases, args.threads, &|done, total| {
                if done % 10 == 0 || done == total {
                    log(&format!("  {done} of {total}"));
                }
            })?;
            text.push_str(&render_scene(&def, &rows));
            text.push('\n');
            results.push((def, rows));
        }
        Ok(text)
    };
    if args.scenes != SceneSet::Private {
        output.synthetic = Some(run_set("synthetic", synthetic_scenes(args.quick))?);
    }
    if args.scenes != SceneSet::Synthetic {
        match private_scenes(args.quick) {
            Some(scenes) => output.private = Some(run_set("private", scenes)?),
            None if args.scenes == SceneSet::Private => bail!("the private recordings are not on this machine"),
            None => log("private: recordings not on this machine, skipped"),
        }
    }
    let borrowed: Vec<(&SceneDef, Vec<Row>)> = results.iter().map(|(d, r)| (d, r.clone())).collect();
    output.csv = render_csv(&borrowed);
    Ok(output)
}

/// Put the sweep's synthetic tables into a markdown document. A sweep that
/// did not run them leaves the document as it is.
///
/// Tables made from private recordings are never put into this document,
/// which is meant to be published: they go to a file next to the
/// recordings (`private_document`).
pub fn update_document(doc: &str, output: &SweepOutput) -> String {
    match &output.synthetic {
        Some(text) => replace_block(doc, BLOCK_SYNTHETIC, text),
        None => doc.to_string(),
    }
}

/// The tables made from private recordings, as a document of their own.
/// `None` when those scenes were not run.
pub fn private_document(output: &SweepOutput) -> Option<String> {
    output.private.as_ref().map(|text| {
        format!("# Bench results on the private recordings

Not for publication: keep this file with the recordings.

{text}")
    })
}

/// File name of `private_document`, inside the private recordings' folder.
pub const PRIVATE_DOCUMENT: &str = "BENCH-private.md";

pub const BLOCK_SYNTHETIC: &str = "synthetic";

fn marker(name: &str, end: bool) -> String {
    format!("<!-- bench:{name}:{} -->", if end { "end" } else { "start" })
}

/// Replace the text between the `name` markers of `doc` with `body`. The
/// markers are added at the end when the document does not have them yet.
/// Everything outside the markers is kept as it is.
pub fn replace_block(doc: &str, name: &str, body: &str) -> String {
    let (start, end) = (marker(name, false), marker(name, true));
    let block = format!("{start}\n{}\n{end}", body.trim_end());
    if let (Some(a), Some(b)) = (doc.find(&start), doc.find(&end)) {
        if a < b {
            return format!("{}{}{}", &doc[..a], block, &doc[b + end.len()..]);
        }
    }
    let mut out = doc.trim_end().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&block);
    out.push('\n');
    out
}

/// The text between the `name` markers, if the document has them.
pub fn read_block<'a>(doc: &'a str, name: &str) -> Option<&'a str> {
    let (start, end) = (marker(name, false), marker(name, true));
    let a = doc.find(&start)? + start.len();
    let b = doc.find(&end)?;
    (a <= b).then(|| doc[a..b].trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_sweep_has_every_combination_once() {
        let all = cases(false);
        assert_eq!(all.len(), 1 + 8 * 4 + 6 + 3);
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                // The default row appears in the grid and in the delay
                // group on purpose; nothing else repeats.
                if a.tuning == b.tuning && a.silent_reference == b.silent_reference {
                    assert_eq!(a.tuning, Tuning::default());
                }
            }
        }
        assert!(all.iter().any(|c| c.tuning == Tuning::default() && !c.silent_reference));
        assert!(all.iter().any(|c| c.tuning.filter_blocks > 60), "the sweep must look past today's cap");
    }

    #[test]
    fn quick_sweep_runs_and_ranks_as_expected() {
        let scenes = synthetic_scenes(true);
        assert_eq!(scenes.len(), 1);
        let def = &scenes[0];
        let rows = run_cases(&def.scene, &cases(true), 2, &|_, _| {}).unwrap();
        assert_eq!(rows.len(), 3);
        let removed = |i: usize| rows[i].score.echo_removed_band_db.unwrap();
        println!(
            "silent reference {:.1} dB, default {:.1} dB, 40 blocks off {:.1} dB",
            removed(0),
            removed(1),
            removed(2)
        );
        // With nothing to cancel with, next to nothing is removed in the
        // band; with the reference the canceller must clearly do better.
        assert!(removed(0).abs() < 3.0, "silent reference removed {:.1} dB", removed(0));
        assert!(removed(1) > removed(0) + 6.0);
        assert!(removed(2) > removed(0) + 6.0);
        for row in &rows {
            assert_eq!(row.score.bad_samples, 0);
            assert!(row.score.voice_kept_db.is_some());
        }
        let text = render_scene(def, &rows);
        assert!(text.contains("### Synthetic room"));
        assert!(text.contains(GROUP_BASELINE) && text.contains(GROUP_GRID));
        assert_eq!(text.matches("\n| ").count(), 3 + 2, "three rows and two table heads");
        let csv = render_csv(&[(def, rows)]);
        assert_eq!(csv.lines().count(), 4);
        let columns = csv.lines().next().unwrap().split(',').count();
        // The group name is quoted and holds commas, so count on a row
        // with the quoted field removed.
        let row = csv.lines().nth(1).unwrap();
        let (before, rest) = row.split_once('"').unwrap();
        let (_, after) = rest.split_once('"').unwrap();
        assert_eq!(before.matches(',').count() + after.matches(',').count() + 1, columns);
    }

    #[test]
    fn blocks_are_replaced_and_the_rest_is_kept() {
        let doc = "# Title\n\nHand-written.\n";
        let once = replace_block(doc, "synthetic", "table one");
        assert!(once.starts_with("# Title\n\nHand-written."));
        assert_eq!(read_block(&once, "synthetic"), Some("table one"));
        let with_tail = format!("{once}\n## Decisions\n\nKept.\n");
        let twice = replace_block(&with_tail, "synthetic", "table two\n");
        assert_eq!(read_block(&twice, "synthetic"), Some("table two"));
        assert!(twice.contains("Hand-written.") && twice.ends_with("## Decisions\n\nKept.\n"));
        assert!(!twice.contains("table one"));
        // A second block does not disturb the first.
        let both = replace_block(&twice, "private", "private table");
        assert_eq!(read_block(&both, "synthetic"), Some("table two"));
        assert_eq!(read_block(&both, "private"), Some("private table"));
        assert_eq!(read_block(doc, "private"), None);
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn sweep_and_make_arguments() {
        let a = parse_sweep_args(&strings(&["--out", "B.md", "--quick", "--threads=3", "--scenes", "synthetic"])).unwrap();
        assert_eq!(a.out, Some(PathBuf::from("B.md")));
        assert!(a.quick && a.threads == 3 && a.scenes == SceneSet::Synthetic && a.csv.is_none());
        let d = parse_sweep_args(&[]).unwrap();
        assert!(!d.quick && d.out.is_none() && d.scenes == SceneSet::All && d.threads >= 1);
        for bad in [&["--threads", "0"][..], &["--scenes", "moon"], &["--out"], &["stray"], &["--nope", "1"]] {
            assert!(parse_sweep_args(&strings(bad)).is_err(), "{bad:?}");
        }
        let m = parse_make_args(&strings(&["--out-dir", "d", "--scene", "synthetic-moves"])).unwrap();
        assert_eq!((m.out_dir, m.scene.as_str()), (PathBuf::from("d"), "synthetic-moves"));
        assert!(parse_make_args(&strings(&["--scene", "synthetic"])).is_err());
        let err = make_scene(&MakeArgs { out_dir: std::env::temp_dir(), scene: "nowhere".into() }).err().unwrap();
        assert!(format!("{err:#}").contains("synthetic-moves"));
    }

    #[test]
    fn tables_from_private_recordings_never_reach_the_published_document() {
        let doc = "# Bench\n\nHand-written.\n";
        let output = SweepOutput {
            synthetic: Some("new synthetic tables".into()),
            private: Some("PRIVATE ROOM TABLES".into()),
            csv: String::new(),
        };
        let updated = update_document(doc, &output);
        assert_eq!(read_block(&updated, BLOCK_SYNTHETIC), Some("new synthetic tables"));
        assert!(!updated.contains("PRIVATE ROOM TABLES"));
        // They are a document of their own, for the recordings' folder.
        assert!(private_document(&output).unwrap().contains("PRIVATE ROOM TABLES"));
        // A sweep of the private scenes alone changes nothing in it.
        let only_private = SweepOutput { synthetic: None, private: Some("x".into()), csv: String::new() };
        assert_eq!(update_document(doc, &only_private), doc);
        let none = SweepOutput { synthetic: None, private: None, csv: String::new() };
        assert!(private_document(&none).is_none());
    }

    #[test]
    fn the_move_happens_while_only_the_talker_is_heard() {
        let timeline = sweep_timeline(false);
        let at = move_time_s(&timeline);
        assert!((at - 52.0).abs() < 1e-9, "{at}");
        let total: f64 = timeline.iter().map(|(_, s)| s).sum();
        assert!((total - 69.0).abs() < 1e-9);
    }
}
