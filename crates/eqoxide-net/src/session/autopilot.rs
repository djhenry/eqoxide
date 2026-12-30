//! The commands that a configured launch issues without a view.

use eqoxide_core::config::{CharacterCreate, LoginConfig};
use eqoxide_core::session::{Secret, ServerTarget, SessionCommand, SessionPhase, SessionSnapshot};

/// The server, account and character that a launch is configured for.
#[derive(Debug, Clone)]
pub struct Profile {
    /// `None` for a launch that has no configured login server.
    pub server: Option<ServerTarget>,
    pub username: Option<String>,
    pub password: Option<Secret>,
    pub character: Option<String>,
    pub create: Option<CharacterCreate>,
}

/// Returns `value`, or `None` if the config supplies no `value`.
fn given(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_string())
}

impl From<&LoginConfig> for Profile {
    fn from(config: &LoginConfig) -> Self {
        Profile {
            server: config.has_server.then(|| ServerTarget {
                name: config.login_host.clone(),
                login_host: config.login_host.clone(),
                login_port: config.login_port,
                world_port: config.world_port,
                asset_server_url: String::new(),
            }),
            username: given(&config.username),
            password: given(&config.password).map(Secret::new),
            character: given(&config.character_name),
            create: config.create.clone(),
        }
    }
}

/// Returns the next command toward the world, or `None` if the session waits for the server, for a
/// view or for a value that `profile` lacks.
pub fn next_command(snapshot: &SessionSnapshot, profile: &Profile) -> Option<SessionCommand> {
    if snapshot.pending.is_some() {
        return None;
    }
    // the server selection needs no earlier success
    if snapshot.phase == SessionPhase::Server {
        return profile.server.clone().map(SessionCommand::SelectServer);
    }
    if snapshot.last_failure.is_some() {
        return None;
    }
    match snapshot.phase {
        SessionPhase::Login => Some(SessionCommand::Login {
            username: profile.username.clone()?,
            password: profile.password.clone()?,
        }),
        SessionPhase::World => Some(SessionCommand::PickWorld { id: snapshot.worlds.first()?.id }),
        SessionPhase::CharacterSelect => {
            let wanted = profile.character.as_ref()?;
            match snapshot.characters.iter().find(|c| c.name.eq_ignore_ascii_case(wanted)) {
                Some(c) => Some(SessionCommand::Enter { name: c.name.clone() }),
                None => profile.create.as_ref().map(|_| SessionCommand::BeginCreate),
            }
        }
        SessionPhase::CharacterCreate => Some(SessionCommand::Create {
            name: profile.character.clone()?,
            choices: profile.create.clone()?,
        }),
        SessionPhase::Server | SessionPhase::EnteringWorld | SessionPhase::InWorld => None,
    }
}

