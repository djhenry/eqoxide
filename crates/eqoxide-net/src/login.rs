//! Login, world and character creation packet builders and parsers. The session machine drives
//! the handshake.

use cbc::{Decryptor, Encryptor};
use des::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::NoPadding};
use des::Des;

use eqoxide_core::charname::normalize_name;
use eqoxide_core::config::CharacterCreate;

type DesCbcEnc = Encryptor<Des>;
type DesCbcDec = Decryptor<Des>;

// ── DES helpers ──────────────────────────────────────────────────────────────
// The EQEmu loginserver encrypts the OP_Login credential block and the OP_LoginAccepted
// reply with DES-CBC using an all-zero key AND all-zero IV (loginserver/encryption.cpp
// `eqcrypt_block`). This is shared by BOTH the Titanium and the SoD/RoF2 login listeners —
// SoD did NOT change the login encryption, only the response opcode numbers (#404). So these
// helpers are correct for the SoD handshake unchanged.

pub(crate) fn des_encrypt(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    DesCbcEnc::new_from_slices(&[0u8; 8], &[0u8; 8])
        .expect("DES key/iv")
        .encrypt_padded_mut::<NoPadding>(&mut out, data.len())
        .expect("DES encrypt")
        .to_vec()
}

fn des_decrypt(data: &[u8]) -> Vec<u8> {
    let enc_len = (data.len() / 8) * 8;
    if enc_len == 0 { return Vec::new(); }
    let mut buf = data[..enc_len].to_vec();
    match DesCbcDec::new_from_slices(&[0u8; 8], &[0u8; 8])
        .expect("DES key/iv")
        .decrypt_padded_mut::<NoPadding>(&mut buf)
    {
        Ok(out) => out.to_vec(),
        Err(_)  => buf,
    }
}

// ── Public types ─────────────────────────────────────────────────────────────

/// World-server credentials needed to reconnect after a zone change.
pub struct WorldCredentials {
    pub lsid:       i32,
    pub ls_key:     String,
    pub world_host: String,
    pub world_port: u16,
}

// ── SoD login packet builders / parsers (pure, unit-tested) ────────────────────
//
// The SoD (RoF2) login uses the SAME packet layouts and DES-CBC zero-key encryption as the
// legacy Titanium login; only the response opcode numbers differ (see protocol.rs). Ground
// truth for these layouts: EQEmu loginserver/login_types.h (LoginBaseMessage,
// LoginBaseReplyMessage, PlayerLoginReply, ServerListReply) and loginserver/client.cpp +
// world_server_manager.cpp (byte-for-byte serialization). #404.

/// Build the OP_Login credential packet: a 10-byte unencrypted `LoginBaseMessage`
/// (sequence=3 "login", encrypt_type=2 "DES") followed by the DES-CBC(zero-key) encryption
/// of `"user\0pass\0"`, zero-padded to an 8-byte boundary (server rejects non-multiples of 8).
pub(crate) fn build_login_request(user: &str, pass: &str) -> Vec<u8> {
    let creds = format!("{user}\0{pass}\0");
    let padded_len = creds.len().div_ceil(8) * 8;
    let mut creds_bytes = creds.into_bytes();
    creds_bytes.resize(padded_len, 0);
    let encrypted = des_encrypt(&creds_bytes);
    // LoginBaseMessage: sequence=3 (i32 LE), compressed=0, encrypt_type=2, unk3=0 (i32 LE).
    let mut payload = vec![3u8, 0, 0, 0,  0,  2,  0, 0, 0, 0];
    payload.extend_from_slice(&encrypted);
    payload
}

/// Build the OP_PlayEverquestRequest packet: a 10-byte `LoginBaseMessage` (sequence=5)
/// followed by the u32 world server id to join.
pub(crate) fn build_play_everquest(server_id: u32) -> Vec<u8> {
    let mut payload = vec![5u8, 0, 0, 0,  0,  0,  0, 0, 0, 0];
    payload.extend_from_slice(&server_id.to_le_bytes());
    payload
}

