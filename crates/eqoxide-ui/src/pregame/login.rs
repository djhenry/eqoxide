//! The account name and password of one server.

use super::{pressed, window, Intent};
use eqoxide_core::session::{Secret, ServerTarget, SessionCommand, SessionSnapshot};

#[derive(Default)]
pub(super) struct LoginScreen {
    pub username: String,
    pub password: String,
    /// `true` once the screen has put the cursor in the first empty field.
    focused: bool,
}

impl LoginScreen {
    /// Clears the password of a screen that is no longer shown.
    pub fn leave(&mut self) {
        self.password.clear();
        self.focused = false;
    }

    /// Draws the screen and returns `true` if the person goes back to the server list.
    pub fn draw(
        &mut self,
        ctx: &egui::Context,
        session: &SessionSnapshot,
        server: &ServerTarget,
        intents: &mut Vec<Intent>,
    ) -> bool {
        let idle = session.pending.is_none();
        let mut submit = pressed(ctx, egui::Key::Enter);
        let mut back = pressed(ctx, egui::Key::Escape);
        window(ctx, "Log in", session, |ui| {
            ui.label(format!("{}  ({}:{})", server.name, server.login_host, server.login_port));
            let (mut name, mut password) = (None, None);
            egui::Grid::new("login_form").num_columns(2).show(ui, |ui| {
                ui.label("Account");
                name = Some(ui.text_edit_singleline(&mut self.username));
                ui.end_row();
                ui.label("Password");
                password = Some(ui.add(egui::TextEdit::singleline(&mut self.password).password(true)));
                ui.end_row();
            });
            if !self.focused {
                self.focused = true;
                let empty = if self.username.is_empty() { name } else { password };
                if let Some(field) = empty {
                    field.request_focus();
                }
            }
            ui.horizontal(|ui| {
                let ready = idle && !self.username.is_empty() && !self.password.is_empty();
                submit |= ui.add_enabled(ready, egui::Button::new("Log in")).clicked();
                back |= ui.button(if idle { "Back" } else { "Cancel" }).clicked();
                if ui.button("Quit").clicked() {
                    intents.push(Intent::Quit);
                }
            });
        });
        if back && !idle {
            intents.push(Intent::Submit(SessionCommand::Disconnect));
            return false;
        }
        if submit && idle && !self.username.is_empty() && !self.password.is_empty() {
            intents.push(Intent::LogIn {
                server: server.clone(),
                username: self.username.clone(),
                password: Secret::new(std::mem::take(&mut self.password)),
            });
        }
        back
    }
}
