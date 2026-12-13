// Command-line side of the offline bench: argument parsing and the printed
// summary for `rust-aec-bench run`. Kept in the library so the binary stays
// a thin dispatcher and later subcommands (score, make, sweep) can reuse the
// tuning flags.

use std::path::PathBuf;

use anyhow::{Context, Result, anyhow, bail};

use super::{FileReport, InputInfo, MAX_MIC_DELAY_MS, MIN_FILTER_BLOCKS, check_tuning, echo_path_delay_ms};
use crate::aec::SAMPLE_RATE;
use crate::config::{Suppression, Tuning};

pub const USAGE: &str = "\
rust-aec-bench: offline bench for rust-aec

Usage:
  rust-aec-bench run --ref <ref.wav> --mic <mic.wav> --out <clean.wav> [tuning flags]
  rust-aec-bench sweep [--out <BENCH.md>] [--csv <file.csv>] [--scenes all|synthetic|private]
                       [--threads N] [--quick]
  rust-aec-bench make --out-dir <dir> [--scene <name>]
  rust-aec-bench calibrate --dir <folder> [--report <file.txt>] [--threads N] [tuning flags]
  rust-aec-bench --help

Commands:
  run    Run a reference WAV and a microphone WAV through the same per-frame
         pipeline as the live engine and write the cleaned WAV
         (48 kHz, mono, 32-bit float, as long as the microphone file).
  sweep  Run the bench across filter length, suppression, microphone delay and
         mono or stereo reference, and print the result tables. With --out the
         tables are written into that markdown file between marker comments;
         the text around them is kept. Private scenes run only when the private
         recordings are present; their block is left as it is otherwise.
         --quick is a short three-row smoke run.
  make   Write one bench scene as WAV files for listening: reference.wav,
         mic.wav, echo.wav, voice.wav, noise.wav. Scene names: synthetic,
         synthetic-mono, synthetic-pink, synthetic-loud, synthetic-moves, private,
         private-pink, private-loud, private-moves.
  calibrate  Run the tray's Calibrate analysis on a calibration folder (the four
         WAV files rust-aec saves there): score every setting on those takes and
         print the report. The tuning flags name the setting to report as in use.

Tuning flags (defaults are the live defaults):
  --filter-blocks N                       echo filter length, 4 ms per block
  --suppression stock|light|minimal|off
  --mic-delay-ms N                        fixed microphone delay
  --reference mono|stereo                 what the canceller is given as reference
  --config <rust-aec.cfg>                 read the tuning keys from a config file;
                                          explicit flags win

Inputs may be mono or stereo, PCM or float, at any sample rate.
";

/// Tuning flags as typed on the command line, before defaults are filled in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TuningFlags {
    pub filter_blocks: Option<usize>,
    pub suppression: Option<Suppression>,
    pub mic_delay_ms: Option<usize>,
    pub stereo_reference: Option<bool>,
    pub config: Option<PathBuf>,
}

impl TuningFlags {
    /// Final tuning: defaults, then the config file if one was named, then
    /// the explicit flags.
    pub fn resolve(&self) -> Result<Tuning> {
        let text = match &self.config {
            Some(path) => Some(
                std::fs::read_to_string(path)
                    .with_context(|| format!("reading config {}", path.display()))?,
            ),
            None => None,
        };
        self.resolve_with(text.as_deref())
    }

    /// `resolve` with the config file's text already in hand.
    pub fn resolve_with(&self, config_text: Option<&str>) -> Result<Tuning> {
        // Config values are clamped exactly as the live engine clamps them.
        let mut t = config_text.map(Tuning::parse).unwrap_or_default();
        if let Some(n) = self.filter_blocks {
            t.filter_blocks = n;
        }
        if let Some(s) = self.suppression {
            t.suppression = s;
        }
        if let Some(n) = self.mic_delay_ms {
            t.mic_delay_ms = n;
        }
        if let Some(stereo) = self.stereo_reference {
            t.stereo_reference = stereo;
        }
        check_tuning(t)?;
        Ok(t)
    }
}

