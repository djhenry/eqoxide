//! Spellbook management (OP_DeleteSpell / OP_SwapSpell, #1237).
//!
//! Both are 8 bytes and RoF2 does not translate either. Delete is `{i16 slot, u8[2], u8 success,
//! u8[3]}`, echoed back by the server with `success` filled in; swap is `{u32 from, u32 to}`,
//! echoed unchanged (no success flag). Slots are 0-based book indexes, 0..720.

pub const OP_DELETE_SPELL: u16 = 0x3358;
pub const OP_SWAP_SPELL: u16 = 0x0efa;

/// Spellbook size on RoF2.
pub const SPELLBOOK_SLOTS: u32 = 720;

pub fn build_delete_spell(slot: u16) -> Vec<u8> {
    let mut b = vec![0u8; 8];
    b[..2].copy_from_slice(&(slot as i16).to_le_bytes());
    b
}

/// `(slot, success)` from a delete reply; `None` unless 8 bytes.
pub fn parse_delete_spell(p: &[u8]) -> Option<(i16, bool)> {
    (p.len() == 8).then(|| (i16::from_le_bytes([p[0], p[1]]), p[4] != 0))
}

pub fn build_swap_spell(from: u32, to: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(8);
    b.extend_from_slice(&from.to_le_bytes());
    b.extend_from_slice(&to.to_le_bytes());
    b
}

/// `(from, to)` from a swap echo; `None` unless 8 bytes.
pub fn parse_swap_spell(p: &[u8]) -> Option<(u32, u32)> {
    (p.len() == 8).then(|| (
        u32::from_le_bytes([p[0], p[1], p[2], p[3]]),
        u32::from_le_bytes([p[4], p[5], p[6], p[7]]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_round_trips_and_reads_the_success_byte() {
        let mut p = build_delete_spell(12);
        assert_eq!(parse_delete_spell(&p), Some((12, false)));
        p[4] = 1;
        assert_eq!(parse_delete_spell(&p), Some((12, true)));
        assert_eq!(parse_delete_spell(&p[..7]), None);
    }

    #[test]
    fn swap_round_trips() {
        assert_eq!(parse_swap_spell(&build_swap_spell(3, 700)), Some((3, 700)));
        assert_eq!(parse_swap_spell(&[0; 4]), None);
    }
}
