//! The pre-game state machine. It consumes commands and packets and returns the [`Action`]s that
//! the driver performs.

use eqoxide_core::charname::{check_name, describe_violation};
use eqoxide_core::config::CharacterCreate;
use eqoxide_core::session::{
    accepts, Secret, ServerTarget, SessionCommand, SessionPhase, SessionSnapshot,
};

use crate::login::{
    WorldCredentials, build_approve_name, build_char_create, build_login_request, build_play_everquest,
    parse_login_accepted_payload,
};
use crate::protocol::*;

/// The server process that a connection reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Login,
    World,
    Zone,
}

/// One step that the driver performs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Replace the connection with a connection to `host`.
    Connect { link: Link, host: String, port: u16 },
    Send { opcode: u16, payload: Vec<u8> },
    Close,
    /// Prepares the account that the login server accepted. The driver answers with
    /// [`SessionMachine::authenticated`].
    Authenticated { username: String, password: Secret },
    /// Start gameplay on the zone connection.
    EnterGame { character: String },
}

fn send(opcode: u16, payload: impl Into<Vec<u8>>) -> Vec<Action> {
    vec![Action::Send { opcode, payload: payload.into() }]
}

/// Reports a packet that needs no session action.
fn ignore(opcode: u16, payload: &[u8]) -> Vec<Action> {
    // opcodes that `apply_packet` consumes or that no view reads (RoF2 values)
    const SILENT: &[u16] = &[
        0x7acc, // OP_SendMembership
        0x057b, // OP_SendMembershipDetails
        0x6fca, // OP_GroundSpawn
        OP_SEND_ZONE_POINTS,
        OP_SPECIAL_MESG,
        OP_FORMATTED_MESSAGE,
        OP_SIMPLE_MESSAGE,
        OP_EMOTE,
        OP_ENTER_WORLD,
        OP_POST_ENTER_WORLD,
        OP_EXPANSION_INFO,
        OP_LOG_SERVER,
        OP_APPROVE_WORLD,
        OP_LOGIN_EXPANSION_PACKET_DATA,
        OP_ZONE_ENTRY,
    ];
    if !SILENT.contains(&opcode) {
        tracing::info!("EQ: unhandled opcode 0x{:04x} ({} bytes)", opcode, payload.len());
    }
    Vec::new()
}

/// The name and choices of a create that waits for the server.
struct Creating {
    name: String,
    choices: CharacterCreate,
    /// `true` once `OP_CharacterCreate` is sent.
    approved: bool,
}

/// The zone entry steps that already ran.
#[derive(Default)]
struct ZoneSteps {
    server_info: bool,
    weather: bool,
    new_zone: bool,
}

/// The pre-game session of one server, from server selection to zone entry.
#[derive(Default)]
pub struct SessionMachine {
    view: SessionSnapshot,
    lsid: i32,
    ls_key: String,
    username: String,
    password: Secret,
    world_host: String,
    creating: Option<Creating>,
    deleting: Option<String>,
    character: Option<String>,
    zone: ZoneSteps,
    transient: bool,
}

impl SessionMachine {
    /// Constructs a new [`SessionMachine`] in the server phase.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the state that views read.
    pub fn snapshot(&self) -> SessionSnapshot {
        self.view.clone()
    }

    /// Returns the name of the character that enters the world, or `None` before an enter.
    pub fn character(&self) -> Option<&str> {
        self.character.as_deref()
    }

    /// Returns `true` if a lost connection or a timeout ended the last login, so that a retry can
    /// succeed.
    pub fn transient(&self) -> bool {
        self.transient
    }

    /// Removes the last failure so that the autopilot continues.
    pub fn clear_failure(&mut self) {
        self.view.last_failure = None;
        self.transient = false;
    }

    /// Returns the credentials that a zone change needs.
    pub fn credentials(&self) -> WorldCredentials {
        WorldCredentials {
            lsid: self.lsid,
            ls_key: self.ls_key.clone(),
            world_host: self.world_host.clone(),
            world_port: self.server().world_port,
        }
    }

    fn server(&self) -> ServerTarget {
        self.view.server.clone().unwrap_or_default()
    }

