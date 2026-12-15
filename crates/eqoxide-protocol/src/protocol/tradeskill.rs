//! Tradeskill combine (#1228): `OP_TradeSkillCombine` (RoF2 0x579a).

use super::inventory::rof2_inventory_slot;

pub const OP_TRADESKILL_COMBINE: u16 = 0x579a;

/// RoF2 `NewCombine_Struct` (24 bytes): `container_slot` (InventorySlot_Struct, 12) +
/// `guildtribute_slot` (InventorySlot_Struct, 12). The server decodes both with `RoF2ToServerSlot`;
/// the guild-tribute slot is unused and must decode to INVALID, so it is sent as all `-1`.
/// `container_flat_slot` is the carried container's general-inventory slot (23-32).
pub fn build_combine(container_flat_slot: u32) -> [u8; 24] {
    let mut buf = [0xffu8; 24];
    buf[0..12].copy_from_slice(&rof2_inventory_slot(container_flat_slot));
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_names_the_carried_container_and_no_tribute_slot() {
        let b = build_combine(25);
        assert_eq!(&b[0..2], &0i16.to_le_bytes(), "typePossessions");
        assert_eq!(&b[4..6], &25i16.to_le_bytes(), "general slot");
        assert_eq!(&b[6..8], &(-1i16).to_le_bytes(), "no sub-index: the bag itself");
        assert_eq!(&b[12..24], &[0xff; 12], "guildtribute_slot is all -1");
    }
}
