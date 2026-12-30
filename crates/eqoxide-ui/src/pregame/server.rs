//! The server list and the form that edits one server preset.

use super::{arrows, pressed, window, Intent};
use eqoxide_core::servers::ServerPreset;
use eqoxide_core::session::{ServerTarget, SessionSnapshot};

/// Returns the addresses of `preset`.
pub(super) fn target(preset: &ServerPreset) -> ServerTarget {
    ServerTarget {
        name: preset.name.clone(),
        login_host: preset.login_host.clone(),
        login_port: preset.login_port,
        world_port: preset.world_port,
        asset_server_url: preset.asset_server_url.clone(),
    }
}

/// The text fields of one preset.
pub(super) struct PresetForm {
    pub name: String,
    pub login_host: String,
    pub login_port: String,
    pub world_port: String,
    pub asset_server_url: String,
    last_username: Option<String>,
}

impl Default for PresetForm {
    fn default() -> Self {
        PresetForm {
            name: String::new(),
            login_host: String::new(),
            login_port: "5999".into(),
            world_port: "9000".into(),
            asset_server_url: String::new(),
            last_username: None,
        }
    }
}

impl PresetForm {
    pub fn fill(&mut self, preset: &ServerPreset) {
        *self = PresetForm {
            name: preset.name.clone(),
            login_host: preset.login_host.clone(),
            login_port: preset.login_port.to_string(),
            world_port: preset.world_port.to_string(),
            asset_server_url: preset.asset_server_url.clone(),
            last_username: preset.last_username.clone(),
        };
    }

    /// Returns the preset of the fields, or `None` if a field is empty or a port is not a port
    /// number.
    pub fn preset(&self) -> Option<ServerPreset> {
        let filled = |text: &str| Some(text.trim().to_string()).filter(|t| !t.is_empty());
        let port = |text: &str| text.trim().parse::<u16>().ok().filter(|&p| p != 0);
        Some(ServerPreset {
            name: filled(&self.name)?,
            login_host: filled(&self.login_host)?,
            login_port: port(&self.login_port)?,
            world_port: port(&self.world_port)?,
            asset_server_url: filled(&self.asset_server_url)?,
            last_username: self.last_username.clone(),
        })
    }
}

#[derive(Default)]
pub(super) struct ServerScreen {
    pub presets: Vec<ServerPreset>,
    pub form: PresetForm,
    selected: usize,
}

impl ServerScreen {
    /// Draws the screen and returns the preset that the person connects to.
    pub fn draw(
        &mut self,
        ctx: &egui::Context,
        session: &SessionSnapshot,
        intents: &mut Vec<Intent>,
    ) -> Option<ServerPreset> {
        let typing = ctx.memory(|m| m.focused()).is_some();
        let before = self.selected;
        if !typing {
            arrows(ctx, &mut self.selected, self.presets.len());
        }
        let mut moved = self.selected != before;
        let mut connect = !typing && pressed(ctx, egui::Key::Enter);
        window(ctx, "Select a server", session, |ui| {
            if self.presets.is_empty() {
                ui.label("No server is saved. Enter the addresses of a server below.");
            }
            for (i, preset) in self.presets.iter().enumerate() {
                let label = format!("{}  ({}:{})", preset.name, preset.login_host, preset.login_port);
                let row = ui.selectable_label(i == self.selected, label);
                if row.clicked() {
                    self.selected = i;
                    moved = true;
                }
                connect |= row.double_clicked();
            }
            ui.horizontal(|ui| {
                connect |= ui.add_enabled(!self.presets.is_empty(), egui::Button::new("Connect")).clicked();
                if ui.add_enabled(!self.presets.is_empty(), egui::Button::new("Remove")).clicked() {
                    if let Some(preset) = self.presets.get(self.selected) {
                        intents.push(Intent::RemovePreset(preset.name.clone()));
                    }
                }
                if ui.button("Quit").clicked() {
                    intents.push(Intent::Quit);
                }
            });
            ui.separator();
            ui.label("Add or change a server");
            egui::Grid::new("server_form").num_columns(2).show(ui, |ui| {
                for (label, field) in [
                    ("Name", &mut self.form.name),
                    ("Login host", &mut self.form.login_host),
                    ("Login port", &mut self.form.login_port),
                    ("World port", &mut self.form.world_port),
                    ("Asset server URL", &mut self.form.asset_server_url),
                ] {
                    ui.label(label);
                    ui.text_edit_singleline(field);
                    ui.end_row();
                }
            });
            let preset = self.form.preset();
            if ui.add_enabled(preset.is_some(), egui::Button::new("Save server")).clicked() {
                intents.extend(preset.map(Intent::SavePreset));
            }
        });
        self.selected = self.selected.min(self.presets.len().saturating_sub(1));
        let preset = self.presets.get(self.selected)?.clone();
        // the form edits the selected preset
        if moved {
            self.form.fill(&preset);
        }
        connect.then_some(preset)
    }
}
