//! Test fixtures shared by this crate's own unit tests. Gated on `cfg(test)` so it never ships in a
//! release build.
//!
//! These are the exact `#[cfg(test)]` helpers that used to live in `quests::tests` (`ago`,
//! `set_gs`, `empty_state`); they are simply hoisted here and re-gated so a downstream test build
//! can reach them. No behavior change.
#![allow(private_interfaces)]

use std::sync::{Arc, Mutex};

use crate::ops::OpState;

/// An `Instant` `secs` in the past, on the WALL clock.
///
/// Fine for stamps that are aged against `Instant::now()` at read time — the asset-sync publisher's
/// `tick_stamped`, for instance. **Not** for a `NetHealth` stamp: `health()` ages those against
/// `NetHealth::clock`, which a fixture pins, so a wall-clock stamp read back against it drifts by
/// however long the test took (#760). Use `h.clock.ago(secs)` there. That ban is **partially**
/// guarded by `observe::tests::no_past_dated_net_health_stamp_is_taken_from_a_clock_other_than_the_
/// one_that_reads_it` — a source scan over four files, one statement at a time. It catches the
/// rustfmt-wrapped and struct-literal spellings. It does **not** catch a stamp aliased through a
/// local, nor one whose value is produced inside a nested block or a `match` arm (the scan cuts
/// statements at `{` and `}`, which separates the field from the call), nor anything in a file it
/// does not scan. Read that test's doc for the full measured list before relying on it: a wrong
/// spelling it misses still compiles and still lands.
pub fn ago(secs: u64) -> std::time::Instant {
    std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(secs))
        .expect("monotonic clock older than the test window")
}

/// Mutate the network thread's published `GameState` — the single source of truth every
/// agent-facing player field is projected from (#343). Tests that used to poke `player_info`
/// directly now seed the snapshot the network thread would have published.
pub fn set_gs(state: &OpState, f: impl FnOnce(&mut eqoxide_core::game_state::GameState)) {
    let mut gs = (**state.game_state.load()).clone();
    f(&mut gs);
    state.game_state.store(Arc::new(gs));
}

/// As [`empty_state`], but with the health clock left on the REAL WALL CLOCK (#760).
///
/// For the small, deliberate set of tests whose SUBJECT is the clock: the #343 read-time-derivation
/// guards, which stamp a stale source and then assert the projected age is genuinely `>= N` seconds,
/// or that it CLIMBS between two reads with no publisher running. Those properties are meaningless
/// against a pinned clock — an age that cannot move cannot be shown to move — so they opt out here,
/// explicitly and visibly, rather than the whole fixture staying wall-driven for their sake.
///
/// **Everything else must use [`empty_state`].** A handler test on a wall clock is racing
/// `SESSION_STALE_TICK_MS`: if the machine puts 5s between this call and the request, the handler
/// answers `503 stale session` instead of whatever the test asserted (#760). There are exactly seven
/// call sites of this function, all in `observe`'s clock tests.
///
/// If you are adding an eighth, there are **two** shapes to tell apart, and the earlier version of
/// this rule named only the first — which is precisely how a load-fragile test got past review:
///
/// 1. **An age that must MOVE** (`assert!(second > first)` across two reads). Genuinely needs the
///    wall clock: an age that cannot move cannot be shown to move. This function is for these.
/// 2. **An age that must EXCEED A BOUND** (`assert!(age >= N)`, or a stamp placed past a timeout so
///    a verdict fires). These do **not** need the wall clock, and must not use it — stay on
///    [`empty_state`] and derive the stamp from the fixture's own clock (`let c = h.clock;
///    h.last_probe_sent = Some(c.ago(15));`). A wall-clock `ago(15)` read back against a pinned
///    clock ages to `15s − (time since the fixture was built)`, so the margin over the bound is
///    eaten by machine load — #760's failure mode, one level down.
///
/// Shape 2 is documented here and **partially** guarded by
/// `observe::tests::no_past_dated_net_health_stamp_is_taken_from_a_clock_other_than_the_one_that_reads_it`,
/// which names its own measured blind spots. Do not read it as making the mistake unlandable.
pub fn empty_state_wall_clock() -> OpState {
    let state = empty_state();
    // `NetHealth::default()` is the production constructor: `HealthClock::WALL`, all three stamps at
    // `Instant::now()`. This is exactly what `empty_state` used to hand every test.
    *state.net_health.lock().unwrap() = crate::ops::NetHealth::default();
    state
}

