//! Parser for the asset server's zone emitter manifest (`sound/<zone>/emitters.json`). Shapes
//! mirror `eqoxide_asset_server::audio` (#226 / asset server #32).

use eqoxide_core::creature_sound::{self, CreatureSound};
use serde::Deserialize;
use std::collections::BTreeMap;

/// One day-or-night slot of an emitter, as resolved by the server.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SoundRef {
    None,
    /// A zone sound bank effect; file is `sound/ogg/<name>.ogg`.
    Sound { name: String, looping: bool },
    /// An index into the client's exe-baked SFX table, which no shipped asset carries.
    GlobalSfx { index: i32 },
    /// The zone's background music, with a track/variation parameter.
    Music { track: i32 },
    /// A kind this client does not know (a newer server); plays nothing.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Emitter {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub radius: f32,
    #[serde(rename = "type")]
    pub kind: u8,
    pub day: SoundRef,
    pub night: SoundRef,
}

impl Emitter {
    /// Emitter position in server coordinates. The file stores the negated server x/y (the
    /// same convention as the zone map `.txt` files).
    pub fn server_pos(&self) -> [f32; 3] {
        [-self.x, -self.y, self.z]
    }

    pub fn slot(&self, night: bool) -> &SoundRef {
        if night {
            &self.night
        } else {
            &self.day
        }
    }
}

/// `sound/common/sounds.json`: sound number (a `soundassets.txt` entry) → file stem under
/// `sound/ogg/`, plus each spell effect's `[cast, land]` sound numbers. The asset server also bakes
/// an animation-code table, which nothing here uses.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct SoundTable {
    sounds: BTreeMap<u32, String>,
    #[serde(default)]
    spell_effects: BTreeMap<u32, [u32; 2]>,
    /// race → `[male, female]` sound numbers by slot.
    #[serde(default)]
    creatures: BTreeMap<u32, [[u32; creature_sound::SLOTS]; 2]>,
}

