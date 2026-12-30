//! `session.*` and `observe.session`, the pre-game session from the server selection to the world
//! entry.
//!
//! These ops need no zone connection. Each `session.*` op queues one command and answers before the
//! server does, so `observe.session` reports the outcome.

use crate::ops::wire::{conflict, invalid, ok, ok_text, unavailable, OpResult};
use crate::ops::OpState;
use eqoxide_agent_protocol::op::{
    Named, Op, PickWorld, RollName, SaveServer, SessionConnect, SessionCreate,
};
use eqoxide_agent_protocol::reply::{
    CharacterSummary, CreationChoice, CreationTables, SessionPreset, SessionView, SessionWorld,
    StatTable, WornLook,
};
use eqoxide_core::config::CharacterCreate;
use eqoxide_core::game_state::CharacterEntry;
use eqoxide_core::servers::ServerPreset;
use eqoxide_core::session::{Secret, ServerTarget, SessionCommand, SessionPhase};
use eqoxide_core::zone_names::zone_name;
use eqoxide_ipc::SubmitError;

/// Refuses a command if the network thread that runs the commands has ended.
fn require_net_thread(s: &OpState) -> Result<(), crate::ops::wire::OpError> {
    match s.net_thread_dead.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        Some(death) => unavailable(crate::rules::net_thread_not_running(&death.reason(), "This command")),
        None => Ok(()),
    }
}

fn answer(submitted: Result<(), SubmitError>) -> OpResult {
    match submitted {
        Ok(()) => ok_text("queued, observe.session reports the outcome"),
        Err(refusal) => conflict(refusal.to_string()),
    }
}

fn submit(s: &OpState, command: SessionCommand) -> OpResult {
    require_net_thread(s)?;
    answer(s.session.submit(command))
}

/// The server, user name and password that the client config names.
#[derive(Clone)]
pub struct ConfigAccount {
    pub login_host: String,
    pub login_port: u16,
    pub username: String,
    pub password: Secret,
}

pub(super) async fn post_connect(s: OpState, a: SessionConnect) -> OpResult {
    require_net_thread(&s)?;
    let preset = match &a.server {
        Some(name) => {
            let presets = match eqoxide_core::servers::load_presets(&s.presets) {
                Ok(presets) => presets,
                Err(e) => return unavailable(e.to_string()),
            };
            match presets.into_iter().find(|p| p.name.eq_ignore_ascii_case(name)) {
                Some(preset) => Some(preset),
                None => return invalid(format!("servers.yaml has no server named '{name}'")),
            }
        }
        None => None,
    };
    // the config password goes only to the login server and the account that the config names
    let view = s.session.snapshot();
    let address = match &preset {
        Some(p) => Some((p.login_host.as_str(), p.login_port)),
        None => view.server.as_ref().map(|t| (t.login_host.as_str(), t.login_port)),
    };
    let account = s.config_account.as_ref()
        .filter(|c| address == Some((c.login_host.as_str(), c.login_port)));
    let username = a.username
        .or_else(|| preset.as_ref().and_then(|p| p.last_username.clone()))
        .or_else(|| account.map(|c| c.username.clone()));
    let password = a.password.map(|p| Secret::new(p.0)).or_else(|| {
        account.filter(|c| username.as_ref() == Some(&c.username)).map(|c| c.password.clone())
    });
    let login = match (username, password) {
        (Some(username), Some(password)) => Some(SessionCommand::Login { username, password }),
        (None, Some(_)) => return invalid("username is missing"),
        (_, None) => None,
    };
    let select = preset.map(|p| {
        SessionCommand::SelectServer(ServerTarget {
            name: p.name,
            login_host: p.login_host,
            login_port: p.login_port,
            world_port: p.world_port,
            asset_server_url: p.asset_server_url,
        })
    });
    match (select, login) {
        (Some(select), Some(login)) => answer(s.session.submit_pair(select, login)),
        (Some(command), None) | (None, Some(command)) => answer(s.session.submit(command)),
        (None, None) => invalid("give a server, a password or both"),
    }
}

