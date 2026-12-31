# eqoxide agent ops

Reference for the agent ops eqoxide serves over the agent socket. eqoxide itself does not listen
on TCP: start it with `--agent-socket PATH` and run the
[harness-http](https://github.com/djhenry/eqoxide-agent-harness-example-http-astar) wrapper against
that socket (`harness-http PATH [bind-addr]`, default `127.0.0.1:8090`). The wrapper serves these ops
over HTTP and forwards the ones it does not handle itself to eqoxide as `Call`s (see `agent-api.md`),
so every op below answers on the harness's address.

## Naming and grouping

Every op is named `<group>.<action>`, for example `observe.inventory` or `merchant.buy`. The
`Op` enum in the `eqoxide-agent-protocol` crate lists the ops and the arguments each takes, and a
client sends them as `{"id": N, "op": "<group>.<action>", "args": {...}}`. The harness maps its
HTTP routes onto these names. Where a table below says "400", "404", "409" or "503", the `Call`
answers `Invalid`, `NotFound`, `Conflict` or `Unavailable` (see `agent-api.md`).

Groups mirror the agent's mental model (and the `eqoxide_mcp` tool grouping):

| Group | Purpose |
|-------|---------|
| `observe`   | read-only world/player state |
| `combat`    | targeting, auto-attack, consider, spell scribe/memorize/cast |
| `interact`  | hail, say, loot, give (turn-in), doors, sit/stand |
| `quests`    | native EQ task journal (server-pushed), task offers/accept/decline/cancel |
| `merchant`  | open/close a vendor, list wares, buy, sell |
| `inventory` | inventory management actions |
| `events`    | read the async event feed (chat/combat/navigate/action/group/loot/merchant/rez/tradeskill) |
| `chat`      | send messages on the inter-agent channels (tell/ooc/shout/group) |
| `lifecycle` | session control: camp / exit |

Not every group below is a `Call` op. The `chat`, `lifecycle`, `inventory` and `pet` groups and
`interact` sit/stand are **verbs** on the agent socket (`Chat::*`, `Lifecycle::*`, `Inventory::Move/Destroy/Consume`,
`Pet::Command`, `Interact::Sit/Stand`) and are not ops. Everything else is an op a client sends as
a `Call`. `agent-api.md` has the table of which is which. The implementation lives in
`crates/eqoxide-agent-plugin-host/src/ops/<group>.rs`, and `dispatch.rs` runs each `Op` variant.

---

## `observe` — read-only state

| Op | Description |
|-------|-------------|
| `observe.inventory` | `{count, items:[{slot,item_id,name,charges,icon,idfile}], currency, coin_verified, snapshot_age_ms}`. Slots are Titanium **wire** ids (DB general slots 23-30 are one lower on the wire, starting at 22). |
| `observe.messages[?kind=npc]` | Machine-readable message log (oldest→newest). `{count, messages, snapshot_age_ms}`; each line `{kind, text, keywords}`; `kind` ∈ npc/chat/combat/system/exp/loot/trade/zone. This is how you read NPC dialogue. |
| `observe.dialogue` | Pending NPC dialogue/quest choices `{count, choices:[{index, text}], snapshot_age_ms}`. |
| `observe.spells` | The 9 memorized gems `{gems:[{gem, spell_id, name, mana_cost, cast_time_ms, recast_time_ms}], snapshot_age_ms}` (empty gem, or an id our spell table has no row for → all of `name`/`mana_cost`/`cast_time_ms`/`recast_time_ms` null). See [`mana_cost` / `cast_time_ms` / `recast_time_ms`](#mana_cost--cast_time_ms--recast_time_ms-per-gem--resource-costcooldown-1127). |
| `observe.skills` | All skills with current trained value `{skills:[{id, name, value}], snapshot_age_ms}`; `value == 0` means untrained. |
| `observe.doors` | Current zone's doors — `{doors:[{door_id,name,x,y,z,heading,opentype,is_open}], snapshot_age_ms}`. **An empty `doors` does not mean "this zone has no doors"** — the roster is server-pushed and zone-in empties it, so an empty roster is "no record held", not "none exist"; see "Empty server-pushed rosters" below. |
| `observe.zone_entrances` | Zone entrance points received from the server (arrival side), plus a handful of client-synthesized entries read from the CURRENT zone's own map (the heuristic only ever recognizes a label naming North/South Qeynos or Qeynos2, but — measured — five zones' shipped map packs actually carry such a label: see [`zone_map_load`](#zone_map_load--the-map-labeled-fallbacks-load-outcome-816) for the list and method). Served as `{zone_entrances:[…], snapshot_age_ms}`. **If those synthesized entries failed to load, this list is silently short**. Separately from that load gap, **an empty `zone_entrances` does not mean "this zone has no entrances"**: zone-in empties this list too (#1010/#1063) and the server-advertised entries refill on no schedule the client controls — see "Empty server-pushed rosters" below. |
| `observe.zone_exits` | Current zone's exits (the WLD zone-line regions you navigate toward — see [`zone_assets_not_ready`](#zone-asset-readiness-503) for its 503 gating). An entry with `"zone_id": null` is a REAL exit region whose baked index matches no advertised zone point (#683) — its destination is honestly unknown until the server resolves a crossing there. Crossing it works **only if this zone advertises no same-zone teleport point and server zone points are available** (received and not all filtered client-side) — the same #679 gate that keeps the client from firing a blind crossing off an intra-zone pad. In a gated zone (e.g. one with teleport pads), standing on a `zone_id: null` exit does NOT cross. **Each entry carries `"gated": true|false` (#713)** — it reports the **#679/#683 zone-level** unresolved-cross gate and nothing else, so you can see that refusal **before** walking there instead of reading about it in the message log after. **`gated` is a property of the zone and the entry, not of you**: your position is not an input to it. `gated` is only ever `true` for `zone_id: null` entries (an advertised destination is crossed directly and is never subject to the #679 gate); it **reports** the gate verdict and does not change it. **`gated: false` is not a promise the auto-cross will fire.** It says only that this gate is open — the stand-scoped #713 attempt bound can independently have stopped auto-crossing, and `zone_exits` never consults it, so a `gated: false` exit that never auto-crosses may have hit that bound. The message-log line ("auto-cross is disabled here", once per stand) is still emitted for callers that watch events. Served as `{zone_exits:[…], snapshot_age_ms}`. |
| `observe.item_text` | Text of the most recently read book/note `{text, snapshot_age_ms}` (`text: null` if none read this session). |
| `observe.inspect` | The latest inspection answer `{pending, result:{id, items:[{slot,name,icon}], text}\|null, snapshot_age_ms}`. `pending` is the spawn we asked and have not heard from: the server stays silent for a target it cannot inspect, so it can stay set until you ask again or zone. `slot` is the RoF2 equipment slot 0 (charm) to 22 (ammo); empty slots are omitted. A zone line clears both (#1235). |
| `observe.characters` | The account's character-select list as the world server sent it at login `{current, characters:[{name, class, race, level, zone, zone_name, gender, deity, last_login, face, hair_style, hair_color, beard, beard_color, eye_color1, eye_color2, drakkin_heritage, drakkin_tattoo, drakkin_details, equipment:[{material, elite, hero_forge, material2, color}], enabled}], snapshot_age_ms}` (`class`/`race`/`deity` and the appearance values are raw EQ ids, `last_login` is unix time, `equipment` is in the order head, chest, arms, wrist, hands, legs, feet, primary, secondary). Empty when the session entered the zone through a reconnect that does not resend the list. Listing only: switching to or deleting another character is not offered, because a running client has already left the world server's select phase (#1238). |
| `observe.session` | The pre-game session `{phase, server, presets:[{name, login_host, login_port, world_port, asset_server_url, last_username}], worlds:[{id, name, status, players}], characters:[…], options, rolled_name, pending, last_failure}`. `phase` is `server`, `login`, `world`, `character_select`, `character_create`, `entering_world` or `in_world`. `characters` has the shape of `observe.characters`. `options` contains the creation tables in `character_create` only. |
| `observe.rez_offer` | The resurrection offer waiting on `interact.rez` `{offer:{rezzer, corpse, spell_id, zone_id, instance_id, x, y, z}\|null, snapshot_age_ms}`. `offer` is `null` when none is pending. The experience the rez would restore is **not** on the wire, so it is not reported. A zone line drops the offer. Also surfaces as a `rez` event in `events.read` (`offered` when it arrives; `accepted`/`declined` mean the answer was sent, not that the server honored it) (#1236). |
| `observe.ground` | Objects the server placed in the zone: `{objects:[{id, name, kind, object_type, x, y, z, heading, distance}], snapshot_age_ms}`. `kind` is `item` (takeable with `interact.pickup`), `container` (forge, oven and other tradeskill stations) or `scenery`. `[]` means none are held right now, not that the zone has none. An item leaving the list is also announced as a `ground` `removed` event in `events.read`. Cleared on zone change (#1229). |
| `raid.roster` | Your raid `{leader, pending_invite, you_are_leader, members:[{name, class, level, group, group_leader, is_leader}], snapshot_age_ms}`. `members` is empty when you are not in a raid; `group` is the raid group number, absent when ungrouped; `pending_invite` names who invited you until you accept. Built from the server's raid packets, so it holds only members announced since you joined. Raid changes also arrive as `raid` events in `events.read` (`invited`, `joined`, `member_joined`, `member_left`, `left`, `disbanded`) (#1230). |
| `observe.who` | Server-wide `/who all` roster `{online:[{name, level, class, race, zone_id, guild, anon}], snapshot_age_ms}`. 503 if no response arrives in time. |
| `observe.frame` | The next rendered frame, at most 1024 pixels on the longest edge, as `{png_base64}`. 503 if the window presents no frame within 10 seconds. A minimized window still rendered on KDE Wayland, and other compositors are untested. The newest request supersedes an earlier one that the render thread has not yet taken. |

---

## `session` — from the server selection to the world entry

These ops need no zone connection. Each `session.*` op queues one command and answers before the
server does, so read `observe.session` for the outcome. An op that the current phase does not accept,
or that arrives while another command waits, answers `409` and names the phase or the waiting command.
A launch with `--config` runs on its own as far as the config allows. The first `session.*` op stops
that automatic run for the rest of the process.

An op that changes the world answers `409` unless the phase is `in_world`. `observe.session` reports
`max_characters`, the number of characters that the account allows. A full account refuses
`session.begin_create` and `session.create`.

| Op | Args | Phase |
|----|------|-------|
| `session.save_server` | `{"name":S,"login_host":S,"login_port":N,"world_port":N,"asset_server_url":S,"last_username":S?}` | every phase |
| `session.remove_server` | `{"name":S}` (exact name) | every phase |
| `session.connect` | `{"server":S?,"username":S?,"password":S?}` | `server`, `login` |
| `session.pick_world` | `{"id":N}` | `world` |
| `session.begin_create` | none | `character_select` |
| `session.cancel_create` | none | `character_create` |
| `session.roll_name` | `{"race":N,"gender":N}` | `character_create` |
| `session.create` | `{"name":S,"race":N,"class":N,"gender":N,"deity":N,"start_zone":N,"str":N,"sta":N,"agi":N,"dex":N,"wis":N,"int":N,"cha":N}` plus optional appearance fields | `character_create` |
| `session.delete` | `{"name":S}` (exact name) | `character_select` |
| `session.enter` | `{"name":S}` | `character_select` |
| `session.disconnect` | none | every phase but `server` and `in_world` |

`session.save_server` and `session.remove_server` edit `~/.config/eqoxide/servers.yaml` and answer
after the file changes. A save replaces the entry that has the same `name`, and a save with no
`last_username` stores the user name of that entry. `observe.session` lists the entries in
`presets`. A `servers.yaml` that exists and cannot be read is never overwritten. The save, the
removal and a `session.connect` that names a `server` then fail with the reason, and
`observe.session` reports the reason in `last_failure`.

If the server drops the zone session, a client with a window or an agent socket returns to the
`login` phase. `last_failure` then says that the server ended the session, and the client does not
log in again on its own. A client with neither ends the session.
A kick (`OP_GMKick`) is not a drop. The client exits on a kick, and a server that shuts down
cleanly can kick every client.

`server` names an entry of `~/.config/eqoxide/servers.yaml`. Omit `server` to log in to the server
already selected. `username` defaults to the `last_username` of the entry. Omit `password` to select
the server without a login. A config with an account supplies the password for the login server and
the user name that the config names, so `{"server":S}` logs in there. A login stores the user name in
the entry. An entry of `servers.yaml` has these keys: `name`, `login_host`,
`login_port`, `world_port`, `asset_server_url` and the optional `last_username`.

The optional appearance fields of `session.create` are `face`, `hairstyle`, `haircolor`, `beard`,
`beardcolor`, `eyecolor1`, `eyecolor2`, `drakkin_heritage`, `drakkin_tattoo`, `drakkin_details` and
`tutorial`. Each defaults to 0.

### Appearance values of `session.create`

The server stores each appearance value without a check. A value that the model lacks draws nothing
or draws the default, so send only the values below. `observe.session` does not list the values.

| Field | Values |
|---|---|
| `face` | `face + 10 * detail`. `face` is 0 to 7. `detail` is 0 for none, or a value from the detail table |
| `hairstyle` | 0 to 2 for a hair model, 255 for no hair |
| `beard` | 0 to 4 for a beard model, 255 for no beard |
| `haircolor`, `beardcolor` | 0 to 23. A higher value draws untinted |
| `eyecolor1`, `eyecolor2` | 0 to 10. Froglok has no eye colors |

| Race (`race` id) | Hair model | Beard model | `detail` |
|---|---|---|---|
| Human (1) | both genders | male | none |
| Barbarian (2) | both genders | male | tattoo 1 to 8 |
| Erudite (3) | none | male | hair, male 1 to 5, female 1 to 8 |
| Wood Elf (4) | both genders | none | none |
| High Elf (5) | both genders | none | male painted beard 1 to 3 |
| Dark Elf (6) | both genders | none | male painted beard 1 to 3 |
| Half Elf (7) | both genders | none | male painted beard 1 to 3 |
| Dwarf (8) | both genders | male | female painted beard 1 |
| Troll (9) | female | none | none |
| Ogre (10) | female | none | none |
| Halfling (11) | both genders | male | none |
| Gnome (12) | both genders | male | none |
| Iksar (128), Vah Shir (130), Froglok (330) | none | none | none |

An Erudite `detail` is a hair style, so send the same number in `hairstyle`. A painted beard
`detail` is a beard, so send the same number in `beard`. Send 255 in that field for `detail` 0. For
example, a male Erudite with face 2 and hair 3 sends `face` 32 and `hairstyle` 3.

`hairstyle` and `beard` default to 0, and 0 selects the first model. Gender 0 is male and gender 1
is female.

## `combat`

| Op | Body | Description |
|-------|------|-------------|
| `combat.target` | `{"id":<spawn_id>}` | Target a spawn + auto-consider it. |
| `combat.target/name` | `{"name":"a rat"}` | Target a mob by fuzzy name. **Returns JSON** with [`matched`](#matched--which-entity-a-name-actually-resolved-to) — always check it before acting on the target. |
| `combat.attack` | — | Enable auto-attack. Swings at the **current target and only** that target — the client never re-picks it for you (#1109), so a target you set stays set until you change it or the spawn goes away. |
| `DELETE combat.attack` | — | Disable auto-attack. |
| `combat.consider` | `{"id":N}` (default current target) | Consider a spawn (difficulty tier + faction attitude). The result arrives as the consider reply (difficulty tier + attitude). |
| `combat.cast` | `{"gem":0-8}` \| `{"spell_id":N,"target_id":M?}` \| `{"item_slot":N}` | Cast a memorized gem, a memorized spell by id, or an item clicky (on target, else current, else self). `gem`/`spell_id`/`item_slot` are **mutually exclusive** — two or more in one body is a `400`, never a silent pick (#952/#956, see [Mutually exclusive request forms](#mutually-exclusive-request-forms-952956)). `target_id` composes with all three. |
| `hotbar.list` | — | The ten hotbuttons (index 0-9), empty ones omitted: `{"buttons":[{"index","label","action"}]}`. Per-character, stored client-side in `hotbar_<name>.json` beside the UI layout — EQ keeps hotbuttons in the client, not on the server (#1231). `409` before a character is in the world. |
| `hotbar.set` | `{"index":0-9,"label":S?,"action":{"kind":"cast","gem":N}\|{"kind":"cast_item","slot":N}\|{"kind":"ability","ability":S}\|{"kind":"say","text":S}}` | Bind a button. `400` for an index above 9, a bad gem, an unknown ability or empty Say text. `label` defaults to a description of the action. |
| `hotbar.clear` | `{"index":N}` | Empty a button. `409` if it is already empty. |
| `hotbar.press` | `{"index":N}` | Run the bound action through the same path as its own op (`cast` as the cast verb, `ability` as `combat.ability`, `say` as `interact.say`), so their refusals apply: empty gem, no skill, dead session. `409` for an empty button. A queued `200` — **outcome unconfirmed**. |
| `combat.ability` | `{"ability":"bind_wound"\|"sneak"\|"hide"\|"feign_death"\|"forage"\|"mend"\|"taunt"\|"disarm","target":N?}` | Use a skill ability (#1227). `400` for an unknown name or for `taunt`/`disarm` with no `target` and nothing targeted; `409` when your skill in it is 0 (the server would silently ignore it). `target` defaults to the current target; `bind_wound` falls back to yourself and needs a bandage in inventory. The reply is a queued `200` — **outcome unconfirmed**. Cooldowns and endurance are the server's call: the net thread emits `combat` events `ability_sent` (it went out), `ability_cooldown` (the server said "Ability recovery time not yet met"), `bind_wound_done` (the server's 10 s timer ended — it is sent even when the bind was refused, e.g. "You cannot bind wounds above 50% hitpoints"; read `observe.messages`) / `bind_wound_failed` (no bandage, target dead or gone); success/failure text (e.g. "You have hidden yourself") lands in `observe.messages`. |
| `consent.grant` | `{"name":"X"}` | Let X drag and loot your corpses (`"group"`, `"raid"` and `"guild"` also work as names). `400` for your own name or one over 63 bytes. A queued `200` — **outcome unconfirmed**: the server answers with a `consent` event (`granted`) and stays silent when you have no corpse. |
| `consent.deny` | `{"name":"X"}` | Withdraw X's permission; the `consent` event kind is `revoked`. |
| `duel.status` | — | `{"challenger","outgoing","opponent"}`, each `null` or `{"id","name"}`. `challenger` is an open challenge against you, `outgoing` a challenge you sent that has not been accepted, `opponent` your current duel. The server sends no end-of-duel packet: `opponent` clears when either duelist dies or you change zone. A decline reaches you only as message text, so `outgoing` stays set until then. |
| `duel.request` | `{"id":N}` | Challenge a player (spawn id from `observe.entities`) to a duel (#1234). `400` for yourself or an NPC, `404` for an unknown spawn, `409` mid-duel. Events in category `duel`: `challenged`, `declined` (your challenge was refused), `started`, `ended`. The challenge packet's field order is taken from the server handler, not a captured client packet. |
| `duel.accept` | — | Accept the open challenge. `400` when there is none. |
| `duel.decline` | — | Decline it. `400` when there is none. |
| `combat.memorize` | `{"spell_id":N,"gem":0-8}` | Memorize a known spell into a gem. |
| `combat.delete_spell` | `{"slot":N,"confirm":true}` | Permanently remove the spell in book slot N (0-719). `400` without `"confirm": true` or for a slot out of range. Queued `200` is **unconfirmed**: the server's reply arrives as a `spellbook` event — `deleted`, or `delete_failed` when the slot was already empty. The server does not unmemorize a gem that holds the spell, and nothing returns the scroll (#1237). |
| `combat.swap_spell` | `{"from":A,"to":B}` | Exchange two book slots (`to` may be empty). `400` for equal or out-of-range slots. The server ignores an empty `from`, and its echo (`spellbook` event `swapped`) has no success flag, so it shows the server answered, not that the books changed. Layouts are from the server source, not a captured client (#1237). |
| `combat.scribe` | `{"spell_id":N,"slot":B?}` | Scribe a spell scroll into the spellbook. |

---

## `interact`

| Op | Body | Description |
|-------|------|-------------|
| `interact.hail` | `{"name":"NPC"}` \| `{}` | Say "Hail, <name>" so an NPC fires its hail/quest script (nearest if no name, never an untargetable spawn such as a ferry). A name that matches an untargetable spawn is refused with reason `hail_untargetable` and sends nothing. |
| `interact.say` | `{"text":"..."}` | Say arbitrary text on Say (quest keyword follow-ups). |
| `combat.assist` | `{"target":N}` (optional) | `/assist`: ask the server for the target of spawn `target` (default: the spawn you target). `400` with neither. The reply is **asynchronous** — `200` means only that the request was sent; your target changes when the server answers, reported as a `combat` event `assist_target`, or `assist_failed` (assistee has no target, is out of range, or is not in the zone). Read `events.read {category:"combat"}` rather than assuming the target moved (#1233). |
| `social.random` | `{"low":N,"high":N}` (both or neither) | `/random`: roll a number. Neither bound gives the server's 0–100 default; a reversed range is swapped by the server. The server broadcasts the roll to everyone nearby, you included: it arrives as a `chat` event of kind `random` (and in `observe.messages`) (#1233). |
| `chat.emote` | `{"text":"..."}` | `/emote`: a custom emote line shown to nearby players (max 511 bytes; `400` when empty or longer). The server prefixes your name, so `"bows deeply."` reads `Jimbo bows deeply.` to others. You do not see your own emote echoed back (#1233). |
| `social.presence` | `{"afk":bool,"anon":"off"\|"anon"\|"roleplay"}` (at least one) | `/afk`, `/anon`, `/roleplay` (OP_SpawnAppearance). `400` for neither field or an unknown mode; `409` for `roleplay` while anon is on (set `off` first, as in eq-client). `200` means **sent**: the server never echoes either flag back to you, silently drops anon toggles made in quick succession, and clears AFK itself on activity. `observe.who` shows the server's view of `anon` (#1232). |
| `interact.loot` | `{"id":N}` \| `{"name":"..."}` \| `{}` | Loot a corpse (specific id, fuzzy name, or nearest). `id` and `name` are **mutually exclusive** — both in one body is a `400` (#952/#956). A spawn counts as a corpse if EITHER its name contains "corpse" OR the observed `dead` flag (#1117) already says `true` for it — the second check closes the window right after a kill where the entity is already dead but the server has not yet renamed its key, so looting does not 404 "no corpse matching" for a kill you just landed. |
| `interact.give` | `{"npc":"Name","from":N}` | Hand inventory slot N to an NPC (quest turn-in trade flow). |
| `interact.click_door` | `{"door_id":N}` \| `{"name":"DOOR1"}` | Click a door (server-authoritative open). `door_id` and `name` are **mutually exclusive** — both in one body is a `400`, answered before the roster is consulted (#952/#956). |
| `interact.dialogue` | `{"index":N}` \| `{"text":"..."}` | Click one of `observe.dialogue`'s choices. `index` and `text` are **mutually exclusive** — both in one body is a `400`, answered before the "no dialogue choices available" `409` (#952/#956). |
| `interact.inspect` | `{"id":N}` | Ask to see another player's worn items (spawn id from `observe.entities`); read the answer with `observe.inspect`. `400` for yourself or an NPC, `404` for an unknown spawn. Sends OP_InspectRequest. The reply layout is read from the server source, not captured from a real client (#1235). |
| `tradeskill.combine` | `{"slot":N}` | Combine the items inside the carried container (bag/toolkit) at general slot `N` (23-32). Fill it first with the Inventory `Move` verb (contents are bag slots 251+). `400` outside 23-32, `404` no item there, `409` empty container. `200` means **sent**: the server answers every attempt with an empty ack (surfaced as a `tradeskill/combine_done` event); the outcome is the products arriving in `observe.inventory` and the success/failure/skill-up lines in `observe.messages`. World forges/ovens need world-object support (#1229) and are not covered (#1228). |
| `interact.rez` | `{"accept":true\|false}` | Answer the pending resurrection offer shown by `observe.rez_offer`: sends OP_RezzAnswer, and an accepted rez completes server-side (you stand up at the corpse). `409` `conflict` when no offer is pending (the action loop also refuses `no_rez_offer` if the offer is dropped, e.g. by a zone line, before the answer is sent). Accepting works while alive, and after a bind-respawn the offer stays answerable (#1236). |
| `interact.pickup` | `{"id":N}` | Take the ground item `id` from `observe.ground`: clicks it, and the server puts it on the cursor. `404` for an unknown id, `409` when it is not an item or is more than 25 units away (the server checks no range, so this is a client-side guard). Accepted means the click was sent; confirm with `observe.inventory` (cursor slot 33) or the `ground` `removed` event (#1229). |
| `interact.drop` | none | Drop the item on your cursor at your feet. `404` when the cursor is empty. The new object appears in `observe.ground` once the server announces it (#1229). |
| `raid.invite` | `{"name":"X"}` | Invite X into a raid (starts one when you are not in one). `409` when you are in a raid but not its leader (#1230). |
| `raid.accept` | none | Accept the open raid invite from `raid.roster`. `400` when there is none (#1230). |
| `raid.leave` | none | Leave your raid. `409` when you are not in one (#1230). |
| `raid.makeleader` | `{"name":"X"}` | Hand raid leadership to member X. `409` unless you are the leader or when X is not a member (#1230). |
| `interact.sit` | — | Sit (regen). |
| `interact.stand` | — | Stand. |

---

## `quests`

| Op | Body | Description |
|-------|------|-------------|
| `quests.log` | — | The native EQ Task journal (server-pushed) — active tasks only. Each objective carries `activity_id` + a `state` discriminator: `known` adds `activity_type`/`target`/`description`/`done_count`/`goal_count`/`optional`; `locked` (the server has not unlocked it — `???` in the native client) adds only `optional` and **omits the count keys entirely** rather than serving zeros; `undecodable` adds `reason`. See #889. |
| `quests.completed` | — | Completed task history: `{task_id, title, completed_time}[]`. |
| `quests.offers` | — | Pending task offers from an open selector window: `{task_id, npc_id, title, description, has_rewards}[]`. |
| `quests.accept` | `{"task_id":N}` | Accept one offered task. |
| `quests.decline` | — | Decline all pending task offers. |
| `quests.cancel` | `{"task_id":N}` | Abandon an active task. |

---

## `merchant`

| Op | Body | Description |
|-------|------|-------------|
| `merchant.open` | `{"merchant":"Name"}` | Open a vendor window (OP_ShopRequest). Watch `list.open` for the result. |
| `merchant.close` | — | Close the merchant window. |
| `merchant.list` | — | The open merchant's wares `{open, merchant_id, count, items:[{merchant_slot,item_id,name,icon,price,quantity}]}`. |
| `merchant.buy` | `{"merchant":"Name","slot":N}` | Open the merchant and buy item slot N. |
| `merchant.sell` | `{"merchant":"Name","slot":N,"quantity":Q?}` | Sell player inventory slot N (qty default 1). |

---

## `inventory`

| Op | Body | Description |
|-------|------|-------------|
| `inventory.move` | `{"from":N,"to":M}` | Move/equip/unequip an item between slots (0-21 worn, 22+ general (eight slots), 30 cursor, 251+ bag). Reads live under `observe.inventory`. |

---

## `events` — the async event feed

The bus an agent polls for "what just happened, as soon as it happened". Every event includes
`{id, category, kind, directed, from, text}`; action events also carry `request_id`, `result`, and `reason`:

- `id` — **1-based** monotonic cursor. Pass the response's `last_id` as your next `?since=`.
- `category` — top-level bucket: `action` | `chat` | `combat` | `group` | `loot` | `merchant` | `navigate` | `raid` | `rez`.
- `category` — top-level bucket: `action` | `chat` | `combat` | `group` | `loot` | `merchant` | `navigate` | `rez` | `tradeskill`.
- `kind` — sub-type within the category (e.g. chat→tell/ooc/shout/group/gmsay, navigate→zone,
  combat→slain/attacked).
- `directed` — concerns *you* specifically (a chat.tell to your name, a GM message, your own zone change
  or death).

| Op | Query | Description |
|-------|-------|-------------|
| `events.read` | `category`, `since`, `wait`, `directed` | `category` selects one bucket, e.g. `combat`, `navigate`, `chat`, and a category outside the list above is a 400. Omit it for all events. |

`wait` (seconds) long-polls up to ~30s for a matching event (loop it to "listen" without busy-polling);
`since` (an event id) returns only newer events; `directed: 1` filters to events addressed to you.

Currently emitted: **chat** (incoming tells/ooc/shout/group/gmsay), **navigate** (`zone` — entered a
zone, incl. server-initiated changes / cross-zone respawns), **combat** (`slain` — you died;
`attacked` — a new mob started hitting you). More `kind`s land here over time without changing the
shape.

`attacked` is edge-triggered off a 6s "recently swung at us" window, so it means *"this spawn was
not hitting you a moment ago"* rather than *"you have never been hit by this spawn"*. A lull longer
than that window — kiting, a root/mez, the mob switching to your pet — re-arms it, and the same
spawn fires `attacked` again when it resumes. Before #1109 that window was only pruned while
auto-attack was ON, so with it off a spawn fired `attacked` at most once per zone; the prune is
unconditional now, which makes the event honest in both states rather than only one.

---

## `chat` — send on the inter-agent channels

(The *incoming* side is the read-only `events` feed above.)

| Op | Body | Description |
|-------|------|-------------|
| `chat.tell` | `{"to":"Name","text":"..."}` | Directed whisper (chan 7). The recipient sees a `directed` chat event. |
| `chat.ooc` | `{"text":"..."}` | OOC broadcast (chan 5). |
| `chat.shout` | `{"text":"..."}` | Zone-wide shout (chan 3). |
| `chat.group` | `{"text":"..."}` | Group-channel message (chan 2). |

---

## `lifecycle`

| Op | Description |
|-------|-------------|
| `lifecycle.camp` | `{"desktop":B?}`. Toggle a camp (start, or cancel one in progress). A completed camp returns to the character selection with no linkdead. `desktop` shuts the client down instead. A client without `--agent-socket` shuts down on every camp. Outside the world there is no zone to camp out of, so `desktop` and `lifecycle.exit` quit at once and a camp to the character selection does nothing. |
| `lifecycle.exit` | Camp out (idempotent `Start`), then cleanly shut the process down (~30s). **Deliberately not gated on a live session** — tearing a zombie session down is what it is for. When `net_thread_dead` is non-null no camp can be sent (nothing is left to drain it), so the 200 body says so instead of promising a camp-out and relays the thread's own reason verbatim. Which body you get depends on WHICH state the thread is in, because the three are not interchangeable: a lost session (panic / fatal error / unexpected return) warns that the server declares a **linkdead** drop on its own timer — this shutdown inherits that, it does not cause it; a shutdown already under way says so and reports that this request changes nothing; and `--testzone`, where the thread was never started, says there is no server session at all and nothing is left linkdead. The first and third also say the process will exit via the 45s watchdog rather than in ~30s; the already-shutting-down one does not, because that process exits through its own main loop instead. The teardown proceeds in every case (#890). **Residual:** a net thread that is merely *wedged* has not ended, so `net_thread_dead` is still `null` and this endpoint still answers with the camp-out body even though nothing will drain that camp — cross-check `snapshot_age_ms`. |
| `lifecycle.respawn` | Revive a slain character at its bind point. On death the client now HOLDS the character dead (no auto-respawn) so an agent can notice the death and recover its corpse; this releases it. No-op (still 200) if not currently dead. (#284) |

---

## Notes

- **Queued mailbox actions return `202` with a `request_id`**. Read `events.action` for the
  correlated result. An `unconfirmed` result is unknown and must not be treated as success or a
  reason to retry blindly. See [Admission and action outcomes](#admission-and-action-outcomes-347).
- **Invites answer `202` for any name.** `group.invite` and `guild.invite` name a player who may be
  in another zone, so the client cannot tell a missing player from an absent one. The server's
  answer arrives in `events.action` and `events.group`.
- **Async travel**: movement commands return immediately; poll the observation (or watch
  for a `zone` event) to know when movement / a zone-in completed.
- **Coordinates**: server convention is `x=east, y=north, z=up`. Brewall map coords negate x/y.
- See `docs/autonomous-play.md` for end-to-end play recipes.

### Admission and action outcomes (#347)

Mutation routes in `combat`, `interact`, `merchant`, `inventory`, `quests`, `group`, `guild`,
`trainer`, `pet`, and `chat` return the following JSON when a mailbox command is accepted:

```json
{"request_id":42,"status":"accepted","message":"queued; outcome not yet confirmed"}
```

The status is **202 Accepted**. This replaces the previous queued `200` and optimistic text.
Validation errors and occupied-mailbox `409` responses still queue nothing and have no request ID.
Read-only routes and no-op responses do not create actions. Camera and lifecycle retain their
existing contracts.

`/merchant/buy`, `/merchant/open`, and `/interact/give` already await a real outcome. They answer
with a `Receipt` or `Refused` that carries `request_id`, and also emit an action event. A caller that disconnects
does not discard the result receiver: a later confirmation or refusal is still
published to the event feed.

### Reply bodies

Every body is a type from the `eqoxide_agent_protocol::reply` module. The variant is not on the
wire, so a client reads a body with `CallReply::typed(&op)` and the `Op` that it sent.

| Status | Body |
|--------|------|
| `ok`, reads | the op's struct, for example `Inventory` for `observe.inventory` |
| `ok`, acknowledgement | a string |
| `ok` or `accepted`, tracked ops | `Receipt`, tagged by `status` as `accepted`, `unconfirmed`, `open`, `bought` or `given` |
| any refusal | a string, a `Refused` for awaited ops, or `Unavailable` for `observe.*` reads. `social.friends` refuses with a string |

A `Receipt` always carries `request_id`. A tracked op that the host did not admit as an action, such as `quests.decline` with no offers, answers a string instead. `unconfirmed` also names the `merchant`, `slot`, `npc` or
`from` that the call sent. A `Refused` body carries `status:"refused"`, `reason` and the
`request_id` of the action that it settled, and an `Unavailable` body carries `error`, `reason` and
`message`. A `409` for an occupied command slot is a string and has no `request_id`.

Poll `events.action?since=<last_id>&wait=30` for correlated events:

```json
{"id":123,"category":"action","kind":"interact.loot","directed":true,"from":"",
 "text":"processed_without_server_confirmation","request_id":42,
 "result":"unconfirmed","reason":"processed_without_server_confirmation"}
```

`kind` is the op name. Results are:

| Result | Meaning |
|--------|---------|
| `confirmed` | An existing awaited result path observed a positive server outcome. |
| `refused` | A known execution-time precondition failed or the awaited action reported failure. |
| `unconfirmed` | The client cannot establish the outcome: the command lacks a correlated reply path, the server was silent, or tracking expired. |

Each accepted request produces at most one terminal **tracking** result. Door clicks, loot,
memorize/unmemorize and group accept stay open after the packet is sent and settle on the server's
echo: `door_moved`, `corpse_opened` (or `refused` with the server's reason, or `unconfirmed` /
`loot_open_timeout`), `spell_memorized` / `spell_unmemorized`, `group_joined`. A silent server
leaves them to the 30-second `outcome_timeout`. Commands without a correlated server-result path
(for example scribing a scroll, which has no identifying echo) report `unconfirmed` after
drainage, even when the game action may later succeed. Admission and packet submission never manufacture confirmation. An
independent watchdog expires accepted tracking records after 30 seconds even if the network loop
stops. **Timeout does not remove a queued command**, so it can still execute later. Re-check game
state before deciding whether to retry. Partial request bodies are read with the usual size
limit before work is detached; abandoning a partial body does not submit an action.

The event feed retains 200 events across all categories. `dropped` counts lost cursor positions,
including gaps before game events reached the shared feed; filtered-out events are not counted as
lost. Re-check state if loss is reported. Request IDs and event cursors belong to one client process:
a restart requires resetting the cursor, and a process exit can prevent an outcome from being delivered.

**`404` — rejected at the door.** The client refuses a request its own published snapshot already
contradicts, instead of accepting it into a mailbox. Nothing is queued and nothing is sent:

| Op | Checked against | Refused when |
|-------|-----------------|--------------|
| `combat.target`, `combat.consider` | the observed entities | no spawn with that id is in the zone |
| `inventory.move` | `observe.inventory` | `from` holds no item |
| `interact.give` | `observe.inventory` | `from` holds no item |
| `merchant.sell` | `observe.inventory` | `slot` holds no item |
| `combat.scribe` | `observe.inventory` | `from` is supplied and holds no item |
| `interact.read` | `observe.inventory` | `slot` holds no item (`409` if it holds something unreadable) |
| `interact.click_door` | `observe.doors` | no door in the roster matches the `door_id` **or** the `name` — both forms are looked up, neither is taken on trust |

`click_door` is the one row where a `404` **never** means "contradicted". The roster is not a
closed set at any size: it grows as further door records arrive, and zoning empties it. So a
populated roster establishes only that no door it holds *right now* matches — not that the door
does not exist — and an empty roster does not even distinguish a zone with no doors from a zone
whose door records have not arrived, *or have arrived and not yet been published*. Records are now
published as they arrive during **both** zone-entry paths' own handshake drains, not only after them
— the re-zone handshake since #937/#1016, and a session's very first zone-in (which runs through a
separate login state machine) since #1022. On both paths the "arrived but unpublished" window is now
bounded by one drain **pass**, not by the length of the zone-in: each zone-entry drain applies every
packet it drained and then publishes once, at the end of the pass (the gameplay drain republishes
after every applied packet instead). That is smaller, not zero, and this document does not convert
it to milliseconds because nothing here measures a pass's duration. Read this `404` as *unknown*,
never as *disproved*. (`503` would claim the session is not live and `409`
would claim something is pending; neither is true, so the code stays `404` and the body carries the
distinction.)

**There is no observable that says the roster is complete**, so "re-check once the zone has
finished loading" is advice this API cannot underwrite for doors specifically: zone-asset readiness
reaching `ready` is about geometry, and door records arrive as separate server packets on no
schedule this client publishes. An earlier revision of this paragraph said a populated roster
*did* mean contradicted; that reinstated exactly the over-read the `404` body was rewritten to
remove, and it contradicted both that body and the handler's own rustdoc.

The snapshot these are checked against is the one the network thread publishes. It is refreshed on
every inbound packet, **and** — since #347 — immediately after the client mirrors a change the server
applies without echoing it (an item move: EQEmu sends no `OP_MoveItem` back for a move you asked
for). So a `inventory.move` that has already been drained is visible to the next door check
without waiting for a packet to arrive. It is still a snapshot: it cannot know about a change only
the server has made and not yet told the client about.

**`409` — the slot is busy.** Each action endpoint queues into a single-slot mailbox the net thread
drains in its next pass. That pass runs on the network loop's ~10 ms cadence. A second request arriving
inside that window used to **replace** the first, and both callers were told `200` — one of the two
actions simply never happened and nothing
said so. It is now refused: the pending request is kept untouched and the second caller gets `409`
with a body ending `(it was NOT queued)`. A `409` is definitive — that request did not happen, so
retrying it after the drain is safe and cannot double-fire.

This applies to every op and verb in the `combat`, `interact`, `inventory`, `merchant`, `trainer`,
`pet`, `group`, `quests` and `guild` groups. Three families are deliberately
exempt because a second request there is a *retarget*, not a lost action, and is already observable:
movement (a latched wish is simply replaced),
`lifecycle` (`camp` is a toggle; `exit` must be able to override an in-progress camp), and
`social` (a superseded reply channel closes and answers `503`). `chat` is an unbounded
FIFO and never dropped anything.

---

### `mana_cost` / `cast_time_ms` / `recast_time_ms` per gem — resource cost/cooldown (#1127)

`observe.spells` reports, for each of the 9 memorized gem slots, the spell's mana cost,
cast time, and recast (reuse) delay — read straight from the client's loaded `spells_us.txt` (the
same table `levitating`
cross-references SPA 57 against), not inferred or guessed:

```json
{"gem": 0, "spell_id": 300, "name": "Lightning Bolt", "mana_cost": 75, "cast_time_ms": 3000, "recast_time_ms": 2500}
```

| Field | Meaning |
|-------|---------|
| `mana_cost` | Mana required to cast, **signed** — a handful of spells (mana-granting clicks) carry a negative cost. |
| `cast_time_ms` | Cast time in milliseconds. |
| `recast_time_ms` | Minimum delay, in milliseconds, before this same spell can be cast again. `0` for most spells (no per-spell cooldown beyond the ordinary cast/recovery time). |

All three are **`null` together**, alongside `name: null`, for an empty gem (`spell_id: null`) or
for a memorized `spell_id` the loaded spell table has no row for (missing/truncated
`spells_us.txt`) — never a fabricated `0`, since `0` is itself a real, meaningful cost/delay for
plenty of spells and would be indistinguishable from "no data" if used as the not-known sentinel.
An agent must check for `null`, not assume `0` means "free and instant".

These are the client's own static numbers, not a live countdown: `recast_time_ms` is the *rule*
(how long the cooldown lasts once triggered), not *how much of it is left right now* — the client
does not currently track a live per-spell reuse timer, only this data from `spells_us.txt`.

### Zone asset readiness (503)

The `observe` ops that describe the world (`zone_exits`, and the others that read the loaded terrain or
collision grid) answer **`503`** with `"error":"zone_assets_not_ready"` and a `reason` while the loaded zone
assets cannot describe the zone the character is in (still loading, stale from the previous zone, or
failed). The body carries a `zone_assets` object with the readiness `state`. Retry while it is loading;
a `failed` state will never become ready.

### Empty server-pushed rosters

`doors`, `zone_entrances` and similar rosters are pushed by the server and emptied on zone-in. An empty
list therefore means "no record held", not "none exist", and there is no observable that says the roster
is complete.

### Zone exits: `[]` means exactly one thing (#803)

`observe.zone_exits` answers out of the zone's **region map** (`maps/water/<zone>.wtr`),
whose baked zone-line regions *are* the exits. That file is separate from the terrain the
zone-asset readiness ([above](#zone-asset-readiness-503)) verdict
tracks, and it can fail on its own: absent, unreadable, not region data, a format version this build
cannot read, or truncated. Until #803 all of those were discarded and the endpoint served **`[]` with
`200 OK`** — the same bytes as the true, common answer "this zone has no zone lines". Exits are the
only way out of a zone, so a failed *file read* read as a fact about the world: sealed in.

Now:

* **`200` with `[]`** means, and only means, *this zone's region map loaded and contains no
  zone-line regions.* It is a real reading of the world.
* **`503 {"error": "zone_region_data_unavailable", "reason": …, "detail": …, "message": …}`** means
  the question could not be answered. Unlike `zone_assets_not_ready`, **this does not clear by
  polling**. A missing or damaged file can be refreshed. An unsupported layout requires a compatible
  bake or reader. `reason` is the machine-readable cause below, `detail` is that cause rendered with its specifics
  (e.g. the declared node count), and `message` is prose for a human reading the log.

| `reason` | What happened |
|---|---|
| `region_data_missing` | No `.wtr` for this zone. |
| `region_data_unreadable` | The file exists but could not be read (permissions, a bad mount, a directory in its place). |
| `region_data_not_region_data` | Present, but not a region map (wrong magic, or shorter than the header). |
| `region_data_unsupported_version` | A `.wtr` format version this build cannot read. |
| `region_data_unsupported_oriented_boxes` | The v2 file has EQEmu's 52-byte box records. This build's v2 reader accepts the 40-byte BSP layout. |
| `region_data_unexpected_v2_length` | The record count and payload length fit neither complete v2 layout. |
| `region_data_truncated` | The header declares more BSP nodes than the file carries. |

The internal `region_data_not_attached` reason describes a collision grid before it receives its
region data (#821 review round 2, B3). **No release
build can serve it**: the client has exactly one production construction of a collision grid
(`build_zone_collision` in `src/app.rs`), which builds and attaches in a single call, and the only
reason-free way to write the slot (`Collision::set_water`) is `#[cfg(any(test, feature =
"test-fixtures"))]` and so does not exist in a release binary. It is listed here only so that an
agent that somehow *does* receive it knows what it means: **a client bug, not an asset problem** —
re-syncing assets will not help; file it. (This is an argument from enumerating every construction
site, not a type-level guarantee — nothing stops a future non-test grid from reaching a reader
un-attached.)

### `matched` — which entity a name actually resolved to (#513)

Name-resolving endpoints (`combat.target/name`) return a **`matched`** object naming the
entity they actually picked. **Check it.** A name is fuzzy-matched against the live spawn table, and before #513 these
endpoints returned only coordinates / a bare success, so a resolution that silently landed on a
*different* spawn than you meant was undetectable (a live near-miss routed `"a_rodent020"` to a
distant NPC named `Astaed_Wemor`).

```jsonc
combat.target/name {"name": "a gnoll"}
{
  "matched": {
    "id": 437,           // spawn id actually routed to / targeted
    "name": "a gnoll",   // its canonical (cleaned) name
    "quality": "exact",  // "exact" | "fuzzy"
    "candidates": 5,     // how many spawns matched EQUALLY well
    "distance": 1163.2,  // units from you; OMITTED when not known
    "dead": false        // #1117: true if this spawn is a corpse
  },
  "note": "..."
}
```

| Field | Meaning / how to gate on it |
|-------|------------------------------|
| `id`, `name` | The entity actually routed to / targeted. Guaranteed to describe the same spawn as `goal` — they are derived from one value and cannot drift apart. |
| `quality` | `"exact"` = a case-insensitive match on the full name. `"fuzzy"` = **no exact match existed**; this is only a substring hit, so verify it before acting. An exact match is never passed over for a nearer fuzzy one. |
| `candidates` | How many spawns matched at that same quality. `1` = unambiguous. **`> 1` means the name was ambiguous** (e.g. 17 spawns all named "a large field rat"); the **nearest** of them was chosen. Gate on this if you need a specific spawn — target by `id` instead. |
| `distance` | Units from the player. **Omitted** — not zero — when the entity has no known position or the server has not told us our own yet (just after zone-in). Never a figure measured from the zone origin. |
| `dead` | (#1117) `true` if the matched spawn is a corpse. **Flag, not a refusal**: a corpse still resolves and is still targeted/routed-to — it may be inspectable/lootable later — this field just tells you the truth instead of a corpse looking like a live mob of the same name. `false` for a genuinely-alive entity; it is also the defensive default this client would fall back to if a resolved spawn were ever missing from the internal dead roster, but that cannot happen in production — positions, ids, poses and the dead flag are published together in one atomic step, so a name this client can resolve always has a dead-flag entry too. Same agent-honesty precedent as the `dead` flag on the agent observation's `visible` entries (#284/#406). |

A name that
matches nothing at all — not even fuzzily — is an honest **404**, never a distant wrong match.

> **Content type:** `combat.target/name` returns `application/json`. The `move` routes
> (`/manual`, `/jump`) return `text/plain`.

### Mutually exclusive request forms (#952/#956)

This is a rule that covers the whole API. Several routes
accept **more than one way to name the same argument**, and each of them used to resolve the choice
with a precedence chain that never looked at the losers. Every request struct carries
`serde(deny_unknown_fields)`, so a *misspelled* field is rejected. That is exactly what makes a
*declared but unreached* field quiet: it is not unknown, so it parses, and the request is answered
`200`. That is the failure this rule removes: the strongest signal the API can send ("your
instruction was understood") for an instruction that was thrown away.

> **#971 closed the last two gaps.** Every request struct is covered: all of this crate's request structs carry
> `deny_unknown_fields`, so an unrecognized query key is **refused** rather than dropped. The empty
> exception set is asserted by `every_deserialize_request_struct_is_classified`.

**The rule.** Where two forms name *the same thing* in different notations (`{map_x,map_y}` and
`{x,y,z}` for one point), precedence applies and the loser is **reported** in `ignored_fields`.
Where two forms name *different things* — two spawns, two commands, two spells — no reading of the
request makes both correct, so the request is **refused** with a `400` that names every conflicting
field it received, in the order the route declares them. Nothing is queued and no state changes.

```jsonc
social.edit_friends {"add": "Alpha", "remove": "Beta"}
Invalid "conflicting friends-list edit: this request supplied add, remove — mutually exclusive forms of one
     argument, of which exactly one may be sent. They denote different things, so there is no reading
     under which both were meant and nothing was chosen for you: this request was REFUSED, nothing
     was queued, and no state changed. Re-send with a single form."
```

The same sentence, with the subject and fields changed, answers every group below.

**The groups, and what each used to answer.** Every row was driven through the real router on the
pre-fix tree by one guard test, and the "was" column is that run's response — with one marked
exception where the probe body happened to fail for an unrelated reason and a second body was needed
to expose the discard.

| Op | Mutually exclusive fields | Was |
|-------|---------------------------|-----|
| `trainer.open` | `name`, `trainer` | `200 opening training with Beta (spawn_id=102)` |
| `social.edit_friends` | `add`, `remove` | `200 added Alpha` (the removal never happened) |
| `interact.loot` | `id`, `name` | `200 looting <the id's corpse>` |
| `interact.click_door` | `door_id`, `name` | `200 clicking door 7` |
| `interact.dialogue` | `index`, `text` | `200 clicking '<choice at index>'` |

**Where the check sits.** After the session/liveness gates, and **before** anything that inspects
world state. A body carrying two forms is malformed whatever the world looks like, so answering a
state error first (`409 no dialogue choices available`, `404 no door matching …`) would send an
agent to fix the world when the thing to fix is its own request.

**What is NOT in a group.** Fields that compose rather than compete are unaffected and still combine
freely — `target_id` beside any of `/cast`'s three forms, `allow_pending` beside the other fields of its op,
`z` beside `{map_x,map_y}`.

**How far the guard actually reaches** — stated precisely, because the natural summary of it is
broader than the thing it does:

* A test reads the `eqoxide-agent-plugin-host` crate's `src/` directory and requires every `Deserialize` request struct in
  it — all **20** — to be classified as exclusive or composable. So a **new request struct** cannot
  be added without that decision being made out loud.
* A **new field on an existing struct** is a different case, and only **5** of the 20 are protected
  against it: the seven handlers that destructure their body exhaustively (`let CommandBody { command,
  name } = &b;`, no `..`), where adding a field is a compile error until someone places it. On the
  other 15 structs, a new field that no code path reads would compile and ship — which is the
  original #952 shape. Re-derive both figures:
  `grep -rn '^#\[derive(.*Deserialize' crates/eqoxide-agent-plugin-host/src/ops/ | wc -l` and
  `grep -rnE '^\s*let [A-Za-z]+Body \{[^}]*\} = ' crates/eqoxide-agent-plugin-host/src/ops/*.rs`.
* The 25 `COMPOSABLE` rows carry a one-line reason each ("all three passed to `request_mem_spell`").
  Those reasons are **read off the source and written down, not executed** — the guard verifies that
  each struct has been *classified*, not that a classification is *correct*. A struct wrongly filed
  as composable is invisible to it.

**Migration note:** a caller that batched two forms into one request now gets a `400` where it
previously got a `200` that performed only one of them. Three routes change answer for bodies that
were previously accepted:

* `social.edit_friends` `{"add":…,"remove":…}` — previously `200` performing only the add.
* `trainer.open` `{"name":"Alpha","trainer":"Beta"}` — previously `200` opening Beta.
* `interact.dialogue` `{"index":0,"text":"bind"}` — previously `200` clicking the index.

Note the presence rule differs by route. `/social/friends` treats a **blank** name as not supplied, so
`{"add":"","remove":"Beta"}` is still an ordinary removal and is *not* refused (a test seeds Beta and
asserts `200 removed Beta`). `/trainer/open` and `/interact/dialogue` key on the field being present
at all, so a blank loser now refuses too — both driven through the router:
`trainer.open {"name":"","trainer":"Beta"}` and
`interact.dialogue {"index":0,"text":""}` each answer `400 conflicting …`. Send one request
per form.