    fn fail(&mut self, reason: impl Into<String>) {
        self.view.pending = None;
        self.view.last_failure = Some(reason.into());
        self.creating = None;
        self.deleting = None;
    }

    /// Returns to the login phase and drops everything that the connection supplied.
    fn reset(&mut self) {
        self.view = SessionSnapshot {
            phase: if self.view.server.is_some() { SessionPhase::Login } else { SessionPhase::Server },
            server: self.view.server.take(),
            ..Default::default()
        };
        self.creating = None;
        self.deleting = None;
        self.character = None;
        self.zone = ZoneSteps::default();
        self.transient = false;
    }

    /// Returns to the login phase after the server ends the zone session of the character.
    pub fn dropped(&mut self) {
        self.reset();
        self.view.last_failure = Some("the server ended the session".to_string());
    }

    /// Reconnects to the world server after a camp to return to the character selection.
    pub fn camped(&mut self) -> Vec<Action> {
        self.character = None;
        self.zone = ZoneSteps::default();
        self.view.characters.clear();
        self.view.last_failure = None;
        self.view.phase = SessionPhase::World;
        // the character list that the world server sends completes the pick
        self.view.pending = Some("pick_world");
        vec![Action::Connect { link: Link::World, host: self.world_host.clone(), port: self.server().world_port }]
    }

    /// Runs `command`. A refused command changes nothing apart from `last_failure`.
    pub fn command(&mut self, command: SessionCommand) -> Vec<Action> {
        if let Err(refusal) = accepts(self.view.phase, &command) {
            self.view.last_failure = Some(refusal.to_string());
            return Vec::new();
        }
        if matches!(command, SessionCommand::Disconnect) {
            self.reset();
            return vec![Action::Close];
        }
        if self.view.pending.is_some() {
            return Vec::new();
        }
        self.view.last_failure = None;
        self.transient = false;
        if matches!(command, SessionCommand::BeginCreate | SessionCommand::Create { .. }) {
            if let Some(max) = self.view.max_characters.filter(|&max| self.view.characters.len() >= max as usize) {
                self.fail(format!("the account has the maximum of {max} characters"));
                return Vec::new();
            }
        }
        let name = command.name();
        let actions = match command {
            SessionCommand::SelectServer(target) => {
                self.view.server = Some(target);
                self.view.phase = SessionPhase::Login;
                return Vec::new();
            }
            SessionCommand::Login { username, password } => {
                self.username = username;
                self.password = password;
                let server = self.server();
                vec![Action::Connect { link: Link::Login, host: server.login_host, port: server.login_port }]
            }
            SessionCommand::PickWorld { id } => {
                let Some(world) = self.view.worlds.iter().find(|w| w.id == id) else {
                    self.fail(format!("the server list has no world with id {id}"));
                    return Vec::new();
                };
                self.world_host = world.host.clone();
                send(OP_PLAY_EVERQUEST_REQ, build_play_everquest(id))
            }
            SessionCommand::BeginCreate => {
                self.view.rolled_name = None;
                if self.view.options.is_some() {
                    self.view.phase = SessionPhase::CharacterCreate;
                    return Vec::new();
                }
                send(OP_CHARACTER_CREATE_REQUEST, Vec::new())
            }
            SessionCommand::CancelCreate => {
                self.view.rolled_name = None;
                self.view.phase = SessionPhase::CharacterSelect;
                return Vec::new();
            }
            SessionCommand::RollName { race, gender } => {
                send(OP_RANDOM_NAME_GENERATOR, build_name_request(race, gender))
            }
            SessionCommand::Create { name, choices } => {
                if let Err(violation) = check_name(&name) {
                    self.fail(describe_violation(&name, &violation));
                    return Vec::new();
                }
                let request = build_approve_name(&name, choices.race, choices.class);
                self.creating = Some(Creating { name, choices, approved: false });
                send(OP_APPROVE_NAME, request)
            }
            SessionCommand::Delete { name } => {
                if !self.view.characters.iter().any(|c| c.name == name) {
                    self.fail(format!("no character named '{name}' is on the account"));
                    return Vec::new();
                }
                let request = build_delete_character(&name);
                self.deleting = Some(name);
                send(OP_DELETE_CHARACTER, request)
            }
            SessionCommand::Enter { name: wanted } => {
                let Some(listed) = self.listed(&wanted) else {
                    self.fail(format!("no character named '{wanted}' is on the account"));
                    return Vec::new();
                };
                let mut request = vec![0u8; SIZE_ENTER_WORLD];
                let bytes = listed.as_bytes();
                let len = bytes.len().min(64);
                request[..len].copy_from_slice(&bytes[..len]);
                self.character = Some(listed);
                self.zone = ZoneSteps::default();
                self.view.phase = SessionPhase::EnteringWorld;
                let mut actions = send(OP_ENTER_WORLD, request);
                actions.extend(send(OP_POST_ENTER_WORLD, Vec::new()));
                actions
            }
            SessionCommand::Disconnect => unreachable!("disconnect returns above"),
        };
        self.view.pending = Some(name);
        actions
    }

