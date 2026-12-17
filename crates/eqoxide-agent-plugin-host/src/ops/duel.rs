//! `consent.*` and `duel.*` — corpse consent and duels (#1234).

use crate::ops::wire::{conflict, invalid, not_found, ok, ok_text, OpResult};
use eqoxide_agent_protocol::op::{DuelRequest, Named};
use eqoxide_ipc::ConsentDuelCmd;
use super::*;
use super::group::checked_name;
use crate::ops::refusal::Refusal;

const BUSY: &str = "a consent or duel command is already queued and undrained — retry in a moment (it was NOT queued)";

/// The server reads the consent name from a packet it only honours under 64 bytes.
const MAX_NAME: usize = 63;

fn queue(s: &OpState, cmd: ConsentDuelCmd, text: String) -> OpResult {
    if let Some(busy) = s.command.request_consent_duel(cmd).refused(BUSY) { return Err(busy); }
    ok_text(text)
}

fn named(s: &OpState, args: Named) -> Result<String, OpError> {
    let name = checked_name(args)?;
    if name.len() > MAX_NAME {
        return Err(OpError::invalid(format!("name is longer than {MAX_NAME} bytes")));
    }
    if name.eq_ignore_ascii_case(&s.game_state.load().player_name) {
        return Err(OpError::invalid("you cannot consent yourself"));
    }
    Ok(name)
}

/// `consent.grant` {"name":"X"} — let X drag and loot your corpses. "group", "raid" and "guild" are
/// accepted as names too. The server confirms with a `consent` event; it sends nothing when you have
/// no corpse, so a missing event means no corpse was found.
pub(super) async fn post_grant(s: OpState, args: Named) -> OpResult {
    require_live_session(&s)?;
    let name = named(&s, args)?;
    queue(&s, ConsentDuelCmd::Consent(name.clone()), format!("granting corpse consent to {name} — outcome unconfirmed; watch events.read category consent"))
}

/// `consent.deny` {"name":"X"} — withdraw X's permission.
pub(super) async fn post_deny(s: OpState, args: Named) -> OpResult {
    require_live_session(&s)?;
    let name = named(&s, args)?;
    queue(&s, ConsentDuelCmd::ConsentDeny(name.clone()), format!("withdrawing corpse consent from {name} — outcome unconfirmed; watch events.read category consent"))
}

fn peer(gs: &eqoxide_core::game_state::GameState, id: Option<u32>) -> Option<reply::DuelPeer> {
    id.map(|id| reply::DuelPeer {
        id,
        name: gs.world.entities.get(&id).map(|e| e.name.clone()),
    })
}

/// `duel.status` — the open challenge against you, the challenge you sent, and the current duel.
pub(super) async fn get_status(s: OpState) -> OpResult {
    let gs = s.game_state.load();
    let snapshot_age_ms = s.health().snapshot_age_ms;
    ok(reply::DuelStatus {
        challenger: peer(&gs, gs.duel_challenger),
        outgoing: peer(&gs, gs.duel_outgoing),
        opponent: peer(&gs, gs.duel_opponent),
        snapshot_age_ms,
    })
}

/// `duel.request` {"id":N} — challenge another player (spawn id) to a duel. Only players can be
/// challenged. The server tells the target and sends the challenger nothing until the answer:
/// `outgoing` in `duel.status` stays set until the duel starts, you zone, or the target declines (a
/// `duel` `declined` event).
pub(super) async fn post_request(s: OpState, args: DuelRequest) -> OpResult {
    require_live_session(&s)?;
    let gs = s.game_state.load();
    if args.id == 0 || args.id == gs.player_id {
        return invalid("you cannot duel yourself");
    }
    match gs.world.entities.get(&args.id) {
        None => return not_found(format!("no spawn with id {}", args.id)),
        Some(e) if e.is_npc => return invalid(format!("{} is not a player; only players can be challenged", e.name)),
        Some(_) => {}
    }
    if gs.duel_opponent.is_some() {
        return conflict("you are already in a duel");
    }
    let name = gs.world.entities.get(&args.id).map(|e| e.name.clone()).unwrap_or_default();
    drop(gs);
    queue(&s, ConsentDuelCmd::DuelRequest(args.id), format!("challenging {name} to a duel"))
}

/// `duel.accept` — accept the open challenge. 400 when there is none.
pub(super) async fn post_accept(s: OpState) -> OpResult {
    require_live_session(&s)?;
    if s.game_state.load().duel_challenger.is_none() {
        return invalid("no pending duel challenge");
    }
    queue(&s, ConsentDuelCmd::DuelAccept, "accepting the duel".to_string())
}

/// `duel.decline` — decline the open challenge. 400 when there is none.
pub(super) async fn post_decline(s: OpState) -> OpResult {
    require_live_session(&s)?;
    if s.game_state.load().duel_challenger.is_none() {
        return invalid("no pending duel challenge");
    }
    queue(&s, ConsentDuelCmd::DuelDecline, "declining the duel".to_string())
}

#[cfg(test)]
mod tests {
    use crate::ops::testkit::{call_wire, empty_state, set_gs};
    use eqoxide_agent_protocol::call::CallStatus;
    use eqoxide_core::game_state::make_entity;
    use eqoxide_ipc::ConsentDuelCmd;
    use serde_json::json;

    fn seeded() -> crate::ops::OpState {
        let state = empty_state();
        set_gs(&state, |gs| {
            gs.player_id = 5;
            gs.player_name = "Me".into();
            gs.world.entities.insert(9, make_entity(9, "Ann", 0.0, 0.0, 0.0, false));
            gs.world.entities.insert(10, make_entity(10, "Orc", 0.0, 0.0, 0.0, true));
        });
        state
    }

    #[tokio::test]
    async fn consent_validates_the_name_and_queues() {
        let state = seeded();
        let command = state.command.clone();
        let r = call_wire(&state, "consent.grant", Some(json!({"name": "me"}))).await;
        assert_eq!(r.status, CallStatus::Invalid, "{}", r.body);
        let r = call_wire(&state, "consent.grant", Some(json!({"name": "x".repeat(64)}))).await;
        assert_eq!(r.status, CallStatus::Invalid);
        assert_eq!(command.take_consent_duel(), None);
        let r = call_wire(&state, "consent.deny", Some(json!({"name": "Ann"}))).await;
        assert_ne!(r.status, CallStatus::Invalid, "{}", r.body);
    }

    #[tokio::test]
    async fn duel_request_only_targets_other_players() {
        let state = seeded();
        for (id, want) in [(5, CallStatus::Invalid), (10, CallStatus::Invalid), (77, CallStatus::NotFound)] {
            let r = call_wire(&state, "duel.request", Some(json!({"id": id}))).await;
            assert_eq!(r.status, want, "id {id}: {}", r.body);
        }
        assert_eq!(state.command.take_consent_duel(), None);
    }

    #[tokio::test]
    async fn answering_needs_an_open_challenge_and_status_names_the_challenger() {
        let state = seeded();
        for op in ["duel.accept", "duel.decline"] {
            let r = call_wire(&state, op, None).await;
            assert_eq!(r.status, CallStatus::Invalid, "{op}: {}", r.body);
        }
        set_gs(&state, |gs| gs.duel_challenger = Some(9));
        let r = call_wire(&state, "duel.status", None).await;
        assert_eq!(r.body["challenger"]["name"], "Ann");
        let r = call_wire(&state, "duel.accept", None).await;
        assert_ne!(r.status, CallStatus::Invalid, "{}", r.body);
        assert_eq!(state.command.take_consent_duel(), Some(ConsentDuelCmd::DuelAccept));
    }
}
