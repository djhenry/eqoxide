//! Skill-ability requests (#1227): Bind Wound, Sneak, Hide, Feign Death, Forage, Mend, Taunt,
//! Disarm. Opcodes are from EQEmu `utils/patches/patch_RoF2.conf`; payloads from the zone handlers
//! (`zone/client_packet.cpp`) — none has a RoF2 translator, so the app-layer struct IS the wire one.
//!
//! * Sneak / Hide / Feign Death / Forage / Mend: empty payload (the server reads nothing).
//! * Taunt: `ClientTarget_Struct`, a u32 target id (size-checked at 4 bytes).
//! * Disarm: `Disarm_Struct`, 16 bytes: source u32, target u32, skill u32, unknown u32.
//! * Bind Wound: `BindWound_Struct`, 8 bytes: to u16, unknown u16, type u16, unknown u16.

use eqoxide_core::skills::Ability;

pub const OP_BIND_WOUND: u16 = 0x0386;
pub const OP_SNEAK: u16 = 0x5d55;
pub const OP_HIDE: u16 = 0x67fe;
pub const OP_FEIGN_DEATH: u16 = 0x52fa;
pub const OP_FORAGE: u16 = 0x5306;
pub const OP_MEND: u16 = 0x0ecf;
pub const OP_TAUNT: u16 = 0x2703;
pub const OP_DISARM: u16 = 0x5ec8;

/// Build the `(opcode, payload)` for `ability`. `own_id` is the player's spawn id (Bind Wound's
/// default target, Disarm's source); `target` is the spawn acted on, where the ability has one.
pub fn build_ability(ability: Ability, own_id: u32, target: u32) -> (u16, Vec<u8>) {
    match ability {
        Ability::Sneak => (OP_SNEAK, Vec::new()),
        Ability::Hide => (OP_HIDE, Vec::new()),
        Ability::FeignDeath => (OP_FEIGN_DEATH, Vec::new()),
        Ability::Forage => (OP_FORAGE, Vec::new()),
        Ability::Mend => (OP_MEND, Vec::new()),
        Ability::Taunt => (OP_TAUNT, target.to_le_bytes().to_vec()),
        Ability::Disarm => {
            let mut p = Vec::with_capacity(16);
            p.extend_from_slice(&own_id.to_le_bytes());
            p.extend_from_slice(&target.to_le_bytes());
            p.extend_from_slice(&(ability.skill_id()).to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes());
            (OP_DISARM, p)
        }
        Ability::BindWound => {
            let mut p = Vec::with_capacity(8);
            p.extend_from_slice(&(target as u16).to_le_bytes());
            p.extend_from_slice(&[0u8; 6]);
            (OP_BIND_WOUND, p)
        }
    }
}

/// What the server's `OP_Bind_Wound` reply `type` means (EQEmu `Client::BindWound`).
pub fn bind_wound_reply(kind: u16) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        1 => ("done", "The server finished the bind wound attempt (see messages for whether it healed)"),
        4 => ("failed", "Bind wound target is dead"),
        5 => ("failed", "Bind wound target is no longer in the zone"),
        7 => ("failed", "You have no bandages"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_payload_abilities_send_nothing() {
        for (a, op) in [
            (Ability::Sneak, OP_SNEAK), (Ability::Hide, OP_HIDE), (Ability::FeignDeath, OP_FEIGN_DEATH),
            (Ability::Forage, OP_FORAGE), (Ability::Mend, OP_MEND),
        ] {
            assert_eq!(build_ability(a, 5, 9), (op, vec![]));
        }
    }

    #[test]
    fn taunt_carries_only_the_target_id() {
        assert_eq!(build_ability(Ability::Taunt, 5, 0x0102), (OP_TAUNT, vec![2, 1, 0, 0]));
    }

    #[test]
    fn disarm_is_the_16_byte_struct_with_source_target_skill() {
        let (op, p) = build_ability(Ability::Disarm, 5, 9);
        assert_eq!(op, OP_DISARM);
        assert_eq!(p.len(), 16);
        assert_eq!(&p[0..4], &5u32.to_le_bytes());
        assert_eq!(&p[4..8], &9u32.to_le_bytes());
        assert_eq!(&p[8..12], &16u32.to_le_bytes());
        assert_eq!(&p[12..16], &[0; 4]);
    }

    #[test]
    fn bind_wound_is_the_8_byte_struct_naming_the_patient() {
        let (op, p) = build_ability(Ability::BindWound, 5, 0x0304);
        assert_eq!(op, OP_BIND_WOUND);
        assert_eq!(p, vec![4, 3, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn bind_wound_replies_name_the_server_types() {
        assert_eq!(bind_wound_reply(1).unwrap().0, "done");
        assert_eq!(bind_wound_reply(7).unwrap().0, "failed");
        // 0 and 3 are the client-unlock acks the server sends around every attempt (including the
        // no-bandage refusal, which sends 3 then 7), so they say nothing about the outcome.
        assert_eq!(bind_wound_reply(0), None);
        assert_eq!(bind_wound_reply(3), None);
    }
}