    /// Returns the spelling of `name` on the account, or `None` if the account lacks the
    /// character.
    fn listed(&self, name: &str) -> Option<String> {
        self.view.characters.iter().find(|c| c.name.eq_ignore_ascii_case(name)).map(|c| c.name.clone())
    }

    /// Returns the first packet of a new connection.
    pub fn connected(&mut self, link: Link) -> Vec<Action> {
        match link {
            Link::Login => send(OP_SESSION_READY, 2u32.to_le_bytes()),
            Link::World => {
                let text = format!("{}\0{}\0", self.lsid, self.ls_key);
                let mut info = vec![0u8; SIZE_LOGIN_INFO];
                let len = text.len().min(64);
                info[..len].copy_from_slice(&text.as_bytes()[..len]);
                send(OP_SEND_LOGIN_INFO, info)
            }
            Link::Zone => {
                let name = self.character.clone().unwrap_or_default();
                let mut entry = vec![0u8; SIZE_CLIENT_ZONE_ENTRY];
                let len = name.len().min(64);
                entry[4..4 + len].copy_from_slice(&name.as_bytes()[..len]);
                tracing::info!("EQ: sending zone entry for '{name}'");
                send(OP_ZONE_ENTRY, entry)
            }
        }
    }

    /// Ends the session after the connection closed for `reason`.
    pub fn lost(&mut self, reason: &str) -> Vec<Action> {
        let unconfirmed = match self.view.pending {
            Some(command @ ("create" | "delete")) => Some(command),
            _ => None,
        };
        self.reset();
        self.view.last_failure = Some(match unconfirmed {
            Some(command) => format!("the {command} was not confirmed: {reason}"),
            None => reason.to_string(),
        });
        self.transient = true;
        vec![Action::Close]
    }

    /// Gives up on the pending command.
    pub fn timeout(&mut self) -> Vec<Action> {
        match self.view.pending {
            None => Vec::new(),
            Some(command @ ("create" | "delete")) => {
                self.fail(format!("the {command} was not confirmed by the server"));
                Vec::new()
            }
            Some(command @ ("begin_create" | "roll_name")) => {
                self.fail(format!("the server did not answer {command}"));
                Vec::new()
            }
            Some(command) => self.lost(&format!("{command} timed out")),
        }
    }

    /// Consumes one packet of the `link` connection.
    pub fn packet(&mut self, link: Link, opcode: u16, payload: &[u8]) -> Vec<Action> {
        match link {
            Link::Login => self.login_packet(opcode, payload),
            Link::World => self.world_packet(opcode, payload),
            Link::Zone => self.zone_packet(opcode, payload),
        }
    }

    /// Continues the login once the account is ready to use, or ends the login with the reason
    /// that `ready` contains.
    pub fn authenticated(&mut self, ready: Result<(), String>) -> Vec<Action> {
        if self.view.pending != Some("login") {
            return Vec::new();
        }
        match ready {
            Ok(()) => send(OP_SERVER_LIST_REQUEST, 4u32.to_le_bytes()),
            Err(reason) => {
                self.fail(reason);
                vec![Action::Close]
            }
        }
    }