/// Split `--name value` / `--name=value` arguments into (name, value) pairs.
/// Every argument must be a flag with a value.
fn flag_pairs(args: &[String]) -> Result<Vec<(String, String)>> {
    let mut pairs = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let Some(body) = arg.strip_prefix("--") else {
            bail!("unexpected argument '{arg}' (flags start with --)");
        };
        if let Some((name, value)) = body.split_once('=') {
            pairs.push((name.to_string(), value.to_string()));
        } else {
            let value = it.next().ok_or_else(|| anyhow!("--{body} needs a value"))?;
            pairs.push((body.to_string(), value.clone()));
        }
    }
    Ok(pairs)
}

fn parse_count(name: &str, value: &str) -> Result<usize> {
    value
        .parse::<usize>()
        .map_err(|_| anyhow!("--{name}: '{value}' is not a whole number"))
}

/// Pick the tuning flags out of `args`. Returns them with every other
/// (name, value) pair, in order, for the caller to interpret.
pub fn take_tuning_flags(args: &[String]) -> Result<(TuningFlags, Vec<(String, String)>)> {
    let mut flags = TuningFlags::default();
    let mut rest = Vec::new();
    for (name, value) in flag_pairs(args)? {
        match name.as_str() {
            "filter-blocks" => {
                let n = parse_count(&name, &value)?;
                if n < MIN_FILTER_BLOCKS {
                    bail!("--filter-blocks: {n} is too short, the minimum is {MIN_FILTER_BLOCKS}");
                }
                flags.filter_blocks = Some(n);
            }
            "suppression" => {
                flags.suppression = Some(match value.to_ascii_lowercase().as_str() {
                    "stock" => Suppression::Stock,
                    "light" => Suppression::Light,
                    "minimal" => Suppression::Minimal,
                    "off" => Suppression::Off,
                    _ => bail!("--suppression: '{value}' is not one of stock, light, minimal, off"),
                });
            }
            "mic-delay-ms" => {
                let n = parse_count(&name, &value)?;
                if n > MAX_MIC_DELAY_MS {
                    bail!("--mic-delay-ms: {n} is too long, the maximum is {MAX_MIC_DELAY_MS}");
                }
                flags.mic_delay_ms = Some(n);
            }
            "reference" => {
                flags.stereo_reference = Some(match value.to_ascii_lowercase().as_str() {
                    "stereo" => true,
                    "mono" => false,
                    _ => bail!("--reference: '{value}' is not mono or stereo"),
                });
            }
            "config" => flags.config = Some(PathBuf::from(value)),
            _ => rest.push((name, value)),
        }
    }
    Ok((flags, rest))
}

/// Arguments of `rust-aec-bench run`, with the tuning still as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunArgs {
    pub reference: PathBuf,
    pub mic: PathBuf,
    pub out: PathBuf,
    pub tuning: TuningFlags,
}

/// Parse everything after `run`.
pub fn parse_run_args(args: &[String]) -> Result<RunArgs> {
    let (tuning, rest) = take_tuning_flags(args)?;
    let (mut reference, mut mic, mut out) = (None, None, None);
    for (name, value) in rest {
        let slot = match name.as_str() {
            "ref" => &mut reference,
            "mic" => &mut mic,
            "out" => &mut out,
            _ => bail!("unknown flag --{name}"),
        };
        if slot.is_some() {
            bail!("--{name} given twice");
        }
        *slot = Some(PathBuf::from(value));
    }
    Ok(RunArgs {
        reference: reference.ok_or_else(|| anyhow!("missing --ref <ref.wav>"))?,
        mic: mic.ok_or_else(|| anyhow!("missing --mic <mic.wav>"))?,
        out: out.ok_or_else(|| anyhow!("missing --out <clean.wav>"))?,
        tuning,
    })
}

fn suppression_name(s: Suppression) -> &'static str {
    match s {
        Suppression::Stock => "stock",
        Suppression::Light => "light",
        Suppression::Minimal => "minimal",
        Suppression::Off => "off",
    }
}

/// One-line description of a tuning, in config-file terms.
pub fn describe_tuning(t: Tuning) -> String {
    format!(
        "filter_blocks={} ({} ms)  suppression={}  mic_delay_ms={}  reference={}",
        t.filter_blocks,
        t.filter_blocks * 4,
        suppression_name(t.suppression),
        t.mic_delay_ms,
        if t.stereo_reference { "stereo" } else { "mono" },
    )
}

