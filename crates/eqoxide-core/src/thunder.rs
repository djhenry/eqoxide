//! Rolling thunder while it rains (#226). Pure: the app feeds it the frame time and whether it is
//! raining, and plays the sound number it returns. The native client's timing is not known, so
//! this is a random 25-70 s gap between claps.

use crate::sound_cue::number as snd;

const MIN_GAP: f32 = 25.0;
const MAX_GAP: f32 = 70.0;

#[derive(Debug)]
pub struct Thunder {
    until_next: f32,
    rng: u32,
    clap: usize,
}

impl Default for Thunder {
    fn default() -> Self {
        let mut t = Thunder { until_next: 0.0, rng: 0x9E37_79B9, clap: 0 };
        t.until_next = t.gap();
        t
    }
}

impl Thunder {
    fn gap(&mut self) -> f32 {
        // xorshift32: cheap, no dependency, and quality is irrelevant here
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        MIN_GAP + (self.rng % 10_000) as f32 / 10_000.0 * (MAX_GAP - MIN_GAP)
    }

    /// The thunder number to play this frame, if a clap is due. The clock only runs in rain.
    pub fn update(&mut self, dt: f32, raining: bool) -> Option<u32> {
        if !raining {
            return None;
        }
        self.until_next -= dt;
        if self.until_next > 0.0 {
            return None;
        }
        self.until_next = self.gap();
        self.clap += 1;
        Some(snd::THUNDER[self.clap % snd::THUNDER.len()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_weather_never_thunders() {
        let mut t = Thunder::default();
        assert!((0..100_000).all(|_| t.update(0.1, false).is_none()));
    }

    #[test]
    fn rain_thunders_at_spaced_intervals_with_both_files() {
        let mut t = Thunder::default();
        let mut at = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for i in 0..100_000 {
            if let Some(n) = t.update(0.1, true) {
                assert!(snd::THUNDER.contains(&n));
                seen.insert(n);
                at.push(i as f32 * 0.1);
            }
        }
        assert!(at.len() > 20);
        assert!(at.windows(2).all(|w| w[1] - w[0] >= MIN_GAP - 0.2 && w[1] - w[0] <= MAX_GAP + 0.2));
        assert_eq!(seen.len(), 2);
    }
}
