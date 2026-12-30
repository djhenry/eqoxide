//! The list of world servers.

use super::{arrows, pressed, window, Intent};
use eqoxide_core::session::{SessionCommand, SessionSnapshot};

/// Returns the label of the status flags that the login server sends.
fn status(flags: i32) -> &'static str {
    match (flags & 1 != 0, flags & 4 != 0) {
        (false, false) => "Up",
        (true, false) => "Down",
        (false, true) => "Locked",
        (true, true) => "Locked (Down)",
    }
}

#[derive(Default)]
pub(super) struct WorldScreen {
    selected: usize,
}

impl WorldScreen {
    pub fn draw(&mut self, ctx: &egui::Context, session: &SessionSnapshot, intents: &mut Vec<Intent>) {
        let idle = session.pending.is_none();
        arrows(ctx, &mut self.selected, session.worlds.len());
        let mut enter = pressed(ctx, egui::Key::Enter);
        let mut back = pressed(ctx, egui::Key::Escape);
        window(ctx, "Select a world", session, |ui| {
            if session.worlds.is_empty() {
                ui.label("The login server lists no world.");
            }
            egui::Grid::new("worlds").num_columns(3).striped(true).show(ui, |ui| {
                for heading in ["World", "Status", "Players"] {
                    ui.strong(heading);
                }
                ui.end_row();
                for (i, world) in session.worlds.iter().enumerate() {
                    let row = ui.selectable_label(i == self.selected, &world.name);
                    if row.clicked() {
                        self.selected = i;
                    }
                    enter |= row.double_clicked();
                    ui.label(status(world.status));
                    ui.label(world.players.to_string());
                    ui.end_row();
                }
            });
            ui.horizontal(|ui| {
                let ready = idle && !session.worlds.is_empty();
                enter |= ui.add_enabled(ready, egui::Button::new("Enter world server")).clicked();
                back |= ui.button("Disconnect").clicked();
                if ui.button("Quit").clicked() {
                    intents.push(Intent::Quit);
                }
            });
        });
        if back {
            intents.push(Intent::Submit(SessionCommand::Disconnect));
        } else if enter && idle {
            if let Some(world) = session.worlds.get(self.selected) {
                intents.push(Intent::Submit(SessionCommand::PickWorld { id: world.id }));
            }
        }
    }
}
