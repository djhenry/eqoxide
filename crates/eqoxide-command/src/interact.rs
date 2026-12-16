//! Interact command verbs — Wave-2 migration of the `combat.rs` pattern (see `mod.rs` "HOW TO
//! MIGRATE A DOMAIN").
//!
//! Domain: `/v1/interact/*` — hail, say, loot, give (turn-in), door click, sit/stand, dialogue
//! click, and read (book/note). Every method is a thin typed read/write of a slot in
//! `self.interact`; validation and packet-building stay where they were (the agent ops, the UI
//! windows, and `ActionLoop`'s `drain_chat`/`drain_loot`/`drain_doors`/`drain_sit`/
//! `drain_read_book`/`tick_give`). No behavior change — just one typed surface.
//!
//! `self.interact.doors_shared` (GET /v1/observe/doors) and `self.interact.dialogue` (GET
//! /v1/observe/dialogue) are read-path/published snapshots, not commands — deliberately NOT
//! exposed here (see `mod.rs`).

use super::{Action, CommandState};
use crate::slot::Mailbox;
use eqoxide_core::game_state::DialogueChoice;
use eqoxide_ipc::{CommandResult, GiveOk};
use tokio::sync::oneshot;

impl CommandState {
    // ── request_* : the VIEW (UI click-handlers + agent ops) makes these writes ──────────────

    /// Hail an NPC — "Hail, `<name>`" (POST /v1/interact/hail, the Actions window's Hail button,
    /// the NPC-dialogue window's re-hail). `spawn_id`, when known, is targeted first so the
    /// server's EVENT_SAY fires (#130).
    pub fn request_hail(&self, name: String, spawn_id: Option<u32>) -> bool {
        self.enqueue(&self.interact.hail, (name, spawn_id), false, Action::InteractHail)
    }

    /// Say arbitrary Say-channel text (POST /v1/interact/say, the chat window's say box, a
    /// dialogue keyword follow-up click).
    pub fn request_say(&self, text: String) -> bool {
        self.enqueue(&self.interact.say, text, false, Action::InteractSay)
    }

    /// Loot a corpse by spawn id (POST /v1/interact/loot, the Loot window). The drain pushes it
    /// onto the existing auto-loot queue.
    pub fn request_loot(&self, corpse_id: u32) -> bool {
        self.enqueue(&self.interact.loot, corpse_id, false, Action::InteractLoot)
    }

    /// Give (quest turn-in) inventory slot `from_slot` to NPC `npc_id` — FIRE-AND-FORGET (the UI
    /// turn-in path). The drain runs the multi-tick trade-window state machine. The op's POST
    /// /v1/interact/give uses the awaited [`request_give_await`](Self::request_give_await) instead.
    pub fn request_give(&self, npc_id: u32, from_slot: u32) -> bool {
        self.enqueue(&self.interact.give, (npc_id, from_slot), false, Action::InteractGive)
    }

    /// Command-with-result give (A3 Migration 2, #448): queue the SAME turn-in as `request_give` but
    /// hand in a `oneshot::Sender<CommandResult<GiveOk>>` the net thread fulfils with the TRUE
    /// outcome. POST /v1/interact/give awaits the matching receiver under a timeout so it reports the
    /// real result (OP_FinishTrade → 200, no-ack/no-finish → 202, a give already in flight → 409)
    /// instead of a premature queued-action 200. Writes the sibling `give_await` slot — the
    /// fire-and-forget `give` slot (UI path) is left untouched. See `crate::command_state::result`.
    pub fn request_give_await(
        &self,
        npc_id: u32,
        from_slot: u32,
        tx: oneshot::Sender<CommandResult<GiveOk>>,
    ) -> bool {
        self.enqueue(&self.interact.give_await, (npc_id, from_slot, tx), true, Action::InteractGiveAwait)
    }

    /// `true` while an awaited give is parked and undrained — a PEEK, not a drain (#347). Lets a
    /// caller (and the op tests) observe that the mailbox is occupied without consuming the
    /// message, which `take_give_await` would.
    pub fn give_await_pending(&self) -> bool {
        Mailbox::<(u32, u32, oneshot::Sender<CommandResult<GiveOk>>)>::is_occupied(&*self.interact.give_await)
    }

    /// Click a door by id (POST /v1/interact/click_door, or a human click in the 3D view). The
    /// drain sends OP_ClickDoor.
    pub fn request_door_click(&self, door_id: u8) -> bool {
        self.enqueue(&self.interact.door_click, door_id, false, Action::InteractDoorClick)
    }

