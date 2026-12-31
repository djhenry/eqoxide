//! The list of the characters on the account.

use super::{arrows, pressed, side_window, Intent, PreviewSubject, ViewControls};
use eqoxide_core::game_state::CharacterEntry;
use eqoxide_core::race_class::{class_name, eq_race_to_code, race_name};
use eqoxide_core::session::{SessionCommand, SessionSnapshot};
use eqoxide_core::zone_names::zone_name;

#[derive(Default)]
pub(super) struct SelectScreen {
    /// The name of the selected character.
    selected: Option<String>,
    /// The names of the last list, or `None` before the first list.
    known: Option<Vec<String>>,
    /// The typed name of the delete dialog, or `None` while the dialog is closed.
    pub(super) confirm: Option<String>,
    view: ViewControls,
}

impl SelectScreen {
    /// Selects a new character of `characters`, or else the character that was played last.
    fn follow(&mut self, characters: &[CharacterEntry]) {
        let new = self.known.as_ref().and_then(|known| {
            characters.iter().find(|c| !known.contains(&c.name)).map(|c| c.name.clone())
        });
        if new.is_some() {
            self.selected = new;
        }
        if self.chosen(characters).is_none() {
            let last = characters.iter().rev().max_by_key(|c| c.last_login);
            self.selected = last.map(|c| c.name.clone());
            self.confirm = None;
        }
        self.known = Some(characters.iter().map(|c| c.name.clone()).collect());
    }

    fn chosen<'a>(&self, characters: &'a [CharacterEntry]) -> Option<&'a CharacterEntry> {
        characters.iter().find(|c| Some(&c.name) == self.selected.as_ref())
    }

    pub fn preview(&self, session: &SessionSnapshot) -> Option<PreviewSubject> {
        let c = self.chosen(&session.characters)?;
        Some(PreviewSubject {
            race: eq_race_to_code(c.race).to_string(),
            gender: c.gender,
            face: c.face,
            hair_color: c.hair_color,
            hair_style: c.hair_style,
            beard: c.beard,
            beard_color: c.beard_color,
            eye_color1: c.eye_color1,
            eye_color2: c.eye_color2,
            equipment: c.equipment.map(|look| look.material),
            tint: c.equipment.map(|look| {
                let [_, r, g, b] = look.color.to_be_bytes();
                [r, g, b]
            }),
            heading: self.view.turn,
            close_up: self.view.close_up,
        })
    }

    pub fn draw(&mut self, ctx: &egui::Context, session: &SessionSnapshot, intents: &mut Vec<Intent>) {
        self.follow(&session.characters);
        let characters = &session.characters;
        let idle = session.pending.is_none();
        let full = session.max_characters.is_some_and(|max| characters.len() >= max as usize);
        let confirming = self.confirm.is_some();
        if !confirming {
            let mut index = characters.iter().position(|c| Some(&c.name) == self.selected.as_ref()).unwrap_or(0);
            arrows(ctx, &mut index, characters.len());
            self.selected = characters.get(index).map(|c| c.name.clone());
        }
        let mut enter = pressed(ctx, egui::Key::Enter);
        let escape = pressed(ctx, egui::Key::Escape);
        let (mut create, mut delete, mut keep, mut disconnect) = (false, false, escape, false);
        side_window(ctx, "Select a character", session, |ui| {
            if characters.is_empty() {
                ui.label("The account has no characters.");
            }
            for c in characters {
                let selected = Some(&c.name) == self.selected.as_ref();
                let race = race_name(c.race).unwrap_or("Unknown race");
                let row = ui.selectable_label(selected, &c.name);
                ui.weak(format!("{} {race} {}", c.level, class_name(c.class.into())));
                ui.weak(zone_name(c.zone).unwrap_or("Unknown zone"));
                if row.clicked() {
                    self.selected = Some(c.name.clone());
                    self.confirm = None;
                }
                enter |= row.double_clicked();
            }
            ui.separator();
            if let Some(typed) = &mut self.confirm {
                let name = self.selected.clone().unwrap_or_default();
                ui.label(format!("Type {name} to delete the character."));
                ui.text_edit_singleline(typed);
                ui.horizontal(|ui| {
                    let exact = idle && *typed == name;
                    delete = ui.add_enabled(exact, egui::Button::new("Delete forever")).clicked();
                    keep |= ui.button("Keep").clicked();
                });
            } else {
                self.view.draw(ui);
                ui.horizontal(|ui| {
                    let ready = idle && self.chosen(characters).is_some_and(|c| c.enabled);
                    enter |= ui.add_enabled(ready, egui::Button::new("Enter World")).clicked();
                    create = ui.add_enabled(idle && !full, egui::Button::new("Create character")).clicked();
                    let any = idle && !characters.is_empty();
                    if ui.add_enabled(any, egui::Button::new("Delete")).clicked() {
                        self.confirm = Some(String::new());
                    }
                });
                if full {
                    ui.label("The account is full.");
                }
                ui.horizontal(|ui| {
                    disconnect = ui.button("Disconnect").clicked();
                    if ui.button("Quit").clicked() {
                        intents.push(Intent::Quit);
                    }
                });
            }
        });
        let chosen = self.chosen(characters);
        if confirming {
            let exact = chosen.is_some_and(|c| self.confirm.as_deref() == Some(c.name.as_str()));
            if keep {
                self.confirm = None;
            } else if (delete || enter) && exact && idle {
                let name = self.confirm.take().unwrap_or_default();
                intents.push(Intent::Submit(SessionCommand::Delete { name }));
            }
        } else if disconnect || escape {
            intents.push(Intent::Submit(SessionCommand::Disconnect));
        } else if create {
            intents.push(Intent::Submit(SessionCommand::BeginCreate));
        } else if enter && idle {
            if let Some(c) = chosen.filter(|c| c.enabled) {
                intents.push(Intent::Submit(SessionCommand::Enter { name: c.name.clone() }));
            }
        }
    }
}
