//! Sound cues raised by game events (combat, spells) for the audio system to play (#226).
//!
//! `GameState` is published to the render thread as an immutable snapshot, so cues are not drained;
//! each carries a sequence number and the player keeps the last one it played (same scheme as the
//! `chat_events` feed). The queue is bounded, so a run that never plays them (headless) cannot grow it.
//!
//! Numbers are entries of the install's `soundassets.txt`, which the asset server bakes into
//! `sound/common/sounds.json` (number → file). They are the classic client's generic effects.

/// The sounds the client raises itself, by `soundassets.txt` number.
pub mod number {
    /// `SpelCast.WAV` — the player's own cast begins.
    pub const SPELL_CAST: u32 = 108;
    /// `SpelGdHt.WAV` — a beneficial spell lands.
    pub const SPELL_LANDS_GOOD: u32 = 109;
    /// `SpelHit1..4.WAV` — a harmful spell lands (the variant is picked per cue).
    pub const SPELL_LANDS_BAD: [u32; 4] = [110, 111, 112, 113];
    /// `Swing.WAV` — a melee swing that did not connect.
    pub const SWING: u32 = 118;
    /// `SwordBlk.WAV` — a blocked, parried, riposted or dodged attack.
    pub const BLOCKED: u32 = 120;
    /// `LevelUp.WAV`.
    pub const LEVEL_UP: u32 = 139;
    /// `FlshHit1/2.WAV` — a melee hit with no more specific sound.
    pub const MELEE_HIT: [u32; 2] = [147, 148];
    /// `SwingBig.WAV` — a two-handed swing that did not connect.
    pub const SWING_BIG: u32 = 119;
    /// `Impale.WAV` — a backstab.
    pub const IMPALE: u32 = 121;
    /// `Stab.WAV` — a piercing hit.
    pub const STAB: u32 = 122;
    /// `Club.WAV` — a blunt hit.
    pub const CLUB: u32 = 123;
    /// `BashShld.WAV`.
    pub const BASH: u32 = 124;
    /// `KickHit.WAV` and `RndKick.WAV`.
    pub const KICK_HIT: u32 = 127;
    pub const ROUND_KICK: u32 = 128;
    /// `PunchHit.WAV`.
    pub const PUNCH_HIT: u32 = 131;
    /// `ArrowHit.WAV` — an arrow or thrown weapon lands.
    pub const ARROW_HIT: u32 = 117;
    /// `LevDn.WAV`.
    pub const LEVEL_DOWN: u32 = 140;
    /// `StepWlk2/3.WAV`.
    pub const STEP_WALK: [u32; 4] = [93, 92, 151, 152];
    /// `StepRun2/3.WAV`.
    pub const STEP_RUN: [u32; 4] = [95, 94, 153, 154];
    /// `thunder1/2.wav`.
    pub const THUNDER: [u32; 2] = [143, 144];
    /// `WaterIn.WAV` / `WaterOut.WAV` — entering and leaving water.
    pub const WATER_IN: u32 = 100;
    pub const WATER_OUT: u32 = 99;
    /// `jumpland.WAV`, and `fall_hit.WAV` for a hard fall.
    pub const JUMP_LAND: u32 = 114;
    pub const FALL_HIT: u32 = 115;
    /// `DoorWd_O/C.WAV`.
    pub const DOOR_WOOD_OPEN: u32 = 135;
    pub const DOOR_WOOD_CLOSE: u32 = 136;
    /// `DoorMt_O/C.WAV`.
    pub const DOOR_METAL_OPEN: u32 = 176;
    pub const DOOR_METAL_CLOSE: u32 = 175;
    /// `DoorSt_O/C.WAV`.
    pub const DOOR_STONE_OPEN: u32 = 179;
    pub const DOOR_STONE_CLOSE: u32 = 178;
    /// Sliding doors, trap doors, drawbridges, levers and lifts.
    pub const DOOR_SLIDE_OPEN: u32 = 184;
    pub const DOOR_SLIDE_CLOSE: u32 = 183;
    pub const DOOR_TRAPDOOR_CLOSE: u32 = 189;
    pub const DRAWBRIDGE_START: u32 = 173;
    pub const DRAWBRIDGE_STOP: u32 = 174;
    pub const DOOR_LEVER: u32 = 180;
    pub const DOOR_LIFT: u32 = 185;
    /// `Chest_Op/Cl.WAV` — a corpse or chest opens for looting, and closes.
    pub const CHEST_OPEN: u32 = 134;
    pub const CHEST_CLOSE: u32 = 133;
    /// `BuyItem.WAV`.
    pub const BUY: u32 = 138;
    /// `Teleport.WAV`.
    pub const TELEPORT: u32 = 137;
    /// `EndQuest.WAV` — a task completes.
    pub const QUEST_DONE: u32 = 141;
}

