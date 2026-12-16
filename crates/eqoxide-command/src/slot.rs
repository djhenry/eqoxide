//! Occupancy inspection and regression checks for command mailboxes.
//!
//! Production writes and drains use `CommandState::enqueue` and `CommandState::dequeue` so
//! request identity moves under the same lock as the payload. An occupied mailbox refuses a new
//! write. Lifecycle retains explicit last-writer-wins contracts; social
//! lookups use reply channels whose closure is observable by the awaiting caller.
//! The source guard permits a raw slot write only when its line or immediately preceding
//! comment block carries `LAST-WINS` with a reason. Lifecycle toggles
//! and social reply-channel replacement use this explicit exception.

use std::sync::Mutex;

pub(crate) trait Mailbox<T> {
    fn is_occupied(&self) -> bool;
}

impl<T> Mailbox<T> for Mutex<Option<T>> {
    fn is_occupied(&self) -> bool { self.lock().unwrap().is_some() }
}

#[cfg(test)]
mod tests {
    #[test]
    fn concurrent_requests_accept_exactly_one_and_preserve_its_payload() {
        use std::sync::{Arc, Barrier};
        for _ in 0..200 {
            let command = crate::CommandState::default();
            let barrier = Arc::new(Barrier::new(4));
            let handles: Vec<_> = (1..=4).map(|id| {
                let command = command.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    command.request_target(id).then_some(id)
                })
            }).collect();
            let winners: Vec<_> = handles.into_iter().filter_map(|h| h.join().unwrap()).collect();
            assert_eq!(winners.len(), 1);
            assert_eq!(command.take_target(), Some(winners[0]));
            assert_eq!(command.take_target(), None);
        }
    }

    /// Source guard (#347): no domain module in this crate may write a command slot with a blind
    /// `*self.<domain>.<slot>.lock().unwrap() = Some(..)` again. Every such longhand write must
    /// carry an explicit `LAST-WINS` annotation on the write line or in the comment block
    /// immediately above it — the documented escape hatch for the three deliberately
    /// last-writer-wins domains (see the module docs).
    ///
    /// This is a static rule, so it is checked statically: the runtime tests below can only prove
    /// the methods that exist TODAY reject an occupied slot, whereas #347's claim is universal over
    /// this crate's write path. A future domain migration that reintroduces the blind write fails
    /// here even if nobody writes a behavior test for it.
    ///
    /// SCOPE, stated exactly: this looks for the blind PUT (`= Some(..)`) only. A blind CLEAR
    /// (`= None`) can also destroy a queued command, but this crate contains no such write, so
    /// that form is not claimed to be covered.
    ///
    /// **Why this one stayed line-based when `eqoxide-agent-plugin-host`'s guard did not (round 2, N2 / round
    /// 3).** That guard was rewritten to normalise the source because a call site reflowed across
    /// lines silently left its coverage — the guard was the ONLY thing standing behind those call
    /// sites, so a formatting change could delete a check. This crate's real universal is
    /// [`every_no_overwrite_request_refuses_a_second_write`], which is BEHAVIOURAL — it issues a
    /// second write to a live slot and asserts the first message is the one that drains — and its
    /// case table is completeness-checked against [`declared_no_overwrite_requests`], itself read
    /// out of the sources. That coverage set is exactly the `-> bool` refusing methods; this
    /// crate's blind writes are not among them, so for a blind write this static rule is the only
    /// defence *and a reflow does cost it* — measured, not assumed: an un-annotated blind write
    /// added to a domain module and wrapped across lines the way rustfmt wraps a long receiver
    /// chain passes this crate's tests fully green, because the wrap breaks this rule's `*self.`
    /// anchor and a blind writer was never in the behavioural universal's coverage set to begin
    /// with. That is an accepted limit, not a backstopped one.
    #[test]
    fn no_domain_module_blind_writes_a_command_slot() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut scanned = 0usize;
        let mut offenders: Vec<String> = Vec::new();
        let mut annotated = 0usize;

        for entry in std::fs::read_dir(&src).expect("crate src/ must be readable") {
            let path = entry.expect("readable dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let text = std::fs::read_to_string(&path).expect("readable source file");
            scanned += 1;
            let lines: Vec<&str> = text.lines().collect();
            for (n, line) in lines.iter().enumerate() {
                // Only the WRITE form, and only a real assignment statement — `*self.<a>.<b>…`.
                // Anchoring on `*self.` (rather than a bare substring) is what keeps this test from
                // matching its own source, or `//!`/`///` prose that quotes the pattern.
                let code = line.trim_start();
                if !(code.starts_with("*self.") && code.contains(".lock().unwrap() = Some(")) {
                    continue;
                }
                // The marker may sit on the write line or anywhere in the contiguous comment block
                // directly above it, so the REASON can be written out at length next to the write.
                let mut marked = code.contains("LAST-WINS");
                let mut k = n;
                while !marked && k > 0 && lines[k - 1].trim_start().starts_with("//") {
                    k -= 1;
                    marked = lines[k].contains("LAST-WINS");
                }
                if marked {
                    annotated += 1;
                } else {
                    offenders.push(format!("{name}:{}: {}", n + 1, code));
                }
            }
        }

        assert!(scanned >= 10, "expected to scan the crate's domain modules, scanned only {scanned}");
        assert!(
            offenders.is_empty(),
            "blind command-slot write(s) found — use `CommandState::enqueue` (which refuses rather than \
             overwrites), or annotate the line `LAST-WINS` with the reason if the domain genuinely \
             wants last-writer-wins (see slot.rs module docs, #347):\n{}",
            offenders.join("\n"),
        );
        // The guard is only meaningful if it is actually looking at lines. If the annotated count
        // ever drops to zero the pattern has drifted and the assert above became vacuous.
        assert!(
            annotated > 0,
            "the guard matched no write lines at all — the search pattern has drifted from the source",
        );
    }

    /// Every `request_*` in this crate that returns `bool` — i.e. every no-overwrite command slot —
    /// paired with the name it is covered under in
    /// [`every_no_overwrite_request_refuses_a_second_write`]. Read out of the crate's OWN sources
    /// rather than hand-listed, so a new domain verb that forgets a no-overwrite test fails the
    /// completeness assertion instead of quietly shipping untested.
    ///
    /// Search key, if you need to re-run this by hand:
    /// `grep -rn 'pub fn request_' crates/eqoxide-command/src/*.rs` — then keep the ones whose
    /// signature (which may span several lines, up to the opening `{`) contains `-> bool`.
    fn declared_no_overwrite_requests() -> Vec<String> {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut found = Vec::new();
        for entry in std::fs::read_dir(&src).expect("crate src/ must be readable") {
            let path = entry.expect("readable dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("readable source file");
            let lines: Vec<&str> = text.lines().collect();
            for (n, line) in lines.iter().enumerate() {
                let code = line.trim_start();
                let Some(rest) = code.strip_prefix("pub fn request_") else { continue };
                let name = format!("request_{}", rest.split(['(', '<']).next().unwrap_or(""));
                // Accumulate the signature up to the opening brace (multi-line `request_*_await`s).
                let mut sig = String::new();
                for l in lines.iter().skip(n) {
                    sig.push_str(l);
                    if l.trim_end().ends_with('{') {
                        break;
                    }
                }
                if sig.contains("-> bool") {
                    found.push(name);
                }
            }
        }
        found.sort();
        found
    }

    /// **#347 step 2, as a universal over the facade.** For EVERY no-overwrite command slot: a
    /// second `request_*` issued while one is still pending is REFUSED (`false`), and the message
    /// that drains is the FIRST one — never the second, never nothing. This is what makes the
    /// op-side `409` truthful; before #347 the second write clobbered the first and BOTH callers
    /// had already been told `200`.
    ///
    /// The case table is checked for completeness against [`declared_no_overwrite_requests`], so
    /// "every slot" is an enumeration this test verifies rather than one a human asserted.
    #[test]
    fn every_no_overwrite_request_refuses_a_second_write() {
        use crate::CommandState;
        use eqoxide_core::game_state::DialogueChoice;
        use eqoxide_ipc::{CastRequest, GuildAction, TradeCmd};

        let mut covered: Vec<String> = Vec::new();

        /// first/second write + drain, asserting the FIRST survives.
        macro_rules! case {
            ($name:literal, $first:expr, $second:expr, $drain:expr, $expected:expr $(,)?) => {{
                covered.push($name.to_string());
                let cs = CommandState::default();
                let first: fn(&CommandState) -> bool = $first;
                let second: fn(&CommandState) -> bool = $second;
                assert!(first(&cs), "{}: the first request must be accepted", $name);
                assert!(!second(&cs), "{}: a second request over a pending one must be REFUSED", $name);
                let drain: fn(&CommandState) -> _ = $drain;
                assert_eq!(drain(&cs), $expected, "{}: the FIRST request must be the one that drains", $name);
            }};
        }

        case!("request_target", |c| c.request_target(11), |c| c.request_target(22), |c| c.take_target(), Some(11));
        case!("request_ability", |c| c.request_ability(eqoxide_core::skills::Ability::Taunt, 11),
            |c| c.request_ability(eqoxide_core::skills::Ability::Hide, 22), |c| c.take_ability(),
            Some((eqoxide_core::skills::Ability::Taunt, 11)));
        case!("request_attack",|c| c.request_attack(true), |c| c.request_attack(false), |c| c.take_attack(), Some(true));
        case!("request_consider", |c| c.request_consider(11), |c| c.request_consider(22), |c| c.take_consider(), Some(11));
        case!("request_cast",
            |c| c.request_cast(CastRequest { gem: 1, target_id: None, item_slot: None }),
            |c| c.request_cast(CastRequest { gem: 2, target_id: None, item_slot: None }),
            |c| c.take_cast().map(|r| r.gem), Some(1));
        case!("request_mem_spell",
            |c| c.request_mem_spell(0, 100, 1, None), |c| c.request_mem_spell(1, 200, 1, None),
            |c| c.take_mem_spell(), Some((0, 100, 1, None)));
        case!("request_pet_command", |c| c.request_pet_command(2), |c| c.request_pet_command(4), |c| c.take_pet_command(), Some(2));

        case!("request_merchant_buy", |c| c.request_merchant_buy(11, 3), |c| c.request_merchant_buy(11, 4),
            |c| c.take_merchant_buy(), Some((11, 3)));
        case!("request_merchant_sell", |c| c.request_merchant_sell(11, 23, 1), |c| c.request_merchant_sell(11, 24, 1),
            |c| c.take_merchant_sell(), Some((11, 23, 1)));
        case!("request_merchant_trade", |c| c.request_merchant_trade(TradeCmd::Open(11)), |c| c.request_merchant_trade(TradeCmd::Close),
            |c| matches!(c.take_merchant_trade(), Some(TradeCmd::Open(11))), true);

        case!("request_inventory_move", |c| c.request_inventory_move(23, 30), |c| c.request_inventory_move(24, 30),
            |c| c.take_inventory_move(), Some((23, 30)));
        case!("request_inventory_destroy", |c| c.request_inventory_destroy(23), |c| c.request_inventory_destroy(24),
            |c| c.take_inventory_destroy(), Some(23));
        case!("request_inventory_consume", |c| c.request_inventory_consume(23), |c| c.request_inventory_consume(24),
            |c| c.take_inventory_consume(), Some(23));

        case!("request_hail", |c| c.request_hail("A".into(), Some(1)), |c| c.request_hail("B".into(), Some(2)),
            |c| c.take_hail(), Some(("A".to_string(), Some(1))));
        case!("request_say", |c| c.request_say("first".into()), |c| c.request_say("second".into()),
            |c| c.take_say(), Some("first".to_string()));
        case!("request_loot", |c| c.request_loot(9), |c| c.request_loot(10), |c| c.take_loot(), Some(9));
        case!("request_give", |c| c.request_give(11, 23), |c| c.request_give(11, 24), |c| c.take_give(), Some((11, 23)));
        case!("request_door_click", |c| c.request_door_click(3), |c| c.request_door_click(4), |c| c.take_door_click(), Some(3));
        case!("request_sit", |c| c.request_sit(true), |c| c.request_sit(false), |c| c.take_sit(), Some(true));
        case!("request_run_mode", |c| c.request_run_mode(true), |c| c.request_run_mode(false), |c| c.take_run_mode(), Some(true));
        case!("request_dialogue_click",
            |c| c.request_dialogue_click(DialogueChoice { text: "first".into(), ..Default::default() }),
            |c| c.request_dialogue_click(DialogueChoice { text: "second".into(), ..Default::default() }),
            |c| c.take_dialogue_click().map(|d| d.text), Some("first".to_string()));
        case!("request_read_book", |c| c.request_read_book(23), |c| c.request_read_book(24), |c| c.take_read_book(), Some(23));
        case!("request_raid", |c| c.request_raid(eqoxide_ipc::RaidCmd::Accept), |c| c.request_raid(eqoxide_ipc::RaidCmd::Leave),
            |c| c.take_raid(), Some(eqoxide_ipc::RaidCmd::Accept));
        case!("request_consent_duel", |c| c.request_consent_duel(eqoxide_ipc::ConsentDuelCmd::DuelAccept),
            |c| c.request_consent_duel(eqoxide_ipc::ConsentDuelCmd::DuelDecline),
            |c| c.take_consent_duel(), Some(eqoxide_ipc::ConsentDuelCmd::DuelAccept));
        case!("request_combine", |c| c.request_combine(23), |c| c.request_combine(24), |c| c.take_combine(), Some(23));
        case!("request_rez", |c| c.request_rez(true), |c| c.request_rez(false), |c| c.take_rez(), Some(true));
        case!("request_pickup", |c| c.request_pickup(41), |c| c.request_pickup(42), |c| c.take_pickup(), Some(41));
        case!("request_drop", |c| c.request_drop(), |c| c.request_drop(), |c| c.take_drop(), Some(true));
        case!("request_inspect", |c| c.request_inspect(5), |c| c.request_inspect(6), |c| c.take_inspect(), Some(5));
        case!("request_spellbook", |c| c.request_spellbook(eqoxide_ipc::SpellbookCmd::Delete(1)),
            |c| c.request_spellbook(eqoxide_ipc::SpellbookCmd::Delete(2)), |c| c.take_spellbook(),
            Some(eqoxide_ipc::SpellbookCmd::Delete(1)));
        case!("request_assist", |c| c.request_assist(5), |c| c.request_assist(6), |c| c.take_assist(), Some(5));
        case!("request_random", |c| c.request_random(1, 6), |c| c.request_random(2, 7), |c| c.take_random(), Some((1, 6)));
        case!("request_emote", |c| c.request_emote("a".into()), |c| c.request_emote("b".into()),
            |c| c.take_emote(), Some("a".to_string()));
        case!("request_presence", |c| c.request_presence(Some(true), None), |c| c.request_presence(None, Some(1)),
            |c| c.take_presence(), Some((Some(true), None)));

        case!("request_accept_task", |c| c.request_accept_task(42), |c| c.request_accept_task(43), |c| c.take_accept_task(), Some(42));
        case!("request_cancel_task", |c| c.request_cancel_task(42), |c| c.request_cancel_task(43), |c| c.take_cancel_task(), Some(42));

        case!("request_group_invite", |c| c.request_group_invite("A".into()), |c| c.request_group_invite("B".into()),
            |c| c.take_group_invite(), Some("A".to_string()));
        case!("request_group_accept", |c| c.request_group_accept(), |c| c.request_group_accept(), |c| c.take_group_accept(), Some(()));
        case!("request_group_decline", |c| c.request_group_decline(), |c| c.request_group_decline(), |c| c.take_group_decline(), Some(()));
        case!("request_group_leave", |c| c.request_group_leave(), |c| c.request_group_leave(), |c| c.take_group_leave(), Some(()));
        case!("request_group_kick", |c| c.request_group_kick("A".into()), |c| c.request_group_kick("B".into()),
            |c| c.take_group_kick(), Some("A".to_string()));
        case!("request_group_make_leader", |c| c.request_group_make_leader("A".into()), |c| c.request_group_make_leader("B".into()),
            |c| c.take_group_make_leader(), Some("A".to_string()));

        case!("request_open_trainer", |c| c.request_open_trainer(11), |c| c.request_open_trainer(22),
            |c| c.take_trainer_open(), Some(11));
        case!("request_train_skill", |c| c.request_train_skill(5), |c| c.request_train_skill(6),
            |c| c.take_train_skill(), Some(5));

        case!("request_guild_action",
            |c| c.request_guild_action(GuildAction::Invite("A".into())),
            |c| c.request_guild_action(GuildAction::Leave),
            |c| c.take_guild_action(), Some(GuildAction::Invite("A".into())));

        // The four awaited slots carry a `oneshot::Sender`, which is neither `Debug` nor `PartialEq`,
        // so they can't ride the `case!` table. Same three assertions, written out: first accepted,
        // second refused, and the drained sender is the FIRST caller's — proven by SENDING on it and
        // observing it at the first caller's receiver. That last step matters: an overwrite would
        // drop `tx_a`, so `rx_a` would close and the first caller's `/give` (or `/cast`, `/buy`,
        // `/open`) would answer 202 "unconfirmed" for an action that in fact never went out.
        macro_rules! await_case {
            ($name:literal, $ok:ty, $resolved:expr, $req:expr, $take:expr $(,)?) => {{
                covered.push($name.to_string());
                let cs = CommandState::default();
                let (tx_a, mut rx_a) = tokio::sync::oneshot::channel::<crate::CommandResult<$ok>>();
                let (tx_b, mut rx_b) = tokio::sync::oneshot::channel::<crate::CommandResult<$ok>>();
                let req: fn(&CommandState, tokio::sync::oneshot::Sender<crate::CommandResult<$ok>>) -> bool = $req;
                assert!(req(&cs, tx_a), "{}: the first request must be accepted", $name);
                assert!(!req(&cs, tx_b), "{}: a second request over a pending one must be REFUSED", $name);
                let take: fn(&CommandState) -> Option<tokio::sync::oneshot::Sender<crate::CommandResult<$ok>>> = $take;
                let drained = take(&cs).unwrap_or_else(|| panic!("{}: the first request must still be drainable", $name));
                drained.send(crate::CommandResult::Resolved($resolved)).ok();
                assert!(rx_a.try_recv().is_ok(), "{}: the drained sender must be the FIRST caller's", $name);
                assert!(rx_b.try_recv().is_err(), "{}: the second caller must not have been fulfilled", $name);
            }};
        }

        await_case!("request_cast_await", crate::CastEnd,
            crate::CastEnd { outcome: "completed".into(), spell_id: 1, spell_name: "S".into(), text: String::new() },
            |c, tx| c.request_cast_await(CastRequest { gem: 1, target_id: None, item_slot: None }, tx),
            |c| c.take_cast_await().map(|(_, tx)| tx));
        await_case!("request_buy_await", crate::BuyOk,
            crate::BuyOk { item_name: "I".into(), price: 1, coin_after: [0; 4] },
            |c, tx| c.request_buy_await(11, 3, tx),
            |c| c.take_buy_await().map(|(_, _, tx)| tx));
        await_case!("request_open_await", crate::OpenOk,
            crate::OpenOk { merchant_id: 11 },
            |c, tx| c.request_open_await(11, tx),
            |c| c.take_open_await().map(|(_, tx)| tx));
        await_case!("request_give_await", crate::GiveOk,
            crate::GiveOk { npc_id: 11, item_name: "I".into() },
            |c, tx| c.request_give_await(11, 23, tx),
            |c| c.take_give_await().map(|(_, _, tx)| tx));

        covered.sort();
        let declared = declared_no_overwrite_requests();
        assert_eq!(
            covered, declared,
            "the no-overwrite case table and the crate's `-> bool` `request_*` methods have diverged \
             — every no-overwrite slot must be exercised here",
        );
        assert!(declared.len() >= 30, "expected the facade's full no-overwrite surface, found {}", declared.len());
    }
}
