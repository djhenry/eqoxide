//! The pre-game session: the phase that the client is in, the commands that each phase accepts and
//! the snapshot that views read.

use crate::config::CharacterCreate;
use crate::game_state::CharacterEntry;

/// The step of the pre-game session that the client is in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SessionPhase {
    #[default]
    Server,
    Login,
    World,
    CharacterSelect,
    CharacterCreate,
    EnteringWorld,
    InWorld,
}

impl SessionPhase {
    /// Returns the name of the phase as agents and logs spell it.
    pub fn name(self) -> &'static str {
        match self {
            SessionPhase::Server => "server",
            SessionPhase::Login => "login",
            SessionPhase::World => "world",
            SessionPhase::CharacterSelect => "character_select",
            SessionPhase::CharacterCreate => "character_create",
            SessionPhase::EnteringWorld => "entering_world",
            SessionPhase::InWorld => "in_world",
        }
    }
}

/// A password, kept out of `Debug` output.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Constructs a new [`Secret`] that stores `value`.
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }

    /// Returns the stored value, for the login packet and the asset server login.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// The addresses of one server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerTarget {
    pub name: String,
    pub login_host: String,
    pub login_port: u16,
    pub world_port: u16,
    pub asset_server_url: String,
}

/// One world of the login server list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorldEntry {
    pub id: u32,
    pub name: String,
    pub host: String,
    /// The status value that the login server sends.
    pub status: i32,
    pub players: u32,
}

/// The stat minimums and suggested points of one race and class allocation.
///
/// Both arrays are in the order STR, STA, AGI, DEX, WIS, INT, CHA.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatAllocation {
    pub index: u32,
    pub base: [u32; 7],
    pub default_points: [u32; 7],
}

/// One race, class, deity and start zone that the server accepts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreationCombo {
    pub expansion: u32,
    pub race: u32,
    pub class: u32,
    pub deity: u32,
    /// The `index` of the [`StatAllocation`] that applies.
    pub allocation_index: u32,
    pub zone: u32,
}

/// The character creation tables that the server sends.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreationOptions {
    pub allocations: Vec<StatAllocation>,
    pub combos: Vec<CreationCombo>,
}

/// A request from a view to the session.
#[derive(Debug, Clone)]
pub enum SessionCommand {
    SelectServer(ServerTarget),
    Login { username: String, password: Secret },
    PickWorld { id: u32 },
    BeginCreate,
    CancelCreate,
    RollName { race: u32, gender: u32 },
    Create { name: String, choices: CharacterCreate },
    Delete { name: String },
    Enter { name: String },
    Disconnect,
}

impl SessionCommand {
    /// Returns the name of the command.
    pub fn name(&self) -> &'static str {
        match self {
            SessionCommand::SelectServer(_) => "select_server",
            SessionCommand::Login { .. } => "login",
            SessionCommand::PickWorld { .. } => "pick_world",
            SessionCommand::BeginCreate => "begin_create",
            SessionCommand::CancelCreate => "cancel_create",
            SessionCommand::RollName { .. } => "roll_name",
            SessionCommand::Create { .. } => "create",
            SessionCommand::Delete { .. } => "delete",
            SessionCommand::Enter { .. } => "enter",
            SessionCommand::Disconnect => "disconnect",
        }
    }
}

/// The refusal of a command that the current phase does not accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrongPhase {
    pub command: &'static str,
    pub phase: SessionPhase,
}

impl std::fmt::Display for WrongPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is not allowed in {}", self.command, self.phase.name())
    }
}

/// Returns `Ok` if `phase` accepts `command`, or the [`WrongPhase`] refusal.
pub fn accepts(phase: SessionPhase, command: &SessionCommand) -> Result<(), WrongPhase> {
    use SessionPhase::*;
    let allowed = match command {
        SessionCommand::SelectServer(_) => matches!(phase, Server | Login),
        SessionCommand::Login { .. } => phase == Login,
        SessionCommand::PickWorld { .. } => phase == World,
        SessionCommand::BeginCreate | SessionCommand::Delete { .. } | SessionCommand::Enter { .. } => {
            phase == CharacterSelect
        }
        SessionCommand::CancelCreate | SessionCommand::RollName { .. } | SessionCommand::Create { .. } => {
            phase == CharacterCreate
        }
        SessionCommand::Disconnect => !matches!(phase, Server | InWorld),
    };
    if allowed {
        Ok(())
    } else {
        Err(WrongPhase { command: command.name(), phase })
    }
}

/// The session state that views and agents read.
#[derive(Debug, Clone, Default)]
pub struct SessionSnapshot {
    pub phase: SessionPhase,
    pub server: Option<ServerTarget>,
    pub worlds: Vec<WorldEntry>,
    pub characters: Vec<CharacterEntry>,
    /// The number of characters that the account allows, if the world server sent the number.
    pub max_characters: Option<u32>,
    pub options: Option<CreationOptions>,
    pub rolled_name: Option<String>,
    /// The name of the command that waits for a server answer.
    pub pending: Option<&'static str>,
    pub last_failure: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHASES: [SessionPhase; 7] = [
        SessionPhase::Server,
        SessionPhase::Login,
        SessionPhase::World,
        SessionPhase::CharacterSelect,
        SessionPhase::CharacterCreate,
        SessionPhase::EnteringWorld,
        SessionPhase::InWorld,
    ];

    fn commands() -> [(SessionCommand, &'static str); 10] {
        let name = || "Aldric".to_string();
        [
            (SessionCommand::SelectServer(ServerTarget::default()), "yy....."),
            (SessionCommand::Login { username: name(), password: Secret::new("x") }, ".y....."),
            (SessionCommand::PickWorld { id: 1 }, "..y...."),
            (SessionCommand::BeginCreate, "...y..."),
            (SessionCommand::CancelCreate, "....y.."),
            (SessionCommand::RollName { race: 1, gender: 0 }, "....y.."),
            (SessionCommand::Create { name: name(), choices: CharacterCreate::default() }, "....y.."),
            (SessionCommand::Delete { name: name() }, "...y..."),
            (SessionCommand::Enter { name: name() }, "...y..."),
            (SessionCommand::Disconnect, ".yyyyy."),
        ]
    }

    #[test]
    fn each_command_is_accepted_only_in_its_phases() {
        for (command, allowed) in commands() {
            for (phase, mark) in PHASES.into_iter().zip(allowed.chars()) {
                assert_eq!(accepts(phase, &command).is_ok(), mark == 'y', "{} in {}", command.name(), phase.name());
            }
        }
    }

    #[test]
    fn a_wrong_phase_refusal_names_the_command_and_the_phase() {
        let refusal = accepts(SessionPhase::Login, &SessionCommand::Enter { name: "Aldric".into() }).unwrap_err();
        assert_eq!(refusal.to_string(), "enter is not allowed in login");
    }

    #[test]
    fn secret_debug_hides_the_value() {
        let command = SessionCommand::Login { username: "bob".into(), password: Secret::new("hunter2") };
        let shown = format!("{command:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert_eq!(Secret::new("hunter2").expose(), "hunter2");
    }
}
