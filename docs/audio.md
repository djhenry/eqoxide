# Audio (#226)

The client ships no native audio. Every sound is Ogg Vorbis baked by the asset server
(`eqoxide_asset_server#32`) and synced like any other asset into `models_dir()`:

| Set | Files | Used for |
|-----|-------|----------|
| `sound/common` | `sound/common/sounds.json`, `sound/ogg/<name>.ogg` | sound number → name table; sound-bank effects |
| `sound/<zone>` | `sound/<zone>/emitters.json` | positional ambience for the zone |
| `music/<zone>` | `music/<zone>.ogg` | looping zone music |

`sound/common` syncs at startup; the zone sets sync best-effort before the zone geometry (so a zone that fails to load still gets sound), so a
server without audio just leaves the game silent. With no output device the audio system is a
no-op.

`--headless` loads no audio at all: no output device is opened, `sound/common`, `sound/<zone>` and
`music/<zone>` are not downloaded, and `App.audio` is `None`.

Crate `eqoxide-audio`: `manifest` (server JSON shapes), `ambient` (pure emitter/day-night/repeat
logic and the distance falloff: full volume to 20 units, silent at 200), `AudioSystem` (rodio
playback, voice caps, path-traversal guard). Volumes and mute live in `AudioSettings`
(`eqoxide-core`), edited in Options → Audio and persisted to `<config dir>/eqoxide/audio.json`.

## Assumptions and not yet done

- Emitter x/y are stored negated relative to server coordinates (same as zone map files). This
  was inferred from the map convention, not yet confirmed in-game.
- `GlobalSfx` emitter slots (indices into an exe-baked table) are not played.
- Not wired yet: combat/spell/UI sound triggers. `AudioSystem::play_number` and
  `play_number_at` exist for them.
- Zone music and looping ambience use `LoopingFile`, not rodio `repeat_infinite()` (silent for Vorbis).
- `.xmi` MIDI music is not baked (needs a soundfont).
- One-shot ambience repeats on a fixed random 4-10 s gap, and an emitter never overlaps its own
  previous clip. The `repeat_*` bytes in `_sounds.eff` are not delays for the zone-bank emitters
  (they mirror the radius), so the client ignores them; how the native client times these is unknown.
