//! The screen that builds a new character.

use super::{pressed, side_window, Intent, PreviewSubject, ViewControls};
use eqoxide_core::creation::{self, Draft};
use eqoxide_core::race_class::{class_name, deity_name, eq_race_to_code, race_name};
use eqoxide_core::session::{CreationOptions, SessionCommand, SessionSnapshot};
use eqoxide_core::zone_names::zone_name;
use eqoxide_renderer::head::{hair_tint, hair_tint_applies};

/// The number of hair colors that the client tints.
const HAIR_COLORS: u32 = 24;

#[derive(Default)]
pub(super) struct CreateScreen {
    pub(super) draft: Option<Draft>,
    /// The server name that the screen read last.
    rolled: Option<String>,
    review: bool,
    view: ViewControls,
    /// The faces that the model of the draft contains, empty before the model loads.
    pub(super) faces: Vec<u8>,
}

impl CreateScreen {
    /// Drops the draft.
    pub fn leave(&mut self) {
        self.draft = None;
        self.review = false;
        self.view = ViewControls::default();
        self.faces.clear();
    }

    pub fn preview(&self) -> Option<PreviewSubject> {
        let c = &self.draft.as_ref()?.choices;
        Some(PreviewSubject {
            race: eq_race_to_code(c.race).to_string(),
            gender: c.gender as u8,
            face: c.face as u8,
            hair_color: c.haircolor as u8,
            hair_style: c.hairstyle as u8,
            beard: c.beard as u8,
            beard_color: c.beardcolor as u8,
            eye_color1: c.eyecolor1 as u8,
            eye_color2: c.eyecolor2 as u8,
            equipment: [0; 9],
            tint: [[0; 3]; 9],
            heading: self.view.turn,
            close_up: self.view.close_up,
        })
    }

    pub fn draw(&mut self, ctx: &egui::Context, session: &SessionSnapshot, intents: &mut Vec<Intent>) {
        let Some(options) = &session.options else {
            return self.draw_loading(ctx, session, intents);
        };
        if self.draft.is_none() {
            self.draft = Draft::new(options);
            self.rolled = session.rolled_name.clone();
        }
        let Some(draft) = &mut self.draft else {
            return self.draw_loading(ctx, session, intents);
        };
        if session.rolled_name != self.rolled {
            self.rolled = session.rolled_name.clone();
            if let Some(name) = &self.rolled {
                draft.name = name.clone();
            }
        }
        repair_appearance(draft, &self.faces);

        let idle = session.pending.is_none();
        let escape = pressed(ctx, egui::Key::Escape);
        let (mut roll_name, mut cancel, mut submit) = (false, false, false);
        let mut review = self.review;
        side_window(ctx, "Create a character", session, |ui| {
            if review {
                summary(ui, draft, options);
                ui.horizontal(|ui| {
                    submit = ui.add_enabled(idle, egui::Button::new("Create character")).clicked();
                    if ui.button("Back to edit").clicked() {
                        review = false;
                    }
                });
                return;
            }
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.add(egui::TextEdit::singleline(&mut draft.name).desired_width(140.0));
                roll_name = ui.add_enabled(idle, egui::Button::new("Random name")).clicked();
            });
            combination(ui, draft, options);
            appearance(ui, draft, &self.faces);
            self.view.draw(ui);
            stat_rows(ui, draft, options);
            let mut tutorial = draft.choices.tutorial != 0;
            ui.checkbox(&mut tutorial, "Start in the tutorial");
            draft.choices.tutorial = tutorial.into();
            let problem = draft.problem(options);
            if let Some(problem) = &problem {
                ui.colored_label(crate::theme::CHAT_SHOUT, problem);
            }
            ui.horizontal(|ui| {
                if ui.button("Randomize").clicked() {
                    randomize(draft, options, &self.faces);
                }
                if ui.add_enabled(problem.is_none(), egui::Button::new("Review")).clicked() {
                    review = true;
                }
                cancel = ui.button("Cancel").clicked();
            });
        });
        if escape && self.review {
            review = false;
        } else if escape {
            cancel = true;
        }
        self.review = review;
        if cancel {
            intents.push(Intent::Submit(SessionCommand::CancelCreate));
        } else if roll_name {
            let c = &draft.choices;
            intents.push(Intent::Submit(SessionCommand::RollName { race: c.race, gender: c.gender }));
        } else if submit && draft.problem(options).is_none() {
            let (name, choices) = (draft.name.clone(), draft.choices.clone());
            intents.push(Intent::Submit(SessionCommand::Create { name, choices }));
        }
    }

    fn draw_loading(&mut self, ctx: &egui::Context, session: &SessionSnapshot, intents: &mut Vec<Intent>) {
        let mut cancel = pressed(ctx, egui::Key::Escape);
        side_window(ctx, "Create a character", session, |ui| {
            ui.label("The server has sent no character creation options.");
            cancel |= ui.button("Cancel").clicked();
        });
        if cancel {
            intents.push(Intent::Submit(SessionCommand::CancelCreate));
        }
    }
}

/// Replaces the face and hair color that the model of `draft` cannot show.
fn repair_appearance(draft: &mut Draft, faces: &[u8]) {
    let c = &mut draft.choices;
    if let Some(&first) = faces.first() {
        if !faces.iter().any(|&f| u32::from(f) == c.face) {
            c.face = first.into();
        }
    }
    if !hair_tint_applies(eq_race_to_code(c.race), c.gender as u8) {
        c.haircolor = 0;
    }
}

