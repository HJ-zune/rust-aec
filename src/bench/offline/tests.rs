// Tests for the offline bench. Every signal is generated here; files go to
// the OS temp folder and are removed afterwards.

use std::path::PathBuf;
use std::sync::{Arc, Barrier};

use super::*;
use crate::config::Suppression;
use crate::dsp;

const SECOND: usize = SAMPLE_RATE;

/// Tiny xorshift generator: deterministic noise without a dependency.
struct Rng(u64);

impl Rng {
    /// Uniform in -1.0..1.0.
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }
}

fn noise(len: usize, seed: u64, amplitude: f32) -> Vec<f32> {
    let mut rng = Rng(seed);
    (0..len).map(|_| amplitude * rng.next()).collect()
}

fn stereo(mono: &[f32]) -> Vec<f32> {
    mono.iter().flat_map(|s| [*s, *s]).collect()
}

/// A burst of decaying noise starting `delay` samples in: one arrival of a
/// small room.
fn arrival(delay: usize, len: usize, gain: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng(seed);
    let mut ir = vec![0.0f32; delay + len];
    for i in 0..len {
        ir[delay + i] = gain * rng.next() * (-(i as f32) / (len as f32 / 6.0)).exp();
    }
    ir[delay] = gain;
    ir
}

/// Reference (stereo) and the echo it makes through `ir`, nothing else.
fn echo_scene(seconds: usize, ir: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let len = seconds * SECOND;
    let reference = noise(len, 11, 0.1);
    let mut echo = dsp::convolve(&reference, ir);
    echo.truncate(len);
    (stereo(&reference), echo)
}

/// Echo arriving 20 ms after the reference with a 30 ms decaying tail.
fn simple_scene(seconds: usize) -> (Vec<f32>, Vec<f32>) {
    echo_scene(seconds, &arrival(960, 1440, 0.5, 5))
}

/// A first arrival at 20 ms and a second one 60 ms later. A 13-block filter
/// (52 ms) cannot reach the second arrival, a 30-block one (120 ms) can.
fn two_arrival_scene(seconds: usize) -> (Vec<f32>, Vec<f32>) {
    let mut ir = arrival(960, 480, 0.5, 5);
    let late = arrival(960 + 60 * 48, 480, 0.25, 9);
    ir.resize(late.len(), 0.0);
    for (a, b) in ir.iter_mut().zip(&late) {
        *a += b;
    }
    echo_scene(seconds, &ir)
}

/// Echo removed over the last second, in dB.
fn removal_db(mic: &[f32], out: &[f32]) -> f64 {
    let tail = mic.len() - SECOND..mic.len();
    dsp::power_db(dsp::power(&mic[tail.clone()]) / dsp::power(&out[tail]))
}

/// Windowed-sinc band-pass, to keep a test signal inside the band where the
/// canceller's own filters are flat.
fn bandpass(low_hz: f64, high_hz: f64, taps: usize) -> Vec<f32> {
    use std::f64::consts::PI;
    let mid = (taps - 1) as f64 / 2.0;
    let sinc = |cutoff: f64, x: f64| {
        let w = 2.0 * PI * cutoff / SAMPLE_RATE as f64;
        if x == 0.0 { w / PI } else { (w * x).sin() / (PI * x) }
    };
    (0..taps)
        .map(|i| {
            let x = i as f64 - mid;
            let window = 0.5 - 0.5 * (2.0 * PI * i as f64 / (taps - 1) as f64).cos();
            ((sinc(high_hz, x) - sinc(low_hz, x)) * window) as f32
        })
        .collect()
}

