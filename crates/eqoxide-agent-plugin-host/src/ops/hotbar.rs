//! `hotbar.*` — ten per-character hotbuttons that each trigger a cast, an item click, an ability or
//! a Say line (#1231).
//!
//! The hotbar is client-side state: EQ keeps it in the UI ini, not on the server. It persists per
//! character in `hotbar_<name>.json` next to the UI layout, and pressing a button runs the same
//! handler the bound action's own op would, so every refusal that op gives applies here too.

use crate::ops::wire::{conflict, invalid, ok, ok_text, OpResult};
use eqoxide_agent_protocol::op::{CombatAbility, HotAction, HotbarSet, HotbarSlot, InteractSay};
use eqoxide_agent_protocol::reply::{Hotbar, HotButton};
use std::path::{Path, PathBuf};
use super::*;

/// Number of hotbuttons.
pub const BUTTONS: u8 = 10;

type Buttons = std::collections::BTreeMap<u8, (String, HotAction)>;

fn path_for(character: &str) -> PathBuf {
    let safe: String = character.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    eqoxide_core::config::config_dir().join(format!("hotbar_{safe}.json"))
}

fn load(path: &Path) -> Buttons {
    let Ok(text) = std::fs::read_to_string(path) else { return Buttons::new() };
    let list: Vec<HotButton> = serde_json::from_str(&text).unwrap_or_default();
    list.into_iter().filter(|b| b.index < BUTTONS).map(|b| (b.index, (b.label, b.action))).collect()
}

fn save(path: &Path, buttons: &Buttons) -> std::io::Result<()> {
    let list: Vec<HotButton> = buttons
        .iter()
        .map(|(&index, (label, action))| HotButton { index, label: label.clone(), action: action.clone() })
        .collect();
    std::fs::write(path, serde_json::to_vec_pretty(&list)?)
}

fn describe(a: &HotAction) -> String {
    match a {
        HotAction::Cast { gem } => format!("cast gem {gem}"),
        HotAction::CastItem { slot } => format!("click item slot {slot}"),
        HotAction::Ability { ability } => ability.clone(),
        HotAction::Say { text } => format!("say: {text}"),
    }
}

fn check_index(index: u8) -> Result<(), OpError> {
    if index >= BUTTONS {
        return Err(OpError::invalid(format!("hotbutton index {index} is out of range; buttons are 0-{}", BUTTONS - 1)));
    }
    Ok(())
}

fn character(s: &OpState) -> Result<String, OpError> {
    let name = s.game_state.load().player_name.clone();
    if name.is_empty() {
        return Err(OpError::conflict("no character is in the world yet, so there is no hotbar to read"));
    }
    Ok(name)
}

pub(super) async fn get_list(s: OpState) -> OpResult {
    let buttons = load(&path_for(&character(&s)?));
    ok(Hotbar {
        buttons: buttons.into_iter().map(|(index, (label, action))| HotButton { index, label, action }).collect(),
    })
}

pub(super) async fn post_set(s: OpState, b: HotbarSet) -> OpResult {
    check_index(b.index)?;
    match &b.action {
        HotAction::Cast { gem } => {
            if let Some(r) = crate::rules::gem_refusal(u32::from(*gem)) { return invalid(r); }
        }
        HotAction::Ability { ability } => {
            if eqoxide_core::skills::Ability::from_name(ability).is_none() {
                return invalid(format!("unknown ability '{ability}'"));
            }
        }
        HotAction::Say { text } if text.trim().is_empty() => return invalid("a Say button needs text"),
        _ => {}
    }
    let path = path_for(&character(&s)?);
    let mut buttons = load(&path);
    let label = b.label.unwrap_or_else(|| describe(&b.action));
    buttons.insert(b.index, (label, b.action));
    if let Err(e) = save(&path, &buttons) {
        return Err(OpError::unavailable(format!("could not save the hotbar: {e}")));
    }
    ok_text(format!("hotbutton {} bound", b.index))
}

pub(super) async fn post_clear(s: OpState, b: HotbarSlot) -> OpResult {
    check_index(b.index)?;
    let path = path_for(&character(&s)?);
    let mut buttons = load(&path);
    if buttons.remove(&b.index).is_none() {
        return conflict(format!("hotbutton {} is already empty", b.index));
    }
    if let Err(e) = save(&path, &buttons) {
        return Err(OpError::unavailable(format!("could not save the hotbar: {e}")));
    }
    ok_text(format!("hotbutton {} cleared", b.index))
}