/// Returns why [`next_command`] returns `None` for an idle session.
pub fn stall_reason(snapshot: &SessionSnapshot, profile: &Profile) -> String {
    if let Some(failure) = &snapshot.last_failure {
        return failure.clone();
    }
    match (snapshot.phase, &profile.character) {
        (SessionPhase::Login, _) => "the config has no username and password".into(),
        (SessionPhase::CharacterSelect, Some(name)) => format!(
            "character '{name}' is not on the account and the config has no character_create block"),
        (phase, _) => format!("the config has no value for the {} phase", phase.name()),
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use eqoxide_core::game_state::CharacterEntry;
    use eqoxide_core::session::WorldEntry;

    #[test]
    fn a_config_without_an_account_gives_no_account() {
        let config = LoginConfig::load(std::path::Path::new("/nonexistent/eqoxide.yaml"));
        let profile = Profile::from(&config);
        assert_eq!((profile.username, profile.password, profile.character), (None, None, None));
    }

    fn launch(yaml: &str) -> Profile {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, yaml).unwrap();
        Profile::from(&LoginConfig::load(&path))
    }

    #[test]
    fn a_config_with_no_server_and_no_account_selects_nothing() {
        for yaml in ["", "renderer:\n  assets_path: /x\n"] {
            assert!(next_command(&snapshot(SessionPhase::Server), &launch(yaml)).is_none(), "{yaml}");
        }
    }

    #[test]
    fn a_config_with_an_account_and_no_server_block_still_selects_the_default() {
        for yaml in ["account:\n  username: bob\n", "server:\n  login_host: eq.example.net\n"] {
            let next = next_command(&snapshot(SessionPhase::Server), &launch(yaml));
            assert!(matches!(next, Some(SessionCommand::SelectServer(_))), "{yaml}");
        }
    }

    fn profile() -> Profile {
        Profile {
            server: Some(ServerTarget::default()),
            username: Some("bob".into()),
            password: Some(Secret::new("pw")),
            character: Some("Aldric".into()),
            create: None,
        }
    }

    fn snapshot(phase: SessionPhase) -> SessionSnapshot {
        SessionSnapshot { phase, ..Default::default() }
    }

    fn select(names: &[&str]) -> SessionSnapshot {
        SessionSnapshot {
            characters: names.iter().map(|n| CharacterEntry { name: n.to_string(), ..Default::default() }).collect(),
            ..snapshot(SessionPhase::CharacterSelect)
        }
    }

    #[test]
    fn selects_the_configured_server_and_logs_in() {
        let next = next_command(&snapshot(SessionPhase::Server), &profile());
        assert!(matches!(next, Some(SessionCommand::SelectServer(_))));
        let next = next_command(&snapshot(SessionPhase::Login), &profile());
        assert!(matches!(next, Some(SessionCommand::Login { username, .. }) if username == "bob"));
    }

    #[test]
    fn picks_the_first_world() {
        let worlds = vec![
            WorldEntry { id: 7, ..Default::default() },
            WorldEntry { id: 8, ..Default::default() },
        ];
        let next = next_command(&SessionSnapshot { worlds, ..snapshot(SessionPhase::World) }, &profile());
        assert!(matches!(next, Some(SessionCommand::PickWorld { id: 7 })));
    }

    #[test]
    fn enters_the_configured_character() {
        let next = next_command(&select(&["Brom", "Aldric"]), &profile());
        assert!(matches!(next, Some(SessionCommand::Enter { name }) if name == "Aldric"));
    }

    #[test]
    fn creates_a_missing_character_when_the_config_has_choices() {
        let profile = Profile { create: Some(CharacterCreate::default()), ..profile() };
        assert!(matches!(next_command(&select(&[]), &profile), Some(SessionCommand::BeginCreate)));
        let next = next_command(&snapshot(SessionPhase::CharacterCreate), &profile);
        assert!(matches!(next, Some(SessionCommand::Create { name, .. }) if name == "Aldric"));
    }

    #[test]
    fn waits_for_a_missing_character_without_choices() {
        assert!(next_command(&select(&[]), &profile()).is_none());
        assert_eq!(
            stall_reason(&select(&[]), &profile()),
            "character 'Aldric' is not on the account and the config has no character_create block"
        );
    }

    #[test]
    fn waits_at_login_without_credentials() {
        let profile = Profile { password: None, ..profile() };
        assert!(next_command(&snapshot(SessionPhase::Login), &profile).is_none());
        assert_eq!(stall_reason(&snapshot(SessionPhase::Login), &profile), "the config has no username and password");
    }

    #[test]
    fn stops_after_a_rejected_login() {
        let refused = SessionSnapshot { last_failure: Some("Login credentials rejected".into()), ..snapshot(SessionPhase::Login) };
        assert!(next_command(&refused, &profile()).is_none());
        assert_eq!(stall_reason(&refused, &profile()), "Login credentials rejected");
    }

    #[test]
    fn waits_while_a_command_is_pending() {
        let busy = SessionSnapshot { pending: Some("login"), ..snapshot(SessionPhase::Login) };
        assert!(next_command(&busy, &profile()).is_none());
    }
}