/// Unique scratch folder under the OS temp dir.
fn temp_dir(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("rust-aec-offline-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// ---------------------------------------------------------------------------
// Files (the item's check)
// ---------------------------------------------------------------------------

#[test]
fn known_pair_gives_a_file_of_the_right_length_and_format() {
    let dir = temp_dir("pair");
    let (ref_path, mic_path, out_path) = (dir.join("ref.wav"), dir.join("mic.wav"), dir.join("clean.wav"));
    // Lengths that are not whole frames, and a reference longer than the mic.
    let (reference, mic) = simple_scene(2);
    let reference = &reference[..2 * 70_001];
    let mic = &mic[..61_234];
    wav::write(&ref_path, &Wav { sample_rate: 48_000, channels: 2, samples: reference.to_vec() }, SampleFormat::Float32).unwrap();
    wav::write(&mic_path, &Wav::mono(48_000, mic.to_vec()), SampleFormat::Float32).unwrap();

    let report = process_files(&ref_path, &mic_path, &out_path, Tuning::default()).unwrap();
    assert_eq!(report.mic.frames, 61_234);
    assert_eq!(report.reference.frames, 70_001);
    assert_eq!(report.out_frames, 61_234);
    assert_eq!(report.stats.frames, 128, "61,234 samples are 127 frames and a part");
    assert!(report.stats.untouched());

    // Header as written on disk: IEEE float, mono, 48 kHz, 32 bits.
    let bytes = std::fs::read(&out_path).unwrap();
    assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]), 3, "format tag: IEEE float");
    assert_eq!(u16::from_le_bytes([bytes[22], bytes[23]]), 1, "channels");
    assert_eq!(u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]), 48_000, "sample rate");
    assert_eq!(u16::from_le_bytes([bytes[34], bytes[35]]), 32, "bits per sample");

    let out = wav::read(&out_path).unwrap();
    assert_eq!((out.sample_rate, out.channels, out.frames()), (48_000, 1, 61_234));
    // The file holds exactly what `process` returns for the same input.
    assert_eq!(out.samples, process(reference, mic, Tuning::default()).unwrap());
    assert!(dsp::power(&out.samples) > 0.0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mono_16_bit_reference_and_stereo_mic_are_accepted() {
    let dir = temp_dir("formats");
    let (ref_path, mic_path, out_path) = (dir.join("ref.wav"), dir.join("mic.wav"), dir.join("clean.wav"));
    // Reference: mono, 16-bit, 44.1 kHz. Microphone: stereo float, 48 kHz.
    let reference = noise(44_100, 3, 0.2);
    let mic = noise(2 * 30_000, 4, 0.1);
    wav::write(&ref_path, &Wav::mono(44_100, reference), SampleFormat::Pcm16).unwrap();
    wav::write(&mic_path, &Wav { sample_rate: 48_000, channels: 2, samples: mic }, SampleFormat::Float32).unwrap();

    let report = process_files(&ref_path, &mic_path, &out_path, Tuning::default()).unwrap();
    assert_eq!(report.reference, InputInfo { sample_rate: 44_100, channels: 1, frames: 48_000 });
    assert_eq!(report.mic, InputInfo { sample_rate: 48_000, channels: 2, frames: 30_000 });
    let out = wav::read(&out_path).unwrap();
    assert_eq!((out.sample_rate, out.channels, out.frames()), (48_000, 1, 30_000));

    // A microphone at another rate: the output follows its length at 48 kHz.
    wav::write(&mic_path, &Wav::mono(16_000, noise(8_000, 5, 0.1)), SampleFormat::Pcm16).unwrap();
    let report = process_files(&ref_path, &mic_path, &out_path, Tuning::default()).unwrap();
    assert_eq!(report.mic.frames, 24_000);
    assert_eq!(wav::read(&out_path).unwrap().frames(), 24_000);

    // A missing file is an error that names it.
    let err = process_files(&dir.join("nope.wav"), &mic_path, &out_path, Tuning::default()).unwrap_err();
    assert!(format!("{err:#}").contains("nope.wav"), "{err:#}");

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Length, clocks, latency
// ---------------------------------------------------------------------------

#[test]
fn output_is_always_as_long_as_the_mic() {
    let reference = noise(2 * 2_000, 1, 0.1);
    for mic_len in [0usize, 1, 479, 480, 481, 5_000] {
        let mic = noise(mic_len, 2, 0.1);
        // Reference longer, shorter and absent.
        for ref_len in [reference.len(), 2 * 100, 0] {
            let (out, stats) = process_with_stats(&reference[..ref_len], &mic, Tuning::default()).unwrap();
            assert_eq!(out.len(), mic_len);
            assert_eq!(stats.frames, mic_len.div_ceil(FRAME_SIZE));
            assert!(stats.untouched());
        }
    }
}

#[test]
fn exact_clocks_need_no_correction_and_no_resync() {
    // Long enough for a creeping level to trip a trim (every trim needs the
    // level to move by a whole frame), with both reference modes.
    let (reference, mic) = simple_scene(20);
    for stereo_reference in [false, true] {
        let tuning = Tuning { stereo_reference, ..Tuning::default() };
        let (_, stats) = process_with_stats(&reference, &mic, tuning).unwrap();
        assert_eq!(stats.frames, 2_000);
        assert_eq!((stats.corrections, stats.resyncs, stats.output_trims), (0, 0, 0));
        assert!(stats.untouched());
        println!("exact clocks, stereo_reference={stereo_reference}: {:.0}x real time", stats.speed());
    }
}

#[test]
fn silent_reference_passes_the_mic_through_after_the_latency() {
    // Speech-band noise: inside the band where sonora's own filters are flat
    // (it high-passes at about 90 Hz and rolls off above 13 kHz).
    let len = 3 * SECOND;
    let mut mic = dsp::convolve(&noise(len, 3, 0.2), &bandpass(300.0, 3_400.0, 1023));
    mic.truncate(len);
    let silence = vec![0.0f32; 2 * len];
    let window = SECOND..2 * SECOND;
    let mic_power = dsp::power(&mic[window.clone()]);

    for mic_delay_ms in [0usize, 40, 100] {
        let tuning = Tuning { suppression: Suppression::Off, mic_delay_ms, ..Tuning::default() };
        let out = process(&silence, &mic, tuning).unwrap();
        let nominal = latency_samples(tuning);
        assert_eq!(nominal, mic_delay_ms * 48 + CANCELLER_DELAY + OUT_CUSHION);

        // Where does the microphone signal best line up with the output?
        let correlation_at = |lag: usize| {
            let shifted = &out[window.start + lag..window.end + lag];
            let dot: f64 = mic[window.clone()].iter().zip(shifted).map(|(a, b)| *a as f64 * *b as f64).sum();
            dot / SECOND as f64 / (mic_power * dsp::power(shifted)).sqrt()
        };
        let (best_lag, best) = (nominal - 40..=nominal + 40)
            .map(|lag| (lag, correlation_at(lag)))
            .fold((0, f64::MIN), |a, b| if b.1 > a.1 { b } else { a });
        let gain_db = dsp::power_db(dsp::power(&out[window.start + nominal..window.end + nominal]) / mic_power);
        println!(
            "passthrough, mic_delay_ms={mic_delay_ms}: nominal latency {nominal}, measured {best_lag} \
             (correlation {best:.3}, {:.3} at nominal), gain {gain_db:+.2} dB",
            correlation_at(nominal)
        );
        assert!(best_lag.abs_diff(nominal) <= 2, "latency {best_lag} vs nominal {nominal}");
        assert!(best > 0.9, "the output is not the microphone signal: correlation {best:.3}");
        assert!(gain_db.abs() < 1.0, "level changed by {gain_db:.2} dB");

        // `compensate_latency` undoes exactly the nominal shift.
        let aligned = compensate_latency(&out, tuning);
        assert_eq!(aligned.len(), out.len());
        assert_eq!(aligned[window.clone()], out[window.start + nominal..window.end + nominal]);
        assert!(aligned[len - nominal..].iter().all(|s| *s == 0.0));
    }
}

#[test]
fn nothing_comes_out_before_the_latency() {
    // One click in silence: the output stays silent until just before the
    // nominal latency, then carries the click's energy.
    let tuning = Tuning { suppression: Suppression::Off, ..Tuning::default() };
    let len = SECOND;
    let click_at = 24_000;
    let mut mic = vec![0.0f32; len];
    mic[click_at] = 0.5;
    let out = process(&vec![0.0; 2 * len], &mic, tuning).unwrap();
    let arrives = click_at + latency_samples(tuning);
    // The split filters ring a little ahead of their main lobe.
    let early = dsp::power(&out[..arrives - 96]) * (arrives - 96) as f64;
    let around = dsp::power(&out[arrives - 96..arrives + 480]) * 576.0;
    println!("click: energy before the latency {early:.2e}, around it {around:.2e}");
    assert!(early < 1e-4 * around);
    assert!(around > 0.01);
}

// ---------------------------------------------------------------------------
// Cancelling
// ---------------------------------------------------------------------------

#[test]
fn a_plain_echo_is_cancelled() {
    let (reference, mic) = simple_scene(4);
    let (out, stats) = process_with_stats(&reference, &mic, Tuning::default()).unwrap();
    let removed = removal_db(&mic, &out);
    println!("plain echo, default tuning: {removed:.1} dB removed in the last second, {:.0}x real time", stats.speed());
    // Measured 45 dB; 30 leaves room for a different CPU's rounding.
    assert!(removed > 30.0, "only {removed:.1} dB removed");
    assert!(stats.untouched());

    // Linear filter alone (no suppressor): measured 39 dB after 4 s.
    let linear = Tuning { suppression: Suppression::Off, ..Tuning::default() };
    let removed = removal_db(&mic, &process(&reference, &mic, linear).unwrap());
    println!("plain echo, suppression off: {removed:.1} dB removed in the last second");
    assert!(removed > 25.0, "only {removed:.1} dB removed by the linear filter");
}

#[test]
fn echo_must_reach_the_canceller_after_its_reference() {
    // Echo 5 ms after the reference. The canceller sees it at
    // 5 + mic_delay_ms - 20 ms, so 15 ms of microphone delay puts it level
    // with the reference (not cancellable) and 18 ms puts it 3 ms behind.
    let (reference, mic) = echo_scene(4, &arrival(5 * 48, 1440, 0.5, 5));
    let at = |mic_delay_ms| Tuning { suppression: Suppression::Off, mic_delay_ms, ..Tuning::default() };
    assert_eq!(echo_path_delay_ms(5.0, at(15)), 0.0);
    assert_eq!(echo_path_delay_ms(5.0, at(18)), 3.0);
    assert_eq!(echo_path_delay_ms(20.0, Tuning::default()), 40.0);

    let level = removal_db(&mic, &process(&reference, &mic, at(15)).unwrap());
    let behind = removal_db(&mic, &process(&reference, &mic, at(18)).unwrap());
    println!("echo level with its reference: {level:.1} dB removed; 3 ms behind it: {behind:.1} dB removed");
    assert!(level < 10.0, "an echo level with its reference should not cancel, got {level:.1} dB");
    assert!(behind > 25.0, "an echo 3 ms behind its reference should cancel, got {behind:.1} dB");
}

#[test]
fn a_120_block_filter_runs() {
    // Twice the cap of the live config. Second arrival 400 ms after the
    // first: only a filter this long can reach it, and it needs many seconds.
    let mut ir = arrival(960, 480, 0.5, 5);
    let late = arrival(960 + 400 * 48, 480, 0.25, 9);
    ir.resize(late.len(), 0.0);
    for (a, b) in ir.iter_mut().zip(&late) {
        *a += b;
    }
    let (reference, mic) = echo_scene(20, &ir);
    let tuning = Tuning { filter_blocks: 120, suppression: Suppression::Off, ..Tuning::default() };
    let (out, stats) = process_with_stats(&reference, &mic, tuning).unwrap();
    let removed = removal_db(&mic, &out);
    println!("120 blocks, arrival at 400 ms: {removed:.1} dB removed after 20 s, {:.0}x real time", stats.speed());
    assert!(out.iter().all(|s| s.is_finite()));
    assert!(stats.untouched());
    // Removing the first arrival alone gives 5 dB; measured 40 dB.
    assert!(removed > 20.0, "the late arrival was not cancelled: {removed:.1} dB");
}

// ---------------------------------------------------------------------------
// Each processor gets its own tuning (process-wide hook, see src/aec/mod.rs)
// ---------------------------------------------------------------------------

#[test]
fn processors_built_back_to_back_keep_their_own_filter_length() {
    let (reference, mic) = two_arrival_scene(8);
    let short = Tuning { filter_blocks: 13, suppression: Suppression::Off, ..Tuning::default() };
    let long = Tuning { filter_blocks: 30, ..short };

    // Build both before running either, in both orders: whichever tuning was
    // installed last must not leak into the processor built first.
    for order in [[short, long], [long, short]] {
        let mut built: Vec<(Tuning, AecProcessor)> =
            order.iter().map(|t| (*t, AecProcessor::with_tuning(*t).unwrap())).collect();
        for (tuning, aec) in built.iter_mut() {
            let (out, _) = process_with(aec, &reference, &mic).unwrap();
            let removed = removal_db(&mic, &out);
            println!("two arrivals, {} blocks: {removed:.1} dB removed", tuning.filter_blocks);
            if tuning.filter_blocks == 13 {
                // Measured 5 dB: the second arrival is out of reach.
                assert!(removed < 10.0, "13 blocks removed {removed:.1} dB: it was built with a longer filter");
            } else {
                // Measured 41 dB.
                assert!(removed > 25.0, "30 blocks removed {removed:.1} dB: it was built with a shorter filter");
            }
        }
    }
}

/// Echo removed in the first second, before any filter has converged: only
/// the suppressor can do that, so it tells Stock from Off at once.
fn early_removal_db(aec: &mut AecProcessor, reference: &[f32], mic: &[f32]) -> f64 {
    let (out, _) = process_with(aec, reference, mic).unwrap();
    removal_db(mic, &out)
}

#[test]
fn processors_built_on_two_threads_keep_their_own_suppression() {
    let (reference, mic) = simple_scene(1);
    let (reference, mic) = (Arc::new(reference), Arc::new(mic));
    let start = Arc::new(Barrier::new(2));
    const BUILDS: usize = 16;

    let threads: Vec<_> = [Suppression::Off, Suppression::Stock]
        .into_iter()
        .map(|suppression| {
            let (reference, mic, start) = (reference.clone(), mic.clone(), start.clone());
            std::thread::spawn(move || {
                let tuning = Tuning { suppression, ..Tuning::default() };
                start.wait();
                // Build in a tight loop so the two threads' builds interleave,
                // then check every processor.
                let mut built: Vec<AecProcessor> =
                    (0..BUILDS).map(|_| AecProcessor::with_tuning(tuning).unwrap()).collect();
                let removed: Vec<f64> =
                    built.iter_mut().map(|aec| early_removal_db(aec, &reference, &mic)).collect();
                (suppression, removed)
            })
        })
        .collect();

    for thread in threads {
        let (suppression, removed) = thread.join().unwrap();
        let (low, high) = removed.iter().fold((f64::MAX, f64::MIN), |(lo, hi), r| (lo.min(*r), hi.max(*r)));
        println!("{suppression:?} on its own thread, {BUILDS} builds: {low:.1} to {high:.1} dB removed in the first second");
        for r in removed {
            match suppression {
                // Measured 6 dB: the linear filter is still converging.
                Suppression::Off => assert!(r < 15.0, "an Off processor suppressed: {r:.1} dB"),
                // Measured 38 dB.
                _ => assert!(r > 25.0, "a Stock processor did not suppress: {r:.1} dB"),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

#[test]
fn unsafe_input_is_refused() {
    let too_short = Tuning { filter_blocks: MIN_FILTER_BLOCKS - 1, ..Tuning::default() };
    assert!(process(&[], &[0.0; 480], too_short).is_err());
    let too_late = Tuning { mic_delay_ms: MAX_MIC_DELAY_MS + 1, ..Tuning::default() };
    assert!(process(&[], &[0.0; 480], too_late).is_err());
    // Odd number of reference samples: not interleaved stereo.
    assert!(process(&[0.0; 3], &[0.0; 480], Tuning::default()).is_err());
    // The shortest filter that is allowed does run.
    let shortest = Tuning { filter_blocks: MIN_FILTER_BLOCKS, ..Tuning::default() };
    assert_eq!(process(&[0.0; 960], &[0.0; 480], shortest).unwrap().len(), 480);
}