/// Parse an OP_LoginAccepted payload. Returns `Some((lsid, session_key))` on success, or
/// `None` if the server explicitly rejected the credentials (decrypted `success` byte == 0).
///
/// Layout: `[LoginBaseMessage: 10 bytes][DES-CBC(zero-key) PlayerLoginReply]`. The decrypted
/// PlayerLoginReply (login_types.h) is packed: success@0, error_str_id@1..5, str[1]@5,
/// unk1@6, unk2@7, lsid@8..12, key[11]@12 (client reads to the NUL).
///
/// Malformed-but-not-rejected cases (too short to hold a reply) preserve the historical
/// permissive behavior: assume success with a placeholder (lsid=1, key="0"). Only an explicit
/// success=0 is treated as a rejection, so a real failure is never silently reported as success.
pub(crate) fn parse_login_accepted_payload(payload: &[u8]) -> Option<(i32, String)> {
    const PLACEHOLDER: (i32, &str) = (1, "0");
    if payload.len() < 10 { return Some((PLACEHOLDER.0, PLACEHOLDER.1.to_string())); }
    let encrypted = &payload[10..];
    if encrypted.is_empty() { return Some((PLACEHOLDER.0, PLACEHOLDER.1.to_string())); }
    let dec = des_decrypt(encrypted);
    if dec.len() < 12 { return Some((PLACEHOLDER.0, PLACEHOLDER.1.to_string())); }
    if dec[0] == 0 { return None; } // explicit rejection (success=0)
    let lsid = i32::from_le_bytes([dec[8], dec[9], dec[10], dec[11]]);
    let key_end = dec[12..].iter().position(|&b| b == 0)
        .map(|p| p + 12).unwrap_or(dec.len());
    let key = String::from_utf8_lossy(&dec[12..key_end]).to_string();
    let key = if key.is_empty() { "0".to_string() } else { key };
    Some((lsid, key))
}

// ── Character-creation helpers ─────────────────────────────────────────────────

/// Build the 72-byte NameApproval_Struct (OP_ApproveName): name[64] + race u32 + class u32.
pub(crate) fn build_approve_name(name: &str, race: u32, class: u32) -> Vec<u8> {
    let mut buf = vec![0u8; 72];
    let nm = normalize_name(name);
    let b  = nm.as_bytes();
    let n  = b.len().min(63); // leave room for the NUL terminator
    buf[..n].copy_from_slice(&b[..n]);
    buf[64..68].copy_from_slice(&race.to_le_bytes());
    buf[68..72].copy_from_slice(&class.to_le_bytes());
    buf
}

/// Build the 96-byte RoF2 CharCreate_Struct (OP_CharacterCreate): 24 little-endian
/// u32 fields in wire order. No name field — the name was sent via OP_ApproveName.
pub(crate) fn build_char_create(cc: &CharacterCreate) -> Vec<u8> {
    // RoF2 CharCreate_Struct = 96 bytes (24 x u32). The server negotiates RoF2 (we parse RoF2
    // spawns/items) and rejects the old Titanium 80-byte layout for wrong size. Field order is
    // from EQEmu common/patches/rof2_structs.h CharCreate_Struct — DIFFERENT from Titanium:
    // drakkin_* and unknown0092 are new, and the stats move after the appearance block.
    let fields: [u32; 24] = [
        cc.gender,     // 0x00 gender
        cc.race,       // 0x04 race
        cc.class,      // 0x08 class_
        cc.deity,      // 0x0C deity
        cc.start_zone, // 0x10 start_zone — a ZONE_ID (not a Titanium StartZoneIndex). RoF2's
                       // CheckCharCreateInfoSoF matches this against char_create_combinations.start_zone
                       // (zone_ids); sending a 0..13 index is rejected → silent create loop. See eqoxide#5.
        cc.haircolor,  // 0x14 haircolor
        cc.beard,      // 0x18 beard
        cc.beardcolor, // 0x1C beardcolor
        cc.hairstyle,  // 0x20 hairstyle
        cc.face,       // 0x24 face
        cc.eyecolor1,  // 0x28 eyecolor1
        cc.eyecolor2,  // 0x2C eyecolor2
        cc.drakkin_heritage, // 0x30
        cc.drakkin_tattoo,   // 0x34
        cc.drakkin_details,  // 0x38
        cc.str_,       // 0x3C STR
        cc.sta,        // 0x40 STA
        cc.agi,        // 0x44 AGI
        cc.dex,        // 0x48 DEX
        cc.wis,        // 0x4C WIS
        cc.int_,       // 0x50 INT
        cc.cha,        // 0x54 CHA
        cc.tutorial,   // 0x58
        0,             // 0x5C unknown0092
    ];
    let mut buf = Vec::with_capacity(96);
    for f in fields { buf.extend_from_slice(&f.to_le_bytes()); }
    buf
}

