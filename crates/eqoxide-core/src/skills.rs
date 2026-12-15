//! EQ skill id → display name (RoF2 skill enum, from EQEmu `common/skills.h`). Used by
//! `GET /v1/observe/skills` and the trainer API (eqoxide#99). Ids `0..=76` are the real skills;
//! the PlayerProfile `skills[]` array is 100 wide on the wire but only these carry meaning.

/// Skill display names, indexed by skill id (0 = 1H Blunt … 76 = Triple Attack).
pub const SKILL_NAMES: &[&str] = &[
    "1H Blunt", "1H Slashing", "2H Blunt", "2H Slashing", "Abjuration", "Alteration",
    "Apply Poison", "Archery", "Backstab", "Bind Wound", "Bash", "Block", "Brass Instruments",
    "Channeling", "Conjuration", "Defense", "Disarm", "Disarm Traps", "Divination", "Dodge",
    "Double Attack", "Dragon Punch", "Dual Wield", "Eagle Strike", "Evocation", "Feign Death",
    "Flying Kick", "Forage", "Hand to Hand", "Hide", "Kick", "Meditate", "Mend", "Offense",
    "Parry", "Pick Lock", "1H Piercing", "Riposte", "Round Kick", "Safe Fall", "Sense Heading",
    "Singing", "Sneak", "Specialize Abjuration", "Specialize Alteration", "Specialize Conjuration",
    "Specialize Divination", "Specialize Evocation", "Pick Pockets", "Stringed Instruments",
    "Swimming", "Throwing", "Tiger Claw", "Tracking", "Wind Instruments", "Fishing", "Make Poison",
    "Tinkering", "Research", "Alchemy", "Baking", "Tailoring", "Sense Traps", "Blacksmithing",
    "Fletching", "Brewing", "Alcohol Tolerance", "Begging", "Jewelry Making", "Pottery",
    "Percussion Instruments", "Intimidation", "Berserking", "Taunt", "Frenzy", "Remove Traps",
    "Triple Attack",
];

/// Number of real skills (ids `0..NUM_SKILLS`). The rest of the wire array is unused padding.
pub const NUM_SKILLS: usize = 77;

/// Display name for a skill id, or `None` if the id is out of the known range.
pub fn skill_name(id: u32) -> Option<&'static str> {
    SKILL_NAMES.get(id as usize).copied()
}

/// A skill-based ability the player can trigger on demand (`combat.ability`, #1227). Each maps to
/// one RoF2 client→zone opcode (`eqoxide_protocol::protocol::build_ability`) and to the skill whose
/// value the server gates it on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ability {
    BindWound,
    Sneak,
    Hide,
    FeignDeath,
    Forage,
    Mend,
    Taunt,
    Disarm,
}

impl Ability {
    pub const ALL: [Ability; 8] = [
        Ability::BindWound, Ability::Sneak, Ability::Hide, Ability::FeignDeath,
        Ability::Forage, Ability::Mend, Ability::Taunt, Ability::Disarm,
    ];

    /// Agent name (`combat.ability {"ability": "<name>"}`).
    pub fn name(self) -> &'static str {
        match self {
            Ability::BindWound => "bind_wound",
            Ability::Sneak => "sneak",
            Ability::Hide => "hide",
            Ability::FeignDeath => "feign_death",
            Ability::Forage => "forage",
            Ability::Mend => "mend",
            Ability::Taunt => "taunt",
            Ability::Disarm => "disarm",
        }
    }

    pub fn from_name(name: &str) -> Option<Ability> {
        Ability::ALL.into_iter().find(|a| a.name() == name)
    }

    /// The skill id (index into [`SKILL_NAMES`]) the server requires a non-zero value of.
    pub fn skill_id(self) -> u32 {
        match self {
            Ability::BindWound => 9,
            Ability::Sneak => 42,
            Ability::Hide => 29,
            Ability::FeignDeath => 25,
            Ability::Forage => 27,
            Ability::Mend => 32,
            Ability::Taunt => 73,
            Ability::Disarm => 16,
        }
    }

    /// Whether the ability acts on another spawn and so needs a target. Bind Wound defaults to the
    /// player (self) when none is given, so it is not in this set.
    pub fn needs_target(self) -> bool {
        matches!(self, Ability::Taunt | Ability::Disarm)
    }
}

#[cfg(test)]
mod ability_tests {
    use super::*;

    #[test]
    fn abilities_name_round_trip_and_point_at_the_named_skill() {
        let skills = [
            (Ability::BindWound, "Bind Wound"), (Ability::Sneak, "Sneak"), (Ability::Hide, "Hide"),
            (Ability::FeignDeath, "Feign Death"), (Ability::Forage, "Forage"), (Ability::Mend, "Mend"),
            (Ability::Taunt, "Taunt"), (Ability::Disarm, "Disarm"),
        ];
        assert_eq!(skills.len(), Ability::ALL.len());
        for (a, skill) in skills {
            assert_eq!(Ability::from_name(a.name()), Some(a));
            assert_eq!(skill_name(a.skill_id()), Some(skill));
        }
        assert_eq!(Ability::from_name("kick"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_covers_every_skill_id() {
        assert_eq!(SKILL_NAMES.len(), NUM_SKILLS);
        assert_eq!(skill_name(0), Some("1H Blunt"));
        assert_eq!(skill_name(7), Some("Archery"));
        assert_eq!(skill_name(31), Some("Meditate"));
        assert_eq!(skill_name(76), Some("Triple Attack"));
        assert_eq!(skill_name(77), None); // past the last real skill
        assert_eq!(skill_name(99), None); // wire padding
    }
}
