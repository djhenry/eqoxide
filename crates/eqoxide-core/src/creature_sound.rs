//! What a creature sounds like (#226).
//!
//! The install's `racedata.txt` gives each race a row of sound numbers by slot, one set for males and
//! one for females; the asset server bakes it into `sound/common/sounds.json`. This module says which
//! slots an action uses, what an empty slot stands for, and which race's row a race borrows.

/// How many slots a sex's set has.
pub const SLOTS: usize = 44;

const SLOT_JUMP: usize = 3;
const SLOTS_HURT: [usize; 4] = [4, 5, 6, 7];
const SLOT_DIE: usize = 10;
const SLOT_ATTACK: usize = 15;
const SLOT_CAST: usize = 17;
const SLOT_SWIM: usize = 18;
const SLOT_TREAD: usize = 19;
const SLOT_CLIMB: usize = 20;

/// Numbers up to this one in a race's row are not played.
const HIGHEST_SILENT: u32 = 31;

const WHIP: u32 = 150;
const SWING: u32 = 118;
const SHIELD_BASH: u32 = 124;
const BASH: u32 = 119;
const EMPTY_OFFHAND: u32 = 129;
/// What an unarmed swing sounds like when the creature itself stays quiet.
const GENERIC_SWINGS: [u32; 5] = [126, 122, 130, 129, 118];
/// An armed creature drops this voice, leaving only the swing.
const DROPPED_ARMED_VOICE: u32 = 130;
/// These races voice every one-handed swing.
const ALWAYS_VOICED_RACES: [u32; 2] = [49, 122];

/// A creature sound by what the creature is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreatureSound {
    /// It is struck.
    Hurt,
    /// It dies.
    Die,
    /// It plays a server animation: a swing, a kick, a shot or a spell cast. `primary` and
    /// `secondary` are the held items' model numbers (the `N` of `ITN`, 0 for an empty hand).
    Animation { code: u8, primary: u32, secondary: u32, local: bool },
    Jump,
    /// A swimming stroke.
    Swim,
    /// Staying afloat without going anywhere.
    Tread,
    Climb,
}

/// Whether a server animation code is one that makes a sound.
pub fn animation_has_sound(code: u8) -> bool {
    matches!(code, 1..=11 | 42..=47)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Nothing,
    Whip,
    Shield,
    Weapon,
}

impl Held {
    fn from_model(it: u32) -> Self {
        match it {
            0 => Held::Nothing,
            61 | 10778 => Held::Whip,
            200..=300 => Held::Shield,
            _ => Held::Weapon,
        }
    }
}

/// The number in `slot` of a race's row (which may be empty or short), with what an empty slot
/// stands for filled in; 0 for no sound.
pub fn resolve(row: &[u32], slot: usize) -> u32 {
    let set = row.get(slot).copied().unwrap_or(0);
    if set != 0 {
        return set;
    }
    match slot {
        18 => 102,
        19 => 101,
        20 => 97,
        21 => 98,
        22 => 126,
        23 => 124,
        24 => 116,
        25 | 26 => 130,
        28 | 29 | 31 | 36 => resolve(row, SLOT_ATTACK),
        30 => 122,
        32 => 128,
        33..=35 => 118,
        37 | 38 => 119,
        39 => 121,
        41 => resolve(row, SLOT_JUMP),
        42 => resolve(row, 12),
        43 => resolve(row, 14),
        _ => 0,
    }
}

/// The number `slot` plays, if any.
pub fn audible(row: &[u32], slot: usize) -> Option<u32> {
    Some(resolve(row, slot)).filter(|&n| n > HIGHEST_SILENT)
}

/// The sound numbers (up to two at once) a creature of `race` with this row makes for `kind`.
/// `pick` is a random number that settles every choice.
pub fn numbers(row: &[u32], race: u32, kind: CreatureSound, pick: u64) -> [Option<u32>; 2] {
    let one = |slot| [audible(row, slot), None];
    match kind {
        CreatureSound::Hurt => {
            let set: Vec<u32> = SLOTS_HURT.iter().filter_map(|&s| audible(row, s)).collect();
            [(!set.is_empty()).then(|| set[(pick % set.len() as u64) as usize]), None]
        }
        CreatureSound::Die => one(SLOT_DIE),
        CreatureSound::Jump => one(SLOT_JUMP),
        CreatureSound::Swim => one(SLOT_SWIM),
        CreatureSound::Tread => one(SLOT_TREAD),
        CreatureSound::Climb => one(SLOT_CLIMB),
        CreatureSound::Animation { code, primary, secondary, local } => {
            let primary = Held::from_model(primary);
            let secondary = Held::from_model(secondary);
            let fixed = |n| [Some(n), None];
            // A swing the creature does not voice every time: one in three, always for the player.
            let gated = |slot| {
                let voice = audible(row, slot).filter(|_| local || pick % 3 == 0);
                match primary {
                    Held::Weapon | Held::Shield => {
                        [Some(SWING), voice.filter(|&n| n != DROPPED_ARMED_VOICE)]
                    }
                    _ if local || pick % 3 == 0 => [voice, None],
                    _ => fixed(GENERIC_SWINGS[(pick / 3 % GENERIC_SWINGS.len() as u64) as usize]),
                }
            };
            match code {
                1 => one(22),
                2 | 3 | 5 | 8 if primary == Held::Whip => fixed(WHIP),
                2 => one(30),
                3 => one(38),
                4 => one(39),
                5 if ALWAYS_VOICED_RACES.contains(&race) => one(SLOT_ATTACK),
                5 => gated(29),
                6 => match secondary {
                    Held::Whip => fixed(WHIP),
                    Held::Shield => fixed(SHIELD_BASH),
                    Held::Nothing => fixed(EMPTY_OFFHAND),
                    Held::Weapon => one(34),
                },
                7 if secondary == Held::Shield => fixed(SHIELD_BASH),
                7 => fixed(BASH),
                8 => gated(31),
                9 => one(24),
                10 => gated(36),
                11 | 45 => one(32),
                46 | 47 => one(25),
                42..=44 => one(SLOT_CAST),
                _ => [None, None],
            }
        }
    }
}