fn describe_input(info: &InputInfo) -> String {
    let resampled = if info.sample_rate as usize != SAMPLE_RATE {
        format!(", resampled to {SAMPLE_RATE} Hz")
    } else {
        String::new()
    };
    format!(
        "{} Hz, {} ch{resampled}: {} frames ({:.3} s)",
        info.sample_rate,
        info.channels,
        info.frames,
        info.frames as f64 / SAMPLE_RATE as f64,
    )
}

/// The plain summary `run` prints when it is done.
pub fn run_summary(args: &RunArgs, report: &FileReport) -> String {
    let t = report.tuning;
    let s = &report.stats;
    let mut text = String::new();
    let mut line = |label: &str, value: String| {
        text.push_str(&format!("{label:<11} {value}\n"));
    };
    line("reference", format!("{}: {}", args.reference.display(), describe_input(&report.reference)));
    line("microphone", format!("{}: {}", args.mic.display(), describe_input(&report.mic)));
    if report.reference.frames < report.mic.frames {
        line("", "the reference is shorter than the microphone: continued as silence".into());
    }
    line("settings", describe_tuning(t));
    line(
        "output",
        format!(
            "{}: {SAMPLE_RATE} Hz, mono, 32-bit float, {} frames",
            args.out.display(),
            report.out_frames
        ),
    );
    line(
        "latency",
        format!(
            "{} samples ({:.1} ms) from microphone to output; the output is not shifted back",
            report.latency_samples,
            report.latency_samples as f64 * 1000.0 / SAMPLE_RATE as f64
        ),
    );
    line(
        "echo path",
        format!(
            "an echo D ms after the reference reaches the canceller at D {:+} ms",
            echo_path_delay_ms(0.0, t)
        ),
    );
    line(
        "alignment",
        format!(
            "{} corrections, {} resyncs, {} output trims",
            s.corrections, s.resyncs, s.output_trims
        ),
    );
    line(
        "speed",
        format!(
            "{} frames in {:.2} s ({:.0}x real time)",
            s.frames,
            s.elapsed.as_secs_f64(),
            s.speed()
        ),
    );
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::offline::Stats;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn run_args_with_defaults() {
        let run = parse_run_args(&args(&["--ref", "r.wav", "--mic", "m.wav", "--out", "o.wav"])).unwrap();
        assert_eq!(run.reference, PathBuf::from("r.wav"));
        assert_eq!(run.mic, PathBuf::from("m.wav"));
        assert_eq!(run.out, PathBuf::from("o.wav"));
        assert_eq!(run.tuning, TuningFlags::default());
        assert_eq!(run.tuning.resolve().unwrap(), Tuning::default());
    }

    #[test]
    fn every_tuning_flag_is_read_in_both_spellings() {
        let run = parse_run_args(&args(&[
            "--out=o.wav",
            "--filter-blocks",
            "120",
            "--suppression=OFF",
            "--mic-delay-ms",
            "0",
            "--reference",
            "stereo",
            "--mic",
            "m.wav",
            "--ref=r.wav",
        ]))
        .unwrap();
        let t = run.tuning.resolve().unwrap();
        // Flags are not clamped to the live 13..150 range: the bench may go past it.
        assert_eq!(
            t,
            Tuning { filter_blocks: 120, suppression: Suppression::Off, mic_delay_ms: 0, stereo_reference: true }
        );
    }

    #[test]
    fn config_file_fills_in_and_explicit_flags_win() {
        let (flags, rest) = take_tuning_flags(&args(&["--suppression", "minimal", "--config", "x.cfg"])).unwrap();
        assert!(rest.is_empty());
        assert_eq!(flags.config, Some(PathBuf::from("x.cfg")));
        let cfg = "mic=abc\nsuppression=off\nfilter_blocks=45\nmic_delay_ms=30\nreference=stereo";
        let t = flags.resolve_with(Some(cfg)).unwrap();
        assert_eq!(
            t,
            Tuning { filter_blocks: 45, suppression: Suppression::Minimal, mic_delay_ms: 30, stereo_reference: true }
        );
        // No config named: plain defaults under the flag.
        let t = flags.resolve_with(None).unwrap();
        assert_eq!(t, Tuning { suppression: Suppression::Minimal, ..Tuning::default() });
    }

    #[test]
    fn config_file_is_really_read_from_disk() {
        let dir = std::env::temp_dir().join(format!("rust-aec-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rust-aec.cfg");
        std::fs::write(&path, "filter_blocks=33\n").unwrap();
        let (flags, _) = take_tuning_flags(&args(&["--config", path.to_str().unwrap()])).unwrap();
        assert_eq!(flags.resolve().unwrap().filter_blocks, 33);
        let _ = std::fs::remove_dir_all(&dir);

        let (flags, _) = take_tuning_flags(&args(&["--config", "/no/such/dir/rust-aec.cfg"])).unwrap();
        let err = flags.resolve().unwrap_err();
        assert!(format!("{err:#}").contains("reading config"), "{err:#}");
    }

    #[test]
    fn other_flags_are_handed_back_in_order() {
        let (flags, rest) = take_tuning_flags(&args(&["--seconds", "5", "--filter-blocks", "40", "--scene=room"])).unwrap();
        assert_eq!(flags.filter_blocks, Some(40));
        assert_eq!(rest, vec![("seconds".to_string(), "5".to_string()), ("scene".to_string(), "room".to_string())]);
    }

    #[test]
    fn bad_input_is_refused_with_a_clear_message() {
        let cases: [(&[&str], &str); 11] = [
            (&["--ref", "r.wav", "--mic", "m.wav"], "missing --out"),
            (&["--mic", "m.wav", "--out", "o.wav"], "missing --ref"),
            (&["--ref", "r.wav", "--out", "o.wav"], "missing --mic"),
            (&["--ref", "r.wav", "--mic", "m.wav", "--out", "o.wav", "--loud", "1"], "unknown flag --loud"),
            (&["--ref", "r.wav", "--mic", "m.wav", "--out"], "--out needs a value"),
            (&["r.wav"], "unexpected argument 'r.wav'"),
            (&["--ref", "a.wav", "--ref", "b.wav"], "--ref given twice"),
            (&["--filter-blocks", "many"], "not a whole number"),
            (&["--filter-blocks", "2"], "too short"),
            (&["--suppression", "heavy"], "not one of stock"),
            (&["--reference", "5.1"], "not mono or stereo"),
        ];
        for (list, want) in cases {
            let err = parse_run_args(&args(list)).unwrap_err().to_string();
            assert!(err.contains(want), "{list:?}: got '{err}', wanted '{want}'");
        }
        let err = parse_run_args(&args(&["--mic-delay-ms", "999999999"])).unwrap_err().to_string();
        assert!(err.contains("too long"), "{err}");
    }

    #[test]
    fn summary_names_the_settings_and_the_counters() {
        let run = parse_run_args(&args(&["--ref", "r.wav", "--mic", "m.wav", "--out", "o.wav"])).unwrap();
        let tuning = Tuning::default();
        let report = FileReport {
            reference: InputInfo { sample_rate: 44_100, channels: 1, frames: 24_000 },
            mic: InputInfo { sample_rate: 48_000, channels: 2, frames: 48_000 },
            out_frames: 48_000,
            tuning,
            latency_samples: super::super::latency_samples(tuning),
            stats: Stats { frames: 100, corrections: 0, resyncs: 0, output_trims: 0, elapsed: std::time::Duration::from_millis(20) },
        };
        let text = run_summary(&run, &report);
        for want in [
            "r.wav: 44100 Hz, 1 ch, resampled to 48000 Hz: 24000 frames (0.500 s)",
            "m.wav: 48000 Hz, 2 ch: 48000 frames (1.000 s)",
            "shorter than the microphone",
            "filter_blocks=60 (240 ms)  suppression=light  mic_delay_ms=40  reference=mono",
            "o.wav: 48000 Hz, mono, 32-bit float, 48000 frames",
            "2830 samples (59.0 ms)",
            "at D +20 ms",
            "0 corrections, 0 resyncs, 0 output trims",
            "100 frames in 0.02 s (50x real time)",
        ] {
            assert!(text.contains(want), "summary lacks '{want}':\n{text}");
        }
    }
}