#[cfg(test)]
mod charcreate_tests {
    use super::*;

    fn de_sk() -> CharacterCreate {
        // Dark Elf (6) Shadow Knight (5), validated stats summing to 582.
        // start_zone is a ZONE_ID: 42 = neriakc (a valid Dark Elf start city); a StartZoneIndex
        // such as 5 would be rejected by RoF2's CheckCharCreateInfoSoF. See eqoxide#5.
        CharacterCreate {
            race: 6, class: 5, gender: 0, deity: 206, start_zone: 42,
            str_: 70, sta: 70, agi: 90, dex: 75, wis: 83, int_: 129, cha: 65,
            face: 0, hairstyle: 0, haircolor: 0, beard: 0, beardcolor: 0,
            eyecolor1: 0, eyecolor2: 0,
            ..Default::default()
        }
    }

    #[test]
    fn char_create_carries_drakkin_and_tutorial_fields() {
        let cc = CharacterCreate { drakkin_heritage: 3, drakkin_tattoo: 4, drakkin_details: 5, tutorial: 1, ..de_sk() };
        let pkt = build_char_create(&cc);
        let field = |i: usize| u32::from_le_bytes(pkt[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!((field(12), field(13), field(14), field(22)), (3, 4, 5, 1));
    }

    #[test]
    fn approve_name_layout() {
        let pkt = build_approve_name("mordeth", 6, 5);
        assert_eq!(pkt.len(), 72);
        assert_eq!(&pkt[..7], b"Mordeth");      // normalized capitalization
        assert_eq!(pkt[7], 0);                  // NUL-terminated
        assert_eq!(u32::from_le_bytes(pkt[64..68].try_into().unwrap()), 6);
        assert_eq!(u32::from_le_bytes(pkt[68..72].try_into().unwrap()), 5);
    }

    #[test]
    fn char_create_layout_and_stat_total() {
        // RoF2 layout: 96 bytes (24 x u32), order gender,race,class,deity,start_zone, hair/face
        // block, drakkin_*, then STR..CHA, tutorial, unknown0092.
        let cc = de_sk();
        let pkt = build_char_create(&cc);
        assert_eq!(pkt.len(), 96, "RoF2 CharCreate_Struct must be 96 bytes");
        let f = |i: usize| u32::from_le_bytes(pkt[i*4..i*4+4].try_into().unwrap());
        assert_eq!(f(0), 0);    // gender
        assert_eq!(f(1), 6);    // race (Dark Elf)
        assert_eq!(f(2), 5);    // class (Shadow Knight)
        assert_eq!(f(3), 206);  // deity (Innoruuk)
        assert_eq!(f(4), 42);   // start_zone = zone_id (42 = neriakc), NOT a StartZoneIndex
        assert_eq!(f(12), 0);   // drakkin_heritage (non-Drakkin)
        assert_eq!(f(22), 0);   // tutorial
        assert_eq!(f(23), 0);   // unknown0092
        // Stats occupy fields 15..=21 and must total exactly 582 for DE SK.
        let total: u32 = (15..=21).map(f).sum();
        assert_eq!(total, 582);
    }
}

// ── SoD login handshake tests (#404) ──────────────────────────────────────────
// Exercise the SoD login packet builders/parsers against the exact byte layouts from EQEmu's
// loginserver source (login_opcodes_sod.conf, login_types.h, client.cpp,
// world_server_manager.cpp). Each test is written to go RED if the SoD format is reverted to
// Titanium or the field offsets drift. Live round-trip (server accepts the SoD handshake and
// hands off to world) is the orchestrator's build-and-verify gate.
#[cfg(test)]
mod sod_login_tests {
    use super::*;
    use crate::protocol::*;

    /// The migration itself: eqoxide must use the SoD (RoF2) login opcodes, NOT Titanium's.
    /// Mutation-check: revert any SoD value to its Titanium value (0x0017→0x0016, 0x0018→0x0017,
    /// 0x0019→0x0018, 0x0022→0x0021) and this goes RED.
    #[test]
    fn login_opcodes_are_sod_not_titanium() {
        // C→S request opcodes — identical in both listeners.
        assert_eq!(OP_SESSION_READY, 0x0001);
        assert_eq!(OP_LOGIN, 0x0002);
        assert_eq!(OP_SERVER_LIST_REQUEST, 0x0004);
        assert_eq!(OP_PLAY_EVERQUEST_REQ, 0x000d);
        // S→C response opcodes — SoD shifts each up from the Titanium value.
        assert_eq!(OP_CHAT_MESSAGE, 0x0017);          // Titanium 0x0016
        assert_eq!(OP_LOGIN_ACCEPTED, 0x0018);        // Titanium 0x0017
        assert_eq!(OP_SERVER_LIST_RESPONSE, 0x0019);  // Titanium 0x0018
        assert_eq!(OP_PLAY_EVERQUEST_RESP, 0x0022);   // Titanium 0x0021
        assert_eq!(OP_LOGIN_EXPANSION_PACKET_DATA, 0x0031); // SoD-only
    }

    /// OP_Login: 10-byte LoginBaseMessage (seq=3, encrypt_type=2 DES) + DES(zero-key) of
    /// "user\0pass\0" zero-padded to an 8-byte boundary. Verified by DES round-trip.
    #[test]
    fn login_request_header_and_credential_roundtrip() {
        let pkt = build_login_request("bob", "secret");
        // LoginBaseMessage: sequence=3, compressed=0, encrypt_type=2, unk3=0.
        assert_eq!(&pkt[..10], &[3u8, 0, 0, 0, 0, 2, 0, 0, 0, 0]);
        let enc = &pkt[10..];
        // "bob\0secret\0" = 11 bytes → padded to 16; server rejects non-multiples of 8.
        assert_eq!(enc.len(), 16);
        assert_eq!(enc.len() % 8, 0);
        let dec = des_decrypt(enc);
        assert_eq!(&dec[..11], b"bob\0secret\0");
    }

    /// OP_PlayEverquestRequest: 10-byte LoginBaseMessage (seq=5) + u32 world server id.
    #[test]
    fn play_everquest_request_layout() {
        let pkt = build_play_everquest(0x1234_5678);
        assert_eq!(pkt.len(), 14);
        assert_eq!(&pkt[..10], &[5u8, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(u32::from_le_bytes(pkt[10..14].try_into().unwrap()), 0x1234_5678);
    }

    // Build a wire-accurate OP_LoginAccepted payload: 10-byte LoginBaseMessage + DES(PlayerLoginReply).
    fn make_login_accepted(success: u8, lsid: i32, key: &[u8]) -> Vec<u8> {
        let mut plain = vec![0u8; 32]; // multiple of 8; big enough for lsid@8 + key@12
        plain[0] = success;                                  // base_reply.success
        plain[1..5].copy_from_slice(&101i32.to_le_bytes());  // base_reply.error_str_id
        // str[1]@5, unk1@6, unk2@7 stay 0
        plain[8..12].copy_from_slice(&lsid.to_le_bytes());   // lsid
        plain[12..12 + key.len()].copy_from_slice(key);      // key[11], NUL-terminated by zero fill
        let enc = des_encrypt(&plain);
        let mut payload = vec![0u8; 10];                     // LoginBaseMessage header
        payload.extend_from_slice(&enc);
        payload
    }

    #[test]
    fn login_accepted_parses_lsid_and_session_key() {
        let payload = make_login_accepted(1, 4242, b"ABCDE12345");
        let (lsid, key) = parse_login_accepted_payload(&payload).expect("valid reply accepted");
        assert_eq!(lsid, 4242);
        assert_eq!(key, "ABCDE12345");
    }

    #[test]
    fn login_accepted_rejects_on_success_zero() {
        // success byte == 0 is an explicit credential rejection; must NOT be reported as success
        // (agent-honesty: never turn a real failure into a confident false OK).
        let payload = make_login_accepted(0, 0, b"");
        assert!(parse_login_accepted_payload(&payload).is_none());
    }
}

// ── #1022: the login path's door publisher ────────────────────────────────────
