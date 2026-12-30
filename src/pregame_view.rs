//! The pre-game screens of one client, connected to the session.

use crate::ipc::SessionSlots;
use crate::scene::SceneState;
use crate::ui::pregame::{Intent, PreviewSubject, Pregame};
use eqoxide_core::servers::{self, ServerPreset};
use eqoxide_core::session::{SessionCommand, SessionPhase, SessionSnapshot};
use std::path::PathBuf;

/// The screens, the session that the screens read and the preset file that the screens edit.
pub struct PregameView {
    session: SessionSlots,
    presets_path: PathBuf,
    screens: Pregame,
    /// The reason that an intent failed, and the phase of the session at that time.
    failure: Option<(SessionPhase, String)>,
}

impl PregameView {
    /// Constructs a new [`PregameView`] over `session` that lists the presets of `presets_path`
    /// and fills the login with `username`.
    pub fn new(session: SessionSlots, presets_path: PathBuf, username: String) -> Self {
        let screens = Pregame::new(servers::load_presets(&presets_path), username);
        PregameView { session, presets_path, screens, failure: None }
    }

    /// Returns `true` while the screens replace the world, in every phase before `InWorld`.
    pub fn active(&self) -> bool {
        self.session.snapshot().phase != SessionPhase::InWorld
    }

    /// Returns the snapshot of the session, with the reason that the last intent failed.
    pub fn snapshot(&self) -> SessionSnapshot {
        let mut snapshot = (*self.session.snapshot()).clone();
        if let Some((_, reason)) = self.failure.as_ref().filter(|(phase, _)| *phase == snapshot.phase) {
            snapshot.last_failure = Some(reason.clone());
        }
        snapshot
    }

    /// Draws the screen of the current phase and returns the intents of this frame.
    pub fn draw(&mut self, ctx: &egui::Context) -> Vec<Intent> {
        let snapshot = self.snapshot();
        self.screens.draw(ctx, &snapshot)
    }

    /// Performs `intents`, and returns `true` if one intent quits the client.
    pub fn apply(&mut self, intents: Vec<Intent>) -> bool {
        let mut quit = false;
        for intent in intents {
            let result = match intent {
                Intent::Submit(command) => self.session.submit(command).map_err(|e| e.to_string()),
                Intent::LogIn { server, username, password } => self
                    .session
                    .submit_pair(
                        SessionCommand::SelectServer(server),
                        SessionCommand::Login { username, password },
                    )
                    .map_err(|e| e.to_string()),
                Intent::SavePreset(preset) => self.save(preset),
                Intent::RemovePreset(name) => self.remove(&name),
                Intent::Quit => {
                    quit = true;
                    continue;
                }
            };
            self.failure = result.err().map(|reason| (self.session.snapshot().phase, reason));
        }
        quit
    }

    fn save(&mut self, preset: ServerPreset) -> Result<(), String> {
        let saved = servers::remember(&self.presets_path, preset);
        self.reload_presets();
        saved.map_err(|e| format!("could not save the server: {e}"))
    }

    fn remove(&mut self, name: &str) -> Result<(), String> {
        let removed = servers::forget(&self.presets_path, name);
        self.reload_presets();
        removed.map(|_| ()).map_err(|e| format!("could not remove the server: {e}"))
    }

    fn reload_presets(&mut self) {
        self.screens.set_presets(servers::load_presets(&self.presets_path));
    }

    /// Returns the scene of the character preview and `true` if the camera frames the face, or
    /// `None` for a screen with no preview.
    pub fn scene(&self) -> Option<(SceneState, bool)> {
        let PreviewSubject {
            race, gender, face, hair_color, hair_style, equipment, tint, heading, close_up,
        } = self.screens.preview(&self.session.snapshot())?;
        let scene = SceneState {
            player_race: race,
            player_gender: gender,
            player_face: face,
            player_haircolor: hair_color,
            player_hairstyle: hair_style,
            player_equipment: equipment,
            player_equipment_tint: tint,
            player_heading: heading,
            player_action: "standing".into(),
            ..Default::default()
        };
        Some((scene, close_up))
    }

    /// Replaces the faces that the creation screen offers.
    pub fn set_face_variants(&mut self, faces: Vec<u8>) {
        self.screens.set_face_variants(faces);
    }
}

