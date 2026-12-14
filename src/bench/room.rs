// Room model (bench item B4): builds bench inputs with known parts.
//
// A scene is music played through a room into a microphone, a talker, and
// a noise floor, with every part kept so the meter can tell what the
// canceller did to each.
//
//   music     music-like signals from a seed (pink, multitone, sweeps, mix)
//   ir        the pair of room impulse responses and their analysis
//   synth     the synthetic room, generated from the measured facts
//   private   a measured room and a recorded voice, when the files exist
//   voice     synthetic voice, voice activity, inserted pauses
//   resample  clock drift in parts per million
//   scene     the spec and builder that put it all together
//
// Typical use:
//
//   let scene = SceneSpec::synthetic().build();
//   let drifting = SceneSpec::synthetic().with_drift_ppm(50.0).build();
//   let moved = SceneSpec::synthetic_talker_moves(20.0).build();
//   if let Some(spec) = SceneSpec::private() { let scene = spec.build(); }
//
// See scene.rs for the segment convention and the levels.

pub mod filt;
pub mod ir;
pub mod music;
pub mod private;
pub mod resample;
pub mod rng;
pub mod scene;
pub mod synth;
pub mod voice;

pub use ir::{IrFacts, LEFT_PINK_GAIN_DB, Response, RoomIr, analyze, band_decay_time_s, decay_time_ms, direct_sound_index, energy_decay_db};
pub use music::{MusicKind, music_mono, music_stereo};
pub use private::{load_ir, load_private_rooms, load_private_voice, private_dir};
pub use resample::resample_ppm;
pub use scene::{RoomSwitch, SceneLevels, SceneSpec, VoiceSource, default_timeline, noise_floor, scene_levels, scene_voice_activity, write_scene_wavs};
pub use voice::{PauseSpec, Paused, active_level_db, insert_pauses, synthetic_voice, voice_activity};
