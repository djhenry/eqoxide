//! Removes the commands queued for a character that is not in the world.

use std::sync::Mutex;

use crate::CommandState;

fn empty<T>(slot: &Mutex<Option<T>>) {
    slot.lock().unwrap().take();
}

impl CommandState {
    /// Empties every command slot and reports each queued request as refused.
    ///
    /// The patterns name every field, so a new slot fails to compile until this function covers it.
    pub fn discard_queued(&self) {
        let CommandState {
            actions, combat, merchant, inventory, interact, quest, group, guild, trainer, social,
            chat,
            // the gameplay loop owns camp and respawn
            lifecycle: _,
        } = self;

        let eqoxide_ipc::CombatSlots {
            attack, cast, cast_await, mem_spell, consider, target, pet_cmd, ability,
        } = combat;
        empty(attack);
        empty(cast);
        empty(cast_await);
        empty(mem_spell);
        empty(consider);
        empty(target);
        empty(pet_cmd);
        empty(ability);

        let eqoxide_ipc::MerchantSlots { merchant: _, buy, buy_await, sell, trade, open_await } = merchant;
        empty(buy);
        empty(buy_await);
        empty(sell);
        empty(trade);
        empty(open_await);

        let eqoxide_ipc::InventorySlots { inventory: _, move_req, destroy_req, consume_req } = inventory;
        empty(move_req);
        empty(destroy_req);
        empty(consume_req);

        let eqoxide_ipc::InteractSlots {
            hail, say, loot, give, give_await, door_click, doors_shared: _, sit, run_mode,
            dialogue: _, dialogue_click, read_book, rez_answer, consent_duel, spellbook, inspect,
            pickup, drop_item, raid, assist, random, emote, presence, combine,
        } = interact;
        empty(hail);
        empty(say);
        empty(loot);
        empty(give);
        empty(give_await);
        empty(door_click);
        empty(sit);
        empty(run_mode);
        empty(dialogue_click);
        empty(read_book);
        empty(rez_answer);
        empty(consent_duel);
        empty(spellbook);
        empty(inspect);
        empty(pickup);
        empty(drop_item);
        empty(raid);
        empty(assist);
        empty(random);
        empty(emote);
        empty(presence);
        empty(combine);

        let eqoxide_ipc::QuestSlots {
            task_log: _, task_offers_shared: _, completed_tasks_shared: _, accept_task, cancel_task,
        } = quest;
        empty(accept_task);
        empty(cancel_task);

        let eqoxide_ipc::GroupSlots {
            group: _, group_invite, group_accept, group_decline, group_leave, group_kick,
            group_make_leader,
        } = group;
        empty(group_invite);
        empty(group_accept);
        empty(group_decline);
        empty(group_leave);
        empty(group_kick);
        empty(group_make_leader);

        let eqoxide_ipc::GuildSlots { guild: _, guild_action } = guild;
        empty(guild_action);

        let eqoxide_ipc::TrainerSlots { trainer_open_req, trainer_train_req } = trainer;
        empty(trainer_open_req);
        empty(trainer_train_req);

        // the friends list is local to the client
        let eqoxide_ipc::SocialSlots { who_req, friends_list: _, friends_req } = social;
        empty(who_req);
        empty(friends_req);

        let eqoxide_ipc::ChatSlots { chat_events: _, chat_send, messages: _, game_event_cursor: _ } = chat;
        chat_send.lock().unwrap().clear();

        actions.abandon("left_world");
    }
}

#[cfg(test)]
mod tests {
    use crate::CommandState;
    use eqoxide_ipc::ChatSend;

    #[tokio::test]
    async fn a_discarded_command_reports_refused() {
        let command = CommandState::default();
        let tracker = command.actions();
        let action = tracker.begin("target");
        assert!(action.scope(async { command.request_target(1) }).await);
        command.discard_queued();
        assert_eq!(command.take_target(), None);
        let events = tracker.take_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].result, "refused");
        assert_eq!(events[0].reason, "left_world");
    }

    #[test]
    fn discarding_empties_the_chat_queue() {
        let command = CommandState::default();
        command.request_chat_send(ChatSend { chan: 5, to: String::new(), text: "hi".into() });
        command.discard_queued();
        assert!(command.take_chat_send().is_empty());
    }
}