    fn login_packet(&mut self, opcode: u16, payload: &[u8]) -> Vec<Action> {
        let pending = self.view.pending;
        match opcode {
            OP_CHAT_MESSAGE if pending == Some("login") => {
                tracing::info!("EQ: sending credentials for '{}'", self.username);
                send(OP_LOGIN, build_login_request(&self.username, self.password.expose()))
            }
            OP_LOGIN_ACCEPTED if pending == Some("login") => match parse_login_accepted_payload(payload) {
                Some((lsid, key)) => {
                    self.lsid = lsid;
                    self.ls_key = key;
                    tracing::info!("EQ: login accepted: lsid={lsid}");
                    vec![Action::Authenticated { username: self.username.clone(), password: self.password.clone() }]
                }
                None => {
                    self.fail("Login credentials rejected");
                    vec![Action::Close]
                }
            },
            OP_SERVER_LIST_RESPONSE if pending == Some("login") => {
                match parse_world_list(payload, &self.server().login_host) {
                    Ok(worlds) if !worlds.is_empty() => {
                        self.view.worlds = worlds;
                        self.view.phase = SessionPhase::World;
                        self.view.pending = None;
                        Vec::new()
                    }
                    Ok(_) => {
                        self.fail("the login server lists no worlds");
                        vec![Action::Close]
                    }
                    Err(_) => {
                        self.fail("the login server sent a cut server list");
                        vec![Action::Close]
                    }
                }
            }
            OP_PLAY_EVERQUEST_RESP if pending == Some("pick_world") => {
                // the success byte of the reply follows the 10 byte header
                if payload.get(10) == Some(&0) {
                    self.fail("the login server refused the world");
                    return Vec::new();
                }
                vec![Action::Connect { link: Link::World, host: self.world_host.clone(), port: self.server().world_port }]
            }
            _ => ignore(opcode, payload),
        }
    }

    fn world_packet(&mut self, opcode: u16, payload: &[u8]) -> Vec<Action> {
        let pending = self.view.pending;
        match opcode {
            OP_SEND_CHAR_INFO => self.character_list(payload),
            OP_SEND_MAX_CHARACTERS => {
                self.view.max_characters = payload.first_chunk().copied().map(u32::from_le_bytes);
                Vec::new()
            }
            OP_ZONE_UNAVAIL if pending == Some("enter") => {
                let name = payload.iter().take(16).take_while(|&&byte| byte != 0).copied().collect::<Vec<_>>();
                self.fail(format!("the zone '{}' is unavailable", String::from_utf8_lossy(&name)));
                self.view.phase = SessionPhase::CharacterSelect;
                self.character = None;
                self.zone = ZoneSteps::default();
                Vec::new()
            }
            OP_CHARACTER_CREATE_REQUEST if pending == Some("begin_create") => {
                match parse_creation_options(payload) {
                    Some(options) => {
                        self.view.options = Some(options);
                        self.view.phase = SessionPhase::CharacterCreate;
                        self.view.pending = None;
                    }
                    None => self.fail("the server sent cut character creation tables"),
                }
                Vec::new()
            }
            OP_RANDOM_NAME_GENERATOR if pending == Some("roll_name") => {
                match parse_name_reply(payload) {
                    Some(name) => {
                        self.view.rolled_name = Some(name);
                        self.view.pending = None;
                    }
                    None => self.fail("the server sent no name"),
                }
                Vec::new()
            }
            OP_APPROVE_NAME if pending == Some("create") => self.create_reply(payload),
            OP_ZONE_SERVER_INFO if pending == Some("enter") && !self.zone.server_info => {
                if payload.len() < SIZE_ZONE_SERVER_INFO {
                    return Vec::new();
                }
                self.zone.server_info = true;
                let info = unsafe { safe_read::<ZoneServerInfo_S>(payload) };
                let host = String::from_utf8_lossy(&info.ip).trim_end_matches('\0').to_string();
                let host = if host.is_empty() || host == "0.0.0.0" { self.server().login_host } else { host };
                vec![Action::Connect { link: Link::Zone, host, port: info.port }]
            }
            _ => ignore(opcode, payload),
        }
    }

