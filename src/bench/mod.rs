// Offline bench: run recorded or synthetic audio through the same per-frame
// pipeline as the live engine, and score the result.
//
//   room     builds a Scene (reference, microphone and its known parts)   B4
//   offline  runs reference + microphone through the canceller           B2
//   meter    scores the cleaned output against the Scene's known parts   B3
//   sweep    runs many settings over the scenes and writes the tables    B5
//
// Everything here is platform-neutral. All audio is 48 kHz f32.

pub mod meter;
pub mod offline;
pub mod room;
pub mod sweep;

/// Sample rate of every signal in the bench.
pub const SAMPLE_RATE: usize = crate::aec::SAMPLE_RATE;

/// What is sounding during a stretch of a scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentKind {
    /// Nothing but the noise floor.
    Silence,
    /// Music on the speakers, talker silent. Echo removal is scored here.
    MusicOnly,
    /// Talker speaking, speakers silent.
    VoiceOnly,
    /// Music and talker together. Voice kept and distortion are scored here.
    DoubleTalk,
}

/// A stretch of a scene, in mono sample positions: `start..end`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub kind: SegmentKind,
    pub start: usize,
    pub end: usize,
}

/// One bench input with its ground truth.
///
/// `mic` is what the microphone hears: `echo + voice + noise`, sample for
/// sample. The three parts are kept so the meter can tell how much of each
/// survives in the cleaned output. `mic`, `echo`, `voice` and `noise` all
/// have the same length; `reference` is interleaved stereo and holds twice
/// as many samples.
#[derive(Debug, Clone, Default)]
pub struct Scene {
    /// What was sent to the speakers: interleaved stereo (L, R per frame).
    pub reference: Vec<f32>,
    /// Microphone signal: echo + voice + noise.
    pub mic: Vec<f32>,
    /// The speakers as heard at the microphone, alone.
    pub echo: Vec<f32>,
    /// The talker as heard at the microphone, alone (zeros where silent).
    pub voice: Vec<f32>,
    /// The noise floor at the microphone, alone.
    pub noise: Vec<f32>,
    /// What is sounding when. Segments do not overlap and are in time order.
    pub segments: Vec<Segment>,
}

impl Scene {
    /// Length in mono samples.
    pub fn len(&self) -> usize {
        self.mic.len()
    }

    pub fn is_empty(&self) -> bool {
        self.mic.is_empty()
    }

    /// Segments of one kind.
    pub fn segments_of(&self, kind: SegmentKind) -> impl Iterator<Item = &Segment> {
        self.segments.iter().filter(move |s| s.kind == kind)
    }
}
