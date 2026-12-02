# Audio (#226)

The client ships no native audio. Every sound is Ogg Vorbis baked by the asset server
(`eqoxide_asset_server#32`) and synced like any other asset into `models_dir()`:

| Set | Files | Used for |
|-----|-------|----------|
| `sound/common` | `sound/ogg/<name>.ogg` | the ambient sounds emitters refer to |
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

## Assumptions and not yet done

- Emitter x/y are stored negated relative to server coordinates (same as zone map files). This
  was inferred from the map convention, not yet confirmed in-game.
- `GlobalSfx` emitter slots (indices into an exe-baked table) are not played.
- No combat, spell or UI sound triggers yet, so the Effects volume has nothing to control.
- `.xmi` MIDI music is not baked (needs a soundfont).
- One-shot ambience repeats on a fixed random 4-10 s gap. The `repeat_*` bytes in `_sounds.eff`
  are not delays for the zone-bank emitters (they mirror the radius), so the client ignores them;
  how the native client times these is unknown.