    fn character_list(&mut self, payload: &[u8]) -> Vec<Action> {
        self.view.characters = parse_char_list(payload);
        match self.view.pending {
            Some("pick_world") => {
                self.view.phase = SessionPhase::CharacterSelect;
                self.view.pending = None;
            }
            Some("create") => {
                let Some(creating) = self.creating.take() else { return Vec::new() };
                if self.listed(&creating.name).is_some() {
                    self.view.phase = SessionPhase::CharacterSelect;
                    self.view.pending = None;
                } else {
                    self.fail(format!("the server did not create '{}'", creating.name));
                }
            }
            Some("delete") => {
                let Some(name) = self.deleting.take() else { return Vec::new() };
                if self.listed(&name).is_none() {
                    self.view.pending = None;
                } else {
                    self.fail(format!("the delete of '{name}' was not confirmed"));
                }
            }
            _ => {}
        }
        Vec::new()
    }

    fn create_reply(&mut self, payload: &[u8]) -> Vec<Action> {
        let approved = payload.first() == Some(&1);
        let Some(creating) = self.creating.as_mut() else { return Vec::new() };
        let cc = creating.choices.clone();
        match (creating.approved, approved) {
            (false, true) => {
                creating.approved = true;
                tracing::info!("EQ: name approved for '{}' (race={} class={})", creating.name, cc.race, cc.class);
                send(OP_CHARACTER_CREATE, build_char_create(&cc))
            }
            (false, false) => {
                let reason = format!(
                    "server rejected character name '{}'. The rules this client can check locally all \
                     held, so the name matches the name_filter table or is already taken.",
                    creating.name);
                self.fail(reason);
                Vec::new()
            }
            // a reply after OP_CharacterCreate reports a failure, success arrives as a character list
            (true, _) => {
                let reason = format!(
                    "server rejected character creation for '{}' (race={} class={} deity={} \
                     start_zone={}). The combination is invalid, the stats do not total, or start_zone \
                     is not a valid zone_id for the combination.",
                    creating.name, cc.race, cc.class, cc.deity, cc.start_zone);
                self.fail(reason);
                Vec::new()
            }
        }
    }

