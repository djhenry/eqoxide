//! Single source of truth for applying EQ server packets to GameState.
//!
//! Called from both the login phase (to keep entity positions current) and the
//! render loop (to update the scene).  No I/O or logging here — just pure state
//! mutation.

use crate::protocol::*;
use crate::transport::AppPacket;
use crate::wire::WireReader;
use eqoxide_core::game_state::{GameState, Entity, Gait, Pose, ServerAck, ZonePoint};

/// Apply one EQ server packet to `gs`.
pub fn apply_packet(gs: &mut GameState, packet: &AppPacket) {
    let p = &packet.payload;
    match packet.opcode {
        OP_NEW_SPAWN            => apply_new_spawn(gs, p),
        OP_DELETE_SPAWN         => apply_delete_spawn(gs, p),
        OP_CLIENT_UPDATE        => apply_position_update(gs, p),
        OP_HP_UPDATE            => apply_hp_update(gs, p),
        OP_MOB_HEALTH           => apply_mob_health(gs, p),
        OP_MOVE_ITEM            => apply_move_item(gs, p),  // real 28-byte inbound only now; see fn doc
        OP_NEW_ZONE             => apply_new_zone(gs, p),
        OP_ZONE_SPAWNS          => apply_zone_spawns(gs, p),
        OP_ZONE_ENTRY           => apply_zone_entry(gs, p),
        OP_WEATHER              => apply_weather(gs, p),
        OP_PLAYER_PROFILE       => apply_player_profile(gs, p),
        OP_DEATH                => apply_death(gs, p),
        OP_EXP_UPDATE           => apply_exp_update(gs, p),
        OP_LEVEL_UPDATE         => apply_level_update(gs, p),
        OP_CHANNEL_MESSAGE      => apply_channel_message(gs, p),
        OP_SET_CHAT_SERVER      => apply_set_chat_server(gs, p),
        OP_SPECIAL_MESG         => apply_special_message(gs, p),
        OP_FORMATTED_MESSAGE    => apply_formatted_message(gs, p),
        OP_SIMPLE_MESSAGE       => apply_simple_message(gs, p),
        OP_EMOTE                => apply_emote(gs, p),
        OP_CONSIDER             => apply_consider(gs, p),
        OP_TARGET_COMMAND       => apply_target_command(gs, p),
        OP_SPAWN_APPEARANCE     => apply_spawn_appearance(gs, p),
        OP_BUFF                 => apply_buff(gs, p),
        OP_BUFF_CREATE          => apply_buff_create(gs, p),
        OP_SEND_ZONE_POINTS           => apply_zone_points(gs, p),
        OP_SPAWN_DOOR           => apply_spawn_doors(gs, p),
        OP_MOVE_DOOR            => apply_move_door(gs, p),
        OP_REQUEST_CLIENT_ZONE_CHANGE => {
            // The actual response (OP_ZONE_CHANGE with the server's real zone_id, or a same-zone
            // teleport) is sent by the gameplay.rs handler for this opcode. Here we only surface it
            // in the message log. (Previously set gs.pending_server_zone, which the net thread
            // re-answered with a zoneID=0 packet → misroute; removed for #235.)
            if p.len() >= 4 {
                let zone_id = u16::from_le_bytes([p[0], p[1]]);
                let instance_id = u16::from_le_bytes([p[2], p[3]]);
                tracing::info!("EQ: OP_REQUEST_CLIENT_ZONE_CHANGE → zone_id={zone_id} instance={instance_id} ({} bytes)", p.len());
            } else {
                tracing::info!("EQ: OP_REQUEST_CLIENT_ZONE_CHANGE ({} bytes)", p.len());
            }
            gs.log_msg("zone", "Zone change requested by server");
        }
        OP_ZONE_PLAYER_TO_BIND  => apply_bind_respawn(gs, p),
        OP_DAMAGE               => apply_combat_damage(gs, p),
        OP_MONEY_ON_CORPSE      => apply_money_on_corpse(gs, p),
        OP_LOOT_COMPLETE        => apply_loot_complete(gs),
        OP_MONEY_UPDATE         => apply_money_update(gs, p),
        OP_WEAR_CHANGE          => apply_wear_change(gs, p),
        OP_TASK_DESCRIPTION     => apply_task_description(gs, p),
        OP_TASK_ACTIVITY        => apply_task_activity(gs, p),
        OP_COMPLETED_TASKS      => apply_completed_tasks(gs, p),
        OP_TASK_SELECT_WINDOW   => apply_task_select_window(gs, p),
        OP_GM_TRAINING          => apply_gm_training(gs, p),
        OP_SKILL_UPDATE         => apply_skill_update(gs, p),
        OP_GROUP_UPDATE_B       => apply_group_update_b(gs, p),
        OP_GROUP_UPDATE         => apply_group_join(gs, p),
        OP_RAID_UPDATE          => apply_raid_update(gs, p),
        OP_GROUP_DISBAND_YOU    => apply_group_disband_you(gs, p),
        OP_GROUP_DISBAND_OTHER  => apply_group_disband_other(gs, p),
        OP_GROUP_LEADER_CHANGE  => apply_group_leader_change(gs, p),
        OP_GROUP_INVITE         => apply_group_invite(gs, p),
        OP_REZZ_REQUEST         => apply_rez_request(gs, p),
        OP_SEND_CHAR_INFO       => gs.characters = parse_char_list(p),
        OP_INSPECT_ANSWER       => apply_inspect_answer(gs, p),
        OP_GROUND_SPAWN         => apply_ground_spawn(gs, p),
        OP_CLICK_OBJECT         => apply_click_object(gs, p),
        OP_CONSENT_RESPONSE     => apply_consent_response(gs, p),
        OP_REQUEST_DUEL         => apply_duel_request(gs, p),
        OP_DUEL_ACCEPT          => apply_duel_accept(gs, p),
        OP_BIND_WOUND           => apply_bind_wound(gs, p),
        OP_ASSIST               => apply_assist_reply(gs, p),
        OP_RANDOM_REPLY         => apply_random_reply(gs, p),
        OP_TRADESKILL_COMBINE   => gs.push_event("tradeskill", "combine_done", "", false,
            "the server finished the combine; see observe.inventory and observe.messages for the result"),
        OP_GROUP_ACKNOWLEDGE    => apply_group_acknowledge(gs, p),
        OP_CHAR_INVENTORY       => apply_char_inventory(gs, p),
        OP_ITEM_PACKET          => apply_item_packet(gs, p),
        OP_DELETE_ITEM | OP_DELETE_CHARGE => apply_delete_item(gs, p),
        OP_SHOP_REQUEST         => apply_shop_request(gs, p),
        OP_SHOP_PLAYER_BUY      => apply_shop_player_buy(gs, p),
        OP_SHOP_PLAYER_SELL     => apply_shop_player_sell(gs, p),
        OP_SHOP_END_CONFIRM     => apply_shop_end_confirm(gs, p),
        OP_SHOP_END             => {
            // NOT the NPC-merchant refusal/close signal — that's OP_ShopEndConfirm, above. Inbound
            // OP_ShopEnd only arrives from the PLAYER-TRADER (bazaar) path: TraderEndTrader() when a
            // trader we're shopping at shuts down (eqemu:zone/trading.cpp@7ab909ee4:926) and CancelTraderTradeWindow()
            // (:3872). eqoxide doesn't drive trader shops today, so this is effectively unreachable —
            // but if it ever does arrive, dropping the stale session is the right move. No message: a
            // trader closing their shop is not a refused purchase, and claiming otherwise would lie.
            gs.merchant_open = None;
            gs.merchant_items.clear();
            tracing::info!("EQ: player-trader session ended (OP_ShopEnd)");
        }
        OP_TRADE_REQUEST_ACK    => {
            // Server acknowledged our OP_TradeRequest — the trade session now exists. The give
            // state machine (action_loop.rs) waits on this before moving the item into the NPC slot.
            gs.trade_ack_ready = true;
            tracing::info!("EQ: OP_TradeRequestAck — trade session open");
        }
        OP_FINISH_TRADE         => {
            // Server finalized the trade SESSION (0-byte packet). This does NOT prove the NPC accepted
            // the item (#486): a rejected / out-of-range turn-in ALSO sends OP_FinishTrade and then
            // RETURNS the item to the cursor via a SEPARATE OP_ItemPacket sent STRICTLY AFTER this
            // (EQEmu eqemu:zone/client_packet.cpp@ca704c7f8:15488). The awaited-give verdict is therefore VERIFIED
            // downstream (action_loop `note_finish_trade` → deferred verify-transfer in `tick_give`),
            // not decided here. We still clear our mirrored trade slots: the server consumed any KEPT
            // items via m_inv.PopItem (zone/trading.cpp) with no per-item packet, and any RETURNED item
            // arrives as its own cursor OP_ItemPacket, so clearing the trade slots is correct either way.
            gs.clear_trade_slots();
            gs.log_msg("trade", "Trade session ended");
            tracing::info!("EQ: give: OP_FinishTrade (trade session ended — acceptance verified downstream)");
        }
        OP_ANIMATION            => apply_animation(gs, p),
        OP_BEGIN_CAST           => apply_begin_cast(gs, p),
        OP_MANA_CHANGE          => apply_mana_change(gs, p),
        OP_ENDURANCE_UPDATE     => apply_endurance_update(gs, p),
        OP_MEMORIZE_SPELL       => apply_memorize_spell(gs, p),
        OP_DELETE_SPELL         => apply_delete_spell(gs, p),
        OP_SWAP_SPELL           => apply_swap_spell(gs, p),
        OP_INTERRUPT_CAST       => apply_interrupt_cast(gs, p),
        OP_READ_BOOK            => apply_read_book(gs, p),
        OP_GUILD_LIST           => apply_guild_list(gs, p),
        OP_GUILD_MEMBER_LIST    => apply_guild_member_list(gs, p),
        OP_GUILD_MEMBER_UPDATE  => apply_guild_member_update(gs, p),
        OP_GUILD_INVITE         => apply_guild_invite(gs, p),
        OP_WHO_ALL_RESPONSE     => apply_who_all(gs, p),
        OP_TIME_OF_DAY          => apply_time_of_day(gs, p),
        _                       => {}
    }
}

/// OP_ReadBook (reply) — the server returns a book/note's text in the same 8216-byte struct we sent
/// (#288). Store the readable text so the observer API can surface it. The trailing empty
/// OP_FinishWindow the server also sends is a no-op for us (not dispatched).
fn apply_read_book(gs: &mut GameState, p: &[u8]) {
    if let Some(text) = crate::protocol::parse_read_book_reply(p) {
        gs.log_msg("book", &text);
        gs.last_book_text = Some(text);
    }
}

/// OP_TimeOfDay (0x5070) — the server's world clock (eqoxide#561). Sent once during zone-entry and
/// again on any GM/quest world-time change; carries no epoch, so we snap the clock to the received
/// value and extrapolate locally (see `eqoxide_core::sky::EqClock`). A short/invalid packet is
/// dropped rather than moving the clock to a bogus time (honesty: never a faked value).
fn apply_time_of_day(gs: &mut GameState, p: &[u8]) {
    if let Some(clock) = eqoxide_core::sky::EqClock::from_wire(p) {
        gs.world.eq_clock = Some(clock);
    }
}

/// OP_Weather (0x661e) — the server's authoritative weather for this zone (eqoxide#542). Sent once
/// during the zone-in handshake and again whenever weather changes mid-zone (the GM `#weather`
/// command, or the zone's own weather engine). We decode the precipitation type + intensity into
/// `WorldState.weather`; the renderer draws a rain/snow particle field scaled by intensity, nothing
/// when clear. A short/invalid packet is dropped rather than snapping the sky to a fabricated storm
/// (honesty: reflect the REAL server weather or keep the last known state).
///
/// `gs.world.zone_changed = false` is preserved from the previous inline handler: OP_Weather also
/// marks the end of the zone-in packet burst here, and other code keys off that reset — decoding
/// weather must not drop it.
fn apply_weather(gs: &mut GameState, p: &[u8]) {
    gs.world.zone_changed = false;
    if let Some(weather) = eqoxide_core::weather::WeatherState::from_wire(p) {
        gs.world.weather = weather;
    }
}

/// OP_Animation — a spawn performs a one-shot animation.
/// RoF2 Animation_Struct (rof2_structs.h):
///   /*00*/ uint16 spawnid
///   /*02*/ uint8  action   ← byte 2
///   /*03*/ uint8  speed    ← byte 3
/// We record COMBAT swings (action 1..=9: kick/pierce/slash/weapon/hand-to-hand) keyed
/// by spawn_id (the player's own swings arrive under gs.player_id); the renderer plays clip
/// C0{action} for a short window then reverts. Non-combat anim codes are ignored.
fn apply_animation(gs: &mut GameState, p: &[u8]) {
    if p.len() < 4 { return; }
    let spawnid = u16::from_le_bytes([p[0], p[1]]) as u32;
    let action  = p[2];   // RoF2: action at byte 2 (was p[3]=speed — off-by-one)
    if (1..=9).contains(&action) {
        gs.combat_anims.insert(spawnid, (action, std::time::Instant::now()));
    }
    raise_animation_sound(gs, spawnid, action);
}

/// The swing, shot or cast sound of a spawn playing server animation `code` (#226).
fn raise_animation_sound(gs: &mut GameState, id: u32, code: u8) {
    use eqoxide_core::creature_sound::{animation_has_sound, CreatureSound};
    if !animation_has_sound(code) { return; }
    let local = id != 0 && id == gs.player_id;
    let (race, female, equipment) = if local {
        (gs.player_race_id, gs.player_gender == 1, gs.player_equipment)
    } else {
        match gs.world.entities.get(&id) {
            Some(e) if !e.dead => (e.race_id, e.gender == 1, e.equipment),
            _ => return,
        }
    };
    let at = gs.spawn_pos(id);
    let kind = CreatureSound::Animation { code, primary: equipment[7], secondary: equipment[8], local };
    gs.push_creature_sound(race, female, kind, at);
}

// ── Native Task-system quest log (OP_TaskDescription / OP_TaskActivity / OP_CompletedTasks) ──────
// These are variable-length, packed (no struct padding) wire records with embedded null-terminated
// strings. See docs/protocol-notes.md.
//
// Provenance is PER OPCODE — do not generalise one bullet to another:
//   * OP_TaskActivity   — re-derived for RoF2 from the send path: `TaskManager::SendTaskActivity*`
//     (`eqemu:zone/task_manager.cpp@491b1edd1:972-1014`) delegating to `ActivityInformation::SerializeObjective`
//     (`eqemu:common/tasks.h@491b1edd1:141-189`). See `parse_task_activity` below.
//   * OP_CompletedTasks — re-derived from `eqemu:zone/task_manager.cpp@491b1edd1:946-966`.
//   * OP_TaskDescription — re-derived for RoF2 (#949/#955). It has a RoF2 ENCODE, so the `zone/`
//     serialiser's output is NOT the wire format and the OP_TaskActivity method above does not
//     transfer; it was derived against the live ENCODE instead. Field order and sizes match
//     Titanium's; RoF2 changes only the CONTENT of two fields (Data1's third word is elapsed time,
//     not an absolute start time; item_link is say-link-rewritten). The trailer is 5 bytes. See
//     `parse_task_description` and `TASK_DESCRIPTION_TRAILER_LEN`.
//
// An earlier revision of this banner claimed the layouts here were "cross-checked against EQEmu
// titanium.cpp ENCODE(OP_TaskDescription) + the TaskActivity_Struct in eq_packet_structs.h". Both
// authorities are wrong and both are named in #889's root cause. `titanium.cpp` is the Titanium
// patch, not RoF2. And the line immediately above `struct TaskActivity_Struct` — at
// `eqemu:common/eq_packet_structs.h@5dc093fe5:4551` — reads, verbatim:
//     // Old structs not used by Task System implentation but left for reference
// (the misspelling is EQEmu's), so that struct is marked unused by the emulator itself. Deriving a
// layout from either source is the mistake this file already made once.

/// Extract the display name from an EQ saylink. `EQ::SayLinkEngine::GenerateLink()` (EQEmu
/// common/say_link.cpp) emits exactly two `\x12` delimiters: `\x12<56-char body><Name>\x12` — the
/// body and name are one concatenated segment, not separately delimited. Returns the raw string
/// unchanged if it isn't link-formatted (e.g. empty string for "no reward item") or the body is
/// shorter than SAY_LINK_BODY_SIZE.
fn extract_saylink_text(s: &str) -> String {
    let parts: Vec<&str> = s.split('\x12').collect();
    if parts.len() >= 3 {
        parts[1].get(SAY_LINK_BODY_SIZE..).unwrap_or("").to_string()
    } else {
        s.to_string()
    }
}

/// Byte length of the RoF2 `OP_TaskDescription` trailer that follows `item_link`: `u32 Points`
/// then `u8 has_reward_selection` (#955).
///
/// **Five, not four.** Two `TaskDescriptionTrailer_Struct` definitions exist — a global 5-byte one
/// (`eqemu:common/eq_packet_structs.h@5dc093fe5:4702-4706`) and a 4-byte one in the RoF2 patch's own nested
/// namespace (`eqemu:common/patches/rof2_structs.h@7ab909ee4:4249-4252`). Both are live code (neither is inside an
/// `#if 0`) and both are `#pragma pack(1)`. `ENCODE(OP_TaskDescription)` sizes and `memcpy`s the
/// trailer with an **unqualified** `sizeof(TaskDescriptionTrailer_Struct)`, and its body is defined
/// at the patch namespace's own scope rather than inside the nested struct namespace — so ordinary
/// unqualified lookup does not descend into the nested namespace and the name binds to the
/// **global, 5-byte** definition. That is not a reasoned claim: it was settled by compiling a probe
/// reproducing the real namespace nesting (which printed 5 for the unqualified name, 5 for the
/// global and 4 for the nested one), and independently corroborated by tracing the real client's
/// own handler for this opcode, which reads a `u32` and then a `u8` immediately after `item_link`'s
/// NUL. Two independent methods, same answer.
///
/// The doc's old `Trailer(5)` was therefore right and the code comment's `Trailer(4)` wrong —
/// but neither had been derived, which is why #955 existed. Pinned by
/// `task_description_trailer_is_five_bytes_not_four`.
const TASK_DESCRIPTION_TRAILER_LEN: usize = 5;

/// Everything [`parse_task_description`] recovers from an `OP_TaskDescription` payload.
struct TaskDescriptionFields {
    sequence_number: u32,
    task_id: u32,
    title: String,
    description: String,
    coin_reward: u32,
    xp_reward: u32,
    reward_item_text: String,
    /// `(Points, has_reward_selection)` from the 5-byte trailer, read all-or-nothing.
    ///
    /// `None` means the payload ended before a whole trailer — recorded as an explicit "absent"
    /// rather than defaulted to `(0, 0)`, because `Points` is a real DoN-crystal reward count and a
    /// fabricated `0` there is indistinguishable from a genuine zero (agent-honesty).
    trailer: Option<(u32, u8)>,
    /// Bytes left after the trailer. `0` for every packet the current RoF2 `ENCODE` emits — it
    /// computes the output size to end exactly at the trailer, and the trailer copy is the last
    /// write. A nonzero value means the wire format has moved past what this parser models.
    trailing_bytes: usize,
}

/// Parse an `OP_TaskDescription` payload. Split out of [`apply_task_description`] so the trailer
/// length and the end-of-buffer position are observable to tests (#955) — the applier discards
/// both.
///
/// **Body layout, re-derived for RoF2 (#949).** This opcode has a RoF2 `ENCODE`, so — unlike
/// `OP_TaskActivity` — the `zone/` serialiser's output is *not* the wire format and #889's
/// derivation method does not transfer; the `ENCODE` recomputes the size and reallocates the
/// buffer before the packet goes out. Re-derived against that live `ENCODE` (taking care to stay
/// out of the `#if 0 // original code` block inside the same function), the emitted layout is:
///
/// ```text
/// Header{seq:u32, task_id:u32, open_window:u8, task_type:u32, reward_type:u32}   17
/// title                                                                          cstr
/// Data1{duration:u32, dur_code:u32, elapsed_time:u32}                            12
/// description                                                                    cstr
/// Data2{has_rewards:u8, coin:u32, xp:u32, faction:u32}                           13
/// reward_text                                                                    cstr
/// item_link                                                                      cstr
/// Trailer{points:u32, has_reward_selection:u8}                                    5
/// ```
///
/// The **field order and sizes are identical to Titanium's** — nothing is inserted, removed,
/// resized or reordered. What RoF2 changes is *content*, at two fields, and both matter here:
///
/// * **`Data1`'s third word is elapsed time, not `start_time`.** The RoF2 `ENCODE` overwrites the
///   sender's absolute start timestamp with `now - start_time` in place. This parser discards the
///   field, so nothing is wrong today — but anything that starts reading it must not treat it as an
///   absolute time. This doc previously called it `start_time`, inherited from Titanium.
/// * **`item_link` is rewritten** by the RoF2 say-link converter, so its bytes and length differ
///   from what the `zone/` sender wrote. `extract_saylink_text` parses the emitted form.
///
/// Two things are **NOT verified for RoF2** and must not be asserted from this comment: the exact
/// internal byte encoding the RoF2 say-link converter produces (only that it is a
/// content-and-length transform), and whether any sender path can set `has_rewards` to 0 — the one
/// call site found hardcodes 1. `has_reward_selection` is likewise hardcoded to 0 on the live send
/// path, so a nonzero value there is unmodeled rather than impossible.
///
/// Required reads **panic** on a short buffer (see `WireReader`): this is a fixed-layout,
/// single-record opcode, so a truncated one is a bug to surface, not a shape to tolerate.
fn parse_task_description(p: &[u8]) -> TaskDescriptionFields {
    let mut r = WireReader::new(p, "OP_TaskDescription");
    let sequence_number = r.u32();
    let task_id = r.u32();
    r.skip(1); // open_window u8
    let _task_type = r.u32();
    let _reward_type = r.u32();
    let title = r.cstr();
    let _duration = r.u32();
    let _dur_code = r.u32();
    let _elapsed_time = r.u32(); // RoF2 ENCODE rewrites the sender's start_time to `now - start`
    let description = r.cstr();
    r.skip(1); // has_rewards u8
    let coin_reward = r.u32();
    let xp_reward = r.u32();
    let _faction = r.u32();
    let _reward_text = r.cstr();
    let item_link = r.cstr();
    let reward_item_text = extract_saylink_text(&item_link);
    // All-or-nothing: a 4-byte remainder is NOT a Points-only trailer, it is a short packet.
    let trailer = if r.has(TASK_DESCRIPTION_TRAILER_LEN) {
        let points = r.u32();
        let has_reward_selection = r.u8();
        Some((points, has_reward_selection))
    } else {
        None
    };
    TaskDescriptionFields {
        sequence_number, task_id, title, description, coin_reward, xp_reward, reward_item_text,
        trailer, trailing_bytes: r.remaining(),
    }
}

/// OP_TaskDescription — a task's header + title + reward. Upserts into gs.tasks (preserving any
/// activities already received for it). See [`parse_task_description`] for the RoF2 wire layout.
/// `sequence_number` (the header's SequenceNumber) is kept — OP_CancelTask addresses a task by it.
/// `reward_item_text` is the item name extracted from item_link's EQ saylink markup.
///
/// The trailer is read but not stored: nothing downstream consumes `Points` yet. Both a missing
/// trailer and bytes left over after it are logged rather than silently dropped — they are the two
/// signals that the wire format has drifted from what this parser models.
fn apply_task_description(gs: &mut GameState, p: &[u8]) {
    let TaskDescriptionFields {
        sequence_number, task_id, title, description, coin_reward, xp_reward, reward_item_text,
        trailer, trailing_bytes,
    } = parse_task_description(p);
    match trailer {
        Some((points, has_reward_selection)) => tracing::debug!(
            "EQ: OP_TaskDescription task_id={task_id} trailer points={points} \
             has_reward_selection={has_reward_selection}"
        ),
        None => tracing::warn!(
            "EQ: OP_TaskDescription task_id={task_id}: payload ended before its {}-byte trailer \
             ({} byte(s) left after item_link) — Points is UNKNOWN, not 0 (#955)",
            TASK_DESCRIPTION_TRAILER_LEN, trailing_bytes
        ),
    }
    if trailing_bytes != 0 && trailer.is_some() {
        tracing::warn!(
            "EQ: OP_TaskDescription task_id={task_id}: {trailing_bytes} unmodeled byte(s) after the \
             trailer — the RoF2 wire layout has moved past what this parser reads (#949)"
        );
    }
    if task_id == 0 { return; }
    let title_for_log = title.clone();
    {
        let task = gs.tasks.entry(task_id).or_default();
        task.task_id = task_id;
        task.sequence_number = sequence_number;
        task.title = title;
        task.description = description;
        task.xp_reward = xp_reward;
        task.coin_reward = coin_reward;
        task.reward_item_text = reward_item_text;
        task.status = eqoxide_core::game_state::TaskStatus::Active;
    }
    gs.log_msg("quest", &format!("Quest accepted: {}", title_for_log));
}

/// Length of the RoF2 **short** `OP_TaskActivity` form, in bytes.
///
/// EQEmu `TaskManager::SendTaskActivityShort` (`eqemu:zone/task_manager.cpp@491b1edd1:972-987`) allocates the
/// packet as `EQApplicationPacket(OP_TaskActivity, 25)` and writes 6×`u32` + 1×`u8` = exactly 25
/// bytes:
/// ```text
///  0 u32 client_task_index | 4 u32 task_type | 8 u32 task_id | 12 u32 activity_id
/// 16 u32 list_group        | 20 u32 0xffffffff (literal)     | 24 u8  optional
/// ```
/// Its own comment (`:974`) says it is "sent for activities that have not yet been unlocked and
/// appear as ??? in the client". There is no activity type, target name or count in it at all.
const TASK_ACTIVITY_SHORT_LEN: usize = 25;

/// The literal `WriteUInt32(0xffffffff)` at offset 20 of the short form
/// (`eqemu:zone/task_manager.cpp@491b1edd1:984`). In the long form that offset holds `activity_type`, and EQEmu
/// loads `activitytype` as a **`uint8_t`** (`eqemu:common/repositories/base/base_task_activities_repository.h@7ab909ee4:43`,
/// assigned at `:235`) before casting it at `eqemu:zone/task_manager.cpp@491b1edd1:216` — so a long form's value
/// there is always 0..=255 and this sentinel identifies the short form unambiguously. It is
/// checked *in addition to* the length, never instead of it; see [`parse_task_activity`].
const TASK_ACTIVITY_SHORT_SENTINEL: u32 = 0xffff_ffff;

/// Prefix of the `Undecodable` reason emitted when `parse_long_objective` ran out of bytes. It
/// publishes the exact cursor position, and the test-side `landing_of` classifier keys on it to
/// measure how deep a probe reached. Binding the emitter and the classifier to ONE constant means a
/// reword cannot silently reclassify probes — which is the failure mode the reach control exists to
/// prevent.
const UNDECODABLE_RAN_OUT_PREFIX: &str = "ran out of bytes at offset ";

/// Substring of the `Undecodable` reason emitted when every long-form field decoded but bytes
/// remained. Shared with `landing_of` for the same reason as [`UNDECODABLE_RAN_OUT_PREFIX`].
const UNDECODABLE_TRAILING_MARKER: &str = "trailing byte(s)";

/// Smallest possible **long** `OP_TaskActivity`, in bytes — every string empty and every
/// `LengthString` zero-length. Derived from the layout in [`parse_task_activity`]:
/// `20 + 4 + 1 + 4 + 1 + 4 + 4 + 4 + 4 + 1 + 4 + 1 + 4 + 1 + 1`. Pinned by
/// `long_form_minimum_is_58_bytes`: 58 > 25, so the two forms cannot collide on length.
const TASK_ACTIVITY_LONG_MIN_LEN: usize = 58;

/// Read an EQEmu RoF+ `LengthString` — `SerializeBuffer::WriteLengthString`
/// (`eqemu:common/serialize_buffer.h@491b1edd1:194-203`): a `u32` byte count followed by exactly that many raw
/// bytes, with **no** NUL terminator. (The pre-RoF branch of `SerializeObjective` wrote these same
/// fields as plain C strings, which is the second layout error behind #889.)
///
/// Non-panicking: the count comes off the wire, so it can name more bytes than exist.
fn try_length_string(r: &mut WireReader) -> Option<String> {
    let len = r.try_u32()? as usize;
    let raw = r.try_bytes(len)?;
    Some(String::from_utf8_lossy(raw).into_owned())
}

/// Decode one `OP_TaskActivity` payload into `(task_id, activity)`.
///
/// Returns `None` only when the packet cannot even be *attributed* — fewer than the 20 header
/// bytes that carry `task_id`/`activity_id`, or `task_id == 0`. Anything else yields a
/// [`TaskActivity`], possibly [`ActivityProgress::Undecodable`].
///
/// **This function cannot panic.** Every read goes through a non-panicking `try_*` path. That is
/// deliberate and is half of #889: `OP_TaskActivity` has *two* legal wire shapes of different
/// lengths, so "a short read means the sender is broken" — the premise behind `WireReader`'s
/// panicking reads — is simply false for this opcode. Before this, a stock 25-byte short form ran
/// the parser off the end and killed the `eq-net` thread on every zone-in.
///
/// ## Wire layout (RoF2), derived from the emulator's own serialiser
///
/// `TaskManager::SendTaskActivityLong` (`eqemu:zone/task_manager.cpp@491b1edd1:989-1014`) writes a 5×`u32` header
/// and then delegates to `ActivityInformation::SerializeObjective` (`eqemu:common/tasks.h@491b1edd1:141-189`),
/// taking its `client_version >= RoF` branch. `WriteString` emits a NUL-terminated cstr
/// (`eqemu:common/serialize_buffer.h@491b1edd1:174-181`); `WriteLengthString` emits `u32 len` + raw bytes
/// (`:194-203`). Byte offsets:
///
/// ```text
///  0 u32  client_task_index      ("TaskSequenceNumber")
///  4 u32  task_type
///  8 u32  task_id
/// 12 u32  activity_id
/// 16 u32  list_group
/// ── SerializeObjective starts here ──
/// 20 i32  activity_type
/// 24 i8   optional               <-- RoF+ writes ONE byte (eqemu:common/tasks.h@491b1edd1:154-158); pre-RoF wrote i32
/// 25 i32  0                      (dead solo/group/raid request type)
/// 29 cstr target_name            <-- the string eqoxide used to start reading at offset 32
///    LenStr item_list
///    i32    goal_count
///    LenStr skill_list
///    LenStr spell_list
///    cstr   zones
///    i32    dz_switch_id
///    cstr   description_override
///    i32    done_count
///    i8     1                    (unknown constant)
///    cstr   zones                (serialised a second time; unused by the client)
/// ```
///
/// ## The two independent layout errors behind #889 — and which symptom each one caused
///
/// It is worth separating them, because "shift everything by three" fixes only one:
///
/// 1. **`optional` read as a `u32`.** That put the cursor at 32 when `target_name` starts at 29,
///    so the name lost its first three characters: a target of `"Giant Rattlesnakes"` was served
///    as `"nt Rattlesnakes"`. A `cstr` read **re-syncs at its own NUL**, so this error stops
///    propagating right there — it does *not* explain the corrupted counts.
/// 2. **`item_list` read as a C string instead of a `LengthString`.** An empty `item_list` is the
///    four bytes `00 00 00 00` (a zero count and no payload). Reading that as a `cstr` consumes
///    **one** byte, leaving the cursor three bytes early, so the next `u32` picks up
///    `00 00 00 || LSB(goal_count)` — `0x01000000` for a goal of 1, `0x05000000` for a goal of 5.
///    *This* is what produced `goal_count: 16777216`.
///
/// Consequence worth keeping written down: correcting only the header would have left
/// `goal_count` reading `0x01000000` and could easily be mistaken for "the offset is still wrong".
/// `pre_fix_layout_reproduces_the_issue_889_values` replays the old field order over a fixture
/// built from the emulator's serialiser and asserts the issue's captured values come back out, so
/// this attribution is measured rather than argued.
///
/// (The old parser's `r.skip(16)` corresponds to no run of fields in `SerializeObjective` at all;
/// it is simply gone.)
///
/// ## The two forms are told apart by BOTH length and the offset-20 sentinel
///
/// Two independent derivations of this layout were made for #889 and they proposed *different*
/// discriminators — length (`== 25`) and the `0xffffffff` at offset 20. Against EQEmu they are
/// equivalent: `SendTaskActivityShort` is the only writer of that sentinel
/// (`eqemu:zone/task_manager.cpp@491b1edd1:984`), and a long form's `activity_type` comes from a `uint8_t` DB
/// column (see [`TASK_ACTIVITY_SHORT_SENTINEL`]) so it can never be `0xffffffff`. Rather than pick
/// a winner, both are required to agree; a packet on which they disagree is reported
/// `Undecodable` instead of being decoded under a guess. (`TaskActivityType::Unknown = -1` exists
/// in the enum at `eqemu:common/tasks.h@491b1edd1:48`, but the `uint8_t` DB path cannot produce it.)
///
/// ## Why the trailing fields are required
///
/// A long form is accepted only if all of the fields above are present **and** they consume the
/// payload exactly. `BasePacket`'s `SerializeBuffer` constructor sets
/// `size = static_cast<uint32>(std::exchange(buf.m_pos, 0))`
/// (`eqemu:common/base_packet.cpp@491b1edd1:36-42`, the assignment itself at `:40`) — the payload is exactly the
/// bytes written, so the `SerializeBuffer`'s initial capacity never reaches the wire — and
/// #889's own panic log corroborates that eqoxide delivers it unpadded (`buffer 25 bytes` for the
/// 25-byte short form). So leftover bytes mean the layout model is wrong somewhere, which is
/// precisely the failure this issue is about; reporting `Undecodable` is the honest answer, and it
/// says how many bytes were left.
fn parse_task_activity(p: &[u8]) -> Option<(u32, eqoxide_core::game_state::TaskActivity)> {
    use eqoxide_core::game_state::{ActivityProgress, TaskActivity};

    let mut r = WireReader::new(p, "OP_TaskActivity");
    let _client_task_index = r.try_u32()?;
    let _task_type = r.try_u32()?;
    let task_id = r.try_u32()?;
    let activity_id = r.try_u32()?;
    let _list_group = r.try_u32()?;
    if task_id == 0 { return None; }

    // Peek the offset-20 word WITHOUT consuming it — parse_long_objective re-reads it as
    // activity_type. `p` is known to hold at least 20 bytes here; 24 is not guaranteed.
    let sentinel_at_20 = p.get(20..24).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let is_short_len = p.len() == TASK_ACTIVITY_SHORT_LEN;
    let has_sentinel = sentinel_at_20 == Some(TASK_ACTIVITY_SHORT_SENTINEL);

    let progress = match (is_short_len, has_sentinel) {
        (true, true) => {
            // 6×u32 + optional u8; the u8 is the last byte and is guaranteed present at len 25.
            ActivityProgress::Locked { optional: p[24] != 0 }
        }
        // The two discriminators disagree — do not pick one and decode under it.
        (true, false) => ActivityProgress::Undecodable {
            reason: format!(
                "{TASK_ACTIVITY_SHORT_LEN}-byte payload without the 0xffffffff short-form marker \
                 at offset 20 (found {:#010x})",
                sentinel_at_20.unwrap_or(0)
            ),
        },
        (false, true) => ActivityProgress::Undecodable {
            reason: format!(
                "0xffffffff short-form marker at offset 20 but the payload is {} bytes, not \
                 {TASK_ACTIVITY_SHORT_LEN}",
                p.len()
            ),
        },
        (false, false) if p.len() < TASK_ACTIVITY_LONG_MIN_LEN => ActivityProgress::Undecodable {
            reason: format!(
                "{} bytes is neither the {TASK_ACTIVITY_SHORT_LEN}-byte short form nor a long \
                 form (minimum {TASK_ACTIVITY_LONG_MIN_LEN} bytes)",
                p.len()
            ),
        },
        (false, false) => match parse_long_objective(&mut r) {
            Some(known) if r.at_end() => known,
            Some(_) => ActivityProgress::Undecodable {
                reason: format!(
                    "{} {UNDECODABLE_TRAILING_MARKER} after the documented RoF2 objective layout \
                     ({} total)",
                    r.remaining(), p.len()
                ),
            },
            None => ActivityProgress::Undecodable {
                reason: format!(
                    "{UNDECODABLE_RAN_OUT_PREFIX}{} of {} decoding the long form",
                    r.pos(), p.len()
                ),
            },
        },
    };
    Some((task_id, TaskActivity { activity_id, progress }))
}

/// The `SerializeObjective` body (RoF+ branch), read from a cursor already positioned at offset 20.
/// `None` if any field runs off the end. See [`parse_task_activity`] for the layout and citations.
fn parse_long_objective(r: &mut WireReader) -> Option<eqoxide_core::game_state::ActivityProgress> {
    // SIGNED: `enum class TaskActivityType : int32_t` (eqemu:common/tasks.h@491b1edd1:46), written with
    // `WriteInt32` (eqemu:common/tasks.h@491b1edd1:152). Reading it unsigned would turn any negative type into a
    // ~4-billion "type id" in /v1/quests/log.
    let activity_type = r.try_i32()?;      // 20..24  i32 activity_type
    let optional = r.try_u8()? != 0;       // 24      i8  optional — ONE byte on RoF+
    let _request_type = r.try_u32()?;      // 25..29  i32 0 (dead)
    let target = r.try_cstr()?;            // 29..    cstr target_name
    let _item_list = try_length_string(r)?;
    let goal_count = r.try_u32()?;
    let _skill_list = try_length_string(r)?;
    let _spell_list = try_length_string(r)?;
    let _zones = r.try_cstr()?;
    let _dz_switch_id = r.try_u32()?;
    let description = r.try_cstr()?;       // description_override
    let done_count = r.try_u32()?;
    let _unknown_one = r.try_u8()?;        // WriteInt8(1)
    let _zones_again = r.try_cstr()?;      // RoF+ only, serialised a second time
    Some(eqoxide_core::game_state::ActivityProgress::Known {
        activity_type, target, description, done_count, goal_count, optional,
    })
}

/// OP_TaskActivity — one objective (and, in the long form, its live progress) for a task.
/// Parsing lives in [`parse_task_activity`], which documents the two RoF2 wire forms and cannot
/// panic; this only upserts the result into `gs.tasks`.
fn apply_task_activity(gs: &mut GameState, p: &[u8]) {
    let Some((task_id, act)) = parse_task_activity(p) else {
        // Too short to name a task/activity, or task_id 0 — nothing can be honestly recorded, and
        // guessing an owner would attach a bogus objective to a real task.
        gs.log_msg("quest", "Ignored an unattributable OP_TaskActivity packet");
        return;
    };
    let activity_id = act.activity_id;
    let task = gs.tasks.entry(task_id).or_default();
    task.task_id = task_id;
    if let Some(existing) = task.activities.iter_mut().find(|a| a.activity_id == activity_id) {
        *existing = act; // progress update
    } else {
        task.activities.push(act);
        task.activities.sort_by_key(|a| a.activity_id);
    }
}

// ── Group management (OP_GroupInvite / OP_GroupFollow / OP_GroupUpdate[B] / OP_GroupDisband* /
// OP_GroupLeaderChange / OP_GroupAcknowledge) ───────────────────────────────────────────────────
// Server-authoritative: every inbound packet here is the server confirming or announcing a group
// change; eqoxide never applies a roster change locally before one of these arrives. See
// ~/git/eq_kb/group-protocol.md for full struct layouts and source citations.

/// OP_GroupUpdateB — full personalized roster snapshot, sent at group founding and on refresh.
/// Streamed/variable layout (mirrors OP_PlayerProfile's streaming quirk): header
/// (group_id_or_unused: u32, member_count: u32, leader_name: cstr) then member_count records of
/// (member_index: u32, member_name: cstr, is_merc_flag: u16, merc_owner_name: cstr, level: u32,
/// tank_flag: u8, assist_flag: u8, puller_flag: u8, offline_flag: u32, timestamp: u32).
/// Full-replaces gs.group_members/group_leader.
fn apply_group_update_b(gs: &mut GameState, p: &[u8]) {
    // VARIABLE-LENGTH: `member_count` records; a truncated packet must degrade gracefully (stop
    // early), never panic — so this uses the cursor's non-panicking `try_*` path throughout.
    let mut r = WireReader::new(p, "OP_GroupUpdateB");
    let _group_id = r.try_u32().unwrap_or(0);
    let member_count = r.try_u32().unwrap_or(0);
    let leader_name = r.try_cstr().unwrap_or_default();
    let mut members = Vec::new();
    for _ in 0..member_count {
        if r.at_end() { break; } // truncated packet — stop instead of reading zeroed garbage
        let _member_index = r.try_u32().unwrap_or(0);
        let member_name = r.try_cstr().unwrap_or_default();
        let is_merc = r.try_u16().unwrap_or(0) != 0;
        let _merc_owner_name = r.try_cstr().unwrap_or_default();
        let level = r.try_u32().unwrap_or(0);
        let tank = r.try_u8().unwrap_or(0) != 0;
        let assist = r.try_u8().unwrap_or(0) != 0;
        let puller = r.try_u8().unwrap_or(0) != 0;
        let offline = r.try_u32().unwrap_or(0) != 0;
        let _timestamp = r.try_u32().unwrap_or(0);
        if member_name.is_empty() { continue; }
        let is_leader = !leader_name.is_empty() && member_name == leader_name;
        members.push(eqoxide_core::game_state::GroupMember {
            name: member_name, level, is_leader, is_merc, tank, assist, puller, offline,
        });
    }
    gs.group_leader = leader_name;
    gs.group_members = members;
    gs.log_msg("group", "Group roster updated");
}

/// OP_GroupUpdate — an incremental "member joined" notice sent to EVERY existing member (EQEmu
/// `Group::AddMember` queues it to all slots). RoF2 `GroupJoin_Struct` (148 bytes) uses FIXED-width
/// char arrays, NOT NUL-terminated variable fields: owner_name[64]@0, membername[64]@64, merc u8@128,
/// padding[3]@129, level u32@132, unknown[12]@136. Reading the names as sequential `rd_cstr` (as
/// before) advanced only past owner_name's NUL — landing inside the zero padding — so membername came
/// back EMPTY and the append was skipped, leaving existing members blind to later joiners (#101).
fn apply_group_join(gs: &mut GameState, p: &[u8]) {
    let mut r = WireReader::new(p, "OP_GroupUpdate(GroupJoin)");
    let _owner_name = r.fixed_cstr(64);
    let member_name = r.fixed_cstr(64);
    let is_merc = r.u8() != 0;
    r.skip(3); // padding
    let level = r.u32();
    if member_name.is_empty() { return; }
    if gs.group_members.iter().any(|m| m.name == member_name) { return; } // already known
    gs.group_members.push(eqoxide_core::game_state::GroupMember {
        name: member_name.clone(), level, is_merc, ..Default::default()
    });
    gs.push_event("group", "member_joined", &member_name, false, &format!("{member_name} joined the group"));
    gs.log_msg("group", &format!("{member_name} joined the group"));
}

/// OP_RaidUpdate (#1230): raid create/add/remove/leader/disband, plus the invite. We are in the raid
/// from the server's `Create` until our own name is removed or the raid disbands.
fn apply_raid_update(gs: &mut GameState, p: &[u8]) {
    use crate::protocol::RaidUpdate as U;
    let Some(u) = crate::protocol::parse_raid_update(p) else { return };
    match u {
        U::Create { leader } => {
            gs.raid_members.clear();
            gs.raid_invite = None;
            gs.push_event("raid", "joined", &leader, false, &format!("You joined {leader}'s raid"));
            gs.raid_leader = leader;
        }
        U::Add { name, group, class, level, group_leader } => {
            if name.is_empty() { return; }
            let is_new = !gs.raid_members.contains_key(&name);
            gs.raid_members.insert(name.clone(), eqoxide_core::game_state::RaidMember {
                name: name.clone(), group, class, level, group_leader });
            if is_new { gs.push_event("raid", "member_joined", &name, false, &format!("{name} joined the raid")); }
        }
        U::Remove { name } if name.eq_ignore_ascii_case(&gs.player_name) => {
            gs.raid_members.clear();
            gs.raid_leader.clear();
            gs.push_event("raid", "left", "", false, "You left the raid");
        }
        U::Remove { name } => {
            if gs.raid_members.remove(&name).is_some() {
                gs.push_event("raid", "member_left", &name, false, &format!("{name} left the raid"));
            }
        }
        U::Disband | U::NoRaid => {
            if !gs.raid_members.is_empty() || !gs.raid_leader.is_empty() {
                gs.push_event("raid", "disbanded", "", false, "The raid was disbanded");
            }
            gs.raid_members.clear();
            gs.raid_leader.clear();
        }
        U::Invited { by } => {
            gs.push_event("raid", "invited", &by, true, &format!("{by} invited you to a raid"));
            gs.raid_invite = Some(by);
        }
        U::MakeLeader { leader } => gs.raid_leader = leader,
    }
}

/// OP_GroupDisbandYou — the server telling US we left/were kicked/the group disbanded. 148-byte
/// common GroupGeneric_Struct, but we don't need its fields — the opcode alone means "clear
/// everything".
fn apply_group_disband_you(gs: &mut GameState, _p: &[u8]) {
    gs.group_members.clear();
    gs.group_leader.clear();
    gs.pending_invite = None;
    gs.push_event("group", "disbanded", "", true, "You are no longer in a group");
    gs.log_msg("group", "Group disbanded");
}

/// OP_GroupDisbandOther — someone else left/was removed. 148-byte common GroupGeneric_Struct:
/// name1[64], name2[64]. Which field carries the departing member isn't documented; we
/// defensively remove whichever of the two names is a CURRENT roster member (and
/// no-op with a warning if neither matches) rather than guessing wrong and corrupting state.
fn apply_group_disband_other(gs: &mut GameState, p: &[u8]) {
    let mut r = WireReader::new(p, "OP_GroupDisbandOther");
    let name1 = r.fixed_cstr(64);
    let name2 = r.fixed_cstr(64);
    let removed = if gs.group_members.iter().any(|m| m.name == name1) {
        Some(name1.clone())
    } else if gs.group_members.iter().any(|m| m.name == name2) {
        Some(name2.clone())
    } else {
        None
    };
    match removed {
        Some(name) => {
            gs.group_members.retain(|m| m.name != name);
            gs.push_event("group", "member_left", &name, false, &format!("{name} left the group"));
            gs.log_msg("group", &format!("{name} left the group"));
        }
        None => tracing::warn!("EQ: OP_GroupDisbandOther: neither '{name1}' nor '{name2}' matched a current group member"),
    }
}

/// OP_GroupLeaderChange — leader name push. 148-byte common struct: Unknown000[64],
/// LeaderName[64], Unknown128[20].
fn apply_group_leader_change(gs: &mut GameState, p: &[u8]) {
    let mut r = WireReader::new(p, "OP_GroupLeaderChange");
    r.skip(64); // skip Unknown000[64]
    let leader_name = r.fixed_cstr(64);
    if leader_name.is_empty() { return; }
    gs.group_leader = leader_name.clone();
    for m in gs.group_members.iter_mut() {
        m.is_leader = m.name == leader_name;
    }
    gs.push_event("group", "leader_changed", &leader_name, false, &format!("{leader_name} is now the group leader"));
    gs.log_msg("group", &format!("{leader_name} is now the group leader"));
}

/// OP_GMTraining reply — the guildmaster's offered skill CAPS. GMTrainee_Struct: npcid u32@0,
/// playerid u32@4, then `skills[100]` u32 @8 = the value the trainer will raise each skill to
/// (0 = the class can't train it here). Opens the training window; trainable = cap > current
/// (eqoxide#99). The client sent all-zero skills; the server overwrote them with the caps.
fn apply_gm_training(gs: &mut GameState, p: &[u8]) {
    if p.len() < 8 { return; }
    let mut r = WireReader::new(p, "OP_GMTraining");
    let npcid = r.u32();
    r.skip(4); // playerid (unused)
    // skills[100] are optional trailing (a short packet just leaves later caps at 0) — non-panicking.
    let mut caps = vec![0u32; eqoxide_core::skills::NUM_SKILLS];
    for c in caps.iter_mut() {
        match r.try_u32() { Some(v) => *c = v, None => break }
    }
    gs.trainer_open = Some(npcid);
    gs.trainer_skills = caps;
    gs.log_msg("trainer", "Training window opened");
}

/// OP_SkillUpdate — one skill's new value (after training or skill-ups). SkillUpdate_Struct:
/// skillId u32@0, value u32@4. Reflects the change into gs.player_skills so /v1/observe/skills and
/// /v1/trainer/list stay current (eqoxide#99).
fn apply_skill_update(gs: &mut GameState, p: &[u8]) {
    if p.len() < 8 { return; }
    let mut r = WireReader::new(p, "OP_SkillUpdate");
    let id = r.u32() as usize;
    let val = r.u32();
    if gs.player_skills.len() < eqoxide_core::skills::NUM_SKILLS {
        gs.player_skills = vec![0u32; eqoxide_core::skills::NUM_SKILLS];
    }
    if id < gs.player_skills.len() {
        gs.player_skills[id] = val;
        gs.log_msg("trainer", &format!("Skill {} raised to {}", eqoxide_core::skills::skill_name(id as u32).unwrap_or("?"), val));
    }
}

/// OP_GroupInvite (received) — 148-byte GroupInvite_Struct: invitee_name[64], inviter_name[64],
/// then 5 unknown/zero-filled u32s. Only acts when we are the invitee (should always be true for
/// an inbound invite, but guards against a stray/misrouted packet).
fn apply_group_invite(gs: &mut GameState, p: &[u8]) {
    let mut r = WireReader::new(p, "OP_GroupInvite");
    let invitee_name = r.fixed_cstr(64);
    let inviter_name = r.fixed_cstr(64);
    if invitee_name != gs.player_name { return; }
    gs.pending_invite = Some(inviter_name.clone());
    gs.push_event("group", "invite_received", &inviter_name, true, &format!("{inviter_name} invited you to a group"));
    gs.log_msg("group", &format!("{inviter_name} invited you to a group"));
}

/// OP_InspectAnswer (received): kept only when it answers the inspection we are waiting on, so an
/// unsolicited or stale answer cannot masquerade as the result of the current request (#1235).
fn apply_inspect_answer(gs: &mut GameState, p: &[u8]) {
    let Some(r) = parse_inspect_answer(p) else { return };
    if gs.inspect_pending != Some(r.target_id) { return; }
    gs.inspect_pending = None;
    gs.inspect_result = Some(r);
}

/// OP_RezzRequest (received) — someone cast a resurrection on our corpse; held until answered by
/// `interact.rez`. A packet that is not a whole `Resurrect_Struct` is dropped: the server would
/// reject the answer built from it.
fn apply_rez_request(gs: &mut GameState, p: &[u8]) {
    let Some(offer) = parse_rez_offer(p) else { return };
    let msg = format!("{} offers to resurrect you", offer.rezzer);
    gs.push_event("rez", "offered", &offer.rezzer, true, &msg);
    gs.log_msg("rez", &msg);
    gs.rez_offer = Some(offer);
}

/// OP_GroundSpawn (received) — the server placed an object: a ground item, a forge, scenery. A
/// repeat of a known `drop_id` replaces it. A malformed packet is dropped (#1229).
fn apply_ground_spawn(gs: &mut GameState, p: &[u8]) {
    if let Some(obj) = parse_ground_spawn(p) {
        gs.ground_objects.insert(obj.drop_id, obj);
    }
}

/// OP_ClickObject (received) — the server removed an object: someone picked it up, or it decayed.
/// A `drop_id` of 0 is a pickup the server refused and removes nothing. Only an object we knew of
/// raises an event, so a stray removal is silent (#1229).
fn apply_click_object(gs: &mut GameState, p: &[u8]) {
    let Some(id) = parse_click_object_removal(p) else { return };
    if let Some(obj) = gs.ground_objects.remove(&id) {
        let text = format!("{} (object {id}) is gone", obj.name);
        gs.push_event("ground", "removed", &obj.name, false, &text);
    }
}

/// OP_GroupAcknowledge — 4-byte, no fields. Server→client only; purely a "you joined" UI trigger.
fn apply_group_acknowledge(gs: &mut GameState, _p: &[u8]) {
    gs.push_ack(ServerAck::GroupJoined);
    gs.push_event("group", "joined", "", true, "You have joined the group");
    gs.log_msg("group", "Joined group");
}

// ── Inventory (OP_CharInventory / OP_ItemPacket) ────────────────────────────────────────────────
// RoF2 serializes items as packed binary blobs — NOT the old Titanium pipe-delimited text.
// OP_CharInventory wire format (eqemu:common/patches/rof2.cpp@5dc093fe5:1043 ENCODE(OP_CharInventory)):
//   uint32 item_count  — 0 → 4-byte zero packet
//   [item_count × SerializeItem output back-to-back, no padding]
// Each item is parsed by crate::item::parse_rof2_item which returns (RoF2Item, consumed).
// Slot numbers are RoF2 wire slots: equipment 0-22, general-inv 23-32, cursor 33 (rof2_limits.h).
// We store them directly in InvItem.slot, consistent with how apply_item_packet already works.

/// Push a parsed RoF2 item into `out` as an InvItem, then flatten any bag contents into their own
/// InvItems at the flat wire slot `bag_wire_slot(parent, sub_index)`. Bagged items thus appear in
/// gs.inventory (and `/v1/observe/inventory`) and are movable via the same MoveItem path as any
/// other slot. RoF2 bags don't nest, so one level is enough. (eqoxide#201)
fn push_item_and_contents(out: &mut Vec<eqoxide_core::game_state::InvItem>, item: crate::item::RoF2Item) {
    let parent_slot = item.main_slot as i32;
    let bag_contents = item.bag_contents; // move the Vec out before consuming the rest of `item`
    out.push(eqoxide_core::game_state::InvItem {
        slot:    parent_slot,
        item_id: item.id,
        name:    item.name,
        icon:    item.icon,
        charges: (item.stacksize as i32).max(1),
        idfile:  item.idfile,
        click_spell_id: item.click_spell_id, item_type: item.item_type,
        filename: item.filename,
    });
    for (sub_index, sub) in bag_contents {
        let Some(flat) = eqoxide_core::game_state::bag_wire_slot(parent_slot, sub_index) else { continue };
        out.push(eqoxide_core::game_state::InvItem {
            slot:    flat,
            item_id: sub.id,
            name:    sub.name,
            icon:    sub.icon,
            charges: (sub.stacksize as i32).max(1),
            idfile:  sub.idfile,
            click_spell_id: sub.click_spell_id, item_type: sub.item_type,
            filename: sub.filename,
        });
    }
}

/// OP_CharInventory — the full player inventory + equipment, binary-serialized in RoF2 format.
/// Reads `uint32 item_count` then N back-to-back SerializeItem blobs, replacing gs.inventory.
fn apply_char_inventory(gs: &mut GameState, p: &[u8]) {
    if p.len() < 4 { return; }
    let item_count = u32::from_le_bytes([p[0], p[1], p[2], p[3]]) as usize;
    // The server has now told us the inventory state — set this even for a legitimate 0-item
    // inventory (eqoxide#695) so the UI can distinguish "received, empty" from "not yet received"
    // instead of showing a permanent false "(waiting for inventory...)" for an empty-handed char.
    gs.inventory_received = true;
    if item_count == 0 { return; }
    let mut off = 4usize;
    // `item_count` is an unvalidated wire u32: cap the pre-allocation (the loop breaks on short data).
    let mut items = Vec::with_capacity(item_count.min(4096));
    for _ in 0..item_count {
        if off >= p.len() { break; }
        let Some((item, consumed)) = crate::item::parse_rof2_item(&p[off..]) else {
            tracing::warn!("EQ: OP_CharInventory: failed to parse item at offset {off}; stopping");
            break;
        };
        push_item_and_contents(&mut items, item);
        off += consumed;
    }
    if !items.is_empty() {
        tracing::info!("EQ: OP_CharInventory: {} items loaded", items.len());
        for it in &items {
            gs.inventory.retain(|x| x.slot != it.slot);
        }
        gs.inventory.extend(items);
    }
}

/// OP_ItemPacket — a single item. The 4-byte header is the `ItemPacketType` (Titanium): 0x64 =
/// Merchant (an item the open merchant offers), 0x66 = Loot, 0x69 = CharInventory, etc. Merchant
/// items are routed to `gs.merchant_items` (for `GET /trade/list` + the HUD merchant window);
/// everything else upserts into the player inventory by slot.
fn apply_item_packet(gs: &mut GameState, p: &[u8]) {
    // RoF2 OP_ItemPacket: ItemPacket_Struct = PacketType (u32) + one binary-serialized item.
    // (Titanium sent pipe-delimited text; RoF2 uses the packed SerializeItem format — see
    // crate::item.) 0x64 = Merchant, others (0x66 Loot, 0x69 CharInventory…) are items.
    const ITEM_PACKET_MERCHANT: u32 = 0x64;
    if p.len() < 4 { return; }
    let packet_type = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    let Some((item, _)) = crate::item::parse_rof2_item(&p[4..]) else { return; };
    if packet_type == ITEM_PACKET_MERCHANT {
        let mi = eqoxide_core::game_state::MerchantItem {
            merchant_slot: item.main_slot as u32,
            item_id:       item.id,
            name:          item.name,
            icon:          item.icon,
            price:         item.price,
            quantity:      item.merchant_count as i32,
        };
        gs.merchant_items.retain(|x| x.merchant_slot != mi.merchant_slot);
        gs.merchant_items.push(mi);
        gs.merchant_items.sort_by_key(|m| m.merchant_slot);
    } else {
        const ITEM_PACKET_LOOT: u32 = 0x66;
        if packet_type == ITEM_PACKET_LOOT {
            // A Loot item's `main_slot` is NOT a safe inventory destination — it collides with
            // occupied general-inventory wire slots and would evict a real item (eqoxide#56).
            let it = eqoxide_core::game_state::InvItem {
                slot:    item.main_slot as i32,
                item_id: item.id,
                name:    item.name,
                icon:    item.icon,
                charges: (item.stacksize as i32).max(1),
                idfile:  item.idfile,
                click_spell_id: item.click_spell_id, item_type: item.item_type,
                filename: item.filename,
            };
            apply_looted_item(gs, it);
        } else {
            // OP_CharInventory / equip / cursor etc.: `main_slot` IS the authoritative slot.
            // Expand bag contents too, so a container delivered here shows its items. (eqoxide#201)
            let mut upserts = Vec::new();
            push_item_and_contents(&mut upserts, item);
            for it in upserts {
                // Guard against non-inventory slots. A resync/diagnostic ItemPacketTrade can carry a
                // trade-window slot (>= SLOT_TRADE_BEGIN 3000), a bank slot, or the 0xFFFF sentinel;
                // upserting those leaves phantom items the player can never reach (#275). Real
                // possessions (equip 0-22, general 23-32, cursor 33) and bag contents (251+, < 3000)
                // pass through.
                if it.slot < 0 || it.slot as u32 >= SLOT_TRADE_BEGIN {
                    tracing::debug!("item_packet: skip non-inventory slot {} (item {})", it.slot, it.item_id);
                    continue;
                }
                gs.inventory.retain(|x| x.slot != it.slot);
                gs.inventory.push(it);
            }
        }
    }
}

/// OP_DeleteItem / OP_DeleteCharge (S->C) — the server destroys an item, or removes charges from a
/// stack, at a slot. RoF2 `DeleteItem_Struct` (28 bytes) mirrors `MoveItem`: `from_slot`
/// (InventorySlot_Struct — Type i16@0, Slot i16@4) @0, `to_slot`@12, `number_in_stack`@24. The
/// server sends this to clear a slot during `SwapItemResync` (the "Inventory Desyncronization"
/// recovery after a rejected move); leaving it unhandled left the resync's scratch token stuck in
/// inventory forever, so a quest turn-in appeared to strand junk items in invalid slots (#275).
fn apply_delete_item(gs: &mut GameState, p: &[u8]) {
    if p.len() < 6 { return; }
    let slot_type = i16::from_le_bytes([p[0], p[1]]);
    // Only possessions-type slots (Type 0) address our inventory wire slots.
    if slot_type != 0 { return; }
    let slot = i16::from_le_bytes([p[4], p[5]]) as i32;
    // The resync clear sends number_in_stack = 0xFFFFFFFF; OP_DeleteCharge may send a real count.
    let count = if p.len() >= 28 { u32::from_le_bytes([p[24], p[25], p[26], p[27]]) } else { 0 };
    if let Some(idx) = gs.inventory.iter().position(|i| i.slot == slot) {
        let charges = gs.inventory[idx].charges.max(0) as u32;
        if count > 0 && count < charges {
            gs.inventory[idx].charges -= count as i32; // OP_DeleteCharge: partial stack removal
        } else {
            gs.inventory.remove(idx); // OP_DeleteItem / whole-stack clear
        }
    }
}

/// General-inventory wire slots (rof2_limits.h): 23..=32. Loot lands here (or a bag, not modelled).
const GENERAL_BEGIN: i32 = 23;
const GENERAL_END:   i32 = 32;

/// Place a freshly-looted item into the client inventory model WITHOUT trusting the loot packet's
/// `main_slot` (eqoxide#56). Merge into an existing stack of the same item in general inventory, else
/// drop it into the first free general slot. The server holds the authoritative inventory and a
/// resync (OP_CharInventory on relog / next sync) reconciles anything approximate here.
fn apply_looted_item(gs: &mut GameState, mut it: eqoxide_core::game_state::InvItem) {
    // Stack-merge: same item already sitting in a general-inventory slot → add to its quantity.
    // Restricted to general slots so we never merge into an EQUIPPED item that shares the id.
    if let Some(stack) = gs.inventory.iter_mut()
        .find(|x| x.item_id == it.item_id && (GENERAL_BEGIN..=GENERAL_END).contains(&x.slot))
    {
        stack.charges = stack.charges.saturating_add(it.charges.max(1));
        return;
    }
    // Otherwise the first free general slot (never an occupied one → no eviction).
    let occupied: std::collections::HashSet<i32> = gs.inventory.iter().map(|x| x.slot).collect();
    if let Some(free) = (GENERAL_BEGIN..=GENERAL_END).find(|s| !occupied.contains(s)) {
        it.slot = free;
    }
    // else: general inventory full (item really went to a bag) — leave main_slot as a best effort;
    // the next server inventory sync corrects it. Don't retain-evict here.
    gs.inventory.retain(|x| x.slot != it.slot);
    gs.inventory.push(it);
}


/// OP_ShopPlayerBuy (server→client echo) — confirms a purchase completed. On success the RoF2
/// server echoes the SAME opcode with the SAME 32-byte Merchant_Sell_Struct sent in the request
/// (npcid@0, playerid@4, itemslot@8, unknown12@12, quantity@16, unknown20@20, price@24,
/// unknown28@28 — common/patches/rof2_structs.h), with `quantity`/`price` recomputed server-side
/// (zone/client_packet.cpp Handle_OP_ShopPlayerBuy). The item itself arrives separately as a plain
/// OP_ItemPacket(Trade), already handled generically by apply_item_packet via `main_slot`.
///
/// On failure the server sends NO echo of this opcode at all — for a bad merchant/out-of-range/qty
/// or a stale slot it sends OP_ShopEndConfirm instead (apply_shop_end_confirm below); for
/// insufficient funds it sends absolutely nothing. So receipt of THIS packet is itself the success
/// signal — there is no separate flag to check — and this is the only place allowed to deduct coin
/// or log "Bought item" (#345, generalizing the #269 sell fix). The server takes the money with
/// `TakeMoneyFromPP(price)` — the default `update_client=false` overload — so no OP_MoneyUpdate
/// ever follows a buy; this handler must apply the coin change itself once confirmed.
///
/// Note there is NO faction check anywhere in Handle_OP_ShopPlayerBuy (zone/client_packet.cpp
/// 14126-14372): faction only gates *opening* the window (Handle_OP_ShopRequest :14648-14654,
/// which rejects at DUBIOUS+ via MerchantRejectMessage). A buy from a KOS merchant whose window is
/// already open therefore SUCCEEDS — KOS is not a buy-refusal path.
fn apply_shop_player_buy(gs: &mut GameState, p: &[u8]) {
    if p.len() < 32 { return; }
    let itemslot = u32::from_le_bytes([p[8], p[9], p[10], p[11]]);
    let quantity = u32::from_le_bytes([p[16], p[17], p[18], p[19]]).max(1);
    let price    = u32::from_le_bytes([p[24], p[25], p[26], p[27]]);

    let msg = format!("Bought item (slot {itemslot}) x{quantity} for {price}c");
    gs.log_msg("merchant", &msg);
    gs.push_event("merchant", "bought", "", true, &msg);
    gs.push_sound(eqoxide_core::sound_cue::number::BUY, None);
    tracing::info!("EQ: buy confirmed — itemslot={itemslot} qty={quantity} price={price}");

    // The server HAS taken the coin (TakeMoneyFromPP). If our local snapshot can't cover the price
    // it is already stale/drifted — spend_coin() would then deduct NOTHING and return false, which
    // would leave `gs.coin` silently OVERSTATED. Never swallow that: the whole point of #345 is that
    // the client must not report a balance it knows is wrong. Say so out loud (#345).
    if !gs.spend_coin(price as u64) {
        let warn = format!(
            "Coin desync: server charged {price}c for the item above but our balance only showed \
             {}p {}g {}s {}c — the real balance is lower than displayed",
            gs.coin[0], gs.coin[1], gs.coin[2], gs.coin[3]
        );
        gs.log_msg("merchant", &warn);
        gs.push_event("merchant", "coin_desync", "", true, &warn);
        tracing::warn!("EQ: buy confirmed but local coin snapshot could not cover price={price} — coin is stale");
    }
    // Note: even a fully-covered, confirmed buy does NOT clear coin_verified here. `begin_shop_buy`
    // (send time) bumped `unverified_buys`, and this per-buy echo only confirms a relative delta —
    // it cannot rule out an EARLIER silent refusal (inventory-full/LORE) having already diverged the
    // absolute balance. Only `reconcile_coin` (a real OP_PlayerProfile) may restore trust (#361
    // review — FIX 1). `coin_verified()` is computed, so there is no field to wrongly set here.
}

/// OP_ShopEndConfirm (server→client, 0-byte body) — EQEmu's SendMerchantEnd() (zone/client.cpp
/// 13276-13286). For THIS client it is unambiguously a buy refusal. Every call site is either a
/// buy-path early return — bad merchant / not-a-merchant / qty<1 / out-of-range
/// (eqemu:zone/client_packet.cpp@ca704c7f8:14151), a stale-or-removed item slot (:14194), or a negative price
/// (:14254) — or Handle_OP_ShopEnd (:14123), which only ever runs in response to a client-sent
/// OP_ShopEnd that eqoxide never sends (its merchant close is OP_ShopRequest with cmd=0).
///
/// This must NOT be gated on `merchant_open`. Handle_OP_ShopRequest returns SILENTLY, with no echo,
/// for a non-merchant target (:14605-14607) and for an out-of-range one (:14610-14612) — so in
/// exactly the case where this refusal is the only signal the server ever sends, `merchant_open` was
/// never set. Gating on it would drop the one honest packet on the floor and leave the agent unable
/// to tell "refused" from "no reply" — a quieter lie, but still a lie (#345 review).
///
/// Insufficient funds sends neither this nor the OP_ShopPlayerBuy echo, so the absence of BOTH still
/// genuinely means "no reply". Silence is acceptable; a fabricated success is not.
fn apply_shop_end_confirm(gs: &mut GameState, _p: &[u8]) {
    gs.merchant_open = None;
    gs.merchant_items.clear();
    // Deliberately does NOT clear coin_verified. No coin was taken on any path reaching this handler
    // (see the doc comment above), so THIS buy cost nothing — but that is a relative fact about one
    // buy, and cannot rule out an EARLIER silent refusal having already diverged the balance. Only
    // `reconcile_coin` (a real OP_PlayerProfile) restores trust; a refusal echo must not (#361
    // review — FIX 1).
    let msg = "Merchant refused the purchase (session ended)";
    gs.log_msg("merchant", msg);
    gs.push_event("merchant", "refused", "", true, msg);
    tracing::info!("EQ: OP_ShopEndConfirm — merchant refused the purchase (session ended)");
}

/// OP_ShopPlayerSell (server→client echo) — confirms a sale completed. The server ENCODEs it as the
/// RoF2 Merchant_Purchase_Struct (20 bytes): npcid @0, inventory_slot(TypelessInventorySlot_Struct —
/// Slot i16 @4, SubIndex @6, AugIndex @8, Unknown @10) @4, quantity @12, price @16. (The old 16-byte
/// read grabbed quantity/price from the wrong offsets, so the item never left `gs.inventory` and the
/// sale looked failed — #269.) `Slot` is the RoF2 wire slot, matching `gs.inventory[].slot`. The
/// server has already removed the item; mirror that so the display + `GET /inventory` refresh.
fn apply_shop_player_sell(gs: &mut GameState, p: &[u8]) {
    if p.len() < 20 { return; }
    let itemslot = i16::from_le_bytes([p[4], p[5]]) as i32;
    let quantity = u32::from_le_bytes([p[12], p[13], p[14], p[15]]) as i32;
    let price    = u32::from_le_bytes([p[16], p[17], p[18], p[19]]);
    if let Some(idx) = gs.inventory.iter().position(|i| i.slot == itemslot) {
        let it = &mut gs.inventory[idx];
        let sold_name = it.name.clone();
        if quantity <= 0 || it.charges <= quantity {
            gs.inventory.remove(idx);
        } else {
            it.charges -= quantity;
        }
        gs.log_msg("merchant", &format!("Sold {} x{} for {}c", sold_name, quantity.max(1), price));
        tracing::info!("EQ: sale confirmed — slot={itemslot} qty={quantity} price={price}");
    }
}

/// OP_ShopRequest (server→client echo) — the merchant accepted (command=Open=1) or rejected
/// (command=Close=0, e.g. KOS faction / busy) the window. MerchantClick_Struct: npc_id(u32) @0,
/// player_id(u32) @4, command(u32) @8. Opens/closes the HUD merchant window + `/trade` session.
fn apply_shop_request(gs: &mut GameState, p: &[u8]) {
    if p.len() < 12 { return; }
    let npc_id = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    let command = u32::from_le_bytes([p[8], p[9], p[10], p[11]]);
    if command == 1 {
        gs.merchant_open = Some(npc_id);
        gs.merchant_items.clear(); // fresh list arrives via OP_ItemPacket(Merchant)
        gs.log_msg("merchant", "Merchant window opened");
        tracing::info!("EQ: merchant window opened (npc_id={npc_id})");
    } else {
        gs.merchant_open = None;
        gs.merchant_items.clear();
        gs.log_msg("merchant", "Merchant won't trade (window closed)");
        tracing::info!("EQ: merchant window closed/refused (npc_id={npc_id}, command={command})");
    }
}

/// OP_CompletedTasks — count then per-entry {task_id, title cstr, completed_time}. The server
/// sends the full record here (not bare ids — the previous flat-u32-array parse was a bug that
/// desynced after the first entry). Flips the matching gs.tasks entry to Completed (inserting a
/// stub if we never saw its OP_TaskDescription, so the id isn't silently lost) and upserts
/// gs.completed_task_history with the title/time the packet already carries.
fn apply_completed_tasks(gs: &mut GameState, p: &[u8]) {
    // VARIABLE-LENGTH: `count` records, but the count is clamped and a truncated packet must
    // degrade gracefully — non-panicking `try_*` path (break on the first short read).
    let mut r = WireReader::new(p, "OP_CompletedTasks");
    // Each entry is at least 9 bytes (task_id u32 + empty-title null byte + completed_time u32);
    // clamp so a malformed/truncated count can't spin the loop needlessly.
    let count = r.try_u32().unwrap_or(0).min((p.len() as u32 / 9).max(1));
    let mut finished = false;
    for _ in 0..count {
        let Some(task_id) = r.try_u32() else { break; };
        let Some(title) = r.try_cstr() else { break; };
        let Some(completed_time) = r.try_u32() else { break; };
        if task_id == 0 { continue; }
        // A task we knew as active that now shows as completed was just finished; the same list also
        // arrives as history at login (no active entry, or already completed), which stays quiet.
        finished |= gs.tasks.get(&task_id).is_some_and(|t| t.status == eqoxide_core::game_state::TaskStatus::Active);
        let task = gs.tasks.entry(task_id).or_insert_with(|| eqoxide_core::game_state::ActiveTask {
            task_id, ..Default::default()
        });
        task.status = eqoxide_core::game_state::TaskStatus::Completed;
        if task.title.is_empty() { task.title = title.clone(); }
        if let Some(existing) = gs.completed_task_history.iter_mut().find(|e| e.task_id == task_id) {
            existing.title = title;
            existing.completed_time = completed_time;
        } else {
            gs.completed_task_history.push(eqoxide_core::game_state::CompletedTaskEntry { task_id, title, completed_time });
        }
    }
    if finished {
        gs.push_sound(eqoxide_core::sound_cue::number::QUEST_DONE, None);
    }
}

/// OP_TaskSelectWindow — a set of task offers from an open selector window (an NPC script called
/// `tasksetselector` instead of auto-granting via `assigntask`; no content on this server's live
/// scripts uses this path, but it's a genuine protocol case). Layout: header{task_count,type,
/// task_giver}(12) then per task: task_id, reward_multiplier(f32, unused), duration, duration_code,
/// title cstr, description cstr, has_rewards u8, element_count u32 ("initial active elements").
/// `element_count` is 0 for every offer this server's content can produce; if a future task sends a
/// nonzero count, its nested ActivityInformation::SerializeSelector payload is variable-length and
/// not modeled here — stop parsing this packet (leaving gs.task_offers untouched) and log a warning
/// rather than guess at the layout and desync/garble subsequent offers in the same packet.
/// A **short read** on any per-entry field takes that same bail-out (#981): `gs.task_offers` is
/// served verbatim by `GET /v1/quests/offers`, so filling a missing field with `0`/`""` would
/// publish an offer the server never sent.
fn apply_task_select_window(gs: &mut GameState, p: &[u8]) {
    // VARIABLE-LENGTH: `task_count` records, count clamped; a truncated/empty packet must degrade
    // gracefully (an empty payload legitimately clears the offers — see the action_loop.rs mirror),
    // so this uses the non-panicking `try_*` path throughout.
    //
    // AGENT-HONESTY (#981): "gracefully" means *bail out*, never *substitute a default*. Every
    // per-entry read below therefore bails on `None` instead of `.unwrap_or(0)` /
    // `.unwrap_or_default()`. Those two combinators used to turn a short read into `task_id=0` or an
    // empty title/description and then push the result — `gs.task_offers` is published verbatim on
    // `GET /v1/quests/offers`, so a truncated packet minted a plausible-looking offer that never
    // existed. That is a silent wrong answer to the driving agent, which has no other channel to the
    // wire. A short read now publishes NO fabricated offer, where before it published one.
    //
    // Be precise about what that does and does not buy, because the difference is itself an
    // agent-honesty claim. Bailing leaves `gs.task_offers` EXACTLY AS IT WAS, which is only
    // "indistinguishable from nothing" when it was already empty. If a previous
    // OP_TaskSelectWindow had published offers, those STALE offers survive the discard and keep
    // being served by `GET /v1/quests/offers`, which carries no error or staleness field — so the
    // agent sees last-window data with nothing marking that a later packet failed to parse. That
    // is strictly better than the old behaviour (stale-but-real beats fabricated), and it is still
    // not a fully honest surface; the residual gap is the leftover of #981, not something this
    // comment may claim is solved. Do not upgrade this to "the agent can tell" without a
    // staleness/parse-failure field on the endpoint to back it.
    let mut r = WireReader::new(p, "OP_TaskSelectWindow");
    // Each entry is at least 23 bytes (task_id u32 + reward_multiplier f32 + duration u32 +
    // duration_code u32 + title cstr≥1 + desc cstr≥1 + has_rewards u8 + element_count u32).
    // Header is 12 bytes (task_count u32 + type u32 + task_giver u32). Clamp the count so a
    // malformed/truncated packet can't request unbounded allocation.
    let task_count = r.try_u32().unwrap_or(0);
    let max_entries = (p.len().saturating_sub(12) as u32) / 23;
    let task_count = task_count.min(max_entries);
    let _sel_type = r.try_u32().unwrap_or(0);
    let task_giver = r.try_u32().unwrap_or(0);
    let mut offers = Vec::with_capacity(task_count as usize);
    for _ in 0..task_count {
        // One `else` arm per field: a short read leaves `gs.task_offers` exactly as it was, the same
        // bail-out this function already takes for an unmodeled `element_count` below.
        macro_rules! or_bail {
            ($opt:expr, $field:literal) => {
                match $opt {
                    Some(v) => v,
                    None => {
                        tracing::warn!(
                            "EQ: OP_TaskSelectWindow: truncated at field `{}` ({} byte payload, \
                             offset {}) — discarding this packet rather than publishing a partly \
                             defaulted offer (agent-honesty #981)",
                            $field, p.len(), r.pos()
                        );
                        return;
                    }
                }
            };
        }
        let task_id = or_bail!(r.try_u32(), "task_id");
        or_bail!(r.try_skip(4), "reward_multiplier"); // f32, unused
        let _duration = or_bail!(r.try_u32(), "duration");
        let _duration_code = or_bail!(r.try_u32(), "duration_code");
        let title = or_bail!(r.try_cstr(), "title");
        let description = or_bail!(r.try_cstr(), "description");
        let has_rewards = or_bail!(r.try_u8(), "has_rewards") != 0;
        let element_count = or_bail!(r.try_u32(), "element_count");
        if element_count != 0 {
            tracing::warn!(
                "EQ: OP_TaskSelectWindow: task_id={task_id} has element_count={element_count} \
                 (nested ActivityInformation not modeled) — bailing out of this packet"
            );
            return;
        }
        offers.push(eqoxide_core::game_state::TaskOffer { task_id, npc_id: task_giver, title, description, has_rewards });
    }
    gs.task_offers = offers;
}

// ── Per-opcode helpers ────────────────────────────────────────────────────────

fn apply_new_spawn(gs: &mut GameState, payload: &[u8]) {
    let (info, _) = match parse_rof2_spawn(payload) {
        Some(v) => v,
        // AGENT-HONESTY (#407): surface a failed OP_NewSpawn parse instead of silently discarding it.
        None => {
            let preview_end = 32.min(payload.len());
            tracing::warn!(
                "EQ: OP_NewSpawn FAILED to parse ({} byte payload) — this entity is MISSING from the \
                 roster (agent-honesty #407). First bytes: {:02x?}",
                payload.len(), &payload[..preview_end]
            );
            return;
        }
    };
    {
        let name = info.name.clone();
        // If this new spawn is an NPC corpse, queue it for auto-looting. (The dead/Lying flagging that
        // lays the corpse down is now done for ALL spawn paths inside `register_spawn` — #253.)
        let sid = info.spawn_id;
        if info.npc != 0 && name.to_lowercase().contains("corpse") {
            tracing::info!("EQ: NPC corpse spawned: id={} name={:?} → queuing for loot", sid, name);
            gs.pending_loot.push_back(sid);
            if gs.loot_queued_at.is_none() {
                gs.loot_queued_at = Some(std::time::Instant::now());
            }
            gs.log_msg("combat", &format!("Corpse found: {} — auto-looting…",
                name.replace("_corpse", "").replace('_', " ")));
        }
        register_spawn(gs, info);
    }
}

fn apply_delete_spawn(gs: &mut GameState, payload: &[u8]) {
    if payload.len() >= 4 {
        let id = WireReader::new(payload, "OP_DeleteSpawn").u32();
        gs.remove_entity(id);
    }
}

fn apply_position_update(gs: &mut GameState, payload: &[u8]) {
    let Some(upd) = decode_position_update(payload) else { return; };
    let sid = upd.spawn_id as u32;
    if sid == gs.player_id {
        // The wire z is the MODEL-ORIGIN datum ~3.1u above the feet; our own gs.player_z (mirrored
        // from the controller) is FOOT level, so convert at this boundary (#522). Without this a
        // server reposition (`#goto`, translocator) arrives 3.1u above the floor: the controller
        // then "falls" the offset, re-streams its foot z, and the two datums fight a permanent ~3u
        // standoff (#516's "contested Z" — both sides were right, in different datums). Entity
        // positions (the else-branch) stay in wire datum; the render layer floor-snaps them.
        let z_foot = upd.z - eqoxide_core::coord::WIRE_Z_OFFSET;
        let dx = upd.x - gs.player_x;
        let dy = upd.y - gs.player_y;
        let dz = z_foot - gs.player_z;
        // Small deltas during movement are NORMAL client/server sync lag (≈ run speed × update
        // interval, so up to ~6u) — they only adjust the logical position (the visual is driven by
        // the WASD override / lerp), so they don't jerk the character. Only surface + count GENUINE
        // corrections (anti-cheat snaps, wall clips, teleports), which are much larger.
        const CORRECTION_SQ: f32 = 144.0; // 12u — above normal movement jitter, below real rubber-bands
        if dx * dx + dy * dy > CORRECTION_SQ {
            tracing::info!("SERVER_CORRECT: player pos ({:.1},{:.1},{:.1}) → ({:.1},{:.1},{:.1}) delta ({:.1},{:.1},{:.1})",
                      gs.player_x, gs.player_y, gs.player_z, upd.x, upd.y, upd.z, dx, dy, dz);
            gs.log_msg("zone", &format!("Server corrected position by ({:.0},{:.0},{:.0})", dx, dy, dz));
            gs.server_corrections = gs.server_corrections.wrapping_add(1);
        }
        gs.player_x = upd.x;
        gs.player_y = upd.y;
        gs.player_z = z_foot; // foot datum internally (#522)
        // #513: the server has now told us where we are — distances derived from our position are
        // real from here on (before this they'd be measured from the origin).
        gs.player_pos_known = true;
        // #660 B2: the SERVER has now told us where we are, so the position is no longer the
        // client's crossing guess. This is the ONLY kind of event that clears it — the zone echo
        // settles which ZONE, not where in it.
        gs.position_provisional_since = None;

        // Keep the player's heading live from real server position updates.
        gs.player_heading = upd.heading;
    } else if let Some(e) = gs.world.entities.get_mut(&sid) {
        e.x = upd.x;
        e.y = upd.y;
        // Wire→foot datum (#522, see coord::WIRE_Z_OFFSET): the wire z is the model-origin datum
        // ~3.1u above the feet, so subtract to store FOOT — the one datum everything internal uses
        // (self gs.player_z, collision) and every agent-facing position reports. Keeping
        // entities in wire datum while self is foot would make /observe report two entities on one
        // plank at heights 3u apart. Floating entities — boats AND Flying mobs — skip the
        // server's Z-offset (Mob::FixZ early-returns for GetIsBoat + flymode==Flying), so their wire
        // z is already at the reported datum; don't shift them (boats would sink; flying NPCs would
        // read 3u low — #548). We derive the skip from the entity's CURRENT is_boat+flymode (kept
        // live by the OP_SpawnAppearance type-19 handler, #578), NOT a frozen bool. NB this uses the
        // POSITION-UPDATE rule, which SUBTRACTS for Levitating(2): a Levitating NPC only sends
        // position updates while patrolling, and the server bakes GetZOffset into a patrolling
        // Levitator's z via UpdatePathGround (Mob::FixZ early-returns only for Flying, not Levitating)
        // — so its update z, unlike its stationary spawn z, carries the offset (#578 residual b).
        e.z = eqoxide_core::coord::wire_z_to_foot(
            upd.z,
            eqoxide_core::coord::position_update_skips_wire_z_offset(e.is_boat, e.flymode));
        e.motion.observe([e.x, e.y, e.z], std::time::Instant::now());
        e.heading = upd.heading;
        // #643: a position update carries GAIT (a speed code), NOT a pose. It goes in its own
        // typed field; `e.pose` is deliberately left alone here. Before the split these shared
        // one `u32`, so the first position update permanently destroyed the pose value.
        e.gait = Some(Gait::from_wire_10bit(upd.animation));
        tracing::debug!("EQ: npc_pos id={} name={} pos=({:.1},{:.1},{:.1})", sid, e.name, e.x, e.y, e.z);
    } else {
        tracing::debug!("EQ: npc_pos id={} NOT IN ENTITY MAP (known: {})", sid, gs.world.entities.len());
    }
}

/// OP_HPUpdate: the EXACT current/max HP of one spawn. The server sends it to the owning client
/// only (see `apply_mob_health` below for the full argument), so in practice the only one this
/// client receives carries its own `spawn_id` — and `GameState::update_hp`'s
/// `spawn_id == player_id` test is what recognises it.
///
/// **#1006 — `spawn_id` must be widened from an UNSIGNED field.** `HPUpdate_S::spawn_id` is `u16`,
/// so `as u32` here is value-preserving. It was `i16` (EQEmu's spelling of the same slot), and from
/// a signed field this same `as u32` sign-extends: any id above 32767 would arrive as `0xFFFF_xxxx`,
/// the self-match would never fire for the life of that spawn, and self HP would pin at its last
/// value with no error and nothing to distinguish it from "the server sent nothing". See
/// `HPUpdate_S`'s doc for why the field is unsigned on the wire despite the server header, and for
/// why this is latent rather than live today.
fn apply_hp_update(gs: &mut GameState, payload: &[u8]) {
    if payload.len() >= SIZE_HP_UPDATE {
        let hp = unsafe { safe_read::<HPUpdate_S>(payload) };
        gs.update_hp(hp.spawn_id as u32, hp.cur_hp as i32, hp.max_hp);
    }
}

/// OP_MobHealth: the PERCENT-only HP update, and the ONLY way any entity's HP other than your own
/// reaches this client. The exact-HP `OP_HPUpdate` goes to the owning client and to nobody else.
///
/// **#1028 — the parenthetical this replaces was false in both halves.** It read *"the server only
/// sends the full OP_HPUpdate to self/group/pet"*, which told the next reader that a group member's
/// exact HP arrives over `OP_HPUpdate` (it never does — a group-HP feature would look like a decode
/// bug rather than the missing feature it is), and it misstated why this handler exists: it is
/// needed for EVERY other entity, not merely for mobs you are not grouped with.
///
/// What the server actually does, read from the EQEmu tree at `f9129e5e`:
///
/// * `Mob::SendHPUpdate` (`zone/mob.cpp`) has exactly ONE `OP_HPUpdate` emit. It is inside
///   `if (IsClient())` and delivers via `CastToClient()->QueuePacket(&p)` — that one client.
///   `OP_HPUpdate` appears nowhere else in `zone/` (the only other hits are the opcode tables and a
///   Lua binding), so there is no second exact-HP path to be grouped or petted into.
/// * Everything after that branch builds the PERCENT packet — `Mob::CreateHPPacket` sets opcode
///   `OP_MobHealth` and writes `GetHPRatio()` — and fans *that* out: to clients targeting or
///   x-targeting the mob (`QueueClientsByTarget`/`QueueClientsByXTarget`, both called with
///   `iSendToSender = false`, and `EntityList::QueueClientsByTarget` in `zone/entity.cpp`
///   additionally skips the sender with its own `c != sender` guard), to the mob's group
///   (`Group::SendHPPacketsFrom` in `zone/groups.cpp`, which calls the same `CreateHPPacket`), to
///   its raid, and to a pet's owner (`GetOwner()->CastToClient()->QueuePacket(&hp_packet, ...)`).
///
/// So group members and a pet's owner DO get a fan-out — of this percent packet. Exact HP for
/// anyone but yourself is not on the wire at all.
///
/// Without this handler, a fought mob's `hp_pct` — and thus `target_hp_pct` — stays frozen at its
/// seeded value for the whole fight (eqoxide#51).
fn apply_mob_health(gs: &mut GameState, payload: &[u8]) {
    if payload.len() >= SIZE_MOB_HEALTH {
        let mh = unsafe { safe_read::<MobHealth_S>(payload) };
        // #1006: `MobHealth_S::spawn_id` is `u16`, so this widening is value-preserving. From the
        // `i16` it used to be, an id above 32767 sign-extends and this percent lands on no entity
        // at all — a mob's `hp_pct` silently frozen. Same trap as `apply_hp_update` above.
        gs.update_hp_pct(mh.spawn_id as u32, mh.hp as f32);
    }
}

/// OP_MoveItem inbound handler. Historically (pre-#320 dual-GameState split) `/v1/inventory/move`
/// also looped a synthetic 8-byte `from_slot(i32 LE) + to_slot(i32 LE)` copy of the move through
/// this same dispatch to mirror it into a separate render-thread GameState. That channel is gone —
/// today `/v1/inventory/move` calls `gs.move_item()` directly at the send site (see
/// `action_loop::drain_move_item`), so the 8-byte branch below is unreachable. It's kept rather than
/// deleted because the length guard is doing real, still-needed work for the OTHER caller of this
/// arm: the server DOES send `OP_MoveItem` to the client in other flows (trade, autostack, resync —
/// EQEmu `zone/trading.cpp`, `zone/inventory.cpp`, `zone/client.cpp`) as a 28-byte `MoveItem_Struct`,
/// which reaches this same handler via `apply_packet`. Decoding that wire struct's first 8 bytes as
/// (from,to) would relocate slot 0 into a garbage slot and corrupt the inventory, so the exact-length
/// guard below intentionally ignores it (real inventory changes for those flows arrive via
/// OP_CharInventory / OP_ItemPacket instead). (eqoxide#141, #321)
fn apply_move_item(gs: &mut GameState, payload: &[u8]) {
    if payload.len() != 8 { return; } // unreachable in production (see doc above); guards the real 28-byte case
    let from = i32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let to   = i32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    gs.move_item(from, to);
}

fn apply_new_zone(gs: &mut GameState, payload: &[u8]) {
    // Length-check BEFORE the one-shot below: a truncated OP_NewZone must not consume the zone-in's
    // single apply, or the real one that follows would be swallowed and we'd keep the PREVIOUS zone's
    // name/id/safe point/underworld clamp (#150) for the whole session.
    if payload.len() < SIZE_NEW_ZONE { return; }
    // Apply at most once per zone-server session (#322). A zone-in delivers OP_NewZone twice — the
    // server sends it while handling OP_ZoneEntry and again in reply to the OP_ReqNewZone we send on
    // OP_Weather — and the second copy arrives AFTER OP_ReqClientSpawn, while the spawn/door stream
    // it requested is landing. Re-running the clears below would wipe that stream (missing NPCs and
    // doors after zoning), and re-log "Entered <zone>" + a second navigate/zone event. Both copies
    // carry identical zone fields, so there is nothing to redo.
    if gs.world.new_zone_applied { return; }
    gs.world.new_zone_applied = true;
    // DO NOT purge spawns/doors here (#527rc, agent-honesty). Verified against EQEmu's wire ordering
    // (common/patches/rof2.cpp ENCODE(OP_ZoneSpawns):4575-4934 splits the near-bulk into a burst of
    // individual OP_ZoneEntry packets; zone/client_packet.cpp Handle_Connect_OP_ZoneEntry queues the
    // self-spawn + every ≤600u near spawn via default-arg FastQueuePacket — i.e. sent IMMEDIATELY —
    // and only THEN queues the first OP_NewZone): the near spawns (Katie, the guards standing next to
    // you) arrive on the reliable stream STRICTLY BEFORE this first OP_NewZone. A purge here therefore
    // wiped every already-registered near spawn, leaving only the far/delayed spawns (held server-side
    // until after OP_ClientReady) — a silently-incomplete world where nearby entities are invisible.
    // The correct, race-free purge is `begin_zone_in`, called at the TOP of every zone-entry handshake
    // (login.rs ReconnectZone; gameplay.rs run_zone_entry_handshake) BEFORE we even send OP_ZoneEntry,
    // so no NEW-zone spawn can arrive before it and nothing STALE from the prior zone can arrive after
    // it (each zone-in is a fresh zone-server session). #270's stale-entity concern is fully covered
    // there; re-clearing here only ever destroyed live data. sync_entities full-replaces the observation maps.
    // RoF2 NewZone_Struct (rof2_structs.h, 948 bytes). Use direct byte offsets
    // to avoid struct-padding issues with the packed 948-byte layout.
    // zone_short_name[128] @ offset 64
    let zs_end = 64 + payload[64..192].iter().position(|&b| b == 0).unwrap_or(128);
    gs.world.zone_name = String::from_utf8_lossy(&payload[64..zs_end]).into_owned();
    // safe_y @ 588, safe_x @ 592, safe_z @ 596
    gs.world.safe_y = f32::from_le_bytes([payload[588], payload[589], payload[590], payload[591]]);
    gs.world.safe_x = f32::from_le_bytes([payload[592], payload[593], payload[594], payload[595]]);
    gs.world.safe_z = f32::from_le_bytes([payload[596], payload[597], payload[598], payload[599]]);
    // underworld (min-z floor) @ 608 — below this the server does a ZoneToBindPoint recovery (#150).
    gs.world.zone_underworld = Some(f32::from_le_bytes([payload[608], payload[609], payload[610], payload[611]]));
    // zone_id @ 852
    gs.world.zone_id = u16::from_le_bytes([payload[852], payload[853]]);
    // Distance fog (eqoxide#517): fog_red/green/blue[4] @471/475/479 (slot 0 only — see the KB doc
    // on the 4-slot semantics), fog_minclip/maxclip[4] @484/500 (slot 0 = first f32 of each array),
    // fog_density @916 (single scalar). A degenerate/zero clip range means "no fog" for this zone,
    // matching the native client's hard FOGENABLE-off toggle — don't invent a fog look (#517 asks
    // us to respect the zone's actual values, not hardcode one).
    let fog_minclip = f32::from_le_bytes([payload[484], payload[485], payload[486], payload[487]]);
    let fog_maxclip = f32::from_le_bytes([payload[500], payload[501], payload[502], payload[503]]);
    gs.world.zone_fog = if fog_maxclip > fog_minclip {
        Some(eqoxide_core::game_state::ZoneFog {
            color:   [payload[471], payload[475], payload[479]],
            minclip: fog_minclip,
            maxclip: fog_maxclip,
            density: f32::from_le_bytes([payload[916], payload[917], payload[918], payload[919]]),
        })
    } else {
        None
    };
    gs.world.zone_changed = true;
    let entered = format!("Entered {}", gs.world.zone_name);
    gs.log_msg("zone", &entered);
    // Surface zone changes on the async event feed (GET /v1/events/navigate or /all) so an agent
    // driving the client hears "I just zoned" as soon as it happens — including server-initiated
    // zone changes and cross-zone respawns. `directed` since it concerns us.
    gs.push_event("navigate", "zone", "system", true, &entered);
}

fn apply_zone_spawns(gs: &mut GameState, payload: &[u8]) {
    // RoF2 OP_ZoneSpawns: stream of variable-length spawn records.
    let mut offset = 0usize;
    let mut registered = 0usize;
    while offset < payload.len() {
        match parse_rof2_spawn(&payload[offset..]) {
            Some((info, consumed)) => {
                register_spawn(gs, info);
                offset += consumed;
                registered += 1;
                // A zero-length parse would spin forever — treat it as a desync and stop loudly.
                if consumed == 0 {
                    tracing::warn!(
                        "EQ: OP_ZoneSpawns parse consumed 0 bytes at offset {offset} — stopping to \
                         avoid an infinite loop ({registered} spawn(s) registered so far)"
                    );
                    break;
                }
            }
            // AGENT-HONESTY (#407): a variable-length record failed to parse. Spawn records have no
            // length prefix, so we cannot resync to the next record boundary — but we MUST NOT drop
            // the remaining roster SILENTLY. A silent `break` here is exactly the "world model is
            // silently incomplete" failure the honesty invariant forbids: an agent asks for an
            // in-zone NPC and is told it doesn't exist. Surface the drop loudly (with a byte preview)
            // so a debug run pinpoints the offending record instead of the roster just going short.
            None => {
                let rem = payload.len() - offset;
                let preview_end = (offset + 32).min(payload.len());
                tracing::warn!(
                    "EQ: OP_ZoneSpawns parse FAILED on the record at offset {offset} of {} \
                     ({rem} bytes remain) after registering {registered} spawn(s) — the rest of \
                     this packet's roster is DROPPED (agent-honesty #407). First bytes: {:02x?}",
                    payload.len(), &payload[offset..preview_end]
                );
                break;
            }
        }
    }
}

fn apply_zone_entry(gs: &mut GameState, payload: &[u8]) {
    // RoF2: OP_ZoneEntry is sent ONCE PER SPAWN (not just for the player). EQEmu's
    // ENCODE(OP_ZoneEntry) forwards directly to ENCODE(OP_ZoneSpawns), which emits
    // one new EQApplicationPacket(OP_ZoneEntry, ...) containing a single Spawn_Struct
    // for each entity in the zone (eqemu:common/patches/rof2.cpp@5dc093fe5:4542/4575/4660). Register every one of
    // them; `register_spawn` handles player-self detection internally.
    match parse_rof2_spawn(payload) {
        Some((info, _)) => {
            tracing::debug!("EQ: ZONE_ENTRY spawn id={} name='{}' npc={} pos=({:.1},{:.1},{:.1})",
                info.spawn_id, info.name, info.npc, info.x, info.y, info.z);
            register_spawn(gs, info);
        }
        // AGENT-HONESTY (#407): each OP_ZoneEntry carries exactly one spawn. If it fails to parse we
        // used to `if let Some(..)` past it — the entity then vanished from the roster with NO signal
        // (untargetable/unhailable though it's really in the zone and barking in chat). Log the drop
        // loudly with a byte preview so it is diagnosable rather than a silent hole in the world model.
        None => {
            let preview_end = 32.min(payload.len());
            tracing::warn!(
                "EQ: OP_ZoneEntry spawn FAILED to parse ({} byte payload) — this entity is MISSING \
                 from the roster (agent-honesty #407). First bytes: {:02x?}",
                payload.len(), &payload[..preview_end]
            );
        }
    }
}

/// EQ class id (1..=16) → name. From EQEmu common/classes.h.
///
/// Definition moved DOWN into `eqoxide-core` (#544 Step 2h) so the agent-ops layer can resolve it
/// without up-referencing `eq_net`; re-exported here so `crate::packet_handler::class_name`
/// keeps resolving unchanged.
pub use eqoxide_core::race_class::class_name;

/// Useful fields parsed from the RoF2 PlayerProfile_Struct wire packet.
pub struct ProfileInfo {
    pub level: u32,
    pub class_id: u32,
    pub coin: [u32; 4],  // platinum, gold, silver, copper
    pub stats: [u32; 7], // STR, STA, CHA, DEX, INT, AGI, WIS
    pub mem_spells: [u32; 9], // 9 memorized spell-gem ids; 0xFFFFFFFF = empty
    /// Current HP from the profile (rof2_structs.h /*00948*/ cur_hp; before `disciplines` so the
    /// struct offset is correct). The profile carries no max_hp (it's derived), so the caller seeds
    /// max_hp = cur_hp (full at zone-in) until the first real OP_HPUpdate. (eqoxide#19)
    pub cur_hp: u32,
    /// Current mana from the profile (rof2_structs.h /*00944*/ mana; just before cur_hp, also before
    /// `disciplines` so the offset is reliable). 0 for non-casters. No max in the profile — seeded
    /// = cur (full at zone-in), then OP_ManaChange tracks current. (eqoxide#27)
    pub cur_mana: u32,
}

/// Parse the RoF2 PlayerProfile_Struct wire packet for the fields needed by the HUD/API.
///
/// All byte offsets are from EQEmu common/patches/rof2.cpp ENCODE(OP_PlayerProfile) —
/// the encode uses sequential WriteUInt32/WriteFloat/WriteUInt8 calls without padding,
/// so these are WIRE offsets (not struct compiler offsets):
///
///   @16:   gender (u8)
///   @17:   race (u32)
///   @21:   class_ (u8)
///   @22:   level (u8)
///   @184:  equipment[9] visual slots — Texture_Struct (20B each), first u32 = Material
///          Slots: helm(0) chest(1) arms(2) wrists(3) hands(4) legs(5) feet(6) primary(7) secondary(8)
///   @808:  tint_count (u32) = 9
///   @812:  item_tint[9] — Tint_Struct (4B each): Blue(u8), Green(u8), Red(u8), UseTint(u8)
///   @952:  STR(u32), STA@956, CHA@960, DEX@964, INT@968, AGI@972, WIS@976
///   @1008: aa_count(u32)=300, aa_array[300]×12B  — (passes through to other fixed fields)
///   @9380: mem_spell_count(u32)=16
///   @9384: mem_spells[16] (int32 each; 0xFFFF_FFFF = empty gem)
///   @12869: platinum(u32), gold@12873, silver@12877, copper@12881
///
/// Returns None if the payload is too short to contain even the basic stats block (@976).
/// Coin and mem_spells default to zeros/empty when the payload is shorter than their offsets.
pub fn parse_player_profile(payload: &[u8]) -> Option<ProfileInfo> {
    // Minimum: WIS at @976 needs @976+4 = @980 bytes.
    if payload.len() < 980 { return None; }
    let u32_at = |o: usize| u32::from_le_bytes([payload[o], payload[o + 1], payload[o + 2], payload[o + 3]]);
    let class_id = payload[21] as u32;
    let level    = payload[22] as u32;
    let stats = [
        u32_at(952), u32_at(956), u32_at(960), u32_at(964),
        u32_at(968), u32_at(972), u32_at(976),
    ];
    // NOTE on offsets past @952: RoF2 *streams* OP_PlayerProfile (rof2.cpp
    // ENCODE(OP_PlayerProfile)), so the rof2_structs.h struct offsets are only
    // valid up to `disciplines`. ENCODE writes structs::MAX_PP_DISCIPLINES = 300
    // disciplines, but the struct reserves only 200 (/*05124*/ disciplines, 800B),
    // a 100-entry / +400-byte undercount. Every field after disciplines therefore
    // sits 400 bytes later on the wire than its struct comment claims.
    // (Stats @952 and earlier are *before* disciplines, so they stay correct.)

    // mem_spells[0..9]: first 9 of the 16 spell gem slots.
    // rof2_structs.h /*09384*/ + 400 = @9784.
    let mem_spells = if payload.len() >= 9784 + 9 * 4 {
        let mut m = [0xFFFF_FFFFu32; 9];
        for (i, slot) in m.iter_mut().enumerate() { *slot = u32_at(9784 + i * 4); }
        m
    } else { [0xFFFF_FFFFu32; 9] };
    // coin: rof2_structs.h /*12869*/ platinum + 400 = @13269 (gold 13273, silver
    // 13277, copper 13281). Reading @12869 landed in the buff array → garbage coin.
    let coin = if payload.len() >= 13285 {
        [u32_at(13269), u32_at(13273), u32_at(13277), u32_at(13281)]
    } else { [0u32; 4] };
    // cur_hp: rof2_structs.h /*00948*/ — before `disciplines`, so the struct offset is correct
    // (same reliable region as stats@952). The len>=980 check above already guarantees @948 is read.
    let cur_hp = u32_at(948);
    // mana: rof2_structs.h /*00944*/ — 4 bytes before cur_hp@948, same reliable pre-disciplines region.
    let cur_mana = u32_at(944);
    Some(ProfileInfo { level, class_id, stats, coin, mem_spells, cur_hp, cur_mana })
}

/// RoF2 `BeginCast_Struct` (10 bytes, EQEmu eqemu:common/patches/rof2_structs.h@7ab909ee4:719):
///   /*00*/ uint32 spell_id;  /*04*/ uint16 caster_id;  /*06*/ uint32 cast_time; (ms)
/// The old Titanium-style read (caster u16@0, spell u16@2, cast_ms u32@4) misaligned every field —
/// cast_ms straddled caster_id + the low half of cast_time, yielding the ~108-hour phantom cast bar
/// (eqoxide#222). Returns (caster_id, spell_id, cast_ms).
pub fn parse_begin_cast(p: &[u8]) -> Option<(u16, u32, u32)> {
    if p.len() < 10 { return None; }
    let spell_id  = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    let caster_id = u16::from_le_bytes([p[4], p[5]]);
    let cast_ms   = u32::from_le_bytes([p[6], p[7], p[8], p[9]]);
    Some((caster_id, spell_id, cast_ms))
}

/// `ManaChange_Struct` (EQEmu eqemu:common/eq_packet_structs.h@5dc093fe5:462 — no RoF2 ENCODE, sent raw):
///   /*00*/ uint32 new_mana;  /*04*/ uint32 stamina;  /*08*/ uint32 spell_id;
///   /*12*/ uint8  keepcasting;  /*13*/ uint8 padding[3];  /*16*/ int32 slot;
/// Returns `(new_mana, stamina, spell_id, keepcasting)`. `stamina` is the player's CURRENT
/// endurance — this packet fires on every mana-OR-endurance change, for every class
/// (`Client::CheckManaEndUpdate`), so it doubles as a cheap endurance trickle (#1127; see
/// `GameState::set_endurance_current`). `keepcasting == 0` means "the cast STOPPED" — the
/// server sends it from `Mob::StopCasting` (eqemu:zone/spells.cpp@7ab909ee4:1369) and `Mob::SendSpellBarEnable`
/// (eqemu:zone/spells.cpp@7ab909ee4:5752) on *every* cast end (completed, interrupted, or fizzled), naming the
/// spell that ended. The 4-byte prefix is still accepted (mana only, no stamina) so a short
/// packet can't silently drop the mana update. (eqoxide#348)
/// `(new_mana, stamina, spell_id, keepcasting)` — named so the signature below stays under
/// clippy's `type_complexity` threshold; see [`parse_mana_change`]'s own doc for what each field
/// means.
type ManaChangeFields = (u32, Option<u32>, Option<u32>, Option<u8>);

pub fn parse_mana_change(p: &[u8]) -> Option<ManaChangeFields> {
    if p.len() < 4 { return None; }
    let new_mana = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    if p.len() < 8 { return Some((new_mana, None, None, None)); }
    let stamina = u32::from_le_bytes([p[4], p[5], p[6], p[7]]);
    if p.len() < 13 { return Some((new_mana, Some(stamina), None, None)); }
    let spell_id = u32::from_le_bytes([p[8], p[9], p[10], p[11]]);
    Some((new_mana, Some(stamina), Some(spell_id), Some(p[12])))
}

/// `EnduranceUpdate_Struct` (EQEmu eqemu:common/eq_packet_structs.h@5dc093fe5:1469 — no RoF2 ENCODE, sent raw):
///   /*00*/ uint32 cur_end;  /*04*/ uint32 max_end;  /*08*/ uint16 spawn_id;
/// Sent by `Client::SendEnduranceUpdate` (eqemu:zone/client.cpp@5dc093fe5:2506), called from
/// `CheckManaEndUpdate` (eqemu:zone/client.cpp@5dc093fe5:2416-2450) alongside OP_ManaChange whenever mana or
/// endurance changes, for every class. Unlike OP_ManaChange's `stamina` field, this carries a
/// REAL max directly — the authoritative source for both fields (#1127). Returns
/// `(cur_end, max_end, spawn_id)`.
pub fn parse_endurance_update(p: &[u8]) -> Option<(u32, u32, u16)> {
    if p.len() < 10 { return None; }
    let cur_end = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    let max_end = u32::from_le_bytes([p[4], p[5], p[6], p[7]]);
    let spawn_id = u16::from_le_bytes([p[8], p[9]]);
    Some((cur_end, max_end, spawn_id))
}

pub fn apply_endurance_update(gs: &mut GameState, p: &[u8]) {
    // Self-only: like OP_HPUpdate, this names the character it's about via spawn_id, and the
    // client only ever receives its OWN endurance this way (SendEnduranceUpdate is called on the
    // Client object driving the change, i.e. from the owning connection). Guard anyway in case
    // spawn_id is ever 0 before the player id is known.
    if let Some((cur_end, max_end, spawn_id)) = parse_endurance_update(p) {
        if gs.player_id != 0 && spawn_id as u32 != gs.player_id { return; }
        gs.set_endurance(cur_end as i32, max_end as i32);
    }
}

pub fn parse_memorize_spell(p: &[u8]) -> Option<(u32, u32, u32)> {
    if p.len() < 12 { return None; }
    let r = |o: usize| u32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]);
    Some((r(0), r(4), r(8)))
}

/// `InterruptCast_Struct` (EQEmu eqemu:common/eq_packet_structs.h@5dc093fe5:446 — no RoF2 ENCODE, sent raw):
///   /*00*/ uint32 spawnid;  /*04*/ uint32 messageid;  /*08*/ char message[0];
/// `messageid` is an eqstr id that says WHY the cast ended: SPELL_FIZZLE (173) / MISS_NOTE (180) =
/// a fizzle, INTERRUPT_SPELL (439) = a true interrupt (eqemu:zone/spells.cpp@7ab909ee4:1299-1314). Returns
/// `(spawnid, messageid)`; the old parse read only `spawnid` and threw the reason away, which is
/// why the client could never tell a fizzle from an interrupt. (eqoxide#348)
pub fn parse_interrupt_cast(p: &[u8]) -> Option<(u32, u32)> {
    if p.len() < 8 { return None; }
    let r = |o: usize| u32::from_le_bytes([p[o], p[o + 1], p[o + 2], p[o + 3]]);
    Some((r(0), r(4)))
}

fn apply_player_profile(gs: &mut GameState, payload: &[u8]) {
    // ── RoF2 PlayerProfile early fixed fields ──────────────────────────────────
    // rof2.cpp ENCODE(OP_PlayerProfile) / rof2_structs.h:
    //   @16: gender(u8), @17: race(u32), @21: class_(u8), @22: level(u8)
    if payload.len() >= 23 {
        let gender   = payload[16];
        let race     = u32::from_le_bytes([payload[17], payload[18], payload[19], payload[20]]);
        let class_id = payload[21] as u32;
        let level    = payload[22] as u32;
        gs.player_gender = gender;
        let race_code = eq_race_to_code(race).to_string();
        if !race_code.is_empty() { gs.player_race = race_code; }
        gs.player_race_id = race;
        let cls = class_name(class_id);
        if !cls.is_empty() { gs.player_class = cls.to_string(); }
        if (1..=65).contains(&level) { gs.player_level = level; }
        tracing::info!("EQ: PlayerProfile: level={} class={} race={} gender={}",
            level, cls, race, gender);
    }

    // ── Stats, coin, mem_spells (fixed offsets, no variable-length content before them) ──
    if let Some(p) = parse_player_profile(payload) {
        // Coin reconciliation against the server's authoritative figure (#361): a merchant buy the
        // server silently refused (inventory-full/LORE — no echo of any kind reaches the client
        // for either, EQEmu zone/client_packet.cpp ~14198-14303) can leave `gs.coin` diverged from
        // reality with nothing else to correct it. Only reconcile when this payload actually
        // carried the coin block (>=13285 — see `parse_player_profile`'s offset comment); a
        // short/legacy-length payload leaves `p.coin` at the parser's zero sentinel, which is not
        // a real reading and must not overwrite (or be compared against) the real balance.
        if payload.len() >= 13285 {
            if let Some(prior) = gs.reconcile_coin(p.coin) {
                let warn = format!(
                    "Coin desync detected on zone-in: local balance was {}p {}g {}s {}c but the \
                     server says {}p {}g {}s {}c (a merchant refusal likely charged or withheld \
                     coin without telling us) — correcting to the server's figure",
                    prior[0], prior[1], prior[2], prior[3],
                    p.coin[0], p.coin[1], p.coin[2], p.coin[3],
                );
                gs.log_msg("merchant", &warn);
                gs.push_event("merchant", "coin_desync", "", true, &warn);
                tracing::warn!("EQ: PlayerProfile coin reconciliation found a desync: {:?} -> {:?}", prior, p.coin);
            }
        } else {
            gs.coin = p.coin; // legacy/short payload: no real coin block, preserve prior behavior
        }
        gs.stats = p.stats;
        gs.mem_spells = p.mem_spells;
        // Seed the player's own HP. The server only sends a self OP_HPUpdate when HP *changes*
        // (EQEmu Mob::SendHPUpdate), so without this the player's hp stays 0/0 at full health
        // forever — the HUD/API show no health (eqoxide#19). The profile has no max_hp (derived),
        // so use cur_hp as the initial max (full at zone-in); the first real OP_HPUpdate then
        // supplies the true max. Don't clobber a max already learned from an OP_HPUpdate.
        if p.cur_hp > 0 {
            gs.cur_hp = p.cur_hp as i32;
            if gs.max_hp <= 0 { gs.max_hp = p.cur_hp as i32; }
            gs.hp_pct = (gs.cur_hp as f32 / gs.max_hp.max(1) as f32) * 100.0;
            // #1005: `p.cur_hp` IS server-sent, but the profile carries no max — so when max is
            // unknown it is seeded = cur and the `hp_pct` two lines up reads 100 for a character
            // that zoned in wounded. The published triple therefore contains a client-derived
            // component until the first real OP_HPUpdate, and this counts as an estimate write. The
            // rule is kept mechanical (this path NEVER confirms) rather than conditional on
            // `max_hp` already being nonzero, because a max learned from an earlier profile seed is
            // itself a guess, and tracking that provenance separately would be a second flag able
            // to drift from this one.
            gs.mark_hp_estimated();
            // A profile with HP means we're alive (respawn/zone-in) → clear death bookkeeping.
            gs.player_dead = false;         // dead pose (eqoxide#61)
            gs.player_dead_since = None;    // respawn safety-net timer (eqoxide#50)
            tracing::info!("EQ: PlayerProfile: seeded hp={}/{} ({:.0}%)", gs.cur_hp, gs.max_hp, gs.hp_pct);
        }
        // Seed mana the same way (eqoxide#27): no max in the profile, so set_mana seeds max = cur
        // (a rested caster is at full mana at zone-in) and OP_ManaChange keeps `cur_mana` live.
        // 0 for non-casters → 0% (correct). Only seed once, before the first OP_ManaChange.
        if gs.max_mana <= 0 {
            gs.set_mana(p.cur_mana as i32);
            if p.cur_mana > 0 {
                tracing::info!("EQ: PlayerProfile: seeded mana={}/{} ({:.0}%)", gs.cur_mana, gs.max_mana, gs.mana_pct);
            }
        }
    }

    // ── Appearance (rof2_structs.h PlayerProfile_Struct) ──────────────────────
    // /*00888*/ haircolor  /*00889*/ beardcolor  /*00894*/ eyecolor1  /*00895*/ eyecolor2
    // /*00896*/ hairstyle  /*00897*/ beard  /*00898*/ face
    if payload.len() >= 899 {
        gs.player_hairstyle = payload[896];
        gs.player_face      = payload[898];
        gs.player_haircolor = payload[888];
        gs.player_beard_color = payload[889];
        gs.player_eye_color1 = payload[894];
        gs.player_eye_color2 = payload[895];
        gs.player_beard = payload[897];
        tracing::debug!("EQ: PlayerProfile: face={} hairstyle={} haircolor={} beard={} beardcolor={} eyes={}/{}",
            gs.player_face, gs.player_hairstyle, gs.player_haircolor, gs.player_beard,
            gs.player_beard_color, gs.player_eye_color1, gs.player_eye_color2);
    }

    // ── Equipment materials @184 + i*20, tints @812 + i*4 ──────────────────────
    // rof2.cpp writes 9 Texture_Struct entries (20B each) starting at @184 for visual
    // slots (helm..secondary). Tint_Struct[9] written at @812 as Color(u32) BGRA each.
    // rof2_structs.h: /*00184*/ Texture_Struct equip_helmet .. equip_secondary,
    //                 /*00812*/ TintProfile item_tint (9 × Tint_Struct)
    // Only overwrite with a real material — spawn's materials take precedence over profile
    // zeros (EQEmu often leaves equipment2 zeroed on zone-in, relying on WearChange later).
    let u32_at = |o: usize| u32::from_le_bytes([payload[o], payload[o+1], payload[o+2], payload[o+3]]);
    for i in 0..9usize {
        let mo = 184 + i * 20;
        if mo + 4 <= payload.len() {
            let mat = u32_at(mo);
            if mat != 0 { gs.player_equipment[i] = mat; }
        }
        let to = 812 + i * 4;
        if to + 4 <= payload.len() {
            // Tint_Struct: Blue=byte0, Green=byte1, Red=byte2, UseTint=byte3 → store as RGB
            let (b_b, g_b, r_b) = (payload[to], payload[to+1], payload[to+2]);
            if r_b != 0 || g_b != 0 || b_b != 0 {
                gs.player_equipment_tint[i] = [r_b, g_b, b_b];
            }
        }
    }

    // ── Skills @04616 (rof2 PlayerProfile_Struct skills[100]) ──────────────────────
    // Only the first NUM_SKILLS ids are real; the rest is wire padding. Exposed via
    // GET /v1/observe/skills and raised by the trainer API (eqoxide#99).
    let mut sk = vec![0u32; eqoxide_core::skills::NUM_SKILLS];
    for (i, slot) in sk.iter_mut().enumerate() {
        let so = 4616 + i * 4;
        if so + 4 <= payload.len() {
            *slot = u32_at(so);
        }
    }
    gs.player_skills = sk;
}

pub fn apply_begin_cast(gs: &mut GameState, p: &[u8]) {
    if let Some((caster_id, spell_id, cast_ms)) = parse_begin_cast(p) {
        // Only the PLAYER's own cast drives the local cast bar. Any OP_BeginCast (a nearby NPC or
        // other player casting) would otherwise set gs.casting — which the UI reads to DISABLE the
        // player's spellcasting (spellbook.rs/spellgems.rs gate on casting.is_none()) and never
        // clears for a non-self cast (only OP_InterruptCast / self memorize resets it). (eqoxide#222)
        if caster_id as u32 != gs.player_id { return; }
        // Sets gs.casting AND pushes a `combat`/`cast_begin` event — casting used to be tracked
        // purely internally, so an agent had no way to learn the cast had even started. (eqoxide#348)
        gs.begin_cast(spell_id, cast_ms);
        gs.push_spell_sound(spell_id, false, None);
    }
}

/// The sentinel spell id `Mob::SendSpellBarDisable` puts in OP_MemorizeSpell (eqemu:zone/client.h@5dc093fe5:99
/// `SPELLBAR_UNLOCK 0x2bc`). It is a spell-bar command, not a spell: never report it as a completed
/// cast. (Nothing in EQEmu currently calls SendSpellBarDisable, but the sentinel is cheap to honor.)
const SPELLBAR_UNLOCK: u32 = 0x2bc;

pub fn apply_mana_change(gs: &mut GameState, p: &[u8]) {
    // OP_ManaChange carries the player's new *current* mana (ManaChange_Struct.new_mana @0); no max.
    // Apply it so the HUD/API mana bar tracks spending/regen. set_mana keeps max as a high-water-mark
    // (the profile seed sets the true max for a rested caster at zone-in). (eqoxide#27)
    let Some((new_mana, stamina, spell_id, keepcasting)) = parse_mana_change(p) else { return };
    gs.set_mana(new_mana as i32);
    // Endurance trickle (#1127) — see `parse_mana_change`'s doc comment and
    // `GameState::set_endurance_current` for why this never lowers a confirmed max.
    if let Some(stamina) = stamina {
        gs.set_endurance_current(stamina as i32);
    }

    // `keepcasting == 1` is the routine mana/endurance update (Client::CheckManaEndUpdate,
    // eqemu:zone/client.cpp@5dc093fe5:2427-2432) — regen, not a cast ending. Only 0 means "the cast stopped".
    if keepcasting != Some(0) { return; }

    // OP_ManaChange(keepcasting=0) is the server's UNIVERSAL cast-end signal: StopCasting
    // (eqemu:zone/spells.cpp@7ab909ee4:1369) and SendSpellBarEnable (eqemu:zone/spells.cpp@7ab909ee4:5752) both send it, on EVERY
    // way a cast can end — completed, interrupted, fizzled, refused, or dropped because
    // SpellFinished returned false. So it is the terminal, deferred by one packet so a following
    // memorize/interrupt/message can still refine WHY it ended.
    //
    // The server also sends it as the TAIL of an interrupt/refusal it has already explained
    // (InterruptSpell → SendSpellBarEnable, eqemu:zone/spells.cpp@7ab909ee4:1314). We reported that outcome on the
    // earlier packet, so the trailing one must not re-arm anything — otherwise the next unnamed
    // failure inherits the spell we just finished reporting. (eqoxide#348)
    if gs.suppress_cast_end {
        gs.suppress_cast_end = false;
        return;
    }

    // The spell that ended. This is the only packet that names a FIZZLED spell — the fizzle is
    // decided in DoCastSpell (eqemu:zone/spells.cpp@7ab909ee4:320) before OP_BeginCast is ever sent (:450), so
    // gs.casting is None by the time "Your spell fizzles!" arrives.
    // (No SPELLBAR_UNLOCK check: OP_ManaChange always carries a REAL spell id — StopCasting sends
    // `casting_spell_id`, SendSpellBarEnable sends the spell it was called with. The sentinel only
    // ever appears in OP_MemorizeSpell.)
    if let Some(spell_id) = spell_id {
        if !eqoxide_core::game_state::gem_is_empty(spell_id) {
            gs.ended_cast_spell = Some((spell_id, std::time::Instant::now()));
        }
    }
    // Arms the terminal only for a cast we believe is IN FLIGHT. `ResetAllCastbarCooldowns`
    // (eqemu:zone/spells.cpp@7ab909ee4:7246, reachable from Lua quest scripts) fires SendSpellBarEnable for EVERY
    // memorized gem while the player is not casting at all — arming on those would invent a burst
    // of phantom cast outcomes. `end_cast_unexplained` no-ops when nothing is casting.
    gs.end_cast_unexplained();
}

/// OP_DeleteSpell reply (#1237): the server echoes our request with `success` set. Memorized gems
/// are not touched by the server, so they are left alone here too.
fn apply_delete_spell(gs: &mut GameState, p: &[u8]) {
    let Some((slot, ok)) = parse_delete_spell(p) else { return };
    if ok {
        gs.push_event("spellbook", "deleted", &slot.to_string(), true, &format!("Deleted the spell in book slot {slot}"));
    } else {
        gs.push_event("spellbook", "delete_failed", &slot.to_string(), true, &format!("Book slot {slot} was already empty"));
    }
}

/// OP_SwapSpell echo (#1237). The server echoes the request with no success flag, so this means
/// "the server answered", not proof that the books were swapped.
fn apply_swap_spell(gs: &mut GameState, p: &[u8]) {
    let Some((from, to)) = parse_swap_spell(p) else { return };
    gs.push_event("spellbook", "swapped", &from.to_string(), true, &format!("Swapped book slots {from} and {to}"));
}

pub fn apply_memorize_spell(gs: &mut GameState, p: &[u8]) {
    if let Some((slot, spell_id, scribing)) = parse_memorize_spell(p) {
        match MemorizeAction::from_wire(scribing) {
            Some(MemorizeAction::Memorize) => {
                if (slot as usize) < 9 {
                    gs.mem_spells[slot as usize] = spell_id;
                    gs.push_ack(ServerAck::SpellMemorized { slot });
                }
            }
            Some(MemorizeAction::Forget) => {
                if (slot as usize) < 9 {
                    gs.mem_spells[slot as usize] = eqoxide_core::game_state::EMPTY_GEM;
                    gs.push_ack(ServerAck::SpellUnmemorized { slot });
                }
            }
            // memSpellSpellbar (eqemu:zone/client.h@5dc093fe5:105) — the server re-enables the spell bar only from
            // the tail of Mob::SpellFinished (eqemu:zone/spells.cpp@7ab909ee4:1803/1824), i.e. the cast COMPLETED.
            // An interrupt/fizzle never sends it (InterruptSpell → OP_InterruptCast + OP_ManaChange
            // only). So this is the authoritative "your spell landed" signal. (eqoxide#348)
            //
            // SPELLBAR_UNLOCK (0x2bc = 700) is a bar COMMAND, not a spell — but 700 is also a legal
            // spell id, so we cannot reject it on value alone or a real cast of spell 700 would
            // never report completion. Treat it as the sentinel only when it is NOT the spell we are
            // currently casting. (In practice nothing in EQEmu calls SendSpellBarDisable, so the
            // sentinel never actually arrives; this just keeps the value-collision honest.)
            //
            // KNOWN IMPRECISION (accepted, #348 review): if a completion of spell 700 arrives LATE
            // — after OP_ManaChange already cleared `casting` — `is_sentinel` sees casting == None
            // and swallows it, so the cast resolves as `cast_ended_unexplained` instead of
            // `cast_completed`. That degrades to an explicit "we don't know why it ended", which is
            // imprecision, not a lie. It affects exactly one spell id and only on a late packet.
            Some(MemorizeAction::Spellbar) => {
                let is_sentinel = spell_id == SPELLBAR_UNLOCK
                    && gs.casting.as_ref().is_none_or(|c| c.spell_id != spell_id);
                if is_sentinel {
                    gs.casting = None;
                } else {
                    let text = format!("You have finished casting {}.", eqoxide_core::spells::name_of(spell_id));
                    gs.finish_cast(spell_id, "cast_completed", &text);
                }
            }
            Some(MemorizeAction::Scribe) | None => {}
        }
    }
}

pub fn apply_interrupt_cast(gs: &mut GameState, p: &[u8]) {
    let Some((spawnid, messageid)) = parse_interrupt_cast(p) else { return };
    // The server ALSO broadcasts an OP_InterruptCast to everyone nearby when someone ELSE's cast
    // breaks (eqemu:zone/spells.cpp@7ab909ee4:1339-1345, with the caster's name appended). Acting on it would clear
    // OUR cast bar because a passing NPC got interrupted — the same class of bug as eqoxide#222.
    if spawnid != gs.player_id { return; }
    // Only a cast we believe is RUNNING can be interrupted. This gate is what keeps a cast-start
    // refusal from being double-reported: the server says "Insufficient Mana to cast this spell!"
    // (OP_SimpleMessage 199) and THEN calls InterruptSpell() → OP_InterruptCast 439
    // (eqemu:zone/spells.cpp@7ab909ee4:484-496). apply_simple_message already published the real reason and cleared
    // `casting`, so the trailing generic "interrupted" here would overwrite a precise outcome with a
    // vague one. (eqoxide#348)
    if gs.casting.is_none() { return; }
    let (kind, text) = match messageid {
        eqoxide_core::game_state::SPELL_FIZZLE | eqoxide_core::game_state::MISS_NOTE =>
            ("cast_fizzled", "Your spell fizzles!".to_string()),
        _ => ("cast_interrupted", "Your spell is interrupted.".to_string()),
    };
    gs.finish_cast(0, kind, &text); // 0 = take the spell from gs.casting / the ended-cast hint
    // InterruptSpell sends OP_InterruptCast and THEN SendSpellBarEnable (eqemu:zone/spells.cpp@7ab909ee4:1299-1314).
    // We have just reported the outcome, so ignore that trailing OP_ManaChange.
    gs.suppress_cast_end = true;
}

/// A server eqstr id that means the player's cast ended badly (or never started). Returns the event
/// `kind` to publish, or None if the message has nothing to do with casting. (eqoxide#348)
fn cast_outcome_for_string_id(string_id: u32) -> Option<&'static str> {
    use eqoxide_core::game_state::{CAST_FAILED_STRING_IDS, MISS_NOTE, SPELL_FIZZLE};
    match string_id {
        // A player fizzle reaches us ONLY as this bare message: Client::CheckFizzle fails inside
        // DoCastSpell, which calls StopCasting() + MessageString(Chat::SpellFailure, SPELL_FIZZLE)
        // and returns *before* OP_BeginCast / any OP_InterruptCast (eqemu:zone/spells.cpp@7ab909ee4:318-345).
        SPELL_FIZZLE | MISS_NOTE => Some("cast_fizzled"),
        // Cast-start refusals (no mana / recast timer / no target / …). The server sends the eqstr
        // and nothing else — previously the cast just vanished. (eqemu:zone/spells.cpp@7ab909ee4:169-241, :484-496)
        id if CAST_FAILED_STRING_IDS.contains(&id) => Some("cast_failed"),
        _ => None,
    }
}

/// OP_ConsentResponse (#1234): a corpse-consent grant or revoke, for the owner and the grantee both.
/// The server sends no text, so the message is built here.
fn apply_consent_response(gs: &mut GameState, p: &[u8]) {
    let Some(r) = crate::protocol::parse_consent_response(p) else { return };
    let me = gs.player_name.clone();
    let kind = if r.granted { "granted" } else { "revoked" };
    let zone = if r.zone.is_empty() { String::new() } else { format!(" in {}", r.zone) };
    let text = match (r.granted, r.owner.eq_ignore_ascii_case(&me)) {
        (true, true) => format!("{} may now drag and loot your corpse{zone}", r.grantee),
        (false, true) => format!("{} may no longer drag or loot your corpse{zone}", r.grantee),
        (true, false) => format!("{} gave you permission to drag and loot their corpse{zone}", r.owner),
        (false, false) => format!("{} withdrew your permission over their corpse{zone}", r.owner),
    };
    let who = if r.owner.eq_ignore_ascii_case(&me) { r.grantee } else { r.owner };
    gs.push_event("consent", kind, &who, r.granted, &text);
}

fn entity_name(gs: &GameState, id: u32) -> String {
    gs.world.entities.get(&id).map(|e| e.name.clone()).unwrap_or_else(|| format!("spawn {id}"))
}

/// OP_RequestDuel (#1234) arriving at us. The server forwards a challenge with both fields naming
/// the challenger (`Handle_OP_RequestDuel` sets `duel_target = duel_initiator`), and it sends the
/// same shape to a challenger as the preface to an accept, with both fields naming the accepter.
/// The two are told apart by our own state: while we have an outgoing challenge to that player the
/// packet is the accept echo, otherwise it is a challenge. A declined challenge clears
/// `duel_outgoing` via `note_duel_declined`, so that player's own challenge then gets through.
fn apply_duel_request(gs: &mut GameState, p: &[u8]) {
    let Some((challenger, _)) = crate::protocol::parse_duel_pair(p) else { return };
    if challenger == 0 || challenger == gs.player_id || gs.duel_opponent.is_some() { return; }
    if gs.duel_outgoing == Some(challenger) { return; }
    gs.duel_challenger = Some(challenger);
    let name = entity_name(gs, challenger);
    gs.push_event("duel", "challenged", &name, true, &format!("{name} challenges you to a duel"));
}

/// String id 1383 (`DUEL_DECLINE`, "%1 has declined your challenge to duel to the death."): the
/// server's only word to a challenger that the challenge was declined.
const DUEL_DECLINE_STRING_ID: u32 = 1383;

/// Our outgoing challenge was declined: forget it and say so.
fn note_duel_declined(gs: &mut GameState, name_arg: Option<&str>) {
    let Some(id) = gs.duel_outgoing.take() else { return };
    let name = match name_arg {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => entity_name(gs, id),
    };
    gs.push_event("duel", "declined", &name, false, &format!("{name} declined your duel challenge"));
}

/// OP_DuelAccept (#1234): the duel is on. The opponent is whichever id is not ours.
fn apply_duel_accept(gs: &mut GameState, p: &[u8]) {
    let Some((a, b)) = crate::protocol::parse_duel_pair(p) else { return };
    let opponent = if a == gs.player_id { b } else { a };
    if opponent == 0 { return; }
    gs.duel_challenger = None;
    gs.duel_outgoing = None;
    gs.duel_opponent = Some(opponent);
    let name = entity_name(gs, opponent);
    gs.push_event("duel", "started", &name, true, &format!("Your duel with {name} has begun"));
}

/// The server sends no duel-end packet; a duel ends when either duelist dies.
fn end_duel_on_death(gs: &mut GameState, dead: u32) {
    let Some(opp) = gs.duel_opponent else { return };
    if dead != opp && dead != gs.player_id { return; }
    let name = entity_name(gs, opp);
    gs.duel_opponent = None;
    gs.push_event("duel", "ended", &name, false, &format!("Your duel with {name} is over"));
}

/// RoF2 Death_Struct wire layout (eq_packet_structs.h — no ENCODE in rof2.cpp so server sends raw):
///   /*000*/ uint32 spawn_id     — dying entity's spawn id
///   /*004*/ uint32 killer_id
///   /*008*/ uint32 corpseid
///   /*012*/ uint32 bindzoneid
///   /*016*/ uint32 spell_id
///   /*020*/ uint32 attack_skill
///   /*024*/ uint32 damage
///   /*028*/ uint32 unknown028
/// (Note: rof2_structs.h swaps attack_skill/bindzoneid at offsets 12/20 vs eq_packet_structs.h,
/// but since OP_Death has no encode, the wire always uses the eq_packet_structs.h ordering.)
pub fn apply_death(gs: &mut GameState, payload: &[u8]) {
    if payload.len() >= SIZE_DEATH {
        let dead = unsafe { safe_read::<Death_S>(payload) }.spawn_id;
        end_duel_on_death(gs, dead);
    }
    if payload.len() < SIZE_DEATH { return; }
    let d = unsafe { safe_read::<Death_S>(payload) };
    let d_id = d.spawn_id;
    let killer_id = d.killer_id; // copy out of the packed struct
    if d_id == gs.player_id {
        // The server sometimes delivers OP_Death for our own spawn twice in quick
        // succession; ignore the duplicate so we don't double-log the slain message or
        // restart the respawn safety-net timer. player_dead_since is cleared once we're
        // alive again (HP restored), so a genuine later death is still processed. (eqoxide#50)
        if gs.player_dead_since.is_some() {
            return;
        }
        gs.player_dead_since = Some(std::time::Instant::now());
        // Capture who killed us and keep it past the respawn so the death overlay can name the
        // killer (#284).
        gs.killed_by = gs.world.entities.get(&killer_id).map(|e| e.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "something".to_string());
        gs.hp_pct    = 0.0;
        gs.player_dead = true; // dead pose (eqoxide#61)
        // Zero cur_hp too: the self-render path derives the dead pose from
        // `cur_hp <= 0 && max_hp > 0` (app.rs), and the death packet — not an
        // OP_HPUpdate — is the authoritative "you died" signal. Without this the
        // player's own model keeps standing. Respawn reseeds cur_hp from the fresh
        // PlayerProfile, so the avatar stands back up automatically. (eqoxide#44)
        gs.cur_hp    = 0;
        // #1005: the DEATH is authoritative (`dead` is published from `player_dead`), but the
        // NUMBER zero is the client's inference from it — no OP_HPUpdate said 0. Mark it, so an
        // agent reading `hp` cannot mistake this inference for a server reading.
        gs.mark_hp_estimated();
        gs.strategy  = "Dead — POST /v1/lifecycle/respawn to revive".into();
        let killer = gs.killed_by.clone();
        tracing::info!("EQ: combat: *** You have been slain by {killer}! ***");
        gs.log_msg("combat", &format!("*** You have been slain by {killer}! *** (POST /v1/lifecycle/respawn to revive at bind)"));
        // Async combat event so an agent learns of its own death immediately (GET /v1/events/combat).
        gs.push_event("combat", "slain", &killer, true,
            &format!("You have been slain by {killer} — POST /v1/lifecycle/respawn to revive"));
    } else {
        let name = gs.world.entities.get(&d_id).map(|e| e.name.clone());
        if let Some(name) = name {
            if let Some((race, female, true)) = gs.world.entities.get(&d_id).map(|e| (e.race_id, e.gender == 1, e.is_npc)) {
                let at = gs.spawn_pos(d_id);
                gs.push_creature_sound(race, female, eqoxide_core::creature_sound::CreatureSound::Die, at);
            }
            if let Some(e) = gs.world.entities.get_mut(&d_id) {
                e.dead      = true;
                e.hp_pct    = 0.0;
                e.pose      = Pose::Lying; // triggers "dead" clip in scene renderer
            }
            tracing::info!("EQ: combat: {} has been slain", name);
            gs.log_msg("combat", &format!("{} has been slain", name));
            // Auto-loot our OWN kills: the NPC corpse reuses the mob's spawn_id, and the server
            // doesn't send OP_BecomeCorpse for these deaths — so queue the corpse here. The
            // gameplay loop sends OP_LootRequest after a short delay (loot-empty corpses are a no-op).
            if killer_id == gs.player_id {
                gs.pending_loot.push_back(d_id);
                if gs.loot_queued_at.is_none() {
                    gs.loot_queued_at = Some(std::time::Instant::now());
                }
                tracing::info!("EQ: auto-loot: queued corpse_id={} ({})", d_id, name);
            }
        }
    }
}

fn apply_exp_update(gs: &mut GameState, payload: &[u8]) {
    if payload.len() >= SIZE_EXP_UPDATE {
        let eu = unsafe { safe_read::<ExpUpdate_S>(payload) };
        gs.set_xp(eu.exp);
        gs.log_msg("exp", "Experience gained");
    }
}

// RoF2 CombatDamage_Struct (rof2_structs.h): target(u16)@0 source(u16)@2 type(u8)@4
// spellid(u32)@5 damage(int32)@9 force(f32)@13 ... (RoF2 widened spellid to u32, so damage is
// at offset 9, not Titanium's 7 — reading it at 7 gave damage<<16, i.e. every value ×65536).
//
// #417: the pure-melee sentinel for `spellid` is `SPELL_UNKNOWN` (0xFFFF = 65535), NOT 0 —
// EQEmu's `Mob::Damage` takes `spell_id` as a `uint16` and every melee call site passes
// SPELL_UNKNOWN explicitly (zone/attack.cpp), which zero-extends onto this wire's `uint32`
// field as 0x0000FFFF. A bare `spellid != 0` check therefore treats every melee swing as a
// spell cast. See ~/git/eq_kb/combat-damage-struct.md.
const SPELL_UNKNOWN: u32 = 0xFFFF;
/// The sound an OP_Damage makes (#226): a spell landing, a melee hit, a swing that missed, or an
/// attack that was blocked. Other special outcomes (invulnerable, rune) are silent. Positioned at the
/// target, except a miss, which is heard at the swinger. The melee sound follows the attack's skill,
/// and an NPC that is hurt adds its own creature sound; the swinger's comes with its animation.
fn raise_combat_sound(gs: &mut GameState, source_id: u32, target_id: u32, skill: u32, spellid: u32, damage: i32) {
    use eqoxide_core::creature_sound::CreatureSound;
    use eqoxide_core::sound_cue::{melee_hit_number, melee_miss_number, number as snd};
    let variant = gs.next_sound_seq as usize;
    let at_target = gs.spawn_pos(target_id);
    let npc_race = |gs: &GameState, id: u32| gs.world.entities.get(&id).filter(|e| e.is_npc).map(|e| (e.race_id, e.gender == 1));
    if damage > 0 {
        if let Some((race, female)) = npc_race(gs, target_id) {
            gs.push_creature_sound(race, female, CreatureSound::Hurt, at_target);
        }
    }
    if spellid != 0 && spellid != SPELL_UNKNOWN {
        gs.push_spell_sound(spellid, true, at_target);
        return;
    }
    match damage {
        d if d > 0 => gs.push_sound(melee_hit_number(skill, variant), at_target),
        0 => {
            let at = gs.spawn_pos(source_id);
            gs.push_sound(melee_miss_number(skill), at);
        }
        -4..=-1 => gs.push_sound(snd::BLOCKED, at_target),
        _ => {}
    }
}

/// What to float over the target of an OP_Damage (#1241): the number for a hit or heal, a word for a
/// melee miss or avoided attack, nothing for a spell that lands without a number.
fn floating_for(is_spell: bool, beneficial: bool, damage: i32) -> Option<(String, eqoxide_core::game_state::FloatingKind)> {
    use eqoxide_core::game_state::FloatingKind::*;
    match damage {
        d if d > 0 && beneficial => Some((format!("+{d}"), Heal)),
        d if d > 0 => Some((d.to_string(), Damage)),
        0 if is_spell => None,
        0 => Some(("miss".into(), Miss)),
        -1 => Some(("block".into(), Miss)),
        -2 => Some(("parry".into(), Miss)),
        -3 => Some(("riposte".into(), Miss)),
        -4 => Some(("dodge".into(), Miss)),
        -5 => Some(("immune".into(), Miss)),
        -6 => Some(("rune".into(), Miss)),
        _ => Some(("miss".into(), Miss)),
    }
}

fn apply_combat_damage(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 13 { return; }
    let target_id = u16::from_le_bytes([payload[0], payload[1]]) as u32;
    let source_id = u16::from_le_bytes([payload[2], payload[3]]) as u32;
    // spellid (u32)@5 — non-zero (and not the SPELL_UNKNOWN sentinel) for a SPELL action
    // (heal/buff/nuke/DoT); 0 or SPELL_UNKNOWN (0xFFFF) for a melee swing.
    let spellid   = u32::from_le_bytes([payload[5], payload[6], payload[7], payload[8]]);
    let damage    = i32::from_le_bytes([payload[9], payload[10], payload[11], payload[12]]);
    let skill     = u32::from(payload[4]);
    let target_name = gs.world.entities.get(&target_id).map(|e| e.name.clone())
        .unwrap_or_else(|| if target_id == gs.player_id { gs.player_name.clone() } else { format!("#{target_id}") });
    let source_name = gs.world.entities.get(&source_id).map(|e| e.name.clone())
        .unwrap_or_else(|| if source_id == gs.player_id { gs.player_name.clone() } else { format!("#{source_id}") });
    // A `CombatDamage_Struct.damage` of 0 is a plain miss; a POSITIVE value is real damage; a
    // NEGATIVE value is an EQEmu special-outcome sentinel (zone/common.h DMG_*), NOT "negative
    // damage" (#262). Map each to native combat wording instead of leaking "-N damage" / "(type=N)".
    let msg = if spellid != 0 && spellid != SPELL_UNKNOWN {
        // A SPELL landed via OP_Damage — NOT a melee swing. A heal on a full-HP target arrives with
        // damage==0, which previously fell into the "tries to hit … misses" branch (#272). Resolve the
        // spell name and word it as a spell: beneficial (heal/buff) → "lands on", damaging → "hits for".
        let db = eqoxide_core::spells::global();
        let sname = db.and_then(|d| d.get(spellid)).map(|s| s.name.clone());
        let beneficial = db.is_some_and(|d| d.is_beneficial(spellid));
        match sname {
            Some(n) if beneficial            => format!("{source_name}'s {n} lands on {target_name}"),
            Some(n) if damage > 0            => format!("{source_name}'s {n} hits {target_name} for {damage} damage"),
            Some(n)                          => format!("{source_name}'s {n} lands on {target_name}"),
            None    if damage > 0            => format!("{source_name}'s spell hits {target_name} for {damage} damage"),
            None                             => format!("{source_name} casts a spell on {target_name}"),
        }
    } else if damage > 0 {
        format!("{source_name} hits {target_name} for {damage} damage")
    } else if damage == 0 {
        format!("{source_name} tries to hit {target_name}, but misses!")
    } else {
        match damage {
            -1 => format!("{target_name} blocks {source_name}'s attack!"),   // DMG_BLOCKED
            -2 => format!("{target_name} parries {source_name}'s attack!"),  // DMG_PARRIED
            -3 => format!("{target_name} ripostes {source_name}'s attack!"), // DMG_RIPOSTED
            -4 => format!("{target_name} dodges {source_name}'s attack!"),   // DMG_DODGED
            -5 => format!("{source_name} tries to hit {target_name}, but {target_name} is invulnerable!"), // DMG_INVULNERABLE
            -6 => format!("{source_name}'s attack is absorbed by a rune!"),  // DMG_RUNE
            _  => format!("{source_name} tries to hit {target_name}, but the attack fails!"),
        }
    };
    tracing::info!("EQ: combat: {msg}");
    gs.log_msg("combat", &msg);
    let beneficial = spellid != 0 && spellid != SPELL_UNKNOWN
        && eqoxide_core::spells::global().is_some_and(|d| d.is_beneficial(spellid));
    if let Some((text, kind)) = floating_for(spellid != 0 && spellid != SPELL_UNKNOWN, beneficial, damage) {
        gs.push_floating_text(target_id, text, kind);
    }
    raise_combat_sound(gs, source_id, target_id, skill, spellid, damage);

    // #1005: NO local HP arithmetic here. The "optimistic local HP" block that used to sit at this
    // point (eqoxide#55) subtracted `damage`@9 from `gs.cur_hp` and recomputed `hp_pct` from it, to
    // make the HUD/API react per-hit rather than pin at the last server value. It was deleted, not
    // merely marked, because the value it published was not just unconfirmed — it was WRONG, and
    // structurally so:
    //
    //   * The authoritative number has ALREADY ARRIVED by the time this runs. `Mob::CommonDamage`
    //     (zone/attack.cpp) queues `SendHPUpdate(true)` for a client BEFORE it builds the OP_Damage
    //     packet this function decodes, on the same reliable stream — so the subtraction re-applied
    //     a hit the server had already accounted for. Measured on real NPC melee, pairing each hit
    //     to the update whose SERVER-side delta matched it (so the pairing cannot be biased by the
    //     subtraction under test): the update arrived FIRST in 29 of 30 cases, median offset
    //     −0.2 ms. Removing the subtraction costs ~0 ms on a damage event.
    //   * And the estimate was not merely unconfirmed, it was usually WRONG: over 38 real melee
    //     hits it matched the server exactly 2 times (5.3%) and erred in BOTH directions — 25 low,
    //     11 high, range −19..+16. Not a conservative bound; noise under a confident label.
    //   * Measured consequence: one `#damage` command produced two OP_Damage lines (source ==
    //     target puts the caster on both notify lists, so `#damage` delivers twice; real NPC melee
    //     delivered exactly once, 30/30), each was subtracted, and the client's own arithmetic
    //     reached `hp: 0` while the server held 214/441. the agent observation published that
    //     fabricated zero as indistinguishable from server truth for up to 2.477 s, reproduced
    //     2 of 2, with `dead: false` throughout and no OP_Death — so nothing else in the payload
    //     could have warned a caller.
    //
    // The governing rule this file now follows: COMPUTE damage only where the protocol REQUIRES us
    // to report it (see the OP_ENV_DAMAGE fall report in `action_loop.rs`, which the server has no
    // way to derive on its own), and NEVER apply our own damage number to published state.

    // Remember who is swinging at us (hit OR miss). This map is read ONLY BY OBSERVERS — the
    // `attacked` event gate just below, and the renderer's #418 swing-facing override. It steers
    // no combat: until #1109 it also fed the client's auto-retarget, and that is gone, because
    // the client does not choose whom to fight. Only NPC attackers on the player count.
    if target_id == gs.player_id && source_id != gs.player_id && gs.world.entities.contains_key(&source_id) {
        // Emit an async "attacked" event only when a NEW mob starts hitting us (not already a recent
        // attacker), so an agent is notified once when something aggros — not on every swing.
        if !gs.recent_attackers.contains_key(&source_id) {
            gs.push_event("combat", "attacked", &source_name, true,
                &format!("{source_name} is attacking you"));
        }
        gs.recent_attackers.insert(source_id, std::time::Instant::now());
    }
}

fn apply_level_update(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < SIZE_LEVEL_UPDATE { return; }
    let lu    = unsafe { safe_read::<LevelUpdate_S>(payload) };
    let level = lu.level;
    let gained = gs.player_level != 0 && level > gs.player_level;
    let lost = gs.player_level != 0 && level < gs.player_level;
    gs.player_level = level;
    if gained {
        gs.push_sound(eqoxide_core::sound_cue::number::LEVEL_UP, None);
    } else if lost {
        gs.push_sound(eqoxide_core::sound_cue::number::LEVEL_DOWN, None);
    }
    gs.log_msg("exp", &format!("*** Level {}! ***", level));
}

/// OP_SetChatServer — the UCS (chat server) address + mail key, sent at zone-in. Capture it so the
/// UCS link can connect. (Connection/login is built on top of this.)
fn apply_set_chat_server(gs: &mut GameState, payload: &[u8]) {
    match crate::ucs::parse_set_chat_server(payload) {
        Some(info) => {
            tracing::info!("UCS: chat server {}:{} mailbox='{}' type='{}'",
                info.host, info.port, info.mailbox, info.conn_type);
            gs.ucs = Some(info);
        }
        None => tracing::warn!("UCS: could not parse OP_SetChatServer payload ({} bytes)", payload.len()),
    }
}

/// Parse an `OP_WhoAllResponse` (RoF2 wire) roster into `gs.who_roster` (#300). Layout
/// (`common/patches/rof2.cpp` ENCODE(OP_WhoAllResponse)):
///   64-byte `WhoAllReturnStruct` header — the online COUNT is a u32 at offset 44 (RoF2 moves it
///   into `unknown44[0]`) — then `count` player records, each WIDENED by one always-zero u32 after
///   `FormatMSGID`:
///     FormatMSGID u32 | pad0 u32 | PIDMSGID u32 | Name cstr | RankMSGID u32 | Guild cstr
///     | Unknown80[2] u32×2 | ZoneMSGID u32 | Zone u32 | Class u32 | Level u32 | Race u32
///     | Account cstr | Unknown100 u32
/// Anonymous players carry `ZoneMSGID == 0xFFFFFFFF` and zeroed class/level/race/zone.
fn apply_who_all(gs: &mut GameState, p: &[u8]) {
    if p.len() < 64 {
        tracing::warn!("who: OP_WhoAllResponse too short ({} bytes)", p.len());
        return;
    }
    let count = u32::from_le_bytes([p[44], p[45], p[46], p[47]]) as usize;
    // VARIABLE-LENGTH: `count` records; on truncation keep what we already parsed rather than
    // dropping all — non-panicking `try_*` path, break on the first short field.
    let mut r = WireReader::new(&p[64..], "OP_WhoAllResponse");
    let mut roster: Vec<eqoxide_core::game_state::WhoEntry> = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let parsed = (|| {
            let _fmt = r.try_u32()?;
            let _pad = r.try_u32()?;
            let _pid = r.try_u32()?;
            let name = r.try_cstr()?;
            let _rank = r.try_u32()?;
            let guild = r.try_cstr()?;
            let _u80a = r.try_u32()?;
            let _u80b = r.try_u32()?;
            let zonestr = r.try_u32()?;
            let zone = r.try_u32()?;
            let class = r.try_u32()?;
            let level = r.try_u32()?;
            let race = r.try_u32()?;
            let _acct = r.try_cstr()?;
            let _u100 = r.try_u32()?;
            let anon = zonestr == 0xFFFF_FFFF || (class == 0 && level == 0 && race == 0);
            Some(eqoxide_core::game_state::WhoEntry { name, level, class, race, zone_id: zone, guild, anon })
        })();
        match parsed {
            Some(entry) => roster.push(entry),
            None => break,
        }
    }
    tracing::info!("who: parsed {}/{} online player(s) from OP_WhoAllResponse", roster.len(), count);
    gs.who_roster = roster;
}

fn apply_channel_message(gs: &mut GameState, payload: &[u8]) {
    // RoF2 OP_ChannelMessage is a variable-length, NUL-terminated wire format — NOT the
    // fixed Titanium struct. See EQEmu common/patches/rof2.cpp ENCODE(OP_ChannelMessage):
    //   sender\0 | target\0 | u32 unknown | u32 language | u32 chan_num
    //   | u32 unknown | u8 unknown | u32 skill_in_language | message\0 | (trailing unknowns)
    // VARIABLE-LENGTH / hot chat path: sender+target are NUL-terminated and the packet has trailing
    // unknowns, so a defensive early-return (not a panic) is kept for a malformed/short packet — via
    // the cursor's non-panicking `try_cstr` + `remaining` guard.
    let mut r = WireReader::new(payload, "OP_ChannelMessage");
    let Some(sender) = r.try_cstr() else { return; };
    let Some(targetname) = r.try_cstr() else { return; };
    // After the two strings: 4 (unk) + 4 (lang) + 4 (chan) + 4 (unk) + 1 (unk) + 4 (skill) = 21
    // bytes, then the NUL-terminated message.
    if r.remaining() < 21 { return; }
    r.skip(8);              // unknown u32 + language u32
    let chan_num = r.u32(); // chan_num is at offset 8 of the 21-byte block (guarded above)
    r.skip(9);              // remainder of the 21-byte block (unknown u32 + u8 + skill u32)
    let msg = String::from_utf8_lossy(r.rest())
        .split('\0').next().unwrap_or("")
        .to_string();
    if msg.is_empty() { return; }
    // NPC dialogue may embed saylink hyperlinks; show the readable label and capture any clickable
    // choices. Only the Say channel (8) is NPC conversation — a saylink arriving on a player chat
    // channel (tell/OOC/etc.) is not a dialogue prompt, so choices are only adopted for `say`.
    let (msg, choices, item_links) = parse_say_links(&msg);
    if chan_num == 8 && !choices.is_empty() { gs.dialogue_choices = choices; }

    // Self-echo filter (#325): EQEmu broadcasts channel messages — say/ooc/shout/group/guild/
    // auction/gmsay — back to the SENDING client too, not just other listeners in range
    // (zone/entity.cpp's ChannelMessageSend delivery loops iterate every client including the
    // sender, with no `client == sender` skip; confirmed against a live server). Tells are the
    // same story via a different mechanism: the world server echoes a tell back to the sender
    // on chan_num 14 (ChatChannel_TellEcho), NOT 7 (zone/worldserver.cpp), so a self-tell doesn't
    // even land in the tell/ooc/... match below — without this filter it silently falls into the
    // generic "chat" bucket as a *second*, differently formatted line.
    //
    // The outgoing-chat code in action_loop.rs (the hail/say/dialogue-click/chat_send sites)
    // already writes the "You say/tell/..." line into the log the moment we send, so this
    // inbound bounce-back must never be logged or evented — logging it doubles every outgoing
    // line, and eventing it means an agent polling /v1/events/chat receives its own outbound
    // message as if some other player said it (agent-honesty violation). The check is keyed on
    // sender identity, not channel number, so it catches the chan-14 tell echo along with every
    // other self-broadcast channel uniformly.
    //
    // `gs.player_name` must be the SERVER-authoritative name by the time this runs, not the raw
    // `config.character_name` login.rs seeds it with before zone-in — `register_spawn` corrects it
    // to the self-spawn's server-sent spelling the moment our own spawn arrives (#366). Keying this
    // filter on a stale config value that merely differs in case/whitespace from what the server
    // actually calls us would silently defeat it: our own message would leak through the filter and
    // be reported to an agent as if some other player said it.
    let is_self_echo = !gs.player_name.is_empty()
        && !sender.is_empty()
        && sender.eq_ignore_ascii_case(&gs.player_name);
    if is_self_echo {
        tracing::debug!("chat: dropped self-echo from server (chan {chan_num}): {msg}");
        return;
    }

    // EQEmu ChatChannel: 0 guild, 2 group, 3 shout, 4 auction, 5 OOC, 6 broadcast, 7 tell,
    // 8 say, 11 gmsay. The inter-agent channels are ALSO recorded as structured chat events for
    // the GET /events feed; `say` (8) is NPC dialogue / local say and stays in the message log only.
    let event_channel = match chan_num {
        7  => Some("tell"),
        5  => Some("ooc"),
        3  => Some("shout"),
        2  => Some("group"),
        0  => Some("guild"),
        11 => Some("gmsay"),
        _  => None,
    };
    if let Some(ch) = event_channel {
        if !sender.is_empty() {
            // `directed` = addressed specifically to us: a /tell to our name, or any GM message.
            let directed = (ch == "tell" && targetname.eq_ignore_ascii_case(&gs.player_name))
                        || ch == "gmsay";
            gs.push_event("chat", ch, &sender, directed, &msg);
        }
    }

    if !sender.is_empty() {
        // Log under the channel kind (tell/ooc/shout/group) so the chat window
        // can color and tab-filter by channel; plain say stays "chat" (#162).
        gs.log_msg_with_item_links(event_channel.unwrap_or("chat"), &format!("<{}> {}", sender, msg), item_links);
    } else {
        // Zone-wide broadcasts without a sender (server messages like "An earthquake strikes!").
        gs.log_msg_with_item_links("zone", &msg, item_links);
    }
}

/// OP_GuildsList — the server-wide guild directory (guild_id → name). Little-endian, variable
/// length: u8[64] header, u32 count, then `count` × (u32 guild_id, NUL-terminated name). Used to
/// resolve the player's own guild_id (and any member's) to a display name. Rebuilt on every receipt
/// (the server re-sends it whenever any guild is created/renamed/deleted). (#295)
fn apply_guild_list(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 68 { return; }
    let count = u32::from_le_bytes([payload[64], payload[65], payload[66], payload[67]]) as usize;
    // VARIABLE-LENGTH: `count` (id, name) records; a short packet stops the loop — non-panicking.
    let mut r = WireReader::new(&payload[68..], "OP_GuildsList");
    let mut names = std::collections::HashMap::with_capacity(count.min(4096));
    for _ in 0..count {
        let Some(id) = r.try_u32() else { break; };
        let Some(name) = r.try_cstr() else { break; };
        if !name.is_empty() { names.insert(id, name); }
    }
    tracing::info!("EQ: guild directory: {} guilds", names.len());
    gs.guild_names = names;
}

/// OP_GuildMemberList — the full guild roster snapshot. NOTE: this is the one guild packet sent in
/// NETWORK byte order (BIG-ENDIAN). Layout: cstr prefix_name, u32 guild_id (uninitialized — ignore),
/// u32 member_count, then per member: cstr name, u32 level, u32 banker, u32 class, u32 rank(0-8),
/// u32 time_last_on, u32 tribute_enable, u32 unk, u32 total_tribute, u32 last_tribute, u32 unk,
/// cstr public_note, u16 zoneinstance, u16 zone_id, u32 unk, u32 unk. Online = zone_id != 0. Full
/// replace (the server re-sends the whole list on membership changes). (#295)
fn apply_guild_member_list(gs: &mut GameState, payload: &[u8]) {
    // BIG-ENDIAN + VARIABLE-LENGTH: this is the one guild packet sent in network byte order. A short
    // packet stops the loop rather than panicking — non-panicking `try_*_be` path with `has` guards.
    let mut r = WireReader::new(payload, "OP_GuildMemberList");
    let Some(_prefix) = r.try_cstr() else { return; };
    if r.remaining() < 8 { return; }
    r.skip(4); // skip the uninitialized guild_id u32
    let count = r.u32_be() as usize;
    let mut members = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let Some(name) = r.try_cstr() else { break; };
        if r.remaining() < 40 { break; } // 10 × u32 before the public_note cstr
        let level = r.u32_be();
        r.skip(4);                 // banker flags (skipped)
        let class = r.u32_be();
        let rank  = r.u32_be();
        // consume the remaining fixed u32s: time_last_on, tribute_enable, unknown, total_tribute,
        // last_tribute, unknown_one (level/banker/class/rank above make 10 total = 40 bytes).
        r.skip(24);
        let Some(public_note) = r.try_cstr() else { break; };
        if r.remaining() < 12 { break; } // u16 zoneinstance + u16 zone_id + u32 + u32
        r.skip(2);                 // zoneinstance (skipped)
        let zone_id = r.u16_be() as u32;
        r.skip(8);                 // trailing u32 + u32
        members.push(eqoxide_core::game_state::GuildMember {
            name, rank, level, class, zone_id, online: zone_id != 0, public_note,
        });
    }
    tracing::info!("EQ: guild roster: {} members", members.len());
    gs.guild_members = members;
}

/// OP_GuildMemberUpdate — a live presence ping for one member (little-endian, 80-byte fixed struct):
/// GuildID(u32) MemberName[64] ZoneID(u16) InstanceID(u16) LastSeen(u32) Unknown(u32). ZoneID==0
/// means the member just went offline; nonzero means online in that zone. Patches the matching
/// roster entry in place. (#295)
fn apply_guild_member_update(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 72 { return; }
    let name = {
        let nb = &payload[4..68];
        let end = nb.iter().position(|&b| b == 0).unwrap_or(nb.len());
        String::from_utf8_lossy(&nb[..end]).to_string()
    };
    let zone_id = u16::from_le_bytes([payload[68], payload[69]]) as u32;
    if let Some(m) = gs.guild_members.iter_mut().find(|m| m.name == name) {
        m.zone_id = zone_id;
        m.online = zone_id != 0;
        tracing::info!("EQ: guild presence: {} {}", name, if zone_id != 0 { "online" } else { "offline" });
    }
}

/// OP_GuildInvite (inbound) — the server forwards a guild invite to us verbatim as a
/// GuildCommand_Struct (140B): othername[64]@0 (= us), myname[64]@64 (= the inviter), u16
/// guildeqid@128 (the guild), u8 unknown[2]@130, u32 officer@132 (offered rank). We capture it as a
/// pending invite so POST /v1/guild/accept can reply with OP_GuildInviteAccept. (#295)
fn apply_guild_invite(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 136 { return; }
    let inviter = {
        let nb = &payload[64..128];
        let end = nb.iter().position(|&b| b == 0).unwrap_or(nb.len());
        String::from_utf8_lossy(&nb[..end]).to_string()
    };
    let guild_id = u16::from_le_bytes([payload[128], payload[129]]) as u32;
    let rank = u32::from_le_bytes([payload[132], payload[133], payload[134], payload[135]]);
    if inviter.is_empty() { return; }
    gs.log_msg("guild", &format!("{} invites you to their guild", inviter));
    tracing::info!("EQ: guild invite from {} (guild_id={}, rank={})", inviter, guild_id, rank);
    gs.pending_guild_invite = Some((inviter, guild_id, rank));
}

/// RoF2 saylink body length (`SAY_LINK_BODY_SIZE`, EQEmu `common/patches/rof2_limits.h`).
const SAY_LINK_BODY_SIZE: usize = 56;

/// Strip EQ "saylink" framing from chat text, leaving only the human-readable label.
///
/// Thin wrapper over [`parse_say_links`] for callers that only want the readable text.
/// (eqoxide#46) Now test-only: every production render path went through `parse_say_links`
/// directly once #256 needed the decoded item links too, leaving this as a test convenience.
#[cfg(test)]
fn strip_say_links(s: &str) -> String {
    parse_say_links(s).0
}

/// Parse EQ "saylink"/item-link framing out of an NPC or chat message, returning the
/// human-readable text (identical to what [`strip_say_links`] produced), the structured clickable
/// dialogue choices, and — for EVERY well-formed link, saylink or real item — an [`ItemLink`]
/// carrying the resolvable `item_id` alongside the same display text (eqoxide#256). Before this,
/// a REAL item link's `item_id` was decoded only far enough to check it against the saylink
/// sentinel and then thrown away; an agent reading the clean text had no id to resolve the item
/// against. `ItemLink::is_saylink` tells a caller which case it's looking at, since a saylink's
/// body fields mean something different (see [`eqoxide_core::game_state::ItemLink`] doc).
///
/// On the wire a link is `\x12` + a fixed 56-char hex body + the display text + `\x12`
/// (RoF2). Splitting on the `\x12` control byte (as EQEmu's `Strings::Split(msg, '\x12')` does)
/// yields plain text at even indices and link contents (body+text) at odd indices. For each
/// well-formed link (odd segment at least `SAY_LINK_BODY_SIZE` long) we drop the body from the
/// display text and decode the body's hex fields. Only real saylinks (body `item_id ==
/// SAYLINK_ITEM_ID`) become [`eqoxide_core::game_state::DialogueChoice`]s (click-to-say); every
/// well-formed link — saylink or real item — becomes an [`eqoxide_core::game_state::ItemLink`].
/// A malformed or short link segment is kept verbatim (minus the control byte) so we never eat
/// real text, and produces neither.
///
/// Body field offsets (hex chars), from EQEmu `common/say_link.cpp`
/// `DegenerateLinkBody` / RoF2 `SAY_LINK_BODY_SIZE == 56`:
///   action_id[0..1] item_id[1..6] augment_1[6..11] augment_2[11..16] augment_3[16..21]
///   augment_4[21..26] augment_5[26..31] augment_6[31..36] is_evolving[36..37]
///   evolve_group[37..41] evolve_level[41..43] ornament_icon[43..48] hash[48..56]
fn parse_say_links(s: &str) -> (String, Vec<eqoxide_core::game_state::DialogueChoice>, Vec<eqoxide_core::game_state::ItemLink>) {
    if !s.contains('\x12') {
        return (s.to_string(), Vec::new(), Vec::new());
    }
    let mut out = String::with_capacity(s.len());
    let mut choices = Vec::new();
    let mut item_links = Vec::new();
    for (i, seg) in s.split('\x12').enumerate() {
        if i & 1 == 1 && seg.len() >= SAY_LINK_BODY_SIZE {
            // Link content: drop the fixed-length body, keep the trailing display text.
            // Body is ASCII (hex digits), so byte offset 56 is a valid UTF-8 boundary.
            let (body, display) = seg.split_at(SAY_LINK_BODY_SIZE);
            out.push_str(display);
            let hx = |a: usize, b: usize| u32::from_str_radix(&body[a..b], 16).unwrap_or(0);
            let item_id = hx(1, 6);
            let is_saylink = item_id == SAYLINK_ITEM_ID;
            item_links.push(eqoxide_core::game_state::ItemLink {
                text: display.to_string(),
                item_id,
                is_saylink,
            });
            if is_saylink {
                choices.push(eqoxide_core::game_state::DialogueChoice {
                    text:      display.to_string(),
                    item_id:   SAYLINK_ITEM_ID,
                    augments:  [hx(6, 11), hx(11, 16), hx(16, 21), hx(21, 26), hx(26, 31), hx(31, 36)],
                    link_hash: hx(48, 56),
                    icon:      hx(43, 48),
                });
            }
        } else {
            // Plain text (even index) or a too-short/malformed link body — keep verbatim.
            out.push_str(seg);
        }
    }
    (out, choices, item_links)
}

/// Item id that marks an EQ item-link body as a "saylink" rather than a real item
/// (EQEmu `common/features.h` `SAYLINK_ITEM_ID`).
const SAYLINK_ITEM_ID: u32 = 0xF_FFFF;

/// EQEmu sends GM-flagged accounts verbose server-side debug messages that are not
/// player-facing. These flood the NPC Dialogue panel and should be silently dropped.
/// Examples: "[Loot] [AddLootDrop] ...", "[CombatRecord] [Stop] [Summary] ...",
/// "[EVENT_KILLED_MERIT] ..." verbose combat/quest analytics.
fn is_debug_spam(msg: &str) -> bool {
    // Loot table debug
    msg.contains("AddLootDrop") || msg.contains("min/max") || msg.contains("[Loot]")
    // Combat record analytics sent to GM accounts after each fight
    || msg.contains("[CombatRecord]")
    // Kill/event merit debug records
    || msg.contains("[EVENT_KILLED_MERIT]") || msg.contains("[EVENT_ITEM_GIVEN]")
}

/// OP_FormattedMessage — eqstr-table text with arguments. Layout: unknown0(u32) +
/// string_id(u32) + type(u32) + args (null-separated strings). Resolved via the eqstr
/// table loaded at startup; if the table or id is missing, the raw args are shown.
fn apply_formatted_message(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 12 { return; }
    let string_id = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let args: Vec<String> = payload[12..]
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_string())
        .collect();
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    if string_id == DUEL_DECLINE_STRING_ID { note_duel_declined(gs, arg_refs.first().copied()); }
    let text = eqoxide_core::eqstr::format_id(string_id, &arg_refs)
        .unwrap_or_else(|| arg_refs.join(" "));
    // Formatted quest/server text can embed item saylinks in its arguments (e.g. "You need
    // [<56-hex body>rat whiskers]."). Strip the fixed hex link body so only the readable name
    // shows, matching the says/emote paths (#256). apply_channel_message/apply_special_message
    // already do this; this was the remaining un-stripped message render path. Also surface any
    // decoded item_id (choices are ignored here: a formatted server/quest message is not a say-
    // channel dialogue prompt, so it never becomes a clickable dialogue choice).
    let (text, _choices, item_links) = parse_say_links(&text);
    if !text.trim().is_empty() && !is_debug_spam(&text) {
        gs.log_msg_with_item_links("system", &text, item_links);
    }
}

/// OP_Emote — world/NPC emote text (some quest flavor, often with [keywords]).
/// Emote_Struct: type(u32) + message[1024]. type 0xffffffff = animation command (no
/// useful text); only non-empty custom text is shown, in the NPC dialogue panel.
/// OP_Assist reply: `EntityId_Struct` naming the assistee's target (0 = none / out of range).
/// Parked on `gs.assist_reply` — adopting it means sending OP_TargetMouse, which only the action
/// loop can do (#1233).
pub(crate) fn apply_assist_reply(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 4 {
        tracing::warn!("EQ: OP_Assist reply runt ({} bytes) — ignored", payload.len());
        return;
    }
    gs.assist_reply = Some(u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]));
}

/// OP_RandomReply: the server's broadcast of a `/random` roll (ours or a nearby player's).
pub(crate) fn apply_random_reply(gs: &mut GameState, payload: &[u8]) {
    let Some(r) = parse_random_reply(payload) else {
        tracing::warn!("EQ: OP_RandomReply runt ({} bytes) — ignored", payload.len());
        return;
    };
    let text = format!(
        "**A Magic Die is rolled by {}. It could have been any number from {} to {}, but this time it turned up a {}.",
        r.name, r.low, r.high, r.result
    );
    gs.log_msg("random", &text);
    gs.push_event("chat", "random", &r.name, false, &text);
}

fn apply_emote(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 5 { return; }
    let etype = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    if etype == 0xffff_ffff { return; } // /dance, /flip, etc. — animation only
    let raw_cow = String::from_utf8_lossy(&payload[4..]);
    let raw = raw_cow.trim_end_matches('\0').trim();
    let (msg, _choices, item_links) = parse_say_links(raw);
    if !msg.is_empty() && !is_debug_spam(&msg) {
        gs.log_msg_with_item_links("npc", &msg, item_links);
    }
}

/// OP_SimpleMessage — eqstr-table text, no arguments. Layout: string_id(u32) + color(u32)
/// + unknown(u32) (`SimpleMessage_Struct`, EQEmu eqemu:common/eq_packet_structs.h@5dc093fe5:3832).
///
/// `Client::MessageString(type, string_id)` sends this straight to the caster only
/// (eqemu:zone/client.cpp@5dc093fe5:3811-3821 — `QueuePacket`, not a broadcast), so a spell-failure id here is
/// unambiguously OURS. That matters: a fizzle and every cast-start refusal arrive as nothing BUT
/// this message, so if we only log the text the outcome is invisible to an agent. Turn the known
/// spell-failure ids into a real cast outcome. (eqoxide#348)
fn apply_simple_message(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 8 { return; }
    let string_id = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    if string_id == DUEL_DECLINE_STRING_ID { note_duel_declined(gs, None); }
    if let Some(kind) = cast_outcome_for_string_id(string_id) {
        let text = eqoxide_core::eqstr::format_id(string_id, &[])
            .unwrap_or_else(|| "Your spell failed.".to_string());
        gs.finish_cast(0, kind, &text); // finish_cast logs the line too
        // A cast-start/mid-cast REFUSAL ("Insufficient Mana", "Spell recast time not yet met", …)
        // is followed by StopCastSpell/InterruptSpell → SendSpellBarEnable → OP_ManaChange
        // (eqemu:zone/spells.cpp@7ab909ee4:169-241, :484-496). Ignore that trailing terminal; we just explained it.
        // A FIZZLE is the opposite shape — its OP_ManaChange arrives BEFORE this message
        // (StopCasting then MessageString, eqemu:zone/spells.cpp@7ab909ee4:326-330) — so it must not suppress.
        // NOTE: the server does NOT always send that trailing ManaChange — an instant item clicky
        // or an AA skips SendSpellBarEnable entirely (eqemu:zone/spells.cpp@7ab909ee4:158-161), and
        // SPELL_TOO_POWERFUL reaches that path. `suppress_cast_end` is a bool that begin_cast /
        // begin_zone_in clear, so an unbalanced arm here cannot leak into a later cast.
        if kind == "cast_failed" {
            gs.suppress_cast_end = true;
        }
        return;
    }
    if let Some(text) = eqoxide_core::eqstr::format_id(string_id, &[]) {
        if !text.trim().is_empty() && !is_debug_spam(&text) {
            gs.log_msg("system", &text);
        }
    }
}

/// Map a faction-con value (EQEmu FACTION_*, 1..=9) to the line EQ shows on /consider.
pub fn consider_message(faction: u32) -> &'static str {
    match faction {
        1 => "regards you as an ally",
        2 => "looks upon you warmly",
        3 => "kindly regards you",
        4 => "regards you amiably",
        5 => "regards you indifferently",
        6 => "looks your way apprehensively",
        7 => "looks at you dubiously",
        8 => "glares at you threateningly",
        9 => "scowls at you, ready to attack",
        _ => "regards you",
    }
}

/// Map an EQEmu ConsiderColor (the OP_Consider reply's `level` field) to a nameplate RGB.
/// Titanium remaps Gray→Green and White→WhiteTitanium server-side, but we cover all.
pub fn con_color(level: u32) -> [u8; 3] {
    match level {
        2  => [ 90, 220,  90], // Green   — trivial
        4  => [ 80, 120, 240], // DarkBlue
        6  => [150, 150, 150], // Gray    — no exp
        18 => [120, 200, 240], // LightBlue
        10 | 20 => [235, 235, 235], // White / WhiteTitanium — even con
        15 => [240, 230,  80], // Yellow  — slightly higher
        13 => [240,  80,  80], // Red     — much higher / dangerous
        _  => [235, 235, 235],
    }
}

/// Map the OP_Consider `level` field (EQEmu ConsiderColor) to a readable difficulty TIER for the API
/// (#292), parallel to the RGB in [`con_color`]: gray = trivial (no exp), green, light_blue, blue,
/// white = even con, yellow = slightly higher, red = much higher / dangerous.
pub fn con_level_name(level: u32) -> &'static str {
    match level {
        6       => "gray",        // no exp — trivial
        2       => "green",
        18      => "light_blue",
        4       => "blue",        // DarkBlue
        15      => "yellow",
        13      => "red",         // dangerous
        10 | 20 => "white",       // even con (White / WhiteTitanium)
        _       => "white",
    }
}

/// OP_Consider reply — the server's con of a spawn. RoF2 `Consider_Struct` (confirmed ground truth,
/// eqoxide#336 — EQEmu `common/patches/rof2_structs.h`, `Consider_Struct`; `ENCODE`/`DECODE` are
/// `*_LENGTH_EXACT`, i.e. the struct is exactly this and nothing more):
///   playerid(u32)@0 + targetid(u32)@4 + faction(u32)@8 (`FACTION_VALUE`, 1..=9) +
///   level(u32)@12 (an EQEmu `ConsiderColor` enum value — Green=2, DarkBlue=4, Gray=6, White=10,
///   Red=13, Yellow=15, LightBlue=18, WhiteTitanium=20 — NOT the target's literal character level)
///   + pvpcon(u8)@16 (0 normal / 1 pvp-flagged / 4 raid target, unused here) + 3 unused bytes = 20.
///     There is no HP data in this struct (an earlier revision of this comment guessed cur_hp/max_hp
///     fields here; ground truth shows none exist).
///
/// The native RoF2 client prints ONE line combining an attitude clause (from `faction`) and an
/// idiomatic difficulty-assessment clause (from `level`'s bracket vs. the player's own level),
/// entirely colored by the ConsiderColor — e.g. "a decaying skeleton glares at you threateningly --
/// looks kind of risky, but you might win." (verified against the native RoF2 client; eqstr template
/// 12239 = "%1 %2 -- %3"). eqoxide does not reproduce that per-bracket retail prose table (its exact
/// wording per (player-level-bracket × color) combination could not be fully resolved from the
/// native client); `consider_message` below covers only the attitude half, and `con_level_name` names
/// the difficulty tier as a plain machine-readable label (used in the chat line's own honestly-
/// labeled difficulty clause below) rather than
/// inventing retail sentences we can't verify.
///
/// A consider reply is data ABOUT a spawn, never a target-select (eqoxide#330). It used to write
/// `gs.target_id`, which made it a 5th (uncounted) writer alongside the 4 that PR #327 routed
/// through `set_target`: if the target changed (hail, a second manual target — and, before
/// #1109 removed it, the client's own auto-retarget) before a stale reply for the PREVIOUS
/// target landed, this handler snapped
/// `target_id`/`target_con*` back to that stale spawn while `target_name`/`target_hp_pct` kept
/// the CURRENT target's values — a mismatched id+con vs name+hp split-brain. It no longer writes
/// `target_id` at all.
///
/// The reply's spawn is NOT necessarily the current target, so the two halves are handled
/// separately:
///  - The chat line is ALWAYS logged. There are two OP_CONSIDER send sites (action_loop.rs): the
///    target path (preceded by `set_target`), and the *standalone* consider at action_loop.rs,
///    fed by `POST /v1/combat/consider {"id":N}` — whose whole purpose is conning an arbitrary
///    spawn that is deliberately NOT your target. Gating the log line on "is this the current
///    target" would make that endpoint a silent no-op (200 OK, then nothing).
///  - The `target_con` HUD field describes the CURRENT
///    target only, so that write is gated on the reply actually being about it. That is
///    what closes #330: a stale reply can no longer overwrite the current target's con.
pub fn apply_consider(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 16 { return; }
    let target_id = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    let faction   = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
    let level     = u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]]);
    let entity = gs.world.entities.get(&target_id);
    let name = entity.map(|e| e.name.clone())
        .unwrap_or_else(|| "Your target".to_string());

    // The con tint describes the CURRENT target — only apply them when this reply is about it (#330).
    if gs.target_id == Some(target_id) {
        gs.target_con = Some(con_color(level));
        // #292: also record the structured difficulty tier + attitude enum so agents can read "how
        // tough" from the agent observation instead of scraping the localized chat line or the RGB tint.
    }

    // Always logged — a standalone consider of a non-target spawn must still report its result.
    // #336: the native client's one consider line always carries BOTH an attitude clause and a
    // difficulty clause (see the struct doc above) — attitude-only was a fidelity gap. This appends
    // our own plain, machine-readable tier label rather than the retail per-level-bracket prose
    // (which eqoxide does not claim to reproduce verbatim), so an agent scraping the chat log gets
    // both halves without the client inventing sentences it can't verify against retail.
    let msg = format!("{} {} -- con: {}.", name, consider_message(faction), con_level_name(level));
    tracing::info!("EQ: consider: {msg}");
    gs.log_msg("combat", &msg);
}

/// OP_TargetCommand (server→client) — the server FORCING our target (eqoxide#506).
///
/// Payload is `ClientTarget_Struct`: a single `u32 new_target` spawn id, 4 bytes LE, no RoF2
/// encode/decode (eqemu:common/patches/rof2_structs.h@7ab909ee4:1316; sent by `Client::SendTargetCommand`, eqemu:zone/client.cpp@5dc093fe5:7004).
/// The same opcode is ALSO sent client→server (our own `OP_TargetMouse`/target request path lives
/// in action_loop.rs) and echoed back as an accept-ack, but eqoxide never emits OP_TargetCommand
/// outbound, so every inbound one is a genuine server force-target: corpse-locate, the Sense
/// Undead/Summoned/Animal spell effects (eqemu:zone/spell_effects.cpp@758774b0b:896), merc-hire clear, or a Perl/Lua
/// `$client->SendTargetCommand`.
///
/// Honesty (#506): before this handler existed, a server force-target never reached GameState, so
/// `gs.target_id`/`target_name`/con etc. stayed on the OLD target while the server (and real client)
/// pointed elsewhere — the agent observation reported a confident-but-wrong target. We mirror the
/// client-initiated target path (action_loop.rs `gs.set_target(id)`) so a forced target updates the
/// same fields the same way. `new_target == 0` is EQEmu's "clear target" sentinel (merc-hire clear,
/// eqemu:zone/client_packet.cpp@ca704c7f8:10670 `SendTargetCommand(0)`) — route it through `clear_target` so no stale
/// target survives.
pub(crate) fn apply_target_command(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 4 {
        tracing::warn!("EQ: OP_TargetCommand runt ({} bytes, need 4) — ignored", payload.len());
        return;
    }
    let new_target = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    if new_target == 0 {
        gs.clear_target();
        tracing::info!("EQ: OP_TargetCommand — server cleared our target");
    } else {
        gs.set_target(new_target);
        tracing::info!("EQ: OP_TargetCommand — server forced target to spawn {new_target}");
    }
}

/// OP_SpawnAppearance render-side handler: `{ id: u16, kind: u16, param: u32 }`.
///
/// The ANIMATION appearance (kind 14) is the server's POSE-CHANGE BROADCAST, and it is consumed for
/// **every** spawn — ours and everyone else's:
///
/// - **Our own player** → `gs.sitting` (param 110→sitting, 100→standing). A client-initiated
///   sit/stand sets `gs.sitting` directly at the send site (gameplay.rs), so this half's job is to
///   keep it in sync with SERVER broadcasts of the same opcode (e.g. a GM-forced sit, or another
///   client's action reflected back) (#53).
/// - **Any other spawn** → that entity's `pose` (#643). This is the ONLY channel by which an NPC's
///   or another player's pose change reaches us after it spawns; every server-side pose transition
///   funnels through `Mob::SetAppearance` → `SendAppearancePacket`, and the spawn struct's
///   `StandState` only ever describes the pose at spawn time.
///
/// ⚠️ This doc comment previously said "Other kinds / other spawns are ignored (their pose comes
/// from spawn and scene state)" — which was the FALSE MODEL that produced #643. It was not merely
/// stale: it asserted that a pose could be reconstructed without this opcode, and on that basis the
/// non-self branch was never written, so no entity could change pose after spawning. Do not
/// reintroduce that claim; there is no other source.
///
/// Other appearance KINDS (guild id/rank, flymode) are handled below for our own spawn only.
fn apply_spawn_appearance(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 8 { return; }
    let id    = u16::from_le_bytes([payload[0], payload[1]]) as u32;
    let kind  = u16::from_le_bytes([payload[2], payload[3]]);
    let param = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
    const ANIMATION: u16 = 14;
    const SITTING:   u32 = 110;
    // AppearanceType::FlyMode (EQEmu `common/eq_constants.h`) — `param` carries the GravityBehavior
    // code (Ground=0/Flying=1/Levitating=2/…). Handled for our own spawn (levitate model, #529) and
    // for remote spawns (wire-Z datum refresh, #578).
    const FLY_MODE_KIND: u16 = 19;
    if kind == ANIMATION && id == gs.player_id {
        gs.sitting = param == SITTING;
    }
    // #643: AT_Anim (14) about ANOTHER spawn is the server's pose-change broadcast — it is how a
    // client learns that an NPC sat down, stood up, crouched, or lay down after it spawned. Before
    // #643 this branch did not exist at all: the ONLY pose writers were the spawn packet and
    // `apply_death`, so an NPC that sat down after spawning could never be rendered sitting.
    // (Compounding that, the pose value shared a field with the position update's gait code, so
    // even the spawn-time pose was destroyed by the entity's first step.) Unrecognised parameters
    // become `Pose::Unknown(raw)` rather than a plausible default.
    if kind == ANIMATION && id != gs.player_id {
        if let Some(e) = gs.world.entities.get_mut(&id) {
            // A dead entity stays Lying — a stray appearance packet must not stand a corpse up.
            if !e.dead {
                let pose = Pose::from_wire(param);
                if let Pose::Unknown(v) = pose {
                    tracing::warn!(
                        "EQ: spawn {} sent an unrecognised pose code {} (OP_SpawnAppearance type 14); \
                         reporting it as unknown({}) rather than guessing (#643)", id, v, v);
                }
                e.pose = pose;
            }
        }
    }
    // #578: AT_FlyMode (19) about ANOTHER spawn is the server's runtime GravityBehavior broadcast —
    // the ONLY channel by which a remote NPC/PC's flymode change (a Levitate/Flight buff landing or
    // fading, a `#set flymode`) reaches us after it spawned. EQEmu broadcasts it to nearby clients
    // via SendAppearancePacket (`zone/mob.cpp`), the 8-byte SpawnAppearance struct carrying the
    // GravityBehavior code in `param`. We refresh the entity's cached `flymode` so its wire-Z datum
    // (Entity::floating / the position-update conversion) and render floor-snap are recomputed from
    // the CURRENT state — before #578 the classification was frozen at spawn, so a mob that took off
    // or landed mid-session kept the wrong Z datum and reported a height it wasn't at (agent-honesty).
    // The already-stored `e.z` is left as-is: it was correctly converted to FOOT under the old datum
    // and the entity has not physically moved; only how FUTURE wire z is interpreted changes here.
    if kind == FLY_MODE_KIND && id != gs.player_id {
        if let Some(e) = gs.world.entities.get_mut(&id) {
            let old = e.flymode;
            e.flymode = param as u8;
            if old != e.flymode {
                tracing::info!(
                    "EQ: spawn {} ('{}') FlyMode {} → {} (floating {} → {}) [#578]",
                    id, e.name, old, e.flymode,
                    eqoxide_core::coord::skips_wire_z_offset(e.is_boat, old), e.floating());
            }
        }
    }
    // Guild membership reflect (#295): the server pushes our own guild id/rank as SpawnAppearance
    // kinds when membership changes (e.g. a GM `#guild add/remove`), with no client action. Applying
    // them here keeps the agent observation's guild identity live without any guild-specific opcode. Only
    // our own spawn carries our membership. (GuildID=22, GuildRank=23, GuildShow=52.)
    if id == gs.player_id {
        const GUILD_ID: u16 = 22;
        const GUILD_RANK: u16 = 23;
        // #529: AppearanceType::FlyMode (EQEmu AT value 19) about our OWN spawn carries the
        // GravityBehavior code in `param`. In practice this handler is our levitate-CLEAR channel:
        // per EQEmu source (#587 review, verified against zone/spell_effects.cpp + zone/mob.cpp), the
        // server sends FlyMode to self ONLY on buff FADE / forced cancel — with `param=0` (gravity
        // back on). Both the mid-zone CAST-on (spell_effects.cpp:~1451) and the zone-in buff-reapply
        // (client_packet.cpp:~714) call SendAppearancePacket(FlyMode, .., ignore_self=true), so self
        // NEVER receives a `param=2/5` SET on this opcode. Levitate is therefore SET elsewhere — from
        // the self-SPAWN-STRUCT `flymode` byte at zone-in (see the self-spawn branch in
        // `register_spawn`, baked 2/0) — and CLEARED here when `param==0` arrives. Routing `param`
        // through `is_levitating_flymode` keeps the (dead-on-this-path) 2/5 arm defensively correct.
        // The mid-zone cast-ON is NOT observable here — it arrives on the buff channel instead and
        // is decoded by `apply_buff` / `apply_buff_create` via SPA 57 (#586). The two channels are
        // separate fields inside `GameState::levitate`; neither can clobber the other.
        match kind {
            GUILD_ID   => { gs.player_guild_id = param;
                            tracing::info!("EQ: guild membership changed → guild_id={}", param); }
            GUILD_RANK => { gs.player_guild_rank = param; }
            FLY_MODE_KIND => { gs.levitate.set_flymode(eqoxide_core::coord::is_levitating_flymode(param as u8));
                            tracing::info!("EQ: self FlyMode appearance param={} → levitating={}",
                                           param, gs.player_levitating()); }
            _ => {}
        }
    }
}

/// Resolve "does this spell id carry SPA 57 (SE_Levitate)?" against the loaded `spells_us.txt`.
/// Three-valued: `None` = we have no row for that id (or no table loaded) — NEVER "no". (#586)
fn spell_is_levitate(spell_id: u32) -> Option<bool> {
    eqoxide_core::spells::has_effect(spell_id, eqoxide_core::spells::SPA_LEVITATE)
}

/// Spell-id sentinel both buff opcodes use for "this slot is being emptied" (not a real spell).
const BUFF_SPELL_NONE: u32 = 0xFFFF_FFFF;

/// OP_Buff — a single buff slot's state for one entity (EQEmu `SpellBuffPacket_Struct`).
///
/// **Why we decode this at all (#586, agent-honesty).** A Levitate cast that lands on us mid-zone is
/// invisible on the appearance channel: EQEmu's `zone/spell_effects.cpp` sends the type-19 FlyMode
/// appearance with `ignore_self=true` ("this sends the levitate packet to everybody else who does
/// not otherwise receive the buff packet"). The real RoF2 client is expected to notice its own
/// levitate by cross-referencing the buff's spell id against **SPA 57** in its spell table. Without
/// this handler `player_levitating` stayed `false` while the character genuinely floated, until the
/// next zone-in — a state the client reported as truth and wasn't.
///
/// RoF2 wire layout, EXACTLY 100 bytes (`common/patches/rof2_structs.h`, `ENCODE(OP_Buff)`):
/// ```text
///   000 entityid u32          — whose buff this is
///   004 effect_type u8 | 005 level u8 | 006..007 padding
///   008 bard_modifier f32
///   012 spellid u32           — 0xFFFFFFFF = "slot emptied" sentinel
///   016 duration i32 (signed — -1000 = PERMANENT_BUFF_DURATION) | 020 caster player_id u32 | 024 num_hits u32
///   028 y f32 | 032 x f32 | 036 z f32 | 040 unknown | 044..091 slot_data[12] i32
///   092 slotid u32
///   096 bufffade u32          — 1 = FADING, 2 = active (the ENCODE maps emu 0 → 2)
/// ```
fn apply_buff(gs: &mut GameState, payload: &[u8]) {
    apply_buff_with(gs, payload, spell_is_levitate)
}

/// [`apply_buff`] with the SPA lookup injected (so tests need no process-global spell table).
fn apply_buff_with(gs: &mut GameState, payload: &[u8], is_levitate: impl Fn(u32) -> Option<bool>) {
    const SPELL_BUFF_PACKET_LEN: usize = 100;
    if payload.len() < SPELL_BUFF_PACKET_LEN { return; }
    let entity_id = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    // Only OUR OWN buffs bear on our levitate state. A buff on a target/group member arrives on the
    // same opcode and must not touch us.
    if entity_id != gs.player_id { return; }
    let spell_id = u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]]);
    // #1127: OP_Buff's `duration` field (remaining ticks) — see `BuffSlot::duration_ticks`. SIGNED:
    // EQEmu's `Buffs_Struct::ticsremaining` is int32 (PERMANENT_BUFF_DURATION = -1000 for a
    // permanent buff) copied bit-for-bit into this nominally-uint32 wire field.
    let duration = i32::from_le_bytes([payload[16], payload[17], payload[18], payload[19]]);
    let slot_id  = u32::from_le_bytes([payload[92], payload[93], payload[94], payload[95]]);
    let bufffade = u32::from_le_bytes([payload[96], payload[97], payload[98], payload[99]]);
    const FADING: u32 = 1;
    let fading = bufffade == FADING || spell_id == BUFF_SPELL_NONE;
    let lev = if fading { None } else { is_levitate(spell_id) };
    let before = gs.player_levitating();
    gs.levitate.buff_slot_changed(slot_id, lev, fading);
    if gs.player_levitating() != before {
        tracing::info!("EQ: self buff slot {slot_id} spell {spell_id} fading={fading} → levitating={}",
                       gs.player_levitating());
    }
    // General buff list (#1127) — alongside the levitate-only channel above, fed by the same packet.
    if fading {
        gs.buff_slot_clear(slot_id);
    } else {
        gs.buff_slot_set(slot_id, spell_id, duration);
    }
}

/// OP_BuffCreate — the buff-icon list for one entity. Sent when a buff is ADDED (RoF2 takes the
/// SoD-and-later path in `Mob::AddBuff` → `MakeBuffsPacket`), when the whole bar is resynced
/// (`all_buffs=1`, e.g. at zone-in), and to remove a single icon.
///
/// RoF2 wire layout (`ENCODE(OP_BuffCreate)`), variable length:
/// ```text
///   000 entity_id u32
///   004 tic_timer u32
///   008 all_buffs u8   — 1 = this IS the complete buff list; 0 = one slot added/removed
///   009 count u16
///   011 count × { buff_slot u32, spell_id u32, tics_remaining i32 (signed, same -1000 permanent sentinel as OP_Buff's `duration`), num_hits u32, caster CSTRING }
///   ... type u8
/// ```
fn apply_buff_create(gs: &mut GameState, payload: &[u8]) {
    apply_buff_create_with(gs, payload, spell_is_levitate)
}

/// [`apply_buff_create`] with the SPA lookup injected (so tests need no process-global spell table).
fn apply_buff_create_with(gs: &mut GameState, payload: &[u8], is_levitate: impl Fn(u32) -> Option<bool>) {
    const HEADER_LEN: usize = 11;
    if payload.len() < HEADER_LEN { return; }
    let entity_id = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    if entity_id != gs.player_id { return; }
    let all_buffs = payload[8] == 1;
    let count     = u16::from_le_bytes([payload[9], payload[10]]) as usize;

    // (slot, spell_id, tics_remaining) for every entry we could fully decode. A truncated/garbled
    // tail aborts the whole packet rather than applying a partial list: a partial list read as a
    // SNAPSHOT would silently drop real buffs.
    let mut entries: Vec<(u32, u32, i32)> = Vec::with_capacity(count);
    let mut off = HEADER_LEN;
    for _ in 0..count {
        if off + 16 > payload.len() { return; }
        let slot     = u32::from_le_bytes([payload[off],      payload[off + 1],  payload[off + 2],  payload[off + 3]]);
        let spell_id = u32::from_le_bytes([payload[off + 4],  payload[off + 5],  payload[off + 6],  payload[off + 7]]);
        // #1127: `tics_remaining` — see `BuffSlot::duration_ticks`. SIGNED, same reasoning as
        // OP_Buff's `duration` above (EQEmu's `Buffs_Struct::ticsremaining` is int32).
        let tics_remaining = i32::from_le_bytes([payload[off + 8], payload[off + 9], payload[off + 10], payload[off + 11]]);
        off += 16;
        // caster name: NUL-terminated, variable length (often empty).
        let Some(nul) = payload[off..].iter().position(|&b| b == 0) else { return; };
        off += nul + 1;
        entries.push((slot, spell_id, tics_remaining));
    }

    let before = gs.player_levitating();
    if all_buffs {
        let resolved: Vec<(u32, Option<bool>)> = entries.iter()
            .filter(|&&(_, spell_id, _)| spell_id != BUFF_SPELL_NONE)
            .map(|&(slot, spell_id, _)| (slot, is_levitate(spell_id)))
            .collect();
        gs.levitate.resync_from_snapshot(&resolved);
        // General buff list (#1127): a full snapshot REPLACES the whole map, same "trust it
        // completely" contract as the levitate resync above.
        let general: Vec<(u32, u32, i32)> = entries.iter()
            .filter(|&&(_, spell_id, _)| spell_id != BUFF_SPELL_NONE)
            .copied()
            .collect();
        gs.buffs_resync(&general);
    } else {
        for (slot, spell_id, tics_remaining) in entries {
            let fading = spell_id == BUFF_SPELL_NONE;
            let lev = if fading { None } else { is_levitate(spell_id) };
            gs.levitate.buff_slot_changed(slot, lev, fading);
            // General buff list (#1127) — alongside the levitate-only channel above.
            if fading {
                gs.buff_slot_clear(slot);
            } else {
                gs.buff_slot_set(slot, spell_id, tics_remaining);
            }
        }
    }
    if gs.player_levitating() != before {
        tracing::info!("EQ: self buff list (all={all_buffs}, {count} entries) → levitating={}",
                       gs.player_levitating());
    }
}

/// OP_SpecialMesg — NPC dialogue / emotes, where quest text arrives.
/// SpecialMesg_Struct: header[3] + msg_type(u32) + target_spawn_id(u32) +
/// sayer(null-terminated, variable) + unknown[12] + message(null-terminated).
/// Logged with kind "npc" so the quest dialogue panel can pick it out.
const ABILITY_COOLDOWN_MSG: &str = "Ability recovery time not yet met";

/// `OP_Bind_Wound` reply (`BindWound_Struct`: to u16, pad u16, type u16, pad u16): the server's
/// progress report for a Bind Wound we started. Types with no meaning to an agent (0 = unlock) are
/// ignored. (#1227)
fn apply_bind_wound(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 6 { return; }
    let kind = u16::from_le_bytes([payload[4], payload[5]]);
    if let Some((verb, text)) = bind_wound_reply(kind) {
        gs.push_event("combat", &format!("bind_wound_{verb}"), "", verb != "failed", text);
    }
}

fn apply_special_message(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 12 { return; }
    // sayer is a null-terminated string starting at offset 11.
    let sayer_start = 11;
    let rel_end = payload[sayer_start..].iter().position(|&b| b == 0);
    let Some(rel_end) = rel_end else { return; };
    let sayer = String::from_utf8_lossy(&payload[sayer_start..sayer_start + rel_end]).to_string();
    // message follows sayer's null + 12 unknown bytes.
    let msg_start = sayer_start + rel_end + 1 + 12;
    if msg_start >= payload.len() { return; }
    let msg = String::from_utf8_lossy(&payload[msg_start..])
        .trim_end_matches('\0')
        .to_string();
    let (msg, choices, item_links) = parse_say_links(&msg);
    if msg.trim().is_empty() || is_debug_spam(&msg) { return; }
    // The server refuses a skill ability inside its reuse window with this line (EQEmu
    // `Handle_OP_Sneak`/`Hide`/`Mend`/…); surface it as a combat event so `combat.ability`'s
    // "outcome unconfirmed" can be resolved (#1227).
    if sayer.is_empty() && msg.starts_with(ABILITY_COOLDOWN_MSG) {
        gs.push_event("combat", "ability_cooldown", "", false, &msg);
    }
    // A new NPC line carrying clickable saylinks (e.g. a Soulbinder's "[bind your soul]") replaces
    // the current dialogue choices (#120).
    if !choices.is_empty() { gs.dialogue_choices = choices; }
    if sayer.is_empty() {
        gs.log_msg_with_item_links("npc", &msg, item_links);
    } else {
        gs.log_msg_with_item_links("npc", &format!("{} says, '{}'", sayer, msg), item_links);
    }
}

/// EQEmu marks a zone line with no fixed destination/trigger coordinate using the sentinel
/// `999999`. Such an entry is not a real navigable point — treat any coord at/near it as garbage.
fn is_sentinel_zone_point(x: f32, y: f32, z: f32) -> bool {
    const SENTINEL: f32 = 900_000.0;
    x.abs() >= SENTINEL || y.abs() >= SENTINEL || z.abs() >= SENTINEL
}

/// `OP_SendZonepoints` — `uint32 count`, then **`count + 1`** × `ZonePointEntry_S`
/// (`SIZE_ZONE_POINT_ENTRY` = 32 octets for RoF2).
///
/// **The trailing entry is a terminator, not a zone point (#1094).** EQEmu sizes the packet for
/// `count + 1` entries and fills only `count`: `eqemu:zone/client.cpp@5dc093fe5:6956` allocates
/// `(count + 1) * sizeof(ZonePoint_Entry)` and `:6959` writes `zp->count = count`, and the RoF2
/// ENCODE does the same — `eqemu:common/patches/rof2.cpp@5dc093fe5:3630` allocates `(emu->count + 1)`, `:3632`
/// copies the count onto the wire, `:3633` loops `i < emu->count`. The struct comment says it
/// outright: "Always add one extra to the end after all zonepoints"
/// (`eqemu:common/eq_packet_structs.h@5dc093fe5:2460`). `ALLOC_VAR_ENCODE` memsets its fresh buffer
/// (`eqemu:common/patches/ss_define.h@7ab909ee4:57`), so the extra entry arrives as deterministic **zeros**, not as
/// garbage. Bounding the loop by `payload.len()` therefore parsed it as a record and published a
/// phantom entrance at the origin with `zone_id = 0` in every zone. **The loop is bounded by
/// `count`.**
///
/// **The terminator is identified by its INDEX, never by its value.** Filtering `(0,0,0)` would be
/// wrong: #150 recorded a live Nektulos zone-point list carrying four legitimate all-zero rows from
/// the server's own table (`number` 1, 2, 3 and 77). A coordinate filter would silently drop real
/// zone points, and its effects would be indistinguishable from the bug it was meant to fix.
///
/// **The published length is NOT `count`.** The `999999` sentinel drop (#136) is a separate filter
/// that runs *inside* the counted range, so `zone_points.len()` can be strictly less than `count`.
/// Nothing may assert equality between them.
///
/// **The header is detected, not assumed.** The two candidate shapes are distinguishable exactly:
/// a headed payload is `4 + 32 * M` so `(len - 4) % 32 == 0`, while a bare array is `32 * N` so
/// `(len - 4) % 32 == 28` for every `N >= 1`. When the header is absent **there is no count to
/// bound by**, and this falls back to the pre-#1094 behaviour — parse to the end of the payload,
/// which cannot recognise a terminator. That path is reachable only for a shape RoF2 does not send.
/// A `count` larger than the entries actually present is clamped to what is there, so neither path
/// can panic or read past the payload.
fn apply_zone_points(gs: &mut GameState, payload: &[u8]) {
    let has_header =
        payload.len() >= 4 && (payload.len() - 4).is_multiple_of(SIZE_ZONE_POINT_ENTRY);
    let offset = if has_header { 4 } else { 0 };
    // How many whole entries the payload can actually supply after the header.
    let available = (payload.len() - offset) / SIZE_ZONE_POINT_ENTRY;
    // Bound by the count when we have one. Clamped to `available` so a malformed or truncated
    // packet cannot drive the loop past the buffer; without a header there is no count, so the
    // payload length is the only bound left.
    let to_read = if has_header {
        let advertised =
            u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
        if advertised > available {
            tracing::warn!(
                "EQ: OP_SendZonepoints advertises {} zone points but only {} entries are present \
                 ({} payload octets); reading {}",
                advertised, available, payload.len(), available
            );
        }
        advertised.min(available)
    } else {
        tracing::debug!(
            "EQ: OP_SendZonepoints has no count header ({} octets); parsing to end of payload, so \
             a trailing terminator entry cannot be recognised",
            payload.len()
        );
        available
    };
    gs.world.zone_points.clear();
    let mut i = offset;
    for _ in 0..to_read {
        let e = unsafe { safe_read::<ZonePointEntry_S>(&payload[i..]) };
        i += SIZE_ZONE_POINT_ENTRY;
        // Copy out of the packed struct before use (unaligned field refs are UB).
        let (ex, ey, ez, heading, iterator, zoneid) = (e.x, e.y, e.z, e.heading, e.iterator, e.zoneid);
        // Drop sentinel/garbage zone points: EQEmu uses 999999 as a "no coordinate" marker for some
        // zone lines. Feeding it into the auto-zone-cross proximity math and destination selection
        // corrupts them (a point ~1e6 units away), so ignore any entry with a sentinel coordinate
        // (#136).
        if is_sentinel_zone_point(ex, ey, ez) {
            tracing::debug!("EQ: ignoring sentinel zone point zone_id={} x={:.0} y={:.0}", zoneid, ex, ey);
            continue;
        }
        gs.world.zone_points.push(ZonePoint {
            iterator,
            server_x: ex,
            server_y: ey,
            server_z: ez,
            heading,
            zone_id: zoneid,
        });
    }
    tracing::info!("EQ: {} zone exit points received:", gs.world.zone_points.len());
    for zp in &gs.world.zone_points {
        tracing::info!("  zone_id={} server_x={:.1} server_y={:.1} z={:.1} heading={:.1}",
                  zp.zone_id, zp.server_x, zp.server_y, zp.server_z, zp.heading);
    }
}

/// OP_SpawnDoor — a header-less flat array of Door_Struct records (max 500).
/// RoF2 records are 100 bytes: the server's internal 80-byte Door_Struct is ENCODE-expanded
/// to the 100-byte RoF2 client struct (EQEmu `ENCODE(OP_SpawnDoor)`), which appends 20 bytes
/// of RoF2-only trailing fields after `door_param`. The fields we read all sit in the first
/// 80 bytes (identical in both structs); only the per-record STRIDE differs, so an 80-byte
/// stride drifts every record after the first and decodes garbage/empty names.
/// Wire order is y(north) then x(east); we store client convention (x=east, y=north).
fn apply_spawn_doors(gs: &mut GameState, p: &[u8]) {
    const REC: usize = 100;
    let rd_f32 = |b: &[u8], o: usize| f32::from_le_bytes([b[o], b[o+1], b[o+2], b[o+3]]);
    let rd_u32 = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o+1], b[o+2], b[o+3]]);
    let mut off = 0;
    while off + REC <= p.len() {
        let r = &p[off..off + REC];
        let name_end = r[..32].iter().position(|&c| c == 0).unwrap_or(32);
        let name = String::from_utf8_lossy(&r[..name_end]).into_owned();
        let door = eqoxide_core::game_state::Door {
            door_id: r[60],
            name,
            y: rd_f32(r, 32),   // north (yPos)
            x: rd_f32(r, 36),   // east  (xPos)
            z: rd_f32(r, 40),
            heading: rd_f32(r, 44),
            incline: rd_u32(r, 48) as i32,
            size: u16::from_le_bytes([r[52], r[53]]),
            opentype: r[61],
            invert_state: r[63] != 0,
            is_open: r[62] != 0,   // state_at_spawn is already invert-adjusted
            door_param: rd_u32(r, 64),
        };
        gs.upsert_door(door);
        off += REC;
    }
}

/// OP_MoveDoor — MoveDoor_Struct {door_id u8, action u8}. For a normal door 0x02=open,
/// 0x03=close; for an inverted door the meaning flips, so we store the visual open state as
/// (action == 0x02) XOR invert_state.
///
/// A lift door (opentype 59) is the exception. The server already flips the action for an inverted
/// lift and the native client applies it unchanged, as a live ride on jimbo.lan showed (a platform
/// that took the XOR never moved), so a lift's `is_open` is `action == 0x02`. That makes the moved
/// state `is_open != invert_state` for an inverted and a non-inverted lift alike. No other door
/// changed: it was not tested live and keeps the XOR.
fn apply_move_door(gs: &mut GameState, p: &[u8]) {
    if p.len() < 2 { return; }
    let door_id = p[0];
    let action_open = p[1] == 0x02;
    let door = gs.world.doors.get(&door_id);
    let is_lift = door.is_some_and(|d| d.opentype == eqoxide_core::lift::LIFT_OPENTYPE);
    let invert = door.is_some_and(|d| d.invert_state);
    gs.set_door_open(door_id, if is_lift { action_open } else { action_open ^ invert });
    gs.push_ack(ServerAck::DoorMoved { door_id });
}

fn apply_bind_respawn(gs: &mut GameState, payload: &[u8]) {
    if payload.len() < 20 { return; }
    let mut r = WireReader::new(payload, "OP_Respawn");
    r.skip(4); // spawn_id / zone_id header (unused here)
    gs.player_x = r.f32();
    gs.player_y = r.f32();
    gs.player_z = r.f32() - eqoxide_core::coord::WIRE_Z_OFFSET; // wire→foot datum (#522)
    gs.player_pos_known = true; // server-authoritative respawn point (#513)
    // #660 B2: the SERVER has now told us where we are, so the position is no longer the
    // client's crossing guess. This is the ONLY kind of event that clears it — the zone echo
    // settles which ZONE, not where in it.
    gs.position_provisional_since = None;

    // Real EQ revives a bind-respawned character at FULL HP. `apply_death` zeroed hp_pct and left
    // cur_hp/max_hp stale, so without this the HUD/API show a dead-but-full contradiction
    // (hp/hp_max full, hp_pct 0) until some later OP_HPUpdate happens to reconcile it (eqoxide#68).
    let full = gs.max_hp.max(1);
    // #1005: "real EQ revives at FULL HP" is the client's assumption about server behaviour, not a
    // figure the server sent — `update_hp_estimated` writes it without marking it confirmed.
    gs.update_hp_estimated(gs.player_id, full, full); // cur=max → hp_pct=100, consistent with hp/hp_max
    gs.strategy = "Respawning...".into();
    gs.log_msg("zone", "Respawning at bind point");
}

/// Apply a WearChange: update one equipment slot's material + tint on an entity.
pub fn apply_wear_change(gs: &mut GameState, p: &[u8]) {
    use crate::protocol::{WearChange_S, SIZE_WEAR_CHANGE, safe_read};
    if p.len() < SIZE_WEAR_CHANGE { return; }
    let wc: WearChange_S = unsafe { safe_read(p) };
    let slot = wc.wear_slot_id as usize;
    if slot >= 9 { return; }
    let spawn_id = wc.spawn_id as u32;
    let material = wc.material as u32;
    let color = wc.color; // [B, G, R, UseTint]
    let tint = [color[2], color[1], color[0]]; // store RGB
    // The local player is registered separately (not in `entities`), so a WearChange
    // for the player's own spawn_id must update the player fields, or live equip/unequip
    // (e.g. GM #gearup) never shows on the player until a re-zone re-parses the profile.
    if spawn_id == gs.player_id {
        gs.player_equipment[slot] = material;
        gs.player_equipment_tint[slot] = tint;
    } else if let Some(e) = gs.world.entities.get_mut(&spawn_id) {
        e.equipment[slot] = material;
        e.equipment_tint[slot] = tint;
    }
}

/// EQEmu's `LootResponse` enum (zone/common.h) — the `response` byte of MoneyOnCorpse_Struct,
/// the server's only ack for a client OP_LootRequest. Verified against zone/corpse.cpp
/// `MakeLootRequestPackets` (sets `Normal`/`LootAll` on success) and `SendLootReqErrorPacket`
/// (sets `SomeoneElse`/`NotAtThisTime`/`Hostiles`/`TooFar` on refusal) — see protocol.rs OP_MONEY_ON_CORPSE.
fn loot_refusal_reason(response: u8) -> Option<&'static str> {
    match response {
        1 | 3 | 6 => None, // Normal / Normal2 / LootAll — accepted, not a refusal.
        0 => Some("someone else is looting it"),
        2 => Some("not at this time"),
        4 => Some("hostiles nearby"),
        5 => Some("too far away"),
        _ => Some("refused"),
    }
}

/// #414: `OP_MoneyOnCorpse` carries no corpse/entity id anywhere in its 20 bytes (verified against
/// the RoF2 wire — `moneyOnCorpseStruct` is response(u8) + 2 fixed per-response-path constants +
/// 1 true pad byte + pp/gp/sp/cp; no ENCODE/DECODE override exists for RoF2 so it's sent verbatim;
/// see ~/git/eq_kb/loot-protocol.md for full citations). The ONLY correlation
/// available to the client is its OWN request state: this ack is only meaningful while we are
/// ACTUALLY still on the open session we most recently asked to loot — i.e. `loot_session_active`
/// is true and we haven't given up and started a defensive close (`loot_defensive_close_at`). Any
/// other state means this packet cannot belong to the current request: applying it anyway would
/// misattribute a late ack for a corpse we've moved on from onto whatever session happens to be
/// open now. Drop it and say so instead of guessing (agent-honesty).
///
/// NOTE: we deliberately do NOT gate on `loot_confirmed`. Normal(1)/Normal2(3)/LootAll(6) are all
/// "the server accepted" for ONE still-open session, and LootAll(6) is a documented SECOND, trailing
/// OP_MoneyOnCorpse that legitimately arrives on an already-`loot_confirmed` session (see below).
/// Gating on `loot_confirmed` would swallow that legit same-session trailer as "stale" and — worse —
/// mask the existing regression tests that prove LootAll(6) is not treated as a refusal (#414 review).
fn apply_money_on_corpse(gs: &mut GameState, payload: &[u8]) {
    // MoneyOnCorpse_Struct: response(u8) + 3×pad + platinum(u32) + gold(u32) + silver(u32) + copper(u32)
    if payload.len() < 20 { return; }
    if !gs.loot_session_active || gs.loot_defensive_close_at.is_some() {
        tracing::info!(
            "EQ: stale OP_MoneyOnCorpse discarded (session_active={}, confirmed={}, \
             defensive_close_pending={}, current_corpse={:?}) — not applied to any session (#414)",
            gs.loot_session_active, gs.loot_confirmed, gs.loot_defensive_close_at.is_some(),
            gs.loot_current_corpse,
        );
        return;
    }
    let response = payload[0];
    if let Some(reason) = loot_refusal_reason(response) {
        // The corpse never opened — say so honestly (distinct from "Looting complete") instead of
        // letting the auto-loot timer silently declare the session done with zero items (#346).
        let corpse_id = gs.loot_current_corpse.take();
        gs.loot_session_active = false;
        gs.loot_confirmed = false;
        gs.loot_last_activity = None;
        gs.loot_end_requested_at = None;
        if let Some(corpse_id) = corpse_id {
            gs.push_ack(ServerAck::LootRefused { corpse_id, reason });
        }
        let msg = format!("Loot refused: {reason}");
        gs.log_msg("loot", &msg);
        gs.push_event("loot", "refused", "system", true, &msg);
        tracing::warn!(
            "EQ: OP_MoneyOnCorpse refused loot (response={response}, corpse_id={corpse_id:?})"
        );
        // Let the queue move on to the next corpse rather than getting stuck behind this refusal.
        gs.loot_queued_at = gs.pending_loot.front().map(|_| std::time::Instant::now());
        return;
    }
    // Normal(1) / Normal2(3) / LootAll(6) — the server accepted the request.
    if let Some(corpse_id) = gs.loot_current_corpse {
        gs.push_ack(ServerAck::LootOpened { corpse_id });
    }
    gs.loot_confirmed = true;
    gs.loot_last_activity = Some(std::time::Instant::now());

    // ONLY Normal(1)/Normal2(3) carry the corpse's coin: they are the reply to OP_LootRequest built
    // by `Corpse::MakeLootRequestPackets` (eqemu:zone/corpse.cpp@7ab909ee4:1139), which is the one place that fills
    // the platinum/gold/silver/copper fields. LootAll(6) is the SoD+ "all items were sent" marker
    // that trails the item packets — it is NOT a fresh accept and must never credit coin.
    //
    // Crediting it happens to be harmless TODAY only because `BasePacket` memsets the buffer
    // (eqemu:common/base_packet.cpp@491b1edd1:31) so a LootAll packet carries zeros. That makes coin correctness
    // load-bearing on a server-side memset — in the exact field whose polarity was already inverted
    // once (see above: every looted coin used to be silently discarded). A two-value match is free;
    // don't bet the purse on someone else's memset (#346 review).
    if !matches!(response, 1 | 3) {
        return;
    }

    let platinum = u32::from_le_bytes([payload[4],  payload[5],  payload[6],  payload[7]]);
    let gold     = u32::from_le_bytes([payload[8],  payload[9],  payload[10], payload[11]]);
    let silver   = u32::from_le_bytes([payload[12], payload[13], payload[14], payload[15]]);
    let copper   = u32::from_le_bytes([payload[16], payload[17], payload[18], payload[19]]);
    if platinum > 0 || gold > 0 || silver > 0 || copper > 0 {
        // Add the looted coins to the on-hand total for the HUD. Corpse loot calls the server's
        // AddMoneyToPP with update_client=false (verified in EQEmu), so it does NOT also send an
        // OP_MoneyUpdate — this is the only coin notification for loot, so we must add here.
        gs.coin[0] = gs.coin[0].saturating_add(platinum);
        gs.coin[1] = gs.coin[1].saturating_add(gold);
        gs.coin[2] = gs.coin[2].saturating_add(silver);
        gs.coin[3] = gs.coin[3].saturating_add(copper);
        let mut parts = Vec::new();
        if platinum > 0 { parts.push(format!("{}pp", platinum)); }
        if gold     > 0 { parts.push(format!("{}gp", gold)); }
        if silver   > 0 { parts.push(format!("{}sp", silver)); }
        if copper   > 0 { parts.push(format!("{}cp", copper)); }
        gs.log_msg("loot", &format!("Looted coins: {}", parts.join(", ")));
        tracing::info!("EQ: looted coins: {}", parts.join(", "));
    } else {
        tracing::info!("EQ: no coins on corpse");
    }
}

/// OP_LootComplete — a 0-byte packet the server sends for TWO very different outcomes, and it is
/// byte-identical in both, so the packet alone cannot tell them apart (#346 review):
///
///   1. The genuine close: `Corpse::EndLoot` (eqemu:zone/corpse.cpp@7ab909ee4:1787), sent in reply to OUR
///      OP_EndLootRequest. This — and only this — means "the loot session finished".
///   2. A server-side ABORT of an item take: `Corpse::LootCorpseItem` (eqemu:zone/corpse.cpp@7ab909ee4:1419)
///      answers our OP_LootItem echo with `SendEndLootErrorPacket` (eqemu:zone/corpse.cpp@7ab909ee4:50 → a 0-byte
///      OP_LootComplete) on EVERY error path — LORE conflict (eqemu:zone/corpse.cpp@7ab909ee4:1535, :1548),
///      cursor-not-empty (eqemu:zone/corpse.cpp@7ab909ee4:1459 — a live condition for this client, see #275), loot
///      cooldown, not-the-looter, zoning, and others. The items STAY ON THE CORPSE.
///
/// Reporting (2) as "Looting complete" would be exactly the #346 lie relocated from the timer to
/// the item path: the agent concludes the corpse is done and walks away, leaving the loot behind.
///
/// The discriminator is our own state, not the packet: we only ever send OP_EndLootRequest from
/// `LootTickAction::Close`, which sets `loot_end_requested_at`. So:
///   - `loot_end_requested_at.is_some()` → we asked to close → a genuine completion.
///   - an open, CONFIRMED session that we never asked to close → the server aborted → say so.
///   - anything else (no session, or a session that hasn't been accepted yet) → a stray/late
///     packet (e.g. arriving after our own TimedOut, while the NEXT corpse is already opening).
///     It must not be attributed to that corpse — leave the session untouched.
///
/// #414 REVIEW. That third bucket used to be reached by simply falling through — but "TimedOut"
/// (giving up on branch 1's own close-ack) used to fully clear the session immediately, so once
/// the next corpse was confirmed, a truly-late reply to the PREVIOUS corpse's close would land in
/// branch 2 instead (`session_active && confirmed`, now true for the NEW corpse) and get reported
/// as an "aborted" outcome for it — a misattribution of the exact same shape #414 reports for
/// `OP_MoneyOnCorpse`. `TimedOut` and `OpenTimedOut` now both enter a defensive-close quarantine
/// (`loot_defensive_close_at`, withholding the next `Open` until it resolves) instead of clearing
/// immediately — branch 0 below drains a reply that arrives during that quarantine silently,
/// NARROWING (not eliminating) this gap with the same mechanism used for the coin ack. Symmetric to
/// the acknowledged `OP_MoneyOnCorpse` residual: a very-late OP_LootComplete for an abandoned corpse
/// arriving AFTER `DefensiveCloseTimedOut` has fired and the next corpse is confirmed still reaches
/// branch 2 and would be misreported as an abort of that healthy new corpse. The packet is 0-byte
/// and carries no corpse id, so once the quarantine window closes the two are indistinguishable —
/// the window shrinks the race, it does not close it.
fn apply_loot_complete(gs: &mut GameState) {
    // (0) #414: a reply to OUR speculative/defensive OP_EndLootRequest, sent after we already gave
    // up on this corpse (`OpenTimedOut` — never confirmed open — or `TimedOut` — confirmed but its
    // own close-ack never arrived). The definitive failure was already reported at that point; this
    // just confirms the server released the lock. Checked FIRST, before either "real" branch below,
    // so a late reply here can never be mistaken for a genuine close (1) or misfire as an abort of
    // whatever corpse the queue opens next (2) — exactly the branch-2 misattribution #414 reports.
    if gs.loot_defensive_close_at.is_some() {
        let corpse_id = gs.loot_current_corpse.take();
        gs.loot_session_active = false;
        gs.loot_confirmed = false;
        gs.loot_defensive_close_at = None;
        tracing::info!(
            "EQ: defensive OP_EndLootRequest acked for corpse_id={:?} — lock released, resuming queue (#414)",
            corpse_id
        );
        gs.loot_queued_at = gs.pending_loot.front().map(|_| std::time::Instant::now());
        return;
    }

    // (1) Genuine close — this is the ONLY place "Looting complete" may be emitted.
    if gs.loot_end_requested_at.is_some() {
        let corpse_id = gs.loot_current_corpse.take();
        gs.loot_session_active = false;
        gs.loot_confirmed = false;
        gs.loot_last_activity = None;
        gs.loot_end_requested_at = None;
        gs.log_msg("loot", "Looting complete");
        gs.push_event("loot", "complete", "system", true, "Looting complete");
        tracing::info!("EQ: OP_LootComplete received — loot session closed by server (corpse_id={corpse_id:?})");
        gs.loot_queued_at = gs.pending_loot.front().map(|_| std::time::Instant::now());
        return;
    }

    // (2) We never asked to close, but a confirmed session was open → the server aborted an item
    // take (LORE / cursor-not-empty / …). Items remain on the corpse; report it honestly.
    if gs.loot_session_active && gs.loot_confirmed {
        let corpse_id = gs.loot_current_corpse.take();
        gs.loot_session_active = false;
        gs.loot_confirmed = false;
        gs.loot_last_activity = None;
        gs.loot_end_requested_at = None;
        let msg = format!(
            "Loot aborted by the server — items may remain on the corpse (corpse_id={corpse_id:?}). \
             A full cursor or a LORE-conflicting item is the usual cause."
        );
        gs.log_msg("loot", &msg);
        gs.push_event("loot", "aborted", "system", true, &msg);
        tracing::warn!("EQ: {msg}");
        gs.loot_queued_at = gs.pending_loot.front().map(|_| std::time::Instant::now());
        return;
    }

    // (3) Stray/late packet. Do NOT clear state: a session may have just opened for the NEXT
    // corpse (which this packet has nothing to do with — it is 0-byte and carries no corpse id).
    tracing::info!(
        "EQ: stray OP_LootComplete (no close pending, confirmed={}) — ignoring, not attributing it \
         to corpse_id={:?}",
        gs.loot_confirmed, gs.loot_current_corpse,
    );
}

/// OP_MoneyUpdate — the server's authoritative NEW coin total after a change that it tracks
/// server-side (trade completion, quest reward, trader sell, etc.). Without handling this the HUD
/// coin stayed stuck at the login-profile value. (Loot uses OP_MoneyOnCorpse; merchant *buys* are
/// deducted client-side — see the /buy path — because the server takes the money with
/// update_client=false and sends nothing.)
fn apply_money_update(gs: &mut GameState, payload: &[u8]) {
    // MoneyUpdate_Struct (16 bytes): platinum/gold/silver/copper as int32.
    if payload.len() < 16 { return; }
    let rd = |o: usize| i32::from_le_bytes([payload[o], payload[o + 1], payload[o + 2], payload[o + 3]]).max(0) as u32;
    gs.coin = [rd(0), rd(4), rd(8), rd(12)];
    tracing::info!("EQ: money update -> {}p {}g {}s {}c", gs.coin[0], gs.coin[1], gs.coin[2], gs.coin[3]);
}

// ── Shared spawn registration ─────────────────────────────────────────────────

/// Insert or update one spawn in `gs`. If it matches the player name the
/// player fields are updated instead and the spawn is NOT added to entities.
pub fn register_spawn(gs: &mut GameState, info: SpawnInfo) {
    let is_npc = info.npc != 0;
    // A spawn can arrive ALREADY a corpse (npc: 2=pc_corpse, 3=npc_corpse) — most commonly the
    // corpses that already exist when you zone in (delivered via OP_ZoneSpawns / OP_ZoneEntry, which
    // flow straight through here). Flag it dead + Lying so the scene renderer plays the D05 death clip
    // and the corpse lies down, instead of standing in the idle pose. Doing this in `register_spawn`
    // (the ONE path every spawn takes) covers zone-in corpses too, not just fresh OP_NewSpawn ones —
    // the earlier fix only patched the single-spawn path, so zone-in corpses still stood (#253/#118).
    let is_corpse = info.npc == 2 || info.npc == 3;

    // Self-identification: at this point `gs.player_name` may still be nothing more than
    // `config.character_name` (login.rs seeds it there before the server has said anything, and
    // RoF2's OP_PlayerProfile carries no name field at all — see `apply_player_profile` — so this
    // spawn stream is the ONLY server-authoritative source of our own character's name). A config
    // value that differs from the server's stored spelling only by case, or by incidental leading/
    // trailing whitespace (a common copy-paste slip in a TOML file), must still be recognized as
    // us — an exact/case-sensitive compare here would leave `gs.player_id` at 0 forever and drop
    // our own spawn into `gs.world.entities` as if it were some other player.
    if !is_npc && !gs.player_name.is_empty() && info.name.eq_ignore_ascii_case(gs.player_name.trim()) {
        gs.player_id      = info.spawn_id;
        // Adopt the SERVER's authoritative spelling/casing from here on. Everything downstream
        // that treats `gs.player_name` as "who am I" — most importantly the chat self-echo filter
        // in `apply_channel_message`, which silently drops our own messages bouncing back from the
        // server — must compare against this corrected value, not the raw config string, or a
        // config/server name mismatch defeats the filter and our own chat leaks through as if sent
        // by someone else (agent-honesty bug, #366).
        gs.player_name    = info.name.clone();
        gs.player_x       = info.x;
        gs.player_y       = info.y;
        // Wire→foot datum conversion (#522, see coord::WIRE_Z_OFFSET): the spawn z is the
        // model-origin datum ~3.1u above the floor. Converting here seeds the controller at
        // (approximately) the collision floor, so zone-in no longer starts with a phantom 3u fall.
        gs.player_z       = info.z - eqoxide_core::coord::WIRE_Z_OFFSET;
        gs.player_heading = info.heading;
        gs.player_level   = info.level as u32;
        gs.player_race    = eq_race_to_code(info.race).to_string();
        gs.player_race_id = info.race;
        gs.player_gender  = info.gender;
        gs.player_equipment      = info.equipment;
        gs.player_equipment_tint = info.equipment_tint;
        gs.player_face           = info.face;
        gs.player_hairstyle      = info.hairstyle;
        gs.player_haircolor      = info.haircolor;
        gs.player_beard_color    = info.beard_color;
        gs.player_beard          = info.beard;
        gs.player_eye_color1     = info.eye_color1;
        gs.player_eye_color2     = info.eye_color2;
        // Our own guild identity, from the self-spawn stream (#295). 0xFFFFFFFF/0 = no guild.
        gs.player_guild_id       = info.guild_id;
        gs.player_guild_rank     = info.guild_rank;
        // #529: zoning in ALREADY levitating — the self-spawn's `flymode` byte is the ONLY channel
        // that delivers the levitate SET to self (EQEmu FillSpawnStruct bakes it `2` for a levitating
        // client, `0` otherwise — never `5`; the zone-in FlyMode appearance is ignore_self, #587
        // review). Seed the controller's gravity-off hover from it. CLEAR (mid-zone fade) arrives
        // separately as OP_SpawnAppearance FlyMode param=0 about our own id; a mid-zone cast-ON now
        // arrives on the buff channel (SPA 57 — see `apply_buff`, #586).
        // This byte is the server's COMPLETE answer at this instant, so it also resyncs the buff
        // channel: nothing believed about buff slots in the previous zone carries over. The zone-in
        // OP_BuffCreate snapshot repopulates it.
        gs.levitate.resync_on_zone_in(eqoxide_core::coord::is_levitating_flymode(info.flymode));
        tracing::info!("EQ: player spawn id={} pos=({:.1},{:.1},{:.1}) equip={:?} guild_id={}",
            info.spawn_id, info.x, info.y, info.z, gs.player_equipment, info.guild_id);
        return;
    }

    // #478 (agent-honesty): EQEmu controller/utility spawns (zone_controller, campday/campnight,
    // faction/timer controllers, etc.) leaked into the observed entities as real targetable NPCs at
    // null/sentinel coords (e.g. campday000 at (0,0,0), zone_controller000 at
    // (30000,10000,-9999.875)) even though the native RoF2 client never lists or lets the player
    // select them. The reliable wire signal is `bodytype`, NOT `race` or the coords: EQEmu marks
    // these NoTarget (11) / NoTarget2 (60), and its own anti-cheat backstop
    // (zone/client_packet.cpp) rejects any OP_TargetCommand naming a bodytype in {11, 60, 67} as
    // POSSIBLE_HACK — the real client's UI is built around never letting the player pick one of
    // these in the first place. `race` is unreliable here: these controllers commonly ship a
    // perfectly ordinary race (e.g. 240 "TeleportMan"), not a fixed "invisible" race id, and a
    // coords-only heuristic risks hiding real content that happens to path near (0,0,0). Filter
    // at registration (never enters `gs.world.entities`) so it also matches native for by-name lookups
    // (/interact) that key off the same entity map.
    //
    // a boat race is exempt from the drop. the native client draws ferries although the player
    // cannot target them, so a ferry registers with `untargetable` set and the target, consider
    // and hail paths refuse a request that names it. bodytype 67 is flagged the same way but is
    // never dropped, since the server only rejects a target on it.
    let is_boat = crate::protocol::is_boat_race(info.race);
    let untargetable = matches!(info.body_type, 11 | 60 | 67);
    if matches!(info.body_type, 11 | 60) && !is_boat {
        tracing::debug!(
            "EQ: dropping untargetable utility spawn id={} name='{}' bodytype={}",
            info.spawn_id, info.name, info.body_type
        );
        return;
    }

    // Track the player's own pet (necro/mage/etc.) via petOwnerId.
    if gs.player_id != 0 && info.pet_owner_id == gs.player_id {
        gs.pet_id = Some(info.spawn_id);
        tracing::info!("EQ: player pet spawned id={} name='{}'", info.spawn_id, info.name);
    }

    // Wire→foot datum (#522, see coord::WIRE_Z_OFFSET): the spawn z is the model-origin datum
    // ~3.1u above the feet — subtract to store FOOT, the single datum used internally (self/
    // collision) and reported by every agent-facing position, so entities and self share one frame
    // (see the else-branch in apply_position_update for the full rationale). Boats AND Flying mobs
    // skip the server Z-offset (Mob::FixZ early-returns for both — GetIsBoat + flymode==Flying), so
    // their wire z is already at the reported datum — leave it (#548: flying NPCs were 3u low because
    // only boats were excepted). We store the RAW inputs (is_boat + current flymode) on the Entity;
    // the floating classification is DERIVED from them (`Entity::floating`) so a later flymode change
    // (OP_SpawnAppearance type-19) refreshes it instead of it being frozen here (#578).
    let z_foot = eqoxide_core::coord::wire_z_to_foot(
        info.z, eqoxide_core::coord::skips_wire_z_offset(is_boat, info.flymode));
    gs.upsert_entity(Entity {
        spawn_id:       info.spawn_id,
        name:           info.name,
        level:          info.level as u32,
        is_npc,
        x: info.x, y: info.y, z: z_foot,
        // curHp in RoF2 Spawn_Struct is an HP percent (0..100), same as Titanium. A corpse is dead —
        // force 0 so the HUD/con logic agrees with the dead pose.
        hp_pct:         if is_corpse { 0.0 } else { (info.cur_hp as f32).min(100.0) },
        cur_hp:         if is_corpse { 0 } else { info.cur_hp as i32 },
        max_hp:         100, // RoF2 spawn has no separate max_hp; treat as percent
        race:           eq_race_to_code(info.race).to_string(),
        race_id:        info.race,
        walkspeed:      info.walkspeed,
        is_boat,
        flymode:        info.flymode,
        heading:        info.heading,
        dead:           is_corpse,
        equipment:      info.equipment,
        equipment_tint: info.equipment_tint,
        gender:         info.gender,
        helm:           info.helm,
        showhelm:       info.show_helm as u8,
        face:           info.face,
        hairstyle:      info.hairstyle,
        haircolor:      info.haircolor,
        beard_color:    info.beard_color,
        beard:          info.beard,
        eye_color1:     info.eye_color1,
        eye_color2:     info.eye_color2,
        // Corpses use the Lying pose so the scene renderer picks the "dead"/D05 clip.
        pose:           if is_corpse { Pose::Lying } else { Pose::from_wire(info.stand_state as u32) },
        // #643: no gait until this entity actually sends a position update. `None` means
        // "the server has not told us", which is NOT the same as "standing still".
        gait:           None,
        // eqoxide#857: captured off the wire (see `SpawnInfo::npc_tint_index` for what is/isn't
        // established), but deliberately stops HERE — not threaded to `SceneState::Billboard` or
        // any render path, since the actual visual-application rule is unverified and today's
        // deployed content never sets it nonzero anyway. This is the "place in the client where
        // the spawn struct's appearance fields are read" the issue asks be a considered decision.
        npc_tint_index: info.npc_tint_index,
        motion: eqoxide_core::entity_motion::EntityMotion::default(),
        untargetable,
    });
}

#[cfg(test)]
mod floating_text_tests_1241 {
    use super::*;
    use eqoxide_core::game_state::FloatingKind::*;

    #[test]
    fn hits_heals_misses_and_silent_spells() {
        assert_eq!(floating_for(false, false, 12), Some(("12".into(), Damage)));
        assert_eq!(floating_for(true, true, 30), Some(("+30".into(), Heal)));
        assert_eq!(floating_for(false, false, 0), Some(("miss".into(), Miss)));
        assert_eq!(floating_for(true, false, 0), None);
        assert_eq!(floating_for(false, false, -4), Some(("dodge".into(), Miss)));
    }

    #[test]
    fn a_melee_hit_queues_text_over_its_target() {
        let mut gs = GameState::new();
        let mut b = [0u8; 13];
        b[0..2].copy_from_slice(&7u16.to_le_bytes());
        b[9..13].copy_from_slice(&25i32.to_le_bytes());
        apply_combat_damage(&mut gs, &b);
        assert_eq!(gs.floating_text.len(), 1);
        assert_eq!((gs.floating_text[0].target_id, gs.floating_text[0].text.as_str()), (7, "25"));
    }

    #[test]
    fn the_list_is_capped() {
        let mut gs = GameState::new();
        for i in 0..200 { gs.push_floating_text(1, i.to_string(), Damage); }
        assert!(gs.floating_text.len() <= 48);
        assert_eq!(gs.floating_text.last().unwrap().text, "199");
    }
}

#[cfg(test)]
mod tests {
    use eqoxide_core::game_state::Pose;
    use super::{apply_emote, apply_death, apply_who_all, class_name, con_color, consider_message, parse_player_profile,
                parse_begin_cast, apply_begin_cast, parse_memorize_spell, apply_char_inventory,
                apply_money_update, apply_money_on_corpse, apply_move_item, apply_spawn_appearance, apply_buff_with, apply_buff_create_with,
                BUFF_SPELL_NONE, apply_bind_wound, apply_special_message,
                extract_saylink_text, apply_task_description, apply_task_activity, apply_completed_tasks,
                parse_task_activity, parse_task_description, TASK_DESCRIPTION_TRAILER_LEN,
                apply_task_select_window, TASK_ACTIVITY_SHORT_LEN, TASK_ACTIVITY_LONG_MIN_LEN,
                strip_say_links, SAY_LINK_BODY_SIZE, SIZE_DEATH, SIZE_NEW_ZONE,
                apply_group_update_b, apply_group_join, apply_group_disband_you,
                apply_group_disband_other, apply_group_leader_change, apply_group_invite, apply_group_acknowledge, apply_rez_request};
    use crate::protocol::enc_eq19;
    use crate::wire::WireReader;
    use eqoxide_core::game_state::{ActivityProgress, GameState, Entity, TaskStatus};

    /// Build a RoF2 saylink: 0x12 + 56-char body + display text + 0x12.
    fn saylink(body_seed: char, text: &str) -> String {
        let body: String = std::iter::repeat_n(body_seed, SAY_LINK_BODY_SIZE).collect();
        format!("\u{12}{}{}\u{12}", body, text)
    }

    #[test]
    fn strip_say_links_extracts_label() {
        let msg = format!("Are you {} to begin?", saylink('0', "[ready]"));
        assert_eq!(strip_say_links(&msg), "Are you [ready] to begin?");
    }

    #[test]
    fn strip_say_links_handles_multiple_and_plain() {
        assert_eq!(strip_say_links("no links here"), "no links here");
        let msg = format!("{} and {}", saylink('a', "first"), saylink('b', "second"));
        assert_eq!(strip_say_links(&msg), "first and second");
    }

    #[test]
    fn strip_say_links_short_body_kept_verbatim() {
        // A control byte with too-short a body (malformed) must not eat text.
        assert_eq!(strip_say_links("a\u{12}short\u{12}b"), "ashortb");
    }

    fn make_formatted(string_id: u32, args: &[&str]) -> Vec<u8> {
        // OP_FormattedMessage: unknown0(u32) + string_id(u32) + type(u32) + NUL-separated args.
        let mut buf = Vec::new();
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&string_id.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        for a in args { buf.extend_from_slice(a.as_bytes()); buf.push(0); }
        buf
    }

    #[test]
    fn apply_formatted_message_strips_saylink_hex_body() {
        // #256: a formatted server/quest message whose argument embeds an item saylink must show
        // only the readable name, not the 56-char hex body — the says/emote paths already do this;
        // this was the remaining un-stripped render path. string_id 0 isn't in the eqstr table, so
        // the handler falls back to joining the raw args (which carry the link).
        let mut gs = GameState::new();
        let arg = format!("You need {} for this.", saylink('0', "rat whiskers"));
        super::apply_formatted_message(&mut gs, &make_formatted(0, &[&arg]));
        let logged = gs.messages.back().expect("a message was logged");
        assert!(logged.text.contains("rat whiskers"), "name kept: {:?}", logged.text);
        assert!(!logged.text.contains('\u{12}'), "control byte stripped: {:?}", logged.text);
        assert!(!logged.text.contains("00000"), "hex body stripped: {:?}", logged.text);
    }

    #[test]
    fn apply_death_of_self_zeroes_cur_hp_for_dead_pose() {
        // The self-render path derives the dead pose from cur_hp<=0 && max_hp>0,
        // so a self death packet must zero cur_hp (not just hp_pct). (eqoxide#44)
        let mut gs = GameState::new();
        gs.player_id = 42;
        gs.cur_hp = 30;
        gs.max_hp = 30;
        let mut payload = vec![0u8; SIZE_DEATH];
        payload[0..4].copy_from_slice(&42u32.to_le_bytes()); // spawn_id = player
        apply_death(&mut gs, &payload);
        assert_eq!(gs.cur_hp, 0, "self death must zero cur_hp so the dead pose triggers");
        assert!((gs.hp_pct - 0.0).abs() < 1e-4);
        assert!(gs.cur_hp <= 0 && gs.max_hp > 0, "player_dead condition must hold");
    }

    fn self_death_payload(player_id: u32) -> Vec<u8> {
        let mut p = vec![0u8; SIZE_DEATH];
        p[0..4].copy_from_slice(&player_id.to_le_bytes()); // spawn_id = player
        p
    }

    #[test]
    fn apply_death_captures_killer_and_death_time() {
        // #284: a self death records who killed us + when, persisted for the agent observation so a headless
        // agent can tell it died (and by what) even though it later respawns.
        let mut gs = GameState::new();
        gs.player_id = 7; gs.max_hp = 100; gs.cur_hp = 100;
        gs.world.entities.insert(42, test_entity(42, "a_giant_rat", 100.0));
        let mut p = vec![0u8; SIZE_DEATH];
        p[0..4].copy_from_slice(&7u32.to_le_bytes());  // spawn_id = player
        p[4..8].copy_from_slice(&42u32.to_le_bytes()); // killer_id
        super::apply_death(&mut gs, &p);
        assert!(gs.player_dead, "self death marks player_dead");
        assert_eq!(gs.killed_by, "a_giant_rat", "killer name captured");
        // An unknown killer falls back to a readable placeholder, never empty.
        let mut gs2 = GameState::new();
        gs2.player_id = 7; gs2.max_hp = 100; gs2.cur_hp = 100;
        super::apply_death(&mut gs2, &self_death_payload(7));
        assert_eq!(gs2.killed_by, "something");
    }

    #[test]
    fn apply_death_dedupes_duplicate_self_death() {
        // The server sometimes double-delivers OP_Death; the second must be ignored so we
        // don't double-log or restart the respawn timer, but player_dead_since is set once.
        let mut gs = GameState::new();
        gs.player_id = 42;
        apply_death(&mut gs, &self_death_payload(42));
        let first = gs.player_dead_since;
        assert!(first.is_some(), "first self death sets player_dead_since");
        let slain_count = gs.messages.iter().filter(|m| m.text.contains("slain")).count();
        assert_eq!(slain_count, 1);

        apply_death(&mut gs, &self_death_payload(42)); // duplicate
        assert_eq!(gs.player_dead_since, first, "duplicate must not restart the timer");
        let slain_count = gs.messages.iter().filter(|m| m.text.contains("slain")).count();
        assert_eq!(slain_count, 1, "duplicate death must not log a second slain message");
    }

    #[test]
    fn update_hp_alive_clears_death_bookkeeping() {
        let mut gs = GameState::new();
        gs.player_id = 42;
        apply_death(&mut gs, &self_death_payload(42));
        assert!(gs.player_dead_since.is_some());
        // Respawn HP restore → clears the safety-net flag.
        gs.update_hp(42, 36, 36);
        assert!(gs.player_dead_since.is_none(), "restoring HP clears player_dead_since");
    }

    fn test_entity(id: u32, name: &str, hp_pct: f32) -> Entity {
        Entity {
            walkspeed: 0.0,
            spawn_id: id, name: name.to_string(), level: 1, is_npc: true,
            x: 0.0, y: 0.0, z: 0.0, hp_pct, cur_hp: 100, max_hp: 100,
            race: String::new(), race_id: 0, heading: 0.0, dead: false,
            equipment: [0; 9], equipment_tint: [[0; 3]; 9], gender: 0, helm: 0, showhelm: 0,
            face: 0, hairstyle: 0, haircolor: 0, beard_color: 0, beard: 0, eye_color1: 0, eye_color2: 0, pose: Pose::Standing, gait: None, is_boat: false, flymode: 0,
            npc_tint_index: 0, motion: eqoxide_core::entity_motion::EntityMotion::default(), untargetable: false,
        }
    }

    #[test]
    fn begin_zone_in_clears_stale_entities_from_prior_zone() {
        // #270: a server-driven zone entry (travel, same-zone #zone, death-respawn) must purge the
        // previous zone's spawns, or respawns/re-zones leak stale + duplicate cross-zone entities into
        // name→position resolution. That purge is `begin_zone_in`, run at the TOP of every zone-entry
        // handshake before OP_ZoneEntry is even sent — NOT `apply_new_zone` (see #527rc: the near-spawn
        // burst arrives before the first OP_NewZone, so purging there wiped live near spawns).
        let mut gs = GameState::new();
        gs.world.entities.insert(1, test_entity(1, "Fippy_Darkpaw", 100.0));
        gs.world.entities.insert(2, test_entity(2, "a_gnoll_pup", 100.0));
        assert_eq!(gs.world.entities.len(), 2);
        gs.begin_zone_in();
        assert!(gs.world.entities.is_empty(), "prior-zone entities must be cleared at zone entry (#270)");
    }

    #[test]
    fn first_new_zone_does_not_wipe_near_spawns_that_preceded_it() {
        // #527rc regression (agent-honesty): the real EQEmu wire order at zone-in is self-spawn +
        // every ≤600u near spawn (each an individual OP_ZoneEntry) FIRST, then the first OP_NewZone.
        // apply_new_zone must NOT purge, or those already-registered near spawns (the player standing
        // next to you, the guards) vanish while only far/delayed spawns survive — a silently incomplete
        // world. Models the true order: begin_zone_in (handshake clear) → near spawns land → OP_NewZone.
        let mut gs = GameState::new();
        gs.begin_zone_in(); // handshake clear, before OP_ZoneEntry is sent
        // Near-bulk spawns arrive (self-spawn + nearby NPCs), registered before OP_NewZone.
        gs.world.entities.insert(511, test_entity(511, "Katie", 100.0));
        gs.world.entities.insert(1291, test_entity(1291, "Guard_Frostfallen002", 100.0));
        assert_eq!(gs.world.entities.len(), 2);
        super::apply_new_zone(&mut gs, &new_zone_payload("gfaydark", 54));
        assert_eq!(gs.world.entities.len(), 2,
            "near spawns that arrived before the first OP_NewZone must survive it (#527rc)");
        assert!(gs.world.entities.contains_key(&511), "Katie must not be wiped by OP_NewZone");
        assert!(gs.world.entities.contains_key(&1291), "Guard Frostfallen must not be wiped by OP_NewZone");
    }

    #[test]
    fn truncated_new_zone_does_not_consume_the_zone_in_apply() {
        // The once-per-zone-in one-shot (#322) must be latched only by a WELL-FORMED OP_NewZone.
        // A truncated one that consumed it would swallow the real NewZone behind it, stranding the
        // client on the PREVIOUS zone's name/id/safe point/underworld clamp (#150) for the whole
        // zone-server session — where before the guard the repeat NewZone self-healed it.
        let mut gs = GameState::new();
        gs.begin_zone_in();
        gs.world.zone_name = "qeynos2".into();
        gs.world.zone_id = 2;

        super::apply_new_zone(&mut gs, &[0u8; 16]); // truncated — must be ignored outright
        assert!(!gs.world.new_zone_applied, "a short OP_NewZone must not latch the one-shot");

        super::apply_new_zone(&mut gs, &new_zone_payload("freporte", 9)); // the real one
        assert_eq!(gs.world.zone_name, "freporte", "the real OP_NewZone must still be applied");
        assert_eq!(gs.world.zone_id, 9);
        assert!(gs.world.zone_underworld.is_some(), "the #150 underworld clamp must be re-seeded");
    }

    /// A RoF2 OP_NewZone payload carrying the fields apply_new_zone reads (short name @64, zone_id @852).
    fn new_zone_payload(short_name: &str, zone_id: u16) -> Vec<u8> {
        let mut p = vec![0u8; SIZE_NEW_ZONE];
        p[64..64 + short_name.len()].copy_from_slice(short_name.as_bytes());
        p[852..854].copy_from_slice(&zone_id.to_le_bytes());
        p
    }

    /// Same as `new_zone_payload` but also stamps slot-0 fog fields (eqoxide#517): color @471/475/479,
    /// minclip/maxclip @484/500 (slot 0 = first element of each 4-wide array), density @916.
    fn new_zone_payload_with_fog(
        short_name: &str, zone_id: u16,
        color: [u8; 3], minclip: f32, maxclip: f32, density: f32,
    ) -> Vec<u8> {
        let mut p = new_zone_payload(short_name, zone_id);
        p[471] = color[0]; // fog_red[0]
        p[475] = color[1]; // fog_green[0]
        p[479] = color[2]; // fog_blue[0]
        p[484..488].copy_from_slice(&minclip.to_le_bytes()); // fog_minclip[0]
        p[500..504].copy_from_slice(&maxclip.to_le_bytes()); // fog_maxclip[0]
        p[916..920].copy_from_slice(&density.to_le_bytes()); // fog_density
        p
    }

    #[test]
    fn new_zone_parses_fog_fields_when_present() {
        // #517: a zone that sends a real (non-degenerate) fog range must have it parsed into
        // gs.world.zone_fog exactly — this is the wire-parse half of the fog feature (the renderer half
        // isn't unit-testable; see the PR for the live-validation note).
        let mut gs = GameState::new();
        let payload = new_zone_payload_with_fog(
            "gfaydark", 54, [60, 120, 70], 200.0, 900.0, 0.33,
        );
        super::apply_new_zone(&mut gs, &payload);
        let fog = gs.world.zone_fog.expect("non-degenerate fog range must parse to Some");
        assert_eq!(fog.color, [60, 120, 70]);
        assert_eq!(fog.minclip, 200.0);
        assert_eq!(fog.maxclip, 900.0);
        assert_eq!(fog.density, 0.33);
    }

    #[test]
    fn new_zone_with_zero_fog_range_disables_fog() {
        // #517: a zone that sends no fog (degenerate/zero minclip==maxclip==0, e.g. most indoor
        // zones) must render with NO fog rather than inventing one — matching the native client's
        // hard FOGENABLE-off behavior for that case.
        let mut gs = GameState::new();
        let payload = new_zone_payload("qeynos2", 2); // all-zero fields, including fog
        super::apply_new_zone(&mut gs, &payload);
        assert_eq!(gs.world.zone_fog, None, "an all-zero fog range must not produce a fog effect");
    }

    /// A 100-byte RoF2 Door_Struct record for `door_id`.
    fn door_record(door_id: u8) -> [u8; 100] {
        let mut rec = [0u8; 100];
        rec[..5].copy_from_slice(b"DOOR1");
        rec[52..54].copy_from_slice(&100u16.to_le_bytes()); // size
        rec[60] = door_id;
        rec
    }

    #[test]
    fn second_new_zone_of_a_zone_in_keeps_the_spawn_and_door_stream() {
        // #322: a zone-in delivers OP_NewZone twice (the server sends one on OP_ZoneEntry and
        // answers our OP_ReqNewZone with another). The second copy lands AFTER OP_ReqClientSpawn,
        // so its entity/door purge used to wipe the spawn/door stream already arriving — silently
        // losing the zone's NPCs and doors — and logged "Entered <zone>" + a navigate/zone event a
        // second time. Only the first apply of a zone-server session may clear.
        let mut gs = GameState::new();
        gs.begin_zone_in();
        super::apply_new_zone(&mut gs, &new_zone_payload("qeynos2", 2));

        // OP_ReqClientSpawn is out; the stream it asked for starts landing.
        gs.world.entities.insert(1, test_entity(1, "Guard_Jordan", 100.0));
        super::apply_spawn_doors(&mut gs, &door_record(7));

        super::apply_new_zone(&mut gs, &new_zone_payload("qeynos2", 2)); // the ReqNewZone reply

        assert_eq!(gs.world.entities.len(), 1, "the second OP_NewZone must not wipe inbound spawns (#322)");
        assert_eq!(gs.world.doors.len(), 1, "the second OP_NewZone must not wipe inbound doors (#322)");
        assert_eq!(gs.world.zone_name, "qeynos2");
        assert_eq!(gs.messages.iter().filter(|m| m.text == "Entered qeynos2").count(), 1,
            "one 'Entered <zone>' message per zone-in");
        assert_eq!(gs.chat_events.iter().filter(|e| e.kind == "zone").count(), 1,
            "one navigate/zone event per zone-in");
    }

    #[test]
    fn next_zone_in_purges_the_prior_zone_via_begin_zone_in() {
        // The once-per-zone-in guard (#322) is re-armed by begin_zone_in at the top of each
        // zone-entry handshake, and begin_zone_in is what purges the previous zone (#270). A real
        // zone change therefore still drops the prior zone's spawns/doors — via the handshake clear,
        // NOT via apply_new_zone (which must never purge, #527rc). Spawns that land AFTER that clear
        // (this zone's own near/far spawns) survive OP_NewZone.
        let mut gs = GameState::new();
        gs.begin_zone_in();
        super::apply_new_zone(&mut gs, &new_zone_payload("qeynos2", 2));
        gs.world.entities.insert(1, test_entity(1, "Guard_Jordan", 100.0));
        super::apply_spawn_doors(&mut gs, &door_record(7));

        gs.begin_zone_in(); // next zone-server session — THIS is the purge of the prior zone
        assert!(gs.world.entities.is_empty(), "begin_zone_in must purge the prior zone's entities (#270)");
        assert!(gs.world.doors.is_empty(), "begin_zone_in must purge the prior zone's doors (#270)");

        // The new zone's own spawns arrive after the handshake clear and before OP_NewZone; they stay.
        gs.world.entities.insert(2, test_entity(2, "Guard_Frostfallen", 100.0));
        super::apply_spawn_doors(&mut gs, &door_record(4));
        super::apply_new_zone(&mut gs, &new_zone_payload("freporte", 9));

        assert_eq!(gs.world.entities.len(), 1, "new-zone spawns must survive the first OP_NewZone (#527rc)");
        assert_eq!(gs.world.doors.len(), 1, "new-zone doors must survive the first OP_NewZone (#527rc)");
        assert_eq!(gs.world.zone_name, "freporte");
        assert_eq!(gs.world.zone_id, 9);
    }

    #[test]
    fn apply_shop_player_buy_confirmed_echo_spends_coin_and_logs_bought() {
        // #345: a confirmed OP_ShopPlayerBuy echo (32-byte Merchant_Sell_Struct, price@24
        // recomputed server-side) must be the ONLY thing that deducts coin or logs "Bought item" —
        // never the send-time code in action_loop.rs. Start with 10pp (10000c) and confirm a 37c buy.
        let mut gs = GameState::new();
        gs.coin = [10, 0, 0, 0]; // 10 platinum = 10000 copper
        let mut echo = [0u8; 32];
        echo[0..4].copy_from_slice(&123u32.to_le_bytes());    // npcid
        echo[4..8].copy_from_slice(&456u32.to_le_bytes());    // playerid
        echo[8..12].copy_from_slice(&7u32.to_le_bytes());     // itemslot
        echo[16..20].copy_from_slice(&1u32.to_le_bytes());    // quantity
        echo[24..28].copy_from_slice(&37u32.to_le_bytes());   // price
        super::apply_shop_player_buy(&mut gs, &echo);
        let total = gs.coin[0] as u64 * 1000 + gs.coin[1] as u64 * 100 + gs.coin[2] as u64 * 10 + gs.coin[3] as u64;
        assert_eq!(total, 10000 - 37, "confirmed buy must deduct the server-echoed price");
        assert!(gs.messages.back().unwrap().text.contains("Bought item"),
            "confirmed buy must log a success message: {}", gs.messages.back().unwrap().text);
    }

    #[test]
    fn apply_shop_end_confirm_reports_refusal_with_no_merchant_session_open() {
        // THE case that matters (#345 review): a fresh client buys from a merchant it is out of
        // range of. Handle_OP_ShopRequest returns SILENTLY for an out-of-range/non-merchant target
        // (eqemu:zone/client_packet.cpp@ca704c7f8:14605-14612), so `merchant_open` is NEVER set; the buy then trips
        // the same range check (:14151) and SendMerchantEnd() fires. OP_ShopEndConfirm is thus the
        // ONLY signal the server ever sends — so it must be reported even with no session open.
        // Gating this on `merchant_open` swallowed the refusal entirely and left the agent unable to
        // tell "refused" from "no reply": a quieter lie, but still a lie.
        let mut gs = GameState::new();
        gs.coin = [10, 0, 0, 0];
        assert_eq!(gs.merchant_open, None, "precondition: no merchant session was ever opened");

        super::apply_shop_end_confirm(&mut gs, &[]);

        let last = &gs.messages.back().expect("a refusal must be reported, not swallowed").text;
        assert!(last.contains("refused"), "refusal should say so plainly: {last}");
        assert!(!last.contains("Bought item"), "refusal must not read like a success: {last}");
        assert!(gs.chat_events.iter().any(|e| e.kind == "refused"),
            "a refusal must raise an event the agent can observe, even with no session open");
        assert_eq!(gs.coin, [10, 0, 0, 0], "a refusal must never spend coin");
    }

    #[test]
    fn apply_shop_end_confirm_ends_an_open_session_without_spending() {
        // The same refusal arriving mid-session must also drop the stale merchant state.
        let mut gs = GameState::new();
        gs.coin = [10, 0, 0, 0];
        gs.merchant_open = Some(123);
        super::apply_shop_end_confirm(&mut gs, &[]);
        assert_eq!(gs.merchant_open, None, "refusal ends the merchant session");
        assert_eq!(gs.coin, [10, 0, 0, 0], "a refusal must never spend coin");
    }

    #[test]
    fn apply_shop_player_buy_surfaces_a_coin_desync_instead_of_overstating_the_balance() {
        // spend_coin() deducts NOTHING and returns false when the price exceeds our snapshot. The
        // server has already taken the money (TakeMoneyFromPP), so silently ignoring that would
        // leave `gs.coin` overstated — the client reporting a balance it knows is wrong (#345).
        let mut gs = GameState::new();
        gs.coin = [0, 0, 0, 5]; // 5 copper on hand
        let mut echo = [0u8; 32];
        echo[8..12].copy_from_slice(&7u32.to_le_bytes());   // itemslot
        echo[16..20].copy_from_slice(&1u32.to_le_bytes());  // quantity
        echo[24..28].copy_from_slice(&99u32.to_le_bytes()); // price 99c > 5c on hand

        super::apply_shop_player_buy(&mut gs, &echo);

        assert!(gs.chat_events.iter().any(|e| e.kind == "coin_desync"),
            "an uncoverable confirmed price must be reported as a desync, not silently swallowed");
        assert!(gs.messages.iter().any(|m| m.text.contains("Coin desync")),
            "the desync must be visible in the message log too");
    }

    #[test]
    fn apply_shop_player_buy_confirmed_success_does_not_re_verify_coin() {
        // #361 review (FIX 1): a confirmed, coverable buy applies the correct delta but must NOT
        // flip coin back to verified — an earlier silent refusal could already have diverged the
        // absolute balance, and only a real OP_PlayerProfile can rule that out.
        let mut gs = GameState::new();
        gs.coin = [10, 0, 0, 0];
        gs.coin_confirmed = true; // a real reading had landed at some earlier point
        gs.begin_shop_buy();      // this buy is in flight (as the action loop does at send time)
        let mut echo = [0u8; 32];
        echo[8..12].copy_from_slice(&7u32.to_le_bytes());
        echo[16..20].copy_from_slice(&1u32.to_le_bytes());
        echo[24..28].copy_from_slice(&37u32.to_le_bytes());
        super::apply_shop_player_buy(&mut gs, &echo);
        assert!(!gs.coin_verified(),
            "a per-buy echo confirms a relative delta only; it cannot restore absolute trust");
    }

    #[test]
    fn apply_shop_player_buy_desync_leaves_coin_unverified() {
        // #361: a confirmed buy whose price we could NOT cover means our balance is known wrong
        // (overstated) — it must stay unverified until the next OP_PlayerProfile reconciles it,
        // not be marked trustworthy just because a packet arrived.
        let mut gs = GameState::new();
        gs.coin = [0, 0, 0, 5];
        gs.coin_confirmed = true;
        gs.begin_shop_buy();
        let mut echo = [0u8; 32];
        echo[8..12].copy_from_slice(&7u32.to_le_bytes());
        echo[16..20].copy_from_slice(&1u32.to_le_bytes());
        echo[24..28].copy_from_slice(&99u32.to_le_bytes()); // > 5c on hand
        super::apply_shop_player_buy(&mut gs, &echo);
        assert!(!gs.coin_verified(), "a detected desync must not be reported as a trustworthy balance");
        assert!(gs.chat_events.iter().any(|e| e.kind == "coin_desync"));
    }

    #[test]
    fn apply_shop_end_confirm_does_not_re_verify_coin() {
        // #361 review (FIX 1): a refusal never spends coin on THIS buy, but that is a relative fact
        // — it cannot rule out an earlier silent refusal, so it must not restore trust. Only a real
        // OP_PlayerProfile (reconcile_coin) may. It still clears merchant_open.
        let mut gs = GameState::new();
        gs.coin = [10, 0, 0, 0];
        gs.coin_confirmed = true;
        gs.merchant_open = Some(111);
        gs.begin_shop_buy();
        super::apply_shop_end_confirm(&mut gs, &[]);
        assert!(!gs.coin_verified(), "a refusal echo confirms one buy's cost only, not absolute trust");
        assert_eq!(gs.merchant_open, None, "the refusal still honestly closes the merchant");
    }

    #[test]
    fn apply_shop_player_sell_parses_rof2_echo_and_removes_item() {
        // #269: the server echoes the 20-byte RoF2 Merchant_Purchase_Struct (Slot i16@4,
        // quantity@12, price@16). The old 16-byte read took quantity/price from the wrong offsets
        // and never removed the item, so a sale looked failed. A correct echo for slot 28 must
        // drop the item and log the payout.
        let mut gs = GameState::new();
        gs.inventory.push(eqoxide_core::game_state::InvItem {
            slot: 28, item_id: 13007, name: "Bone Chips".into(), icon: 0, charges: 1,
            idfile: String::new(), click_spell_id: 0, filename: String::new(), item_type: 0,
        });
        let mut echo = [0u8; 20];
        echo[0..4].copy_from_slice(&123u32.to_le_bytes());   // npcid
        echo[4..6].copy_from_slice(&28i16.to_le_bytes());     // inventory_slot.Slot
        echo[6..8].copy_from_slice(&(-1i16).to_le_bytes());   // SubIndex (not in a bag)
        echo[12..16].copy_from_slice(&1u32.to_le_bytes());    // quantity
        echo[16..20].copy_from_slice(&3u32.to_le_bytes());    // price
        super::apply_shop_player_sell(&mut gs, &echo);
        assert!(gs.inventory.iter().all(|i| i.slot != 28), "sold item must leave inventory");
        assert!(gs.messages.back().unwrap().text.contains("Sold Bone Chips"),
            "sale confirmation logged: {}", gs.messages.back().unwrap().text);
    }

    #[test]
    fn apply_consider_parses_20byte_reply_and_logs_attitude() {
        // #273: the server ENCODEs OP_Consider as the 20-byte RoF2 Consider_Struct (targetid@4,
        // faction@8, level@12). apply_consider must produce the attitude line + set the con color.
        let mut gs = GameState::new();
        gs.world.entities.insert(450, test_entity(450, "Guard_Phaeton", 100.0));
        gs.set_target(450);
        let mut reply = [0u8; 20];
        reply[4..8].copy_from_slice(&450u32.to_le_bytes());   // targetid
        reply[8..12].copy_from_slice(&9u32.to_le_bytes());     // faction 9 = scowls, ready to attack
        reply[12..16].copy_from_slice(&2u32.to_le_bytes());    // level (con color)
        super::apply_consider(&mut gs, &reply);
        let m = gs.messages.back().unwrap().text.clone();
        assert!(m.contains("Guard_Phaeton") && m.contains("scowls"), "attitude line: {m}");
        // #355 M1: assert the con color's VALUE, not just is_some(). The con RGB must derive from
        // the difficulty LEVEL (@12), never the faction/attitude (@8). Asserting only is_some()
        // let a `con_color(level) -> con_color(faction)` mutation survive — the the agent observation tint
        // is the field an agent reads to decide "can I win this fight", so a wrong-but-present value
        // is the worst class of lie.
        assert_eq!(gs.target_con, Some(con_color(2)), "con tint must come from level (2=green), not faction (9)");
    }

    #[test]
    fn apply_consider_chat_line_carries_both_attitude_and_difficulty_336() {
        // #336: the native RoF2 client's consider line always carries BOTH halves (attitude clause
        // + difficulty clause, see the eq-client-expert citation on apply_consider's struct doc) —
        // eqoxide's chat line used to report attitude only, which was a fidelity gap AND meant an
        // agent scraping the log (rather than the agent observation) had no way to learn the difficulty
        // tier at all. The tier text must come from `level` (con_level_name), never `faction`.
        let mut gs = GameState::new();
        gs.world.entities.insert(77, test_entity(77, "a_dragon", 100.0));
        let mut reply = [0u8; 20];
        reply[4..8].copy_from_slice(&77u32.to_le_bytes());
        reply[8..12].copy_from_slice(&2u32.to_le_bytes());     // faction 2 -> attitude "warmly"
        reply[12..16].copy_from_slice(&13u32.to_le_bytes());   // level 13 -> tier "red"
        super::apply_consider(&mut gs, &reply);
        let m = gs.messages.back().unwrap().text.clone();
        assert!(m.contains("warmly"), "attitude clause must be present: {m}");
        assert!(m.contains("red"), "difficulty clause must name the tier from LEVEL (red), not faction: {m}");
        assert!(!m.contains("green") && !m.contains("gray"),
            "must not report the WRONG tier: {m}");
    }

    #[test]
    fn apply_consider_con_color_comes_from_level_not_faction() {
        // #355 M1, the lethal-mob scenario made explicit: a red-con (much higher level, would kill
        // you) mob that also happens to hash to a low faction number must still tint RED. If the con
        // color is (mis)computed from the faction field, this dangerous mob reports a SAFE green con
        // and an agent picks a fight it cannot win. level and faction are chosen so con_color differs
        // between them, so the mutation cannot hide.
        let mut gs = GameState::new();
        gs.world.entities.insert(77, test_entity(77, "a_dragon", 100.0));
        gs.set_target(77);
        let mut reply = [0u8; 20];
        reply[4..8].copy_from_slice(&77u32.to_le_bytes());     // targetid
        reply[8..12].copy_from_slice(&2u32.to_le_bytes());      // faction 2 -> con_color(2) = GREEN (safe)
        reply[12..16].copy_from_slice(&13u32.to_le_bytes());    // level 13 -> con_color(13) = RED (lethal)
        super::apply_consider(&mut gs, &reply);
        assert_ne!(con_color(2), con_color(13), "test premise: the two inputs must map to different colors");
        assert_eq!(gs.target_con, Some(con_color(13)),
            "a lethal (level-13/red) mob must tint RED from its level, never GREEN from its faction (#355 M1)");
    }

    #[test]
    fn apply_consider_standalone_non_target_spawn_still_logs_the_con_line() {
        // POST /v1/combat/consider {"id":N} sends OP_CONSIDER for an ARBITRARY spawn with no
        // set_target (the "Standalone consider" send site, action_loop.rs) — conning a spawn
        // that is deliberately NOT your target is the endpoint's whole purpose. The reply must
        // still produce its chat line, or the endpoint is a silent no-op (200 OK, then nothing).
        // The con FIELDS are target-scoped, so they must stay untouched here (#330).
        let mut gs = GameState::new();
        gs.world.entities.insert(450, test_entity(450, "Guard_Phaeton", 100.0));
        // no set_target — nothing is targeted
        let mut reply = [0u8; 20];
        reply[4..8].copy_from_slice(&450u32.to_le_bytes());   // targetid
        reply[8..12].copy_from_slice(&9u32.to_le_bytes());     // faction 9 = scowls
        reply[12..16].copy_from_slice(&2u32.to_le_bytes());    // level (con color)
        super::apply_consider(&mut gs, &reply);
        let m = gs.messages.back().unwrap().text.clone();
        assert!(m.contains("Guard_Phaeton") && m.contains("scowls"),
            "standalone consider must still log its result line: {m}");
        assert_eq!(gs.target_id, None, "a consider reply must never select a target");
        assert_eq!(gs.target_con, None, "con fields are current-target-scoped; nothing is targeted");
    }

    #[test]
    fn con_level_names_map_wire_values() {
        // #292: the ConsiderColor `level` → difficulty tier.
        use super::con_level_name;
        assert_eq!(con_level_name(6), "gray");       // no exp / trivial
        assert_eq!(con_level_name(2), "green");
        assert_eq!(con_level_name(18), "light_blue");
        assert_eq!(con_level_name(4), "blue");
        assert_eq!(con_level_name(10), "white");     // even
        assert_eq!(con_level_name(20), "white");     // WhiteTitanium
        assert_eq!(con_level_name(15), "yellow");
        assert_eq!(con_level_name(13), "red");       // dangerous
    }

    #[test]
    fn apply_consider_stale_reply_logs_but_does_not_overwrite_current_target_con() {
        // #330: a manual target on A sends OP_CONSIDER, but the reply can land after we've
        // already retargeted to B (hail, or a second manual target; before #1109, the
        // client's own auto-retarget too — the race outlives that one cause).
        // The stale reply must NOT clobber target_id/con back to A while target_name/target_hp_pct
        // still hold B's values (the split-brain bug) — but it must STILL log its chat line: the
        // reply is a legitimate con result for A, and the same code path serves the standalone
        // /v1/combat/consider endpoint, which cons non-target spawns on purpose.
        let mut gs = GameState::new();
        gs.world.entities.insert(1, test_entity(1, "mob_a", 80.0));
        gs.world.entities.insert(2, test_entity(2, "mob_b", 55.0));
        gs.set_target(1); // target A
        gs.set_target(2); // retarget to B before A's consider reply arrives

        let mut reply = [0u8; 20];
        reply[4..8].copy_from_slice(&1u32.to_le_bytes());     // targetid = A (stale)
        reply[8..12].copy_from_slice(&9u32.to_le_bytes());     // faction 9 = scowls
        reply[12..16].copy_from_slice(&13u32.to_le_bytes());   // level 13 = red
        super::apply_consider(&mut gs, &reply);

        assert_eq!(gs.target_id, Some(2), "target_id must still be B, not snap back to A");
        assert_eq!(gs.target_name.as_deref(), Some("mob_b"), "target_name must still be B's");
        assert_eq!(gs.target_hp_pct, Some(55.0), "target_hp_pct must still be B's");
        assert_eq!(gs.target_con, None, "A's stale con must not be applied to B");

        let m = gs.messages.back().unwrap().text.clone();
        assert!(m.contains("mob_a") && m.contains("scowls"),
            "the con result for A must still be logged, not silently swallowed: {m}");
    }

    fn inv_item(slot: i32, item_id: u32, charges: i32) -> eqoxide_core::game_state::InvItem {
        eqoxide_core::game_state::InvItem {
            slot, item_id, name: format!("item{item_id}"), icon: 0, charges,
            idfile: String::new(), click_spell_id: 0, filename: String::new(), item_type: 0,
        }
    }

    /// Build a RoF2 DeleteItem_Struct (28B): from_slot InventorySlot_Struct (Type@0, Slot@4),
    /// to_slot@12, number_in_stack@24.
    fn delete_item_wire(slot_type: i16, slot: i16, count: u32) -> [u8; 28] {
        let mut b = [0u8; 28];
        b[0..2].copy_from_slice(&slot_type.to_le_bytes());
        b[4..6].copy_from_slice(&slot.to_le_bytes());
        b[24..28].copy_from_slice(&count.to_le_bytes());
        b
    }

    #[test]
    fn apply_delete_item_clears_slot_and_leaves_others() {
        // #275: the SwapItemResync clear sends OP_DeleteItem with number_in_stack=0xFFFFFFFF to
        // erase the scratch token it dropped on an empty slot. Handle it (was unhandled → token
        // stuck forever); only the named slot is removed.
        let mut gs = GameState::new();
        gs.inventory.push(inv_item(33, 22292, 1)); // Copper Coin scratch token on cursor
        gs.inventory.push(inv_item(28, 13007, 1)); // real Bone Chips in general inv
        super::apply_delete_item(&mut gs, &delete_item_wire(0, 33, 0xFFFF_FFFF));
        assert!(gs.inventory.iter().all(|i| i.slot != 33), "cleared token removed");
        assert!(gs.inventory.iter().any(|i| i.slot == 28), "other slots untouched");
    }

    #[test]
    fn apply_delete_charge_reduces_stack_partial() {
        let mut gs = GameState::new();
        gs.inventory.push(inv_item(28, 13007, 5));
        super::apply_delete_item(&mut gs, &delete_item_wire(0, 28, 2)); // remove 2 of 5
        assert_eq!(gs.inventory.iter().find(|i| i.slot == 28).unwrap().charges, 3);
    }

    #[test]
    fn apply_delete_item_ignores_non_possessions_slot() {
        // A typeTrade (3) delete must not touch our possessions inventory.
        let mut gs = GameState::new();
        gs.inventory.push(inv_item(5, 999, 1));
        super::apply_delete_item(&mut gs, &delete_item_wire(3, 5, 0xFFFF_FFFF));
        assert!(gs.inventory.iter().any(|i| i.slot == 5), "non-possessions delete ignored");
    }

    /// #1005 — THE MEASURED SCENARIO, driven over the real packet path, asserting the invariant
    /// that replaced eqoxide#55's optimistic subtraction: **OP_Damage must not move the player's
    /// published HP at all.**
    ///
    /// The server held the character at 214/441. One `#damage` command produced TWO OP_Damage
    /// lines; the old `apply_combat_damage` subtracted each, so the client's own arithmetic reached
    /// 0 and the agent observation published `hp: 0` — for up to 2.477 s, `dead: false` across all
    /// 27,527 samples, no OP_Death packet, reproduced 2 of 2.
    ///
    /// The subtraction was never needed: `Mob::CommonDamage` (zone/attack.cpp) queues
    /// `SendHPUpdate(true)` for a client BEFORE it builds the OP_Damage packet this function
    /// decodes, on the same reliable stream — so the authoritative figure has already arrived and
    /// the local subtraction re-applied a hit that was already accounted for.
    ///
    /// A live run cannot discharge "the client never publishes a value the server did not send" —
    /// it can only show the path CAN be right. This drives the update path instead.
    #[test]
    fn a_damage_packet_never_moves_the_published_self_hp_1005() {
        use super::apply_combat_damage;
        // CombatDamage_Struct: target@0(u16) source@2(u16) type@4(u8) spellid@5(u32) damage@9(i32).
        let dmg = |target: u16, source: u16, damage: i32| -> [u8; 13] {
            let mut b = [0u8; 13];
            b[0..2].copy_from_slice(&target.to_le_bytes());
            b[2..4].copy_from_slice(&source.to_le_bytes());
            b[9..13].copy_from_slice(&damage.to_le_bytes());
            b
        };
        let mut gs = GameState::new();
        gs.player_id = 7;
        gs.update_hp(7, 214, 441); // the server's last word, as measured
        assert!(gs.hp_verified(), "precondition: the server's own figure reads verified");

        // The one `#damage` event's two damage lines — the exact input that fabricated the zero.
        apply_combat_damage(&mut gs, &dmg(7, 99, 107));
        assert_eq!(gs.messages.len(), 1, "control: the packet really was processed, not ignored");
        apply_combat_damage(&mut gs, &dmg(7, 99, 107));

        assert_eq!((gs.cur_hp, gs.max_hp), (214, 441),
            "OP_Damage must not move the published HP — the server's SendHPUpdate(true) for this \
             same hit is already queued ahead of it");
        assert!((gs.hp_pct - (214.0 / 441.0) * 100.0).abs() < 1e-3,
            "nor the percent derived from it: {}", gs.hp_pct);
        assert!(gs.hp_verified(),
            "and with no client arithmetic there is nothing to mark: the triple is still the \
             server's own, so it must not be devalued to an estimate either");
        assert_eq!(gs.unverified_hp_writes, 0, "no client-derived write happened");

        // A lethal-looking line is the case that mattered most: it is what drove `hp` to 0 while
        // `dead` stayed false and no OP_Death ever arrived.
        apply_combat_damage(&mut gs, &dmg(7, 99, 9999));
        assert_eq!(gs.cur_hp, 214, "a 9999 damage line is a report, not an authority on our HP");
        assert!(!gs.player_dead, "control: nothing here claims death either way");

        // Reach controls: a miss, and a hit on somebody else, must also leave the triple alone —
        // so a GREEN on the assertions above cannot come from the function doing nothing at all.
        apply_combat_damage(&mut gs, &dmg(7, 99, 0));
        apply_combat_damage(&mut gs, &dmg(99, 7, 50));
        assert_eq!(gs.cur_hp, 214);
        assert_eq!(gs.messages.len(), 5, "control: all five lines reached the combat log");

        // The server's own reading is still the only thing that moves it.
        gs.update_hp(7, 107, 441);
        assert_eq!(gs.cur_hp, 107, "an OP_HPUpdate is what changes the published HP");
        assert!(gs.hp_verified());
    }

    /// #1005 — the OTHER three client-side writers of the published self-HP. Each publishes a
    /// number no OP_HPUpdate carried, and each must therefore leave `hp_verified()` false.
    #[test]
    fn every_client_derived_self_hp_write_leaves_it_unverified_1005() {
        use super::{apply_bind_respawn, apply_death, apply_player_profile};

        // 1. The PlayerProfile seed (eqoxide#19). `cur_hp` IS server-sent, but the profile carries
        //    no max — so max is seeded = cur and hp_pct reads 100 for a character that zoned in
        //    wounded. The percent is a client-derived number even though the HP is not.
        //
        //    Both sub-cases below assert something the seed MOVED, not something that merely
        //    happened to be false already: 1a counts the estimate write, and 1b starts from a
        //    genuinely confirmed state. An earlier draft asserted only `!hp_verified()` on a fresh
        //    `GameState`, where it is false before the call — the WRAP mutation over this seed's
        //    `mark_hp_estimated()` stayed GREEN and exposed it (`profile-seed-not-marked`).
        let profile = |cur_hp: u32| -> Vec<u8> {
            let mut buf = vec![0u8; 1000];
            buf[21] = 1; buf[22] = 10;
            buf[948..952].copy_from_slice(&cur_hp.to_le_bytes()); // cur_hp, no max anywhere
            buf
        };

        // 1a. First zone-in, no max ever learned: the max is a guess and the percent is derived
        //     from the guess, so the seed owes an estimate write.
        let mut gs = GameState::new();
        gs.player_id = 0; // profile path writes the player branch
        assert_eq!(gs.unverified_hp_writes, 0, "precondition: nothing owed yet");
        apply_player_profile(&mut gs, &profile(214));
        assert_eq!(gs.cur_hp, 214, "control: the seed really did run");
        assert!((gs.hp_pct - 100.0).abs() < 1e-3,
            "control: the seeded percent really is the 100 that the guessed max produces");
        assert_eq!(gs.unverified_hp_writes, 1,
            "the seed must RECORD its estimate, not merely inherit an unconfirmed state (#1005)");
        assert!(!gs.hp_verified(),
            "a percent derived from a guessed max is not a figure the server sent (#1005)");

        // 1b. A later zone line, with a max already confirmed by an OP_HPUpdate in the last zone.
        //     The seed still writes a percent the server never sent, so it must SPEND that
        //     confirmation — this is the sub-case where `hp_verified()` has somewhere to fall from.
        let mut gs = GameState::new();
        gs.player_id = 0;
        gs.update_hp(0, 441, 441);
        assert!(gs.hp_verified(), "precondition: the previous zone's OP_HPUpdate was confirmed");
        apply_player_profile(&mut gs, &profile(214));
        assert_eq!((gs.cur_hp, gs.max_hp), (214, 441), "control: the seed ran and kept the real max");
        assert!(!gs.hp_verified(),
            "a zone-in seed is not an OP_HPUpdate; the prior confirmation does not carry (#1005)");

        // 2. The OP_Death zeroing. The DEATH is authoritative; the number zero is an inference.
        let mut gs = GameState::new();
        gs.player_id = 7;
        gs.update_hp(7, 441, 441);
        assert!(gs.hp_verified(), "precondition");
        let mut pkt = [0u8; 32];
        pkt[0..4].copy_from_slice(&7u32.to_le_bytes());
        apply_death(&mut gs, &pkt);
        assert_eq!(gs.cur_hp, 0, "control: the death path really did zero it");
        assert!(gs.player_dead, "control: and `dead` — which IS authoritative — is set");
        assert!(!gs.hp_verified(),
            "no OP_HPUpdate said 0; `dead` is the confirmed channel, the number is not");

        // 3. The bind-respawn "real EQ revives at FULL HP" assumption (eqoxide#68).
        let mut gs = GameState::new();
        gs.player_id = 7;
        gs.update_hp(7, 441, 441);
        gs.hp_pct = 0.0; gs.cur_hp = 34; gs.max_hp = 34; // the post-death contradiction #68 fixes
        gs.hp_confirmed = true; gs.unverified_hp_writes = 0; // and pretend it was all confirmed
        let mut pkt = [0u8; 20];
        pkt[4..8].copy_from_slice(&100.0f32.to_le_bytes());
        pkt[8..12].copy_from_slice(&200.0f32.to_le_bytes());
        pkt[12..16].copy_from_slice(&(-5.0f32).to_le_bytes());
        apply_bind_respawn(&mut gs, &pkt);
        assert!((gs.hp_pct - 100.0).abs() < 1e-4, "control: #68's full-HP revive still happens");
        assert!(!gs.hp_verified(),
            "\"real EQ revives at full HP\" is the client's assumption about the server, not a \
             reading from it");
    }

    #[test]
    fn apply_combat_damage_formats_hits_misses_and_special_sentinels() {
        // #262: damage>0 = a hit, ==0 = a clean miss (no "(type=N)" leak), <0 = an EQEmu
        // special-outcome sentinel (zone/common.h DMG_*) rendered with native wording — never
        // as "-N damage".
        use super::apply_combat_damage;
        let dmg = |target: u16, source: u16, damage: i32| -> [u8; 13] {
            let mut b = [0u8; 13];
            b[0..2].copy_from_slice(&target.to_le_bytes());
            b[2..4].copy_from_slice(&source.to_le_bytes());
            b[4] = 1; // skill type — must NOT leak into player-facing text
            b[9..13].copy_from_slice(&damage.to_le_bytes());
            b
        };
        let mut gs = GameState::new();
        gs.player_id = 7; gs.player_name = "Hero".into(); gs.max_hp = 100; gs.cur_hp = 100;
        let last = |gs: &GameState| gs.messages.back().unwrap().text.clone();

        apply_combat_damage(&mut gs, &dmg(7, 99, 24));
        assert!(last(&gs).contains("for 24 damage"), "hit: {}", last(&gs));

        apply_combat_damage(&mut gs, &dmg(7, 99, 0));
        assert!(last(&gs).contains("misses"), "miss: {}", last(&gs));
        assert!(!last(&gs).contains("type="), "miss must not leak skill type: {}", last(&gs));

        for (d, verb) in [(-1, "blocks"), (-2, "parries"), (-3, "ripostes"),
                          (-4, "dodges"), (-5, "invulnerable"), (-6, "rune")] {
            apply_combat_damage(&mut gs, &dmg(7, 99, d));
            let m = last(&gs);
            assert!(m.contains(verb), "sentinel {d} should say '{verb}': {m}");
            assert!(!m.contains("damage"), "sentinel {d} must not render as damage: {m}");
            assert!(!m.contains(&format!("{d}")), "sentinel {d} must not leak the raw number: {m}");
        }
    }

    /// #226: combat raises sound cues, positioned where the sound is made.
    #[test]
    fn combat_damage_raises_sound_cues() {
        use super::apply_combat_damage;
        use eqoxide_core::sound_cue::number as snd;
        let pkt = |target: u16, source: u16, spellid: u32, damage: i32| -> [u8; 13] {
            let mut b = [0u8; 13];
            b[0..2].copy_from_slice(&target.to_le_bytes());
            b[2..4].copy_from_slice(&source.to_le_bytes());
            b[4] = 1; // 1H slashing: no dedicated weapon sound
            b[5..9].copy_from_slice(&spellid.to_le_bytes());
            b[9..13].copy_from_slice(&damage.to_le_bytes());
            b
        };
        let mut gs = GameState::new();
        gs.player_id = 7;
        gs.player_x = 1.0; gs.player_y = 2.0; gs.player_z = 3.0;
        let numbers = |gs: &GameState| gs.sound_cues.iter().map(|c| match c.sound { eqoxide_core::sound_cue::CueSound::Number(n) => n, _ => 0 }).collect::<Vec<_>>();

        apply_combat_damage(&mut gs, &pkt(7, 99, 0xFFFF, 12)); // hit on the player
        assert!(snd::MELEE_HIT.contains(&numbers(&gs)[0]));
        assert_eq!(gs.sound_cues[0].at, Some([1.0, 2.0, 3.0]), "heard where the target is");

        apply_combat_damage(&mut gs, &pkt(7, 99, 0xFFFF, 0)); // a miss
        assert_eq!(numbers(&gs)[1], snd::SWING);
        assert_eq!(gs.sound_cues[1].at, None, "an unknown swinger is not positioned");

        apply_combat_damage(&mut gs, &pkt(7, 99, 0xFFFF, -2)); // parried
        assert_eq!(numbers(&gs)[2], snd::BLOCKED);

        apply_combat_damage(&mut gs, &pkt(7, 99, 0xFFFF, -5)); // invulnerable: silent
        assert_eq!(gs.sound_cues.len(), 3);

        apply_combat_damage(&mut gs, &pkt(7, 99, 300, 40)); // a spell landing
        assert_eq!(gs.sound_cues[3].sound, eqoxide_core::sound_cue::CueSound::Spell { id: 300, land: true });
    }

    /// #226: an NPC with a known race swings, is hurt and dies audibly; melee follows the skill.
    #[test]
    fn creatures_and_weapon_skills_raise_their_own_cues() {
        use super::{apply_combat_damage, apply_death};
        use eqoxide_core::creature_sound::CreatureSound;
        use eqoxide_core::sound_cue::{number as snd, CueSound};
        let pkt = |target: u16, source: u16, skill: u8, damage: i32| -> [u8; 13] {
            let mut b = [0u8; 13];
            b[0..2].copy_from_slice(&target.to_le_bytes());
            b[2..4].copy_from_slice(&source.to_le_bytes());
            b[4] = skill;
            b[5..9].copy_from_slice(&0xFFFFu32.to_le_bytes());
            b[9..13].copy_from_slice(&damage.to_le_bytes());
            b
        };
        let mut gs = GameState::new();
        gs.player_id = 7;
        let mut gob = test_entity(50, "a goblin", 100.0);
        gob.race_id = 40;
        gs.world.entities.insert(50, gob);
        let mut other = test_entity(51, "Bystander", 100.0);
        other.is_npc = false; // another player: no creature sounds
        gs.world.entities.insert(51, other);
        let sounds = |gs: &GameState| gs.sound_cues.iter().map(|c| c.sound).collect::<Vec<_>>();
        let creature = |kind| CueSound::Creature { race: 40, female: false, kind };

        apply_combat_damage(&mut gs, &pkt(7, 50, 1, 9)); // goblin hits the player
        assert_eq!(sounds(&gs).len(), 1, "the swinger's voice comes with its animation, not the damage");

        apply_combat_damage(&mut gs, &pkt(50, 7, 0, 9)); // player's blunt weapon hurts the goblin
        assert!(sounds(&gs).contains(&creature(CreatureSound::Hurt)));
        assert!(sounds(&gs).contains(&CueSound::Number(snd::CLUB)));

        let before = gs.sound_cues.len();
        apply_combat_damage(&mut gs, &pkt(51, 7, 36, 9)); // piercing hit on a player
        assert_eq!(gs.sound_cues.len(), before + 1, "only the weapon sound");
        assert_eq!(gs.sound_cues.back().unwrap().sound, CueSound::Number(snd::STAB));

        let mut death = vec![0u8; SIZE_DEATH];
        death[0..4].copy_from_slice(&50u32.to_le_bytes());
        apply_death(&mut gs, &death);
        assert_eq!(gs.sound_cues.back().unwrap().sound, creature(CreatureSound::Die));
    }

    /// #226: swings and casts sound from the animation packet, with what the swinger holds.
    #[test]
    fn animations_raise_the_swingers_sound() {
        use super::apply_animation;
        use eqoxide_core::creature_sound::CreatureSound;
        use eqoxide_core::sound_cue::CueSound;
        let mut gs = GameState::new();
        gs.player_id = 7;
        gs.player_race_id = 1;
        gs.player_x = 3.0;
        let mut gob = test_entity(50, "a goblin", 100.0);
        gob.race_id = 40;
        gob.equipment[7] = 5;
        gob.equipment[8] = 210;
        gs.world.entities.insert(50, gob);
        let swing = |race, primary, secondary, code, local| CueSound::Creature {
            race,
            female: false,
            kind: CreatureSound::Animation { code, primary, secondary, local },
        };

        apply_animation(&mut gs, &[50, 0, 5, 0]);
        assert_eq!(gs.sound_cues.back().unwrap().sound, swing(40, 5, 210, 5, false));
        apply_animation(&mut gs, &[7, 0, 42, 0]); // our own cast
        let own = gs.sound_cues.back().unwrap();
        assert_eq!((own.sound, own.at), (swing(1, 0, 0, 42, true), Some([3.0, gs.player_y, gs.player_z])));

        apply_animation(&mut gs, &[50, 0, 16, 0]); // death: sounded by the death packet
        apply_animation(&mut gs, &[99, 0, 5, 0]); // nobody we know
        gs.world.entities.get_mut(&50).unwrap().dead = true;
        apply_animation(&mut gs, &[50, 0, 5, 0]);
        assert_eq!(gs.sound_cues.len(), 2);
    }

    /// #226: world and UI events raise their cues, and the same events replayed at login do not.
    #[test]
    fn doors_level_loss_purchases_and_finished_quests_raise_cues() {
        use super::{apply_level_update, apply_shop_player_buy};
        use eqoxide_core::sound_cue::{number as snd, CueSound};
        let last = |gs: &GameState| gs.sound_cues.back().map(|c| c.sound);

        // a wooden door opening sounds where the door is; a repeated packet for the same state does not
        let mut gs = GameState::new();
        gs.upsert_door(eqoxide_core::game_state::Door {
            door_id: 3, name: "DOOR1".into(), x: 10.0, y: 20.0, z: 5.0, heading: 0.0, incline: 0, size: 100,
            opentype: 5, door_param: 0, invert_state: false, is_open: false,
        });
        assert!(gs.sound_cues.is_empty(), "spawning a door is silent");
        gs.set_door_open(3, true);
        assert_eq!(last(&gs), Some(CueSound::Number(snd::DOOR_WOOD_OPEN)));
        assert_eq!(gs.sound_cues.back().unwrap().at, Some([10.0, 20.0, 5.0]));
        gs.set_door_open(3, true);
        assert_eq!(gs.sound_cues.len(), 1);
        gs.set_door_open(3, false);
        assert_eq!(last(&gs), Some(CueSound::Number(snd::DOOR_WOOD_CLOSE)));

        // an inverted door that goes to "is_open = false" is visibly open
        let mut gs = GameState::new();
        gs.upsert_door(eqoxide_core::game_state::Door {
            door_id: 4, name: "DOOR1".into(), x: 0.0, y: 0.0, z: 0.0, heading: 0.0, incline: 0, size: 100,
            opentype: 5, door_param: 0, invert_state: true, is_open: true,
        });
        gs.set_door_open(4, false);
        assert_eq!(last(&gs), Some(CueSound::Number(snd::DOOR_WOOD_OPEN)));

        // losing a level
        let mut gs = GameState::new();
        gs.player_level = 10;
        let mut lu = vec![0u8; 12];
        lu[0..4].copy_from_slice(&9u32.to_le_bytes());
        apply_level_update(&mut gs, &lu);
        assert_eq!(last(&gs), Some(CueSound::Number(snd::LEVEL_DOWN)));

        // a confirmed purchase
        let mut gs = GameState::new();
        gs.coin = [1, 0, 0, 0];
        apply_shop_player_buy(&mut gs, &[0u8; 32]);
        assert_eq!(last(&gs), Some(CueSound::Number(snd::BUY)));

        // a task that was active completing sounds; the history replayed at login does not
        let mut gs = GameState::new();
        let p = build_completed_tasks(&[(700, "Old Business", 1)]);
        apply_completed_tasks(&mut gs, &p);
        assert!(gs.sound_cues.is_empty(), "history at login is quiet");
        gs.tasks.insert(701, eqoxide_core::game_state::ActiveTask {
            task_id: 701, title: "Kill Rats".into(), status: TaskStatus::Active, ..Default::default()
        });
        let p = build_completed_tasks(&[(701, "Kill Rats", 2)]);
        apply_completed_tasks(&mut gs, &p);
        assert_eq!(last(&gs), Some(CueSound::Number(snd::QUEST_DONE)));
    }

    #[test]
    fn own_cast_and_level_gain_raise_cues_but_a_first_level_does_not() {
        use eqoxide_core::sound_cue::number as snd;
        let mut gs = GameState::new();
        gs.player_id = 7;
        gs.player_level = 5;
        use super::apply_level_update;
        let mut lu = vec![0u8; 12]; // LevelUpdate_S
        lu[0..4].copy_from_slice(&6u32.to_le_bytes());
        apply_level_update(&mut gs, &lu);
        assert_eq!(gs.sound_cues.back().map(|c| c.sound), Some(eqoxide_core::sound_cue::CueSound::Number(snd::LEVEL_UP)));

        let n = gs.sound_cues.len();
        let mut fresh = GameState::new(); // level 0 → the zone-in seed, not a gain
        apply_level_update(&mut fresh, &lu);
        assert_eq!(fresh.player_level, 6);
        assert!(fresh.sound_cues.is_empty());
        assert_eq!(gs.sound_cues.len(), n);
    }

    #[test]
    fn apply_combat_damage_spell_is_not_a_melee_miss() {
        // #272: a spell landing via OP_Damage carries a non-zero spellid@5. A heal on a full target
        // arrives with damage==0 and previously fell into the melee "tries to hit … misses!" branch.
        // (No spell db is loaded in the unit test, so name/beneficial resolve to None/false and the
        // wording falls to the generic spell phrasing — which is still NOT melee-miss text.)
        use super::apply_combat_damage;
        let spell = |target: u16, source: u16, spellid: u32, damage: i32| -> [u8; 13] {
            let mut b = [0u8; 13];
            b[0..2].copy_from_slice(&target.to_le_bytes());
            b[2..4].copy_from_slice(&source.to_le_bytes());
            b[5..9].copy_from_slice(&spellid.to_le_bytes()); // spellid@5 (u32)
            b[9..13].copy_from_slice(&damage.to_le_bytes());
            b
        };
        let mut gs = GameState::new();
        gs.player_id = 7; gs.player_name = "Piety".into(); gs.max_hp = 100; gs.cur_hp = 100;
        let last = |gs: &GameState| gs.messages.back().unwrap().text.clone();

        // Self-cast heal restoring 0 HP (full target): spellid=200, damage=0.
        apply_combat_damage(&mut gs, &spell(7, 7, 200, 0));
        let m = last(&gs);
        assert!(!m.contains("misses") && !m.contains("tries to hit"),
            "a landed heal must NOT render as a melee miss: {m}");
        assert!(m.contains("spell") || m.contains("Piety"), "should read as a spell: {m}");
        assert_eq!(gs.cur_hp, 100, "a 0-damage spell must not change HP");

        // Spell DAMAGE (nuke) still shows the amount, worded as a spell not plain melee.
        apply_combat_damage(&mut gs, &spell(7, 99, 300, 40));
        assert!(last(&gs).contains("for 40 damage"), "spell damage shows the amount: {}", last(&gs));

        // Sanity: a real MELEE miss (spellid==0, damage==0) is unaffected.
        apply_combat_damage(&mut gs, &spell(7, 99, 0, 0));
        assert!(last(&gs).contains("misses"), "melee 0-damage still a miss: {}", last(&gs));
    }

    #[test]
    fn apply_combat_damage_melee_swing_is_not_reported_as_a_spellcast() {
        // #417 (AGENT-HONESTY): RoF2's pure-melee sentinel for CombatDamage_Struct.spellid@5 is
        // SPELL_UNKNOWN (0xFFFF = 65535), NOT 0 — EQEmu's Mob::Damage takes spell_id as a uint16
        // and every melee call site passes SPELL_UNKNOWN, which zero-extends onto this wire's
        // uint32 field as 0x0000FFFF. A `spellid != 0` classification therefore misreports every
        // melee hit as "casts a spell on" / "'s spell hits ... for N damage" — a silent wrong
        // answer in the combat log. See ~/git/eq_kb/combat-damage-struct.md.
        use super::apply_combat_damage;
        let spell = |target: u16, source: u16, spellid: u32, damage: i32| -> [u8; 13] {
            let mut b = [0u8; 13];
            b[0..2].copy_from_slice(&target.to_le_bytes());
            b[2..4].copy_from_slice(&source.to_le_bytes());
            b[5..9].copy_from_slice(&spellid.to_le_bytes()); // spellid@5 (u32)
            b[9..13].copy_from_slice(&damage.to_le_bytes());
            b
        };
        let mut gs = GameState::new();
        gs.player_id = 7; gs.player_name = "Piety".into(); gs.max_hp = 100; gs.cur_hp = 100;
        let last = |gs: &GameState| gs.messages.back().unwrap().text.clone();

        // A melee hit whose spellid is the SPELL_UNKNOWN sentinel (0xFFFF) must render as a
        // melee swing, never as a spellcast.
        apply_combat_damage(&mut gs, &spell(7, 99, 0xFFFF, 24));
        let m = last(&gs);
        assert!(m.contains("hits") && m.contains("for 24 damage"),
            "SPELL_UNKNOWN melee hit should read as melee wording: {m}");
        assert!(!m.contains("casts a spell") && !m.contains("'s spell hits"),
            "SPELL_UNKNOWN melee hit must NOT be reported as a spellcast: {m}");

        // A melee miss with the same sentinel must render as a melee miss, not a spell.
        apply_combat_damage(&mut gs, &spell(7, 99, 0xFFFF, 0));
        let m = last(&gs);
        assert!(m.contains("misses") || m.contains("tries to hit"),
            "SPELL_UNKNOWN melee miss should read as a melee miss: {m}");
        assert!(!m.contains("casts a spell"), "SPELL_UNKNOWN miss must NOT be a spellcast: {m}");

        // Sanity: a GENUINE spellid (real cast, e.g. a nuke) is unaffected by the fix and still
        // renders with spell wording.
        apply_combat_damage(&mut gs, &spell(7, 99, 300, 40));
        let m = last(&gs);
        assert!(m.contains("for 40 damage"), "genuine spell damage still shows the amount: {m}");
        assert!(!m.contains("misses"), "genuine spell must not read as a melee miss: {m}");
    }

    #[test]
    fn looted_item_places_in_free_slot_and_stacks_never_overwrites() {
        // eqoxide#56: loot must not evict an occupied slot, and stackable loot should merge.
        use super::apply_looted_item;
        use eqoxide_core::game_state::InvItem;
        let inv = |slot: i32, id: u32, ch: i32| InvItem {
            slot, item_id: id, name: String::new(), icon: 0, charges: ch, idfile: String::new(),
            click_spell_id: 0, filename: String::new(), item_type: 0,
        };
        let mut gs = GameState::new();
        // Skin of Milk x20 @23, Bread Cakes x20 @24, Rat Whiskers x1 @25.
        gs.inventory = vec![inv(23, 9990, 20), inv(24, 9991, 20), inv(25, 13071, 1)];

        // Loot another Rat Whiskers; the packet's main_slot bogusly names an occupied slot (23).
        apply_looted_item(&mut gs, inv(23, 13071, 1));
        assert_eq!(gs.inventory.iter().find(|x| x.slot == 23).map(|x| x.item_id), Some(9990),
            "Skin of Milk must not be overwritten");
        assert_eq!(gs.inventory.iter().find(|x| x.slot == 24).map(|x| x.item_id), Some(9991),
            "Bread Cakes must not be overwritten");
        let rw: Vec<_> = gs.inventory.iter().filter(|x| x.item_id == 13071).collect();
        assert_eq!(rw.len(), 1, "Rat Whiskers should stack into one slot, not split");
        assert_eq!(rw[0].charges, 2, "stack quantity should merge to 2");

        // Loot a brand-new item with a bogus main_slot (24) → first FREE general slot (26).
        apply_looted_item(&mut gs, inv(24, 9131, 1));
        assert_eq!(gs.inventory.iter().find(|x| x.slot == 24).map(|x| x.item_id), Some(9991),
            "Bread Cakes still untouched");
        assert_eq!(gs.inventory.iter().find(|x| x.item_id == 9131).unwrap().slot, 26,
            "new loot goes to the first free general slot");
        assert_eq!(gs.inventory.len(), 4);
    }

    /// The server's ability replies become `combat` events: bind-wound completion/failure from
    /// `OP_Bind_Wound`, and the reuse-window refusal from `OP_SpecialMesg` (#1227).
    #[test]
    fn ability_replies_become_combat_events_1227() {
        let mut gs = GameState::new();
        apply_bind_wound(&mut gs, &[0, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(gs.chat_events.back().unwrap().kind, "bind_wound_done");
        apply_bind_wound(&mut gs, &[0, 0, 0, 0, 7, 0, 0, 0]);
        assert_eq!(gs.chat_events.back().unwrap().kind, "bind_wound_failed");
        let n = gs.chat_events.len();
        apply_bind_wound(&mut gs, &[0, 0, 0, 0, 3, 0, 0, 0]);
        assert_eq!(gs.chat_events.len(), n, "the unlock ack says nothing about the outcome");

        // OP_SpecialMesg: 11 header bytes, empty sayer (NUL), 12 unknown bytes, then the text.
        let mut p = vec![0u8; 11];
        p.push(0);
        p.extend_from_slice(&[0u8; 12]);
        p.extend_from_slice(b"Ability recovery time not yet met.\0");
        apply_special_message(&mut gs, &p);
        assert_eq!(gs.chat_events.back().unwrap().kind, "ability_cooldown");
    }

    #[test]
    fn apply_spawn_appearance_toggles_player_sitting() {
        // A server-broadcast sit/stand appearance for our own spawn must flip gs.sitting so the
        // player's own sit animation plays. (eqoxide#53)
        let mut gs = GameState::new();
        gs.player_id = 77;
        // kind 14 (Animation), param 110 (sit) for our own id -> sitting.
        apply_spawn_appearance(&mut gs, &crate::protocol::build_spawn_appearance_packet(77, 14, 110));
        assert!(gs.sitting, "sit appearance for our player must set sitting");
        // param 100 (stand) -> not sitting.
        apply_spawn_appearance(&mut gs, &crate::protocol::build_spawn_appearance_packet(77, 14, 100));
        assert!(!gs.sitting, "stand appearance clears sitting");
        // Another spawn's sit must NOT change our flag.
        apply_spawn_appearance(&mut gs, &crate::protocol::build_spawn_appearance_packet(77, 14, 110));
        apply_spawn_appearance(&mut gs, &crate::protocol::build_spawn_appearance_packet(999, 14, 100));
        assert!(gs.sitting, "another spawn's stand must not clear our sitting");
    }

    #[test]
    fn apply_spawn_appearance_toggles_self_levitate() {
        // #529: AppearanceType::FlyMode (19) about our OWN spawn routes through the handler:
        // param 0 → CLEAR (the real self path — the server sends FlyMode to self only on buff
        // fade/cancel, param=0), while param 2/5 → set exercises the defensive routing (those never
        // actually reach self on this opcode — cast-on & zone-in reapply are ignore_self; the SET
        // comes from the self-spawn flymode byte instead). Another spawn's FlyMode must not touch us.
        let mut gs = GameState::new();
        gs.player_id = 77;
        assert!(!gs.player_levitating(), "default not levitating");
        apply_spawn_appearance(&mut gs, &crate::protocol::build_spawn_appearance_packet(77, 19, 2));
        assert!(gs.player_levitating(), "FlyMode param 2 (Levitating) sets self levitating");
        apply_spawn_appearance(&mut gs, &crate::protocol::build_spawn_appearance_packet(77, 19, 0));
        assert!(!gs.player_levitating(), "FlyMode param 0 (off, buff fade) clears self levitating");
        apply_spawn_appearance(&mut gs, &crate::protocol::build_spawn_appearance_packet(77, 19, 5));
        assert!(gs.player_levitating(), "FlyMode param 5 (LevitateWhileRunning) sets self levitating");
        // Another spawn's FlyMode must NOT change our own flag.
        apply_spawn_appearance(&mut gs, &crate::protocol::build_spawn_appearance_packet(999, 19, 0));
        assert!(gs.player_levitating(), "another spawn's FlyMode must not clear our levitate state");
    }

    // ---- #586: in-zone Levitate cast via OP_Buff / OP_BuffCreate × SPA 57 --------------------

    /// Build a RoF2 `SpellBuffPacket_Struct` (exactly 100 bytes). `bufffade`: 1 = fading, 2 = active.
    fn buff_packet(entity_id: u32, spell_id: u32, slot_id: u32, bufffade: u32) -> Vec<u8> {
        buff_packet_with_duration(entity_id, spell_id, slot_id, bufffade, 0)
    }

    /// [`buff_packet`] with an explicit `duration` (#1127 — byte offset 16, ticks remaining, signed).
    fn buff_packet_with_duration(entity_id: u32, spell_id: u32, slot_id: u32, bufffade: u32, duration: i32) -> Vec<u8> {
        let mut b = vec![0u8; 100];
        b[0..4].copy_from_slice(&entity_id.to_le_bytes());
        b[4] = 2; // effect_type
        b[12..16].copy_from_slice(&spell_id.to_le_bytes());
        b[16..20].copy_from_slice(&duration.to_le_bytes());
        b[92..96].copy_from_slice(&slot_id.to_le_bytes());
        b[96..100].copy_from_slice(&bufffade.to_le_bytes());
        b
    }

    /// Build a RoF2 OP_BuffCreate icon list. `all_buffs` = this is the COMPLETE buff list.
    fn buff_create_packet(entity_id: u32, all_buffs: bool, entries: &[(u32, u32)]) -> Vec<u8> {
        let with_tics: Vec<(u32, u32, i32)> = entries.iter().map(|&(slot, spell_id)| (slot, spell_id, 0)).collect();
        buff_create_packet_with_tics(entity_id, all_buffs, &with_tics)
    }

    /// [`buff_create_packet`] with an explicit `tics_remaining` per entry (#1127, signed).
    fn buff_create_packet_with_tics(entity_id: u32, all_buffs: bool, entries: &[(u32, u32, i32)]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&entity_id.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());                 // tic_timer
        b.push(if all_buffs { 1 } else { 0 });
        b.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for &(slot, spell_id, tics_remaining) in entries {
            b.extend_from_slice(&slot.to_le_bytes());
            b.extend_from_slice(&spell_id.to_le_bytes());
            b.extend_from_slice(&tics_remaining.to_le_bytes());
            b.extend_from_slice(&0u32.to_le_bytes());             // num_hits
            b.push(0);                                            // caster name (empty cstring)
        }
        b.push(0);                                                // trailing `type`
        b
    }

    /// Stand-in SPA-57 table: 261 (Levitate) yes, 15 (Clarity) no, everything else UNKNOWN.
    fn spa57(spell_id: u32) -> Option<bool> {
        match spell_id { 261 => Some(true), 15 => Some(false), _ => None }
    }

    #[test]
    fn op_buff_levitate_sets_levitating_immediately_in_zone() {
        // THE #586 BUG: mid-zone the server sends the type-19 FlyMode appearance with
        // ignore_self=true, so the ONLY self-observable signal for a Levitate that lands while we
        // are already in-zone is the buff's spell id × SPA 57. Before this handler existed the
        // client reported "not levitating" while the character genuinely floated.
        let mut gs = GameState::new();
        gs.player_id = 77;
        assert!(!gs.player_levitating());
        apply_buff_with(&mut gs, &buff_packet(77, 261, 3, 2), spa57);
        assert!(gs.player_levitating(), "an in-zone OP_Buff carrying a SPA-57 spell must set levitating NOW");

        // Fade of that same slot clears it.
        apply_buff_with(&mut gs, &buff_packet(77, 261, 3, 1), spa57);
        assert!(!gs.player_levitating(), "OP_Buff bufffade=1 on the levitate slot clears it");
    }

    #[test]
    fn op_buff_ignores_other_entities_and_non_levitate_spells() {
        let mut gs = GameState::new();
        gs.player_id = 77;
        // Someone else's levitate (same opcode, different entity) must not touch us.
        apply_buff_with(&mut gs, &buff_packet(999, 261, 3, 2), spa57);
        assert!(!gs.player_levitating(), "another entity's buff must not set OUR levitate");
        // A known non-levitate buff on us does not set it.
        apply_buff_with(&mut gs, &buff_packet(77, 15, 1, 2), spa57);
        assert!(!gs.player_levitating(), "a known non-SPA-57 buff must not set levitating");
    }

    #[test]
    fn unknown_spell_id_never_overwrites_a_known_true_levitate() {
        // Agent-honesty core of #586: our SPA table is only as complete as spells_us.txt. "I have no
        // row for this spell" is NOT evidence the spell isn't levitate, so an unknown id must leave
        // the state exactly as it was — in particular it must never flip a KNOWN-TRUE levitate to
        // false, which would report the character as grounded while it floats.
        let mut gs = GameState::new();
        gs.player_id = 77;
        apply_buff_with(&mut gs, &buff_packet(77, 261, 3, 2), spa57);
        assert!(gs.player_levitating());
        // An unrelated unknown buff lands in ANOTHER slot…
        apply_buff_with(&mut gs, &buff_packet(77, 40404, 4, 2), spa57);
        assert!(gs.player_levitating(), "unknown spell in another slot must not clear levitate");
        // …and even an unknown spell reported in the SAME slot leaves our belief untouched.
        apply_buff_with(&mut gs, &buff_packet(77, 40404, 3, 2), spa57);
        assert!(gs.player_levitating(), "unknown spell id must never be guessed as 'not levitate'");
        // Only a real fade (or a KNOWN non-levitate spell taking the slot) clears it.
        apply_buff_with(&mut gs, &buff_packet(77, 15, 3, 2), spa57);
        assert!(!gs.player_levitating(), "a KNOWN non-levitate spell taking that slot does clear it");
    }

    #[test]
    fn op_buff_create_add_and_snapshot_drive_levitate() {
        let mut gs = GameState::new();
        gs.player_id = 77;
        // Single-buff add (all_buffs = 0) — the RoF2 AddBuff path.
        apply_buff_create_with(&mut gs, &buff_create_packet(77, false, &[(3, 261)]), spa57);
        assert!(gs.player_levitating(), "OP_BuffCreate add of a SPA-57 spell sets levitating");
        // A full snapshot that no longer lists it clears it.
        apply_buff_create_with(&mut gs, &buff_create_packet(77, true, &[(1, 15)]), spa57);
        assert!(!gs.player_levitating(), "a complete buff list without levitate clears it");
        // A full snapshot that lists it sets it.
        apply_buff_create_with(&mut gs, &buff_create_packet(77, true, &[(1, 15), (3, 261)]), spa57);
        assert!(gs.player_levitating(), "a complete buff list containing levitate sets it");
        // A snapshot whose only entry is an UNKNOWN spell in the levitate slot keeps our belief:
        // the snapshot is only as complete as our table.
        apply_buff_create_with(&mut gs, &buff_create_packet(77, true, &[(3, 40404)]), spa57);
        assert!(gs.player_levitating(), "an unknown spell in a snapshot must not erase a known-true state");
        // Another entity's snapshot never touches us.
        apply_buff_create_with(&mut gs, &buff_create_packet(999, true, &[]), spa57);
        assert!(gs.player_levitating(), "another entity's buff list must not clear ours");
    }

    #[test]
    fn buff_channel_and_flymode_channel_do_not_fight() {
        // Two writers, explicit precedence (OR over independent fields). Neither channel's silence
        // can erase the other's evidence, and the pre-#586 signals still work unchanged.
        let mut gs = GameState::new();
        gs.player_id = 77;

        // (a) buff channel ON, then an unrelated type-19 param=0 arrives BEFORE the buff faded:
        //     the appearance only speaks for its own channel, so we stay levitating.
        apply_buff_with(&mut gs, &buff_packet(77, 261, 3, 2), spa57);
        apply_spawn_appearance(&mut gs, &crate::protocol::build_spawn_appearance_packet(77, 19, 0));
        assert!(gs.player_levitating(), "flymode channel going quiet must not erase a live levitate buff");
        // The real fade sends BOTH → now false.
        apply_buff_with(&mut gs, &buff_packet(77, 261, 3, 1), spa57);
        assert!(!gs.player_levitating(), "buff fade + flymode clear → not levitating");

        // (b) flymode channel ON (zone-in), buff channel silent: still levitating.
        gs.levitate.set_flymode(true);
        assert!(gs.player_levitating());
        apply_buff_with(&mut gs, &buff_packet(77, 15, 1, 2), spa57);
        assert!(gs.player_levitating(), "a non-levitate buff must not clear the flymode channel");
        apply_spawn_appearance(&mut gs, &crate::protocol::build_spawn_appearance_packet(77, 19, 0));
        assert!(!gs.player_levitating(), "type-19 param=0 clears the flymode channel");
    }

    #[test]
    fn short_or_truncated_buff_packets_leave_state_unchanged() {
        let mut gs = GameState::new();
        gs.player_id = 77;
        apply_buff_with(&mut gs, &buff_packet(77, 261, 3, 2), spa57);
        assert!(gs.player_levitating());
        // Runt OP_Buff (99 bytes) — no partial decode.
        let mut short = buff_packet(77, 261, 3, 1); short.truncate(99);
        apply_buff_with(&mut gs, &short, spa57);
        assert!(gs.player_levitating(), "a runt OP_Buff must not mutate state");
        // OP_BuffCreate claiming 2 entries but carrying one: aborts, does NOT apply a partial
        // snapshot (a partial list read as complete would silently drop the levitate).
        let mut lying = buff_create_packet(77, true, &[(3, 261)]);
        lying[9..11].copy_from_slice(&2u16.to_le_bytes());
        apply_buff_create_with(&mut gs, &lying, spa57);
        assert!(gs.player_levitating(), "a truncated buff list must be dropped, not applied partially");
    }

    // ---- #1127: general buff list, alongside the narrow levitate-only channel above -----------

    #[test]
    fn apply_buff_populates_the_general_buff_list() {
        let mut gs = GameState::new();
        gs.player_id = 77;
        apply_buff_with(&mut gs, &buff_packet_with_duration(77, 15, 3, 2, 42), spa57);
        assert_eq!(gs.buffs.get(&3), Some(&eqoxide_core::game_state::BuffSlot { spell_id: 15, duration_ticks: 42 }),
            "a non-levitate spell must still land in the general buff list");
        // Fade clears the general entry too, same slot key as the levitate channel.
        apply_buff_with(&mut gs, &buff_packet_with_duration(77, 15, 3, 1, 0), spa57);
        assert!(!gs.buffs.contains_key(&3), "OP_Buff fade must clear the general buff list entry");
    }

    #[test]
    fn apply_buff_ignores_other_entities_for_the_general_buff_list() {
        let mut gs = GameState::new();
        gs.player_id = 77;
        apply_buff_with(&mut gs, &buff_packet_with_duration(999, 15, 3, 2, 42), spa57);
        assert!(gs.buffs.is_empty(), "another entity's buff must not populate OUR general buff list");
    }

    #[test]
    fn apply_buff_create_add_populates_the_general_buff_list() {
        let mut gs = GameState::new();
        gs.player_id = 77;
        apply_buff_create_with(&mut gs, &buff_create_packet_with_tics(77, false, &[(3, 15, 99)]), spa57);
        assert_eq!(gs.buffs.get(&3), Some(&eqoxide_core::game_state::BuffSlot { spell_id: 15, duration_ticks: 99 }));
        // Removing the slot (spell id sentinel) clears it.
        apply_buff_create_with(&mut gs, &buff_create_packet_with_tics(77, false, &[(3, BUFF_SPELL_NONE, 0)]), spa57);
        assert!(!gs.buffs.contains_key(&3), "OP_BuffCreate slot-emptied sentinel must clear the general entry");
    }

    #[test]
    fn apply_buff_create_snapshot_replaces_the_whole_general_buff_list() {
        let mut gs = GameState::new();
        gs.player_id = 77;
        apply_buff_create_with(&mut gs, &buff_create_packet_with_tics(77, false, &[(1, 15, 10), (2, 261, 20)]), spa57);
        assert_eq!(gs.buffs.len(), 2);
        // A full snapshot that omits slot 1 and updates slot 2's duration must drop slot 1 and take
        // the snapshot's numbers for slot 2 — same "trust the snapshot completely" contract as the
        // levitate channel's resync_from_snapshot.
        apply_buff_create_with(&mut gs, &buff_create_packet_with_tics(77, true, &[(2, 261, 5)]), spa57);
        assert_eq!(gs.buffs.len(), 1);
        assert_eq!(gs.buffs.get(&1), None, "slot 1 absent from the snapshot must be dropped");
        assert_eq!(gs.buffs.get(&2), Some(&eqoxide_core::game_state::BuffSlot { spell_id: 261, duration_ticks: 5 }),
            "slot 2 must take the snapshot's own duration, not the stale prior one");
    }

    #[test]
    fn permanent_buff_sentinel_round_trips_as_negative_not_a_huge_unsigned_number() {
        // EQEmu's own PERMANENT_BUFF_DURATION (-1000, common/spdat.h) is copied bit-for-bit into
        // both OP_Buff's `duration` and OP_BuffCreate's `tics_remaining`, which are nominally-u32
        // wire fields carrying a genuinely signed int32 value. Reading them as u32 would turn a
        // permanent buff into duration_ticks: 4_294_966_296 instead of the server's real -1000.
        let mut gs = GameState::new();
        gs.player_id = 77;
        apply_buff_with(&mut gs, &buff_packet_with_duration(77, 15, 3, 2, -1000), spa57);
        assert_eq!(gs.buffs.get(&3), Some(&eqoxide_core::game_state::BuffSlot { spell_id: 15, duration_ticks: -1000 }),
            "OP_Buff's permanent-buff sentinel must decode as -1000, not wrap to a huge u32");

        let mut gs2 = GameState::new();
        gs2.player_id = 77;
        apply_buff_create_with(&mut gs2, &buff_create_packet_with_tics(77, false, &[(3, 15, -1000)]), spa57);
        assert_eq!(gs2.buffs.get(&3), Some(&eqoxide_core::game_state::BuffSlot { spell_id: 15, duration_ticks: -1000 }),
            "OP_BuffCreate's permanent-buff sentinel must decode as -1000, not wrap to a huge u32");
    }

    #[test]
    fn apply_move_item_equips_held_weapon() {
        // 8-byte from(i32 LE) + to(i32 LE), historically fed via a synthetic bridge that #320
        // removed (nothing produces this shape in production anymore — see fn doc) but still
        // exercised directly here as a regression test for the length-guard behavior below.
        // Equipping a weapon from the cursor (33) to the off hand (14) must move it in gs so the
        // scene derives the held model from slot 14 without a relog. (eqoxide#141)
        let mut gs = GameState::new();
        gs.inventory.push(eqoxide_core::game_state::InvItem {
            slot: 33, item_id: 9023, name: "Qeynos Kite Shield".into(), idfile: "IT63".into(),
            ..Default::default()
        });
        let mut mv = [0u8; 8];
        mv[0..4].copy_from_slice(&33i32.to_le_bytes());
        mv[4..8].copy_from_slice(&14i32.to_le_bytes());
        apply_move_item(&mut gs, &mv);
        assert_eq!(gs.inventory.iter().find(|i| i.slot == 14).map(|i| i.idfile.as_str()), Some("IT63"));
        assert!(gs.inventory.iter().all(|i| i.slot != 33), "cursor slot vacated");
        // A too-short payload is ignored (no panic, no change).
        apply_move_item(&mut gs, &[0u8; 4]);
        assert_eq!(gs.inventory.iter().find(|i| i.slot == 14).map(|i| i.idfile.as_str()), Some("IT63"));

        // A REAL 28-byte inbound wire MoveItem_Struct (server sends these on trade/autostack/resync)
        // is dispatched through the same apply_packet and reaches this handler — it must be IGNORED,
        // not decoded as (from=0, to=garbage), which would relocate slot 0 and corrupt inventory.
        gs.inventory.push(eqoxide_core::game_state::InvItem {
            slot: 0, item_id: 1234, name: "Charm".into(), ..Default::default()
        });
        // Mirror a real Worn/Normal wire move: from_slot = Type(0)|Unknown02(0) → first 4 bytes 0;
        // to_slot = Slot|SubIndex(-1) → a large garbage i32 (bytes 6..8 = 0xFFFF). Decoding this as
        // (from=0, to=garbage) is exactly what would relocate slot 0 without the exact-length guard.
        let mut wire = [0u8; 28]; // MoveItem_Struct: from_slot(12) + to_slot(12) + number_in_stack(4)
        wire[6] = 0xFF; wire[7] = 0xFF; // to_slot SubIndex = -1 → `to` is nonzero garbage
        apply_move_item(&mut gs, &wire);
        assert!(gs.inventory.iter().any(|i| i.slot == 0 && i.name == "Charm"),
            "28-byte inbound wire MoveItem must be ignored — slot 0 must not be relocated");
        assert_eq!(gs.inventory.iter().find(|i| i.slot == 14).map(|i| i.idfile.as_str()), Some("IT63"),
            "the equipped weapon is untouched by the ignored wire packet");
    }

    #[test]
    fn money_update_sets_coin_total() {
        let mut gs = GameState::new();
        gs.coin = [1, 2, 3, 4];
        // MoneyUpdate_Struct: platinum=84 gold=9 silver=13 copper=8 (i32 LE)
        let mut p = Vec::new();
        for v in [84i32, 9, 13, 8] { p.extend_from_slice(&v.to_le_bytes()); }
        apply_money_update(&mut gs, &p);
        assert_eq!(gs.coin, [84, 9, 13, 8]);
    }

    /// Build a MoneyOnCorpse_Struct payload (20 bytes): response(u8) + 3×pad + pp/gp/sp/cp (u32 LE).
    fn money_on_corpse_payload(response: u8, pp: u32, gp: u32, sp: u32, cp: u32) -> Vec<u8> {
        let mut p = vec![response, 0, 0, 0];
        for v in [pp, gp, sp, cp] { p.extend_from_slice(&v.to_le_bytes()); }
        p
    }

    #[test]
    fn money_on_corpse_adds_looted_coin_on_normal_response() {
        // #346: response=1 (LootResponse::Normal, verified against EQEmu zone/corpse.cpp
        // MakeLootRequestPackets) is the server's ACCEPT — not response=0 (that's SomeoneElse, a
        // REFUSAL). The old code had this backwards.
        let mut gs = GameState::new();
        gs.coin = [10, 0, 5, 0];
        gs.loot_session_active = true;
        let p = money_on_corpse_payload(1, 2, 1, 0, 3);
        apply_money_on_corpse(&mut gs, &p);
        assert_eq!(gs.coin, [12, 1, 5, 3]); // added on top of existing
        assert!(gs.loot_confirmed, "a Normal response must confirm the session opened");
        assert!(gs.loot_session_active, "an accepted request must not close the session");
    }

    #[test]
    fn money_on_corpse_normal2_response_also_confirms() {
        let mut gs = GameState::new();
        gs.loot_session_active = true; // #414: must be awaiting an ack, or it's dropped as stale
        let p = money_on_corpse_payload(3, 0, 0, 0, 0);
        apply_money_on_corpse(&mut gs, &p);
        assert!(gs.loot_confirmed, "Normal2(3) is documented as behaving exactly like Normal(1)");
    }

    /// Core #346 regression: response=0 (SomeoneElse) is a REFUSAL, not the "OK, add zero coins"
    /// case the old (inverted) polarity treated it as. A refusal must close the session, leave
    /// `loot_confirmed` false, and emit a distinct message — never anything resembling success.
    #[test]
    fn money_on_corpse_someone_else_response_is_a_refusal_not_a_success() {
        let mut gs = GameState::new();
        gs.coin = [10, 0, 5, 0];
        gs.loot_session_active = true;
        gs.loot_current_corpse = Some(42);
        let p = money_on_corpse_payload(0, 99, 99, 99, 99); // coin fields must be ignored
        apply_money_on_corpse(&mut gs, &p);
        assert_eq!(gs.coin, [10, 0, 5, 0], "a refused loot must not credit any coin");
        assert!(!gs.loot_session_active, "a refusal must close the session");
        assert!(!gs.loot_confirmed);
        assert_eq!(gs.loot_current_corpse, None);
        let last = gs.messages.back().expect("a refusal must log a message");
        assert_eq!(last.kind, "loot");
        assert!(last.text.to_lowercase().contains("refus"), "got: {:?}", last.text);
        assert_ne!(last.text, "Looting complete", "a refusal must never read as success");
        let ev = gs.chat_events.back().expect("a refusal must push an agent-visible event");
        assert_eq!(ev.kind, "refused");
    }

    #[test]
    fn money_on_corpse_too_far_response_is_also_a_refusal() {
        let mut gs = GameState::new();
        gs.loot_session_active = true; // #414: must be awaiting an ack, or it's dropped as stale
        let p = money_on_corpse_payload(5, 0, 0, 0, 0); // TooFar
        apply_money_on_corpse(&mut gs, &p);
        assert!(!gs.loot_session_active);
        assert!(!gs.loot_confirmed);
        let last = gs.messages.back().unwrap();
        assert!(last.text.contains("too far"), "got: {:?}", last.text);
    }

    /// LootAll(6) is the SoD+ "all items were sent" marker that follows a SUCCESSFUL loot's item
    /// packets — it must NOT be treated as a refusal (a naive default-branch-is-refusal
    /// implementation would misfire here).
    #[test]
    fn money_on_corpse_loot_all_marker_is_not_a_refusal() {
        let mut gs = GameState::new();
        gs.loot_session_active = true;
        gs.loot_confirmed = true;
        let p = money_on_corpse_payload(6, 0, 0, 0, 0);
        apply_money_on_corpse(&mut gs, &p);
        assert!(gs.loot_session_active, "LootAll must not close the session");
        assert!(gs.loot_confirmed);
    }

    /// #346 REVIEW. Only Normal(1)/Normal2(3) — the reply to OP_LootRequest built by
    /// `Corpse::MakeLootRequestPackets` (eqemu:zone/corpse.cpp@7ab909ee4:1139) — carry the corpse's coin. LootAll(6)
    /// is the trailing "all items were sent" marker and must credit NOTHING.
    ///
    /// This is deliberately fed a coin-BEARING LootAll payload, which cannot occur on the wire today
    /// (`BasePacket` memsets the buffer, eqemu:common/base_packet.cpp@491b1edd1:31 — so a real LootAll carries
    /// zeros). That memset is exactly the point: without this guard, coin correctness would be
    /// load-bearing on a server-side memset in the very field whose polarity was already inverted
    /// once. If EQEmu ever populates it, this test is what stops us crediting phantom coin.
    #[test]
    fn money_on_corpse_loot_all_marker_never_credits_coin() {
        let mut gs = GameState::new();
        gs.coin = [10, 0, 5, 0];
        gs.loot_session_active = true;
        gs.loot_confirmed = true;
        let before = gs.messages.len();
        let p = money_on_corpse_payload(6, 99, 99, 99, 99); // coin fields must be ignored outright
        apply_money_on_corpse(&mut gs, &p);
        assert_eq!(gs.coin, [10, 0, 5, 0],
            "LootAll(6) is an end-of-items marker, not a coin-bearing accept — it must credit nothing");
        assert_eq!(gs.messages.len(), before, "and it must not announce looted coins");
        // It is still an accept, not a refusal: the session stays open and confirmed.
        assert!(gs.loot_session_active);
        assert!(gs.loot_confirmed);
    }

    /// #414. `OP_MoneyOnCorpse` carries no session/corpse id, so the ONLY thing that tells a late
    /// ack apart from a fresh one is our own request state. If a session is not ACTUALLY awaiting
    /// its first accept/refuse — idle, already confirmed, or defensively closing — any
    /// `OP_MoneyOnCorpse` that shows up must be dropped as stale, never applied.
    #[test]
    fn money_on_corpse_with_no_session_open_is_dropped_not_applied() {
        let mut gs = GameState::new();
        gs.coin = [10, 0, 5, 0];
        // loot_session_active defaults to false: nothing is currently awaiting an ack at all.
        let before = gs.messages.len();
        let p = money_on_corpse_payload(1, 5, 5, 5, 5); // a real, coin-bearing accept
        apply_money_on_corpse(&mut gs, &p);
        assert_eq!(gs.coin, [10, 0, 5, 0], "no session was open — nothing to credit this coin to");
        assert!(!gs.loot_confirmed, "must not fabricate a confirmed session from a stray ack");
        assert_eq!(gs.messages.len(), before, "a dropped stale ack must not announce anything");
    }

    /// #414 THE HEADLINE FIX. Corpse A's `OP_LootRequest` goes unanswered, we give up
    /// (`OpenTimedOut`) and start defensively closing it — the exact state `apply_loot_open_timeout`
    /// leaves behind, per `defensive_close_pending_withholds_the_next_open` in gameplay.rs: session
    /// still active, NOT confirmed, `loot_current_corpse` still naming corpse A, and
    /// `loot_defensive_close_at` set. The queue has NOT been allowed to open corpse B yet (that's
    /// the whole point of the quarantine) — but if corpse A's ack was merely LATE rather than lost,
    /// it can still arrive during this exact window. Before #414 there was no gate at all, so this
    /// would have been silently treated as answering "the current session" and credited/confirmed.
    /// It must be dropped instead.
    #[test]
    fn late_money_on_corpse_during_defensive_close_quarantine_is_not_credited() {
        let mut gs = GameState::new();
        gs.coin = [10, 0, 5, 0];
        gs.loot_session_active = true;
        gs.loot_confirmed = false;
        gs.loot_current_corpse = Some(7); // corpse A
        gs.loot_defensive_close_at = Some(std::time::Instant::now()); // #414 quarantine pending
        let before = gs.messages.len();

        // Corpse A's real, coin-bearing accept ack finally arrives — late.
        let p = money_on_corpse_payload(1, 3, 2, 1, 0);
        apply_money_on_corpse(&mut gs, &p);

        assert_eq!(gs.coin, [10, 0, 5, 0], "a late ack during the defensive-close quarantine must credit nothing");
        assert!(!gs.loot_confirmed, "must not retroactively confirm a session we already gave up on");
        assert_eq!(gs.messages.len(), before, "a dropped stale ack must not announce anything");
        // The quarantine itself is untouched — only apply_loot_complete's branch 0 (a genuine
        // OP_LootComplete reply to our defensive close) may resolve it.
        assert!(gs.loot_defensive_close_at.is_some());
        assert_eq!(gs.loot_current_corpse, Some(7));
    }

    /// #414 mutation-check companion: without the stale-ack gate, the SAME late accept ack from the
    /// previous test would be applied to whatever session is "current" — which, immediately after
    /// the defensive-close quarantine resolves, is corpse B's brand-new, unconfirmed session. This
    /// pins that exact misattribution shape once the quarantine has resolved and corpse B has
    /// opened: a late ack arriving in a state that is —byte-for-byte— indistinguishable from "corpse
    /// B's own genuine accept" would, without the gate, always be accepted as B's. The gate cannot
    /// (and #414's fix direction does not claim to) resolve THIS exact overlap from packet content
    /// alone — it is closed structurally instead, by never opening corpse B until corpse A's
    /// defensive close has resolved (see `defensive_close_pending_withholds_the_next_open`), which
    /// bounds how late corpse A's ack would have to be for this overlap to still occur (past BOTH
    /// `LOOT_OPEN_TIMEOUT_SECS` and `LOOT_DEFENSIVE_CLOSE_TIMEOUT_SECS`, not just one).
    #[test]
    fn happy_path_accept_while_genuinely_awaiting_is_still_credited() {
        let mut gs = GameState::new();
        gs.coin = [10, 0, 5, 0];
        gs.loot_session_active = true;
        gs.loot_confirmed = false;
        gs.loot_current_corpse = Some(11); // corpse B, freshly opened, defensive_close_at = None
        let p = money_on_corpse_payload(1, 0, 0, 0, 7);
        apply_money_on_corpse(&mut gs, &p);
        assert_eq!(gs.coin, [10, 0, 5, 7], "a timely accept for the corpse we're actually awaiting must still be credited");
        assert!(gs.loot_confirmed);
    }

    /// The ONLY inbound packet allowed to log "Looting complete" per the agent-honesty invariant
    /// (#346) is OP_LootComplete — verified this is what EQEmu's Corpse::EndLoot actually sends.
    #[test]
    fn loot_complete_logs_and_pushes_completion_only_when_a_session_was_open() {
        let mut gs = GameState::new();
        gs.loot_session_active = true;
        gs.loot_confirmed = true;
        gs.loot_current_corpse = Some(7);
        // We asked the server to close (LootTickAction::Close sent OP_EndLootRequest) — this is the
        // ONLY shape in which OP_LootComplete means "finished".
        gs.loot_end_requested_at = Some(std::time::Instant::now());
        super::apply_loot_complete(&mut gs);
        assert!(!gs.loot_session_active);
        assert!(!gs.loot_confirmed);
        assert_eq!(gs.loot_current_corpse, None);
        let last = gs.messages.back().expect("must log a message");
        assert_eq!(last.text, "Looting complete");
        let ev = gs.chat_events.back().expect("must push an agent-visible event");
        assert_eq!(ev.kind, "complete");
        assert_eq!(ev.text, "Looting complete");
    }

    /// The completion message must be reachable from a REAL inbound packet, not just by calling
    /// the handler directly — i.e. OP_LOOT_COMPLETE must actually be dispatched in `apply_packet`.
    /// Without the dispatch arm, "Looting complete" would be unreachable in the field (#346).
    #[test]
    fn apply_packet_dispatches_op_loot_complete_to_the_completion_handler() {
        use crate::transport::AppPacket;
        let mut gs = GameState::new();
        gs.loot_session_active = true;
        gs.loot_confirmed = true;
        gs.loot_current_corpse = Some(7);
        gs.loot_end_requested_at = Some(std::time::Instant::now());
        super::apply_packet(&mut gs, &AppPacket {
            opcode: crate::protocol::OP_LOOT_COMPLETE,
            payload: Vec::new(), // OP_LootComplete is a 0-byte packet (corpse.cpp EndLoot)
        });
        assert!(!gs.loot_session_active, "the inbound packet must close the session");
        let last = gs.messages.back().expect("must log a message");
        assert_eq!(last.text, "Looting complete");
    }

    /// #506 (agent-honesty). A server FORCE-TARGET arrives as OP_TargetCommand (server→client:
    /// corpse-locate, Sense Undead/Summoned/Animal, Perl SetTarget). It must be dispatched through
    /// `apply_packet` and land on `gs` via the SAME `set_target` path a client-initiated target
    /// takes, so the agent observation's `target_id`/`target_name` reflect the NEW server-chosen target
    /// instead of a stale one. This is a RESULT test: deleting the `apply_target_command` dispatch
    /// arm leaves the target stale and turns it RED (mutation-checked).
    #[test]
    fn apply_packet_op_target_command_forces_target_honestly() {
        use crate::transport::AppPacket;
        let mut gs = GameState::new();
        // Start on an OLD target so a no-op handler would leave a detectable stale value.
        gs.upsert_entity(eqoxide_core::game_state::make_entity(10, "an old rat", 0.0, 0.0, 0.0, true));
        gs.set_target(10);
        gs.upsert_entity(eqoxide_core::game_state::make_entity(42, "a decaying skeleton", 1.0, 0.0, 0.0, true));
        assert_eq!(gs.target_id, Some(10));

        // Server force-targets spawn 42 (e.g. Sense Undead points us at the nearest undead).
        super::apply_packet(&mut gs, &AppPacket {
            opcode: crate::protocol::OP_TARGET_COMMAND,
            payload: 42u32.to_le_bytes().to_vec(), // ClientTarget_Struct = single u32 new_target
        });
        assert_eq!(gs.target_id, Some(42), "server force-target must update target_id");
        assert_eq!(gs.target_name.as_deref(), Some("a decaying skeleton"),
            "target_name must reflect the NEW server-chosen target, not the stale one");

        // new_target == 0 is EQEmu's clear-target sentinel (merc-hire clear).
        super::apply_packet(&mut gs, &AppPacket {
            opcode: crate::protocol::OP_TARGET_COMMAND,
            payload: 0u32.to_le_bytes().to_vec(),
        });
        assert_eq!(gs.target_id, None, "OP_TargetCommand(0) must clear the target");
        assert_eq!(gs.target_name, None, "a cleared target must not leave a stale name");
    }

    /// #346 REVIEW REGRESSION. EQEmu's `Corpse::LootCorpseItem` (eqemu:zone/corpse.cpp@7ab909ee4:1419) answers our
    /// OP_LootItem echo with `SendEndLootErrorPacket` (eqemu:zone/corpse.cpp@7ab909ee4:50) on EVERY error path — LORE
    /// conflict (:1535, :1548), cursor-not-empty (:1459, a live condition for this client — #275),
    /// loot cooldown, not-the-looter, zoning… That packet is a 0-byte OP_LootComplete, BYTE-IDENTICAL
    /// to the genuine close from `Corpse::EndLoot` (:1787). The items STAY ON THE CORPSE.
    ///
    /// Reporting it as "Looting complete" would be #346's exact lie, just relocated from the timer
    /// to the item path: the agent would conclude the corpse was done and walk away from the loot.
    /// The only discriminator is our own `loot_end_requested_at` — we never asked to close here.
    #[test]
    fn server_abort_mid_item_take_is_reported_as_an_abort_not_a_completion() {
        let mut gs = GameState::new();
        gs.loot_session_active = true;
        gs.loot_confirmed = true;          // the corpse DID open (OP_MoneyOnCorpse accepted)
        gs.loot_current_corpse = Some(7);
        gs.loot_end_requested_at = None;   // we never sent OP_EndLootRequest — the server aborted
        super::apply_loot_complete(&mut gs);

        let last = gs.messages.back().expect("an abort must log a message");
        assert_ne!(last.text, "Looting complete",
            "a server-side abort must NEVER be reported as a completed loot — the items are still there");
        assert!(last.text.to_lowercase().contains("abort"), "got: {:?}", last.text);

        let ev = gs.chat_events.back().expect("an abort must push an agent-visible event");
        assert_eq!(ev.kind, "aborted",
            "an agent polling /v1/events/loot must be able to tell an abort from a completion");
        assert_ne!(ev.kind, "complete");

        // The session is over either way — but it ended dishonestly-free.
        assert!(!gs.loot_session_active);
        assert_eq!(gs.loot_current_corpse, None);
    }

    /// #346 REVIEW REGRESSION (second hole). OP_LootComplete is 0-byte, so it carries no corpse id
    /// and cannot be correlated. If our own `TimedOut` gave up on corpse 7 and the queue moved on to
    /// corpse 9, a LATE OP_LootComplete for corpse 7 must not be claimed as success for corpse 9 —
    /// a corpse that has not even been accepted by the server yet.
    #[test]
    fn late_loot_complete_after_timeout_is_not_attributed_to_the_next_corpse() {
        let mut gs = GameState::new();
        // State after TimedOut on corpse 7, with corpse 9 just opened (OP_LootRequest sent, no ack).
        gs.loot_session_active = true;
        gs.loot_confirmed = false;         // corpse 9 has NOT been accepted yet
        gs.loot_current_corpse = Some(9);
        gs.loot_end_requested_at = None;   // we have not asked to close corpse 9
        let msgs_before = gs.messages.len();
        let evs_before = gs.chat_events.len();

        super::apply_loot_complete(&mut gs); // the late packet for corpse 7 arrives

        assert_eq!(gs.messages.len(), msgs_before,
            "a stray OP_LootComplete must not announce anything about the next corpse");
        assert_eq!(gs.chat_events.len(), evs_before);
        // …and it must not tear down the in-flight session for corpse 9.
        assert!(gs.loot_session_active, "the next corpse's session must survive a stray packet");
        assert_eq!(gs.loot_current_corpse, Some(9));
    }

    /// A late/duplicate OP_LootComplete after the session was already considered closed (e.g. a
    /// TimedOut gave up first) must not re-announce success.
    #[test]
    fn loot_complete_with_no_active_session_does_not_log_a_duplicate_success() {
        let mut gs = GameState::new();
        gs.loot_session_active = false;
        let before = gs.messages.len();
        super::apply_loot_complete(&mut gs);
        assert_eq!(gs.messages.len(), before, "no session was open — nothing to announce");
    }

    /// #414. A genuine `OP_LootComplete` reply to our OWN defensive `OP_EndLootRequest` (sent after
    /// `OpenTimedOut`/`TimedOut` gave up on a corpse) must be drained silently — the failure was
    /// already reported when the timeout fired, so this is not a second "complete"/"aborted"
    /// message — and it must release the quarantine so the queue can resume.
    #[test]
    fn defensive_close_ack_is_drained_silently_and_resumes_the_queue() {
        let mut gs = GameState::new();
        gs.loot_session_active = true;
        gs.loot_confirmed = false;
        gs.loot_current_corpse = Some(7);
        gs.loot_defensive_close_at = Some(std::time::Instant::now());
        gs.pending_loot.push_back(11);
        let before = gs.messages.len();

        super::apply_loot_complete(&mut gs);

        assert_eq!(gs.messages.len(), before, "the outcome was already reported at timeout — no new message");
        assert!(!gs.loot_session_active);
        assert!(!gs.loot_confirmed);
        assert_eq!(gs.loot_current_corpse, None);
        assert_eq!(gs.loot_defensive_close_at, None, "the quarantine must be released");
        assert!(gs.loot_queued_at.is_some(), "the queue must resume toward the next corpse");
    }

    /// #414 branch-2 misattribution this whole mechanism exists to close: without the defensive
    /// quarantine, a late `OP_LootComplete` reply to corpse A's close (after we gave up via
    /// `TimedOut`) landing once corpse B is ALREADY confirmed would hit branch 2
    /// (`session_active && confirmed`) and get reported as corpse B being "aborted by the server" —
    /// while corpse B's session is still perfectly healthy. This test pins that, while the
    /// quarantine is pending, a stray `OP_LootComplete` reply cannot reach that branch at all —
    /// branch 0 is checked first and wins regardless of what `loot_confirmed` happens to read
    /// (defense in depth: the tick loop always clears `confirmed` before setting the quarantine,
    /// but the ordering must hold even if that ever changes).
    #[test]
    fn defensive_close_pending_takes_priority_over_the_abort_branch() {
        let mut gs = GameState::new();
        gs.loot_session_active = true;
        gs.loot_confirmed = true; // looks exactly like a healthy, confirmed session
        gs.loot_current_corpse = Some(11);
        gs.loot_defensive_close_at = Some(std::time::Instant::now()); // #414 quarantine pending
        let before = gs.messages.len();

        super::apply_loot_complete(&mut gs);

        // Must NOT be reported as an abort — that would misattribute corpse A's late close-ack to
        // corpse B's still-open, still-healthy session. Branch 0 drains it silently instead.
        assert_eq!(gs.messages.len(), before,
            "a defensive-close reply must never be reported as an abort of the current corpse");
        assert_eq!(gs.loot_defensive_close_at, None, "the quarantine must still resolve");
    }

    use crate::item::tests::{fixture, fixture2};

    #[test]
    fn class_name_maps_ids() {
        assert_eq!(class_name(1), "Warrior");
        assert_eq!(class_name(11), "Necromancer");
        assert_eq!(class_name(16), "Berserker");
        assert_eq!(class_name(0), "");
        assert_eq!(class_name(99), "");
    }

    #[test]
    fn who_all_request_is_156_bytes_with_filters() {
        let p = crate::protocol::build_who_all_request(3);
        assert_eq!(p.len(), 156, "RoF2 Who_All_Struct must be exactly 156 bytes (DECODE_LENGTH_EXACT)");
        // whom[0..64] and unknown088[64..128] are zero.
        assert!(p[0..128].iter().all(|&b| b == 0), "whom + unknown088 pad are empty/zero");
        // wrace..guildid (offsets 128..152) are all 0xFFFFFFFF (no filter).
        for off in (128..152).step_by(4) {
            assert_eq!(u32::from_le_bytes(p[off..off + 4].try_into().unwrap()), 0xFFFF_FFFF);
        }
        assert_eq!(u32::from_le_bytes(p[152..156].try_into().unwrap()), 3, "type=3 = /who all");
    }

    #[test]
    fn apply_who_all_parses_rof2_widened_records() {
        // Build a synthetic RoF2 OP_WhoAllResponse: 64-byte header (count at offset 44) + 2 records
        // in the RoF2 widened layout (the extra pad0 u32 after FormatMSGID).
        fn push_u32(v: &mut Vec<u8>, x: u32) { v.extend_from_slice(&x.to_le_bytes()); }
        fn push_cstr(v: &mut Vec<u8>, s: &str) { v.extend_from_slice(s.as_bytes()); v.push(0); }
        struct CharRecord<'a> {
            name: &'a str,
            guild: &'a str,
            zonestr: u32,
            zone: u32,
            class: u32,
            level: u32,
            race: u32,
        }
        fn record(v: &mut Vec<u8>, r: CharRecord) {
            push_u32(v, 5025);        // FormatMSGID
            push_u32(v, 0);           // pad0 (RoF2-only)
            push_u32(v, 0xFFFF_FFFF); // PIDMSGID
            push_cstr(v, r.name);
            push_u32(v, 0);           // RankMSGID
            push_cstr(v, r.guild);
            push_u32(v, 0xFFFF_FFFF); // Unknown80[0]
            push_u32(v, 0xFFFF_FFFF); // Unknown80[1]
            push_u32(v, r.zonestr);   // ZoneMSGID
            push_u32(v, r.zone);
            push_u32(v, r.class);
            push_u32(v, r.level);
            push_u32(v, r.race);
            push_cstr(v, "");         // Account
            push_u32(v, 207);         // Unknown100
        }
        let mut p = vec![0u8; 64];
        p[44..48].copy_from_slice(&2u32.to_le_bytes()); // count = 2 at offset 44
        record(&mut p, CharRecord {
            name: "Alice", guild: "Knights of Truth", zonestr: 5, zone: 2, class: 3 /*Paladin*/, level: 10, race: 1 /*HUM*/,
        });
        record(&mut p, CharRecord {
            name: "Bob", guild: "", zonestr: 0xFFFF_FFFF, zone: 0, class: 0, level: 0, race: 0,
        }); // anonymous

        let mut gs = GameState::new();
        apply_who_all(&mut gs, &p);
        assert_eq!(gs.who_roster.len(), 2);

        let a = &gs.who_roster[0];
        assert_eq!(a.name, "Alice");
        assert_eq!(a.guild, "Knights of Truth");
        assert_eq!(a.zone_id, 2);
        assert_eq!(a.class, 3);
        assert_eq!(a.level, 10);
        assert_eq!(a.race, 1);
        assert!(!a.anon);

        let b = &gs.who_roster[1];
        assert_eq!(b.name, "Bob");
        assert!(b.anon, "ZoneMSGID=0xFFFFFFFF and zeroed stats => anonymous");
        assert_eq!(b.level, 0);
    }

    #[test]
    fn player_profile_appearance_is_read_from_the_rof2_offsets() {
        use super::apply_player_profile;
        let mut buf = vec![0u8; 1000];
        buf[888] = 1; // haircolor
        buf[889] = 2; // beardcolor
        buf[894] = 3; // eyecolor1
        buf[895] = 4; // eyecolor2
        buf[896] = 5; // hairstyle
        buf[897] = 6; // beard
        buf[898] = 7; // face
        let mut gs = GameState::new();
        apply_player_profile(&mut gs, &buf);
        assert_eq!(
            (gs.player_haircolor, gs.player_beard_color, gs.player_eye_color1, gs.player_eye_color2),
            (1, 2, 3, 4));
        assert_eq!((gs.player_hairstyle, gs.player_beard, gs.player_face), (5, 6, 7));
    }

    #[test]
    fn parse_player_profile_reads_offsets() {
        // Too short → None (need at least @980 for WIS).
        assert!(parse_player_profile(&[0u8; 100]).is_none());
        assert!(parse_player_profile(&[0u8; 979]).is_none());

        // RoF2 PlayerProfile wire offsets. The stream (rof2.cpp ENCODE) writes 300
        // disciplines vs the 200 the struct reserves, so fields after disciplines are
        // +400 bytes vs their rof2_structs.h comment:
        //   @21: class_, @22: level
        //   @952: STR, @976: WIS  (before disciplines → struct offset is correct)
        //   @9784: mem_spells[0..9]      (struct /*09384*/ + 400)
        //   @13269: platinum .. @13281: copper  (struct /*12869*/ + 400)
        let mut buf = vec![0u8; 14000];
        buf[21] = 9;   // class_ = Rogue
        buf[22] = 12;  // level
        buf[944..948].copy_from_slice(&333u32.to_le_bytes());   // mana @944 (before disciplines)
        buf[948..952].copy_from_slice(&1234u32.to_le_bytes());  // cur_hp @948 (before disciplines)
        buf[952..956].copy_from_slice(&75u32.to_le_bytes());    // STR
        buf[976..980].copy_from_slice(&110u32.to_le_bytes());   // WIS
        // mem_spells[0] @9784 = 200 (Minor Healing), mem_spells[1] @9788 = 0xFFFFFFFF (empty)
        buf[9784..9788].copy_from_slice(&200u32.to_le_bytes());
        buf[9788..9792].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        // platinum/gold/silver/copper @13269..13285
        buf[13269..13273].copy_from_slice(&5u32.to_le_bytes());  // platinum
        buf[13273..13277].copy_from_slice(&3u32.to_le_bytes());  // gold
        buf[13277..13281].copy_from_slice(&7u32.to_le_bytes());  // silver
        buf[13281..13285].copy_from_slice(&9u32.to_le_bytes());  // copper
        let p = parse_player_profile(&buf).unwrap();
        assert_eq!(p.level, 12);
        assert_eq!(p.class_id, 9);
        assert_eq!(p.coin, [5, 3, 7, 9]);
        assert_eq!(p.stats[0], 75);  // STR
        assert_eq!(p.stats[6], 110); // WIS
        assert_eq!(p.cur_hp, 1234);  // cur_hp @948
        assert_eq!(p.cur_mana, 333); // mana @944
        assert_eq!(class_name(p.class_id), "Rogue");
        assert_eq!(p.mem_spells[0], 200);
        assert_eq!(p.mem_spells[1], 0xFFFF_FFFF);
    }

    #[test]
    fn is_debug_spam_filters_gm_loot_dumps() {
        assert!(super::is_debug_spam(
            "[Loot] [AddLootDrop] NPC [Guard_Tyrak000] Item (5019) ... trivial min/max [0/0]"));
        assert!(!super::is_debug_spam("Greetings, traveler. Are you my [contact]?"));
    }

    #[test]
    fn con_color_maps_levels() {
        assert_eq!(con_color(2), [90, 220, 90]);    // green (trivial)
        assert_eq!(con_color(13), [240, 80, 80]);   // red (dangerous)
        assert_eq!(con_color(15), [240, 230, 80]);  // yellow
        assert_eq!(con_color(20), con_color(10));   // WhiteTitanium == White
        assert_eq!(con_color(999), [235, 235, 235]); // unknown → white
    }

    #[test]
    fn consider_message_covers_faction_cons() {
        assert_eq!(consider_message(9), "scowls at you, ready to attack");
        assert_eq!(consider_message(5), "regards you indifferently");
        assert_eq!(consider_message(1), "regards you as an ally");
        // Out-of-range falls back to a neutral phrasing.
        assert_eq!(consider_message(0), "regards you");
        assert_eq!(consider_message(99), "regards you");
    }

    fn emote_payload(etype: u32, msg: &str) -> Vec<u8> {
        let mut p = etype.to_le_bytes().to_vec();
        p.extend_from_slice(msg.as_bytes());
        p.push(0);
        p
    }

    #[test]
    fn assist_and_random_replies_are_parked_and_announced_1233() {
        let mut gs = GameState::new();
        super::apply_assist_reply(&mut gs, &[7, 0, 0, 0]);
        assert_eq!(gs.assist_reply, Some(7));
        super::apply_assist_reply(&mut gs, &[7]);
        assert_eq!(gs.assist_reply, Some(7), "a runt leaves the parked reply alone");

        let mut p = vec![0u8; 76];
        p[0] = 1;
        p[4] = 6;
        p[8] = 4;
        p[12..17].copy_from_slice(b"Jimbo");
        super::apply_random_reply(&mut gs, &p);
        let e = gs.chat_events.back().unwrap();
        assert_eq!((e.kind.as_str(), e.from.as_str()), ("random", "Jimbo"));
        assert!(e.text.contains("from 1 to 6") && e.text.contains("turned up a 4"), "{}", e.text);
    }

    #[test]
    fn apply_emote_logs_custom_text_skips_animations() {
        let mut gs = GameState::new();
        apply_emote(&mut gs, &emote_payload(0, "Guard Phaeton beckons you closer."));
        assert!(gs.messages.iter().any(|m| m.kind == "npc"
            && m.text == "Guard Phaeton beckons you closer."));

        // Animation-command emotes (0xffffffff) carry no useful text and are skipped.
        let before = gs.messages.len();
        apply_emote(&mut gs, &emote_payload(0xffff_ffff, ""));
        assert_eq!(gs.messages.len(), before, "animation emote should not be logged");
    }

    // --- is_debug_spam: new filter coverage ---

    #[test]
    fn is_debug_spam_filters_combat_record() {
        assert!(super::is_debug_spam("[CombatRecord] [Stop] [Summary] Warrior hit 3 times"));
    }

    #[test]
    fn is_debug_spam_filters_event_killed_merit() {
        assert!(super::is_debug_spam("[EVENT_KILLED_MERIT] npc=Guard_Tyrak000 merit=5"));
    }

    #[test]
    fn is_debug_spam_filters_event_item_given() {
        assert!(super::is_debug_spam("[EVENT_ITEM_GIVEN] item=5019 to player=Testhero"));
    }

    #[test]
    fn is_debug_spam_allows_contact_npc_speech() {
        assert!(!super::is_debug_spam("Greetings, traveler. Are you my [contact]?"));
    }

    // --- apply_channel_message helpers and tests ---

    // Build a RoF2 OP_ChannelMessage wire packet (server->client), matching
    // rof2.cpp ENCODE(OP_ChannelMessage): sender\0 target\0 u32 unk | u32 lang |
    // u32 chan | u32 unk | u8 unk | u32 skill | message\0.
    fn make_chan_payload_to(sender: &str, target: &str, chan_num: u32, msg: &str) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(sender.as_bytes()); buf.push(0);
        buf.extend_from_slice(target.as_bytes()); buf.push(0);
        buf.extend_from_slice(&0u32.to_le_bytes());      // unknown
        buf.extend_from_slice(&0u32.to_le_bytes());      // language
        buf.extend_from_slice(&chan_num.to_le_bytes());  // chan_num
        buf.extend_from_slice(&0u32.to_le_bytes());      // unknown
        buf.push(0);                                     // unknown u8
        buf.extend_from_slice(&0u32.to_le_bytes());      // skill_in_language
        buf.extend_from_slice(msg.as_bytes()); buf.push(0);
        buf
    }

    fn make_chan_payload(sender: &str, chan_num: u32, msg: &str) -> Vec<u8> {
        make_chan_payload_to(sender, "", chan_num, msg)
    }

    #[test]
    fn apply_channel_message_logs_under_channel_kind() {
        // Channel messages log under their channel kind (shout/tell/ooc/group)
        // so the chat window can tab-filter and color them (#162).
        let mut gs = GameState::new();
        let payload = make_chan_payload("Soandso", 3, "Hello zone!");
        super::apply_channel_message(&mut gs, &payload);
        assert!(gs.messages.iter().any(|m| m.kind == "shout"
            && m.text == "<Soandso> Hello zone!"));

        // Plain say (8) still logs as "chat".
        let payload = make_chan_payload("Soandso", 8, "hi there");
        super::apply_channel_message(&mut gs, &payload);
        assert!(gs.messages.iter().any(|m| m.kind == "chat"
            && m.text == "<Soandso> hi there"));
    }

    #[test]
    fn apply_channel_message_zone_without_sender_logs_zone() {
        let mut gs = GameState::new();
        let payload = make_chan_payload("", 3, "An earthquake strikes!");
        super::apply_channel_message(&mut gs, &payload);
        assert!(gs.messages.iter().any(|m| m.kind == "zone"
            && m.text == "An earthquake strikes!"));
    }

    #[test]
    fn apply_channel_message_say_with_sender_logs_chat() {
        let mut gs = GameState::new();
        let payload = make_chan_payload("Guard_Janior", 8, "Halt, adventurer!");
        super::apply_channel_message(&mut gs, &payload);
        assert!(gs.messages.iter().any(|m| m.kind == "chat"
            && m.text == "<Guard_Janior> Halt, adventurer!"));
        // Say (NPC dialogue) is NOT an inter-agent chat event.
        assert!(gs.chat_events.is_empty(), "say must not produce a chat event");
    }

    fn make_tell(sender: &str, target: &str, msg: &str) -> Vec<u8> {
        make_chan_payload_to(sender, target, 7, msg) // chan 7 = tell
    }

    #[test]
    fn apply_channel_message_tell_to_me_is_directed_event() {
        let mut gs = GameState::new();
        gs.player_name = "Mordeth".to_string();
        super::apply_channel_message(&mut gs, &make_tell("Garrik", "Mordeth", "you stuck?"));
        let e = gs.chat_events.back().expect("a chat event");
        assert_eq!(e.category, "chat");
        assert_eq!(e.kind, "tell");
        assert_eq!(e.from, "Garrik");
        assert!(e.directed, "a tell addressed to us is directed");
        assert_eq!(e.text, "you stuck?");
    }

    #[test]
    fn apply_channel_message_tell_to_someone_else_not_directed() {
        let mut gs = GameState::new();
        gs.player_name = "Mordeth".to_string();
        super::apply_channel_message(&mut gs, &make_tell("Garrik", "Katie", "hi"));
        let e = gs.chat_events.back().expect("a chat event");
        assert_eq!(e.category, "chat");
        assert_eq!(e.kind, "tell");
        assert!(!e.directed, "a tell to someone else is not directed at us");
    }

    #[test]
    fn apply_channel_message_guild_logs_and_events_as_guild() {
        // #294: guild chat is EQEmu ChatChannel 0. It logs under kind "guild" and surfaces as an
        // undirected chat event so agents can filter guild traffic via GET /v1/events/chat.
        let mut gs = GameState::new();
        gs.player_name = "Mordeth".to_string();
        super::apply_channel_message(&mut gs, &make_chan_payload("Garrik", 0, "forming up at the gate"));
        assert!(gs.messages.iter().any(|m| m.kind == "guild"
            && m.text == "<Garrik> forming up at the gate"));
        let e = gs.chat_events.back().expect("a chat event");
        assert_eq!(e.kind, "guild");
        assert_eq!(e.from, "Garrik");
        assert!(!e.directed, "guild chat is a broadcast, not directed at us");
        assert_eq!(e.text, "forming up at the gate");
    }

    #[test]
    fn apply_channel_message_ooc_is_undirected_event() {
        let mut gs = GameState::new();
        gs.player_name = "Mordeth".to_string();
        super::apply_channel_message(&mut gs, &make_chan_payload("Garrik", 5, "any GM around?"));
        let e = gs.chat_events.back().expect("a chat event");
        assert_eq!(e.category, "chat");
        assert_eq!(e.kind, "ooc");
        assert!(!e.directed);
    }

    // --- self-echo filter (#325) ---
    //
    // EQEmu broadcasts channel messages back to the SENDING client, not just other listeners
    // (zone/entity.cpp ChannelMessageSend loops include the sender with no skip; confirmed
    // live against the running server). The outgoing-chat code in action_loop.rs already writes
    // the "You say/tell/..." line into the log when we send, so this inbound bounce must be
    // dropped entirely — it must not double the message log AND it must never surface as a
    // /v1/events/chat event (an agent would otherwise "hear" its own outbound message as if
    // someone else said it).

    #[test]
    fn apply_channel_message_self_say_is_dropped_entirely() {
        let mut gs = GameState::new();
        gs.player_name = "Mordeth".to_string();
        super::apply_channel_message(&mut gs, &make_chan_payload("Mordeth", 8, "echo probe"));
        assert!(gs.messages.is_empty(), "our own say bouncing back must not be logged again");
        assert!(gs.chat_events.is_empty());
    }

    #[test]
    fn apply_channel_message_self_shout_is_dropped_from_log_and_events() {
        let mut gs = GameState::new();
        gs.player_name = "Mordeth".to_string();
        super::apply_channel_message(&mut gs, &make_chan_payload("Mordeth", 3, "shout echo"));
        assert!(gs.messages.is_empty(), "our own shout bouncing back must not be logged again");
        assert!(gs.chat_events.is_empty(), "our own shout must never appear as an inbound chat event");
    }

    #[test]
    fn apply_channel_message_self_ooc_group_guild_gmsay_are_dropped() {
        for chan in [0u32, 2, 5, 11] {
            let mut gs = GameState::new();
            gs.player_name = "Mordeth".to_string();
            super::apply_channel_message(&mut gs, &make_chan_payload("Mordeth", chan, "self bounce"));
            assert!(gs.messages.is_empty(), "chan {chan}: self bounce must not be logged");
            assert!(gs.chat_events.is_empty(), "chan {chan}: self bounce must not be a chat event");
        }
    }

    #[test]
    fn apply_channel_message_self_tell_echo_chan14_is_dropped() {
        // EQEmu echoes a tell back to the SENDER on chan_num 14 (ChatChannel_TellEcho), NOT 7
        // (zone/worldserver.cpp: the world mutates chan_num to 14 before relaying the echo back
        // to the sender's zone). This chan number isn't in the tell/ooc/etc. event_channel match
        // at all, so without the self filter it would fall through to the generic "chat" bucket
        // and log as "<Mordeth> ..." — a second, differently-formatted line for the same tell.
        let mut gs = GameState::new();
        gs.player_name = "Mordeth".to_string();
        super::apply_channel_message(&mut gs, &make_chan_payload_to("Mordeth", "Katie", 14, "you stuck?"));
        assert!(gs.messages.is_empty(), "the tell echo (chan 14) must not be logged again");
        assert!(gs.chat_events.is_empty());
    }

    #[test]
    fn apply_channel_message_self_tell_chan7_sender_is_us_is_dropped() {
        // Defensive: even if a chan-7 tell packet ever arrived with US as the sender (rather
        // than the documented chan-14 echo), the filter is keyed on sender identity, not the
        // channel number, so it still must not be logged or evented.
        let mut gs = GameState::new();
        gs.player_name = "Mordeth".to_string();
        super::apply_channel_message(&mut gs, &make_tell("Mordeth", "Katie", "hi"));
        assert!(gs.messages.is_empty());
        assert!(gs.chat_events.is_empty());
    }

    #[test]
    fn apply_channel_message_self_filter_is_case_insensitive() {
        let mut gs = GameState::new();
        gs.player_name = "Mordeth".to_string();
        super::apply_channel_message(&mut gs, &make_chan_payload("MORDETH", 5, "case check"));
        assert!(gs.messages.is_empty(), "sender name case must not defeat the self filter");
        assert!(gs.chat_events.is_empty());
    }

    // --- config-vs-server player name mismatch (#366, agent-honesty) ---
    //
    // login.rs seeds `gs.player_name` from `config.character_name` before the server has said
    // anything, and RoF2's OP_PlayerProfile carries no name field at all (see
    // `apply_player_profile`) — so the self-spawn record delivered via `register_spawn` is the
    // ONLY server-authoritative source for our own name. If a config value that differs from the
    // server's real spelling (case, stray whitespace from a copy-paste) were left uncorrected,
    // this filter — keyed on `gs.player_name` — would silently fail to recognize our own chat
    // bouncing back, and it would be reported to an agent as if some other player had sent it.

    #[test]
    fn register_spawn_self_match_tolerates_config_mismatch_and_adopts_server_name() {
        use super::register_spawn;
        use crate::protocol::SpawnInfo;
        let mk = |name: &str| SpawnInfo {
            spawn_id: 7, name: name.into(), npc: 0, race: 1,
            x: 1.0, y: 2.0, z: 3.0,
            ..SpawnInfo::for_test()
        };

        // Case mismatch: config says "aldric", the server's real character record is "Aldric".
        let mut gs = GameState::new();
        gs.player_name = "aldric".to_string(); // simulates login.rs:162 seeding from config
        register_spawn(&mut gs, mk("Aldric"));
        assert_eq!(gs.player_id, 7, "case-only mismatch must still resolve to our own spawn");
        assert_eq!(gs.player_name, "Aldric",
            "gs.player_name must be corrected to the server's exact spelling, not left as the config value");
        assert!(gs.world.entities.is_empty(), "our own spawn must not also land in the generic entity roster");

        // Stray trailing whitespace in the config value (a realistic TOML copy-paste slip).
        let mut gs2 = GameState::new();
        gs2.player_name = "Aldric ".to_string();
        register_spawn(&mut gs2, mk("Aldric"));
        assert_eq!(gs2.player_id, 7, "trailing whitespace in the config name must not defeat self-identification");
        assert_eq!(gs2.player_name, "Aldric", "adopted name must be the server's, with no stray whitespace");
    }

    #[test]
    fn apply_channel_message_self_echo_keys_on_server_name_not_stale_config_name() {
        // The crux of #366: this reproduces the exact sequence that happens live —
        // 1. login.rs seeds gs.player_name from config (here, with a trailing space that the
        //    server's real character name does not have — a plausible TOML mistake).
        // 2. The self-spawn packet arrives; register_spawn is the ONLY place that ever corrects
        //    gs.player_name to what the server actually calls us.
        // 3. A later inbound chat message bounces our own "say" back from the server, with the
        //    sender field set to the server's real (clean) name.
        //
        // If the self-echo filter (or gs.player_name) were still keyed on the raw config string,
        // step 3's `sender.eq_ignore_ascii_case(&gs.player_name)` would compare "Aldric" against
        // "Aldric " and MISS — the message would leak into the log/event feed as if sent by another
        // player. Asserting on the corrected name (not the raw config value) is what proves the
        // filter is keyed on server truth.
        use super::register_spawn;
        use crate::protocol::SpawnInfo;

        let mut gs = GameState::new();
        gs.player_name = "Aldric ".to_string(); // config-sourced, stray trailing space
        assert_ne!(gs.player_name, "Aldric", "test premise: config value must NOT already equal the server name");

        let info = SpawnInfo {
            spawn_id: 7, name: "Aldric".into(), npc: 0, race: 1,
            ..SpawnInfo::for_test()
        };
        register_spawn(&mut gs, info);
        assert_eq!(gs.player_name, "Aldric", "server-authoritative name must have replaced the config value");

        super::apply_channel_message(&mut gs, &make_chan_payload("Aldric", 8, "self bounce"));
        assert!(gs.messages.is_empty(),
            "our own message must be dropped as a self-echo, keyed on the server-authoritative name (#366)");
        assert!(gs.chat_events.is_empty());

        // Mutation-check, made explicit: had the filter (or gs.player_name) stayed keyed on the raw
        // config string "Aldric " instead of the corrected "Aldric", this exact comparison is what
        // would fail — eq_ignore_ascii_case is case-insensitive but does NOT trim whitespace, so
        // "Aldric" vs "Aldric " would not match and the message above would have leaked.
        assert!(!"Aldric".eq_ignore_ascii_case("Aldric "),
            "sanity: the stale config string must genuinely NOT match the server name unaided");
    }

    #[test]
    fn apply_channel_message_other_player_still_logs_when_player_name_unset() {
        // Guard against an over-eager filter: before we've learned our own player_name (empty
        // string, e.g. mid zone-transition), nothing should be treated as a self-echo.
        let mut gs = GameState::new();
        assert_eq!(gs.player_name, "");
        super::apply_channel_message(&mut gs, &make_chan_payload("Garrik", 3, "hello zone"));
        assert!(gs.messages.iter().any(|m| m.kind == "shout" && m.text == "<Garrik> hello zone"));
    }

    #[test]
    fn apply_channel_message_other_player_same_channel_still_logged_and_evented() {
        // Requirement 3: genuine inbound traffic from OTHER players must be unaffected by the
        // self filter, on every channel the filter touches.
        let mut gs = GameState::new();
        gs.player_name = "Mordeth".to_string();
        super::apply_channel_message(&mut gs, &make_chan_payload("Garrik", 3, "hello zone"));
        assert!(gs.messages.iter().any(|m| m.kind == "shout" && m.text == "<Garrik> hello zone"));
        let e = gs.chat_events.back().expect("a chat event from another player");
        assert_eq!(e.from, "Garrik");
        assert_eq!(e.kind, "shout");
    }

    #[test]
    fn apply_channel_message_too_short_logs_nothing() {
        let mut gs = GameState::new();
        super::apply_channel_message(&mut gs, &[0u8; 100]);
        assert!(gs.messages.is_empty(), "short payload should produce no messages");
    }

    #[test]
    fn apply_channel_message_empty_msg_logs_nothing() {
        let mut gs = GameState::new();
        // Build payload where message field is all zeros (empty after null-trim).
        let payload = make_chan_payload("Soandso", 3, "");
        super::apply_channel_message(&mut gs, &payload);
        assert!(gs.messages.is_empty(), "empty message should produce no log entry");
    }

    // --- guild membership (#295) ---

    #[test]
    fn apply_guild_list_builds_directory() {
        let mut gs = GameState::new();
        let mut p = vec![0u8; 64];               // 64-byte zero header
        p.extend_from_slice(&2u32.to_le_bytes()); // count = 2
        p.extend_from_slice(&7u32.to_le_bytes()); p.extend_from_slice(b"Knights\0");
        p.extend_from_slice(&9u32.to_le_bytes()); p.extend_from_slice(b"Mages\0");
        super::apply_guild_list(&mut gs, &p);
        assert_eq!(gs.guild_names.get(&7).map(|s| s.as_str()), Some("Knights"));
        assert_eq!(gs.guild_names.get(&9).map(|s| s.as_str()), Some("Mages"));
    }

    #[test]
    fn apply_guild_member_list_parses_big_endian_roster() {
        // OP_GuildMemberList is the one BIG-ENDIAN packet. Build one member and verify the fields
        // land, and that online is derived from zone_id != 0.
        let mut gs = GameState::new();
        let mut p = Vec::new();
        p.extend_from_slice(b"MyGuild\0");            // prefix cstr
        p.extend_from_slice(&0u32.to_be_bytes());     // guild_id (uninitialized — ignored)
        p.extend_from_slice(&1u32.to_be_bytes());     // member_count
        p.extend_from_slice(b"Alice\0");              // name
        for v in [10u32/*level*/, 0/*banker*/, 1/*class*/, 5/*rank*/, 0, 0, 0, 0, 0, 1] {
            p.extend_from_slice(&v.to_be_bytes());    // 10 u32s
        }
        p.extend_from_slice(b"tank\0");               // public_note
        p.extend_from_slice(&0u16.to_be_bytes());     // zoneinstance
        p.extend_from_slice(&22u16.to_be_bytes());    // zone_id (online)
        p.extend_from_slice(&1u32.to_be_bytes());     // unk
        p.extend_from_slice(&0u32.to_be_bytes());     // unk
        super::apply_guild_member_list(&mut gs, &p);
        assert_eq!(gs.guild_members.len(), 1);
        let m = &gs.guild_members[0];
        assert_eq!(m.name, "Alice");
        assert_eq!((m.level, m.class, m.rank, m.zone_id), (10, 1, 5, 22));
        assert!(m.online, "zone_id 22 → online");
        assert_eq!(m.public_note, "tank");
    }

    #[test]
    fn apply_guild_member_update_patches_presence() {
        let mut gs = GameState::new();
        gs.guild_members = vec![eqoxide_core::game_state::GuildMember {
            name: "Bob".into(), rank: 5, level: 3, class: 1, zone_id: 22, online: true,
            public_note: String::new(),
        }];
        // Little-endian 80-byte update: GuildID(4) MemberName[64] ZoneID(2) InstanceID(2) ...
        let mut p = vec![0u8; 80];
        p[4..7].copy_from_slice(b"Bob");
        // zone_id = 0 at offset 68 → offline
        super::apply_guild_member_update(&mut gs, &p);
        assert!(!gs.guild_members[0].online, "zone_id 0 → offline");
        assert_eq!(gs.guild_members[0].zone_id, 0);
    }

    #[test]
    fn apply_wear_change_updates_one_slot() {
        use super::{register_spawn, apply_wear_change};
        use crate::protocol::SpawnInfo;
        let mut gs = GameState::new();
        gs.player_name = "Nobody".into();
        let info = SpawnInfo {
            spawn_id: 42, name: "a".into(),
            ..SpawnInfo::for_test()
        };
        register_spawn(&mut gs, info);

        // spawn_id=42, material=17, color B,G,R=(1,2,3),UseTint=0xFF, wear_slot_id=1 (chest)
        let pkt = [42u8, 0, 17, 0, 1, 2, 3, 0xFF, 1];
        apply_wear_change(&mut gs, &pkt);

        let e = gs.world.entities.get(&42).unwrap();
        assert_eq!(e.equipment[1], 17);
        assert_eq!(e.equipment_tint[1], [3, 2, 1]); // stored RGB
        assert_eq!(e.equipment[0], 0, "other slots untouched");
    }

    #[test]
    fn apply_wear_change_ignores_short_packet() {
        use super::apply_wear_change;
        use crate::protocol::SIZE_WEAR_CHANGE;
        let mut gs = GameState::new();
        // Craft a packet whose bytes, if the short-packet length guard were removed, would
        // zero-pad (via `safe_read`) into a VALID-looking WearChange for the local player:
        //   spawn_id = 0x0201 (= player_id), material = 17, slot/color = 0 (padded).
        // #355 M2: the guard deletion survived because this test had ZERO assertions and
        // `safe_read`'s zero-padding guarantees no panic — so "must not panic" proved nothing.
        // A truncated packet must be REJECTED, not decoded into garbage equipment.
        // WearChange_S is #[repr(C, packed)] => SIZE_WEAR_CHANGE is exactly 9.
        gs.player_id = 0x0201;
        let short = [0x01u8, 0x02, 17, 0]; // len 4, well below SIZE_WEAR_CHANGE (9)
        assert!(short.len() < SIZE_WEAR_CHANGE, "test premise: packet is genuinely short");
        apply_wear_change(&mut gs, &short); // must not panic AND must not mutate state
        assert_eq!(gs.player_equipment, [0u32; 9],
            "a short WearChange must be rejected by the length guard, not zero-pad-decoded \
             into garbage equipment for the local player (#355 M2)");
        assert_eq!(gs.player_equipment_tint, [[0u8; 3]; 9], "tint must also stay untouched");

        // Boundary case — pin the EXACT cutoff, not just "very short". A packet of
        // SIZE_WEAR_CHANGE-1 (8) bytes already fills every field that matters here
        // (spawn_id@0, material@2, color@4..8 — only the trailing wear_slot_id@8 is
        // missing, so it zero-pads to slot 0). It must STILL be rejected. Without this case
        // the test catches a guard DELETE but not a guard RELAX (e.g. `< SIZE_WEAR_CHANGE`
        // -> `< 5`), which would let lengths 5..=8 decode into valid-looking garbage
        // equipment — the very "silent garbage from a short packet" impact M2 exists to prevent.
        let boundary = [0x01u8, 0x02, 17, 0, 0, 0, 0, 0]; // len 8 = SIZE_WEAR_CHANGE-1; material 17, slot 0 (padded)
        assert_eq!(boundary.len(), SIZE_WEAR_CHANGE - 1, "test premise: one byte short of the full struct");
        apply_wear_change(&mut gs, &boundary);
        assert_eq!(gs.player_equipment, [0u32; 9],
            "a WearChange one byte short of SIZE_WEAR_CHANGE must be rejected too — the guard must \
             pin the exact cutoff, not merely 'very short' (#355 M2, overfit guard)");
        assert_eq!(gs.player_equipment_tint, [[0u8; 3]; 9], "tint must also stay untouched at the boundary");
    }

    #[test]
    fn register_spawn_lays_down_zone_in_corpses() {
        use super::register_spawn;
        use crate::protocol::SpawnInfo;
        let mk = |npc: u8, name: &str| SpawnInfo {
            spawn_id: 7, name: name.into(), level: 2, npc, race: 1,
            ..SpawnInfo::for_test()
        };
        // A PC corpse (npc=2) arriving via the bulk zone-in path (which calls register_spawn directly,
        // NOT apply_new_spawn) must be flagged dead + Lying so the renderer lays it down — the earlier
        // fix only patched the single-spawn path, so zone-in corpses still stood in idle (#253).
        let mut gs = GameState::new();
        gs.player_name = "Someone".into();
        register_spawn(&mut gs, mk(2, "Aldric's corpse378"));
        let e = gs.world.entities.get(&7).unwrap();
        assert!(e.dead, "pc corpse (npc=2) must be flagged dead");
        assert_eq!(e.pose, Pose::Lying, "corpse uses the Lying animation → scene picks the D05 dead clip");
        assert_eq!(e.hp_pct, 0.0, "a corpse is at 0 hp");

        // An NPC corpse (npc=3) likewise.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(3, "a_rat_corpse"));
        assert!(gs.world.entities.get(&7).unwrap().dead, "npc corpse (npc=3) must be flagged dead");

        // A LIVING npc (npc=1) is untouched: not dead, keeps its stand_state animation and hp.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(1, "a rat"));
        let e = gs.world.entities.get(&7).unwrap();
        assert!(!e.dead, "a living spawn must not be flagged dead");
        assert_eq!(e.pose, Pose::Standing);
        assert_eq!(e.hp_pct, 100.0);
    }

    #[test]
    fn register_spawn_filters_untargetable_controller_bodytype() {
        // #478 (agent-honesty): controller/utility spawns must be dropped by `bodytype`
        // (EQEmu NoTarget=11 / NoTarget2=60), NOT by race or coords — real content can share the
        // same sentinel-looking coords these controllers use.
        use super::register_spawn;
        use crate::protocol::SpawnInfo;
        let mk = |body_type: u32, x: f32, y: f32, z: f32, name: &str| SpawnInfo {
            spawn_id: 1496, name: name.into(), level: 1, race: 240, body_type,
            x, y, z,
            ..SpawnInfo::for_test()
        };

        // campday000-style controller (bodytype 11 = NoTarget) at the exact sentinel (0,0,0)
        // coords seen live: must never enter gs.world.entities, matching the native client which never
        // lists or lets the player target it.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(11, 0.0, 0.0, 0.0, "campday000"));
        assert!(gs.world.entities.is_empty(), "bodytype 11 controller must be dropped, not registered");

        // zone_controller000-style (bodytype 60 = NoTarget2) at its other sentinel coords.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(60, 30000.0, 10000.0, -9999.875, "zone_controller000"));
        assert!(gs.world.entities.is_empty(), "bodytype 60 controller must be dropped, not registered");

        // A real NPC with an ordinary bodytype (1 = Humanoid), even sharing the exact sentinel
        // coords a controller might use, must still register — proves the signal is bodytype,
        // not position, so real content near (0,0,0) is never mistakenly hidden.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(1, 0.0, 0.0, 0.0, "a_rat"));
        assert!(gs.world.entities.contains_key(&1496), "a real NPC must still register even at (0,0,0)");
    }

    #[test]
    fn register_spawn_keeps_untargetable_boats() {
        use super::register_spawn;
        use crate::protocol::SpawnInfo;
        let mk = |race: u32, body_type: u32| SpawnInfo {
            spawn_id: 1496, name: "a_ferry".into(), level: 1, race, body_type,
            ..SpawnInfo::for_test()
        };

        // a boat race with bodytype 11 is kept, flagged as a boat and as untargetable.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(72, 11));
        let ferry = gs.world.entities.get(&1496).expect("a bodytype 11 boat must register");
        assert!(ferry.is_boat);
        assert!(ferry.untargetable);

        // the same holds for bodytype 60.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(533, 60));
        let ferry = gs.world.entities.get(&1496).expect("a bodytype 60 boat must register");
        assert!(ferry.is_boat);
        assert!(ferry.untargetable);

        // a non-boat race with bodytype 11 is still dropped.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(240, 11));
        assert!(gs.world.entities.is_empty(), "a non-boat controller must still be dropped");

        // a boat with an ordinary bodytype stays targetable.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(72, 1));
        assert!(!gs.world.entities.get(&1496).expect("a boat must register").untargetable);
    }

    #[test]
    fn register_spawn_keeps_bodytype_67_untargetable() {
        use super::register_spawn;
        use crate::protocol::SpawnInfo;
        let mk = |body_type: u32| SpawnInfo {
            spawn_id: 1496, name: "a_special".into(), level: 1, race: 240, body_type,
            ..SpawnInfo::for_test()
        };

        // the server rejects a target on bodytype 67 as `POSSIBLE_HACK`, yet the spawn is visible
        // content, so it registers and is flagged `untargetable` rather than dropped.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(67));
        let special = gs.world.entities.get(&1496).expect("a bodytype 67 spawn must register");
        assert!(special.untargetable);
        assert!(!special.is_boat);

        // an ordinary bodytype stays targetable.
        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(1));
        assert!(!gs.world.entities.get(&1496).expect("a humanoid must register").untargetable);
    }

    /// **#543/#660 review B2 — the provisional marker must clear HERE, on the real handler.**
    ///
    /// A crossing marks `player.pos`/`player.zone` as the client's own guess; a stuck `true` would
    /// be its own falsehood, and an agent that never sees it clear can never conclude where a pad
    /// went. The clear belongs to the moment the SERVER places us — which is this function.
    ///
    /// Driven through the real `apply_position_update` on a real wire payload, deliberately, because
    /// the sibling test in `action_loop` sets the field by hand: removing the clear from THIS
    /// handler left that one green (the #660 NB1 bug class, in the fix for #660 NB1). A hand-set
    /// field proves the type works; only the handler proves the client does.
    #[test]
    fn a_server_position_update_clears_the_provisional_crossing_marker_543() {
        use super::apply_position_update;
        use crate::protocol::encode_position_update;
        let mut gs = GameState::new();
        gs.player_id = 1;
        gs.position_provisional_since = Some(std::time::Instant::now());

        // Somebody ELSE moving is not evidence about where WE are.
        apply_position_update(&mut gs, &encode_position_update(2, 10.0, 20.0, 30.0, 0.0));
        assert!(gs.position_provisional_since.is_some(),
            "another spawn's position says nothing about ours — the marker must survive it");

        // The server places US: the guess is over.
        apply_position_update(&mut gs, &encode_position_update(1, 50.0, -60.0, 120.0, 0.0));
        assert!(gs.position_provisional_since.is_none(),
            "#660 B2: once the server has told us where we are, `pos` is no longer provisional — a \
             marker that never clears is as useless as one that never sets");
        assert!(gs.player_pos_known);
    }

    #[test]
    fn position_update_samples_entity_motion() {
        use super::{register_spawn, apply_position_update};
        use crate::protocol::{SpawnInfo, encode_position_update};
        let mut gs = GameState::new();
        register_spawn(&mut gs, SpawnInfo {
            spawn_id: 1, name: "a_ferry".into(), x: 0.0, y: 0.0, z: 0.0,
            ..SpawnInfo::for_test()
        });
        assert_eq!(gs.world.entities[&1].motion.sampled_pos(), None,
            "a spawn registers without a motion sample");

        apply_position_update(&mut gs, &encode_position_update(1, 50.0, -60.0, 120.0, 0.0));

        let e = &gs.world.entities[&1];
        assert_eq!(e.motion.sampled_pos(), Some([e.x, e.y, e.z]));
        assert_eq!(e.motion.velocity_at(std::time::Instant::now()), [0.0; 3], "one sample has no velocity");

        // a second sample, past the minimum interval, measures the velocity
        std::thread::sleep(eqoxide_core::entity_motion::MOTION_MIN_DT + std::time::Duration::from_millis(10));
        apply_position_update(&mut gs, &encode_position_update(1, 53.0, -60.0, 120.0, 0.0));
        let v = gs.world.entities[&1].motion.velocity_at(std::time::Instant::now());
        assert!(v[0] > 0.0 && v[0] <= 3.0 / 0.05, "moving east at {v:?}");
        assert_eq!((v[1], v[2]), (0.0, 0.0), "no movement north or up");
    }

    #[test]
    fn flying_npc_z_not_shifted_on_ingest() {
        // #548 (agent-honesty): a Flying (flymode==1) NPC skips the server's Z-offset (Mob::FixZ
        // early-returns for it, exactly like a boat), so its wire z is already at the reported datum
        // and must NOT have WIRE_Z_OFFSET subtracted — otherwise the client reports it ~3u too LOW,
        // a position falsehood the agent can't detect. A grounded (flymode==0) NPC keeps the shift.
        use super::{register_spawn, apply_position_update};
        use crate::protocol::{SpawnInfo, encode_position_update};
        const OFF: f32 = eqoxide_core::coord::WIRE_Z_OFFSET;
        let mk = |spawn_id: u32, flymode: u8| SpawnInfo {
            spawn_id, name: "a_bat".into(), flymode,
            x: 50.0, y: -60.0, z: 100.0,
            ..SpawnInfo::for_test()
        };

        let mut gs = GameState::new();
        register_spawn(&mut gs, mk(1, 0)); // grounded
        register_spawn(&mut gs, mk(2, eqoxide_core::coord::FLYMODE_FLYING)); // flying
        register_spawn(&mut gs, mk(3, eqoxide_core::coord::FLYMODE_LEVITATING)); // levitating

        let ground = gs.world.entities.get(&1).expect("grounded NPC registered");
        assert!(!ground.floating(), "flymode 0 → not floating");
        assert!((ground.z - (100.0 - OFF)).abs() < 1e-3,
            "grounded spawn z must be wire−WIRE_Z_OFFSET (FOOT), got {}", ground.z);

        // The load-bearing #548 assertion: airborne (Flying AND Levitating) z is passed through, NOT
        // lowered by the offset. Reverting the fix (subtracting for these) turns these RED.
        for (id, kind) in [(2u32, "flying"), (3u32, "levitating")] {
            let e = gs.world.entities.get(&id).unwrap_or_else(|| panic!("{kind} NPC registered"));
            assert!(e.floating(), "{kind} → floating (skips server Z-offset)");
            assert!((e.z - 100.0).abs() < 1e-3,
                "{kind} spawn z must be the wire z unshifted (#548), got {} (bug would give {})",
                e.z, 100.0 - OFF);
        }

        // The classification persists to position updates (which carry no flymode).
        apply_position_update(&mut gs, &encode_position_update(1, 50.0, -60.0, 120.0, 0.0));
        apply_position_update(&mut gs, &encode_position_update(2, 50.0, -60.0, 120.0, 0.0));
        assert!((gs.world.entities[&1].z - (120.0 - OFF)).abs() < 0.2,
            "grounded position update stays FOOT (wire−offset), got {}", gs.world.entities[&1].z);
        assert!((gs.world.entities[&2].z - 120.0).abs() < 0.2,
            "flying position update passes wire z through unshifted (#548), got {}",
            gs.world.entities[&2].z);
    }

    /// Builds a minimal remote NPC spawn at a given flymode (id, z, flymode) for the #578 tests.
    #[cfg(test)]
    fn mk_flymode_spawn(spawn_id: u32, z: f32, flymode: u8) -> crate::protocol::SpawnInfo {
        crate::protocol::SpawnInfo {
            spawn_id, name: format!("mob{spawn_id}"), flymode,
            x: 50.0, y: -60.0, z,
            ..crate::protocol::SpawnInfo::for_test()
        }
    }

    #[test]
    fn runtime_flymode_change_refreshes_z_datum_578() {
        // #578 residual (a) (agent-honesty): a remote entity that toggles flymode mid-session via
        // OP_SpawnAppearance type-19 (FlyMode) must have its wire-Z datum RECOMPUTED — not left frozen
        // at its spawn-time classification. Before #578, `floating` was a cached bool the type-19
        // handler didn't touch (it only handled OUR OWN spawn), so a mob that took off kept the
        // grounded datum and reported a height ~3u off, a falsehood the agent can't detect.
        use super::{register_spawn, apply_spawn_appearance, apply_position_update};
        use crate::protocol::{build_spawn_appearance_packet, encode_position_update};
        use eqoxide_core::coord::{FLYMODE_FLYING, WIRE_Z_OFFSET as OFF};

        let mut gs = GameState::new();
        gs.player_id = 1;
        register_spawn(&mut gs, mk_flymode_spawn(2, 100.0, 0)); // a grounded NPC
        assert!(!gs.world.entities[&2].floating(), "starts grounded");
        assert!((gs.world.entities[&2].z - (100.0 - OFF)).abs() < 1e-3,
            "grounded spawn z is wire−offset (FOOT)");

        // It TAKES OFF: server broadcasts type-19 FlyMode(Flying) for spawn 2.
        apply_spawn_appearance(&mut gs, &build_spawn_appearance_packet(2, 19, FLYMODE_FLYING as u32));
        assert_eq!(gs.world.entities[&2].flymode, FLYMODE_FLYING, "cached flymode refreshed");
        assert!(gs.world.entities[&2].floating(),
            "#578(a): floating() flips to true from the CURRENT flymode after take-off");

        // A subsequent position update must now decode at the AIRBORNE datum (unshifted), not the
        // stale grounded one. This is the load-bearing assertion — reverting the type-19 remote
        // handler leaves flymode==0, so this stays wire−offset and goes RED.
        apply_position_update(&mut gs, &encode_position_update(2, 50.0, -60.0, 150.0, 0.0));
        assert!((gs.world.entities[&2].z - 150.0).abs() < 0.2,
            "after take-off, the airborne update z passes through unshifted, got {} (stale-datum bug \
             would give {})", gs.world.entities[&2].z, 150.0 - OFF);

        // And it LANDS again (FlyMode → Ground): the datum must return to grounded (offset subtracted).
        apply_spawn_appearance(&mut gs, &build_spawn_appearance_packet(2, 19, 0));
        assert!(!gs.world.entities[&2].floating(), "landing flips floating() back to false");
        apply_position_update(&mut gs, &encode_position_update(2, 50.0, -60.0, 150.0, 0.0));
        assert!((gs.world.entities[&2].z - (150.0 - OFF)).abs() < 0.2,
            "after landing, the grounded update z is shifted wire−offset again, got {}",
            gs.world.entities[&2].z);

        // A type-19 about ANOTHER spawn id must not touch spawn 2, and our own id is handled by the
        // self branch (levitate model), never as an entity.
        register_spawn(&mut gs, mk_flymode_spawn(3, 100.0, 0));
        apply_spawn_appearance(&mut gs, &build_spawn_appearance_packet(2, 19, FLYMODE_FLYING as u32));
        assert_eq!(gs.world.entities[&3].flymode, 0, "another spawn's FlyMode must not leak across ids");
    }

    #[test]
    fn patrolling_levitating_npc_update_subtracts_offset_578() {
        // #578 residual (b): EQEmu's Mob::FixZ early-returns only for Flying(1), NOT Levitating(2).
        // A stationary-hover Levitator's SPAWN z has no offset (correctly skipped, #548), but once it
        // PATROLS the server bakes GetZOffset into its position via UpdatePathGround — so its update z
        // carries the offset and must be subtracted, or it renders/reports ~3u too HIGH.
        use super::{register_spawn, apply_position_update};
        use crate::protocol::encode_position_update;
        use eqoxide_core::coord::{FLYMODE_LEVITATING, WIRE_Z_OFFSET as OFF};

        let mut gs = GameState::new();
        register_spawn(&mut gs, mk_flymode_spawn(7, 100.0, FLYMODE_LEVITATING));
        // Spawn (stationary hover): z passes through unshifted — the #548 behavior, preserved.
        assert!(gs.world.entities[&7].floating(), "levitating → floating for render (hovers)");
        assert!((gs.world.entities[&7].z - 100.0).abs() < 1e-3,
            "levitating SPAWN z stays unshifted (stationary hover, no offset)");

        // Now it PATROLS: a position update arrives. Its wire z HAS the offset baked in → subtract it.
        apply_position_update(&mut gs, &encode_position_update(7, 60.0, -70.0, 150.0, 0.0));
        assert!((gs.world.entities[&7].z - (150.0 - OFF)).abs() < 0.2,
            "#578(b): a patrolling Levitator's update z is shifted wire−offset, got {} (the residual \
             bug — treating it like the spawn hover — would give {})",
            gs.world.entities[&7].z, 150.0);
    }

    #[test]
    fn apply_wear_change_updates_player_when_spawn_is_player() {
        use super::apply_wear_change;
        let mut gs = GameState::new();
        gs.player_id = 7; // local player's spawn id
        // spawn_id=7 (player), material=17, color B,G,R=(1,2,3), wear_slot_id=1 (chest)
        let pkt = [7u8, 0, 17, 0, 1, 2, 3, 0xFF, 1];
        apply_wear_change(&mut gs, &pkt);
        assert_eq!(gs.player_equipment[1], 17);
        assert_eq!(gs.player_equipment_tint[1], [3, 2, 1]); // stored RGB
        assert!(gs.world.entities.is_empty(), "player must not be added to entities");
    }

    // --- decode/encode position round-trip: NPC-relevant edge cases ---

    #[test]
    fn position_roundtrip_negative_z() {
        use crate::protocol::{decode_position_update, encode_position_update};
        let pkt = encode_position_update(42, 100.0, 200.0, -15.5, 0.0);
        let d = decode_position_update(&pkt).expect("decode negative z");
        assert_eq!(d.spawn_id, 42);
        assert!((d.x - 100.0).abs() < 0.2);
        assert!((d.y - 200.0).abs() < 0.2);
        assert!((d.z - (-15.5)).abs() < 0.2);
    }

    #[test]
    fn position_roundtrip_heading_near_360() {
        use crate::protocol::{decode_position_update, encode_position_update};
        // A heading near a full circle should survive encode/decode (CCW convention).
        let pkt = encode_position_update(7, -250.0, 80.0, 3.0, 359.0);
        let d = decode_position_update(&pkt).expect("decode heading near 360");
        assert_eq!(d.spawn_id, 7);
        assert!((d.x - (-250.0)).abs() < 0.2);
        assert!((d.y - 80.0).abs() < 0.2);
        // 359° wraps to ~0 within wire quantization; accept either end of the circle.
        let dh = (d.heading - 359.0).rem_euclid(360.0);
        assert!(!(1.0..=359.0).contains(&dh), "heading={}", d.heading);
    }

    #[test]
    fn player_profile_parses_equipment() {
        use super::apply_player_profile;
        let mut gs = GameState::new();
        // RoF2 PlayerProfile equipment offsets (rof2.cpp ENCODE(OP_PlayerProfile)):
        //   equipment[1] (chest) Material @204 = @184 + 1*20
        //   item_tint[1] (chest) Color @816 = @812 + 1*4, wire: B,G,R,UseTint
        let mut buf = vec![0u8; 5000];
        buf[204..208].copy_from_slice(&17u32.to_le_bytes()); // chest material
        buf[816] = 3; buf[817] = 2; buf[818] = 1; buf[819] = 0xFF; // B,G,R,UseTint
        apply_player_profile(&mut gs, &buf);
        assert_eq!(gs.player_equipment[1], 17);
        assert_eq!(gs.player_equipment_tint[1], [1, 2, 3]); // stored RGB
    }

    #[test]
    fn register_spawn_parses_equipment_le() {
        use crate::protocol::SpawnInfo;
        use super::register_spawn;
        let mut gs = GameState::new();
        gs.player_name = "Someone Else".into();
        let mut equipment = [0u32; 9];
        equipment[1] = 17; // chest material
        let mut equipment_tint = [[0u8; 3]; 9];
        equipment_tint[1] = [30, 20, 10]; // RGB (already in RGB order for SpawnInfo)
        let info = SpawnInfo {
            spawn_id: 7, name: "Orc".into(), level: 10, gender: 1,
            equipment, equipment_tint,
            ..SpawnInfo::for_test()
        };
        register_spawn(&mut gs, info);
        let e = gs.world.entities.get(&7).expect("entity registered");
        assert_eq!(e.equipment[1], 17);
        assert_eq!(e.equipment_tint[1], [30, 20, 10]); // stored RGB
        assert_eq!(e.gender, 1);
    }

    #[test]
    fn begin_cast_sets_casting_state() {
        // The player's OWN cast (caster_id == player_id) sets the cast bar. RoF2 10-byte layout.
        let mut gs = eqoxide_core::game_state::GameState::new(); // player_id defaults to 0
        let mut b = [0u8; 10];
        b[0..4].copy_from_slice(&200u32.to_le_bytes());               // spell_id
        b[4..6].copy_from_slice(&(gs.player_id as u16).to_le_bytes()); // caster = self
        b[6..10].copy_from_slice(&3000u32.to_le_bytes());            // cast_time ms
        super::apply_begin_cast(&mut gs, b.as_ref());
        let c = gs.casting.as_ref().expect("casting set");
        assert_eq!(c.spell_id, 200);
        assert_eq!(c.cast_ms, 3000);
    }

    #[test]
    fn parse_begin_cast_reads_fields() {
        // RoF2 BeginCast_Struct: spell_id u32@0, caster_id u16@4, cast_time u32@6 (10 bytes).
        let mut b = [0u8; 10];
        b[0..4].copy_from_slice(&200u32.to_le_bytes());  // spell_id
        b[4..6].copy_from_slice(&55u16.to_le_bytes());   // caster_id
        b[6..10].copy_from_slice(&3500u32.to_le_bytes()); // cast_time ms
        assert_eq!(parse_begin_cast(&b), Some((55, 200, 3500))); // (caster_id, spell_id, cast_ms)
        assert_eq!(parse_begin_cast(&[0u8; 8]), None); // 8 bytes is too short for the 10-byte struct
    }

    #[test]
    fn apply_begin_cast_only_paints_player_own_cast() {
        // eqoxide#222: an NPC's OP_BeginCast must NOT set the player's cast bar (which would disable
        // the player's spellcasting and never clear). Only the player's own cast (caster_id ==
        // player_id) drives gs.casting.
        let mut gs = GameState::new();
        gs.player_id = 42;
        let begin = |caster: u16, spell: u32, ms: u32| {
            let mut b = [0u8; 10];
            b[0..4].copy_from_slice(&spell.to_le_bytes());
            b[4..6].copy_from_slice(&caster.to_le_bytes());
            b[6..10].copy_from_slice(&ms.to_le_bytes());
            b
        };
        // NPC (caster 999) casting → ignored, no phantom cast bar.
        apply_begin_cast(&mut gs, &begin(999, 500, 3000));
        assert!(gs.casting.is_none(), "an NPC's cast must not set the player's cast bar");
        assert!(gs.sound_cues.is_empty(), "and is not heard as the player's own cast");
        // The player's own cast (caster 42) → cast bar set with the real cast time (not garbage).
        apply_begin_cast(&mut gs, &begin(42, 700, 2500));
        let cs = gs.casting.as_ref().expect("player's own cast sets the bar");
        assert_eq!(cs.spell_id, 700);
        assert_eq!(cs.cast_ms, 2500);
        assert_eq!(gs.sound_cues.back().map(|c| c.sound), Some(eqoxide_core::sound_cue::CueSound::Spell { id: 700, land: false }));
    }

    #[test]
    fn parse_memorize_spell_reads_slot_and_scribing() {
        let mut b = [0u8; 16];
        b[0..4].copy_from_slice(&2u32.to_le_bytes());   // slot
        b[4..8].copy_from_slice(&200u32.to_le_bytes()); // spell_id
        b[8..12].copy_from_slice(&3u32.to_le_bytes());  // scribing = spellbar re-enable
        assert_eq!(parse_memorize_spell(&b), Some((2, 200, 3)));
    }

    // ── #348: cast OUTCOMES must reach the agent (events + last_cast), not just `tracing` ────────
    // Wire ground truth (EQEmu):
    //   OP_BeginCast      eqemu:zone/spells.cpp@7ab909ee4:497   → cast started
    //   OP_InterruptCast  eqemu:zone/spells.cpp@7ab909ee4:1299  → InterruptCast_Struct{spawnid, messageid}
    //   OP_MemorizeSpell  eqemu:zone/spells.cpp@7ab909ee4:1824  → scribing=3 (memSpellSpellbar) = cast COMPLETED
    //   OP_SimpleMessage  eqemu:zone/client.cpp@5dc093fe5:3811  → the ONLY signal for a player FIZZLE (string 173)
    //   OP_ManaChange     eqemu:zone/spells.cpp@7ab909ee4:1369  → keepcasting=0 names the spell that just ended

    /// Build the 10-byte RoF2 BeginCast_Struct.
    fn begin_cast_pkt(caster: u16, spell: u32, ms: u32) -> Vec<u8> {
        let mut b = vec![0u8; 10];
        b[0..4].copy_from_slice(&spell.to_le_bytes());
        b[4..6].copy_from_slice(&caster.to_le_bytes());
        b[6..10].copy_from_slice(&ms.to_le_bytes());
        b
    }
    /// InterruptCast_Struct: spawnid u32@0, messageid u32@4.
    fn interrupt_pkt(spawnid: u32, messageid: u32) -> Vec<u8> {
        let mut b = vec![0u8; 8];
        b[0..4].copy_from_slice(&spawnid.to_le_bytes());
        b[4..8].copy_from_slice(&messageid.to_le_bytes());
        b
    }
    /// MemorizeSpell_Struct: slot u32@0, spell_id u32@4, scribing u32@8.
    fn memorize_pkt(slot: u32, spell: u32, scribing: u32) -> Vec<u8> {
        let mut b = vec![0u8; 12];
        b[0..4].copy_from_slice(&slot.to_le_bytes());
        b[4..8].copy_from_slice(&spell.to_le_bytes());
        b[8..12].copy_from_slice(&scribing.to_le_bytes());
        b
    }
    /// SimpleMessage_Struct: string_id u32@0, color u32@4, unknown u32@8.
    fn simple_msg_pkt(string_id: u32) -> Vec<u8> {
        let mut b = vec![0u8; 12];
        b[0..4].copy_from_slice(&string_id.to_le_bytes());
        b
    }
    /// ManaChange_Struct: new_mana u32@0, stamina u32@4, spell_id u32@8, keepcasting u8@12, slot i32@16.
    fn mana_change_pkt(new_mana: u32, spell: u32, keepcasting: u8) -> Vec<u8> {
        let mut b = vec![0u8; 20];
        b[0..4].copy_from_slice(&new_mana.to_le_bytes());
        b[8..12].copy_from_slice(&spell.to_le_bytes());
        b[12] = keepcasting;
        b
    }
    fn event_kinds(gs: &GameState) -> Vec<String> {
        gs.chat_events.iter().map(|e| e.kind.clone()).collect()
    }

    #[test]
    fn begin_cast_publishes_a_cast_begin_event() {
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500));
        assert!(gs.casting.is_some(), "cast bar set");
        assert_eq!(event_kinds(&gs), ["cast_begin"],
            "the agent must be able to learn the cast STARTED from /v1/events, not just tracing");
        // An NPC's cast must not manufacture an event for us (eqoxide#222's class of bug).
        let mut gs2 = GameState::new();
        gs2.player_id = 42;
        super::apply_begin_cast(&mut gs2, &begin_cast_pkt(999, 202, 2500));
        assert!(event_kinds(&gs2).is_empty(), "someone else's cast is not our cast");
    }

    #[test]
    fn completed_cast_publishes_cast_completed_with_the_spell_id() {
        // The server re-enables the spell bar via OP_MemorizeSpell scribing=3 ONLY from the tail of
        // SpellFinished (eqemu:zone/spells.cpp@7ab909ee4:1824) — i.e. the cast landed.
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500));
        super::apply_memorize_spell(&mut gs, &memorize_pkt(3, 202, 3));
        assert!(gs.casting.is_none(), "cast bar cleared on completion");
        assert_eq!(event_kinds(&gs), ["cast_begin", "cast_completed"]);
        let last = gs.last_cast.as_ref().expect("outcome recorded");
        assert_eq!(last.kind, "cast_completed");
        assert_eq!(last.spell_id, 202);
    }

    #[test]
    fn interrupted_cast_publishes_cast_interrupted_and_ignores_other_casters() {
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500));
        // Another caster's interrupt is broadcast to everyone nearby (eqemu:zone/spells.cpp@7ab909ee4:1339): it must
        // neither clear OUR cast bar nor emit an outcome for us.
        super::apply_interrupt_cast(&mut gs, &interrupt_pkt(999, eqoxide_core::game_state::INTERRUPT_SPELL));
        assert!(gs.casting.is_some(), "a passing NPC's interrupt must not clear our cast bar");
        assert_eq!(event_kinds(&gs), ["cast_begin"]);
        // Ours does.
        super::apply_interrupt_cast(&mut gs, &interrupt_pkt(42, eqoxide_core::game_state::INTERRUPT_SPELL));
        assert!(gs.casting.is_none());
        assert_eq!(event_kinds(&gs), ["cast_begin", "cast_interrupted"]);
        let last = gs.last_cast.as_ref().unwrap();
        assert_eq!(last.kind, "cast_interrupted");
        assert_eq!(last.spell_id, 202, "the interrupted spell is named from the in-flight cast");
    }

    #[test]
    fn fizzle_is_distinguishable_from_an_interrupt_and_names_the_spell() {
        // A PLAYER fizzle never sends OP_BeginCast or OP_InterruptCast: CheckFizzle fails inside
        // DoCastSpell (eqemu:zone/spells.cpp@7ab909ee4:318) *before* SendBeginCast (:499). All the client gets is
        // OP_ManaChange (keepcasting=0, naming the spell) + OP_SimpleMessage{SPELL_FIZZLE=173}.
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_mana_change(&mut gs, &mana_change_pkt(90, 202, 0));
        super::apply_simple_message(&mut gs, &simple_msg_pkt(eqoxide_core::game_state::SPELL_FIZZLE));
        assert_eq!(event_kinds(&gs), ["cast_fizzled"],
            "a fizzle must be its own outcome — not silence, and not 'interrupted'");
        let last = gs.last_cast.as_ref().expect("fizzle recorded");
        assert_eq!(last.kind, "cast_fizzled");
        assert_eq!(last.spell_id, 202,
            "OP_ManaChange(keepcasting=0) is the only thing that names a fizzled spell");
    }

    #[test]
    fn cast_start_refusal_is_reported_once_not_double_reported() {
        // Insufficient mana: the server sends OP_SimpleMessage{199} and THEN InterruptSpell() →
        // OP_InterruptCast{439} (eqemu:zone/spells.cpp@7ab909ee4:484-496). The precise reason must win; the trailing
        // generic "interrupted" must not overwrite it with a second, vaguer event.
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500));
        super::apply_simple_message(&mut gs, &simple_msg_pkt(199)); // INSUFFICIENT_MANA
        super::apply_interrupt_cast(&mut gs, &interrupt_pkt(42, eqoxide_core::game_state::INTERRUPT_SPELL));
        assert_eq!(event_kinds(&gs), ["cast_begin", "cast_failed"]);
        assert_eq!(gs.last_cast.as_ref().unwrap().kind, "cast_failed");
    }

    #[test]
    fn a_stale_ended_cast_spell_is_never_pinned_on_a_later_cast() {
        // ended_cast_spell is a one-shot hint consumed by the outcome. If it survived, the NEXT
        // failure would be reported against the PREVIOUS spell — a lie with a plausible spell name.
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_mana_change(&mut gs, &mana_change_pkt(90, 202, 0));
        super::apply_simple_message(&mut gs, &simple_msg_pkt(eqoxide_core::game_state::SPELL_FIZZLE));
        assert_eq!(gs.last_cast.as_ref().unwrap().spell_id, 202);
        // A later refusal the server never attached a spell to → 0 ("we don't know"), NOT 202.
        super::apply_simple_message(&mut gs, &simple_msg_pkt(236)); // SPELL_RECAST
        let last = gs.last_cast.as_ref().unwrap();
        assert_eq!(last.kind, "cast_failed");
        assert_eq!(last.spell_id, 0, "an unknown spell must read as unknown, not as the last one");
    }

    #[test]
    fn the_manachange_trailing_an_interrupt_does_not_re_arm_the_spell_hint() {
        // REGRESSION (PR #364 review). InterruptSpell sends OP_InterruptCast and THEN
        // SendSpellBarEnable → OP_ManaChange (eqemu:zone/spells.cpp@7ab909ee4:1299-1314). That trailing ManaChange
        // used to RE-ARM `ended_cast_spell` *after* finish_cast had consumed it — so the next
        // unnamed failure (a refusal, which sends no OP_BeginCast) was reported against the
        // previous, unrelated spell. The earlier stale-hint test missed this because it never fed
        // the trailing ManaChange.
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500));
        super::apply_interrupt_cast(&mut gs, &interrupt_pkt(42, eqoxide_core::game_state::INTERRUPT_SPELL));
        assert_eq!(gs.last_cast.as_ref().unwrap().kind, "cast_interrupted");
        super::apply_mana_change(&mut gs, &mana_change_pkt(90, 202, 0)); // <-- the trailing one
        assert!(gs.ended_cast_spell.is_none(), "the trailing ManaChange must not re-arm the hint");
        assert!(gs.pending_cast_end.is_none(), "nor arm a phantom unexplained-end");

        // A later, unrelated insufficient-mana refusal: no OP_BeginCast, so nothing names the
        // spell. It must read as UNKNOWN (0), not as the interrupted spell 202.
        super::apply_simple_message(&mut gs, &simple_msg_pkt(199)); // INSUFFICIENT_MANA
        let last = gs.last_cast.as_ref().unwrap();
        assert_eq!(last.kind, "cast_failed");
        assert_eq!(last.spell_id, 0, "must not inherit the previously interrupted spell");
    }

    #[test]
    fn a_cast_the_server_ends_without_explaining_does_not_stick_forever() {
        // REGRESSION (PR #364 review) — BLOCKING. When Mob::SpellFinished returns false (the common
        // case: a beneficial buff that won't stack, eqemu:zone/spells.cpp@7ab909ee4:2590 → :1744-1751),
        // CastedSpellFinished calls StopCasting(), which sends OP_ManaChange{keepcasting=0} and
        // NOTHING else — no memorize, no interrupt, no message. `casting` therefore hung forever
        // and NO outcome event was ever emitted. Publishing `casting` (this PR) would have turned
        // that into a brand-new agent-facing lie.
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500));
        super::apply_mana_change(&mut gs, &mana_change_pkt(90, 202, 0));
        // The cast bar clears at once — ManaChange(keepcasting=0) IS the end of the cast.
        assert!(gs.casting.is_none(), "casting must not survive the server's cast-end signal");
        assert!(gs.pending_cast_end.is_some(), "an unexplained end is pending, not forgotten");
        // Within the grace window we still hope for an explaining packet, so no outcome yet.
        gs.resolve_pending_cast_end();
        assert!(gs.last_cast.is_none());
        // Once it lapses with no explanation, say so out loud rather than stay silent.
        gs.pending_cast_end = Some(std::time::Instant::now() - eqoxide_core::game_state::CAST_END_GRACE);
        gs.resolve_pending_cast_end();
        let last = gs.last_cast.as_ref().expect("an unexplained end is still an outcome");
        assert_eq!(last.kind, "cast_ended_unexplained");
        assert_eq!(last.spell_id, 202, "OP_ManaChange named the spell that ended");
        assert_eq!(event_kinds(&gs), ["cast_begin", "cast_ended_unexplained"]);
    }

    #[test]
    fn an_unbalanced_suppression_cannot_poison_a_later_cast() {
        // REGRESSION (PR #364 re-review) — BLOCKING. `suppress_cast_end` used to be an unbounded,
        // never-reset counter whose correctness rested on a conservation law that is FALSE:
        // "every cast_failed eqstr is followed by exactly one OP_ManaChange{keepcasting=0}".
        //
        // Mob::CastSpell sets send_spellbar_enable = false for an instant item clicky or an AA
        // ((item_slot != -1 && cast_time == 0) || aa_id — eqemu:zone/spells.cpp@7ab909ee4:158-161), so
        // StopCastSpell skips SendSpellBarEnable entirely and NO terminal ManaChange is ever sent.
        // SPELL_TOO_POWERFUL (197) reaches exactly that path, and we expose an item-clicky cast.
        //
        // The stale +1 then ate the terminal ManaChange of a LATER cast — so `casting` hung forever
        // with no outcome event. Permanent, session-wide, and caused by something minutes earlier.
        let mut gs = GameState::new();
        gs.player_id = 42;

        // A refusal whose trailing ManaChange NEVER ARRIVES (instant clicky / AA path).
        super::apply_simple_message(&mut gs, &simple_msg_pkt(197)); // SPELL_TOO_POWERFUL
        assert_eq!(gs.last_cast.as_ref().unwrap().kind, "cast_failed");
        // ...and the server sends nothing further. The suppression is left armed.

        // Now a completely separate cast that the server ends WITHOUT explaining (won't-stack).
        // Its terminal ManaChange must NOT be swallowed by the stale suppression.
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500));
        super::apply_mana_change(&mut gs, &mana_change_pkt(90, 202, 0));
        assert!(gs.casting.is_none(),
            "a stale suppression must not eat this cast's terminal — that hangs `casting` forever");
        assert!(gs.pending_cast_end.is_some(), "the unexplained end must still be tracked");
        gs.pending_cast_end = Some(std::time::Instant::now() - eqoxide_core::game_state::CAST_END_GRACE);
        gs.resolve_pending_cast_end();
        let last = gs.last_cast.as_ref().expect("the later cast still reports an outcome");
        assert_eq!(last.kind, "cast_ended_unexplained");
        assert_eq!(last.spell_id, 202);
    }

    #[test]
    fn zoning_clears_cast_state_so_it_cannot_leak_into_the_new_zone() {
        // A cast cannot survive a zone change: the cast bar, the spawn ids and every packet that
        // would have explained it belong to the zone we just left. Carrying `casting` over reports
        // a cast in flight that can never end; carrying `suppress_cast_end` eats the terminal of
        // the FIRST cast in the new zone. (eqoxide#348 review)
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500));
        super::apply_simple_message(&mut gs, &simple_msg_pkt(197)); // arms suppression
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500)); // cast in flight...
        assert!(gs.casting.is_some());

        gs.begin_zone_in(); // ...and we zone.
        assert!(gs.casting.is_none(), "a cast must not survive a zone change");
        assert!(gs.pending_cast_end.is_none());
        assert!(gs.ended_cast_spell.is_none());
        assert!(!gs.suppress_cast_end, "suppression must not leak into the new zone");

        // The first cast in the new zone behaves normally.
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 200, 1000));
        super::apply_mana_change(&mut gs, &mana_change_pkt(90, 200, 0));
        super::apply_memorize_spell(&mut gs, &memorize_pkt(0, 200, 3));
        assert_eq!(gs.last_cast.as_ref().unwrap().kind, "cast_completed");
    }

    #[test]
    fn every_cast_failed_string_id_has_a_real_server_sender() {
        // Dead ids are not harmless: each one is a latent UNBALANCED arm of suppress_cast_end (it
        // can never be matched by a terminal the server never sends for it). 106 and 237 exist in
        // zone/string_ids.h but nothing in zone/*.cpp sends them, so they were removed.
        use eqoxide_core::game_state::CAST_FAILED_STRING_IDS as IDS;
        assert_eq!(IDS, [197, 199, 214, 236]);
        assert!(!IDS.contains(&106), "SPELL_DOES_NOT_WORK_HERE has no sender in zone/*.cpp");
        assert!(!IDS.contains(&237), "SPELL_RECOVERY has no sender in zone/*.cpp");
    }

    #[test]
    fn an_unexplained_end_is_not_reported_as_a_server_verdict() {
        // The client must never dress its own INFERENCE up as something the server said.
        //
        //   cast_failed             = "the server told us the cast failed"  → knowledge
        //   cast_ended_unexplained  = "the server told us nothing; we inferred it ended" → inference
        //
        // Collapsing them hands the agent a verdict the client does not have. Worse, phrasing the
        // inference in server voice ("Your spell did not take hold") makes our guess
        // indistinguishable from a real server string. Keep the two kinds — and the two VOICES —
        // apart. (eqoxide#348 review)
        let mut gs = GameState::new();
        gs.player_id = 42;

        // (a) The server DID give a verdict: OP_SimpleMessage 199 carries a real eqstr.
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500));
        super::apply_simple_message(&mut gs, &simple_msg_pkt(199)); // INSUFFICIENT_MANA
        let verdict = gs.last_cast.clone().expect("server verdict recorded");
        assert_eq!(verdict.kind, "cast_failed");

        // (b) The server said NOTHING — only its cast-end signal, then silence.
        let mut gs2 = GameState::new();
        gs2.player_id = 42;
        super::apply_begin_cast(&mut gs2, &begin_cast_pkt(42, 202, 2500));
        super::apply_mana_change(&mut gs2, &mana_change_pkt(90, 202, 0));
        gs2.pending_cast_end = Some(std::time::Instant::now() - eqoxide_core::game_state::CAST_END_GRACE);
        gs2.resolve_pending_cast_end();
        let inferred = gs2.last_cast.clone().expect("unexplained end recorded");

        assert_ne!(inferred.kind, verdict.kind,
            "an inference must not be reported under the same kind as a server verdict — an agent \
             has to be able to branch on 'the server said it failed' vs 'we don't know why it ended'");
        assert_eq!(inferred.kind, "cast_ended_unexplained");
        // And it must not be written in the server's voice. The real EQ fizzle/no-hold strings are
        // second-person imperatives ("Your spell ..."); our inference must announce itself as ours.
        assert!(inferred.text.contains("no outcome reported by the server"),
            "the text must say the server reported nothing, not fabricate a server line: {}",
            inferred.text);
        assert!(!inferred.text.starts_with("Your spell"),
            "must not imitate a server string: {}", inferred.text);
    }

    #[test]
    fn an_explaining_packet_inside_the_grace_window_wins_over_the_unexplained_end() {
        // The deferral must not fire for a NORMAL completion: SpellFinished sends
        // SendSpellBarEnable (ManaChange) at eqemu:zone/spells.cpp@7ab909ee4:1817 and MemorizeSpell(3) at :1824 —
        // ManaChange arrives FIRST. The memorize that follows must refine the pending end into
        // "completed", not race it into a bogus "did not take hold".
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 202, 2500));
        super::apply_mana_change(&mut gs, &mana_change_pkt(90, 202, 0));
        super::apply_memorize_spell(&mut gs, &memorize_pkt(0, 202, 3));
        assert!(gs.pending_cast_end.is_none(), "the memorize consumed the pending end");
        gs.resolve_pending_cast_end(); // must be a no-op now
        assert_eq!(event_kinds(&gs), ["cast_begin", "cast_completed"]);
    }

    #[test]
    fn a_castbar_cooldown_reset_burst_does_not_invent_cast_outcomes() {
        // Client::ResetAllCastbarCooldowns (eqemu:zone/spells.cpp@7ab909ee4:7246, callable from Lua quest scripts)
        // fires SendSpellBarEnable — i.e. OP_ManaChange{keepcasting=0} — for EVERY memorized gem
        // while the player is not casting at all. Arming the terminal on those would emit a burst
        // of phantom cast_failed events.
        let mut gs = GameState::new();
        gs.player_id = 42;
        for spell in [202u32, 203, 204] {
            super::apply_mana_change(&mut gs, &mana_change_pkt(300, spell, 0));
        }
        gs.pending_cast_end = gs.pending_cast_end.map(|_| std::time::Instant::now() - eqoxide_core::game_state::CAST_END_GRACE);
        gs.resolve_pending_cast_end();
        assert!(gs.last_cast.is_none(), "no cast was in flight — inventing an outcome is a lie");
        assert!(event_kinds(&gs).is_empty());
    }

    #[test]
    fn spellbar_unlock_sentinel_is_not_a_completed_cast_but_spell_700_still_is() {
        // SPELLBAR_UNLOCK is 0x2bc = 700, which is ALSO a legal spell id. Rejecting the value
        // outright would silently swallow a real completion of spell 700 (a lie by omission);
        // accepting it outright would invent a completed cast out of a bar command.
        let mut gs = GameState::new();
        gs.player_id = 42;
        // Not casting → 700 is the bar-command sentinel: clears the bar, reports no outcome.
        super::apply_memorize_spell(&mut gs, &memorize_pkt(0, 700, 3));
        assert!(gs.last_cast.is_none() && event_kinds(&gs).is_empty());
        // Actually casting spell 700 → the same packet IS the completion of that cast.
        super::apply_begin_cast(&mut gs, &begin_cast_pkt(42, 700, 1000));
        super::apply_memorize_spell(&mut gs, &memorize_pkt(0, 700, 3));
        assert_eq!(event_kinds(&gs), ["cast_begin", "cast_completed"]);
        assert_eq!(gs.last_cast.as_ref().unwrap().spell_id, 700);
    }

    #[test]
    fn a_stale_spell_hint_expires_rather_than_mis_naming_a_later_failure() {
        // The suppression counter only cancels the ManaChange that TRAILS an outcome we reported.
        // A cooldown-reset burst emits ManaChange(keepcasting=0) with no outcome at all, leaving a
        // hint armed indefinitely. A refusal minutes later carries no spell id of its own, so an
        // un-expiring hint would name it after whatever that burst last mentioned. 0 (unknown) is
        // the only honest answer.
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_mana_change(&mut gs, &mana_change_pkt(300, 202, 0)); // cooldown-reset burst
        // Age the hint past its freshness window.
        gs.ended_cast_spell = gs.ended_cast_spell
            .map(|(id, _)| (id, std::time::Instant::now() - eqoxide_core::game_state::CAST_HINT_FRESH));
        super::apply_simple_message(&mut gs, &simple_msg_pkt(236)); // SPELL_RECAST, names no spell
        let last = gs.last_cast.as_ref().unwrap();
        assert_eq!(last.kind, "cast_failed");
        assert_eq!(last.spell_id, 0, "a stale hint must expire, not become a plausible-looking lie");
    }

    #[test]
    fn parse_interrupt_cast_reads_spawnid_and_messageid() {
        assert_eq!(super::parse_interrupt_cast(&interrupt_pkt(42, 173)), Some((42, 173)));
        assert_eq!(super::parse_interrupt_cast(&[0u8; 4]), None); // 4 bytes: messageid is missing
    }

    #[test]
    fn parse_mana_change_reads_spell_and_keepcasting() {
        assert_eq!(super::parse_mana_change(&mana_change_pkt(120, 202, 0)), Some((120, Some(0), Some(202), Some(0))));
        // A short (mana-only, <8 bytes) packet still yields the mana update rather than being dropped.
        assert_eq!(super::parse_mana_change(&120u32.to_le_bytes()), Some((120, None, None, None)));
    }

    #[test]
    fn parse_mana_change_reads_stamina_1127() {
        let mut b = mana_change_pkt(120, 202, 0);
        b[4..8].copy_from_slice(&75u32.to_le_bytes()); // stamina @4
        assert_eq!(super::parse_mana_change(&b), Some((120, Some(75), Some(202), Some(0))));
        // Exactly 8 bytes (mana + stamina, no spell/keepcasting) still yields the stamina.
        assert_eq!(super::parse_mana_change(&b[0..8]), Some((120, Some(75), None, None)));
    }

    #[test]
    fn apply_mana_change_updates_endurance_from_stamina_1127() {
        let mut gs = GameState::new();
        gs.player_id = 42;
        let mut b = mana_change_pkt(300, 202, 1); // keepcasting=1: routine regen tick, not cast-end
        b[4..8].copy_from_slice(&65u32.to_le_bytes());
        super::apply_mana_change(&mut gs, &b);
        assert_eq!(gs.cur_mana, 300);
        assert_eq!(gs.cur_endurance, 65);
        assert_eq!(gs.max_endurance, 65, "no confirmed max yet — seeds high-water-mark");
    }

    #[test]
    fn apply_mana_change_stamina_never_lowers_a_confirmed_endurance_max_1127() {
        let mut gs = GameState::new();
        gs.player_id = 42;
        gs.set_endurance(200, 400); // authoritative OP_EnduranceUpdate already seen
        let mut b = mana_change_pkt(300, 202, 1);
        b[4..8].copy_from_slice(&150u32.to_le_bytes());
        super::apply_mana_change(&mut gs, &b);
        assert_eq!(gs.cur_endurance, 150);
        assert_eq!(gs.max_endurance, 400, "stamina trickle must not clobber a confirmed max");
    }

    fn endurance_update_pkt(cur_end: u32, max_end: u32, spawn_id: u16) -> Vec<u8> {
        let mut b = vec![0u8; 10];
        b[0..4].copy_from_slice(&cur_end.to_le_bytes());
        b[4..8].copy_from_slice(&max_end.to_le_bytes());
        b[8..10].copy_from_slice(&spawn_id.to_le_bytes());
        b
    }

    #[test]
    fn parse_endurance_update_reads_cur_max_spawn_1127() {
        assert_eq!(super::parse_endurance_update(&endurance_update_pkt(80, 200, 42)), Some((80, 200, 42)));
        assert_eq!(super::parse_endurance_update(&[0u8; 9]), None, "9 bytes: spawn_id is incomplete");
    }

    #[test]
    fn apply_endurance_update_sets_authoritative_cur_and_max_1127() {
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_endurance_update(&mut gs, &endurance_update_pkt(80, 200, 42));
        assert_eq!(gs.cur_endurance, 80);
        assert_eq!(gs.max_endurance, 200);
        assert!(gs.endurance_confirmed);
        assert!((gs.endurance_pct - 40.0).abs() < 1e-4);
    }

    #[test]
    fn apply_endurance_update_ignores_a_mismatched_spawn_id_1127() {
        // OP_EnduranceUpdate is self-only in practice (SendEnduranceUpdate always names the
        // owning client's own spawn id) — this guards against ever misapplying another
        // entity's value to the player's own endurance if that assumption is ever wrong.
        let mut gs = GameState::new();
        gs.player_id = 42;
        super::apply_endurance_update(&mut gs, &endurance_update_pkt(80, 200, 99));
        assert!(!gs.endurance_confirmed);
        assert_eq!(gs.cur_endurance, 0);
    }

    /// The #136 sentinel drop, on a payload with **no count header** (three bare entries, 96
    /// octets). That is deliberate and still the headerless path after #1094: with no count, every
    /// whole entry is read and the sentinel filter is the only thing removing any of them.
    #[test]
    fn zone_points_drop_sentinel_entries() {
        use super::apply_zone_points;
        use crate::protocol::SIZE_ZONE_POINT_ENTRY;
        // Build one 32-byte RoF2 ZonePoint_Entry: iterator@0, y@4, x@8, z@12, heading@16,
        // zoneid(u16)@20, zoneinstance@22, then two trailing u32s.
        let entry = |iter: u32, y: f32, x: f32, z: f32, zoneid: u16| -> Vec<u8> {
            let mut b = vec![0u8; SIZE_ZONE_POINT_ENTRY];
            b[0..4].copy_from_slice(&iter.to_le_bytes());
            b[4..8].copy_from_slice(&y.to_le_bytes());
            b[8..12].copy_from_slice(&x.to_le_bytes());
            b[12..16].copy_from_slice(&z.to_le_bytes());
            b[16..20].copy_from_slice(&0f32.to_le_bytes());
            b[20..22].copy_from_slice(&zoneid.to_le_bytes());
            b
        };
        let mut payload = Vec::new();
        payload.extend(entry(0, 200.0, 100.0, -7.0, 2));       // real qeynos2 line
        payload.extend(entry(1, -350.0, 999999.0, 0.0, 2));    // sentinel garbage (x=999999)
        payload.extend(entry(2, 1395.0, 734.5, 4.0, 2));       // another real line

        let mut gs = GameState::new();
        apply_zone_points(&mut gs, &payload);
        assert_eq!(gs.world.zone_points.len(), 2, "the sentinel (x=999999) entry must be dropped");
        assert!(gs.world.zone_points.iter().all(|zp| zp.server_x.abs() < 900_000.0),
            "no sentinel coordinate survives");
        assert!(gs.world.zone_points.iter().any(|zp| (zp.server_x - 100.0).abs() < 0.5), "kept the real lines");
    }

    /// One 32-octet RoF2 `ZonePoint_Entry`, laid out from `common/patches/rof2_structs.h`:
    /// iterator@0, y@4, x@8, z@12, heading@16, zoneid(u16)@20, zoneinstance(u16)@22, then two
    /// trailing u32s. Zero-filled elsewhere.
    fn zp_entry(iter: u32, y: f32, x: f32, z: f32, zoneid: u16) -> Vec<u8> {
        use crate::protocol::SIZE_ZONE_POINT_ENTRY;
        let mut b = vec![0u8; SIZE_ZONE_POINT_ENTRY];
        b[0..4].copy_from_slice(&iter.to_le_bytes());
        b[4..8].copy_from_slice(&y.to_le_bytes());
        b[8..12].copy_from_slice(&x.to_le_bytes());
        b[12..16].copy_from_slice(&z.to_le_bytes());
        b[16..20].copy_from_slice(&0f32.to_le_bytes());
        b[20..22].copy_from_slice(&zoneid.to_le_bytes());
        b
    }

    /// The `OP_SendZonepoints` envelope: `uint32 count` then the entries as given.
    ///
    /// `count` is passed SEPARATELY from the entry list on purpose — that disagreement is the whole
    /// defect. EQEmu sizes the packet for `count + 1` entries and fills `count`
    /// (`eqemu:zone/client.cpp@5dc093fe5:6956`/`:6959`; RoF2 `eqemu:common/patches/rof2.cpp@5dc093fe5:3630`/`:3632`/`:3633`), so the
    /// honest fixture is one where the list is longer than the count.
    fn zp_packet(count: u32, entries: &[Vec<u8>]) -> Vec<u8> {
        let mut p = count.to_le_bytes().to_vec();
        for e in entries { p.extend_from_slice(e); }
        p
    }

    /// An all-zero terminator entry — what `ALLOC_VAR_ENCODE`'s memset
    /// (`eqemu:common/patches/ss_define.h@7ab909ee4:57`) leaves in the `count + 1`-th slot.
    fn zp_terminator() -> Vec<u8> {
        vec![0u8; crate::protocol::SIZE_ZONE_POINT_ENTRY]
    }

    /// **#1094.** The loop must stop at the advertised `count`, not at the end of the payload, so
    /// EQEmu's deliberate trailing entry is never published as a zone entrance.
    ///
    /// This payload is constructed from the EQEmu struct definitions, not captured from a server:
    /// it proves what this parser does with that shape, not that the server emits it.
    #[test]
    fn zone_points_stop_at_the_advertised_count_so_the_terminator_is_not_published_1094() {
        use super::apply_zone_points;
        use crate::protocol::SIZE_ZONE_POINT_ENTRY;
        let payload = zp_packet(2, &[
            zp_entry(0, 200.0, 100.0, -7.0, 2),
            zp_entry(1, 1395.0, 734.5, 4.0, 2),
            zp_terminator(),
        ]);
        assert_eq!(payload.len(), 4 + 3 * SIZE_ZONE_POINT_ENTRY,
            "the wire shape is 4 + 32 * (count + 1)");
        let mut gs = GameState::new();
        apply_zone_points(&mut gs, &payload);
        assert_eq!(gs.world.zone_points.len(), 2,
            "the loop is bounded by `count`, not by the payload length: {:?}", gs.world.zone_points);
        assert!(!gs.world.zone_points.iter().any(|zp| zp.zone_id == 0),
            "the all-zero terminator must never be published as an entrance into zone 0");
        assert!(!gs.world.zone_points.iter()
            .any(|zp| zp.server_x == 0.0 && zp.server_y == 0.0 && zp.server_z == 0.0),
            "and no phantom entrance sits at the map origin");
    }

    /// **#1094, the sharpest case.** A zone with no zone lines at all: `count = 0`, one terminator
    /// on the wire. The roster must be EMPTY. Before the count bound this published exactly one
    /// phantom entrance at `[0,0,0]` into zone 0.
    #[test]
    fn a_zone_with_zero_zone_points_publishes_an_empty_roster_1094() {
        use super::apply_zone_points;
        use crate::protocol::SIZE_ZONE_POINT_ENTRY;
        let payload = zp_packet(0, &[zp_terminator()]);
        assert_eq!(payload.len(), 4 + SIZE_ZONE_POINT_ENTRY, "count=0 still ships one entry");
        let mut gs = GameState::new();
        apply_zone_points(&mut gs, &payload);
        assert!(gs.world.zone_points.is_empty(),
            "count=0 means no zone points, not one at the origin: {:?}", gs.world.zone_points);
    }

    /// **The two filters are separate and they compose.** `count` bounds WHICH entries are read;
    /// the `999999` sentinel (#136) then drops one of the entries that were read. So the published
    /// length here is `count - 1`, which is why nothing in this tree may assert
    /// `zone_points.len() == count`.
    #[test]
    fn the_136_sentinel_still_drops_inside_the_counted_range_so_len_is_below_count_1094() {
        use super::apply_zone_points;
        let payload = zp_packet(3, &[
            zp_entry(0, 200.0, 100.0, -7.0, 2),
            zp_entry(1, -350.0, 999_999.0, 0.0, 2), // sentinel, INSIDE the counted range
            zp_entry(2, 1395.0, 734.5, 4.0, 2),
            zp_terminator(),
        ]);
        let mut gs = GameState::new();
        apply_zone_points(&mut gs, &payload);
        assert_eq!(gs.world.zone_points.len(), 2,
            "3 counted minus 1 sentinel = 2 — the published length is NOT `count`");
        assert!(gs.world.zone_points.iter().all(|zp| zp.server_x.abs() < 900_000.0),
            "the #136 sentinel filter is untouched");
        assert!(!gs.world.zone_points.iter().any(|zp| zp.zone_id == 0),
            "and the terminator is still excluded by the count bound");
    }

    /// **A legitimate all-zero row survives.** #150 recorded a live Nektulos list carrying real
    /// all-zero rows from the server's own table, so the terminator must be excluded by its INDEX
    /// and never by its value. Here an all-zero entry sits INSIDE the counted range and must be
    /// published; only the one past `count` is dropped. A `(0,0,0)` coordinate filter fails this.
    #[test]
    fn an_all_zero_entry_inside_the_count_is_kept_the_terminator_is_index_not_value_1094() {
        use super::apply_zone_points;
        let payload = zp_packet(2, &[
            zp_entry(0, 0.0, 0.0, 0.0, 0),          // a REAL all-zero row (#150)
            zp_entry(1, 1395.0, 734.5, 4.0, 2),
            zp_terminator(),
        ]);
        let mut gs = GameState::new();
        apply_zone_points(&mut gs, &payload);
        assert_eq!(gs.world.zone_points.len(), 2,
            "the counted all-zero row is real data and must survive: {:?}", gs.world.zone_points);
        assert!(gs.world.zone_points.iter()
            .any(|zp| zp.server_x == 0.0 && zp.server_y == 0.0 && zp.server_z == 0.0),
            "a coordinate filter would have dropped this legitimate row (#150)");
    }

    /// **Header absent — the documented fallback.** A bare array carries no count, so every whole
    /// entry is read and a terminator cannot be recognised. The two shapes never collide:
    /// `32 * N` is never `4 + 32 * M`.
    #[test]
    fn a_headerless_payload_falls_back_to_length_bounded_parsing_1094() {
        use super::apply_zone_points;
        use crate::protocol::SIZE_ZONE_POINT_ENTRY;
        let payload: Vec<u8> = [
            zp_entry(0, 200.0, 100.0, -7.0, 2),
            zp_entry(1, 1395.0, 734.5, 4.0, 2),
        ].concat();
        assert!(payload.len().is_multiple_of(SIZE_ZONE_POINT_ENTRY));
        assert!(!(payload.len() - 4).is_multiple_of(SIZE_ZONE_POINT_ENTRY),
            "a bare array must never be mistaken for a headed payload");
        let mut gs = GameState::new();
        apply_zone_points(&mut gs, &payload);
        assert_eq!(gs.world.zone_points.len(), 2,
            "with no count there is nothing to stop earlier than the payload end");
    }

    /// **A count larger than the payload is clamped, not trusted.** A truncated or malformed packet
    /// must not drive the loop past the buffer.
    #[test]
    fn an_over_advertised_count_is_clamped_to_the_entries_present_1094() {
        use super::apply_zone_points;
        let payload = zp_packet(99, &[zp_entry(0, 200.0, 100.0, -7.0, 2)]);
        let mut gs = GameState::new();
        apply_zone_points(&mut gs, &payload);
        assert_eq!(gs.world.zone_points.len(), 1,
            "read what is actually there — and do not panic doing it");
    }

    #[test]
    fn spawn_door_parses_one_record() {
        use super::apply_spawn_doors;
        let mut rec = [0u8; 100];                  // RoF2 Door_Struct is 100 bytes
        rec[..5].copy_from_slice(b"DOOR1");        // name @0
        rec[32..36].copy_from_slice(&20.0f32.to_le_bytes()); // yPos(north) @32
        rec[36..40].copy_from_slice(&10.0f32.to_le_bytes()); // xPos(east)  @36
        rec[40..44].copy_from_slice(&5.0f32.to_le_bytes());  // zPos @40
        rec[44..48].copy_from_slice(&128.0f32.to_le_bytes());// heading @44
        rec[48..52].copy_from_slice(&0u32.to_le_bytes());    // incline @48
        rec[52..54].copy_from_slice(&100u16.to_le_bytes());  // size @52
        rec[60] = 7;   // door_id @60
        rec[61] = 5;   // opentype @61
        rec[62] = 0;   // state_at_spawn @62 (closed)
        rec[63] = 0;   // invert_state @63
        rec[64..68].copy_from_slice(&0u32.to_le_bytes());    // door_param @64

        let mut gs = GameState::new();
        apply_spawn_doors(&mut gs, &rec);

        let d = gs.world.doors.get(&7).expect("door 7 present");
        assert_eq!(d.name, "DOOR1");
        assert_eq!(d.x, 10.0);   // east  <- xPos
        assert_eq!(d.y, 20.0);   // north <- yPos
        assert_eq!(d.z, 5.0);
        assert_eq!(d.heading, 128.0);
        assert_eq!(d.opentype, 5);
        assert!(!d.is_open);
        assert!(!d.invert_state);
    }

    #[test]
    fn spawn_door_parses_multiple_records_without_drift() {
        // RoF2 sends 100-byte Door_Struct records (the server's 80-byte struct is ENCODE-
        // expanded to 100 for the client). Parsing with the wrong stride drifts each record
        // after the first, so the 2nd+ doors decode garbage/empty names. Two records guard it.
        use super::apply_spawn_doors;
        const REC: usize = 100;
        let build = |name: &[u8], door_id: u8| -> [u8; REC] {
            let mut r = [0u8; REC];
            r[..name.len()].copy_from_slice(name); // name @0
            r[60] = door_id;                        // door_id @60
            r[61] = 5;                              // opentype @61
            r
        };
        let mut p = Vec::new();
        p.extend_from_slice(&build(b"DOORONE", 7));
        p.extend_from_slice(&build(b"DOORTWO", 9));

        let mut gs = GameState::new();
        apply_spawn_doors(&mut gs, &p);

        assert_eq!(gs.world.doors.get(&7).expect("door 7 present").name, "DOORONE");
        assert_eq!(gs.world.doors.get(&9).expect("door 9 present").name, "DOORTWO");
        assert_eq!(gs.world.doors.len(), 2, "exactly two doors, no phantom drifted records");
    }

    /// #347: each echo that identifies a queued action records the ack that settles it.
    #[test]
    fn server_echoes_record_the_ack_that_settles_the_request_347() {
        use super::{apply_group_acknowledge, apply_move_door, apply_memorize_spell, apply_money_on_corpse};
        use eqoxide_core::game_state::ServerAck;
        let mut gs = GameState::new();
        apply_group_acknowledge(&mut gs, &[0; 4]);
        apply_move_door(&mut gs, &[7, 0x02]);
        apply_memorize_spell(&mut gs, &memorize_pkt(2, 202, 1));
        apply_memorize_spell(&mut gs, &memorize_pkt(3, 0, 2));
        apply_memorize_spell(&mut gs, &memorize_pkt(99, 202, 1)); // out-of-range gem: no effect, no ack
        gs.loot_session_active = true;
        gs.loot_current_corpse = Some(42);
        apply_money_on_corpse(&mut gs, &money_on_corpse_payload(1, 0, 0, 0, 0));
        assert_eq!(gs.server_acks, vec![
            ServerAck::GroupJoined,
            ServerAck::DoorMoved { door_id: 7 },
            ServerAck::SpellMemorized { slot: 2 },
            ServerAck::SpellUnmemorized { slot: 3 },
            ServerAck::LootOpened { corpse_id: 42 },
        ]);

        let mut gs = GameState::new();
        gs.loot_session_active = true;
        gs.loot_current_corpse = Some(42);
        apply_money_on_corpse(&mut gs, &money_on_corpse_payload(5, 0, 0, 0, 0));
        assert_eq!(gs.server_acks, vec![ServerAck::LootRefused { corpse_id: 42, reason: "too far away" }]);

        let mut gs = GameState::new();
        apply_money_on_corpse(&mut gs, &money_on_corpse_payload(1, 0, 0, 0, 0)); // no session: stale
        assert!(gs.server_acks.is_empty(), "a stale ack must not settle anything");
    }

    fn door_of(id: u8, opentype: u8, invert_state: bool, is_open: bool) -> eqoxide_core::game_state::Door {
        eqoxide_core::game_state::Door {
            door_id: id, name: "D".into(), x: 0.0, y: 0.0, z: 0.0, heading: 0.0, incline: 0, size: 100,
            opentype, door_param: 90, invert_state, is_open,
        }
    }

    /// The moved state of a lift is `is_open != invert_state`, and only that state schedules the
    /// return to rest, whichever way the lift is inverted.
    #[test]
    fn an_inverted_lift_takes_the_action_unchanged() {
        use super::apply_move_door;
        let mut gs = GameState::new();
        gs.upsert_door(door_of(1, 59, true, true)); // at rest: open, because inverted
        apply_move_door(&mut gs, &[1, 0x03]); // the server sends 3 for the click that lowers it
        assert!(!gs.world.doors[&1].is_open, "moved");
        assert!(gs.world.lift_revert_at.contains_key(&1), "a moved lift is scheduled to return");
        apply_move_door(&mut gs, &[1, 0x02]);
        assert!(gs.world.doors[&1].is_open, "back at rest");
        assert!(gs.world.lift_revert_at.is_empty());
    }

    #[test]
    fn a_non_inverted_lift_takes_the_action_unchanged() {
        use super::apply_move_door;
        let mut gs = GameState::new();
        gs.upsert_door(door_of(1, 59, false, false)); // at rest: closed
        apply_move_door(&mut gs, &[1, 0x03]);
        assert!(!gs.world.doors[&1].is_open, "action 3 leaves a lift at rest where it already is");
        assert!(gs.world.lift_revert_at.is_empty(), "nothing moved, so nothing returns");
        apply_move_door(&mut gs, &[1, 0x02]); // the server sends 2 for the click that raises it
        assert!(gs.world.doors[&1].is_open, "moved");
        assert!(gs.world.lift_revert_at.contains_key(&1));
        apply_move_door(&mut gs, &[1, 0x03]);
        assert!(!gs.world.doors[&1].is_open, "back at rest");
        assert!(gs.world.lift_revert_at.is_empty());
    }

    #[test]
    fn a_door_that_is_not_a_lift_keeps_the_invert_xor() {
        use super::apply_move_door;
        let mut gs = GameState::new();
        gs.upsert_door(door_of(1, 5, false, false));
        apply_move_door(&mut gs, &[1, 0x02]);
        assert!(gs.world.doors[&1].is_open);
        apply_move_door(&mut gs, &[1, 0x03]);
        assert!(!gs.world.doors[&1].is_open);
        // inverted: action 0x02 means close, 0x03 means open
        gs.upsert_door(door_of(2, 5, true, true));
        apply_move_door(&mut gs, &[2, 0x02]);
        assert!(!gs.world.doors[&2].is_open);
        apply_move_door(&mut gs, &[2, 0x03]);
        assert!(gs.world.doors[&2].is_open);
    }

    // ── Phase 2b: OP_ZoneEntry registers spawns + PlayerProfile identity ─────

    /// Reuse the NPC spawn buffer builder from protocol.rs tests via the public
    /// parse_rof2_spawn + register_spawn pipeline. This is the canonical RoF2 test:
    /// each OP_ZoneEntry carries one Spawn_Struct, and every such packet must land
    /// in gs.world.entities (or update the player, if name matches).
    #[test]
    fn zone_entry_registers_npc_spawn() {
        use crate::protocol::parse_rof2_spawn;
        use super::apply_zone_entry;

        // Build a minimal NPC spawn buffer (same as protocol.rs helper).
        fn build_npc_buf(name: &str, id: u32, x: f32, y: f32, z: f32) -> Vec<u8> {
            let mut b = Vec::new();
            b.extend_from_slice(name.as_bytes()); b.push(0);
            b.extend_from_slice(&id.to_le_bytes());
            b.push(10); // level
            b.extend_from_slice(&5.0f32.to_le_bytes()); // bounding
            b.push(1); // NPC=1
            b.extend_from_slice(&0u32.to_le_bytes()); // bitfields
            b.push(0); // OtherData
            b.extend_from_slice(&0.0f32.to_le_bytes()); // unk3
            b.extend_from_slice(&0.0f32.to_le_bytes()); // unk4
            b.push(1); b.extend_from_slice(&1u32.to_le_bytes()); // props_count=1, bodytype=1
            b.push(100); // curHp
            b.extend_from_slice(&[0u8; 6]); // hair..beard
            b.extend_from_slice(&[0u8; 12]); // drakkin
            b.extend_from_slice(&[0, 0, 0, 0]); // equip_chest2..helm
            b.extend_from_slice(&6.0f32.to_le_bytes()); // size
            b.push(0); // face
            b.extend_from_slice(&0.35f32.to_le_bytes()); // walkspeed
            b.extend_from_slice(&0.7f32.to_le_bytes());  // runspeed
            b.extend_from_slice(&54u32.to_le_bytes()); // race=54 (gnoll — non-playable, >12)
            b.push(0); b.extend_from_slice(&[0u8; 12]); // holding, deity, guild, rank
            b.extend_from_slice(&[1, 0, 100, 0, 0]); // class_, pvp, StandState, light, fly
            b.push(0); // lastName\0
            b.extend_from_slice(&[0u8; 6]); // aatitle, guild_show, TempPet
            b.extend_from_slice(&0u32.to_le_bytes()); // petOwnerId
            b.push(0); // FindBits
            b.extend_from_slice(&64u32.to_le_bytes()); // PlayerState
            b.extend_from_slice(&[0u8; 20]); // NpcTintIndex..unk (5×u32)
            // Non-playable equipment block (60 bytes): 5×u32 zeros, Primary.Material, 4×u32, Secondary.Material, 4×u32
            b.extend_from_slice(&[0u8; 60]);
            // Position (20 bytes): encode x/y/z at correct bit positions
            let yp = enc_eq19(y);
            let xp = enc_eq19(x);
            let zp = enc_eq19(z);
            b.extend_from_slice(&(yp << 12).to_le_bytes()); // word0: y
            b.extend_from_slice(&0u32.to_le_bytes());        // word1: deltas
            b.extend_from_slice(&xp.to_le_bytes());          // word2: x
            b.extend_from_slice(&(zp << 10).to_le_bytes());  // word3: z
            b.extend_from_slice(&100u32.to_le_bytes());       // word4: animation=100
            b.extend_from_slice(&[0u8; 8]); // unknown20
            b.push(0); // IsMercenary
            b.extend_from_slice(b"0000000000000000\0"); // RealEstateItemGuid (17B)
            b.extend_from_slice(&0xffffffffu32.to_le_bytes()); // RealEstateID
            b.extend_from_slice(&0xffffffffu32.to_le_bytes()); // RealEstateItemID
            b.extend_from_slice(&[0u8; 29]); // padding
            b
        }

        let buf = build_npc_buf("a_gnoll", 77, 150.0, -100.0, 5.0);

        // 1. parse_rof2_spawn extracts sane values
        let (info, consumed) = parse_rof2_spawn(&buf).expect("parse must succeed");
        assert_eq!(consumed, buf.len());
        assert_eq!(info.name, "a_gnoll");
        assert_eq!(info.spawn_id, 77);
        assert!((info.x - 150.0).abs() < 0.2, "x={}", info.x);
        assert!((info.y - (-100.0)).abs() < 0.2, "y={}", info.y);
        assert!((info.z - 5.0).abs() < 0.2, "z={}", info.z);

        assert_eq!(info.walkspeed, 0.35);

        // 2. apply_zone_entry routes it to register_spawn → appears in entities
        let mut gs = GameState::new();
        gs.player_name = "Someone_Else".into(); // make sure it's not mistaken for player
        apply_zone_entry(&mut gs, &buf);
        let e = gs.world.entities.get(&77).expect("NPC must be in entities after OP_ZoneEntry");
        assert_eq!(e.name, "a_gnoll");
        assert!((e.x - 150.0).abs() < 0.2);
        assert!((e.y - (-100.0)).abs() < 0.2);
    }

    /// Build a minimal valid RoF2 NPC spawn record (non-playable race → 60-byte equipment block).
    /// Shared by the #407 roster-completeness / honesty tests below.
    fn build_npc_record(name: &str, id: u32, x: f32, y: f32, z: f32) -> Vec<u8> {
        build_npc_record_with_tint(name, id, x, y, z, 0)
    }

    /// Same as [`build_npc_record`] but with a settable `NpcTintIndex` (eqoxide#857) — used to prove
    /// the field decodes off the wire regardless of the non-playable equipment branch that follows it.
    fn build_npc_record_with_tint(name: &str, id: u32, x: f32, y: f32, z: f32, npc_tint: u32) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(name.as_bytes()); b.push(0);
        b.extend_from_slice(&id.to_le_bytes());
        b.push(10); // level
        b.extend_from_slice(&5.0f32.to_le_bytes()); // bounding
        b.push(1); // NPC=1
        b.extend_from_slice(&0u32.to_le_bytes()); // bitfields
        b.push(0); // OtherData (no title/suffix)
        b.extend_from_slice(&0.0f32.to_le_bytes()); // unk3
        b.extend_from_slice(&0.0f32.to_le_bytes()); // unk4
        b.push(1); b.extend_from_slice(&1u32.to_le_bytes()); // props_count=1, bodytype=1
        b.push(100); // curHp
        b.extend_from_slice(&[0u8; 6]); // hair..beard
        b.extend_from_slice(&[0u8; 12]); // drakkin
        b.extend_from_slice(&[0, 0, 0, 0]); // equip_chest2..helm
        b.extend_from_slice(&6.0f32.to_le_bytes()); // size
        b.push(0); // face
        b.extend_from_slice(&0.35f32.to_le_bytes()); // walkspeed
        b.extend_from_slice(&0.7f32.to_le_bytes());  // runspeed
        b.extend_from_slice(&54u32.to_le_bytes()); // race=54 (gnoll — non-playable, >12)
        b.push(0); b.extend_from_slice(&[0u8; 12]); // holding, deity, guild, rank
        b.extend_from_slice(&[1, 0, 100, 0, 0]); // class_, pvp, StandState, light, fly
        b.push(0); // lastName\0
        b.extend_from_slice(&[0u8; 6]); // aatitle, guild_show, TempPet
        b.extend_from_slice(&0u32.to_le_bytes()); // petOwnerId
        b.push(0); // FindBits
        b.extend_from_slice(&64u32.to_le_bytes()); // PlayerState
        b.extend_from_slice(&npc_tint.to_le_bytes()); // NpcTintIndex (eqoxide#857)
        b.extend_from_slice(&[0u8; 16]); // PrimaryTintIndex..unk (4×u32)
        b.extend_from_slice(&[0u8; 60]); // non-playable equipment block
        let (yp, xp, zp) = (enc_eq19(y), enc_eq19(x), enc_eq19(z));
        b.extend_from_slice(&(yp << 12).to_le_bytes()); // word0: y
        b.extend_from_slice(&0u32.to_le_bytes());        // word1: deltas
        b.extend_from_slice(&xp.to_le_bytes());          // word2: x
        b.extend_from_slice(&(zp << 10).to_le_bytes());  // word3: z
        b.extend_from_slice(&100u32.to_le_bytes());       // word4: animation=100
        b.extend_from_slice(&[0u8; 8]); // unknown20
        b.push(0); // IsMercenary
        b.extend_from_slice(b"0000000000000000\0"); // RealEstateItemGuid (17B)
        b.extend_from_slice(&0xffffffffu32.to_le_bytes()); // RealEstateID
        b.extend_from_slice(&0xffffffffu32.to_le_bytes()); // RealEstateItemID
        b.extend_from_slice(&[0u8; 29]); // padding
        b
    }

    /// Build a RoF2 NPC spawn whose `race` selects the PLAYABLE (216-byte) equipment branch:
    /// 9×u32 tint (36B) + 9×Texture_Struct (20B each = 180B). Named races (guards, "Menkes Tabolet"
    /// race 7, etc.) that are classic playable races (≤12) take THIS branch on the wire even as NPCs
    /// — the branch the eq-client-expert flagged for #407. `mat0`/`mat8` seed slot 0 / slot 8 Material.
    fn build_playable_npc_record(name: &str, id: u32, race: u32, mat0: u32, mat8: u32) -> Vec<u8> {
        build_playable_npc_record_with_tint(name, id, race, mat0, mat8, 0)
    }

    /// Same as [`build_playable_npc_record`] but with a settable `NpcTintIndex` (eqoxide#857) — used
    /// to prove the field decodes off the wire regardless of the PLAYABLE (216-byte) equipment branch
    /// that follows it, i.e. that the race gate at eqemu:common/patches/rof2.cpp@5dc093fe5:4849 does not also gate this field.
    fn build_playable_npc_record_with_tint(name: &str, id: u32, race: u32, mat0: u32, mat8: u32,
                                            npc_tint: u32) -> Vec<u8> {
        assert!(race <= 12 || matches!(race, 128 | 130 | 330 | 522), "must be a playable race");
        let mut b = Vec::new();
        b.extend_from_slice(name.as_bytes()); b.push(0);
        b.extend_from_slice(&id.to_le_bytes());
        b.push(15); // level
        b.extend_from_slice(&5.0f32.to_le_bytes()); // bounding
        b.push(1); // NPC=1
        b.extend_from_slice(&0u32.to_le_bytes()); // bitfields
        b.push(0); // OtherData
        b.extend_from_slice(&0.0f32.to_le_bytes()); // unk3
        b.extend_from_slice(&0.0f32.to_le_bytes()); // unk4
        b.push(1); b.extend_from_slice(&1u32.to_le_bytes()); // props_count=1, bodytype=1
        b.push(100); // curHp
        b.extend_from_slice(&[0u8; 6]); // hair..beard
        b.extend_from_slice(&[0u8; 12]); // drakkin
        b.extend_from_slice(&[0, 0, 0, 0]); // equip_chest2..helm
        b.extend_from_slice(&6.0f32.to_le_bytes()); // size
        b.push(0); // face
        b.extend_from_slice(&0.35f32.to_le_bytes()); // walkspeed
        b.extend_from_slice(&0.7f32.to_le_bytes());  // runspeed
        b.extend_from_slice(&race.to_le_bytes()); // race — selects the 216-byte branch
        b.push(0); b.extend_from_slice(&[0u8; 12]); // holding, deity, guild, rank
        b.extend_from_slice(&[1, 0, 100, 0, 0]); // class_, pvp, StandState, light, fly
        b.push(0); // lastName\0
        b.extend_from_slice(&[0u8; 6]); // aatitle, guild_show, TempPet
        b.extend_from_slice(&0u32.to_le_bytes()); // petOwnerId
        b.push(0); // FindBits
        b.extend_from_slice(&64u32.to_le_bytes()); // PlayerState
        b.extend_from_slice(&npc_tint.to_le_bytes()); // NpcTintIndex (eqoxide#857)
        b.extend_from_slice(&[0u8; 16]); // PrimaryTintIndex..unk (4×u32)
        // PLAYABLE equipment block (216 bytes): 36B tint + 180B equipment.
        b.extend_from_slice(&[0u8; 36]); // 9×u32 tint
        for slot in 0..9u32 {
            let mat = if slot == 0 { mat0 } else if slot == 8 { mat8 } else { 0 };
            b.extend_from_slice(&mat.to_le_bytes()); // Material
            b.extend_from_slice(&[0u8; 16]);         // 4×u32 padding
        }
        let (yp, xp, zp) = (enc_eq19(-10.0), enc_eq19(20.0), enc_eq19(3.0));
        b.extend_from_slice(&(yp << 12).to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&xp.to_le_bytes());
        b.extend_from_slice(&(zp << 10).to_le_bytes());
        b.extend_from_slice(&100u32.to_le_bytes());
        b.extend_from_slice(&[0u8; 8]); // unknown20
        b.push(0); // IsMercenary
        b.extend_from_slice(b"0000000000000000\0"); // RealEstateItemGuid
        b.extend_from_slice(&0xffffffffu32.to_le_bytes());
        b.extend_from_slice(&0xffffffffu32.to_le_bytes());
        b.extend_from_slice(&[0u8; 29]);
        b
    }

    /// #407 crux: a named NPC of a classic PLAYABLE race (e.g. "Menkes Tabolet", race 7 Half-Elf)
    /// takes the 216-byte equipment branch on the wire, unlike a "citizen"-race merchant (race 71 →
    /// 60-byte branch). The eq-client-expert suspected this branch was mis-sized and dropping those
    /// NPCs. This asserts the 216-byte branch parses AND consumes the whole record — proving the
    /// branch is byte-correct (so a live drop of these NPCs is a DELIVERY problem, not a parse one).
    #[test]
    fn playable_race_npc_216_equipment_branch_parses_fully() {
        use crate::protocol::parse_rof2_spawn;
        use super::apply_zone_entry;

        for (race, name, id) in [(1u32, "Hansl_Bigroon", 501), (3, "Danaria_Hollin", 502),
                                 (7, "Menkes_Tabolet", 503)] {
            let buf = build_playable_npc_record(name, id, race, 111, 222);
            let (info, consumed) = parse_rof2_spawn(&buf)
                .unwrap_or_else(|| panic!("race {race} NPC must parse (216-byte branch)"));
            assert_eq!(consumed, buf.len(),
                "race {race} must consume the WHOLE record — a short consume desyncs a bulk stream");
            assert_eq!(info.race, race);
            assert_eq!(info.equipment[0], 111, "slot 0 Material from the 216-byte block");
            assert_eq!(info.equipment[8], 222, "slot 8 Material from the 216-byte block");

            let mut gs = GameState::new();
            gs.player_name = "Someone_Else".into();
            apply_zone_entry(&mut gs, &buf);
            assert!(gs.world.entities.contains_key(&id), "{name} (race {race}) must register");
        }
    }

    /// eqoxide#857 crux: `NpcTintIndex` (eqemu:common/patches/rof2.cpp@5dc093fe5:4843) is written BEFORE the `is_playable` branch
    /// point (eqemu:common/patches/rof2.cpp@5dc093fe5:4849) that gates the 7-slot equipment/tint block — so it must decode to the
    /// same value whether the spawn takes the 60-byte non-playable branch or the 216-byte playable
    /// branch. If the race gate were (wrongly) applied to this field too, one of these two would
    /// come back 0 instead of the seeded value.
    #[test]
    fn npc_tint_index_decodes_ungated_regardless_of_race_branch() {
        use crate::protocol::parse_rof2_spawn;

        // Stride pin (eqoxide#857): the old decoder did one `skip!(20)` over
        // NpcTintIndex+PrimaryTintIndex+SecondaryTintIndex+unk+unk. This splits that into
        // `rd_u32!()` (4B) + `skip!(16)` (the remaining 16B) — same total width, but if that
        // arithmetic were off by even one byte, every field the decoder reads AFTER this point
        // (the whole equipment block, then position, then animation) would silently desync. So
        // this test asserts not just `npc_tint_index` but every field downstream of it, on BOTH
        // equipment branches, with a NONZERO tint value present (a zero value could accidentally
        // "work" even with a stride bug, since zero bytes are byte-position-insensitive noise).
        let non_playable = build_npc_record_with_tint("a_gnoll", 601, 11.0, 22.0, 3.0, 42);
        let (info, consumed) = parse_rof2_spawn(&non_playable).expect("non-playable spawn must parse");
        assert_eq!(consumed, non_playable.len(), "must consume the whole non-playable record");
        assert_eq!(info.npc_tint_index, 42,
            "NpcTintIndex must decode for a non-playable (60-byte equipment) NPC");
        // Fields decoded AFTER the tint block in build_npc_record_with_tint: Primary/Secondary
        // weapon material (60-byte non-playable equipment block) are left at 0 by that builder,
        // so assert position/animation instead — the fields that immediately follow equipment.
        assert!((info.x - 11.0).abs() < 0.2, "x after tint block must not have shifted: {}", info.x);
        assert!((info.y - 22.0).abs() < 0.2, "y after tint block must not have shifted: {}", info.y);
        assert!((info.z - 3.0).abs() < 0.2, "z after tint block must not have shifted: {}", info.z);
        assert_eq!(info.animation, 100, "animation word must not have shifted");

        let playable = build_playable_npc_record_with_tint("Hansl_Bigroon", 602, 1, 111, 222, 42);
        let (info2, consumed2) = parse_rof2_spawn(&playable).expect("playable spawn must parse");
        assert_eq!(consumed2, playable.len(), "must consume the whole playable record");
        assert_eq!(info2.npc_tint_index, 42,
            "NpcTintIndex must decode identically for a playable-race (216-byte equipment) NPC — \
             the race gate at eqemu:common/patches/rof2.cpp@5dc093fe5:4849 does not cover this field");
        // The 216-byte playable equipment block comes right after the tint block; a one-byte
        // stride error here would corrupt these Material reads.
        assert_eq!(info2.equipment[0], 111, "slot 0 Material must not have shifted after the tint read");
        assert_eq!(info2.equipment[8], 222, "slot 8 Material must not have shifted after the tint read");
    }

    /// eqoxide#857: the documented DB default for `npc_tint_id` is 0 ("no tint") — confirm the
    /// decoder reports it as the literal value 0, not e.g. a sentinel that gets remapped, and that
    /// a distinct nonzero value at the SAME wire position is not confused with an adjacent field
    /// (PrimaryTintIndex, which sits immediately after and must stay 0/skipped either way).
    #[test]
    fn npc_tint_index_zero_is_reported_as_zero_not_defaulted_away() {
        use crate::protocol::parse_rof2_spawn;

        let buf = build_npc_record_with_tint("a_rat", 603, 0.0, 0.0, 0.0, 0);
        let (info, _) = parse_rof2_spawn(&buf).expect("spawn must parse");
        assert_eq!(info.npc_tint_index, 0, "zero NpcTintIndex must be reported as the literal 0");
    }

    /// #407 completeness: a multi-record OP_ZoneSpawns must register EVERY spawn in the packet, not
    /// just the head. Guards against a `consumed`-desync or an early `break` silently truncating the
    /// roster. (Mutation: cap the loop at one record, or mis-size `consumed`, and this goes RED.)
    #[test]
    fn zone_spawns_bulk_registers_entire_roster() {
        use super::apply_zone_spawns;
        let mut bulk = Vec::new();
        bulk.extend_from_slice(&build_npc_record("guard_one", 201, 10.0, 20.0, 1.0));
        bulk.extend_from_slice(&build_npc_record("guard_two", 202, 30.0, 40.0, 2.0));
        bulk.extend_from_slice(&build_npc_record("guard_three", 203, 50.0, 60.0, 3.0));

        let mut gs = GameState::new();
        gs.player_name = "Someone_Else".into();
        apply_zone_spawns(&mut gs, &bulk);

        assert!(gs.world.entities.contains_key(&201), "first spawn registered");
        assert!(gs.world.entities.contains_key(&202), "middle spawn registered");
        assert!(gs.world.entities.contains_key(&203), "LAST spawn registered — tail not truncated");
        assert_eq!(gs.world.entities.len(), 3, "all three spawns in the roster");
    }

    /// #407 agent-honesty: when a record in an OP_ZoneSpawns stream fails to parse, the roster is
    /// truncated (no length prefix → can't resync), but that truncation must be LOUD, never silent.
    /// This captures tracing output and asserts the drop is logged. (Mutation: revert to the old
    /// silent `None => break` and the log — and this test — disappears → RED.)
    #[test]
    fn zone_spawns_parse_failure_is_logged_not_silent() {
        use super::apply_zone_spawns;
        use std::sync::{Arc, Mutex};

        #[derive(Clone)]
        struct BufWriter(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for BufWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for BufWriter {
            type Writer = BufWriter;
            fn make_writer(&'a self) -> Self::Writer { self.clone() }
        }

        // Two valid records, then a truncated third that cannot parse.
        let mut bulk = Vec::new();
        bulk.extend_from_slice(&build_npc_record("guard_a", 301, 1.0, 2.0, 3.0));
        bulk.extend_from_slice(&build_npc_record("guard_b", 302, 4.0, 5.0, 6.0));
        let third = build_npc_record("guard_c", 303, 7.0, 8.0, 9.0);
        bulk.extend_from_slice(&third[..third.len() - 40]); // truncated → parse returns None

        let log = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_writer(BufWriter(log.clone()))
            .with_max_level(tracing::Level::WARN)
            .finish();

        let mut gs = GameState::new();
        gs.player_name = "Someone_Else".into();
        tracing::subscriber::with_default(subscriber, || {
            apply_zone_spawns(&mut gs, &bulk);
        });

        // Head still registered…
        assert!(gs.world.entities.contains_key(&301) && gs.world.entities.contains_key(&302),
            "records before the failure are registered");
        assert!(!gs.world.entities.contains_key(&303), "the unparseable record is not registered");
        // …and the truncation was surfaced LOUDLY, not swallowed.
        let logged = String::from_utf8(log.lock().unwrap().clone()).unwrap();
        assert!(logged.contains("agent-honesty #407"),
            "a dropped spawn record MUST be logged, not silently truncated. Captured: {logged:?}");
    }

    /// #407 live per-packet path: OP_ZoneEntry delivers one spawn per packet, so a single
    /// unparseable spawn must NOT remove or block the others. A garbage packet is skipped (loudly),
    /// and spawns before and after it stay in the roster.
    #[test]
    fn zone_entry_bad_packet_does_not_truncate_roster() {
        use super::apply_zone_entry;
        let mut gs = GameState::new();
        gs.player_name = "Someone_Else".into();

        apply_zone_entry(&mut gs, &build_npc_record("before", 401, 1.0, 1.0, 1.0));
        apply_zone_entry(&mut gs, &[0x01, 0x02, 0x03]); // unparseable — must not panic or wipe roster
        apply_zone_entry(&mut gs, &build_npc_record("after", 402, 2.0, 2.0, 2.0));

        assert!(gs.world.entities.contains_key(&401), "spawn before the bad packet survives");
        assert!(gs.world.entities.contains_key(&402), "spawn after the bad packet still registers");
        assert_eq!(gs.world.entities.len(), 2, "only the two valid spawns; the bad one is skipped");
    }

    /// A corpse that arrives as a fresh spawn (npc: 2=pc_corpse, 3=npc_corpse) never goes through
    /// `apply_death`, so `apply_new_spawn` must mark it dead + Lying (animation 115) or the scene
    /// renderer shows it standing in an idle pose (#118). A live NPC (npc=1) must stay upright.
    #[test]
    fn corpse_spawn_marked_dead_and_lying() {
        use super::apply_new_spawn;

        // Minimal RoF2 spawn buffer with a settable NPC/corpse type byte (mirrors build_npc_buf).
        fn build_spawn(name: &str, id: u32, npc: u8) -> Vec<u8> {
            let mut b = Vec::new();
            b.extend_from_slice(name.as_bytes()); b.push(0);
            b.extend_from_slice(&id.to_le_bytes());
            b.push(10); // level
            b.extend_from_slice(&5.0f32.to_le_bytes()); // bounding
            b.push(npc); // NPC type: 0=pc, 1=npc, 2=pc_corpse, 3=npc_corpse
            b.extend_from_slice(&0u32.to_le_bytes()); // bitfields
            b.push(0); // OtherData
            b.extend_from_slice(&0.0f32.to_le_bytes()); // unk3
            b.extend_from_slice(&0.0f32.to_le_bytes()); // unk4
            b.push(1); b.extend_from_slice(&1u32.to_le_bytes()); // props_count=1, bodytype=1
            b.push(0); // curHp — a corpse is at 0%
            b.extend_from_slice(&[0u8; 6]);  // hair..beard
            b.extend_from_slice(&[0u8; 12]); // drakkin
            b.extend_from_slice(&[0, 0, 0, 0]); // equip_chest2..helm
            b.extend_from_slice(&6.0f32.to_le_bytes()); // size
            b.push(0); // face
            b.extend_from_slice(&0.35f32.to_le_bytes()); // walkspeed
            b.extend_from_slice(&0.7f32.to_le_bytes());  // runspeed
            b.extend_from_slice(&54u32.to_le_bytes()); // race
            b.push(0); b.extend_from_slice(&[0u8; 12]); // holding, deity, guild, rank
            b.extend_from_slice(&[1, 0, 100, 0, 0]); // class_, pvp, StandState, light, fly
            b.push(0); // lastName\0
            b.extend_from_slice(&[0u8; 6]); // aatitle, guild_show, TempPet
            b.extend_from_slice(&0u32.to_le_bytes()); // petOwnerId
            b.push(0); // FindBits
            b.extend_from_slice(&64u32.to_le_bytes()); // PlayerState
            b.extend_from_slice(&[0u8; 20]); // NpcTintIndex..unk
            b.extend_from_slice(&[0u8; 60]); // non-playable equipment block
            b.extend_from_slice(&0u32.to_le_bytes()); // pos word0
            b.extend_from_slice(&0u32.to_le_bytes()); // pos word1
            b.extend_from_slice(&0u32.to_le_bytes()); // pos word2
            b.extend_from_slice(&0u32.to_le_bytes()); // pos word3
            b.extend_from_slice(&100u32.to_le_bytes()); // word4: animation=100 (standing)
            b.extend_from_slice(&[0u8; 8]); // unknown20
            b.push(0); // IsMercenary
            b.extend_from_slice(b"0000000000000000\0"); // RealEstateItemGuid (17B)
            b.extend_from_slice(&0xffffffffu32.to_le_bytes()); // RealEstateID
            b.extend_from_slice(&0xffffffffu32.to_le_bytes()); // RealEstateItemID
            b.extend_from_slice(&[0u8; 29]); // padding
            b
        }

        // NPC corpse (npc=3) → dead + Lying.
        let mut gs = GameState::new();
        gs.player_name = "Someone_Else".into();
        apply_new_spawn(&mut gs, &build_spawn("a_gnoll_corpse", 77, 3));
        let e = gs.world.entities.get(&77).expect("npc corpse in entities");
        assert!(e.dead, "npc corpse must be marked dead");
        assert_eq!(e.pose, Pose::Lying, "npc corpse uses the Lying clip");
        assert_eq!(e.hp_pct, 0.0);

        // PC corpse (npc=2) → another player's corpse lies down too (not auto-looted, but dead).
        let mut gs2 = GameState::new();
        gs2.player_name = "Someone_Else".into();
        apply_new_spawn(&mut gs2, &build_spawn("Aldric`s corpse", 88, 2));
        let e2 = gs2.world.entities.get(&88).expect("pc corpse in entities");
        assert!(e2.dead, "pc corpse must be marked dead");
        assert_eq!(e2.pose, Pose::Lying);

        // A live NPC (npc=1) must NOT be marked dead.
        let mut gs3 = GameState::new();
        gs3.player_name = "Someone_Else".into();
        apply_new_spawn(&mut gs3, &build_spawn("a_gnoll", 99, 1));
        let e3 = gs3.world.entities.get(&99).expect("live npc in entities");
        assert!(!e3.dead, "a live npc must not be marked dead");
        assert_eq!(e3.pose, Pose::Standing, "a live npc keeps its standing animation");
    }

    #[test]
    fn zone_entry_updates_player_when_name_matches() {
        use super::apply_zone_entry;

        fn build_npc_buf(name: &str, id: u32, x: f32, y: f32, z: f32) -> Vec<u8> {
            let mut b = Vec::new();
            b.extend_from_slice(name.as_bytes()); b.push(0);
            b.extend_from_slice(&id.to_le_bytes());
            b.push(10); b.extend_from_slice(&5.0f32.to_le_bytes()); b.push(0); // level, bounding, NPC=0 (PC)
            b.extend_from_slice(&0u32.to_le_bytes()); // bitfields (gender=0)
            b.push(0); // OtherData
            b.extend_from_slice(&0.0f32.to_le_bytes()); b.extend_from_slice(&0.0f32.to_le_bytes()); // unk3,unk4
            b.push(1); b.extend_from_slice(&1u32.to_le_bytes()); // props_count=1, bodytype
            b.push(100); b.extend_from_slice(&[0u8; 6]); // curHp, hair..beard
            b.extend_from_slice(&[0u8; 12]); // drakkin
            b.extend_from_slice(&[0u8; 4]); // equip_chest2..helm
            b.extend_from_slice(&6.0f32.to_le_bytes()); b.push(0); // size, face
            b.extend_from_slice(&0.35f32.to_le_bytes()); b.extend_from_slice(&0.7f32.to_le_bytes()); // speeds
            b.extend_from_slice(&1u32.to_le_bytes()); // race=1 HUM (playable)
            b.push(0); b.extend_from_slice(&[0u8; 12]); // holding, deity, guild, rank
            b.extend_from_slice(&[1, 0, 100, 0, 0]); // class_, pvp, StandState, light, fly
            b.push(0); // lastName\0
            b.extend_from_slice(&[0u8; 6]); // aatitle, guild_show, TempPet
            b.extend_from_slice(&0u32.to_le_bytes()); // petOwnerId
            b.push(0); b.extend_from_slice(&64u32.to_le_bytes()); // FindBits, PlayerState
            b.extend_from_slice(&[0u8; 20]); // 5×u32 tint indices
            // Playable race → TintProfile(36) + Equipment(180) = 216 bytes
            b.extend_from_slice(&[0u8; 36]); // TintProfile
            b.extend_from_slice(&[0u8; 180]); // Equipment
            // Position (20 bytes)
            let yp = enc_eq19(y);
            let xp = enc_eq19(x);
            let zp = enc_eq19(z);
            b.extend_from_slice(&(yp << 12).to_le_bytes());
            b.extend_from_slice(&0u32.to_le_bytes());
            b.extend_from_slice(&xp.to_le_bytes());
            b.extend_from_slice(&(zp << 10).to_le_bytes());
            b.extend_from_slice(&100u32.to_le_bytes());
            // Tail
            b.extend_from_slice(&[0u8; 8]); b.push(0);
            b.extend_from_slice(b"0000000000000000\0");
            b.extend_from_slice(&0xffffffffu32.to_le_bytes());
            b.extend_from_slice(&0xffffffffu32.to_le_bytes());
            b.extend_from_slice(&[0u8; 29]);
            b
        }

        let mut gs = GameState::new();
        gs.player_name = "Frodo".into();
        let buf = build_npc_buf("Frodo", 12, 200.0, -50.0, 10.0);
        apply_zone_entry(&mut gs, &buf);

        // Player self-spawn must NOT land in entities
        assert!(gs.world.entities.is_empty(), "player self-spawn must not be in entities");
        assert_eq!(gs.player_id, 12);
        assert!((gs.player_x - 200.0).abs() < 0.2);
        assert!((gs.player_y - (-50.0)).abs() < 0.2);
        // The self-spawn z (10.0) is the WIRE (model-origin) datum; register_spawn converts it to
        // the internal FOOT datum by subtracting WIRE_Z_OFFSET (#522).
        assert!((gs.player_z - (10.0 - eqoxide_core::coord::WIRE_Z_OFFSET)).abs() < 0.2,
            "self-spawn z is stored FOOT-relative (wire − WIRE_Z_OFFSET), got {}", gs.player_z);
    }

    #[test]
    fn player_profile_sets_class_and_race() {
        use super::apply_player_profile;
        let mut gs = GameState::new();
        // RoF2: class_ @21, level @22, gender @16, race @17
        let mut buf = vec![0u8; 1000];
        buf[16] = 1;   // gender = female
        buf[17..21].copy_from_slice(&4u32.to_le_bytes()); // race = 4 (wood elf)
        buf[21] = 4;   // class_ = 4 (Ranger)
        buf[22] = 35;  // level
        apply_player_profile(&mut gs, &buf);
        assert_eq!(gs.player_class, "Ranger");
        assert_eq!(gs.player_level, 35);
        assert_eq!(gs.player_gender, 1);
        assert_eq!(gs.player_race, "ELF");
    }

    #[test]
    fn player_profile_seeds_player_hp() {
        use super::apply_player_profile;
        // The server only sends a self OP_HPUpdate on HP *change*, so the profile must seed the
        // player's hp or it stays 0/0 at full health (eqoxide#19). cur_hp @948; no max in the
        // profile → seed max = cur (full at zone-in) → 100%.
        let mut gs = GameState::new();
        let mut buf = vec![0u8; 1000];
        buf[21] = 1;  // class (warrior) — len/offset sanity
        buf[22] = 10; // level
        buf[948..952].copy_from_slice(&850u32.to_le_bytes()); // cur_hp
        apply_player_profile(&mut gs, &buf);
        assert_eq!(gs.cur_hp, 850);
        assert_eq!(gs.max_hp, 850, "max seeded from cur (full at zone-in)");
        assert!((gs.hp_pct - 100.0).abs() < 1e-3, "full health = 100%, got {}", gs.hp_pct);

        // A real OP_HPUpdate supplies the true max; a later profile updates cur but must NOT
        // clobber the learned max (so the percent stays accurate).
        gs.update_hp(gs.player_id, 600, 1000); // player_id == 0 by default → player branch
        apply_player_profile(&mut gs, &buf);   // profile again: cur=850, max stays 1000
        assert_eq!(gs.max_hp, 1000, "must not overwrite a max learned from OP_HPUpdate");
        assert_eq!(gs.cur_hp, 850);
        assert!((gs.hp_pct - 85.0).abs() < 1e-3, "850/1000 = 85%, got {}", gs.hp_pct);
    }

    #[test]
    fn player_profile_seeds_mana_then_mana_change_tracks_it() {
        use super::{apply_player_profile, apply_mana_change};
        // Profile seeds full mana (cur@944, max = cur). OP_ManaChange then tracks current. (eqoxide#27)
        let mut gs = GameState::new();
        let mut buf = vec![0u8; 1000];
        buf[21] = 11; // necro
        buf[22] = 10;
        buf[944..948].copy_from_slice(&400u32.to_le_bytes()); // mana
        apply_player_profile(&mut gs, &buf);
        assert_eq!(gs.cur_mana, 400);
        assert_eq!(gs.max_mana, 400);
        assert!((gs.mana_pct - 100.0).abs() < 1e-3);

        // OP_ManaChange (ManaChange_Struct.new_mana @0) = spent to 150 → 150/400 = 37.5%.
        let mut mc = vec![0u8; 20];
        mc[0..4].copy_from_slice(&150u32.to_le_bytes());
        apply_mana_change(&mut gs, &mc);
        assert_eq!(gs.cur_mana, 150);
        assert_eq!(gs.max_mana, 400, "spend must not lower max");
        assert!((gs.mana_pct - 37.5).abs() < 1e-3, "150/400 = 37.5%, got {}", gs.mana_pct);
    }

    /// Builds a minimal-but-full-length RoF2 PlayerProfile payload (>=13285 bytes) with the given
    /// coin at the real wire offsets (@13269 platinum .. @13281 copper), so `apply_player_profile`
    /// takes the coin-reconciliation path rather than the short/legacy-payload fallback.
    fn profile_payload_with_coin(coin: [u32; 4]) -> Vec<u8> {
        let mut buf = vec![0u8; 14000];
        buf[13269..13273].copy_from_slice(&coin[0].to_le_bytes());
        buf[13273..13277].copy_from_slice(&coin[1].to_le_bytes());
        buf[13277..13281].copy_from_slice(&coin[2].to_le_bytes());
        buf[13281..13285].copy_from_slice(&coin[3].to_le_bytes());
        buf
    }

    #[test]
    fn player_profile_reconciles_a_silent_coin_desync() {
        // #361: the inventory-full merchant-buy refusal silently takes the player's coin
        // server-side (EQEmu client_packet.cpp: TakeMoneyFromPP @14261-14278 runs before the
        // free-slot check @14282-14303 that can fail) with no echo at all. The next zone-in's
        // OP_PlayerProfile is the only remaining source of truth — it must correct `gs.coin` and
        // report the divergence, not silently adopt the server's figure with no trace.
        use super::apply_player_profile;
        let mut gs = GameState::new();
        gs.coin = [10, 0, 0, 0];
        gs.coin_confirmed = true; // we already had a real prior reading this session
        gs.begin_shop_buy();      // a buy was sent and never confirmed either way

        apply_player_profile(&mut gs, &profile_payload_with_coin([9, 0, 0, 0]));

        assert_eq!(gs.coin, [9, 0, 0, 0], "must correct to the server's authoritative figure");
        assert!(gs.coin_verified(), "the figure is now fresh from the source of truth");
        assert!(gs.chat_events.iter().any(|e| e.kind == "coin_desync"),
            "a real divergence must be surfaced as an event, not silently absorbed");
        assert!(gs.messages.iter().any(|m| m.text.contains("Coin desync")),
            "the desync must be visible in the message log too");
    }

    #[test]
    fn player_profile_first_login_seeds_coin_without_a_false_desync_report() {
        // A fresh session's first PlayerProfile must seed a real starting balance without ever
        // being misreported as a "desync" against the arbitrary [0,0,0,0] startup default.
        use super::apply_player_profile;
        let mut gs = GameState::new();
        assert!(!gs.coin_confirmed);

        apply_player_profile(&mut gs, &profile_payload_with_coin([12, 3, 4, 5]));

        assert_eq!(gs.coin, [12, 3, 4, 5]);
        assert!(gs.coin_verified());
        assert!(gs.coin_confirmed);
        assert!(!gs.chat_events.iter().any(|e| e.kind == "coin_desync"),
            "seeding the first real balance is not a desync");
    }

    #[test]
    fn player_profile_agreeing_coin_reports_no_desync() {
        use super::apply_player_profile;
        let mut gs = GameState::new();
        gs.coin = [9, 0, 0, 0];
        gs.coin_confirmed = true;

        apply_player_profile(&mut gs, &profile_payload_with_coin([9, 0, 0, 0]));

        assert_eq!(gs.coin, [9, 0, 0, 0]);
        assert!(!gs.chat_events.iter().any(|e| e.kind == "coin_desync"),
            "a matching balance must not be reported as a desync");
    }

    // ── RoF2 Animation_Struct byte-layout tests ──────────────────────────────────────────────────

    /// RoF2 Animation_Struct (rof2_structs.h):
    ///   /*00*/ uint16 spawnid
    ///   /*02*/ uint8  action   ← combat swing code (1–9)
    ///   /*03*/ uint8  speed
    /// Regression: old code read p[3] (speed) instead of p[2] (action), so combat anims never fired.
    #[test]
    fn apply_animation_reads_action_from_byte2_not_byte3() {
        use super::apply_animation;
        let mut gs = GameState::new();
        // Build a 4-byte Animation_Struct: spawnid=55 (LE u16), action=5, speed=50
        let pkt: [u8; 4] = [
            55, 0,   // spawnid = 55 (LE)
            5,       // action  = 5  (at byte 2)
            50,      // speed   = 50 (at byte 3) — must NOT be used as action
        ];
        apply_animation(&mut gs, &pkt);
        let entry = gs.combat_anims.get(&55).expect("combat anim must be recorded for spawnid=55");
        assert_eq!(entry.0, 5, "action code must be 5 (byte 2), not 50 (byte 3 speed)");
    }

    // ── OP_CharInventory (RoF2 binary) ──────────────────────────────────────────────────────────

    /// Build a valid OP_CharInventory payload: uint32 count + N item blobs concatenated.
    fn build_char_inventory(items: &[Vec<u8>]) -> Vec<u8> {
        let mut buf = (items.len() as u32).to_le_bytes().to_vec();
        for item in items { buf.extend_from_slice(item); }
        buf
    }

    #[test]
    fn apply_char_inventory_loads_two_items_at_correct_slots() {
        let mut gs = GameState::new();
        let payload = build_char_inventory(&[fixture(), fixture2()]);
        apply_char_inventory(&mut gs, &payload);
        // fixture()  → id=1001, main_slot=23 (RoF2 general slot 1)
        // fixture2() → id=2002, main_slot=24 (RoF2 general slot 2), same name
        assert_eq!(gs.inventory.len(), 2, "exactly two items must land in inventory");
        let item1 = gs.inventory.iter().find(|i| i.slot == 23).expect("item at slot 23");
        assert_eq!(item1.item_id, 1001);
        assert_eq!(item1.icon, 678);
        assert_eq!(item1.name, "Cloth Cap");
        let item2 = gs.inventory.iter().find(|i| i.slot == 24).expect("item at slot 24");
        assert_eq!(item2.item_id, 2002);
        assert_eq!(item2.icon, 999);
    }

    #[test]
    fn apply_char_inventory_ignores_zero_count() {
        let mut gs = GameState::new();
        // Push a dummy item so we can verify inventory is untouched
        gs.inventory.push(eqoxide_core::game_state::InvItem {
            slot: 99, item_id: 1, name: "existing".into(), icon: 1, charges: 1, idfile: "IT1".into(),
            click_spell_id: 0, filename: String::new(), item_type: 0,
        });
        let payload = 0u32.to_le_bytes().to_vec(); // count = 0
        apply_char_inventory(&mut gs, &payload);
        assert_eq!(gs.inventory.len(), 1, "zero-count packet must not clear inventory");
    }

    /// eqoxide#695 (agent-honesty): a legitimate 0-item OP_CharInventory must still mark the
    /// inventory as *received*, or the UI shows a permanent false "(waiting for inventory...)"
    /// for any character with an empty inventory. This is the mutation-discriminating regression
    /// test — reverting the `gs.inventory_received = true` line (or moving it back below the
    /// `item_count == 0` early return) turns this RED while every other test above stays GREEN.
    #[test]
    fn apply_char_inventory_zero_count_still_sets_received_flag() {
        let mut gs = GameState::new();
        assert!(!gs.inventory_received, "flag must start false before any packet arrives");
        let payload = 0u32.to_le_bytes().to_vec(); // count = 0, a legitimate empty inventory
        apply_char_inventory(&mut gs, &payload);
        assert!(gs.inventory_received, "a 0-item OP_CharInventory is still a real, complete answer from the server");
        assert!(gs.inventory.is_empty(), "must not fabricate phantom items for the empty case");
    }

    /// The non-empty path must also set the flag (this held even before the fix, but pin it down
    /// so the two packet shapes are covered symmetrically).
    #[test]
    fn apply_char_inventory_with_items_sets_received_flag() {
        let mut gs = GameState::new();
        let payload = build_char_inventory(&[fixture()]);
        apply_char_inventory(&mut gs, &payload);
        assert!(gs.inventory_received, "a non-empty OP_CharInventory must also mark inventory as received");
        assert_eq!(gs.inventory.len(), 1);
    }

    #[test]
    fn apply_char_inventory_upserts_by_slot() {
        // Second call with same slot should replace, not duplicate.
        let mut gs = GameState::new();
        let payload1 = build_char_inventory(&[fixture()]);
        apply_char_inventory(&mut gs, &payload1);
        assert_eq!(gs.inventory.len(), 1);
        // Send same slot again (fixture uses slot 23)
        let payload2 = build_char_inventory(&[fixture()]);
        apply_char_inventory(&mut gs, &payload2);
        assert_eq!(gs.inventory.len(), 1, "duplicate slot must upsert, not append");
    }

    /// Speed=50 is NOT in the valid action range 1..=9, so no anim should be recorded.
    /// If we had read p[3]=50 instead of p[2]=5, the combat_anim would never fire.
    #[test]
    fn apply_animation_speed_byte_does_not_trigger_anim() {
        use super::apply_animation;
        let mut gs = GameState::new();
        // action=0 (non-combat), speed=5 (in range 1..=9 — must NOT be used as action)
        let pkt: [u8; 4] = [10, 0, 0, 5];
        apply_animation(&mut gs, &pkt);
        assert!(gs.combat_anims.is_empty(), "non-combat action=0 must not create an anim entry");
    }

    // ── OP_TaskDescription / OP_CompletedTasks tests ──────────────────────────────────────────────

    #[test]
    fn extract_saylink_text_strips_link_markup() {
        // Real EQEmu format (say_link.cpp GenerateLink): one \x12-delimited segment holding a
        // fixed 56-char hex body immediately followed by the item name, closed by a second \x12.
        let body = "0".repeat(SAY_LINK_BODY_SIZE);
        let link = format!("\x12{body}Rusty Dagger\x12");
        assert_eq!(extract_saylink_text(&link), "Rusty Dagger");
    }

    #[test]
    fn extract_saylink_text_handles_short_body_without_panicking() {
        // Malformed/truncated link shorter than the fixed body size must not panic.
        assert_eq!(extract_saylink_text("\x12short\x12"), "");
    }

    #[test]
    fn extract_saylink_text_passes_through_plain_string() {
        assert_eq!(extract_saylink_text(""), "");
        assert_eq!(extract_saylink_text("not a link"), "not a link");
    }

    /// Build a 56-char saylink body exactly as EQEmu `say_link.cpp` `GenerateLinkBody` does, so the
    /// parser's field offsets are checked against the real wire format.
    fn mk_saylink_body(item_id: u32, aug1: u32, ornament: u32, hash: u32) -> String {
        let b = format!(
            "{:01x}{:05x}{:05x}{:05x}{:05x}{:05x}{:05x}{:05x}{:01x}{:04x}{:02x}{:05x}{:08x}",
            0, item_id, aug1, 0, 0, 0, 0, 0, 0, 0, 0, ornament, hash,
        );
        assert_eq!(b.len(), SAY_LINK_BODY_SIZE);
        b
    }

    #[test]
    fn parse_say_links_extracts_clickable_choice() {
        use super::{parse_say_links, SAYLINK_ITEM_ID};
        let body = mk_saylink_body(SAYLINK_ITEM_ID, 42, 7, 0xABCD);
        let msg = format!("Do you wish to \x12{body}bind your soul\x12 here?");
        let (text, choices, item_links) = parse_say_links(&msg);
        assert_eq!(text, "Do you wish to bind your soul here?");
        assert_eq!(choices.len(), 1);
        let c = &choices[0];
        assert_eq!(c.text, "bind your soul");
        assert_eq!(c.item_id, SAYLINK_ITEM_ID);
        assert_eq!(c.augments[0], 42, "sayid decoded from augment_1");
        assert_eq!(c.icon, 7);
        assert_eq!(c.link_hash, 0xABCD);
        // (eqoxide#256) A saylink is ALSO surfaced as an ItemLink, flagged so a caller doesn't
        // mistake the saylink-table lookup key for a real item id.
        assert_eq!(item_links.len(), 1);
        assert_eq!(item_links[0].text, "bind your soul");
        assert_eq!(item_links[0].item_id, SAYLINK_ITEM_ID);
        assert!(item_links[0].is_saylink, "SAYLINK_ITEM_ID must be flagged as a saylink, not a real item");
    }

    #[test]
    fn parse_say_links_plain_text_has_no_choices() {
        use super::parse_say_links;
        let (text, choices, item_links) = parse_say_links("just a greeting");
        assert_eq!(text, "just a greeting");
        assert!(choices.is_empty());
        assert!(item_links.is_empty());
    }

    /// (eqoxide#256) The core fix: a REAL item link (item_id != SAYLINK_ITEM_ID) must render as
    /// clean text (no 56-hex-char body) AND expose its item_id as a resolvable ItemLink — it is
    /// NOT a dialogue choice (clicking it doesn't "say" anything back to an NPC), but the id must
    /// not be silently dropped either. Mutation check: comment out the `item_links.push(...)` call
    /// in `parse_say_links` and this assertion on `item_links` goes red while `text` still passes —
    /// proving the id, not just the hex-stripping, is under test.
    #[test]
    fn parse_say_links_exposes_real_item_id_without_offering_a_choice() {
        use super::parse_say_links;
        let body = mk_saylink_body(1001, 0, 0, 0);
        let (text, choices, item_links) = parse_say_links(&format!("\x12{body}Rusty Dagger\x12"));
        assert_eq!(text, "Rusty Dagger", "hex body must be hidden, display text kept");
        assert!(choices.is_empty(), "a real item link is not a click-to-say dialogue choice");
        assert_eq!(item_links.len(), 1, "the item_id must be exposed as a resolvable ItemLink");
        assert_eq!(item_links[0].text, "Rusty Dagger");
        assert_eq!(item_links[0].item_id, 1001, "real item_id must survive, not be dropped");
        assert!(!item_links[0].is_saylink, "item_id 1001 is a real item, not the saylink sentinel");
    }

    #[test]
    fn special_message_populates_dialogue_choices() {
        use super::{apply_special_message, SAYLINK_ITEM_ID};
        // SpecialMesg: header[11] | sayer\0 | unknown[12] | message\0
        let mut p = vec![0u8; 11];
        p.extend_from_slice(b"Soulbinder\0");
        p.extend_from_slice(&[0u8; 12]);
        let body = mk_saylink_body(SAYLINK_ITEM_ID, 5, 0, 0);
        p.extend_from_slice(format!("Do you wish to \x12{body}bind your soul\x12?").as_bytes());

        let mut gs = GameState::new();
        apply_special_message(&mut gs, &p);
        assert_eq!(gs.dialogue_choices.len(), 1);
        assert_eq!(gs.dialogue_choices[0].text, "bind your soul");
        assert_eq!(gs.dialogue_choices[0].augments[0], 5);
        // The logged line shows clean text (no link markup).
        assert!(gs.messages.back().unwrap().text.contains("bind your soul"));
        assert!(!gs.messages.back().unwrap().text.contains('\u{12}'));
    }

    /// (eqoxide#256) The issue's own reported scenario: NPC quest dialogue embedding a REAL item
    /// link (e.g. "...find someone to help replenish our stock of [rat whiskers]..."). The message
    /// text an agent reads must be clean (no 56-hex-char body) AND the item's real id must be
    /// exposed via `item_links` — not a dialogue choice (this isn't a click-to-say phrase), but not
    /// silently dropped either.
    ///
    /// Mutation check: (a) comment out the `item_links.push` call in `parse_say_links` →
    /// `item_links` stays empty and the `assert_eq!(logged.item_links.len(), 1)` below goes red;
    /// (b) revert the hex-strip itself (skip the `split_at`/`out.push_str(display)` step) → the raw
    /// 56-hex-char body leaks into `logged.text` and the `!contains(&hex_body_marker)` assertion
    /// goes red. Both failure modes are covered — both verified RED, then restored.
    #[test]
    fn special_message_real_item_link_renders_clean_text_and_item_id() {
        use super::apply_special_message;
        const RAT_WHISKERS_ITEM_ID: u32 = 758;
        // SpecialMesg: header[11] | sayer\0 | unknown[12] | message\0
        let mut p = vec![0u8; 11];
        p.extend_from_slice(b"Caleah Herblender\0");
        p.extend_from_slice(&[0u8; 12]);
        let body = mk_saylink_body(RAT_WHISKERS_ITEM_ID, 0, 0, 0);
        p.extend_from_slice(
            format!("Let's see if we can find someone to help replenish our stock of \x12{body}rat whiskers\x12.")
                .as_bytes(),
        );

        let mut gs = GameState::new();
        apply_special_message(&mut gs, &p);

        // No dialogue choice: a real item link is not a click-to-say phrase.
        assert!(gs.dialogue_choices.is_empty(), "a real item link must not become a dialogue choice");

        let logged = gs.messages.back().expect("a message was logged");
        // Clean, readable text: the display name is kept, the hex body is gone. The hex-body marker
        // is the item_id field AS IT ACTUALLY APPEARS on the wire — `{:05x}` (so 758 → "002f6", NOT
        // "00758"): the link body encodes item_id as 5 hex chars, so a decimal-looking substring
        // could never leak and asserting against it would be vacuously true (PR #514 review).
        let hex_body_marker = format!("{:05x}", RAT_WHISKERS_ITEM_ID); // "002f6"
        assert!(logged.text.contains("rat whiskers"), "display text kept: {:?}", logged.text);
        assert!(!logged.text.contains('\u{12}'), "control byte stripped: {:?}", logged.text);
        assert!(!logged.text.contains(&hex_body_marker),
            "hex body (marker {hex_body_marker:?}) must not leak into the message: {:?}", logged.text);

        // Resolvable item reference: the id must be reachable from the logged entry, not discarded.
        assert_eq!(logged.item_links.len(), 1, "the real item_id must be exposed as an ItemLink");
        assert_eq!(logged.item_links[0].item_id, RAT_WHISKERS_ITEM_ID);
        assert_eq!(logged.item_links[0].text, "rat whiskers");
        assert!(!logged.item_links[0].is_saylink, "758 is a real item, not the saylink sentinel");
    }

    #[test]
    fn build_item_link_click_lays_out_struct() {
        use crate::protocol::{build_item_link_click, OP_ITEM_LINK_CLICK};
        assert_eq!(OP_ITEM_LINK_CLICK, 0x4cef);
        let p = build_item_link_click(0xF_FFFF, &[42, 0, 0, 0, 0, 0], 0xABCD, 7);
        assert_eq!(p.len(), 52);
        assert_eq!(u32::from_le_bytes([p[0], p[1], p[2], p[3]]), 0xF_FFFF); // item_id
        assert_eq!(u32::from_le_bytes([p[4], p[5], p[6], p[7]]), 42);       // augments[0] = sayid
        assert_eq!(u32::from_le_bytes([p[28], p[29], p[30], p[31]]), 0xABCD); // link_hash
        assert_eq!(u32::from_le_bytes([p[32], p[33], p[34], p[35]]), 4);      // unknown028
        assert_eq!(u16::from_le_bytes([p[48], p[49]]), 7);                    // icon
    }

    struct TaskDescription<'a> {
        seq: u32,
        task_id: u32,
        title: &'a str,
        desc: &'a str,
        coin: u32,
        xp: u32,
        reward_text: &'a str,
        item_link: &'a str,
    }
    fn build_task_description(t: TaskDescription) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&t.seq.to_le_bytes());
        p.extend_from_slice(&t.task_id.to_le_bytes());
        p.push(0); // open_window
        p.extend_from_slice(&0u32.to_le_bytes()); // task_type
        p.extend_from_slice(&0u32.to_le_bytes()); // reward_type
        p.extend_from_slice(t.title.as_bytes()); p.push(0);
        p.extend_from_slice(&0u32.to_le_bytes()); // duration
        p.extend_from_slice(&0u32.to_le_bytes()); // dur_code
        p.extend_from_slice(&0u32.to_le_bytes()); // elapsed_time (RoF2 rewrites start_time to this)
        p.extend_from_slice(t.desc.as_bytes()); p.push(0);
        p.push(1); // has_rewards
        p.extend_from_slice(&t.coin.to_le_bytes());
        p.extend_from_slice(&t.xp.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes()); // faction
        p.extend_from_slice(t.reward_text.as_bytes()); p.push(0);
        p.extend_from_slice(t.item_link.as_bytes()); p.push(0);
        // Trailer (#955): u32 Points + u8 has_reward_selection = 5 bytes.
        p.extend_from_slice(&TEST_TASK_POINTS.to_le_bytes());
        p.push(0); // has_reward_selection — hardcoded 0 on the live RoF2 send path
        p
    }

    /// A deliberately nonzero `Points` so a parser that fabricated the trailer as zeroes could not
    /// pass `task_description_trailer_is_five_bytes_not_four` by accident.
    const TEST_TASK_POINTS: u32 = 0x0A0B_0C0D;

    /// #955: the trailer after `item_link` is **5** bytes — a `u32` `Points` plus a `u8`
    /// `has_reward_selection` — not the 4 of the trailer struct in the RoF2 patch's own nested
    /// namespace. Three descriptions used to disagree — the doc said 5, a code comment said 4, the
    /// parser read none — and none had been derived. See [`TASK_DESCRIPTION_TRAILER_LEN`] for the
    /// derivation.
    ///
    /// This pins the size in **both** directions, which is what makes 5 falsifiable rather than
    /// merely asserted:
    /// * a 5-byte trailer parses whole and leaves the buffer exactly empty, and
    /// * dropping ONE byte — i.e. the 4-byte `Points`-only shape — must NOT be accepted as a
    ///   trailer. If it were, `Points` would be read from a packet that never carried a complete
    ///   one.
    #[test]
    fn task_description_trailer_is_five_bytes_not_four() {
        let full = build_task_description(TaskDescription {
            seq: 3, task_id: 500, title: "Kill Rats", desc: "Kill 5 rats", coin: 10, xp: 200, reward_text: "reward!", item_link: "",
        });

        let f = parse_task_description(&full);
        assert_eq!(f.trailer, Some((TEST_TASK_POINTS, 0)), "5-byte trailer must parse whole");
        assert_eq!(f.trailing_bytes, 0, "nothing follows the trailer on the RoF2 wire");

        // The 4-byte candidate: Points present, has_reward_selection absent.
        let four = &full[..full.len() - 1];
        let f4 = parse_task_description(four);
        assert_eq!(f4.trailer, None, "a 4-byte remainder is a SHORT packet, not a Points-only trailer");
        assert_eq!(f4.trailing_bytes, 4, "the 4 unread bytes must be reported, not silently consumed");
    }

    /// The body ends exactly `TASK_DESCRIPTION_TRAILER_LEN` bytes before the end of a well-formed
    /// packet — a *net-length* check on the body, independent of the trailer read, so neither can
    /// absorb the other's error.
    ///
    /// **What the length check alone does NOT catch, measured.** A fixed-field size error that sits
    /// immediately before a NUL-terminated field is absorbed by that field's terminator scan: the
    /// cursor lands one byte late, the `cstr` stops at the same NUL, and the net body length is
    /// unchanged. Widening `open_window`'s `skip(1)` to `skip(2)` in [`parse_task_description`]
    /// leaves every length assertion here green. The string equality assertions below are what make
    /// that mutant RED, so they are load-bearing, not decoration — do not "simplify" them away.
    #[test]
    fn task_description_body_ends_five_bytes_before_end() {
        let full = build_task_description(TaskDescription {
            seq: 7, task_id: 501, title: "Slay Gnolls", desc: "Slay 5 gnolls", coin: 1, xp: 2, reward_text: "R", item_link: "",
        });
        let body_only = &full[..full.len() - TASK_DESCRIPTION_TRAILER_LEN];
        let f = parse_task_description(body_only);
        assert_eq!(f.task_id, 501, "the body alone must still decode");
        // Field alignment, not just field count: a cstr absorbs a preceding size error silently.
        assert_eq!(f.title, "Slay Gnolls", "title must start on the byte the header ends on");
        assert_eq!(f.description, "Slay 5 gnolls", "description must start where Data1 ends");
        assert_eq!(f.coin_reward, 1, "Data2 must be read at its own offset, not a shifted one");
        assert_eq!(f.xp_reward, 2);
        assert_eq!(f.trailer, None);
        assert_eq!(f.trailing_bytes, 0, "body consumes the payload exactly up to the trailer");
    }

    #[test]
    fn apply_task_description_parses_reward_item_and_sequence_number() {
        let mut gs = GameState::new();
        let body = "0".repeat(SAY_LINK_BODY_SIZE);
        let item_link = format!("\x12{body}Rusty Dagger\x12");
        let p = build_task_description(TaskDescription {
            seq: 3, task_id: 500, title: "Kill Rats", desc: "Kill 5 rats", coin: 10, xp: 200, reward_text: "reward!", item_link: &item_link,
        });
        apply_task_description(&mut gs, &p);
        let task = gs.tasks.get(&500).expect("task inserted");
        assert_eq!(task.sequence_number, 3);
        assert_eq!(task.title, "Kill Rats");
        assert_eq!(task.coin_reward, 10);
        assert_eq!(task.xp_reward, 200);
        assert_eq!(task.reward_item_text, "Rusty Dagger");
        assert_eq!(task.status, TaskStatus::Active);
    }

    /// Behavior-change guard (cleanup #4): a truncated OP_TaskDescription — a fixed-layout,
    /// single-record decoder — now PANICS via the `WireReader` instead of silently decoding a
    /// zeroed/garbage task (the old `rd_u32`/`rd_cstr` silent-0 idiom). The panic names the packet
    /// context so the crash is instantly diagnosable (agent-honesty invariant).
    #[test]
    #[should_panic(expected = "wire[OP_TaskDescription]")]
    fn apply_task_description_truncated_panics() {
        let mut gs = GameState::new();
        // A valid header needs seq(4)+task_id(4)+open(1)+type(4)+reward(4)=17 bytes before the title
        // cstr; give it only 6 so the second u32 read runs off the end.
        apply_task_description(&mut gs, &[1, 0, 0, 0, 2, 0]);
    }

    // ── #889: OP_TaskActivity, both RoF2 wire forms ─────────────────────────────────────────
    // The two builders below are transcriptions of the emulator's own serialisers. Keeping them
    // as *encoders* (rather than a hex blob) is what makes the decoder's layout falsifiable: a
    // wrong offset here would have to be wrong in the same direction in both files to pass.

    /// `SerializeBuffer::WriteLengthString` (`eqemu:common/serialize_buffer.h@491b1edd1:194-203`) — u32 count then
    /// raw bytes, NO NUL.
    fn ser_length_string(p: &mut Vec<u8>, s: &str) {
        p.extend_from_slice(&(s.len() as u32).to_le_bytes());
        p.extend_from_slice(s.as_bytes());
    }
    /// `SerializeBuffer::WriteString` (`eqemu:common/serialize_buffer.h@491b1edd1:174-181`) — NUL-terminated.
    fn ser_cstr(p: &mut Vec<u8>, s: &str) {
        p.extend_from_slice(s.as_bytes());
        p.push(0);
    }

    /// `TaskManager::SendTaskActivityLong` (`eqemu:zone/task_manager.cpp@491b1edd1:989-1014`) followed by
    /// `ActivityInformation::SerializeObjective` (`eqemu:common/tasks.h@491b1edd1:141-189`), RoF+ branch.
    #[allow(clippy::too_many_arguments)]
    fn build_task_activity_long(
        task_id: u32, activity_id: u32, activity_type: i32, optional: bool,
        target_name: &str, item_list: &str, goal_count: u32,
        skill_list: &str, spell_list: &str, zones: &str,
        description_override: &str, done_count: u32,
    ) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&7u32.to_le_bytes());            //  0 client_task_index
        p.extend_from_slice(&2u32.to_le_bytes());            //  4 task_type (Quest)
        p.extend_from_slice(&task_id.to_le_bytes());         //  8
        p.extend_from_slice(&activity_id.to_le_bytes());     // 12
        p.extend_from_slice(&1u32.to_le_bytes());            // 16 list_group
        // ── SerializeObjective ──
        p.extend_from_slice(&activity_type.to_le_bytes());   // 20 i32 activity_type
        p.push(u8::from(optional));                          // 24 i8  optional  (RoF+: ONE byte)
        p.extend_from_slice(&0u32.to_le_bytes());            // 25 i32 0 (dead request type)
        ser_cstr(&mut p, target_name);                       // 29 cstr target_name
        ser_length_string(&mut p, item_list);
        p.extend_from_slice(&goal_count.to_le_bytes());
        ser_length_string(&mut p, skill_list);
        ser_length_string(&mut p, spell_list);
        ser_cstr(&mut p, zones);
        p.extend_from_slice(&0u32.to_le_bytes());            // dz_switch_id
        ser_cstr(&mut p, description_override);
        p.extend_from_slice(&done_count.to_le_bytes());
        p.push(1);                                           // WriteInt8(1), unknown
        ser_cstr(&mut p, zones);                             // zones again (RoF+ only)
        p
    }

    /// `TaskManager::SendTaskActivityShort` (`eqemu:zone/task_manager.cpp@491b1edd1:972-987`) — 6×u32 + 1×u8.
    fn build_task_activity_short(task_id: u32, activity_id: u32, optional: bool) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&7u32.to_le_bytes());        //  0 client_task_index
        p.extend_from_slice(&2u32.to_le_bytes());        //  4 task_type
        p.extend_from_slice(&task_id.to_le_bytes());     //  8
        p.extend_from_slice(&activity_id.to_le_bytes()); // 12
        p.extend_from_slice(&1u32.to_le_bytes());        // 16 list_group
        p.extend_from_slice(&0xffff_ffffu32.to_le_bytes()); // 20 literal sentinel
        p.push(u8::from(optional));                      // 24 optional
        p
    }

    fn only_activity(gs: &GameState, task_id: u32) -> ActivityProgress {
        let t = gs.tasks.get(&task_id).expect("task inserted");
        assert_eq!(t.activities.len(), 1, "exactly one activity expected");
        t.activities[0].progress.clone()
    }

    /// The fixture builder agrees with the emulator on the SHORT form's length — 25 bytes is
    /// `EQApplicationPacket(OP_TaskActivity, 25)` at `eqemu:zone/task_manager.cpp@491b1edd1:978`, and it is the
    /// `buffer 25 bytes` in #889's panic log.
    #[test]
    fn short_form_is_exactly_25_bytes() {
        assert_eq!(build_task_activity_short(5740, 2, false).len(), TASK_ACTIVITY_SHORT_LEN);
        assert_eq!(TASK_ACTIVITY_SHORT_LEN, 25);
    }

    /// The claim that licenses dispatching on LENGTH: the smallest possible long form (every
    /// string empty, every LengthString zero-length) is 58 bytes, so it can never be mistaken for
    /// the 25-byte short form. Measured from the serialiser transcription, not asserted by hand.
    #[test]
    fn long_form_minimum_is_58_bytes() {
        let minimal = build_task_activity_long(1, 0, 0, false, "", "", 0, "", "", "", "", 0);
        assert_eq!(minimal.len(), TASK_ACTIVITY_LONG_MIN_LEN);
        assert_eq!(TASK_ACTIVITY_LONG_MIN_LEN, 58);
        const { assert!(TASK_ACTIVITY_LONG_MIN_LEN > TASK_ACTIVITY_SHORT_LEN) };
        // …and it still decodes, so "minimum" is a real packet, not an impossible one.
        let mut gs = GameState::new();
        apply_task_activity(&mut gs, &minimal);
        assert!(matches!(only_activity(&gs, 1), ActivityProgress::Known { .. }));
    }

    /// #889 regression, direction 1 — the long form decodes to the REAL numbers and the WHOLE
    /// target name (previously `goal_count: 83886080` and `"nt Rattlesnakes"`).
    #[test]
    fn long_form_decodes_real_goal_count_and_whole_target_name() {
        let mut gs = GameState::new();
        let p = build_task_activity_long(
            5740, 0, 2, false, "Giant Rattlesnakes", "", 5, "-1", "0", "innothule", "", 3,
        );
        apply_task_activity(&mut gs, &p);
        match only_activity(&gs, 5740) {
            ActivityProgress::Known { activity_type, target, description, done_count, goal_count, optional } => {
                assert_eq!(goal_count, 5, "the real goal count, not 0x05000000");
                assert_eq!(done_count, 3, "the real done count, not string bytes");
                assert_eq!(target, "Giant Rattlesnakes", "whole name, not truncated by 3 chars");
                assert_eq!(activity_type, 2);
                assert_eq!(description, "");
                assert!(!optional);
            }
            other => panic!("expected Known, got {other:?}"),
        }
    }

    /// The `LengthString` reader must consume `u32 len` + exactly `len` bytes. A NON-empty
    /// `item_list` is the case that separates it from a `cstr` read most sharply: a cstr would
    /// scan for a NUL that is not there and swallow the rest of the packet. Empty and non-empty
    /// item lists must both leave `goal_count` correct.
    #[test]
    fn length_strings_are_consumed_by_count_not_by_nul() {
        for (item_list, skill_list, spell_list) in
            [("", "-1", "0"), ("13005|13006", "-1", "0"), ("", "42;43", "1234;1235")]
        {
            let mut gs = GameState::new();
            let p = build_task_activity_long(
                5740, 0, 1, false, "Priestess Ghanlia", item_list, 7,
                skill_list, spell_list, "innothule", "", 2,
            );
            apply_task_activity(&mut gs, &p);
            match only_activity(&gs, 5740) {
                ActivityProgress::Known { goal_count, done_count, target, .. } => {
                    assert_eq!(goal_count, 7, "item_list {item_list:?}");
                    assert_eq!(done_count, 2, "item_list {item_list:?}");
                    assert_eq!(target, "Priestess Ghanlia", "item_list {item_list:?}");
                }
                other => panic!("expected Known for item_list {item_list:?}, got {other:?}"),
            }
        }
    }

    /// The oracle for the layout: replaying the PRE-#889 field order over a fixture built from the
    /// emulator's serialiser reproduces the values the issue captured live
    /// (`goal_count: 83886080` = `0x05000000`, target `"nt Rattlesnakes"`).
    ///
    /// **Only half of this is a prediction — read the two halves differently.**
    ///   * The two `goal_count` values ARE a prediction. `0x05000000` and `0x01000000` are
    ///     structural: a small integer whose least-significant byte has landed in byte 3. No choice
    ///     of fixture string can produce them, so this half is a real check on the diagnosis.
    ///   * The two target strings are a **fit, not a prediction**. The fixture names
    ///     `"Giant Rattlesnakes"` and `"0002"` were chosen *because* losing three leading
    ///     characters turns them into the issue's `"nt Rattlesnakes"` and `"2"` — and *any* name
    ///     would yield *some* three-character truncation. Rename the fixture and those two
    ///     assertions stop matching with neither the fixture nor the diagnosis being wrong. They
    ///     are regression pins on "three characters were lost from the front", nothing more.
    ///
    /// The old order was 8×u32, then cstr, cstr, u32 — i.e. TWO independent errors, and this test
    /// is what makes the split between them measured rather than argued:
    ///   * the 8th u32 put `target_name` at offset 32 instead of 29 (the RoF+ 1-byte `optional`
    ///     read as a u32) — that alone truncates the NAME by three characters and then re-syncs at
    ///     the string's NUL;
    ///   * the second `cstr` read the `LengthString` `item_list` (`00 00 00 00` when empty) as a
    ///     C string, consuming ONE byte instead of four — that alone is what shifted `goal_count`.
    ///     Fixing only the header would have left `goal_count` reading `0x05000000`.
    #[test]
    fn pre_fix_layout_reproduces_the_issue_889_values() {
        let p = build_task_activity_long(
            5740, 0, 2, false, "Giant Rattlesnakes", "", 5, "-1", "0", "innothule", "", 3,
        );
        let mut r = WireReader::new(&p, "old");
        for _ in 0..8 { r.u32(); }            // the old 32-byte "header"
        let mob_name = r.cstr();              // read at offset 32 instead of 29
        let _item_name = r.cstr();
        let goal_count = r.u32();
        assert_eq!(mob_name, "nt Rattlesnakes",
            "three leading characters lost — a pin on the skew, NOT a prediction: the fixture name \
             was chosen to truncate to the issue's string (see this test's doc comment)");
        assert_eq!(goal_count, 83_886_080, "0x05000000 — the issue's captured goal_count");
        assert_eq!(goal_count, 0x0500_0000);
        // And the same skew on a goal count of 1 gives the other value the issue recorded.
        let p1 = build_task_activity_long(5745, 0, 4, false, "0002", "", 1, "-1", "0", "", "", 0);
        let mut r1 = WireReader::new(&p1, "old");
        for _ in 0..8 { r1.u32(); }
        assert_eq!(r1.cstr(), "2",
            "same three-character skew on a 4-char fixture — again a pin, not a prediction");
        let _item = r1.cstr();
        assert_eq!(r1.u32(), 16_777_216, "0x01000000 — the issue's captured goal_count");

        // The half-fix trap, measured: correct the 29-byte header but keep reading item_list as a
        // cstr, and the NAME comes back whole while goal_count is STILL 0x05000000. A fixer who
        // stopped here would see a plausible name and conclude the offset was still wrong.
        let mut half = WireReader::new(&p, "header-fixed-only");
        for _ in 0..6 { half.u32(); }         // 0..24, incl. activity_type
        half.u8();                            // 24 optional — correctly ONE byte now
        half.u32();                           // 25..29 dead i32
        assert_eq!(half.cstr(), "Giant Rattlesnakes", "header fix alone repairs the NAME");
        let _item_name_as_cstr = half.cstr(); // the LengthString bug, still present
        assert_eq!(half.u32(), 83_886_080, "…but goal_count is unchanged at 0x05000000");
    }

    /// #889 regression, direction 2 — the 25-byte short form. Before the fix this PANICKED the
    /// `eq-net` thread ("required u32 read at offset 24 needs 4 byte(s) but only 1 remain
    /// (buffer 25 bytes)") on every zone-in. It must now decode, and it must decode to something
    /// that CANNOT be read as a real objective with zero progress.
    #[test]
    fn short_form_decodes_as_locked_and_never_panics() {
        let mut gs = GameState::new();
        let p = build_task_activity_short(5740, 2, false);
        assert_eq!(p.len(), 25);
        apply_task_activity(&mut gs, &p); // pre-#889: panic here
        assert_eq!(only_activity(&gs, 5740), ActivityProgress::Locked { optional: false });
    }

    /// Two independent derivations of this layout proposed two different short/long
    /// discriminators — payload length and the `0xffffffff` at offset 20. Neither is trusted
    /// alone: a packet on which they DISAGREE is `Undecodable`, in both directions. Neither of
    /// these packets is something EQEmu emits; the point is that if one derivation is wrong the
    /// result is a visible refusal, not a confidently mis-decoded objective.
    #[test]
    fn the_two_short_form_discriminators_must_agree() {
        // Right length, wrong marker.
        let mut short_no_marker = build_task_activity_short(5740, 1, false);
        short_no_marker[20..24].copy_from_slice(&2u32.to_le_bytes());
        let mut gs = GameState::new();
        apply_task_activity(&mut gs, &short_no_marker);
        match only_activity(&gs, 5740) {
            ActivityProgress::Undecodable { reason } =>
                assert!(reason.contains("without the 0xffffffff"), "{reason}"),
            other => panic!("expected Undecodable, got {other:?}"),
        }

        // Right marker, wrong length. (`activity_type` cannot be 0xffffffff from EQEmu — the DB
        // column is a uint8_t — so this shape is a contradiction, not a real long form.)
        let long_with_marker = build_task_activity_long(
            5741, 1, -1, false, "Something Hidden", "", 4, "-1", "0", "", "", 1);
        assert_ne!(long_with_marker.len(), TASK_ACTIVITY_SHORT_LEN);
        apply_task_activity(&mut gs, &long_with_marker);
        match only_activity(&gs, 5741) {
            ActivityProgress::Undecodable { reason } =>
                assert!(reason.contains("not 25"), "{reason}"),
            other => panic!("expected Undecodable, got {other:?}"),
        }
    }

    /// `activity_type` is `enum class TaskActivityType : int32_t` (`eqemu:common/tasks.h@491b1edd1:46`) written
    /// with `WriteInt32` (`:152`). Reading it unsigned would report any negative type as a
    /// ~4-billion id in `/v1/quests/log` — the same class of confident-nonsense number #889 is
    /// about. (EQEmu's own `uint8_t` DB column means the live range is 0..=255, so this pins the
    /// *declared* wire contract, not an observed packet.)
    #[test]
    fn activity_type_is_read_as_signed() {
        let mut gs = GameState::new();
        // -2 rather than -1, so the short-form sentinel is not involved at all.
        let p = build_task_activity_long(5740, 0, -2, false, "X", "", 1, "-1", "0", "", "", 0);
        apply_task_activity(&mut gs, &p);
        match only_activity(&gs, 5740) {
            ActivityProgress::Known { activity_type, .. } => assert_eq!(activity_type, -2),
            other => panic!("expected Known, got {other:?}"),
        }
    }

    /// `TaskActivityType::None` (0). `SerializeObjective` has no branch on the type except
    /// GiveCash, so the server still writes the whole body — this pins that eqoxide reads it
    /// rather than treating type 0 as a second early-terminating form. See the PR discussion:
    /// what the *native* client does with a type-0 row is not established here.
    #[test]
    fn activity_type_zero_still_carries_a_full_body() {
        let mut gs = GameState::new();
        let p = build_task_activity_long(
            5740, 0, 0, false, "Cleared Step", "", 2, "-1", "0", "", "", 1);
        assert!(p.len() >= TASK_ACTIVITY_LONG_MIN_LEN);
        apply_task_activity(&mut gs, &p);
        match only_activity(&gs, 5740) {
            ActivityProgress::Known { activity_type, target, goal_count, done_count, .. } => {
                assert_eq!(activity_type, 0);
                assert_eq!(target, "Cleared Step");
                assert_eq!((done_count, goal_count), (1, 2));
            }
            other => panic!("expected Known, got {other:?}"),
        }
    }

    /// `optional` is the one field BOTH wire forms carry beyond the ids, and it is the single byte
    /// whose mis-sizing (u32 instead of i8) caused the 3-byte header skew. Pin it in both forms.
    #[test]
    fn optional_flag_is_decoded_in_both_forms() {
        let mut gs = GameState::new();
        apply_task_activity(&mut gs, &build_task_activity_short(5740, 0, true));
        assert_eq!(only_activity(&gs, 5740), ActivityProgress::Locked { optional: true });
        let mut gs = GameState::new();
        apply_task_activity(&mut gs, &build_task_activity_short(5740, 0, false));
        assert_eq!(only_activity(&gs, 5740), ActivityProgress::Locked { optional: false });
        let mut gs = GameState::new();
        apply_task_activity(&mut gs, &build_task_activity_long(
            5740, 0, 2, true, "Rats", "", 3, "-1", "0", "", "", 0));
        match only_activity(&gs, 5740) {
            ActivityProgress::Known { optional, goal_count, .. } => {
                assert!(optional);
                assert_eq!(goal_count, 3, "the optional byte did not shift the fields after it");
            }
            other => panic!("expected Known, got {other:?}"),
        }
    }

    /// A progress update replaces the same activity_id in place rather than appending, and
    /// activities stay sorted by id.
    #[test]
    fn activities_upsert_by_id_and_stay_sorted() {
        let mut gs = GameState::new();
        apply_task_activity(&mut gs, &build_task_activity_long(
            5740, 2, 2, false, "Sand Scarabs", "", 5, "-1", "0", "", "", 0));
        apply_task_activity(&mut gs, &build_task_activity_short(5740, 1, false));
        apply_task_activity(&mut gs, &build_task_activity_long(
            5740, 2, 2, false, "Sand Scarabs", "", 5, "-1", "0", "", "", 4));
        let t = &gs.tasks[&5740];
        assert_eq!(t.activities.len(), 2, "the update replaced, it did not append");
        assert_eq!(t.activities.iter().map(|a| a.activity_id).collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(t.activities[0].progress, ActivityProgress::Locked { optional: false });
        match &t.activities[1].progress {
            ActivityProgress::Known { done_count, .. } => assert_eq!(*done_count, 4),
            other => panic!("expected Known, got {other:?}"),
        }
    }

    /// A packet that names a task but whose objective body is malformed is reported as
    /// undecodable — not dropped silently, not guessed at, and not fatal.
    #[test]
    fn malformed_long_form_is_recorded_as_undecodable() {
        let mut gs = GameState::new();
        let full = build_task_activity_long(
            5740, 0, 2, false, "Giant Rattlesnakes", "", 5, "-1", "0", "", "", 3);
        // Truncated mid-objective: header intact, long enough to be a long form, body cut short.
        let cut = full.len() - 5;
        assert!(cut > TASK_ACTIVITY_LONG_MIN_LEN);
        apply_task_activity(&mut gs, &full[..cut]);
        match only_activity(&gs, 5740) {
            ActivityProgress::Undecodable { reason } => assert!(reason.contains("ran out"), "{reason}"),
            other => panic!("expected Undecodable, got {other:?}"),
        }
        // Between the two forms: attributable, but matching neither documented layout.
        apply_task_activity(&mut gs, &full[..30]);
        match only_activity(&gs, 5740) {
            ActivityProgress::Undecodable { reason } =>
                assert!(reason.contains("neither"), "{reason}"),
            other => panic!("expected Undecodable, got {other:?}"),
        }
        // Trailing junk: every field present but the payload is not consumed exactly.
        let mut extra = full.clone();
        extra.extend_from_slice(&[0xAA; 3]);
        apply_task_activity(&mut gs, &extra);
        match only_activity(&gs, 5740) {
            ActivityProgress::Undecodable { reason } => assert!(reason.contains("trailing"), "{reason}"),
            other => panic!("expected Undecodable, got {other:?}"),
        }
    }

    /// A packet too short to even say WHICH task it is about is dropped, not attributed to a
    /// guess. `task_id == 0` likewise (it is the "no task" sentinel the old code also rejected).
    #[test]
    fn unattributable_packets_are_dropped_not_guessed() {
        let mut gs = GameState::new();
        for len in 0..20usize {
            apply_task_activity(&mut gs, &vec![0xEEu8; len]);
        }
        assert!(gs.tasks.is_empty(), "no task invented from a headerless packet");
        let mut zero = build_task_activity_short(0, 0, false);
        zero[8..12].copy_from_slice(&0u32.to_le_bytes());
        apply_task_activity(&mut gs, &zero);
        assert!(gs.tasks.is_empty(), "task_id 0 is not a task");
    }

    /// Longest payload length the panic sweep probes. Well past `TASK_ACTIVITY_LONG_MIN_LEN` and
    /// past the 98-byte real fixture, so every family covers "too short for either form", "long
    /// enough to enter the long parser" and "long enough to be truncated anywhere in the body".
    const PANIC_SWEEP_MAX_LEN: usize = 300;

    /// Where a probe **actually landed**, read back from `parse_task_activity`'s own output and
    /// re-derived from the probe bytes — never assumed from how the probe was built.
    ///
    /// This exists because a probe *count* is not a reach measurement. Round 1 of #944 measured
    /// that the original "hostile body" family (`0xFF` from offset 20 onward) reached **nothing**:
    /// `0xFF` at offset 20 *is* `TASK_ACTIVITY_SHORT_SENTINEL`, so every one of those probes was
    /// refused at the discriminator and the family engineered to stress the ~4 GiB `LengthString`
    /// case was the one family structurally incapable of reaching it. The comment claiming
    /// otherwise had never been run. That is #778's lesson: a guard needs a REACH control, not a
    /// positive control that passes.
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
    enum Landing {
        /// `parse_task_activity` returned `None` — under 20 bytes, or `task_id == 0`.
        Unattributable,
        /// Short form accepted; `parse_long_objective` never called.
        Locked,
        /// Refused at the length/sentinel discriminator; `parse_long_objective` never called.
        RefusedAtDiscriminator,
        /// Entered `parse_long_objective`, but ran out of bytes **before** consuming an
        /// `item_list` `LengthString` count (typically an unterminated `target_name`).
        LongParserShallow,
        /// Entered `parse_long_objective`, consumed the `item_list` `LengthString` count, and that
        /// count named more bytes than the payload holds — i.e. the `try_bytes` refusal that
        /// mutant G (`try_bytes` → the panicking `bytes`) turns into a panic. **This is the
        /// landing site the whole panic property actually rests on.**
        RefusedAnOversizedItemList,
        /// Got past the `item_list` count some other way: a short-enough count, a later field
        /// running out, trailing bytes, or a full decode.
        LongParserDeep,
    }

    /// Classify one probe. The only inputs are the parser's public output and the probe bytes, so
    /// this measures the real code path rather than restating the probe's intent.
    fn landing_of(probe: &[u8]) -> Landing {
        let Some((_, act)) = parse_task_activity(probe) else { return Landing::Unattributable };
        let reason = match &act.progress {
            ActivityProgress::Locked { .. } => return Landing::Locked,
            ActivityProgress::Known { .. } => return Landing::LongParserDeep,
            ActivityProgress::Undecodable { reason } => reason.clone(),
        };
        // "N trailing byte(s) after…" means every field decoded. "ran out of bytes at offset P of
        // L decoding the long form" is the ONLY reason emitted from inside the long parser's
        // failure path, and it publishes the exact cursor position. Every other reason is a
        // discriminator refusal raised before `parse_long_objective` was ever called.
        //
        // Both markers are the parser's OWN constants, not copies of its prose — reword either
        // message and the emitter and this classifier move together, so a reword cannot silently
        // downgrade a deep landing to `RefusedAtDiscriminator` and lower the reach floors.
        if reason.contains(crate::packet_handler::UNDECODABLE_TRAILING_MARKER) {
            return Landing::LongParserDeep;
        }
        let Some(rest) = reason.strip_prefix(crate::packet_handler::UNDECODABLE_RAN_OUT_PREFIX)
        else {
            return Landing::RefusedAtDiscriminator;
        };
        let stop: usize = rest.split(' ').next().unwrap().parse().expect("offset in reason");

        // Re-derive where the `item_list` LengthString lives from the BYTES: `target_name` is a
        // cstr starting at 29, so its NUL is the first zero byte at index >= 29 and the four-byte
        // count sits immediately after it.
        //
        // Precisely: the `item_list` offset is derived per-probe and is NOT written down — it
        // depends on the probe's own name length, which this classifier cannot know in advance.
        // The start-of-name offset `29` IS written down (twice, below); it is a fixed constant of
        // the layout — 20 + `activity_type:i32` + `optional:u8` + `request_type:i32` — and is not
        // derived here. If that part of the layout ever changes, this classifier must change with
        // it (`long_form_minimum_is_58_bytes` and the round-trip tests pin the layout itself).
        let Some(nul) = probe.iter().skip(29).position(|&b| b == 0).map(|i| i + 29) else {
            return Landing::LongParserShallow; // no NUL ⇒ try_cstr refused; no count was read
        };
        let count_end = nul + 5;
        if stop < count_end { return Landing::LongParserShallow; }
        if stop == count_end {
            let count = u32::from_le_bytes(probe[nul + 1..count_end].try_into().unwrap()) as usize;
            // The cursor stopped exactly where the count ended, so the failing read was either
            // `try_bytes(count)` (count > what remains) or the `goal_count` u32 after a zero-byte
            // payload. Only the former is the oversized-LengthString refusal.
            if count > probe.len() - count_end { return Landing::RefusedAnOversizedItemList; }
        }
        Landing::LongParserDeep
    }

    /// Hostile body that **enters the long parser and dies on an unterminated `cstr`**: a valid
    /// 20-byte header, a plausible `activity_type` at 20..24 (so the short-form sentinel does *not*
    /// fire), then `0xFF` to the end — no NUL exists at or after offset 29, so `target_name` can
    /// never terminate.
    fn build_hostile_unterminated(len: usize) -> Vec<u8> {
        let mut p = build_task_activity_short(5740, 0, false)[..20].to_vec();
        p.extend_from_slice(&2i32.to_le_bytes()); // 20..24 activity_type — NOT 0xffffffff
        p.resize(len.max(p.len()), 0xFF);
        p
    }

    /// Hostile body that **enters the long parser and makes `item_list` claim ~4 GiB**: valid
    /// header, plausible `activity_type`, an empty NUL-terminated `target_name` at offset 29, then
    /// `0xFF` — so the four bytes after the NUL are the count `0xffffffff` and `try_bytes` is asked
    /// for 4294967295 bytes with at most a few hundred available.
    ///
    /// Returns the payload **and the offset at which the parser must stop**, so the reach
    /// assertion is derived from the construction instead of from a hand-written number.
    fn build_hostile_oversized_item_list(len: usize) -> (Vec<u8>, usize) {
        let mut p = build_task_activity_short(5740, 0, false)[..20].to_vec();
        p.extend_from_slice(&2i32.to_le_bytes());          // 20..24 activity_type
        p.push(0xFF);                                      // 24     optional
        p.extend_from_slice(&0xffff_ffffu32.to_le_bytes()); // 25..29 dead request_type
        p.push(0);                                         // 29     target_name = "" (the NUL)
        let count_at = p.len();                            // 30
        p.resize(len.max(count_at + 4), 0xFF);             // 30..34 = 0xffffffff, then filler
        (p, count_at + 4)
    }

    /// The round-1 finding, kept as an executable record rather than as prose that could rot again.
    ///
    /// #944's first revision built its "hostile body" family as a valid 20-byte header followed by
    /// `0xFF` to the end, with the in-source comment "0xFF everywhere makes every LengthString
    /// claim ~4 GiB and leaves every cstr unterminated". That was never run. It is false, and
    /// self-defeatingly so: `0xFF` at offset 20 **is** `TASK_ACTIVITY_SHORT_SENTINEL`, so every
    /// such probe is refused at the discriminator and the family engineered to stress the ~4 GiB
    /// `LengthString` case is the one family structurally incapable of reaching it.
    ///
    /// This asserts the *zero*, so a future edit that reverts either hostile builder to a plain
    /// `0xFF` fill goes red here with the reason, instead of silently testing nothing.
    #[test]
    fn an_all_0xff_body_reaches_nothing_because_0xff_at_offset_20_is_the_short_form_sentinel() {
        let mut entered_long_parser: Vec<(usize, Landing)> = Vec::new();
        for len in 0..=PANIC_SWEEP_MAX_LEN {
            // Verbatim reconstruction of the round-1 builder.
            let mut old_hostile = build_task_activity_short(5740, 0, false)[..20].to_vec();
            old_hostile.resize(len.max(20), 0xFF);
            let landing = landing_of(&old_hostile);
            if !matches!(landing,
                Landing::Unattributable | Landing::Locked | Landing::RefusedAtDiscriminator) {
                entered_long_parser.push((len, landing));
            }
        }
        assert_eq!(entered_long_parser, Vec::new(),
            "an all-0xFF body cannot reach the long-form parser: 0xFF at offset 20 is the \
             short-form sentinel, so it is refused at the discriminator every time");
        // …and the replacement families do reach, over the same length sweep. Control for the
        // control: without this, the assertion above is satisfied by a builder that reaches
        // nothing for an unrelated reason.
        assert_eq!(landing_of(&build_hostile_unterminated(PANIC_SWEEP_MAX_LEN)),
            Landing::LongParserShallow);
        assert_eq!(landing_of(&build_hostile_oversized_item_list(PANIC_SWEEP_MAX_LEN).0),
            Landing::RefusedAnOversizedItemList);
    }

    /// **Universal:** no OP_TaskActivity payload of any length or content can panic the parser.
    ///
    /// This is the property #889's denial-of-service violated — the net thread died on a packet
    /// the server sends as a matter of course. It is checked exhaustively over lengths
    /// `0..=PANIC_SWEEP_MAX_LEN` against five constant fills and two deliberately *reaching*
    /// hostile bodies, plus every prefix of a real long-form fixture, plus a deterministic
    /// pseudorandom sweep. `parse_task_activity` uses only non-panicking `try_*` reads, which is
    /// *why* this holds; the test is what makes a later edit that reintroduces a panicking read
    /// fail loudly instead of at zone-in.
    ///
    /// ## Two separate guards, because they check different things
    ///
    /// * `checked` is a **probe-count tripwire**: it fails if a sweep silently stops running.
    /// * The [`Landing`] tallies are the **reach control**: they fail if the probes still run but
    ///   stop *arriving* where the property needs them to. Round 1 found the difference matters —
    ///   every constant fill and the then-"hostile" family were refused at the discriminator, so
    ///   the whole ~4 GiB `LengthString` guarantee was carried by luck of the xorshift RNG. Both
    ///   hostile families below now land in the long parser by construction, and the
    ///   `RefusedAnOversizedItemList` count is asserted exactly, not floored at a guess.
    ///
    /// Run with `-- --nocapture` to print the measured per-family landing table.
    #[test]
    fn no_payload_length_or_content_can_panic_the_parser() {
        let real = build_task_activity_long(
            5740, 0, 2, false, "Giant Rattlesnakes", "", 5, "-1", "0", "innothule", "x", 3);

        let mut checked = 0usize;
        let mut reach: std::collections::BTreeMap<(&'static str, Landing), usize> = Default::default();

        macro_rules! probe {
            ($family:expr, $bytes:expr) => {{
                let b: &[u8] = $bytes;
                let mut gs = GameState::new();
                apply_task_activity(&mut gs, b); // must simply return — THIS is the property
                let landing = landing_of(b);
                *reach.entry(($family, landing)).or_default() += 1;
                checked += 1;
                landing
            }};
        }

        // How many sweep lengths are long enough to reach `parse_long_objective` at all. Derived
        // from the loop bound and the parser's own minimum, not written down.
        let reaching_lengths =
            (0..=PANIC_SWEEP_MAX_LEN).filter(|&l| l >= TASK_ACTIVITY_LONG_MIN_LEN).count();

        // Constant fills across every length. These exercise the discriminator arms; per round 1
        // they do NOT reach the long-form body, and nothing here claims they do.
        for len in 0..=PANIC_SWEEP_MAX_LEN {
            for fill in [0x00u8, 0xFF, 0x41, 0x80, 0x01] {
                let family = match fill {
                    0x00 => "fill 0x00", 0xFF => "fill 0xFF", 0x41 => "fill 0x41",
                    0x80 => "fill 0x80", _ => "fill 0x01",
                };
                probe!(family, &vec![fill; len]);
            }
        }

        // Hostile family 1 — reaches the long parser and dies on an unterminated `target_name`.
        let mut unterminated_reached = 0usize;
        for len in 0..=PANIC_SWEEP_MAX_LEN {
            let p = build_hostile_unterminated(len);
            let landing = probe!("hostile: unterminated cstr", &p);
            if p.len() >= TASK_ACTIVITY_LONG_MIN_LEN {
                assert_eq!(landing, Landing::LongParserShallow,
                    "hostile-unterminated len {len} ({} bytes) must ENTER the long parser", p.len());
                unterminated_reached += 1;
            }
        }
        assert_eq!(unterminated_reached, reaching_lengths,
            "every long-enough unterminated-cstr probe must enter parse_long_objective");

        // Hostile family 2 — reaches the long parser AND performs the oversized LengthString read
        // that the panic property is really about. Asserted per probe against the offset the
        // builder itself reports, so no hand-written offset can drift.
        let mut oversized_reached = 0usize;
        for len in 0..=PANIC_SWEEP_MAX_LEN {
            let (p, must_stop_at) = build_hostile_oversized_item_list(len);
            let landing = probe!("hostile: 4 GiB item_list", &p);
            if p.len() >= TASK_ACTIVITY_LONG_MIN_LEN {
                assert_eq!(landing, Landing::RefusedAnOversizedItemList,
                    "hostile-oversized len {len} ({} bytes) must refuse an oversized LengthString",
                    p.len());
                let ActivityProgress::Undecodable { reason } =
                    parse_task_activity(&p).expect("attributable").1.progress
                else { panic!("expected Undecodable") };
                assert!(reason.contains(&format!("offset {must_stop_at} of {}", p.len())),
                    "must stop exactly where the builder put the 4 GiB count: {reason}");
                oversized_reached += 1;
            }
        }
        assert_eq!(oversized_reached, reaching_lengths,
            "every long-enough 4 GiB-item_list probe must perform the oversized LengthString read");

        // Every prefix of a real packet (the truncation family that produced the live panic).
        for n in 0..=real.len() {
            probe!("real prefix", &real[..n]);
        }
        // Deterministic pseudorandom sweep (xorshift64*), so content is not only the patterns
        // above. Its reach is incidental — it is a bonus, not the guarantee.
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state ^= state << 13; state ^= state >> 7; state ^= state << 17;
            state
        };
        for len in 0..=PANIC_SWEEP_MAX_LEN {
            let bytes: Vec<u8> = (0..len).map(|_| (next() >> 24) as u8).collect();
            probe!("xorshift", &bytes);
        }

        println!("── measured landing table (family × where the probe actually stopped) ──");
        for ((family, landing), n) in &reach {
            println!("REACH  {family:<28} {landing:<28} {n}", landing = format!("{landing:?}"));
        }
        let entered_long: usize = reach.iter()
            .filter(|((_, l), _)| !matches!(*l,
                Landing::Unattributable | Landing::Locked | Landing::RefusedAtDiscriminator))
            .map(|(_, n)| *n).sum();
        let oversized: usize = reach.iter()
            .filter(|((_, l), _)| *l == Landing::RefusedAnOversizedItemList)
            .map(|(_, n)| *n).sum();
        println!("REACH  TOTAL entered parse_long_objective: {entered_long}");
        println!("REACH  TOTAL oversized-item_list refusals: {oversized}");

        // Reach floors, both derived from the two deliberate families above (each contributes
        // exactly `reaching_lengths`). Any additional reach from the real-prefix or xorshift
        // families is a bonus these floors deliberately do not depend on.
        assert!(entered_long >= 2 * reaching_lengths,
            "reach control: only {entered_long} probes entered parse_long_objective, but the two \
             deliberate hostile families alone must contribute {}", 2 * reaching_lengths);
        assert!(oversized >= reaching_lengths,
            "reach control: only {oversized} probes performed an oversized LengthString read, but \
             the 4 GiB-item_list family alone must contribute {reaching_lengths}");

        assert_eq!(checked, 301 * 7 + (real.len() + 1) + 301,
            "every planned payload was probed");
    }

    fn build_completed_tasks(entries: &[(u32, &str, u32)]) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (id, title, time) in entries {
            p.extend_from_slice(&id.to_le_bytes());
            p.extend_from_slice(title.as_bytes()); p.push(0);
            p.extend_from_slice(&time.to_le_bytes());
        }
        p
    }

    #[test]
    fn apply_completed_tasks_parses_title_and_flips_status() {
        let mut gs = GameState::new();
        // Task 500 was already in the journal (arrived via OP_TaskDescription earlier).
        gs.tasks.insert(500, eqoxide_core::game_state::ActiveTask {
            task_id: 500, title: "Kill Rats".into(), status: TaskStatus::Active, ..Default::default()
        });
        let p = build_completed_tasks(&[(500, "Kill Rats", 1_700_000_000), (501, "Deliver Note", 1_700_000_100)]);
        apply_completed_tasks(&mut gs, &p);

        assert_eq!(gs.tasks.get(&500).unwrap().status, TaskStatus::Completed);
        // Task 501 was never seen via OP_TaskDescription — inserted as a stub, still flipped.
        let stub = gs.tasks.get(&501).expect("stub inserted for unseen completed task");
        assert_eq!(stub.status, TaskStatus::Completed);
        assert_eq!(stub.title, "Deliver Note");

        assert_eq!(gs.completed_task_history.len(), 2);
        assert_eq!(gs.completed_task_history[0].title, "Kill Rats");
        assert_eq!(gs.completed_task_history[0].completed_time, 1_700_000_000);
        assert_eq!(gs.completed_task_history[1].task_id, 501);
    }

    #[test]
    fn apply_completed_tasks_handles_truncated_packet_without_hanging() {
        let mut gs = GameState::new();
        // count says 5 entries but the buffer only has the count field — must not loop forever
        // or panic. `apply_completed_tasks` reads with `WireReader::try_*`, which returns `None`
        // (without advancing) rather than a value, and each read's `else` arm `break`s out of the
        // record loop. No partial record is pushed. (#981: this comment used to claim
        // `rd_u32`/`rd_cstr` "degrade to 0/empty" here — those macros live in `eqoxide-protocol`,
        // are not called by this function, and describing them here invented a silent-degradation
        // path the code does not have.)
        let p = 5u32.to_le_bytes().to_vec();
        apply_completed_tasks(&mut gs, &p);
        assert!(gs.completed_task_history.is_empty());
    }

    fn build_task_select_window(task_giver: u32, tasks: &[(u32, &str, &str, bool, u32)]) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&(tasks.len() as u32).to_le_bytes()); // task_count
        p.extend_from_slice(&2u32.to_le_bytes());                 // type = Quest
        p.extend_from_slice(&task_giver.to_le_bytes());
        for (task_id, title, desc, has_rewards, element_count) in tasks {
            p.extend_from_slice(&task_id.to_le_bytes());
            p.extend_from_slice(&0f32.to_le_bytes());   // reward_multiplier
            p.extend_from_slice(&0u32.to_le_bytes());   // duration
            p.extend_from_slice(&0u32.to_le_bytes());   // duration_code
            p.extend_from_slice(title.as_bytes()); p.push(0);
            p.extend_from_slice(desc.as_bytes()); p.push(0);
            p.push(if *has_rewards { 1 } else { 0 });
            p.extend_from_slice(&element_count.to_le_bytes());
        }
        p
    }

    #[test]
    fn apply_task_select_window_parses_offers() {
        let mut gs = GameState::new();
        let p = build_task_select_window(9001, &[
            (10, "Offer One", "Do a thing", true, 0),
            (11, "Offer Two", "Do another thing", false, 0),
        ]);
        apply_task_select_window(&mut gs, &p);
        assert_eq!(gs.task_offers.len(), 2);
        assert_eq!(gs.task_offers[0].task_id, 10);
        assert_eq!(gs.task_offers[0].npc_id, 9001);
        assert_eq!(gs.task_offers[0].title, "Offer One");
        assert!(gs.task_offers[0].has_rewards);
        assert!(!gs.task_offers[1].has_rewards);
    }

    #[test]
    fn apply_task_select_window_bails_out_on_nonzero_element_count() {
        let mut gs = GameState::new();
        let p = build_task_select_window(9001, &[
            (10, "Offer One", "Do a thing", true, 2), // unmodeled nested elements
        ]);
        apply_task_select_window(&mut gs, &p);
        assert!(gs.task_offers.is_empty(), "must not guess at the nested ActivityInformation layout");
    }

    #[test]
    fn apply_task_select_window_handles_truncated_packet_without_hanging() {
        let mut gs = GameState::new();
        // task_count says 100000 entries but the buffer only has the count field — must not hang
        // or panic. The `(len - 12) / 23` clamp reduces the count to 0 here, so no entry is read at
        // all. (#981: this comment used to claim `rd_u32`/`rd_cstr` "degrade to 0/empty" here —
        // this function reads with `WireReader::try_*` and now bails out on `None`; see
        // `apply_task_select_window_truncated_entry_publishes_no_offer`.)
        let p = 100000u32.to_le_bytes().to_vec();
        apply_task_select_window(&mut gs, &p);
        assert!(gs.task_offers.is_empty());
    }

    /// #981 (agent-honesty): a packet whose *last* entry is cut off mid-field must publish NO
    /// offer, not an offer with the missing fields defaulted. `gs.task_offers` is served verbatim
    /// on `GET /v1/quests/offers`, so a defaulted field is a fabricated fact reaching the agent.
    ///
    /// The payload below is two well-formed offers cut off immediately after the SECOND offer's
    /// title terminator, so `description` / `has_rewards` / `element_count` all run off the end.
    /// The truncation point matters: `try_cstr` does not advance on failure, so cutting *inside*
    /// the description instead makes the following `try_u32` read description bytes as a nonzero
    /// `element_count`, and the pre-existing "unmodeled nested elements" guard bails for an
    /// unrelated reason — masking the defect. Cutting at the terminator makes every remaining read
    /// return `None`, which is the case the old `.unwrap_or(0)`/`.unwrap_or_default()` idiom turned
    /// into a fabricated offer.
    ///
    /// Two other things this test pins so it cannot pass vacuously: the `(len-12)/23` clamp still
    /// admits 2 entries (so the clamp is not what rejects the packet), and the FIRST, entirely
    /// well-formed offer is dropped too — a half-decoded packet is discarded whole.
    #[test]
    fn apply_task_select_window_truncated_entry_publishes_no_offer() {
        let mut gs = GameState::new();
        let full = build_task_select_window(9001, &[
            (10, "Offer One", "Do a thing", true, 0),
            (11, "Offer Two", "Do another thing", true, 0),
        ]);
        // Drop the trailing description+NUL, has_rewards u8 and element_count u32 of offer two.
        let cut = &full[..full.len() - ("Do another thing".len() + 1 + 1 + 4)];
        // The clamp is not what rejects this: it still permits >= 2 entries.
        assert!((cut.len().saturating_sub(12)) / 23 >= 2, "clamp must not be the thing under test");
        apply_task_select_window(&mut gs, cut);
        assert!(
            gs.task_offers.is_empty(),
            "a truncated entry must yield no offers, got {:?}", gs.task_offers
        );
    }

    // ── RoF2 Death_Struct byte-layout tests ─────────────────────────────────────────────────────

    /// RoF2 / eq_packet_structs.h Death_Struct (no ENCODE in rof2.cpp — wire is server's layout):
    ///   /*000*/ uint32 spawn_id    ← the dying entity's id
    ///   /*004*/ uint32 killer_id
    ///   ... (32 bytes total)
    /// The handler must: (a) mark the correct entity dead, (b) set animation=115 (Lying).
    #[test]
    fn apply_death_marks_npc_dead_and_sets_lying_animation() {
        use super::apply_death;
        use eqoxide_core::game_state::Entity;
        let mut gs = GameState::new();
        gs.player_id = 1;
        // Register an NPC entity with id=42
        gs.world.entities.insert(42, Entity {
            walkspeed: 0.0,
            spawn_id: 42, name: "Orc Pawn".into(),
            x: 0.0, y: 0.0, z: 0.0, heading: 0.0, pose: Pose::Standing, gait: None, is_boat: false, flymode: 0,
            level: 5, is_npc: true, gender: 0, race: "ORC".into(), race_id: 54,
            cur_hp: 50, max_hp: 100, hp_pct: 50.0,
            dead: false,
            equipment: [0; 9], equipment_tint: [[0; 3]; 9],
            helm: 0, showhelm: 0,
            face: 0, hairstyle: 0, haircolor: 0, beard_color: 0, beard: 0, eye_color1: 0, eye_color2: 0, npc_tint_index: 0, motion: eqoxide_core::entity_motion::EntityMotion::default(), untargetable: false,
        });
        // Build a 32-byte Death_Struct payload: spawn_id=42, killer_id=1 (player)
        let mut pkt = [0u8; 32];
        pkt[0..4].copy_from_slice(&42u32.to_le_bytes());  // spawn_id  (bytes 0-3)
        pkt[4..8].copy_from_slice(&1u32.to_le_bytes());   // killer_id (bytes 4-7)
        apply_death(&mut gs, &pkt);
        let e = gs.world.entities.get(&42).expect("entity must remain in map after death");
        assert!(e.dead, "entity must be marked dead");
        assert_eq!(e.hp_pct, 0.0, "hp_pct must be zeroed");
        assert_eq!(e.pose, Pose::Lying, "animation must be set to 115 (Lying) for dead clip");
        // Auto-loot queued for player's own kill
        assert!(gs.pending_loot.contains(&42), "corpse id must be queued for auto-loot");
    }

    #[test]
    fn player_death_sets_dead_flag_and_revive_clears_it() {
        // eqoxide#61: gs.player_dead drives the dead pose.
        use super::apply_death;
        let mut gs = GameState::new();
        gs.player_id = 7;
        gs.player_dead = false;
        // Death_Struct: spawn_id@0 = the player, killer_id@4.
        let mut pkt = [0u8; 32];
        pkt[0..4].copy_from_slice(&7u32.to_le_bytes());
        pkt[4..8].copy_from_slice(&99u32.to_le_bytes());
        apply_death(&mut gs, &pkt);
        assert!(gs.player_dead, "player death must set player_dead");
        assert_eq!(gs.hp_pct, 0.0);
        // Revive / heal above 0 clears it (respawn also clears via the profile HP seed).
        gs.update_hp(7, 40, 100);
        assert!(!gs.player_dead, "restoring HP must clear player_dead");
    }

    #[test]
    fn bind_respawn_restores_full_hp_and_position() {
        // eqoxide#68: after death (hp_pct=0, cur/max stale), a bind-respawn must revive at full HP.
        use super::apply_bind_respawn;
        let mut gs = GameState::new();
        gs.player_id = 7;
        gs.hp_pct = 0.0; gs.cur_hp = 34; gs.max_hp = 34; // post-death contradiction (full hp, 0 pct)
        // OP_ZONE_PLAYER_TO_BIND payload: x@4, y@8, z@12 (needs len >= 20).
        let mut pkt = [0u8; 20];
        pkt[4..8].copy_from_slice(&100.0f32.to_le_bytes());
        pkt[8..12].copy_from_slice(&200.0f32.to_le_bytes());
        pkt[12..16].copy_from_slice(&(-5.0f32).to_le_bytes());
        apply_bind_respawn(&mut gs, &pkt);
        assert_eq!(gs.cur_hp, 34, "cur_hp stays at max");
        assert!((gs.hp_pct - 100.0).abs() < 1e-4, "hp_pct restored to full, got {}", gs.hp_pct);
        assert!((gs.player_x - 100.0).abs() < 1e-4 && (gs.player_y - 200.0).abs() < 1e-4,
            "position moved to the bind point");
    }

    /// Sanity: OP_Death for the player's own id must NOT touch entities or animation=115.
    #[test]
    fn apply_death_player_self_death_sets_hp_zero_not_entity() {
        use super::apply_death;
        let mut gs = GameState::new();
        gs.player_id = 7;
        let mut pkt = [0u8; 32];
        pkt[0..4].copy_from_slice(&7u32.to_le_bytes());  // spawn_id = player
        apply_death(&mut gs, &pkt);
        assert_eq!(gs.hp_pct, 0.0, "player hp_pct must be zeroed on self-death");
        assert!(gs.world.entities.is_empty(), "entities map must be untouched on player self-death");
    }

    fn build_group_update_b(leader: &str, members: &[(&str, u32, bool, bool, bool, bool, bool)]) -> Vec<u8> {
        // members: (name, level, is_merc, tank, assist, puller, offline)
        let mut p = Vec::new();
        p.extend_from_slice(&0u32.to_le_bytes()); // group_id_or_unused
        p.extend_from_slice(&(members.len() as u32).to_le_bytes());
        p.extend_from_slice(leader.as_bytes()); p.push(0);
        for (name, level, is_merc, tank, assist, puller, offline) in members {
            p.extend_from_slice(&0u32.to_le_bytes()); // member_index
            p.extend_from_slice(name.as_bytes()); p.push(0);
            p.extend_from_slice(&(*is_merc as u16).to_le_bytes());
            p.push(0); // merc_owner_name (empty cstr)
            p.extend_from_slice(&level.to_le_bytes());
            p.push(*tank as u8);
            p.push(*assist as u8);
            p.push(*puller as u8);
            p.extend_from_slice(&(*offline as u32).to_le_bytes());
            p.extend_from_slice(&0u32.to_le_bytes()); // timestamp
        }
        p
    }

    #[test]
    fn raid_updates_build_and_clear_the_roster_1230() {
        use crate::protocol::{action, build_raid_command};
        let mut gs = GameState::new();
        gs.player_name = "Me".into();
        let send = |gs: &mut GameState, a: u32, player: &str, leader: &str| {
            super::apply_raid_update(gs, &build_raid_command(a, player, leader));
        };
        send(&mut gs, action::INVITED, "Me", "Boss");
        assert_eq!(gs.raid_invite.as_deref(), Some("Boss"));
        send(&mut gs, action::CREATE, "Boss", "Boss");
        assert!(gs.raid_invite.is_none());
        send(&mut gs, action::ADD, "Boss", "Boss");
        send(&mut gs, action::ADD, "Me", "Me");
        send(&mut gs, action::MAKE_LEADER, "Boss", "Boss");
        assert_eq!(gs.raid_members.len(), 2);
        assert_eq!(gs.raid_leader, "Boss");
        send(&mut gs, action::REMOVE_2, "Boss", "Boss");
        assert_eq!(gs.raid_members.len(), 1);
        send(&mut gs, action::REMOVE_2, "Me", "Me");
        assert!(gs.raid_members.is_empty() && gs.raid_leader.is_empty(), "removing ourselves clears the raid");
        send(&mut gs, action::CREATE, "Boss", "Boss");
        send(&mut gs, action::DISBAND, "Me", "Me");
        assert!(gs.raid_leader.is_empty());
    }

    #[test]
    fn apply_group_update_b_replaces_roster_and_marks_leader() {
        let mut gs = GameState::new();
        let p = build_group_update_b("Aldric", &[
            ("Aldric", 10, false, true, false, false, false),
            ("Sariel", 8, false, false, true, false, false),
        ]);
        apply_group_update_b(&mut gs, &p);
        assert_eq!(gs.group_leader, "Aldric");
        assert_eq!(gs.group_members.len(), 2);
        let aldric = gs.group_members.iter().find(|m| m.name == "Aldric").unwrap();
        assert!(aldric.is_leader);
        assert!(aldric.tank);
        assert_eq!(aldric.level, 10);
        let sariel = gs.group_members.iter().find(|m| m.name == "Sariel").unwrap();
        assert!(!sariel.is_leader);
        assert!(sariel.assist);
    }

    #[test]
    fn apply_group_update_b_handles_truncated_packet_without_panicking() {
        let mut gs = GameState::new();
        let p = 5u32.to_le_bytes().to_vec(); // claims 5 members but buffer ends immediately
        apply_group_update_b(&mut gs, &p);
        assert!(gs.group_members.iter().all(|m| m.name.is_empty()) || gs.group_members.len() <= 5);
    }

    // Build the REAL RoF2 GroupJoin_Struct wire (148 bytes): fixed char[64] name fields, not cstrs.
    fn build_group_join(owner: &str, member: &str, level: u32) -> Vec<u8> {
        let mut p = vec![0u8; 148];
        let o = owner.as_bytes();
        p[0..o.len().min(63)].copy_from_slice(&o[..o.len().min(63)]);   // owner_name[64] @ 0
        let m = member.as_bytes();
        p[64..64 + m.len().min(63)].copy_from_slice(&m[..m.len().min(63)]); // membername[64] @ 64
        // merc @128 = 0; padding @129..132; level @132
        p[132..136].copy_from_slice(&level.to_le_bytes());
        p
    }

    #[test]
    fn apply_group_join_appends_new_member_once() {
        let mut gs = GameState::new();
        let p = build_group_join("Aldric", "Sariel", 8);
        apply_group_join(&mut gs, &p);
        apply_group_join(&mut gs, &p); // duplicate arrival must not double-add
        assert_eq!(gs.group_members.len(), 1);
        assert_eq!(gs.group_members[0].name, "Sariel");
        assert_eq!(gs.group_members[0].level, 8);
    }

    #[test]
    fn existing_member_learns_about_a_later_joiner() {
        // The #101 desync: an already-present member (Elaria, who joined with a {Sylvaris, Elaria}
        // roster) receives OP_GroupUpdate when Fenwick joins later. With the fixed-offset parse she
        // must append Fenwick; the old sequential-cstr parse read an empty name and dropped it,
        // leaving her blind to everyone who joined after her.
        let mut gs = GameState::new();
        gs.group_members = vec![
            eqoxide_core::game_state::GroupMember { name: "Sylvaris".into(), is_leader: true, ..Default::default() },
            eqoxide_core::game_state::GroupMember { name: "Elaria".into(), ..Default::default() },
        ];
        apply_group_join(&mut gs, &build_group_join("Sylvaris", "Fenwick", 12));
        let names: Vec<_> = gs.group_members.iter().map(|m| m.name.as_str()).collect();
        assert!(names.contains(&"Fenwick"), "existing member must learn the later joiner: {names:?}");
        assert_eq!(gs.group_members.len(), 3);
        assert_eq!(gs.group_members.iter().find(|m| m.name == "Fenwick").unwrap().level, 12);
    }

    fn fixed_name_pair(name1: &str, name2: &str) -> Vec<u8> {
        let mut p = vec![0u8; 128];
        let n1 = name1.as_bytes();
        p[0..n1.len()].copy_from_slice(n1);
        let n2 = name2.as_bytes();
        p[64..64 + n2.len()].copy_from_slice(n2);
        p
    }

    #[test]
    fn apply_group_disband_other_removes_whichever_name_is_a_current_member() {
        let mut gs = GameState::new();
        gs.group_members.push(eqoxide_core::game_state::GroupMember { name: "Sariel".into(), ..Default::default() });
        gs.group_members.push(eqoxide_core::game_state::GroupMember { name: "Aldric".into(), ..Default::default() });
        // name1 = the departing member, name2 = something unrelated.
        let p = fixed_name_pair("Sariel", "Unrelated");
        apply_group_disband_other(&mut gs, &p);
        assert_eq!(gs.group_members.len(), 1);
        assert_eq!(gs.group_members[0].name, "Aldric");
    }

    #[test]
    fn apply_group_disband_other_no_op_when_neither_name_matches() {
        let mut gs = GameState::new();
        gs.group_members.push(eqoxide_core::game_state::GroupMember { name: "Aldric".into(), ..Default::default() });
        let p = fixed_name_pair("Nobody", "AlsoNobody");
        apply_group_disband_other(&mut gs, &p);
        assert_eq!(gs.group_members.len(), 1);
    }

    #[test]
    fn apply_group_disband_you_clears_group_state() {
        let mut gs = GameState::new();
        gs.group_members.push(eqoxide_core::game_state::GroupMember { name: "Aldric".into(), ..Default::default() });
        gs.group_leader = "Aldric".into();
        gs.pending_invite = Some("Someone".into());
        apply_group_disband_you(&mut gs, &[]);
        assert!(gs.group_members.is_empty());
        assert!(gs.group_leader.is_empty());
        assert!(gs.pending_invite.is_none());
    }

    #[test]
    fn apply_group_leader_change_updates_leader_and_flags() {
        let mut gs = GameState::new();
        gs.group_members.push(eqoxide_core::game_state::GroupMember { name: "Aldric".into(), is_leader: true, ..Default::default() });
        gs.group_members.push(eqoxide_core::game_state::GroupMember { name: "Sariel".into(), ..Default::default() });
        let mut p = vec![0u8; 148];
        let name = b"Sariel";
        p[64..64 + name.len()].copy_from_slice(name); // LeaderName at offset 64
        apply_group_leader_change(&mut gs, &p);
        assert_eq!(gs.group_leader, "Sariel");
        assert!(gs.group_members.iter().find(|m| m.name == "Sariel").unwrap().is_leader);
        assert!(!gs.group_members.iter().find(|m| m.name == "Aldric").unwrap().is_leader);
    }

    #[test]
    fn apply_group_invite_sets_pending_invite_when_addressed_to_us() {
        let mut gs = GameState::new();
        gs.player_name = "Aldric".into();
        let mut p = vec![0u8; 148];
        p[0..6].copy_from_slice(b"Aldric");
        p[64..70].copy_from_slice(b"Sariel");
        apply_group_invite(&mut gs, &p);
        assert_eq!(gs.pending_invite, Some("Sariel".to_string()));
        assert_eq!(gs.chat_events.back().unwrap().kind, "invite_received");
    }

    #[test]
    fn apply_group_invite_ignores_invite_addressed_to_someone_else() {
        let mut gs = GameState::new();
        gs.player_name = "Aldric".into();
        let mut p = vec![0u8; 148];
        p[0..6].copy_from_slice(b"Sariel"); // invitee is someone else
        apply_group_invite(&mut gs, &p);
        assert!(gs.pending_invite.is_none());
    }

    #[test]
    fn apply_rez_request_holds_the_offer_and_a_short_packet_is_ignored_1236() {
        let mut gs = GameState::new();
        apply_rez_request(&mut gs, &[0u8; 100]);
        assert!(gs.rez_offer.is_none(), "a short packet cannot be answered, so it is no offer");

        let mut p = vec![0u8; 236];
        p[92..98].copy_from_slice(b"Cleric");
        apply_rez_request(&mut gs, &p);
        assert_eq!(gs.rez_offer.as_ref().map(|o| o.rezzer.as_str()), Some("Cleric"));
        assert_eq!(gs.chat_events.back().unwrap().kind, "offered");

        // A second offer replaces the first: only the newest can be answered.
        p[92..98].copy_from_slice(b"Druid\0");
        apply_rez_request(&mut gs, &p);
        assert_eq!(gs.rez_offer.as_ref().map(|o| o.rezzer.as_str()), Some("Druid"));
    }

    /// #1229 — a ground spawn is recorded by `drop_id` and a server click removes it with an event;
    /// a refused pickup (drop_id 0), an unknown id and a malformed spawn change nothing.
    #[test]
    fn ground_objects_are_recorded_and_removed_by_the_servers_click_1229() {
        let mut spawn = Vec::new();
        spawn.extend_from_slice(&41u32.to_le_bytes());
        spawn.extend_from_slice(b"IT63_ACTORDEF\0");
        spawn.extend_from_slice(&[0u8; 12]); // zone, instance, drop id, zero
        for f in [0.0f32, 0.0, 0.0, 1.0, -2.0, 1.0, 3.0] {
            spawn.extend_from_slice(&f.to_le_bytes());
        }
        spawn.extend_from_slice(&1u32.to_le_bytes());
        let mut gs = GameState::new();
        super::apply_ground_spawn(&mut gs, &spawn[..spawn.len() - 1]);
        assert!(gs.ground_objects.is_empty(), "a truncated spawn is dropped");
        super::apply_ground_spawn(&mut gs, &spawn);
        let o = &gs.ground_objects[&41];
        assert_eq!((o.name.as_str(), o.x, o.y, o.z, o.object_type), ("IT63_ACTORDEF", 1.0, -2.0, 3.0, 1));

        let click = |id: u32| { let mut b = id.to_le_bytes().to_vec(); b.extend_from_slice(&[0; 4]); b };
        super::apply_click_object(&mut gs, &click(0));
        super::apply_click_object(&mut gs, &click(99));
        assert!(gs.ground_objects.contains_key(&41), "a refusal or an unknown id removes nothing");
        assert!(gs.chat_events.is_empty());
        super::apply_click_object(&mut gs, &click(41));
        assert!(gs.ground_objects.is_empty());
        let e = gs.chat_events.back().unwrap();
        assert_eq!((e.category.as_str(), e.kind.as_str()), ("ground", "removed"));
    }

    #[test]
    fn apply_group_acknowledge_pushes_joined_event() {
        let mut gs = GameState::new();
        apply_group_acknowledge(&mut gs, &[]);
        assert_eq!(gs.chat_events.back().unwrap().kind, "joined");
    }

    #[test]
    fn apply_task_select_window_empty_payload_clears_offers() {
        // action_loop.rs mirrors an accept/decline by sending an EMPTY OP_TaskSelectWindow, which
        // must clear the render-side offers so the Task selector window closes (bug #5).
        let mut gs = GameState::new();
        gs.task_offers.push(eqoxide_core::game_state::TaskOffer {
            task_id: 9, npc_id: 3, title: "T".into(), description: "D".into(), has_rewards: false,
        });
        apply_task_select_window(&mut gs, &[]);
        assert!(gs.task_offers.is_empty());
    }

    // ─────────────────── #1006: the self-HP match must not depend on spawn_id < 32768 ───────────────────

    /// A 10-byte RoF2 `SpawnHPUpdate_Struct` on the wire: `spawn_id` u16 LE, `cur_hp` u32 LE,
    /// `max_hp` i32 LE. Written from the WIRE's point of view (raw bytes), not from the Rust
    /// struct, so the test cannot be satisfied by a struct whose field types drifted.
    fn hp_update_wire(spawn_id: u16, cur_hp: u32, max_hp: i32) -> Vec<u8> {
        let mut b = Vec::with_capacity(10);
        b.extend_from_slice(&spawn_id.to_le_bytes());
        b.extend_from_slice(&cur_hp.to_le_bytes());
        b.extend_from_slice(&max_hp.to_le_bytes());
        assert_eq!(b.len(), 10, "SIZE_HP_UPDATE");
        b
    }

    /// #1006 (agent-honesty). `HPUpdate_S::spawn_id` was `i16` — EQEmu's spelling of the slot — and
    /// the decode widens it with `as u32` for `GameState::update_hp`'s `spawn_id == player_id`
    /// self-match. From a SIGNED field that widening sign-extends, so an id above 32767 arrives as
    /// `0xFFFF_xxxx`, the self-match never fires, and self HP silently pins at its last value with
    /// no error and nothing distinguishing it from "the server sent nothing" — the whole life of
    /// that spawn.
    ///
    /// This is a decode test on purpose. **A live run cannot discharge it**: a character whose
    /// spawn_id happens to be small (every one on today's server — `EntityList::GetFreeID` hands
    /// out 1..=1500 first) passes every time.
    ///
    /// MUTATION CHECK: change `HPUpdate_S::spawn_id` back to `i16` → the 40000 arm goes RED
    /// (`cur_hp` stays at the seeded 441 because `update_hp` matched nothing).
    #[test]
    fn self_hp_update_matches_a_spawn_id_above_32767_1006() {
        // Every id here is checked the same way, so the assertion cannot be satisfied by one arm.
        // 1500 is the top of EQEmu's pre-seeded pool (the reachable-today control: it must pass
        // both before and after the fix, which is what proves the harness is not simply broken).
        // 32767/32768 straddle the sign boundary; 40000 and 65535 are past it.
        for &sid in &[1u16, 1500, 32767, 32768, 40000, 65535] {
            let mut gs = GameState::new();
            gs.player_id = sid as u32;
            gs.cur_hp = 441; gs.max_hp = 441; gs.hp_pct = 100.0;

            super::apply_packet(&mut gs, &crate::transport::AppPacket {
                opcode: crate::protocol::OP_HP_UPDATE, payload: hp_update_wire(sid, 214, 441),
            });

            assert_eq!(gs.cur_hp, 214,
                "spawn_id {sid}: the server's own HP update must reach the player's cur_hp");
            assert_eq!(gs.max_hp, 441, "spawn_id {sid}: max_hp");
            assert!((gs.hp_pct - (214.0 / 441.0 * 100.0)).abs() < 1e-3,
                "spawn_id {sid}: hp_pct recomputed from the update, got {}", gs.hp_pct);
        }
    }

    /// The other half of the same property, and what stops the test above from passing for the
    /// wrong reason: an update for a DIFFERENT spawn must not be mistaken for the player's, at any
    /// id. If the widening were replaced by something that collapses ids (e.g. a truncation), the
    /// arm above could go green while this one goes red.
    #[test]
    fn an_hp_update_for_another_spawn_never_moves_self_hp_1006() {
        for &(player, other) in &[(1u16, 2u16), (40000, 40001), (32768, 32767), (65535, 1)] {
            let mut gs = GameState::new();
            gs.player_id = player as u32;
            gs.cur_hp = 441; gs.max_hp = 441; gs.hp_pct = 100.0;

            super::apply_packet(&mut gs, &crate::transport::AppPacket {
                opcode: crate::protocol::OP_HP_UPDATE, payload: hp_update_wire(other, 1, 441),
            });

            assert_eq!(gs.cur_hp, 441,
                "player {player}: an update for spawn {other} must not touch self HP");
            assert!((gs.hp_pct - 100.0).abs() < 1e-4, "player {player}: hp_pct untouched");
        }
    }

    /// #1006, the percent path. `MobHealth_S::spawn_id` carries the same slot and had the same
    /// `i16`; from it, `mh.spawn_id as u32` sign-extends and the percent lands on no entity at all,
    /// leaving that mob's `hp_pct` (and `target_hp_pct` when it is your target) frozen at its
    /// seeded value for the whole fight — the eqoxide#51 defect, back again above 32767.
    ///
    /// MUTATION CHECK: change `MobHealth_S::spawn_id` back to `i16` → the 40000/65535 arms go RED.
    #[test]
    fn mob_health_percent_reaches_a_spawn_id_above_32767_1006() {
        for &sid in &[1u32, 1500, 32767, 32768, 40000, 65535] {
            let mut gs = GameState::new();
            gs.player_id = 7;
            gs.world.entities.insert(sid, test_entity(sid, "a bat", 100.0));
            gs.target_id = Some(sid);
            gs.target_hp_pct = Some(100.0);

            let mut payload = Vec::with_capacity(3);
            payload.extend_from_slice(&(sid as u16).to_le_bytes());
            payload.push(37u8);
            super::apply_packet(&mut gs, &crate::transport::AppPacket {
                opcode: crate::protocol::OP_MOB_HEALTH, payload,
            });

            assert!((gs.world.entities[&sid].hp_pct - 37.0).abs() < 1e-4,
                "spawn_id {sid}: the percent update must reach that entity, got {}",
                gs.world.entities[&sid].hp_pct);
            assert_eq!(gs.target_hp_pct, Some(37.0),
                "spawn_id {sid}: and the targeted mob's published hp_pct with it");
        }
    }

    #[test]
    fn hostile_wire_counts_do_not_preallocate() {
        // A u32::MAX count with no item data must not request gigabytes (that aborts the process).
        let mut gs = GameState::new();
        let mut payload = u32::MAX.to_le_bytes().to_vec();
        payload.extend_from_slice(&[0u8; 4]);
        apply_char_inventory(&mut gs, &payload);
        assert!(gs.inventory_received);

        let mut guilds = vec![0u8; 64];
        guilds.extend_from_slice(&u32::MAX.to_le_bytes());
        crate::packet_handler::apply_guild_list(&mut gs, &guilds);
        assert!(gs.guild_names.is_empty());
    }
}

#[cfg(test)]
mod consent_duel_tests_1234 {
    use super::*;

    fn pair(a: u32, b: u32) -> Vec<u8> { crate::protocol::build_duel_pair(a, b) }

    #[test]
    fn a_challenge_is_held_until_answered_and_the_accept_preface_is_not_a_challenge() {
        let mut gs = GameState::new();
        gs.player_id = 5;
        apply_duel_request(&mut gs, &pair(9, 9));
        assert_eq!(gs.duel_challenger, Some(9));
        assert_eq!(gs.chat_events.back().unwrap().kind, "challenged");

        gs.duel_challenger = None;
        gs.duel_outgoing = Some(7);
        apply_duel_request(&mut gs, &pair(7, 7));
        assert_eq!(gs.duel_challenger, None, "the accepter's echo is not a challenge to us");

        apply_duel_accept(&mut gs, &pair(5, 7));
        assert_eq!((gs.duel_opponent, gs.duel_outgoing), (Some(7), None));
        apply_duel_request(&mut gs, &pair(11, 11));
        assert_eq!(gs.duel_challenger, None, "no second challenge mid-duel");
    }

    #[test]
    fn a_challenge_from_the_player_we_challenged_gets_through_once_they_declined() {
        let mut gs = GameState::new();
        gs.player_id = 5;
        gs.duel_outgoing = Some(7);
        // 7 declined: the server's DUEL_DECLINE string clears our outgoing challenge
        let mut msg = vec![0u8; 12];
        msg[4..8].copy_from_slice(&DUEL_DECLINE_STRING_ID.to_le_bytes());
        msg.extend_from_slice(b"Bob\0");
        apply_formatted_message(&mut gs, &msg);
        assert_eq!(gs.duel_outgoing, None);
        let e = gs.chat_events.back().unwrap();
        assert_eq!((e.category.as_str(), e.kind.as_str()), ("duel", "declined"));
        // 7 now challenges us; the server sends (challenger, challenger)
        apply_duel_request(&mut gs, &pair(7, 7));
        assert_eq!(gs.duel_challenger, Some(7));
        assert_eq!(gs.chat_events.back().unwrap().kind, "challenged");
    }

    #[test]
    fn a_decline_with_no_outgoing_challenge_is_ignored() {
        let mut gs = GameState::new();
        let n = gs.chat_events.len();
        let mut msg = vec![0u8; 12];
        msg[4..8].copy_from_slice(&DUEL_DECLINE_STRING_ID.to_le_bytes());
        apply_formatted_message(&mut gs, &msg);
        assert_eq!(gs.chat_events.len(), n);
    }

    #[test]
    fn a_duel_ends_when_the_opponent_or_we_die() {
        let mut gs = GameState::new();
        gs.player_id = 5;
        gs.duel_opponent = Some(7);
        end_duel_on_death(&mut gs, 99);
        assert_eq!(gs.duel_opponent, Some(7));
        end_duel_on_death(&mut gs, 7);
        assert_eq!(gs.duel_opponent, None);
        assert_eq!(gs.chat_events.back().unwrap().kind, "ended");
    }

    #[test]
    fn consent_responses_become_consent_events() {
        let mut gs = GameState::new();
        gs.player_name = "Bob".into();
        let mut p = vec![0u8; 129];
        p[..3].copy_from_slice(b"Ann");
        p[64..67].copy_from_slice(b"Bob");
        p[128] = 1;
        apply_consent_response(&mut gs, &p);
        let e = gs.chat_events.back().unwrap();
        assert_eq!((e.category.as_str(), e.kind.as_str()), ("consent", "granted"));
        p[128] = 0;
        apply_consent_response(&mut gs, &p);
        assert_eq!(gs.chat_events.back().unwrap().kind, "revoked");
    }

}

#[cfg(test)]
mod spellbook_tests_1237 {
    use super::*;

    #[test]
    fn delete_reply_reports_success_and_failure() {
        let mut gs = GameState::new();
        let mut p = build_delete_spell(7);
        apply_delete_spell(&mut gs, &p);
        assert_eq!(gs.chat_events.back().unwrap().kind, "delete_failed");
        p[4] = 1;
        apply_delete_spell(&mut gs, &p);
        assert_eq!(gs.chat_events.back().unwrap().kind, "deleted");
        let n = gs.chat_events.len();
        apply_delete_spell(&mut gs, &p[..3]);
        assert_eq!(gs.chat_events.len(), n);
    }

    #[test]
    fn swap_echo_is_an_event() {
        let mut gs = GameState::new();
        apply_swap_spell(&mut gs, &build_swap_spell(2, 9));
        assert_eq!(gs.chat_events.back().unwrap().kind, "swapped");
    }
}

#[cfg(test)]
mod inspect_tests_1235 {
    use super::*;

    fn answer(player: u32) -> Vec<u8> {
        let mut p = vec![0u8; crate::protocol::INSPECT_ANSWER_LEN];
        p[4..8].copy_from_slice(&player.to_le_bytes());
        p[8..13].copy_from_slice(b"Sword");
        p
    }

    #[test]
    fn only_the_awaited_answer_is_kept() {
        let mut gs = GameState::new();
        apply_inspect_answer(&mut gs, &answer(9));
        assert!(gs.inspect_result.is_none(), "unsolicited");
        gs.inspect_pending = Some(9);
        apply_inspect_answer(&mut gs, &answer(7));
        assert!(gs.inspect_result.is_none() && gs.inspect_pending == Some(9), "wrong player");
        apply_inspect_answer(&mut gs, &answer(9)[..50]);
        assert!(gs.inspect_result.is_none(), "truncated");
        apply_inspect_answer(&mut gs, &answer(9));
        assert_eq!(gs.inspect_pending, None);
        assert_eq!(gs.inspect_result.unwrap().items[0].name, "Sword");
    }
}
