//! Lifecycle command verbs (#459 stragglers).
//!
//! Domain: `/v1/lifecycle/*` (camp/exit + respawn). Slots live in `self.lifecycle`.
//!
//! Unlike every other migrated domain, the DRAIN side of `camp`/`respawn` is not `ActionLoop` at
//! all: `ipc::LifecycleSlots`'s own doc says `ActionLoop` only ever WRITES `camp` (the `/camp` chat
//! keyword) — the real reader is `eq_net::gameplay::run_gameplay_phase`, a standalone async fn that
//! is handed the raw `camp`/`camp_until`/`respawn` Arcs directly by `run_session`, bypassing
//! `ActionLoop`/`CommandState` entirely. That drain has real retry-cadence state of its own
//! (`last_respawn_retry`, `pending_respawn`, `RESPAWN_RETRY_INTERVAL`) — model-internal logic, not a
//! view command — so it is deliberately left un-migrated here rather than threading `CommandState` through
//! `run_session`/`run_gameplay_phase` for a read site that was never a raw "poke" to begin with.
//! `camp_until` (the published camp-deadline snapshot) is read-path and was never a candidate.
//!
//! What DOES migrate: every VIEW write to `camp`/`respawn` — the agent ops
//! (`eqoxide-agent-plugin-host/src/ops/lifecycle.rs`), the HUD Camp button and Respawn button (`ui/windows/actions.rs`), and the
//! `/camp` chat keyword (`ui/windows/chat.rs`, `eq_net/action_loop.rs::drain_chat`).

use super::CommandState;
use eqoxide_ipc::CampCmd;

impl CommandState {
    /// Starts or toggles a camp. `lifecycle.exit` uses `Start`. `lifecycle.camp`, the HUD Camp
    /// button, and the `/camp` chat keyword use `Toggle`. See `ipc::CampCmd`.
    pub fn request_camp(&self, cmd: CampCmd) {
        // LAST-WINS (#347): `camp` is a toggle whose LATEST value is the intended one, and
        // POST /v1/lifecycle/exit (`CampCmd::Start`) must be able to override an in-progress camp —
        // it is the only way to tear down a wedged session. Refusing here would strand it.
        *self.lifecycle.camp.lock().unwrap() = Some(cmd);
    }

    /// Release a held-dead character back to its bind point (POST /v1/lifecycle/respawn, the HUD
    /// Respawn button). A plain flag, not `Option` — `gameplay::run_gameplay_phase` clears it itself
    /// once the retry-driven respawn completes (see module docs).
    pub fn request_respawn(&self) {
        *self.lifecycle.respawn.lock().unwrap() = true;
    }
}

#[cfg(test)]
mod tests {
    use super::CommandState;
    use eqoxide_ipc::{CampCmd, CampTarget};

    #[test]
    fn request_camp_sets_the_slot() {
        let cs = CommandState::default();
        assert!(cs.lifecycle.camp.lock().unwrap().is_none());
        cs.request_camp(CampCmd::Toggle(CampTarget::Desktop));
        assert_eq!(*cs.lifecycle.camp.lock().unwrap(), Some(CampCmd::Toggle(CampTarget::Desktop)));
        cs.request_camp(CampCmd::Start(CampTarget::Desktop));
        assert_eq!(*cs.lifecycle.camp.lock().unwrap(), Some(CampCmd::Start(CampTarget::Desktop)));
    }

    #[test]
    fn request_respawn_sets_the_flag() {
        let cs = CommandState::default();
        assert!(!*cs.lifecycle.respawn.lock().unwrap());
        cs.request_respawn();
        assert!(*cs.lifecycle.respawn.lock().unwrap());
    }
}