/// Draws the `status` of the asset sync at the bottom of a pre-game screen.
pub fn draw_sync_status(ctx: &egui::Context, status: &str) {
    egui::Area::new(egui::Id::new("pregame_sync"))
        .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -8.0])
        // an area keeps the last width, so a wrapped label stays wrapped
        .show(ctx, |ui| ui.add(egui::Label::new(status).wrap_mode(egui::TextWrapMode::Extend)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use eqoxide_core::game_state::{CharacterEntry, EquipLook};
    use eqoxide_core::session::{Secret, ServerTarget};

    fn view(dir: &tempfile::TempDir) -> (PregameView, SessionSlots) {
        let session = SessionSlots::default();
        let path = dir.path().join("servers.yaml");
        (PregameView::new(session.clone(), path, "bob".into()), session)
    }

    fn publish(session: &SessionSlots, phase: SessionPhase) {
        session.publish(SessionSnapshot { phase, ..Default::default() });
    }

    #[test]
    fn log_in_selects_the_server_and_logs_in() {
        let dir = tempfile::tempdir().unwrap();
        let (mut view, session) = view(&dir);
        let server = ServerTarget { name: "home".into(), ..Default::default() };
        let quit = view.apply(vec![Intent::LogIn {
            server: server.clone(),
            username: "bob".into(),
            password: Secret::new("pw"),
        }]);
        assert!(!quit);
        assert!(matches!(session.take(), Some(SessionCommand::SelectServer(s)) if s == server));
        assert!(matches!(
            session.take(),
            Some(SessionCommand::Login { username, password }) if username == "bob" && password.expose() == "pw"
        ));
        assert!(view.apply(vec![Intent::Quit]));
    }

    #[test]
    fn saving_a_preset_writes_the_file_and_no_password() {
        let dir = tempfile::tempdir().unwrap();
        let (mut view, _) = view(&dir);
        let preset = ServerPreset {
            name: "home".into(),
            login_host: "h".into(),
            login_port: 1,
            world_port: 2,
            asset_server_url: "http://h:8088".into(),
            last_username: None,
        };
        view.apply(vec![Intent::SavePreset(preset.clone())]);
        let path = dir.path().join("servers.yaml");
        assert_eq!(servers::load_presets(&path), [preset]);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("password"));
        view.apply(vec![Intent::RemovePreset("home".into())]);
        assert!(servers::load_presets(&path).is_empty());
    }

    #[test]
    fn a_refused_command_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let (mut view, session) = view(&dir);
        publish(&session, SessionPhase::Login);
        view.apply(vec![Intent::Submit(SessionCommand::Enter { name: "Aldric".into() })]);
        assert_eq!(view.snapshot().last_failure.as_deref(), Some("enter is not allowed in login"));
        // the refusal belongs to the phase that refused the command
        publish(&session, SessionPhase::World);
        assert_eq!(view.snapshot().last_failure, None);
    }

    #[test]
    fn the_preview_scene_has_the_subject_appearance() {
        let dir = tempfile::tempdir().unwrap();
        let (mut view, session) = view(&dir);
        assert!(view.scene().is_none());
        let character = CharacterEntry {
            name: "Aldric".into(),
            race: 1,
            gender: 1,
            face: 3,
            hair_color: 4,
            hair_style: 2,
            equipment: [EquipLook { material: 5, color: 0xFF01_0203, ..Default::default() }; 9],
            ..Default::default()
        };
        session.publish(SessionSnapshot {
            phase: SessionPhase::CharacterSelect,
            characters: vec![character],
            ..Default::default()
        });
        // the select screen picks a character as the screen draws
        let _ = egui::Context::default().run(Default::default(), |ctx| {
            view.draw(ctx);
        });
        let (scene, close_up) = view.scene().unwrap();
        assert!(!close_up);
        assert_eq!((scene.player_race.as_str(), scene.player_gender), ("HUM", 1));
        assert_eq!((scene.player_face, scene.player_haircolor, scene.player_hairstyle), (3, 4, 2));
        assert_eq!(scene.player_equipment, [5; 9]);
        // an empty action leaves the renderer on the walking clip
        assert_eq!(scene.player_action, "standing");
        assert_eq!(scene.player_equipment_tint, [[1, 2, 3]; 9]);
        assert_eq!(scene.player_pos, [0.0; 3]);
    }

    #[test]
    fn inactive_in_world() {
        let dir = tempfile::tempdir().unwrap();
        let (view, session) = view(&dir);
        for (phase, active) in [
            (SessionPhase::Server, true),
            (SessionPhase::CharacterSelect, true),
            (SessionPhase::EnteringWorld, true),
            (SessionPhase::InWorld, false),
        ] {
            publish(&session, phase);
            assert_eq!(view.active(), active, "{phase:?}");
        }
    }

    #[test]
    fn the_sync_status_stays_on_one_line_as_it_changes() {
        let ctx = egui::Context::default();
        let mut rows = 0;
        for (width, status) in [(100.0, "Verifying…"), (1280.0, "Verifying…"), (1280.0, "Connecting to asset server…")] {
            for _ in 0..3 {
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 720.0));
                let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                let output = ctx.run(input, |ctx| draw_sync_status(ctx, status));
                for clipped in &output.shapes {
                    if let egui::Shape::Text(text) = &clipped.shape {
                        rows = text.galley.rows.len();
                    }
                }
            }
        }
        assert_eq!(rows, 1);
    }
}
