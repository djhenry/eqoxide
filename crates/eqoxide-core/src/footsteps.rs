//! When the player's own movement makes a sound: footsteps, landing, and entering or leaving water
//! (#226). Pure: the app feeds it each frame's position and ground/water state and plays the
//! sound number it returns.

use crate::sound_cue::number as snd;

/// Seconds between footsteps while moving on the ground, walking or running.
const STEP_GAP: f32 = 0.5;
/// Horizontal speed (units/s) below which the player is standing, not walking.
const MIN_SPEED: f32 = 1.0;
/// Horizontal speed (units/s) above which the player counts as running.
const RUN_SPEED: f32 = 14.0;
/// A jump shorter than this is not worth a landing sound.
const MIN_AIR_SECS: f32 = 0.2;
/// A drop of at least this many units lands hard.
const HARD_FALL: f32 = 12.0;
/// One frame covering more than this is a teleport or zone change, not walking.
const TELEPORT_DIST: f32 = 40.0;

#[derive(Debug, Default)]
pub struct Footsteps {
    last_pos: Option<[f32; 3]>,
    since_step: f32,
    air_secs: f32,
    air_top_z: f32,
    was_grounded: bool,
    was_in_water: bool,
    step: usize,
}

impl Footsteps {
    /// Advance by one frame; returns the `soundassets.txt` number to play, if any. `dt` is the frame
    /// time in seconds.
    pub fn update(&mut self, pos: [f32; 3], on_ground: bool, in_water: bool, dt: f32) -> Option<u32> {
        let moved = self.last_pos.map(|p| ((pos[0] - p[0]).powi(2) + (pos[1] - p[1]).powi(2)).sqrt());
        self.last_pos = Some(pos);
        let teleported = moved.is_none_or(|m| m > TELEPORT_DIST);
        if teleported {
            self.since_step = 0.0;
            self.air_secs = 0.0;
            self.was_grounded = on_ground;
            self.was_in_water = in_water;
            return None;
        }
        let moved = moved.unwrap_or(0.0);

        let water_change = match (self.was_in_water, in_water) {
            (false, true) => Some(snd::WATER_IN),
            (true, false) => Some(snd::WATER_OUT),
            _ => None,
        };
        self.was_in_water = in_water;

        let mut sound = water_change;
        if in_water {
            // Swimming is not walking, and a splash is not a landing.
            self.since_step = 0.0;
            self.air_secs = 0.0;
            self.was_grounded = false;
            return sound;
        }

        if on_ground {
            if !self.was_grounded {
                let fell = self.air_top_z - pos[2];
                if fell >= HARD_FALL {
                    sound = sound.or(Some(snd::FALL_HIT));
                } else if self.air_secs >= MIN_AIR_SECS {
                    sound = sound.or(Some(snd::JUMP_LAND));
                }
                self.since_step = 0.0;
            } else {
                let speed = if dt > 0.0 { moved / dt } else { 0.0 };
                let running = speed > RUN_SPEED;
                if speed < MIN_SPEED {
                    self.since_step = 0.0;
                } else {
                    self.since_step += dt;
                }
                if self.since_step >= STEP_GAP {
                    self.since_step -= STEP_GAP;
                    self.step = self.step.wrapping_add(1);
                    let pool = if running { &snd::STEP_RUN } else { &snd::STEP_WALK };
                    sound = sound.or(Some(pool[self.step % pool.len()]));
                }
            }
            self.air_secs = 0.0;
            self.air_top_z = pos[2];
        } else {
            if self.was_grounded {
                self.air_top_z = pos[2];
            }
            self.air_top_z = self.air_top_z.max(pos[2]);
            self.air_secs += dt;
        }
        self.was_grounded = on_ground;
        sound
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run `frames` of walking along x at `speed` units/s and collect what sounded.
    fn walk(f: &mut Footsteps, from_x: f32, speed: f32, frames: usize) -> (Vec<u32>, f32) {
        let dt = 1.0 / 60.0;
        let mut x = from_x;
        let mut out = Vec::new();
        for _ in 0..frames {
            x += speed * dt;
            out.extend(f.update([x, 0.0, 0.0], true, false, dt));
        }
        (out, x)
    }

    #[test]
    fn standing_still_is_silent_and_walking_steps_once_per_stride() {
        let mut f = Footsteps::default();
        let (still, _) = walk(&mut f, 0.0, 0.0, 120);
        assert!(still.is_empty());
        let (steps, _) = walk(&mut f, 0.0, 10.0, 70); // a little over 1 s → two steps, 0.5 s apart
        assert_eq!(steps.len(), 2);
        assert!(steps.iter().all(|s| snd::STEP_WALK.contains(s)));
    }

    #[test]
    fn running_uses_the_run_steps() {
        let mut f = Footsteps::default();
        let (steps, _) = walk(&mut f, 0.0, 24.0, 70);
        assert_eq!(steps.len(), 2);
        assert!(steps.iter().all(|s| snd::STEP_RUN.contains(s)));
    }

    #[test]
    fn successive_steps_alternate_files() {
        let mut f = Footsteps::default();
        let (steps, _) = walk(&mut f, 0.0, 10.0, 70);
        assert_ne!(steps[0], steps[1]);
    }

    #[test]
    fn a_jump_lands_with_a_thud_and_a_hop_does_not() {
        let dt = 1.0 / 60.0;
        let mut f = Footsteps::default();
        f.update([0.0, 0.0, 0.0], true, false, dt);
        for _ in 0..30 {
            assert_eq!(f.update([0.0, 0.0, 2.0], false, false, dt), None);
        }
        assert_eq!(f.update([0.0, 0.0, 0.0], true, false, dt), Some(snd::JUMP_LAND));

        let mut g = Footsteps::default();
        g.update([0.0, 0.0, 0.0], true, false, dt);
        for _ in 0..5 {
            g.update([0.0, 0.0, 1.0], false, false, dt);
        }
        assert_eq!(g.update([0.0, 0.0, 0.0], true, false, dt), None, "too brief to matter");
    }

    #[test]
    fn a_long_drop_lands_hard() {
        let dt = 1.0 / 60.0;
        let mut f = Footsteps::default();
        f.update([0.0, 0.0, 30.0], true, false, dt);
        for i in 0..20 {
            f.update([0.0, 0.0, 30.0 - i as f32], false, false, dt);
        }
        assert_eq!(f.update([0.0, 0.0, 0.0], true, false, dt), Some(snd::FALL_HIT));
    }

    #[test]
    fn entering_and_leaving_water_splash_and_swimming_is_otherwise_quiet() {
        let dt = 1.0 / 60.0;
        let mut f = Footsteps::default();
        f.update([0.0, 0.0, 0.0], true, false, dt);
        assert_eq!(f.update([1.0, 0.0, 0.0], true, true, dt), Some(snd::WATER_IN));
        for i in 0..60 {
            assert_eq!(f.update([1.0 + i as f32 * 0.2, 0.0, 0.0], false, true, dt), None);
        }
        assert_eq!(f.update([13.0, 0.0, 0.0], true, false, dt), Some(snd::WATER_OUT));
    }

    #[test]
    fn a_teleport_is_not_a_walk_or_a_landing() {
        let dt = 1.0 / 60.0;
        let mut f = Footsteps::default();
        assert_eq!(f.update([0.0, 0.0, 0.0], true, false, dt), None, "the first frame only seeds");
        assert_eq!(f.update([500.0, 0.0, 0.0], true, false, dt), None);
        assert_eq!(f.update([500.0, 0.0, 0.0], true, false, dt), None);
    }
}