pub(super) async fn post_save_server(s: OpState, a: SaveServer) -> OpResult {
    if a.name.trim().is_empty() || a.login_host.trim().is_empty() {
        return invalid("name and login_host must have a value");
    }
    let last_username = a.last_username.or_else(|| {
        // `remember` reports an unreadable file
        let presets = eqoxide_core::servers::load_presets(&s.presets).unwrap_or_default();
        presets.into_iter().find(|p| p.name == a.name).and_then(|p| p.last_username)
    });
    let preset = ServerPreset {
        name: a.name,
        login_host: a.login_host,
        login_port: a.login_port,
        world_port: a.world_port,
        asset_server_url: a.asset_server_url,
        last_username,
    };
    match eqoxide_core::servers::remember(&s.presets, preset) {
        Ok(()) => ok_text("saved"),
        Err(e) => unavailable(format!("could not save the server: {e}")),
    }
}

pub(super) async fn post_remove_server(s: OpState, a: Named) -> OpResult {
    match eqoxide_core::servers::forget(&s.presets, &a.name) {
        Ok(true) => ok_text("removed"),
        Ok(false) => invalid(format!("servers.yaml has no server named '{}'", a.name)),
        Err(e) => unavailable(format!("could not remove the server: {e}")),
    }
}

/// Returns the reply entry of the character `c`.
pub(super) fn character_summary(c: &CharacterEntry) -> CharacterSummary {
    CharacterSummary {
        name: c.name.clone(),
        class: c.class,
        race: c.race,
        level: c.level,
        zone: c.zone,
        gender: c.gender,
        deity: c.deity,
        last_login: c.last_login,
        zone_name: zone_name(c.zone).map(str::to_string),
        face: c.face,
        hair_style: c.hair_style,
        hair_color: c.hair_color,
        beard: c.beard,
        beard_color: c.beard_color,
        eye_color1: c.eye_color1,
        eye_color2: c.eye_color2,
        drakkin_heritage: c.drakkin_heritage,
        drakkin_tattoo: c.drakkin_tattoo,
        drakkin_details: c.drakkin_details,
        equipment: c.equipment.map(|look| WornLook {
            material: look.material,
            elite: look.elite,
            hero_forge: look.hero_forge,
            material2: look.material2,
            color: look.color,
        }),
        enabled: c.enabled,
    }
}

pub(super) async fn post_pick_world(s: OpState, a: PickWorld) -> OpResult {
    submit(&s, SessionCommand::PickWorld { id: a.id })
}

pub(super) async fn post_command(s: OpState, op: Op) -> OpResult {
    let command = match op {
        Op::SessionBeginCreate => SessionCommand::BeginCreate,
        Op::SessionCancelCreate => SessionCommand::CancelCreate,
        Op::SessionDisconnect => SessionCommand::Disconnect,
        other => return invalid(format!("{} is not a session command", other.name())),
    };
    submit(&s, command)
}

pub(super) async fn post_roll_name(s: OpState, a: RollName) -> OpResult {
    submit(&s, SessionCommand::RollName { race: a.race, gender: a.gender })
}

pub(super) async fn post_create(s: OpState, a: SessionCreate) -> OpResult {
    let choices = CharacterCreate {
        race: a.race,
        class: a.class,
        gender: a.gender,
        deity: a.deity,
        start_zone: a.start_zone,
        str_: a.str_,
        sta: a.sta,
        agi: a.agi,
        dex: a.dex,
        wis: a.wis,
        int_: a.int_,
        cha: a.cha,
        face: a.face,
        hairstyle: a.hairstyle,
        haircolor: a.haircolor,
        beard: a.beard,
        beardcolor: a.beardcolor,
        eyecolor1: a.eyecolor1,
        eyecolor2: a.eyecolor2,
        drakkin_heritage: a.drakkin_heritage,
        drakkin_tattoo: a.drakkin_tattoo,
        drakkin_details: a.drakkin_details,
        tutorial: a.tutorial,
    };
    submit(&s, SessionCommand::Create { name: a.name, choices })
}

pub(super) async fn post_delete(s: OpState, a: Named) -> OpResult {
    submit(&s, SessionCommand::Delete { name: a.name })
}

pub(super) async fn post_enter(s: OpState, a: Named) -> OpResult {
    submit(&s, SessionCommand::Enter { name: a.name })
}