    fn zone_packet(&mut self, opcode: u16, payload: &[u8]) -> Vec<Action> {
        if self.view.pending != Some("enter") {
            return Vec::new();
        }
        match opcode {
            OP_WEATHER if !self.zone.weather => {
                self.zone.weather = true;
                send(OP_REQ_NEW_ZONE, Vec::new())
            }
            // the server repeats OP_NewZone in reply to OP_ReqNewZone, so only the first one
            // requests the spawn (#322)
            OP_NEW_ZONE if !self.zone.new_zone => {
                self.zone.new_zone = true;
                send(OP_REQ_CLIENT_SPAWN, Vec::new())
            }
            OP_SEND_EXP_ZONE_IN => {
                self.view.phase = SessionPhase::InWorld;
                self.view.pending = None;
                let mut actions = send(OP_SEND_EXP_ZONE_IN, Vec::new());
                actions.extend(send(OP_CLIENT_READY, Vec::new()));
                actions.push(Action::EnterGame { character: self.character.clone().unwrap_or_default() });
                actions
            }
            _ => ignore(opcode, payload),
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::login::des_encrypt;

    fn target() -> ServerTarget {
        ServerTarget {
            name: "Local".into(),
            login_host: "10.0.0.1".into(),
            login_port: 5999,
            world_port: 9000,
            asset_server_url: String::new(),
        }
    }

    fn login_reply(success: u8) -> Vec<u8> {
        let mut plain = [0u8; 32];
        plain[0] = success;
        plain[8..12].copy_from_slice(&42i32.to_le_bytes());
        plain[12..15].copy_from_slice(b"KEY");
        let mut p = vec![0u8; 10];
        p.extend(des_encrypt(&plain));
        p
    }

    fn server_list(names: &[&str]) -> Vec<u8> {
        let mut p = vec![0u8; 16];
        p.extend((names.len() as i32).to_le_bytes());
        for (i, name) in names.iter().enumerate() {
            p.extend(b"0.0.0.0\0");
            p.extend(1u32.to_le_bytes());
            p.extend((i as u32 + 7).to_le_bytes());
            p.extend(name.as_bytes());
            p.extend(b"\0us\0en\0");
            p.extend([0u8; 8]);
        }
        p
    }

    fn char_list(names: &[&str]) -> Vec<u8> {
        let mut p = (names.len() as u32).to_le_bytes().to_vec();
        for name in names {
            p.extend(name.as_bytes());
            p.push(0);
            p.extend([0u8; 274]);
        }
        p
    }

    fn sends(actions: &[Action], wanted: u16) -> bool {
        actions.iter().any(|a| matches!(a, Action::Send { opcode, .. } if *opcode == wanted))
    }

    fn at_login() -> SessionMachine {
        let mut m = SessionMachine::new();
        m.command(SessionCommand::SelectServer(target()));
        m
    }

    fn logging_in() -> SessionMachine {
        let mut m = at_login();
        m.command(SessionCommand::Login { username: "bob".into(), password: Secret::new("pw") });
        m.connected(Link::Login);
        m.packet(Link::Login, OP_CHAT_MESSAGE, &[]);
        m
    }

    fn at_world() -> SessionMachine {
        let mut m = logging_in();
        m.packet(Link::Login, OP_LOGIN_ACCEPTED, &login_reply(1));
        m.authenticated(Ok(()));
        m.packet(Link::Login, OP_SERVER_LIST_RESPONSE, &server_list(&["Alpha", "Beta"]));
        m
    }

    fn at_character_select(names: &[&str]) -> SessionMachine {
        let mut m = at_world();
        m.command(SessionCommand::PickWorld { id: 7 });
        m.packet(Link::Login, OP_PLAY_EVERQUEST_RESP, &[]);
        m.connected(Link::World);
        m.packet(Link::World, OP_SEND_CHAR_INFO, &char_list(names));
        m
    }

    fn creating(names: &[&str]) -> SessionMachine {
        let mut m = at_character_select(names);
        m.command(SessionCommand::BeginCreate);
        m.packet(Link::World, OP_CHARACTER_CREATE_REQUEST, &[0u8; 9]);
        m
    }

    fn create(name: &str) -> SessionCommand {
        SessionCommand::Create { name: name.into(), choices: CharacterCreate { race: 1, class: 1, ..Default::default() } }
    }

    #[test]
    fn login_accepted_requests_the_server_list_once_authenticated() {
        let mut m = logging_in();
        let actions = m.packet(Link::Login, OP_LOGIN_ACCEPTED, &login_reply(1));
        assert_eq!(actions, [Action::Authenticated { username: "bob".into(), password: Secret::new("pw") }]);
        assert!(sends(&m.authenticated(Ok(())), OP_SERVER_LIST_REQUEST));
    }

    #[test]
    fn failed_asset_hook_stays_in_login_with_the_reason() {
        let mut m = logging_in();
        m.packet(Link::Login, OP_LOGIN_ACCEPTED, &login_reply(1));
        let actions = m.authenticated(Err("the asset server is unreachable".into()));
        let s = m.snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::Login, None));
        assert_eq!(s.last_failure.as_deref(), Some("the asset server is unreachable"));
        assert_eq!(actions, [Action::Close]);
        assert!(!m.transient());
    }

