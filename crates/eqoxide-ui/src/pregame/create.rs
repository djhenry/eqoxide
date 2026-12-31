//! The screen that builds a new character.

use super::{pressed, side_window, Intent, PreviewSubject, ViewControls};
use eqoxide_core::config::CharacterCreate;
use eqoxide_core::creation::{self, Draft};
use eqoxide_core::race_class::{class_name, deity_name, eq_race_to_code, race_name};
use eqoxide_core::session::{CreationOptions, SessionCommand, SessionSnapshot};
use eqoxide_core::zone_names::zone_name;
use eqoxide_renderer::head::{hair_tint, hair_tint_applies};
use eqoxide_renderer::models::Available;

/// The hair or beard style that draws no model.
const NO_STYLE: u32 = 255;

/// The number of hair and beard colors that the client tints.
const HAIR_COLORS: u32 = 24;

#[derive(Default)]
pub(super) struct CreateScreen {
    pub(super) draft: Option<Draft>,
    /// The server name that the screen read last.
    rolled: Option<String>,
    review: bool,
    view: ViewControls,
    /// The appearance choices that the model of the draft contains, empty before the model loads.
    pub(super) options: Available,
}

impl CreateScreen {
    /// Drops the draft.
    pub fn leave(&mut self) {
        self.draft = None;
        self.review = false;
        self.view = ViewControls::default();
        self.options = Available::default();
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
        repair_appearance(draft, &self.options);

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
            appearance(ui, draft, &self.options);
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
                    randomize(draft, options, &self.options);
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

/// The colors that the pickers of one draft offer.
struct Tinted {
    hair: bool,
    beard: bool,
}

/// Returns the colors that change the model of `choices` with `available`.
fn tinted(choices: &CharacterCreate, available: &Available) -> Tinted {
    let race = eq_race_to_code(choices.race);
    // Vah Shir hair and beard models take no color
    let models = race != "VAH";
    Tinted {
        hair: hair_tint_applies(race, choices.gender as u8) || models && !available.hair_styles.is_empty(),
        beard: models && !available.beards.is_empty(),
    }
}

/// Replaces each appearance choice that the model of `draft` cannot show.
///
/// An empty list of `available` leaves the choice as is.
fn repair_appearance(draft: &mut Draft, available: &Available) {
    let c = &mut draft.choices;
    let repair = |value: &mut u32, list: &[u8], none: Option<u32>| {
        let listed = Some(*value) == none || list.iter().any(|&v| u32::from(v) == *value);
        if let Some(&first) = list.first().filter(|_| !listed) {
            *value = first.into();
        }
    };
    repair(&mut c.face, &available.faces, None);
    repair(&mut c.hairstyle, &available.hair_styles, Some(NO_STYLE));
    repair(&mut c.beard, &available.beards, Some(NO_STYLE));
    repair(&mut c.eyecolor1, &available.eye_colors, None);
    repair(&mut c.eyecolor2, &available.eye_colors, None);
    let tinted = tinted(c, available);
    if !tinted.hair {
        c.haircolor = 0;
    }
    if !tinted.beard {
        c.beardcolor = 0;
    }
}

fn randomize(draft: &mut Draft, options: &CreationOptions, available: &Available) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let mut seed = now.map_or(0, |d| d.as_nanos() as u64);
    draft.randomize(options, seed);
    let mut next = move || {
        seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        (seed >> 33) as usize
    };
    // the lists belong to the model before the race changed, and `repair_appearance` corrects
    // a choice that the new model lacks
    let mut choose = |value: &mut u32, list: &[u8], none: Option<u32>| {
        let count = list.len() + usize::from(none.is_some());
        if !list.is_empty() {
            *value = list.get(next() % count).map_or(none.unwrap_or_default(), |&v| v.into());
        }
    };
    let c = &mut draft.choices;
    choose(&mut c.face, &available.faces, None);
    choose(&mut c.hairstyle, &available.hair_styles, Some(NO_STYLE));
    choose(&mut c.beard, &available.beards, Some(NO_STYLE));
    choose(&mut c.eyecolor1, &available.eye_colors, None);
    choose(&mut c.eyecolor2, &available.eye_colors, None);
    c.haircolor = next() as u32 % HAIR_COLORS;
    c.beardcolor = next() as u32 % HAIR_COLORS;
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

/// Shows one row of values that a click selects.
fn row(ui: &mut egui::Ui, label: &str, current: &mut u32, values: &[u8], none: &str, name: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        if !none.is_empty() && ui.selectable_label(*current == NO_STYLE, none).clicked() {
            *current = NO_STYLE;
        }
        for &value in values {
            let text = format!("{name} {}", u32::from(value) + 1);
            if ui.selectable_label(*current == u32::from(value), text).clicked() {
                *current = value.into();
            }
        }
    });
}

/// Shows one row of color swatches that a click selects.
fn swatches(ui: &mut egui::Ui, label: &str, current: &mut u32) {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        for color in 0..HAIR_COLORS {
            let [r, g, b] = hair_tint(color as u8);
            let swatch = egui::Button::new("  ")
                .fill(egui::Color32::from_rgb(r, g, b))
                .selected(*current == color);
            if ui.add(swatch).clicked() {
                *current = color;
            }
        }
    });
}

/// Shows the appearance pickers for the values that change the preview.
fn appearance(ui: &mut egui::Ui, draft: &mut Draft, available: &Available) {
    let tinted = tinted(&draft.choices, available);
    let c = &mut draft.choices;
    if available.faces.len() > 1 {
        row(ui, "Face", &mut c.face, &available.faces, "", "Face");
    }
    if !available.hair_styles.is_empty() {
        row(ui, "Hair style", &mut c.hairstyle, &available.hair_styles, "No hair", "Hair");
    }
    if tinted.hair {
        swatches(ui, "Hair color", &mut c.haircolor);
    }
    if !available.beards.is_empty() {
        row(ui, "Beard", &mut c.beard, &available.beards, "No beard", "Beard");
    }
    if tinted.beard {
        swatches(ui, "Beard color", &mut c.beardcolor);
    }
    if available.eye_colors.len() > 1 {
        let colors: Vec<u32> = available.eye_colors.iter().map(|&v| v.into()).collect();
        let name = |color: u32| format!("Color {}", color + 1);
        if let Some(value) = pick(ui, "Left eye", c.eyecolor1, &colors, name) {
            c.eyecolor1 = value;
        }
        if let Some(value) = pick(ui, "Right eye", c.eyecolor2, &colors, name) {
            c.eyecolor2 = value;
        }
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