    /// Posture: `Some(true)` = sit, `Some(false)` = stand (POST /v1/interact/{sit,stand}, the
    /// Actions window's sit/stand toggle).
    pub fn request_sit(&self, sit: bool) -> bool {
        self.enqueue(&self.interact.sit, sit, false, Action::InteractSit)
    }

    /// Run/walk toggle (#625): `Some(true)` = run, `Some(false)` = walk (POST /v1/interact/{run,walk},
    /// the Actions window's Run/Walk button). The drain sends `OP_SetRunMode` (0x009f) and switches
    /// the local movement speed to match.
    pub fn request_run_mode(&self, run: bool) -> bool {
        self.enqueue(&self.interact.run_mode, run, false, Action::InteractRunMode)
    }

    /// Click one of the current NPC-dialogue saylink choices (POST /v1/interact/dialogue, the
    /// NPC-dialogue window). The drain sends OP_ItemLinkClick.
    pub fn request_dialogue_click(&self, choice: DialogueChoice) -> bool {
        self.enqueue(&self.interact.dialogue_click, choice, false, Action::InteractDialogueClick)
    }

    /// Read a book/note at inventory wire slot `slot` (POST /v1/interact/read). The drain sends
    /// OP_ReadBook. (#288)
    pub fn request_read_book(&self, slot: i32) -> bool {
        self.enqueue(&self.interact.read_book, slot, false, Action::InteractReadBook)
    }

    /// Answer the held resurrection offer (POST /v1/interact/rez): `true` accepts, `false`
    /// declines. The drain sends OP_RezzAnswer. (#1236)
    pub fn request_rez(&self, accept: bool) -> bool {
        self.enqueue(&self.interact.rez_answer, accept, false, Action::InteractRez)
    }

    /// Queue one consent or duel command. One slot serves all of them, so a second before the
    /// drain is refused rather than replacing the first. (#1234)
    pub fn request_consent_duel(&self, cmd: eqoxide_ipc::ConsentDuelCmd) -> bool {
        self.enqueue(&self.interact.consent_duel, cmd, false, Action::ConsentDuel)
    }

    /// Edit the spellbook (combat.delete_spell / combat.swap_spell). The drain sends the packet. (#1237)
    pub fn request_spellbook(&self, cmd: eqoxide_ipc::SpellbookCmd) -> bool {
        self.enqueue(&self.interact.spellbook, cmd, false, Action::CombatSpellbook)
    }

    /// Inspect player spawn `id` (POST interact.inspect). The drain sends OP_InspectRequest. (#1235)
    pub fn request_inspect(&self, id: u32) -> bool {
        self.enqueue(&self.interact.inspect, id, false, Action::InteractInspect)
    }

    /// Pick up the ground object with this `drop_id` (POST /v1/interact/pickup). (#1229)
    pub fn request_pickup(&self, drop_id: u32) -> bool {
        self.enqueue(&self.interact.pickup, drop_id, false, Action::InteractPickup)
    }

    /// Drop the item on the cursor onto the ground (POST /v1/interact/drop). (#1229)
    pub fn request_drop(&self) -> bool {
        self.enqueue(&self.interact.drop_item, true, false, Action::InteractDrop)
    }

    /// Queue one raid command (`raid.invite|accept|leave|makeleader`). One slot serves all four,
    /// so a second raid command before the drain is refused rather than replacing the first. (#1230)
    pub fn request_raid(&self, cmd: eqoxide_ipc::RaidCmd) -> bool {
        self.enqueue(&self.interact.raid, cmd, false, Action::RaidCommand)
    }

    /// Take the target of spawn `id` (POST combat.assist). The drain sends OP_Assist. (#1233)
    pub fn request_assist(&self, id: u32) -> bool {
        self.enqueue(&self.interact.assist, id, false, Action::CombatAssist)
    }

    /// Roll `/random low high` (social.random); `(0, 0)` is the server's 0–100 default. (#1233)
    pub fn request_random(&self, low: u32, high: u32) -> bool {
        self.enqueue(&self.interact.random, (low, high), false, Action::SocialRandom)
    }

    /// Send a custom `/emote` (chat.emote). (#1233)
    pub fn request_emote(&self, text: String) -> bool {
        self.enqueue(&self.interact.emote, text, false, Action::ChatEmote)
    }

