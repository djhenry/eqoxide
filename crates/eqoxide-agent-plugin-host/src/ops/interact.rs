//! `interact.*` — NPC/world interaction: hail, say, loot, give (turn-in), doors, sit/stand.

use crate::ops::wire::{accepted, conflict, invalid, not_found, ok, ok_text, OpError, OpResult};
use eqoxide_agent_protocol::op::{InteractHail, InteractSay, InteractLoot, InteractGive, InteractClickDoor, InteractDialogue, InteractRead, InteractRez, InteractPickup, InteractInspect, CombatAssist, SocialRandom, ChatEmote, SocialPresence, TradeskillCombine};
use tokio::sync::oneshot;
use std::time::Duration;
use eqoxide_command::{CommandResult, GiveOk};
use eqoxide_agent_protocol::reply::{Receipt, Refused};
use super::*;
use crate::ops::refusal::Refusal;

/// op-side await budget for `interact.give` (#448). Set GREATER than the net-side worst-case
/// verdict time — the two `tick_give` timeouts run in SEQUENCE, so the net side delivers a verdict by
/// ≈ (GIVE_ACK_TIMEOUT_TICKS + GIVE_FINISH_TIMEOUT_TICKS) × ~150ms ≈ 6s (see `action_loop`). Awaiting
/// 8s here guarantees the NET verdict (Resolved/Unconfirmed from the state machine) reaches the caller
/// rather than a vaguer op-elapsed 202 firing first — the two-timeout ordering landmine.
pub const GIVE_OP_TIMEOUT_SECS: u64 = 8;

// ── 409 CONFLICT bodies for an occupied command slot (#347 step 2) ───────────────────────────────
// Each `interact.*` verb queues into a single-slot mailbox the net thread drains once per tick.
// Before #347 a second request inside that window OVERWROTE the pending one and BOTH callers were
// told `200`, so one of the two actions silently never happened. The slot now refuses the second
// write and keeps the first, and these are what the caller is told instead. A 409 here means the
// request was NOT queued and definitively did not happen — retrying after the drain is safe.
/// 409 body for the "nearest" hail/loot paths when the server has not yet told us where the player is.
const PLAYER_POS_UNKNOWN: &str = "player position not yet known — cannot pick the nearest; name a target (nothing was queued)";
const BUSY_HAIL: &str = "a hail is already queued and undrained — retry in a moment (it was NOT queued)";
const BUSY_SAY: &str = "a say is already queued and undrained — retry in a moment (it was NOT queued)";
const BUSY_LOOT: &str = "a loot request is already queued and undrained — retry in a moment (it was NOT queued)";
const BUSY_GIVE: &str = "a give is already queued and undrained — retry in a moment (it was NOT queued)";
const BUSY_DOOR: &str = "a door click is already queued and undrained — retry in a moment (it was NOT queued)";
// `sit`/`stand` and `run`/`walk` are TOGGLES and still refuse, where `request_camp` — also a toggle
// — is deliberately last-wins. That asymmetry is not an oversight (round-1 review, N1); the line is
// whether the command carries the caller's intended END STATE:
//   * `/sit` vs `/stand` and `/run` vs `/walk` pass an explicit `true`/`false`. Dropping one leaves
//     the agent believing a posture it does not have, which is #347 exactly — so they refuse, and
//     the caller learns its request did not happen.
//   * `request_camp` passes `CampCmd`, and `CampCmd::Start` (POST /v1/lifecycle/exit) MUST be able
//     to override an in-progress camp — it is the only way to tear down a wedged session. Refusing
//     there would strand it, so that slot is last-wins by design (see `eqoxide_command::lifecycle`).
// Neither is "the toggle rule"; the rule is that a slot may only be last-wins when a later write is
// strictly more authoritative than the one it replaces.
const BUSY_RUN_MODE: &str = "a run/walk toggle is already queued and undrained — retry in a moment (it was NOT queued)";
const BUSY_DIALOGUE: &str = "a dialogue click is already queued and undrained — retry in a moment (it was NOT queued)";
const BUSY_REZ: &str = "a resurrection answer is already queued and undrained — retry in a moment (it was NOT queued)";
const BUSY_READ: &str = "a book read is already queued and undrained — retry in a moment (it was NOT queued)";


/// `interact.read` — read a book or note. Body: `{"slot": N}` where N is the item's
/// inventory wire slot (from `observe.inventory`; the item must have a non-empty `filename`).
/// Sends OP_ReadBook; the server replies with the text, which appears at `observe.item_text`
/// (and in the message log under the "book" kind). (#288)
pub(super) async fn post_read(s: OpState, b: InteractRead) -> OpResult {
    require_live_session(&s)?;
    // Validate against the last-published inventory so a bad slot fails fast with a clear message,
    // rather than being silently dropped by the net thread.
    let readable = s.inventory_slots.inventory.lock().unwrap().iter()
        .find(|i| i.slot == b.slot)
        .map(|i| !i.filename.is_empty());
    match readable {
        Some(true) => {
            if let Some(busy) = s.command.request_read_book(b.slot).refused(BUSY_READ) { return Err(busy); }
            tracing::info!("read: queued book slot={}", b.slot);
            ok_text(format!("reading item in slot {}", b.slot))
        }
        Some(false) => conflict(format!("item in slot {} is not readable", b.slot)),
        None => not_found(format!("no item in slot {}", b.slot)),
    }
}

/// `interact.inspect` {"id":N} — ask to see another player's equipment; read it with
/// `observe.inspect`. Only players can be inspected, and the server never answers for anything
/// else, so NPCs and unknown spawns are refused here. (#1235)
pub(super) async fn post_inspect(s: OpState, b: InteractInspect) -> OpResult {
    require_live_session(&s)?;
    let gs = s.game_state.load();
    if b.id == gs.player_id {
        return Err(OpError::invalid("you cannot inspect yourself"));
    }
    match gs.world.entities.get(&b.id) {
        None => return Err(OpError::not_found(format!("no spawn with id {}", b.id))),
        Some(e) if e.is_npc => return Err(OpError::invalid(format!("{} is not a player", e.name))),
        Some(_) => {}
    }
    drop(gs);
    if let Some(busy) = s.command.request_inspect(b.id).refused("an inspection is already queued and undrained — retry in a moment (it was NOT queued)") { return Err(busy); }
    ok_text(format!("inspecting spawn {} — poll observe.inspect", b.id))
}

/// `interact.rez` — answer the pending resurrection offer from `observe.rez_offer`. Body:
/// `{"accept": true|false}`. Refused with a conflict when no offer is pending, so an agent never
/// believes it declined something that was not there. (#1236)
pub(super) async fn post_rez(s: OpState, b: InteractRez) -> OpResult {
    require_live_session(&s)?;
    if s.player().rez_offer.is_none() {
        return conflict("no resurrection offer is pending".to_string());
    }
    if let Some(busy) = s.command.request_rez(b.accept).refused(BUSY_REZ) { return Err(busy); }
    tracing::info!("rez: queued answer accept={}", b.accept);
    ok_text(if b.accept { "accepting resurrection" } else { "declining resurrection" }.to_string())
}

const BUSY_PICKUP: &str = "a pickup is already queued and undrained — retry in a moment (it was NOT queued)";
const BUSY_DROP: &str = "a drop is already queued and undrained — retry in a moment (it was NOT queued)";

/// How close you must be to take a ground item. The server checks nothing here (EQEmu's
/// `Handle_OP_ClickObject` takes any click), so this is a client-side guard against reaching across
/// the zone; the real client's click range is of the same order.
pub(super) const PICKUP_RANGE: f32 = 25.0;
/// The cursor slot in `observe.inventory`.
const CURSOR_SLOT: i32 = 33;

/// What an object is, from EQEmu's `ObjectTypes`: 1 is a ground item, 10 and up are tradeskill
/// containers (forge, oven, loom, kiln, research tables), 0 is static scenery.
pub(super) fn ground_kind(object_type: u32) -> &'static str {
    match object_type {
        eqoxide_core::game_state::OBJECT_TYPE_GROUND_ITEM => "item",
        0 => "scenery",
        _ => "container",
    }
}

/// Straight-line distance from the player to `o`.
pub(super) fn ground_distance(p: &super::PlayerState, o: &eqoxide_core::game_state::GroundObject) -> f32 {
    let (dx, dy, dz) = (o.x - p.pos_east, o.y - p.pos_north, o.z - p.pos_up);
    (dx * dx + dy * dy + dz * dz).sqrt()
}

/// `interact.pickup` — take the ground item `{"id": N}` listed by `observe.ground`. Refused when the
/// object is not known (404), is not an item (409: forges and ovens open instead, which is not
/// supported), or is farther than [`PICKUP_RANGE`] (409, with the distance). Accepted means the
/// click was sent: the item arrives on the cursor and the object leaves `observe.ground` when the
/// server agrees, and a refusal by the server removes nothing. (#1229)
pub(super) async fn post_pickup(s: OpState, b: InteractPickup) -> OpResult {
    require_live_session(&s)?;
    let p = s.player();
    let Some(obj) = p.ground_objects.iter().find(|o| o.drop_id == b.id) else {
        return not_found(format!("no object {} on the ground (see observe.ground)", b.id));
    };
    if obj.object_type != eqoxide_core::game_state::OBJECT_TYPE_GROUND_ITEM {
        return conflict(format!(
            "object {} ({}) is a {}, not an item you can pick up", b.id, obj.name, ground_kind(obj.object_type)));
    }
    let dist = ground_distance(&p, obj);
    if dist > PICKUP_RANGE {
        return conflict(format!("object {} is {dist:.0} units away; move within {PICKUP_RANGE:.0} to pick it up", b.id));
    }
    if let Some(busy) = s.command.request_pickup(b.id).refused(BUSY_PICKUP) { return Err(busy); }
    tracing::info!("pickup: queued object {}", b.id);
    ok_text(format!("picking up object {} ({})", b.id, obj.name))
}

/// `interact.drop` — drop the item on your cursor onto the ground at your feet. Refused with 404
/// when nothing is on the cursor. The new object shows up in `observe.ground` once the server
/// announces it. (#1229)
pub(super) async fn post_drop(s: OpState) -> OpResult {
    require_live_session(&s)?;
    let on_cursor = s.inventory_slots.inventory.lock().unwrap().iter().any(|i| i.slot == CURSOR_SLOT);
    if !on_cursor {
        return not_found("nothing is on the cursor to drop".to_string());
    }
    if let Some(busy) = s.command.request_drop().refused(BUSY_DROP) { return Err(busy); }
    tracing::info!("drop: queued cursor item");
    ok_text("dropping the item on the cursor".to_string())
}

const BUSY_ASSIST: &str = "an assist is already queued and undrained — retry in a moment (it was NOT queued)";
const BUSY_RANDOM: &str = "a random roll is already queued and undrained — retry in a moment (it was NOT queued)";
const BUSY_EMOTE: &str = "an emote is already queued and undrained — retry in a moment (it was NOT queued)";

/// `combat.assist` — ask the server for the target of `target` (default: the spawn you target).
/// The server answers asynchronously, so this only says the request was sent; the target changes
/// when the answer lands (`combat` event `assist_target`, or `assist_failed` when that mob has no
/// target or is out of range). (#1233)
pub(super) async fn post_assist(s: OpState, b: CombatAssist) -> OpResult {
    require_live_session(&s)?;
    let Some(id) = b.target.or(s.player().target_id).filter(|id| *id != 0) else {
        return invalid("no assist target: pass `target` or target a spawn first");
    };
    if let Some(busy) = s.command.request_assist(id).refused(BUSY_ASSIST) { return Err(busy); }
    ok_text(format!("asked the server for spawn {id}'s target; your target changes when it answers (watch combat events)"))
}

