//! The screens that a person uses before the character is in the world.
//!
//! The screens read a [`SessionSnapshot`] and return [`Intent`] values. The caller performs each
//! intent.

mod create;
mod login;
mod select;
mod server;
mod world;

use crate::theme;
use eqoxide_core::servers::ServerPreset;
use eqoxide_core::session::{Secret, ServerTarget, SessionCommand, SessionPhase, SessionSnapshot};

/// A request from a screen to the caller.
#[derive(Debug, Clone)]
pub enum Intent {
    /// Submit one command to the session.
    Submit(SessionCommand),
    /// Select `server` and log in to the account `username`.
    LogIn { server: ServerTarget, username: String, password: Secret },
    SavePreset(ServerPreset),
    RemovePreset(String),
    Quit,
}

/// The character that the preview behind a screen shows.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewSubject {
    /// The three letter race code of the model.
    pub race: String,
    pub gender: u8,
    pub face: u8,
    pub hair_color: u8,
    pub hair_style: u8,
    pub beard: u8,
    pub beard_color: u8,
    /// Color of the left eye.
    pub eye_color1: u8,
    /// Color of the right eye.
    pub eye_color2: u8,
    /// The worn materials in the order of `CharacterEntry::equipment`.
    pub equipment: [u32; 9],
    /// The RGB tint of each worn material.
    pub tint: [[u8; 3]; 9],
    /// Degrees that the character is turned away from the camera.
    pub heading: f32,
    /// `true` if the camera frames the face.
    pub close_up: bool,
}

/// The turn and zoom of the preview.
#[derive(Default)]
struct ViewControls {
    turn: f32,
    close_up: bool,
}

impl ViewControls {
    fn draw(&mut self, ui: &mut egui::Ui) {
        const STEP: f32 = 30.0;
        ui.horizontal(|ui| {
            if ui.button("Turn left").clicked() {
                self.turn = (self.turn - STEP).rem_euclid(360.0);
            }
            if ui.button("Turn right").clicked() {
                self.turn = (self.turn + STEP).rem_euclid(360.0);
            }
            ui.toggle_value(&mut self.close_up, "Face view");
        });
    }
}

/// The state of the screens.
#[derive(Default)]
pub struct Pregame {
    servers: server::ServerScreen,
    login: login::LoginScreen,
    world: world::WorldScreen,
    select: select::SelectScreen,
    create: create::CreateScreen,
    /// The server that the server screen selected.
    chosen: Option<ServerTarget>,
    /// `true` if the server list replaces the login of the session server.
    browsing: bool,
}

impl Pregame {
    /// Constructs a new [`Pregame`] that lists `presets` and fills the login with `username`.
    pub fn new(presets: Vec<ServerPreset>, username: String) -> Self {
        let mut screens = Pregame::default();
        screens.servers.presets = presets;
        screens.login.username = username;
        screens
    }

    /// Replaces the presets of the server list.
    pub fn set_presets(&mut self, presets: Vec<ServerPreset>) {
        self.servers.presets = presets;
    }

    /// Returns `true` if the screen of the phase of `session` is the server list.
    pub fn shows_server_list(&self, session: &SessionSnapshot) -> bool {
        matches!(session.phase, SessionPhase::Server | SessionPhase::Login)
            && self.chosen.is_none()
            && (session.server.is_none() || self.browsing)
    }

    /// Replaces the appearance choices that the creation screen offers.
    pub fn set_appearance_options(&mut self, options: eqoxide_renderer::models::Available) {
        self.create.options = options;
    }

    /// Returns the character that the screen of the phase of `session` previews, or `None` for a
    /// screen with no preview.
    pub fn preview(&self, session: &SessionSnapshot) -> Option<PreviewSubject> {
        match session.phase {
            SessionPhase::CharacterSelect => self.select.preview(session),
            SessionPhase::CharacterCreate => self.create.preview(),
            _ => None,
        }
    }

