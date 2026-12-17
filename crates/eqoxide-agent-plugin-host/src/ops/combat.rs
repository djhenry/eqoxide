//! `combat.*` — targeting, auto-attack, consider, and spell scribe/memorize/cast.

use crate::ops::wire::{conflict, invalid, not_found, ok_text, OpResult};
use eqoxide_agent_protocol::op::{CombatAbility, CombatMemorize, CombatScribe};
use super::*;
use crate::ops::refusal::Refusal;

// ── 409 CONFLICT bodies for an occupied command slot (#347 step 2) ───────────────────────────────
// Each `combat.*` verb queues into a single-slot mailbox the net thread drains once per tick.
// Before #347 a second request inside that window OVERWROTE the pending one and BOTH callers were
// told `200`, so one of the two actions silently never happened. The slot now refuses the second
// write and keeps the first, and these are what the caller is told instead. A 409 here means the
// request was NOT queued and definitively did not happen — retrying after the drain is safe.
// `/attack/on` vs `/attack/off` carries the caller's intended END STATE (`request_attack(true/false)`),
// so a silently dropped one leaves the agent believing it is swinging when it is not. It refuses,
// unlike the deliberately last-wins `request_camp`; see the criterion written out at `BUSY_SIT` in
// `interact.rs` (round-1 review, N1).
const BUSY_MEM_SPELL: &str = "a memorize/scribe request is already queued and undrained — retry in a moment (it was NOT queued)";


const BUSY_ABILITY: &str = "an ability request is already queued and undrained — retry in a moment (it was NOT queued)";

/// `combat.ability` {"ability":"<name>","target":N?} — trigger a skill ability (#1227).
///
/// Refused locally, before anything is queued, when the ability name is unknown (400), the player
/// has no skill in it (409), or it needs a target and none was given or targeted (400). Cooldowns
/// and endurance are the server's to judge: the reply says "queued", and the outcome — success,
/// failure, "Ability recovery time not yet met." — arrives as a `combat` event / in the message log.
pub(super) async fn post_ability(s: OpState, b: CombatAbility) -> OpResult {
    require_live_session(&s)?;
    let Some(ability) = eqoxide_core::skills::Ability::from_name(&b.ability) else {
        let names: Vec<&str> = eqoxide_core::skills::Ability::ALL.iter().map(|a| a.name()).collect();
        return invalid(format!("unknown ability '{}' — one of: {}", b.ability, names.join(", ")));
    };
    let player = s.player();
    let skill = player.skills.get(ability.skill_id() as usize).copied().unwrap_or(0);
    if skill == 0 {
        let skill_name = eqoxide_core::skills::skill_name(ability.skill_id()).unwrap_or("?");
        return conflict(format!("you have no {skill_name} skill, so {} would be ignored by the server", ability.name()));
    }
    let target = b.target.or(player.target_id).filter(|&t| t != 0).unwrap_or(0);
    if ability.needs_target() && target == 0 {
        return invalid(format!("{} needs a target: pass \"target\" or target a spawn first", ability.name()));
    }
    if let Some(busy) = s.command.request_ability(ability, target).refused(BUSY_ABILITY) { return Err(busy); }
    ok_text(format!("{} requested — outcome unconfirmed; watch events.read category combat", ability.name()))
}

/// `combat.memorize` {"spell_id":N,"gem":0-8} — memorize a known (scribed) spell into a gem.
/// Sends OP_MemorizeSpell with scribing=1.
pub(super) async fn post_memorize(s: OpState, b: CombatMemorize) -> OpResult {
    require_live_session(&s)?;
    if let Some(refusal) = crate::rules::gem_refusal(b.gem) { return invalid(refusal); }
    if let Some(busy) = s.command.request_mem_spell(b.gem, b.spell_id, 1, None).refused(BUSY_MEM_SPELL) { return Err(busy); }
    ok_text(format!("memorizing spell {} into gem {}", b.spell_id, b.gem))
}

/// `combat.scribe` {"spell_id":N,"from":S,"slot":B?} — scribe a spell scroll into the
/// spellbook at book slot B (default 0). `from` is the scroll's current inventory wire slot (from
/// `observe.inventory`): the RoF2 server scribes only the scroll on the CURSOR, so the net
/// thread moves `from` → cursor (OP_MoveItem) before sending OP_MemorizeSpell scribing=0, which
/// consumes the scroll. Omit `from` only if the scroll is already on the cursor. See eqoxide#11.
pub(super) async fn post_scribe(s: OpState, b: CombatScribe) -> OpResult {
    require_live_session(&s)?;
    let slot = b.slot.unwrap_or(0);
    // #347 step 1 (reject at the door): the drain's FIRST act is to move `from` → cursor. An empty
    // `from` makes that move a no-op (`GameState::move_item` returns early on an absent source), so
    // the scribe went out against whatever was already on the cursor — or nothing — and the caller
    // was told 200. Checked against the published inventory, exactly as `/v1/interact/read` does.
    if let Some(from) = b.from {
        let occupied = s.inventory_slots.inventory.lock().unwrap().iter().any(|i| i.slot == from as i32);
        if !occupied {
            return not_found(format!("no item in slot {from} to scribe"));
        }
    }
    if let Some(busy) = s.command.request_mem_spell(slot, b.spell_id, 0, b.from).refused(BUSY_MEM_SPELL) { return Err(busy); }
    ok_text(match b.from {
        Some(f) => format!("scribing spell {} into book slot {} (scroll from slot {})", b.spell_id, slot, f),
        None    => format!("scribing spell {} into book slot {} (scroll assumed on cursor)", b.spell_id, slot),
    })
}