    #[test]
    fn rejected_login_stays_in_login_with_a_reason() {
        let mut m = logging_in();
        let actions = m.packet(Link::Login, OP_LOGIN_ACCEPTED, &login_reply(0));
        let s = m.snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::Login, None));
        assert_eq!(s.last_failure.as_deref(), Some("Login credentials rejected"));
        assert!(actions.contains(&Action::Close));
        assert!(!m.transient());
    }

    #[test]
    fn server_list_waits_in_world_phase_with_every_world() {
        let s = at_world().snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::World, None));
        let names: Vec<_> = s.worlds.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "Beta"]);
    }

    #[test]
    fn pick_world_connects_to_the_chosen_world() {
        let mut m = at_world();
        let asked = m.command(SessionCommand::PickWorld { id: 8 });
        assert!(sends(&asked, OP_PLAY_EVERQUEST_REQ));
        let actions = m.packet(Link::Login, OP_PLAY_EVERQUEST_RESP, &[]);
        assert_eq!(actions, [Action::Connect { link: Link::World, host: "10.0.0.1".into(), port: 9000 }]);
    }

    #[test]
    fn char_list_waits_in_character_select() {
        let s = at_character_select(&["Aldric"]).snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::CharacterSelect, None));
        assert_eq!(s.characters[0].name, "Aldric");
    }

    #[test]
    fn empty_account_reaches_character_select() {
        let s = at_character_select(&[]).snapshot();
        assert_eq!(s.phase, SessionPhase::CharacterSelect);
        assert!(s.characters.is_empty());
        assert_eq!(s.last_failure, None);
    }

    #[test]
    fn enter_sends_enter_world_for_the_named_character() {
        let mut m = at_character_select(&["Aldric"]);
        let actions = m.command(SessionCommand::Enter { name: "aldric".into() });
        assert!(sends(&actions, OP_ENTER_WORLD));
        assert_eq!(m.character(), Some("Aldric"));
        assert_eq!(m.snapshot().phase, SessionPhase::EnteringWorld);
    }

    #[test]
    fn zone_entry_ends_in_world() {
        let mut m = at_character_select(&["Aldric"]);
        m.command(SessionCommand::Enter { name: "Aldric".into() });
        m.connected(Link::Zone);
        let actions = m.packet(Link::Zone, OP_SEND_EXP_ZONE_IN, &[]);
        assert!(sends(&actions, OP_CLIENT_READY));
        assert!(actions.contains(&Action::EnterGame { character: "Aldric".into() }));
        assert_eq!(m.snapshot().phase, SessionPhase::InWorld);
        assert_eq!(m.credentials().lsid, 42);
    }

    #[test]
    fn enter_unknown_name_is_refused() {
        let mut m = at_character_select(&["Aldric"]);
        assert!(m.command(SessionCommand::Enter { name: "Brom".into() }).is_empty());
        let s = m.snapshot();
        assert_eq!(s.phase, SessionPhase::CharacterSelect);
        assert_eq!(s.last_failure.as_deref(), Some("no character named 'Brom' is on the account"));
    }

    #[test]
    fn refused_create_keeps_character_create_with_reason() {
        let mut m = creating(&[]);
        assert!(sends(&m.command(create("Brom")), OP_APPROVE_NAME));
        assert!(sends(&m.packet(Link::World, OP_APPROVE_NAME, &[1]), OP_CHARACTER_CREATE));
        m.packet(Link::World, OP_APPROVE_NAME, &[0]);
        let s = m.snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::CharacterCreate, None));
        assert!(s.last_failure.unwrap().contains("rejected character creation"));
    }

    #[test]
    fn rejected_name_keeps_character_create_with_reason() {
        let mut m = creating(&[]);
        m.command(create("Brom"));
        m.packet(Link::World, OP_APPROVE_NAME, &[0]);
        let s = m.snapshot();
        assert_eq!(s.phase, SessionPhase::CharacterCreate);
        assert!(s.last_failure.unwrap().contains("rejected character name"));
    }

    #[test]
    fn create_success_returns_to_character_select() {
        let mut m = creating(&[]);
        m.command(create("Brom"));
        m.packet(Link::World, OP_APPROVE_NAME, &[1]);
        m.packet(Link::World, OP_SEND_CHAR_INFO, &char_list(&["Brom"]));
        let s = m.snapshot();
        assert_eq!((s.phase, s.pending, s.last_failure), (SessionPhase::CharacterSelect, None, None));
    }

    #[test]
    fn delete_confirms_when_the_name_leaves_the_list() {
        let mut m = at_character_select(&["Aldric", "Brom"]);
        assert!(sends(&m.command(SessionCommand::Delete { name: "Brom".into() }), OP_DELETE_CHARACTER));
        assert_eq!(m.snapshot().pending, Some("delete"));
        m.packet(Link::World, OP_SEND_CHAR_INFO, &char_list(&["Aldric"]));
        let s = m.snapshot();
        assert_eq!((s.pending, s.last_failure), (None, None));
        assert_eq!(s.characters.len(), 1);
    }

    #[test]
    fn delete_requires_the_exact_name() {
        let mut m = at_character_select(&["Brom"]);
        assert!(m.command(SessionCommand::Delete { name: "brom".into() }).is_empty());
        assert!(m.snapshot().last_failure.is_some());
    }

    #[test]
    fn delete_timeout_reports_not_confirmed() {
        let mut m = at_character_select(&["Brom"]);
        m.command(SessionCommand::Delete { name: "Brom".into() });
        m.timeout();
        let s = m.snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::CharacterSelect, None));
        assert!(s.last_failure.unwrap().contains("not confirmed"));
    }

    #[test]
    fn camped_to_character_select_reconnects_to_world() {
        let mut m = at_character_select(&["Brom"]);
        m.command(SessionCommand::Enter { name: "Brom".into() });
        let actions = m.camped();
        assert!(matches!(actions.as_slice(), [Action::Connect { link: Link::World, .. }]));
        let s = m.snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::World, Some("pick_world")));
        assert!(s.characters.is_empty());
        assert_eq!(m.character(), None);
    }

    #[test]
    fn a_full_account_refuses_character_creation() {
        let mut m = at_character_select(&["Aldric", "Brom"]);
        m.packet(Link::World, OP_SEND_MAX_CHARACTERS, &[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(m.snapshot().max_characters, Some(2));
        assert!(m.command(SessionCommand::BeginCreate).is_empty());
        let s = m.snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::CharacterSelect, None));
        assert_eq!(s.last_failure.as_deref(), Some("the account has the maximum of 2 characters"));
    }

    #[test]
    fn a_free_slot_allows_character_creation() {
        let mut m = at_character_select(&["Aldric"]);
        m.packet(Link::World, OP_SEND_MAX_CHARACTERS, &[2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(sends(&m.command(SessionCommand::BeginCreate), OP_CHARACTER_CREATE_REQUEST));
    }

    #[test]
    fn an_unavailable_zone_returns_to_character_select_with_the_reason() {
        let mut m = at_character_select(&["Aldric"]);
        m.command(SessionCommand::Enter { name: "Aldric".into() });
        let mut payload = [0u8; 24];
        payload[..6].copy_from_slice(b"qeynos");
        assert!(m.packet(Link::World, OP_ZONE_UNAVAIL, &payload).is_empty());
        let s = m.snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::CharacterSelect, None));
        assert_eq!(s.last_failure.as_deref(), Some("the zone 'qeynos' is unavailable"));
        assert_eq!(m.character(), None);
    }

    #[test]
    fn lost_link_during_delete_returns_to_login_not_confirmed() {
        let mut m = at_character_select(&["Brom"]);
        m.command(SessionCommand::Delete { name: "Brom".into() });
        m.lost("server disconnect");
        let s = m.snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::Login, None));
        assert!(s.last_failure.unwrap().contains("not confirmed"));
        assert!(s.characters.is_empty());
    }

    #[test]
    fn lost_link_during_create_returns_to_login_not_confirmed() {
        let mut m = creating(&[]);
        m.command(create("Brom"));
        m.lost("server disconnect");
        let s = m.snapshot();
        assert_eq!(s.phase, SessionPhase::Login);
        assert!(s.last_failure.unwrap().contains("not confirmed"));
        assert!(m.transient());
    }

    #[test]
    fn second_command_while_pending_is_refused() {
        let mut m = at_character_select(&["Aldric", "Brom"]);
        m.command(SessionCommand::Delete { name: "Brom".into() });
        assert!(m.command(SessionCommand::Enter { name: "Aldric".into() }).is_empty());
        assert_eq!(m.snapshot().pending, Some("delete"));
    }

    #[test]
    fn disconnect_is_accepted_while_a_command_is_pending() {
        let mut m = logging_in();
        assert_eq!(m.command(SessionCommand::Disconnect), [Action::Close]);
        let s = m.snapshot();
        assert_eq!((s.phase, s.pending), (SessionPhase::Login, None));
    }
}
