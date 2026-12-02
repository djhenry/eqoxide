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
| melee hit (`OP_Damage`, damage > 0) | `FlshHit1/2`, at the target |
| melee miss (damage 0) | `Swing`, at the swinger |
| blocked / parried / riposted / dodged (-1..-4) | `SwordBlk`, at the target |
| harmful spell lands (`OP_Damage` with a spell id) | `SpelHit1-4`, at the target |
| beneficial spell lands | `SpelGdHt`, at the target |
| the player's own cast begins (`OP_BeginCast`) | `SpelCast` |
| level gained (`OP_LevelUpdate`, not the zone-in seed) | `LevelUp` |

These are the generic classic effects, not per-spell or per-weapon: the native client picks a
spell's sounds from its spell-effect record and a creature's from its model, which are not baked
yet. `animationsounds.txt` (animation code → sound) is baked by the asset server but not used.

## Assumptions and not yet done

- Emitter x/y are stored negated relative to server coordinates (same as zone map files). This
  was inferred from the map convention, not yet confirmed in-game.
- `GlobalSfx` emitter slots (indices into an exe-baked table) are not played.
- UI sounds (buttons, doors, loot) are not wired; only the combat and spell cues below are.
- `.xmi` MIDI music is not baked (needs a soundfont).
- One-shot ambience repeats on a fixed random 4-10 s gap. The `repeat_*` bytes in `_sounds.eff`
  are not delays for the zone-bank emitters (they mirror the radius), so the client ignores them;
  how the native client times these is unknown.