impl SoundTable {
    pub fn parse(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    pub fn name(&self, number: u32) -> Option<&str> {
        self.sounds.get(&number).map(String::as_str)
    }

    /// The sound number a creature makes for `kind`, or none if its race has none. `pick` chooses among
    /// several; a creature attacks audibly one time in three.
    pub fn creature_sound(&self, race: u32, female: bool, kind: CreatureSound, pick: u64) -> Option<u32> {
        if kind == CreatureSound::Attack && pick % 3 != 0 {
            return None;
        }
        let set = &self.creatures.get(&creature_sound::sound_race(race))?[usize::from(female)];
        let options: Vec<u32> = kind.slots().iter().map(|&s| set[s]).filter(|&n| n != 0).collect();
        (!options.is_empty()).then(|| options[pick as usize % options.len()])
    }

    /// The sound number a spell effect makes when cast (`land` false) or landing; none if it makes
    /// no sound of that kind.
    pub fn spell_sound(&self, effect: u32, land: bool) -> Option<u32> {
        let n = self.spell_effects.get(&effect)?[usize::from(land)];
        (n != 0).then_some(n)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZoneSounds {
    pub zone: String,
    pub emitters: Vec<Emitter>,
}

#[derive(Deserialize)]
struct RawZoneSounds {
    zone: String,
    emitters: Vec<serde_json::Value>,
}

impl ZoneSounds {
    /// Emitters that do not parse are skipped one by one: a single odd record must not silence
    /// the whole zone. A manifest that is not even a zone record is an error.
    pub fn parse(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        let raw: RawZoneSounds = serde_json::from_slice(bytes)?;
        let emitters = raw
            .emitters
            .into_iter()
            .filter_map(|v| match serde_json::from_value::<Emitter>(v) {
                Ok(e) => Some(e),
                Err(err) => {
                    tracing::warn!("audio: skipping unreadable emitter in {}: {err}", raw.zone);
                    None
                }
            })
            .collect();
        Ok(ZoneSounds { zone: raw.zone, emitters })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exactly what `eqoxide_asset_server` serializes (serde tag = "kind").
    const ZONE: &str = r#"{
      "zone": "qeynos2",
      "bank": { "emit": ["torch3d"], "loops": ["wind_lp4"] },
      "emitters": [
        { "x": -100.0, "y": 200.0, "z": 5.0, "radius": 60.0, "type": 0,
          "day": { "kind": "sound", "name": "torch3d", "looping": false },
          "night": { "kind": "none" }, "repeat_min_ms": 10, "repeat_max_ms": 200 },
        { "x": 0.0, "y": 0.0, "z": 0.0, "radius": 0.0, "type": 1,
          "day": { "kind": "music", "track": 2 },
          "night": { "kind": "global_sfx", "index": 7 } }
      ]
    }"#;

    #[test]
    fn parses_server_emitter_manifest() {
        let z = ZoneSounds::parse(ZONE.as_bytes()).unwrap();
        assert_eq!(z.emitters.len(), 2);
        let e = &z.emitters[0];
        assert_eq!(e.server_pos(), [100.0, -200.0, 5.0]);
        assert_eq!(e.slot(false), &SoundRef::Sound { name: "torch3d".into(), looping: false });
        assert_eq!(e.slot(true), &SoundRef::None);
        assert_eq!(z.emitters[1].slot(false), &SoundRef::Music { track: 2 });
    }

    #[test]
    fn parses_the_sound_table_ignoring_the_animation_table() {
        let t = SoundTable::parse(br#"{"sounds":{"100":"waterin"},"animations":{"IDLE":100}}"#).unwrap();
        assert_eq!(t.name(100), Some("waterin"));
        assert_eq!(t.name(1), None);
        assert!(SoundTable::parse(b"nope").is_err());
    }

    #[test]
    fn creatures_pick_their_slots_by_sex_and_borrow_races() {
        let mut male = [0u32; creature_sound::SLOTS];
        male[4] = 271;
        male[5] = 272;
        male[10] = 270;
        male[15] = 269;
        let mut female = [0u32; creature_sound::SLOTS];
        female[10] = 300;
        let t = SoundTable { creatures: [(6, [male, female])].into(), ..Default::default() };
        assert_eq!(t.creature_sound(6, false, CreatureSound::Die, 0), Some(270));
        assert_eq!(t.creature_sound(6, true, CreatureSound::Die, 0), Some(300));
        assert_eq!(t.creature_sound(77, false, CreatureSound::Die, 0), Some(270), "race 77 uses race 6's row");
        assert_eq!(t.creature_sound(6, true, CreatureSound::Hurt, 0), None, "no hurt sound set");
        let hurts: Vec<_> = (0..2).filter_map(|p| t.creature_sound(6, false, CreatureSound::Hurt, p)).collect();
        assert_eq!(hurts, [271, 272], "variants rotate through the set slots only");
        assert_eq!(t.creature_sound(6, false, CreatureSound::Attack, 0), Some(269));
        assert_eq!(t.creature_sound(6, false, CreatureSound::Attack, 1), None, "attacks sound one time in three");
        assert_eq!(t.creature_sound(99, false, CreatureSound::Die, 0), None);
    }

    #[test]
    fn spell_effects_give_cast_and_land_sounds() {
        let t = SoundTable::parse(br#"{"sounds":{},"spell_effects":{"7":[108,0]}}"#).unwrap();
        assert_eq!(t.spell_sound(7, false), Some(108));
        assert_eq!(t.spell_sound(7, true), None);
        assert_eq!(t.spell_sound(8, false), None);
        assert_eq!(SoundTable::parse(br#"{"sounds":{}}"#).unwrap().spell_sound(7, false), None);
    }

    #[test]
    fn an_unknown_sound_kind_plays_nothing_and_does_not_lose_the_zone() {
        let z = ZoneSounds::parse(
            br#"{"zone":"z","emitters":[
              {"x":0,"y":0,"z":0,"radius":10,"type":0,"day":{"kind":"from_the_future","n":1},"night":{"kind":"none"}},
              {"x":1,"y":0,"z":0,"radius":10,"type":0,"day":{"kind":"none"},"night":{"kind":"none"}}]}"#,
        )
        .unwrap();
        assert_eq!(z.emitters.len(), 2);
        assert_eq!(z.emitters[0].slot(false), &SoundRef::Unknown);
    }

    #[test]
    fn one_malformed_emitter_is_skipped_not_fatal() {
        let z = ZoneSounds::parse(
            br#"{"zone":"z","emitters":[
              {"x":0,"y":0,"z":0,"radius":10,"type":999,"day":{"kind":"none"},"night":{"kind":"none"}},
              {"x":"oops"},
              {"x":2,"y":0,"z":0,"radius":10,"type":0,"day":{"kind":"none"},"night":{"kind":"none"}}]}"#,
        )
        .unwrap();
        assert_eq!(z.emitters.len(), 1);
        assert_eq!(z.emitters[0].x, 2.0);
    }

    #[test]
    fn a_manifest_that_is_not_a_zone_record_is_an_error() {
        assert!(ZoneSounds::parse(b"[]").is_err());
        assert!(ZoneSounds::parse(b"not json").is_err());
    }
}