/// How a melee skill (`OP_Damage`'s type byte; ids as `skills::SKILL_NAMES`) sounds when it lands,
/// falling back to the generic flesh hit. `variant` picks among interchangeable files.
pub fn melee_hit_number(skill: u32, variant: usize) -> u32 {
    match skill {
        0 | 2 => number::CLUB,                  // 1H / 2H blunt
        36 => number::STAB,                     // 1H piercing
        8 => number::IMPALE,                    // backstab
        10 => number::BASH,                     // bash
        7 | 51 => number::ARROW_HIT,            // archery, throwing
        26 | 30 => number::KICK_HIT,            // flying kick, kick
        38 => number::ROUND_KICK,               // round kick
        21 | 23 | 28 | 52 => number::PUNCH_HIT, // dragon punch, eagle strike, hand to hand, tiger claw
        _ => number::MELEE_HIT[variant % number::MELEE_HIT.len()],
    }
}

/// The sound a door makes opening or closing, chosen by its `opentype` (the door's own byte from the
/// server). Opentypes with no sound are silent.
pub fn door_number(opentype: u8, open: bool) -> Option<u32> {
    let (o, c) = match opentype {
        0 | 5 => (number::DOOR_WOOD_OPEN, number::DOOR_WOOD_CLOSE),
        1 | 6 => (number::DOOR_METAL_OPEN, number::DOOR_METAL_CLOSE),
        2 | 7 | 8 | 140 | 145 | 146 | 150 | 151 | 152 => (number::DOOR_STONE_OPEN, number::DOOR_STONE_CLOSE),
        10 | 11 | 12 | 15 | 16 | 17 | 20 | 21 | 22 | 25 | 26 | 27 | 78 | 79 | 80 | 81 => {
            (number::DOOR_SLIDE_OPEN, number::DOOR_SLIDE_CLOSE)
        }
        35 | 36 => (number::DOOR_WOOD_OPEN, number::DOOR_TRAPDOOR_CLOSE),
        30 => (number::DRAWBRIDGE_START, number::DRAWBRIDGE_STOP),
        40 => (number::DOOR_LEVER, number::DOOR_LEVER),
        crate::lift::LIFT_OPENTYPE => (number::DOOR_LIFT, number::DOOR_LIFT),
        _ => return None,
    };
    Some(if open { o } else { c })
}

/// The swing that does not connect: heavier for two-handed weapons.
pub fn melee_miss_number(skill: u32) -> u32 {
    match skill {
        2 | 3 => number::SWING_BIG,
        _ => number::SWING,
    }
}

/// What a cue plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CueSound {
    /// A `soundassets.txt` number, resolved through `sound/common/sounds.json`.
    Number(u32),
    /// What a creature of this race does; see `creature_sound`.
    Creature { race: u32, kind: crate::creature_sound::CreatureSound },
    /// A spell being cast (`land` false) or landing (`land` true); the spell's own sound if it has
    /// one, otherwise a generic one.
    Spell { id: u32, land: bool },
}

impl CueSound {
    /// A value that is the same for the same sound and different for different ones; used to tell
    /// whether this sound is already loading or has failed.
    pub fn key(self) -> u64 {
        match self {
            CueSound::Number(n) => u64::from(n),
            CueSound::Creature { race, kind } => (1 << 32) | (u64::from(race) << 2) | kind as u64,
            CueSound::Spell { id, land } => (2 << 32) | (u64::from(id) << 1) | u64::from(land),
        }
    }
}