    /// Draws the screen of the phase of `session` and returns the intents of this frame.
    pub fn draw(&mut self, ctx: &egui::Context, session: &SessionSnapshot) -> Vec<Intent> {
        use SessionPhase::*;
        let mut intents = Vec::new();
        if !matches!(session.phase, Server | Login) {
            self.login.leave();
            self.chosen = None;
            self.browsing = false;
        }
        if session.phase != CharacterCreate {
            self.create.leave();
        }
        // a new session has a new account, so the list of the old account is stale
        if matches!(session.phase, Server | Login) {
            self.select = Default::default();
        }
        match session.phase {
            Server | Login => {
                let current = session.server.as_ref().filter(|_| !self.browsing);
                match self.chosen.as_ref().or(current).cloned() {
                    Some(server) => {
                        if self.login.draw(ctx, session, &server, &mut intents) {
                            self.login.leave();
                            self.chosen = None;
                            self.browsing = true;
                        }
                    }
                    None => {
                        if let Some(preset) = self.servers.draw(ctx, session, &mut intents) {
                            if let Some(name) = preset.last_username.clone() {
                                self.login.username = name;
                            }
                            self.chosen = Some(server::target(&preset));
                        }
                    }
                }
            }
            World => self.world.draw(ctx, session, &mut intents),
            CharacterSelect => self.select.draw(ctx, session, &mut intents),
            CharacterCreate => self.create.draw(ctx, session, &mut intents),
            EnteringWorld => entering(ctx, &mut intents),
            InWorld => {}
        }
        intents
    }
}

/// Shows the window of one screen in the center, with the answer that the screen waits for and
/// the last failure below the content.
fn window(ctx: &egui::Context, title: &str, session: &SessionSnapshot, content: impl FnOnce(&mut egui::Ui)) {
    placed(ctx, title, session, egui::Align2::CENTER_CENTER, content);
}

/// Shows the window of one screen on the left, so that the preview stays visible.
fn side_window(ctx: &egui::Context, title: &str, session: &SessionSnapshot, content: impl FnOnce(&mut egui::Ui)) {
    placed(ctx, title, session, egui::Align2::LEFT_CENTER, content);
}

fn placed(
    ctx: &egui::Context,
    title: &str,
    session: &SessionSnapshot,
    align: egui::Align2,
    content: impl FnOnce(&mut egui::Ui),
) {
    let screen = ctx.screen_rect().size();
    egui::Window::new(title)
        .id(egui::Id::new(("pregame", title)))
        .collapsible(false)
        .resizable(false)
        .anchor(align, egui::Vec2::ZERO)
        .default_width(360.0)
        // the default height of an egui window cuts the content short
        .default_height(screen.y)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height((screen.y - 60.0).max(100.0)).show(ui, |ui| {
                ui.set_width(360.0_f32.min(screen.x - 40.0));
                content(ui);
                if let Some(pending) = session.pending {
                    ui.separator();
                    ui.colored_label(theme::GOLD, format!("Waiting for {}…", pending.replace('_', " ")));
                }
                if let Some(failure) = &session.last_failure {
                    ui.separator();
                    ui.colored_label(theme::CHAT_SHOUT, failure);
                }
            });
        });
}

/// Moves `index` with the arrow keys within a list of `count` rows.
fn arrows(ctx: &egui::Context, index: &mut usize, count: usize) {
    ctx.input(|input| {
        if input.key_pressed(egui::Key::ArrowDown) {
            *index += 1;
        }
        if input.key_pressed(egui::Key::ArrowUp) {
            *index = index.saturating_sub(1);
        }
    });
    *index = (*index).min(count.saturating_sub(1));
}

/// Returns `true` if `key` was pressed in this frame and no widget has a use for the press.
///
/// A held key that repeats is not a press. Escape closes an open popup, and Enter clicks a focused
/// button.
fn pressed(ctx: &egui::Context, key: egui::Key) -> bool {
    let fresh = ctx.input(|input| {
        input.events.iter().any(|event| {
            matches!(event, egui::Event::Key { key: k, pressed: true, repeat: false, .. } if *k == key)
        })
    });
    fresh
        && match key {
            egui::Key::Escape => !ctx.memory(|m| m.any_popup_open()),
            egui::Key::Enter => {
                let focused = ctx.memory(|m| m.focused());
                focused.is_none_or(|id| egui::TextEdit::load_state(ctx, id).is_some())
            }
            _ => true,
        }
}

/// Shows the button that cancels the entry into the world below the loading screen.
fn entering(ctx: &egui::Context, intents: &mut Vec<Intent>) {
    let mut cancel = pressed(ctx, egui::Key::Escape);
    egui::Area::new(egui::Id::new("pregame_entering"))
        .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -40.0])
        .show(ctx, |ui| cancel |= ui.button("Cancel").clicked());
    if cancel {
        intents.push(Intent::Submit(SessionCommand::Disconnect));
    }
}

#[cfg(test)]
mod tests;