/// `social.random` — `/random low high`; the server broadcasts the roll as a chat line to nearby
/// players (including you; it arrives as a `chat` event). (#1233)
pub(super) async fn post_random(s: OpState, b: SocialRandom) -> OpResult {
    require_live_session(&s)?;
    let (low, high) = match (b.low, b.high) {
        (None, None) => (0, 0),
        (Some(l), Some(h)) if l == 0 && h == 0 => (0, 0),
        (Some(l), Some(h)) => (l, h),
        _ => return invalid("pass both `low` and `high`, or neither for the default 0-100 roll"),
    };
    if let Some(busy) = s.command.request_random(low, high).refused(BUSY_RANDOM) { return Err(busy); }
    ok_text(if (low, high) == (0, 0) { "rolling 0-100".to_string() } else { format!("rolling {low}-{high}") })
}

/// `chat.emote` — a custom `/emote` line. (#1233)
pub(super) async fn post_emote(s: OpState, b: ChatEmote) -> OpResult {
    require_live_session(&s)?;
    let text = b.text.trim();
    if text.is_empty() {
        return invalid("empty text");
    }
    let max = eqoxide_protocol::protocol::EMOTE_MAX_LEN - 1;
    if text.len() > max {
        return invalid(format!("emote too long ({} bytes, max {max})", text.len()));
    }
    if let Some(busy) = s.command.request_emote(text.to_string()).refused(BUSY_EMOTE) { return Err(busy); }
    ok_text(format!("emoting {text}"))
    }

const BUSY_PRESENCE: &str = "a presence change is already queued and undrained — retry in a moment (it was NOT queued)";

/// `social.presence` — `/afk`, `/anon`, `/roleplay`. `{"afk":bool,"anon":"off"|"anon"|"roleplay"}`,
/// at least one. Roleplay is refused while anonymity is on (as in eq-client: turn it off first). The
/// server never echoes either flag back to the sender, so success means "sent". (#1232)
pub(super) async fn post_presence(s: OpState, b: SocialPresence) -> OpResult {
    require_live_session(&s)?;
    if b.afk.is_none() && b.anon.is_none() {
        return invalid("pass `afk` and/or `anon`");
    }
    let anon = match b.anon.as_deref() {
        None => None,
        Some("off") => Some(0u8),
        Some("anon") => Some(1),
        Some("roleplay") => Some(2),
        Some(other) => return invalid(format!("unknown anon mode {other:?}: use off, anon or roleplay")),
    };
    if anon == Some(2) && s.player().anon_mode == 1 {
        return conflict("anonymity is on: set anon \"off\" before enabling roleplay".to_string());
    }
    if let Some(busy) = s.command.request_presence(b.afk, anon).refused(BUSY_PRESENCE) { return Err(busy); }
    ok_text("presence change sent (the server does not confirm it back to you; observe.who shows anon)".to_string())
    }

const BUSY_COMBINE: &str = "a combine is already queued and undrained — retry in a moment (it was NOT queued)";

/// `tradeskill.combine` — combine the items placed inside a carried container. Body:
/// `{"slot": N}`, the container's general-inventory slot (23-32). Fill the container first with
/// the Inventory `Move` verb (contents are bag slots 251+, see `observe.inventory`). The server answers
/// every attempt with an empty ack, so `200` means "sent": the result is the products appearing in
/// `observe.inventory`/the cursor plus the success/failure line in `observe.messages` (a
/// `tradeskill/combine_done` event marks the ack). Forges/ovens placed in the world need world
/// object support (#1229) and are not covered here. (#1228)
pub(super) async fn post_combine(s: OpState, b: TradeskillCombine) -> OpResult {
    require_live_session(&s)?;
    if !(23..=32).contains(&b.slot) {
        return invalid(format!("slot {} is not a general-inventory slot (23-32)", b.slot));
    }
    let (has_bag, has_contents) = {
        let inv = s.inventory_slots.inventory.lock().unwrap();
        let lo = eqoxide_core::game_state::bag_wire_slot(b.slot as i32, 0).unwrap_or(i32::MAX);
        (inv.iter().any(|i| i.slot == b.slot as i32), inv.iter().any(|i| i.slot >= lo && i.slot < lo + 10))
    };
    if !has_bag { return not_found(format!("no item in slot {}", b.slot)); }
    if !has_contents { return conflict(format!("the container in slot {} is empty: move the components into it first", b.slot)); }
    if let Some(busy) = s.command.request_combine(b.slot).refused(BUSY_COMBINE) { return Err(busy); }
    ok_text(format!("combining the contents of slot {} (result arrives as items + messages)", b.slot))
}

#[cfg(test)]
mod combine_1228 {
    use crate::ops::testkit::{call_wire, empty_state};
    use eqoxide_agent_protocol::call::CallStatus;
    use eqoxide_core::game_state::InvItem;

    #[tokio::test]
    async fn combine_validates_the_container_then_queues() {
        let state = empty_state();
        let command = state.command.clone();
        let r = call_wire(&state, "tradeskill.combine", Some(serde_json::json!({"slot": 5}))).await;
        assert_eq!(r.status, CallStatus::Invalid);
        let r = call_wire(&state, "tradeskill.combine", Some(serde_json::json!({"slot": 25}))).await;
        assert_eq!(r.status, CallStatus::NotFound);
        state.inventory_slots.inventory.lock().unwrap().push(InvItem { slot: 25, ..Default::default() });
        let r = call_wire(&state, "tradeskill.combine", Some(serde_json::json!({"slot": 25}))).await;
        assert_eq!(r.status, CallStatus::Conflict, "empty container");
        // slot 25 -> bag contents 271..=280
        state.inventory_slots.inventory.lock().unwrap().push(InvItem { slot: 271, ..Default::default() });
        let r = call_wire(&state, "tradeskill.combine", Some(serde_json::json!({"slot": 25}))).await;
        assert_eq!(r.status, CallStatus::Ok);
        assert_eq!(command.take_combine(), Some(25));
    }
}

/// `interact.dialogue` — click one of the NPC-dialogue choices from GET
/// `observe.dialogue`. Body is either `{"index": N}` (position in the choices list) or
/// `{"text": "..."}` (matched case-insensitively against a choice's label). Sends an
/// OP_ItemLinkClick so the server resolves the saylink and treats it as our reply to the NPC. (#120)
pub(super) async fn post_dialogue(s: OpState, b: InteractDialogue) -> OpResult {
    require_live_session(&s)?;
    // #952/#956 (agent-honesty): `index` and `text` are two ways to name ONE choice, and the
    // `if let`/`else if let` below is a precedence chain: `index` is consulted first and `text` is
    // reached only when `index` is absent, so a body carrying both always resolves to the INDEX and
    // the text is discarded with nothing in the response saying so. Measured on the pre-fix tree,
    // `{"index":0,"text":"bind"}` answered `200 clicking 'bind'` — the fixture's choice 0 happened
    // to BE "bind", which is exactly how this defect hides: the two forms agreeing is the common
    // case, and the response looks identical when they do not. A saylink click is a reply to an NPC;
    // the wrong one advances the wrong dialogue.
    //
    // Deliberately BEFORE the empty-roster 409: with both forms sent the request is malformed
    // whether or not choices exist, and `409 no dialogue choices available` would point an agent at
    // the NPC when the thing to fix is its own body. Destructured exhaustively (no `..`).
    let InteractDialogue { index, text } = &b;
    if let Some(msg) = crate::ops::exclusive::conflicting_forms(
        "dialogue choice", &[("index", index.is_some()), ("text", text.is_some())],
    ) {
        return invalid(msg);
    }
    let choices = s.interact.dialogue.lock().unwrap().clone();
    if choices.is_empty() {
        return conflict("no dialogue choices available");
    }
    let chosen = if let Some(i) = b.index {
        choices.get(i as usize).cloned()
    } else if let Some(t) = &b.text {
        choices.iter().find(|c| c.text.eq_ignore_ascii_case(t.trim())).cloned()
    } else {
        return invalid("provide {\"index\":N} or {\"text\":\"...\"}");
    };
    match chosen {
        Some(c) => {
            let label = c.text.clone();
            if let Some(busy) = s.command.request_dialogue_click(c).refused(BUSY_DIALOGUE) { return Err(busy); }
            tracing::info!("dialogue: queued click {:?}", label);
            ok_text(format!("clicking '{}'", label))
        }
        None => not_found("no matching dialogue choice"),
    }
}

/// `interact.hail` — say "Hail, <name>" so a nearby NPC fires its hail/quest script.
/// Body: {"name":"Guard Phaeton"} (fuzzy) or {} to hail the nearest NPC. Both picks prefer a
/// targetable spawn; a hail that names only an untargetable one is queued and refused by the net
/// thread as `hail_untargetable`, which says why instead of "no NPC matching".
/// The NPC must be within ~200 units (server-enforced say range).
pub(super) async fn post_hail(s: OpState, args: InteractHail) -> OpResult {
    require_live_session(&s)?;
    let requested = args.name;
    let positions = s.world.entity_positions();

    let resolved: Option<String> = if let Some(name) = &requested {
        // Exact (clean) match first, then fuzzy substring.
        let nl = name.to_lowercase();
        let untargetable = s.world.entity_untargetable();
        let is_untargetable = |k: &str| untargetable.get(k).copied().unwrap_or(false);
        let pick = |only_targetable: bool| {
            let usable = |k: &&String| !only_targetable || !is_untargetable(k);
            positions.keys().filter(usable)
                .find(|k| clean_entity_name(k).to_lowercase() == nl)
                .or_else(|| positions.keys().filter(usable).find(|k| k.to_lowercase().contains(&nl)))
                .cloned()
        };
        pick(true).or_else(|| pick(false))
    } else {
        // Nearest NPC to the player, measured from the server-reported player position (both it
        // and the entity table are (server_x, server_y, z)) — never the camera, whose focus is a
        // rendering input (#1002). Unknown position → refuse rather than measure from the origin.
        let Some((px, py, _)) = s.player_pos() else {
            return conflict(PLAYER_POS_UNKNOWN.to_string());
        };
        let untargetable = s.world.entity_untargetable();
        positions.iter()
            .filter(|(k, _)| !k.contains("zone_controller"))
            .filter(|(k, _)| !untargetable.get(*k).copied().unwrap_or(false))
            .map(|(k, &(ex, ny, _))| {
                let de = ex - px;
                let dn = ny - py;
                (k.clone(), de * de + dn * dn)
            })
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(k, _)| k)
    };

    match resolved {
        Some(key) => {
            let display_name = clean_entity_name(&key);
            // Resolve the NPC's spawn_id so the net thread can target it before saying — the
            // server only fires EVENT_SAY on the player's current target (#130).
            let spawn_id = s.world.entity_ids().get(&key).copied();
            if let Some(busy) = s.command.request_hail(display_name.clone(), spawn_id).refused(BUSY_HAIL) { return Err(busy); }
            tracing::info!("hail: queued hail to {:?} (spawn_id={:?})", display_name, spawn_id);
            ok_text(format!("hailing {}", display_name))
        }
        None => {
            let msg = match &requested {
                Some(n) => format!("No NPC matching {:?}", n),
                None => "No NPCs known to hail".to_string(),
            };
            not_found(msg)
        }
    }
}

