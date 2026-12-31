# Audio (#226)

The client ships no native audio. Every sound is Ogg Vorbis baked by the asset server
(`eqoxide_asset_server#32`) and synced like any other asset into `models_dir()`:

| Set | Files | Used for |
|-----|-------|----------|
| `sound/common` | `sound/common/sounds.json`, `sound/ogg/<name>.ogg` | sound number → file table; the sounds emitters and cues refer to |
| `sound/<zone>` | `sound/<zone>/emitters.json` | positional ambience for the zone |
| `music/<zone>` | `music/<zone>.ogg` | looping zone music |

`sound/common` syncs at startup (`src/main.rs`). The zone sets sync best-effort ahead of the zone
geometry, so a zone whose geometry fails to load still gets its sound; a server without audio just
leaves the game silent. With no output device the audio system is a no-op.

`--headless` loads no audio at all: no output device is opened, none of the sets above are
downloaded, and `App.audio` is `None`.

A windowed client inside `gamescope --backend headless` is silent in the same way, since its window
is never shown (agents run it like that to take screenshots). The client finds this from the command
lines of its parent processes (`src/hidden_display.rs`), so it works on Linux only. Other hidden
displays, such as Xvfb, are not detected.

Audio manifests that require `audio-ogg-v1` need a client that advertises it alongside
`legacy-assets-v1`. The client still requests reader version 1 and accepts legacy-only
manifests. Deploy a compatible client before publishing audio sets that require the new token.

Entering a different zone stops the previous track and requests only `music/<zone>.ogg`.
An unsuccessful music sync can still leave a usable track in the local cache. If the track
cannot be read or decoded, the zone has no background music. The client does not substitute
a MIDI track or another zone's music.

## Engine

Crate `eqoxide-audio`: `manifest` (the emitter JSON shape; an emitter or sound kind it cannot read
is skipped, not fatal), `ambient` (pure emitter/day-night/repeat logic and the distance falloff:
full volume to 20 units, silent at 200), `AudioSystem` (rodio playback). Volumes and mute live in
`AudioSettings` (`eqoxide-core`), edited in Options → Audio and persisted to
`<config dir>/eqoxide/audio.json`.

- **No disk I/O on the render or audio thread.** `tick` asks a loader thread to read files and
  starts voices when the bytes arrive; playback runs over in-memory bytes. A reply for a zone
  already left is dropped.
- **Looping** uses `LoopingFile`, not rodio's `repeat_infinite()`, which is silent for Vorbis (the
  decoder reports a zero-length first span).
- **Failed files are remembered.** An emitter whose `.ogg` is missing or will not decode is not
  asked for again until the next zone.
- **Zone and sound names are vetted** before they become paths: zone names are `[A-Za-z0-9_-]`,
  sound names are bare file stems.
- **Session-driven.** `App::update_audio` leaves the zone while the link is down and enters the
  current zone once it has loaded; entering the same zone again is a no-op.
- Caps: 8 looping and 24 one-shot ambient voices. An emitter never overlaps its own previous clip.

## Combat and spell cues

Packet handlers call `GameState::push_sound(number, position)` (`eqoxide-core::sound_cue`); the
numbers are `soundassets.txt` entries, resolved to files through `sound/common/sounds.json`. The
queue is bounded and sequence-numbered because the app only sees published snapshots: `update_audio`
plays the cues newer than the last it played. They run on the Effects bus, fade with distance from
the player like ambience (full to 20 units, silent at 200), and are capped at 16 at once.

