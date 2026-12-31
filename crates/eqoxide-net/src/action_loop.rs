//! The net action loop: drains agent-op/IPC command slots into EQ wire packets each tick (loot,
//! doors, quests, group, trainer, zone-cross, chat, combat, merchant, …), and streams the
//! render controller's position to the server.

use std::time::{Duration, Instant};

/// Nav tick interval (ms). Steps are gated to fire no more often than this.
const NAV_TICK_MS: u128 = 150;
/// Native Titanium base run speed in EQ units/second (runspeed 0.7 → 44 u/s; 10 Hz updates of
/// 4.4 u each).
/// We must NOT move faster than this: even where THIS server tolerates it, others rubber-band or
/// reject motion the real client can't produce. Defined in `eqoxide-core::physics` (#544 Step 2d)
/// and re-exported here so `crate::action_loop::RUN_SPEED` keeps resolving.
pub(crate) use eqoxide_core::physics::RUN_SPEED;
use crate::protocol::*;
use crate::transport::EqStream;
use eqoxide_command::Action;
use eqoxide_core::game_state::{GameState, ServerAck, ZonePoint};
use eqoxide_ipc::{TradeCmd, CampCmd, CampTarget};

/// Min interval (ms) between OP_ClientUpdate sends while moving (native `0x118` = 280 ms).
const POS_SEND_MOVING_MS: u128 = 280;
/// Forced keepalive interval (ms) when idle (native `0x514` = 1300 ms).
const POS_SEND_KEEPALIVE_MS: u128 = 1300;
/// Interval (ms) between OP_FloatListThing (movement-history) sends. The server's MQGhost detector
/// (`cheat_manager.cpp`) trips ~70s after movement if this packet never arrives, then re-flags on
/// every movement check. Sending one benign entry every 30s keeps the 70s timer alive (eqoxide#105).
const MOVEMENT_HISTORY_MS: u128 = 30_000;

/// Convert an actual movement speed (this client's own controller speed, EQ units/second) to the
/// wire `animation` field of `OP_ClientUpdate`. This field is NOT a moving/idle boolean — EQEmu
/// computes `base_runspeed = eq_runspeed_float * 40`, with the player special-case
/// `eq_runspeed_float` 0.7 (running) → 28 and 0.3 (walking) → 12 (`eqemu:zone/mob.cpp@7ab909ee4:190-196`,
/// sent as `spu->animation` at `eqemu:zone/mob.cpp@7ab909ee4:1743-1745`). Every other client (native and eqoxide)
/// decodes `speed = animation / 40` to pick the locomotion clip and feeds it to anti-cheat speed
/// limiting (`eqemu:zone/cheat_manager.cpp@7ab909ee4:291-298`) and endurance drain (`eqemu:zone/client_mods.cpp@7ab909ee4:1676`), so sending
/// a constant `1` (decoding to 0.025 — ~2% of walking pace) is a confident falsehood about our own
/// motion, not a rendering nicety (#624).
///
/// `RUN_SPEED` (44 u/s, `eqoxide_core::physics::RUN_SPEED`) is this client's own controller cap,
/// which is the player-special-cased `eq_runspeed_float = 0.7`. Scaling is linear, so
/// `anim = speed_u_per_s * (0.7 * 40 / RUN_SPEED)` reproduces the native constants exactly:
/// `RUN_SPEED` (44 u/s) → 28, and the native walk speed (`RUN_SPEED * 0.3/0.7 ≈ 18.857 u/s`,
/// per #623) → 12. Rounds to nearest and clamps to the field's ±512 range (10-bit signed).
pub(crate) fn speed_to_wire_animation(speed_u_per_s: f32) -> i32 {
    const EQ_RUNSPEED_FLOAT_AT_RUN: f32 = 0.7; // EQEmu player special-case runspeed (eqemu:zone/mob.cpp@7ab909ee4:190-196)
    const ANIM_SCALE: f32 = 40.0; // EQEmu: base_runspeed = runspeed * 40
    let anim_f = speed_u_per_s * (EQ_RUNSPEED_FLOAT_AT_RUN * ANIM_SCALE / RUN_SPEED);
    anim_f.round().clamp(-512.0, 511.0) as i32
}

/// Build a RoF2 OP_FloatListThing payload: one `UpdateMovementEntry` (packed, 17 bytes) at the given
/// server position. `type = Collision` (1) is a normal move — it resets the server's movement-history
/// timer without tripping the TeleportA/ZoneLine special-cases in `ProcessMovementHistory`. Field
/// order matches EQEmu `UpdateMovementEntry`: Y(f32)@0, X(f32)@4, Z(f32)@8, type(u8)@12, ts(u32)@13.
pub fn build_movement_history(x: f32, y: f32, z: f32) -> Vec<u8> {
    const TYPE_COLLISION: u8 = 1; // UpdateMovementType::Collision — benign, skips teleport/zoneline checks
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u32)
        .unwrap_or(0);
    let mut b = Vec::with_capacity(17);
    b.extend_from_slice(&y.to_le_bytes()); // Y @0 (server north)
    b.extend_from_slice(&x.to_le_bytes()); // X @4 (server east)
    // Z crosses the wire-datum boundary: callers pass the FOOT-level position, the wire carries
    // the model-origin datum (see `coord::WIRE_Z_OFFSET`, #522).
    b.extend_from_slice(&(z + eqoxide_core::coord::WIRE_Z_OFFSET).to_le_bytes()); // Z @8 (wire datum)
    b.push(TYPE_COLLISION);                // type @12
    b.extend_from_slice(&ts.to_le_bytes()); // timestamp @13
    b
}

/// Encode a RoF2 `PlayerPositionUpdateClient_Struct` (46 bytes) — the client's outbound
/// OP_ClientUpdate. Pure so the wire encoding is unit-testable (#522).
///
/// `pos`/`deltas` are `[east, north, up]` with `pos[2]` at the controller's **foot level**; the
/// z written to the wire is `pos[2] + coord::WIRE_Z_OFFSET`, because EQ's wire z is the MODEL-ORIGIN
/// datum ~3.1u above the feet (see `coord::WIRE_Z_OFFSET`). Broadcasting raw foot z made native
/// observers render this character's feet 3.1u below the floor — the #522 "clips through the
/// Kelethin plank" defect. Deltas are plain differences (the datum offset cancels), so they are
/// written unconverted.
///
/// Layout (rof2_structs.h):
///   0: sequence(u16)  2: spawn_id(u16)  4: vehicle_id(u16)=0
///   6: unknown[4]=0   10: delta_x(f32)  14: heading(u32 field, bits 0-11)
///  18: x_pos(f32)     22: delta_z(f32)  26: z_pos(f32)  30: y_pos(f32)
///  34: animation(u32 field, bits 0-9)   38: delta_y(f32)
///  42: delta_heading(u32 field, bits 0-9 signed) = 0
pub fn encode_client_position_update(
    seq: u16, spawn_id: u16, pos: [f32; 3], deltas: [f32; 3], eq_heading: u32, anim: i32,
) -> [u8; 46] {
    let mut buf = [0u8; 46];
    buf[0..2].copy_from_slice(&seq.to_le_bytes());        // sequence
    buf[2..4].copy_from_slice(&spawn_id.to_le_bytes());   // spawn_id
    // vehicle_id = 0 at [4..6], unknown[4] = 0 at [6..10] (already zeroed)
    buf[10..14].copy_from_slice(&deltas[0].to_le_bytes()); // delta_x
    buf[14..18].copy_from_slice(&eq_heading.to_le_bytes()); // heading (12-bit in u32)
    buf[18..22].copy_from_slice(&pos[0].to_le_bytes());   // x_pos (server east)
    buf[22..26].copy_from_slice(&deltas[2].to_le_bytes()); // delta_z
    let z_wire = pos[2] + eqoxide_core::coord::WIRE_Z_OFFSET;
    buf[26..30].copy_from_slice(&z_wire.to_le_bytes());   // z_pos (height, WIRE datum — #522)
    buf[30..34].copy_from_slice(&pos[1].to_le_bytes());   // y_pos (server north)
    buf[34..38].copy_from_slice(&(anim as u32).to_le_bytes()); // animation (10-bit in u32)
    buf[38..42].copy_from_slice(&deltas[1].to_le_bytes()); // delta_y
    // delta_heading at [42..46] = 0 (already zeroed)
    buf
}

/// Map `gs.world.doors` into the shared `GET /v1/observe/doors` roster (#937).
///
/// A free function, not a method, so the two zone-entry drains that hold the bare
/// [`eqoxide_ipc::DoorsShared`] slot rather than an `ActionLoop` can publish through the exact same
/// projection [`ActionLoop::sync_doors`] uses from `run_gameplay_phase`'s drain, rather than each
/// growing its own divergence-prone copy of the `GameState` door → `DoorView` mapping:
///
///   * `gameplay::run_zone_entry_handshake` (re-zone, #1016) gets the slot via
///     [`ActionLoop::doors_shared`] — see that accessor's doc for why it is the bare slot;
///   * `session::driver::enter_world` (a session's FIRST zone-in, #1022) gets it as a parameter
///     straight off `InteractSlots`, because no `ActionLoop` exists yet that early in
///     `run_session` — which is exactly why that path had no door publisher at all before #1022.
///
/// One implementation, three publishing paths, FOUR call expressions: `sync_doors` and
/// `run_zone_entry_handshake` call it once each — `doors_shared`'s doc comment covers those two —
/// and the login path calls it TWICE, the per-pass gated call inside the drain plus an
/// unconditional one after the loop, which is the only one that can catch the pass a
/// the zone entry breaks out of. `session::driver::enter_world` contains both of those.
///
/// The production call expressions are exactly those four; a bare grep for the call also hits this
/// definition and the mutation recipes in the tests' doc comments, so count paths and expressions
/// separately — they differ here.
///
/// `out.clear()` before `out.extend(...)` makes every call a full REPLACE from the CURRENT
/// `gs.world.doors`, not an append onto whatever a previous call left behind — this is what
/// makes it safe to call repeatedly (every drain pass that saw a packet) without accumulating
/// duplicates or stale entries. Pinned by
/// `gameplay::zone_entry_handshake_publish_tests::zone_entry_handshake_publish_doors_replaces_not_appends_across_two_drain_passes_1016`
/// (#1016 review B3).
pub(crate) fn publish_doors(gs: &GameState, doors: &eqoxide_ipc::DoorsShared) {
    let mut out = doors.lock().unwrap();
    out.clear();
    out.extend(gs.world.doors.values().map(|d| eqoxide_ipc::DoorView {
        door_id: d.door_id, name: d.name.clone(),
        x: d.x, y: d.y, z: d.z, heading: d.heading,
        opentype: d.opentype, is_open: d.is_open,
    }));
}

/// A >12u jump in the network gs player position between ticks that we did NOT stream is a genuine
/// server correction (anti-cheat snap / teleport), handed to the render controller to apply.
const CORRECTION_SQ: f32 = 144.0;

/// Pending state of a quest turn-in (POST /give). The trade window spans multiple nav ticks:
/// we send OP_TradeRequest, then must wait for the server's OP_TradeRequestAck before moving the
/// item into the NPC trade slot. `ticks_waiting` counts nav ticks (~150ms each) for the timeout.
///
/// A3 Migration 2 (#448): the honest awaited give (POST /v1/interact/give) parks its op-side
/// `oneshot::Sender` HERE — the existing state machine owns it, so there is no separate `pending_give`
/// field (cf. buy's `pending_buy`). `await_tx` is `None` for the fire-and-forget UI turn-in (no
/// result awaited) and `Some` for the awaited path.
///
/// SERIALIZED — at most ONE trade may be in flight (#475 review). OP_FinishTrade is a 0-byte packet
/// with NO trade/npc id, so — unlike buy, which correlates its echo on merchant_id+slot — a finish
/// cannot be matched to a specific give. The only way it is unambiguous is if exactly ONE give is in
/// flight when it arrives. So `give_state` is held from `begin_give` all the way through the finish (or
/// the finish-timeout) for BOTH paths — the fire-and-forget path does NOT clear at accept. `accepted`
/// splits phase 1 (awaiting OP_TradeRequestAck) from phase 2 (accept sent, awaiting OP_FinishTrade).
/// On finish: an awaited give resolves `Resolved(GiveOk)`, a fire-and-forget give clears silently
/// (no `await_tx`); a no-ack / no-finish timeout yields `Unconfirmed` (awaited) or a silent clear.
/// While a trade is in flight a NEW give is refused (awaited → `Refused`) or dropped (fire-and-forget)
/// — never allowed to start a second, racing trade that would make a later finish ambiguous. Clearing
/// at accept (the pre-review bug) let a late finish from a just-completed give resolve a DIFFERENT
/// give that had since reached phase 2 — a fabricated 200.
///
/// **Where the parked `Sender` lives, and why (applies to every parked-command struct in this
/// module — [`PendingBuy`], [`PendingOpen`], [`PendingCast`] as well).** It lives ONLY in the
/// `ActionLoop`, never in `GameState`, which is `Clone`d into the ArcSwap snapshot every tick and a
/// `oneshot::Sender` is not `Clone`. See `eqoxide_command::result` for the full flow.
struct GiveState {
    npc_id:        u32,
    ticks_waiting: u32,
    /// The parked op `Sender` for the awaited path (#448); `None` for the fire-and-forget UI give.
    await_tx:      Option<tokio::sync::oneshot::Sender<eqoxide_command::CommandResult<eqoxide_command::GiveOk>>>,
    /// Item name captured from the inventory slot at send time, for the `GiveOk` receipt (the trade
    /// slots are cleared by the time OP_FinishTrade is applied, so it can't be read back then).
    item_name:     String,
    /// #486 (review): the item_id captured from the give slot at send time — the KEY the verify-transfer
    /// verdict uses (NOT the name). `None` when the item could not be identified at send time (the
    /// inventory mirror was desynced — a documented #275 condition — so the give slot held no known
    /// item): an unidentifiable give can NEVER be a confident success, so it resolves `Unconfirmed`.
    /// Keying the verdict on `item_id` + the cursor slot (below) is precise where a name-scan was not:
    /// a returned item comes back specifically to the CURSOR under its REAL id, and a same-named (or
    /// same-id) duplicate elsewhere in the pack is irrelevant to whether THIS give transferred.
    item_id:       Option<u32>,
    /// Phase flag: `false` = awaiting OP_TradeRequestAck (phase 1); `true` = OP_TradeAcceptClick sent,
    /// awaiting OP_FinishTrade (phase 2). Only the awaited path enters phase 2 — the fire-and-forget
    /// path clears `give_state` at accept, exactly as before.
    accepted:      bool,
    /// #486: OP_FinishTrade has been observed for this phase-2 give, but the verdict is DEFERRED to the
    /// next `tick_give` (which runs AFTER the gameplay drain loop, so the inventory mirror is settled)
    /// so the give can be VERIFIED instead of trusted. OP_FinishTrade only means the trade SESSION
    /// ended — a rejected / out-of-range NPC turn-in ALSO produces OP_FinishTrade but RETURNS the item
    /// to the player (cursor). `tick_give` then checks whether the item actually left inventory before
    /// resolving `Resolved(GiveOk)` (gone) vs `Unconfirmed` (still held → NOT a success, never a 200).
    finish_seen:   bool,
}

/// ~3 second ack timeout, in nav ticks (tick gating is ~150ms → 20 ticks ≈ 3s). Phase 1 (awaiting
/// OP_TradeRequestAck).
const GIVE_ACK_TIMEOUT_TICKS: u32 = 20;

/// ~3 second finish timeout, in nav ticks — phase 2 of the AWAITED give (#448): after
/// OP_TradeAcceptClick, how long we wait for OP_FinishTrade before declaring the outcome UNKNOWN
/// (`Unconfirmed`). An item-mismatch turn-in returns the item on the cursor with NO OP_FinishTrade,
/// so this timeout is the honest soft-fail for that case. The two net-side timeouts run in sequence,
/// so the worst-case net verdict lands ≈ (GIVE_ACK_TIMEOUT_TICKS + GIVE_FINISH_TIMEOUT_TICKS) × 150ms
/// ≈ 6s after the request; the op-side timeout (`GIVE_OP_TIMEOUT_SECS`, in `eqoxide_agent_plugin_host::ops::interact`) is
/// set GREATER than that so the NET verdict (Resolved/Unconfirmed) is what the caller receives,
/// never a vaguer op-elapsed 202. See the two-timeout ordering note in `eqoxide_agent_plugin_host::ops::interact::post_give`.
const GIVE_FINISH_TIMEOUT_TICKS: u32 = 20;

/// #486 — the "returned-item watch window", in nav ticks (~150ms each → ~300ms). After OP_FinishTrade
/// is SEEN we do NOT judge the give immediately: EQEmu queues the 0-byte OP_FinishTrade FIRST, then
/// `FinishTrade`→`PushItemOnCursor` returns any un-accepted item to the cursor via a SEPARATE
/// OP_ItemPacket sent STRICTLY AFTER the finish (verified in the server source:
/// eqemu:zone/client_packet.cpp@ca704c7f8:15488 queues the finish before FinishTrade runs). So the return can land in a
/// later rx-drain than the finish; we wait this settle window (each `tick_give` runs AFTER the full
/// gameplay drain, so a couple of cadences guarantees the trailing return-item packet has been applied
/// to the inventory mirror) before verifying whether the item actually left. Kept small — a give is
/// rare and ~300ms is negligible; correctness (never a fabricated 200) beats latency.
const GIVE_FINISH_SETTLE_TICKS: u32 = 2;

/// #492 — time-based reap deadline for the parked awaited merchant BUY and OPEN slots. Once a
/// `pending_buy`/`pending_open` `sent_at` has exceeded this, `reap_expired_pending` (swept every
/// `tick`) drops it so a subsequent same-type command is ADMITTED instead of 409-blocked by the
/// in-flight singleton guard. It MUST be `>=` the op-side timeout the caller already gave up on —
/// both `/v1/merchant/open` and `/v1/merchant/buy` use `tokio::time::timeout(Duration::from_secs(4)`
/// in `eqoxide_agent_plugin_host::ops::merchant` — so a still-waiting caller's GENUINE echo can still fulfil the slot before
/// the reap. The +2s margin keeps the reap strictly after the op timeout, never racing a caller
/// that is a hair from resolving. (Buy and open share the same 4s op timeout, hence one const.)
const SHOP_PENDING_REAP: Duration = Duration::from_secs(6);

/// #492 — same, for the parked awaited self-CAST slot. Its op-side timeout is
/// `CAST_OP_TIMEOUT_SECS` (12s) in `eqoxide_agent_plugin_host::ops::combat` (sized to exceed the longest RoF2 cast), so the
/// reap deadline is 12 + 2 = 14s: `>=` the op timeout so a genuine `last_cast` transition still
/// fulfils first, +2s so the reap lands strictly after the caller has already received its 202.
const CAST_PENDING_REAP: Duration = Duration::from_secs(14);

/// #492/#475 — how long a TIME-REAPED command's correlation key stays quarantined against a stale
/// echo. The wire echoes (OP_ShopPlayerBuy / OP_ShopRequest / a cast's `last_cast` transition) carry
/// NO per-request token, so echo→pending correlation was only safe while at most ONE command of that
/// type was ever outstanding — a fact the OLD "cleared only by the matching echo or a session-ending
/// zone change" design guaranteed (#475). The time-based reap adds a THIRD, SAME-connection clearing
/// path that does NOT foreclose delivery of the original request's echo: the transport tolerates a
/// delayed-but-alive reliable echo right up to the server's 30s `resend_timeout` (transport.rs:
/// `RESEND_*` / the resend_timeout note — the server drops the session at 30s of an un-ACKed oldest
/// packet), FAR beyond the 6s/14s reap. So a reaped command's echo can still arrive and, without this
/// guard, be mis-credited to a newly-admitted SAME-KEY command (a silent wrong `Resolved` — the
/// honesty regression the reviewer caught). We quarantine the reaped key for the FULL resend window;
/// while it is live, `fulfill_*` DROPS any matching echo (it might belong to the reaped command),
/// so a re-admitted same-key command can never be echo-resolved and instead reaps to an honest
/// `Unconfirmed`/202. Sourced from `transport.rs` (30s resend_timeout), NOT invented.
const ECHO_QUARANTINE: Duration = Duration::from_secs(30);

/// How long an NPC stays in `GameState::recent_attackers` after its last swing at the player.
///
/// This const used to live inside the auto-retarget driver that #1109 removed, and the prune ran
/// only while auto-attack was ON and only on ticks that got past the dead-player guard and the
/// 150 ms gate. That was far too conditional for the consumer it actually feeds:
/// `packet_handler`'s `combat`/`attacked` event fires only for an id NOT already in the map, so
/// with auto-attack off an entry never expired and a mob that stopped and later resumed swinging
/// never re-fired `attacked`. The prune is now unconditional (see `tick`), which is what
/// "recent" was always supposed to mean.
///
/// The renderer's #418 swing-facing override reads the same map, but this TTL cannot move a
/// frame either way: `scene.rs` gates that override on its own `COMBAT_SWING_WINDOW` of 600 ms,
/// ten times tighter than the 6 s here, so anything this prune drops stopped being drawn
/// mid-swing 5.4 s earlier. It is named here only so the next reader does not re-derive that.
const ATTACKER_TTL: Duration = Duration::from_secs(6);

/// Hold key for a memorize (`true`) or unmemorize (`false`) of gem `slot`: `OP_MemorizeSpell` echoes
/// both with the slot, so the pair identifies the request.
fn mem_key(slot: u32, action: MemorizeAction) -> u64 {
    ((action as u64) << 32) | slot as u64
}

/// A merchant buy sent via the honest awaited path (A3 Migration 1, #448), parked here until its
/// resolving packet lands. Holds the `oneshot::Sender` the op is awaiting plus the merchant/slot the
/// buy was for, so a fulfil can CORRELATE the OP_ShopPlayerBuy echo (rejecting a stray shop echo
/// for a different buy) before it `send`s `Resolved`. `sent_at` is the park time — the authoritative
/// timeout is still op-side, but `reap_expired_pending` (#492) uses it to drop a slot the server
/// never resolved (`SHOP_PENDING_REAP`) so a later buy isn't stranded behind it. For why the
/// `Sender` is parked here and not in `GameState`, see [`GiveState`].
struct PendingBuy {
    tx:          tokio::sync::oneshot::Sender<eqoxide_command::CommandResult<eqoxide_command::BuyOk>>,
    merchant_id: u32,
    slot:        u32,
    /// Park time — drives the #492 `reap_expired_pending` sweep (`SHOP_PENDING_REAP`).
    sent_at:     Instant,
}

/// An awaited merchant open (eqoxide#479), parked between send and the resolving OP_ShopRequest
/// echo. Holds the `oneshot::Sender` the op is awaiting plus the `merchant_id` the open was for, so a
/// fulfil can CORRELATE the echo's npc_id (rejecting a stray shop-open echo for a DIFFERENT
/// merchant) before it `send`s `Resolved`/`Refused`. `sent_at` is the park time; the authoritative
/// timeout is op-side, but `reap_expired_pending` (#492) uses it to drop a slot the server never
/// resolved (`SHOP_PENDING_REAP`) — the non-merchant/out-of-range open sends NO echo at all, so
/// without the reap it would strand this `Sender` and 409-block every later open until a zone
/// change. For why the `Sender` is parked here and not in `GameState`, see [`GiveState`].
struct PendingOpen {
    tx:          tokio::sync::oneshot::Sender<eqoxide_command::CommandResult<eqoxide_command::OpenOk>>,
    merchant_id: u32,
    /// Park time — drives the #492 `reap_expired_pending` sweep (`SHOP_PENDING_REAP`).
    sent_at:     Instant,
}

/// A self-cast sent via the honest awaited path (A3 Migration 3, #448), parked here until the cast
/// machinery computes its outcome into `gs.last_cast`. Casting is naturally serial (one cast bar) so
/// this is a SINGLETON — a second awaited cast while one is parked is `Refused` (the singleton
/// discipline; see `drain_cast`). `sent_at` is the correlation key: the cast's terminal outcome is
/// the one whose `CastOutcome::at` is strictly AFTER we parked (a stale prior outcome carries an
/// earlier `at`, and `begin_cast` clears `last_cast` to `None` on our OP_BeginCast echo), so
/// `fulfill_cast` fires on the `last_cast` TRANSITION rather than on any single opcode — the 3-opcode
/// cast-end path is de-duped in `GameState`, so keying one opcode would double-fire or miss. For
/// why the `Sender` is parked here and not in `GameState`, see [`GiveState`].
struct PendingCast {
    tx:      tokio::sync::oneshot::Sender<eqoxide_command::CommandResult<eqoxide_command::CastEnd>>,
    sent_at: Instant,
}

/// The result of emitting a cast on the wire — did the cast actually START, or was it refused before
/// any packet went out? Shared by the fire-and-forget UI cast path (which ignores it — the outcome is
/// already logged via `finish_cast`) and the honest awaited path (#448), which maps `NeverStarted`
/// straight to a `Refused` (the cast DEFINITIVELY did not happen) and parks a `PendingCast` only on
/// `Started`.
enum CastSend {
    /// OP_CastSpell was emitted — the cast is genuinely in flight; await its `last_cast` transition.
    Started,
    /// Refused before any packet (empty gem, or a stale/non-clicky item slot). `finish_cast(0,
    /// "cast_failed", …)` was already recorded; the `String` is the human reason for the 409.
    NeverStarted(String),
}

/// Emit the OP_CastSpell for a [`CastRequest`] and report whether the cast STARTED (see [`CastSend`]).
/// Shared by the fire-and-forget UI cast path and the honest awaited path (#448) so both emit
/// byte-identical wire traffic and identical `finish_cast` bookkeeping — the awaited path adds ONLY
/// the parked `Sender`, no behavior change to the wire. Target priority is unchanged: explicit API
/// target > current target > self, with ST_SELF spells always self-targeted and un-aimed beneficial
/// spells self-cast (eqoxide#95). A never-started refusal records `finish_cast(cast_failed)` here —
/// the same honest signal the fire-and-forget path relied on (#348) — but ONLY when
/// `record_never_started` is set.
///
/// `record_never_started` closes a false-Refused residual (#448 review): `finish_cast(cast_failed)`
/// is a CLIENT-SIDE write to `gs.last_cast` (it never touches the server), so a UI fire-and-forget
/// never-started cast, fired while an AWAITED cast is parked, would advance `last_cast` to
/// `cast_failed` with a fresh `at` and let the next `fulfill_cast` resolve the AWAITED cast as a bogus
/// `Refused` (with an unrelated "gem empty" reason). So the caller passes `false` whenever that write
/// could reach a parked awaited cast (the awaited path itself, which reports via its `Sender` and does
/// not need the write; and the UI path while a cast is parked). Safe-direction either way — it can
/// never fabricate a success — but suppressing the stray write keeps the awaited result honest.
fn send_cast(stream: &mut EqStream, gs: &mut GameState, req: eqoxide_ipc::CastRequest, record_never_started: bool) -> CastSend {
    if let Some(item_slot) = req.item_slot {
        // Item "clicky" cast (teleport ring / port potion, etc.). Resolve the click spell from the
        // item currently at that wire slot and refuse if it isn't a clicky, so a stale slot can't fire
        // an unrelated cast. Target: explicit > current > self. (eqoxide#193)
        let click = gs.inventory.iter().find(|i| i.slot == item_slot as i32)
            .map(|i| i.click_spell_id).unwrap_or(0);
        if click == 0 {
            // POST /v1/combat/cast validated the slot, but the item can move/vanish between the
            // handler and this drain. Dropping it with only a tracing line meant the agent saw 200 and
            // then nothing at all — report the failure where the agent can read it (#348).
            let text = format!("Cannot cast: no clickable item in slot {item_slot}.");
            if record_never_started { gs.finish_cast(0, "cast_failed", &text); }
            tracing::info!("EQ: item cast slot={} ignored — no clicky item at that slot", item_slot);
            return CastSend::NeverStarted(text);
        }
        let target = req.target_id.filter(|&t| t != 0)
            .or(gs.target_id.filter(|&t| t != 0))
            .unwrap_or(gs.player_id);
        stream.send_app_packet(OP_CAST_SPELL, &build_item_cast_packet(item_slot, click, target));
        tracing::info!("EQ: item cast slot={} spell={} target={}", item_slot, click, target);
        return CastSend::Started;
    }
    let spell_id = gs.mem_spells.get(req.gem as usize).copied()
        .unwrap_or(eqoxide_core::game_state::EMPTY_GEM);
    if eqoxide_core::game_state::gem_is_empty(spell_id) {
        // POST /v1/combat/cast now 409s on an empty gem, but the gem can be un-memorized between the
        // handler and this drain. This arm used to be a bare `tracing::info!` — the agent got 200 and
        // then ABSOLUTE SILENCE: no packet, no message, no event, no state change, indistinguishable
        // from a cast still in flight. (#348)
        let text = format!("Cannot cast: spell gem {} is empty.", req.gem);
        if record_never_started { gs.finish_cast(0, "cast_failed", &text); }
        tracing::info!("EQ: cast gem={} ignored — empty gem", req.gem);
        return CastSend::NeverStarted(text);
    }
    let explicit = req.target_id.filter(|&t| t != 0);
    let current  = gs.target_id.filter(|&t| t != 0);
    let mut target = explicit.or(current).unwrap_or(gs.player_id);
    if let Some(db) = eqoxide_core::spells::global() {
        if db.is_self_only(spell_id) {
            target = gs.player_id; // ST_SELF: always the caster
        } else if explicit.is_none() && db.is_beneficial(spell_id) {
            // Keep an explicitly-chosen friendly (PC) target for group heals; otherwise (no target,
            // cleared, or a hostile NPC) land the buff/heal on ourselves.
            let friendly = target == gs.player_id
                || gs.world.entities.get(&target).is_some_and(|e| !e.is_npc);
            if !friendly { target = gs.player_id; }
        }
    }
    stream.send_app_packet(OP_CAST_SPELL, &build_cast_packet(req.gem as u32, spell_id, target));
    tracing::info!("EQ: cast gem={} spell={} target={}", req.gem, spell_id, target);
    CastSend::Started
}

/// Emit the OP_ShopRequest (open) + OP_ShopPlayerBuy (buy `slot`, qty 1) pair and mark the buy
/// in flight (`begin_shop_open_for` + `begin_shop_buy`). Shared by the fire-and-forget UI buy path
/// and the honest awaited buy path (#448) so both emit byte-identical wire traffic and identical
/// in-flight/coin-unverified bookkeeping — the awaited path adds ONLY the parked Sender, no
/// behavior change to the wire. See `drain_merchant` for the surrounding #345/#360/#361 rationale.
fn send_shop_buy(stream: &mut EqStream, gs: &mut GameState, merchant_id: u32, slot: u32) {
    // #360/#361: clear a DIFFERENT stale merchant (but don't flicker an already-open one closed) and
    // mark coin unverified until a real OP_PlayerProfile reconciles this buy — a silent
    // inventory-full/LORE refusal sends no echo at all.
    gs.begin_shop_open_for(merchant_id);
    gs.begin_shop_buy();
    let open = merchant_click(merchant_id, gs.player_id, 1);
    stream.send_app_packet(OP_SHOP_REQUEST, &open);
    // RoF2 Merchant_Sell_Struct (32b): npcid@0, playerid@4, itemslot@8, unknown12@12, quantity@16,
    // unknown20@20, price@24, unknown28@28. (The RoF2 server DECODEs an exact 32 bytes, so a short
    // packet is silently dropped.)
    let mut buy = [0u8; 32];
    buy[0..4].copy_from_slice(&merchant_id.to_le_bytes());
    buy[4..8].copy_from_slice(&gs.player_id.to_le_bytes());
    buy[8..12].copy_from_slice(&slot.to_le_bytes());
    buy[16..20].copy_from_slice(&1u32.to_le_bytes()); // quantity = 1 (server sets the price)
    stream.send_app_packet(OP_SHOP_PLAYER_BUY, &buy);
    tracing::info!("EQ: shop buy sent — merchant_id={} slot={} qty=1", merchant_id, slot);
}

/// Every shared handle `ActionLoop::new` needs to wire up a gameplay session: the M4 domain bundles
/// (`ipc.rs`) plus the collision/asset/diagnostics handles. Each bundle MUST be a `.clone()`
/// of the SAME bundle `main.rs` also hands to `OpState` — see `ActionLoop::new`'s doc.
#[derive(Clone)]
pub struct ActionLoopSlots {
    pub world:           eqoxide_ipc::WorldSlots,
    pub quest:           eqoxide_ipc::QuestSlots,
    pub group_slots:     eqoxide_ipc::GroupSlots,
    pub command:         eqoxide_command::CommandState,
    pub social:          eqoxide_ipc::SocialSlots,
    pub merchant_slots:  eqoxide_ipc::MerchantSlots,
    pub inventory_slots: eqoxide_ipc::InventorySlots,
    pub interact:        eqoxide_ipc::InteractSlots,
    pub chat:            eqoxide_ipc::ChatSlots,
    pub controller:      eqoxide_ipc::ControllerSlots,
    pub guild_slots:     eqoxide_ipc::GuildSlots,
    pub collision:       eqoxide_zone_geometry::collision::SharedCollision,
    pub maps_dir:        std::path::PathBuf,
}

pub struct ActionLoop {
    /// The live entity registry + zone exit points (#M4 — see `ipc::WorldSlots`).
    world:            eqoxide_ipc::WorldSlots,
    /// `/v1/quests/*` slots (#M4 — see `ipc::QuestSlots`).
    quest:            eqoxide_ipc::QuestSlots,
    /// `/v1/group/*` slots (#M4 — see `ipc::GroupSlots`).
    group_slots:      eqoxide_ipc::GroupSlots,
    /// The typed write-path facade (#446). Combat is fully migrated onto it — this thread drains
    /// combat commands via `self.command.take_*` (no direct `ipc::CombatSlots` field any more);
    /// other domains still use their own bundle fields until Wave-2 migrates them. See
    /// `eqoxide_command`.
    command:          eqoxide_command::CommandState,
    /// GET /v1/observe/who registers a oneshot here; drained in `tick` to send OP_WhoAllRequest.
    /// Client-local friends list + a pending friends-presence poll mirror the same shape (#300/#301,
    /// #M4 — see `ipc::SocialSlots`).
    social:           eqoxide_ipc::SocialSlots,
    /// Held between sending the `/who` request and receiving OP_WhoAllResponse; fired by
    /// `fulfill_who`. (#300)
    pending_who:      Option<tokio::sync::oneshot::Sender<Vec<eqoxide_core::game_state::WhoEntry>>>,
    /// The OP_FriendsWho reply arrives on the SAME opcode as /who all (OP_WhoAllResponse), so
    /// `expecting_friends` records that the next such reply is a friends poll, not a /who all. (#301)
    pending_friends:  Option<tokio::sync::oneshot::Sender<Vec<eqoxide_core::game_state::WhoEntry>>>,
    expecting_friends: bool,
    /// `/v1/merchant/*` slots (#M4 — see `ipc::MerchantSlots`).
    merchant_slots:   eqoxide_ipc::MerchantSlots,
    /// A buy sent via the honest awaited path (A3 Migration 1, #448), parked between send and its
    /// resolving packet (OP_ShopPlayerBuy echo → `Resolved`, OP_ShopEndConfirm → `Refused`), or
    /// reaped as `Unconfirmed` on a zone change. Sibling of `pending_who`. See `PendingBuy`.
    pending_buy:      Option<PendingBuy>,
    /// A merchant open sent via the honest awaited path (eqoxide#479), parked between send and its
    /// resolving OP_ShopRequest echo (`command==1` → `Resolved`, `command==0` → `Refused`), or
    /// reaped as `Unconfirmed` on a zone change. A non-merchant/out-of-range target sends NO echo at
    /// all, so that path resolves purely via the op timeout. See `PendingOpen`.
    pending_open:     Option<PendingOpen>,
    /// A self-cast sent via the honest awaited path (A3 Migration 3, #448), parked between send and
    /// the `gs.last_cast` outcome transition (→ `Resolved(CastEnd)` / `Refused` / `Unconfirmed`), or
    /// reaped as `Unconfirmed` on a zone change. Singleton — one self-cast at a time. See `PendingCast`.
    pending_cast:     Option<PendingCast>,
    /// #492/#475 — correlation keys of buys the TIME-BASED reap dropped, each with its quarantine
    /// expiry (`ECHO_QUARANTINE`). While an entry is live, `fulfill_buy_ok` DROPS any OP_ShopPlayerBuy
    /// echo matching `(merchant_id, slot)` — it could be the delayed echo of the reaped buy (the
    /// transport delivers up to ~30s), so crediting it to a re-admitted same-key buy would be a silent
    /// wrong `Resolved`. Zone-change reaps are NOT quarantined (the crossing ends the session, so no
    /// stale echo can follow). Pruned lazily each `reap_expired_pending`.
    reaped_buy_keys:  Vec<((u32, u32), Instant)>,
    /// #492/#475 — same, for reaped opens (key = `merchant_id`; `fulfill_open` correlates on npc_id).
    reaped_open_keys: Vec<(u32, Instant)>,
    /// #492/#475 — cast has NO content correlation key (`fulfill_cast` keys only on `outcome.at`), so
    /// once a cast is time-reaped ANY later cast outcome within the resend window could belong to it.
    /// This suppresses ALL cast echo-fulfillment until the instant recorded here, so a re-admitted
    /// cast reaps to an honest `Unconfirmed` rather than absorbing an unrelated spell's outcome.
    cast_quarantine_until: Option<Instant>,
    /// `/v1/inventory/*` slots (#M4 — see `ipc::InventorySlots`).
    inventory_slots:  eqoxide_ipc::InventorySlots,
    /// In-progress quest turn-in (POST /give), or None when idle. Drives the trade-window
    /// state machine across nav ticks (request → wait for ack → move item + accept).
    give_state:       Option<GiveState>,
    /// `/v1/interact/*` slots — hail, say, loot, give, doors, sit/stand, dialogue, read (#M4 — see
    /// `ipc::InteractSlots`).
    interact:         eqoxide_ipc::InteractSlots,
    /// Outgoing chat + async events + the message log (#M4 — see `ipc::ChatSlots`).
    chat:             eqoxide_ipc::ChatSlots,
    collision:        eqoxide_zone_geometry::collision::SharedCollision,
    maps_dir:         std::path::PathBuf,
    current_zone:     String,
    last_zone_cross:  Instant,
    /// One-shot latch for the gated-refusal message (#683 review F1): the zone-line region index
    /// whose `UnresolvedCross::Ignore` refusal has already been reported to the message log.
    /// Cleared when the standing probe finds no region (the character left the line), so re-entry
    /// reports again. Without this the refusal was a `tracing::debug!` only — an agent standing on
    /// a `zone_id: null` exit in a gated zone waited forever with zero feedback.
    gated_cross_reported: Option<i32>,
    /// Set when the auto-cross fires OP_ZoneChange for a SAME-ZONE DRNTP line (an intra-zone
    /// translocator whose zone-point target is the current zone — legitimate retail content, e.g.
    /// the 5 qeynos2 teleport pads). The server answers such a zoneID=0 request with a lightweight
    /// in-zone reposition (`DoZoneSuccess`, `eqemu:zone/zoning.cpp@7ab909ee4:536`) and a `success=1` echo naming the
    /// CURRENT zone — it does NOT tear down the zone session. The receive side must therefore NOT
    /// run a world reconnect for that echo (doing so reconnects against a live zone and wedges,
    /// #368). This timestamp lets the OP_ZONE_CHANGE echo handler tell a same-zone reposition (skip
    /// reconnect) from a genuine cross-zone change or a death/bind respawn (reconnect as normal) —
    /// the echo's zone id alone can't, since the server names the current zone in the reposition
    /// case too. `None` once consumed or never set.
    same_zone_cross_at: Option<Instant>,
    position_seq:     u16,
    last_tick:        Instant,
    /// Whether auto-attack is currently engaged (set by the /attack toggle). While true, the pet
    /// attacks the current target.
    auto_attack:      bool,
    /// The spawn id the pet was last ordered to attack (avoids re-spamming OP_PetCommands every
    /// tick). Reset when the target changes; see the auto-pet-combat block.
    last_pet_target:  Option<u32>,
    /// Single-authority controller integration (design §2): `controller_view` is the render
    /// thread's authoritative position snapshot we stream to the server; `pos_correction` hands a
    /// genuine server correction back to the controller (#M4 — see `ipc::ControllerSlots`).
    controller:       eqoxide_ipc::ControllerSlots,
    /// `/v1/guild/*` slots (#M4 — see `ipc::GuildSlots`).
    guild_slots:      eqoxide_ipc::GuildSlots,
    /// Last time we sent OP_FloatListThing (movement history) — the anti-MQGhost keepalive (#105).
    last_movement_history_send: Instant,
    /// Last position we streamed, and the last-send timestamp (for the 280 ms / 1300 ms cadence).
    /// NOTE (#624 review): `last_streamed` is mirrored on EVERY tick (~10ms, see the bottom of
    /// `stream_position`), not just on an actual send — it exists to detect "did the network
    /// position move THIS tick" (the `moved` throttle test) and "did something outside this
    /// function move `gs.player_*`" (the correction test). Neither of those is the right anchor
    /// for a per-SEND delta/speed calculation, which is why `last_sent_pos` (below) exists
    /// separately: it is the position as of the last packet actually PUT ON THE WIRE, updated
    /// in lockstep with `last_pos_send` and nowhere else. A prior version of this fix reused
    /// `gs.player_x/y/z` (itself mirrored every tick, same problem as `last_streamed`) as the
    /// "from" position for the speed calc — so at a throttled send ~280ms after the last one, the
    /// delta only ever covered the most recent ~10ms tick while `last_pos_send.elapsed()` measured
    /// the full ~280ms, silently flooring every sustained run's reported speed back down near the
    /// walking constant this issue exists to remove. `last_sent_pos` and `last_pos_send` are always
    /// updated together so the numerator and denominator of the speed calc share one window.
    last_streamed:    [f32; 3],
    last_pos_send:    Instant,
    /// Position as of the last packet actually sent by `send_position_update`'s throttled callers
    /// (`stream_position`'s normal + correction paths) — see the note on `last_streamed` above.
    last_sent_pos:    [f32; 3],
    streamed_init:    bool,
}

/// The single, server-authoritative disposition of an inbound OP_ZoneChange `success` echo.
/// One echo maps to EXACTLY one of these — see [`classify_zone_change_echo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ZoneChangeEcho {
    /// `success != 1` — the server rejected/ignored the request. Do nothing.
    Ignored,
    /// A SAME-ZONE in-zone reposition (an intra-zone translocator's lightweight `DoZoneSuccess`):
    /// the zone session was NOT torn down, so the receive side must NOT world-reconnect (#368).
    SameZoneReposition,
    /// A genuine zone handoff — reconnect to world for the new zone. Covers a real cross-zone
    /// line, a GM `#zone`, a death/bind respawn, AND (the #554 fix) a translocator the SERVER
    /// resolved to a DIFFERENT zone than the client locally guessed.
    CrossZoneReconnect,
}

/// Classify an OP_ZoneChange server echo into its ONE disposition — the whole same-zone-vs-cross
/// decision, as a single total function of the echo. **Server-authoritative** (#554): the client's
/// local pre-resolution of a translocator's destination is NOT trusted here; only the server's
/// echoed `zone_id` (against the still-current zone) plus the "I just fired a same-zone
/// translocator" pending flag decide.
///
/// - `SameZoneReposition` requires BOTH the server to echo the CURRENT zone AND a same-zone
///   translocator to be pending. A translocator the server resolved to a different zone (#554
///   qeynos2 vault: `echo=1`, `current=2`) fails the `echo == current` test and reconnects — this
///   is the core fix for the bounce.
/// - A death/bind respawn also echoes the current zone but sets NO pending flag, so it correctly
///   reconnects (full re-entry), not repositions.
///
/// Because the disposition is a pure function of the echo (and `same_zone_pending` is read
/// non-consuming, see [`ActionLoop::same_zone_reposition_pending`]), a duplicate / retransmitted
/// echo classifies IDENTICALLY. That makes the #554 double-cross — first echo → reposition,
/// duplicate echo → reconnect, so the char did BOTH and bounced — structurally unrepresentable.
pub(crate) fn classify_zone_change_echo(
    success: i32,
    echo_zone_id: u16,
    current_zone_id: u16,
    same_zone_pending: bool,
) -> ZoneChangeEcho {
    if success != 1 {
        ZoneChangeEcho::Ignored
    } else if echo_zone_id == current_zone_id && same_zone_pending {
        ZoneChangeEcho::SameZoneReposition
    } else {
        ZoneChangeEcho::CrossZoneReconnect
    }
}

/// How long a sent cross-zone `OP_ZONE_CHANGE` suppresses another reply for the same destination.
pub(crate) const ZONE_CHANGE_REPLY_WINDOW: Duration = Duration::from_secs(5);

/// Returns whether an `OP_REQUEST_CLIENT_ZONE_CHANGE` for `zone_id` and `instance_id` needs an
/// `OP_ZONE_CHANGE` reply, and records the reply in `last_sent` when it does.
///
/// A request for the destination of a reply sent less than [`ZONE_CHANGE_REPLY_WINDOW`] before `now`
/// returns `false`. A server that spawns its zone controller twice sends one request per copy, and
/// the second reply moves the rider to the wrong arrival point. The caller sets `last_sent` to
/// `None` when the server refuses the zone change.
pub(crate) fn take_zone_change_reply(
    last_sent: &mut Option<(u16, u16, Instant)>,
    zone_id: u16,
    instance_id: u16,
    now: Instant,
) -> bool {
    if let Some((sent_zone, sent_instance, sent_at)) = *last_sent {
        if sent_zone == zone_id && sent_instance == instance_id && now.duration_since(sent_at) < ZONE_CHANGE_REPLY_WINDOW {
            return false;
        }
    }
    *last_sent = Some((zone_id, instance_id, now));
    true
}

// `UnresolvedCross` / `classify_unresolved_cross` — the #679/#683 gate — MOVED to
// `eqoxide_core::zone_cross` by #713, unchanged (same body, same gates, same two tests). It had to
// become reachable from `eqoxide-agent-plugin-host` so `/v1/observe/zone_exits` can REPORT the verdict on a
// `zone_id: null` exit (#713 item 3) instead of an agent discovering the refusal from the message
// log after it has already walked there. Both callers now run the SAME function: a reporter with
// its own copy of the rule is two rules that can drift, and a drifted `gated` flag is exactly the
// undetectable falsehood the agent-honesty invariant forbids. See that module for the full
// rationale and the scope of the property-tested guarantee.
use eqoxide_core::zone_cross::{
    classify_unresolved_cross, CrossAttempts, UnresolvedCross,
};

impl ActionLoop {
    /// Takes the M4 domain bundles (see `ipc.rs`) rather than ~59 flat slot params, wrapped in
    /// `ActionLoopSlots`. Each field passed here MUST be a `.clone()` of the SAME bundle `main.rs`
    /// also hands to `OpState` — that shared-Arc identity (not a fresh `Default::default()`
    /// bundle) is what keeps this the same cross-thread channel the agent side writes into.
    /// See `ipc.rs` module docs.
    pub fn new(slots: ActionLoopSlots) -> Self {
        let ActionLoopSlots {
            world, quest, group_slots, command, social, merchant_slots, inventory_slots,
            interact, chat, controller, guild_slots, collision, maps_dir,
        } = slots;
        ActionLoop {
            world,
            quest,
            group_slots,
            command,
            social,
            pending_who: None,
            pending_friends: None,
            expecting_friends: false,
            merchant_slots,
            pending_buy: None,
            pending_open: None,
            pending_cast: None,
            reaped_buy_keys: Vec::new(),
            reaped_open_keys: Vec::new(),
            cast_quarantine_until: None,
            inventory_slots,
            give_state: None,
            interact,
            chat,
            collision,
            maps_dir,
            current_zone: String::new(),
            last_zone_cross: Instant::now(),
            gated_cross_reported: None,
            same_zone_cross_at: None,
            position_seq: 0,
            last_tick: Instant::now(),
            auto_attack: false,
            last_pet_target: None,
            controller,
            guild_slots,
            last_streamed: [0.0, 0.0, 0.0],
            last_pos_send: Instant::now(),
            last_sent_pos: [0.0, 0.0, 0.0],
            last_movement_history_send: Instant::now(),
            streamed_init: false,
        }
    }

    /// Copy all entity positions from `gs` into the shared entity map
    /// (used by the entities observation).
    pub fn sync_entities(&self, gs: &GameState) {
        // #643/#1117: positions, ids, pose/gait AND dead-flag are published together by
        // `WorldSlots::publish_entities` — the single roster writer, which owns the "all four maps
        // always agree" invariant and the canonical lock order. Do NOT hand-roll the inserts here
        // again: that is exactly how the login-path seed silently stopped publishing poses. See that
        // method's doc comment.
        self.world.publish_entities(&gs.world.entities);
    }

    /// Publish the native Task-system quest log from `gs` into the shared slot (GET /quests/log).
    pub fn sync_tasks(&self, gs: &GameState) {
        let mut log = self.quest.task_log.lock().unwrap();
        log.clear();
        let mut tasks: Vec<_> = gs.tasks.values().cloned().collect();
        tasks.sort_by_key(|t| t.task_id);
        log.extend(tasks);
        drop(log);

        let mut offers = self.quest.task_offers_shared.lock().unwrap();
        offers.clear();
        offers.extend(gs.task_offers.iter().cloned());
        drop(offers);

        let mut completed = self.quest.completed_tasks_shared.lock().unwrap();
        completed.clear();
        completed.extend(gs.completed_task_history.iter().cloned());
    }

    /// Publish the group roster from `gs` into the shared slot (GET /v1/group/roster + the UI
    /// roster panel). Looks up each other member's HP% from `gs.world.entities` by name (group
    /// membership is what unlocks receiving another mob's OP_MobHealth percent, so this reuses
    /// existing Entity.hp_pct rather than needing a new opcode); the player's own HP% comes
    /// directly from `gs.hp_pct` since the player is never in `gs.world.entities`.
    pub fn sync_group(&self, gs: &GameState) {
        let mut g = self.group_slots.group.lock().unwrap();
        g.leader = gs.group_leader.clone();
        g.pending_invite = gs.pending_invite.clone();
        g.you_are_leader = !gs.player_name.is_empty() && gs.group_leader == gs.player_name;
        g.members = gs.group_members.iter().map(|m| {
            let hp_pct = if m.name == gs.player_name {
                gs.hp_pct
            } else {
                gs.world.entities.values().find(|e| e.name == m.name).map(|e| e.hp_pct).unwrap_or(0.0)
            };
            eqoxide_ipc::GroupMemberView {
                // m.level from OP_GroupUpdateB is a server placeholder (70/65); resolve the real
                // level from our profile / the member's spawn instead. (eqoxide#104)
                name: m.name.clone(), level: gs.group_member_level(&m.name),
                is_leader: m.is_leader, is_merc: m.is_merc,
                tank: m.tank, assist: m.assist, puller: m.puller, offline: m.offline, hp_pct,
            }
        }).collect();
    }

    /// Publish the player's guild identity + roster from `gs` into the shared slot (GET
    /// /v1/guild/roster and the guild fields of the agent observation). Resolves guild_id → name via the
    /// OP_GuildsList table. (#295)
    pub fn sync_guild(&self, gs: &GameState) {
        let mut g = self.guild_slots.guild.lock().unwrap();
        // GUILD_NONE is 0xFFFFFFFF (and 0 also means none). Normalize both to 0 so the API cleanly
        // reports "no guild" as guild_id 0 / empty name / empty roster.
        let in_guild = gs.player_guild_id != 0 && gs.player_guild_id != 0xFFFF_FFFF;
        if in_guild {
            g.guild_id = gs.player_guild_id;
            g.guild_rank = gs.player_guild_rank;
            g.guild_name = gs.guild_names.get(&gs.player_guild_id).cloned().unwrap_or_default();
            g.members = gs.guild_members.clone();
        } else {
            g.guild_id = 0;
            g.guild_rank = 0;
            g.guild_name.clear();
            g.members.clear();
        }
        g.pending_invite = gs.pending_guild_invite.as_ref().map(|(inviter, _, _)| inviter.clone());
    }

    /// Publish the player's inventory + equipment from `gs` into the shared slot (GET /inventory).
    pub fn sync_inventory(&self, gs: &GameState) {
        let mut inv = self.inventory_slots.inventory.lock().unwrap();
        inv.clear();
        inv.extend(gs.inventory.iter().cloned());
    }

    /// Apply a slot move to `gs` **and immediately republish** the inventory (#347, review round 1,
    /// finding B2).
    ///
    /// EQEmu sends no OP_MoveItem echo for a move we initiated, so this loop mirrors the move into
    /// `gs.inventory` itself. `sync_inventory` — the only thing that copies `gs.inventory` into the
    /// slot op reads — is called from the *packet* loop (`gameplay.rs`), never from `tick()`. So
    /// a bare `gs.move_item(..)` here left the published inventory describing the layout as it was
    /// BEFORE our own move, until the next inbound packet happened to arrive.
    ///
    /// That is now load-bearing rather than merely stale, because #347 step 1 turned that published
    /// snapshot into a door check: `/v1/inventory/move`, `/v1/combat/scribe`, `/v1/interact/give`
    /// and `/v1/merchant/sell` all refuse `404 no item in slot N` when the snapshot says the source
    /// slot is empty. Against a stale snapshot that 404 is a confident falsehood about a request
    /// that would have worked — the agent-honesty invariant inverted by the check meant to serve it.
    ///
    /// Every local mirror edit in this file goes through this method or
    /// [`ActionLoop::mirror_remove_item`]; the test
    /// `every_local_inventory_mirror_edit_in_this_file_goes_through_a_republishing_helper` fails if a
    /// raw `gs.move_item(` / `gs.inventory.retain(` reappears in this file outside them.
    fn mirror_move_item(&self, gs: &mut GameState, from: i32, to: i32) {
        gs.move_item(from, to);
        self.sync_inventory(gs);
    }

    /// Drop the item in `slot` from `gs` **and immediately republish** — the deletion half of
    /// [`ActionLoop::mirror_move_item`], for the case where the server removes an item without
    /// telling us (the scribed scroll it consumes off the cursor). Same staleness reason, same
    /// republish.
    fn mirror_remove_item(&self, gs: &mut GameState, slot: i32) {
        gs.inventory.retain(|i| i.slot != slot);
        self.sync_inventory(gs);
    }

    /// Deliver the freshly-parsed `/who all` roster to the pending GET /v1/observe/who (#300). Called
    /// from the gameplay drain loop right after an OP_WhoAllResponse updates `gs.who_roster`. No-op if
    /// no request is in flight (e.g. an unsolicited/duplicate response).
    pub fn fulfill_who(&mut self, gs: &GameState) {
        if let Some(tx) = self.pending_who.take() {
            let _ = tx.send(gs.who_roster.clone());
        }
    }

    /// True when the next OP_WhoAllResponse should be treated as an OP_FriendsWho reply (a friends
    /// poll) rather than a /who all — so the gameplay loop routes it to `fulfill_friends`. (#301)
    pub fn expecting_friends(&self) -> bool { self.expecting_friends }

    /// Deliver the friends-presence reply (the online subset, parsed into `gs.who_roster` by
    /// `apply_who_all`) to the pending GET /v1/social/friends. Mirrors `fulfill_who`. (#301)
    pub fn fulfill_friends(&mut self, gs: &GameState) {
        if let Some(tx) = self.pending_friends.take() {
            let _ = tx.send(gs.who_roster.clone());
        }
        self.expecting_friends = false;
    }

    /// Resolve a parked awaited-buy on the OP_ShopPlayerBuy echo (A3 Migration 1, #448). Called from
    /// the gameplay loop AFTER `apply_packet`, so `gs` already holds the receipt (coin deducted,
    /// "Bought item" logged). CORRELATES the echo against the parked buy — the echo's npcid@0 and
    /// itemslot@8 must both match, so a stray shop echo (e.g. a UI fire-and-forget buy of a
    /// DIFFERENT slot) can't resolve THIS awaited buy. On a match it sends `Resolved(BuyOk{..})`
    /// read from the applied `gs` (item name from the open ware list, server-recomputed price from
    /// the echo, coin AFTER the local deduction). No-op when nothing is parked or the echo doesn't
    /// correlate — leaving an unrelated buy still parked.
    ///
    /// **Every `fulfill_*`/`reap_*` in this impl sends the same way, for the same reason:** a
    /// `oneshot` send is non-blocking and never `.await`s, so a net tick is never stalled on an op
    /// caller, and `let _ =` swallows the dropped-receiver case (the op already timed out).
    pub fn fulfill_buy_ok(&mut self, gs: &GameState, payload: &[u8]) {
        if payload.len() < 32 { return; }
        let echo_merchant = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let echo_slot     = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
        let price         = u32::from_le_bytes([payload[24], payload[25], payload[26], payload[27]]);
        // #492/#475: if this key was recently TIME-reaped, the echo may be the delayed echo of that
        // reaped buy (the transport delivers up to ~30s). Crediting it to the current same-key
        // `pending_buy` would be a silent wrong `Resolved`. DROP it — the re-admitted buy reaps to an
        // honest `Unconfirmed`/202 instead. Checked BEFORE correlation so a stale echo never resolves.
        if self.buy_key_quarantined(echo_merchant, echo_slot) {
            tracing::warn!("EQ: #492/#475 dropped a quarantined shop-buy echo (merchant={echo_merchant} slot={echo_slot}) — could be the stale echo of a reaped buy; not credited");
            return;
        }
        // Correlate BEFORE taking: a non-matching echo must leave the parked buy in place.
        let correlates = self.pending_buy.as_ref()
            .is_some_and(|pb| pb.merchant_id == echo_merchant && pb.slot == echo_slot);
        if !correlates { return; }
        let pb = self.pending_buy.take().unwrap();
        let item_name = gs.merchant_items.iter()
            .find(|m| m.merchant_slot == echo_slot)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| format!("merchant slot {echo_slot}"));
        let _ = pb.tx.send(eqoxide_command::CommandResult::Resolved(
            eqoxide_command::BuyOk { item_name, price, coin_after: gs.coin },
        ));
    }

    /// Refuse a parked awaited-buy on OP_ShopEndConfirm (A3 Migration 1, #448). That packet is a
    /// 0-byte body with no correlation data, but for this client it is unambiguously a buy refusal
    /// (see `packet_handler::apply_shop_end_confirm`), so a refusal while a buy is parked resolves
    /// THAT buy as `Refused`. No-op when nothing is parked.
    pub fn fulfill_buy_refused(&mut self) {
        if let Some(pb) = self.pending_buy.take() {
            let _ = pb.tx.send(eqoxide_command::CommandResult::Refused("merchant refused".into()));
        }
    }

    /// Reap a parked awaited-buy as `Unconfirmed` (A3 Migration 1, #448) — fired on a zone change so
    /// a crossing mid-buy can't strand the `Sender` or let it mis-correlate a shop echo in the new
    /// zone. The op side maps `Unconfirmed` (and a dropped `Sender` — the disconnect case, handled
    /// for free when `ActionLoop` is dropped) to a 202 "outcome UNKNOWN". No-op when nothing parked.
    pub fn reap_pending_buy(&mut self) {
        if let Some(pb) = self.pending_buy.take() {
            let _ = pb.tx.send(eqoxide_command::CommandResult::Unconfirmed);
        }
    }

    /// Resolve a parked awaited-open on the OP_ShopRequest echo (eqoxide#479). Called from the
    /// gameplay loop AFTER `apply_packet`, so `gs.merchant_open` already reflects the applied echo
    /// (not read here — the echo payload itself carries everything needed). CORRELATES on the
    /// echo's npc_id — a stray shop-open echo for a DIFFERENT merchant (e.g. a UI fire-and-forget
    /// open fired while an awaited open is parked) must not resolve THIS awaited open.
    ///
    /// `command==1` (Open) → `Resolved(OpenOk)`: a real merchant confirmed the window opened.
    /// `command==0` (Close) → `Refused`: a REAL negative ack. Per eq-client-expert's research
    /// against the EQEmu RoF2 source (`~/git/eq_kb/merchant-open-protocol.md`,
    /// `client_packet.cpp` `Handle_OP_ShopRequest`), FIVE distinct server-side reasons — faction
    /// KOS/dubious, engaged in combat, feigned/invisible, charmed, or the window already busy —
    /// all fall through to this SAME `command=0` echo and are not distinguishable from the opcode
    /// alone.
    ///
    /// A target that is not a merchant NPC at all, or out of range, sends NO echo whatsoever
    /// (confirmed early `return` in `Handle_OP_ShopRequest`, no packet of any kind) — that path
    /// never reaches this function; it resolves to `Unconfirmed` via the op timeout / a
    /// zone-change reaper instead, exactly the honest signal eqoxide#479 asks for.
    ///
    /// No-op when nothing is parked or the echo doesn't correlate — leaving an unrelated open still
    /// parked.
    pub fn fulfill_open(&mut self, payload: &[u8]) {
        if payload.len() < 12 { return; }
        let echo_npc = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let command  = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
        // #492/#475: same as `fulfill_buy_ok` — a shop-open echo for a recently TIME-reaped merchant
        // may be that reaped open's delayed echo; drop it rather than credit a re-admitted same-merchant
        // open. The re-admitted open reaps to an honest `Unconfirmed`/202.
        if self.open_key_quarantined(echo_npc) {
            tracing::warn!("EQ: #492/#475 dropped a quarantined shop-open echo (merchant={echo_npc}) — could be the stale echo of a reaped open; not credited");
            return;
        }
        let correlates = self.pending_open.as_ref().is_some_and(|po| po.merchant_id == echo_npc);
        if !correlates { return; }
        let po = self.pending_open.take().unwrap();
        if command == 1 {
            let _ = po.tx.send(eqoxide_command::CommandResult::Resolved(
                eqoxide_command::OpenOk { merchant_id: echo_npc },
            ));
        } else {
            let _ = po.tx.send(eqoxide_command::CommandResult::Refused(
                "merchant refused to open the window (faction, engaged, feigned/invisible, \
                 charmed, or busy)".into(),
            ));
        }
    }

    /// Reap a parked awaited-open as `Unconfirmed` (eqoxide#479) — fired on a zone change so a
    /// crossing mid-open can't strand the `Sender` or let it mis-correlate a shop-open echo in the
    /// new zone. Mirrors `reap_pending_buy`. No-op when nothing parked.
    pub fn reap_pending_open(&mut self) {
        if let Some(po) = self.pending_open.take() {
            let _ = po.tx.send(eqoxide_command::CommandResult::Unconfirmed);
        }
    }

    /// Resolve a parked awaited-cast on its `gs.last_cast` TRANSITION (A3 Migration 3, #448). Called
    /// from the gameplay loop AFTER `apply_packet` (and after `resolve_pending_cast_end`), so `gs`
    /// already holds the outcome the cast machinery computed. Deliberately NOT keyed on a single
    /// opcode: a cast ends via one of THREE opcodes (OP_MemorizeSpell scribing=3 / OP_ManaChange /
    /// OP_InterruptCast) that are DE-DUPED against each other in `GameState`, so keying one would
    /// double-fire or miss. Instead we watch `last_cast`: the terminal for THIS cast is the outcome
    /// whose `at` is strictly after we parked (`begin_cast` cleared it to `None` on our OP_BeginCast,
    /// and a stale prior outcome carries an earlier `at`). The kind → honest result mapping:
    ///   • `cast_completed`  → `Resolved(CastEnd{outcome:"completed"})` (the spell LANDED)
    ///   • `cast_fizzled`    → `Resolved(CastEnd{outcome:"fizzled"})`   (resolved, did NOT land)
    ///   • `cast_interrupted`→ `Resolved(CastEnd{outcome:"interrupted"})` (resolved, did NOT land)
    ///   • `cast_failed`     → `Refused` (a real server refusal — no mana / no target / recast — that
    ///                         reached us AFTER we parked; the cast definitively did not happen → 409)
    ///   • `cast_ended_unexplained` (or anything else) → `Unconfirmed` (the server ended the cast and
    ///                         never said why — genuinely UNKNOWN, never rendered as success → 202)
    /// No-op when nothing is parked or no fresh outcome is present. Fizzle/interrupt are 200 (the
    /// cast RESOLVED — we know what happened), but `outcome` carries the truth so a 200 can never be
    /// misread as "the spell took hold". See `eqoxide_command::result`.
    pub fn fulfill_cast(&mut self, gs: &GameState) {
        // #492/#475: after a cast is TIME-reaped, cast echoes carry NO content key (`fulfill_cast`
        // keys only on `outcome.at`), so ANY cast outcome within the resend window could belong to the
        // reaped cast. Suppress ALL cast echo-fulfillment during the quarantine so a re-admitted cast
        // reaps to an honest `Unconfirmed` instead of absorbing an unrelated spell's outcome. Degraded
        // (a genuine cast in this rare window won't resolve on its echo) but never a wrong `Resolved`.
        if self.cast_quarantined() { return; }
        let Some(pc) = self.pending_cast.as_ref() else { return };
        // Correlate BEFORE taking: only a FRESH outcome (strictly after we parked) is this cast's.
        let Some(outcome) = gs.last_cast.as_ref().filter(|o| o.at > pc.sent_at) else { return };
        let result = match outcome.kind {
            "cast_completed" | "cast_fizzled" | "cast_interrupted" => {
                let verdict = match outcome.kind {
                    "cast_completed"   => "completed",
                    "cast_fizzled"     => "fizzled",
                    _                  => "interrupted",
                };
                eqoxide_command::CommandResult::Resolved(eqoxide_command::CastEnd {
                    outcome:    verdict.to_string(),
                    spell_id:   outcome.spell_id,
                    spell_name: eqoxide_core::spells::name_of(outcome.spell_id),
                    text:       outcome.text.clone(),
                })
            }
            // A real server refusal that reached us after we parked — the cast never happened → 409.
            "cast_failed" => eqoxide_command::CommandResult::Refused(outcome.text.clone()),
            // The server ended the cast without explaining it (buff-won't-stack, or an inferred end) —
            // genuinely unknown whether the spell had any effect → 202, never a claimed success.
            _ => eqoxide_command::CommandResult::Unconfirmed,
        };
        let pc = self.pending_cast.take().unwrap();
        let _ = pc.tx.send(result);
    }

    /// Reap a parked awaited-cast as `Unconfirmed` (A3 Migration 3, #448) — fired on a zone change so
    /// a crossing mid-cast can't strand the `Sender`. `begin_zone_in` already drops all in-flight cast
    /// tracking (the cast can't survive the crossing), so no `last_cast` transition will ever come for
    /// it now; reaping yields the honest "outcome UNKNOWN" 202 promptly. Mirrors `reap_pending_buy`.
    /// (Disconnect is covered for free: dropping `ActionLoop` drops the `Sender` → closed channel → 202.)
    pub fn reap_pending_cast(&mut self) {
        if let Some(pc) = self.pending_cast.take() {
            let _ = pc.tx.send(eqoxide_command::CommandResult::Unconfirmed);
        }
    }

    /// #492 — TIME-BASED reap of stranded A3 pending slots, swept once per `tick`. Buy/open/cast each
    /// park a `oneshot::Sender` that is otherwise cleared ONLY on (a) its resolving echo (`fulfill_*`)
    /// or (b) a zone change (`reap_pending_*`). But the exact Unconfirmed/202 case — the server sends
    /// NO resolving packet (a non-merchant/out-of-range open, an insufficient-funds buy, a cast the
    /// server silently drops) — hits NEITHER: the op `tokio::time::timeout` fires and returns 202 to
    /// the caller, yet the parked `Sender` lingers on the net thread indefinitely. The in-flight
    /// singleton guard (`drain_merchant`/`drain_cast`) then honestly-but-WRONGLY 409s EVERY later
    /// command of that type ("another <X> already in flight") until the character zones.
    ///
    /// Here we drop any slot whose `sent_at` has exceeded its per-command reap deadline
    /// (`SHOP_PENDING_REAP` for buy/open, `CAST_PENDING_REAP` for cast — each `>=` the op timeout the
    /// caller already gave up on, so a genuine late echo would have fulfilled the slot BEFORE we reap
    /// it). HONESTY: the parked receiver has already timed out and returned 202, so we simply DROP the
    /// `Sender` (dropping closes the channel; no late `Resolved`/`Unconfirmed` is fabricated) — the
    /// only effect is unblocking the next same-type command. Swept at the TOP of `tick`, before
    /// `drain_merchant`/`drain_cast`, so the same tick that reaps also admits the waiting command.
    ///
    /// The awaited GIVE is NOT swept here: it lives in `give_state` (not a `pending_*` slot) and its
    /// state machine already SELF-times-out every tick via `GIVE_ACK_TIMEOUT_TICKS` /
    /// `GIVE_FINISH_TIMEOUT_TICKS` in `tick_give`, resolving the awaited `Sender` to `Unconfirmed` and
    /// clearing `give_state` — so a stranded give cannot occur.
    ///
    /// QUARANTINE (#492/#475): each reap records the reaped command's correlation key (buy:
    /// merchant_id+slot; open: merchant_id; cast: a key-less time gate) for `ECHO_QUARANTINE` —
    /// see that const for why a non-session-ending timeout re-opens the echo-misattribution class
    /// #475 closed, and what the `fulfill_*` side does about it.
    fn reap_expired_pending(&mut self) {
        let now = Instant::now();
        if self.pending_buy.as_ref().is_some_and(|p| p.sent_at.elapsed() >= SHOP_PENDING_REAP) {
            let p = self.pending_buy.take().unwrap(); // drop the Sender — caller already got its 202
            self.reaped_buy_keys.push(((p.merchant_id, p.slot), now + ECHO_QUARANTINE));
            tracing::warn!("EQ: #492 reaped a stranded awaited BUY (merchant={} slot={}, no resolving packet within {SHOP_PENDING_REAP:?}) — later buys unblocked; key quarantined against a stale echo for {ECHO_QUARANTINE:?}", p.merchant_id, p.slot);
        }
        if self.pending_open.as_ref().is_some_and(|p| p.sent_at.elapsed() >= SHOP_PENDING_REAP) {
            let p = self.pending_open.take().unwrap();
            self.reaped_open_keys.push((p.merchant_id, now + ECHO_QUARANTINE));
            tracing::warn!("EQ: #492 reaped a stranded awaited OPEN (merchant={}, no resolving packet within {SHOP_PENDING_REAP:?}) — later opens unblocked; key quarantined for {ECHO_QUARANTINE:?}", p.merchant_id);
        }
        if self.pending_cast.as_ref().is_some_and(|p| p.sent_at.elapsed() >= CAST_PENDING_REAP) {
            self.pending_cast = None; // drop the Sender
            self.cast_quarantine_until = Some(now + ECHO_QUARANTINE);
            tracing::warn!("EQ: #492 reaped a stranded awaited CAST (no resolving packet within {CAST_PENDING_REAP:?}) — later casts unblocked; cast echoes suppressed for {ECHO_QUARANTINE:?} (no content key to correlate)");
        }
        // Prune expired quarantine entries so the sets stay small (they gate `fulfill_*` on `> now`
        // anyway, so an un-pruned stale entry is inert — this is just housekeeping).
        self.reaped_buy_keys.retain(|(_, exp)| *exp > now);
        self.reaped_open_keys.retain(|(_, exp)| *exp > now);
        if self.cast_quarantine_until.is_some_and(|t| t <= now) { self.cast_quarantine_until = None; }
    }

    /// #492/#475 — true while an OP_ShopPlayerBuy echo for `(merchant_id, slot)` might be the delayed
    /// echo of a recently TIME-reaped buy (within `ECHO_QUARANTINE`), so it must not be credited.
    fn buy_key_quarantined(&self, merchant_id: u32, slot: u32) -> bool {
        let now = Instant::now();
        self.reaped_buy_keys.iter().any(|((m, s), exp)| *m == merchant_id && *s == slot && *exp > now)
    }

    /// #492/#475 — same for an OP_ShopRequest echo's `merchant_id`.
    fn open_key_quarantined(&self, merchant_id: u32) -> bool {
        let now = Instant::now();
        self.reaped_open_keys.iter().any(|(m, exp)| *m == merchant_id && *exp > now)
    }

    /// #492/#475 — true while cast echoes are suppressed after a time-reaped cast (no content key).
    fn cast_quarantined(&self) -> bool {
        self.cast_quarantine_until.is_some_and(|t| t > Instant::now())
    }

    /// Publish the open-merchant session from `gs` into the shared slot (GET /trade/list + the HUD
    /// merchant window).
    pub fn sync_merchant(&self, gs: &GameState) {
        let mut m = self.merchant_slots.merchant.lock().unwrap();
        m.open = gs.merchant_open.is_some();
        m.merchant_id = gs.merchant_open;
        m.items.clear();
        m.items.extend(gs.merchant_items.iter().cloned());
    }

    /// Publish the in-game message log from `gs` into the shared slot (GET /messages), converting
    /// each LogEntry into a serializable MessageEntry, extracting `[bracketed]` quest keywords
    /// (the same splitter the HUD dialogue panel uses), and carrying along any item/say links the
    /// text contained (eqoxide#256) so an agent gets a resolvable `item_id` alongside the clean text.
    pub fn sync_messages(&self, gs: &GameState) {
        let mut out = self.chat.messages.lock().unwrap();
        out.clear();
        out.extend(gs.messages.iter().map(|m| {
            let keywords = eqoxide_core::game_state::split_keywords(&m.text).into_iter()
                .filter(|(_, is_kw)| *is_kw)
                .map(|(seg, _)| seg.trim_matches(|c| c == '[' || c == ']').trim().to_string())
                .filter(|k| !k.is_empty())
                .collect();
            eqoxide_ipc::MessageEntry {
                kind: m.kind.clone(),
                text: m.text.clone(),
                keywords,
                item_links: m.item_links.clone(),
            }
        }));
        drop(out);
        // Publish the current clickable NPC-dialogue choices (GET /v1/observe/dialogue, #120).
        *self.interact.dialogue.lock().unwrap() = gs.dialogue_choices.clone();
        // Publish async events (GET /v1/events/*), preserving their stable monotonic ids.
        self.chat.publish_game_events(gs.chat_events.iter().map(|e| eqoxide_ipc::Event {
            request_id: None, result: None, reason: None,
            id: e.id, category: e.category.clone(), kind: e.kind.clone(),
            from: e.from.clone(), directed: e.directed, text: e.text.clone(),
        }));
    }

    /// Publish the current zone's doors from `gs` into the shared slot (GET /doors).
    ///
    /// Thin wrapper over [`publish_doors`] (#937) — kept as a method because `run_gameplay_phase`'s
    /// packet drain only has `&ActionLoop` in scope, not the bare `DoorsShared` handle. See that
    /// function's doc for why the two zone-entry drains (`run_zone_entry_handshake`, #1016;
    /// `session::driver::enter_world`, #1022) each need their own call site into the SAME projection
    /// rather than a second implementation of it.
    pub fn sync_doors(&self, gs: &GameState) {
        publish_doors(gs, &self.interact.doors_shared);
    }

    /// The controller slots this loop streams from, for the zone-entry handshake (#846 review B1).
    ///
    /// `gameplay::run_zone_entry_handshake` needs [`eqoxide_ipc::ControllerSlots::begin_zone_in`]
    /// rather than `GameState::begin_zone_in`: clearing the `GameState` disclosure fields without
    /// invalidating the `ControllerView` they are mirrored from leaves `stream_position` to restore
    /// the departed zone's hold on its very next tick. This is a read-only borrow — the handshake
    /// has no business driving the loop, it just needs the shared slots.
    pub fn controller_slots(&self) -> &eqoxide_ipc::ControllerSlots { &self.controller }

    /// The shared world index, for the zone-entry handshake to CLEAR (#1010). Same shape as
    /// [`Self::controller_slots`] — a read-only borrow of the slots, not the loop.
    ///
    /// Some of its groups describe the zone we are LEAVING and have no publisher the handshake can
    /// otherwise reach: the entity roster quartet (`entity_positions`/`entity_ids`/`entity_poses`/
    /// `entity_dead`) and `zone_points`. `GameState::begin_zone_in` emptying `gs.world.entities` /
    /// `gs.world.zone_points` does not reach the copies an agent reads. See
    /// `gameplay::run_zone_entry_handshake`'s own comment.
    ///
    /// The roster half is why this hands out the whole bundle rather than the four maps: they are
    /// private behind the single-publisher seal (#665/#652) and can only be written through
    /// `WorldSlots::publish_entities`, which needs the bundle.
    pub fn world_slots(&self) -> &eqoxide_ipc::WorldSlots { &self.world }

    /// Republish `zone_points` after a zone-entry handshake, rebuilding from scratch (#1010).
    ///
    /// `gameplay::run_zone_entry_handshake` empties the published `WorldSlots::zone_points` on a
    /// re-zone (see its comment for why). That leaves [`Self::sync_zone_points`]'s
    /// zone-change latch — `self.current_zone`, the zone name the published list was last rebuilt
    /// for (#816) — asserting something no longer true: the list it names is gone. Re-arming the
    /// latch here makes the next sync take the REBUILD branch instead of the same-zone one.
    ///
    /// **The rule: it is load-bearing on EVERY re-entry whose zone NAME is unchanged, and there is
    /// more than one such path.** [`classify_zone_change_echo`] returns `CrossZoneReconnect` for any
    /// `success == 1` echo that is not (echo zone id == current zone id AND a same-zone translocator
    /// pending), and that pending flag has exactly one writer — `perform_cross`'s same-zone branch,
    /// which by design sends no OP_ZoneChange at all. So every SERVER-originated `success = 1` echo
    /// carrying the CURRENT zone id classifies `CrossZoneReconnect` and runs a full re-entry with
    /// `gs.world.zone_name` UNCHANGED. The most common such path is a **death/bind respawn inside
    /// the same zone**; it is not the only one. Four more of the same shape, each derivable from
    /// this tree rather than assumed:
    ///
    /// - Any OTHER server-initiated bind relocation. `gameplay.rs`'s `OP_ZONE_PLAYER_TO_BIND` arm
    ///   is not death-specific — it answers whatever made the server send it, and it replies with
    ///   `gs.world.zone_id` whenever `bind_zone_id == 0` (the server's "same zone" marker). A bind
    ///   point inside the zone we are standing in is exactly this shape.
    /// - A GM `#zone` naming the zone we are already in — `ZoneChangeEcho::CrossZoneReconnect`'s
    ///   own doc already lists a GM `#zone` among what it covers.
    /// - A crossing the SERVER resolves back to this zone. `Self::send_zone_change_packet` writes
    ///   `zoneID = 0` on EVERY outgoing request (#199); the server picks the destination from our
    ///   position, and it may pick the zone we are standing in.
    /// - A client-fired same-zone translocator whose echo lands after
    ///   `Self::same_zone_reposition_pending`'s 1500 ms window has aged out — that flag is never
    ///   consumed, only aged, so a late echo classifies as a cross.
    ///
    /// **That is why the re-arm is UNCONDITIONAL — do not narrow it to the respawn case.**
    ///
    /// Without the re-arm, any of those would leave the following sync on the same-zone branch:
    /// `drain(..)` an already-empty list and re-extend it from the server adverts alone —
    /// permanently dropping this zone's client-synthesized `"to "`-label fallback exits
    /// (`iterator == u32::MAX`) until the next differently-named zone change, so
    /// GET /v1/observe/zone_entrances would answer short and POST /v1/move/zone_cross would reject a
    /// zone_id only those entries make reachable. A re-entry that DOES change the zone name re-arms
    /// the latch by itself and this method costs it nothing, which is why it is safe to route every
    /// call site through here.
    ///
    /// Taking the rebuild branch on those paths also runs what a completed re-entry warrants and the
    /// same-zone branch skips: the gated-refusal re-arm (#683) and the
    /// parked-command reaps (#448/#479). These were already correct for a full zone-in; only the
    /// name comparison was hiding them.
    pub fn sync_zone_points_after_zone_in(&mut self, gs: &GameState) {
        self.current_zone.clear();
        self.sync_zone_points(gs);
    }

    /// The published door roster, for the zone-entry handshake to CLEAR at zone-in and REPUBLISH on
    /// each drain pass that actually drained a packet — NOT on every pass (#934 review B1, #891;
    /// republish added by #937, gated by #1016 review B1).
    ///
    /// `GameState::begin_zone_in` empties `gs.world.doors`, but the shared roster mirrored from it
    /// used to be republished only by [`Self::sync_doors`], whose sole caller was `run_gameplay_phase`'s
    /// packet drain — `run_zone_entry_handshake` runs its own drain and never reached that one. Before
    /// #937 that meant the roster held the DEPARTED zone's doors for the whole handshake (bounded by
    /// `ZONE_ENTRY_HANDSHAKE_DEADLINE`) — GET /v1/observe/doors served the old zone's list as the
    /// current one, and POST /v1/interact/click_door resolved a departed zone's id straight back to
    /// `200 clicking door N` (#891's own failure mode) — and after #934's zone-in clear, held a
    /// confident `[]` instead for doors that HAD arrived and been applied to `gs.world.doors` but
    /// never published (#937/#939 case 2).
    ///
    /// The handshake now clears here at zone-in (still correct — a departed zone's roster is worse
    /// than an empty one) and calls [`publish_doors`] itself on every drain pass that actually drained
    /// a packet (#1016 review B1) — NOT the same cadence as `publish_snapshot`, which this handshake
    /// still calls unconditionally on every 10 ms pass regardless of whether anything was drained.
    /// `publish_doors` is gated because `gs.world.doors` cannot change on a pass with nothing to
    /// apply, so republishing on every tick bought nothing; see the drain loop's own comment on that
    /// gate for the full reasoning. Both calls go through the identical `GameState` → `DoorView`
    /// projection `sync_doors` uses — see that free function's doc for why it is one shared
    /// implementation rather than a second, divergence-prone copy. It has no `ActionLoop` to call
    /// [`Self::sync_doors`] through (see [`Self::controller_slots`]), which is why this accessor
    /// hands out the bare slot instead.
    ///
    /// This accessor is NOT the only way the slot leaves `InteractSlots`. `session::driver::enter_world`
    /// takes `&interact.doors_shared` as a parameter directly (#1022): a session's FIRST zone-in
    /// runs before this `ActionLoop` is constructed at all, so there is no `&self` to reach through
    /// — which is precisely why that path had no door publisher until #1022 added one. Read
    /// [`publish_doors`]'s doc for the full call-site inventory; this doc covers only the two
    /// (`sync_doors` from `run_gameplay_phase`, and `run_zone_entry_handshake`) that go through here.
    pub fn doors_shared(&self) -> &eqoxide_ipc::DoorsShared { &self.interact.doors_shared }

    /// The published NPC-dialogue choices, for the zone-entry handshake to CLEAR (#941).
    ///
    /// Same shape as [`Self::doors_shared`] above, one step more dangerous: this slot is not only
    /// READ by an agent (GET /v1/observe/dialogue) but ACTED on (POST /v1/interact/dialogue sends an
    /// OP_ItemLinkClick for the chosen saylink). It is republished only by [`Self::sync_messages`],
    /// whose sole caller is `run_gameplay_phase`'s packet drain — not the handshake's own drain — so
    /// `GameState::begin_zone_in` clearing `gs.dialogue_choices` does not reach it, and the departed
    /// NPC's choices stay readable and clickable for the whole zone load without this.
    pub fn dialogue_shared(&self) -> &eqoxide_ipc::DialogueShared { &self.interact.dialogue }

    /// The published merchant session, for the zone-entry handshake to CLEAR (#941). Same shape and
    /// same reason as [`Self::dialogue_shared`]: republished only by [`Self::sync_merchant`] from
    /// `run_gameplay_phase`'s drain, and served by GET /v1/merchant/list.
    pub fn merchant_shared(&self) -> &eqoxide_ipc::MerchantShared { &self.merchant_slots.merchant }

    /// The published task-offer list, for the zone-entry handshake to CLEAR (#1004 review — the
    /// ninth #941 field, misclassified NOT ZONE-SCOPED in the original PR). Same shape and same
    /// reason as [`Self::dialogue_shared`]: each offer names the OFFERING NPC's spawn id (`npc_id`,
    /// per `TaskOffer`'s own doc), it is republished only by [`Self::sync_tasks`] from
    /// `run_gameplay_phase`'s drain — not the handshake's own drain — and it is served by
    /// GET /v1/quests/offers *and acted on* by POST /v1/quests/accept, which resolves
    /// `task_master_id` from this list and sends OP_AcceptNewTask to it.
    pub fn task_offers_shared(&self) -> &eqoxide_ipc::TaskOffersShared { &self.quest.task_offers_shared }

    /// Sync zone exit points from `gs` into the shared zone_points map.
    /// On zone change, also loads map-label exits from disk as fallback zone points.
    ///
    /// ⚠️ The zone-change test below is a LATCH on `self.current_zone` (#816).
    /// `run_zone_entry_handshake` empties that list on a re-zone (#1010), so the post-handshake
    /// resync must go through [`Self::sync_zone_points_after_zone_in`], which re-arms the latch
    /// first. The difference is observable on EVERY re-entry whose zone NAME is unchanged — a
    /// same-zone death/bind respawn is the most common of those, not the only one; see that
    /// method's doc for the full rule.
    pub fn sync_zone_points(&mut self, gs: &GameState) {
        // On zone change, load map labels from disk as fallback zone points.
        if gs.world.zone_name != self.current_zone {
            self.current_zone = gs.world.zone_name.clone();

            // #683 round 3: the gated-refusal latch is keyed on a REGION INDEX, and region indices
            // are per-zone namespaces (index 0 is the universal unresolvable index). A server
            // teleport that lands the character from one gated null region directly onto ANOTHER
            // zone's gated null region would find the latch already set and silently suppress the
            // new zone's refusal message — the F1 silent wait, resurrected across a zone boundary.
            // The latch is only ever about the zone the character is standing in; re-arm it here.
            self.gated_cross_reported = None;

            // #448: reap any awaited merchant buy still parked across the crossing as `Unconfirmed`.
            // The merchant is in the OLD zone, so no echo can ever arrive now; leaving the Sender
            // parked would let a shop echo in the NEW zone mis-correlate it (or strand it until the
            // op timeout). Firing Unconfirmed here yields the honest "outcome UNKNOWN" 202 promptly.
            self.reap_pending_buy();
            // eqoxide#479: same reasoning for an awaited merchant open still parked across the
            // crossing — the merchant is in the OLD zone, no OP_ShopRequest echo can ever arrive now.
            self.reap_pending_open();
            // #448 (Migration 2): same reasoning for an awaited give still parked across the crossing —
            // the NPC is in the OLD zone, no OP_FinishTrade can arrive, and a stray finish in the NEW
            // zone must not mis-resolve it. Reap it to a prompt Unconfirmed/202.
            self.reap_pending_give();
            // #448 (Migration 3): same for an awaited cast still parked across the crossing — the cast
            // cannot survive a zone change (`begin_zone_in` drops all cast tracking), so no `last_cast`
            // transition will ever resolve it now. Reap it to a prompt Unconfirmed/202.
            self.reap_pending_cast();

            let mut shared = self.world.zone_points.lock().unwrap();
            // Start fresh with server entries.
            shared.clear();
            shared.extend(gs.world.zone_points.iter().cloned());
            // Load map labels from disk, KEEPING the failure (#816) instead of collapsing it into
            // silently adding nothing — the same shape `RegionMap::try_load` fixed for `.wtr`
            // (#762/#803). `Err` here means the fallback exits this zone's map WOULD have
            // contributed are UNKNOWN, not that this zone genuinely has none; publishing that as an
            // indistinguishable empty contribution is exactly the confident falsehood the
            // agent-honesty invariant forbids. The failure is logged below.
            match eqoxide_core::zone_map::ZoneMap::try_load(&self.maps_dir, &gs.world.zone_name) {
                Ok(zm) => {
                    let before = shared.len();
                    for label in &zm.labels {
                        let lower = label.text.to_lowercase();
                        if !lower.starts_with("to ") { continue; }
                        let dest_zone_id: u16 = if lower.contains("north qeynos") || lower.contains("qeynos2") {
                            2
                        } else if lower.contains("south qeynos") {
                            1 // qeynos south
                        } else {
                            0
                        };
                        if dest_zone_id == 0 { continue; }
                        let dup = shared.iter().any(|zp| {
                            zp.zone_id == dest_zone_id
                                && ((zp.server_x - label.east).powi(2) + (zp.server_y - label.north).powi(2)) < 2500.0
                        });
                        if dup { continue; }
                        shared.push(ZonePoint {
                            iterator: u32::MAX,
                            server_x: label.east,
                            server_y: label.north,
                            server_z: 0.0,
                            heading: 0.0,
                            zone_id: dest_zone_id,
                        });
                        tracing::info!("zone_map: added exit '{}' at ({:.1}, {:.1}) → zone_id={}",
                                  label.text, label.east, label.north, dest_zone_id);
                    }
                    if shared.len() > before {
                        tracing::info!("zone_map: {} fallback exits added (total {})", shared.len() - before, shared.len());
                    }
                }
                Err(e) => {
                    tracing::warn!("zone_map: '{}' fallback exits unavailable: {}", gs.world.zone_name, e);
                }
            }
        } else {
            // Same zone: update server entries but keep map labels.
            let mut shared = self.world.zone_points.lock().unwrap();
            let map_labels: Vec<_> = shared.drain(..)
                .filter(|zp| zp.iterator == u32::MAX)
                .collect();
            shared.extend(gs.world.zone_points.iter().cloned());
            shared.extend(map_labels);
        }
    }

    /// Advances the action loop by one tick, skipping the work gated on `NAV_TICK_MS` if fewer
    /// than 150 ms have elapsed.
    pub fn tick(
        &mut self,
        stream:  &mut EqStream,
        gs:      &mut GameState,
    ) {
        let _action_scope = self.command.actions().drain_scope();
        // #492: drop any A3 pending slot the server never resolved (buy/open/cast) BEFORE the drains
        // re-check the in-flight singleton guard, so a stranded slot from a silent Unconfirmed/202
        // command can't 409-block the next same-type command indefinitely. See `reap_expired_pending`.
        self.reap_expired_pending();

        // Expire stale entries so `recent_attackers` keeps meaning "is swinging at us right now".
        // Unconditional and above every early return, because the consumer this feeds — the
        // `combat`/`attacked` event gate in `packet_handler` — is live whether or not auto-attack
        // is on. (The renderer's #418 override reads the map too, but gates on its own 600 ms
        // window, so this 6 s TTL never changes a frame.) See `ATTACKER_TTL`.
        gs.recent_attackers.retain(|_, t| t.elapsed() < ATTACKER_TTL);

        self.settle_server_acks(gs);
        self.drain_loot(gs);
        self.drain_doors(stream, gs);
        self.drain_quests(stream, gs);
        self.drain_group(stream, gs);
        self.drain_trainer(stream, gs);
        self.drain_zone_cross(stream, gs);
        self.drain_chat(stream, gs);
        self.drain_target(stream, gs);
        self.drain_who_friends(stream);
        self.drain_combat(stream, gs);
        self.drain_pet(stream, gs);
        self.drain_read_book(stream, gs);
        self.drain_rez(stream, gs);
        self.drain_consent_duel(stream, gs);
        self.drain_spellbook(stream, gs);
        self.drain_inspect(stream, gs);
        self.drain_pickup(stream, gs);
        self.drain_drop(stream, gs);
        self.drain_raid(stream, gs);
        self.drain_ability(stream, gs);
        self.drain_social_cmds(stream, gs);
        self.drain_presence(stream, gs);
        self.drain_combine(stream, gs);
        self.drain_guild(stream, gs);
        self.drain_cast(stream, gs);
        self.drain_mem_spell(stream, gs);
        self.drain_sit(stream, gs);
        self.drain_run_mode(stream, gs); // #625 — distinct fn, does not touch any other drain
        self.drain_consider(stream, gs);
        self.drain_merchant(stream, gs);
        self.drain_move_item(stream, gs);
        self.drain_destroy_item(stream, gs);
        self.drain_consume_item(stream, gs);

        // Stream the controller's authoritative position to the server every tick at native cadence
        // (independent of the 150 ms gate below). This is the single position authority.
        self.stream_position(stream, gs);

        if self.last_tick.elapsed().as_millis() < NAV_TICK_MS {
            return;
        }
        self.last_tick = Instant::now();

        // Quest turn-in (POST /give) trade-window state machine. Spans multiple ticks: we must
        // wait for the server's OP_TradeRequestAck (sets gs.trade_ack_ready) between sending the
        // trade request and moving the item into the NPC trade slot. Run on the throttled ~150ms
        // cadence so the per-tick ack timeout count matches the documented ~3s window.
        self.tick_give(stream, gs);

        // #1109: no `drive_auto_target` here. The client does not choose whom to fight — targeting
        // is the agent's decision, made through `/v1/combat/target`(`/name`) and honoured until the
        // agent changes it. See the note above `drive_auto_pet_combat`.
        self.drive_auto_pet_combat(stream, gs);
    }

    // TODO(MVC): this and the other `drain_*` methods below are slot CONSUMERS — they poll a
    // request slot that both UI click-handlers (src/ui/) and the agent ops (`eqoxide-agent-plugin-host`) write
    // into independently today. Program Phase 2 should unify those two producers behind one shared
    // controller-verb call so "click Loot" and "POST /v1/interact/loot" both go through the same
    // code path instead of two independent writers racing into the same `Arc<Mutex<Option<T>>>`.
    /// Settle requests held by the drains below against the server echoes the packet handlers
    /// recorded (#347). A request with no echo is left to the watchdog's `outcome_timeout`.
    fn settle_server_acks(&mut self, gs: &mut GameState) {
        let tracker = self.command.actions();
        for ack in std::mem::take(&mut gs.server_acks) {
            match ack {
                ServerAck::GroupJoined =>
                    tracker.settle_held(Action::GroupAccept, 0, "confirmed", "group_joined"),
                ServerAck::DoorMoved { door_id } =>
                    tracker.settle_held(Action::InteractDoorClick, door_id as u64, "confirmed", "door_moved"),
                ServerAck::LootOpened { corpse_id } =>
                    tracker.settle_held(Action::InteractLoot, corpse_id as u64, "confirmed", "corpse_opened"),
                ServerAck::LootRefused { corpse_id, reason } =>
                    tracker.settle_held(Action::InteractLoot, corpse_id as u64, "refused", reason),
                ServerAck::LootOpenTimedOut { corpse_id } =>
                    tracker.settle_held(Action::InteractLoot, corpse_id as u64, "unconfirmed", "loot_open_timeout"),
                ServerAck::SpellMemorized { slot } =>
                    tracker.settle_held(Action::CombatMemSpell, mem_key(slot, MemorizeAction::Memorize), "confirmed", "spell_memorized"),
                ServerAck::SpellUnmemorized { slot } =>
                    tracker.settle_held(Action::CombatMemSpell, mem_key(slot, MemorizeAction::Forget), "confirmed", "spell_unmemorized"),
            }
        }
    }

    fn drain_loot(&mut self, gs: &mut GameState) {
        // POST /loot: queue the requested corpse onto the existing auto-loot pipeline. The gameplay
        // loop drains pending_loot — sends OP_LootRequest, echoes each OP_LootItem to take it, then
        // OP_EndLootRequest. The 500ms delay (loot_queued_at) lets the server register the corpse.
        if let Some(corpse_id) = self.command.take_loot() {
            gs.pending_loot.push_back(corpse_id);
            self.command.actions().hold_drained(Action::InteractLoot, corpse_id as u64);
            if gs.loot_queued_at.is_none() {
                gs.loot_queued_at = Some(Instant::now());
            }
            tracing::info!("loot: queued corpse_id={} for looting (via POST /loot)", corpse_id);
        }
    }

    fn drain_doors(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // POST /doors/click or a human door click: send OP_ClickDoor. The door opens
        // visually only when the server replies with OP_MoveDoor.
        if let Some(door_id) = self.command.take_door_click() {
            stream.send_app_packet(OP_CLICK_DOOR, &build_click_door(door_id, gs.player_id));
            tracing::info!("EQ: click door_id={}", door_id);
            gs.log_msg("door", &format!("Clicked door {}", door_id));
            self.command.actions().hold_drained(Action::InteractDoorClick, door_id as u64);
        }
    }

    fn drain_quests(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // POST /v1/quests/accept ({"task_id":N}) or /decline (task_id=0): send OP_AcceptNewTask.
        // For a real accept, look up the offering NPC's id from gs.task_offers (task_master_id is
        // required by the struct); a decline sends task_master_id=0 (irrelevant when task_id==0).
        // Either way, the selector window is done with — clear all pending offers.
        if let Some(task_id) = self.command.take_accept_task() {
            let task_master_id = if task_id == 0 {
                0
            } else {
                gs.task_offers.iter().find(|o| o.task_id == task_id).map(|o| o.npc_id).unwrap_or(0)
            };
            stream.send_app_packet(OP_ACCEPT_NEW_TASK, &build_accept_new_task(task_id, task_master_id));
            if task_id == 0 {
                tracing::info!("EQ: quests: declined all pending task offers");
                gs.log_msg("quest", "Declined task offer(s)");
            } else {
                tracing::info!("EQ: quests: accepted task_id={task_id} task_master_id={task_master_id}");
                gs.log_msg("quest", "Accepted task offer");
            }
            gs.task_offers.clear();
        }

        // POST /v1/quests/cancel ({"task_id":N}): abandon an active task. OP_CancelTask addresses
        // the task by its journal sequence_number, not task_id — see build_cancel_task.
        if let Some(task_id) = self.command.take_cancel_task() {
            if let Some(task) = gs.tasks.get(&task_id) {
                let seq = task.sequence_number;
                stream.send_app_packet(OP_CANCEL_TASK, &build_cancel_task(seq));
                tracing::info!("EQ: quests: cancelled task_id={task_id} sequence_number={seq}");
                gs.log_msg("quest", "Cancelled task");
            } else {
                self.command.refuse_drained(Action::QuestCancelTask, "task_missing");
                tracing::warn!("EQ: quests: cancel requested for unknown task_id={task_id} — ignoring");
            }
        }
    }

    // #446: the HUD group window and POST /v1/group/* both write through the shared
    // `CommandState::request_group_*` verbs now, and this drain reads them back via
    // `take_group_*` — one typed surface over each slot instead of two call sites poking the raw
    // `Arc<Mutex<..>>`.
    fn drain_group(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // POST /v1/group/invite {"name":"X"}: send OP_GroupInvite.
        if let Some(target) = self.command.take_group_invite() {
            stream.send_app_packet(OP_GROUP_INVITE, &build_group_invite(&target, &gs.player_name));
            tracing::info!("EQ: group: invited {target}");
            gs.log_msg("group", &format!("Invited {target} to group"));
        }

        // Group accept: send OP_GroupFollow. `pending_invite` is consumed by this request;
        // membership itself is only ever written from the server's roster packets, and the request
        // stays open until OP_GroupAcknowledge settles it (`ServerAck::GroupJoined`).
        if self.command.take_group_accept().is_some() {
            if let Some(inviter) = gs.pending_invite.take() {
                stream.send_app_packet(OP_GROUP_FOLLOW, &build_group_follow(&inviter, &gs.player_name));
                self.command.actions().hold_drained(Action::GroupAccept, 0);
                tracing::info!("EQ: group: accepted invite from {inviter}");
                gs.log_msg("group", &format!("Accepted group invite from {inviter}"));
            } else {
                self.command.refuse_drained(Action::GroupAccept, "no_pending_invite");
            }
        }

        // POST /v1/group/decline: RoF2 has no working OP_GroupCancelInvite, so send a defensive
        // OP_GroupDisband(self, self) cleanup instead.
        if self.command.take_group_decline().is_some() {
            if let Some(inviter) = gs.pending_invite.take() {
                stream.send_app_packet(OP_GROUP_DISBAND, &build_group_disband(&gs.player_name, &gs.player_name));
                tracing::info!("EQ: group: declined invite from {inviter}");
                gs.log_msg("group", &format!("Declined group invite from {inviter}"));
            } else {
                self.command.refuse_drained(Action::GroupDecline, "no_pending_invite");
            }
        }

        // POST /v1/group/leave: send OP_GroupDisband(self, self). If leader with < 3 members this
        // fully disbands the group server-side (no auto handoff — see Global Constraints).
        if self.command.take_group_leave().is_some() {
            stream.send_app_packet(OP_GROUP_DISBAND, &build_group_disband(&gs.player_name, &gs.player_name));
            tracing::info!("EQ: group: left group");
            gs.log_msg("group", "Left group");
        }

        // POST /v1/group/kick {"name":"X"}: send OP_GroupDisband(self, target). agent-ops layer already
        // validated leadership + membership before queuing this.
        if let Some(target) = self.command.take_group_kick() {
            stream.send_app_packet(OP_GROUP_DISBAND, &build_group_disband(&gs.player_name, &target));
            tracing::info!("EQ: group: kicked {target}");
            gs.log_msg("group", &format!("Kicked {target} from group"));
        }

        // POST /v1/group/makeleader {"name":"X"}: send OP_GroupMakeLeader.
        if let Some(target) = self.command.take_group_make_leader() {
            stream.send_app_packet(OP_GROUP_MAKE_LEADER, &build_group_make_leader(&gs.group_leader, &target));
            tracing::info!("EQ: group: transferring leadership to {target}");
            gs.log_msg("group", &format!("Transferred group leadership to {target}"));
        }
    }

    fn drain_trainer(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // POST /v1/trainer/open {"trainer":"X"}: send OP_GMTraining for the resolved NPC spawn id.
        // The server replies OP_GMTraining with the offered caps → apply_gm_training sets gs.trainer_*.
        // Sentinel: Some(0) ENDS the open session (OP_GMEndTraining) — 0 is never a real spawn id;
        // reusing the slot avoids threading one more field through the positional chains (#162).
        if let Some(npc_id) = self.command.take_trainer_open() {
            if npc_id == 0 {
                if let Some(open_npc) = gs.trainer_open.take() {
                    let payload = build_gm_end_training(open_npc, gs.player_id);
                    stream.send_app_packet(OP_GM_END_TRAINING, &payload);
                    gs.trainer_skills.clear();
                    tracing::info!("EQ: trainer: ended training with npc {open_npc}");
                }
            } else {
                stream.send_app_packet(OP_GM_TRAINING, &build_gm_training(npc_id, gs.player_id));
                tracing::info!("EQ: trainer: opening training with npc {npc_id}");
            }
        }

        // POST /v1/trainer/train {"skill_id":N}: send OP_GMTrainSkill to the open trainer. The server
        // raises the skill and echoes OP_SkillUpdate → apply_skill_update reflects the new value.
        if let Some(skill_id) = self.command.take_train_skill() {
            if let Some(npc_id) = gs.trainer_open {
                stream.send_app_packet(OP_GM_TRAIN_SKILL, &build_gm_train_skill(npc_id, skill_id));
                tracing::info!("EQ: trainer: training skill {skill_id} at npc {npc_id}");
                gs.log_msg("trainer", &format!("Training {}", eqoxide_core::skills::skill_name(skill_id).unwrap_or("?")));
            } else {
                self.command.refuse_drained(Action::TrainerTrainReq, "no_trainer_window");
                gs.log_msg("trainer", "Cannot train — no trainer window open");
            }
        }
    }

    fn drain_zone_cross(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Auto zone-cross (native mechanism): when the player stands in a DRNTP zone-line region
        // baked into the zone BSP, resolve its zone-point index to a destination via the
        // OP_SendZonepoints list and send OP_ZONE_CHANGE. The server then matches our real position
        // against the DB trigger and places us at the correct arrival point. Cooldown prevents
        // re-firing while still inside the region right after a crossing.
        {
            const ZONE_CROSS_COOLDOWN_MS: u128 = 10000; // 10 seconds
            // Probe the STANDING CAPSULE SPAN, not the feet point. A DRNTP trigger volume whose
            // lower face floats just above the walkable floor (the qeynos2 KoT waterfall, #266:
            // lower face ≈0.4u over the flat vault floor) sits ABOVE a resting character's feet,
            // so a feet-only `zone_line_at([x,y,player_z])` never fired while standing on the
            // disclosed footprint — only a jump crossed. `zone_line_at_standing` sweeps
            // [feet, feet+height] so the body occupying the trigger fires the crossing, matching
            // the footprint validator (`teleport_pad_source`, which validates at feet+1). This is
            // purely the physical auto-cross from the character's real position — it only
            // makes an agent-driven crossing actually fire (#266).
            //
            // **#713 review round 2, B2 — this probe runs EVERY TICK, deliberately OUTSIDE both the
            // cooldown and the dead guard below.** Inside them, "have I left every zone-line
            // region?" — the question the client TELLS the agent to answer by stepping off the line
            // — was asked once per 10 s cooldown, and the bound-reaching attempt itself stamps that
            // cooldown (`cross_unresolved`, below); so a walk-off/walk-on shorter than the cooldown
            // was sampled ON the line at both ends and cleared NOTHING. The documented recovery did
            // nothing, which is the agent-honesty failure mode (a confident false statement about
            // the client's own recoverability). It also un-gates the re-arm from `is_player_dead`: a
            // corpse off every zone line has ended its stand like anyone else.
            //
            // This does NOT re-open the refire storm the bound exists to close: every path that
            // SENDS is still inside the cooldown guard AND behind `blocks()`; only an observation
            // plus the two resets it licenses were hoisted.
            //
            // LIMIT: "no zone-line region here" is not the same claim as "the character is
            // physically off every zone line". `zone_line_at_standing` also reads `None` when
            // `self.collision` is absent (no grid loaded yet) or the zone has no `.wtr` (a v1 map,
            // no water/region layer). Benign here (the hoisted statements only ever CLEAR), but not
            // a physics guarantee.
            //
            // The `eqoxide-core` property test (`auto_cross_attempts_are_bounded_per_stand_713`)
            // already modelled it this way — its `Tick::Off` arm clears the tally on EVERY off tick.
            // The model was right and the code was not; before this the two disagreed.
            let index = self.collision.read().unwrap().as_ref()
                .and_then(|c| c.zone_line_at_standing([gs.player_x, gs.player_y, gs.player_z]));
            if index.is_none() {
                // Off every zone-line region — re-arm the one-shot gated-refusal report so the
                // NEXT time the character stands on a gated line it is told again (#683 F1), and
                // re-arm the #713 attempt bound: the stand it counts has ended, so a character
                // that walks away and comes back gets its full allowance again. This is the
                // intended escape hatch from a bound that turned out to be too low, and it is
                // why a small bound is the safe direction (see `MAX_CROSS_ATTEMPTS`).
                self.gated_cross_reported = None;
                gs.zone_cross_attempts = None;
            }
            // A dead corpse standing in a zone-line region must NOT auto-zone (#238) — this fires purely
            // from physical position, so a character killed right at a boundary would cross while dead.
            if !gs.is_player_dead() && self.last_zone_cross.elapsed().as_millis() > ZONE_CROSS_COOLDOWN_MS {
                if let Some(index) = index {
                    // #713 item 1 (the #683 review's F3) — THE BOUND. A character left standing in a
                    // region the server refuses to zone used to re-request every cooldown for as long
                    // as it stood there, and every attempt is a server-side anomaly event. Stop after
                    // `MAX_CROSS_ATTEMPTS` attempts during one continuous stand on zone-line
                    // geometry. The allowance is per STAND and not per region index — a per-index
                    // tally leaks on an alternating stand between two adjacent DRNTP boxes, which the
                    // `eqoxide-core` property test found; see `CrossAttempts`.
                    //
                    // The tally counts ATTEMPTS, not denial echoes — see `CrossAttempts` for why
                    // (an OP_ZoneChange carries no correlation id, and a denial counter is blind to
                    // the server answering nothing at all, which refires identically). It is bumped
                    // only when a packet actually went out: `perform_cross`'s SAME-ZONE branch sends
                    // none (it is a pure in-zone teleport, #368), and bounding that would change
                    // intra-zone translocator behaviour, which #713 explicitly must not touch.
                    if gs.zone_cross_attempts.is_some_and(|t| t.blocks()) {
                        // Terminal. Deliberately SILENT here: the message log was written once at
                        // the moment the bound was reached (below) — repeating the line every
                        // cooldown would be the same noise.
                        tracing::debug!("zone_cross: auto-cross at region index={index} is stopped \
                                         (attempt limit reached this stand)");
                    } else {
                        // Resolve the region's destination zone + arrival coords. `None` = no advertised
                        // zone point for this index (a bake/advertise data gap, #683) → fall back to the
                        // retail server-resolved crossing, gated by `classify_unresolved_cross`.
                        let sent = match self.resolve_cross_destination(index) {
                            // `perform_cross` returns true for the same-zone in-zone teleport, which
                            // sends NOTHING — so it is not an attempt for the bound's purposes.
                            Some((dest_zone, dest_pos)) =>
                                !self.perform_cross(stream, gs, index, dest_zone, dest_pos),
                            None => self.cross_unresolved(stream, gs, index),
                        };
                        if sent {
                            let tally = CrossAttempts::record(gs.zone_cross_attempts, index);
                            gs.zone_cross_attempts = Some(tally);
                            if tally.blocks() {
                                // Reached the bound on THIS attempt — fires exactly once per stand,
                                // because the guard above short-circuits every later tick and so
                                // nothing records again. An agent that only reads the message log
                                // must be told the retrying has ENDED; going quiet would replace an
                                // infinite retry with a silent nothing, which is worse (it would
                                // wait forever for a crossing that will never be attempted again).
                                gs.log_msg("zone", &format!(
                                    "Stopped trying to cross this zone line — {} attempts while \
                                     standing here did not cross. Step off every zone line and back on to \
                                     try again.",
                                    tally.count()));
                                tracing::info!("zone_cross: STOP — {} auto-cross attempts this stand \
                                                (last at region index={index}) did not cross; not \
                                                retrying until the character leaves every zone-line \
                                                region (#713)", tally.count());
                            }
                        }
                    }
                }
            }
        }

        // NOTE: server-initiated zone changes (GM #zone, portal doors, spell ports/gate/evac) are
        // answered by the gameplay.rs OP_REQUEST_CLIENT_ZONE_CHANGE handler, which echoes the
        // server's real zone_id via build_zone_change. This block USED to re-send via
        // send_zone_change_packet, but #199 changed that to always emit zoneID=0 (the resolve-from-
        // position sentinel, correct only for client-initiated WALK-IN crossings). That misrouted
        // every server-initiated teleport to a wrong zone (#235) — so it's removed; the wire
        // zoneID=0 path is now confined to /v1/move/zone_cross.
    }

    fn drain_chat(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Check hail request — say "Hail, <name>" so the NPC fires its hail script. The server only
        // runs an NPC's EVENT_SAY on the player's CURRENT TARGET (client.cpp: `Mob* t = GetTarget()`),
        // so we must target the NPC FIRST, in the same tick and before the say packet, or the hail is
        // silently ignored (#130). The target packet precedes the say on the ordered stream, so the
        // server has GetTarget()==the NPC when it processes the say.
        let mut hail_req = self.command.take_hail();
        // refuse a hail that names an untargetable spawn, since the say would reach the previous
        // server target
        let untargetable_id = hail_req.as_ref()
            .and_then(|(_, spawn_id)| *spawn_id)
            .filter(|id| gs.world.entities.get(id).is_some_and(|e| e.untargetable));
        if let Some(id) = untargetable_id {
            self.command.refuse_drained(Action::InteractHail, "hail_untargetable");
            tracing::info!("EQ: hail spawn_id={} REFUSED — untargetable", id);
            hail_req = None;
        }
        if let Some((name, spawn_id)) = hail_req {
            // A hail starts a FRESH interaction — drop any saylink choices left over from a prior
            // NPC (or a system/command message). Otherwise `/observe/dialogue` leaks the last
            // choices indefinitely, since they're only ever overwritten when a new say-line carries
            // saylinks and never cleared (#274). The hailed NPC's own reply repopulates them.
            gs.dialogue_choices.clear();
            if let Some(id) = spawn_id {
                gs.set_target(id); // also clears stale con/attitude from any prior target (#323)
                stream.send_app_packet(OP_TARGET_MOUSE, &build_target_packet(id));
            }
            let msg = format!("Hail, {}", name);
            let pkt = build_say_packet(&gs.player_name, &name, &msg);
            tracing::info!("EQ: hailing '{}' (target={:?}, say): {}", name, spawn_id, msg);
            stream.send_app_packet(OP_CHANNEL_MESSAGE, &pkt);
            let line = format!("You say, '{}'", msg);
            gs.log_msg("chat", &line);
        }

        // Check say request — arbitrary Say text (HUD say box / quest keyword follow-up).
        let say_text = self.command.take_say();
        if let Some(text) = say_text {
            // run the `/camp` chat keyword here rather than broadcast the text
            let mut words = text.trim().splitn(2, char::is_whitespace);
            if words.next().is_some_and(|word| word.eq_ignore_ascii_case("/camp")) {
                match CampTarget::parse(words.next().unwrap_or("")) {
                    Some(target) => {
                        self.command.request_camp(CampCmd::Toggle(target));
                        tracing::info!("EQ: /camp chat command — toggling camp");
                    }
                    None => gs.log_msg("system", "Usage: /camp [desktop]"),
                }
            } else {
                let pkt = build_say_packet(&gs.player_name, "", &text);
                tracing::info!("EQ: say: {}", text);
                stream.send_app_packet(OP_CHANNEL_MESSAGE, &pkt);
                let line = format!("You say, '{}'", text);
                gs.log_msg("chat", &line);
            }
        }

        // Check dialogue-click request (POST /v1/interact/dialogue, or a GUI click): "click" a
        // parsed saylink by sending OP_ItemLinkClick with its ids. The server resolves the phrase
        // from its saylink table and processes it as if we said it to the NPC (#120).
        let click = self.command.take_dialogue_click();
        if let Some(c) = click {
            let pkt = build_item_link_click(c.item_id, &c.augments, c.link_hash, c.icon);
            tracing::info!("EQ: dialogue click: '{}' (sayid={})", c.text, c.augments[0]);
            stream.send_app_packet(OP_ITEM_LINK_CLICK, &pkt);
            let line = format!("You say, '{}'", c.text);
            gs.log_msg("chat", &line);
        }

        // Drain queued outgoing chat (POST /tell|/ooc|/shout|/group): build + send OP_ChannelMessage.
        // #446: both the Chat window and the POST handlers write through the shared
        // `CommandState::request_chat_send` verb now; this drains the whole FIFO queue at once via
        // `take_chat_send` (same `std::mem::take` behavior the raw slot drain had).
        let outgoing: Vec<eqoxide_ipc::ChatSend> = self.command.take_chat_send();
        for c in outgoing {
            let pkt = build_channel_message(&gs.player_name, &c.to, c.chan, &c.text);
            stream.send_app_packet(OP_CHANNEL_MESSAGE, &pkt);
            let label = match c.chan { 7 => format!("tell {}", c.to), 5 => "ooc".into(),
                                       3 => "shout".into(), 2 => "group".into(), 0 => "guild".into(),
                                       n => format!("chan{n}") };
            tracing::info!("EQ: {} -> {}", label, c.text);
            // Native-style local echo, logged under the channel's kind so the chat window
            // tab-filters and colors it like the matching incoming traffic.
            let (kind, line): (&str, String) = match c.chan {
                7 => ("tell",  format!("You told {}, '{}'", c.to, c.text)),
                5 => ("ooc",   format!("You say out of character, '{}'", c.text)),
                3 => ("shout", format!("You shout, '{}'", c.text)),
                2 => ("group", format!("You tell your party, '{}'", c.text)),
                0 => ("guild", format!("You say to your guild, '{}'", c.text)),
                _ => ("chat",  format!("You {}: {}", label, c.text)),
            };
            gs.log_msg(kind, &line);
        }
    }

    fn drain_target(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Check target request — set target + auto-consider it (con color comes back as
        // an OP_CONSIDER reply, handled in packet_handler). GameState::set_target seeds
        // target_name/target_hp_pct (name/HP — update_hp/update_hp_pct then keep target_hp_pct
        // live as combat HP updates arrive) AND clears target_con
        // so the PREVIOUS target's con can't survive a re-target (eqoxide#323).
        let target_id = self.command.take_target();
        if let Some(id) = target_id {
            // Never adopt a spawn that isn't in the zone. POST /v1/combat/target 404s on an unknown
            // id, but the entity could still despawn between the op check and this drain — and the
            // server silently IGNORES an OP_TargetMouse for an unknown id, so calling set_target
            // anyway would leave the client believing in a target the server never set. Say so
            // instead of lying. The player's own spawn is legal and is absent from `entities`. (#348)
            if id != gs.player_id && !gs.world.entities.contains_key(&id) {
                self.command.refuse_drained(Action::CombatTarget, "target_missing");
                let text = format!("Cannot target spawn {id}: it is not in this zone.");
                gs.log_msg("combat", &text);
                gs.push_event("combat", "target_failed", "", true, &text);
                tracing::info!("EQ: target spawn_id={} REFUSED — not in the entity list", id);
            } else if gs.world.entities.get(&id).is_some_and(|e| e.untargetable) {
                self.command.refuse_drained(Action::CombatTarget, "target_untargetable");
                let text = format!("Cannot target spawn {id}: it cannot be targeted.");
                gs.log_msg("combat", &text);
                gs.push_event("combat", "target_failed", "", true, &text);
                tracing::info!("EQ: target spawn_id={} REFUSED — untargetable", id);
            } else {
                gs.set_target(id);
                stream.send_app_packet(OP_TARGET_MOUSE, &build_target_packet(id));
                stream.send_app_packet(OP_CONSIDER, &build_consider_packet(gs.player_id, id));
                tracing::info!("EQ: target spawn_id={} + consider", id);
            }
        }
    }

    // #446: GET /v1/observe/who and the /v1/social/friends presence poll now register their
    // oneshot senders through the shared `CommandState::request_who`/`request_friends_who` verbs,
    // and this drain reads them back via `take_who_req`/`take_friends_req`.
    fn drain_who_friends(&mut self, stream: &mut EqStream) {
        // Check /who all request (#300) — send OP_WhoAllRequest (server-wide, type=3); the oneshot
        // sender is held in `pending_who` until OP_WhoAllResponse arrives (see `fulfill_who`). A newer
        // request supersedes an in-flight one (its sender drops → that GET times out).
        if let Some(tx) = self.command.take_who_req() {
            stream.send_app_packet(OP_WHO_ALL_REQUEST, &build_who_all_request(3));
            self.pending_who = Some(tx);
            self.expecting_friends = false; // the next OP_WhoAllResponse is a /who all, not a friends poll
            tracing::info!("EQ: sent OP_WhoAllRequest (/who all)");
        }

        // Check friends-presence request (#301) — send OP_FriendsWho with the client-local friends
        // string; the reply arrives as OP_WhoAllResponse (online subset), routed to `fulfill_friends`
        // by the `expecting_friends` flag. Mirrors the /who all path above.
        if let Some(tx) = self.command.take_friends_req() {
            let names = self.social.friends_list.lock().unwrap().clone();
            stream.send_app_packet(OP_FRIENDS_WHO, &build_friends_who(&names));
            self.pending_friends = Some(tx);
            self.expecting_friends = true;
            tracing::info!("EQ: sent OP_FriendsWho ({} friend(s))", names.len());
        }
    }

    // #446: the HUD attack button and POST /v1/combat/attack now both write through the shared
    // `CommandState::request_attack` verb, and this drain reads it back via `take_attack` — one
    // typed surface over the slot instead of two call sites poking the raw `Arc<Mutex<..>>`.
    fn drain_combat(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Check attack request — send OP_AUTO_ATTACK(1) to start, OP_AUTO_ATTACK(0) to stop.
        // Server expects exactly 4 bytes; byte[0]=1 enables, byte[0]=0 disables.
        let attack_req = self.command.take_attack();
        if let Some(on) = attack_req {
            self.auto_attack = on;
            let payload = [if on { 1u8 } else { 0u8 }, 0, 0, 0];
            stream.send_app_packet(OP_AUTO_ATTACK, &payload);
            gs.auto_attack = on;
            tracing::info!("EQ: auto-attack {}", if on { "ON" } else { "OFF" });
        }
    }

    fn drain_pet(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // POST /v1/pet/command or a Pet-window button: send one OP_PetCommands for the player's
        // pet. PET_ATTACK aims at the current target (like the auto-pet path); every other command
        // (back off / follow / guard / sit) targets 0 — the server acts on the pet itself.
        let pet_cmd = self.command.take_pet_command();
        if let Some(cmd) = pet_cmd {
            let cmd = cmd as u32;
            if gs.pet_id.is_none() {
                self.command.refuse_drained(Action::CombatPetCmd, "no_pet");
                gs.log_msg("pet", "You have no pet");
            } else if cmd == PET_ATTACK {
                match gs.target_id.filter(|&t| t != 0) {
                    Some(tid) => {
                        stream.send_app_packet(OP_PET_COMMANDS, &build_pet_command(PET_ATTACK, tid));
                        // Keep the auto-pet-combat dedupe in sync so it doesn't immediately
                        // re-issue (or back-off-cancel) the manual order.
                        self.last_pet_target = Some(tid);
                        tracing::info!("EQ: pet command attack → target {tid}");
                        gs.log_msg("pet", "Pet attack ordered");
                    }
                    None => {
                        self.command.refuse_drained(Action::CombatPetCmd, "no_target");
                        gs.log_msg("pet", "Pet attack: no target");
                    },
                }
            } else {
                stream.send_app_packet(OP_PET_COMMANDS, &build_pet_command(cmd, 0));
                if cmd == PET_BACKOFF { self.last_pet_target = None; }
                tracing::info!("EQ: pet command {cmd}");
                gs.log_msg("pet", &format!("Pet command sent ({})", match cmd {
                    PET_BACKOFF => "back off", PET_FOLLOWME => "follow",
                    PET_GUARDHERE => "guard here", PET_SIT => "sit", _ => "other",
                }));
            }
        }
    }

    /// `interact.rez {accept}` (#1236): answer the held resurrection offer with OP_RezzAnswer. The
    /// offer is consumed either way. The `rez` event means the answer was sent, not that the server
    /// honored it; an accepted rez is completed server-side.
    fn drain_rez(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        let Some(accept) = self.command.take_rez() else { return };
        let Some(offer) = gs.rez_offer.take() else {
            self.command.refuse_drained(Action::InteractRez, "no_rez_offer");
            return;
        };
        stream.send_app_packet(OP_REZZ_ANSWER, &build_rez_answer(&offer, accept));
        let verb = if accept { "accepted" } else { "declined" };
        gs.push_event("rez", verb, &offer.rezzer, true, &format!("You {verb} {}'s resurrection", offer.rezzer));
        tracing::info!("EQ: rez {verb} from '{}' spell={}", offer.rezzer, offer.spell_id);
    }

    /// `combat.delete_spell` / `combat.swap_spell` (#1237). Slots are re-checked against the book
    /// size; the server silently drops anything out of range. The outcome is the server's reply,
    /// reported as a `spellbook` event by the packet handler, so "sent" is not logged as success.
    fn drain_spellbook(&mut self, stream: &mut EqStream, _gs: &mut GameState) {
        use eqoxide_ipc::SpellbookCmd;
        let Some(cmd) = self.command.take_spellbook() else { return };
        match cmd {
            SpellbookCmd::Delete(slot) if u32::from(slot) < SPELLBOOK_SLOTS => {
                stream.send_app_packet(OP_DELETE_SPELL, &build_delete_spell(slot));
                tracing::info!("EQ: delete spell book slot {slot}");
            }
            SpellbookCmd::Swap(from, to) if from != to && from < SPELLBOOK_SLOTS && to < SPELLBOOK_SLOTS => {
                stream.send_app_packet(OP_SWAP_SPELL, &build_swap_spell(from, to));
                tracing::info!("EQ: swap spell book slots {from} <-> {to}");
            }
            _ => self.command.refuse_drained(Action::CombatSpellbook, "bad_slot"),
        }
    }

    /// `interact.inspect {id}` (#1235): ask the server for another player's equipment. Only known
    /// players are asked (the server ignores anything else without a reply, which would leave the
    /// request pending forever). The answer arrives later as OP_InspectAnswer.
    fn drain_inspect(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        let Some(id) = self.command.take_inspect() else { return };
        if id == gs.player_id || !gs.world.entities.get(&id).is_some_and(|e| !e.is_npc) {
            self.command.refuse_drained(Action::InteractInspect, "not_a_player");
            return;
        }
        stream.send_app_packet(OP_INSPECT_REQUEST, &build_inspect_request(id, gs.player_id));
        gs.inspect_pending = Some(id);
        gs.inspect_result = None;
        tracing::info!("EQ: inspect spawn_id={id}");
    }

    /// `interact.pickup {id}` (#1229): click the ground item. The server answers by putting it on the
    /// cursor and broadcasting the click back, which `apply_click_object` turns into the removal.
    fn drain_pickup(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        let Some(id) = self.command.take_pickup() else { return };
        let Some(obj) = gs.ground_objects.get(&id) else {
            self.command.refuse_drained(Action::InteractPickup, "no_such_object");
            return;
        };
        if obj.object_type != eqoxide_core::game_state::OBJECT_TYPE_GROUND_ITEM {
            self.command.refuse_drained(Action::InteractPickup, "not_an_item");
            return;
        }
        stream.send_app_packet(OP_CLICK_OBJECT, &build_click_object(id, gs.player_id));
        tracing::info!("EQ: pickup click on ground object {id} '{}'", obj.name);
    }

    /// `interact.drop` (#1229): drop the cursor item. The server ignores the payload and runs
    /// `DropItem` on whatever is on the cursor, so nothing is sent when the cursor is empty.
    fn drain_drop(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        let Some(_) = self.command.take_drop() else { return };
        if !gs.inventory.iter().any(|i| i.slot == 33) {
            self.command.refuse_drained(Action::InteractDrop, "cursor_empty");
            return;
        }
        stream.send_app_packet(OP_GROUND_SPAWN, &[0u8; 4]);
        tracing::info!("EQ: dropped the cursor item");
    }

    /// `combat.ability` (#1227): send the ability's opcode. Re-checks the skill (it can change, or
    /// the op's snapshot can be stale) and refuses locally rather than sending a request the server
    /// would silently ignore. The `ability_sent` event means "sent", not "worked": the outcome is the
    /// server's (success/failure text in the message log, `ability_cooldown`, `bind_wound_*`).
    fn drain_ability(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        let Some((ability, target)) = self.command.take_ability() else { return };
        let skill = gs.player_skills.get(ability.skill_id() as usize).copied().unwrap_or(0);
        if skill == 0 {
            self.command.refuse_drained(Action::CombatAbility, "no_skill");
            return;
        }
        // Bind Wound with no target bandages the player.
        let target = if target == 0 && ability == eqoxide_core::skills::Ability::BindWound { gs.player_id } else { target };
        if ability.needs_target() && target == 0 {
            self.command.refuse_drained(Action::CombatAbility, "no_target");
            return;
        }
        let (opcode, payload) = build_ability(ability, gs.player_id, target);
        stream.send_app_packet(opcode, &payload);
        gs.push_event("combat", "ability_sent", ability.name(), true, &format!("You use {}", ability.name()));
        tracing::info!("EQ: ability {} target={target}", ability.name());
    }

    /// `consent.*` / `duel.*` (#1234). Each command is re-checked against live state and refused
    /// locally rather than sending something the server would drop or choke on: the server does not
    /// null-check a duel target, so a challenge only goes out for a spawn we know is another player.
    fn drain_consent_duel(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        use eqoxide_ipc::ConsentDuelCmd as C;
        let Some(cmd) = self.command.take_consent_duel() else { return };
        let me = gs.player_id;
        let refuse = |this: &mut Self, why: &str| this.command.refuse_drained(Action::ConsentDuel, why);
        match &cmd {
            C::Consent(n) | C::ConsentDeny(n) => {
                if n.eq_ignore_ascii_case(&gs.player_name) { return refuse(self, "self"); }
                let op = if matches!(cmd, C::Consent(_)) { OP_CONSENT } else { OP_CONSENT_DENY };
                stream.send_app_packet(op, &build_consent(n));
            }
            C::DuelRequest(id) => {
                let is_player = gs.world.entities.get(id).is_some_and(|e| !e.is_npc);
                if *id == 0 || *id == me || !is_player { return refuse(self, "not_a_player"); }
                if gs.duel_opponent.is_some() { return refuse(self, "already_dueling"); }
                stream.send_app_packet(OP_REQUEST_DUEL, &build_duel_pair(*id, me));
                gs.duel_outgoing = Some(*id);
            }
            C::DuelAccept | C::DuelDecline => {
                let Some(challenger) = gs.duel_challenger.take() else { return refuse(self, "no_duel_request") };
                if matches!(cmd, C::DuelAccept) {
                    stream.send_app_packet(OP_DUEL_ACCEPT, &build_duel_pair(challenger, me));
                } else {
                    stream.send_app_packet(OP_DUEL_DECLINE, &build_duel_decline(me, challenger));
                }
            }
        }
        tracing::info!("EQ: consent/duel command {cmd:?}");
    }

    /// `raid.*` (#1230): one command per tick, all on OP_RaidInvite. Names follow the server's
    /// handler: an accept names the inviter in `player_name` and ourselves in `leader_name`; a
    /// leave names ourselves in both; a leader change names the new leader in `leader_name`.
    fn drain_raid(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        use eqoxide_ipc::RaidCmd;
        let Some(cmd) = self.command.take_raid() else { return };
        let me = gs.player_name.clone();
        let in_raid = !gs.raid_leader.is_empty();
        let pkt = match &cmd {
            RaidCmd::Invite(t) => {
                let code = if in_raid { action::CMD_INVITE_EXISTING } else { action::CMD_INVITE };
                build_raid_command(code, t, &me)
            }
            RaidCmd::Accept => {
                let Some(inviter) = gs.raid_invite.take() else {
                    self.command.refuse_drained(Action::RaidCommand, "no_raid_invite");
                    return;
                };
                build_raid_command(action::CMD_ACCEPT, &inviter, &me)
            }
            RaidCmd::Leave => {
                if !in_raid {
                    self.command.refuse_drained(Action::RaidCommand, "not_in_raid");
                    return;
                }
                build_raid_command(action::DISBAND, &me, &me)
            }
            RaidCmd::MakeLeader(t) => build_raid_command(action::MAKE_LEADER, &me, t),
        };
        stream.send_app_packet(OP_RAID_INVITE, &pkt);
        tracing::info!("EQ: raid command {cmd:?}");
    }

    /// `/assist`, `/random`, `/emote` (#1233). Assist is two-phase: the request goes out here, and the
    /// server's OP_Assist reply (parked on `gs.assist_reply`) is adopted below — only then is our
    /// target set, and a 0 reply is reported as a failure rather than silently ignored.
    fn drain_social_cmds(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        if let Some(id) = self.command.take_assist() {
            stream.send_app_packet(OP_ASSIST, &build_assist(id));
            tracing::info!("EQ: assist spawn_id={id}");
        }
        if let Some((low, high)) = self.command.take_random() {
            stream.send_app_packet(OP_RANDOM_REQ, &build_random_req(low, high));
            tracing::info!("EQ: random {low}-{high}");
        }
        if let Some(text) = self.command.take_emote() {
            stream.send_app_packet(OP_EMOTE, &build_emote(&text));
            tracing::info!("EQ: emote {text:?}");
        }
        if let Some(id) = gs.assist_reply.take() {
            if id == 0 {
                let text = "Assist failed: that mob has no target, or is out of range.";
                gs.log_msg("combat", text);
                gs.push_event("combat", "assist_failed", "", true, text);
            } else if id != gs.player_id && !gs.world.entities.contains_key(&id) {
                let text = format!("Assist named spawn {id}, which is not in this zone; target unchanged.");
                gs.log_msg("combat", &text);
                gs.push_event("combat", "assist_failed", "", true, &text);
            } else {
                gs.set_target(id);
                stream.send_app_packet(OP_TARGET_MOUSE, &build_target_packet(id));
                stream.send_app_packet(OP_CONSIDER, &build_consider_packet(gs.player_id, id));
                let name = gs.target_name.clone().unwrap_or_default();
                gs.push_event("combat", "assist_target", &name, true, &format!("Assisting: now targeting {name} (spawn {id})"));
            }
        }
    }

    /// `/afk`, `/anon`, `/roleplay` (#1232): OP_SpawnAppearance types 24 (AFK 0/1) and 21 (anonymous
    /// 0/1/2). The server does not echo either to the sender, so the flags are recorded at send time.
    /// Roleplay is refused while anon is on (re-checked here: it can change after op validation).
    fn drain_presence(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        let Some((afk, anon)) = self.command.take_presence() else { return };
        if anon == Some(2) && gs.anon_mode == 1 {
            self.command.refuse_drained(Action::SocialPresence, "anon_on");
            return;
        }
        let me = gs.player_id as u16;
        if let Some(afk) = afk {
            stream.send_app_packet(OP_SPAWN_APPEARANCE, &build_spawn_appearance_packet(me, 24, u32::from(afk)));
            gs.afk = afk;
        }
        if let Some(mode) = anon {
            stream.send_app_packet(OP_SPAWN_APPEARANCE, &build_spawn_appearance_packet(me, 21, u32::from(mode)));
            gs.anon_mode = mode;
        }
        tracing::info!("EQ: presence afk={afk:?} anon={anon:?}");
    }

    /// `tradeskill.combine` (#1228): OP_TradeSkillCombine for a carried container. Re-checks that the
    /// container still holds an item (it can be moved between op validation and the drain).
    fn drain_combine(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        let Some(slot) = self.command.take_combine() else { return };
        if !gs.inventory.iter().any(|i| i.slot == slot as i32) {
            self.command.refuse_drained(Action::TradeskillCombine, "no_container");
            return;
        }
        stream.send_app_packet(OP_TRADESKILL_COMBINE, &build_combine(slot));
        tracing::info!("EQ: tradeskill combine container slot={slot}");
    }

    fn drain_read_book(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // POST /v1/interact/read {"slot":N}: read a book/note. Look up the item at that wire slot;
        // if it carries a Filename it's readable, so send OP_ReadBook with that filename and the
        // server replies with the text (apply_read_book stores it → GET /v1/observe/item_text). (#288)
        let read_slot = self.command.take_read_book();
        if let Some(slot) = read_slot {
            match gs.inventory.iter().find(|i| i.slot == slot) {
                Some(item) if !item.filename.is_empty() => {
                    let pkt = build_read_book_packet(slot as i16, gs.player_id, &item.filename);
                    stream.send_app_packet(OP_READ_BOOK, &pkt);
                    tracing::info!("EQ: read book slot={} file='{}'", slot, item.filename);
                }
                Some(_) => {
                    self.command.refuse_drained(Action::InteractReadBook, "item_not_readable");
                    gs.log_msg("book", &format!("Item in slot {slot} is not readable"));
                },
                None => {
                    self.command.refuse_drained(Action::InteractReadBook, "item_missing");
                    gs.log_msg("book", &format!("No item in slot {slot} to read"));
                },
            }
        }
    }

    // #446: POST /v1/guild/* now writes through the shared `CommandState::request_guild_action`
    // verb (which also preserves the original "one pending action at a time" CONFLICT check), and
    // this drain reads it back via `take_guild_action`.
    fn drain_guild(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // POST /v1/guild/{invite,accept,leave,remove}: one queued guild action → the matching RoF2
        // guild opcode. Invite/remove/leave share GuildCommand_Struct; accept replies to a captured
        // pending invite with GuildInviteAccept_Struct. (#295)
        let guild_action = self.command.take_guild_action();
        if let Some(action) = guild_action {
            const GUILD_RECRUIT: u32 = 8; // default rank for a fresh invite (RoF2 0-8 scale)
            match action {
                eqoxide_ipc::GuildAction::Invite(name) => {
                    let pkt = build_guild_invite(&name, &gs.player_name, gs.player_guild_id, GUILD_RECRUIT);
                    stream.send_app_packet(OP_GUILD_INVITE, &pkt);
                    gs.log_msg("guild", &format!("Inviting {name} to the guild"));
                    tracing::info!("EQ: guild invite -> {name}");
                }
                eqoxide_ipc::GuildAction::Remove(name) => {
                    let pkt = build_guild_remove(&name, &gs.player_name, gs.player_guild_id);
                    stream.send_app_packet(OP_GUILD_REMOVE, &pkt);
                    gs.log_msg("guild", &format!("Removing {name} from the guild"));
                    tracing::info!("EQ: guild remove -> {name}");
                }
                eqoxide_ipc::GuildAction::Leave => {
                    // Self-leave: othername == myname.
                    let pkt = build_guild_remove(&gs.player_name, &gs.player_name, gs.player_guild_id);
                    stream.send_app_packet(OP_GUILD_REMOVE, &pkt);
                    gs.log_msg("guild", "Leaving guild");
                    tracing::info!("EQ: guild leave");
                }
                eqoxide_ipc::GuildAction::Accept => match gs.pending_guild_invite.take() {
                    Some((inviter, guild_id, rank)) => {
                        let pkt = build_guild_invite_accept(&inviter, &gs.player_name, rank, guild_id);
                        stream.send_app_packet(OP_GUILD_INVITE_ACCEPT, &pkt);
                        gs.log_msg("guild", &format!("Accepting guild invite from {inviter}"));
                        tracing::info!("EQ: guild accept from {inviter} (guild_id={guild_id})");
                    }
                    None => {
                        self.command.refuse_drained(Action::GuildAction, "no_pending_invite");
                        gs.log_msg("guild", "No pending guild invite to accept");
                    },
                },
            }
        }
    }

    fn drain_cast(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Cast a memorized spell gem (FIRE-AND-FORGET UI path). Target priority, ST_SELF/beneficial
        // self-targeting, empty-gem / stale-clicky refusal, and the wire packet all live in
        // `send_cast` now (shared with the awaited path below so both emit byte-identical traffic).
        // The fire-and-forget path ignores the returned `CastSend`: a never-started refusal records
        // `finish_cast(cast_failed)` inside `send_cast` for the agent to read (#348) — but ONLY when no
        // awaited cast is parked. That write lands in `gs.last_cast`, and a parked awaited cast's
        // `fulfill_cast` correlates on `last_cast`, so a UI never-started write during a park would
        // resolve the awaited cast as a bogus `Refused` (#448 review). `pending_cast.is_none()`
        // gates the write off exactly when it could cross-talk; the wire packet is unaffected.
        if let Some(req) = self.command.take_cast() {
            let _ = send_cast(stream, gs, req, self.pending_cast.is_none());
        }

        // Cast (AWAITED, honest Command-with-result path — POST /v1/combat/cast, #448): emit the SAME
        // wire traffic as the fire-and-forget path above via `send_cast`, then act on whether the cast
        // STARTED. A never-started refusal (empty gem / stale clicky) is `Refused` IMMEDIATELY — the
        // cast definitively did not happen, so 409 is honest, not a 202 "unknown". A started cast PARKS
        // the op-side `oneshot::Sender` in `pending_cast`; the resolving outcome is fired later by
        // `fulfill_cast` when `gs.last_cast` transitions (completed → Resolved(completed), fizzle/
        // interrupt → Resolved(that outcome), a server refusal after parking → Refused, an unexplained
        // end → Unconfirmed), or a zone change / op timeout → Unconfirmed.
        //
        // SINGLETON-in-flight (reject-while-parked): casting is naturally serial (one cast bar), and a
        // cast's terminal outcome carries NO per-request token, so two awaited casts in flight at once
        // would be indistinguishable at the `last_cast` transition — the first's outcome could resolve
        // the second caller's Sender. So when a cast is already parked we do NOT supersede it and do
        // NOT send any wire packet: we immediately answer the NEW request `Refused`. Because no packet
        // went out, the cast DEFINITIVELY did not happen — 409, not a 202 "unknown". See
        // `eqoxide_command::result` for the discipline shared with buy/give. (Known residual: a UI
        // fire-and-forget cast concurrent with a parked awaited cast could still have its outcome
        // resolve the awaited cast — but the server serialises the cast bar, so a second cast can't
        // even start until the first frees it; very low likelihood, and it cannot fabricate success.)
        if let Some((req, tx)) = self.command.take_cast_await() {
            if self.pending_cast.is_some() {
                let _ = tx.send(eqoxide_command::CommandResult::Refused(
                    "a cast is already in flight; retry after it resolves".into()));
                tracing::info!("EQ: awaited cast REJECTED — one already in flight");
            } else {
                // `record_never_started = false`: the awaited path reports a never-started refusal via
                // its own `Sender` (below), so it does not need — and must not make — the `last_cast`
                // write, keeping the cast machinery's published outcome untouched by a queued refusal.
                match send_cast(stream, gs, req, false) {
                    CastSend::Started => {
                        self.pending_cast = Some(PendingCast { tx, sent_at: Instant::now() });
                        tracing::info!("EQ: awaited cast parked — awaiting outcome");
                    }
                    CastSend::NeverStarted(reason) => {
                        let _ = tx.send(eqoxide_command::CommandResult::Refused(reason));
                    }
                }
            }
        }
    }

    fn drain_mem_spell(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Scribe a scroll into the spellbook (scribing=0) or memorize a known spell into a gem
        // (scribing=1) — OP_MemorizeSpell. The server validates (you hold the scroll / know the
        // spell) and pushes OP_MemorizeSpell back, which updates gs.mem_spells for the gem case.
        let mem_req = self.command.take_mem_spell();
        if let Some((slot, spell_id, scribing, from)) = mem_req {
            let Some(action) = MemorizeAction::from_wire(scribing) else {
                tracing::warn!("EQ: dropping OP_MemorizeSpell request with unknown scribing={scribing}");
                return;
            };
            // Scribing (0) only takes effect on the scroll sitting on the CURSOR: the RoF2 server
            // reads m_inv[slotCursor] and ignores the packet otherwise (silent fail, eqoxide#11).
            // So move the scroll from its inventory slot → cursor first (same tick; the server
            // processes packets in order, so the cursor holds the scroll when the scribe arrives).
            if action == MemorizeAction::Scribe {
                if let Some(from_slot) = from {
                    if from_slot != SLOT_CURSOR {
                        stream.send_app_packet(OP_MOVE_ITEM, &build_move_item(from_slot, SLOT_CURSOR));
                        self.mirror_move_item(gs, from_slot as i32, SLOT_CURSOR as i32);
                        tracing::info!("EQ: scribe — moved scroll slot {} → cursor", from_slot);
                    }
                }
            }
            stream.send_app_packet(OP_MEMORIZE_SPELL, &build_memorize_packet(slot, spell_id, action));
            if action == MemorizeAction::Scribe {
                // The RoF2 server CONSUMES the scribed scroll: OPMemorizeSpell's memSpellScribing
                // case runs ScribeSpell(...) then DeleteItemInInventory(slotCursor) (zone/
                // client_process.cpp). We already moved the scroll to the cursor above, so mirror
                // that deletion locally — otherwise the (now server-deleted) scroll stays stuck on
                // cursor slot 33 in our view, blocking looting and any later cursor move (#271). No
                // OP_DeleteItem is sent: the server already removed it, so that would double-delete.
                self.mirror_remove_item(gs, SLOT_CURSOR as i32);
            }
            let what = match action {
                MemorizeAction::Scribe => "scribe",
                MemorizeAction::Memorize => "memorize",
                MemorizeAction::Forget | MemorizeAction::Spellbar => "unmem",
            };
            tracing::info!("EQ: {what} spell={spell_id} slot={slot}");
            gs.log_msg("spell", &format!("{what} spell {spell_id} (slot {slot})"));
            // Scribing has no identifying echo, so only memorize/unmemorize are held for one.
            if action != MemorizeAction::Scribe {
                self.command.actions().hold_drained(Action::CombatMemSpell, mem_key(slot, action));
            }
        }
    }

    fn drain_sit(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Sit / stand (OP_SpawnAppearance type=14, param 110/100).
        let sit_req = self.command.take_sit();
        if let Some(sit) = sit_req {
            let param = if sit { 110u32 } else { 100u32 };
            let payload = build_spawn_appearance_packet(gs.player_id as u16, 14, param);
            stream.send_app_packet(OP_SPAWN_APPEARANCE, &payload);
            gs.sitting = sit;
            tracing::info!("EQ: {}", if sit { "sit" } else { "stand" });
        }
    }

    /// Run/walk toggle (#625). Sends `OP_SetRunMode` (0x009f) once per change and mirrors the
    /// requested state into `gs.run_mode`, and
    /// this opcode carries no ack, so `gs.run_mode` is the send-time intent, not a server
    /// confirmation (see the field's doc comment).
    fn drain_run_mode(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        if let Some(run) = self.command.take_run_mode() {
            stream.send_app_packet(OP_SET_RUN_MODE, &build_set_run_mode_packet(run));
            gs.run_mode = run;
            tracing::info!("EQ: run mode -> {}", if run { "run" } else { "walk" });
        }
    }

    fn drain_consider(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Standalone consider.
        let con_req = self.command.take_consider();
        if let Some(id) = con_req {
            if gs.world.entities.get(&id).is_some_and(|e| e.untargetable) {
                self.command.refuse_drained(Action::CombatConsider, "consider_untargetable");
                tracing::info!("EQ: consider spawn_id={} REFUSED — untargetable", id);
            } else {
                stream.send_app_packet(OP_CONSIDER, &build_consider_packet(gs.player_id, id));
                tracing::info!("EQ: consider spawn_id={}", id);
            }
        }
    }

    fn drain_merchant(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Merchant buy (FIRE-AND-FORGET UI path): open the merchant (OP_ShopRequest) then buy its
        // inventory slot (OP_ShopPlayerBuy). Sent in sequence — the server processes the open first
        // so the merchant is open by the time the buy arrives. Must be within ~200u of the merchant.
        // The packet-emit + in-flight bookkeeping is shared with the awaited path below via
        // `send_shop_buy`, so both emit byte-identical wire traffic (#448).
        //
        // No optimistic "Bought item" log and no local spend_coin at send time (#345, generalizing
        // the #269 sell fix): the server can refuse — out-of-range/bad merchant/qty, a stale slot,
        // or insufficient funds — with NO OP_ShopPlayerBuy echo at all, and the insufficient-funds
        // case sends nothing whatsoever, so a buy can fail silently server-side. Deducting coin or
        // logging success at send time would fabricate a purchase that never happened. (KOS is NOT a
        // refusal path — Handle_OP_ShopPlayerBuy has no faction check; faction only gates opening the
        // window. A buy from an already-open KOS merchant succeeds.) On success the server echoes
        // THIS SAME opcode back — apply_shop_player_buy (packet_handler.rs) is the only place that
        // may deduct coin or log "Bought item", because it's the only place that knows it succeeded.
        let buy_req = self.command.take_merchant_buy();
        if let Some((merchant_id, slot)) = buy_req {
            send_shop_buy(stream, gs, merchant_id, slot);
        }

        // Merchant buy (AWAITED, honest Command-with-result path — POST /v1/merchant/buy, #448):
        // emit the SAME wire traffic as the fire-and-forget path above, then PARK the op-side
        // `oneshot::Sender` in `pending_buy` (with the merchant/slot for echo correlation + a
        // sent-at instant). We fire NOTHING here — the resolving packet does, after `apply_packet`:
        // the OP_ShopPlayerBuy echo → `fulfill_buy_ok` (Resolved), OP_ShopEndConfirm →
        // `fulfill_buy_refused` (Refused), or a zone change / op timeout → Unconfirmed.
        //
        // SINGLETON-in-flight (reject-while-parked): awaited buys are serialized — at most ONE may be
        // parked. The server's OP_ShopPlayerBuy echo carries NO per-request token, so two identical
        // in-flight buys (same merchant+slot) are INDISTINGUISHABLE at the echo. If we superseded the
        // parked buy with a newer one, the first buy's echo would resolve the SECOND caller's Sender
        // using the FIRST buy's receipt — mis-attributing success (a failed second buy would report
        // 200 on the first's success). So when a buy is already parked we do NOT overwrite it and do
        // NOT send any wire packets: we immediately answer the NEW request `Refused` ("another buy
        // is in flight; retry after it resolves"). Because the packets were never sent, the buy
        // DEFINITIVELY did not happen — `Refused`/409 is honest here, not `Unconfirmed`/202 (which
        // means "outcome unknown" and would understate our certainty). The server then only ever
        // processes one awaited buy at a time, keeping the echo correlation unambiguous, and the busy
        // caller gets an honest 409 rather than a mis-attributed 200. See `eqoxide_command::result`
        // for the discipline
        // A3.2/A3.3 must copy. (Known residual: a UI fire-and-forget buy of the SAME slot concurrent
        // with a parked awaited buy could still have its echo resolve the awaited buy, because the
        // fire-and-forget path does not park — very low likelihood, and it cannot fabricate success.)
        if let Some((merchant_id, slot, tx)) = self.command.take_buy_await() {
            if self.pending_buy.is_some() {
                let _ = tx.send(eqoxide_command::CommandResult::Refused(
                    "another buy is already in flight; retry after it resolves".into()));
                tracing::info!("EQ: awaited shop buy REJECTED — one already in flight (merchant_id={merchant_id} slot={slot})");
            } else {
                send_shop_buy(stream, gs, merchant_id, slot);
                self.pending_buy = Some(PendingBuy { tx, merchant_id, slot, sent_at: Instant::now() });
                tracing::info!("EQ: awaited shop buy parked — merchant_id={merchant_id} slot={slot}");
            }
        }

        // Merchant sell: open the merchant (OP_ShopRequest) then sell a player inventory slot
        // (OP_ShopPlayerSell). Same sequencing as buy so the shop is open server-side first.
        // Must be within ~200u of the merchant; the server computes the price (we send 0).
        let sell_req = self.command.take_merchant_sell();
        if let Some((merchant_id, slot, quantity)) = sell_req {
            // #360: same staleness hazard as the buy path above — clear a DIFFERENT stale merchant
            // before sending, but don't flicker the one that's already open (#361 review FIX 2).
            gs.begin_shop_open_for(merchant_id);
            let open = merchant_click(merchant_id, gs.player_id, 1);
            stream.send_app_packet(OP_SHOP_REQUEST, &open);
            // RoF2 Merchant_Purchase_Struct is 20 bytes (rof2_structs.h): npcid(u32)@0,
            // inventory_slot(TypelessInventorySlot_Struct: Slot i16@4, SubIndex i16@6, AugIndex i16@8,
            // Unknown i16@10)@4, quantity(u32)@12, price(u32)@16. The old 16-byte body (plain u32
            // slot@4) failed the server's DECODE_LENGTH_EXACT, so EVERY sell was silently dropped
            // (#269). `slot` is the RoF2 wire slot /observe/inventory reports (general inv 23-32);
            // RoF2ToServerTypelessSlot passes it straight through for a top-level possession, so
            // SubIndex/AugIndex are the "none" sentinels (SLOT_INVALID / SOCKET_INVALID = -1).
            let mut sell = [0u8; 20];
            sell[0..4].copy_from_slice(&merchant_id.to_le_bytes());
            sell[4..6].copy_from_slice(&(slot as i16).to_le_bytes());   // Slot (RoF2 wire slot)
            sell[6..8].copy_from_slice(&(-1i16).to_le_bytes());          // SubIndex: not inside a bag
            sell[8..10].copy_from_slice(&(-1i16).to_le_bytes());         // AugIndex: no augment socket
            // Unknown01 @10 stays 0.
            sell[12..16].copy_from_slice(&quantity.to_le_bytes());
            // price @16 = 0: the server charges its own buy-back price.
            stream.send_app_packet(OP_SHOP_PLAYER_SELL, &sell);
            tracing::info!("EQ: shop sell — merchant_id={} slot={} qty={}", merchant_id, slot, quantity);
            // No optimistic "Sold" log: the server's OP_ShopPlayerSell echo (apply_shop_player_sell)
            // confirms the real payout + removes the item, so a premature success can't be printed
            // when the sale fails (#269).
        }

        // Open/close a merchant window (POST /trade/open, /trade/close). OP_ShopRequest with
        // command=1 (open) or 0 (close). The server replies with OP_ShopRequest (Open/Close) +
        // OP_ItemPacket(Merchant) items, decoded in packet_handler into gs.merchant_*.
        let trade_req = self.command.take_merchant_trade();
        if let Some(cmd) = trade_req {
            let (merchant_id, command) = match cmd {
                TradeCmd::Open(id) => (id, 1u32),
                TradeCmd::Close    => (gs.merchant_open.unwrap_or(0), 0u32),
            };
            if command == 1 {
                // #360: clear before sending — an Open request that never gets an echo (non-merchant
                // target / out-of-range) must not leave `merchant_open` reporting the merchant we had
                // open before this request. begin_shop_open_for keeps an already-open re-open from
                // flickering the window closed (#361 review FIX 2).
                gs.begin_shop_open_for(merchant_id);
            }
            let open = merchant_click(merchant_id, gs.player_id, command);
            stream.send_app_packet(OP_SHOP_REQUEST, &open);
            tracing::info!("EQ: shop {} — merchant_id={}", if command == 1 { "open" } else { "close" }, merchant_id);
            if command == 0 { gs.merchant_open = None; gs.merchant_items.clear(); }
        }

        // Merchant open (AWAITED, honest Command-with-result path — POST /v1/merchant/open,
        // eqoxide#479): emit the SAME OP_ShopRequest(command=1) the fire-and-forget `TradeCmd::Open`
        // path above sends, then PARK the op-side `oneshot::Sender` in `pending_open` (with the
        // merchant_id for echo correlation + a sent-at instant). We fire NOTHING here — the
        // resolving packet does, after `apply_packet`: the OP_ShopRequest echo → `fulfill_open`
        // (Resolved on command=1, Refused on command=0), or a non-merchant/out-of-range target's
        // total silence → the op timeout / a zone-change reaper → Unconfirmed.
        //
        // SINGLETON-in-flight (reject-while-parked), same discipline as awaited buy: the echo
        // carries no per-request token, so two identical in-flight opens are indistinguishable.
        // When an open is already parked we do NOT overwrite it and send NO wire packets — we
        // immediately answer the NEW request `Refused` (packets never sent, so the open
        // DEFINITIVELY did not happen — 409 is honest here, not 202).
        if let Some((merchant_id, tx)) = self.command.take_open_await() {
            if self.pending_open.is_some() {
                let _ = tx.send(eqoxide_command::CommandResult::Refused(
                    "another open is already in flight; retry after it resolves".into()));
                tracing::info!("EQ: awaited shop open REJECTED — one already in flight (merchant_id={merchant_id})");
            } else {
                gs.begin_shop_open_for(merchant_id);
                let open = merchant_click(merchant_id, gs.player_id, 1);
                stream.send_app_packet(OP_SHOP_REQUEST, &open);
                self.pending_open = Some(PendingOpen { tx, merchant_id, sent_at: Instant::now() });
                tracing::info!("EQ: awaited shop open parked — merchant_id={merchant_id}");
            }
        }
    }

    fn drain_move_item(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Move/equip/unequip an item between inventory slots (OP_MoveItem).
        // MoveItem_Struct (12b): from_slot(u32), to_slot(u32), number_in_stack(u32).
        // number_in_stack MUST be 0 for a whole-item move (equip/unequip/rearrange): EQEmu's
        // SwapItem rejects number_in_stack > 0 for any non-stackable item (inventory.cpp ~2025,
        // "not a stackable item" -> SwapItemResync = the "Inventory Desyncronization" we hit). 0
        // takes the direct-swap/equip path. (A count would only be for splitting a stack.)
        let move_req = self.command.take_inventory_move();
        if let Some((from_slot, to_slot)) = move_req {
            if !gs.inventory.iter().any(|item| item.slot == from_slot as i32) {
                self.command.refuse_drained(Action::InventoryMoveReq, "item_missing");
                return;
            }
            // build_move_item emits the structured 28-byte RoF2 MoveItem_Struct; a flat 12-byte
            // packet is silently dropped by the server (see build_move_item / eqoxide#11).
            stream.send_app_packet(OP_MOVE_ITEM, &build_move_item(from_slot, to_slot));
            // EQEmu applies the move silently (no echo), so mirror it into our snapshot or
            // /inventory goes stale and the next move corrupts it (phantom items).
            self.mirror_move_item(gs, from_slot as i32, to_slot as i32);
            tracing::info!("EQ: move item — from_slot={} to_slot={} qty=0(whole)", from_slot, to_slot);
            gs.log_msg("inventory", &format!("Moved item (slot {} -> {})", from_slot, to_slot));
        }
    }

    /// Destroy the item in a slot the way a player does: pick it up to the cursor (OP_MoveItem) if it
    /// is not already there, then OP_DeleteItem from the cursor. The server destroys ONE unit per
    /// OP_DeleteItem, so a stack sends one packet per unit. The local snapshot drops the item
    /// immediately and republishes (the server's OP_DeleteItem/OP_DeleteCharge echoes then find
    /// nothing to remove).
    fn drain_destroy_item(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        let Some(slot) = self.command.take_inventory_destroy() else { return };
        let slot_i = slot as i32;
        let Some(item) = gs.inventory.iter().find(|i| i.slot == slot_i) else {
            self.command.refuse_drained(Action::InventoryDestroyReq, "item_missing");
            return;
        };
        if slot != SLOT_CURSOR && gs.inventory.iter().any(|i| i.slot == SLOT_CURSOR as i32) {
            self.command.refuse_drained(Action::InventoryDestroyReq, "cursor_occupied");
            return;
        }
        let name = item.name.clone();
        let units = item.charges.max(1) as u32;
        if slot != SLOT_CURSOR {
            stream.send_app_packet(OP_MOVE_ITEM, &build_move_item(slot, SLOT_CURSOR));
            self.mirror_move_item(gs, slot_i, SLOT_CURSOR as i32);
        }
        for _ in 0..units {
            stream.send_app_packet(OP_DELETE_ITEM, &build_delete_item(SLOT_CURSOR));
        }
        self.mirror_remove_item(gs, SLOT_CURSOR as i32);
        tracing::info!("EQ: destroy item — slot={slot} units={units}");
        gs.log_msg("inventory", &format!("Destroyed {name} (slot {slot})"));
    }

    /// Eat or drink the item in a slot (OP_Consume). The server uses one unit and echoes
    /// OP_DeleteItem/OP_DeleteCharge for the slot and OP_Stamina, which the packet handler applies;
    /// nothing is mirrored here because the local snapshot cannot know whether the server consumed
    /// (it refuses silently when the character is not hungry or thirsty).
    fn drain_consume_item(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        let Some(slot) = self.command.take_inventory_consume() else { return };
        let Some(item) = gs.inventory.iter().find(|i| i.slot == slot as i32) else {
            self.command.refuse_drained(Action::InventoryConsumeReq, "item_missing");
            return;
        };
        let consume_type = if item.item_type == eqoxide_core::game_state::ITEM_TYPE_DRINK {
            CONSUME_TYPE_DRINK
        } else if item.item_type == eqoxide_core::game_state::ITEM_TYPE_FOOD {
            CONSUME_TYPE_FOOD
        } else {
            self.command.refuse_drained(Action::InventoryConsumeReq, "not_consumable");
            return;
        };
        let name = item.name.clone();
        stream.send_app_packet(OP_CONSUME, &build_consume(slot, consume_type));
        tracing::info!("EQ: consume item — slot={slot}");
        gs.log_msg("inventory", &format!("Consuming {name} (slot {slot})"));
    }

    fn drive_auto_pet_combat(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Auto-pet-combat: if the player has a pet (e.g. a summoned necro pet), send it to attack
        // the current target. Only (re)issue PET_ATTACK when the target changes, so we don't spam
        // OP_PetCommands every tick.
        if let Some(pet) = gs.pet_id {
            // Engage only a reasonably-close LIVE target (<=200u) so the pet doesn't run across the
            // zone after a distant mob and lose itself. When there's no such target (idle, or the
            // mob died), recall the pet with PET_BACKOFF so it returns to the owner instead of
            // wandering off.
            //
            // The client never retargets, so a dead mob stays targeted, `engage` resolves to
            // `None`, and the pet backs off until the agent targets something. The pet stops
            // fighting in that gap, including when a second mob is already on the player (see
            // `docs/autonomous-play.md` §2).
            let engage = if self.auto_attack {
                gs.target_id
                    .and_then(|tid| gs.world.entities.get(&tid).map(|e| (tid, e)))
                    .filter(|(_, e)| {
                        let dx = e.x - gs.player_x; let dy = e.y - gs.player_y;
                        !e.dead && dx * dx + dy * dy <= 200.0 * 200.0
                    })
                    .map(|(tid, _)| tid)
            } else { None };
            match engage {
                Some(tid) if self.last_pet_target != Some(tid) => {
                    stream.send_app_packet(OP_PET_COMMANDS, &build_pet_command(PET_ATTACK, tid));
                    self.last_pet_target = Some(tid);
                    tracing::info!("EQ: pet {pet} → attack target {tid}");
                }
                Some(_) => {} // already attacking this target
                None => {
                    if self.last_pet_target.is_some() {
                        stream.send_app_packet(OP_PET_COMMANDS, &build_pet_command(PET_BACKOFF, 0));
                        self.last_pet_target = None;
                        tracing::info!("EQ: pet {pet} → back off (no target)");
                    }
                }
            }
        } else {
            self.last_pet_target = None;
        }
    }

    /// Advance the quest turn-in (POST /give) trade-window flow. The full sequence is:
    ///   1. New give request: put the item on the cursor (OP_MoveItem from_slot→30, skip if it's
    ///      already on the cursor), send OP_TradeRequest, and enter the "waiting for ack" state.
    ///   2. The server replies OP_TradeRequestAck (→ gs.trade_ack_ready); only then may we move the
    ///      cursor item into the NPC trade slot — the server rejects cursor→trade moves before the
    ///      trade session exists.
    ///   3. Ack seen: OP_MoveItem cursor(30)→trade slot(3000), then OP_TradeAcceptClick.
    ///      The server then sends OP_FinishTrade (handled in packet_handler). If no ack arrives within
    ///      ~3s we abort and reset. Called every tick (not gated by the 150ms walk throttle).
    ///
    /// A3 Migration 2 (#448), SERIALIZED (#475 review): NEITHER path clears at step 3. Both hold
    /// `give_state` through a phase-2 wait for OP_FinishTrade, so at most one trade is ever in flight
    /// and the 0-byte finish (no trade id) is unambiguous. VERIFY-TRANSFER (#486): OP_FinishTrade only
    /// marks `finish_seen` (via `note_finish_trade`); the verdict is rendered HERE after a short settle,
    /// checking whether the item actually left inventory — a genuinely-gone item resolves an awaited
    /// give `Resolved(GiveOk)` (fire-and-forget clears silently), a still-held (returned) item resolves
    /// `Unconfirmed`/silent-clear (NEVER a fabricated 200). A phase-2 timeout with no finish at all
    /// yields `Unconfirmed`/silent-clear. A NEW give arriving mid-trade is refused (awaited) or dropped
    /// (fire-and-forget), never started. See `begin_give`/`note_finish_trade`.
    fn tick_give(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        // Begin a new give request if one is queued and we're not already mid-trade. Prefer the
        // fire-and-forget UI slot (existing behavior), then the awaited slot (#448). Only one trade
        // runs at a time, so with `give_state` clear at most one begins per tick.
        if self.give_state.is_none() {
            if let Some((npc_id, from_slot)) = self.command.take_give() {
                self.begin_give(stream, gs, npc_id, from_slot, None);
            } else if let Some((npc_id, from_slot, tx)) = self.command.take_give_await() {
                self.begin_give(stream, gs, npc_id, from_slot, Some(tx));
            }
            return;
        }

        // A trade IS already in flight. SINGLETON-IN-FLIGHT (#448, hardened by the #475 review): the
        // in-flight give owns the machine until its OP_FinishTrade (or timeout), so NO new give may
        // start — starting a second, racing trade is exactly what would make the next 0-byte
        // OP_FinishTrade ambiguous (it could resolve the wrong give → a fabricated 200).
        //   • A second AWAITED give is refused OUTRIGHT with `Refused` (409, "we KNOW it didn't happen"
        //     — the packets were never sent, so this is honest, not a 202 "unknown"). The in-flight
        //     give is untouched.
        //   • A second FIRE-AND-FORGET give has no caller to answer, so it is DROPPED with a log (never
        //     queued to start later, never started now). Dropping is the honest choice — silently
        //     starting a racing trade is the bug we are closing.
        if let Some((npc_id, from_slot, tx)) = self.command.take_give_await() {
            let _ = tx.send(eqoxide_command::CommandResult::Refused(
                "a give is already in flight; retry".into()));
            tracing::info!("EQ: give: awaited give REJECTED — one already in flight (npc_id={npc_id} from_slot={from_slot})");
        }
        if let Some((npc_id, from_slot)) = self.command.take_give() {
            tracing::warn!("EQ: give: dropping fire-and-forget give — one already in flight (npc_id={npc_id} from_slot={from_slot})");
            gs.log_msg("trade", "Ignored give — a turn-in is already in progress");
        }

        // Advance the state machine. `accepted` splits phase 1 (awaiting ack) from phase 2 (accept
        // sent, awaiting OP_FinishTrade — both paths). Read it without holding a borrow across sends.
        let accepted = self.give_state.as_ref().map(|g| g.accepted).unwrap_or(false);

        if !accepted {
            // Phase 1: either the ack arrived (advance the trade) or we keep waiting (with a timeout).
            if gs.trade_ack_ready {
                let npc_id = self.give_state.as_ref().map(|g| g.npc_id).unwrap_or(0);
                // Step 3: move the cursor item into the NPC's first trade slot, then accept. The trade
                // slot needs RoF2 typeTrade encoding (not possessions) — build_move_item_to_trade emits
                // the 28-byte structured MoveItem the server actually accepts (eqoxide#26).
                stream.send_app_packet(OP_MOVE_ITEM, &build_move_item_to_trade(SLOT_CURSOR, SLOT_TRADE_BEGIN));
                self.mirror_move_item(gs, SLOT_CURSOR as i32, SLOT_TRADE_BEGIN as i32);
                let mut accept = [0u8; 8];
                accept[0..4].copy_from_slice(&gs.player_id.to_le_bytes());
                // unknown4 = 0 (already zeroed).
                stream.send_app_packet(OP_TRADE_ACCEPT_CLICK, &accept);
                tracing::info!("EQ: give: cursor→trade slot + OP_TradeAcceptClick (npc_id={})", npc_id);
                gs.trade_ack_ready = false;
                // Enter phase 2 for BOTH paths (#475 review): keep `give_state` parked through the
                // confirming OP_FinishTrade so this give stays the ONLY trade in flight and the 0-byte
                // finish can't be mis-attributed. `note_finish_trade` marks the finish and the deferred
                // verify (#486) then resolves it (awaited → `Resolved(GiveOk)` if the item left, else
                // `Unconfirmed`; fire-and-forget → silent clear). Reset the tick counter to time the
                // finish wait. (Pre-review, the fire-and-forget path cleared here at accept — which
                // let a late finish resolve a DIFFERENT give that had reached phase 2 meanwhile.)
                if let Some(g) = self.give_state.as_mut() { g.accepted = true; g.ticks_waiting = 0; }
            } else if let Some(g) = self.give_state.as_mut() {
                g.ticks_waiting += 1;
                if g.ticks_waiting >= GIVE_ACK_TIMEOUT_TICKS {
                    // Abort: cancel the (possibly half-open) trade session and reset. The give was SENT
                    // but never acked — the awaited path reports `Unconfirmed` (202, outcome UNKNOWN),
                    // NEVER success.
                    let await_tx = g.await_tx.take();
                    // 8-byte CancelTrade_Struct — the server DROPS a 0-byte OP_CancelTrade on a size
                    // check (eqemu:zone/client_packet.cpp@ca704c7f8:4319), so a bare `&[]` never actually ended the session.
                    stream.send_app_packet(OP_CANCEL_TRADE, &build_cancel_trade(gs.player_id));
                    tracing::warn!("EQ: give: no trade ack (timed out)");
                    gs.log_msg("trade", "Trade timed out (no NPC ack)");
                    if let Some(tx) = await_tx {
                        let _ = tx.send(eqoxide_command::CommandResult::Unconfirmed);
                    }
                    self.give_state = None;
                    gs.trade_ack_ready = false;
                }
            }
        } else if self.give_state.as_ref().map(|g| g.finish_seen).unwrap_or(false) {
            // Phase 2, OP_FinishTrade SEEN (#486). WAIT the returned-item watch window first: EQEmu
            // sends any un-accepted item back to the cursor via a SEPARATE OP_ItemPacket queued STRICTLY
            // AFTER the 0-byte OP_FinishTrade (server source: eqemu:zone/client_packet.cpp@ca704c7f8:15488), so it can
            // land in a later rx-drain than the finish. Settling for GIVE_FINISH_SETTLE_TICKS cadences
            // (each tick runs AFTER the full gameplay drain) guarantees any return-item packet is applied
            // before we judge — without it the verify would race and could still fabricate a 200.
            let settled = {
                let g = self.give_state.as_mut().unwrap();
                g.ticks_waiting += 1;
                g.ticks_waiting >= GIVE_FINISH_SETTLE_TICKS
            };
            if !settled { return; }
            // Watch window elapsed: every packet in the finish's batch — crucially any returned-item
            // OP_ItemPacket — is now applied to the inventory mirror. VERIFY the item actually
            // transferred instead of trusting the finish. OP_FinishTrade only means the trade SESSION
            // ended; a rejected / out-of-range NPC returns the item SPECIFICALLY TO THE CURSOR (slot 33,
            // via EQEmu PushItemOnCursor) and STILL sends OP_FinishTrade.
            //
            // The verdict keys on the captured `item_id` at the CURSOR — a POSITIVE, precise "was it
            // returned?" test (review of the first cut):
            //   • `item_id` is None → the item could not be identified at send time (mirror desync,
            //     #275). We can NEVER confidently claim success for an unidentifiable give → `Unconfirmed`
            //     (this closes a residual false-200: the old name-scan fell back to a synthetic
            //     "item in slot N" name that a real returned item never matches).
            //   • the captured `item_id` is on the CURSOR (slot 33) → the NPC RETURNED it → `Unconfirmed`.
            //   • otherwise (not on the cursor — gone) → the turn-in transferred → `Resolved(GiveOk)`.
            // Keying on cursor+item_id (not an all-slot name-scan) means a same-named/same-id DUPLICATE
            // sitting elsewhere in the pack (a spare stackable reagent, an equipped copy) does NOT
            // fabricate a false `Unconfirmed` on a REAL success — which an agent would treat as "retry"
            // and hand the item over twice. Never a false 200, and no spurious 202 from a duplicate.
            let g = self.give_state.as_mut().unwrap();
            let await_tx  = g.await_tx.take();
            let npc_id    = g.npc_id;
            let item_name = std::mem::take(&mut g.item_name);
            let item_id   = g.item_id;
            self.give_state = None;
            let confirmed = match item_id {
                // Identified: transferred iff the captured item is NOT sitting on the cursor.
                Some(id) => !gs.inventory.iter().any(|i| i.slot == SLOT_CURSOR as i32 && i.item_id == id),
                // Unidentifiable at send time (mirror desync) → never a confident success.
                None => false,
            };
            if confirmed {
                tracing::info!("EQ: give: turn-in confirmed — item {:?} (id={:?}) left inventory (npc_id={})", item_name, item_id, npc_id);
                if let Some(tx) = await_tx {
                    let _ = tx.send(eqoxide_command::CommandResult::Resolved(
                        eqoxide_command::GiveOk { npc_id, item_name }));
                }
            } else {
                tracing::warn!("EQ: give: OP_FinishTrade but item {:?} (id={:?}) NOT transferred (returned to cursor or unidentifiable) — honest Unconfirmed", item_name, item_id);
                gs.log_msg("trade", "Give not confirmed — the item was returned to you");
                if let Some(tx) = await_tx {
                    let _ = tx.send(eqoxide_command::CommandResult::Unconfirmed);
                }
            }
        } else if let Some(g) = self.give_state.as_mut() {
            // Phase 2 (both paths), NO finish yet: OP_TradeAcceptClick has been sent; we hold the
            // machine, awaiting OP_FinishTrade. If none arrives within the window, the turn-in was
            // either an item mismatch (the server returns the item on the cursor via OP_ItemPacket with
            // NO OP_FinishTrade) or the reply was lost. The awaited path reports the HONEST `Unconfirmed`
            // (202), NEVER success; a fire-and-forget give clears silently. Clearing here is also what
            // frees the machine for the next give (serialized — one trade at a time).
            g.ticks_waiting += 1;
            if g.ticks_waiting >= GIVE_FINISH_TIMEOUT_TICKS {
                let await_tx = g.await_tx.take();
                // #480: end the trade session server-side before we clear `give_state`. The verdict is
                // still genuinely UNKNOWN at this timeout, so the caller MUST get an honest `Unconfirmed`
                // — OP_CancelTrade does NOT retroactively make this a success or a clean refusal, it only
                // FORECLOSES a late OP_FinishTrade for THIS give from mis-attributing to a SUBSEQUENT
                // give/trade (`Client::FinishTrade`+`Trade::Reset`, eqemu:zone/client_packet.cpp@ca704c7f8:4337). If the trade
                // already completed server-side (the finish was merely delayed/lost) the cancel is a
                // harmless no-op (trade->With() is null; server just closes our UI). Either way the
                // outcome we report is unchanged — narrowed, not fabricated. (Residual: if the real
                // OP_FinishTrade is already IN FLIGHT when we cancel, the cancel can't recall it — see
                // #498; serialization keeps at most one give parked, but a next give could still be
                // reached by a finish that crossed the cancel on the wire. Narrowed, not eliminated.)
                stream.send_app_packet(OP_CANCEL_TRADE, &build_cancel_trade(gs.player_id));
                if let Some(tx) = await_tx {
                    let _ = tx.send(eqoxide_command::CommandResult::Unconfirmed);
                }
                tracing::warn!("EQ: give: no OP_FinishTrade after accept — outcome UNKNOWN (item mismatch or lost); sent OP_CancelTrade to end the session");
                gs.log_msg("trade", "Trade not confirmed (item may have been returned)");
                self.give_state = None;
            }
        }
    }

    /// Start a trade-window turn-in (shared by the fire-and-forget UI give and the awaited #448 give):
    /// capture the item name for the receipt, put the item on the cursor, send OP_TradeRequest, and
    /// enter phase 1 (`accepted: false`) awaiting OP_TradeRequestAck. `await_tx` is `None` for the UI
    /// path and `Some` for the awaited path (which is what makes the state machine keep the parked
    /// `Sender` through OP_FinishTrade). Byte-for-byte the same wire traffic in both cases.
    fn begin_give(
        &mut self,
        stream: &mut EqStream,
        gs: &mut GameState,
        npc_id: u32,
        from_slot: u32,
        await_tx: Option<tokio::sync::oneshot::Sender<eqoxide_command::CommandResult<eqoxide_command::GiveOk>>>,
    ) {
        // Capture the item name AND item_id BEFORE it leaves the slot — by the time the confirming
        // OP_FinishTrade is applied, `clear_trade_slots` has run, so neither can be read back then. The
        // `item_id` is the KEY the verify-transfer verdict uses (#486 review); the name is only the
        // human receipt. If the mirror is desynced and the slot holds no known item, `item_id` is None
        // (a nonzero id from a real item is required) → an unidentifiable give resolves `Unconfirmed`,
        // never a confident success. (One `find` for both so the id and name always describe the SAME
        // slotted item.)
        let found = gs.inventory.iter().find(|i| i.slot == from_slot as i32);
        let item_name = found.map(|i| i.name.clone())
            .unwrap_or_else(|| format!("item in slot {from_slot}"));
        let item_id = found.map(|i| i.item_id).filter(|&id| id != 0);
        // Step 1: put the item on the cursor (skip if it's already there). Use the 28-byte structured
        // MoveItem (possessions→cursor); the old flat 12-byte packet was silently dropped by the
        // server, so the item never reached the cursor (eqoxide#26).
        if from_slot != SLOT_CURSOR {
            stream.send_app_packet(OP_MOVE_ITEM, &build_move_item(from_slot, SLOT_CURSOR));
            self.mirror_move_item(gs, from_slot as i32, SLOT_CURSOR as i32);
        }
        // Send OP_TradeRequest { to_mob_id = npc, from_mob_id = player }.
        let mut req = [0u8; 8];
        req[0..4].copy_from_slice(&npc_id.to_le_bytes());
        req[4..8].copy_from_slice(&gs.player_id.to_le_bytes());
        stream.send_app_packet(OP_TRADE_REQUEST, &req);
        gs.trade_ack_ready = false;
        self.give_state = Some(GiveState { npc_id, ticks_waiting: 0, await_tx, item_name, item_id, accepted: false, finish_seen: false });
        tracing::info!("EQ: give: OP_TradeRequest to npc_id={} (item slot {})", npc_id, from_slot);
        gs.log_msg("trade", "Offering item to NPC...");
    }

    /// NOTE that OP_FinishTrade landed for the parked AWAITED/fire-and-forget give (A3 Migration 2,
    /// #448; verify-transfer hardened in #486). Called from the gameplay loop AFTER `apply_packet`
    /// (which cleared the trade slots AND applied any returned-item OP_ItemPacket), exactly as the buy
    /// fulfils are. OP_FinishTrade is a 0-byte packet with NO correlation data (no trade/npc id) — so it
    /// can only be matched to a give because gives are SERIALIZED (#475 review): at most one trade is in
    /// flight, so a finish while a give is parked in phase 2 unambiguously belongs to THAT give.
    ///
    /// #486 — OP_FinishTrade does NOT mean the NPC ACCEPTED the item. It means the trade SESSION ended.
    /// A rejected or OUT-OF-RANGE NPC turn-in ALSO fires OP_FinishTrade but RETURNS the item to the
    /// player (cursor slot 33). Resolving `Resolved(GiveOk)` on ANY finish was a fabricated 200 for an
    /// item that never transferred (live, twice: a give to an 850u NPC returned 200 "given" while the
    /// stack just shuffled slot 24→33). So this no longer resolves — it merely sets `finish_seen`, and
    /// the verdict is DEFERRED to `tick_give`, which runs AFTER the whole gameplay drain loop (so the
    /// inventory mirror is settled) and VERIFIES the item actually left before resolving. No-op unless a
    /// phase-2 give is parked (a finish with nothing in flight, or one still in phase 1, is ignored).
    /// Non-blocking; never `.await`s.
    pub fn note_finish_trade(&mut self) {
        if let Some(g) = self.give_state.as_mut() {
            if g.accepted && !g.finish_seen {
                g.finish_seen = true;
                g.ticks_waiting = 0; // restart the counter as the returned-item watch window
            }
        }
    }

    /// Reap a parked AWAITED give as `Unconfirmed` (A3 Migration 2, #448) — fired on a zone change so
    /// a crossing mid-give can't strand the `Sender` or let a stray OP_FinishTrade in the new zone
    /// mis-resolve it. Mirrors `reap_pending_buy`. Only touches an AWAITED give (a fire-and-forget give
    /// in flight is left to its own tick-abort, unchanged). No-op when nothing awaited is parked.
    pub fn reap_pending_give(&mut self) {
        let awaited = self.give_state.as_ref().map(|g| g.await_tx.is_some()).unwrap_or(false);
        if !awaited { return; }
        if let Some(mut g) = self.give_state.take() {
            if let Some(tx) = g.await_tx.take() {
                let _ = tx.send(eqoxide_command::CommandResult::Unconfirmed);
            }
        }
    }

    /// Stream the render controller's authoritative position to the server at native cadence
    /// (design §2/§3.4). Runs every tick (not gated by `NAV_TICK_MS`). Mirrors the controller's
    /// position into the network `gs` so combat/targeting see the live position, detects genuine
    /// server corrections (>12u jumps the server pushed) and forwards them to the controller, and
    /// sends OP_ClientUpdate at ≤280 ms while moving with a forced 1300 ms keepalive when idle.
    fn stream_position(&mut self, stream: &mut EqStream, gs: &mut GameState) {
        let view = *self.controller.controller_view.lock().unwrap();
        // Don't stream/mirror until the render controller has spawned (else we'd push origin).
        if !view.initialized { return; }
        // #724 review B1: mirror the controller's "I have stopped the body and cannot resume" state
        // alongside its position, on the same tick and under the same init gate, so `player.hold` on
        // `GET /v1/observe` is exactly as fresh as the `pos` beside it. Level-triggered — the view is
        // republished every render frame, so this write is also the clear.
        gs.player_hold = view.hold;
        gs.player_standing_on = view.standing_on;
        // Anti-MQGhost keepalive (#105): send a movement-history entry every 30s (< the server's 70s
        // window) whether or not we're moving, so the server's CheatManager never false-flags us.
        if self.last_movement_history_send.elapsed().as_millis() >= MOVEMENT_HISTORY_MS {
            stream.send_app_packet(OP_FLOAT_LIST_THING,
                &build_movement_history(view.pos[0], view.pos[1], view.pos[2]));
            self.last_movement_history_send = Instant::now();
        }
        // Driver-agnostic fall damage (§442, #442). The render controller runs the ONE collided
        // descent and latches the height of any airborne stretch it just LANDED
        // from, computed from its OWN tracked airborne start. We take-and-clear that one-shot
        // exactly once here and, if the fall was past the safe height, apply the native
        // (client-computed) fall damage + OP_ENV_DAMAGE. Any fall past the safe height damages,
        // matching the native RoF2 client. (#1030 is open against that last claim:
        // a measured run had walk-off falls firing 0/3 where jump-off fired 6/6. Not touched here.)
        // A teleport / server correction clears the
        // signal at the controller (see `CharacterController::teleport`), so a correction is never
        // misread as a fall (hazard 2b); a mid-fall depenetration/ground-snap recovery latches nothing
        // (hazard 2a). `SAFE_FALL_HEIGHT` is named so the threshold is easy to tune/revert.
        const SAFE_FALL_HEIGHT: f32 = 6.0; // below the fall_damage() zero-damage cutoff (~6.7u); the
                                           // formula's `dmg > 0` stays the final arbiter.
        if let Some(height) = self.controller.controller_view.lock().unwrap().landed_fall_height.take() {
            if height > SAFE_FALL_HEIGHT {
                let (dmg, _max) = fall_damage(height);
                if dmg > 0 {
                    // The OP_ENV_DAMAGE report is MANDATORY and stays. The server has no fall
                    // detection of its own: `Client::Handle_OP_EnvDamage` takes the magnitude
                    // straight out of `EnvDamage2_Struct.damage` (this packet) and applies it with
                    // `SetHP(GetHP() - damage * RuleR(Character, EnvironmentDamageMulipliter))`.
                    // Stop sending and the player silently never takes fall damage at all.
                    stream.send_app_packet(OP_ENV_DAMAGE, &build_env_damage_packet(gs.player_id, dmg, DMGTYPE_FALLING));
                    // #1005/#1029: the local subtraction that used to sit here is GONE. `dmg` is
                    // the magnitude we REQUESTED, not the one the player took. Measured over six
                    // falls: the server answered `Your GM status protects you from 160 points of
                    // Falling (Type 252) damage`, applied 1, and the client had already subtracted
                    // the full 160 — divergences of 1 to 440 HP lasting 67 ms to 11.3 s, every one
                    // of them with `hp_pct` left un-recomputed beside the moved `cur_hp`. One event
                    // published `cur_hp = 0` with `dead: false` while the server held 440/441: the
                    // `.max(0)` clamp is what turned an already-wrong number into the specific
                    // false answer "you are dead" rather than something visibly nonsensical.
                    //
                    // What the handler actually does with our number, branch by branch
                    // (`Client::Handle_OP_EnvDamage`, zone/client_packet.cpp) — the amounts differ
                    // AND so does whether anything is sent back, so the two must not be collapsed:
                    //   * not finished loading → `SetHP(GetHP() - 1)`, return
                    //   * in liquid on a water-mapped zone → return, HP UNCHANGED
                    //   * GM / `GetInvul()` / `GetInvulnerableEnvironmentDamage()`
                    //                        → `SetHP(GetHP() - 1)`, return
                    //   * tutorial/load zones → return, HP UNCHANGED
                    //   * otherwise → scale by the environment-damage modifier, then by the
                    //     spell/item/AA `ReduceFallDamage` bonuses, then by
                    //     `RuleR(Character, EnvironmentDamageMulipliter)`, apply, fall through.
                    // So a refusal deducts 1 on some branches and NOTHING at all on liquid and
                    // tutorial/load. The trailing `SendHPUpdate()` is reached ONLY on that last
                    // branch: every refusal returns before it and `Mob::SetHP` sends nothing
                    // itself. On GM — the branch this PR actually measured live — the handler
                    // therefore sends nothing, and the correction reaches us only when the 2 s
                    // `hpupdate_timer` poll next runs, and only because that `-1` moved
                    // `current_hp` past `SendHPUpdate`'s change gate. On liquid and tutorial/load
                    // NO update is ever sent, because no HP ever changed. There is no branch on
                    // which we may assume an authoritative number is coming promptly, which is
                    // exactly why the client must publish what the server said and nothing else.
                    // Computing damage is required here ONLY because the protocol makes us report
                    // it; applying our own figure to published state is what made
                    // the agent observation publish an HP the server never sent.
                    //
                    // The log line therefore reports the REQUEST, in those words. Driving it from
                    // the resulting server HP update instead was considered and rejected: on the
                    // liquid and tutorial/load branches the handler returns before changing HP at
                    // all, so there is no update to key off and a fall that really happened would
                    // log nothing — and any later OP_HPUpdate we did pick up could just as easily
                    // be a mob hit landing in the same window, which would attribute someone
                    // else's damage to the fall. Under-claiming beats mis-attributing.
                    gs.log_msg("combat",
                        &format!("Fell {height:.0}u — reported {dmg} fall damage to the server \
                                  (the server decides the amount actually taken)"));
                    tracing::info!("EQ: fall damage REPORTED {dmg} (fell {height:.0}u) — server decides the actual amount");
                }
            }
        }
        let gp = [gs.player_x, gs.player_y, gs.player_z];
        if !self.streamed_init {
            self.last_streamed = gp;
            self.last_pos_send = Instant::now();
            self.last_sent_pos = gp;
            self.streamed_init = true;
            return;
        }
        // Genuine server correction: the network gs player jumped (an incoming server packet moved
        // us) far from what we last mirrored. Hand it to the controller; adopt and re-stream it.
        // NOTE (#593): this branch does NOT set `player_pos_known` — it hands the position to the
        // controller and returns immediately, before the controller has actually adopted it. The
        // flag only flips once a LATER tick reaches the normal path below with `view.pos` mirroring
        // the adopted position. The one gap this leaves: if a new zone's spawn point lands within
        // `CORRECTION_SQ` (a squared distance equal to (12u)²) of the last-streamed old-zone
        // position, this branch is skipped entirely and the flag flips on that stale-but-close
        // controller position on the very next normal-path tick instead — bounded to ≤12u
        // horizontally — the check is 2D (`cd` omits `dz`), so a stale Z is not bounded by it; see
        // #593(c) for why the horizontal residual window isn't a meaningful falsehood.
        let cd = [gp[0] - self.last_streamed[0], gp[1] - self.last_streamed[1]];
        if cd[0] * cd[0] + cd[1] * cd[1] > CORRECTION_SQ {
            tracing::info!("NAV: server correction → handing controller new pos ({:.1},{:.1},{:.1})", gp[0], gp[1], gp[2]);
            *self.controller.pos_correction.lock().unwrap() = Some(gp);
            // #846 review B3: this branch returns EARLY, so `gs.player_x/y/z` keep the SERVER's new
            // coordinates while the hold above still holds the frozen controller's answer
            // about the place we were just moved OUT of — a fresh position beside an old
            // predicament, with nothing in the payload marking the pair as coming from two different
            // instants. Measured to recur indefinitely, not for one tick, whenever the server
            // re-asserts the correction while the render loop idles (`D.D.D.D.D.D.`, diverged 6 of
            // 12 ticks at a 50% duty cycle).
            //
            // Withdraw it instead. This is NOT the net thread inventing an answer: `pos_correction`
            // has just been handed to `CharacterController::teleport`, which drops the hold
            // UNCONDITIONALLY, on every path through it — the function is straight-line with no
            // early return.
            //
            // So the withdrawal publishes the disclosure the controller itself will hold the moment
            // it adopts. It is NOT a promise about the render thread's next publication: if the
            // summon drops the body inside geometry, the very next published value is `Some(..)` —
            // about the NEW position, which is correct and is precisely why withdrawing here is
            // right rather than merely early. The direction is what carries the argument:
            // withdrawing can only lose a warning for a tick, whereas keeping the old `Some`
            // asserts a wedge at coordinates the body was just lifted away from, which is the #343
            // shape and the thing #846 is about.
            gs.player_hold = None;
            // `from = gp` (== the sent position): a server correction is a snap-adopt, not motion
            // WE performed, so it must report zero speed/anim, never a spike from whatever
            // `last_sent_pos` happened to be before the jump (#624 review — the reviewer confirmed
            // this path does not spike; keep it that way explicitly rather than by accident).
            self.send_position_update(stream, gs, gp, gp, gs.player_heading);
            self.last_streamed = gp;
            self.last_pos_send = Instant::now();
            self.last_sent_pos = gp;
            return;
        }
        // Normal: stream the controller's position at cadence, then mirror into gs for game logic.
        let pos = view.pos;
        let since = self.last_pos_send.elapsed().as_millis();
        let d = [pos[0] - self.last_streamed[0], pos[1] - self.last_streamed[1], pos[2] - self.last_streamed[2]];
        let moved = d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > 0.01;
        if (moved && since >= POS_SEND_MOVING_MS) || since >= POS_SEND_KEEPALIVE_MS {
            // `from = self.last_sent_pos`: the position as of the last packet actually SENT, so the
            // distance covered here shares the exact same window as `dt_secs` inside
            // `send_position_update` (`self.last_pos_send.elapsed()`, read before we update it just
            // below). Using `gs.player_x/y/z` here (the #624-review bug) would instead measure only
            // the most recent ~10ms tick's movement against the full ~280-1300ms throttle interval,
            // flooring every sustained run's reported speed back down near the walking constant.
            self.send_position_update(stream, gs, self.last_sent_pos, pos, view.heading);
            self.last_pos_send = Instant::now();
            self.last_sent_pos = pos;
        }
        gs.player_x = pos[0];
        gs.player_y = pos[1];
        gs.player_z = pos[2];
        // #513: our position is now ESTABLISHED — this is the controller's real placement for the
        // current zone, the very value we stream to the server. Before this normal-path tick runs
        // for the new zone (i.e. between `begin_zone_in` and the controller being placed here),
        // `player_x/y/z` still hold whatever they held before: the OLD zone's last-known
        // coordinates on every zone change after the first, or the struct's construction-time
        // zeroes on the very first zone-in of the session. Anything derived from `player_x/y/z` in
        // that window — notably the `distance` a name-resolution endpoint reports — would be a
        // confident wrong number (a stale-but-plausible old position is the more dangerous case,
        // since it doesn't look absurd the way an origin-relative one would). Consumers gate on
        // `player_pos_known` via `OpState::player_pos()` and report an honest "unknown".
        //
        // **#846 review / #871: the last two sentences of the paragraph above USED to end "either
        // way `player_pos_known` is false during that window", and that is not true.** The only gate
        // on this whole path is `view.initialized`, which `app.rs` sets once when the controller
        // first spawns and never re-clears on a zone change. So the first net tick after
        // `begin_zone_in` runs THIS line — writing the DEPARTED zone's controller position into
        // `player_x/y/z` and flipping the flag back to true on it — roughly 10 ms into a load that
        // takes seconds. `player_pos_known`'s own doc states the precondition ("once the controller
        // has actually been placed in this zone"); nothing here enforces it, because the mirror
        // cannot tell that placement from the one before it. Filed as #871 rather than fixed in
        // #846: same mechanism as the hold (one unconditional mirror, no zone identity on the
        // view), different field, and this one's blast radius is position streaming.
        gs.player_pos_known = true;
        gs.player_heading = view.heading;
        self.last_streamed = pos;
    }

    fn send_position_update(
        &mut self,
        stream:  &mut EqStream,
        gs:      &GameState,
        from: [f32; 3],
        to: [f32; 3],
        heading: f32,
    ) {
        let dx = to[0] - from[0]; // east  delta (server_x)
        let dy = to[1] - from[1]; // north delta (server_y)
        let dz = to[2] - from[2];
        // Real speed, not a moving/idle flag (#624): the distance just covered divided by the wall
        // time since we last sent a position update. `from` is the EXPLICIT position as of the last
        // real send (`self.last_sent_pos` at the throttled call sites in `stream_position`, or the
        // destination itself — a deliberate zero — after a server correction), not `gs.player_x/y/z` (mirrored every ~10ms tick regardless of
        // whether a send fires — using that as `from` was the #624-review bug: it measured only the
        // most recent tick's movement while `dt_secs` below measured the full throttle interval, so
        // a sustained run's reported speed floored back down near the walking constant this issue
        // exists to remove). `self.last_pos_send` is still the PREVIOUS send's timestamp here —
        // every throttled caller updates it only AFTER this call returns — so `from` and `dt_secs`
        // share exactly the same window. Floored away from 0 so an accidental same-tick double send
        // can't divide by (near) zero.
        let dt_secs = self.last_pos_send.elapsed().as_secs_f32().max(0.001);
        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
        let anim: i32 = speed_to_wire_animation(dist / dt_secs);
        // Internal heading is CCW (0=north, 90=west). EQ wire expects CW (0=north, 90=east).
        // EQEmu decodes wire heading via EQ12toFloat = wire/4; full circle = 512 EQ units.
        // So wire = cw_degrees * 512/360 * 4 = cw_degrees * 2048/360.
        let h_cw = crate::protocol::ccw_to_cw(heading);
        let eq_heading = crate::protocol::deg_cw_to_eq12_client(h_cw);

        let buf = encode_client_position_update(
            self.position_seq, gs.player_id as u16, to, [dx, dy, dz], eq_heading, anim);
        self.position_seq = self.position_seq.wrapping_add(1);
        // Position is a transient firehose — send it UNRELIABLY (ack_req=false), exactly like the
        // native client and the server's own position broadcasts. Sending it on the reliable stream
        // (which we never retransmit) makes a single dropped datagram an unfillable sequence gap, so
        // long continuous runs — which send the most position packets — reliably linkdead (eqoxide#127).
        // DELIBERATE (#612): the position firehose is the one send with NO retransmit of any kind,
        // so a failure here is a genuinely lost update. It is counted in BOTH
        // `NetHealth::send_failures` and `send_failures_unretried` by `transmit` (pollable at
        // the agent observation), which is what an agent needs: a run of unretried failures means the
        // server's idea of where we are has stopped tracking ours. Not escalated further here — the
        // next update ~50ms later supersedes this one, and aborting the loop on a transient
        // WouldBlock would be worse than the drop.
        if let Err(e) = stream.send_app_packet_unreliable(OP_CLIENT_UPDATE, &buf) {
            tracing::debug!("NET: position update seq {} did not reach the wire ({:?}) — no \
                             retransmit; the next update supersedes it (#612)",
                            self.position_seq.wrapping_sub(1), e.kind());
        }
    }

    /// Resolve a DRNTP zone-line region's `region_index` to its crossing destination — the target
    /// `(zone_id, [x, y, z])` of the advertised zone point whose `iterator` matches. `None` only
    /// when NO advertised zone point matches the index (a WLD index the `OP_SendZonepoints` list
    /// never carried — a `.wtr`/data gap); such a region is left alone rather than crossed blindly.
    ///
    /// A destination whose `zone_id == current zone` is NOT suppressed here: same-zone DRNTP lines
    /// are legitimate retail content (intra-zone translocators — e.g. the 5 qeynos2 teleport pads,
    /// and 546 such rows DB-wide), and the player stepping on one must be teleported, not stranded.
    /// The self-zone case is instead handled at the call site: it still sends OP_ZoneChange (so the
    /// server repositions us in-zone via `DoZoneSuccess`), applies the resolved coords locally so we
    /// leave the region, and flags the echo to skip the world reconnect (#368). The wedge was never
    /// the crossing itself — it was the receive side reconnecting on the same-zone reposition echo.
    fn resolve_cross_destination(&self, region_index: i32) -> Option<(u16, [f32; 3])> {
        self.world.zone_points.lock().unwrap().iter()
            .find(|zp| zp.iterator as i32 == region_index && zp.zone_id != 0)
            .map(|zp| (zp.zone_id, [zp.server_x, zp.server_y, zp.server_z]))
    }

    /// Apply a SAME-ZONE translocator's in-zone reposition. The position is AUTHORITATIVE, not
    /// provisional: the same-zone branch of `perform_cross` sends NO OP_ZoneChange (see there for why
    /// zoneID=0 would misroute us cross-zone), so there is no server echo to wait for — the server
    /// accepts our streamed OP_ClientUpdate position unconditionally. We therefore mark the position
    /// KNOWN and must NOT set `position_provisional_since`: with no packet there is no echo, and none
    /// of that flag's server-position clearers would ever fire, so it would stick `true` forever — an
    /// observable that never clears, a worse lie than the field it was meant to caveat (#679 review,
    /// confirmed live: `crossing_pending_ms` grew unbounded).
    fn apply_in_zone_reposition(gs: &mut GameState, index: i32, dest_pos: [f32; 3]) {
        // 999999 / 999 sentinel from the zone point = "keep current position" (eqemu:zone/zoning.cpp@7ab909ee4:311): the
        // server keeps us put, so don't teleport to the sentinel — region-leave then relies on the
        // cooldown alone (rare; most same-zone points carry real target coords).
        if dest_pos.iter().all(|c| c.abs() < 900_000.0) {
            gs.player_x = dest_pos[0];
            gs.player_y = dest_pos[1];
            // Zone-point target coords are wire-datum (DB safe coords, model-origin z ~3.1u above the
            // floor) — convert to the internal foot datum (#522).
            gs.player_z = dest_pos[2] - eqoxide_core::coord::WIRE_Z_OFFSET;
            tracing::info!("zone_cross: index={index} → in-zone teleport to ({:.0},{:.0},{:.0})",
                dest_pos[0], dest_pos[1], dest_pos[2]);
        } else {
            tracing::info!("zone_cross: index={index} → in-zone teleport (sentinel keep-position)");
        }
        // The reposition is authoritative (the server accepts the streamed position). Mark it KNOWN;
        // do NOT set `position_provisional_since` — with no packet there is no echo to clear it.
        gs.player_pos_known = true;
        gs.log_msg("zone", "In-zone teleport");
    }

    /// The standing auto-cross hit a zone-line region whose index resolves to NO advertised zone
    /// point (#683 — qrg's only exit region is baked `index=0`, so its exit was a silent no-op and
    /// the character could never leave the zone). Send the same OP_ZoneChange(zoneID=0) a genuine
    /// resolved crossing sends and let the server derive the destination from our position, gated
    /// by [`classify_unresolved_cross`] — see there for the #679-drift defense and the exact
    /// scope of its guarantee (what is property-tested vs. what is a maintained writer invariant).
    ///
    /// HONESTY: nothing here predicts or reports a destination — the client cannot know where the
    /// server will place it. The arrival zone comes exclusively from the server's OP_ZoneChange
    /// echo (`classify_zone_change_echo` → `CrossZoneReconnect` → the normal zone-entry handshake),
    /// so the agent is told where it actually landed, never a guess.
    ///
    /// Returns **true if a packet actually went out** — the caller counts that against the #713
    /// attempt bound. The gated (`Ignore`) arm returns false: it sends nothing, costs the server
    /// nothing, and already has its own once-per-stand report, so bounding it would only make the
    /// gate's refusal go quiet after three ticks for no gain.
    fn cross_unresolved(&mut self, stream: &mut EqStream, gs: &mut GameState, index: i32) -> bool {
        let disposition = {
            let zps = self.world.zone_points.lock().unwrap();
            classify_unresolved_cross(&zps, gs.world.zone_id)
        };
        match disposition {
            UnresolvedCross::SendServerResolved => {
                // Stamp the cooldown exactly like `perform_cross` does: the server round-trip takes
                // tens of ms and we are still standing in the region the whole time — without this
                // the fallback would refire every nav tick.
                self.last_zone_cross = Instant::now();
                self.send_zone_change_packet(stream, gs, 0);
                tracing::info!("zone_cross: zone-line region index={index} has no advertised zone point — requesting a server-resolved crossing (zoneID=0)");
                gs.log_msg("zone", "Crossing zone line (destination resolved by server)");
                true
            }
            UnresolvedCross::Ignore => {
                // Report the refusal ONCE per stand (latch cleared when the probe reads no region).
                // A `tracing::debug!` alone left an agent standing on a `zone_id: null` exit in a
                // gated zone with zero feedback — "crossing in progress" and "refused" were
                // indistinguishable (#683 review F1, measured live in qeynos2).
                // The two stated causes mirror the classify gates EXACTLY (round-3 precision fix):
                // "no server zone points available" covers every way the list can lack a
                // server-originated advert — not yet received, all entries dropped client-side
                // (e.g. the 999999 keep-position sentinel filter), or only synthesized map-label
                // entries present — not just "not yet received".
                if self.gated_cross_reported != Some(index) {
                    self.gated_cross_reported = Some(index);
                    gs.log_msg("zone", "Standing on a zone line with unknown destination — auto-cross is disabled here (no server zone points are available for this zone, or this zone has teleport pads)");
                }
                tracing::debug!("zone_cross: zone-line region index={index} unresolved and the server-resolved fallback is gated (no server zone points available, or a same-zone pad is advertised here) — not crossing");
                false
            }
        }
    }

    fn perform_cross(&mut self, stream: &mut EqStream, gs: &mut GameState, index: i32, dest_zone: u16, dest_pos: [f32; 3]) -> bool {
        self.last_zone_cross = Instant::now();
        if dest_zone == gs.world.zone_id {
            // SAME-ZONE translocator (an intra-zone pad — e.g. the qeynos2 guild pads). The zone point
            // resolves to THIS zone, so it is a pure IN-ZONE teleport, and we must NOT send OP_ZoneChange.
            //
            // Sending OP_ZoneChange(zoneID=0) here was the bug: zoneID=0 makes the server resolve the
            // destination by nearest-XY (`GetClosestZonePointWithoutZone`). A same-zone zone point's DB
            // trigger is a 0,0,0 placeholder, so a real CROSS-zone trigger wins the nearest-XY race and
            // the server zones us to the WRONG zone (qeynos2 guild pad → South Qeynos) — on TOP of the
            // correct local in-zone reposition, i.e. "right location in the zone, then zoned away."
            // Verified against the native RoF2 client: its guild pads teleport within North Qeynos with
            // no zone change. An in-zone move needs no OP_ZoneChange — the OP_ClientUpdate position
            // stream tells the server where we moved (it applies absolute position unconditionally).
            // Only a genuine CROSS-zone line (the `else` branch) sends the packet and zones.
            self.same_zone_cross_at = Some(Instant::now());
            Self::apply_in_zone_reposition(gs, index, dest_pos);
            true
        } else {
            // Genuine CROSS-zone line: request the zone change (zoneID=0 → the server resolves the true
            // destination from our position, correct for a real walk-in crossing, #199) and let the
            // normal world reconnect / zone-entry handshake run.
            self.send_zone_change_packet(stream, gs, dest_zone);
            tracing::info!("zone_cross: in zone-line region index={index} → zone_id={dest_zone}");
            gs.log_msg("zone", &format!("Crossing to zone {}", dest_zone));
            false
        }
    }

    /// True if a SAME-ZONE walk-in cross fired recently enough that a `success=1` OP_ZoneChange
    /// echo is its in-zone reposition (skip the world reconnect, #368). **NON-consuming** (#554):
    /// a duplicate / retransmitted echo must classify the SAME way as the first, so this is a peek,
    /// not a take — consuming it on the first echo was exactly what let a duplicate fall through to
    /// a spurious reconnect (the bounce). Bounded to a short window so a stale flag can never
    /// suppress a later genuine cross-zone or death/bind reconnect: the reposition echo always
    /// returns within the round-trip (tens of ms), so 1.5s is a 20-50x safety margin over the
    /// observed echo latency while still shrinking the wrongly-suppressed-reconnect edge ~3x versus
    /// the original 5s window (#504, #503 follow-up). The window is the only clear; there is no
    /// consume.
    pub(crate) fn same_zone_reposition_pending(&self) -> bool {
        const WINDOW_MS: u128 = 1500;
        matches!(self.same_zone_cross_at, Some(t) if t.elapsed().as_millis() <= WINDOW_MS)
    }

    /// Classify an inbound OP_ZoneChange `success` echo, supplying this loop's live same-zone
    /// pending flag. The receive side (`gameplay.rs`) calls this ONCE per echo and dispatches on the
    /// result — a single classify→dispatch, so the #554 double-cross is unrepresentable. See
    /// [`classify_zone_change_echo`].
    pub(crate) fn classify_zone_change_echo(
        &self, success: i32, echo_zone_id: u16, current_zone_id: u16,
    ) -> ZoneChangeEcho {
        classify_zone_change_echo(success, echo_zone_id, current_zone_id, self.same_zone_reposition_pending())
    }

    /// Send OP_ZONE_CHANGE to request crossing a zone line to `target_zone_id`.
    /// ZoneChange_Struct (88 bytes): char_name[64] + zoneID(u16) + instance_id(u16)
    ///   + y(f32) + x(f32) + z(f32) + zone_reason(u32) + success(i32=0)
    ///     NOTE: zoneID is sent as **0** (the "resolve from my position" sentinel), NOT the resolved
    ///     destination. On zoneID==0 the server (`Handle_OP_ZoneChange`, `eqemu:zone/zoning.cpp@7ab909ee4:49`) routes to
    ///     `GetClosestZonePointWithoutZone` (`eqemu:zone/zone.cpp@7ab909ee4:2093`) — an XY-only, z-agnostic match with no
    ///     water-map/OBB check — and derives the real destination from the matched zone point. Sending a
    ///     nonzero destination instead routes to `GetClosestZonePoint`, whose water-map `InZoneLine` OBB
    ///     test (z-bounded) rejects a valid walk-in with a stale tracked z and logs
    ///     `MQZone … with Unknown Destination` (a false positive that could flag/kick on a strict server),
    ///     and also hard-cancels if the matched point's target != the named zone. zoneID=0 avoids both.
    ///     (`target_zone_id` is kept for logging/clarity; the server resolves the true target itself.)
    ///     This is NOT the same as the old bug of sending our *current* zone (target==current → cancel):
    ///     0 is the documented resolve-from-position sentinel, not a zone id. (eqoxide#199)
    fn send_zone_change_packet(&self, stream: &mut EqStream, gs: &GameState, target_zone_id: u16) {
        // RoF2 ZoneChange_Struct is 100 bytes (rof2_structs.h): char_name[64], zoneID@64,
        // instanceID@66, Unknown068@68, Unknown072@72, y@76, x@80, z@84, zone_reason@88,
        // success@92, Unknown096@96. (Titanium put y/x/z at @68/@72/@76 — 8 bytes earlier — which
        // made the RoF2 server read garbage coords and silently ignore the zone-change request.)
        let mut buf = [0u8; 100];
        let name_bytes = gs.player_name.as_bytes();
        let name_len = name_bytes.len().min(64);
        buf[..name_len].copy_from_slice(&name_bytes[..name_len]);
        buf[64..66].copy_from_slice(&0u16.to_le_bytes());             // zoneID = 0 → server resolves from pos (avoids MQZone false positive; eqoxide#199)
        buf[66..68].copy_from_slice(&0u16.to_le_bytes());             // instanceID = 0 (server resolves from matched zone point)
        // @68..76 Unknown068/Unknown072 left zero.
        buf[76..80].copy_from_slice(&gs.player_y.to_le_bytes());      // y (north)
        buf[80..84].copy_from_slice(&gs.player_x.to_le_bytes());      // x (east)
        buf[84..88].copy_from_slice(&(gs.player_z + eqoxide_core::coord::WIRE_Z_OFFSET).to_le_bytes()); // z (wire datum, #522)
        buf[88..92].copy_from_slice(&0u32.to_le_bytes());             // zone_reason = 0
        buf[92..96].copy_from_slice(&0i32.to_le_bytes());             // success = 0 (request)
        tracing::info!("EQ: sending OP_ZONE_CHANGE target_zone={} from current_zone={} pos=({:.1},{:.1},{:.1})",
                  target_zone_id, gs.world.zone_id, gs.player_x, gs.player_y, gs.player_z);
        stream.send_app_packet(OP_ZONE_CHANGE, &buf);
    }
}

#[cfg(test)]
mod tests {
    /// **#679 — a same-zone in-zone reposition is AUTHORITATIVE, not provisional, and must not leave
    /// a stuck marker.**
    ///
    /// The same-zone branch of `perform_cross` sends NO OP_ZoneChange (zoneID=0 would make the server
    /// resolve nearest-XY and misroute us cross-zone), so there is no server echo. The previous code
    /// marked `position_provisional_since` here and relied on a server-position event to clear it —
    /// but with no packet none ever comes, so the flag stuck `true` forever (confirmed live in the
    /// #679 review: `crossing_pending_ms` grew unbounded). An observable
    /// that never clears is a worse lie than the field it was meant to caveat. The position is
    /// server-accepted and authoritative, so `apply_in_zone_reposition` applies the arrival, marks it
    /// KNOWN, and does NOT set the provisional flag.
    #[test]
    fn an_in_zone_reposition_is_authoritative_not_provisional_679() {
        let mut gs = GameState::new();
        gs.player_x = -615.0; gs.player_y = -83.0; gs.player_z = -14.0;
        gs.player_pos_known = false;
        assert!(gs.position_provisional_since.is_none(), "precondition: not provisional yet");

        ActionLoop::apply_in_zone_reposition(&mut gs, 2, [-153.0, -30.0, 9.0]);

        // 1. The arrival IS applied (this is what makes us leave the trigger region and not re-fire).
        assert_eq!(gs.player_x, -153.0);
        assert_eq!(gs.player_z, 9.0 - eqoxide_core::coord::WIRE_Z_OFFSET, "wire→foot datum (#522)");
        // 2. It is NOT marked provisional. No packet was sent, so no server echo would ever clear it;
        //    a stuck `position_provisional: true` is an observable that never clears. Mutation: set
        //    `position_provisional_since` in `apply_in_zone_reposition` and this assertion goes RED.
        assert!(gs.position_provisional_since.is_none(),
            "a same-zone in-zone reposition is authoritative (no echo to clear a provisional flag) — \
             it must NOT mark the position provisional");
        // 3. The position is marked KNOWN — it is where we are, server-accepted.
        assert!(gs.player_pos_known, "the in-zone reposition position is authoritative → known");
    }

    use super::*;
    use crate::packet_handler::apply_packet;
    use crate::transport::AppPacket;

    /// #522 datum round-trip: the internal FOOT z survives the wire hop unchanged.
    ///
    /// The bug was a datum split across ~8 sites (easy to double-apply or drop one). This pins the
    /// invariant end to end: `foot → OUTBOUND(+offset) → wire → INBOUND(−offset) → foot` is the
    /// identity, and the byte the client actually writes carries the model-origin (wire) datum.
    ///
    /// MUTATION CHECK (each independently turns this RED): drop the `+ WIRE_Z_OFFSET` in
    /// `encode_client_position_update` → the wire-datum assert fails; flip the inbound `− WIRE_Z_OFFSET`
    /// (packet_handler self-branch) to `+` or delete it → the identity assert fails; change the
    /// constant on only one side → both fail.
    #[test]
    fn wire_z_datum_round_trips_to_foot() {
        use eqoxide_core::coord::WIRE_Z_OFFSET;
        use crate::protocol::{decode_position_update, encode_position_update};

        // Grid-aligned foot z (EQ19 is value/8) so the fixed-point encode stays lossless and the
        // test isolates the DATUM conversion from wire quantization.
        let foot = 73.875_f32;

        // OUTBOUND — the client's 46-byte PlayerPositionUpdateClient_Struct. The z the client WRITES
        // must be the model-origin (wire) datum = foot + offset, or native observers render us sunk
        // into the floor (the #522 symptom).
        let buf = encode_client_position_update(7, 42, [10.0, 20.0, foot], [0.0; 3], 0, 0);
        let wire_z = f32::from_le_bytes([buf[26], buf[27], buf[28], buf[29]]);
        assert_eq!(wire_z, foot + WIRE_Z_OFFSET, "outbound wire z must carry the model-origin datum");

        // INBOUND — drive the REAL handler: the server rebroadcasts our position as the 24-byte
        // server struct, and apply_position_update's self-branch must subtract the offset to land
        // gs.player_z back on FOOT. Going through apply_packet (not a replicated formula) means a
        // mutation of the actual inbound conversion turns this RED.
        let server_pkt = encode_position_update(42, 10.0, 20.0, wire_z, 0.0);
        // (sanity: the decoder recovers the wire datum verbatim)
        let upd = decode_position_update(&server_pkt).expect("decode server position update");
        assert!((upd.z - wire_z).abs() < 1e-4, "decoder recovers the wire z");
        let mut gs = GameState::new();
        gs.player_id = 42;            // so the packet is treated as OUR OWN position
        gs.player_z = -999.0;         // poisoned: only the handler's conversion can fix it
        apply_packet(&mut gs, &AppPacket {
            opcode: crate::protocol::OP_CLIENT_UPDATE, payload: server_pkt });
        assert!((gs.player_z - foot).abs() < 1e-4,
            "foot→wire→foot must be the identity through the real handler: sent {foot}, gs.player_z {}",
            gs.player_z);
    }

    /// #624: the wire `animation` field is `speed * 40` (with EQEmu's player special-case 0.7→28,
    /// 0.3→12 — `eqemu:zone/mob.cpp@7ab909ee4:190-196`), NOT a moving/idle boolean. Broadcasting a constant `1` (=speed
    /// 0.025, ~2% of walking pace) makes every observer render us walking regardless of our real
    /// speed, and feeds the server's anti-cheat/endurance models a nonsense value.
    ///
    /// MUTATION CHECK: restore `speed_to_wire_animation` to `if speed_u_per_s > 0.0 { 1 } else { 0 }`
    /// (the pre-fix behavior folded into this helper) → `running_speed_encodes_as_28` and
    /// `walking_speed_encodes_as_12` both go RED (1 != 28, 1 != 12).
    #[test]
    fn stationary_speed_encodes_as_zero() {
        assert_eq!(speed_to_wire_animation(0.0), 0);
    }

    #[test]
    fn running_speed_encodes_as_28() {
        // RUN_SPEED (44 u/s) IS the player-special-cased eq_runspeed_float 0.7 → animation 28.
        assert_eq!(speed_to_wire_animation(RUN_SPEED), 28);
    }

    #[test]
    fn walking_speed_encodes_as_12() {
        // Native walk speed per #623: RUN_SPEED * (0.3/0.7) ≈ 18.857 u/s → eq_runspeed_float 0.3 → 12.
        let walk_speed = RUN_SPEED * (0.3 / 0.7);
        assert_eq!(speed_to_wire_animation(walk_speed), 12);
    }

    #[test]
    fn speed_proportional_between_walk_and_run() {
        // A snared/buffed speed at HALF the run speed (22 u/s → eq_runspeed_float 0.5*0.7 = 0.35 →
        // animation 14) must land at its own proportional encoding, not snap to one of the two named
        // speeds — this is what distinguishes a real computation from a hardcoded walk/run lookup.
        let mid_speed = RUN_SPEED * 0.5;
        assert_eq!(speed_to_wire_animation(mid_speed), 14);
    }

    #[test]
    fn wire_animation_clamps_to_the_signed_10bit_field_bound() {
        // Absurdly fast (a teleport/correction, not real controller motion) must clamp to +511, and
        // a hypothetical negative speed must clamp to -512 — never overflow the field or wrap.
        assert_eq!(speed_to_wire_animation(100_000.0), 511);
        assert_eq!(speed_to_wire_animation(-100_000.0), -512);
    }

    /// A `ControllerHold` fixture. Public fields, so this is just a named literal — but naming it
    /// keeps the #846 tests below reading as "the render thread published THIS" rather than as
    /// struct-literal noise.
    fn held(reason: eqoxide_core::game_state::ControllerHoldReason, secs: f32)
        -> eqoxide_core::game_state::ControllerHold
    {
        eqoxide_core::game_state::ControllerHold { reason, secs }
    }

    /// **#846 — the net thread can never publish a hold the render thread did not publish,
    /// whatever the server does to our position and however long the render loop stays idle.**
    ///
    /// This is the universal `ControllerView::hold`'s doc asserts, tested as a universal rather than
    /// left as prose. #846 attacked it with a GM `#summon`: the summon lands on the NET thread, and
    /// if the net thread could invent a predicament — or keep asserting a stale one — while the
    /// render loop idled, `player.hold` would be a well-formed field an agent has no way to tell
    /// from a fresh one. That is the #343 `connected: true` shape.
    ///
    /// The render loop is modelled by NEVER republishing the `ControllerView` for the whole run:
    /// the view is written once, before the first tick, and then frozen. Every tick after that is a
    /// net tick with an idle render thread, which is exactly the window under attack. (The
    /// complementary axis — the render thread publishing DIFFERENT values over time, including a
    /// withdrawal — is `the_hold_mirror_tracks_the_render_thread_over_time_846` below. Round 1 of
    /// this PR's review found that axis missing here and a latching mirror green across the whole
    /// workspace because of it.)
    ///
    /// **Axes deliberately varied:** the published hold (absent / embedded / underworld); the size
    /// and axis of the server reposition, spanning both sides of `CORRECTION_SQ` (no jump, a 3u
    /// drift below it, a 50u summon, a 500u cross-map summon, a negative-direction summon, and a
    /// Z-only 400u drop the 2D correction test cannot see); and the number of consecutive net ticks
    /// (1..=6), because a one-tick check cannot distinguish "never" from "not yet".
    ///
    /// **The expected value is exact, not "unchanged", and the difference is the #846 review's B3
    /// fix.** On a tick that reaches the correction branch the mirror is WITHDRAWN
    /// (`player_hold = None`), because that branch returns early with `gs.player_x/y/z` holding the
    /// SERVER's new coordinates: pairing them with the frozen controller's hold would assert a wedge
    /// at a position the body was just lifted away from. `None` there is not an invention — the
    /// `pos_correction` handed over on that same statement runs `CharacterController::teleport`,
    /// which drops the hold — it is that value, one tick
    /// early. Both the exact expectation and the weaker never-manufacture property are asserted, so
    /// a change that starts inventing holds fails even if it also changes the branch structure.
    ///
    /// **Axis deliberately NOT varied:** whether the hold is CORRECT. Whether the controller was
    /// right to raise one is `movement.rs`'s job. This pins the property #846 disputes — that
    /// nothing on the net side of the boundary can put a predicament into the answer.
    ///
    /// **What this does NOT establish** (say it, don't imply it away): it does not prove the render
    /// loop ever wakes. The bound on how long a frozen view can persist lives in `app.rs`'s
    /// `poll_external` — a pending `pos_correction`, and any `GameState` mutation at all, mark the
    /// loop active — and `app.rs`'s event loop needs a GPU and a window, so no test in this
    /// workspace reaches it. That wake is UNGUARDED: neutering it (`if false && ..` at
    /// `app.rs:1258`) leaves the whole workspace green, measured. This test covers the honesty claim
    /// (the net side cannot make the value wrong); the wake is the latency bound.
    ///
    /// MUTATION CHECKS (#846, each run independently, results in the PR body — all are WRAP
    /// mutations that leave the mirror statement in place and executing, per #799):
    /// 1. in the correction branch, replace the withdrawal with `gs.player_hold = Some(held(..))`
    ///    (a net-side invention) → RED;
    /// 2. in the correction branch, add
    ///    `self.controller.controller_view.lock().unwrap().pos = gp;` (the net thread adopting the
    ///    correction itself instead of asking the render thread) → RED;
    /// 3. keep the mirror statement but substitute a plausible wrong value for the hold half
    ///    (`Some(ControllerHold { EmbeddedNoRecovery, 1.0 })`) → RED;
    /// 4. drop the correction branch's `gs.player_hold = None;`
    ///    (the B3 fix) → RED on every far row.
    #[tokio::test]
    async fn no_net_tick_can_free_or_manufacture_a_hold_846() {
        use eqoxide_core::game_state::ControllerHoldReason::*;

        let published: [Option<eqoxide_core::game_state::ControllerHold>; 3] = [
            None,
            Some(held(EmbeddedNoRecovery, 3.25)),
            Some(held(UnderworldNoRecovery, 0.5)),
        ];
        // Server repositions, relative to where the controller is frozen. Both sides of
        // `CORRECTION_SQ` (144.0 = 12u, 2D) are covered on purpose: only the far ones reach the
        // correction branch, and the near ones must be just as unable to touch the hold.
        let jumps: [[f32; 3]; 6] = [
            [   0.0,    0.0,    0.0], // no reposition at all
            [   3.0,   -1.0,    0.5], // ordinary sync drift, under the correction threshold
            [  50.0,    0.0,    0.0], // a GM #summon across the room
            [   0.0,  500.0,  -30.0], // a cross-map summon
            [-320.0, -180.0,   12.0], // ...in the other direction
            [   0.0,    0.0, -400.0], // Z only — the correction test is 2D and cannot see this one
        ];

        for hold in published {
            for jump in jumps {
                for ticks in 1..=6u32 {
                    let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
                    let mut nav = new_loop();
                    let mut gs = GameState::new();

                    // The render thread publishes ONCE and then goes idle. Nothing below ever
                    // republishes: every tick from here is a net tick against a frozen view.
                    const FROZEN_POS: [f32; 3] = [812.5, -44.0, 3.75];
                    const FROZEN_HEADING: f32 = 137.5;
                    {
                        let mut view = nav.controller.controller_view.lock().unwrap();
                        view.initialized = true;
                        view.pos = FROZEN_POS;
                        view.heading = FROZEN_HEADING;
                        view.hold = hold;
                    }
                    // Baseline tick: anchors `last_streamed`/`last_pos_send` and returns. Seed `gs`
                    // at the frozen position first, so the anchor is the controller's placement and
                    // not the origin — otherwise EVERY case below would enter the correction branch
                    // on its first tick (measured: it did) and the sub-threshold rows would stop
                    // testing the normal path they were added for.
                    gs.player_x = FROZEN_POS[0];
                    gs.player_y = FROZEN_POS[1];
                    gs.player_z = FROZEN_POS[2];
                    nav.stream_position(&mut stream, &mut gs);

                    // Whether this row's jump can reach the correction branch at all.
                    let far = jump[0] * jump[0] + jump[1] * jump[1] > CORRECTION_SQ;
                    let mut corrections = 0u32;

                    for t in 0..ticks {
                        // The server keeps telling us we are somewhere else — the summon, re-sent.
                        gs.player_x = FROZEN_POS[0] + jump[0];
                        gs.player_y = FROZEN_POS[1] + jump[1];
                        gs.player_z = FROZEN_POS[2] + jump[2];

                        // Per-tick probe of which branch ran. Clearing the slot only affects what
                        // this test can observe — `stream_position` writes it and never reads it —
                        // and the branch taken ALTERNATES on a far row: the correction tick sets
                        // `last_streamed` to the server's position, so the next tick sees no jump,
                        // takes the normal path and writes the controller's position back, which
                        // makes the tick after that a jump again. Expecting `None` on every far
                        // tick would be wrong for exactly that reason.
                        *nav.controller.pos_correction.lock().unwrap() = None;
                        nav.stream_position(&mut stream, &mut gs);
                        let corrected = nav.controller.pos_correction.lock().unwrap().is_some();
                        if corrected { corrections += 1; }
                        let expected = if corrected { None } else { hold };

                        let ctx = format!(
                            "hold={hold:?} jump={jump:?} far={far} corrected={corrected} \
                             tick {}/{ticks}", t + 1);

                        // 1. THE NET THREAD NEVER MANUFACTURES A PREDICAMENT. The weak form of the
                        //    property, asserted on EVERY row so it survives any change to the branch
                        //    structure: whatever ends up in the field is either the render thread's
                        //    own answer or nothing at all — never a third value the net side made up.
                        assert!(gs.player_hold.is_none() || gs.player_hold == hold,
                            "the net thread published a hold the render thread never did: {ctx} \
                             got={:?}", gs.player_hold);

                        // 2. AND THE EXACT VALUE. Mirrored verbatim on the normal path; withdrawn on
                        //    the correction tick, where `pos` is the server's and the frozen hold
                        //    would describe the place we were lifted out of (#846 review B3).
                        assert_eq!(gs.player_hold, expected,
                            "on the normal path the net thread must MIRROR the render thread's hold \
                             verbatim, and on a correction tick it must WITHDRAW it rather than \
                             pair a fresh server position with the old predicament: {ctx}");

                        // 3. AND IT DID NOT REACH ACROSS AND MOVE THE BODY ITSELF. The controller is
                        //    the render thread's; the only thing the net side may do with a
                        //    correction is publish it into `pos_correction` and wait to be asked.
                        //    Note the withdrawal above is a write to `gs`, NOT to the view: the
                        //    render thread's published answer is left exactly as it published it.
                        let view = *nav.controller.controller_view.lock().unwrap();
                        assert_eq!(view.pos, FROZEN_POS,
                            "the net thread must not write the controller's position — freeing the \
                             body is the render thread's move to make: {ctx}");
                        assert_eq!(view.heading, FROZEN_HEADING,
                            "nor its heading: {ctx}");
                        assert_eq!(view.hold, hold,
                            "nor the hold — the view is the render thread's to publish, \
                             and the correction-tick withdrawal writes `gs`, not this: {ctx}");
                    }

                    // REACH CONTROL (#778's lesson: a guard that never reaches its target passes
                    // for the wrong reason). The rows whose 2D jump clears `CORRECTION_SQ` must
                    // actually have entered the correction branch; the rows below it must not.
                    // Without this, a threshold change could quietly move the whole matrix onto the
                    // normal path and every assertion above would still pass.
                    let asked = corrections > 0;
                    assert_eq!(asked, far,
                        "reach control: a jump past CORRECTION_SQ must reach the correction branch \
                         and one under it must not (note the test is 2D, so the Z-only row is an \
                         'under it' row — that blindness is `stream_position`'s, deliberately): \
                         jump={jump:?} far={far} asked={asked}");
                }
            }
        }
    }

    /// **#846 review B2 — the hold mirror must TRACK the render thread over time, withdrawal
    /// included.** The axis the round-1 property test was missing.
    ///
    /// The matrix above varies what the SERVER does across 108 rows and freezes what the render
    /// thread published; it therefore could not see a mirror that never withdraws. Measured in
    /// review: wrapping the mirror in a latch —
    ///
    /// ```text
    /// let __prev = gs.player_hold;
    /// gs.player_hold = view.hold;
    /// if gs.player_hold.is_none() { gs.player_hold = __prev; }   // never withdraw
    /// ```
    ///
    /// — left the whole workspace green apart from the two tests THIS PR adds: with this test and
    /// `a_re_asserted_summon_never_pairs_a_fresh_pos_with_a_stale_hold_846` skipped, the latch is
    /// invisible to every other target in the repo (42 headers / 42 `test result:` lines, 1856
    /// passed, 0 failed, 45 ignored, 2 filtered — the clean baseline is 1858 passed). The round-1
    /// property test beside this one passes under all three latch mutations below, which is what
    /// made B2 a real gap and not a stylistic one. The never-withdrawn hold is the failure
    /// `ControllerView::hold`'s own doc names.
    ///
    /// **Axes varied:** every ordered transition between four published values — absent, two
    /// DIFFERENT `Some`s with different reasons, and a third `Some` differing from one of them only
    /// in `secs`. The last one matters: a latch keyed on `is_none()` survives a `Some`→`Some` check,
    /// and a write-once latch survives a `None`→`Some` one, so the schedule walks all of them in
    /// both directions. The body is kept still, so every tick takes the normal (mirroring) path —
    /// the correction path's deliberate withdrawal is the matrix above's job, and mixing them here
    /// would let a mutation hide in the disjunction.
    ///
    /// MUTATION CHECKS (#846, run independently, results in the PR body):
    /// 1. the latch above (mirror statement left written and executing, per #799) → RED;
    /// 2. a write-once latch (`if gs.player_hold.is_none() { gs.player_hold = view.hold }`)
    ///    → RED;
    /// 3. mirror only the reason and keep the previous `secs` → RED.
    #[tokio::test]
    async fn the_hold_mirror_tracks_the_render_thread_over_time_846() {
        use eqoxide_core::game_state::ControllerHoldReason::*;

        // Four published values, walked as EVERY ordered pair (16 transitions, self-transitions
        // included) so no single-direction latch survives.
        let values: [Option<eqoxide_core::game_state::ControllerHold>; 4] = [
            None,
            Some(held(EmbeddedNoRecovery, 3.25)),
            Some(held(UnderworldNoRecovery, 12.0)),
            Some(held(EmbeddedNoRecovery, 41.5)), // same reason as [1], different `secs`
        ];

        const STILL: [f32; 3] = [-64.0, 220.5, 18.25];

        for from in values {
            for to in values {
                let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
                let mut nav = new_loop();
                let mut gs = GameState::new();

                {
                    let mut view = nav.controller.controller_view.lock().unwrap();
                    view.initialized = true;
                    view.pos = STILL;
                    view.hold = from;
                }
                gs.player_x = STILL[0];
                gs.player_y = STILL[1];
                gs.player_z = STILL[2];
                nav.stream_position(&mut stream, &mut gs); // baseline: anchors last_streamed
                nav.stream_position(&mut stream, &mut gs);
                assert_eq!(gs.player_hold, from,
                    "precondition: the render thread's first answer reached the GameState \
                     (from={from:?} to={to:?})");

                // The render thread renders another frame and publishes a DIFFERENT answer — the
                // body was freed, or wedged, or has been wedged for longer.
                nav.controller.controller_view.lock().unwrap().hold = to;
                nav.stream_position(&mut stream, &mut gs);

                assert_eq!(gs.player_hold, to,
                    "the mirror is level-triggered and the republish IS the clear: a hold written \
                     once and never withdrawn keeps reporting a wedged body that is already free, \
                     and one whose `secs` never advances reports a fresh wedge as an old one \
                     (from={from:?} to={to:?})");

                // …and it stays tracked, not just on the transition tick.
                for _ in 0..3 {
                    nav.stream_position(&mut stream, &mut gs);
                    assert_eq!(gs.player_hold, to,
                        "and it keeps tracking on later ticks (from={from:?} to={to:?})");
                }

                // Reach control: the body never moved, so nothing here took the correction branch —
                // every assertion above is about the MIRROR, not about the withdrawal beside it.
                assert!(nav.controller.pos_correction.lock().unwrap().is_none(),
                    "reach control: this test must exercise the normal (mirroring) path only — a \
                     correction here would make the withdrawal, not the mirror, explain the result");
            }
        }
    }

    /// **#846 review B1 — a zone-in must clear the departed zone's hold, and it must STAY clear
    /// when the render loop publishes nothing across the whole zone load.**
    ///
    /// `GameState::begin_zone_in` sets `player_hold = None`, and its own doc says that clear is what
    /// covers "the render loop does not publish at all" (the ~10 s asset load) while `app.rs`'s
    /// `clear_hold` covers "it keeps rendering through the load". Measured in the round-1 review:
    /// the first half did not work. `stream_position` mirrors `ControllerView::hold`
    /// unconditionally on every ~10 ms net tick, so the departed zone's `Some(EmbeddedNoRecovery,
    /// 7.5)` was back one tick after the clear —
    ///
    /// ```text
    /// after begin_zone_in: hold=None                            after ONE net tick: hold=Some(..)
    /// ```
    ///
    /// — a confident "you are wedged" about geometry in a zone the character has left, served on
    /// the agent observation with nothing to distinguish it from a live one. The mirror is not at
    /// fault: what the render thread last published is exactly the stale thing. So the clear has to
    /// reach the VIEW, which is what `ControllerSlots::begin_zone_in` does and what the two
    /// net-thread zone-in call sites (`gameplay::run_zone_entry_handshake`, `login.rs`'s zone
    /// reconnect) now call.
    ///
    /// The render loop is modelled by never republishing after the wedge: not one frame across the
    /// entire load.
    ///
    /// **What that model is and is not (round-2 correction).** It is NOT a claim that the render
    /// thread falls silent when `begin_zone_in` runs — it does not. `controller.begin_zone_in(gs)`
    /// is the first statement of `run_zone_entry_handshake`, before `send_zone_entry`, and the
    /// render thread does not learn of the zone change until `OP_NEW_ZONE` arrives later in that
    /// same loop, so during the early handshake it is still stepping the OLD collision and
    /// republishing the old hold into the view. The reason the clear actually sticks is different:
    /// `stream_position` is not running at all during the handshake (it is awaited inside
    /// `run_gameplay_phase`), and by the time gameplay resumes the render thread has seen the new
    /// zone, dropped collision and cleared the hold via `clear_hold`. Never-republishing is
    /// therefore the STRICTEST model of that gap — the one under which a mirror that restores the
    /// departed value has nothing else to blame — not a description of the render thread.
    ///
    /// MUTATION CHECKS (#846, run independently, results in the PR body):
    /// 1. drop `self.controller_view.lock().unwrap().hold = None;` from
    ///    `ControllerSlots::begin_zone_in`, leaving the `gs.begin_zone_in()` call in place and
    ///    executing (the pre-fix behaviour, and a WRAP mutation per #799) → RED on the first
    ///    post-zone-in tick;
    /// 2. revert `run_zone_entry_handshake` to `gs.begin_zone_in()` → RED in
    ///    `a_zone_entry_handshake_clears_the_departed_zones_hold_at_the_view_846`
    ///    (`gameplay.rs`), which is the call-site half of this.
    #[tokio::test]
    async fn a_zone_in_clears_the_departed_zones_hold_for_good_846() {
        use eqoxide_core::game_state::ControllerHoldReason::EmbeddedNoRecovery;

        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut nav = new_loop();
        let mut gs = GameState::new();

        const WEDGED_IN_OLD_ZONE: [f32; 3] = [-812.5, 43.0, -119.75];
        let hold = held(EmbeddedNoRecovery, 7.5);

        {
            let mut view = nav.controller.controller_view.lock().unwrap();
            view.initialized = true;
            view.pos = WEDGED_IN_OLD_ZONE;
            view.hold = Some(hold);
        }
        gs.player_x = WEDGED_IN_OLD_ZONE[0];
        gs.player_y = WEDGED_IN_OLD_ZONE[1];
        gs.player_z = WEDGED_IN_OLD_ZONE[2];
        nav.stream_position(&mut stream, &mut gs); // baseline
        nav.stream_position(&mut stream, &mut gs);
        assert_eq!(gs.player_hold, Some(hold),
            "precondition: the old zone's wedge is live in the GameState the API serialises");

        // The zone-entry handshake begins.
        //
        // NOTE ON WHY THIS HOLDS, corrected in round 2: it is NOT that the render thread goes quiet
        // at this moment. `controller.begin_zone_in(gs)` is the FIRST statement of
        // `run_zone_entry_handshake`, before `send_zone_entry`, and the render thread does not learn
        // of the zone change until `OP_NEW_ZONE` arrives later in that same loop — so for the early
        // handshake it is still stepping the OLD collision and republishing the old hold into the
        // view. What makes the clear stick is that `stream_position` is not running at all during
        // the handshake (it is awaited inside `run_gameplay_phase`), and by the time gameplay
        // resumes the render thread has seen the new zone, dropped collision, and published
        // no hold via `clear_hold`. Never-republishing is therefore a MODEL of that gap, not
        // a claim about the render thread's behaviour — and it is the strictest model, because it
        // is the one under which a mirror that restores the departed value has nothing else to
        // blame.
        nav.controller_slots().begin_zone_in(&mut gs);
        assert!(gs.player_hold.is_none(),
            "the zone-in clear itself (this half is `GameState::begin_zone_in` and predates #846)");

        for tick in 1..=12 {
            nav.stream_position(&mut stream, &mut gs);
            assert!(gs.player_hold.is_none(),
                "net tick {tick} after the zone-in restored the DEPARTED zone's hold — the mirror \
                 republishing a predicament about geometry that has been dropped, which is exactly \
                 what an agent cannot tell from a live one (#846 review B1)");
        }

        // The source, not just the copy: the value the mirror reads is what was cleared.
        assert_eq!(nav.controller.controller_view.lock().unwrap().hold, None,
            "the clear must reach the view the mirror reads — clearing only the GameState copy is \
             what round 1 measured as surviving exactly one net tick");

        // And the render thread can still put a hold back: the first frame it publishes in the NEW
        // zone is mirrored normally. (That it is the ONLY thing that can is the separate universal
        // held by `no_net_tick_can_free_or_manufacture_a_hold_846`; this example only shows the
        // invalidation is not a latch.)
        let new_hold = held(EmbeddedNoRecovery, 0.25);
        nav.controller.controller_view.lock().unwrap().hold = Some(new_hold);
        nav.stream_position(&mut stream, &mut gs);
        assert_eq!(gs.player_hold, Some(new_hold),
            "the invalidation must not latch the field OFF either — a zone-in that permanently \
             silenced the disclosure would trade a stale wedge alarm for a missing one");
    }

    /// **#846 — the one window where `pos` and `hold` came apart, and what closed it.**
    ///
    /// `GameState::player_hold`'s doc says the position beside a stale hold "is stale in the same
    /// breath and by the same amount". On the tick `stream_position` detects a server correction
    /// (a GM `#summon`, a knockback, an anti-cheat snap) that was not true: the branch hands the
    /// jump to the controller and returns EARLY, leaving `gs.player_x/y/z` holding the SERVER's new
    /// coordinates while `gs.player_hold` still held the controller's frozen answer — a fresh
    /// position next to an old predicament, with nothing in the payload marking the pair.
    ///
    /// Round 1 of this PR called that window "ONE net tick (~10 ms) wide". **That was measured
    /// against a server that asserts the correction once.** Re-measured against one that re-asserts
    /// it every tick while the render loop idles, the window reopened on every other tick,
    /// indefinitely (`D.D.D.D.D.D.` — diverged 6 of 12) — it was "until the render loop wakes"
    /// after all, at a 50% duty cycle. Whether a live EQEmu server re-asserts is UNDETERMINED here;
    /// no live run backs this test, and the repeat model is not exotic (`app.rs:1256`'s own #116
    /// comment describes the loop that produces it).
    ///
    /// So the branch now WITHDRAWS the hold instead of leaving it standing, and this test
    /// pins the fixed pairing under the re-asserting server: on every correction tick `pos` is the
    /// server's and `hold` is `None`, and once the render thread adopts the correction the two are
    /// the controller's again. The withdrawal is not an invention — see the branch's comment and
    /// `CharacterController::teleport`, which drops the hold.
    ///
    /// MUTATION CHECKS (#846, WRAP mutations, results in the PR body):
    /// 1. drop the correction branch's `gs.player_hold = None;`
    ///    → RED (the round-1 behaviour: `pos` fresh, `hold` stale, every other tick, forever);
    /// 2. gate the `pos_correction` hand-off on `gs.player_hold.is_none()` → RED at the
    ///    `pos_correction` assertion. That is the mutation that would make the divergence
    ///    genuinely unrecoverable in the field: a held body would never ask the render loop to
    ///    adopt anything.
    #[tokio::test]
    async fn a_re_asserted_summon_never_pairs_a_fresh_pos_with_a_stale_hold_846() {
        use eqoxide_core::game_state::ControllerHoldReason::EmbeddedNoRecovery;

        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut nav = new_loop();
        let mut gs = GameState::new();

        const WEDGED: [f32; 3] = [100.0, 200.0, 10.0];
        const SUMMONED_TO: [f32; 3] = [-250.0, 640.0, -14.0];
        let hold = held(EmbeddedNoRecovery, 7.5);

        // The render thread publishes a wedged body, then the loop goes idle. It publishes again
        // only at the very end, when it finally adopts the correction.
        {
            let mut view = nav.controller.controller_view.lock().unwrap();
            view.initialized = true;
            view.pos = WEDGED;
            view.hold = Some(hold);
        }
        gs.player_x = WEDGED[0];
        gs.player_y = WEDGED[1];
        gs.player_z = WEDGED[2];
        nav.stream_position(&mut stream, &mut gs); // baseline tick
        nav.stream_position(&mut stream, &mut gs);
        assert_eq!(gs.player_hold, Some(hold), "precondition: the wedge reached the GameState");
        assert_eq!([gs.player_x, gs.player_y, gs.player_z], WEDGED,
            "precondition: and so did the position it describes");
        assert!(nav.controller.pos_correction.lock().unwrap().is_none(),
            "precondition: nothing has asked the controller to move");

        // A GM #summon lands on the net thread and the server KEEPS asserting it: every tick, the
        // OP_ClientUpdate handler writes the server's coordinates back into `gs`. The render loop
        // is idle throughout, so the controller never adopts and the branch fires every time.
        let mut corrections = 0;
        for tick in 1..=12 {
            gs.player_x = SUMMONED_TO[0];
            gs.player_y = SUMMONED_TO[1];
            gs.player_z = SUMMONED_TO[2];
            nav.stream_position(&mut stream, &mut gs);

            // Which branch ran is readable from `gs` itself, so the `pos_correction` slot is left
            // untouched all the way through — the correction the net thread parked on tick 1 must
            // still be sitting there at the end, unconsumed. (The branch ALTERNATES: a correction
            // tick sets `last_streamed` to the server's position, so the next tick sees no jump and
            // the normal path writes the frozen controller's position back.)
            let corrected = [gs.player_x, gs.player_y, gs.player_z] == SUMMONED_TO;
            if corrected { corrections += 1; }
            assert!(nav.controller.pos_correction.lock().unwrap().is_some(),
                "tick {tick}: the correction must stay parked for the render thread — the net \
                 thread hands it over and waits, it never adopts it itself");

            if corrected {
                assert_eq!([gs.player_x, gs.player_y, gs.player_z], SUMMONED_TO,
                    "tick {tick}: on the correction tick `pos` is the SERVER's — the early return \
                     leaves it standing");
                assert!(gs.player_hold.is_none(),
                    "tick {tick}: …and `hold` must be WITHDRAWN, not left describing the place the \
                     body was just lifted out of. This pairing is what #846 was filed about, and \
                     under a re-asserting server it recurs indefinitely rather than for one tick");
            } else {
                assert_eq!([gs.player_x, gs.player_y, gs.player_z], WEDGED,
                    "tick {tick}: on a normal-path tick the controller's position is written back");
                assert_eq!(gs.player_hold, Some(hold),
                    "tick {tick}: …and it is paired with the controller's own hold, both describing \
                     the same frozen instant");
            }
        }
        // REACH CONTROL: the re-asserting server must actually keep re-entering the branch. If the
        // fixture stopped producing corrections the loop above would pass vacuously on its
        // normal-path arm. Round 1 measured 6 of 12 here (the alternating duty cycle); the count is
        // asserted as ">= 6" rather than "== 6" so the test pins the recurrence, not the phase.
        assert!(corrections >= 6,
            "reach control: the re-asserting server must keep reaching the correction branch — \
             got {corrections} of 12 ticks");

        // The render loop finally wakes, adopts the correction and publishes from the new position:
        // `teleport` has dropped the hold, so what it publishes is `None` at the summoned position —
        // the same pair the net thread has been serving, now from the controller itself.
        {
            let mut view = nav.controller.controller_view.lock().unwrap();
            view.pos = SUMMONED_TO;
            view.hold = None;
        }
        *nav.controller.pos_correction.lock().unwrap() = None;
        nav.stream_position(&mut stream, &mut gs);
        assert_eq!([gs.player_x, gs.player_y, gs.player_z], SUMMONED_TO,
            "after adoption the controller's position IS the server's, so the correction branch is \
             done firing and the normal path writes it back");
        assert!(gs.player_hold.is_none(), "and the pair is the controller's own again");
        assert!(nav.controller.pos_correction.lock().unwrap().is_none(),
            "reach control: no correction is detected once the controller has adopted — otherwise \
             the assertions above would be the correction branch's again, not the normal path's");
    }

    /// #624 REVIEW FOLLOW-UP: exercises the REAL send cadence — `stream_position`/
    /// `send_position_update` via the `POS_SEND_MOVING_MS` (280ms) throttle — not just the pure
    /// `speed_to_wire_animation` formula. A prior version of this fix computed the right formula but
    /// fed it a MISMATCHED WINDOW: `gs.player_x/y/z` is mirrored on every ~10ms render tick
    /// regardless of whether a send fires, so at the moment a throttled send actually goes out, the
    /// distance measured against it was only the most recent tick's sliver of movement (~10ms
    /// worth), while `dt_secs` measured the full ~280ms since the last real send — silently flooring
    /// every sustained run's reported speed back down near the walking constant this issue exists to
    /// remove. The fix anchors both the distance AND the elapsed time to `last_sent_pos`/
    /// `last_pos_send`, which are updated ONLY together, at the moment a packet is actually put on
    /// the wire (see their doc comments on the `ActionLoop` struct).
    ///
    /// The agent API exposes no `animation`/speed field for any entity (the observed entities is
    /// position-only), so the only way to check what we actually TOLD the server is to read the raw
    /// wire bytes — exactly what the reviewer did with temporary `tracing::warn!` instrumentation.
    /// This test does the same thing permanently, via a real loopback `EqStream` peer socket
    /// (`test_stream_with_peer`): `send_app_packet_unreliable`'s datagran never enters the tracked
    /// resend window, so `sent_app_packets()` (which only sees `OP_Packet`-framed reliable sends)
    /// cannot see it — a real socket is the only way to observe it.
    ///
    /// MUTATION CHECK: change the normal-path call in `stream_position` from
    /// `self.send_position_update(stream, gs, self.last_sent_pos, pos, view.heading)`
    /// back to using `[gs.player_x, gs.player_y, gs.player_z]` as the `from` position (the windowing
    /// bug this test was added to catch) → the received `anim` collapses to ~1 (fails the `anim >=
    /// 20` assertion below), even though every pure-function unit test above still passes untouched.
    #[tokio::test]
    async fn sustained_running_over_the_real_throttle_reports_real_speed_not_a_tick_sliver() {
        let (mut stream, _rx, peer_sock, _addr) =
            crate::transport::test_stream_with_peer(Default::default()).await;
        let mut nav = new_loop();
        let mut gs = GameState::new();

        // First tick: the controller hasn't "spawned" yet (`view.initialized == false` by default),
        // so this is a no-op — it must NOT consume the `!streamed_init` baseline tick below.
        nav.stream_position(&mut stream, &mut gs);
        {
            let mut view = nav.controller.controller_view.lock().unwrap();
            view.initialized = true;
            view.pos = [0.0, 0.0, 0.0];
        }
        // This tick establishes the streamed baseline (`last_streamed`/`last_pos_send`/
        // `last_sent_pos` all anchor here) and returns without sending.
        nav.stream_position(&mut stream, &mut gs);

        // Drive the controller east at exactly RUN_SPEED (44 u/s), ticking every ~10ms — the real
        // gameplay loop's cadence (`gameplay.rs:704,708`) — for just over one throttle period
        // (`POS_SEND_MOVING_MS` = 280ms), so exactly one throttled OP_ClientUpdate send fires.
        const TICK_MS: u64 = 10;
        let ticks = 320 / TICK_MS;
        let mut x = 0.0f32;
        for _ in 0..ticks {
            tokio::time::sleep(Duration::from_millis(TICK_MS)).await;
            x += RUN_SPEED * (TICK_MS as f32 / 1000.0);
            nav.controller.controller_view.lock().unwrap().pos = [x, 0.0, 0.0];
            nav.stream_position(&mut stream, &mut gs);
        }

        // Read back whatever actually hit the wire. `test_stream_with_peer`'s `SessionInfo::default()`
        // (encode_pass1/pass2 = 0, key = 0, crc_bytes = 0) is the identity encode, so a raw datagram
        // is exactly `[opcode_lo, opcode_hi, payload...]` with no CRC suffix — decode it by hand
        // rather than reaching for `transport`'s private `decode_raw_app`.
        let mut buf = [0u8; 512];
        let anim = loop {
            let (n, _from) = tokio::time::timeout(
                Duration::from_millis(500), peer_sock.recv_from(&mut buf),
            )
                .await
                .expect("a throttled OP_ClientUpdate should have been sent within the window")
                .expect("recv_from should succeed on a live loopback socket");
            let d = &buf[..n];
            assert!(d[0] != 0x00, "a raw unreliable app packet must have a non-zero lead byte");
            let opcode = u16::from_le_bytes([d[0], d[1]]);
            if opcode == crate::protocol::OP_CLIENT_UPDATE {
                let payload = &d[2..];
                assert_eq!(payload.len(), 46, "PlayerPositionUpdateClient_Struct is 46 bytes");
                let anim_bits = u32::from_le_bytes(payload[34..38].try_into().unwrap());
                break anim_bits as i32;
            }
            // Anything else (e.g. a stray reliable-protocol byte pattern) isn't what we're after —
            // keep draining until the position update itself shows up or the timeout above fires.
        };

        assert!((20..=32).contains(&anim),
            "running at RUN_SPEED (44 u/s) for a full ~280ms throttle window must report an \
             animation near 28 (running), not the ~1 a per-tick-sliver window (or the old hardcoded \
             boolean) would produce — got {anim}");
    }

    /// #643: This pins the publisher half of the net→op path (the op half is pinned by the app
    /// crate's `tests/entity_pose_643.rs`). It also pins the SIGN of the gait field: `animation` is
    /// `signed animation:10` on the wire, so a mob backing up carries a negative gait — reporting
    /// the raw unsigned bits would turn -12 into a confident, wrong 1012.
    #[test]
    fn sync_entities_publishes_pose_and_gait_643() {
        use eqoxide_core::game_state::{Gait, Pose};
        let mut gs = GameState::new();
        let mut sitter = eqoxide_core::game_state::make_entity(1, "a_sitter", 1.0, 2.0, 3.0, true);
        sitter.pose = Pose::Sitting;
        sitter.gait = Some(Gait::from_wire_10bit(12));
        gs.upsert_entity(sitter);
        let mut backer = eqoxide_core::game_state::make_entity(2, "a_backpedaller", 4.0, 5.0, 6.0, true);
        backer.gait = Some(Gait::from_wire_10bit(1012)); // 10-bit two's complement for -12
        gs.upsert_entity(backer);
        let mut weird = eqoxide_core::game_state::make_entity(3, "a_weirdo", 7.0, 8.0, 9.0, true);
        weird.pose = Pose::from_wire(199);
        gs.upsert_entity(weird);

        let group: eqoxide_ipc::GroupShared = std::sync::Arc::new(std::sync::Mutex::new(eqoxide_ipc::GroupSnapshot::default()));
        let nav = test_action_loop(group);
        nav.sync_entities(&gs);

        let poses = nav.world.entity_poses();
        assert_eq!(poses["a_sitter"].pose, "sitting");
        assert_eq!(poses["a_sitter"].gait, Some(12));
        assert_eq!(poses["a_backpedaller"].pose, "standing");
        assert_eq!(poses["a_backpedaller"].gait, Some(-12),
            "a backing-up mob's gait is NEGATIVE (signed 10-bit); the raw bits 1012 would be a lie");
        assert_eq!(poses["a_weirdo"].pose, "unknown(199)",
            "an unrecognised pose code reaches the agent as unknown, not as a plausible default");
        assert_eq!(poses["a_weirdo"].gait, None,
            "no position update yet => null ('not reported'), not 0 ('stationary')");
    }

    fn test_action_loop(group: eqoxide_ipc::GroupShared) -> ActionLoop {
        test_action_loop_with_maps_dir(group, std::path::PathBuf::new())
    }

    /// Same as `test_action_loop` but with a caller-controlled `maps_dir`, for the #816
    /// zone-map tests below (which need a real directory on disk to place/omit `.txt` files).
    fn test_action_loop_with_maps_dir(
        group: eqoxide_ipc::GroupShared, maps_dir: std::path::PathBuf,
    ) -> ActionLoop {
        ActionLoop::new(ActionLoopSlots {
            world: Default::default(),
            quest: Default::default(),
            group_slots: eqoxide_ipc::GroupSlots { group, ..Default::default() },
            command: Default::default(),
            social: Default::default(),
            merchant_slots: Default::default(),
            inventory_slots: Default::default(),
            interact: Default::default(),
            chat: Default::default(),
            controller: Default::default(),
            guild_slots: Default::default(),
            collision: Default::default(),
            maps_dir,
        })
    }

    /// **#713 item 1 (the #683 review's F3): the standing auto-cross is BOUNDED, and its terminal
    /// state is OBSERVABLE — end to end, through the real `drain_zone_cross`.**
    ///
    /// The regression: a character left standing in a zone-line region the server will not zone
    /// re-sent `OP_ZoneChange` every 10 s cooldown, forever, and each attempt is a server-side
    /// anomaly event. Nothing ever said it was hopeless, so an agent polling the client saw a
    /// "crossing" that was neither progressing nor failing.
    ///
    /// The universal here — *the client cannot exceed `MAX_CROSS_ATTEMPTS` per continuous stand* —
    /// is discharged as a property in `eqoxide_core::zone_cross`
    /// (`auto_cross_attempts_are_bounded_per_stand_713`, over all 9841 tick sequences). THIS test is
    /// the specific-regression example: it drives the real auto-cross with a real collision grid and
    /// a real DRNTP region and pins the four things the property cannot see — that the packets stop,
    /// that the message log says they stopped, and that `GameState` carries the terminal fact for
    /// the agent-ops layer to publish. Walking off the line to re-arm is pinned by
    /// `the_escape_hatch_works_on_the_tick_you_step_off_713` instead — see there for why it cannot
    /// live under this test's cooldown-rewinding fixture.
    ///
    /// **Mutation checks** (each reverts one part of the #713 change):
    /// * delete the `blocks()` guard in `drain_zone_cross` → the attempt-count assertion goes RED
    ///   (crossings keep firing every tick);
    /// * delete the `gs.log_msg("zone", "Stopped trying …")` → the "told once" assertion goes RED;
    /// * delete `gs.zone_cross_attempts = None` from the off-region branch → RED in
    ///   `the_escape_hatch_works_on_the_tick_you_step_off_713`, not here (a character that walks
    ///   away and comes back can never cross again);
    /// * count attempts in the `Ignore`/same-zone arms too (i.e. make `cross_unresolved` return
    ///   `true` unconditionally) → nothing here goes red, which is why the gated case is pinned by
    ///   `cross_unresolved`'s own return value rather than by this test alone.
    #[tokio::test]
    async fn the_standing_auto_cross_stops_after_the_bound_and_says_so_713() {
        use eqoxide_core::zone_cross::MAX_CROSS_ATTEMPTS;
        use eqoxide_zone_geometry::zone_assets;
        const DEST: u16 = 30;
        const IDX: i32 = 7;
        const HERE: u16 = 54;

        let mut al = new_loop();
        let collision = al.collision.clone();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        // Advertised points exist and are CROSS-zone only, so `classify_unresolved_cross` opens the
        // server-resolved fallback — but none of them carries region index IDX, so the region the
        // character stands in is UNRESOLVED. That is the #683 shape, and the shape that refires.
        *al.world.zone_points.lock().unwrap() = vec![zp_at(99, DEST, [100.0, 200.0, 0.0])];
        let grid = zone_assets::ZoneAssetState::test_ready_with_water(Some(std::sync::Arc::new(
            eqoxide_core::region_map::RegionMap::zone_line_box(-4.0, 4.0, -4.0, 4.0, -2.0, 2.0, IDX),
        ))).collision().unwrap().clone();
        *collision.write().unwrap() = Some(grid);

        let mut gs = GameState::new();
        gs.world.zone_name = "testfixture".into();
        gs.world.zone_id = HERE;
        gs.player_x = 0.0; gs.player_y = 0.0; gs.player_z = 0.0;
        // PREMISE, asserted rather than assumed: the character really is standing in the region, so
        // the auto-cross has something to fire at every tick.
        assert_eq!(collision.read().unwrap().as_ref().unwrap()
                       .zone_line_at_standing([gs.player_x, gs.player_y, gs.player_z]), Some(IDX),
            "premise: the fixture must put the character INSIDE the DRNTP region");

        // Tick the auto-cross far more times than the bound, expiring the cooldown each time (the
        // cooldown is the only other thing that limits the refire, and it is what makes the
        // unbounded case one attempt per 10s rather than one per frame).
        let attempts = |gs: &GameState| gs.messages.iter()
            .filter(|m| m.text.contains("Crossing zone line (destination resolved by server)")).count();
        for _ in 0..(MAX_CROSS_ATTEMPTS as usize + 5) {
            al.last_zone_cross = Instant::now() - std::time::Duration::from_secs(60);
            al.drain_zone_cross(&mut stream, &mut gs);
        }
        assert_eq!(attempts(&gs), MAX_CROSS_ATTEMPTS as usize,
            "#713 F3: the auto-cross must STOP after {MAX_CROSS_ATTEMPTS} attempts in one stand — \
             an unbounded refire is a server anomaly event every cooldown for as long as we stand here");

        // The terminal state is OBSERVABLE and DISTINGUISHABLE, on both channels an agent reads.
        let stops: Vec<_> = gs.messages.iter()
            .filter(|m| m.text.contains("Stopped trying to cross this zone line")).collect();
        assert_eq!(stops.len(), 1,
            "the stop must be announced EXACTLY once — silence would leave an agent waiting forever \
             for a crossing that will never be attempted again, and repeating it every cooldown \
             would just move the retry storm into the message log");
        let tally = gs.zone_cross_attempts.expect("the terminal fact must reach GameState");
        assert!(tally.blocks(), "and it must read as BLOCKING — this is what stops the \
                                    auto-cross retry loop");
        assert_eq!(tally.count(), MAX_CROSS_ATTEMPTS);
        assert_eq!(tally.last_index(), IDX);
        // The re-arm (walking off the line) moved to
        // `the_escape_hatch_works_on_the_tick_you_step_off_713`. It is not a tail of this test any
        // more because the fixture THIS test needs — a cooldown rewound before every tick, so the
        // bound rather than the cooldown is what stops the sends — is exactly the fixture that hid
        // the round-2 B2 defect: it handed the off-region probe a window the field never gives it.
    }

    /// **#713 review round 2, B2: the escape hatch the client TELLS the agent to use works on the
    /// tick the agent steps off — not one cooldown later, and not never.**
    ///
    /// The defect this pins is an agent-honesty defect, not a retry defect. On reaching the bound
    /// the client writes, unhedged, "Step off every zone line and back on to try again"
    /// (message log) and "walk OFF every zone-line region and back on (that clears the tally)"
    /// (the same instruction). The reset that makes those sentences true used to sit inside
    /// the 10 s auto-cross cooldown guard — and the bound-reaching attempt STAMPS that cooldown on
    /// its way out (`cross_unresolved`), so the off-region probe was dormant for the whole window
    /// immediately after the instruction was issued. An agent that complied promptly saw nothing
    /// change, and the crossing stayed stopped, so it could not tell "I did it wrong"
    /// from "it doesn't work". A walk-off/walk-on excursion shorter than the cooldown was sampled
    /// ON the line at both ends and cleared nothing at all.
    ///
    /// **Why this is a separate test from the bound test above.** The bound test rewinds
    /// `last_zone_cross` before every tick, including before its walk-off drain — a fixture
    /// PRODUCING the precondition instead of the code REACHING it. It therefore graded the reset
    /// under a cooldown window the field does not supply, and passed throughout. Here the hostile
    /// precondition is produced by the client itself (the third attempt stamps the cooldown) and
    /// then ASSERTED as a premise, and nothing after that line touches `last_zone_cross` until the
    /// cooldown's own effect is what is being measured.
    ///
    /// **Mutation checks, measured (#713 review round 2), not reasoned:**
    /// * re-guard the off-region reset with the cooldown (`if index.is_none() &&
    ///   self.last_zone_cross.elapsed() > ZONE_CROSS_COOLDOWN_MS`) — i.e. restore the pre-fix
    ///   behaviour → RED at the "cleared on the very next tick" assertion. The bound test above
    ///   stays GREEN under exactly this mutation, which is the whole reason this test exists.
    /// * delete the cooldown from the SEND guard → RED, but at the "re-arm survives stepping back
    ///   on" assertion rather than the rate-limit one below it: with no cooldown the tick that steps
    ///   back onto the line already re-attempts and records a fresh tally. Either way this test
    ///   cannot be satisfied by deleting the cooldown.
    #[tokio::test]
    async fn the_escape_hatch_works_on_the_tick_you_step_off_713() {
        use eqoxide_core::zone_cross::MAX_CROSS_ATTEMPTS;
        use eqoxide_zone_geometry::zone_assets;
        const DEST: u16 = 30;
        const IDX: i32 = 7;
        const HERE: u16 = 54;

        let mut al = new_loop();
        let collision = al.collision.clone();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        *al.world.zone_points.lock().unwrap() = vec![zp_at(99, DEST, [100.0, 200.0, 0.0])];
        let grid = zone_assets::ZoneAssetState::test_ready_with_water(Some(std::sync::Arc::new(
            eqoxide_core::region_map::RegionMap::zone_line_box(-4.0, 4.0, -4.0, 4.0, -2.0, 2.0, IDX),
        ))).collision().unwrap().clone();
        *collision.write().unwrap() = Some(grid);

        let mut gs = GameState::new();
        gs.world.zone_name = "testfixture".into();
        gs.world.zone_id = HERE;
        gs.player_x = 0.0; gs.player_y = 0.0; gs.player_z = 0.0;
        let attempts = |gs: &GameState| gs.messages.iter()
            .filter(|m| m.text.contains("Crossing zone line (destination resolved by server)")).count();

        // Drive EXACTLY the bound. Rewinding the cooldown before each tick is how a unit test spends
        // 10 s; the last of these ticks is the bound-reaching attempt, and it stamps
        // `last_zone_cross` through the real code path. Nothing below rewinds it until the cooldown
        // is itself the thing under measurement.
        for _ in 0..MAX_CROSS_ATTEMPTS {
            al.last_zone_cross = Instant::now() - std::time::Duration::from_secs(60);
            al.drain_zone_cross(&mut stream, &mut gs);
        }
        assert_eq!(attempts(&gs), MAX_CROSS_ATTEMPTS as usize, "premise: the bound was driven by real attempts");
        assert!(gs.zone_cross_attempts.is_some_and(|t| t.blocks()),
            "premise: the client must be in the terminal state that emits the 'step off' instruction");
        // PREMISE PRODUCED BY THE CODE, not by the fixture: the attempt that reached the bound
        // stamped the auto-cross cooldown, so the client is inside the ~10 s window in which it has
        // just told the agent to step off. This is precisely the window the bound test's fixture
        // skipped, and the window in which the escape hatch used to do nothing.
        assert!(al.last_zone_cross.elapsed() < std::time::Duration::from_millis(10_000),
            "premise: the bound-reaching attempt itself must have stamped the cooldown — if this \
             ever stops holding, this test is no longer measuring the field's hostile window");

        // The agent does exactly what it was told. One tick, no time travel.
        gs.player_x = 500.0;
        al.drain_zone_cross(&mut stream, &mut gs);
        assert!(gs.zone_cross_attempts.is_none(),
            "#713 B2: stepping off every zone-line region must clear the tally on the very next \
             tick. While the reset sat inside the cooldown guard this stayed blocking, so the \
             client's own unhedged instruction ('step off … that clears the tally') was false for \
             up to 10 s — and false FOREVER for any excursion shorter than one cooldown");

        // ...and back on, still inside the same cooldown. The excursion being shorter than a
        // cooldown is the point: the probe must have SEEN the off state, not merely have been
        // handed a chance to look.
        gs.player_x = 0.0;
        al.drain_zone_cross(&mut stream, &mut gs);
        assert!(gs.zone_cross_attempts.is_none(),
            "the re-arm survives stepping back on — a fresh stand starts with a fresh allowance");
        assert_eq!(attempts(&gs), MAX_CROSS_ATTEMPTS as usize,
            "but the SEND is still rate-limited by the 10 s cooldown: re-arming the bound must not \
             turn a walk-off/walk-on into an immediate extra OP_ZoneChange, which is the refire \
             storm #713 exists to close");

        // Once the cooldown is up, the crossing really is attempted again — the recovery is real,
        // not merely a cleared counter.
        al.last_zone_cross = Instant::now() - std::time::Duration::from_secs(60);
        al.drain_zone_cross(&mut stream, &mut gs);
        assert_eq!(attempts(&gs), MAX_CROSS_ATTEMPTS as usize + 1,
            "stepping back onto the line must be allowed to try again");
    }

    /// #368 CORE. A SAME-ZONE crossing must (a) reposition the player to the resolved arrival so it
    /// LEAVES the DRNTP region (no re-fire), and (b) flag the echo so the receive side SKIPS the
    /// world reconnect — that reconnect against a still-live zone is the wedge. A genuine CROSS-ZONE
    /// crossing must do NEITHER (it repositions on zone-in, and it MUST reconnect). The same-zone
    /// cross sends NO OP_ZONE_CHANGE (it is a pure in-zone teleport — zoneID=0 would make the server
    /// resolve nearest-XY and zone us cross-zone); the cross-zone one sends exactly one.
    /// Mutation-sensitive: dropping the reposition, the flag-set, the same-zone branch condition, or
    /// the same-zone packet suppression each flips an assertion.
    #[tokio::test]
    async fn same_zone_cross_repositions_and_skips_reconnect_but_cross_zone_does_not() {
        const HERE: u16 = 2;   // current zone
        const OTHER: u16 = 1;  // a different zone
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;

        // ── Same-zone translocator ──────────────────────────────────────────────────────────────
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.world.zone_id = HERE;
        gs.player_x = 0.0; gs.player_y = 0.0; gs.player_z = 0.0; // standing on the trigger region
        let same = nav.perform_cross(&mut stream, &mut gs, 100, HERE, [111.0, 222.0, 33.0]);
        assert!(same, "dest==current must be handled as a same-zone cross");
        // The arrival coords are WIRE datum (DB safe coords, model-origin z); the player's internal
        // z is FOOT, so z is converted 33.0 → 33.0 − WIRE_Z_OFFSET on the local apply (#522). x/y
        // are unaffected.
        assert_eq!([gs.player_x, gs.player_y, gs.player_z], [111.0, 222.0, 33.0 - eqoxide_core::coord::WIRE_Z_OFFSET],
            "same-zone cross repositions the player (foot datum) so it leaves the region (#368/#522)");
        // The echo (server keeps us in zone HERE) classifies as a same-zone reposition — no
        // reconnect. NON-consuming (#554): a duplicate/retransmitted echo classifies IDENTICALLY,
        // so both the peek and the classification stay stable across repeated calls. Mutation check:
        // making `same_zone_reposition_pending` consume (revert to the old `take`) flips the second
        // classify to CrossZoneReconnect and this assertion goes RED.
        assert!(nav.same_zone_reposition_pending(),
            "same-zone cross must flag the echo so the receive side skips the world reconnect (#368)");
        assert_eq!(nav.classify_zone_change_echo(1, HERE, HERE), ZoneChangeEcho::SameZoneReposition,
            "the server echo (current zone) + pending flag → same-zone reposition, no reconnect");
        assert_eq!(nav.classify_zone_change_echo(1, HERE, HERE), ZoneChangeEcho::SameZoneReposition,
            "a DUPLICATE echo must classify the SAME — the flag is peeked, never consumed (#554)");
        assert!(nav.same_zone_reposition_pending(), "the reposition flag is NOT consumed by classifying");
        // REGRESSION PIN (in-zone pad fix): a same-zone translocator must send NO OP_ZONE_CHANGE. The
        // zoneID=0 packet makes the server resolve nearest-XY and zone us CROSS-zone (qeynos2 guild pad
        // → South Qeynos) on top of the correct local reposition — the "right location, then zoned away"
        // bug. It is a pure in-zone teleport. Mutation: restore the unconditional `send_zone_change_packet`
        // at the top of `perform_cross` and this goes RED.
        assert!(!stream.sent_app_packets().iter().any(|(op, _)| *op == crate::protocol::OP_ZONE_CHANGE),
            "a same-zone translocator must NOT send OP_ZONE_CHANGE — it is a local in-zone reposition");

        // ── Genuine cross-zone line ─────────────────────────────────────────────────────────────
        let mut nav2 = new_loop();
        let mut gs2 = GameState::new();
        gs2.world.zone_id = HERE;
        gs2.player_x = 7.0; gs2.player_y = 8.0; gs2.player_z = 9.0;
        let same2 = nav2.perform_cross(&mut stream, &mut gs2, 200, OTHER, [111.0, 222.0, 33.0]);
        assert!(!same2, "dest!=current must be a cross-zone change");
        // A genuine cross-zone line DOES send OP_ZONE_CHANGE (the other half of the fix: only the
        // same-zone branch suppresses it). Mutation: drop `send_zone_change_packet` from the else
        // branch and this goes RED.
        assert!(stream.sent_app_packets().iter().any(|(op, _)| *op == crate::protocol::OP_ZONE_CHANGE),
            "a genuine cross-zone crossing must still send OP_ZONE_CHANGE");
        assert_eq!([gs2.player_x, gs2.player_y, gs2.player_z], [7.0, 8.0, 9.0],
            "a cross-zone cross must NOT locally reposition (the destination is in the other zone)");
        assert!(!nav2.same_zone_reposition_pending(),
            "a cross-zone cross must NOT flag a reposition — it MUST world-reconnect");
        assert_eq!(nav2.classify_zone_change_echo(1, OTHER, HERE), ZoneChangeEcho::CrossZoneReconnect,
            "a genuine cross-zone echo (echo != current) reconnects");
    }

    /// **#683 (qrg / Surefall Glade total exit lockout) — end-to-end through `drain_zone_cross`.**
    ///
    /// A character stands in a zone-line region baked with index 0 (the qrg bake). The index
    /// resolves to no advertised zone point, and the old code debug-no-op'd — with qrg's ONLY exit
    /// region shaped this way, the character could never leave the zone. Retail sends
    /// OP_ZoneChange(zoneID=0) on any zone-line hit and the server resolves the destination from
    /// position, so the client must do the same.
    ///
    /// Mutation checks: revert `cross_unresolved` to the debug no-op → the "exactly one
    /// OP_ZONE_CHANGE" assertion goes RED (this is also what unmodified main does, via the
    /// region_map index gate upstream); drop the `last_zone_cross` stamp → the no-refire assertion
    /// goes RED; send a nonzero wire zoneID → the zoneID==0 assertion goes RED.
    #[tokio::test]
    async fn an_unresolved_zone_line_hit_sends_a_server_resolved_cross_683() {
        use eqoxide_zone_geometry::zone_assets;
        const QRG: u16 = 54;
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.world.zone_id = QRG;
        {
            let mut zps = nav.world.zone_points.lock().unwrap();
            zps.push(zp_at(1, 181, [1790.0, 1315.0, -13.0])); // → jaggedpine (cross-zone)
            zps.push(zp_at(2, 4,   [196.7, 5100.9, -1.0]));   // → qeytoqrg  (cross-zone)
        }
        // The player (origin) stands inside a zone-line region carrying index 0 — no advertised
        // point has iterator 0, so `resolve_cross_destination(0)` is None.
        let grid = zone_assets::ZoneAssetState::test_ready_with_water(Some(std::sync::Arc::new(
            eqoxide_core::region_map::RegionMap::zone_line_below(1000.0, 0),
        ))).collision().unwrap().clone();
        *nav.collision.write().unwrap() = Some(grid);
        nav.last_zone_cross = Instant::now() - Duration::from_secs(11); // past the 10s cooldown

        nav.drain_zone_cross(&mut stream, &mut gs);

        let zc = |s: &EqStream| s.sent_app_packets().into_iter()
            .filter(|(op, _)| *op == OP_ZONE_CHANGE).collect::<Vec<_>>();
        let sent = zc(&stream);
        assert_eq!(sent.len(), 1,
            "an unresolved zone-line hit must send a server-resolved OP_ZONE_CHANGE, not no-op (#683)");
        // The wire zoneID is the resolve-from-position sentinel 0 — the client never claims a
        // destination it cannot know.
        assert_eq!(u16::from_le_bytes([sent[0].1[64], sent[0].1[65]]), 0,
            "wire zoneID must be 0 (server resolves from position)");
        // HONESTY: the client reports the crossing WITHOUT predicting a destination — the arrival
        // zone comes only from the server echo. No "Crossing to zone N" claim may exist.
        assert!(gs.messages.iter().any(|m| m.text.contains("destination resolved by server")),
            "the crossing must be reported with an explicit unknown destination");
        assert!(!gs.messages.iter().any(|m| m.text.starts_with("Crossing to zone")),
            "the client must never fabricate a destination for an unresolved crossing");
        // The cooldown was stamped: still standing in the region while the echo is in flight, an
        // immediate second drain must NOT refire.
        nav.drain_zone_cross(&mut stream, &mut gs);
        assert_eq!(zc(&stream).len(), 1, "the fallback must stamp the cross cooldown — no refire");
    }

    /// **#683 gates, end-to-end: the fallback must NOT fire while a same-zone pad is advertised,
    /// before zone points arrive, or when only client-synthesized map-label points are present.**
    /// Identical setup to the firing test except for the advertised list — so the discriminator is
    /// the gate, not the plumbing. And the refusal must be OBSERVABLE, exactly once per stand
    /// (#683 review F1): a `tracing::debug!` alone left an agent standing on a `zone_id: null`
    /// exit waiting forever with zero feedback, "in progress" indistinguishable from "refused".
    ///
    /// Mutation checks: drop either classify gate, or revert gate 1 to plain `!is_empty()` → the
    /// corresponding case sends a packet, RED; drop the refusal `log_msg` → the message assertion
    /// goes RED; drop the one-shot latch → the exactly-once assertion goes RED; drop the
    /// latch re-arm (probe-None clear) → the re-entry assertion goes RED.
    #[tokio::test]
    async fn the_unresolved_cross_fallback_stays_shut_and_reports_the_refusal_once_683() {
        use eqoxide_zone_geometry::zone_assets;
        const HERE: u16 = 2;
        let refusals = |gs: &GameState| gs.messages.iter()
            .filter(|m| m.text.contains("auto-cross is disabled here")).count();
        for (label, points) in [
            ("same-zone pad advertised", vec![zp_at(1, 181, [0.0; 3]), zp_at(9, HERE, [111.0, 222.0, 33.0])]),
            ("no zone points yet", vec![]),
            // Client-synthesized map-label entries only (`sync_zone_points` marks them
            // iterator=u32::MAX; observed live in qeynos) — non-empty, yet NO server advert has
            // arrived, so the zone-in window may still be open (#683 review F2).
            ("only synthetic label points", vec![zp_at(u32::MAX, 181, [10.0, 20.0, 0.0])]),
        ] {
            let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
            let mut nav = new_loop();
            let mut gs = GameState::new();
            gs.world.zone_id = HERE;
            nav.world.zone_points.lock().unwrap().extend(points);
            let grid = zone_assets::ZoneAssetState::test_ready_with_water(Some(std::sync::Arc::new(
                eqoxide_core::region_map::RegionMap::zone_line_below(1000.0, 0),
            ))).collision().unwrap().clone();
            *nav.collision.write().unwrap() = Some(grid);
            nav.last_zone_cross = Instant::now() - Duration::from_secs(11);

            // Two ticks standing on the line: no packet ever, and the refusal reported ONCE.
            nav.drain_zone_cross(&mut stream, &mut gs);
            nav.drain_zone_cross(&mut stream, &mut gs);

            assert!(!stream.sent_app_packets().iter().any(|(op, _)| *op == OP_ZONE_CHANGE),
                "{label}: the unresolved-cross fallback must stay shut (#679 defense)");
            assert_eq!(refusals(&gs), 1,
                "{label}: the refusal must be reported to the message log exactly once per stand — \
                 not zero (silent forever-wait) and not per-tick (spam)");

            // Step off the line (above the region), tick — the latch re-arms — then step back on:
            // the agent is told again for the NEW stand.
            gs.player_z = 2000.0;
            nav.drain_zone_cross(&mut stream, &mut gs);
            gs.player_z = 0.0;
            nav.drain_zone_cross(&mut stream, &mut gs);
            assert_eq!(refusals(&gs), 2,
                "{label}: leaving and re-entering the region must re-report the refusal");
        }
    }

    /// **#683 round 3 — the gated-refusal latch must NOT survive a zone change.**
    ///
    /// Region indices are per-zone namespaces and index 0 is the universal unresolvable index, so
    /// a server teleport that lands the character from one gated null region directly onto
    /// ANOTHER zone's gated null region would find the latch still set for "index 0" and silently
    /// suppress the NEW zone's refusal message — the F1 silent wait this message exists to
    /// remove, resurrected across a zone boundary. The observable behaviour under test: after a
    /// zone change, standing on the new zone's gated line reports the refusal AGAIN.
    ///
    /// Mutation check: drop the `gated_cross_reported = None` from `sync_zone_points`' zone-change
    /// branch → the second-message assertion goes RED.
    #[tokio::test]
    async fn the_gated_refusal_latch_resets_on_zone_change_683() {
        use eqoxide_zone_geometry::zone_assets;
        let refusals = |gs: &GameState| gs.messages.iter()
            .filter(|m| m.text.contains("auto-cross is disabled here")).count();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut nav = new_loop();
        let mut gs = GameState::new();

        // Zone A: gated (no zone points at all), standing on an index-0 line → one refusal.
        gs.world.zone_id = 2;
        gs.world.zone_name = "qeynos2".into();
        nav.sync_zone_points(&gs);
        let grid = zone_assets::ZoneAssetState::test_ready_with_water(Some(std::sync::Arc::new(
            eqoxide_core::region_map::RegionMap::zone_line_below(1000.0, 0),
        ))).collision().unwrap().clone();
        *nav.collision.write().unwrap() = Some(grid.clone());
        nav.last_zone_cross = Instant::now() - Duration::from_secs(11);
        nav.drain_zone_cross(&mut stream, &mut gs);
        assert_eq!(refusals(&gs), 1, "zone A: the gated stand is reported once");

        // Server teleport (e.g. a GM #zone) to zone B, landing DIRECTLY on another gated index-0
        // line — the character is never observed off-region in between.
        gs.begin_zone_in();
        gs.world.zone_id = 24;
        gs.world.zone_name = "erudnext".into();
        nav.sync_zone_points(&gs); // the zone-change tick — must re-arm the latch
        *nav.collision.write().unwrap() = Some(grid);
        nav.last_zone_cross = Instant::now() - Duration::from_secs(11);
        nav.drain_zone_cross(&mut stream, &mut gs);

        assert_eq!(refusals(&gs), 2,
            "zone B's refusal must be reported — a latch left set across a zone change would leave \
             the agent in a silent wait in the NEW zone (the exact F1 defect, cross-zone)");
        assert!(!stream.sent_app_packets().iter().any(|(op, _)| *op == OP_ZONE_CHANGE),
            "no crossing fires in either gated zone");
    }

    /// **#816 round 2 (PR #869 review, B2) — reproduces the REAL `erudsxing`/`qeytoqrg` shape end to
    /// end through `sync_zone_points`, not just at the `try_load` unit level.** Measured over the
    /// live client's real maps cache: those two zones' base `.txt` has ZERO qualifying (qeynos-
    /// heuristic) labels and their `_1.txt` detail layer has ALL of them — so an unreadable `_1.txt`
    /// for either is, on the wire, bit-identical to a genuinely label-less zone.
    ///
    /// This scenario must publish no fallback exits (we couldn't read them) and must not panic.
    #[test]
    fn sync_zone_points_adds_no_exits_for_an_unreadable_layer_816() {
        let dir = tempfile::tempdir().unwrap();
        // Base loads fine but (like erudsxing/qeytoqrg) contributes zero qualifying labels itself.
        std::fs::write(dir.path().join("erudsxing.txt"), "L 1,2,0,3,4,0,1,1,1").unwrap();
        // A directory in place of the layer that (on the real data) carries ALL of this zone's
        // qualifying labels — present, but unreadable as a file.
        std::fs::create_dir(dir.path().join("erudsxing_1.txt")).unwrap();

        let g: eqoxide_ipc::GroupShared = std::sync::Arc::new(std::sync::Mutex::new(eqoxide_ipc::GroupSnapshot::default()));
        let mut nav = test_action_loop_with_maps_dir(g, dir.path().to_path_buf());
        let mut gs = GameState::new();
        gs.world.zone_name = "erudsxing".into();
        nav.sync_zone_points(&gs);

        assert_eq!(
            nav.world.zone_points.lock().unwrap().len(), 0,
            "no fallback exits are added — the layer that would have carried them is unreadable"
        );
    }

    /// **#1010 (design check 3): the handshake's `zone_points` clear falsifies the #816 zone-change
    /// LATCH, and `sync_zone_points_after_zone_in` is what keeps the two compatible.**
    ///
    /// `sync_zone_points` decides between "rebuild from disk" and "same zone: keep the map labels
    /// already published" purely by comparing `gs.world.zone_name` against `self.current_zone`. The
    /// same-zone arm is a PRESERVE arm: it `drain(..)`s the published list and puts the
    /// `iterator == u32::MAX` map-label entries back. As of #1010 `run_zone_entry_handshake`
    /// empties it on a re-zone, so on any re-zone that does NOT change the zone name the preserve
    /// arm would drain an already-empty list and put nothing back, permanently dropping this
    /// zone's `"to "`-label fallback exits until some LATER crossing happened to re-arm the latch.
    ///
    /// That is not a hypothetical branch, and it is not a single one either. `classify_zone_change_echo`
    /// returns `CrossZoneReconnect` for ANY `success == 1` echo that is not (echo zone id == current
    /// zone id AND a same-zone translocator pending), and that pending flag has exactly one writer —
    /// `perform_cross`'s same-zone branch, which sends no OP_ZoneChange at all. So every
    /// server-originated echo carrying the CURRENT zone id runs a full re-entry with an UNCHANGED
    /// zone name: a death/bind respawn (the most common), any other server-initiated bind
    /// relocation landing in this zone, a GM `#zone` naming the zone we are already in, a crossing
    /// the server resolves back here, and a same-zone translocator echo that lands after the
    /// 1500 ms pending window aged out. See `sync_zone_points_after_zone_in`'s doc for the
    /// derivation of each. The consequence is
    /// agent-visible and silent: `GET /v1/observe/zone_entrances` answers SHORT (it lists only the
    /// server's OP_SendZonepoints adverts, and the map-label exits are exactly the ones the server
    /// does not advertise) and `POST /v1/move/zone_cross` REJECTS a `zone_id` that is genuinely
    /// reachable, because reachability is judged against that same list.
    ///
    /// So this test drives the real sequence: publish the labels through the real production hook,
    /// apply the handshake's clear verbatim, then resync with the zone name UNCHANGED. It fixes the
    /// respawn as its concrete instance; the rule it pins is the name-unchanged one, which every
    /// path above shares.
    ///
    /// **Mutation check:** change the `nav.sync_zone_points_after_zone_in(&gs)` call below back to a
    /// plain `nav.sync_zone_points(&gs)` and this goes RED with zero exits restored — that mutant IS
    /// the pre-fix behaviour, so this test is what makes the new method load-bearing rather than a
    /// wrapper. Deleting `self.current_zone.clear();` from `sync_zone_points_after_zone_in` is the
    /// same mutation one level down, and is likewise RED. Wrapping that same statement
    /// `if std::hint::black_box(false) { … }` is RED too, but it is NOT independent evidence: for a
    /// bare statement the never-taken wrap is behaviourally identical to the delete, so it falsifies
    /// the same property (presence). The independent mutation on a bare statement is a MOVE, and the
    /// one that matters here is at the call sites, pinned separately by
    /// `the_two_production_zone_entry_handshake_call_sites_stay_wired_to_the_1010_slots`.
    ///
    /// One mutant SURVIVES and is worth naming rather than leaving for a reviewer to rediscover:
    /// replacing that `clear()` with `self.current_zone.truncate(1)` keeps this test GREEN. It is an
    /// equivalent mutant on every reachable input, not a hole — the latch is a string EQUALITY test,
    /// so any value that is not the current zone name falsifies it just as well as the empty string,
    /// and `"q" != "qeytoqrg"`. **Neither spelling is universally correct, and this doc does not
    /// claim otherwise** (#1063 review round 1, finding 3): `truncate(1)` fails on a one-character
    /// zone name, and `clear()` fails on the symmetric case — with `gs.world.zone_name == ""` and a
    /// non-empty `current_zone`, `clear()` yields `"" == ""` and so takes the PRESERVE arm, i.e.
    /// exactly the bug. `clear()` is using `""` as an "impossible zone name" sentinel, and `""` is
    /// in fact the initial value and the post-failure value of `gs.world.zone_name`. That input does
    /// not reach this line today — the only `zone_name.clear()` is the handshake's failure path,
    /// which returns `false` before `run_gameplay_phase` gets to the resync — so this is a latent
    /// robustness note, not a live bug. Making the claim true rather than trimmed would mean an
    /// `Option<String>` latch, which removes the sentinel collision; that is a follow-up, not this
    /// change. This fixture cannot distinguish the two spellings and does not try.
    #[test]
    fn a_same_zone_re_entry_restores_the_map_label_exits_the_handshake_cleared_1010() {
        let dir = tempfile::tempdir().unwrap();
        // One qualifying `"to "` label — the kind `sync_zone_points` turns into an `iterator ==
        // u32::MAX` fallback exit, and the kind that does NOT come back from the wire.
        std::fs::write(dir.path().join("qeytoqrg.txt"),
            "P 100.0, 200.0, 0, 0, 0, 0, 3, to_North_Qeynos").unwrap();

        let g: eqoxide_ipc::GroupShared = std::sync::Arc::new(std::sync::Mutex::new(eqoxide_ipc::GroupSnapshot::default()));
        let mut nav = test_action_loop_with_maps_dir(g, dir.path().to_path_buf());
        let mut gs = GameState::new();
        gs.world.zone_name = "qeytoqrg".into();

        // Arriving in the zone the ordinary way arms the latch and publishes the label exit.
        nav.sync_zone_points(&gs);
        let labels_first = |nav: &ActionLoop| nav.world.zone_points.lock().unwrap()
            .iter().filter(|zp| zp.iterator == u32::MAX).count();
        assert_eq!(labels_first(&nav), 1,
            "fixture premise: the zone's map label really did become a published fallback exit");

        // Now a same-zone re-entry (death/bind respawn → CrossZoneReconnect). `begin_zone_in` empties
        // `gs.world.zone_points`, and #1010's handshake empties the PUBLISHED list — verbatim.
        gs.world.zone_points.clear();
        nav.world.zone_points.lock().unwrap().clear();

        // The zone name is UNCHANGED, so a plain `sync_zone_points` would take the preserve arm and
        // preserve nothing. The post-handshake resync must re-arm the latch first.
        nav.sync_zone_points_after_zone_in(&gs);

        assert_eq!(labels_first(&nav), 1,
            "after a same-zone re-entry the map-label fallback exits must be back: with them missing \
             GET /v1/observe/zone_entrances answers SHORT (the server never advertises these) and \
             POST /v1/move/zone_cross rejects a zone_id that is genuinely reachable — a confident \
             wrong answer, not a visible failure (#1010, #816 latch)");
    }

    // ─────────────────────────────────────────────────────────────────────────────────────────
    // A3 Migration 1 (#448): the honest awaited merchant-buy path. These drive a buy through
    // `drain_merchant` (the loop's own `command` slot is shared with the drain, so a real
    // request→take round-trip runs), then feed the resolving packet exactly as `gameplay.rs` does.
    // ─────────────────────────────────────────────────────────────────────────────────────────

    fn zp_at(iterator: u32, zone_id: u16, pos: [f32; 3]) -> eqoxide_core::game_state::ZonePoint {
        eqoxide_core::game_state::ZonePoint {
            iterator, zone_id,
            server_x: pos[0], server_y: pos[1], server_z: pos[2], heading: 0.0,
        }
    }

    /// #368 — RESOLUTION IS NOT SUPPRESSED FOR SAME-ZONE. A same-zone DRNTP line (an intra-zone
    /// translocator — legitimate retail content, e.g. the qeynos2 teleport pads) must still resolve
    /// to a real destination + arrival coords, exactly like a cross-zone line; only an index with no
    /// advertised zone point resolves to `None`. A regression that re-added a blanket "dest==current
    /// → None" self-zone suppress (which would strand the player on a valid teleporter) flips the
    /// first assertion.
    #[test]
    fn same_zone_line_still_resolves_to_a_destination() {
        const QEYNOS2: u16 = 2;
        const QEYNOS:  u16 = 1;
        let nav = new_loop();
        {
            let mut zps = nav.world.zone_points.lock().unwrap();
            zps.push(zp_at(100, QEYNOS2, [111.0, 222.0, 33.0])); // same-zone translocator
            zps.push(zp_at(200, QEYNOS,  [ -5.0,  -6.0,  0.0])); // genuine cross-zone line
        }
        assert_eq!(nav.resolve_cross_destination(100), Some((QEYNOS2, [111.0, 222.0, 33.0])),
            "a same-zone translocator must still resolve to its arrival — never suppressed (#368)");
        assert_eq!(nav.resolve_cross_destination(200), Some((QEYNOS, [-5.0, -6.0, 0.0])),
            "a real cross-zone line resolves normally");
        assert_eq!(nav.resolve_cross_destination(999), None,
            "an index with no advertised zone point must not cross blindly");
    }

    /// The reposition flag is bounded: a stale set (older than the ~1.5s echo window, #504) never
    /// suppresses a later genuine cross-zone / death reconnect, while a flag still inside the window
    /// (as the real reposition echo — tens of ms — always is) still suppresses correctly. Exercises
    /// both sides of the boundary so a mutation that widens or removes the window goes RED here.
    #[test]
    fn stale_same_zone_flag_does_not_suppress_a_later_reconnect() {
        let mut nav = new_loop();
        assert!(!nav.same_zone_reposition_pending(), "unset flag → no suppression");

        // Just under the window: still live, must suppress (this is where the real echo lands).
        nav.same_zone_cross_at = Instant::now().checked_sub(std::time::Duration::from_millis(1400));
        assert!(nav.same_zone_reposition_pending(),
            "a flag just under the ~1.5s window must still suppress the matching echo");

        // Just over the window: expired, must not suppress.
        nav.same_zone_cross_at = Instant::now().checked_sub(std::time::Duration::from_millis(1600));
        assert!(!nav.same_zone_reposition_pending(),
            "a flag older than the ~1.5s window must not suppress a reconnect");
    }

    /// #554 — the vault double-cross, at the classification boundary. The qeynos2 Knights-of-Truth
    /// waterfall translocator (index=2) fires: the client locally GUESSED same-zone (dest zone_id=2
    /// == current), so the same-zone pending flag IS set. But the server resolves the zone point to
    /// zone_id=1 (South Qeynos) and echoes `success=1 zone_id=1` — TWICE (a retransmit). The old
    /// code consumed the flag on the first echo (→ reposition, no reconnect) and let the DUPLICATE
    /// fall through to a world reconnect, so the char did BOTH → bounced to the wrong zone.
    ///
    /// Server-authoritative classification fixes it two ways at once:
    ///   1. the echoed zone_id (1) != current (2) → CrossZoneReconnect even though the client's
    ///      local guess (and the pending flag) said same-zone;
    ///   2. the flag is peeked, not consumed, so the duplicate echo classifies IDENTICALLY.
    ///      So BOTH echoes → CrossZoneReconnect, and `world_reconnect_needed` (a set-once bool on the
    ///      receive side) reconnects exactly once. Mutation checks: (a) drop the `echo == current` guard
    ///      (classify same-zone purely on the pending flag) → the first assertion goes RED (it would
    ///      SameZoneReposition and never zone to South Qeynos); (b) revert `same_zone_reposition_pending`
    ///      to a consuming `take` → the duplicate assertion goes RED (duplicate would SameZoneReposition,
    ///      the exact old split-interpretation bounce).
    #[test]
    fn vault_translocator_server_resolves_cross_zone_no_double_cross() {
        const CURRENT: u16 = 2; // qeynos2 (North Qeynos), where we stand
        const SERVER_DEST: u16 = 1; // qeynos (South Qeynos), what the server actually resolved

        let mut nav = new_loop();
        // Client locally guessed the translocator was same-zone, so the pending flag is set (as
        // `perform_cross`'s same-zone branch would).
        nav.same_zone_cross_at = Some(Instant::now());
        assert!(nav.same_zone_reposition_pending(), "precondition: the client guessed same-zone");

        // First echo: server says zone_id=1 (a real cross), NOT the current zone 2. Server truth wins.
        assert_eq!(nav.classify_zone_change_echo(1, SERVER_DEST, CURRENT), ZoneChangeEcho::CrossZoneReconnect,
            "#554: a translocator the server resolved to a DIFFERENT zone must reconnect, not reposition");
        // Duplicate/retransmitted echo: MUST classify identically — no split interpretation, no bounce.
        assert_eq!(nav.classify_zone_change_echo(1, SERVER_DEST, CURRENT), ZoneChangeEcho::CrossZoneReconnect,
            "#554: the duplicate echo classifies IDENTICALLY (peek, not consume) — no double-cross");

        // Pure-function corners, independent of any ActionLoop state:
        // A genuine same-zone reposition (server echoes the current zone) with the flag set → skip.
        assert_eq!(classify_zone_change_echo(1, CURRENT, CURRENT, true), ZoneChangeEcho::SameZoneReposition);
        // A death/bind respawn also echoes the current zone but sets NO pending flag → reconnect.
        assert_eq!(classify_zone_change_echo(1, CURRENT, CURRENT, false), ZoneChangeEcho::CrossZoneReconnect,
            "death/bind respawn echoes the current zone yet must reconnect (no pending flag)");
        // A failed request is ignored regardless of the flag.
        assert_eq!(classify_zone_change_echo(0, CURRENT, CURRENT, true), ZoneChangeEcho::Ignored);
    }

    /// A server that spawns a zone controller twice sends two `OP_REQUEST_CLIENT_ZONE_CHANGE` for one
    /// crossing, and the second reply moves the rider to the wrong arrival point.
    #[test]
    fn a_repeated_zone_change_request_gets_one_reply() {
        let t0 = Instant::now();
        let mut sent = None;
        assert!(take_zone_change_reply(&mut sent, 140, 0, t0), "the first request is answered");
        assert!(!take_zone_change_reply(&mut sent, 140, 0, t0 + Duration::from_millis(50)),
            "a repeat of the same destination inside the window is not answered");
        assert!(take_zone_change_reply(&mut sent, 2, 0, t0 + Duration::from_millis(60)),
            "a different zone is answered");
        assert!(take_zone_change_reply(&mut sent, 2, 1, t0 + Duration::from_millis(70)),
            "a different instance of the same zone is answered");
    }

    /// A reply lost on the wire must not suppress the server's retry for good.
    #[test]
    fn a_zone_change_request_after_the_window_is_answered_again() {
        let t0 = Instant::now();
        let mut sent = None;
        assert!(take_zone_change_reply(&mut sent, 140, 0, t0));
        assert!(take_zone_change_reply(&mut sent, 140, 0, t0 + ZONE_CHANGE_REPLY_WINDOW),
            "a request a full window after the reply is answered");
    }

    /// A refusal clears the record, so the same destination can be requested again at once.
    #[test]
    fn a_refused_zone_change_can_be_requested_again() {
        let t0 = Instant::now();
        let mut sent = None;
        assert!(take_zone_change_reply(&mut sent, 140, 0, t0));
        sent = None;
        assert!(take_zone_change_reply(&mut sent, 140, 0, t0 + Duration::from_millis(10)));
    }

    // `classify_unresolved_cross_fires_only_without_same_zone_pads_683` and
    // `classify_unresolved_cross_property_683` MOVED with the function they test, to
    // `eqoxide_core::zone_cross` (#713). They are unchanged; run them with
    // `cargo test -p eqoxide-core zone_cross`.

    fn new_loop() -> ActionLoop {
        let g: eqoxide_ipc::GroupShared = std::sync::Arc::new(std::sync::Mutex::new(eqoxide_ipc::GroupSnapshot::default()));
        test_action_loop(g)
    }

    /// `interact.rez` sends exactly the held 236-byte struct back with only `action` changed, and
    /// consumes the offer; with no offer the drain refuses and sends nothing (#1236).
    /// The combine packet names the carried container; a vanished container sends nothing (#1228).
    #[tokio::test]
    async fn drain_combine_sends_for_a_present_container_only_1228() {
        let mut nav = new_loop();
        let mut gs = GameState::new();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        nav.command.request_combine(24);
        nav.drain_combine(&mut stream, &mut gs);
        assert!(stream.sent_app_packets().is_empty(), "no item in slot 24");
        gs.inventory.push(eqoxide_core::game_state::InvItem { slot: 24, item_id: 17005, ..Default::default() });
        nav.command.request_combine(24);
        nav.drain_combine(&mut stream, &mut gs);
        let sent = stream.sent_app_packets();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, OP_TRADESKILL_COMBINE);
        assert_eq!(sent[0].1.len(), 24);
        assert_eq!(&sent[0].1[4..6], &24i16.to_le_bytes());
    }

    #[tokio::test]
    async fn drain_rez_answers_the_held_offer_and_refuses_without_one_1236() {
        for accept in [true, false] {
            let mut nav = new_loop();
            let mut gs = GameState::new();
            let mut p = vec![0u8; 236];
            p[92..98].copy_from_slice(b"Cleric");
            p[4] = 7;
            gs.rez_offer = parse_rez_offer(&p);
            assert!(gs.rez_offer.is_some());
            let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
            nav.command.request_rez(accept);
            nav.drain_rez(&mut stream, &mut gs);
            let sent = stream.sent_app_packets();
            assert_eq!(sent.len(), 1, "accept={accept}");
            assert_eq!(sent[0].0, OP_REZZ_ANSWER);
            assert_eq!(sent[0].1.len(), 236);
            assert_eq!(sent[0].1[224], u8::from(accept));
            assert_eq!(&sent[0].1[..224], &p[..224]);
            assert!(gs.rez_offer.is_none(), "the offer is consumed");
            assert_eq!(gs.chat_events.back().unwrap().kind, if accept { "accepted" } else { "declined" });
        }

        let mut nav = new_loop();
        let mut gs = GameState::new();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        nav.command.request_rez(true);
        nav.drain_rez(&mut stream, &mut gs);
        assert!(stream.sent_app_packets().is_empty(), "no offer, nothing on the wire");
    }

    /// `interact.pickup` clicks a known ground item with our player id; unknown ids and non-items
    /// send nothing. `interact.drop` sends only when the cursor holds something (#1229).
    #[tokio::test]
    async fn drain_pickup_and_drop_send_only_valid_requests_1229() {
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.player_id = 77;
        gs.ground_objects.insert(5, eqoxide_core::game_state::GroundObject { drop_id: 5, object_type: 1, ..Default::default() });
        gs.ground_objects.insert(6, eqoxide_core::game_state::GroundObject { drop_id: 6, object_type: 20, ..Default::default() });
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        for id in [99, 6] {
            nav.command.request_pickup(id);
            nav.drain_pickup(&mut stream, &mut gs);
        }
        assert!(stream.sent_app_packets().is_empty(), "unknown and non-item objects send nothing");
        nav.command.request_pickup(5);
        nav.drain_pickup(&mut stream, &mut gs);
        let sent = stream.sent_app_packets();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, OP_CLICK_OBJECT);
        assert_eq!(sent[0].1, build_click_object(5, 77).to_vec());

        nav.command.request_drop();
        nav.drain_drop(&mut stream, &mut gs);
        assert_eq!(stream.sent_app_packets().len(), 1, "empty cursor: nothing new sent");
        gs.inventory.push(eqoxide_core::game_state::InvItem { slot: 33, item_id: 1, ..Default::default() });
        nav.command.request_drop();
        nav.drain_drop(&mut stream, &mut gs);
        let sent = stream.sent_app_packets();
        assert_eq!(sent.last().unwrap().0, OP_GROUND_SPAWN);
    }

    /// `combat.ability` sends the ability's opcode and payload, defaults Bind Wound to the player,
    /// and sends nothing (refusing locally) without the skill or a required target (#1227).
    #[tokio::test]
    async fn drain_ability_sends_the_opcode_and_refuses_what_it_cannot_do_1227() {
        use eqoxide_core::skills::Ability;
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.player_id = 9;
        gs.player_skills = vec![0; 100];
        for a in Ability::ALL { gs.player_skills[a.skill_id() as usize] = 10; }
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;

        nav.command.request_ability(Ability::Sneak, 0);
        nav.drain_ability(&mut stream, &mut gs);
        nav.command.request_ability(Ability::BindWound, 0);
        nav.drain_ability(&mut stream, &mut gs);
        nav.command.request_ability(Ability::Taunt, 0);
        nav.drain_ability(&mut stream, &mut gs);
        let sent = stream.sent_app_packets();
        assert_eq!(sent.len(), 2, "taunt with no target must not be sent");
        assert_eq!(sent[0], (OP_SNEAK, vec![]));
        assert_eq!(sent[1], (OP_BIND_WOUND, vec![9, 0, 0, 0, 0, 0, 0, 0]), "bind wound defaults to self");
        assert_eq!(gs.chat_events.back().unwrap().kind, "ability_sent");

        gs.player_skills[Ability::Hide.skill_id() as usize] = 0;
        nav.command.request_ability(Ability::Hide, 0);
        nav.drain_ability(&mut stream, &mut gs);
        assert_eq!(stream.sent_app_packets().len(), 2, "no skill, nothing on the wire");
    }

    /// Consent and duel commands put the expected packets on the wire and refuse the rest (#1234).
    #[tokio::test]
    async fn drain_consent_duel_sends_valid_commands_only_1234() {
        use eqoxide_ipc::ConsentDuelCmd as C;
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.player_id = 5;
        gs.player_name = "Me".into();
        gs.world.entities.insert(9, eqoxide_core::game_state::make_entity(9, "Ann", 0.0, 0.0, 0.0, false));
        gs.world.entities.insert(10, eqoxide_core::game_state::make_entity(10, "Orc", 0.0, 0.0, 0.0, true));
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;

        for cmd in [C::Consent("me".into()), C::DuelRequest(10), C::DuelRequest(5), C::DuelAccept, C::DuelDecline] {
            nav.command.request_consent_duel(cmd);
            nav.drain_consent_duel(&mut stream, &mut gs);
        }
        assert!(stream.sent_app_packets().is_empty(), "every one of those is refused locally");

        nav.command.request_consent_duel(C::Consent("Ann".into()));
        nav.drain_consent_duel(&mut stream, &mut gs);
        nav.command.request_consent_duel(C::ConsentDeny("Ann".into()));
        nav.drain_consent_duel(&mut stream, &mut gs);
        nav.command.request_consent_duel(C::DuelRequest(9));
        nav.drain_consent_duel(&mut stream, &mut gs);
        assert_eq!(gs.duel_outgoing, Some(9));
        gs.duel_challenger = Some(9);
        nav.command.request_consent_duel(C::DuelAccept);
        nav.drain_consent_duel(&mut stream, &mut gs);
        gs.duel_challenger = Some(9);
        nav.command.request_consent_duel(C::DuelDecline);
        nav.drain_consent_duel(&mut stream, &mut gs);
        let sent = stream.sent_app_packets();
        assert_eq!(sent[0], (OP_CONSENT, b"Ann\0".to_vec()));
        assert_eq!(sent[1], (OP_CONSENT_DENY, b"Ann\0".to_vec()));
        assert_eq!(sent[2], (OP_REQUEST_DUEL, build_duel_pair(9, 5)));
        assert_eq!(sent[3], (OP_DUEL_ACCEPT, build_duel_pair(9, 5)));
        assert_eq!(sent[4], (OP_DUEL_DECLINE, build_duel_decline(5, 9)));
        assert_eq!(sent.len(), 5);
    }

    /// `raid.*` drains build the RaidGeneral the server's handler reads (#1230).
    #[tokio::test]
    async fn drain_raid_sends_the_commands_the_server_expects_1230() {
        use eqoxide_ipc::RaidCmd;
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.player_name = "Me".into();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;

        nav.command.request_raid(RaidCmd::Accept);
        nav.drain_raid(&mut stream, &mut gs);
        assert!(stream.sent_app_packets().is_empty(), "accept with no invite sends nothing");
        nav.command.request_raid(RaidCmd::Leave);
        nav.drain_raid(&mut stream, &mut gs);
        assert!(stream.sent_app_packets().is_empty(), "leave outside a raid sends nothing");

        nav.command.request_raid(RaidCmd::Invite("Ally".into()));
        nav.drain_raid(&mut stream, &mut gs);
        gs.raid_invite = Some("Boss".into());
        nav.command.request_raid(RaidCmd::Accept);
        nav.drain_raid(&mut stream, &mut gs);
        assert!(gs.raid_invite.is_none());
        gs.raid_leader = "Boss".into();
        nav.command.request_raid(RaidCmd::Leave);
        nav.drain_raid(&mut stream, &mut gs);
        let sent = stream.sent_app_packets();
        assert_eq!(sent.len(), 3);
        assert!(sent.iter().all(|(op, _)| *op == OP_RAID_INVITE));
        assert_eq!(sent[0].1, build_raid_command(action::CMD_INVITE, "Ally", "Me"));
        assert_eq!(sent[1].1, build_raid_command(action::CMD_ACCEPT, "Boss", "Me"));
        assert_eq!(sent[2].1, build_raid_command(action::DISBAND, "Me", "Me"));
    }

    /// The three #1233 commands each put exactly one packet on the wire, and an assist only changes
    /// the target when the server's reply says so (a 0 reply, or a spawn we do not have, leaves it).
    #[tokio::test]
    async fn drain_social_cmds_sends_packets_and_adopts_the_assist_reply_only_when_valid_1233() {
        let mut nav = new_loop();
        let mut gs = GameState::new();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        nav.command.request_assist(9);
        nav.command.request_random(1, 6);
        nav.command.request_emote("waves".into());
        nav.drain_social_cmds(&mut stream, &mut gs);
        let sent = stream.sent_app_packets();
        assert_eq!(sent.len(), 3);
        assert_eq!((sent[0].0, sent[0].1.clone()), (OP_ASSIST, vec![9, 0, 0, 0]));
        assert_eq!((sent[1].0, sent[1].1.clone()), (OP_RANDOM_REQ, vec![1, 0, 0, 0, 6, 0, 0, 0]));
        assert_eq!((sent[2].0, sent[2].1.clone()), (OP_EMOTE, b"\0\0\0\0 waves\0".to_vec()));
        assert_eq!(gs.target_id, None, "asking does not set the target");

        gs.assist_reply = Some(0);
        nav.drain_social_cmds(&mut stream, &mut gs);
        assert_eq!(gs.target_id, None);
        assert_eq!(gs.chat_events.back().unwrap().kind, "assist_failed");

        gs.assist_reply = Some(55);
        nav.drain_social_cmds(&mut stream, &mut gs);
        assert_eq!(gs.target_id, None, "a spawn we do not have is not adopted");
        assert_eq!(gs.chat_events.back().unwrap().kind, "assist_failed");

        gs.upsert_entity(eqoxide_core::game_state::Entity {
            walkspeed: 0.0,
            spawn_id: 55, name: "a_gnoll".into(), level: 4, is_npc: true,
            x: 0.0, y: 0.0, z: 0.0, hp_pct: 100.0, cur_hp: 60, max_hp: 60, race: "GNO".into(), race_id: 0,
            heading: 0.0, dead: false, equipment: [0; 9], equipment_tint: [[0; 3]; 9],
            gender: 0, helm: 0, showhelm: 0, face: 0, hairstyle: 0, haircolor: 0,
            beard_color: 0, beard: 0, eye_color1: 0, eye_color2: 0,
            pose: eqoxide_core::game_state::Pose::Standing, gait: None, is_boat: false,
            flymode: 0, npc_tint_index: 0, motion: eqoxide_core::entity_motion::EntityMotion::default(), untargetable: false,
        });
        gs.assist_reply = Some(55);
        nav.drain_social_cmds(&mut stream, &mut gs);
        assert_eq!(gs.target_id, Some(55));
        assert_eq!(gs.chat_events.back().unwrap().kind, "assist_target");
        let ops: Vec<u16> = stream.sent_app_packets().iter().map(|p| p.0).collect();
        assert!(ops.contains(&OP_TARGET_MOUSE));
    }

    #[tokio::test]
    async fn drain_spellbook_sends_in_range_edits_only_1237() {
        use eqoxide_ipc::SpellbookCmd as S;
        let mut nav = new_loop();
        let mut gs = GameState::new();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        for cmd in [S::Delete(720), S::Swap(1, 1), S::Swap(1, 720)] {
            nav.command.request_spellbook(cmd);
            nav.drain_spellbook(&mut stream, &mut gs);
        }
        assert!(stream.sent_app_packets().is_empty());
        nav.command.request_spellbook(S::Delete(4));
        nav.drain_spellbook(&mut stream, &mut gs);
        nav.command.request_spellbook(S::Swap(2, 9));
        nav.drain_spellbook(&mut stream, &mut gs);
        assert_eq!(stream.sent_app_packets(), vec![
            (OP_DELETE_SPELL, build_delete_spell(4)),
            (OP_SWAP_SPELL, build_swap_spell(2, 9)),
        ]);
    }

    #[tokio::test]
    async fn drain_inspect_asks_known_players_only_1235() {
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.player_id = 5;
        gs.world.entities.insert(9, eqoxide_core::game_state::make_entity(9, "Ann", 0.0, 0.0, 0.0, false));
        gs.world.entities.insert(10, eqoxide_core::game_state::make_entity(10, "Orc", 0.0, 0.0, 0.0, true));
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        for id in [5, 10, 77] {
            nav.command.request_inspect(id);
            nav.drain_inspect(&mut stream, &mut gs);
        }
        assert!(stream.sent_app_packets().is_empty() && gs.inspect_pending.is_none());
        nav.command.request_inspect(9);
        nav.drain_inspect(&mut stream, &mut gs);
        assert_eq!(stream.sent_app_packets(), vec![(OP_INSPECT_REQUEST, build_inspect_request(9, 5))]);
        assert_eq!(gs.inspect_pending, Some(9));
    }

    /// `/afk` and anonymity each send one OP_SpawnAppearance with the right type/parameter, and
    /// roleplay is refused (nothing sent) while anon is on (#1232).
    #[tokio::test]
    async fn drain_presence_sends_appearance_and_refuses_roleplay_over_anon_1232() {
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.player_id = 7;
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        nav.command.request_presence(Some(true), Some(1));
        nav.drain_presence(&mut stream, &mut gs);
        let sent = stream.sent_app_packets();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0], (OP_SPAWN_APPEARANCE, vec![7, 0, 24, 0, 1, 0, 0, 0]));
        assert_eq!(sent[1], (OP_SPAWN_APPEARANCE, vec![7, 0, 21, 0, 1, 0, 0, 0]));
        assert!(gs.afk && gs.anon_mode == 1);

        nav.command.request_presence(None, Some(2));
        nav.drain_presence(&mut stream, &mut gs);
        assert_eq!(stream.sent_app_packets().len(), 2, "roleplay over anon sends nothing");
        assert_eq!(gs.anon_mode, 1);

        nav.command.request_presence(Some(false), Some(0));
        nav.drain_presence(&mut stream, &mut gs);
        nav.command.request_presence(None, Some(2));
        nav.drain_presence(&mut stream, &mut gs);
        let sent = stream.sent_app_packets();
        assert_eq!(sent[sent.len() - 1], (OP_SPAWN_APPEARANCE, vec![7, 0, 21, 0, 2, 0, 0, 0]));
        assert!(!gs.afk && gs.anon_mode == 2);
    }

    /// A command can become invalid after op validation. Its own request must receive
    /// the local refusal, and no wire action may be emitted for that refused command.
    #[tokio::test]
    async fn tracked_drains_refuse_stale_preconditions_347() {
        for case in 0..9 {
            let mut nav = new_loop();
            let mut gs = GameState::new();
            gs.player_id = 42;
            let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
            let tracker = nav.command.actions();
            let context = tracker.begin("stale_precondition");
            assert!(context.scope(async {
                match case {
                    0 => nav.command.request_target(99),
                    1 => nav.command.request_train_skill(1),
                    2 => nav.command.request_group_accept(),
                    3 => nav.command.request_group_decline(),
                    4 => nav.command.request_read_book(22),
                    5 => nav.command.request_cancel_task(99),
                    6 => nav.command.request_pet_command(PET_ATTACK as u8),
                    7 => nav.command.request_guild_action(eqoxide_ipc::GuildAction::Accept),
                    _ => nav.command.request_inventory_move(22, 23),
                }
            }).await);
            {
                let _scope = tracker.drain_scope();
                match case {
                    0 => nav.drain_target(&mut stream, &mut gs),
                    1 => nav.drain_trainer(&mut stream, &mut gs),
                    2 | 3 => nav.drain_group(&mut stream, &mut gs),
                    4 => nav.drain_read_book(&mut stream, &mut gs),
                    5 => nav.drain_quests(&mut stream, &mut gs),
                    6 => nav.drain_pet(&mut stream, &mut gs),
                    7 => nav.drain_guild(&mut stream, &mut gs),
                    _ => nav.drain_move_item(&mut stream, &mut gs),
                }
            }
            let events = tracker.take_events();
            assert_eq!(events.len(), 1, "case {case}");
            assert_eq!(events[0].id, context.id(), "case {case}");
            assert_eq!(events[0].result, "refused", "case {case}");
            assert!(!events[0].reason.is_empty(), "case {case}");
            assert!(stream.sent_app_packets().is_empty(), "case {case}");
        }
    }

    /// A target request naming an untargetable spawn is refused locally. The server logs
    /// `POSSIBLE_HACK` for a target on bodytype 11, 60 or 67, so neither `OP_TARGET_MOUSE` nor
    /// `OP_CONSIDER` may go out.
    #[tokio::test]
    async fn target_request_for_untargetable_entity_is_refused() {
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.player_id = 42;
        gs.target_id = Some(5);
        let mut ferry = eqoxide_core::game_state::make_entity(77, "a ferry", 0.0, 0.0, 0.0, true);
        ferry.untargetable = true;
        gs.upsert_entity(ferry);
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let tracker = nav.command.actions();
        let context = tracker.begin("target_untargetable");
        assert!(context.scope(async { nav.command.request_target(77) }).await);
        {
            let _scope = tracker.drain_scope();
            nav.drain_target(&mut stream, &mut gs);
        }
        let events = tracker.take_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, context.id());
        assert_eq!(events[0].result, "refused");
        assert_eq!(events[0].reason, "target_untargetable");
        assert_eq!(gs.target_id, Some(5), "a refused target must leave the target unchanged");
        assert!(stream.sent_app_packets().is_empty(), "no target or consider packet may be sent");
    }

    /// A standalone consider of an untargetable spawn is refused locally, with no `OP_CONSIDER`.
    #[tokio::test]
    async fn consider_request_for_untargetable_entity_is_refused() {
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.player_id = 42;
        let mut ferry = eqoxide_core::game_state::make_entity(77, "a ferry", 0.0, 0.0, 0.0, true);
        ferry.untargetable = true;
        gs.upsert_entity(ferry);
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let tracker = nav.command.actions();
        let context = tracker.begin("consider_untargetable");
        assert!(context.scope(async { nav.command.request_consider(77) }).await);
        {
            let _scope = tracker.drain_scope();
            nav.drain_consider(&mut stream, &mut gs);
        }
        let events = tracker.take_events();
        assert_eq!(events.len(), 1);
        assert_eq!((events[0].result.as_str(), events[0].reason.as_str()), ("refused", "consider_untargetable"));
        assert!(stream.sent_app_packets().is_empty(), "no consider packet may be sent");
    }

    /// A hail naming an untargetable spawn is refused locally while another NPC is targeted. The
    /// server fires `EVENT_SAY` on its current target, so a Say would reach that earlier NPC.
    #[tokio::test]
    async fn hail_request_for_untargetable_entity_is_refused() {
        let mut nav = new_loop();
        let mut gs = GameState::new();
        gs.player_id = 42;
        gs.player_name = "Aldric".into();
        let guard = eqoxide_core::game_state::make_entity(5, "Guard_Phaeton000", 1.0, 1.0, 0.0, true);
        gs.upsert_entity(guard);
        gs.set_target(5);
        let mut ferry = eqoxide_core::game_state::make_entity(77, "a ferry", 0.0, 0.0, 0.0, true);
        ferry.untargetable = true;
        gs.upsert_entity(ferry);
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let tracker = nav.command.actions();
        let context = tracker.begin("interact.hail");
        assert!(context.scope(async { nav.command.request_hail("a ferry".into(), Some(77)) }).await);
        {
            let _scope = tracker.drain_scope();
            nav.drain_chat(&mut stream, &mut gs);
        }
        let events = tracker.take_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, context.id());
        assert_eq!((events[0].result.as_str(), events[0].reason.as_str()), ("refused", "hail_untargetable"));
        assert!(stream.sent_app_packets().is_empty(), "no say or target packet may be sent");
        assert_eq!(gs.target_id, Some(5), "a refused hail must leave the earlier target unchanged");
    }

    /// Door click, loot and memorize/unmemorize report `unconfirmed` only when the server stays
    /// silent: the drain keeps the request open and the server's echo settles it (#347).
    #[tokio::test]
    async fn held_drains_are_settled_by_the_server_echo_347() {
        // (verb, ack the packet handler records, expected result, expected reason)
        let cases: [(&str, ServerAck, &str, &str); 7] = [
            ("group", ServerAck::GroupJoined, "confirmed", "group_joined"),
            ("door", ServerAck::DoorMoved { door_id: 7 }, "confirmed", "door_moved"),
            ("loot", ServerAck::LootOpened { corpse_id: 9 }, "confirmed", "corpse_opened"),
            ("loot", ServerAck::LootRefused { corpse_id: 9, reason: "too far away" }, "refused", "too far away"),
            ("loot", ServerAck::LootOpenTimedOut { corpse_id: 9 }, "unconfirmed", "loot_open_timeout"),
            ("mem", ServerAck::SpellMemorized { slot: 2 }, "confirmed", "spell_memorized"),
            ("unmem", ServerAck::SpellUnmemorized { slot: 2 }, "confirmed", "spell_unmemorized"),
        ];
        for (verb, ack, result, reason) in cases {
            let mut nav = new_loop();
            let mut gs = GameState::new();
            gs.player_id = 42;
            let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
            let tracker = nav.command.actions();
            gs.pending_invite = Some("Sariel".into());
            let context = tracker.begin(verb);
            assert!(context.scope(async {
                match verb {
                    "group" => nav.command.request_group_accept(),
                    "door" => nav.command.request_door_click(7),
                    "loot" => nav.command.request_loot(9),
                    "mem" => nav.command.request_mem_spell(2, 202, 1, None),
                    _ => nav.command.request_mem_spell(2, 202, 2, None),
                }
            }).await);
            {
                let _scope = tracker.drain_scope();
                nav.drain_group(&mut stream, &mut gs);
                nav.drain_loot(&mut gs);
                nav.drain_doors(&mut stream, &mut gs);
                nav.drain_mem_spell(&mut stream, &mut gs);
            }
            assert!(tracker.take_events().is_empty(), "{verb}: sending must not report an outcome");
            gs.push_ack(ServerAck::DoorMoved { door_id: 8 }); // another door: settles nothing
            gs.push_ack(ack);
            nav.settle_server_acks(&mut gs);
            let events = tracker.take_events();
            assert_eq!(events.len(), 1, "{verb} {ack:?}");
            assert_eq!(events[0].id, context.id(), "{verb} {ack:?}");
            assert_eq!((events[0].result.as_str(), events[0].reason.as_str()), (result, reason), "{verb} {ack:?}");
            assert!(gs.server_acks.is_empty(), "{verb}: settling consumes the acks");
        }
    }

    /// A scribe has no identifying echo, so it is not held: it reports `unconfirmed` at the drain.
    #[tokio::test]
    async fn scribe_is_not_held_347() {
        let mut nav = new_loop();
        let mut gs = GameState::new();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let tracker = nav.command.actions();
        let context = tracker.begin("scribe");
        assert!(context.scope(async { nav.command.request_mem_spell(2, 202, 0, None) }).await);
        {
            let _scope = tracker.drain_scope();
            nav.drain_mem_spell(&mut stream, &mut gs);
        }
        let events = tracker.take_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].result, "unconfirmed");
    }

    /// A 32-byte RoF2 Merchant_Sell_Struct echo: npcid@0, itemslot@8, quantity@16, price@24.
    fn buy_echo(npcid: u32, slot: u32, price: u32) -> Vec<u8> {
        let mut e = vec![0u8; 32];
        e[0..4].copy_from_slice(&npcid.to_le_bytes());
        e[8..12].copy_from_slice(&slot.to_le_bytes());
        e[16..20].copy_from_slice(&1u32.to_le_bytes());
        e[24..28].copy_from_slice(&price.to_le_bytes());
        e
    }

    fn seed_buy_gs() -> GameState {
        let mut gs = GameState::new();
        gs.player_id = 42;
        gs.coin = [0, 0, 0, 100];
        gs.coin_confirmed = true; // a real coin reading had landed, so coin_verified() started true
        gs.merchant_open = Some(11);
        gs.merchant_items.push(eqoxide_core::game_state::MerchantItem {
            merchant_slot: 3, item_id: 1, name: "Rusty Dagger".into(), icon: 0, price: 5, quantity: 1,
        });
        gs
    }

    /// SUCCESS: an awaited buy, driven through the drain and confirmed by the OP_ShopPlayerBuy echo,
    /// resolves to `Resolved(BuyOk)` carrying the item name, the server price, and the coin AFTER the
    /// applied deduction. `pending_buy` is consumed exactly once.
    #[tokio::test]
    async fn awaited_buy_resolves_on_the_shop_echo_with_the_real_receipt() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_buy_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_buy.is_some(), "the awaited buy must be parked after the drain");
        assert!(!gs.coin_verified(), "a buy in flight marks coin unverified until reconciled");

        // The confirming echo arrives — apply it (deducts coin, logs "Bought item") THEN fulfil,
        // exactly as the gameplay loop does after `apply_packet`.
        let echo = buy_echo(11, 3, 5);
        apply_packet(&mut gs, &AppPacket { opcode: OP_SHOP_PLAYER_BUY, payload: echo.clone() });
        nav.fulfill_buy_ok(&gs, &echo);

        assert_eq!(
            resp.await.unwrap(),
            eqoxide_command::CommandResult::Resolved(eqoxide_command::BuyOk {
                // 100c − 5c = 95c, which `spend_coin` normalises to 9 silver 5 copper.
                item_name: "Rusty Dagger".into(), price: 5, coin_after: [0, 0, 9, 5],
            }),
        );
        assert!(nav.pending_buy.is_none(), "pending_buy must be consumed exactly once");
    }

    /// CORRELATION: a shop echo for a DIFFERENT slot must NOT resolve this buy — it leaves the parked
    /// buy in place (so the right echo can still resolve it) rather than mis-reporting a stray buy.
    #[tokio::test]
    async fn awaited_buy_ignores_a_shop_echo_for_a_different_slot() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_buy_gs();

        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx);
        nav.drain_merchant(&mut stream, &mut gs);

        nav.fulfill_buy_ok(&gs, &buy_echo(11, 99, 5)); // wrong slot
        assert!(nav.pending_buy.is_some(), "an uncorrelated echo must leave the buy parked");
        assert!(matches!(resp.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
            "no result must be sent for a buy that did not correlate");

        // The correct echo still resolves it.
        nav.fulfill_buy_ok(&gs, &buy_echo(11, 3, 5));
        assert!(matches!(resp.try_recv(), Ok(eqoxide_command::CommandResult::Resolved(_))));
    }

    /// REFUSAL: an OP_ShopEndConfirm while a buy is parked resolves it to `Refused` (a REAL negative
    /// ack → status 409), and clears `pending_buy`.
    #[tokio::test]
    async fn awaited_buy_refused_on_shop_end_confirm() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_buy_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx);
        nav.drain_merchant(&mut stream, &mut gs);

        nav.fulfill_buy_refused();
        assert!(matches!(resp.await.unwrap(), eqoxide_command::CommandResult::Refused(_)));
        assert!(nav.pending_buy.is_none());
    }

    /// INSUFFICIENT-FUNDS SILENCE — THE HONESTY PROOF. The server sends NOTHING on this path, so no
    /// fulfil ever runs: the parked buy stays un-fired and `coin_verified` stays false. The client
    /// therefore CANNOT report success — the only resolution left is the op timeout → `Unconfirmed`
    /// → 202 (asserted in the eqoxide_agent_plugin_host::ops::merchant tests). A version that resolved this to `Resolved`/200
    /// would have to have SENT on the Sender here; it provably has not.
    #[tokio::test]
    async fn silent_buy_never_resolves_and_leaves_coin_unverified() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_buy_gs();

        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx);
        nav.drain_merchant(&mut stream, &mut gs);

        // No packet is fed — this is the insufficient-funds silence. The net side must NEVER fabricate
        // a resolution: the Sender stays un-fired and the buy stays parked (only the op timeout / the
        // reaper may resolve it, both to a non-success outcome).
        assert!(nav.pending_buy.is_some(), "a silent buy must remain unresolved, never auto-succeed");
        assert!(matches!(resp.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
            "no CommandResult may be sent on silence — 200/Resolved on a silent buy is the lie A3 forbids");
        assert!(!gs.coin_verified(),
            "an unreconciled in-flight buy must keep coin unverified — the balance is not trustworthy");
    }

    /// REAPER: a zone change while a buy is parked fires `Unconfirmed` for the stranded Sender and
    /// clears `pending_buy`, so a shop echo in the NEW zone can't mis-correlate it. Driven through the
    /// real `sync_zone_points` zone-change hook.
    #[tokio::test]
    async fn zone_change_reaps_a_parked_buy_as_unconfirmed() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_buy_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_buy.is_some());

        // Cross a zone line: sync_zone_points sees a new zone name and runs its reaper.
        gs.world.zone_name = "newzone".into();
        nav.sync_zone_points(&gs);

        assert!(nav.pending_buy.is_none(), "the parked buy must be cleared on a zone change");
        assert_eq!(resp.await.unwrap(), eqoxide_command::CommandResult::Unconfirmed);
    }

    /// SINGLETON-IN-FLIGHT / NO MIS-ATTRIBUTION (#448 review). Two awaited buys of the SAME
    /// merchant+slot, back-to-back before any echo: the SECOND is rejected in-flight (`Refused`, no
    /// wire packets), the FIRST stays parked, and the single OP_ShopPlayerBuy echo resolves the FIRST
    /// — never the second. This is the honesty fix: without serialization the first buy's echo would
    /// resolve the second caller's Sender with the first's receipt (a failed second buy reporting
    /// success). The server-side echo carries no per-request token, so one-at-a-time is the only
    /// unambiguous correlation.
    #[tokio::test]
    async fn a_second_awaited_buy_is_rejected_in_flight_so_the_echo_cannot_be_mis_attributed() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_buy_gs();

        // Buy A parks.
        let (tx_a, resp_a) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx_a);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_buy.is_some(), "buy A must be parked");

        // Buy B arrives while A is still in flight → rejected in-flight, A untouched.
        let (tx_b, resp_b) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx_b);
        nav.drain_merchant(&mut stream, &mut gs);
        match resp_b.await.unwrap() {
            eqoxide_command::CommandResult::Refused(reason) =>
                assert!(reason.contains("already in flight"), "B must be told a buy is in flight, got: {reason}"),
            other => panic!("a second in-flight buy must be Refused, not {other:?} (mis-attribution risk)"),
        }
        assert!(nav.pending_buy.is_some(), "buy A must STILL be the parked buy after B is rejected");

        // The single echo resolves A (the parked buy) — proving no mis-attribution onto B.
        let echo = buy_echo(11, 3, 5);
        apply_packet(&mut gs, &AppPacket { opcode: OP_SHOP_PLAYER_BUY, payload: echo.clone() });
        nav.fulfill_buy_ok(&gs, &echo);
        assert!(matches!(resp_a.await.unwrap(), eqoxide_command::CommandResult::Resolved(_)),
            "the echo must resolve the FIRST (parked) buy, not the rejected second one");
        assert!(nav.pending_buy.is_none(), "the parked buy is consumed once");
    }

    // ─────────────────────────────────────────────────────────────────────────────────────────
    // eqoxide#479: the honest awaited merchant-open path. These drive an open through
    // `drain_merchant` (the loop's own `command` slot is shared with the drain, so a real
    // request→take round-trip runs), then feed the resolving echo exactly as `gameplay.rs` does.
    // ─────────────────────────────────────────────────────────────────────────────────────────

    /// A 12+-byte RoF2 MerchantClick_Struct echo: npc_id@0, command@8 (1=open confirmed, 0=refused).
    fn open_echo(npc_id: u32, command: u32) -> Vec<u8> {
        let mut e = vec![0u8; 24];
        e[0..4].copy_from_slice(&npc_id.to_le_bytes());
        e[8..12].copy_from_slice(&command.to_le_bytes());
        e
    }

    fn seed_open_gs() -> GameState {
        let mut gs = GameState::new();
        gs.player_id = 42;
        gs
    }

    /// SUCCESS: an awaited open, driven through the drain and confirmed by the OP_ShopRequest echo
    /// (command=1), resolves to `Resolved(OpenOk)`. `pending_open` is consumed exactly once.
    #[tokio::test]
    async fn awaited_open_resolves_on_the_shop_echo_command_1() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_open_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_open.is_some(), "the awaited open must be parked after the drain");

        let echo = open_echo(11, 1);
        apply_packet(&mut gs, &AppPacket { opcode: OP_SHOP_REQUEST, payload: echo.clone() });
        nav.fulfill_open(&echo);

        assert_eq!(
            resp.await.unwrap(),
            eqoxide_command::CommandResult::Resolved(eqoxide_command::OpenOk { merchant_id: 11 }),
        );
        assert!(nav.pending_open.is_none(), "pending_open must be consumed exactly once");
    }

    /// CORRELATION: a shop-open echo for a DIFFERENT merchant must NOT resolve this open — it leaves
    /// the parked open in place rather than mis-reporting a stray echo.
    #[tokio::test]
    async fn awaited_open_ignores_a_shop_echo_for_a_different_merchant() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_open_gs();

        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx);
        nav.drain_merchant(&mut stream, &mut gs);

        nav.fulfill_open(&open_echo(99, 1)); // wrong merchant
        assert!(nav.pending_open.is_some(), "an uncorrelated echo must leave the open parked");
        assert!(matches!(resp.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
            "no result must be sent for an open that did not correlate");

        // The correct echo still resolves it.
        nav.fulfill_open(&open_echo(11, 1));
        assert!(matches!(resp.try_recv(), Ok(eqoxide_command::CommandResult::Resolved(_))));
    }

    /// REFUSAL: an OP_ShopRequest echo with command=0 while an open is parked resolves it to
    /// `Refused` (a REAL negative ack → status 409, covering faction/engaged/feigned/charmed/busy),
    /// and clears `pending_open`.
    #[tokio::test]
    async fn awaited_open_refused_on_shop_echo_command_0() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_open_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx);
        nav.drain_merchant(&mut stream, &mut gs);

        let echo = open_echo(11, 0);
        apply_packet(&mut gs, &AppPacket { opcode: OP_SHOP_REQUEST, payload: echo.clone() });
        nav.fulfill_open(&echo);
        assert!(matches!(resp.await.unwrap(), eqoxide_command::CommandResult::Refused(_)));
        assert!(nav.pending_open.is_none());
    }

    /// NON-MERCHANT/OUT-OF-RANGE SILENCE — THE #479 HONESTY PROOF. The server sends NO echo at all on
    /// this path (confirmed against the EQEmu RoF2 source), so no fulfil ever runs: the parked open
    /// stays un-fired. The client therefore CANNOT report success — the only resolution left is the
    /// op timeout → `Unconfirmed` → 202 (asserted in the eqoxide_agent_plugin_host::ops::merchant tests). A version that
    /// resolved this to `Resolved`/200 would have to have SENT on the Sender here; it provably has
    /// not. This is the mutation-check boundary: neuter the fix (e.g. resolve on send, or default
    /// to `Resolved` on any non-correlating echo) and this test goes RED.
    #[tokio::test]
    async fn silent_open_never_resolves() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_open_gs();

        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx);
        nav.drain_merchant(&mut stream, &mut gs);

        // No packet is fed — this is the non-merchant/out-of-range silence. The net side must NEVER
        // fabricate a resolution: the Sender stays un-fired and the open stays parked (only the op
        // timeout / the reaper may resolve it, both to a non-success outcome).
        assert!(nav.pending_open.is_some(), "a silent open must remain unresolved, never auto-succeed");
        assert!(matches!(resp.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
            "no CommandResult may be sent on silence — 200/Resolved on a silent open is the lie #479 forbids");
    }

    /// REAPER: a zone change while an open is parked fires `Unconfirmed` for the stranded Sender and
    /// clears `pending_open`, so a shop echo in the NEW zone can't mis-correlate it. Driven through
    /// the real `sync_zone_points` zone-change hook.
    #[tokio::test]
    async fn zone_change_reaps_a_parked_open_as_unconfirmed() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_open_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_open.is_some());

        gs.world.zone_name = "newzone".into();
        nav.sync_zone_points(&gs);

        assert!(nav.pending_open.is_none(), "the parked open must be cleared on a zone change");
        assert_eq!(resp.await.unwrap(), eqoxide_command::CommandResult::Unconfirmed);
    }

    /// SINGLETON-IN-FLIGHT / NO MIS-ATTRIBUTION. Two awaited opens of the SAME merchant, back-to-back
    /// before any echo: the SECOND is rejected in-flight (`Refused`, no wire packets), the FIRST
    /// stays parked, and the single OP_ShopRequest echo resolves the FIRST — never the second.
    #[tokio::test]
    async fn a_second_awaited_open_is_rejected_in_flight_so_the_echo_cannot_be_mis_attributed() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_open_gs();

        let (tx_a, resp_a) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx_a);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_open.is_some(), "open A must be parked");

        let (tx_b, resp_b) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx_b);
        nav.drain_merchant(&mut stream, &mut gs);
        match resp_b.await.unwrap() {
            eqoxide_command::CommandResult::Refused(reason) =>
                assert!(reason.contains("already in flight"), "B must be told an open is in flight, got: {reason}"),
            other => panic!("a second in-flight open must be Refused, not {other:?} (mis-attribution risk)"),
        }
        assert!(nav.pending_open.is_some(), "open A must STILL be the parked open after B is rejected");

        let echo = open_echo(11, 1);
        apply_packet(&mut gs, &AppPacket { opcode: OP_SHOP_REQUEST, payload: echo.clone() });
        nav.fulfill_open(&echo);
        assert!(matches!(resp_a.await.unwrap(), eqoxide_command::CommandResult::Resolved(_)),
            "the echo must resolve the FIRST (parked) open, not the rejected second one");
        assert!(nav.pending_open.is_none(), "the parked open is consumed once");
    }

    // ─────────────────────────────────────────────────────────────────────────────────────────
    // A3 Migration 3 (#448): the honest awaited self-cast path. These drive a cast through the real
    // `drain_cast` (the loop's own `command` slot is shared with the drain, so a real request→take
    // round-trip runs), then transition `gs.last_cast` exactly as the cast machinery does and fulfil
    // via `fulfill_cast` — the SAME call `gameplay.rs` makes after `apply_packet`.
    // ─────────────────────────────────────────────────────────────────────────────────────────

    fn seed_cast_gs() -> GameState {
        let mut gs = GameState::new();
        gs.player_id = 42;
        gs.mem_spells = [eqoxide_core::game_state::EMPTY_GEM; 9];
        gs.mem_spells[2] = 202; // gem 2 holds a real spell so the cast STARTS
        gs
    }

    use eqoxide_command::{CastEnd, CommandResult};

    /// SUCCESS: an awaited cast, parked by the drain, then RESOLVED as completed when `last_cast`
    /// transitions → `Resolved(CastEnd{outcome:"completed"})` carrying the real spell. `pending_cast`
    /// is consumed exactly once. The transition — not any single opcode — is what fulfils it.
    #[tokio::test]
    async fn awaited_cast_resolves_completed_on_the_last_cast_transition() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx);
        nav.drain_cast(&mut stream, &mut gs);
        assert!(nav.pending_cast.is_some(), "the awaited cast must be parked after the drain");
        // Nothing has resolved yet — fulfil is a no-op while the cast is genuinely in flight.
        nav.fulfill_cast(&gs);
        assert!(nav.pending_cast.is_some(), "a cast in flight must not auto-resolve");

        // The cast completes — the machinery records the outcome into `last_cast` (as OP_MemorizeSpell
        // scribing=3 would), then the gameplay loop calls `fulfill_cast`.
        gs.finish_cast(202, "cast_completed", "You have finished casting Minor Healing.");
        nav.fulfill_cast(&gs);
        match resp.await.unwrap() {
            CommandResult::Resolved(CastEnd { outcome, spell_id, .. }) => {
                assert_eq!(outcome, "completed");
                assert_eq!(spell_id, 202);
            }
            other => panic!("a completed cast must Resolve(completed), got {other:?}"),
        }
        assert!(nav.pending_cast.is_none(), "pending_cast must be consumed exactly once");
    }

    /// A fizzle is STILL a resolved outcome (we know what happened) — `Resolved(CastEnd)` — but its
    /// `outcome` is "fizzled", never "completed". THE INVARIANT: a cast that did not complete-
    /// successfully can never present as completed.
    #[tokio::test]
    async fn awaited_cast_fizzle_resolves_fizzled_never_completed() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx);
        nav.drain_cast(&mut stream, &mut gs);
        gs.finish_cast(202, "cast_fizzled", "Your spell fizzles!");
        nav.fulfill_cast(&gs);
        match resp.await.unwrap() {
            CommandResult::Resolved(CastEnd { outcome, .. }) => {
                assert_eq!(outcome, "fizzled", "a fizzle must be reported as fizzled");
                assert_ne!(outcome, "completed", "a fizzle must NEVER report completed");
            }
            other => panic!("a fizzle must Resolve(fizzled), got {other:?}"),
        }
    }

    /// An interrupt resolves as "interrupted", never "completed".
    #[tokio::test]
    async fn awaited_cast_interrupt_resolves_interrupted() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx);
        nav.drain_cast(&mut stream, &mut gs);
        gs.finish_cast(202, "cast_interrupted", "Your spell is interrupted.");
        nav.fulfill_cast(&gs);
        assert!(matches!(resp.await.unwrap(),
            CommandResult::Resolved(CastEnd { ref outcome, .. }) if outcome == "interrupted"),
            "an interrupt must Resolve(interrupted)");
    }

    /// NEVER-STARTED: an awaited cast on an EMPTY gem is `Refused` IMMEDIATELY from the drain — the
    /// cast definitively did not happen, so it must not park and must not await. Mutation-check the
    /// honesty: a cast that never started can never 200-as-completed (it 409s at once).
    #[tokio::test]
    async fn awaited_cast_empty_gem_is_refused_immediately_and_never_parks() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs(); // gem 5 is empty

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 5, target_id: None, item_slot: None }, tx);
        nav.drain_cast(&mut stream, &mut gs);
        assert!(nav.pending_cast.is_none(), "an empty-gem cast must NOT park — it never started");
        match resp.await.unwrap() {
            CommandResult::Refused(reason) => assert!(reason.contains("empty"), "reason: {reason}"),
            other => panic!("an empty-gem cast must be Refused, not {other:?}"),
        }
    }

    /// SILENT DROP: a parked cast whose server never resolves stays parked — `fulfill_cast` never
    /// invents a success. (The op timeout then yields the honest 202; proven separately.)
    #[tokio::test]
    async fn awaited_cast_silent_stays_parked_never_auto_succeeds() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx);
        nav.drain_cast(&mut stream, &mut gs);
        // No outcome recorded. Many fulfil passes must not resolve anything.
        for _ in 0..5 { nav.fulfill_cast(&gs); }
        assert!(nav.pending_cast.is_some(), "a silent cast must remain parked, never auto-succeed");
        assert!(resp.try_recv().is_err(), "no outcome may have been sent for a silent cast");
    }

    /// FALSE-REFUSED GUARD (#448 review, DEFECT 2): a UI fire-and-forget cast that never starts
    /// (empty gem) writes `cast_failed` to `gs.last_cast` CLIENT-SIDE. While an awaited cast is parked,
    /// that stray write must NOT resolve the awaited cast as a bogus `Refused` — the fire-and-forget
    /// never-started `finish_cast` is suppressed while a park exists. The awaited cast stays parked and
    /// only its OWN real outcome resolves it.
    #[tokio::test]
    async fn a_ui_never_started_cast_does_not_resolve_a_parked_awaited_cast() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs(); // gem 2 real, gem 5 empty

        // Awaited cast parks (gem 2 starts).
        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx);
        nav.drain_cast(&mut stream, &mut gs);
        assert!(nav.pending_cast.is_some(), "the awaited cast must be parked");

        // A UI fire-and-forget cast of an EMPTY gem arrives on the same tick's next drain. Its
        // client-side never-started write must be suppressed so it can't cross-talk into the park.
        nav.command.request_cast(eqoxide_ipc::CastRequest { gem: 5, target_id: None, item_slot: None });
        nav.drain_cast(&mut stream, &mut gs);
        nav.fulfill_cast(&gs);
        assert!(nav.pending_cast.is_some(),
            "a UI empty-gem cast must NOT resolve the parked awaited cast");
        assert!(resp.try_recv().is_err(),
            "no bogus Refused may be sent to the awaited cast by the UI never-started write");

        // The awaited cast still resolves normally on its OWN real completion.
        gs.finish_cast(202, "cast_completed", "You have finished casting Minor Healing.");
        nav.fulfill_cast(&gs);
        assert!(matches!(resp.try_recv(), Ok(CommandResult::Resolved(CastEnd { ref outcome, .. })) if outcome == "completed"),
            "the awaited cast must still resolve completed on its own outcome");
        assert!(nav.pending_cast.is_none());
    }

    /// SERVER REFUSAL AFTER PARK: a real cast-start refusal that reaches us after we parked
    /// (`cast_failed` — e.g. insufficient mana, detected server-side) resolves to `Refused` — the cast
    /// definitively did not happen.
    #[tokio::test]
    async fn awaited_cast_server_refusal_after_park_is_refused() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx);
        nav.drain_cast(&mut stream, &mut gs);
        gs.finish_cast(0, "cast_failed", "Insufficient Mana to cast this spell!");
        nav.fulfill_cast(&gs);
        assert!(matches!(resp.await.unwrap(), CommandResult::Refused(_)),
            "a server cast_failed after parking must be Refused, never a completed 200");
    }

    /// UNEXPLAINED END: the server ended the cast and never said why (`cast_ended_unexplained`, the
    /// buff-won't-stack case) → `Unconfirmed`. Genuinely unknown whether the spell had an effect;
    /// never a claimed success.
    #[tokio::test]
    async fn awaited_cast_unexplained_end_is_unconfirmed() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx);
        nav.drain_cast(&mut stream, &mut gs);
        gs.finish_cast(202, "cast_ended_unexplained", "The cast ended with no outcome reported.");
        nav.fulfill_cast(&gs);
        assert_eq!(resp.await.unwrap(), CommandResult::Unconfirmed,
            "an unexplained end must be Unconfirmed, never a completed 200");
    }

    /// SINGLETON: a second awaited cast while one is parked is `Refused` in-flight, and the first cast
    /// stays parked and resolves normally — its outcome cannot be mis-attributed to the second.
    #[tokio::test]
    async fn a_second_awaited_cast_while_parked_is_refused() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        let (tx_a, resp_a) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx_a);
        nav.drain_cast(&mut stream, &mut gs);
        assert!(nav.pending_cast.is_some(), "cast A must be parked");

        let (tx_b, resp_b) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx_b);
        nav.drain_cast(&mut stream, &mut gs);
        match resp_b.await.unwrap() {
            CommandResult::Refused(reason) => assert!(reason.contains("already in flight"), "reason: {reason}"),
            other => panic!("a second in-flight cast must be Refused, not {other:?}"),
        }
        assert!(nav.pending_cast.is_some(), "cast A must STILL be parked after B is rejected");

        gs.finish_cast(202, "cast_completed", "You have finished casting Minor Healing.");
        nav.fulfill_cast(&gs);
        assert!(matches!(resp_a.await.unwrap(), CommandResult::Resolved(_)),
            "the outcome must resolve the FIRST (parked) cast, not the rejected second");
        assert!(nav.pending_cast.is_none());
    }

    /// A STALE prior outcome (recorded BEFORE this cast parked) must never resolve it — the `at >
    /// sent_at` correlation is what keeps a previous cast's verdict from fabricating a result here.
    #[tokio::test]
    async fn awaited_cast_ignores_a_stale_prior_outcome() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        // A previous cast already left a completed outcome in `last_cast` BEFORE we park.
        gs.finish_cast(700, "cast_completed", "You have finished casting an earlier spell.");

        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx);
        nav.drain_cast(&mut stream, &mut gs);
        nav.fulfill_cast(&gs);
        assert!(nav.pending_cast.is_some(), "a stale prior outcome must not resolve the new cast");
        assert!(resp.try_recv().is_err(), "no result may be sent from a stale outcome");
    }

    /// ZONE CHANGE: a parked cast reaped as `Unconfirmed` — the crossing means no `last_cast`
    /// transition can ever come for it, so a prompt honest 202 is the only honest answer.
    #[tokio::test]
    async fn awaited_cast_reaped_unconfirmed_on_zone_change() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx);
        nav.drain_cast(&mut stream, &mut gs);
        assert!(nav.pending_cast.is_some());
        nav.reap_pending_cast();
        assert_eq!(resp.await.unwrap(), CommandResult::Unconfirmed,
            "a cast parked across a zone change must be reaped Unconfirmed");
        assert!(nav.pending_cast.is_none());
    }

    // ─────────────────────────────────────────────────────────────────────────────────────────
    // #492: the time-based reap of stranded A3 pending slots (buy / open / cast). The exact
    // Unconfirmed/202 case (server sends NO resolving packet) leaves the parked Sender un-fired; the
    // op timeout returns 202 to the caller but the slot lingers, 409-blocking every later same-type
    // command until a zone change. These drive the REAL reap-then-drain ordering `tick` uses (reap
    // first, then the singleton guard in `drain_*`), backdating `sent_at` to simulate elapsed time
    // (the reap reads wall-clock `Instant::elapsed`, not tokio virtual time). Each test proves BOTH:
    // before the deadline the singleton guard still holds (a second command is 409-rejected — the
    // reaper doesn't fire too early and break the guarantee); after the deadline the stranded slot is
    // reaped and a subsequent command is ADMITTED (parked), never 409. Mutation-check: emptying
    // `reap_expired_pending` (or dropping its `tick` call) turns the "admitted after timeout" halves RED.
    // ─────────────────────────────────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn buy_stranded_slot_is_reaped_after_the_deadline_and_a_later_buy_is_admitted() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_buy_gs();

        // Park buy A (the silent/insufficient-funds path: no echo will ever come).
        let (tx_a, _resp_a) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx_a);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_buy.is_some(), "buy A must be parked");

        // BEFORE the deadline: reap is a no-op, so buy B is still correctly 409-rejected in-flight.
        nav.pending_buy.as_mut().unwrap().sent_at = Instant::now() - (SHOP_PENDING_REAP - Duration::from_secs(1));
        nav.reap_expired_pending();
        assert!(nav.pending_buy.is_some(), "an un-expired buy must NOT be reaped — the singleton guard still holds");
        let (tx_b, resp_b) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx_b);
        nav.drain_merchant(&mut stream, &mut gs);
        match resp_b.await.unwrap() {
            CommandResult::Refused(reason) => assert!(reason.contains("already in flight"),
                "before the deadline B must be told a buy is in flight, got: {reason}"),
            other => panic!("before the deadline a second buy must be Refused, got {other:?}"),
        }
        assert!(nav.pending_buy.is_some(), "buy A must still be parked before the deadline");

        // AFTER the deadline: the stranded slot is reaped, so buy C is ADMITTED (parked), not 409.
        nav.pending_buy.as_mut().unwrap().sent_at = Instant::now() - (SHOP_PENDING_REAP + Duration::from_secs(1));
        nav.reap_expired_pending();
        assert!(nav.pending_buy.is_none(), "an expired stranded buy must be reaped");
        let (tx_c, mut resp_c) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx_c);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_buy.is_some(), "buy C must be ADMITTED (parked) once the stranded slot is reaped");
        assert!(resp_c.try_recv().is_err(), "C must be in flight (awaiting its echo), not 409-refused");
    }

    #[tokio::test]
    async fn open_stranded_slot_is_reaped_after_the_deadline_and_a_later_open_is_admitted() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_open_gs();

        // Park open A (the non-merchant/out-of-range path: NO echo of any kind ever arrives).
        let (tx_a, _resp_a) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx_a);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_open.is_some(), "open A must be parked");

        // BEFORE the deadline: open B is still correctly 409-rejected in-flight.
        nav.pending_open.as_mut().unwrap().sent_at = Instant::now() - (SHOP_PENDING_REAP - Duration::from_secs(1));
        nav.reap_expired_pending();
        assert!(nav.pending_open.is_some(), "an un-expired open must NOT be reaped");
        let (tx_b, resp_b) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx_b);
        nav.drain_merchant(&mut stream, &mut gs);
        match resp_b.await.unwrap() {
            CommandResult::Refused(reason) => assert!(reason.contains("already in flight"),
                "before the deadline B must be told an open is in flight, got: {reason}"),
            other => panic!("before the deadline a second open must be Refused, got {other:?}"),
        }
        assert!(nav.pending_open.is_some(), "open A must still be parked before the deadline");

        // AFTER the deadline: reaped, so open C is ADMITTED (parked), not 409.
        nav.pending_open.as_mut().unwrap().sent_at = Instant::now() - (SHOP_PENDING_REAP + Duration::from_secs(1));
        nav.reap_expired_pending();
        assert!(nav.pending_open.is_none(), "an expired stranded open must be reaped");
        let (tx_c, mut resp_c) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx_c);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_open.is_some(), "open C must be ADMITTED once the stranded slot is reaped");
        assert!(resp_c.try_recv().is_err(), "C must be in flight, not 409-refused");
    }

    #[tokio::test]
    async fn cast_stranded_slot_is_reaped_after_the_deadline_and_a_later_cast_is_admitted() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        // Park cast A (the silently-dropped path: no `last_cast` transition ever comes).
        let (tx_a, _resp_a) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx_a);
        nav.drain_cast(&mut stream, &mut gs);
        assert!(nav.pending_cast.is_some(), "cast A must be parked");

        // BEFORE the deadline (cast uses the longer CAST_PENDING_REAP): cast B is still 409-rejected.
        nav.pending_cast.as_mut().unwrap().sent_at = Instant::now() - (CAST_PENDING_REAP - Duration::from_secs(1));
        nav.reap_expired_pending();
        assert!(nav.pending_cast.is_some(), "an un-expired cast must NOT be reaped");
        let (tx_b, resp_b) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx_b);
        nav.drain_cast(&mut stream, &mut gs);
        match resp_b.await.unwrap() {
            CommandResult::Refused(reason) => assert!(reason.contains("already in flight"),
                "before the deadline B must be told a cast is in flight, got: {reason}"),
            other => panic!("before the deadline a second cast must be Refused, got {other:?}"),
        }
        assert!(nav.pending_cast.is_some(), "cast A must still be parked before the deadline");

        // AFTER the deadline: reaped, so cast C is ADMITTED (parked), not 409.
        nav.pending_cast.as_mut().unwrap().sent_at = Instant::now() - (CAST_PENDING_REAP + Duration::from_secs(1));
        nav.reap_expired_pending();
        assert!(nav.pending_cast.is_none(), "an expired stranded cast must be reaped");
        let (tx_c, mut resp_c) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx_c);
        nav.drain_cast(&mut stream, &mut gs);
        assert!(nav.pending_cast.is_some(), "cast C must be ADMITTED once the stranded slot is reaped");
        assert!(resp_c.try_recv().is_err(), "C must be in flight, not 409-refused");
    }

    // ─────────────────────────────────────────────────────────────────────────────────────────
    // #492/#475 QUARANTINE — the honesty half of the reap. The wire echoes carry no per-request
    // token, so once the time-based reap admits a same-key command, a DELAYED echo of the reaped
    // command (the transport delivers up to the ~30s resend_timeout) must NOT be mis-credited to the
    // re-admitted command — that would be a silent wrong `Resolved` (worse than the 409 it replaced).
    // These prove the stale echo is DROPPED and the re-admitted command is never falsely credited.
    // Mutation-check: deleting the `*_quarantined` guard in the matching `fulfill_*` turns each RED.
    // ─────────────────────────────────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn a_stale_buy_echo_after_reap_is_not_mis_credited_to_a_readmitted_same_key_buy() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_buy_gs();

        // Buy A (merchant 11, slot 3) parks, then is time-reaped past the deadline.
        let (tx_a, mut resp_a) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx_a);
        nav.drain_merchant(&mut stream, &mut gs);
        nav.pending_buy.as_mut().unwrap().sent_at = Instant::now() - (SHOP_PENDING_REAP + Duration::from_secs(1));
        nav.reap_expired_pending();
        assert!(nav.pending_buy.is_none(), "A must be reaped");
        assert!(matches!(resp_a.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Closed)),
            "A's Sender is dropped on reap (its caller already got a 202)");

        // Buy B — SAME merchant+slot — is admitted (liveness fix) and parks.
        let (tx_b, mut resp_b) = tokio::sync::oneshot::channel();
        nav.command.request_buy_await(11, 3, tx_b);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_buy.is_some(), "B must be admitted, not 409-blocked by A");

        // A's DELAYED real echo now lands. It must be DROPPED (quarantined key), NOT credited to B.
        let echo = buy_echo(11, 3, 5);
        apply_packet(&mut gs, &AppPacket { opcode: OP_SHOP_PLAYER_BUY, payload: echo.clone() });
        nav.fulfill_buy_ok(&gs, &echo);
        assert!(matches!(resp_b.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
            "B must NOT be credited with A's stale echo — that would be a silent wrong Resolved");
        assert!(nav.pending_buy.is_some(), "the stale echo is dropped, leaving B still parked");

        // B (ambiguous same key during the window) can only reap to an honest Unconfirmed — never a
        // fabricated success from a stale echo.
        nav.pending_buy.as_mut().unwrap().sent_at = Instant::now() - (SHOP_PENDING_REAP + Duration::from_secs(1));
        nav.reap_expired_pending();
        assert!(nav.pending_buy.is_none(), "B reaps rather than resolving on an ambiguous echo");
        assert!(matches!(resp_b.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Closed)),
            "B ends Unconfirmed/202 (Sender dropped), never a wrong 200");
    }

    #[tokio::test]
    async fn a_stale_open_echo_after_reap_is_not_mis_credited_to_a_readmitted_same_merchant_open() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_open_gs();

        // Open A (merchant 11) parks, then is time-reaped.
        let (tx_a, _resp_a) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx_a);
        nav.drain_merchant(&mut stream, &mut gs);
        nav.pending_open.as_mut().unwrap().sent_at = Instant::now() - (SHOP_PENDING_REAP + Duration::from_secs(1));
        nav.reap_expired_pending();
        assert!(nav.pending_open.is_none(), "A must be reaped");

        // Open B — SAME merchant — is admitted and parks.
        let (tx_b, mut resp_b) = tokio::sync::oneshot::channel();
        nav.command.request_open_await(11, tx_b);
        nav.drain_merchant(&mut stream, &mut gs);
        assert!(nav.pending_open.is_some(), "B must be admitted");

        // A's delayed OP_ShopRequest echo (command=1, a REAL "opened" ack) lands — must be DROPPED,
        // never credited to B as a Resolved(OpenOk).
        nav.fulfill_open(&open_echo(11, 1));
        assert!(matches!(resp_b.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
            "B must NOT be credited with A's stale open echo");
        assert!(nav.pending_open.is_some(), "the stale echo is dropped, leaving B still parked");
    }

    #[tokio::test]
    async fn a_cast_outcome_after_reap_is_not_mis_credited_to_a_readmitted_cast() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_cast_gs();

        // Cast A parks, then is time-reaped (cast has NO content key).
        let (tx_a, _resp_a) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx_a);
        nav.drain_cast(&mut stream, &mut gs);
        nav.pending_cast.as_mut().unwrap().sent_at = Instant::now() - (CAST_PENDING_REAP + Duration::from_secs(1));
        nav.reap_expired_pending();
        assert!(nav.pending_cast.is_none(), "A must be reaped");

        // Cast B is admitted and parks.
        let (tx_b, mut resp_b) = tokio::sync::oneshot::channel();
        nav.command.request_cast_await(eqoxide_ipc::CastRequest { gem: 2, target_id: None, item_slot: None }, tx_b);
        nav.drain_cast(&mut stream, &mut gs);
        assert!(nav.pending_cast.is_some(), "B must be admitted");

        // A cast outcome now transitions `last_cast` — during the cast quarantine this must NOT be
        // credited to B (it could be A's reaped cast finally landing). B stays parked; no wrong Resolved.
        gs.finish_cast(202, "cast_completed", "You have finished casting.");
        nav.fulfill_cast(&gs);
        assert!(matches!(resp_b.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
            "B must NOT be credited with a cast outcome during the post-reap quarantine");
        assert!(nav.pending_cast.is_some(), "B stays parked — the ambiguous outcome is suppressed");
    }

    // ─────────────────────────────────────────────────────────────────────────────────────────
    // A3 Migration 2 (#448): the honest awaited quest-turn-in (give) path. These drive a give
    // through the real `tick_give` state machine (the loop's own `command` slot is shared with the
    // drain, so a real request→take round-trip runs), advance it with `gs.trade_ack_ready`, and feed
    // OP_FinishTrade exactly as `gameplay.rs` does (via `note_finish_trade`), then tick through the
    // #486 settle window so the deferred verify-transfer verdict runs.
    // ─────────────────────────────────────────────────────────────────────────────────────────

    /// item_id of the seeded turn-in item. The verify-transfer verdict keys on item_id (#486 review),
    /// so the seed MUST carry a nonzero id — a zero id reads as "unidentifiable" (mirror desync) and
    /// would resolve `Unconfirmed`, which is exactly the Finding-1 case tested separately below.
    const BONE_CHIPS_ID: u32 = 13073;

    fn seed_give_gs() -> GameState {
        let mut gs = GameState::new();
        gs.player_id = 42;
        gs.inventory.push(eqoxide_core::game_state::InvItem {
            slot: 23, item_id: BONE_CHIPS_ID, name: "Bone Chips".into(), ..Default::default()
        });
        gs
    }

    /// SUCCESS: an awaited give, driven through `tick_give`, acked, then confirmed by OP_FinishTrade,
    /// resolves to `Resolved(GiveOk)` carrying the NPC id and the item name captured at send time.
    /// `give_state` is consumed exactly once.
    #[tokio::test]
    async fn awaited_give_resolves_on_finish_trade_with_the_receipt() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(11, 23, tx);
        // Tick 1: begin the trade (OP_TradeRequest sent, phase 1 parked awaiting the ack).
        nav.tick_give(&mut stream, &mut gs);
        assert!(nav.give_state.is_some(), "the awaited give must be parked after begin");

        // The server acks the trade session; tick 2 sends the accept and enters phase 2 (still parked).
        gs.trade_ack_ready = true;
        nav.tick_give(&mut stream, &mut gs);
        assert!(nav.give_state.is_some(), "an awaited give must stay parked through phase 2 (await finish)");

        // OP_FinishTrade arrives — apply it (clears trade slots) THEN note it, exactly as the gameplay
        // loop does after `apply_packet`. The NPC ACCEPTED the item, so nothing is returned: the item is
        // GONE from the mirror (the trade slot was cleared and no return-item packet follows).
        apply_packet(&mut gs, &AppPacket { opcode: OP_FINISH_TRADE, payload: vec![] });
        nav.note_finish_trade();
        // #486: the verdict is DEFERRED across the returned-item watch window. Tick through it; the item
        // never comes back, so the give resolves `Resolved(GiveOk)` — an honest confirmed transfer.
        for _ in 0..GIVE_FINISH_SETTLE_TICKS {
            assert!(nav.give_state.is_some(), "the give must stay parked through the settle window");
            nav.tick_give(&mut stream, &mut gs);
        }

        assert_eq!(
            resp.await.unwrap(),
            eqoxide_command::CommandResult::Resolved(eqoxide_command::GiveOk {
                npc_id: 11, item_name: "Bone Chips".into(),
            }),
        );
        assert!(nav.give_state.is_none(), "give_state must be consumed exactly once");
    }

    /// #486 — VERIFY-TRANSFER, THE HONESTY PROOF FOR A RETURNED ITEM. A give to a rejecting /
    /// out-of-range NPC: the server STILL sends OP_FinishTrade (it only means the trade SESSION ended)
    /// but then RETURNS the item to the CURSOR (slot 33, EQEmu PushItemOnCursor) via a SEPARATE
    /// OP_ItemPacket sent STRICTLY AFTER the finish. The give machine must NOT trust the finish — it
    /// checks whether the captured item_id came back on the cursor and, finding it there, resolves
    /// `Unconfirmed` (→ 202), NEVER `Resolved`/200.
    ///
    /// MUTATION CHECK: the pre-#486 code resolved `Resolved(GiveOk)` on ANY OP_FinishTrade. Under that
    /// behavior this test goes RED — the returned item would be reported as a successful "given".
    #[tokio::test]
    async fn awaited_give_finish_but_item_returned_is_unconfirmed_never_success() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs();

        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(11, 23, tx);
        nav.tick_give(&mut stream, &mut gs);          // begin (phase 1): item 23 → cursor 33, OP_TradeRequest
        gs.trade_ack_ready = true;
        nav.tick_give(&mut stream, &mut gs);          // ack → cursor 33 → trade slot 3000, accept, phase 2
        assert!(nav.give_state.is_some());

        // Server sequence for a NON-accepted turn-in (EQEmu eqemu:zone/client_packet.cpp@ca704c7f8:15488 then
        // FinishTrade→PushItemOnCursor): OP_FinishTrade FIRST (clears the trade slot), then the item is
        // RETURNED to the cursor via OP_ItemPacket. Replay that exact ORDER.
        apply_packet(&mut gs, &AppPacket { opcode: OP_FINISH_TRADE, payload: vec![] });
        nav.note_finish_trade();
        // The returned item lands on the CURSOR (slot 33) under its REAL item_id, AFTER the finish — the
        // crux of the bug. The verdict keys on cursor+item_id, so this is the positive "returned" signal.
        gs.inventory.push(eqoxide_core::game_state::InvItem {
            slot: SLOT_CURSOR as i32, item_id: BONE_CHIPS_ID, name: "Bone Chips".into(), ..Default::default()
        });

        // Tick through the settle window; the verify sees the item on the cursor → Unconfirmed, not success.
        for _ in 0..GIVE_FINISH_SETTLE_TICKS {
            assert!(matches!(resp.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
                "the give must not resolve before the returned-item watch window elapses");
            nav.tick_give(&mut stream, &mut gs);
        }
        assert_eq!(resp.try_recv(), Ok(eqoxide_command::CommandResult::Unconfirmed),
            "a give whose item was RETURNED to the cursor is NOT a success — never a 200");
        assert!(nav.give_state.is_none(), "give_state must be consumed exactly once");
    }

    /// #486 (review, Finding 2) — NO FALSE-202 FROM A DUPLICATE ELSEWHERE. A SUCCESSFUL give while a
    /// DUPLICATE of the same item (same item_id, e.g. a spare stack of reagents) sits in a GENERAL slot:
    /// the NPC accepts the handed item (nothing returns to the cursor), so the give must resolve
    /// `Resolved`/200 even though a copy still sits in the pack. The old all-slot name-scan resolved
    /// `Unconfirmed` here — a false-202 an agent treats as "retry", handing the item over TWICE
    /// (double turn-in / item loss). Keying the verdict on cursor+item_id fixes it.
    ///
    /// MUTATION CHECK: revert the verdict to the all-slot name-scan (`any(slot < TRADE_BEGIN && name ==
    /// item_name)`) and this goes RED — the duplicate in the general slot forces a bogus `Unconfirmed`.
    #[tokio::test]
    async fn awaited_give_success_with_a_duplicate_in_a_bag_slot_still_resolves_200() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs();
        // A pre-existing DUPLICATE of the SAME item (same id + name) in another general slot. It is NOT
        // on the cursor, so it has nothing to do with whether THIS give transferred.
        gs.inventory.push(eqoxide_core::game_state::InvItem {
            slot: 24, item_id: BONE_CHIPS_ID, name: "Bone Chips".into(), ..Default::default()
        });

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(11, 23, tx);
        nav.tick_give(&mut stream, &mut gs);          // begin: slot 23 → cursor, OP_TradeRequest
        gs.trade_ack_ready = true;
        nav.tick_give(&mut stream, &mut gs);          // ack → cursor → trade slot 3000, accept, phase 2

        // NPC ACCEPTS: OP_FinishTrade clears the trade slot and NOTHING returns to the cursor. The
        // duplicate at slot 24 stays put. The cursor holds no Bone Chips → the give transferred.
        apply_packet(&mut gs, &AppPacket { opcode: OP_FINISH_TRADE, payload: vec![] });
        nav.note_finish_trade();
        for _ in 0..GIVE_FINISH_SETTLE_TICKS { nav.tick_give(&mut stream, &mut gs); }

        assert_eq!(
            resp.await.unwrap(),
            eqoxide_command::CommandResult::Resolved(eqoxide_command::GiveOk {
                npc_id: 11, item_name: "Bone Chips".into(),
            }),
            "a real success must be 200 even with a same-item duplicate elsewhere in the pack — no false 202",
        );
        // The duplicate is untouched.
        assert!(gs.inventory.iter().any(|i| i.slot == 24 && i.item_id == BONE_CHIPS_ID));
        assert!(nav.give_state.is_none());
    }

    /// #486 (review, Finding 1) — NO FALSE-200 WHEN THE ITEM CAN'T BE IDENTIFIED AT SEND TIME. If the
    /// inventory mirror is desynced (a documented #275 condition) the give slot holds no known item, so
    /// item_id can't be captured. The give still goes out on the wire (the server has the real item),
    /// and a rejecting NPC returns it to the cursor. With the OLD name-scan the captured name fell back
    /// to a synthetic "item in slot N" that the real returned item never matches → a fabricated 200.
    /// The fix: an unidentifiable give can NEVER be a confident success → `Unconfirmed`.
    ///
    /// MUTATION CHECK: map the `None` (unidentifiable) verdict arm to `true` (confirmed) and this goes
    /// RED — the unidentifiable, actually-returned give would be reported as a successful "given".
    #[tokio::test]
    async fn awaited_give_unidentifiable_at_send_is_unconfirmed_never_false_200() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs();

        // Give from slot 5, which is EMPTY in the mirror (desync): item_id cannot be captured → None.
        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(11, 5, tx);
        nav.tick_give(&mut stream, &mut gs);          // begin (phase 1) — nothing at slot 5 in the mirror
        assert!(nav.give_state.is_some());
        gs.trade_ack_ready = true;
        nav.tick_give(&mut stream, &mut gs);          // ack → accept, phase 2

        // The NPC returns the item to the cursor under its REAL id/name (which the mirror only learns
        // now, from the server) — exactly the case the old name-fallback would have mis-read as success.
        apply_packet(&mut gs, &AppPacket { opcode: OP_FINISH_TRADE, payload: vec![] });
        nav.note_finish_trade();
        gs.inventory.push(eqoxide_core::game_state::InvItem {
            slot: SLOT_CURSOR as i32, item_id: BONE_CHIPS_ID, name: "Bone Chips".into(), ..Default::default()
        });
        for _ in 0..GIVE_FINISH_SETTLE_TICKS { nav.tick_give(&mut stream, &mut gs); }

        assert_eq!(resp.try_recv(), Ok(eqoxide_command::CommandResult::Unconfirmed),
            "an unidentifiable give (mirror desync at send) can never be a confident 200 — honest 202");
        assert!(nav.give_state.is_none());
    }

    /// NO-ACK SILENCE — THE HONESTY PROOF (net side). The NPC never acks: `tick_give`'s phase-1 abort
    /// fires after `GIVE_ACK_TIMEOUT_TICKS`, resolving the awaited give to `Unconfirmed` — NEVER
    /// success — and clears the state. Proves the NET verdict is delivered (which the op side, whose
    /// timeout is strictly longer, maps to 202).
    #[tokio::test]
    async fn awaited_give_with_no_ack_times_out_to_unconfirmed_never_success() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs();

        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(11, 23, tx);
        nav.tick_give(&mut stream, &mut gs); // begin
        // No ack ever arrives. Tick until the phase-1 abort fires.
        for _ in 0..GIVE_ACK_TIMEOUT_TICKS {
            assert!(matches!(resp.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
                "the give must not resolve before the timeout — never a fabricated success");
            nav.tick_give(&mut stream, &mut gs);
        }
        assert_eq!(resp.try_recv(), Ok(eqoxide_command::CommandResult::Unconfirmed),
            "a give that was never acked is honestly UNKNOWN, never success");
        assert!(nav.give_state.is_none(), "the aborted give must clear its state");
    }

    /// ITEM-MISMATCH: the NPC acks and we send the accept, but the item doesn't match the turn-in, so
    /// the server returns it on the cursor with NO OP_FinishTrade. `tick_give`'s phase-2 abort fires
    /// after `GIVE_FINISH_TIMEOUT_TICKS` → the honest `Unconfirmed` (never a claimed success or an
    /// unprovable `Refused`).
    #[tokio::test]
    async fn awaited_give_item_mismatch_no_finish_is_unconfirmed() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs();

        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(11, 23, tx);
        nav.tick_give(&mut stream, &mut gs);          // begin (phase 1)
        gs.trade_ack_ready = true;
        nav.tick_give(&mut stream, &mut gs);          // ack → accept sent, enter phase 2
        assert!(nav.give_state.is_some());
        // No OP_FinishTrade (item mismatch). Tick until the phase-2 abort fires.
        for _ in 0..GIVE_FINISH_TIMEOUT_TICKS {
            assert!(matches!(resp.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
                "a give awaiting finish must not resolve early");
            nav.tick_give(&mut stream, &mut gs);
        }
        assert_eq!(resp.try_recv(), Ok(eqoxide_command::CommandResult::Unconfirmed),
            "an item-mismatch turn-in (no OP_FinishTrade) is honestly UNKNOWN, not success");
        assert!(nav.give_state.is_none());
    }

    /// #480: the PHASE-2 finish-timeout sends OP_CancelTrade to end the trade session server-side
    /// (shrinking the late-OP_FinishTrade misattribution window), WITHOUT fabricating an outcome — the
    /// give still resolves the honest `Unconfirmed`. Two independent asserts guard against opposite
    /// regressions: (1) an 8-byte OP_CancelTrade (0x354c) reaches the wire — mutation-check: deleting
    /// the `send_app_packet(OP_CANCEL_TRADE, ..)` fails this; a 0-byte send (the old phase-1 bug the
    /// server drops on a size check) fails the length assert; (2) the result is `Unconfirmed`, NOT a
    /// fabricated `Resolved`/`Refused` — the cancel doesn't retroactively decide the unknown outcome.
    #[tokio::test]
    async fn awaited_give_phase2_timeout_cancels_trade_and_is_unconfirmed() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs(); // player_id = 42

        let (tx, mut resp) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(11, 23, tx);
        nav.tick_give(&mut stream, &mut gs);          // begin (phase 1)
        gs.trade_ack_ready = true;
        nav.tick_give(&mut stream, &mut gs);          // ack → accept sent, enter phase 2
        assert!(nav.give_state.is_some());

        // No OP_FinishTrade ever arrives. Tick until the phase-2 abort fires.
        for _ in 0..GIVE_FINISH_TIMEOUT_TICKS {
            assert!(matches!(resp.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)),
                "a give awaiting finish must not resolve before the timeout");
            nav.tick_give(&mut stream, &mut gs);
        }

        // (2) Honest outcome: still UNKNOWN — the cancel does not manufacture a success or a refusal.
        assert_eq!(resp.try_recv(), Ok(eqoxide_command::CommandResult::Unconfirmed),
            "a phase-2 finish-timeout is honestly UNKNOWN even though we cancel the trade");
        assert!(nav.give_state.is_none(), "the timed-out give must clear its state");

        // (1) The trade session was ended server-side: an 8-byte OP_CancelTrade reached the wire.
        let cancels: Vec<_> = stream.sent_app_packets().into_iter()
            .filter(|(op, _)| *op == OP_CANCEL_TRADE).collect();
        assert_eq!(cancels.len(), 1,
            "the phase-2 finish-timeout must send exactly one OP_CancelTrade to end the session (#480)");
        assert_eq!(cancels[0].1.len(), 8,
            "OP_CancelTrade must carry an 8-byte CancelTrade_Struct — the server DROPS any other size");
        assert_eq!(u32::from_le_bytes(cancels[0].1[0..4].try_into().unwrap()), gs.player_id,
            "fromid must be our player id");
    }

    /// SINGLETON-IN-FLIGHT: a second awaited give while one is in flight is rejected `Refused` with no
    /// new trade started, and the FIRST give is untouched (still parked, still resolvable). Mirrors the
    /// buy discipline — OP_FinishTrade carries no per-request token, so one-at-a-time is the only
    /// unambiguous correlation.
    #[tokio::test]
    async fn a_second_awaited_give_is_rejected_in_flight_and_leaves_the_first() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs();

        // Give A parks.
        let (tx_a, resp_a) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(11, 23, tx_a);
        nav.tick_give(&mut stream, &mut gs);
        assert!(nav.give_state.is_some(), "give A must be parked");

        // Give B arrives while A is in flight → rejected in-flight, A untouched.
        let (tx_b, resp_b) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(11, 23, tx_b);
        nav.tick_give(&mut stream, &mut gs);
        match resp_b.await.unwrap() {
            eqoxide_command::CommandResult::Refused(reason) =>
                assert!(reason.contains("already in flight"), "B must be told a give is in flight, got: {reason}"),
            other => panic!("a second in-flight give must be Refused, not {other:?}"),
        }
        assert!(nav.give_state.is_some(), "give A must STILL be parked after B is rejected");

        // A still resolves normally on its own OP_FinishTrade.
        gs.trade_ack_ready = true;
        nav.tick_give(&mut stream, &mut gs); // accept → phase 2
        apply_packet(&mut gs, &AppPacket { opcode: OP_FINISH_TRADE, payload: vec![] });
        nav.note_finish_trade();
        for _ in 0..GIVE_FINISH_SETTLE_TICKS { nav.tick_give(&mut stream, &mut gs); } // #486 settle
        assert!(matches!(resp_a.await.unwrap(), eqoxide_command::CommandResult::Resolved(_)),
            "the finish must resolve the FIRST (parked) give, not the rejected second one");
    }

    /// REAPER: a zone change while an awaited give is parked fires `Unconfirmed` for the stranded
    /// Sender and clears `give_state`, so a stray OP_FinishTrade in the NEW zone can't mis-resolve it.
    /// Driven through the real `sync_zone_points` zone-change hook.
    #[tokio::test]
    async fn zone_change_reaps_a_parked_give_as_unconfirmed() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs();

        let (tx, resp) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(11, 23, tx);
        nav.tick_give(&mut stream, &mut gs);
        assert!(nav.give_state.is_some());

        gs.world.zone_name = "newzone".into();
        nav.sync_zone_points(&gs);

        assert!(nav.give_state.is_none(), "the parked give must be cleared on a zone change");
        assert_eq!(resp.await.unwrap(), eqoxide_command::CommandResult::Unconfirmed);
    }

    /// THE TWO-TIMEOUT ORDERING LANDMINE (#448): the net-side worst-case verdict time (phase 1 + phase
    /// 2 run in SEQUENCE) must be strictly LESS than the op-side await budget, so the NET verdict
    /// (Resolved/Unconfirmed) is what the caller receives, never a vaguer op-elapsed 202. This pins
    /// that relationship in the constants themselves.
    #[test]
    fn net_give_timeout_is_shorter_than_the_op_await_budget() {
        let net_ms = (GIVE_ACK_TIMEOUT_TICKS + GIVE_FINISH_TIMEOUT_TICKS) as u128 * NAV_TICK_MS;
        // Reference the real op constant (not a magic literal) so a future edit to either side is
        // caught here (#475 review nit).
        let op_ms = eqoxide_agent_plugin_host::ops::interact::GIVE_OP_TIMEOUT_SECS as u128 * 1000;
        assert!(net_ms < op_ms,
            "net worst-case verdict ({net_ms}ms) must land before the op timeout ({op_ms}ms) so the \
             net verdict wins — otherwise the caller gets a vague op-elapsed 202 instead of the real outcome");
    }

    /// MISATTRIBUTION REPRO / THE #475 HONESTY FIX. OP_FinishTrade is a 0-byte packet with no trade id,
    /// so it can only be matched to a give if gives are SERIALIZED. Pre-fix, a fire-and-forget give
    /// cleared `give_state` at accept, so a later AWAITED give could reach phase 2 and a LATE finish
    /// from the first give would resolve the SECOND caller's Sender — a fabricated `Resolved`/200. The
    /// fix holds the machine through the finish for BOTH paths: a give in flight blocks any new give.
    /// This pins that a second give is REJECTED, never entering the machine, so the late finish resolves
    /// only the ORIGINAL give. Mutation-check: revert to clear-at-accept and D is no longer rejected
    /// (it begins instead) → the `try_recv` Refused assertion goes RED.
    #[tokio::test]
    async fn a_late_finish_cannot_misattribute_to_a_second_give() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs();

        // Fire-and-forget give to NPC C (11) begins and reaches phase 2 (accept sent) — HELD in flight.
        nav.command.request_give(11, 23);
        nav.tick_give(&mut stream, &mut gs);         // begin C (phase 1)
        gs.trade_ack_ready = true;
        nav.tick_give(&mut stream, &mut gs);         // ack → accept; C now phase 2, HELD (the fix)
        assert!(nav.give_state.is_some(),
            "a fire-and-forget give must stay in flight through the finish — serialized, not cleared at accept");

        // An AWAITED give to NPC D (22) arrives while C is still in flight → REJECTED synchronously; D
        // never enters the machine, so C's finish cannot land on D.
        let (tx_d, mut resp_d) = tokio::sync::oneshot::channel();
        nav.command.request_give_await(22, 23, tx_d);
        nav.tick_give(&mut stream, &mut gs);
        match resp_d.try_recv() {
            Ok(eqoxide_command::CommandResult::Refused(_)) => {}
            other => panic!("D must be synchronously Refused while C is in flight (else C's finish \
                             misattributes to D) — got {other:?}"),
        }
        assert!(nav.give_state.is_some(), "C must STILL be the one parked give after D is rejected");

        // C's late OP_FinishTrade lands → it consumes C (silently — no await_tx), and there is no D in
        // the machine to wrongly resolve. No fabricated 200 for D.
        apply_packet(&mut gs, &AppPacket { opcode: OP_FINISH_TRADE, payload: vec![] });
        nav.note_finish_trade();
        for _ in 0..GIVE_FINISH_SETTLE_TICKS { nav.tick_give(&mut stream, &mut gs); } // #486 settle
        assert!(nav.give_state.is_none(), "C's finish must consume C's held state");
    }

    /// SINGLE-GIVE HAPPY PATH UNCHANGED (fire-and-forget): one give at a time still completes exactly —
    /// begin, ack → accept (now HELD in phase 2 rather than cleared), then OP_FinishTrade consumes it
    /// silently. The only change vs. pre-review is the STATE lifetime (extended to the finish); the
    /// wire traffic and the eventual clear are identical.
    #[tokio::test]
    async fn fire_and_forget_single_give_completes_on_finish() {
        let mut nav = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = seed_give_gs();

        nav.command.request_give(11, 23);
        nav.tick_give(&mut stream, &mut gs);         // begin (phase 1)
        assert!(nav.give_state.is_some());
        gs.trade_ack_ready = true;
        nav.tick_give(&mut stream, &mut gs);         // ack → accept; phase 2, HELD
        assert!(nav.give_state.is_some(), "a fire-and-forget give is now held through the finish");

        apply_packet(&mut gs, &AppPacket { opcode: OP_FINISH_TRADE, payload: vec![] });
        nav.note_finish_trade();
        for _ in 0..GIVE_FINISH_SETTLE_TICKS { nav.tick_give(&mut stream, &mut gs); } // #486 settle
        assert!(nav.give_state.is_none(), "the finish clears the completed give — the machine is free again");
    }

    /// #1109 — THE CLIENT DOES NOT CHOOSE WHOM TO FIGHT.
    ///
    /// The removed `drive_auto_target` re-picked a target every tick while auto-attack was on,
    /// ranking `a mob attacking us > the current target > nearest "a_"/"an_" trash`, and it
    /// announced nothing when it swapped. The live failure: a level-1 Iksar necro in Field of Bone
    /// targeted `a_decaying_skeleton005` (id 238) via `/v1/combat/target/name`, turned auto-attack
    /// on, and the client immediately retargeted `a_decaying_skeleton014` (id 275) because 275 had
    /// aggroed during the walk over. Every swing landed on 275, 238 sat at 100% HP throughout, and
    /// the character died to the mob it had never asked to fight.
    ///
    /// This drives the REAL `tick`, in the exact configuration that used to flip the target — the
    /// requested target alive/reachable and a DIFFERENT mob in `recent_attackers`, which was the
    /// top-priority branch — and pins that the target is still the one that was asked for.
    ///
    /// MUTATION CHECK: restore any auto-retarget that outranks the current target (e.g. re-add the
    /// attacker branch) → RED here, because 275 is the attacker and 238 is what was requested.
    #[tokio::test]
    async fn the_client_never_retargets_for_the_agent_1109() {
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let group: eqoxide_ipc::GroupShared =
            std::sync::Arc::new(std::sync::Mutex::new(eqoxide_ipc::GroupSnapshot::default()));
        let mut nav = test_action_loop(group);

        let mut gs = GameState::new();
        gs.player_id = 371;
        gs.player_x = 0.0;
        gs.player_y = 0.0;
        gs.player_z = 0.0;
        gs.cur_hp = 29;
        gs.max_hp = 29;
        for (id, name, x) in [(238u32, "a_decaying_skeleton005", 10.0f32),
                              (275u32, "a_decaying_skeleton014", 30.0f32)] {
            gs.upsert_entity(eqoxide_core::game_state::Entity {
                walkspeed: 0.0,
                spawn_id: id, name: name.into(), level: 4, is_npc: true,
                x, y: 0.0, z: 0.0, hp_pct: 100.0, cur_hp: 60, max_hp: 60, race: "SKE".into(), race_id: 0,
                heading: 0.0, dead: false, equipment: [0; 9], equipment_tint: [[0; 3]; 9],
                gender: 0, helm: 0, showhelm: 0, face: 0, hairstyle: 0, haircolor: 0,
                beard_color: 0, beard: 0, eye_color1: 0, eye_color2: 0,
                pose: eqoxide_core::game_state::Pose::Standing, gait: None, is_boat: false,
                flymode: 0, npc_tint_index: 0, motion: eqoxide_core::entity_motion::EntityMotion::default(), untargetable: false,
            });
        }

        // What the agent asked for, exactly as `drain_target` applies it.
        gs.set_target(238);
        // …and the add that used to steal it: alive, reachable, and swinging at us right now.
        gs.recent_attackers.insert(275, Instant::now());
        nav.auto_attack = true;

        for _ in 0..3 {
            nav.last_tick = Instant::now() - Duration::from_millis(NAV_TICK_MS as u64 * 4);
            nav.tick(&mut stream, &mut gs);
            assert_eq!(gs.target_id, Some(238),
                "the client must swing at the spawn the agent targeted, never re-pick one itself");
        }
        assert_eq!(gs.target_name.as_deref(), Some("a_decaying_skeleton005"),
            "the target's derived fields must describe the requested spawn too");
    }

    /// #1109 — the `ATTACKER_TTL` prune must survive the driver that used to host it.
    ///
    /// The `retain` lived inside `drive_auto_target`, so it only ran while auto-attack was ON and
    /// only on ticks that cleared the dead-player guard and the 150 ms gate. Its consumers are not
    /// so conditional: `apply_combat_damage` fires the `combat`/`attacked` event only for an id NOT
    /// already in the map, so an entry that never expires means a mob that stops and later resumes
    /// attacking never re-announces itself to the agent. The prune now runs unconditionally.
    ///
    /// MUTATION CHECK: gate the `retain` behind `if self.auto_attack` → RED (auto-attack is off
    /// here); move it back below the 150 ms gate → RED (the first tick is not gated open); move it
    /// below the dead-player guard → RED (the third case below is a corpse, and that guard
    /// `return`s). All three placements the prune must clear are pinned, not just the two the
    /// 150 ms gate covers.
    #[tokio::test]
    async fn stale_attackers_expire_with_auto_attack_off_1109() {
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let group: eqoxide_ipc::GroupShared =
            std::sync::Arc::new(std::sync::Mutex::new(eqoxide_ipc::GroupSnapshot::default()));
        let mut nav = test_action_loop(group);

        let mut gs = GameState::new();
        gs.player_id = 371;
        gs.cur_hp = 29;
        gs.max_hp = 29;
        gs.recent_attackers.insert(7, Instant::now() - (ATTACKER_TTL + Duration::from_secs(1)));
        gs.recent_attackers.insert(8, Instant::now());
        nav.auto_attack = false;

        nav.tick(&mut stream, &mut gs);

        assert!(!gs.recent_attackers.contains_key(&7),
            "an attacker past ATTACKER_TTL must expire even with auto-attack off, or the \
             `attacked` event can never fire again for that spawn");
        assert!(gs.recent_attackers.contains_key(&8), "a fresh attacker must survive the prune");

        // …and a DEAD player still prunes. `nav_halt_if_dead` `return`s out of `tick`, so this
        // pins that the prune sits ABOVE that guard too — not merely above the 150 ms gate.
        // Being slain is exactly when stale attackers pile up, and the map outlives the corpse.
        let mut dead_gs = GameState::new();
        dead_gs.player_id = 371;
        dead_gs.cur_hp = 0;
        dead_gs.max_hp = 29;
        dead_gs.player_dead = true;
        dead_gs.recent_attackers.insert(9, Instant::now() - (ATTACKER_TTL + Duration::from_secs(1)));
        assert!(dead_gs.is_player_dead(), "premise: the dead-player guard must actually fire here");

        nav.last_tick = Instant::now() - Duration::from_millis(NAV_TICK_MS as u64 * 4);
        nav.tick(&mut stream, &mut dead_gs);

        assert!(!dead_gs.recent_attackers.contains_key(&9),
            "the prune must run above the dead-player guard — a corpse's stale attackers still \
             expire, or they survive the death and poison the next `attacked` event");
    }

    #[test]
    fn sync_group_publishes_own_and_other_member_hp_pct() {
        use eqoxide_core::game_state::{Entity, GroupMember};
        let mut gs = GameState::new();
        gs.player_name = "Aldric".into();
        gs.hp_pct = 88.0;
        gs.group_leader = "Aldric".into();
        gs.group_members = vec![
            GroupMember { name: "Aldric".into(), is_leader: true, level: 10, ..Default::default() },
            GroupMember { name: "Sariel".into(), level: 8, ..Default::default() },
        ];
        gs.upsert_entity(Entity {
            walkspeed: 0.0,
            spawn_id: 99, name: "Sariel".into(), level: 8, is_npc: false,
            x: 0.0, y: 0.0, z: 0.0, hp_pct: 42.0, cur_hp: 42, max_hp: 100, race: "HUM".into(), race_id: 0,
            heading: 0.0, dead: false, equipment: [0; 9], equipment_tint: [[0; 3]; 9],
            gender: 0, helm: 0, showhelm: 0, face: 0, hairstyle: 0, haircolor: 0, beard_color: 0, beard: 0, eye_color1: 0, eye_color2: 0, pose: eqoxide_core::game_state::Pose::Standing, gait: None, is_boat: false, flymode: 0, npc_tint_index: 0, motion: eqoxide_core::entity_motion::EntityMotion::default(), untargetable: false,
        });

        let group: eqoxide_ipc::GroupShared = std::sync::Arc::new(std::sync::Mutex::new(eqoxide_ipc::GroupSnapshot::default()));
        let nav = test_action_loop(group.clone());
        nav.sync_group(&gs);

        let snap = group.lock().unwrap();
        assert_eq!(snap.leader, "Aldric");
        assert!(snap.you_are_leader);
        let aldric = snap.members.iter().find(|m| m.name == "Aldric").unwrap();
        assert_eq!(aldric.hp_pct, 88.0); // own HP comes from gs.hp_pct, not gs.world.entities
        let sariel = snap.members.iter().find(|m| m.name == "Sariel").unwrap();
        assert_eq!(sariel.hp_pct, 42.0); // other member's HP comes from the matching Entity
    }

    #[test]
    fn build_movement_history_layout() {
        // EQEmu UpdateMovementEntry is a packed 17-byte struct: Y@0, X@4, Z@8, type@12, ts@13.
        // Must be >= sizeof(UpdateMovementEntry) or the server debug-logs + ignores it (#105).
        let p = build_movement_history(10.0, -20.0, 3.5);
        assert_eq!(p.len(), 17, "UpdateMovementEntry is 17 packed bytes");
        assert_eq!(&p[0..4], &(-20.0f32).to_le_bytes(), "Y field @0 = server north");
        assert_eq!(&p[4..8], &(10.0f32).to_le_bytes(), "X field @4 = server east");
        // Z crosses the datum boundary: the caller passes FOOT (3.5), the wire carries the
        // model-origin datum = foot + WIRE_Z_OFFSET (#522).
        assert_eq!(&p[8..12], &(3.5f32 + eqoxide_core::coord::WIRE_Z_OFFSET).to_le_bytes(),
            "Z field @8 = foot + WIRE_Z_OFFSET (wire datum)");
        assert_eq!(p[12], 1, "type = Collision (benign; skips teleport/zoneline cheat checks)");
    }

    // ── #347 review round 1, finding B2: the client's own mirror must be PUBLISHED ──────────────
    //
    // `sync_inventory` is called from the packet loop (`gameplay.rs`), never from `tick()`. Every
    // local mirror edit in this file therefore used to leave the published inventory describing the
    // layout as it was BEFORE our own move, until the next inbound packet happened to arrive. #347
    // step 1 turned that published snapshot into a door check (`404 no item in slot N`), so the
    // staleness stopped being cosmetic and became a confident falsehood about a valid request.
    //
    // The seam: these tests assert on `inventory_slots.inventory`, which is *exactly* the slot the
    // op door checks read (`s.inventory_slots.inventory` in `inventory.rs` / `combat.rs` /
    // `interact.rs` / `merchant.rs`). The other half of the link — that a request whose source slot
    // is absent from that slot is refused 404, and one whose source slot is present is accepted —
    // is pinned by `eqoxide-agent-plugin-host`'s own `move_from_an_empty_slot_is_404_and_queues_nothing` and
    // `move_from_an_occupied_slot_is_200_and_queues_it`. Neither crate can host both halves:
    // `test_stream` is `pub(crate)` here, so the app crate's integration tests cannot drive a real
    // drain.

    fn inv_item(slot: i32, item_id: u32) -> eqoxide_core::game_state::InvItem {
        eqoxide_core::game_state::InvItem {
            slot, item_id, name: "Bone Chips".into(), charges: 1, ..Default::default()
        }
    }

    /// Slots present in the PUBLISHED inventory (the one `/v1/inventory` and every #347 door check
    /// read), sorted.
    fn published_slots(al: &ActionLoop) -> Vec<i32> {
        let mut v: Vec<i32> = al.inventory_slots.inventory.lock().unwrap().iter().map(|i| i.slot).collect();
        v.sort_unstable();
        v
    }

    /// **B2, the core.** Drive the REAL `/v1/inventory/move` path — `request_inventory_move` into the
    /// real command slot, then the real `drain_move_item` — and assert the PUBLISHED inventory agrees
    /// with `gs` the moment the drain returns, with no inbound packet and no `sync_inventory` call in
    /// between. Before the fix the published slot list was still `[23]` here while `gs` said `[30]`:
    /// a follow-up `/v1/combat/scribe from=30` would have been refused `404 no item in slot 30` for
    /// an item that is there, and `from=23` accepted for an item that is not.
    ///
    /// **Mutation check:** replace `self.mirror_move_item(gs, ..)` in `drain_move_item` with the old
    /// `gs.move_item(..)` → this goes RED on the published list (`[23]` vs `[30]`) while the `gs`
    /// assertion below still passes, which is precisely the divergence the reviewer described.
    #[tokio::test]
    async fn a_drained_move_republishes_the_inventory_before_any_inbound_packet() {
        let mut al = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = GameState::new();
        gs.inventory.push(inv_item(23, 13073));
        al.sync_inventory(&gs); // the last publish an inbound packet would have done
        assert_eq!(published_slots(&al), vec![23]);

        assert!(al.command.request_inventory_move(23, 30), "the slot must start free");
        al.drain_move_item(&mut stream, &mut gs);

        assert_eq!(gs.inventory.iter().map(|i| i.slot).collect::<Vec<_>>(), vec![30],
            "the loop's own view moved the item");
        assert_eq!(published_slots(&al), vec![30],
            "the PUBLISHED inventory — the one every #347 door check reads — must agree with `gs` \
             the moment the drain returns, with no inbound packet to trigger sync_inventory");
    }

    /// The same promise for the deletion half: the RoF2 server consumes the scribed scroll off the
    /// cursor and sends nothing back, so the loop deletes it locally. An unpublished delete leaves a
    /// phantom item in the door check's view — the mirror-image lie, a `200` for a move of something
    /// that is gone.
    #[tokio::test]
    async fn a_mirrored_delete_republishes_the_inventory_too() {
        let al = new_loop();
        let mut gs = GameState::new();
        gs.inventory.push(inv_item(SLOT_CURSOR as i32, 13073));
        gs.inventory.push(inv_item(23, 1001));
        al.sync_inventory(&gs);
        assert_eq!(published_slots(&al), vec![23, SLOT_CURSOR as i32]);

        al.mirror_remove_item(&mut gs, SLOT_CURSOR as i32);

        assert_eq!(published_slots(&al), vec![23],
            "the consumed scroll must leave the PUBLISHED inventory immediately, not at the next \
             inbound packet");
    }

    /// Destroy of a 3-unit stack in a general slot: one OP_MoveItem to the cursor, then one
    /// OP_DeleteItem (cursor slot) per unit, and the item leaves the published inventory.
    #[tokio::test]
    async fn drain_destroy_moves_to_cursor_then_deletes_one_packet_per_unit() {
        let mut al = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = GameState::new();
        let mut it = inv_item(24, 13073);
        it.charges = 3;
        gs.inventory.push(it);
        al.sync_inventory(&gs);

        assert!(al.command.request_inventory_destroy(24));
        al.drain_destroy_item(&mut stream, &mut gs);

        let sent = stream.sent_app_packets();
        let ops: Vec<u16> = sent.iter().map(|(op, _)| *op).collect();
        assert_eq!(ops, vec![OP_MOVE_ITEM, OP_DELETE_ITEM, OP_DELETE_ITEM, OP_DELETE_ITEM]);
        assert_eq!(sent[1].1, build_delete_item(SLOT_CURSOR).to_vec());
        assert!(gs.inventory.is_empty());
        assert!(published_slots(&al).is_empty(), "the destroyed item must leave the published inventory");
    }

    /// An item already on the cursor is destroyed with no OP_MoveItem.
    #[tokio::test]
    async fn drain_destroy_from_the_cursor_sends_no_move() {
        let mut al = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = GameState::new();
        gs.inventory.push(inv_item(SLOT_CURSOR as i32, 13073));
        assert!(al.command.request_inventory_destroy(SLOT_CURSOR));
        al.drain_destroy_item(&mut stream, &mut gs);
        let ops: Vec<u16> = stream.sent_app_packets().iter().map(|(op, _)| *op).collect();
        assert_eq!(ops, vec![OP_DELETE_ITEM]);
    }

    /// Consume sends exactly one OP_Consume with the right type, and mirrors nothing locally.
    #[tokio::test]
    async fn drain_consume_sends_op_consume_with_the_item_type() {
        let mut al = new_loop();
        let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
        let mut gs = GameState::new();
        let mut it = inv_item(25, 9001);
        it.item_type = eqoxide_core::game_state::ITEM_TYPE_DRINK;
        gs.inventory.push(it);
        assert!(al.command.request_inventory_consume(25));
        al.drain_consume_item(&mut stream, &mut gs);
        let sent = stream.sent_app_packets();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, OP_CONSUME);
        assert_eq!(sent[0].1, build_consume(25, CONSUME_TYPE_DRINK).to_vec());
        assert_eq!(gs.inventory.len(), 1, "the server's echo, not the drain, removes the unit");
    }

    /// A destroy or consume whose item vanished (or was never food) between dispatch and drain is
    /// refused with a reason in the action record and sends nothing.
    #[tokio::test]
    async fn drain_destroy_and_consume_refuse_a_stale_precondition() {
        for case in 0..3 {
            let mut nav = new_loop();
            let (mut stream, _rx) = crate::transport::test_stream(0, 0).await;
            let mut gs = GameState::new();
            if case == 1 {
                gs.inventory.push(inv_item(23, 1)); // not food
            }
            if case == 2 {
                gs.inventory.push(inv_item(23, 1));
                gs.inventory.push(inv_item(SLOT_CURSOR as i32, 2)); // busy cursor
            }
            let tracker = nav.command.actions();
            let context = tracker.begin("stale");
            assert!(context.scope(async {
                if case == 0 { nav.command.request_inventory_destroy(23) }
                else if case == 1 { nav.command.request_inventory_consume(23) }
                else { nav.command.request_inventory_destroy(23) }
            }).await);
            {
                let _scope = tracker.drain_scope();
                if case == 1 { nav.drain_consume_item(&mut stream, &mut gs) }
                else { nav.drain_destroy_item(&mut stream, &mut gs) }
            }
            let events = tracker.take_events();
            assert_eq!(events.len(), 1, "case {case}");
            assert_eq!(events[0].result, "refused", "case {case}");
            assert!(stream.sent_app_packets().is_empty(), "case {case}");
        }
    }

    /// Every raw local-mirror edit in `src`, as `(line, enclosing fn)`.
    ///
    /// **Round-2 review, R2-1 corollary.** The first cut matched a single PHYSICAL line, so
    /// `gs\n    .inventory\n    .retain(..)` evaded it — the identical hole the op caller guard
    /// had, inherited from the same copy-a-grep-into-a-test habit. Continuation lines that begin
    /// with `.` are joined onto their statement and spaces touching a `.` are dropped, so a wrapped
    /// method chain is byte-identical to its one-line spelling. (`eqoxide-agent-plugin-host`'s
    /// `no_silent_overwrite_guard` does the full normalising version — comments, string literals,
    /// the lot; this file only needs the method-chain case, and says so rather than implying it is
    /// the same strength.)
    fn raw_mirror_edits(src: &str) -> Vec<(usize, String)> {
        // Split so this scanner's own source is not itself a match (the first cut of this guard
        // flagged its own needle line).
        let move_needle   = concat!("gs.", "move_item(");
        let retain_needle = concat!("gs.", "inventory.retain(");

        // Blank string literals, then cut a trailing `//` comment, then drop spaces touching a `.`.
        // Blanking is not decoration: without it this scanner reads its OWN table-test snippets as
        // code and reports three offenders in the test that exists to pin it — the same
        // flagged-itself failure the first cut of this guard hit, one level up.
        let sanitize = |s: &str| -> String {
            let mut out = String::new();
            let mut chars = s.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '"' {
                    out.push('"');
                    while let Some(d) = chars.next() {
                        if d == '\\' { chars.next(); continue; }
                        if d == '"' { out.push('"'); break; }
                    }
                    continue;
                }
                if c == '/' && chars.peek() == Some(&'/') { break; }
                out.push(c);
            }
            let mut squeezed = String::new();
            let bytes: Vec<char> = out.chars().collect();
            for (i, &c) in bytes.iter().enumerate() {
                if c == ' ' {
                    let prev = squeezed.chars().last();
                    let next = bytes.get(i + 1).copied();
                    if prev == Some('.') || next == Some('.') { continue; }
                }
                squeezed.push(c);
            }
            squeezed
        };

        // Join `.`-continuations onto the statement they belong to, keeping its FIRST line number.
        let mut logical: Vec<(usize, String)> = Vec::new();
        for (n, line) in src.lines().enumerate() {
            let t = line.trim();
            if t.starts_with('.') && !t.starts_with("..") {
                if let Some(last) = logical.last_mut() { last.1.push_str(t); continue; }
            }
            logical.push((n + 1, line.to_string()));
        }

        let mut current_fn = String::new();
        let mut hits = Vec::new();
        for (n, line) in logical {
            let t = line.trim_start();
            if let Some(rest) = t.strip_prefix("fn ").or_else(|| t.strip_prefix("pub fn "))
                .or_else(|| t.strip_prefix("pub(crate) fn ")) {
                current_fn = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            }
            let squeezed = sanitize(&line);
            if !(squeezed.contains(move_needle) || squeezed.contains(retain_needle)) { continue; }
            hits.push((n, current_fn.clone()));
        }
        hits
    }

    /// R2-1 corollary, pinned: the wrapped spelling must be found. Without this, the joiner could be
    /// deleted and every mirror-edit guarantee below would silently weaken back to a line grep.
    #[test]
    fn the_mirror_edit_scanner_sees_a_wrapped_method_chain() {
        let one_line = "fn f() {\n    gs.inventory.retain(|i| i.slot != slot);\n}";
        let wrapped  = "fn f() {\n    gs\n        .inventory\n        .retain(|i| i.slot != slot);\n}";
        let spaced   = "fn f() {\n    gs . inventory . retain(|i| i.slot != slot);\n}";
        let prose    = "fn f() {\n    // gs.inventory.retain(..) is the shape\n}";
        for (label, src) in [("one line", one_line), ("wrapped", wrapped), ("spaced", spaced)] {
            let hits = raw_mirror_edits(src);
            assert_eq!(hits.len(), 1, "{label}: expected one mirror edit, got {hits:?}");
            assert_eq!(hits[0].1, "f", "{label}: wrong enclosing fn");
        }
        assert!(raw_mirror_edits(prose).is_empty(), "a comment is not a mirror edit");

        // The blanking half, pinned for the same reason: these are what this test's own snippets
        // look like to the scanner, and a regression here makes the guard flag itself rather than
        // the code it protects.
        let in_string = "fn f() {\n    let s = \"gs.inventory.retain(x)\";\n}";
        assert!(raw_mirror_edits(in_string).is_empty(), "a string literal is not a mirror edit");
        let trailing = "fn f() {\n    let x = 1; // gs.inventory.retain(x)\n}";
        assert!(raw_mirror_edits(trailing).is_empty(), "a trailing comment is not a mirror edit");
    }

    /// A guard, not a substitute for the two behaviour tests above: it catches the *sixth* mirror
    /// edit someone adds next year, which no existing test would cover. It is deliberately narrow —
    /// it only knows about this one file and these two mutating call shapes.
    #[test]
    fn every_local_inventory_mirror_edit_in_this_file_goes_through_a_republishing_helper() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/action_loop.rs");
        let text = std::fs::read_to_string(&path).unwrap();
        const ALLOWED: [&str; 2] = ["mirror_move_item", "mirror_remove_item"];

        let mut offenders: Vec<String> = Vec::new();
        let mut allowed_hits = 0usize;
        for (line, enclosing) in raw_mirror_edits(&text) {
            if ALLOWED.contains(&enclosing.as_str()) { allowed_hits += 1; continue; }
            offenders.push(format!("action_loop.rs:{line}: in `{enclosing}`"));
        }

        assert!(
            offenders.is_empty(),
            "these edit the local inventory mirror without republishing it, so every #347 door \
             check keeps answering from the pre-edit snapshot until the next inbound packet — use \
             `self.mirror_move_item(..)` / `self.mirror_remove_item(..)`:\n  {}",
            offenders.join("\n  ")
        );
        // Anti-vacuity: the scanner must actually be finding the two helpers' own edits. If a
        // rename made this zero, `offenders.is_empty()` would pass for the wrong reason.
        assert_eq!(allowed_hits, 2,
            "expected exactly the two republishing helpers' own mirror edits, found {allowed_hits}");
    }

}
