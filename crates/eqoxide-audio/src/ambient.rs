//! Positional zone ambience: decides, from the listener position and time of day, which
//! emitters loop and which one-shots fire. Pure logic (no device) so it is unit-tested.

use crate::manifest::{SoundRef, ZoneSounds};

/// Linear falloff from full volume at the emitter to silence at its radius.
pub fn radius_gain(distance: f32, radius: f32) -> f32 {
    if radius <= 0.0 || !distance.is_finite() {
        return 0.0;
    }
    (1.0 - distance / radius).clamp(0.0, 1.0)
}

/// Attenuation for a sound played at a world position (combat, spell effects): full volume
/// inside `FULL_VOLUME_DISTANCE`, linear to silence at `CUTOFF_DISTANCE`.
pub const FULL_VOLUME_DISTANCE: f32 = 20.0;
pub const CUTOFF_DISTANCE: f32 = 200.0;

pub fn distance_gain(distance: f32) -> f32 {
    if !distance.is_finite() || distance >= CUTOFF_DISTANCE {
        return 0.0;
    }
    if distance <= FULL_VOLUME_DISTANCE {
        return 1.0;
    }
    1.0 - (distance - FULL_VOLUME_DISTANCE) / (CUTOFF_DISTANCE - FULL_VOLUME_DISTANCE)
}

/// Tiny deterministic generator for repeat jitter (no `rand` dependency, testable).
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed | 1)
    }
    /// Uniform in `[0, 1)`.
    pub fn next_f32(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32) / (1u64 << 24) as f32
    }
}

/// Gap between one-shot repeats, seconds. The emitter records' `repeat_*` bytes are only
/// meaningful for the music/global-SFX emitters (which are not played here); for the zone-bank
/// emitters they mirror the radius, so they must not be read as delays.
const GAP_MIN_S: f32 = 4.0;
const GAP_MAX_S: f32 = 10.0;

/// What the engine should be doing this frame.
#[derive(Debug, Default, PartialEq)]
pub struct AmbientFrame {
    /// `(emitter index, sound name, gain)` for every looping emitter currently audible.
    pub loops: Vec<(usize, String, f32)>,
    /// `(emitter index, sound name, gain)` one-shots that came due this frame.
    pub one_shots: Vec<(usize, String, f32)>,
}

pub struct Ambient {
    zone: Option<ZoneSounds>,
    /// Seconds until each emitter's next one-shot; `None` until first audible.
    next: Vec<Option<f32>>,
    rng: Rng,
}

impl Ambient {
    pub fn new(seed: u64) -> Self {
        Ambient { zone: None, next: Vec::new(), rng: Rng::new(seed) }
    }

    pub fn set_zone(&mut self, zone: Option<ZoneSounds>) {
        self.next = vec![None; zone.as_ref().map_or(0, |z| z.emitters.len())];
        self.zone = zone;
    }

    pub fn zone(&self) -> Option<&ZoneSounds> {
        self.zone.as_ref()
    }

    fn interval(&mut self) -> f32 {
        GAP_MIN_S + (GAP_MAX_S - GAP_MIN_S) * self.rng.next_f32()
    }

