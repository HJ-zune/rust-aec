// A measured room and a recorded voice, used when the files are on this
// machine. Bring your own: put the five files named below in
// `testdata/private/` (or point RUST_AEC_PRIVATE_DIR at them).
//
// Private audio never enters the repo. The files live in a directory
// outside version control; when it is missing every loader here returns
// `None` and the bench runs on the synthetic room and voice.
//
// The four impulse responses are REW exports (48 kHz, mono, direct sound
// near sample 48,000, arbitrary small amplitudes on one common scale):
// left speaker alone, right speaker alone, both speakers together, and
// both speakers together with the seat empty.
//
// There is no per-speaker measurement with the seat empty, so the "talker
// moved" pair of the private room is defined for a mono-fed pair of
// speakers: both seat states use the both-speakers responses, each speaker
// gets half (see `RoomIr::from_mono_pair`), and scenes that use them play
// the same signal on both channels.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use super::ir::{LEFT_PINK_GAIN_DB, PRE_SAMPLES, Response, RoomIr, direct_sound_index};
use crate::bench::SAMPLE_RATE;
use crate::wav;

/// Environment variable naming the directory with the private files.
pub const PRIVATE_DIR_ENV: &str = "RUST_AEC_PRIVATE_DIR";
/// Where the files are looked for otherwise, under the crate root or the
/// current directory.
pub const PRIVATE_DIR: &str = "testdata/private";

pub const IR_LEFT_FILE: &str = "left.wav";
pub const IR_RIGHT_FILE: &str = "right.wav";
pub const IR_BOTH_FILE: &str = "both.wav";
pub const IR_BOTH_EMPTY_SEAT_FILE: &str = "both-empty-seat.wav";
pub const VOICE_FILE: &str = "voice.wav";

/// Sample REW puts the direct sound at in its exports.
pub const REW_DIRECT_INDEX: usize = 48_000;

/// The private directory, if there is one: the environment variable when
/// set, else `testdata/private` under the crate root, else under the
/// current directory.
pub fn private_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(PRIVATE_DIR_ENV).filter(|v| !v.is_empty()) {
        let dir = PathBuf::from(dir);
        return dir.is_dir().then_some(dir);
    }
    [Path::new(env!("CARGO_MANIFEST_DIR")).join(PRIVATE_DIR), PathBuf::from(PRIVATE_DIR)].into_iter().find(|d| d.is_dir())
}

/// Read a 48 kHz WAV as one channel (the first, if there are more).
fn read_mono(path: &Path) -> Result<Vec<f32>> {
    let file = wav::read(path)?;
    if file.sample_rate as usize != SAMPLE_RATE {
        bail!("{} is at {} Hz; the bench needs {} Hz", path.display(), file.sample_rate, SAMPLE_RATE);
    }
    if file.frames() == 0 {
        bail!("{} holds no audio", path.display());
    }
    Ok(file.channel(0))
}

/// Cut the silence in front of an impulse response: it then starts
/// `PRE_SAMPLES` (2 ms) before its direct sound, which keeps the run-up a
/// measured response has. The whole tail is kept.
pub fn trim_ir(ir: &[f32]) -> Vec<f32> {
    ir[direct_sound_index(ir).saturating_sub(PRE_SAMPLES)..].to_vec()
}

/// An impulse response from a WAV file (48 kHz; any amplitude), trimmed to
/// start shortly before its direct sound.
pub fn load_ir(path: impl AsRef<Path>) -> Result<Vec<f32>> {
    Ok(trim_ir(&read_mono(path.as_ref())?))
}

/// The private room in its three forms, all on one scale and time axis.
#[derive(Debug, Clone, PartialEq)]
pub struct PrivateRooms {
    /// Left and right speaker measured one at a time, talker seated.
    pub stereo: RoomIr,
    /// Both speakers together, talker seated, as a mono-fed pair.
    pub pair_seated: RoomIr,
    /// Both speakers together, seat empty, as a mono-fed pair.
    pub pair_empty: RoomIr,
}

/// Load the four private impulse responses from a directory.
///
/// All four are cut at the same sample (2 ms before the earliest direct
/// sound among them), so they keep the time axis they were exported on.
/// Their amplitudes are arbitrary, so all four are multiplied by one
/// factor: the one that gives the left speaker's response the measured
/// pink-noise gain (`LEFT_PINK_GAIN_DB`). Level differences between the
/// four (left against right, seated against empty) stay as measured.
pub fn load_private_rooms_from(dir: impl AsRef<Path>) -> Result<PrivateRooms> {
    let dir = dir.as_ref();
    let read = |name: &str| read_mono(&dir.join(name));
    let files = [read(IR_LEFT_FILE)?, read(IR_RIGHT_FILE)?, read(IR_BOTH_FILE)?, read(IR_BOTH_EMPTY_SEAT_FILE)?];
    let start = files.iter().map(|f| direct_sound_index(f)).min().unwrap_or(0).saturating_sub(PRE_SAMPLES);
    let scale = 10f64.powf((LEFT_PINK_GAIN_DB - Response::of(&files[0][start..]).pink_gain_db()) / 20.0);
    let [left, right, both, both_empty] = files.map(|f| f[start.min(f.len())..].iter().map(|v| (*v as f64 * scale) as f32).collect::<Vec<f32>>());
    Ok(PrivateRooms { stereo: RoomIr::new(left, right), pair_seated: RoomIr::from_mono_pair(&both), pair_empty: RoomIr::from_mono_pair(&both_empty) })
}

