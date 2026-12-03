//! What a creature sounds like (#226).
//!
//! The install's `racedata.txt` gives each race a row of sound numbers by slot, one set for males and
//! one for females; the asset server bakes it into `sound/common/sounds.json`. This module says which
//! slots an action uses and which race's row a race borrows.

/// How many slots a sex's set has.
pub const SLOTS: usize = 18;

/// A creature sound by what the creature is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreatureSound {
    /// It swings or bites.
    Attack,
    /// It is struck.
    Hurt,
    /// It dies.
    Die,
}

impl CreatureSound {
    /// The slots that hold this sound; one is picked at random from those that are set.
    pub fn slots(self) -> &'static [usize] {
        match self {
            CreatureSound::Attack => &[15],
            CreatureSound::Hurt => &[4, 5, 6, 7],
            CreatureSound::Die => &[10],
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hits_have_four_variants_and_the_slots_are_in_range() {
        assert_eq!(CreatureSound::Hurt.slots().len(), 4);
        for k in [CreatureSound::Attack, CreatureSound::Hurt, CreatureSound::Die] {
            assert!(k.slots().iter().all(|&s| s < SLOTS));
        }
    }

    #[test]
    fn some_races_borrow_another_races_sounds() {
        assert_eq!(sound_race(77), 6);
        assert_eq!(sound_race(40), 40);
    }
}
