//! Resurrection offers (OP_RezzRequest / OP_RezzAnswer, #1236).
//!
//! Both directions carry the RoF2 `Resurrect_Struct` (236 bytes; `common/patches/rof2_structs.h`
//! in EQEmu). The server sends it as the offer; the answer is the same struct with only `action`
//! changed (1 accept, 0 decline), which `DECODE(OP_RezzAnswer)` insists is exactly 236 bytes.

use eqoxide_core::game_state::RezOffer;

/// Wire size of the RoF2 `Resurrect_Struct`.
pub const REZ_STRUCT_LEN: usize = 236;
const OFF_ZONE_ID: usize = 4;
const OFF_INSTANCE_ID: usize = 6;
const OFF_Y: usize = 8;
const OFF_X: usize = 12;
const OFF_Z: usize = 16;
const OFF_REZZER: usize = 92;
const OFF_SPELL_ID: usize = 156;
const OFF_CORPSE: usize = 160;
const OFF_ACTION: usize = 224;

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}
fn f32_at(p: &[u8], o: usize) -> f32 { f32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]) }
fn u32_at(p: &[u8], o: usize) -> u32 { u32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]) }

/// Parse an OP_RezzRequest payload. `None` when it is not a whole `Resurrect_Struct`: answering a
/// short one would be rejected by the server, so no offer is recorded for it.
pub fn parse_rez_offer(payload: &[u8]) -> Option<RezOffer> {
    if payload.len() < REZ_STRUCT_LEN { return None; }
    Some(RezOffer {
        rezzer: cstr(&payload[OFF_REZZER..OFF_REZZER + 64]),
        corpse: cstr(&payload[OFF_CORPSE..OFF_CORPSE + 64]),
        spell_id: u32_at(payload, OFF_SPELL_ID),
        zone_id: u16::from_le_bytes([payload[OFF_ZONE_ID], payload[OFF_ZONE_ID + 1]]),
        instance_id: u16::from_le_bytes([payload[OFF_INSTANCE_ID], payload[OFF_INSTANCE_ID + 1]]),
        x: f32_at(payload, OFF_X),
        y: f32_at(payload, OFF_Y),
        z: f32_at(payload, OFF_Z),
        raw: payload[..REZ_STRUCT_LEN].to_vec(),
    })
}

/// The OP_RezzAnswer payload for `offer`: its own bytes with `action` set.
pub fn build_rez_answer(offer: &RezOffer, accept: bool) -> Vec<u8> {
    let mut buf = offer.raw.clone();
    buf.resize(REZ_STRUCT_LEN, 0);
    buf[OFF_ACTION..OFF_ACTION + 4].copy_from_slice(&u32::from(accept).to_le_bytes());
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer_bytes() -> Vec<u8> {
        let mut b = vec![0u8; REZ_STRUCT_LEN];
        b[OFF_ZONE_ID..OFF_ZONE_ID + 2].copy_from_slice(&202u16.to_le_bytes());
        b[OFF_INSTANCE_ID..OFF_INSTANCE_ID + 2].copy_from_slice(&3u16.to_le_bytes());
        b[OFF_Y..OFF_Y + 4].copy_from_slice(&10.5f32.to_le_bytes());
        b[OFF_X..OFF_X + 4].copy_from_slice(&(-20.25f32).to_le_bytes());
        b[OFF_Z..OFF_Z + 4].copy_from_slice(&3.0f32.to_le_bytes());
        b[24..28].copy_from_slice(b"Me\0\0");
        b[OFF_REZZER..OFF_REZZER + 6].copy_from_slice(b"Cleric");
        b[OFF_SPELL_ID..OFF_SPELL_ID + 4].copy_from_slice(&1524u32.to_le_bytes());
        b[OFF_CORPSE..OFF_CORPSE + 15].copy_from_slice(b"Me's corpse1234");
        b
    }

    #[test]
    fn parses_the_rof2_layout() {
        let o = parse_rez_offer(&offer_bytes()).unwrap();
        assert_eq!((o.rezzer.as_str(), o.corpse.as_str()), ("Cleric", "Me's corpse1234"));
        assert_eq!((o.spell_id, o.zone_id, o.instance_id), (1524, 202, 3));
        // The wire order is y then x (Resurrect_Struct), so x and y must not be swapped.
        assert_eq!((o.x, o.y, o.z), (-20.25, 10.5, 3.0));
    }

    #[test]
    fn a_short_packet_is_no_offer() {
        assert!(parse_rez_offer(&offer_bytes()[..REZ_STRUCT_LEN - 1]).is_none());
    }

    #[test]
    fn the_answer_echoes_the_offer_and_changes_only_action() {
        let raw = offer_bytes();
        let o = parse_rez_offer(&raw).unwrap();
        for (accept, want) in [(true, 1u32), (false, 0)] {
            let a = build_rez_answer(&o, accept);
            assert_eq!(a.len(), REZ_STRUCT_LEN, "the server rejects any other length");
            assert_eq!(u32::from_le_bytes(a[OFF_ACTION..OFF_ACTION + 4].try_into().unwrap()), want);
            assert_eq!(&a[..OFF_ACTION], &raw[..OFF_ACTION]);
            assert_eq!(&a[OFF_ACTION + 4..], &raw[OFF_ACTION + 4..]);
        }
    }
}