/// The private rooms, or `None` when the directory or a file is missing.
/// A file that is there but cannot be used is reported on stderr.
pub fn load_private_rooms() -> Option<PrivateRooms> {
    let dir = private_dir()?;
    let names = [IR_LEFT_FILE, IR_RIGHT_FILE, IR_BOTH_FILE, IR_BOTH_EMPTY_SEAT_FILE];
    if names.iter().any(|n| !dir.join(n).is_file()) {
        return None;
    }
    load_private_rooms_from(&dir).map_err(|e| eprintln!("private room not used: {e:#}")).ok()
}

/// The recorded voice from a directory, as recorded (48 kHz, any
/// number of channels mixed to one). Exactly `VOICE_FILE`: other takes
/// that may sit beside it are ignored.
pub fn load_private_voice_from(dir: impl AsRef<Path>) -> Result<Vec<f32>> {
    let path = dir.as_ref().join(VOICE_FILE);
    let file = wav::read(&path)?;
    if file.sample_rate as usize != SAMPLE_RATE {
        bail!("{} is at {} Hz; the bench needs {} Hz", path.display(), file.sample_rate, SAMPLE_RATE);
    }
    let voice = file.to_mono();
    if voice.is_empty() {
        bail!("{} holds no audio", path.display());
    }
    Ok(voice)
}

/// The private voice, or `None` when the directory or the file is missing.
pub fn load_private_voice() -> Option<Vec<f32>> {
    let dir = private_dir()?;
    if !dir.join(VOICE_FILE).is_file() {
        return None;
    }
    load_private_voice_from(&dir).map_err(|e| eprintln!("private voice not used: {e:#}")).ok()
}

impl RoomIr {
    /// The measured room, talker seated, each speaker measured on its own.
    /// `None` without the private files.
    pub fn private() -> Option<Self> {
        load_private_rooms().map(|r| r.stereo)
    }

