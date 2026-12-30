//! `AgentVerb` — the discrete action layered on top of the continuous movement payload every `Step`
//! carries (spec §7, §8). Mirrors the agent API's `/v1/<group>/<action>` taxonomy so wiring a new
//! verb later is additive.

use serde::{Deserialize, Serialize};

/// Mirrors `eqoxide_ipc::CastRequest` (`crates/eqoxide-ipc/src/lib.rs:2514`) field-for-field. A
/// separate type, not a re-export — this crate has zero dependency on eqoxide-ipc (spec §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CastRequest {
    pub gem: u8,
    pub target_id: Option<u32>,
    pub item_slot: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
pub enum CombatVerb {
    Target { spawn_id: u32 },
    Attack { on: bool },
    Consider { spawn_id: u32 },
    Cast(CastRequest),
}

/// Both variants translate to the single real `CommandState::request_sit(bool)` — `Sit` → `true`,
/// `Stand` → `false` (spec §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
pub enum InteractVerb {
    Sit,
    Stand,
}

/// `Respawn` dispatches to `CommandState::request_respawn()`, which returns `()` — unlike the other
/// `request_*` methods this dispatcher calls, there is no accepted/refused signal to report back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
pub enum LifecycleVerb {
    Respawn,
    /// Toggle a camp: start one if none is running, cancel the one in progress. The camp returns
    /// to the character selection, or quits the client with `desktop`.
    Camp {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        desktop: bool,
    },
    /// Camp out, then shut the client down cleanly. Honoured even when the network thread is gone
    /// (tearing a dead session down is its job); a watchdog force-exits the process if the camp is
    /// never drained.
    Exit,
}

/// Inventory actions on wire slots (0-22 worn, 23-32 general, 33 cursor, 251+ bag contents). Each is
/// refused when its slot holds no item in the last published inventory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
pub enum InventoryVerb {
    /// Move, equip or unequip one item between slots.
    Move { from: u32, to: u32 },
    /// Destroy the item (the whole stack) in `slot`: pick it up to the cursor, then destroy it, as a
    /// player does.
    Destroy { slot: u32 },
    /// Eat or drink the food or drink in `slot`; one unit of a stack is used.
    Consume { slot: u32 },
}

/// A command to the player's pet. The host maps each variant to its OP_PetCommands byte (the
/// `PET_*` constants in `eqoxide_core::pet`); the wire carries the variant name, never the byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PetCommand {
    /// Attack the current target.
    Attack,
    /// Follow the owner.
    Follow,
    /// Guard the current position.
    Guard,
    /// Toggle sitting.
    SitToggle,
    /// Stop attacking and return to the owner.
    BackOff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
pub enum PetVerb {
    Command { command: PetCommand },
}

