//! The character-select list (OP_SendCharInfo, #1238).
//!
//! RoF2 layout (packed, little-endian): `u32 count`, then `count` records back to back. Each record
//! is a NUL-terminated name followed by a fixed 274-byte block; offsets inside it are below.
//! Nothing trails the last record.

use eqoxide_core::game_state::CharacterEntry;

const FIXED_LEN: usize = 274;
const OFF_CLASS: usize = 0;
const OFF_RACE: usize = 1;
const OFF_LEVEL: usize = 5;
const OFF_ZONE: usize = 11;
const OFF_GENDER: usize = 15;
const OFF_DEITY: usize = 243;
const OFF_LAST_LOGIN: usize = 269;
/// The client's own creation limit is well under this; it only bounds a corrupt count.
const MAX_CHARACTERS: usize = 32;

fn u32_at(p: &[u8], o: usize) -> u32 { u32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]) }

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
}
