//! The character-select list (OP_SendCharInfo, #1238).
//!
//! RoF2 layout (packed, little-endian): `u32 count`, then `count` records back to back. Each record
//! is a NUL-terminated name followed by a fixed 274-byte block; offsets inside it are below.
//! Nothing trails the last record.

use eqoxide_core::game_state::{CharacterEntry, EquipLook};

const FIXED_LEN: usize = 274;
const OFF_CLASS: usize = 0;
const OFF_RACE: usize = 1;
const OFF_LEVEL: usize = 5;
const OFF_ZONE: usize = 11;
const OFF_GENDER: usize = 15;
const OFF_FACE: usize = 16;
const OFF_EQUIPMENT: usize = 17;
const EQUIP_LEN: usize = 24;
const OFF_DRAKKIN_TATTOO: usize = 235;
const OFF_DRAKKIN_DETAILS: usize = 239;
const OFF_DEITY: usize = 243;
const OFF_HAIR_COLOR: usize = 255;
const OFF_BEARD_COLOR: usize = 256;
const OFF_EYE_COLOR1: usize = 257;
const OFF_EYE_COLOR2: usize = 258;
const OFF_HAIR_STYLE: usize = 259;
const OFF_BEARD: usize = 260;
const OFF_GO_HOME: usize = 261;
const OFF_TUTORIAL: usize = 262;
const OFF_DRAKKIN_HERITAGE: usize = 263;
const OFF_ENABLED: usize = 268;
const OFF_LAST_LOGIN: usize = 269;
/// The client's own creation limit is well under this; it only bounds a corrupt count.
const MAX_CHARACTERS: usize = 32;

fn u32_at(p: &[u8], o: usize) -> u32 { u32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]) }

/// Returns the look of equipment `slot` in the fixed block `b`.
fn equip_at(b: &[u8], slot: usize) -> EquipLook {
    let o = OFF_EQUIPMENT + slot * EQUIP_LEN;
    EquipLook {
        material: u32_at(b, o),
        elite: u32_at(b, o + 8),
        hero_forge: u32_at(b, o + 12),
        material2: u32_at(b, o + 16),
        color: u32_at(b, o + 20),
    }
}

/// Parse an OP_SendCharInfo payload. A record cut short ends the list; whatever parsed before it is
/// kept.
pub fn parse_char_list(p: &[u8]) -> Vec<CharacterEntry> {
    if p.len() < 4 { return Vec::new(); }
    let count = (u32_at(p, 0) as usize).min(MAX_CHARACTERS);
    let mut out = Vec::new();
    let mut pos = 4;
    for _ in 0..count {
        let Some(nul) = p[pos..].iter().position(|&c| c == 0) else { break };
        let name = String::from_utf8_lossy(&p[pos..pos + nul]).into_owned();
        let f = pos + nul + 1;
        if f + FIXED_LEN > p.len() { break; }
        let b = &p[f..f + FIXED_LEN];
        out.push(CharacterEntry {
            name,
            class: b[OFF_CLASS],
            race: u32_at(b, OFF_RACE),
            level: b[OFF_LEVEL],
            zone: u16::from_le_bytes([b[OFF_ZONE], b[OFF_ZONE + 1]]),
            gender: b[OFF_GENDER],
            deity: u32_at(b, OFF_DEITY),
            last_login: u32_at(b, OFF_LAST_LOGIN),
            face: b[OFF_FACE],
            hair_color: b[OFF_HAIR_COLOR],
            beard_color: b[OFF_BEARD_COLOR],
            eye_color1: b[OFF_EYE_COLOR1],
            eye_color2: b[OFF_EYE_COLOR2],
            hair_style: b[OFF_HAIR_STYLE],
            beard: b[OFF_BEARD],
            drakkin_heritage: u32_at(b, OFF_DRAKKIN_HERITAGE),
            drakkin_tattoo: u32_at(b, OFF_DRAKKIN_TATTOO),
            drakkin_details: u32_at(b, OFF_DRAKKIN_DETAILS),
            equipment: std::array::from_fn(|slot| equip_at(b, slot)),
            go_home: b[OFF_GO_HOME] != 0,
            tutorial: b[OFF_TUTORIAL] != 0,
            enabled: b[OFF_ENABLED] != 0,
        });
        pos = f + FIXED_LEN;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, class: u8, race: u32, level: u8, zone: u16) -> Vec<u8> {
        let mut r = name.as_bytes().to_vec();
        r.push(0);
        let mut b = vec![0u8; FIXED_LEN];
        b[OFF_CLASS] = class;
        b[OFF_RACE..OFF_RACE + 4].copy_from_slice(&race.to_le_bytes());
        b[OFF_LEVEL] = level;
        b[OFF_ZONE..OFF_ZONE + 2].copy_from_slice(&zone.to_le_bytes());
        b[OFF_LAST_LOGIN..OFF_LAST_LOGIN + 4].copy_from_slice(&1234u32.to_le_bytes());
        r.extend(b);
        r
    }

    #[test]
    fn parses_records_of_different_name_lengths() {
        let mut p = 2u32.to_le_bytes().to_vec();
        p.extend(record("Ann", 1, 2, 30, 202));
        p.extend(record("Bartholomew", 3, 4, 5, 1));
        let v = parse_char_list(&p);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].name.as_str(), v[0].class, v[0].race, v[0].level, v[0].zone, v[0].last_login), ("Ann", 1, 2, 30, 202, 1234));
        assert_eq!((v[1].name.as_str(), v[1].level), ("Bartholomew", 5));
    }

    #[test]
    fn a_truncated_record_keeps_the_earlier_ones_and_empty_is_empty() {
        let mut p = 2u32.to_le_bytes().to_vec();
        p.extend(record("Ann", 1, 2, 30, 202));
        p.extend(&record("Bob", 1, 1, 1, 1)[..100]);
        assert_eq!(parse_char_list(&p).len(), 1);
        assert!(parse_char_list(&0u32.to_le_bytes()).is_empty());
        assert!(parse_char_list(&[1]).is_empty());
    }

    #[test]
    fn char_record_reads_appearance_and_equipment() {
        let mut r = b"Ann\0".to_vec();
        let mut b = vec![0u8; 274];
        b[16] = 3; // face
        // equipment slot 1 (chest), 24 bytes a slot starting at 17
        let slot = 17 + 24;
        for (i, v) in [7u32, 0xDEAD, 8, 9, 10, 0xFF_10_20_30].into_iter().enumerate() {
            b[slot + i * 4..slot + i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[235..239].copy_from_slice(&11u32.to_le_bytes());
        b[239..243].copy_from_slice(&12u32.to_le_bytes());
        b[255..261].copy_from_slice(&[1, 2, 4, 5, 6, 7]);
        b[261] = 1; // go home
        b[263..267].copy_from_slice(&13u32.to_le_bytes());
        b[268] = 1; // enabled
        r.extend(b);
        let mut p = 1u32.to_le_bytes().to_vec();
        p.extend(r);

        let c = &parse_char_list(&p)[0];
        assert_eq!(c.equipment[1], EquipLook { material: 7, elite: 8, hero_forge: 9, material2: 10, color: 0xFF_10_20_30 });
        assert_eq!(c.equipment[0], EquipLook::default());
        assert_eq!((c.face, c.hair_color, c.beard_color, c.eye_color1, c.eye_color2, c.hair_style, c.beard), (3, 1, 2, 4, 5, 6, 7));
        assert_eq!((c.drakkin_tattoo, c.drakkin_details, c.drakkin_heritage), (11, 12, 13));
        assert_eq!((c.go_home, c.tutorial, c.enabled), (true, false, true));
    }
}