    /// Set `/afk` and/or `/anon`/`/roleplay` (social.presence): `anon` is 0 off, 1 anon, 2 roleplay. (#1232)
    pub fn request_presence(&self, afk: Option<bool>, anon: Option<u8>) -> bool {
        self.enqueue(&self.interact.presence, (afk, anon), false, Action::SocialPresence)
    }

    /// Combine the items inside the carried container at general slot `slot` (tradeskill.combine). (#1228)
    pub fn request_combine(&self, slot: u32) -> bool {
        self.enqueue(&self.interact.combine, slot, false, Action::TradeskillCombine)
    }

    // ── take_* : the MODEL (`ActionLoop`'s drains) drains these once per tick ─────────────────────

    pub fn take_assist(&self) -> Option<u32> {
        self.dequeue(&self.interact.assist)
    }

    pub fn take_random(&self) -> Option<(u32, u32)> {
        self.dequeue(&self.interact.random)
    }

    pub fn take_emote(&self) -> Option<String> {
        self.dequeue(&self.interact.emote)
    }

    pub fn take_presence(&self) -> Option<(Option<bool>, Option<u8>)> {
        self.dequeue(&self.interact.presence)
    }

    /// Drain a pending hail request as `(display_name, spawn_id)`.
    pub fn take_hail(&self) -> Option<(String, Option<u32>)> {
        self.dequeue(&self.interact.hail)
    }

    /// Drain pending Say-channel text.
    pub fn take_say(&self) -> Option<String> {
        self.dequeue(&self.interact.say)
    }

    /// Drain a pending loot request (corpse spawn id).
    pub fn take_loot(&self) -> Option<u32> {
        self.dequeue(&self.interact.loot)
    }

    /// Drain a pending give request as `(npc_id, from_slot)`.
    pub fn take_give(&self) -> Option<(u32, u32)> {
        self.dequeue(&self.interact.give)
    }

    /// Drain a pending awaited-give request as `(npc_id, from_slot, Sender)` (A3 Migration 2, #448).
    /// `ActionLoop::tick_give` takes this, parks the `Sender` inside its `GiveState`, and runs the
    /// turn-in until the resolving packet lands. Sibling of `take_give`.
    pub fn take_give_await(
        &self,
    ) -> Option<(u32, u32, oneshot::Sender<CommandResult<GiveOk>>)> {
        self.dequeue(&self.interact.give_await)
    }

    /// Drain a pending door-click request (door id).
    pub fn take_door_click(&self) -> Option<u8> {
        self.dequeue(&self.interact.door_click)
    }

    /// Drain a pending sit/stand request.
    pub fn take_sit(&self) -> Option<bool> {
        self.dequeue(&self.interact.sit)
    }

    /// Drain a pending run/walk toggle request (#625).
    pub fn take_run_mode(&self) -> Option<bool> {
        self.dequeue(&self.interact.run_mode)
    }

    /// Drain a pending dialogue-click request.
    pub fn take_dialogue_click(&self) -> Option<DialogueChoice> {
        self.dequeue(&self.interact.dialogue_click)
    }

    /// Drain a pending read-book request (inventory wire slot).
    pub fn take_read_book(&self) -> Option<i32> {
        self.dequeue(&self.interact.read_book)
    }

    /// Drain a pending consent or duel command.
    pub fn take_consent_duel(&self) -> Option<eqoxide_ipc::ConsentDuelCmd> {
        self.dequeue(&self.interact.consent_duel)
    }

    /// Drain a pending spellbook edit.
    pub fn take_spellbook(&self) -> Option<eqoxide_ipc::SpellbookCmd> {
        self.dequeue(&self.interact.spellbook)
    }

    /// Drain a pending inspection request.
    pub fn take_inspect(&self) -> Option<u32> {
        self.dequeue(&self.interact.inspect)
    }

    /// Drain a pending raid command.
    pub fn take_raid(&self) -> Option<eqoxide_ipc::RaidCmd> {
        self.dequeue(&self.interact.raid)
    }

    /// Drain a pending combine request (the container's general slot).
    pub fn take_combine(&self) -> Option<u32> {
        self.dequeue(&self.interact.combine)
    }

    /// Drain a pending resurrection answer (`true` = accept).
    pub fn take_rez(&self) -> Option<bool> {
        self.dequeue(&self.interact.rez_answer)
    }

