//! `/assist`, `/random` and `/emote` (#1233).
//!
//! Wire layouts are EQEmu's (`eqemu:common/eq_packet_structs.h`); RoF2 has no translator for
//! Assist or Random, so the emu struct is the wire struct. Emote is variable-length on RoF2: a
//! `u32` type then a NUL-terminated string (`DECODE(OP_Emote)` in `common/patches/rof2.cpp`).

pub const OP_ASSIST: u16 = 0x4478;       // RoF2: OP_Assist (C→S EntityId; S→C the assistee's target, 0 = none)
pub const OP_RANDOM_REQ: u16 = 0x7b10;   // RoF2: OP_RandomReq (C→S RandomReq_Struct)
pub const OP_RANDOM_REPLY: u16 = 0x106b; // RoF2: OP_RandomReply (S→C RandomReply_Struct)

/// The server truncates a relayed emote at 512 bytes, and the wire message carries one leading
/// space, so an emote must be shorter than this.
pub const EMOTE_MAX_LEN: usize = 512;

/// OP_Assist request: `EntityId_Struct { entity_id: u32 }` naming the mob whose target we want.
pub fn build_assist(entity_id: u32) -> Vec<u8> {
    entity_id.to_le_bytes().to_vec()
}

/// OP_RandomReq: `{ low: u32, high: u32 }`. The server swaps them if reversed and treats 0/0 as 0–100.
pub fn build_random_req(low: u32, high: u32) -> Vec<u8> {
    let mut p = Vec::with_capacity(8);
    p.extend_from_slice(&low.to_le_bytes());
    p.extend_from_slice(&high.to_le_bytes());
    p
}

/// OP_Emote: `type` 0 (custom text) then the NUL-terminated message. The server relays
/// `<your name><message>` with nothing between, so the message starts with a space ("Jimbo waves").
pub fn build_emote(text: &str) -> Vec<u8> {
    let mut p = Vec::with_capacity(6 + text.len());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.push(b' ');
    p.extend_from_slice(text.as_bytes());
    p.push(0);
    p
}

/// A parsed OP_RandomReply: `{ low, high, result, name[64] }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RandomRoll {
    pub low: u32,
    pub high: u32,
    pub result: u32,
    pub name: String,
}

pub fn parse_random_reply(p: &[u8]) -> Option<RandomRoll> {
    if p.len() < 76 {
        return None;
    }
    let u = |o: usize| u32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]);
    let name = String::from_utf8_lossy(&p[12..76]);
    Some(RandomRoll {
        low: u(0),
        high: u(4),
        result: u(8),
        name: name.split('\0').next().unwrap_or("").to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builders_match_the_wire_layouts_1233() {
        assert_eq!(build_assist(0x0102), vec![2, 1, 0, 0]);
        assert_eq!(build_random_req(1, 6), vec![1, 0, 0, 0, 6, 0, 0, 0]);
        assert_eq!(build_emote("waves"), b"\0\0\0\0 waves\0".to_vec());
    }

    #[test]
    fn random_reply_parses_and_rejects_runts_1233() {
        let mut p = vec![0u8; 76];
        p[0] = 1;
        p[4] = 100;
        p[8] = 42;
        p[12..17].copy_from_slice(b"Jimbo");
        assert_eq!(
            parse_random_reply(&p),
            Some(RandomRoll { low: 1, high: 100, result: 42, name: "Jimbo".into() })
        );
        assert_eq!(parse_random_reply(&p[..75]), None);
    }
}
