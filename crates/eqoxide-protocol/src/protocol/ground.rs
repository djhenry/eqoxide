//! World objects: ground items, tradeskill containers and scenery (OP_GroundSpawn,
//! OP_ClickObject, #1229).
//!
//! Layouts are the RoF2 ones: `ENCODE(OP_GroundSpawn)` in EQEmu's `common/patches/rof2.cpp`, and
//! `ClickObject_Struct` in `common/eq_packet_structs.h`.

use eqoxide_core::game_state::GroundObject;

/// OP_GroundSpawn (RoF2). Server→client announces an object; client→server asks the server to
/// drop the item on the cursor (`Handle_OP_CreateObject` ignores the payload).
pub const OP_GROUND_SPAWN: u16 = 0x6fca;
/// OP_ClickObject (RoF2). Client→server picks an object up or opens it; server→client removes the
/// object named by `drop_id` (a `drop_id` of 0 is a refused pickup that removes nothing).
pub const OP_CLICK_OBJECT: u16 = 0x4aa1;

/// Bytes after the object's name terminator: zone id, instance id, drop id, a zero, then seven
/// floats (heading, tilt x, tilt y, size, y, x, z) and the object type.
const TAIL_LEN: usize = 2 + 2 + 4 + 4 + 7 * 4 + 4;

fn f32_at(p: &[u8], o: usize) -> f32 { f32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]) }
fn u32_at(p: &[u8], o: usize) -> u32 { u32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]) }

/// Parse an OP_GroundSpawn payload. `None` when it is truncated or its name is unterminated.
pub fn parse_ground_spawn(payload: &[u8]) -> Option<GroundObject> {
    if payload.len() < 4 + 1 { return None; }
    let name_end = 4 + payload[4..].iter().position(|&c| c == 0)?;
    let tail = name_end + 1;
    if payload.len() < tail + TAIL_LEN { return None; }
    let t = &payload[tail..];
    Some(GroundObject {
        drop_id: u32_at(payload, 0),
        name: String::from_utf8_lossy(&payload[4..name_end]).into_owned(),
        heading: f32_at(t, 12),
        // EQEmu divides the stored percentage by 100 before sending; 0 never reaches the wire.
        size: f32_at(t, 24),
        y: f32_at(t, 28),
        x: f32_at(t, 32),
        z: f32_at(t, 36),
        object_type: u32_at(t, 40),
    })
}

/// The `drop_id` an OP_ClickObject from the server removes, or `None` for a refused pickup
/// (`drop_id` 0) or a short packet.
pub fn parse_click_object_removal(payload: &[u8]) -> Option<u32> {
    if payload.len() < 8 { return None; }
    match u32_at(payload, 0) {
        0 => None,
        id => Some(id),
    }
}

/// OP_ClickObject payload: pick up the object `drop_id`, as the player `player_id`.
pub fn build_click_object(drop_id: u32, player_id: u32) -> [u8; 8] {
    let mut b = [0u8; 8];
    b[0..4].copy_from_slice(&drop_id.to_le_bytes());
    b[4..8].copy_from_slice(&player_id.to_le_bytes());
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_bytes(name: &str, drop_id: u32, object_type: u32) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&drop_id.to_le_bytes());
        b.extend_from_slice(name.as_bytes());
        b.push(0);
        b.extend_from_slice(&202u16.to_le_bytes()); // zone
        b.extend_from_slice(&0u16.to_le_bytes()); // instance
        b.extend_from_slice(&drop_id.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        for f in [90.0f32, 0.0, 0.0, 1.5, -20.0, 10.0, 3.0] {
            b.extend_from_slice(&f.to_le_bytes()); // heading, tilt x, tilt y, size, y, x, z
        }
        b.extend_from_slice(&object_type.to_le_bytes());
        b
    }

    #[test]
    fn a_rof2_ground_spawn_parses_into_position_and_type_1229() {
        let o = parse_ground_spawn(&spawn_bytes("IT63_ACTORDEF", 77, 1)).unwrap();
        assert_eq!((o.drop_id, o.name.as_str(), o.object_type), (77, "IT63_ACTORDEF", 1));
        // the wire carries y before x
        assert_eq!((o.x, o.y, o.z, o.heading, o.size), (10.0, -20.0, 3.0, 90.0, 1.5));
    }

    #[test]
    fn a_truncated_or_unterminated_ground_spawn_is_no_object_1229() {
        let full = spawn_bytes("FORGE", 9, 17);
        assert!(parse_ground_spawn(&full[..full.len() - 1]).is_none(), "one byte short");
        assert!(parse_ground_spawn(&[1, 0, 0, 0, b'A', b'B']).is_none(), "no terminator");
        assert!(parse_ground_spawn(&[]).is_none());
    }

    #[test]
    fn a_click_removes_the_named_object_and_a_zero_id_removes_nothing_1229() {
        assert_eq!(parse_click_object_removal(&build_click_object(33, 0)), Some(33));
        assert_eq!(parse_click_object_removal(&build_click_object(0, 5)), None);
        assert_eq!(parse_click_object_removal(&[1, 0, 0]), None);
    }

    #[test]
    fn the_click_payload_is_drop_id_then_player_id_1229() {
        assert_eq!(build_click_object(0x0102, 0x0304), [2, 1, 0, 0, 4, 3, 0, 0]);
    }
}
