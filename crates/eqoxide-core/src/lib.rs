//! `eqoxide-core` — the dependency-free leaf modules peeled off the `eqoxide` crate as the first
//! member of the Cargo workspace (#544 Step 2a).
//!
//! These modules were verified to have **no up-reference** into any higher layer (net, render, ui,
//! command) before extraction, so this crate is a pure leaf that the app crate (`eqoxide`) depends
//! on — never the reverse. `crate::` inside this crate now resolves to `eqoxide_core`; the app crate
//! re-exports each module (`pub use eqoxide_core::…`) so existing `crate::<mod>` paths across the
//! tree keep resolving.
//!
//! - `audio_settings` — user audio volumes/mute + persistence (#226)
//! - `charname`    — character-name normalization + the locally-decidable subset of the server's
//!   OP_ApproveName name rules (#1092)
//! - `config`      — client config (YAML) loading
//! - `coord`       — EQ coordinate-space math (deliberately dependency-free)
//! - `entity_motion` — per-entity velocity sampled from server position updates
//! - `eqstr`       — EQ string-table (`eqstr_us.txt`) lookups
//! - `game_state`  — server-authoritative world snapshot the render/net/agent-ops layers share (#544 Step 2b)
//! - `lift`        — Kelethin lift platform motion (opentype 59), shared by renderer, collision and agents
//! - `pet`         — RoF2 `PetCommand_Struct` command constants (#544 Step 2h)
//! - `physics`     — pure movement/physics constants + kinematics shared by movement (#544 Step 2d)
//! - `race_class`  — EQ class-id→name / race-id→archetype-code lookup tables (#544 Step 2h)
//! - `region_map`  — zone `.wtr` region/water map parsing
//! - `session`     — pre-game session phases, commands and snapshot (#1238)
//! - `skills`      — skill id ↔ name tables
//! - `spells`      — `spells_us.txt` id→{name,icon} tables (#544 Step 2b)
//! - `ucs`         — UCS (chat-server) connection-params POD (#544 Step 2b)
//! - `zone_cross`  — zone-line crossing decisions shared by the net thread and the agent-op surface
//!   (the #679/#683 unresolved-cross gate, the #713 attempt bound + best-effort marker)
//! - `zone_map`    — zone short-name / id maps

pub mod audio_settings;
pub mod charname;
pub mod config;
pub mod coord;
pub mod creation;
pub mod creature_sound;
pub mod creature_voice;
pub mod entity_motion;
pub mod footsteps;
pub mod thunder;
pub mod eqstr;
pub mod game_state;
pub mod lift;
pub mod pet;
pub mod physics;
pub mod race_class;
pub mod region_map;
pub mod servers;
pub mod session;
pub mod skills;
pub mod sound_cue;
pub mod sky;
pub mod spells;
pub mod ucs;
pub mod weather;
pub mod zone_cross;
pub mod zone_map;
pub mod zone_names;
