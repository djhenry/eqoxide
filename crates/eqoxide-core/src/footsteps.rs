//! When the player's own movement makes a sound: footsteps, jumping and landing, entering or
//! leaving water, swimming and climbing (#226). Pure: the app feeds it each frame's body state and
//! plays what it returns.

use crate::creature_sound::CreatureSound;
use crate::sound_cue::number as snd;

/// Seconds between swimming strokes.
const SWIM_GAP: f32 = 0.55;
/// Seconds between the sounds of treading water.
const TREAD_GAP: f32 = 0.6;
/// Seconds between climbing sounds.
const CLIMB_GAP: f32 = 0.5;

/// The player's body this frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct Body {
    /// Server coordinates.
    pub pos: [f32; 3],
    pub vel_z: f32,
    pub on_ground: bool,
    pub in_water: bool,
    pub climbing: bool,
}

/// What a movement sounds like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    /// A `soundassets.txt` number.
    Number(u32),
    /// A sound of the player's own race.
    Racial(CreatureSound),
}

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
    since_water: f32,
    treading: bool,
    since_climb: f32,
    step: usize,
}

impl Footsteps {
    /// Advance by one frame of `dt` seconds; returns what to play, if anything.
    pub fn update(&mut self, body: Body, dt: f32) -> Option<Heard> {
        let Body { pos, vel_z, on_ground, in_water, climbing } = body;
        let last = self.last_pos.replace(pos);
        let moved = last.map(|p| ((pos[0] - p[0]).powi(2) + (pos[1] - p[1]).powi(2)).sqrt());
        let rise = last.map_or(0.0, |p| (pos[2] - p[2]).abs());
        let teleported = moved.is_none_or(|m| m > TELEPORT_DIST);
        if teleported {
            self.since_step = 0.0;
            self.since_water = 0.0;
            self.since_climb = 0.0;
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

        let mut sound = water_change.map(Heard::Number);
        if in_water || climbing {
            // Neither is walking, and what ends them is not a landing.
            self.since_step = 0.0;
            self.air_secs = 0.0;
            self.air_top_z = pos[2];
            self.was_grounded = false;
        }
        if in_water {
            self.since_climb = 0.0;
            let treading = moved.hypot(rise) < MIN_SPEED * dt;
            if water_change.is_some() || treading != self.treading {
                self.since_water = 0.0;
            }
            self.treading = treading;
            self.since_water += dt;
            let (gap, kind) = if treading { (TREAD_GAP, CreatureSound::Tread) } else { (SWIM_GAP, CreatureSound::Swim) };
            if self.since_water >= gap {
                self.since_water -= gap;
                sound = sound.or(Some(Heard::Racial(kind)));
            }
            return sound;
        }
        self.since_water = 0.0;
        if climbing {
            if rise < MIN_SPEED * dt {
                self.since_climb = 0.0;
                return sound;
            }
            self.since_climb += dt;
            if self.since_climb >= CLIMB_GAP {
                self.since_climb -= CLIMB_GAP;
                sound = sound.or(Some(Heard::Racial(CreatureSound::Climb)));
            }
            return sound;
        }
        self.since_climb = 0.0;

        if on_ground {
            if !self.was_grounded {
                let fell = self.air_top_z - pos[2];
                if fell >= HARD_FALL {
                    sound = sound.or(Some(Heard::Number(snd::FALL_HIT)));
                } else if self.air_secs >= MIN_AIR_SECS {
                    sound = sound.or(Some(Heard::Number(snd::JUMP_LAND)));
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
                    sound = sound.or(Some(Heard::Number(pool[self.step % pool.len()])));
                }
            }
            self.air_secs = 0.0;
            self.air_top_z = pos[2];
        } else {
            if self.was_grounded {
                self.air_top_z = pos[2];
                if vel_z > 0.0 {
                    sound = sound.or(Some(Heard::Racial(CreatureSound::Jump)));
                }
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

    fn at(f: &mut Footsteps, pos: [f32; 3], on_ground: bool, in_water: bool, dt: f32) -> Option<u32> {
        match f.update(Body { pos, on_ground, in_water, ..Default::default() }, dt) {
            Some(Heard::Number(n)) => Some(n),
            _ => None,
        }
    }

    /// Run `frames` of walking along x at `speed` units/s and collect what sounded.
    fn walk(f: &mut Footsteps, from_x: f32, speed: f32, frames: usize) -> (Vec<u32>, f32) {
        let dt = 1.0 / 60.0;
        let mut x = from_x;
        let mut out = Vec::new();
        for _ in 0..frames {
            x += speed * dt;
            out.extend(at(f, [x, 0.0, 0.0], true, false, dt));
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
        at(&mut f, [0.0, 0.0, 0.0], true, false, dt);
        for _ in 0..30 {
            assert_eq!(at(&mut f, [0.0, 0.0, 2.0], false, false, dt), None);
        }
        assert_eq!(at(&mut f, [0.0, 0.0, 0.0], true, false, dt), Some(snd::JUMP_LAND));

        let mut g = Footsteps::default();
        at(&mut g, [0.0, 0.0, 0.0], true, false, dt);
        for _ in 0..5 {
            at(&mut g, [0.0, 0.0, 1.0], false, false, dt);
        }
        assert_eq!(at(&mut g, [0.0, 0.0, 0.0], true, false, dt), None, "too brief to matter");
    }

    #[test]
    fn a_long_drop_lands_hard() {
        let dt = 1.0 / 60.0;
        let mut f = Footsteps::default();
        at(&mut f, [0.0, 0.0, 30.0], true, false, dt);
        for i in 0..20 {
            at(&mut f, [0.0, 0.0, 30.0 - i as f32], false, false, dt);
        }
        assert_eq!(at(&mut f, [0.0, 0.0, 0.0], true, false, dt), Some(snd::FALL_HIT));
    }

    #[test]
    fn entering_and_leaving_water_splash() {
        let dt = 1.0 / 60.0;
        let mut f = Footsteps::default();
        at(&mut f, [0.0, 0.0, 0.0], true, false, dt);
        assert_eq!(at(&mut f, [1.0, 0.0, 0.0], true, true, dt), Some(snd::WATER_IN));
        for i in 0..60 {
            assert_eq!(at(&mut f, [1.0 + i as f32 * 0.2, 0.0, 0.0], false, true, dt), None);
        }
        assert_eq!(at(&mut f, [13.0, 0.0, 0.0], true, false, dt), Some(snd::WATER_OUT));
    }

    #[test]
    fn a_teleport_is_not_a_walk_or_a_landing() {
        let dt = 1.0 / 60.0;
        let mut f = Footsteps::default();
        assert_eq!(at(&mut f, [0.0, 0.0, 0.0], true, false, dt), None, "the first frame only seeds");
        assert_eq!(at(&mut f, [500.0, 0.0, 0.0], true, false, dt), None);
        assert_eq!(at(&mut f, [500.0, 0.0, 0.0], true, false, dt), None);
    }

    /// What a second and a bit of `body`, moved by `step` each frame, sounds like.
    fn second(f: &mut Footsteps, mut body: Body, step: [f32; 3]) -> Vec<Heard> {
        (0..70)
            .filter_map(|_| {
                for (p, s) in body.pos.iter_mut().zip(step) {
                    *p += s;
                }
                f.update(body, 1.0 / 60.0)
            })
            .collect()
    }

    #[test]
    fn swimming_strokes_and_treading_have_their_own_sounds() {
        let water = Body { in_water: true, ..Default::default() };
        let mut f = Footsteps::default();
        f.update(water, 0.0);
        assert_eq!(second(&mut f, water, [0.2, 0.0, 0.0]), [Heard::Racial(CreatureSound::Swim); 2]);
        let mut g = Footsteps::default();
        g.update(water, 0.0);
        assert_eq!(second(&mut g, water, [0.0; 3]), [Heard::Racial(CreatureSound::Tread)]);
    }

    #[test]
    fn climbing_sounds_only_while_moving_and_ends_without_a_thud() {
        let ladder = Body { climbing: true, ..Default::default() };
        let mut f = Footsteps::default();
        f.update(ladder, 0.0);
        assert_eq!(second(&mut f, ladder, [0.0, 0.0, 0.2]), [Heard::Racial(CreatureSound::Climb); 2]);
        assert!(second(&mut f, Body { pos: [0.0, 0.0, 14.0], ..ladder }, [0.0; 3]).is_empty());
        let top = Body { pos: [0.0, 0.0, 14.0], on_ground: true, ..Default::default() };
        assert_eq!(f.update(top, 1.0 / 60.0), None);
    }

    #[test]
    fn jumping_sounds_but_stepping_off_a_ledge_does_not() {
        let ground = Body { on_ground: true, ..Default::default() };
        for (vel_z, heard) in [(20.0, Some(Heard::Racial(CreatureSound::Jump))), (-1.0, None)] {
            let mut f = Footsteps::default();
            f.update(ground, 0.0);
            let air = Body { on_ground: false, vel_z, ..ground };
            assert_eq!(f.update(air, 1.0 / 60.0), heard);
            assert_eq!(f.update(air, 1.0 / 60.0), None);
        }
    }
}
