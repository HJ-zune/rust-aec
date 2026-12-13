// The audio the engine hands to the Calibrate window while it is open.
//
// The engine pushes every frame pair it gives the canceller; the window
// drains them a few dozen times a second. Nothing here is Windows-specific.

use std::sync::{Arc, Mutex};

use crate::aec::{FRAME_SIZE, REF_CHANNELS};
use crate::bench::SAMPLE_RATE;

/// The most audio kept waiting for the window. A window that stops
/// draining (it never should) loses audio instead of growing without limit.
const MAX_QUEUED_S: usize = 5;

/// What one `drain` returns: whole frames, reference interleaved stereo.
#[derive(Debug, Default)]
pub struct Drained {
    pub reference: Vec<f32>,
    pub mic: Vec<f32>,
    /// Audio was thrown away since the last drain, so what is here does
    /// not follow on from what came before.
    pub gap: bool,
}

#[derive(Default)]
struct Queue {
    reference: Vec<f32>,
    mic: Vec<f32>,
    gap: bool,
}

/// Shared between the engine (which pushes) and the window (which drains).
/// The engine stops pushing, and lets go of the microphone if nothing else
/// needs it, as soon as the window drops its end.
#[derive(Default)]
pub struct Tap {
    queue: Mutex<Queue>,
}

impl Tap {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Engine side: one reference frame (interleaved stereo) and the
    /// microphone frame that goes with it.
    pub fn push(&self, reference_frame: &[f32], mic_frame: &[f32]) {
        if reference_frame.len() != FRAME_SIZE * REF_CHANNELS || mic_frame.len() != FRAME_SIZE {
            return;
        }
        let Ok(mut q) = self.queue.lock() else { return };
        if q.mic.len() >= MAX_QUEUED_S * SAMPLE_RATE {
            q.reference.clear();
            q.mic.clear();
            q.gap = true;
        }
        q.reference.extend_from_slice(reference_frame);
        q.mic.extend_from_slice(mic_frame);
    }

    /// Window side: everything pushed since the last call.
    pub fn drain(&self) -> Drained {
        let Ok(mut q) = self.queue.lock() else { return Drained::default() };
        Drained {
            reference: std::mem::take(&mut q.reference),
            mic: std::mem::take(&mut q.mic),
            gap: std::mem::take(&mut q.gap),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_come_out_in_order_and_once() {
        let tap = Tap::new();
        tap.push(&[0.5; FRAME_SIZE * REF_CHANNELS], &[0.25; FRAME_SIZE]);
        tap.push(&[-0.5; FRAME_SIZE * REF_CHANNELS], &[-0.25; FRAME_SIZE]);
        let d = tap.drain();
        assert_eq!(d.mic.len(), 2 * FRAME_SIZE);
        assert_eq!(d.reference.len(), 2 * FRAME_SIZE * REF_CHANNELS);
        assert_eq!((d.mic[0], d.mic[FRAME_SIZE]), (0.25, -0.25));
        assert!(!d.gap);
        assert!(tap.drain().mic.is_empty());
    }

    #[test]
    fn odd_sized_frames_are_ignored() {
        let tap = Tap::new();
        tap.push(&[0.0; 7], &[0.0; FRAME_SIZE]);
        tap.push(&[0.0; FRAME_SIZE * REF_CHANNELS], &[0.0; 3]);
        assert!(tap.drain().mic.is_empty());
    }

    #[test]
    fn a_window_that_stops_draining_loses_audio_and_is_told() {
        let tap = Tap::new();
        let frames = MAX_QUEUED_S * SAMPLE_RATE / FRAME_SIZE + 3;
        for _ in 0..frames {
            tap.push(&[0.0; FRAME_SIZE * REF_CHANNELS], &[0.0; FRAME_SIZE]);
        }
        let d = tap.drain();
        assert!(d.gap);
        assert_eq!(d.mic.len(), 3 * FRAME_SIZE);
        assert!(!tap.drain().gap);
    }
}