const SPELLBOOK_SLOTS: u32 = 720;
const BUSY_SPELLBOOK: &str = "a spellbook edit is already queued and undrained — retry in a moment (it was NOT queued)";

/// `combat.delete_spell` {"slot":N,"confirm":true} — remove a spell from the book. Irreversible, so
/// `confirm` must be `true`. The server's reply arrives as a `spellbook` event (`deleted` or
/// `delete_failed` for an empty slot); it does not unmemorize a gem holding the spell. (#1237)
pub(super) async fn post_delete_spell(s: OpState, b: eqoxide_agent_protocol::op::CombatDeleteSpell) -> OpResult {
    require_live_session(&s)?;
    if !b.confirm {
        return invalid("deleting a spell is permanent; resend with \"confirm\": true");
    }
    if u32::from(b.slot) >= SPELLBOOK_SLOTS {
        return invalid(format!("slot must be below {SPELLBOOK_SLOTS}"));
    }
    if let Some(busy) = s.command.request_spellbook(eqoxide_ipc::SpellbookCmd::Delete(b.slot)).refused(BUSY_SPELLBOOK) { return Err(busy); }
    ok_text(format!("deleting book slot {} — outcome unconfirmed; watch events.read category spellbook", b.slot))
}

/// `combat.swap_spell` {"from":A,"to":B} — exchange two book slots. The server ignores an empty
/// `from`; the echo (`swapped` event) carries no success flag. (#1237)
pub(super) async fn post_swap_spell(s: OpState, b: eqoxide_agent_protocol::op::CombatSwapSpell) -> OpResult {
    require_live_session(&s)?;
    if b.from == b.to {
        return invalid("from and to are the same slot");
    }
    if b.from >= SPELLBOOK_SLOTS || b.to >= SPELLBOOK_SLOTS {
        return invalid(format!("slots must be below {SPELLBOOK_SLOTS}"));
    }
    if let Some(busy) = s.command.request_spellbook(eqoxide_ipc::SpellbookCmd::Swap(b.from, b.to)).refused(BUSY_SPELLBOOK) { return Err(busy); }
    ok_text(format!("swapping book slots {} and {} — outcome unconfirmed; watch events.read category spellbook", b.from, b.to))
}

#[cfg(test)]
mod spellbook_tests_1237 {
    use crate::ops::testkit::{call_wire, empty_state};
    use eqoxide_agent_protocol::call::CallStatus;
    use eqoxide_ipc::SpellbookCmd;
    use serde_json::json;

    #[tokio::test]
    async fn delete_needs_confirmation_and_a_valid_slot() {
        let state = empty_state();
        for body in [json!({"slot": 3}), json!({"slot": 3, "confirm": false}), json!({"slot": 720, "confirm": true})] {
            let r = call_wire(&state, "combat.delete_spell", Some(body.clone())).await;
            assert_eq!(r.status, CallStatus::Invalid, "{body}: {}", r.body);
        }
        assert_eq!(state.command.take_spellbook(), None);
        let r = call_wire(&state, "combat.delete_spell", Some(json!({"slot": 3, "confirm": true}))).await;
        assert_ne!(r.status, CallStatus::Invalid, "{}", r.body);
        assert_eq!(state.command.take_spellbook(), Some(SpellbookCmd::Delete(3)));
    }

    #[tokio::test]
    async fn swap_validates_slots() {
        let state = empty_state();
        for body in [json!({"from": 1, "to": 1}), json!({"from": 1, "to": 720})] {
            let r = call_wire(&state, "combat.swap_spell", Some(body.clone())).await;
            assert_eq!(r.status, CallStatus::Invalid, "{body}: {}", r.body);
        }
        let r = call_wire(&state, "combat.swap_spell", Some(json!({"from": 1, "to": 2}))).await;
        assert_ne!(r.status, CallStatus::Invalid, "{}", r.body);
        assert_eq!(state.command.take_spellbook(), Some(SpellbookCmd::Swap(1, 2)));
    }
}

#[cfg(test)]
mod tests {
    use eqoxide_agent_protocol::call::CallStatus;
    use crate::ops::testkit::{call_wire, empty_state};

    // --- consider: a malformed body must not silently fall back to "current target" ------------

    // --- cast: preserve the "no gem/spell_id" 400, but a malformed body must say so honestly ----

    // ── #347: reject at the door, and never silently overwrite a queued command ─────────────────

