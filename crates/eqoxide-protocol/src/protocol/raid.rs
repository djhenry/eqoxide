//! Raid packets (#1230). The client sends every raid command on `OP_RaidInvite`; the server answers
//! on `OP_RaidUpdate`. Both carry a 140-byte `RaidGeneral`: u32 action, char[64] player_name, u32
//! unknown, char[64] leader_name, u32 parameter. A member add appends class, level and a
//! group-leader byte.

pub const OP_RAID_INVITE: u16 = 0x55ac;
pub const OP_RAID_UPDATE: u16 = 0x3973;

const GENERAL_LEN: usize = 140;

/// Server actions on `OP_RaidUpdate`, and client commands on `OP_RaidInvite`.
pub mod action {
    pub const ADD: u32 = 0;
    pub const REMOVE_2: u32 = 1;
    pub const REMOVE_1: u32 = 3;
    pub const DISBAND: u32 = 5;
    pub const CREATE: u32 = 8;
    pub const NO_RAID: u32 = 10;
    /// Server to client: you were invited by `leader_name`.
    pub const INVITED: u32 = 20;
    pub const MAKE_LEADER: u32 = 30;
    /// Client to server: invite `player_name`.
    pub const CMD_INVITE: u32 = 3;
    /// Client to server: invite `player_name` into a raid that already exists.
    pub const CMD_INVITE_EXISTING: u32 = 0;
    /// Client to server: accept an invite.
    pub const CMD_ACCEPT: u32 = 1;
}

/// A decoded `OP_RaidUpdate`, reduced to what raid tracking needs.
#[derive(Debug, Clone, PartialEq)]
pub enum RaidUpdate {
    Create { leader: String },
    Add { name: String, group: Option<u32>, class: u8, level: u8, group_leader: bool },
    Remove { name: String },
    Disband,
    NoRaid,
    Invited { by: String },
    MakeLeader { leader: String },
}

fn name_at(p: &[u8], off: usize) -> String {
    let field = &p[off..off + 64];
    let end = field.iter().position(|&b| b == 0).unwrap_or(64);
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn u32_at(p: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([p[off], p[off + 1], p[off + 2], p[off + 3]])
}

/// Decode an `OP_RaidUpdate`. Anything shorter than a `RaidGeneral` is ignored, except
/// `NoRaid`, and so is an action raid tracking does not use.
pub fn parse_raid_update(p: &[u8]) -> Option<RaidUpdate> {
    if p.len() >= 4 && u32_at(p, 0) == action::NO_RAID {
        return Some(RaidUpdate::NoRaid);
    }
    if p.len() < GENERAL_LEN {
        return None;
    }
    let player = name_at(p, 4);
    let leader = name_at(p, 72);
    Some(match u32_at(p, 0) {
        action::CREATE => RaidUpdate::Create { leader },
        action::ADD => {
            let g = u32_at(p, 136);
            RaidUpdate::Add {
                name: player,
                group: (g != u32::MAX).then_some(g),
                class: p.get(140).copied().unwrap_or(0),
                level: p.get(141).copied().unwrap_or(0),
                group_leader: p.get(142).copied().unwrap_or(0) != 0,
            }
        }
        action::REMOVE_1 | action::REMOVE_2 => RaidUpdate::Remove { name: if leader.is_empty() { player } else { leader } },
        action::DISBAND => RaidUpdate::Disband,
        action::INVITED => RaidUpdate::Invited { by: leader },
        action::MAKE_LEADER => RaidUpdate::MakeLeader { leader: player },
        _ => return None,
    })
}

/// Build a 140-byte `RaidGeneral` for `OP_RaidInvite`.
pub fn build_raid_command(action: u32, player_name: &str, leader_name: &str) -> Vec<u8> {
    let mut p = vec![0u8; GENERAL_LEN];
    p[0..4].copy_from_slice(&action.to_le_bytes());
    let put = |p: &mut [u8], off: usize, s: &str| {
        let b = s.as_bytes();
        let n = b.len().min(63);
        p[off..off + n].copy_from_slice(&b[..n]);
    };
    put(&mut p, 4, player_name);
    put(&mut p, 72, leader_name);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(action: u32, player: &str, leader: &str, param: u32) -> Vec<u8> {
        let mut p = build_raid_command(action, player, leader);
        p[136..140].copy_from_slice(&param.to_le_bytes());
        p
    }

    #[test]
    fn add_reads_group_class_level_and_leader_flag() {
        let mut p = pkt(action::ADD, "Aria", "Aria", 3);
        p.extend_from_slice(&[5, 60, 1, 0, 0, 0, 0, 0]);
        assert_eq!(parse_raid_update(&p), Some(RaidUpdate::Add {
            name: "Aria".into(), group: Some(3), class: 5, level: 60, group_leader: true }));
        let p = pkt(action::ADD, "Bo", "Bo", u32::MAX);
        assert!(matches!(parse_raid_update(&p), Some(RaidUpdate::Add { group: None, .. })));
    }

    #[test]
    fn lifecycle_actions_decode() {
        assert_eq!(parse_raid_update(&pkt(action::CREATE, "L", "L", 1)), Some(RaidUpdate::Create { leader: "L".into() }));
        assert_eq!(parse_raid_update(&pkt(action::REMOVE_2, "X", "X", 0)), Some(RaidUpdate::Remove { name: "X".into() }));
        assert_eq!(parse_raid_update(&pkt(action::DISBAND, "Me", "Me", 0)), Some(RaidUpdate::Disband));
        assert_eq!(parse_raid_update(&pkt(action::INVITED, "Me", "Boss", 0)), Some(RaidUpdate::Invited { by: "Boss".into() }));
        assert_eq!(parse_raid_update(&pkt(action::MAKE_LEADER, "New", "New", 0)), Some(RaidUpdate::MakeLeader { leader: "New".into() }));
        assert_eq!(parse_raid_update(&10u32.to_le_bytes()), Some(RaidUpdate::NoRaid));
    }

    #[test]
    fn short_or_unused_packets_are_ignored() {
        assert_eq!(parse_raid_update(&[0u8; 100]), None);
        assert_eq!(parse_raid_update(&pkt(35, "A", "B", 0)), None);
    }

    #[test]
    fn command_layout_matches_raid_general() {
        let p = build_raid_command(action::CMD_ACCEPT, "Inviter", "Me");
        assert_eq!(p.len(), 140);
        assert_eq!(u32_at(&p, 0), 1);
        assert_eq!(name_at(&p, 4), "Inviter");
        assert_eq!(name_at(&p, 72), "Me");
    }
}
