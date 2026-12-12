// End-to-end check of the `rust-aec-bench` binary: usage, errors and one run.
// The argument parser itself is tested in src/bench/offline/cli.rs.

use std::path::PathBuf;
use std::process::{Command, Output};

use rust_aec::wav::{self, SampleFormat, Wav};

fn bench(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rust-aec-bench"))
        .args(args)
        .output()
        .expect("rust-aec-bench did not start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rust-aec-bench-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn help_and_no_arguments_print_usage() {
    for args in [&[][..], &["--help"], &["-h"], &["run", "--help"]] {
        let out = bench(args);
        assert!(out.status.success(), "{args:?}");
        let usage = text(&out.stdout);
        assert!(usage.contains("rust-aec-bench run --ref"), "{args:?}: {usage}");
        assert!(usage.contains("--filter-blocks"), "{args:?}: {usage}");
    }
}

#[test]
fn mistakes_exit_non_zero_with_a_clear_error() {
    let cases: [(&[&str], &str); 4] = [
        (&["polish"], "unknown subcommand 'polish'"),
        (&["run", "--ref", "a.wav", "--mic", "b.wav"], "missing --out"),
        (&["run", "--ref", "a.wav", "--mic", "b.wav", "--out", "c.wav", "--suppression", "heavy"], "--suppression"),
        (&["run", "--ref", "/no/such/ref.wav", "--mic", "b.wav", "--out", "c.wav"], "/no/such/ref.wav"),
    ];
    for (args, want) in cases {
        let out = bench(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let err = text(&out.stderr);
        assert!(err.contains("error:") && err.contains(want), "{args:?}: {err}");
        assert!(out.stdout.is_empty(), "{args:?}: nothing belongs on stdout");
    }
}

#[test]
fn run_writes_the_cleaned_file_and_a_summary() {
    let dir = temp_dir("run");
    let (ref_path, mic_path, out_path, cfg_path) =
        (dir.join("ref.wav"), dir.join("mic.wav"), dir.join("clean.wav"), dir.join("rust-aec.cfg"));
    // One second of a two-tone reference; the microphone hears it 20 ms late.
    let tone = |i: usize| {
        let t = i as f32 / 48_000.0;
        0.2 * (2.0 * std::f32::consts::PI * 440.0 * t).sin() + 0.1 * (2.0 * std::f32::consts::PI * 1_730.0 * t).sin()
    };
    let reference: Vec<f32> = (0..48_000).map(tone).collect();
    let mic: Vec<f32> = (0..48_000).map(|i| if i >= 960 { 0.5 * tone(i - 960) } else { 0.0 }).collect();
    wav::write(&ref_path, &Wav::mono(48_000, reference), SampleFormat::Pcm16).unwrap();
    wav::write(&mic_path, &Wav::mono(48_000, mic), SampleFormat::Float32).unwrap();
    std::fs::write(&cfg_path, "suppression=off\nfilter_blocks=40\n").unwrap();

    let out = bench(&[
        "run",
        "--ref",
        ref_path.to_str().unwrap(),
        "--mic",
        mic_path.to_str().unwrap(),
        "--out",
        out_path.to_str().unwrap(),
        "--config",
        cfg_path.to_str().unwrap(),
        "--filter-blocks=30",
        "--mic-delay-ms",
        "25",
    ]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let summary = text(&out.stdout);
    // The config file sets suppression, the explicit flag beats its filter length.
    for want in [
        "filter_blocks=30 (120 ms)  suppression=off  mic_delay_ms=25  reference=mono",
        "48000 Hz, mono, 32-bit float, 48000 frames",
        "2110 samples (44.0 ms)",
        "at D +5 ms",
        "0 corrections, 0 resyncs, 0 output trims",
    ] {
        assert!(summary.contains(want), "summary lacks '{want}':\n{summary}");
    }
    let cleaned = wav::read(&out_path).unwrap();
    assert_eq!((cleaned.sample_rate, cleaned.channels, cleaned.frames()), (48_000, 1, 48_000));

    let _ = std::fs::remove_dir_all(&dir);
}