/// How many cues are kept; older ones are dropped.
pub const MAX_CUES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundCue {
    /// Increases with every cue pushed, starting at 1.
    pub seq: u64,
    pub sound: CueSound,
    /// Where it sounds, in server coordinates; `None` plays it at full volume on the listener.
    pub at: Option<[f32; 3]>,
}

/// The cues the caller has not played yet, oldest first; `last_seen` is advanced past them. A
/// sequence that restarted lower (a new `GameState`, e.g. after a relog) is played from its start
/// rather than ignored until it catches up.
pub fn take_new(cues: &std::collections::VecDeque<SoundCue>, last_seen: &mut u64) -> Vec<SoundCue> {
    let Some(newest) = cues.back().map(|c| c.seq) else { return Vec::new() };
    if newest < *last_seen {
        *last_seen = 0;
    }
    let fresh: Vec<SoundCue> = cues.iter().filter(|c| c.seq > *last_seen).copied().collect();
    *last_seen = newest;
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn q(seqs: &[u64]) -> VecDeque<SoundCue> {
        seqs.iter().map(|&seq| SoundCue { seq, sound: CueSound::Number(1), at: None }).collect()
    }

    #[test]
    fn weapon_skills_pick_their_sounds_and_the_rest_fall_back() {
        assert_eq!(melee_hit_number(0, 0), number::CLUB);
        assert_eq!(melee_hit_number(36, 0), number::STAB);
        assert_eq!(melee_hit_number(28, 0), number::PUNCH_HIT);
        assert_eq!(melee_hit_number(1, 0), number::MELEE_HIT[0], "1H slashing has no dedicated file");
        assert_eq!(melee_hit_number(1, 1), number::MELEE_HIT[1]);
        assert_eq!(melee_hit_number(250, 0), number::MELEE_HIT[0]);
        assert_eq!(melee_miss_number(3), number::SWING_BIG);
        assert_eq!(melee_miss_number(1), number::SWING);
    }

    #[test]
    fn doors_pick_their_sound_by_opentype() {
        assert_eq!(door_number(5, true), Some(number::DOOR_WOOD_OPEN));
        assert_eq!(door_number(5, false), Some(number::DOOR_WOOD_CLOSE));
        assert_eq!(door_number(1, true), Some(number::DOOR_METAL_OPEN));
        assert_eq!(door_number(7, false), Some(number::DOOR_STONE_CLOSE));
        assert_eq!(door_number(35, false), Some(number::DOOR_TRAPDOOR_CLOSE));
        assert_eq!(door_number(crate::lift::LIFT_OPENTYPE, true), Some(number::DOOR_LIFT));
        assert_eq!(door_number(57, true), None, "no sound for this opentype");
    }

    #[test]
    fn cue_keys_distinguish_sounds() {
        use crate::creature_sound::CreatureSound::*;
        let keys = [
            CueSound::Number(7).key(),
            CueSound::Number(8).key(),
            CueSound::Creature { race: 7, kind: Attack }.key(),
            CueSound::Creature { race: 7, kind: Hurt }.key(),
            CueSound::Creature { race: 7, kind: Die }.key(),
            CueSound::Creature { race: 8, kind: Attack }.key(),
        ];
        let unique: std::collections::HashSet<_> = keys.iter().collect();
        assert_eq!(unique.len(), keys.len());
    }

    #[test]
    fn only_unseen_cues_are_returned_once() {
        let mut last = 0;
        assert_eq!(take_new(&q(&[1, 2, 3]), &mut last).len(), 3);
        assert_eq!(last, 3);
        assert!(take_new(&q(&[1, 2, 3]), &mut last).is_empty());
        let fresh = take_new(&q(&[2, 3, 4, 5]), &mut last);
        assert_eq!(fresh.iter().map(|c| c.seq).collect::<Vec<_>>(), vec![4, 5]);
    }

    #[test]
    fn a_restarted_sequence_plays_from_its_start() {
        let mut last = 40;
        assert_eq!(take_new(&q(&[1, 2]), &mut last).len(), 2);
        assert_eq!(last, 2);
    }

    #[test]
    fn an_empty_queue_changes_nothing() {
        let mut last = 7;
        assert!(take_new(&VecDeque::new(), &mut last).is_empty());
        assert_eq!(last, 7);
    }
}