/// `interact.say` {"text":"..."} — say arbitrary text on the Say channel. Used for quest
/// keyword follow-ups (e.g. say "shipment" after an NPC mentions [shipment]).
pub(super) async fn post_say(s: OpState, InteractSay { text }: InteractSay) -> OpResult {
    require_live_session(&s)?;
    if text.trim().is_empty() {
        return invalid("empty text");
    }
    if let Some(busy) = s.command.request_say(text.clone()).refused(BUSY_SAY) { return Err(busy); }
    tracing::info!("say: queued {:?}", text);
    ok_text(format!("saying {}", text))
}

/// A spawn is a corpse (the only class this endpoint is allowed to queue — eqoxide#346: a live mob
/// or a nonexistent spawn must never be silently "looted") if EITHER its entity-list key names one,
/// or the `entity_dead` roster already says so.
///
/// #1117 follow-up: the server does not rename a corpse (e.g. `a_rat00` → `a_rat00's corpse`) in
/// the same instant it dies — `apply_death` sets `entity_dead[key] = true` when the death packet
/// lands, but the rename is a separate, later spawn update. In that window the name-substring check
/// alone answered false for an entity that unambiguously IS already a corpse, so `{"id":N}` and
/// `{"name":"..."}` 404'd with "not a corpse" / "no corpse matching" for a kill the caller had just
/// landed. `entity_dead` closes that window: it is published atomically alongside `entity_ids` and
/// `entity_positions` (`WorldSlots::publish_entities`, #1117), so by the time a spawn is resolvable
/// through either of those maps its `dead` entry is already correct — no separate race to model here,
/// same reasoning as `NameMatch.dead`'s doc in `name_match.rs`. This only WIDENS what counts as a
/// corpse; it can never turn a live mob into one, so #346's invariant still holds.
fn is_corpse_key(key: &str, dead: &RosterReadGuard<'_, bool>) -> bool {
    key.to_lowercase().contains("corpse") || dead.get(key).copied().unwrap_or(false)
}

fn queue_loot(s: &OpState, name: String, id: u32) -> OpResult {
    if let Some(busy) = s.command.request_loot(id).refused(BUSY_LOOT) { return Err(busy); }
    tracing::info!("loot: queued corpse {:?} (spawn_id={})", name, id);
    ok_text(format!("looting {} (spawn_id={})", clean_entity_name(&name), id))
}

/// `interact.loot` — open a corpse and take all its items, reusing the auto-loot machinery
/// (OP_LootRequest → echo each OP_LootItem → OP_EndLootRequest). Must be near the corpse; looted
/// items land in inventory (see `observe.inventory`). Body: {"id":N} for a specific corpse
/// spawn id, {"name":"..."} to fuzzy-match a corpse name, or {} for the nearest corpse.
///
/// Every path (id / name / nearest) is restricted to entities that ARE a corpse — eqoxide#346 found
/// that the explicit `id`/`name` paths had NO such check, so an unknown id defaulted to
/// `format!("spawn {}", id)` and a 200, and a name like "rat" could match a live `a_rat01` standing
/// next to `a_rat00's corpse`. A nonexistent id or a name matching no corpse is 404; a name matching
/// more than one corpse is 409 (ambiguous) rather than silently picking one. "Is a corpse" is
/// `is_corpse_key`'s OR of the name-substring check and the `entity_dead` roster (#1117 follow-up) —
/// see its doc for why the roster check is needed alongside the name.
pub(super) async fn post_loot(s: OpState, b: InteractLoot) -> OpResult {
    require_live_session(&s)?;
    // #952/#956 (agent-honesty): `id` and `name` are two ways to name ONE corpse, and the id branch
    // below `return`s before the name branch is ever reached — `{"id":7,"name":"a_rat00"}` used to
    // answer `200 looting <the id's corpse>` even when the name pointed at a different corpse
    // entirely, with nothing in the response saying the name had been discarded. Refused, because a
    // wrong corpse is a wrong loot session. Destructured exhaustively (no `..`).
    let InteractLoot { id, name } = &b;
    if let Some(msg) = crate::ops::exclusive::conflicting_forms(
        "corpse selection", &[("id", id.is_some()), ("name", name.is_some())],
    ) {
        return invalid(msg);
    }
    if let Some(id) = b.id {
        let ids = s.world.entity_ids();
        let found = ids.iter().find(|(_, &v)| v == id).map(|(k, _)| k.clone());
        drop(ids);
        let dead = s.world.entity_dead();
        return match found {
            Some(key) if is_corpse_key(&key, &dead) => queue_loot(&s, key, id),
            Some(key) => not_found(format!("spawn_id {} is not a corpse ({})", id, clean_entity_name(&key))),
            None => not_found(format!("no spawn with id {}", id)),
        };
    }
    if let Some(name) = &b.name {
        let ids = s.world.entity_ids();
        let dead = s.world.entity_dead();
        let nl = name.to_lowercase();
        let matches: Vec<(String, u32)> = ids.iter()
            .filter(|(k, _)| is_corpse_key(k, &dead)
                && (k.to_lowercase().contains(&nl) || clean_entity_name(k).to_lowercase().contains(&nl)))
            .map(|(k, &v)| (k.clone(), v))
            .collect();
        drop(ids);
        drop(dead);
        return match matches.len() {
            0 => not_found(format!("no corpse matching {:?}", name)),
            1 => { let (key, id) = matches[0].clone(); queue_loot(&s, key, id) }
            n => conflict(format!("ambiguous corpse name {:?} matches {} corpses — use {{\"id\":N}}", name, n)),
        };
    }
    // Nearest corpse to the player, from the server-reported player position (#1002: not the
    // camera focus). Unknown position → refuse rather than measure from the origin.
    let Some((px, py, _)) = s.player_pos() else {
        return conflict(PLAYER_POS_UNKNOWN.to_string());
    };
    // Canonical lock order (#1117): entity_positions → entity_ids → entity_dead. Do not reverse.
    let positions = s.world.entity_positions();
    let ids = s.world.entity_ids();
    let dead = s.world.entity_dead();
    let resolved = positions.iter()
        .filter(|(k, _)| is_corpse_key(k, &dead))
        .map(|(k, &(x, y, _))| {
            let (dx, dy) = (x - px, y - py);
            (k.clone(), dx * dx + dy * dy)
        })
        .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
        .and_then(|(k, _)| ids.get(&k).map(|&id| (k, id)));
    drop(positions);
    drop(ids);
    drop(dead);
    match resolved {
        Some((name, id)) => queue_loot(&s, name, id),
        None => not_found("no corpse found to loot"),
    }
}

/// `interact.give` {"npc":"<name>","from":N} — hand inventory item in slot N to the named NPC
/// and complete an EQ quest turn-in (trade-window flow). Must be within trade range. The net thread
/// runs a multi-tick state machine: it puts the item on the cursor + sends OP_TradeRequest, waits
/// for OP_TradeRequestAck, then moves the item into the NPC trade slot + sends OP_TradeAcceptClick.
///
/// A3 Migration 2 (#448) — Command-with-result: this no longer returns a premature "queued" 200. It
/// AWAITS the real outcome (up to 8s) and reports it honestly:
///   • 200 — the turn-in was CONFIRMED: OP_FinishTrade arrived AND the item actually LEFT inventory
///     (verify-transfer, #486). Body: `{status:"given", item, npc_id}`.
///   • 409 — REFUSED before sending: a give was already in flight (singleton-in-flight). Body:
///     `{status:"refused", reason}`. No second trade was started.
///   • 202 — the outcome is UNKNOWN or the item did NOT transfer. This covers the no-ack abort, the
///     ITEM-MISMATCH case (item returned on the cursor with NO OP_FinishTrade), a lost reply, a zone
///     change mid-give, AND — the #486 fix — a give where OP_FinishTrade DID arrive but the NPC
///     REJECTED / was OUT OF RANGE, returning the item to the player (OP_FinishTrade only ends the
///     trade SESSION; it does NOT prove acceptance). The body says so explicitly. A 202 MUST NOT be
///     read as success — that is the whole honesty invariant of A3 (see `eqoxide_command::result`).
pub(super) async fn post_give(s: OpState, b: InteractGive) -> OpResult {
    require_live_session(&s)?;
    // Resolve the NPC, then DROP the entity map lock before awaiting — never hold a std Mutex across
    // an `.await`.
    let found = {
        let ids = s.world.entity_ids();
        let nl = b.npc.to_lowercase();
        ids.iter()
            .find(|(k, _)| clean_entity_name(k).to_lowercase().contains(&nl) || k.to_lowercase().contains(&nl))
            .map(|(k, &id)| (k.clone(), id))
    };
    let (key, id) = match found {
        Some(hit) => hit,
        None => return not_found(format!("no NPC matching {:?}", b.npc)),
    };

    // #347 step 1 (reject at the door): an empty `from` slot cannot be given away. The net-side
    // state machine would move nothing to the cursor and then trade whatever was already there —
    // or open an empty trade — and the caller would be told 202 "unconfirmed" at best. Checked
    // against the last published inventory (`observe.inventory`).
    let occupied = s.inventory_slots.inventory.lock().unwrap().iter().any(|i| i.slot == b.from as i32);
    if !occupied {
        return not_found(format!("no item in slot {} to give", b.from));
    }

    // Park the give with a result channel and await the TRUE outcome (park → fulfil → timeout).
    let (tx, rx) = oneshot::channel::<CommandResult<GiveOk>>();
    // #347 step 2: if the give mailbox already holds an undrained give, refuse. Before the fix
    // this OVERWROTE it — the first caller's oneshot Sender was dropped, so THAT caller fell into
    // the `_` arm and was told 202 for a give that was never sent. Now the second caller is
    // refused outright and the first give is preserved.
    if let Some(busy) = s.command.request_give_await(id, b.from, tx)
        .refused_status(BUSY_GIVE) { return Err(busy); }
    tracing::info!("give: awaited give queued — npc {:?} (spawn_id={}) from_slot={}", key, id, b.from);

    match tokio::time::timeout(Duration::from_secs(GIVE_OP_TIMEOUT_SECS), rx).await {
        // A REAL OP_FinishTrade landed — the NPC accepted the item.
        Ok(Ok(CommandResult::Resolved(GiveOk { npc_id, item_name }))) => ok(Receipt::Given { request_id: None, item: item_name, npc_id }),
        // A pre-send rejection: another give was already in flight (singleton-in-flight).
        Ok(Ok(CommandResult::Refused(reason))) => Err(OpError::Conflict(Refused::new(reason).into())),
        // Unconfirmed, channel closed (Sender dropped — disconnect), or elapsed: the outcome is
        // genuinely UNKNOWN. The no-ack abort and the ITEM-MISMATCH case (item returned on the cursor,
        // no OP_FinishTrade) both land here. MUST NOT read as success — 202 with an explicit body.
        _ => accepted(Receipt::Unconfirmed {
            request_id: None,
            message: "give sent to the NPC, but the outcome is UNKNOWN — no OP_FinishTrade \
                      confirmation arrived. The NPC may not have accepted the item (a quest \
                      turn-in the item doesn't match returns it to you with no confirmation), \
                      the trade may have timed out, or the reply was lost. Re-check GET \
                      `observe.inventory` for the item before assuming it succeeded."
                .to_owned(),
            merchant: None,
            slot: None,
            npc: Some(clean_entity_name(&key)),
            from: Some(b.from),
        }),
    }
}