/// As [`empty_state`], but wired to a CALLER-OWNED `NetHealthShared` — the same `Arc` the network
/// thread's `EqStream` stamps. Exposed for #612's cross-crate test: eqoxide-net drives a REAL
/// `EqStream` into a REAL send failure and then asserts the failure is visible in THIS crate's
/// the agent observation JSON, i.e. that the fact reaches something the agent can poll rather than
/// merely being published into an internal struct.
///
/// **This un-pins the health clock (#760/N3).** [`empty_state`] hands out a `NetHealth` frozen at
/// construction so a handler test cannot race `SESSION_STALE_TICK_MS`; the caller-owned `Arc`
/// replaces that wholesale, and callers build theirs with `NetHealth::default()`, i.e. the WALL
/// clock. That is correct for #612's purpose — the subject is a real `EqStream` stamping real
/// times — but it means a stamp written here is aged against the wall clock, so the two shapes in
/// [`empty_state_wall_clock`]'s doc apply to this function too, and the `observe` guard does not
/// scan the caller's crate. `crates/eqoxide-net/src/transport.rs:2679` past-dates
/// `last_send_pressure_at` through this path today; it is correct precisely because the clock is
/// the wall clock, which is the fact this paragraph exists to keep true.
pub fn empty_state_with_net_health(net_health: eqoxide_ipc::NetHealthShared) -> OpState {
    OpState { net_health, ..empty_state() }
}

/// As [`empty_state`], but wired to a CALLER-OWNED `net_thread_dead` slot — the same `Arc` the
/// `eq-net` thread's `run_net_thread` wrapper writes on its way out (#634). Exposed for the
/// cross-crate proof: the app crate panics a REAL thread through the REAL production wrapper and
/// then asserts the death is visible in THIS crate's the agent observation JSON, i.e. that it reaches
/// something an agent can poll rather than merely landing in an internal field. Same shape, and same
/// reason, as [`empty_state_with_net_health`] above (#612).
pub fn empty_state_with_net_thread_dead(
    net_thread_dead: eqoxide_ipc::NetThreadDeadShared,
) -> OpState {
    OpState { net_thread_dead, ..empty_state() }
}

/// The shared world tables (`entity_positions` / `entity_ids` / `entity_poses` / `entity_dead`)
/// behind an [`OpState`]. `OpState.world` is private, so downstream integration tests that need
/// to seed the roster the way the net thread's `sync_entities` does go through this (#643/#1117).
pub fn world_slots(state: &OpState) -> eqoxide_ipc::WorldSlots {
    state.world.clone()
}