pub(super) async fn post_press(s: OpState, b: HotbarSlot) -> OpResult {
    check_index(b.index)?;
    let buttons = load(&path_for(&character(&s)?));
    let Some((_, action)) = buttons.get(&b.index).cloned() else {
        return conflict(format!("hotbutton {} is empty", b.index));
    };
    match action {
        HotAction::Cast { gem } => cast(&s, gem, None),
        HotAction::CastItem { slot } => cast(&s, 0, Some(slot)),
        HotAction::Ability { ability } => super::combat::post_ability(s, CombatAbility { ability, target: None }).await,
        HotAction::Say { text } => super::interact::post_say(s, InteractSay { text }).await,
    }
}

/// Queue a cast through the same path the `Cast` verb takes, so gem-range and empty-gem refusals match.
fn cast(s: &OpState, gem: u8, item_slot: Option<u32>) -> OpResult {
    require_live_session(s)?;
    use eqoxide_agent_protocol::verb::{AgentVerb, CastRequest, CombatVerb};
    use eqoxide_agent_protocol::verb_result::VerbOutcome;
    let verb = AgentVerb::Combat(CombatVerb::Cast(CastRequest { gem, target_id: None, item_slot }));
    match crate::session::dispatch_verb(&verb, &s.command, &s.game_state.load()) {
        VerbOutcome::Accepted => ok_text("cast requested — outcome unconfirmed; watch events.read category combat"),
        VerbOutcome::Refused(why) => conflict(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_round_trip_through_the_file() {
        let dir = std::env::temp_dir().join(format!("hotbar-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("h.json");
        let mut b = Buttons::new();
        b.insert(3, ("Heal".into(), HotAction::Cast { gem: 2 }));
        b.insert(9, ("hi".into(), HotAction::Say { text: "hello".into() }));
        save(&path, &b).unwrap();
        assert_eq!(load(&path), b);
        assert!(load(&dir.join("missing.json")).is_empty());
        std::fs::write(&path, "not json").unwrap();
        assert!(load(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn out_of_range_buttons_are_refused() {
        assert!(check_index(9).is_ok());
        assert!(check_index(10).is_err());
    }

    #[test]
    fn path_is_sanitised() {
        let p = path_for("a/b..c");
        assert!(p.file_name().unwrap().to_string_lossy() == "hotbar_a_b__c.json");
    }

    #[tokio::test]
    async fn set_list_press_and_clear_over_the_wire() {
        use crate::ops::testkit::{call_wire, empty_state, set_gs};
        use eqoxide_agent_protocol::call::CallStatus;
        use serde_json::json;
        let state = empty_state();
        let name = format!("HotbarWire{}", std::process::id());
        set_gs(&state, |gs| gs.player_name = name.clone());
        let file = path_for(&name);
        let _ = std::fs::remove_file(&file);

        let r = call_wire(&state, "hotbar.set", Some(json!({"index": 10, "action": {"kind": "say", "text": "x"}}))).await;
        assert_eq!(r.status, CallStatus::Invalid, "{}", r.body);
        let r = call_wire(&state, "hotbar.set", Some(json!({"index": 1, "action": {"kind": "ability", "ability": "kick"}}))).await;
        assert_eq!(r.status, CallStatus::Invalid, "{}", r.body);
        let r = call_wire(&state, "hotbar.set", Some(json!({"index": 4, "label": "Hi", "action": {"kind": "say", "text": "hello"}}))).await;
        assert_eq!(r.status, CallStatus::Ok, "{}", r.body);

        let r = call_wire(&state, "hotbar.list", None).await;
        assert_eq!(r.body["buttons"][0]["index"], 4);
        assert_eq!(r.body["buttons"][0]["label"], "Hi");

        let r = call_wire(&state, "hotbar.press", Some(json!({"index": 5}))).await;
        assert_eq!(r.status, CallStatus::Conflict, "an empty button is refused: {}", r.body);

        let r = call_wire(&state, "hotbar.clear", Some(json!({"index": 4}))).await;
        assert_eq!(r.status, CallStatus::Ok, "{}", r.body);
        let r = call_wire(&state, "hotbar.clear", Some(json!({"index": 4}))).await;
        assert_eq!(r.status, CallStatus::Conflict);
        let _ = std::fs::remove_file(&file);
    }
}
