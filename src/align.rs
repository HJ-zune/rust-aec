// Keeps the loopback reference aligned with the microphone.
//
// The speaker DAC, the microphone and the virtual cable each run on their own
// clock, and their packets arrive with scheduling jitter. The echo canceller
// only works if every microphone frame is paired with reference audio that is
// *older* than the echo it contains, by a steady amount. This module provides:
//
//   RefAligner  hands out exactly one frame of reference per microphone frame,
//               holding a small cushion and correcting clock drift one sample
//               at a time (inaudible, and trivial for the adaptive filter).
//   SampleTrim  the hysteresis controller behind that correction; also used to
//               keep the output ring from creeping towards empty or full.
//   DelayLine   a fixed microphone delay so the reference always leads.
//
// Nothing here touches Windows APIs, so it is unit-tested on any platform.

use std::collections::VecDeque;

/// Anything the aligner can pull interleaved samples from.
pub trait SampleSource {
    /// Samples (not frames) currently readable.
    fn available(&self) -> usize;
    /// Pop up to `dst.len()` samples, returning how many were read.
    fn pop(&mut self, dst: &mut [f32]) -> usize;
    /// Discard up to `n` samples, returning how many were discarded.
    fn skip(&mut self, n: usize) -> usize;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adjust {
    None,
    /// Consume one extra sample (buffer is running long).
    DropOne,
    /// Consume one sample fewer and repeat it (buffer is running short).
    AddOne,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrimState {
    Hold,
    Dropping,
    Stretching,
}

/// Hysteresis controller: nudges a buffer level back towards its target by at
/// most one sample every `interval` calls.
#[derive(Debug, Clone)]
pub struct SampleTrim {
    low_start: usize,
    low_stop: usize,
    high_stop: usize,
    high_start: usize,
    interval: u32,
    countdown: u32,
    state: TrimState,
}

impl SampleTrim {
    /// Start correcting when the level leaves `[target - step, target + step]`
    /// and stop once it is back within half a step of the target.
    pub fn around(target: usize, step: usize, interval: u32) -> Self {
        Self {
            low_start: target.saturating_sub(step),
            low_stop: target.saturating_sub(step / 2),
            high_stop: target + step / 2,
            high_start: target + step,
            interval,
            countdown: 0,
            state: TrimState::Hold,
        }
    }

    pub fn reset(&mut self) {
        self.state = TrimState::Hold;
        self.countdown = 0;
    }

    pub fn step(&mut self, level: usize) -> Adjust {
        self.state = match self.state {
            TrimState::Hold if level >= self.high_start => TrimState::Dropping,
            TrimState::Hold if level <= self.low_start => TrimState::Stretching,
            TrimState::Dropping if level <= self.high_stop => TrimState::Hold,
            TrimState::Stretching if level >= self.low_stop => TrimState::Hold,
            s => s,
        };
        if self.countdown > 0 {
            self.countdown -= 1;
            return Adjust::None;
        }
        match self.state {
            TrimState::Hold => Adjust::None,
            TrimState::Dropping => {
                self.countdown = self.interval;
                Adjust::DropOne
            }
            TrimState::Stretching => {
                self.countdown = self.interval;
                Adjust::AddOne
            }
        }
    }
}

/// Pairs each microphone frame with one frame of interleaved reference audio.
pub struct RefAligner {
    channels: usize,
    frame: usize,
    /// Frames kept in the ring after each pull, to absorb packet jitter.
    cushion: usize,
    primed: bool,
    trim: SampleTrim,
    backlog: usize,
    corrections: u64,
    resyncs: u64,
}

impl RefAligner {
    pub fn new(channels: usize, frame: usize, cushion: usize) -> Self {
        Self {
            channels,
            frame,
            cushion,
            primed: false,
            // one sample per 10 frames (100 ms) corrects up to ~200 ppm of drift
            trim: SampleTrim::around(cushion, frame, 10),
            backlog: 0,
            corrections: 0,
            resyncs: 0,
        }
    }

    /// Forget alignment state and drop everything queued (call on resume).
    pub fn reset(&mut self, src: &mut impl SampleSource) {
        let queued = src.available();
        src.skip(queued);
        self.primed = false;
        self.trim.reset();
        self.backlog = 0;
    }

    /// Frames left queued after the most recent pull.
    pub fn backlog_frames(&self) -> usize {
        self.backlog
    }

    pub fn corrections(&self) -> u64 {
        self.corrections
    }

    pub fn resyncs(&self) -> u64 {
        self.resyncs
    }

    /// Fill `out` (`frame * channels` interleaved samples) for one microphone
    /// frame. Returns false, with `out` zeroed, when no reference is playing.
    pub fn pull(&mut self, src: &mut impl SampleSource, out: &mut [f32]) -> bool {
        let ch = self.channels;
        debug_assert_eq!(out.len(), self.frame * ch);
        let mut avail = src.available() / ch;

        // Far too much queued (a stall, or audio that started before the mic):
        // jump straight back to the cushion rather than trimming for minutes.
        if avail > self.cushion + 4 * self.frame {
            let excess = avail - (self.cushion + self.frame);
            src.skip(excess * ch);
            avail -= excess;
            self.trim.reset();
            self.resyncs += 1;
        }

        if !self.primed {
            // After silence, wait for the cushion to build before consuming.
            // Nothing is lost: the audio stays queued and is handed out late,
            // which the fixed microphone delay accounts for.
            if avail >= self.cushion + self.frame {
                self.primed = true;
            } else {
                out.fill(0.0);
                self.backlog = avail;
                return false;
            }
        }

        if avail < self.frame {
            // Playback stopped (or the cushion ran dry). Flush the leftover
            // fragment so stale audio is not replayed when playback resumes.
            src.skip(avail * ch);
            out.fill(0.0);
            self.primed = false;
            self.trim.reset();
            self.backlog = 0;
            return false;
        }

        match self.trim.step(avail - self.frame) {
            Adjust::DropOne if avail > self.frame => {
                src.skip(ch);
                src.pop(out);
                self.corrections += 1;
            }
            Adjust::AddOne => {
                let n = (self.frame - 1) * ch;
                src.pop(&mut out[..n]);
                for c in 0..ch {
                    out[n + c] = out[n - ch + c];
                }
                self.corrections += 1;
            }
            _ => {
                src.pop(out);
            }
        }
        self.backlog = src.available() / ch;
        true
    }
}

/// Fixed delay for the microphone path.
pub struct DelayLine {
    buf: VecDeque<f32>,
    delay: usize,
}

impl DelayLine {
    pub fn new(delay_samples: usize) -> Self {
        let mut buf = VecDeque::with_capacity(delay_samples + 1024);
        buf.resize(delay_samples, 0.0);
        Self {
            buf,
            delay: delay_samples,
        }
    }

    pub fn reset(&mut self) {
        self.buf.clear();
        self.buf.resize(self.delay, 0.0);
    }

    /// Push `input` and write the equally long, delayed block to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut [f32]) {
        self.buf.extend(input.iter().copied());
        for o in out.iter_mut() {
            *o = self.buf.pop_front().unwrap_or(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Queue(VecDeque<f32>);
    impl SampleSource for Queue {
        fn available(&self) -> usize {
            self.0.len()
        }
        fn pop(&mut self, dst: &mut [f32]) -> usize {
            let n = dst.len().min(self.0.len());
            for d in dst[..n].iter_mut() {
                *d = self.0.pop_front().unwrap();
            }
            n
        }
        fn skip(&mut self, n: usize) -> usize {
            let n = n.min(self.0.len());
            self.0.drain(..n);
            n
        }
    }

    const FRAME: usize = 480;
    const CUSHION: usize = 960;

    /// Feed a ramp so any gap or repeat in the handed-out reference is visible.
    fn run(drift_ppm: f64, frames: usize) -> (Vec<f32>, RefAligner, usize) {
        let mut q = Queue(VecDeque::new());
        let mut al = RefAligner::new(1, FRAME, CUSHION);
        let mut out = vec![0.0f32; FRAME];
        let mut all = Vec::new();
        let (mut produced, mut owed) = (0u64, 0.0f64);
        let mut underruns_after_start = 0;
        for f in 0..frames {
            // the DAC clock produces slightly more or fewer than 480 per mic frame
            owed += FRAME as f64 * (1.0 + drift_ppm * 1e-6);
            while owed >= FRAME as f64 {
                for _ in 0..FRAME {
                    q.0.push_back(produced as f32);
                    produced += 1;
                }
                owed -= FRAME as f64;
            }
            let ok = al.pull(&mut q, &mut out);
            if !ok && f > 10 {
                underruns_after_start += 1;
            }
            if ok {
                all.extend_from_slice(&out);
            }
        }
        (all, al, underruns_after_start)
    }

    fn max_step(seq: &[f32]) -> f32 {
        seq.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn steady_clock_is_untouched() {
        let (all, al, underruns) = run(0.0, 2000);
        assert_eq!(underruns, 0);
        assert_eq!(al.corrections(), 0);
        assert!(all.windows(2).all(|w| w[1] - w[0] == 1.0));
        assert_eq!(al.backlog_frames(), CUSHION);
    }

    #[test]
    fn fast_dac_is_trimmed_one_sample_at_a_time() {
        // 150 ppm over 5 minutes: ~2,160 samples of drift, more than four packets.
        // (Kept under 2^24 samples so the f32 ramp stays exact.)
        let (all, al, underruns) = run(150.0, 30_000);
        assert_eq!(underruns, 0);
        assert_eq!(al.resyncs(), 0);
        assert!(al.corrections() > 1_500);
        assert!(max_step(&all) <= 2.0, "never skips more than one sample");
        assert!(al.backlog_frames() <= CUSHION + 2 * FRAME);
    }

    #[test]
    fn slow_dac_is_stretched_without_underrun() {
        let (all, al, underruns) = run(-150.0, 30_000);
        assert_eq!(underruns, 0);
        assert!(al.corrections() > 1_500);
        assert!(all.windows(2).all(|w| w[1] - w[0] == 1.0 || w[1] == w[0]));
        assert!(al.backlog_frames() >= FRAME / 2);
    }

    #[test]
    fn startup_backlog_is_dropped_at_once() {
        let mut q = Queue((0..48_000).map(|i| i as f32).collect());
        let mut al = RefAligner::new(1, FRAME, CUSHION);
        let mut out = vec![0.0f32; FRAME];
        assert!(al.pull(&mut q, &mut out));
        assert_eq!(al.resyncs(), 1);
        assert_eq!(al.backlog_frames(), CUSHION);
        // the newest audio is kept, the stale second is gone
        assert_eq!(out[0], (48_000 - CUSHION - FRAME) as f32);
    }

    #[test]
    fn silence_then_audio_reprimes() {
        let mut q = Queue(VecDeque::new());
        let mut al = RefAligner::new(2, FRAME, CUSHION);
        let mut out = vec![1.0f32; FRAME * 2];
        assert!(!al.pull(&mut q, &mut out));
        assert!(out.iter().all(|&s| s == 0.0));
        q.0.extend(std::iter::repeat(0.5).take(FRAME * 2 * 2));
        assert!(!al.pull(&mut q, &mut out), "still building the cushion");
        q.0.extend(std::iter::repeat(0.5).take(FRAME * 2));
        assert!(al.pull(&mut q, &mut out));
        assert_eq!(al.backlog_frames(), CUSHION);
    }

    #[test]
    fn delay_line_delays_by_exactly_n() {
        let mut d = DelayLine::new(5);
        let mut out = [0.0f32; 4];
        d.process(&[1.0, 2.0, 3.0, 4.0], &mut out);
        assert_eq!(out, [0.0; 4]);
        d.process(&[5.0, 6.0, 7.0, 8.0], &mut out);
        assert_eq!(out, [0.0, 1.0, 2.0, 3.0]);
    }
}
