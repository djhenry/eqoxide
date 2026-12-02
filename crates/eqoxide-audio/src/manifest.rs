//! Parsers for the asset server's audio manifests (`sound/<zone>/emitters.json`,
//! `sound/common/sounds.json`). Shapes mirror `eqoxide_asset_server::audio` (#226 / asset server #32).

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
    #[serde(default)]
    pub repeat_min_ms: i32,
    #[serde(default)]
    pub repeat_max_ms: i32,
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

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ZoneSounds {
    pub zone: String,
    pub emitters: Vec<Emitter>,
}

impl ZoneSounds {
    pub fn parse(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}

/// `sound/common/sounds.json`: sound number → base name, animation code → sound number.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct SoundTable {
    pub sounds: BTreeMap<u32, String>,
    #[serde(default)]
    pub animations: BTreeMap<String, u32>,
}

impl SoundTable {
    pub fn parse(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }

    pub fn name(&self, number: u32) -> Option<&str> {
        self.sounds.get(&number).map(String::as_str)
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
          "night": { "kind": "none" }, "repeat_min_ms": 4000, "repeat_max_ms": 9000 },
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
        assert_eq!(z.emitters[1].repeat_min_ms, 0);
    }

    #[test]
    fn parses_sound_table() {
        let t = SoundTable::parse(br#"{"sounds":{"100":"waterin"},"animations":{"IDLE":100}}"#).unwrap();
        assert_eq!(t.name(100), Some("waterin"));
        assert_eq!(t.name(1), None);
        assert_eq!(t.animations["IDLE"], 100);
    }
}
