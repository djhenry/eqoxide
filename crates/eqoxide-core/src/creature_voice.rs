//! Sounds that stay with a creature while it does something: its standing loop, its idle fidget, and
//! the loops it makes walking or running (#226).

use crate::creature_sound::mix;
use crate::game_state::{Entity, Pose};
use std::collections::HashMap;

const SLOT_STAND: usize = 0;
const SLOT_FIDGET_A: usize = 1;
const SLOT_FIDGET_B: usize = 2;
const SLOT_WALK: usize = 12;
const SLOT_RUN: usize = 13;

/// Seconds of standing between fidget rolls.
const FIDGET_ROLL_SECS: f32 = 5.0;
/// A stand-in for the length of the fidget animation.
const FIDGET_SECS: f32 = 3.0;

/// What a creature is doing, as far as its attached sound cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// Standing still; the only state in which it fidgets.
    Standing,
    Walking,
    Running,
    /// Alive and still, but not standing (sitting, crouching, lying).
    Resting,
    Dead,
}

/// One creature as seen this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Actor {
    pub id: u32,
    pub race: u32,
    pub female: bool,
    /// Server coordinates.
    pub pos: [f32; 3],
    pub motion: Motion,
}

/// Wire gait of a walking creature whose walking speed the server did not give.
const DEFAULT_WALK_GAIT: f32 = 12.0;
/// Wire gait units per unit of spawn walking speed.
const GAIT_PER_SPEED: f32 = 40.0;

impl Actor {
    pub fn from_entity(e: &Entity) -> Self {
        let walk = if e.walkspeed > 0.0 { e.walkspeed * GAIT_PER_SPEED } else { DEFAULT_WALK_GAIT };
        let gait = e.gait.map_or(0, |g| g.raw());
        let motion = if e.dead {
            Motion::Dead
        } else if gait as f32 > walk + 0.01 {
            Motion::Running
        } else if gait != 0 {
            Motion::Walking
        } else if e.pose == Pose::Standing {
            Motion::Standing
        } else {
            Motion::Resting
        };
        Actor { id: e.spawn_id, race: e.race_id, female: e.gender == 1, pos: [e.x, e.y, e.z], motion }
    }
}

/// The rolls `CreatureVoices` asks for.
#[derive(Debug, Default)]
pub struct Dice(u64);

impl Dice {
    /// A number in 1..=100.
    pub fn roll(&mut self) -> u32 {
        self.0 += 1;
        (mix(self.0) % 100) as u32 + 1
    }
}

/// A sound that follows a creature for as long as it is listed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttachedSound {
    /// The creature's spawn id; one attached sound per creature.
    pub id: u32,
    /// Changes whenever the sound must start over.
    pub instance: u32,
    pub race: u32,
    pub female: bool,
    /// Slot in the creature's sound row.
    pub slot: usize,
    /// Slot to use when `slot` is empty.
    pub fallback: Option<usize>,
    pub looping: bool,
    /// Server coordinates.
    pub at: [f32; 3],
}

/// Full volume within this distance of the creature.
pub const ATTACHED_FULL_DIST: f32 = 3.0;
/// Silent at and beyond this distance.
pub const ATTACHED_MAX_DIST: f32 = 72.0;

/// What is remembered about one creature between frames.
#[derive(Debug, Clone, Copy)]
struct Voice {
    motion: Motion,
    instance: u32,
    /// Seconds of standing since the last roll.
    since_roll: f32,
    /// Slot and seconds left of the fidget in progress.
    fidget: Option<(usize, f32)>,
}

/// Decides which attached sound each creature should be making.
#[derive(Debug, Default)]
pub struct CreatureVoices {
    voices: HashMap<u32, Voice>,
    /// Shared by all creatures, so a returning one never reuses an instance.
    last_instance: u32,
}