pub(super) async fn get_session(s: OpState) -> OpResult {
    let view = s.session.snapshot();
    let creating = view.phase == SessionPhase::CharacterCreate;
    let (presets, unreadable) = match eqoxide_core::servers::load_presets(&s.presets) {
        Ok(presets) => (presets, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    let presets = presets
        .into_iter()
        .map(|p| SessionPreset {
            name: p.name,
            login_host: p.login_host,
            login_port: p.login_port,
            world_port: p.world_port,
            asset_server_url: p.asset_server_url,
            last_username: p.last_username,
        })
        .collect();
    ok(SessionView {
        phase: view.phase.name().to_string(),
        server: view.server.as_ref().map(|t| t.name.clone()),
        presets,
        worlds: view
            .worlds
            .iter()
            .map(|w| SessionWorld { id: w.id, name: w.name.clone(), status: w.status, players: w.players })
            .collect(),
        characters: view
            .characters
            .iter()
            .map(character_summary)
            .collect(),
        options: view.options.as_ref().filter(|_| creating).map(|o| CreationTables {
            allocations: o
                .allocations
                .iter()
                .map(|a| StatTable { index: a.index, base: a.base, default_points: a.default_points })
                .collect(),
            combos: o
                .combos
                .iter()
                .map(|c| CreationChoice {
                    race: c.race,
                    class: c.class,
                    deity: c.deity,
                    start_zone: c.zone,
                    allocation_index: c.allocation_index,
                })
                .collect(),
        }),
        max_characters: view.max_characters,
        rolled_name: view.rolled_name.clone(),
        pending: view.pending.map(str::to_string),
        last_failure: view.last_failure.clone().or(unreadable),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::testkit::{call_wire, empty_state};
    use eqoxide_agent_protocol::call::CallStatus;
    use eqoxide_core::game_state::EquipLook;
    use eqoxide_core::session::{SessionSnapshot, WorldEntry};
    use serde_json::json;

    fn state_in(phase: SessionPhase) -> OpState {
        let state = empty_state();
        state.session.publish(SessionSnapshot { phase, ..Default::default() });
        state
    }

    /// Returns a fixture with one preset, `home`, that stores the last user name `bob`.
    fn state_with_preset(file: &str) -> OpState {
        let path = std::env::temp_dir().join(format!("eqoxide-{file}-{}.yaml", std::process::id()));
        std::fs::write(
            &path,
            "- name: home\n  login_host: h\n  login_port: 1\n  world_port: 2\n  asset_server_url: u\n  last_username: bob\n",
        ).unwrap();
        OpState { presets: path, ..state_in(SessionPhase::Server) }
    }

    #[tokio::test]
    async fn session_op_in_the_wrong_phase_names_the_phase() {
        let state = state_in(SessionPhase::Login);
        let answer = call_wire(&state, "session.enter", Some(json!({"name": "Aldric"}))).await;
        assert_eq!(answer.status, CallStatus::Conflict);
        assert_eq!(answer.body, json!("enter is not allowed in login"));
    }

    #[tokio::test]
    async fn world_op_at_character_select_is_refused_and_queues_nothing() {
        let state = state_in(SessionPhase::CharacterSelect);
        let answer = call_wire(&state, "interact.say", Some(json!({"text": "hi"}))).await;
        assert_ne!(answer.status, CallStatus::Ok, "{}", answer.body);
        assert!(answer.body.to_string().contains("character_select"), "{}", answer.body);
        assert_eq!(state.command.take_say(), None);
    }

    #[tokio::test]
    async fn session_op_while_pending_is_refused() {
        let state = empty_state();
        state.session.publish(SessionSnapshot {
            phase: SessionPhase::CharacterSelect, pending: Some("delete"), ..Default::default()
        });
        let answer = call_wire(&state, "session.enter", Some(json!({"name": "Aldric"}))).await;
        assert_eq!(answer.status, CallStatus::Conflict);
        assert!(answer.body.as_str().unwrap().contains("delete"), "{}", answer.body);
        assert!(state.session.take().is_none());
    }

    #[tokio::test]
    async fn connect_to_unknown_preset_is_refused() {
        let state = state_with_preset("unknown");
        let answer = call_wire(&state, "session.connect", Some(json!({"server": "away"}))).await;
        assert_eq!(answer.status, CallStatus::Invalid);
        assert!(answer.body.as_str().unwrap().contains("away"), "{}", answer.body);
        assert!(state.session.take().is_none());
    }

    #[tokio::test]
    async fn connect_selects_the_preset_then_logs_in() {
        let state = state_with_preset("connect");
        let args = json!({"server": "home", "password": "hunter2"});
        let answer = call_wire(&state, "session.connect", Some(args)).await;
        assert_eq!(answer.status, CallStatus::Ok, "{}", answer.body);
        assert!(matches!(state.session.take(), Some(SessionCommand::SelectServer(t)) if t.name == "home" && t.login_port == 1));
        assert!(matches!(state.session.take(), Some(SessionCommand::Login { username, password })
            if username == "bob" && password.expose() == "hunter2"));
    }

    #[tokio::test]
    async fn connect_without_a_server_logs_in_to_the_selected_one() {
        let state = state_in(SessionPhase::Login);
        let args = json!({"username": "al", "password": "pw"});
        let answer = call_wire(&state, "session.connect", Some(args)).await;
        assert_eq!(answer.status, CallStatus::Ok, "{}", answer.body);
        assert!(matches!(state.session.take(), Some(SessionCommand::Login { username, .. }) if username == "al"));
    }

    /// Returns the `home` preset fixture with a config account on the login server `host`.
    fn state_with_config_account(file: &str, host: &str) -> OpState {
        let account = ConfigAccount {
            login_host: host.into(), login_port: 1, username: "bob".into(), password: Secret::new("cfgpw"),
        };
        OpState { config_account: Some(account), ..state_with_preset(file) }
    }

    #[tokio::test]
    async fn connect_reads_the_password_of_the_config_for_the_config_server() {
        let state = state_with_config_account("config", "h");
        let answer = call_wire(&state, "session.connect", Some(json!({"server": "home"}))).await;
        assert_eq!(answer.status, CallStatus::Ok, "{}", answer.body);
        assert!(matches!(state.session.take(), Some(SessionCommand::SelectServer(_))));
        assert!(matches!(state.session.take(), Some(SessionCommand::Login { username, password })
            if username == "bob" && password.expose() == "cfgpw"));
    }

    #[tokio::test]
    async fn connect_never_sends_the_config_password_to_another_server_or_account() {
        for (file, host, args) in [
            ("other-server", "elsewhere", json!({"server": "home"})),
            ("other-account", "h", json!({"server": "home", "username": "sue"})),
        ] {
            let state = state_with_config_account(file, host);
            let answer = call_wire(&state, "session.connect", Some(args)).await;
            assert_eq!(answer.status, CallStatus::Ok, "{}", answer.body);
            assert!(matches!(state.session.take(), Some(SessionCommand::SelectServer(_))));
            assert!(state.session.take().is_none(), "{file}");
        }
    }

    #[tokio::test]
    async fn connect_reply_and_debug_omit_the_password() {
        let state = state_with_preset("secret");
        let args = json!({"server": "home", "password": "hunter2"});
        let op = Op::from_wire("session.connect", Some(args)).unwrap();
        let shown = format!("{op:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        let answer = crate::ops::testkit::call(&state, op).await;
        assert!(!answer.body.to_string().contains("hunter2"), "{}", answer.body);
    }

    #[tokio::test]
    async fn observe_session_reports_worlds_characters_and_last_failure() {
        let state = empty_state();
        state.session.publish(SessionSnapshot {
            phase: SessionPhase::CharacterSelect,
            worlds: vec![WorldEntry { id: 7, name: "Test World".into(), players: 3, ..Default::default() }],
            characters: vec![eqoxide_core::game_state::CharacterEntry { name: "Aldric".into(), ..Default::default() }],
            last_failure: Some("not confirmed".into()),
            max_characters: Some(12),
            ..Default::default()
        });
        let answer = call_wire(&state, "observe.session", None).await;
        assert_eq!(answer.status, CallStatus::Ok, "{}", answer.body);
        assert_eq!(answer.body["phase"], "character_select");
        assert_eq!(answer.body["worlds"][0]["id"], 7);
        assert_eq!(answer.body["characters"][0]["name"], "Aldric");
        assert_eq!(answer.body["last_failure"], "not confirmed");
        assert_eq!(answer.body["max_characters"], 12);
    }

    #[tokio::test]
    async fn an_unreadable_preset_file_is_reported_and_kept() {
        let state = state_with_preset("unreadable");
        std::fs::write(&state.presets, "not a list").unwrap();
        let new = json!({"name": "away", "login_host": "a", "login_port": 3, "world_port": 4, "asset_server_url": "v"});
        for (op, args) in [
            ("session.connect", json!({"server": "home"})),
            ("session.save_server", new),
            ("session.remove_server", json!({"name": "home"})),
        ] {
            let answer = call_wire(&state, op, Some(args)).await;
            assert_ne!(answer.status, CallStatus::Ok, "{op}");
            let body = answer.body.to_string();
            assert!(body.contains("could not read"), "{op}: {body}");
        }
        let view = call_wire(&state, "observe.session", None).await;
        assert!(view.body["last_failure"].to_string().contains("could not read"), "{}", view.body);
        assert_eq!(std::fs::read_to_string(&state.presets).unwrap(), "not a list");
    }

    #[tokio::test]
    async fn save_and_remove_server_edit_the_preset_file() {
        let state = state_with_preset("save");
        let away = json!({"name": "away", "login_host": "a", "login_port": 3, "world_port": 4, "asset_server_url": "v"});
        let answer = call_wire(&state, "session.save_server", Some(away)).await;
        assert_eq!(answer.status, CallStatus::Ok, "{}", answer.body);
        // a save with no user name stores the last user name of the entry
        let home = json!({"name": "home", "login_host": "h2", "login_port": 1, "world_port": 2, "asset_server_url": "u"});
        let answer = call_wire(&state, "session.save_server", Some(home)).await;
        assert_eq!(answer.status, CallStatus::Ok, "{}", answer.body);
        let view = call_wire(&state, "observe.session", None).await;
        assert_eq!(view.body["presets"][0]["login_host"], "h2");
        assert_eq!(view.body["presets"][0]["last_username"], "bob");
        assert_eq!(view.body["presets"][1]["name"], "away");

        let answer = call_wire(&state, "session.remove_server", Some(json!({"name": "home"}))).await;
        assert_eq!(answer.status, CallStatus::Ok, "{}", answer.body);
        let names: Vec<_> = eqoxide_core::servers::load_presets(&state.presets).unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["away"]);
        let answer = call_wire(&state, "session.remove_server", Some(json!({"name": "home"}))).await;
        assert_eq!(answer.status, CallStatus::Invalid);
        assert!(answer.body.as_str().unwrap().contains("home"), "{}", answer.body);

        let blank = json!({"name": " ", "login_host": "a", "login_port": 3, "world_port": 4, "asset_server_url": "v"});
        let answer = call_wire(&state, "session.save_server", Some(blank)).await;
        assert_eq!(answer.status, CallStatus::Invalid, "{}", answer.body);
        assert!(state.session.take().is_none());
    }

    #[tokio::test]
    async fn observe_session_reports_appearance_and_equipment() {
        let state = empty_state();
        let head = EquipLook { material: 17, elite: 1, hero_forge: 2, material2: 3, color: 0xFF01_0203 };
        state.session.publish(SessionSnapshot {
            phase: SessionPhase::CharacterSelect,
            characters: vec![CharacterEntry {
                name: "Aldric".into(),
                zone: 202,
                deity: 396,
                face: 3,
                hair_style: 2,
                hair_color: 4,
                beard: 5,
                beard_color: 6,
                eye_color1: 7,
                eye_color2: 8,
                drakkin_heritage: 9,
                enabled: true,
                equipment: [head; 9],
                ..Default::default()
            }],
            ..Default::default()
        });
        let answer = call_wire(&state, "observe.session", None).await;
        let c = &answer.body["characters"][0];
        assert_eq!(c["zone_name"], "The Plane of Knowledge");
        assert_eq!(c["deity"], 396);
        assert_eq!(c["enabled"], true);
        assert_eq!(
            [&c["face"], &c["hair_style"], &c["hair_color"], &c["beard"], &c["beard_color"]],
            [3, 2, 4, 5, 6],
        );
        assert_eq!([&c["eye_color1"], &c["eye_color2"], &c["drakkin_heritage"]], [7, 8, 9]);
        assert_eq!(
            c["equipment"][8],
            json!({"material": 17, "elite": 1, "hero_forge": 2, "material2": 3, "color": 0xFF01_0203u32}),
        );
    }
}
