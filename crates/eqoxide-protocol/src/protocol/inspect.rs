//! Inspecting another player (OP_InspectRequest / OP_InspectAnswer, #1235).
//!
//! The request is the RoF2 `Inspect_Struct` (two u32: target spawn id, requester spawn id). The
//! answer is the 1860-byte `InspectResponse_Struct`: target id, inspected player's id, 23 equipment
//! names of 64 bytes, 23 u32 icons (0xFFFFFFFF = empty slot) and a 288-byte inspect note. RoF2 does
//! not translate the answer, so these offsets are the emu struct's.

use eqoxide_core::game_state::{InspectItem, InspectResult};

pub const OP_INSPECT_REQUEST: u16 = 0x57bc;
pub const OP_INSPECT_ANSWER: u16 = 0x71ac;

pub const INSPECT_ANSWER_LEN: usize = 1860;
const SLOTS: usize = 23;
const OFF_PLAYER: usize = 4;
const OFF_NAMES: usize = 8;
const OFF_ICONS: usize = OFF_NAMES + SLOTS * 64;
const OFF_TEXT: usize = OFF_ICONS + SLOTS * 4;
const TEXT_LEN: usize = 288;

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}
fn u32_at(p: &[u8], o: usize) -> u32 { u32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]) }

/// The OP_InspectRequest payload: the player to inspect, then our own spawn id.
pub fn build_inspect_request(target: u32, me: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(8);
    b.extend_from_slice(&target.to_le_bytes());
    b.extend_from_slice(&me.to_le_bytes());
    b
}

/// Parse an OP_InspectAnswer. `None` unless it is a whole struct. Empty slots are omitted.
pub fn parse_inspect_answer(p: &[u8]) -> Option<InspectResult> {
    if p.len() < INSPECT_ANSWER_LEN { return None; }
    let items = (0..SLOTS)
        .filter_map(|i| {
            let name = cstr(&p[OFF_NAMES + i * 64..OFF_NAMES + (i + 1) * 64]);
            let icon = u32_at(p, OFF_ICONS + i * 4);
            (!name.is_empty()).then_some(InspectItem { slot: i as u8, name, icon })
        })
        .collect();
    Some(InspectResult {
        target_id: u32_at(p, OFF_PLAYER),
        items,
        text: cstr(&p[OFF_TEXT..OFF_TEXT + TEXT_LEN]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_is_target_then_self() {
        assert_eq!(build_inspect_request(9, 5), [9, 0, 0, 0, 5, 0, 0, 0]);
    }

    #[test]
    fn answer_lists_only_filled_slots_and_the_note() {
        let mut p = vec![0u8; INSPECT_ANSWER_LEN];
        p[OFF_PLAYER..OFF_PLAYER + 4].copy_from_slice(&9u32.to_le_bytes());
        for i in 0..SLOTS { p[OFF_ICONS + i * 4..OFF_ICONS + i * 4 + 4].copy_from_slice(&u32::MAX.to_le_bytes()); }
        p[OFF_NAMES + 2 * 64..OFF_NAMES + 2 * 64 + 5].copy_from_slice(b"Sword");
        p[OFF_ICONS + 2 * 4..OFF_ICONS + 2 * 4 + 4].copy_from_slice(&1234u32.to_le_bytes());
        p[OFF_TEXT..OFF_TEXT + 2].copy_from_slice(b"hi");
        let r = parse_inspect_answer(&p).unwrap();
        assert_eq!(r.target_id, 9);
        assert_eq!(r.items, vec![InspectItem { slot: 2, name: "Sword".into(), icon: 1234 }]);
        assert_eq!(r.text, "hi");
        assert!(parse_inspect_answer(&p[..100]).is_none());
    }
}
