// Small deterministic random number generator.
//
// The bench must give the same scene for the same seed on every machine and
// must not pull in a crate for it, so this is splitmix64: one multiply-xor
// chain per number, good enough statistics for audio noise.

use std::f64::consts::PI;

#[derive(Debug, Clone)]
pub struct Rng {
    state: u64,
    spare: Option<f64>,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed, spare: None }
    }

    /// An independent stream derived from this seed and a tag, so each part
    /// of a generator (notes, noise, phases) can draw without disturbing
    /// the others.
    pub fn derive(seed: u64, tag: u64) -> Self {
        let mut r = Self::new(seed ^ tag.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(17));
        // Stir, so neighbouring seeds and tags do not give related streams.
        r.next_u64();
        r.next_u64();
        r
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in 0.0..1.0.
    pub fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform in lo..hi.
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.uniform()
    }

    /// Uniform integer in 0..n.
    pub fn below(&mut self, n: usize) -> usize {
        ((self.uniform() * n as f64) as usize).min(n.saturating_sub(1))
    }

    /// Standard normal (Box-Muller; the second value of each pair is kept).
    pub fn gauss(&mut self) -> f64 {
        if let Some(v) = self.spare.take() {
            return v;
        }
        let u = (1.0 - self.uniform()).max(f64::MIN_POSITIVE);
        let v = self.uniform();
        let r = (-2.0 * u.ln()).sqrt();
        self.spare = Some(r * (2.0 * PI * v).sin());
        r * (2.0 * PI * v).cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_stream_and_seeds_differ() {
        let a: Vec<u64> = { let mut r = Rng::new(7); (0..8).map(|_| r.next_u64()).collect() };
        let b: Vec<u64> = { let mut r = Rng::new(7); (0..8).map(|_| r.next_u64()).collect() };
        let c: Vec<u64> = { let mut r = Rng::new(8); (0..8).map(|_| r.next_u64()).collect() };
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn uniform_and_gauss_have_the_right_moments() {
        let mut r = Rng::new(1);
        let n = 200_000;
        let (mut su, mut sg, mut sg2) = (0.0, 0.0, 0.0);
        for _ in 0..n {
            let u = r.uniform();
            assert!((0.0..1.0).contains(&u));
            su += u;
            let g = r.gauss();
            sg += g;
            sg2 += g * g;
        }
        let (mu, mg, vg) = (su / n as f64, sg / n as f64, sg2 / n as f64);
        println!("uniform mean {mu:.4}, gauss mean {mg:.4}, gauss variance {vg:.4}");
        assert!((mu - 0.5).abs() < 0.01 && mg.abs() < 0.01 && (vg - 1.0).abs() < 0.02);
    }
}