/// Send one message on an inter-agent channel. `Tell` is a directed whisper (EQ chan 7); the rest
/// are broadcast on their channel (`Ooc` 5, `Shout` 3, `Group` 2, `Guild` 0). Every `text`, and
/// `Tell`'s `to`, must be non-blank or the verb is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
pub enum ChatVerb {
    Tell { to: String, text: String },
    Ooc { text: String },
    Shout { text: String },
    Group { text: String },
    Guild { text: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verb", content = "data", deny_unknown_fields)]
pub enum AgentVerb {
    Combat(CombatVerb),
    Interact(InteractVerb),
    Lifecycle(LifecycleVerb),
    Inventory(InventoryVerb),
    Chat(ChatVerb),
    Pet(PetVerb),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framing::{decode_line, encode_line};

    fn round_trips(v: AgentVerb) {
        let line = encode_line(&v).unwrap();
        let back: AgentVerb = decode_line(&line).unwrap();
        assert_eq!(back, v);
    }

    #[test]
    fn combat_target_round_trips() {
        round_trips(AgentVerb::Combat(CombatVerb::Target { spawn_id: 42 }));
    }

    #[test]
    fn combat_attack_round_trips() {
        round_trips(AgentVerb::Combat(CombatVerb::Attack { on: true }));
    }

    #[test]
    fn combat_consider_round_trips() {
        round_trips(AgentVerb::Combat(CombatVerb::Consider { spawn_id: 7 }));
    }

    #[test]
    fn combat_cast_round_trips() {
        round_trips(AgentVerb::Combat(CombatVerb::Cast(CastRequest {
            gem: 0,
            target_id: Some(42),
            item_slot: None,
        })));
    }

    #[test]
    fn interact_sit_round_trips() {
        round_trips(AgentVerb::Interact(InteractVerb::Sit));
    }

    #[test]
    fn interact_stand_round_trips() {
        round_trips(AgentVerb::Interact(InteractVerb::Stand));
    }

    #[test]
    fn lifecycle_respawn_round_trips() {
        round_trips(AgentVerb::Lifecycle(LifecycleVerb::Respawn));
    }

    // Golden wire-shape tests: round-trip tests are symmetric by construction and cannot catch a
    // serde `tag`/`content` mismatch between the documented shape and the real one (this is
    // exactly how `CombatVerb` briefly shipped as `#[serde(tag = "action", content = "data")]`,
    // silently double-nesting every combat action's payload). These assert the literal JSON string
    // `docs/agent-api.md` documents for each `AgentVerb` variant.

    #[test]
    fn combat_target_wire_shape_matches_docs() {
        let line = encode_line(&AgentVerb::Combat(CombatVerb::Target { spawn_id: 42 })).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Combat","data":{"action":"Target","spawn_id":42}}"#);
    }

    #[test]
    fn combat_attack_wire_shape_matches_docs() {
        let line = encode_line(&AgentVerb::Combat(CombatVerb::Attack { on: true })).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Combat","data":{"action":"Attack","on":true}}"#);
    }

    #[test]
    fn combat_consider_wire_shape_matches_docs() {
        let line = encode_line(&AgentVerb::Combat(CombatVerb::Consider { spawn_id: 7 })).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Combat","data":{"action":"Consider","spawn_id":7}}"#);
    }

    #[test]
    fn combat_cast_wire_shape_matches_docs() {
        let line = encode_line(&AgentVerb::Combat(CombatVerb::Cast(CastRequest {
            gem: 0,
            target_id: Some(42),
            item_slot: None,
        })))
        .unwrap();
        assert_eq!(
            line.trim_end(),
            r#"{"verb":"Combat","data":{"action":"Cast","gem":0,"target_id":42,"item_slot":null}}"#
        );
    }

    #[test]
    fn interact_sit_wire_shape_matches_docs() {
        let line = encode_line(&AgentVerb::Interact(InteractVerb::Sit)).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Interact","data":{"action":"Sit"}}"#);
    }

    #[test]
    fn lifecycle_respawn_wire_shape_matches_docs() {
        let line = encode_line(&AgentVerb::Lifecycle(LifecycleVerb::Respawn)).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Lifecycle","data":{"action":"Respawn"}}"#);
    }

    #[test]
    fn lifecycle_camp_takes_an_optional_desktop_argument() {
        let line = encode_line(&AgentVerb::Lifecycle(LifecycleVerb::Camp { desktop: true })).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Lifecycle","data":{"action":"Camp","desktop":true}}"#);
        round_trips(AgentVerb::Lifecycle(LifecycleVerb::Camp { desktop: true }));
    }

    #[test]
    fn lifecycle_camp_and_exit_wire_shape_matches_docs() {
        let line = encode_line(&AgentVerb::Lifecycle(LifecycleVerb::Camp { desktop: false })).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Lifecycle","data":{"action":"Camp"}}"#);
        let line = encode_line(&AgentVerb::Lifecycle(LifecycleVerb::Exit)).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Lifecycle","data":{"action":"Exit"}}"#);
    }

    #[test]
    fn inventory_move_wire_shape_matches_docs() {
        let v = AgentVerb::Inventory(InventoryVerb::Move { from: 23, to: 30 });
        let line = encode_line(&v).unwrap();
        assert_eq!(
            line.trim_end(),
            r#"{"verb":"Inventory","data":{"action":"Move","from":23,"to":30}}"#
        );
        round_trips(v);
    }

    #[test]
    fn inventory_destroy_and_consume_wire_shape_matches_docs() {
        let v = AgentVerb::Inventory(InventoryVerb::Destroy { slot: 24 });
        let line = encode_line(&v).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Inventory","data":{"action":"Destroy","slot":24}}"#);
        round_trips(v);
        let v = AgentVerb::Inventory(InventoryVerb::Consume { slot: 25 });
        let line = encode_line(&v).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Inventory","data":{"action":"Consume","slot":25}}"#);
        round_trips(v);
    }

    #[test]
    fn inventory_destroy_rejects_unknown_fields_and_missing_slot() {
        assert!(decode_line::<AgentVerb>(r#"{"verb":"Inventory","data":{"action":"Destroy"}}"#).is_err());
        assert!(decode_line::<AgentVerb>(
            r#"{"verb":"Inventory","data":{"action":"Consume","slot":1,"count":2}}"#
        )
        .is_err());
    }

    #[test]
    fn removed_verb_groups_are_rejected() {
        for line in [
            r#"{"verb":"Move","data":{"action":"ZoneCross"}}"#,
            r#"{"verb":"Merchant","data":{"action":"Buy"}}"#,
            r#"{"verb":"Quests","data":{"action":"Accept"}}"#,
        ] {
            assert!(decode_line::<AgentVerb>(line).is_err(), "{line}");
        }
    }

    #[test]
    fn pet_command_wire_shape_matches_docs() {
        let v = AgentVerb::Pet(PetVerb::Command { command: PetCommand::Attack });
        let line = encode_line(&v).unwrap();
        assert_eq!(line.trim_end(), r#"{"verb":"Pet","data":{"action":"Command","command":"Attack"}}"#);
        round_trips(v);
    }

    #[test]
    fn pet_command_names_round_trip_and_raw_bytes_are_rejected() {
        for (c, name) in [
            (PetCommand::Attack, "Attack"),
            (PetCommand::Follow, "Follow"),
            (PetCommand::Guard, "Guard"),
            (PetCommand::SitToggle, "SitToggle"),
            (PetCommand::BackOff, "BackOff"),
        ] {
            let line = encode_line(&AgentVerb::Pet(PetVerb::Command { command: c })).unwrap();
            assert!(line.contains(&format!(r#""command":"{name}""#)), "{line}");
            round_trips(AgentVerb::Pet(PetVerb::Command { command: c }));
        }
        for line in [
            r#"{"verb":"Pet","data":{"action":"Command","command":2}}"#,
            r#"{"verb":"Pet","data":{"action":"Command","command":"Sit"}}"#,
        ] {
            assert!(decode_line::<AgentVerb>(line).is_err(), "{line}");
        }
    }

    #[test]
    fn chat_tell_wire_shape_matches_docs() {
        let line = encode_line(&AgentVerb::Chat(ChatVerb::Tell {
            to: "Alpha".into(),
            text: "hi".into(),
        }))
        .unwrap();
        assert_eq!(
            line.trim_end(),
            r#"{"verb":"Chat","data":{"action":"Tell","to":"Alpha","text":"hi"}}"#
        );
        round_trips(AgentVerb::Chat(ChatVerb::Tell { to: "Alpha".into(), text: "hi".into() }));
    }

    #[test]
    fn chat_channel_verbs_wire_shape_matches_docs() {
        for (v, name) in [
            (ChatVerb::Ooc { text: "x".into() }, "Ooc"),
            (ChatVerb::Shout { text: "x".into() }, "Shout"),
            (ChatVerb::Group { text: "x".into() }, "Group"),
            (ChatVerb::Guild { text: "x".into() }, "Guild"),
        ] {
            let line = encode_line(&AgentVerb::Chat(v.clone())).unwrap();
            assert_eq!(
                line.trim_end(),
                format!(r#"{{"verb":"Chat","data":{{"action":"{name}","text":"x"}}}}"#)
            );
            round_trips(AgentVerb::Chat(v));
        }
    }
}