/// The 400 for an empty body — the ONLY malformed-request failure this endpoint has. #891 found the
/// `None` arm of the old `if`/`else if` serving this same text for a *name that matched nothing*,
/// which told an agent to send an argument it had just sent. A lookup miss now gets
/// [`door_lookup_miss`] instead, and these two texts never overlap again.
const DOOR_NO_ARGUMENT: &str = "provide {\"door_id\":N} or {\"name\":\"...\"}";

/// The 404 body for a door the roster does not contain (#891, agent-honesty).
///
/// `what` names what was looked for; the two call sites below render `id 250` and
/// `the name "HHCELL"` — those two forms and no other. `known` is the number of entries in
/// `interact.doors_shared`, the same list `observe.doors` serves. Phrased in the same terms
/// as the dead-net-thread refusal in `require_live_session`: it says outright that the click was
/// NOT sent, so an agent does not read the failure as "queued but unconfirmed".
///
/// **Neither body claims the roster is complete, and neither says "never" (#934 review B2).**
/// `GameState::upsert_door` inserts into a map that only zone-in clears, and
/// `ActionLoop::sync_doors` republishes after every applied packet — so a further `OP_SpawnDoor`
/// GROWS the roster, and *populated* never implies *final*. A refusal that told an agent "do not
/// retry this body, it can never resolve" would be a universal about a list that changes underneath
/// it, and a literal JSON body is not zone-scoped: an agent obeying it would cache a permanent
/// refusal of `{"door_id":250}` for the whole session. Both bodies therefore scope the refusal to
/// *the roster as it stands*, state how the roster changes, and send the caller back to
/// `observe.doors`.
///
/// **The empty-roster case is worded differently, because it is a different claim.** With no entries
/// the client cannot tell "this zone has no doors" from "this zone's doors have not landed, or have
/// landed and not yet been published, yet". Zoning empties the roster — `GameState::begin_zone_in`
/// for `gs.world.doors`, and the paired clear at the top of `gameplay::run_zone_entry_handshake` for
/// this published copy (#934 review B1) — so a zone-in in progress can read exactly like a doorless
/// zone.
///
/// **Both zone-entry paths now republish from their own drain, and the body still does not name a
/// bound on the window (#1022, superseding #1016 review B5).** `run_zone_entry_handshake` — used
/// only for re-zones, both its production call sites are inside `run_gameplay_phase` in
/// `gameplay.rs` — republishes on the same drain pass that applies a door record (#1016 review B1).
/// The very first zone-in of a session goes through `login.rs`'s own separate state machine
/// instead (`run_login_phase`), which applied `OP_SpawnDoor` via the same `apply_packet` but had no
/// access to `InteractSlots` at all and so could not publish into this roster; on THAT path the
/// empty reading could span the whole login handshake, however long that took. #1022 hands that
/// state machine the bare `DoorsShared` slot and the same per-pass publish, so it no longer can.
/// What survives on both ZONE-ENTRY paths is one drain PASS: each applies every packet it drained
/// and then publishes once at the end, so a record applied earlier in a pass is unreadable here
/// until that pass's publish. (The gameplay drain publishes after every applied packet instead, so
/// it does not carry this window — only the two zone-entry drains do.) The empty reading therefore narrows on both paths but does not close, and the
/// body below still names both causes without asserting a bound — a wall-clock bound would be a
/// figure neither this endpoint nor the publisher measures. See `docs/agent-ops.md` and
/// `observe.rs`'s `get_doors` doc for the same distinction; this is the one op-visible location
/// it also has to hold in.
///
/// Both bodies are pinned VERBATIM by `door_click_populated_miss_body_is_exactly_this` and
/// `door_click_empty_roster_body_is_exactly_this`: the strings are what this endpoint delivers, so
/// any edit to them — deletion, rewording, or an addition that wraps them — has to go through a
/// test that spells out why each clause is there.
fn door_lookup_miss(what: &str, known: usize) -> OpResult {
    let body = if known == 0 {
        format!(
            "no door matching {what}: this client's door roster is EMPTY. That does NOT establish \
             that the door does not exist — an empty roster does not distinguish a genuinely \
             doorless zone from a zone-in still in progress, whose door records may not have \
             reached this client yet, or may have arrived but not yet been published into this \
             roster, and this client cannot tell those cases apart. This click was NOT sent and \
             will not take effect. Re-list with `observe.doors`: if it is still empty once \
             the zone has finished loading, there is no door here to click."
        )
    } else {
        let doors = if known == 1 { "door" } else { "doors" };
        format!(
            "no door matching {what} among the {known} {doors} this client currently holds. This \
             click was NOT sent and will not take effect. No retry of this body can resolve against \
             the roster as it stands — but the roster is not fixed: it grows as further door \
             records arrive, and zoning empties it. Re-list with `observe.doors` and use a \
             `door_id` or `name` from there."
        )
    };
    not_found(body)
}

/// `interact.click_door` {"door_id": N}  or  {"name": "DOOR1"} (case-insensitive name match).
///
/// **Both forms are resolved against the same door roster before anything is queued** (#891). Until
/// that issue the id form did no lookup at all: it echoed the caller's number straight back as
/// `200 "clicking door 250"` even when the client held no such door — measured against both an empty
/// roster and a populated 70-door one — while the name form three lines away consulted the roster
/// correctly. A `door_id` is a `u8`, so an unvalidated wrong id does not merely address nothing; it
/// can address a *different real door*. Both forms now go through the same lookup, against one
/// snapshot of one list.
///
/// That is a check against a published snapshot, and claims no more than one: the roster is cloned
/// before `request_door_click`, so a door can in principle resolve here and be gone by the time the
/// net thread drains the click. What it does rule out is the #891 shape — answering `200` for a
/// door the client has no record of at all.
///
/// Failure modes, each with its own body so the caller can act on them differently:
///   * neither argument given → 400 [`DOOR_NO_ARGUMENT`] (the request shape is wrong)
///   * argument given, no match in the roster → 404 [`door_lookup_miss`] (the request shape is fine)
///   * the command slot is still occupied → 409 [`BUSY_DOOR`]
pub(super) async fn post_door_click(s: OpState, body: InteractClickDoor) -> OpResult {
    require_live_session(&s)?;
    // #952/#956 (agent-honesty): `door_id` and `name` are two ways to name ONE door, and the
    // `if`/`else if` below is a precedence chain — `{"door_id":7,"name":"HHCELL"}` used to answer
    // `200 clicking door 7` whether or not HHCELL *was* door 7, discarding the name silently. #891
    // already established for this endpoint that both forms must resolve against the same roster
    // before anything is queued, and that a miss must be named as a miss rather than answered `200`;
    // a discarded second form is the same failure one step earlier. Checked BEFORE the roster snapshot: the request
    // is malformed regardless of what the roster holds, so answering `404 no door matching …` first
    // would send an agent to re-list doors when the thing to fix is its own body. Destructured
    // exhaustively (no `..`).
    let InteractClickDoor { door_id, name } = &body;
    if let Some(msg) = crate::ops::exclusive::conflicting_forms(
        "door selection", &[("door_id", door_id.is_some()), ("name", name.is_some())],
    ) {
        return invalid(msg);
    }
    // Snapshot the roster ONCE so the resolution and the "N doors known" figure in any failure body
    // describe the same list — a second `lock()` could report a count the lookup never saw.
    let roster = s.interact.doors_shared.lock().unwrap().clone();
    let known = roster.len();
    let id = if let Some(want) = body.door_id {
        match roster.iter().find(|d| d.door_id == want) {
            Some(d) => d.door_id,
            None => return door_lookup_miss(&format!("id {want}"), known),
        }
    } else if let Some(name) = &body.name {
        let up = name.to_uppercase();
        match roster.iter().find(|d| d.name.to_uppercase() == up) {
            Some(d) => d.door_id,
            None => return door_lookup_miss(&format!("the name {name:?}"), known),
        }
    } else {
        return invalid(DOOR_NO_ARGUMENT);
    };
    if let Some(busy) = s.command.request_door_click(id).refused(BUSY_DOOR) { return Err(busy); }
    ok_text(format!("clicking door {}", id))
}

/// `interact.run` — switch to run mode: sends `OP_SetRunMode` (#625). See `run_mode` in the agent observation for the last-sent state
/// (a send-time intent — the opcode has no server ack, same epistemic level as sit/auto_attack).
pub(super) async fn post_run(s: OpState) -> OpResult {
    require_live_session(&s)?;
    if let Some(busy) = s.command.request_run_mode(true).refused(BUSY_RUN_MODE) { return Err(busy); }
    ok_text("run queued")
}

/// `interact.walk` — switch to walk mode: sends `OP_SetRunMode` (#625).
pub(super) async fn post_walk(s: OpState) -> OpResult {
    require_live_session(&s)?;
    if let Some(busy) = s.command.request_run_mode(false).refused(BUSY_RUN_MODE) { return Err(busy); }
    ok_text("walk queued")
}

#[cfg(test)]
mod tests {
    use crate::ops::testkit::Answer;
    use eqoxide_agent_protocol::call::CallStatus;
    use crate::ops::testkit::{call_wire, empty_state};

    /// `interact.<name>` for `/<name>` with optional JSON arguments, read as the agent socket reads them.
    async fn post(state: &crate::ops::OpState, path: &str, body: Option<&str>) -> Answer {
        let body = body.map(|b| serde_json::from_str(b).unwrap());
        call_wire(state, &format!("interact.{}", path.trim_start_matches('/')), body).await
    }

    fn seed_npc(state: &crate::ops::OpState, key: &str, id: u32, pos: (f32, f32, f32)) {
        state.world.entity_positions_mut().insert_for_test(key.to_string(), pos);
        state.world.entity_ids_mut().insert_for_test(key.to_string(), id);
    }

    /// Publish one item at a wire slot, exactly as `OP_CharInventory` decoding does, so the #347
    /// step-1 "the `from` slot holds an item" door check sees the same state a live client would.
    fn seed_item(state: &crate::ops::OpState, slot: i32, name: &str) {
        state.inventory_slots.inventory.lock().unwrap().push(eqoxide_core::game_state::InvItem {
            slot, item_id: 13073, name: name.into(), charges: 1, ..Default::default()
        });
    }

    // --- ground objects (#1229) ----

    fn seed_ground(state: &crate::ops::OpState, id: u32, object_type: u32, x: f32) {
        crate::ops::testkit::set_gs(state, |gs| {
            gs.ground_objects.insert(id, eqoxide_core::game_state::GroundObject {
                drop_id: id, name: "IT63_ACTORDEF".into(), x, object_type, ..Default::default()
            });
        });
    }