    /// The measured room seated and with the seat empty ("talker moved"),
    /// as mono-fed pairs: use them with stereo width 0. `None` without the
    /// private files.
    pub fn private_seated_and_empty() -> Option<(Self, Self)> {
        load_private_rooms().map(|r| (r.pair_seated, r.pair_empty))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::room::filt::highpass;
    use crate::bench::room::voice::{PauseSpec, active_level_db, insert_pauses};

    /// A folder of its own under the system temp directory.
    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rust-aec-room-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loads_a_made_up_set_of_files_and_trims_them() {
        // Stand-ins written to a temp folder, shaped like the REW exports
        // but much shorter: silence, then a direct sound, then a tail.
        let dir = temp_dir("loader");
        let make = |direct: usize, amp: f32| -> Vec<f32> {
            let mut ir = vec![0.0f32; 6000];
            ir[direct] = amp;
            for i in 1..800 {
                ir[direct + i] = amp * 0.3 * (-(i as f32) / 200.0).exp() * if i % 3 == 0 { -1.0 } else { 1.0 };
            }
            ir
        };
        for (name, direct, amp) in [(IR_LEFT_FILE, 4800, 0.02), (IR_RIGHT_FILE, 4810, 0.007), (IR_BOTH_FILE, 4800, 0.025), (IR_BOTH_EMPTY_SEAT_FILE, 4800, 0.03)] {
            wav::write(dir.join(name), &wav::Wav::mono(48_000, make(direct, amp)), wav::SampleFormat::Float32).unwrap();
        }
        let rooms = load_private_rooms_from(&dir).unwrap();
        // Cut 2 ms before the earliest direct sound; the tail is all there.
        assert_eq!(rooms.stereo.len(), 6000 - (4800 - PRE_SAMPLES));
        assert_eq!(direct_sound_index(&rooms.stereo.left), PRE_SAMPLES);
        // The right speaker keeps its 10 samples of extra delay and its level.
        assert_eq!(direct_sound_index(&rooms.stereo.right), PRE_SAMPLES + 10);
        let ratio = rooms.stereo.right[PRE_SAMPLES + 10] / rooms.stereo.left[PRE_SAMPLES];
        assert!((ratio - 0.35).abs() < 1e-4);
        // One scale for all: left has the calibrated gain, the others follow.
        assert!((rooms.stereo.left_pink_gain_db() - LEFT_PINK_GAIN_DB).abs() < 0.01);
        assert_eq!(rooms.pair_seated.left, rooms.pair_seated.right);
        let both_ratio = rooms.pair_empty.combined()[PRE_SAMPLES] / rooms.pair_seated.combined()[PRE_SAMPLES];
        assert!((both_ratio - 1.2).abs() < 1e-4);
        // Single file loader.
        let single = load_ir(dir.join(IR_RIGHT_FILE)).unwrap();
        assert_eq!(direct_sound_index(&single), PRE_SAMPLES);
        assert_eq!(single.len(), 6000 - (4810 - PRE_SAMPLES));
        // A voice file, and the errors: wrong rate, missing file.
        wav::write(dir.join(VOICE_FILE), &wav::Wav { sample_rate: 48_000, channels: 2, samples: vec![0.2, 0.4, -0.2, 0.0] }, wav::SampleFormat::Float32).unwrap();
        let voice = load_private_voice_from(&dir).unwrap();
        assert_eq!(voice.len(), 2);
        assert!((voice[0] - 0.3).abs() < 1e-6 && (voice[1] + 0.1).abs() < 1e-6);
        wav::write(dir.join(VOICE_FILE), &wav::Wav::mono(44_100, vec![0.1; 10]), wav::SampleFormat::Float32).unwrap();
        assert!(load_private_voice_from(&dir).is_err());
        std::fs::remove_file(dir.join(IR_BOTH_FILE)).unwrap();
        assert!(load_private_rooms_from(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // The tests below read the real private files. They print nothing
    // measured from them: only that they passed or were skipped.

    #[test]
    fn private_room_has_the_expected_shape() {
        let Some(dir) = private_dir().filter(|d| d.join(IR_LEFT_FILE).is_file()) else {
            println!("skipped: no private impulse responses on this machine");
            return;
        };
        // The exports as they are: 48 kHz, direct sound within 2 ms of
        // where REW puts it, next to nothing before it.
        for name in [IR_LEFT_FILE, IR_RIGHT_FILE, IR_BOTH_FILE, IR_BOTH_EMPTY_SEAT_FILE] {
            let raw = read_mono(&dir.join(name)).unwrap();
            assert!(raw.len() > REW_DIRECT_INDEX + SAMPLE_RATE / 2, "a private response is too short");
            let direct = direct_sound_index(&raw);
            assert!(direct.abs_diff(REW_DIRECT_INDEX) <= 96, "direct sound of a private response is not near sample 48,000");
            let before: f64 = raw[..direct - PRE_SAMPLES].iter().map(|v| (*v as f64).powi(2)).sum();
            let total: f64 = raw.iter().map(|v| (*v as f64).powi(2)).sum();
            assert!(before < 1e-3 * total, "a private response has real energy before its direct sound");
        }
        let rooms = load_private_rooms().expect("the private rooms should load");
        for room in [&rooms.stereo, &rooms.pair_seated, &rooms.pair_empty] {
            assert_eq!(room.len(), rooms.stereo.len());
            assert!(room.len() > SAMPLE_RATE, "the tail was not kept");
            assert!(room.direct_index().abs_diff(PRE_SAMPLES) <= 96);
            assert!(room.left.iter().chain(&room.right).all(|v| v.is_finite()));
        }
        assert!((rooms.stereo.left_pink_gain_db() - LEFT_PINK_GAIN_DB).abs() < 0.01);
        assert_eq!(rooms.pair_seated.left, rooms.pair_seated.right);
        assert_ne!(rooms.pair_seated, rooms.pair_empty);
        assert_eq!(RoomIr::private().unwrap(), rooms.stereo);
        assert!(RoomIr::private_seated_and_empty().is_some());
        println!("private impulse responses: loaded, shape as expected");
    }

    #[test]
    fn private_voice_loads_and_takes_pauses() {
        let Some(voice) = load_private_voice() else {
            println!("skipped: no private voice on this machine");
            return;
        };
        assert!(voice.len() > 30 * SAMPLE_RATE, "the private voice is shorter than 30 s");
        assert!(voice.iter().all(|v| v.is_finite()));
        let cleaned = highpass(&voice, 60.0);
        assert!(active_level_db(&cleaned).is_some(), "no talking found in the private voice");
        // One pause per 8 to 12 s when quiet points are found: at least 3
        // in a recording of a minute, each 2 to 3 s of digital silence.
        let paused = insert_pauses(&cleaned, 1, &PauseSpec::default());
        assert!(paused.gaps.len() >= 3, "too few quiet points found in the private voice");
        for (start, end) in &paused.gaps {
            assert!((2 * SAMPLE_RATE..=3 * SAMPLE_RATE).contains(&(end - start)));
            assert!(paused.samples[*start..*end].iter().all(|v| *v == 0.0));
        }
        assert_eq!(paused.samples.len(), cleaned.len() + paused.gaps.iter().map(|(a, b)| b - a).sum::<usize>());
        println!("private voice: loaded, pauses inserted");
    }
}