    /// Publish one item at a wire slot, exactly as `OP_CharInventory` decoding does.
    fn seed_item(state: &crate::ops::OpState, slot: i32) {
        state.inventory_slots.inventory.lock().unwrap().push(eqoxide_core::game_state::InvItem {
            slot, item_id: 13073, name: "Spell: Minor Healing".into(), charges: 1, ..Default::default()
        });
    }

    /// #347 step 1: the scribe drain's FIRST act is to move `from` → cursor, and RoF2 scribes only
    /// what is on the cursor. An empty `from` makes that move a no-op, so the scribe went out
    /// against whatever happened to be on the cursor — and the caller was told 200.
    #[tokio::test]
    async fn scribe_from_an_empty_slot_is_404_and_queues_nothing() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = call_wire(&state, "combat.scribe", Some(serde_json::json!({"spell_id": 202, "from": 23}))).await;
        assert_eq!(resp.status, CallStatus::NotFound);
        assert!(command.take_mem_spell().is_none(), "a rejected scribe must not reach the slot");
    }

    #[tokio::test]
    async fn scribe_from_an_occupied_slot_is_200_and_queues_it() {
        let state = empty_state();
        seed_item(&state, 23);
        let command = state.command.clone();
        let resp = call_wire(&state, "combat.scribe", Some(serde_json::json!({"spell_id": 202, "from": 23}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_mem_spell(), Some((0, 202, 0, Some(23))));
    }

    // ── #1227: combat.ability ──────────────────────────────────────────────────────────────────

    use eqoxide_core::skills::Ability;

    /// Seed the player's skill table with `value` at `skill_id`.
    fn seed_skill(state: &crate::ops::OpState, skill_id: usize, value: u32) {
        crate::ops::testkit::set_gs(state, |gs| {
            gs.player_skills = vec![0; 100];
            gs.player_skills[skill_id] = value;
        });
    }

    #[tokio::test]
    async fn ability_unknown_name_is_400_and_lists_the_valid_ones() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = call_wire(&state, "combat.ability", Some(serde_json::json!({"ability": "kick"}))).await;
        assert_eq!(resp.status, CallStatus::Invalid);
        assert!(resp.body.to_string().contains("feign_death"), "{}", resp.body);
        assert_eq!(command.take_ability(), None);
    }

    #[tokio::test]
    async fn ability_without_the_skill_is_409_and_queues_nothing() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = call_wire(&state, "combat.ability", Some(serde_json::json!({"ability": "sneak"}))).await;
        assert_eq!(resp.status, CallStatus::Conflict);
        assert_eq!(command.take_ability(), None, "an ability the server would ignore must not be sent");
    }

    #[tokio::test]
    async fn ability_with_the_skill_is_queued() {
        let state = empty_state();
        seed_skill(&state, Ability::Sneak.skill_id() as usize, 50);
        let command = state.command.clone();
        let resp = call_wire(&state, "combat.ability", Some(serde_json::json!({"ability": "sneak"}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_ability(), Some((Ability::Sneak, 0)));
    }

    #[tokio::test]
    async fn targeted_ability_without_a_target_is_400_and_uses_the_current_target_otherwise() {
        let state = empty_state();
        seed_skill(&state, Ability::Taunt.skill_id() as usize, 100);
        let command = state.command.clone();
        let resp = call_wire(&state, "combat.ability", Some(serde_json::json!({"ability": "taunt"}))).await;
        assert_eq!(resp.status, CallStatus::Invalid);
        assert_eq!(command.take_ability(), None);

        crate::ops::testkit::set_gs(&state, |gs| gs.target_id = Some(77));
        let resp = call_wire(&state, "combat.ability", Some(serde_json::json!({"ability": "taunt"}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_ability(), Some((Ability::Taunt, 77)));

        let resp = call_wire(&state, "combat.ability", Some(serde_json::json!({"ability": "taunt", "target": 5}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_ability(), Some((Ability::Taunt, 5)), "an explicit target wins");
    }

    // ── #348: /combat/target must not adopt a spawn id the zone doesn't have ────────────────────

    // ── #348: /combat/cast on an EMPTY gem must fail loudly, not 200-then-silence ────────────────

    // ── A3 Migration 3 (#448): `combat.cast` reports the TRUE outcome, not a queued 200 ──


    // ── #513: /combat/target/name discloses the MATCHED entity (id + name + quality) ────────────

}

/// Reach control for `observe::tests::no_past_dated_net_health_stamp_is_taken_from_a_clock_other_than_the_one_that_reads_it` (#760/C1).
///
/// That guard scans this file's source text. A scanner that silently stops early — as it did, when
/// a `/*` inside a route glob in a doc comment latched its block-comment state — reports
/// a clean scan of a corpus it never read, which is a confident falsehood. The guard asserts it can
/// SEE this constant; because it is the last item in the file, seeing it proves the scan arrived at
/// the end. **Keep it last.**
///
/// Clippy's `items_after_test_module` wants this above `mod tests` — that is precisely the
/// reorder that would defeat it, so the lint is silenced here rather than obeyed (#1110).
#[cfg_attr(test, allow(clippy::items_after_test_module))]
#[cfg(test)]
pub(crate) const GUARD_REACH_SENTINEL_COMBAT: u8 = 0;