| Event (source) | Sound |
|----------------|-------|
| melee hit (`OP_Damage`, damage > 0) | by the skill byte: `Club`, `Stab`, `Impale`, `BashShld`, `ArrowHit`, `KickHit`, `RndKick`, `PunchHit`, else `FlshHit1/2`; at the target |
| melee miss (damage 0) | `Swing` (`SwingBig` for two-handed skills), at the swinger |
| blocked / parried / riposted / dodged (-1..-4) | `SwordBlk`, at the target |
| spell lands (`OP_Damage` with a spell id) | the spell's own landing sound, else `SpelGdHt` / `SpelHit1-4`; at the target |
| the player's own cast begins (`OP_BeginCast`) | the spell's own cast sound, else `SpelCast` |
| NPC is hurt or dies | the race's hit (one of four) or die sound, at the NPC |
| swing, kick, bash, shot or cast animation (`OP_Animation`) | by the animation code, the race and what is held; see below; at the actor |
| door opens or closes (`set_door_open`, on a real change) | by the door's `opentype`: wood, metal, stone, sliding, trap door, drawbridge, lever or lift; at the door |
| translocate completes (`OP_Translocate`, `Complete` = 1) | `Teleport` |
| loot window opens / closes | `Chest_Op` / `Chest_Cl` |
| merchant purchase confirmed | `BuyItem` |
| level gained / lost (`OP_LevelUpdate`, not the zone-in seed) | `LevelUp` / `LevDn` |
| a task goes from active to completed | `EndQuest` |
| player footsteps, jump landing, hard fall, water entry / exit | one of four walk or run steps every half second while moving, `jumpland`, `fall_hit`, `WaterIn` / `WaterOut` (derived each frame from movement) |
| player jumps, swims, treads water, climbs | the race's jump, swim, tread or climb sound; strokes every 0.55 s, treading every 0.6 s, climbing every 0.5 s |
| thunder while it rains | `thunder1/2`, every 25-70 s |

## Creature sounds

Creature sounds come from `racedata.txt`, which the asset server bakes into the `creatures` table in
`sounds.json`: race → male and female rows of 44 sound numbers by slot. An empty slot may stand for
another slot or a fixed sound, numbers up to 31 are not played, and a few races borrow another
race's row (`eqoxide-core::creature_sound`). A race with no row has only the fixed stand-ins.

**Animations.** Swings sound when the animation arrives, not when damage does. A whip, a shield or an
empty off hand replaces the creature's own sound. For one-handed, hand-to-hand and swimming attacks
an NPC voices only one swing in three: an armed one always whooshes, an unarmed one that stays quiet
makes a generic swing noise. Spell-cast animations play the race's cast sound.

**Attached sounds** (`eqoxide-core::creature_voice`) follow each NPC and other player:

| Doing | Sound |
|-------|-------|
| standing or resting | the race's standing loop, if it has one |
| standing | every 5 s a one-in-four chance of an idle sound, played once, after which the loop resumes |
| moving no faster than its spawn walk speed (or backwards) | walk loop |
| moving faster | run loop |
| dead | silent |

They are at full volume within 3 units, silent at 72, and capped at the 12 nearest. Any change of
what the creature is doing restarts the sound.

Per-spell sounds come from the baked `spell_effects` table in `sounds.json`: spell id → effect
record (`spells_us.txt` field 145) → `[cast, land]` sound numbers from `spellsnew.eff`. A spell with
no record, or whose record has no such sound, falls back to the generic ones. Spells newer than the
classic effect file index past it and so are generic.

## Assumptions and not yet done

- Emitter x/y are stored negated relative to server coordinates (same as zone map files). This
  was inferred from the map convention, not yet confirmed in-game.
- `GlobalSfx` emitter slots (indices into an exe-baked table) are not played.
- Not wired: jump, swim and climb sounds for anyone but the player, steps while walking crouched,
  the death shudder, `animationsounds.txt` (baked, unused; it only overrides a few player-model
  animations), and the door opentypes in the 60-84 range, which are silent.
- The player's own swings and cast animations sound only if the server sends the player their own
  `OP_Animation`; whether EQEmu does is unverified.
- An idle sound is held for 3 s as a stand-in for the animation's length. A few races that switch
  from walk to run at a different speed are treated like the rest. That an NPC loops its standing
  and movement sounds, and which of the original client's animation behaviours it follows, are
  inferred.
- `Button_1` (UI click) is deliberately not played: the original client never plays it, and its
  button sound fields are unused. `BoatBell` is not triggered by any boat event in the original
  client; it is a positional ambient emitter listed in the per-zone `.emt` files of six zones
  (abysmal, hatesfury, shipmvm, shipmvp, shipmvu, shippvu), which the asset server does not bake.
- Player footsteps are random walk and run steps even for a race with its own walk sound.
- Footsteps are a half-second time gate. Landing and water entry use their own thresholds rather
  than the original client's velocity checks, and water states are not told apart (water, lava).
- `.xmi` MIDI music is not baked (needs a soundfont). EQG zones are not baked by the asset server.
- One-shot ambience repeats on a fixed random 4-10 s gap. The `repeat_*` bytes in `_sounds.eff`
  are not delays for the zone-bank emitters (they mirror the radius), so the client ignores them;
  how the native client times these is unknown.
- None of the cues above has been heard in a live session yet.
