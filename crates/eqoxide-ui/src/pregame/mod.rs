//! The screens that a person uses before the character is in the world.
//!
//! The screens read a [`SessionSnapshot`] and return [`Intent`] values. The caller performs each
//! intent.

mod login;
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

/// The state of the screens.
#[derive(Default)]
pub struct Pregame {
    servers: server::ServerScreen,
    login: login::LoginScreen,
    world: world::WorldScreen,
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

    /// Draws the screen of the phase of `session` and returns the intents of this frame.
    pub fn draw(&mut self, ctx: &egui::Context, session: &SessionSnapshot) -> Vec<Intent> {
        use SessionPhase::*;
        let mut intents = Vec::new();
        if !matches!(session.phase, Server | Login) {
            self.login.leave();
            self.chosen = None;
            self.browsing = false;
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
            CharacterSelect | CharacterCreate | EnteringWorld | InWorld => {}
        }
        intents
    }
}

/// Shows the centered window of one screen, with the answer that the screen waits for and the
/// last failure below the content.
fn window(ctx: &egui::Context, title: &str, session: &SessionSnapshot, content: impl FnOnce(&mut egui::Ui)) {
    let screen = ctx.screen_rect().size();
    egui::Window::new(title)
        .id(egui::Id::new(("pregame", title)))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .default_width(360.0)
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

fn pressed(ctx: &egui::Context, key: egui::Key) -> bool {
    ctx.input(|input| input.key_pressed(key))
}

#[cfg(test)]
mod tests;