    /// Advance by `dt` seconds with the listener at `listener` (server coordinates).
    pub fn tick(&mut self, dt: f32, listener: [f32; 3], night: bool) -> AmbientFrame {
        let mut frame = AmbientFrame::default();
        let Some(zone) = self.zone.take() else { return frame };
        for (i, e) in zone.emitters.iter().enumerate() {
            let SoundRef::Sound { name, looping } = e.slot(night) else {
                self.next[i] = None;
                continue;
            };
            let p = e.server_pos();
            let d = ((p[0] - listener[0]).powi(2) + (p[1] - listener[1]).powi(2) + (p[2] - listener[2]).powi(2)).sqrt();
            let gain = radius_gain(d, e.radius);
            if gain <= 0.0 {
                self.next[i] = None; // leaving the radius re-arms the emitter
                continue;
            }
            if *looping {
                frame.loops.push((i, name.clone(), gain));
                continue;
            }
            match self.next[i] {
                // First time audible: stagger the start so a whole zone doesn't fire at once.
                None => {
                    let wait = self.interval() * self.rng.next_f32();
                    self.next[i] = Some(wait);
                }
                Some(left) if left <= dt => {
                    frame.one_shots.push((i, name.clone(), gain));
                    self.next[i] = Some(self.interval());
                }
                Some(left) => self.next[i] = Some(left - dt),
            }
        }
        self.zone = Some(zone);
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Emitter;

    fn emitter(x: f32, looping: bool, night: SoundRef) -> Emitter {
        Emitter {
            x,
            y: 0.0,
            z: 0.0,
            radius: 100.0,
            kind: 0,
            day: SoundRef::Sound { name: "wind".into(), looping },
            night,
        }
    }

    fn zone(emitters: Vec<Emitter>) -> ZoneSounds {
        ZoneSounds { zone: "z".into(), emitters }
    }

    #[test]
    fn gains() {
        assert_eq!(radius_gain(0.0, 100.0), 1.0);
        assert_eq!(radius_gain(50.0, 100.0), 0.5);
        assert_eq!(radius_gain(100.0, 100.0), 0.0);
        assert_eq!(radius_gain(1.0, 0.0), 0.0);
        assert_eq!(distance_gain(5.0), 1.0);
        assert_eq!(distance_gain(200.0), 0.0);
        assert!((distance_gain(110.0) - 0.5).abs() < 1e-6);
        assert_eq!(distance_gain(f32::NAN), 0.0);
    }

    #[test]
    fn looping_emitter_is_audible_only_inside_its_radius() {
        let mut a = Ambient::new(1);
        a.set_zone(Some(zone(vec![emitter(0.0, true, SoundRef::None)])));
        let near = a.tick(0.1, [-20.0, 0.0, 0.0], false); // server x = -emitter x
        assert_eq!(near.loops.len(), 1);
        assert!((near.loops[0].2 - 0.8).abs() < 1e-5);
        assert!(a.tick(0.1, [500.0, 0.0, 0.0], false).loops.is_empty());
    }

    #[test]
    fn night_slot_can_silence_an_emitter() {
        let mut a = Ambient::new(1);
        a.set_zone(Some(zone(vec![emitter(0.0, true, SoundRef::None)])));
        assert_eq!(a.tick(0.1, [0.0, 0.0, 0.0], false).loops.len(), 1);
        assert!(a.tick(0.1, [0.0, 0.0, 0.0], true).loops.is_empty());
    }

    #[test]
    fn one_shot_repeats_on_its_interval_and_only_while_near() {
        let mut a = Ambient::new(7);
        a.set_zone(Some(zone(vec![emitter(0.0, false, SoundRef::None)])));
        let mut fired = 0;
        for _ in 0..200 {
            fired += a.tick(0.1, [0.0, 0.0, 0.0], false).one_shots.len();
        }
        // 20 s at a 4-10 s gap, after a staggered first start.
        assert!((1..=5).contains(&fired), "fired {fired}");
        let mut far = 0;
        for _ in 0..200 {
            far += a.tick(0.1, [9999.0, 0.0, 0.0], false).one_shots.len();
        }
        assert_eq!(far, 0);
    }

    #[test]
    fn music_and_global_slots_are_not_ambience() {
        let mut a = Ambient::new(1);
        let mut e = emitter(0.0, true, SoundRef::None);
        e.day = SoundRef::Music { track: 1 };
        a.set_zone(Some(zone(vec![e])));
        assert_eq!(a.tick(0.1, [0.0, 0.0, 0.0], false), AmbientFrame::default());
    }

    #[test]
    fn no_zone_is_silent() {
        assert_eq!(Ambient::new(1).tick(1.0, [0.0; 3], false), AmbientFrame::default());
    }
}
