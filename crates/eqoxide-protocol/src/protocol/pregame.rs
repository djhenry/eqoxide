//! Server list, character creation and character delete payloads.

use eqoxide_core::session::{CreationCombo, CreationOptions, StatAllocation, WorldEntry};

/// A server list payload that ends before the last entry that the count announces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginListError;

/// A cursor over a little-endian payload. Every read returns `None` past the end.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        if len > self.0.len() {
            return None;
        }
        let (head, rest) = self.0.split_at(len);
        self.0 = rest;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        self.bytes(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn text(&mut self) -> Option<String> {
        let nul = self.0.iter().position(|&b| b == 0)?;
        let text = String::from_utf8_lossy(&self.0[..nul]).into_owned();
        self.0 = &self.0[nul + 1..];
        Some(text)
    }
}

/// The offset of the world count in a server list payload.
const WORLD_COUNT_OFFSET: usize = 16;

/// Returns every world of a server list payload, or [`LoginListError`] for a cut payload.
///
/// A world with an empty or all-zero address takes `fallback_host`.
pub fn parse_world_list(p: &[u8], fallback_host: &str) -> Result<Vec<WorldEntry>, LoginListError> {
    let mut r = Reader(p.get(WORLD_COUNT_OFFSET..).ok_or(LoginListError)?);
    let entry = |r: &mut Reader| {
        let mut host = r.text()?;
        let _server_type = r.u32()?;
        let id = r.u32()?;
        let name = r.text()?;
        let _country = r.text()?;
        let _language = r.text()?;
        let status = r.u32()? as i32;
        let players = r.u32()?;
        if host.is_empty() || host == "0.0.0.0" {
            host = fallback_host.to_string();
        }
        Some(WorldEntry { id, name, host, status, players })
    };
    let count = r.u32().ok_or(LoginListError)? as i32;
    (0..count).map(|_| entry(&mut r).ok_or(LoginListError)).collect()
}