fn randomize(draft: &mut Draft, options: &CreationOptions, faces: &[u8]) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let seed = now.map_or(0, |d| d.as_nanos() as u64);
    draft.randomize(options, seed);
    // the faces belong to the model before the race changed, and `repair_appearance` corrects
    // a face that the new model lacks
    if let Some(&face) = faces.get(seed as usize % faces.len().max(1)) {
        draft.choices.face = face.into();
    }
    draft.choices.haircolor = (seed % u64::from(HAIR_COLORS)) as u32;
}

/// Shows one drop-down of `values` and returns the value that a click selects.
fn pick(ui: &mut egui::Ui, label: &str, current: u32, values: &[u32], name: impl Fn(u32) -> String) -> Option<u32> {
    let mut selected = None;
    ui.horizontal(|ui| {
        ui.label(label);
        egui::ComboBox::from_id_salt(label).selected_text(name(current)).show_ui(ui, |ui| {
            for &value in values {
                if ui.selectable_label(value == current, name(value)).clicked() {
                    selected = Some(value);
                }
            }
        });
    });
    selected
}

fn race(id: u32) -> String {
    race_name(id).map_or_else(|| format!("Race {id}"), Into::into)
}

fn deity(id: u32) -> String {
    deity_name(id).map_or_else(|| format!("Deity {id}"), Into::into)
}

fn city(id: u32) -> String {
    let name = u16::try_from(id).ok().and_then(zone_name);
    name.map_or_else(|| format!("Zone {id}"), Into::into)
}

fn class(id: u32) -> String {
    class_name(id).into()
}

fn gender(id: u32) -> &'static str {
    ["Male", "Female"][(id as usize).min(1)]
}

/// Shows the race, class, gender, deity and city pickers.
fn combination(ui: &mut egui::Ui, draft: &mut Draft, options: &CreationOptions) {
    let c = draft.choices.clone();
    if let Some(value) = pick(ui, "Race", c.race, &creation::races(options), race) {
        draft.set_race(options, value);
    }
    if let Some(value) = pick(ui, "Class", c.class, &creation::classes(options, c.race), class) {
        draft.set_class(options, value);
    }
    ui.horizontal(|ui| {
        for value in 0..2 {
            if ui.selectable_label(c.gender == value, gender(value)).clicked() {
                draft.set_gender(value);
            }
        }
    });
    if let Some(value) = pick(ui, "Deity", c.deity, &creation::deities(options, c.race, c.class), deity) {
        draft.set_deity(options, value);
    }
    let cities = creation::cities(options, c.race, c.class, c.deity);
    if let Some(value) = pick(ui, "Home city", c.start_zone, &cities, city) {
        draft.set_city(options, value);
    }
}

/// Shows the face and hair color pickers for the values that change the preview.
fn appearance(ui: &mut egui::Ui, draft: &mut Draft, faces: &[u8]) {
    let c = &mut draft.choices;
    if faces.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.label("Face");
            for &face in faces {
                let label = format!("Face {}", u32::from(face) + 1);
                if ui.selectable_label(c.face == u32::from(face), label).clicked() {
                    c.face = face.into();
                }
            }
        });
    }
    if hair_tint_applies(eq_race_to_code(c.race), c.gender as u8) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Hair color");
            for color in 0..HAIR_COLORS {
                let [r, g, b] = hair_tint(color as u8);
                let swatch = egui::Button::new("  ")
                    .fill(egui::Color32::from_rgb(r, g, b))
                    .selected(c.haircolor == color);
                if ui.add(swatch).clicked() {
                    c.haircolor = color;
                }
            }
        });
    }
}

const STAT_NAMES: [&str; creation::STATS] = ["STR", "STA", "AGI", "DEX", "WIS", "INT", "CHA"];

fn stat_rows(ui: &mut egui::Ui, draft: &mut Draft, options: &CreationOptions) {
    ui.separator();
    ui.label(format!("Points left: {}", draft.points_left(options)));
    egui::Grid::new("stats").num_columns(4).show(ui, |ui| {
        for (i, name) in STAT_NAMES.iter().enumerate() {
            ui.label(*name);
            if ui.small_button("−").clicked() {
                draft.adjust_stat(options, i, -5);
            }
            ui.label(creation::stats(&draft.choices)[i].to_string());
            if ui.small_button("+").clicked() {
                draft.adjust_stat(options, i, 5);
            }
            ui.end_row();
        }
    });
    if ui.button("Suggested stats").clicked() {
        draft.suggest_stats(options);
    }
}

/// Shows every choice of `draft`.
fn summary(ui: &mut egui::Ui, draft: &Draft, options: &CreationOptions) {
    let c = &draft.choices;
    ui.heading(&draft.name);
    ui.label(format!("{} {} {}", gender(c.gender), race(c.race), class(c.class)));
    ui.label(format!("Deity: {}", deity(c.deity)));
    ui.label(format!("Home city: {}", city(c.start_zone)));
    if c.tutorial != 0 {
        ui.label("Starts in the tutorial.");
    }
    egui::Grid::new("summary stats").num_columns(2).show(ui, |ui| {
        for (name, value) in STAT_NAMES.iter().zip(creation::stats(c)) {
            ui.label(*name);
            ui.label(value.to_string());
            ui.end_row();
        }
    });
    if draft.points_left(options) > 0 {
        ui.label(format!("Points left: {}", draft.points_left(options)));
    }
}
