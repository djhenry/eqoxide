//! Which sound files a creature makes (#226).
//!
//! The install names creature sounds `<stem>_att`, `<stem>_hit`, `<stem>_die` (and `_idl`, `_sat`),
//! with a stem such as `gob` or `skel`. The stem is NOT the model code the renderer draws a race
//! with, and no table in the install maps one to the other, so this is an inferred mapping of race
//! id → stem, kept to races where the stem plainly names the creature. Races not listed (and every
//! playable race) make no creature sound rather than a wrong one. Race ids are EQEmu's
//! (`common/races.h`).

/// A creature sound by what the creature is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreatureSound {
    /// It swings or bites (`_att`).
    Attack,
    /// It is struck (`_hit`).
    Hurt,
    /// It dies (`_die`).
    Die,
}

/// The install has two file-naming schemes for creature sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    /// `_att`, `_hit`, `_die`.
    Classic,
    /// `_atk`, `_dam`, `_dth`.
    Newer,
}

impl CreatureSound {
    const fn suffix(self, scheme: Scheme) -> &'static str {
        match (self, scheme) {
            (CreatureSound::Attack, Scheme::Classic) => "att",
            (CreatureSound::Hurt, Scheme::Classic) => "hit",
            (CreatureSound::Die, Scheme::Classic) => "die",
            (CreatureSound::Attack, Scheme::Newer) => "atk",
            (CreatureSound::Hurt, Scheme::Newer) => "dam",
            (CreatureSound::Die, Scheme::Newer) => "dth",
        }
    }
}

/// Race id → sound-file stem. Sorted by race id.
const STEMS: &[(u32, &str, Scheme)] = &[
    (13, "avk", Scheme::Newer),    // Aviak
    (26, "frog", Scheme::Classic),   // Froglok
    (28, "fung", Scheme::Classic),   // Fungusman
    (29, "garg", Scheme::Classic),   // Gargoyle
    (31, "cube", Scheme::Classic),   // Gelatinous cube
    (33, "gho", Scheme::Newer),    // Ghoul
    (34, "bat", Scheme::Classic),    // Giant bat
    (36, "rat", Scheme::Classic),    // Giant rat
    (38, "spid", Scheme::Classic),   // Giant spider
    (39, "gnl", Scheme::Newer),    // Gnoll
    (40, "gob", Scheme::Classic),    // Goblin
    (41, "gor", Scheme::Classic),    // Gorilla
    (42, "wolf", Scheme::Classic),   // Wolf
    (43, "bear", Scheme::Classic),   // Bear
    (46, "imp", Scheme::Classic),    // Imp
    (47, "grif", Scheme::Classic),   // Griffin
    (48, "kobo", Scheme::Classic),   // Kobold
    (49, "drag", Scheme::Classic),   // Lava dragon
    (50, "lion", Scheme::Classic),   // Lion
    (51, "liza", Scheme::Classic),   // Lizard man
    (53, "mino", Scheme::Classic),   // Minotaur
    (54, "orc", Scheme::Classic),    // Orc
    (60, "skel", Scheme::Classic),   // Skeleton
    (61, "shrk", Scheme::Classic),   // Shark
    (64, "trea", Scheme::Classic),   // Treant
    (68, "tent", Scheme::Classic),   // Tentacle
    (69, "wilo", Scheme::Classic),   // Will-o'-wisp
    (70, "zom", Scheme::Classic),    // Zombie
    (75, "elem", Scheme::Classic),   // Elemental
    (76, "puma", Scheme::Classic),   // Puma
    (79, "bix", Scheme::Classic),    // Bixie
    (82, "scar", Scheme::Classic),   // Scarecrow
    (101, "efr", Scheme::Classic),   // Efreeti
    (107, "mamm", Scheme::Classic),  // Mammoth
    (109, "wasp", Scheme::Classic),  // Wasp
    (110, "merm", Scheme::Classic),  // Mermaid
    (111, "harp", Scheme::Classic),  // Harpy
    (126, "djin", Scheme::Classic),  // Djinn
];

/// The race's sound stem, if it has an inferred one.
pub fn stem(race_id: u32) -> Option<&'static str> {
    entry(race_id).map(|e| e.1)
}

fn entry(race_id: u32) -> Option<&'static (u32, &'static str, Scheme)> {
    STEMS.binary_search_by_key(&race_id, |&(id, _, _)| id).ok().map(|i| &STEMS[i])
}

/// The file stem under `sound/ogg/` for this creature doing this, e.g. `gob_att`.
pub fn file_stem(race_id: u32, kind: CreatureSound) -> Option<String> {
    entry(race_id).map(|&(_, stem, scheme)| format!("{stem}_{}", kind.suffix(scheme)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_sorted_and_unique_so_lookup_works() {
        assert!(STEMS.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn known_and_unknown_races() {
        assert_eq!(file_stem(40, CreatureSound::Attack).as_deref(), Some("gob_att"));
        assert_eq!(file_stem(60, CreatureSound::Die).as_deref(), Some("skel_die"));
        assert_eq!(file_stem(40, CreatureSound::Hurt).as_deref(), Some("gob_hit"));
        assert_eq!(file_stem(39, CreatureSound::Attack).as_deref(), Some("gnl_atk"), "gnolls use the newer names");
        assert_eq!(file_stem(1, CreatureSound::Hurt), None, "playable races have no inferred stem");
        assert_eq!(stem(0), None);
    }

    /// Every stem should have at least one real file in an install (a few creatures lack some
    /// sounds, which then play nothing); run against one with
    /// `EQ_SOUND_NAMES=<file of lowercase sound names> cargo test -p eqoxide-core creature_sound -- --ignored`.
    #[test]
    #[ignore = "needs a list of the install's sound names (EQ_SOUND_NAMES)"]
    fn every_stem_has_files_in_the_install() {
        let names = std::fs::read_to_string(std::env::var("EQ_SOUND_NAMES").expect("set EQ_SOUND_NAMES")).unwrap();
        let have: std::collections::HashSet<&str> = names.lines().collect();
        for &(race, stem, _) in STEMS {
            let any = [CreatureSound::Attack, CreatureSound::Hurt, CreatureSound::Die]
                .iter()
                .any(|&k| file_stem(race, k).is_some_and(|f| have.contains(f.as_str())));
            assert!(any, "race {race}: no sound files for stem {stem}");
        }
    }
}
