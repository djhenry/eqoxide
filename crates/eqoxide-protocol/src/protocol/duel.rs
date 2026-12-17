//! Corpse consent and duels (#1234).
//!
//! `OP_Consent`/`OP_ConsentDeny` carry a bare null-terminated player name. The server answers on
//! `OP_ConsentResponse`: char[64] grantee, char[64] owner, u8 permission, then the zone name (the
//! server sends 32 bytes of it, the RoF2 struct has 64; both are accepted).
//!
//! A duel is three small packets: `OP_RequestDuel` {u32, u32} to challenge, and `OP_DuelAccept`
//! {u32, u32} or `OP_DuelDecline` {u32, u32, u32} to answer. The id fields are spawn ids. The field
//! order of the challenge a client SENDS is read from the server's handler, not from a captured
//! client packet.

pub const OP_CONSENT: u16 = 0x1fd1;
pub const OP_CONSENT_DENY: u16 = 0x7a45;
pub const OP_CONSENT_RESPONSE: u16 = 0x384a;
pub const OP_REQUEST_DUEL: u16 = 0x3af1;
pub const OP_DUEL_DECLINE: u16 = 0x6a46;
pub const OP_DUEL_ACCEPT: u16 = 0x68d3;

/// `OP_Consent` / `OP_ConsentDeny` payload: the name, null-terminated.
pub fn build_consent(name: &str) -> Vec<u8> {
    let mut v = name.as_bytes().to_vec();
    v.push(0);
    v
}

/// A decoded `OP_ConsentResponse`.
#[derive(Debug, Clone, PartialEq)]
pub struct ConsentResponse {
    /// The player who was granted (or denied) access.
    pub grantee: String,
    /// The player whose corpses it concerns.
    pub owner: String,
    pub granted: bool,
    pub zone: String,
}

fn cstr(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

pub fn parse_consent_response(p: &[u8]) -> Option<ConsentResponse> {
    if p.len() < 129 {
        return None;
    }
    Some(ConsentResponse {
        grantee: cstr(&p[0..64]),
        owner: cstr(&p[64..128]),
        granted: p[128] != 0,
        zone: cstr(&p[129..]),
    })
}

/// `OP_RequestDuel` / `OP_DuelAccept` payload: two spawn ids.
pub fn build_duel_pair(first: u32, second: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(8);
    v.extend_from_slice(&first.to_le_bytes());
    v.extend_from_slice(&second.to_le_bytes());
    v
}

/// `OP_DuelDecline` payload: the decliner, the challenger, and an unused word.
pub fn build_duel_decline(decliner: u32, challenger: u32) -> Vec<u8> {
    let mut v = build_duel_pair(decliner, challenger);
    v.extend_from_slice(&0u32.to_le_bytes());
    v
}

/// The two spawn ids of an inbound `OP_RequestDuel` or `OP_DuelAccept`.
pub fn parse_duel_pair(p: &[u8]) -> Option<(u32, u32)> {
    if p.len() < 8 {
        return None;
    }
    Some((
        u32::from_le_bytes([p[0], p[1], p[2], p[3]]),
        u32::from_le_bytes([p[4], p[5], p[6], p[7]]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_is_a_null_terminated_name() {
        assert_eq!(build_consent("Bob"), b"Bob\0".to_vec());
    }

    #[test]
    fn consent_response_accepts_the_short_and_long_zone_field() {
        let mut p = vec![0u8; 129];
        p[..3].copy_from_slice(b"Ann");
        p[64..67].copy_from_slice(b"Bob");
        p[128] = 1;
        for tail in [32usize, 64] {
            let mut q = p.clone();
            let mut zone = vec![0u8; tail];
            zone[..6].copy_from_slice(b"qeynos");
            q.extend_from_slice(&zone);
            let r = parse_consent_response(&q).unwrap();
            assert_eq!((r.grantee.as_str(), r.owner.as_str(), r.granted), ("Ann", "Bob", true));
            assert_eq!(r.zone, "qeynos");
        }
        assert!(parse_consent_response(&p[..100]).is_none());
        p[128] = 0;
        assert!(!parse_consent_response(&p).unwrap().granted);
    }

    #[test]
    fn duel_packets_are_little_endian_ids() {
        assert_eq!(build_duel_pair(1, 2), vec![1, 0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(build_duel_decline(3, 4).len(), 12);
        assert_eq!(parse_duel_pair(&build_duel_pair(7, 9)), Some((7, 9)));
        assert_eq!(parse_duel_pair(&[0; 4]), None);
    }
}