pub fn empty_state() -> OpState {
    let lifecycle: eqoxide_ipc::LifecycleSlots = Default::default();
    let command = eqoxide_command::CommandState::new(
        Default::default(), Default::default(), Default::default(), Default::default(),
        Default::default(), Default::default(), Default::default(), Default::default(),
        Default::default(), Default::default(),
        lifecycle.clone(),
    );
    let session: eqoxide_ipc::SessionSlots = Default::default();
    session.publish(eqoxide_core::session::SessionSnapshot {
        phase: eqoxide_core::session::SessionPhase::InWorld,
        ..Default::default()
    });
    OpState {
        config_account: None,
        world: Default::default(),
        // Handler tests are about the handler, not about zone loading: default to a state that
        // does NOT gate world endpoints. Tests that exercise the #579 gate set it explicitly.
        zone_assets: Arc::new(Mutex::new(eqoxide_zone_geometry::zone_assets::ZoneAssetState::test_ready())),
        // #616: healthy by default, same as `zone_assets` above — tests that exercise a worker
        // failure set these explicitly.
        // #634: healthy by default — the net thread is alive. Tests that exercise its death set it.
        net_thread_dead: Arc::new(Mutex::new(None)),
        command,
        social: Default::default(),
        merchant_slots: Default::default(),
        inventory_slots: Default::default(),
        interact: Default::default(),
        chat: Default::default(),
        spells: std::sync::Arc::new(eqoxide_core::spells::SpellDb::default()),
        game_state: Arc::new(arc_swap::ArcSwap::from_pointee(eqoxide_core::game_state::GameState::new())),
        // #760: a FROZEN health clock, stamped at the same instant it is pinned to, so every age
        // `OpState::health()` projects for this fixture is exactly 0 — permanently, and whatever
        // the machine is doing. With `NetHealth::default()` (the real wall clock) the ages were
        // "however long this test has been running", so a handler test that took >5s to reach its
        // request got `503 stale session` from `require_live_session` instead of the status it
        // asserted. That is #760, and it fired on a diff that had nothing to do with it.
        // Tests that WANT a stale session build their own `NetHealth::frozen_at(now, …)`.
        net_health: Arc::new(Mutex::new(crate::ops::NetHealth::frozen_at(
            std::time::Instant::now(), 0, 0, 0,
        ))),
        quest: Default::default(),
        group_slots: Default::default(),
        guild_slots: Default::default(),
        frame_req: Default::default(),
        session,
        presets: std::path::PathBuf::from("/nonexistent/servers.yaml"),
    }
}

/// What an op answered, as the agent socket reports it.
#[cfg(test)]
pub(crate) struct Answer {
    pub status: eqoxide_agent_protocol::call::CallStatus,
    pub body: serde_json::Value,
}

/// Runs one op to completion, outside the action tracker.
#[cfg(test)]
pub(crate) async fn call(state: &OpState, op: eqoxide_agent_protocol::op::Op) -> Answer {
    answer(crate::ops::dispatch::run(state.clone(), op).await)
}

/// Runs the op named `name` with `args` as the agent socket reads it, so an argument that does not
/// parse reaches the handler as `Op::Unreadable`.
#[cfg(test)]
pub(crate) async fn call_wire(state: &OpState, name: &str, args: Option<serde_json::Value>) -> Answer {
    let op = eqoxide_agent_protocol::op::Op::from_wire(name, args)
        .unwrap_or_else(|why| eqoxide_agent_protocol::op::Op::Unreadable(why.to_string()));
    call(state, op).await
}

/// Reads a query string such as `a=1&b=x` as an `args` object, with whole numbers read as numbers.
#[cfg(test)]
pub(crate) fn query_args(query: &str) -> Option<serde_json::Value> {
    let map: serde_json::Map<String, serde_json::Value> = query.split('&').filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap();
            let v = v.parse::<u64>().map(serde_json::Value::from).or_else(|_| v.parse::<i64>().map(serde_json::Value::from))
                .unwrap_or_else(|_| serde_json::Value::String(v.to_string()));
            (k.to_string(), v)
        })
        .collect();
    (!map.is_empty()).then(|| serde_json::Value::Object(map))
}

/// `result` as the agent socket reports it.
#[cfg(test)]
pub(crate) fn answer(result: crate::ops::wire::OpResult) -> Answer {
    let (status, body) = crate::ops::wire::settle(result);
    Answer { status, body }
}

/// Reach control for `observe::tests::no_past_dated_net_health_stamp_is_taken_from_a_clock_other_than_the_one_that_reads_it` (#760/C1).
///
/// That guard scans this file's source text. A scanner that silently stops early — as it did, when
/// a `/*` inside a route glob in a doc comment latched its block-comment state — reports
/// a clean scan of a corpus it never read, which is a confident falsehood. The guard asserts it can
/// SEE this constant; because it is the last item in the file, seeing it proves the scan arrived at
/// the end. **Keep it last.**
#[cfg(test)]
pub(crate) const GUARD_REACH_SENTINEL_TESTKIT: u8 = 0;
