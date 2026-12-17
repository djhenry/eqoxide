//! `raid.*` — raids: roster, invite, accept, leave, makeleader (#1230).

use crate::ops::wire::{conflict, invalid, ok, ok_text, OpResult};
use eqoxide_agent_protocol::op::Named;
use eqoxide_ipc::RaidCmd;
use super::*;
use super::group::checked_name;
use crate::ops::refusal::Refusal;

const BUSY_RAID: &str = "a raid command is already queued and undrained — retry in a moment (it was NOT queued)";

fn in_raid(p: &PlayerState) -> bool {
    !p.raid_members.is_empty() || !p.raid_leader.is_empty()
}

fn you_are_leader(p: &PlayerState) -> bool {
    !p.raid_leader.is_empty() && p.raid_leader.eq_ignore_ascii_case(&p.player_name)
}

/// `raid.roster` — raid members, leader and any open invite. Empty `members` means not in a raid.
pub(super) async fn get_roster(s: OpState) -> OpResult {
    let p = s.player();
    let snapshot_age_ms = s.health().snapshot_age_ms;
    ok(reply::RaidRoster {
        you_are_leader: you_are_leader(&p),
        members: p.raid_members.iter().map(|m| reply::RaidMember {
            name: m.name.clone(), class: m.class, level: m.level, group: m.group,
            group_leader: m.group_leader, is_leader: m.name.eq_ignore_ascii_case(&p.raid_leader),
        }).collect(),
        leader: p.raid_leader,
        pending_invite: p.raid_invite,
        snapshot_age_ms,
    })
}

fn queue(s: &OpState, cmd: RaidCmd, text: String) -> OpResult {
    if let Some(busy) = s.command.request_raid(cmd).refused(BUSY_RAID) { return Err(busy); }
    tracing::info!("raid: queued {text}");
    ok_text(text)
}

/// `raid.invite` {"name":"X"} — invite X. Only the raid leader can invite into an existing raid;
/// outside a raid, you start one with the invite.
pub(super) async fn post_invite(s: OpState, args: Named) -> OpResult {
    require_live_session(&s)?;
    let name = checked_name(args)?;
    let p = s.player();
    if in_raid(&p) && !you_are_leader(&p) {
        return conflict("only the raid leader can invite".to_string());
    }
    queue(&s, RaidCmd::Invite(name.clone()), format!("inviting {name} to the raid"))
}

/// `raid.accept` — accept the open raid invite. 400 if there is none.
pub(super) async fn post_accept(s: OpState) -> OpResult {
    require_live_session(&s)?;
    if s.player().raid_invite.is_none() {
        return invalid("no pending raid invite");
    }
    queue(&s, RaidCmd::Accept, "accepting raid invite".to_string())
}

/// `raid.leave` — leave the raid. 409 when not in one.
pub(super) async fn post_leave(s: OpState) -> OpResult {
    require_live_session(&s)?;
    if !in_raid(&s.player()) {
        return conflict("you are not in a raid".to_string());
    }
    queue(&s, RaidCmd::Leave, "leaving the raid".to_string())
}

/// `raid.makeleader` {"name":"X"} — give raid leadership to member X. Leader only.
pub(super) async fn post_makeleader(s: OpState, args: Named) -> OpResult {
    require_live_session(&s)?;
    let name = checked_name(args)?;
    let p = s.player();
    if !you_are_leader(&p) {
        return conflict("only the raid leader can hand over leadership".to_string());
    }
    if !p.raid_members.iter().any(|m| m.name.eq_ignore_ascii_case(&name)) {
        return conflict(format!("{name} is not in the raid"));
    }
    queue(&s, RaidCmd::MakeLeader(name.clone()), format!("making {name} raid leader"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::testkit::{call_wire, empty_state, set_gs};
    use eqoxide_agent_protocol::call::CallStatus;
    use serde_json::json;

    fn seed(state: &OpState, leader: &str, invite: Option<&str>) {
        set_gs(state, |gs| {
            gs.player_name = "Me".into();
            gs.raid_leader = leader.into();
            gs.raid_invite = invite.map(str::to_string);
            for n in ["Me", "Ally"] {
                gs.raid_members.insert(n.into(), eqoxide_core::game_state::RaidMember { name: n.into(), ..Default::default() });
            }
        });
    }

    #[tokio::test]
    async fn accept_needs_an_invite_and_queues_it() {
        let state = empty_state();
        assert_eq!(call_wire(&state, "raid.accept", None).await.status, CallStatus::Invalid);
        set_gs(&state, |gs| gs.raid_invite = Some("Boss".into()));
        assert_eq!(call_wire(&state, "raid.accept", None).await.status, CallStatus::Ok);
        assert_eq!(state.command.take_raid(), Some(RaidCmd::Accept));
    }

    #[tokio::test]
    async fn leave_and_makeleader_are_gated_on_membership_and_leadership() {
        let state = empty_state();
        assert_eq!(call_wire(&state, "raid.leave", None).await.status, CallStatus::Conflict);
        seed(&state, "Boss", None);
        assert_eq!(call_wire(&state, "raid.makeleader", Some(json!({"name":"Ally"}))).await.status, CallStatus::Conflict, "not leader");
        assert_eq!(call_wire(&state, "raid.invite", Some(json!({"name":"X"}))).await.status, CallStatus::Conflict, "not leader");
        assert_eq!(state.command.take_raid(), None);
        assert_eq!(call_wire(&state, "raid.leave", None).await.status, CallStatus::Ok);
        assert_eq!(state.command.take_raid(), Some(RaidCmd::Leave));

        let state = empty_state();
        seed(&state, "Me", None);
        assert_eq!(call_wire(&state, "raid.makeleader", Some(json!({"name":"Nobody"}))).await.status, CallStatus::Conflict);
        assert_eq!(call_wire(&state, "raid.makeleader", Some(json!({"name":"Ally"}))).await.status, CallStatus::Ok);
        assert_eq!(state.command.take_raid(), Some(RaidCmd::MakeLeader("Ally".into())));
    }

    #[tokio::test]
    async fn invite_outside_a_raid_starts_one() {
        let state = empty_state();
        assert_eq!(call_wire(&state, "raid.invite", Some(json!({"name":"Ally"}))).await.status, CallStatus::Ok);
        assert_eq!(state.command.take_raid(), Some(RaidCmd::Invite("Ally".into())));
    }
}