impl CreatureVoices {
    /// Advances by `dt` seconds. `actors` is every creature present; any other is forgotten.
    /// `roll` returns a uniform integer in 1..=100.
    pub fn update(
        &mut self,
        actors: &[Actor],
        dt: f32,
        roll: &mut dyn FnMut() -> u32,
    ) -> Vec<AttachedSound> {
        let mut previous = std::mem::take(&mut self.voices);
        let mut sounds = Vec::new();
        for actor in actors {
            let mut restart = false;
            let mut voice = match previous.remove(&actor.id) {
                Some(voice) if voice.motion == actor.motion => voice,
                _ => {
                    restart = true;
                    Voice { motion: actor.motion, instance: 0, since_roll: 0.0, fidget: None }
                }
            };

            if !restart && actor.motion == Motion::Standing {
                if let Some((slot, left)) = voice.fidget {
                    voice.fidget = (left > dt).then(|| (slot, left - dt));
                    restart = voice.fidget.is_none();
                }
                voice.since_roll += dt;
                if voice.since_roll >= FIDGET_ROLL_SECS {
                    voice.since_roll = 0.0;
                    if roll() > 75 {
                        let slot = if roll() < 50 { SLOT_FIDGET_A } else { SLOT_FIDGET_B };
                        voice.fidget = Some((slot, FIDGET_SECS));
                        restart = true;
                    }
                }
            }

            if restart {
                self.last_instance += 1;
                voice.instance = self.last_instance;
            }
            self.voices.insert(actor.id, voice);

            let slot = match (actor.motion, voice.fidget) {
                (Motion::Dead, _) => continue,
                (Motion::Walking, _) => SLOT_WALK,
                (Motion::Running, _) => SLOT_RUN,
                (_, Some((slot, _))) => slot,
                (Motion::Standing | Motion::Resting, None) => SLOT_STAND,
            };
            let fidgeting = voice.fidget.is_some();
            sounds.push(AttachedSound {
                id: actor.id,
                instance: voice.instance,
                race: actor.race,
                female: actor.female,
                slot,
                fallback: fidgeting.then_some(SLOT_STAND),
                looping: !fidgeting,
                at: actor.pos,
            });
        }
        sounds
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actor(id: u32, motion: Motion) -> Actor {
        Actor { id, race: 42, female: false, pos: [1.0, 2.0, 3.0], motion }
    }

    fn no_roll() -> u32 {
        panic!("unexpected roll")
    }

    /// Updates once, feeding `rolls` in order and requiring all of them to be used.
    fn step(v: &mut CreatureVoices, actors: &[Actor], dt: f32, rolls: &[u32]) -> Vec<AttachedSound> {
        let mut left = rolls.iter().copied();
        let out = v.update(actors, dt, &mut || left.next().expect("unexpected roll"));
        assert_eq!(left.next(), None, "unused roll");
        out
    }

    fn one(v: &mut CreatureVoices, motion: Motion, dt: f32, rolls: &[u32]) -> AttachedSound {
        let out = step(v, &[actor(7, motion)], dt, rolls);
        assert_eq!(out.len(), 1);
        out[0]
    }

    #[test]
    fn each_motion_has_its_loop() {
        for (motion, slot) in [
            (Motion::Standing, 0),
            (Motion::Walking, 12),
            (Motion::Running, 13),
            (Motion::Resting, 0),
        ] {
            let s = one(&mut CreatureVoices::default(), motion, 0.1, &[]);
            assert_eq!((s.slot, s.looping, s.fallback), (slot, true, None), "{motion:?}");
            assert_eq!((s.id, s.race, s.female), (7, 42, false));
        }
    }

    #[test]
    fn motion_comes_from_gait_walk_speed_and_pose() {
        use crate::game_state::Gait;
        let mut e = crate::game_state::make_entity(1, "a bat", 0.0, 0.0, 0.0, true);
        let motion = |e: &crate::game_state::Entity| Actor::from_entity(e).motion;
        assert_eq!(motion(&e), Motion::Standing);
        e.pose = Pose::Sitting;
        assert_eq!(motion(&e), Motion::Resting);
        for (walkspeed, gait, expected) in [
            (0.3, 12, Motion::Walking),
            (0.3, 13, Motion::Running),
            (0.7, 28, Motion::Walking),
            (0.0, 28, Motion::Running),
            (0.3, 1012, Motion::Walking),
        ] {
            (e.walkspeed, e.gait) = (walkspeed, Some(Gait::from_wire_10bit(gait as u32)));
            assert_eq!(motion(&e), expected, "walkspeed {walkspeed} gait {gait}");
        }
        e.dead = true;
        assert_eq!(motion(&e), Motion::Dead);
    }

    #[test]
    fn dice_stay_in_range_and_vary() {
        let mut d = Dice::default();
        let rolls: Vec<u32> = (0..1000).map(|_| d.roll()).collect();
        assert!(rolls.iter().all(|r| (1..=100).contains(r)));
        assert!(rolls.iter().any(|&r| r > 75) && rolls.iter().any(|&r| r < 50));
    }

    #[test]
    fn dead_has_no_sound_and_revival_starts_over() {
        let mut v = CreatureVoices::default();
        let before = one(&mut v, Motion::Standing, 0.1, &[]);
        assert!(v.update(&[actor(7, Motion::Dead)], 60.0, &mut no_roll).is_empty());
        let after = one(&mut v, Motion::Standing, 0.1, &[]);
        assert_ne!(before.instance, after.instance);
    }

    #[test]
    fn instance_is_stable_until_motion_changes_and_position_follows() {
        let mut v = CreatureVoices::default();
        let first = one(&mut v, Motion::Walking, 1.0, &[]);
        let mut moved = actor(7, Motion::Walking);
        moved.pos = [9.0, 8.0, 7.0];
        let second = step(&mut v, &[moved], 30.0, &[])[0];
        assert_eq!(second.instance, first.instance);
        assert_eq!(second.at, [9.0, 8.0, 7.0]);

        let running = one(&mut v, Motion::Running, 1.0, &[]);
        let standing = one(&mut v, Motion::Standing, 1.0, &[]);
        let resting = one(&mut v, Motion::Resting, 1.0, &[]);
        let ids = [first.instance, running.instance, standing.instance, resting.instance];
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
    }

    #[test]
    fn rolls_every_five_seconds_and_75_does_not_fidget() {
        let mut v = CreatureVoices::default();
        // The frame that starts the standing does not count towards the timer.
        let first = one(&mut v, Motion::Standing, 100.0, &[]);
        one(&mut v, Motion::Standing, 4.0, &[]);
        let s = one(&mut v, Motion::Standing, 1.0, &[75]);
        assert_eq!((s.slot, s.instance), (0, first.instance));
        one(&mut v, Motion::Standing, 4.0, &[]);
        one(&mut v, Motion::Standing, 1.0, &[1]);
    }

    #[test]
    fn fidget_plays_then_returns_to_the_standing_loop() {
        for (pick, slot) in [(49, 1), (50, 2)] {
            let mut v = CreatureVoices::default();
            let stand = one(&mut v, Motion::Standing, 0.0, &[]);
            let fidget = one(&mut v, Motion::Standing, 5.0, &[76, pick]);
            assert_eq!((fidget.slot, fidget.looping, fidget.fallback), (slot, false, Some(0)));
            assert_ne!(fidget.instance, stand.instance);

            let during = one(&mut v, Motion::Standing, 2.0, &[]);
            assert_eq!(during, fidget);

            let back = one(&mut v, Motion::Standing, 1.0, &[]);
            assert_eq!((back.slot, back.looping, back.fallback), (0, true, None));
            assert!(back.instance > fidget.instance);

            // The next roll is five seconds after the last one, not after the fidget ended.
            one(&mut v, Motion::Standing, 1.0, &[]);
            one(&mut v, Motion::Standing, 1.0, &[1]);
        }
    }

    #[test]
    fn a_long_frame_can_end_one_fidget_and_start_another() {
        let mut v = CreatureVoices::default();
        one(&mut v, Motion::Standing, 0.0, &[]);
        let a = one(&mut v, Motion::Standing, 5.0, &[100, 1]);
        let b = one(&mut v, Motion::Standing, 5.0, &[100, 1]);
        assert_eq!(b.slot, 1);
        assert!(b.instance > a.instance);
    }

    #[test]
    fn leaving_standing_drops_the_fidget_and_resets_the_timer() {
        let mut v = CreatureVoices::default();
        one(&mut v, Motion::Standing, 0.0, &[]);
        one(&mut v, Motion::Standing, 5.0, &[100, 1]);
        let walk = one(&mut v, Motion::Walking, 1.0, &[]);
        assert_eq!((walk.slot, walk.looping, walk.fallback), (12, true, None));
        assert_eq!(one(&mut v, Motion::Standing, 1.0, &[]).slot, 0);
        one(&mut v, Motion::Standing, 4.0, &[]);
        one(&mut v, Motion::Standing, 1.0, &[1]);
    }

    #[test]
    fn absent_creatures_are_forgotten_without_reusing_instances() {
        let mut v = CreatureVoices::default();
        let both = [actor(1, Motion::Standing), actor(2, Motion::Standing)];
        let first = step(&mut v, &both, 0.0, &[]);
        assert_ne!(first[0].instance, first[1].instance);
        step(&mut v, &both, 4.0, &[]);
        assert!(step(&mut v, &[], 0.0, &[]).is_empty());
        // No roll: the timers started over.
        let again = step(&mut v, &both, 4.0, &[]);
        for s in &again {
            assert!(first.iter().all(|f| f.instance != s.instance));
        }
        step(&mut v, &both, 4.0, &[]);
    }
}