/// The race whose row a race uses: a few races share another's sounds.
pub fn sound_race(race: u32) -> u32 {
    match race {
        44 | 55 | 67 | 71 => 1,
        77 => 6,
        78 => 3,
        81 => 11,
        90 => 2,
        92 => 9,
        93 => 10,
        94 => 8,
        106 => 5,
        112 => 4,
        r => r,
    }
}

/// Scrambles a counter into a well-spread number, for choices that need no better randomness.
pub fn mix(n: u64) -> u64 {
    let mut z = n.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(set: &[(usize, u32)]) -> Vec<u32> {
        let mut r = vec![0; SLOTS];
        for &(s, n) in set {
            r[s] = n;
        }
        r
    }

    fn swing(code: u8, primary: u32, secondary: u32) -> CreatureSound {
        CreatureSound::Animation { code, primary, secondary, local: false }
    }

    #[test]
    fn empty_slots_have_stand_ins_and_low_numbers_are_silent() {
        let r = row(&[(3, 40), (15, 269), (12, 3001), (4, 31)]);
        assert_eq!(resolve(&r, 29), 269);
        assert_eq!(resolve(&r, 41), 40);
        assert_eq!(resolve(&r, 42), 3001);
        assert_eq!(resolve(&[], 18), 102);
        assert_eq!(audible(&r, 4), None);
        assert_eq!(audible(&r, SLOTS), None);
    }

    #[test]
    fn hits_pick_among_the_set_variants() {
        let r = row(&[(4, 271), (6, 272)]);
        let heard: Vec<_> = (0..2).map(|p| numbers(&r, 40, CreatureSound::Hurt, p)[0]).collect();
        assert_eq!(heard, [Some(271), Some(272)]);
        assert_eq!(numbers(&[], 40, CreatureSound::Hurt, 0), [None, None]);
    }

    #[test]
    fn an_unarmed_swing_voices_one_time_in_three_else_sounds_generic() {
        let r = row(&[(15, 269)]);
        assert_eq!(numbers(&r, 40, swing(8, 0, 0), 0), [Some(269), None]);
        for pick in [1, 2, 4, 5] {
            let [a, b] = numbers(&r, 40, swing(8, 0, 0), pick);
            assert!(GENERIC_SWINGS.contains(&a.unwrap()) && b.is_none());
        }
        let local = CreatureSound::Animation { code: 8, primary: 0, secondary: 0, local: true };
        assert_eq!(numbers(&r, 40, local, 1), [Some(269), None]);
        assert_eq!(numbers(&[], 40, swing(8, 0, 0), 0), [None, None]);
    }

    #[test]
    fn an_armed_swing_whooshes_and_sometimes_adds_the_voice() {
        let r = row(&[(15, 269)]);
        assert_eq!(numbers(&r, 40, swing(5, 7, 0), 0), [Some(SWING), Some(269)]);
        assert_eq!(numbers(&r, 40, swing(5, 7, 0), 1), [Some(SWING), None]);
        assert_eq!(numbers(&row(&[(15, 130)]), 40, swing(5, 7, 0), 0), [Some(SWING), None]);
        assert_eq!(numbers(&r, 49, swing(5, 7, 0), 1), [Some(269), None]);
    }

    #[test]
    fn what_is_held_changes_the_sound() {
        let r = row(&[(34, 500), (17, 453), (22, 600)]);
        assert_eq!(numbers(&r, 1, swing(2, 61, 0), 1)[0], Some(WHIP));
        assert_eq!(numbers(&r, 1, swing(6, 5, 0), 1)[0], Some(EMPTY_OFFHAND));
        assert_eq!(numbers(&r, 1, swing(6, 5, 210), 1)[0], Some(SHIELD_BASH));
        assert_eq!(numbers(&r, 1, swing(6, 5, 5), 1)[0], Some(500));
        assert_eq!(numbers(&r, 1, swing(7, 5, 210), 1)[0], Some(SHIELD_BASH));
        assert_eq!(numbers(&r, 1, swing(7, 5, 0), 1)[0], Some(BASH));
        assert_eq!(numbers(&r, 1, swing(1, 0, 0), 1)[0], Some(600));
        assert_eq!(numbers(&[], 1, swing(9, 0, 0), 1)[0], Some(116));
    }

    #[test]
    fn casting_uses_the_cast_slot_and_other_animations_are_silent() {
        for code in 42..=44 {
            assert_eq!(numbers(&row(&[(17, 453)]), 40, swing(code, 0, 0), 1), [Some(453), None]);
        }
        assert_eq!(numbers(&row(&[(17, 453)]), 40, swing(16, 0, 0), 0), [None, None]);
        assert!(!animation_has_sound(16));
        assert!(animation_has_sound(47));
    }

    #[test]
    fn some_races_borrow_another_races_sounds() {
        assert_eq!(sound_race(77), 6);
        assert_eq!(sound_race(40), 40);
    }
}