/// Returns the creation tables of an `OP_CharacterCreateRequest` reply, or `None` for a cut
/// payload.
pub fn parse_creation_options(p: &[u8]) -> Option<CreationOptions> {
    let mut r = Reader(p);
    r.bytes(1)?;
    let seven = |r: &mut Reader| -> Option<[u32; 7]> {
        let mut out = [0; 7];
        for v in &mut out {
            *v = r.u32()?;
        }
        Some(out)
    };
    // reorder the STR, DEX, AGI, STA, INT, WIS, CHA of the server into the `StatAllocation` order
    let ordered = |s: [u32; 7]| [s[0], s[3], s[2], s[1], s[5], s[4], s[6]];
    let allocations = (0..r.u32()?)
        .map(|_| {
            let index = r.u32()?;
            let base = ordered(seven(&mut r)?);
            Some(StatAllocation { index, base, default_points: ordered(seven(&mut r)?) })
        })
        .collect::<Option<Vec<_>>>()?;
    let combos = (0..r.u32()?)
        .map(|_| {
            Some(CreationCombo {
                expansion: r.u32()?,
                race: r.u32()?,
                class: r.u32()?,
                deity: r.u32()?,
                allocation_index: r.u32()?,
                zone: r.u32()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(CreationOptions { allocations, combos })
}

/// The length of a `NameGeneration_Struct`.
const NAME_PACKET_LEN: usize = 72;

/// Returns the `OP_RandomNameGenerator` request for `race` and `gender`.
pub fn build_name_request(race: u32, gender: u32) -> Vec<u8> {
    let mut p = vec![0u8; NAME_PACKET_LEN];
    p[0..4].copy_from_slice(&race.to_le_bytes());
    p[4..8].copy_from_slice(&gender.to_le_bytes());
    p
}

/// Returns the name of an `OP_RandomNameGenerator` reply, or `None` for a cut payload or an empty
/// name.
pub fn parse_name_reply(p: &[u8]) -> Option<String> {
    let field = p.get(8..NAME_PACKET_LEN)?;
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    (end > 0).then(|| String::from_utf8_lossy(&field[..end]).into_owned())
}

/// Returns the `OP_DeleteCharacter` payload for the character `name`.
pub fn build_delete_character(name: &str) -> Vec<u8> {
    let mut p = name.as_bytes().to_vec();
    p.push(0);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world(p: &mut Vec<u8>, ip: &str, id: u32, name: &str, status: i32, players: u32) {
        p.extend(ip.as_bytes());
        p.push(0);
        p.extend(1i32.to_le_bytes());
        p.extend(id.to_le_bytes());
        for text in [name, "us", "en"] {
            p.extend(text.as_bytes());
            p.push(0);
        }
        p.extend(status.to_le_bytes());
        p.extend(players.to_le_bytes());
    }

    fn server_list(count: i32) -> Vec<u8> {
        let mut p = vec![0u8; 16];
        p.extend(count.to_le_bytes());
        p
    }

    #[test]
    fn world_list_returns_every_entry() {
        let mut p = server_list(2);
        world(&mut p, "10.0.0.1", 7, "Alpha", 0, 12);
        world(&mut p, "0.0.0.0", 9, "Beta", 1, 0);
        let worlds = parse_world_list(&p, "fallback").unwrap();
        assert_eq!(worlds, vec![
            WorldEntry { id: 7, name: "Alpha".into(), host: "10.0.0.1".into(), status: 0, players: 12 },
            WorldEntry { id: 9, name: "Beta".into(), host: "fallback".into(), status: 1, players: 0 },
        ]);
    }

    #[test]
    fn world_list_rejects_truncated_entry() {
        let mut p = server_list(2);
        world(&mut p, "10.0.0.1", 7, "Alpha", 0, 12);
        assert_eq!(parse_world_list(&p, "f"), Err(LoginListError));
        assert_eq!(parse_world_list(&p[..10], "f"), Err(LoginListError));
    }

    fn options_payload(allocations: u32, combos: u32) -> Vec<u8> {
        let mut p = vec![0u8];
        p.extend(allocations.to_le_bytes());
        for a in 0..allocations {
            for v in 0..15u32 {
                p.extend((a * 100 + v).to_le_bytes());
            }
        }
        p.extend(combos.to_le_bytes());
        for c in 0..combos {
            for v in 0..6u32 {
                p.extend((c * 10 + v).to_le_bytes());
            }
        }
        p
    }

    #[test]
    fn creation_stats_are_reordered_from_the_server_order() {
        // the server sends STR, DEX, AGI, STA, INT, WIS, CHA
        let o = parse_creation_options(&options_payload(1, 0)).unwrap();
        assert_eq!(o.allocations[0].base, [1, 4, 3, 2, 6, 5, 7]);
        assert_eq!(o.allocations[0].default_points, [8, 11, 10, 9, 13, 12, 14]);
    }

    #[test]
    fn creation_options_round_trip() {
        let o = parse_creation_options(&options_payload(2, 3)).unwrap();
        assert_eq!((o.allocations.len(), o.combos.len()), (2, 3));
        assert_eq!(o.allocations[1], StatAllocation {
            index: 100,
            base: [101, 104, 103, 102, 106, 105, 107],
            default_points: [108, 111, 110, 109, 113, 112, 114],
        });
        assert_eq!(o.combos[2], CreationCombo { expansion: 20, race: 21, class: 22, deity: 23, allocation_index: 24, zone: 25 });
    }

    #[test]
    fn creation_options_reject_a_count_past_the_end() {
        let mut p = options_payload(1, 1);
        p[1..5].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(parse_creation_options(&p), None);
        assert_eq!(parse_creation_options(&options_payload(1, 1)[..40]), None);
    }

    #[test]
    fn name_request_and_reply_use_the_72_byte_layout() {
        let request = build_name_request(6, 1);
        assert_eq!(request.len(), 72);
        assert_eq!(&request[0..8], &[6, 0, 0, 0, 1, 0, 0, 0]);
        let mut reply = request;
        reply[8..14].copy_from_slice(b"Zolara");
        assert_eq!(parse_name_reply(&reply).as_deref(), Some("Zolara"));
        assert_eq!(parse_name_reply(&reply[..20]), None);
        assert_eq!(parse_name_reply(&build_name_request(1, 0)), None);
    }

    #[test]
    fn delete_payload_is_the_nul_terminated_name() {
        assert_eq!(build_delete_character("Aldric"), b"Aldric\0".to_vec());
    }
}