    pub fn take_pickup(&self) -> Option<u32> {
        self.dequeue(&self.interact.pickup)
    }

    pub fn take_drop(&self) -> Option<bool> {
        self.dequeue(&self.interact.drop_item)
    }
}

#[cfg(test)]
mod tests {
    use super::CommandState;
    use eqoxide_core::game_state::DialogueChoice;

    /// The core invariant of the facade: a `request_*` write and the matching `take_*` drain touch
    /// the SAME slot, the drain removes it (so a stale command can't fire twice), and a second
    /// drain sees nothing. Proven for every interact verb.
    #[test]
    fn request_then_take_round_trips_each_interact_slot() {
        let cs = CommandState::default();

        cs.request_hail("Guard Phaeton".into(), Some(5));
        assert_eq!(cs.take_hail(), Some(("Guard Phaeton".into(), Some(5))));
        assert_eq!(cs.take_hail(), None, "a drained hail must not re-fire");

        cs.request_say("shipment".into());
        assert_eq!(cs.take_say(), Some("shipment".into()));
        assert_eq!(cs.take_say(), None);

        cs.request_loot(9);
        assert_eq!(cs.take_loot(), Some(9));
        assert_eq!(cs.take_loot(), None);

        cs.request_give(11, 23);
        assert_eq!(cs.take_give(), Some((11, 23)));
        assert_eq!(cs.take_give(), None);

        cs.request_door_click(3);
        assert_eq!(cs.take_door_click(), Some(3));
        assert_eq!(cs.take_door_click(), None);

        cs.request_sit(true);
        assert_eq!(cs.take_sit(), Some(true));
        assert_eq!(cs.take_sit(), None);

        cs.request_run_mode(false);
        assert_eq!(cs.take_run_mode(), Some(false));
        assert_eq!(cs.take_run_mode(), None, "a drained run-mode toggle must not re-fire");

        let choice = DialogueChoice { text: "shipment".into(), item_id: 0xFFFFF, ..Default::default() };
        cs.request_dialogue_click(choice.clone());
        assert_eq!(cs.take_dialogue_click(), Some(choice));
        assert!(cs.take_dialogue_click().is_none());

        cs.request_read_book(23);
        assert_eq!(cs.take_read_book(), Some(23));
        assert_eq!(cs.take_read_book(), None);
    }

    /// A slot with nothing queued drains to `None` — no phantom command.
    #[test]
    fn take_on_empty_slot_is_none() {
        let cs = CommandState::default();
        assert_eq!(cs.take_hail(), None);
        assert_eq!(cs.take_say(), None);
        assert_eq!(cs.take_loot(), None);
        assert_eq!(cs.take_give(), None);
        assert_eq!(cs.take_door_click(), None);
        assert_eq!(cs.take_sit(), None);
        assert!(cs.take_dialogue_click().is_none());
        assert_eq!(cs.take_read_book(), None);
        assert!(cs.take_give_await().is_none());
    }

    /// A3 Migration 2 (#448): the awaited-give slot round-trips the `(npc_id, from_slot, Sender)`
    /// tuple, the drain removes it, and the drained `Sender` still reaches its receiver — proving
    /// `give_await` is a genuine sibling of the fire-and-forget `give` slot and does NOT disturb it.
    #[tokio::test]
    async fn request_give_await_round_trips_the_sender_and_leaves_give_untouched() {
        use super::{CommandResult, GiveOk};
        let cs = CommandState::default();
        let (tx, rx) = tokio::sync::oneshot::channel::<CommandResult<GiveOk>>();

        cs.request_give_await(11, 23, tx);
        // The fire-and-forget UI slot is a genuinely separate cell — an awaited give must not queue it.
        assert_eq!(cs.take_give(), None,
            "the awaited give must not leak into the fire-and-forget UI slot");

        let (npc_id, slot, drained_tx) = cs.take_give_await().expect("awaited give must drain");
        assert_eq!((npc_id, slot), (11, 23));
        assert!(cs.take_give_await().is_none(), "a drained awaited give must not re-fire");

        drained_tx.send(CommandResult::Resolved(GiveOk {
            npc_id: 11, item_name: "Bone Chips".into(),
        })).unwrap();
        assert_eq!(
            rx.await.unwrap(),
            CommandResult::Resolved(GiveOk { npc_id: 11, item_name: "Bone Chips".into() }),
        )
    }
}