    #[tokio::test]
    async fn pickup_queues_a_near_item_and_refuses_the_rest() {
        let state = empty_state();
        seed_ground(&state, 7, 1, 5.0);
        seed_ground(&state, 8, 1, 500.0);
        seed_ground(&state, 9, 20, 1.0);
        let command = state.command.clone();
        assert_eq!(post(&state, "/pickup", Some(r#"{"id":99}"#)).await.status, CallStatus::NotFound);
        assert_eq!(post(&state, "/pickup", Some(r#"{"id":8}"#)).await.status, CallStatus::Conflict, "too far");
        assert_eq!(post(&state, "/pickup", Some(r#"{"id":9}"#)).await.status, CallStatus::Conflict, "a forge is not an item");
        assert_eq!(command.take_pickup(), None, "refused requests queue nothing");
        assert_eq!(post(&state, "/pickup", Some(r#"{"id":7}"#)).await.status, CallStatus::Ok);
        assert_eq!(command.take_pickup(), Some(7));
    }

    #[tokio::test]
    async fn drop_needs_something_on_the_cursor() {
        let state = empty_state();
        let command = state.command.clone();
        assert_eq!(post(&state, "/drop", None).await.status, CallStatus::NotFound);
        assert_eq!(command.take_drop(), None);
        seed_item(&state, 33, "Rusty Dagger");
        assert_eq!(post(&state, "/drop", None).await.status, CallStatus::Ok);
        assert!(command.take_drop().is_some());
    }

    // --- resurrection offers (#1236) ----

    fn seed_rez_offer(state: &crate::ops::OpState) {
        crate::ops::testkit::set_gs(state, |gs| {
            gs.rez_offer = Some(eqoxide_core::game_state::RezOffer {
                rezzer: "Cleric".into(), corpse: "Me's corpse".into(), spell_id: 1524,
                raw: vec![0; 236], ..Default::default()
            });
        });
    }

    #[tokio::test]
    async fn rez_with_no_offer_is_409_and_queues_nothing() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = post(&state, "/rez", Some(r#"{"accept":true}"#)).await;
        assert_eq!(resp.status, CallStatus::Conflict);
        assert_eq!(command.take_rez(), None, "an answer to no offer must not be queued");
    }

    #[tokio::test]
    async fn rez_with_offer_queues_the_answer() {
        for accept in [true, false] {
            let state = empty_state();
            seed_rez_offer(&state);
            let command = state.command.clone();
            let resp = post(&state, "/rez", Some(&format!(r#"{{"accept":{accept}}}"#))).await;
            assert_eq!(resp.status, CallStatus::Ok);
            assert_eq!(command.take_rez(), Some(accept));
        }
    }

    #[tokio::test]
    async fn rez_without_accept_is_400() {
        let state = empty_state();
        seed_rez_offer(&state);
        let command = state.command.clone();
        let resp = post(&state, "/rez", Some("{}")).await;
        assert_eq!(resp.status, CallStatus::Invalid);
        assert_eq!(command.take_rez(), None, "an answer with no verdict must not default to either");
    }

    // --- /assist, /random, /emote (#1233) ----

    #[tokio::test]
    async fn assist_uses_the_explicit_target_then_the_current_one_and_refuses_neither_1233() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = call_wire(&state, "combat.assist", Some(serde_json::json!({}))).await;
        assert_eq!(resp.status, CallStatus::Invalid, "no id and no target");
        assert_eq!(command.take_assist(), None);

        crate::ops::testkit::set_gs(&state, |gs| gs.target_id = Some(33));
        let resp = call_wire(&state, "combat.assist", Some(serde_json::json!({}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_assist(), Some(33));

        let resp = call_wire(&state, "combat.assist", Some(serde_json::json!({"target": 7}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_assist(), Some(7));
    }

    #[tokio::test]
    async fn random_defaults_takes_a_pair_and_refuses_half_a_range_1233() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = call_wire(&state, "social.random", Some(serde_json::json!({}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_random(), Some((0, 0)));

        let resp = call_wire(&state, "social.random", Some(serde_json::json!({"low": 1, "high": 6}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_random(), Some((1, 6)));

        let resp = call_wire(&state, "social.random", Some(serde_json::json!({"high": 6}))).await;
        assert_eq!(resp.status, CallStatus::Invalid);
        assert_eq!(command.take_random(), None);
    }

    #[tokio::test]
    async fn emote_queues_text_and_refuses_empty_or_oversized_1233() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = call_wire(&state, "chat.emote", Some(serde_json::json!({"text": "  waves.  "}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_emote(), Some("waves.".to_string()));

        for text in ["   ".to_string(), "x".repeat(513)] {
            let resp = call_wire(&state, "chat.emote", Some(serde_json::json!({"text": text}))).await;
            assert_eq!(resp.status, CallStatus::Invalid);
            assert_eq!(command.take_emote(), None);
        }
    }

    // --- /afk, /anon, /roleplay (#1232) ----

    #[tokio::test]
    async fn presence_validates_and_queues_1232() {
        let state = empty_state();
        let command = state.command.clone();
        for bad in [serde_json::json!({}), serde_json::json!({"anon": "loud"})] {
            let resp = call_wire(&state, "social.presence", Some(bad)).await;
            assert_eq!(resp.status, CallStatus::Invalid);
            assert_eq!(command.take_presence(), None);
        }
        let resp = call_wire(&state, "social.presence", Some(serde_json::json!({"afk": true, "anon": "anon"}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_presence(), Some((Some(true), Some(1))));

        crate::ops::testkit::set_gs(&state, |gs| gs.anon_mode = 1);
        let resp = call_wire(&state, "social.presence", Some(serde_json::json!({"anon": "roleplay"}))).await;
        assert_eq!(resp.status, CallStatus::Conflict, "roleplay needs anonymity off first");
        assert_eq!(command.take_presence(), None);
        let resp = call_wire(&state, "social.presence", Some(serde_json::json!({"anon": "off"}))).await;
        assert_eq!(resp.status, CallStatus::Ok);
    }

    // --- run/walk (#625): the toggle queues an intent for action_loop to send OP_SetRunMode ----

    #[tokio::test]
    async fn run_endpoint_queues_run_mode_true() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = post(&state, "/run", None).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_run_mode(), Some(true));
    }

    #[tokio::test]
    async fn walk_endpoint_queues_run_mode_false() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = post(&state, "/walk", None).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_run_mode(), Some(false));
    }

    // --- hail: a malformed name must not silently fall back to "nearest NPC" -------------------

    #[tokio::test]
    async fn hail_no_body_hails_nearest_npc() {
        let state = empty_state();
        know_player_at(&state, (0.0, 0.0, 0.0));
        seed_npc(&state, "Guard_Phaeton000", 5, (1.0, 1.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/hail", None).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert!(command.take_hail().is_some());
    }

    /// A docked ferry is nearer than the real NPC, yet the nearest hail must pick the NPC and
    /// never queue a hail of the untargetable boat.
    #[tokio::test]
    async fn hail_nearest_skips_an_untargetable_boat() {
        let state = empty_state();
        know_player_at(&state, (0.0, 0.0, 0.0));
        seed_npc(&state, "SirensBane000", 1, (2.0, 2.0, 0.0));
        state.world.entity_untargetable_mut().insert_for_test("SirensBane000".to_string(), true);
        seed_npc(&state, "Guard_Phaeton000", 5, (30.0, 30.0, 0.0));
        state.world.entity_untargetable_mut().insert_for_test("Guard_Phaeton000".to_string(), false);
        let command = state.command.clone();
        let resp = post(&state, "/hail", None).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_hail().map(|h| h.1), Some(Some(5)),
            "must hail the real NPC, not the nearer untargetable boat");
    }

    /// A name that matches both an untargetable boat and a real NPC hails the NPC, whichever the
    /// map happens to list first.
    #[tokio::test]
    async fn hail_by_name_prefers_a_targetable_match() {
        let state = empty_state();
        know_player_at(&state, (0.0, 0.0, 0.0));
        seed_npc(&state, "Guard_Boat000", 1, (2.0, 2.0, 0.0));
        state.world.entity_untargetable_mut().insert_for_test("Guard_Boat000".to_string(), true);
        seed_npc(&state, "Guard_Phaeton000", 5, (30.0, 30.0, 0.0));
        state.world.entity_untargetable_mut().insert_for_test("Guard_Phaeton000".to_string(), false);
        let command = state.command.clone();
        for _ in 0..8 {
            let resp = post(&state, "/hail", Some(r#"{"name":"guard"}"#)).await;
            assert_eq!(resp.status, CallStatus::Ok);
            assert_eq!(command.take_hail().map(|h| h.1), Some(Some(5)));
        }
    }

    /// A name that matches only an untargetable boat is still queued, so the net thread answers
    /// with the reason.
    #[tokio::test]
    async fn hail_by_name_of_only_an_untargetable_boat_is_still_queued() {
        let state = empty_state();
        know_player_at(&state, (0.0, 0.0, 0.0));
        seed_npc(&state, "SirensBane000", 1, (2.0, 2.0, 0.0));
        state.world.entity_untargetable_mut().insert_for_test("SirensBane000".to_string(), true);
        let command = state.command.clone();
        let resp = post(&state, "/hail", Some(r#"{"name":"SirensBane"}"#)).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_hail().map(|h| h.1), Some(Some(1)));
    }

    /// With only an untargetable boat known, there is no NPC to hail.
    #[tokio::test]
    async fn hail_nearest_with_only_an_untargetable_boat_is_404() {
        let state = empty_state();
        know_player_at(&state, (0.0, 0.0, 0.0));
        seed_npc(&state, "SirensBane000", 1, (2.0, 2.0, 0.0));
        state.world.entity_untargetable_mut().insert_for_test("SirensBane000".to_string(), true);
        let command = state.command.clone();
        let resp = post(&state, "/hail", None).await;
        assert_eq!(resp.status, CallStatus::NotFound);
        assert!(command.take_hail().is_none());
    }

    /// Publish a server-confirmed player position, the way the net thread does on the first
    /// position packet.
    fn know_player_at(state: &crate::ops::OpState, pos: (f32, f32, f32)) {
        crate::ops::testkit::set_gs(state, |gs| {
            gs.player_x = pos.0; gs.player_y = pos.1; gs.player_z = pos.2;
            gs.player_pos_known = true;
        });
    }

    /// #1002: "nearest" is measured from the player's server position, NOT the camera focus. The
    /// camera snapshot is left at its fixture focus (the origin) while the player stands far away;
    /// the NPC next to the player must win over the one next to the camera focus.
    #[tokio::test]
    async fn hail_nearest_is_measured_from_the_player_not_the_camera_1002() {
        let state = empty_state();
        know_player_at(&state, (500.0, 500.0, 0.0));
        seed_npc(&state, "Near_Camera000", 1, (1.0, 1.0, 0.0));
        seed_npc(&state, "Near_Player000", 2, (501.0, 501.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/hail", None).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_hail().map(|h| h.1), Some(Some(2)),
            "must hail the NPC next to the player, not the one next to the camera focus");
    }

    /// #1002: with no server-confirmed position there is no honest "nearest" — refuse, queue nothing.
    #[tokio::test]
    async fn hail_nearest_with_unknown_player_position_is_409_1002() {
        let state = empty_state();
        seed_npc(&state, "Guard_Phaeton000", 5, (1.0, 1.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/hail", None).await;
        assert_eq!(resp.status, CallStatus::Conflict);
        assert!(command.take_hail().is_none(), "a refused hail must not be queued");
    }

    #[tokio::test]
    async fn loot_nearest_with_unknown_player_position_is_409_1002() {
        let state = empty_state();
        seed_npc(&state, "a_rat000's corpse", 9, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", None).await;
        assert_eq!(resp.status, CallStatus::Conflict);
        assert_eq!(command.take_loot(), None, "a refused loot must not be queued");
    }

    #[tokio::test]
    async fn hail_malformed_name_is_400_and_does_not_hail_nearest() {
        let state = empty_state();
        seed_npc(&state, "Guard_Phaeton000", 5, (1.0, 1.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/hail", Some(r#"{"name":5}"#)).await;
        assert_eq!(resp.status, CallStatus::Invalid);
        assert!(command.take_hail().is_none(),
            "a malformed name must not silently fall through to hailing the nearest NPC");
    }

    /// eqoxide#341: a typo'd key ("nmae" instead of "name") must 400 — not be silently ignored by
    /// serde (leaving `name` at its default `None`) and fall through to hailing the nearest NPC.
    #[tokio::test]
    async fn hail_unknown_key_is_400_and_does_not_hail_nearest() {
        let state = empty_state();
        seed_npc(&state, "Guard_Phaeton000", 5, (1.0, 1.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/hail", Some(r#"{"nmae":"Guard"}"#)).await;
        assert_eq!(resp.status, CallStatus::Invalid);
        assert!(command.take_hail().is_none(),
            "a typo'd key must not silently fall through to hailing the nearest NPC");
    }

    // --- loot: a malformed id must not silently fall back to "nearest corpse" ------------------

    #[tokio::test]
    async fn loot_no_body_loots_nearest_corpse() {
        let state = empty_state();
        know_player_at(&state, (0.0, 0.0, 0.0));
        seed_npc(&state, "a_rat000's corpse", 9, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", None).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_loot(), Some(9));
    }

    #[tokio::test]
    async fn loot_malformed_id_is_400_and_does_not_loot_nearest() {
        let state = empty_state();
        seed_npc(&state, "a_rat000's corpse", 9, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"id":"not-a-number"}"#)).await;
        assert_eq!(resp.status, CallStatus::Invalid);
        assert!(command.take_loot().is_none(),
            "a malformed id must not silently fall through to looting the nearest corpse");
    }

    /// eqoxide#341: a typo'd key ("idd" instead of "id") must 400 — not be silently ignored by serde
    /// (leaving `id` at its default `None`) and fall through to looting the nearest corpse.
    #[tokio::test]
    async fn loot_unknown_key_is_400_and_does_not_loot_nearest() {
        let state = empty_state();
        seed_npc(&state, "a_rat000's corpse", 9, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"idd":9}"#)).await;
        assert_eq!(resp.status, CallStatus::Invalid);
        assert!(command.take_loot().is_none(),
            "a typo'd key must not silently fall through to looting the nearest corpse");
    }

    // --- loot: eqoxide#346 — every path must be restricted to an actual corpse -----------------
    //
    // Baseline on `main` before this fix: {"id":999999} (no such spawn) returned 200
    // "looting spawn 999999", and {"name":"<a live mob>"} happily queued that live mob for
    // looting because the id/name paths never checked `.contains("corpse")` (only the
    // zero-body "nearest corpse" path did).

    #[tokio::test]
    async fn loot_nonexistent_id_is_404_not_200() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"id":999999}"#)).await;
        assert_eq!(resp.status, CallStatus::NotFound);
        assert!(command.take_loot().is_none());
    }

    #[tokio::test]
    async fn loot_live_mob_id_is_404_not_a_corpse() {
        let state = empty_state();
        // A live mob (non-corpse key) standing near a corpse.
        seed_npc(&state, "a_rat01", 11, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"id":11}"#)).await;
        assert_eq!(resp.status, CallStatus::NotFound,
            "an id that resolves to a live mob (not a corpse) must never be queued for looting");
        assert!(command.take_loot().is_none());
    }

    #[tokio::test]
    async fn loot_live_mob_name_is_404_not_a_corpse() {
        let state = empty_state();
        seed_npc(&state, "a_rat01", 11, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"name":"a_rat01"}"#)).await;
        assert_eq!(resp.status, CallStatus::NotFound,
            "a name that only matches a live mob (not a corpse) must never be queued for looting");
        assert!(command.take_loot().is_none());
    }

    #[tokio::test]
    async fn loot_ambiguous_name_is_409_not_a_silent_pick() {
        let state = empty_state();
        seed_npc(&state, "a_rat000's corpse", 9, (2.0, 2.0, 0.0));
        seed_npc(&state, "a_rat001's corpse", 10, (3.0, 3.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"name":"rat"}"#)).await;
        assert_eq!(resp.status, CallStatus::Conflict,
            "a name matching multiple corpses must be reported as ambiguous, not silently resolved");
        assert!(command.take_loot().is_none());
    }

    #[tokio::test]
    async fn loot_id_matching_a_corpse_still_works() {
        let state = empty_state();
        seed_npc(&state, "a_rat000's corpse", 9, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"id":9}"#)).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_loot(), Some(9));
    }

    #[tokio::test]
    async fn loot_unambiguous_name_matching_a_corpse_still_works() {
        let state = empty_state();
        seed_npc(&state, "a_rat000's corpse", 9, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"name":"a_rat000"}"#)).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_loot(), Some(9));
    }

    // ── #1117 follow-up: `entity_dead` closes the corpse-rename race — a freshly-dead spawn whose
    // key the server has not yet renamed to "...'s corpse" must still be lootable, by id, by name,
    // and as the nearest corpse. Mutation check: revert `is_corpse_key` to the bare
    // `key.to_lowercase().contains("corpse")` (drop the `|| dead.get(...)` half) and each of the
    // three tests below goes RED (404/"no corpse found" instead of 200).

    /// `seed_npc` alone leaves the key un-renamed (no "corpse" substring); this also marks it dead
    /// in the roster the way `apply_death` does, ahead of the server's rename.
    fn seed_freshly_dead_npc(state: &crate::ops::OpState, key: &str, id: u32, pos: (f32, f32, f32)) {
        seed_npc(state, key, id, pos);
        state.world.entity_dead_mut().insert_for_test(key.to_string(), true);
    }

    #[tokio::test]
    async fn loot_id_matching_a_freshly_dead_unrenamed_spawn_still_works_1117() {
        let state = empty_state();
        seed_freshly_dead_npc(&state, "a_rat00", 9, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"id":9}"#)).await;
        assert_eq!(resp.status, CallStatus::Ok,
            "a spawn the entity_dead roster already says is dead must be lootable even before its \
             key is renamed to \"...'s corpse\"");
        assert_eq!(command.take_loot(), Some(9));
    }

    #[tokio::test]
    async fn loot_name_matching_a_freshly_dead_unrenamed_spawn_still_works_1117() {
        let state = empty_state();
        seed_freshly_dead_npc(&state, "a_rat00", 9, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"name":"a_rat00"}"#)).await;
        assert_eq!(resp.status, CallStatus::Ok,
            "a spawn the entity_dead roster already says is dead must resolve by name even before \
             its key is renamed to \"...'s corpse\"");
        assert_eq!(command.take_loot(), Some(9));
    }

    #[tokio::test]
    async fn loot_no_body_loots_a_freshly_dead_unrenamed_nearest_spawn_1117() {
        let state = empty_state();
        know_player_at(&state, (0.0, 0.0, 0.0));
        seed_freshly_dead_npc(&state, "a_rat00", 9, (2.0, 2.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/loot", None).await;
        assert_eq!(resp.status, CallStatus::Ok,
            "the nearest-corpse fallback must also see a freshly-dead, not-yet-renamed spawn");
        assert_eq!(command.take_loot(), Some(9));
    }

    /// The other half of the mutation check: a LIVE mob (not renamed, `entity_dead` absent or
    /// false) must still 404 — `entity_dead` widens what counts as a corpse, it must never narrow
    /// #346's "never loot something that isn't a corpse" guarantee.
    #[tokio::test]
    async fn loot_id_matching_a_live_mob_with_no_dead_entry_is_still_404_1117() {
        let state = empty_state();
        seed_npc(&state, "a_rat01", 11, (2.0, 2.0, 0.0)); // no entity_dead entry at all
        let command = state.command.clone();
        let resp = post(&state, "/loot", Some(r#"{"id":11}"#)).await;
        assert_eq!(resp.status, CallStatus::NotFound,
            "an id with neither a corpse-named key nor a true entity_dead entry must never be \
             queued for looting");
        assert!(command.take_loot().is_none());
    }

    // ── A3 Migration 2 (#448): `interact.give` reports the TRUE outcome, not a queued 200 ──

    use eqoxide_command::{CommandResult, GiveOk};

    /// A give to a nonexistent NPC 404s before parking anything.
    #[tokio::test]
    async fn give_unknown_npc_is_404() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = post(&state, "/give", Some(r#"{"npc":"Nobody","from":23}"#)).await;
        assert_eq!(resp.status, CallStatus::NotFound);
        assert!(command.take_give_await().is_none(), "a 404 must not park a give");
    }

    /// #347 step 1: giving FROM a slot the published inventory says is empty cannot work — the
    /// net-side state machine has nothing to put on the cursor. Refused at the door with a 404
    /// rather than parked and answered with a vague 202 eight seconds later.
    #[tokio::test]
    async fn give_from_an_empty_slot_is_404_and_parks_nothing() {
        let state = empty_state();
        seed_npc(&state, "Priest_of_Mischief000", 11, (1.0, 1.0, 0.0));
        let command = state.command.clone();
        let resp = post(&state, "/give", Some(r#"{"npc":"Mischief","from":23}"#)).await;
        assert_eq!(resp.status, CallStatus::NotFound);
        assert!(command.take_give_await().is_none(), "a 404 must not park a give");
    }

    /// #347 step 2 on an AWAITED command. Before the fix the second give overwrote the first, which
    /// DROPPED the first caller's oneshot Sender — so caller #1 fell into the `_` arm and was told
    /// `202 unconfirmed` for a give that was never sent at all. Now caller #2 is refused with a 409
    /// and caller #1's parked Sender is still live.
    #[tokio::test]
    async fn a_second_give_before_the_drain_is_409_and_the_first_sender_survives() {
        let state = empty_state();
        seed_npc(&state, "Priest_of_Mischief000", 11, (1.0, 1.0, 0.0));
        seed_item(&state, 23, "Bone Chips");
        seed_item(&state, 24, "Rat Ears");
        let command = state.command.clone();

        // Caller #1 parks and then blocks on its 8s await, so run it as a task.
        let state1 = state.clone();
        let mut first = tokio::spawn(async move {
            post(&state1, "/give", Some(r#"{"npc":"Mischief","from":23}"#)).await
        });

        // Wait until #1's Sender is actually parked, racing its JoinHandle (#717 pattern) so an
        // early return fails loudly instead of spinning forever. Peek WITHOUT draining: `take_*`
        // would empty the slot and destroy the very precondition under test, so poll the slot's
        // occupancy through the public `*_pending` predicate instead.
        tokio::select! {
            _ = async { while !command.give_await_pending() { tokio::task::yield_now().await; } } => {}
            res = &mut first => panic!(
                "expected /give to park a Sender, but the handler returned early with status {:?}",
                res.expect("handler task panicked").status),
        }

        let second = post(&state, "/give", Some(r#"{"npc":"Mischief","from":24}"#)).await;
        assert_eq!(second.status, CallStatus::Conflict,
            "the second give must be refused, not overwrite the first");

        // The FIRST give — slot 23, not 24 — is what the net thread drains, and its Sender still
        // reaches its caller.
        let (npc_id, from_slot, tx) = command.take_give_await().expect("the first give must survive");
        assert_eq!((npc_id, from_slot), (11, 23));
        tx.send(CommandResult::Resolved(GiveOk { npc_id: 11, item_name: "Bone Chips".into() })).unwrap();
        let resp = first.await.unwrap();
        assert_eq!(resp.status, CallStatus::Ok,
            "caller #1 must get its real receipt, not a 202 for a give that never happened");
    }

    /// SUCCESS: the server confirms the turn-in (OP_FinishTrade, delivered here as `Resolved`) → 200
    /// with the honest receipt body (item/npc_id).
    #[tokio::test]
    async fn give_confirmed_is_200_with_the_receipt() {
        let state = empty_state();
        seed_npc(&state, "Priest_of_Mischief000", 11, (1.0, 1.0, 0.0));
        seed_item(&state, 23, "Bone Chips");
        let command = state.command.clone();
        let mut task = tokio::spawn(async move {
            post(&state, "/give", Some(r#"{"npc":"Mischief","from":23}"#)).await
        });
        // Wait for the handler to park its Sender, then deliver the confirmed receipt.
        //
        // #717: race the poll against the handler's own JoinHandle (the pattern #710 established
        // in observe.rs, also applied to the merchant/buy, /open, and /cast tests). A naive
        // unbounded poll loop here would hang forever, not fail, if a change made the handler
        // return early without ever parking `give_await`.
        let (npc_id, from_slot, tx) = tokio::select! {
            p = async {
                loop {
                    if let Some(p) = command.take_give_await() { return p; }
                    tokio::task::yield_now().await;
                }
            } => p,
            res = &mut task => {
                let resp = res.expect("handler task panicked");
                panic!(
                    "expected /give to reach the give-await hand-off, but the handler returned \
                     early with status {:?} instead", resp.status
                );
            }
        };
        assert_eq!((npc_id, from_slot), (11, 23));
        tx.send(CommandResult::Resolved(GiveOk { npc_id: 11, item_name: "Bone Chips".into() })).unwrap();

        let resp = task.await.unwrap();
        assert_eq!(resp.status, CallStatus::Ok);
        let v = resp.body;
        assert_eq!(v["status"], "given");
        assert_eq!(v["item"], "Bone Chips");
        assert_eq!(v["npc_id"], 11);
    }

    /// REFUSAL: a give already in flight (singleton-in-flight, delivered as `Refused`) → 409.
    #[tokio::test]
    async fn give_refused_is_409() {
        let state = empty_state();
        seed_npc(&state, "Priest_of_Mischief000", 11, (1.0, 1.0, 0.0));
        seed_item(&state, 23, "Bone Chips");
        let command = state.command.clone();
        let mut task = tokio::spawn(async move {
            post(&state, "/give", Some(r#"{"npc":"Mischief","from":23}"#)).await
        });
        // #717: see the identical comment on `give_confirmed_is_200_with_the_receipt` above.
        let (_n, _s, tx) = tokio::select! {
            p = async {
                loop {
                    if let Some(p) = command.take_give_await() { return p; }
                    tokio::task::yield_now().await;
                }
            } => p,
            res = &mut task => {
                let resp = res.expect("handler task panicked");
                panic!(
                    "expected /give to reach the give-await hand-off, but the handler returned \
                     early with status {:?} instead", resp.status
                );
            }
        };
        tx.send(CommandResult::Refused("a give is already in flight; retry".into())).unwrap();

        let resp = task.await.unwrap();
        assert_eq!(resp.status, CallStatus::Conflict);
        let v = resp.body;
        assert_eq!(v["status"], "refused");
    }

    /// NO-CONFIRMATION SILENCE — THE HONESTY PROOF at the op boundary. Nothing ever fires the parked
    /// Sender (the net-side `tick_give` verdict is exercised in the action_loop tests); here the 8s
    /// timeout elapses in virtual time (`start_paused`) → **202**, NOT 200. The body must say the
    /// outcome is UNKNOWN. The Sender is HELD (not dropped) across the wait, so this exercises the
    /// genuine ELAPSED branch, not a channel-closed shortcut.
    #[tokio::test(start_paused = true)]
    async fn give_with_no_confirmation_is_202_unknown_never_success() {
        let state = empty_state();
        seed_npc(&state, "Priest_of_Mischief000", 11, (1.0, 1.0, 0.0));
        seed_item(&state, 23, "Bone Chips");
        let command = state.command.clone();
        let mut task = tokio::spawn(async move {
            post(&state, "/give", Some(r#"{"npc":"Mischief","from":23}"#)).await
        });
        // Take the parked Sender and HOLD it — the server's silence, faithfully modelled.
        //
        // #717: race against the handler's own JoinHandle — see `buy_with_no_server_reply_is_202_
        // unknown_never_success` in merchant.rs for why a naive loop here is a pure, unrecoverable
        // spin with `task.await` never reached.
        let held = tokio::select! {
            p = async {
                loop {
                    if let Some(p) = command.take_give_await() { return p; }
                    tokio::task::yield_now().await;
                }
            } => p,
            res = &mut task => {
                let resp = res.expect("handler task panicked");
                panic!(
                    "expected /give to reach the give-await hand-off and park a Sender, but the \
                     handler returned early with status {:?} instead", resp.status
                );
            }
        };

        let resp = task.await.unwrap(); // 8s timeout elapses in virtual time
        assert_ne!(resp.status, CallStatus::Ok,
            "a give with no OP_FinishTrade MUST NOT be reported as success — the A3 invariant");
        assert_eq!(resp.status, CallStatus::Accepted);
        let v = resp.body;
        assert_eq!(v["status"], "unconfirmed");
        let msg = v["message"].as_str().unwrap();
        assert!(msg.contains("UNKNOWN"), "the body must state the outcome is unknown");
        drop(held);
    }

    // ── #891: click_door resolves BOTH forms against the roster, and names a miss as a miss ──────
    //
    // Baseline on `main` before this fix, measured live by the reporter against a 70-door roster
    // that did not contain ids 28/45/250:
    //     POST /click_door {"door_id":250}            → 200  clicking door 250
    //     POST /click_door {"name":"NO_SUCH_DOOR_XYZ"} → 400  provide {"door_id":N} or {"name":"..."}
    // The id form invented a success; the name form blamed the caller for omitting an argument it
    // had supplied. `door_id` is a `u8`, so an unchecked id can even name a DIFFERENT real door.

    /// Publish one door exactly as `ActionLoop::sync_doors` does, so these tests see the same
    /// roster `observe.doors` serves.
    fn seed_door(state: &crate::ops::OpState, door_id: u8, name: &str) {
        state.interact.doors_shared.lock().unwrap().push(eqoxide_ipc::DoorView {
            door_id, name: name.into(),
            x: 0.0, y: 0.0, z: 0.0, heading: 0.0, opentype: 58, is_open: false,
        });
    }

    async fn body_of(resp: Answer) -> String {
        resp.body.as_str().expect("a plain-text reply").to_string()
    }

    /// THE HONESTY PROOF for the id form: an id absent from a POPULATED roster must never be
    /// reported as an action in progress, and must never be queued.
    #[tokio::test]
    async fn door_click_unknown_id_with_a_populated_roster_is_404_never_200() {
        let state = empty_state();
        seed_door(&state, 6, "HHCELL");
        seed_door(&state, 7, "HHDOOR");
        let command = state.command.clone();
        let resp = post(&state, "/click_door", Some(r#"{"door_id":250}"#)).await;
        assert_ne!(resp.status, CallStatus::Ok,
            "an id the client has no record of MUST NOT be answered as success — #891");
        assert_eq!(resp.status, CallStatus::NotFound);
        assert!(command.take_door_click().is_none(),
            "a 404 must not queue a door click");
        let body = body_of(resp).await;
        assert!(body.contains("250"), "the body must name the id that missed: {body:?}");
        assert!(body.contains("2 doors"),
            "the body must name how many doors the client does hold: {body:?}");
        assert!(body.contains("NOT sent"),
            "the body must say outright that the click was not sent: {body:?}");
        assert!(!body.contains("clicking door"),
            "the body must not read as an action in progress: {body:?}");
    }

    /// The same id form against an EMPTY roster. Still a 404 and still unqueued — but the body must
    /// NOT assert the door does not exist, because with no separate "doors have arrived" observable
    /// the client cannot tell a doorless zone from one whose door records have not landed yet, OR
    /// from one whose door records landed and were applied to game state but are not yet published
    /// into this roster — still possible within any single drain pass on EITHER zone-entry path
    /// (#1022), because each applies every packet it drained before publishing once at the end of
    /// the pass. It is no longer possible for a whole login handshake (the #1016 review B5 case).
    #[tokio::test]
    async fn door_click_unknown_id_with_an_empty_roster_says_the_roster_is_empty() {
        let state = empty_state();
        let command = state.command.clone();
        let resp = post(&state, "/click_door", Some(r#"{"door_id":250}"#)).await;
        assert_ne!(resp.status, CallStatus::Ok, "#891: no invented success on an empty roster");
        assert_eq!(resp.status, CallStatus::NotFound);
        assert!(command.take_door_click().is_none());
        let body = body_of(resp).await;
        assert!(body.contains("EMPTY"),
            "the empty-roster body must say the roster is empty, not merely 'no such door': {body:?}");
        assert!(body.contains("reached this client yet"),
            "the empty-roster body must disclose that doors not yet arrived look identical to no \
             doors: {body:?}");
        assert!(body.contains("not yet been published"),
            "the empty-roster body must ALSO disclose that a door already arrived but not yet \
             published looks identical to no doors — the #937 shape, bounded since #1022 to a \
             single drain pass on both zone-entry paths but not eliminated: {body:?}");
        assert!(body.contains("NOT sent"), "{body:?}");
    }

    /// THE HONESTY PROOF for the name form: a name that matches nothing is a LOOKUP MISS, and must
    /// not be reported with the malformed-request text that asks for the argument just supplied.
    #[tokio::test]
    async fn door_click_name_miss_is_404_not_the_missing_argument_message() {
        let state = empty_state();
        seed_door(&state, 6, "HHCELL");
        seed_door(&state, 7, "HHDOOR");
        let command = state.command.clone();
        let resp = post(&state, "/click_door", Some(r#"{"name":"NO_SUCH_DOOR_XYZ"}"#)).await;
        assert_eq!(resp.status, CallStatus::NotFound,
            "a name that matched nothing is a lookup miss, not a malformed request — #891");
        assert!(command.take_door_click().is_none());
        let body = body_of(resp).await;
        assert!(!body.contains("provide {\"door_id\""),
            "a supplied name must never be answered by asking for an argument the caller sent: \
             {body:?}");
        assert!(body.contains("NO_SUCH_DOOR_XYZ"),
            "the body must name what missed: {body:?}");
        assert!(body.contains("2 doors"),
            "the body must name the roster size: {body:?}");
    }

    /// The two failure bodies must be DISTINGUISHABLE — a caller has to be able to tell "you sent
    /// the wrong shape" from "there is no such door" without guessing.
    #[tokio::test]
    async fn door_click_no_argument_and_lookup_miss_do_not_share_a_message() {
        let state = empty_state();
        seed_door(&state, 6, "HHCELL");
        let command = state.command.clone();

        let empty = post(&state, "/click_door", Some(r#"{}"#)).await;
        assert_eq!(empty.status, CallStatus::Invalid,
            "an empty body really IS a malformed request — that 400 stays");
        let empty_body = body_of(empty).await;

        let miss = post(&state, "/click_door", Some(r#"{"name":"NO_SUCH_DOOR_XYZ"}"#)).await;
        let miss_body = body_of(miss).await;

        assert_ne!(empty_body, miss_body,
            "#891: two distinct failures must not share one message");
        assert!(command.take_door_click().is_none(), "neither failure may queue a click");
    }

    /// The lookups themselves still work — the fix rejects misses, it does not reject everything.
    #[tokio::test]
    async fn door_click_known_id_still_queues() {
        let state = empty_state();
        seed_door(&state, 6, "HHCELL");
        let command = state.command.clone();
        let resp = post(&state, "/click_door", Some(r#"{"door_id":6}"#)).await;
        assert_eq!(resp.status, CallStatus::Ok);
        assert_eq!(command.take_door_click(), Some(6));
    }

    #[tokio::test]
    async fn door_click_known_name_still_resolves_and_queues() {
        let state = empty_state();
        seed_door(&state, 6, "HHCELL");
        let command = state.command.clone();
        let resp = post(&state, "/click_door", Some(r#"{"name":"hhcell"}"#)).await;
        assert_eq!(resp.status, CallStatus::Ok, "case-insensitive name matching must survive");
        assert_eq!(command.take_door_click(), Some(6));
    }

    // ── #934 review B3: the RESPONSE TEXT is the product of #891, so it gets its own pins ────────
    //
    // The tests above all pin the ALGORITHM (which status, which id, whether a click was queued).
    // The independent review measured that with those in place the three most assertive sentences
    // in the 404 bodies could be deleted or re-scoped with the whole suite green — the honesty
    // claims had no pin at all (#799's defect class). The two `*_body_is_exactly_this` tests below
    // close that: they assert the WHOLE delivered body, so deletion, rewording, and any wrap that
    // adds or reorders text are all RED. The narrower tests after them exist so that the failure
    // NAMES which review finding a given clause discharges, instead of just showing a diff.

    /// Drive a real miss through the router and return the delivered body — these pins assert what
    /// an agent RECEIVES, not what is written in the source, so a claim that is present but
    /// unreachable cannot satisfy them.
    async fn miss_body(seed: &[(u8, &str)], request: &'static str) -> String {
        let state = empty_state();
        for (id, name) in seed { seed_door(&state, *id, name); }
        let resp = post(&state, "/click_door", Some(request)).await;
        assert_eq!(resp.status, CallStatus::NotFound);
        body_of(resp).await
    }

    /// VERBATIM pin, populated roster. Every clause is load-bearing:
    ///   * `the 2 doors this client currently holds` — the count, with NO completeness or
    ///     zone-provenance claim attached to it (#934 review B1/B2).
    ///   * `This click was NOT sent` — the #891 anti-claim; an agent must not read the 404 as
    ///     "queued but unconfirmed".
    ///   * `against the roster as it stands` — the retry guidance, SCOPED. Its predecessor read
    ///     "Do not retry the same body — it can never resolve", which is a universal about a list
    ///     that grows underneath it, applied to a JSON body that is not zone-scoped (B2).
    ///   * `it grows as further door records arrive, and zoning empties it` — says outright that
    ///     populated does not mean final, so the scoped refusal above cannot be over-read.
    ///   * `observe.doors` — the list this handler actually resolved against.
    #[tokio::test]
    async fn door_click_populated_miss_body_is_exactly_this() {
        let body = miss_body(&[(6, "HHCELL"), (7, "HHDOOR")], r#"{"door_id":250}"#).await;
        assert_eq!(body,
            "no door matching id 250 among the 2 doors this client currently holds. This click was \
             NOT sent and will not take effect. No retry of this body can resolve against the \
             roster as it stands — but the roster is not fixed: it grows as further door records \
             arrive, and zoning empties it. Re-list with `observe.doors` and use a `door_id` \
             or `name` from there.",
            "the populated-roster 404 body is the product of #891 and is pinned verbatim — if you \
             are changing it, change this string too and say in the commit which claim moved and \
             what measures it");
    }

    /// VERBATIM pin, empty roster. Every clause is load-bearing:
    ///   * `That does NOT establish that the door does not exist` — the client genuinely cannot
    ///     tell, and must not answer as if it could.
    ///   * `an empty roster does not distinguish …` — the ambiguity, stated as an ambiguity. Its
    ///     predecessor added "because an empty roster is the only observable for both", which is
    ///     false (#934 review N1: `the removed packet log` records `op_name`, and the agent observation
    ///     carries `zone_assets.state` and `player.pos`) and self-undermining — it denied any other
    ///     observable and then told the caller to wait for a load state it would need one to see.
    ///   * "whose door records may not have reached this client yet, or may have arrived but not
    ///     yet been published into this roster" — #1016 review B5's correction. A previous revision
    ///     narrowed this to "a zone-in that has not yet delivered its first door record" on the
    ///     strength of `run_zone_entry_handshake` now publishing on the same drain pass that applies
    ///     a door record (#1016 review B2/B1). That fix is real, but `run_zone_entry_handshake` is
    ///     only reached on a RE-ZONE (its two production call sites are both inside
    ///     `run_gameplay_phase`) — the first zone-in of a session goes through `login.rs`'s own
    ///     separate state machine, which applied `OP_SpawnDoor` via `apply_packet` but had no
    ///     `InteractSlots` in scope and so could not publish into this roster at all. The narrowed
    ///     string was therefore MORE confident than the code earned on that path: the "arrived but
    ///     unpublished" cause it had dropped was exactly #937's original shape, live on every
    ///     session's first zone. This body restores both causes and says outright that the client
    ///     cannot tell them apart, rather than picking a bound that is only true on one path.
    ///
    ///     #1022 gave the login state machine that publisher, so the login-handshake-long version of
    ///     the "arrived but unpublished" cause is gone — but the clause STAYS, because the cause is
    ///     not. Both drains apply every packet of a pass and publish once at the end of it, so a
    ///     record applied earlier in the same pass is unpublished for the rest of that pass on
    ///     either path. Dropping the clause now would re-assert the same over-confidence the
    ///     previous revision was corrected for, one order of magnitude smaller; the honest edit was
    ///     to the surrounding prose that blamed it on the login path having no publisher, not to
    ///     this string.
    #[tokio::test]
    async fn door_click_empty_roster_body_is_exactly_this() {
        let body = miss_body(&[], r#"{"name":"NO_SUCH_DOOR_XYZ"}"#).await;
        assert_eq!(body,
            "no door matching the name \"NO_SUCH_DOOR_XYZ\": this client's door roster is EMPTY. \
             That does NOT establish that the door does not exist — an empty roster does not \
             distinguish a genuinely doorless zone from a zone-in still in progress, whose door \
             records may not have reached this client yet, or may have arrived but not yet been \
             published into this roster, and this client cannot tell those cases apart. This click \
             was NOT sent and will not take effect. Re-list with `observe.doors`: if it is \
             still empty once the zone has finished loading, there is no door here to click.",
            "the empty-roster 404 body is the product of #891 and is pinned verbatim — if you are \
             changing it, change this string too and say in the commit which claim moved and what \
             measures it");
    }

    /// #934 review B2: NEITHER body may make an unbounded claim about a list that changes.
    ///
    /// `GameState::upsert_door` inserts into a map that only zone-in clears and `sync_doors`
    /// republishes after every applied packet, so a later `OP_SpawnDoor` grows the roster —
    /// "populated" never implies "complete". A body is also a literal JSON document, not a
    /// zone-scoped one, so "do not retry the same body" outlives the zone it was said in.
    ///
    /// This is the pin that survives a rewrite: whatever the bodies say next, they may not say it
    /// with a "never"/"always"/"cannot" about the roster.
    #[tokio::test]
    async fn door_click_miss_bodies_make_no_unbounded_claim_about_the_roster() {
        for (seed, req) in [
            (&[(6u8, "HHCELL"), (7, "HHDOOR")][..], r#"{"door_id":250}"#),
            (&[][..],                               r#"{"door_id":250}"#),
        ] {
            let body = miss_body(seed, req).await;
            let lower = body.to_lowercase();
            for word in ["never", "always", "impossible"] {
                assert!(!lower.contains(word),
                    "#934 review B2: a door-miss body may not carry the universal {word:?} — the \
                     roster grows as OP_SpawnDoor records arrive and empties when you zone, so no \
                     refusal phrased about it holds for all time: {body:?}");
            }
            assert!(!lower.contains("only observable"),
                "#934 review N1: an empty roster is NOT the only observable bearing on whether \
                 the door records arrived — the packet log also bears on it: {body:?}");
        }
    }

    /// #934 review B2, the positive half: the populated body must DISCLOSE that the roster is not
    /// final, or its scoped refusal ("against the roster as it stands") reads as an absolute one.
    /// Deleting either disclosure, or re-scoping the refusal to the whole body rather than to the
    /// roster's current contents, is RED here as well as in the verbatim pin above.
    #[tokio::test]
    async fn door_click_populated_miss_discloses_that_the_roster_is_not_final() {
        let body = miss_body(&[(6, "HHCELL"), (7, "HHDOOR")], r#"{"door_id":250}"#).await;
        assert!(body.contains("as it stands"),
            "the refusal must be scoped to the roster's CURRENT contents: {body:?}");
        assert!(body.contains("it grows as further door records arrive"),
            "the body must say the roster can still grow — otherwise the caller reads the refusal \
             as permanent, which is what #891's own fix first shipped: {body:?}");
        assert!(body.contains("zoning empties it"),
            "the body must say the roster is zone-scoped even though the JSON body is not: \
             {body:?}");
    }

    /// The count is prose, and prose has to agree with the number. A one-door roster says
    /// "1 door", not "1 doors" — pinned because the plural is built by hand next to the count.
    #[tokio::test]
    async fn door_click_miss_agrees_with_its_own_count() {
        let body = miss_body(&[(6, "HHCELL")], r#"{"door_id":250}"#).await;
        assert!(body.contains("among the 1 door this client currently holds"),
            "a single-entry roster must not be reported as '1 doors': {body:?}");
    }
}

#[cfg(test)]
mod inspect_tests_1235 {
    use crate::ops::testkit::{call_wire, empty_state, set_gs};
    use eqoxide_agent_protocol::call::CallStatus;
    use eqoxide_core::game_state::make_entity;
    use serde_json::json;

    #[tokio::test]
    async fn inspect_only_queues_other_players() {
        let state = empty_state();
        set_gs(&state, |gs| {
            gs.player_id = 5;
            gs.world.entities.insert(9, make_entity(9, "Ann", 0.0, 0.0, 0.0, false));
            gs.world.entities.insert(10, make_entity(10, "Orc", 0.0, 0.0, 0.0, true));
        });
        for (id, want) in [(5, CallStatus::Invalid), (10, CallStatus::Invalid), (77, CallStatus::NotFound)] {
            let r = call_wire(&state, "interact.inspect", Some(json!({"id": id}))).await;
            assert_eq!(r.status, want, "id {id}: {}", r.body);
        }
        assert_eq!(state.command.take_inspect(), None);
        let r = call_wire(&state, "interact.inspect", Some(json!({"id": 9}))).await;
        assert_ne!(r.status, CallStatus::Invalid, "{}", r.body);
        assert_eq!(state.command.take_inspect(), Some(9));
    }

    #[tokio::test]
    async fn observe_inspect_reports_pending_and_result() {
        let state = empty_state();
        let r = call_wire(&state, "observe.inspect", None).await;
        assert_eq!(r.body["pending"], json!(null));
        set_gs(&state, |gs| {
            gs.inspect_pending = Some(3);
            gs.inspect_result = Some(eqoxide_core::game_state::InspectResult {
                target_id: 9, text: "hi".into(),
                items: vec![eqoxide_core::game_state::InspectItem { slot: 2, name: "Sword".into(), icon: 5 }],
            });
        });
        let r = call_wire(&state, "observe.inspect", None).await;
        assert_eq!(r.body["pending"], 3);
        assert_eq!(r.body["result"]["items"][0]["name"], "Sword");
    }
}
