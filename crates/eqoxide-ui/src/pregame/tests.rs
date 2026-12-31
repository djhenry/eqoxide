use eqoxide_renderer::models::Available;
use super::*;
use eqoxide_core::game_state::{CharacterEntry, EquipLook};
use eqoxide_core::session::{CreationCombo, CreationOptions, SessionPhase, StatAllocation, WorldEntry};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Shape};

fn preset(name: &str, last_username: Option<&str>) -> ServerPreset {
    ServerPreset {
        name: name.into(),
        login_host: format!("{name}.example.net"),
        login_port: 5999,
        world_port: 9000,
        asset_server_url: format!("http://{name}.example.net:8088"),
        last_username: last_username.map(Into::into),
    }
}

fn server() -> ServerTarget {
    ServerTarget { name: "home".into(), login_host: "home.example.net".into(), ..Default::default() }
}

fn at(phase: SessionPhase) -> SessionSnapshot {
    let server = (phase != SessionPhase::Server).then(server);
    SessionSnapshot { phase, server, ..Default::default() }
}

/// Runs one frame and returns the intents and the text on screen.
fn frame(
    ctx: &egui::Context,
    screens: &mut Pregame,
    session: &SessionSnapshot,
    keys: &[Key],
) -> (Vec<Intent>, String) {
    let events = keys
        .iter()
        .map(|&key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE })
        .collect();
    let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0)));
    let mut intents = Vec::new();
    let output = ctx.run(RawInput { events, screen_rect, ..Default::default() }, |ctx| {
        intents = screens.draw(ctx, session);
    });
    let mut text = String::new();
    for shape in &output.shapes {
        collect(&shape.shape, &mut text);
    }
    (intents, text)
}

fn collect(shape: &Shape, text: &mut String) {
    match shape {
        Shape::Text(t) => {
            text.push_str(t.galley.text());
            text.push('\n');
        }
        Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, text)),
        _ => {}
    }
}

/// Draws the screen once to lay it out, then presses `keys`.
fn press(screens: &mut Pregame, session: &SessionSnapshot, keys: &[Key]) -> Vec<Intent> {
    let ctx = egui::Context::default();
    frame(&ctx, screens, session, &[]);
    frame(&ctx, screens, session, keys).0
}

fn shown(screens: &mut Pregame, session: &SessionSnapshot) -> String {
    let ctx = egui::Context::default();
    frame(&ctx, screens, session, &[]);
    frame(&ctx, screens, session, &[]).1
}

fn filled(password: &str) -> Pregame {
    let mut screens = Pregame::new(Vec::new(), "bob".into());
    screens.login.password = password.into();
    screens
}

#[test]
fn enter_on_login_submits_the_account() {
    let intents = press(&mut filled("pw"), &at(SessionPhase::Login), &[Key::Enter]);
    assert!(
        matches!(&intents[..], [Intent::LogIn { server: s, username, password }]
            if *s == server() && username == "bob" && password.expose() == "pw"),
        "{intents:?}"
    );
}

#[test]
fn enter_without_a_password_submits_nothing() {
    assert!(press(&mut filled(""), &at(SessionPhase::Login), &[Key::Enter]).is_empty());
}

#[test]
fn a_pending_command_disables_submit() {
    let session = SessionSnapshot { pending: Some("login"), ..at(SessionPhase::Login) };
    assert!(press(&mut filled("pw"), &session, &[Key::Enter]).is_empty());
    let worlds = vec![WorldEntry { id: 7, ..Default::default() }];
    let session = SessionSnapshot { pending: Some("pick_world"), worlds, ..at(SessionPhase::World) };
    assert!(press(&mut filled(""), &session, &[Key::Enter]).is_empty());
}

#[test]
fn escape_cancels_a_pending_login() {
    let session = SessionSnapshot { pending: Some("login"), ..at(SessionPhase::Login) };
    let intents = press(&mut filled(""), &session, &[Key::Escape]);
    assert!(matches!(intents[..], [Intent::Submit(SessionCommand::Disconnect)]), "{intents:?}");
}

#[test]
fn the_password_is_cleared_after_submit_and_on_leaving_login() {
    let mut screens = filled("pw");
    press(&mut screens, &at(SessionPhase::Login), &[Key::Enter]);
    assert_eq!(screens.login.password, "");
    screens.login.password = "pw".into();
    shown(&mut screens, &at(SessionPhase::World));
    assert_eq!(screens.login.password, "");
    screens.login.password = "pw".into();
    press(&mut screens, &at(SessionPhase::Login), &[Key::Escape]);
    assert_eq!(screens.login.password, "");
}

#[test]
fn escape_on_login_returns_to_the_server_list() {
    let mut screens = Pregame::new(vec![preset("away", None)], "bob".into());
    let session = at(SessionPhase::Login);
    assert!(!shown(&mut screens, &session).contains("away"));
    assert!(press(&mut screens, &session, &[Key::Escape]).is_empty());
    assert!(shown(&mut screens, &session).contains("away"));
}

#[test]
fn the_last_account_name_of_a_preset_fills_the_login() {
    let presets = vec![preset("home", Some("ann")), preset("away", Some("sue"))];
    let mut screens = Pregame::new(presets, String::new());
    let session = at(SessionPhase::Server);
    assert!(press(&mut screens, &session, &[Key::ArrowDown, Key::Enter]).is_empty());
    assert_eq!(screens.login.username, "sue");
    screens.login.password = "pw".into();
    let intents = press(&mut screens, &session, &[Key::Enter]);
    assert!(
        matches!(&intents[..], [Intent::LogIn { server, .. }] if server.login_host == "away.example.net"),
        "{intents:?}"
    );
}

#[test]
fn arrows_and_enter_pick_a_world() {
    let worlds = vec![
        WorldEntry { id: 7, name: "Alpha".into(), ..Default::default() },
        WorldEntry { id: 9, name: "Beta".into(), status: 5, players: 3, ..Default::default() },
    ];
    let session = SessionSnapshot { worlds, ..at(SessionPhase::World) };
    let mut screens = filled("");
    let text = shown(&mut screens, &session);
    for expected in ["Alpha", "Up", "Beta", "Locked (Down)", "3"] {
        assert!(text.contains(expected), "{expected} is not in {text}");
    }
    let intents = press(&mut screens, &session, &[Key::ArrowDown, Key::Enter]);
    assert!(matches!(intents[..], [Intent::Submit(SessionCommand::PickWorld { id: 9 })]), "{intents:?}");
}

#[test]
fn the_last_failure_is_on_screen() {
    for phase in [SessionPhase::Server, SessionPhase::Login, SessionPhase::World] {
        let session = SessionSnapshot { last_failure: Some("the server said no".into()), ..at(phase) };
        let text = shown(&mut filled(""), &session);
        assert!(text.contains("the server said no"), "{phase:?}: {text}");
    }
}

#[test]
fn a_port_that_is_not_a_number_saves_no_preset() {
    let mut screens = Pregame::new(Vec::new(), String::new());
    screens.servers.form.fill(&preset("home", None));
    assert_eq!(screens.servers.form.preset(), Some(preset("home", None)));
    screens.servers.form.login_port = "x".into();
    assert_eq!(screens.servers.form.preset(), None);
}

fn character(name: &str, last_login: u32) -> CharacterEntry {
    CharacterEntry { name: name.into(), last_login, race: 1, class: 1, level: 5, zone: 202, enabled: true, ..Default::default() }
}

fn select(characters: Vec<CharacterEntry>) -> SessionSnapshot {
    SessionSnapshot { characters, max_characters: Some(8), ..at(SessionPhase::CharacterSelect) }
}

fn creation() -> SessionSnapshot {
    let allocation = StatAllocation { index: 0, base: [75; 7], default_points: [10, 10, 0, 0, 0, 0, 0] };
    let combo = |race| CreationCombo { expansion: 0, race, class: 1, deity: 208, allocation_index: 0, zone: 2 };
    let options = CreationOptions { allocations: vec![allocation], combos: vec![combo(1), combo(6), combo(2), combo(3)] };
    SessionSnapshot { options: Some(options), ..at(SessionPhase::CharacterCreate) }
}

/// Frames that run on a window of `size` points.
struct Window {
    ctx: egui::Context,
    size: egui::Vec2,
}

impl Window {
    fn new(width: f32, height: f32) -> Self {
        Window { ctx: egui::Context::default(), size: egui::vec2(width, height) }
    }

    fn run(&self, screens: &mut Pregame, session: &SessionSnapshot, events: Vec<Event>) -> (Vec<Intent>, Vec<(String, Pos2)>) {
        let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, self.size));
        let mut intents = Vec::new();
        let output = self.ctx.run(RawInput { events, screen_rect, ..Default::default() }, |ctx| {
            intents = screens.draw(ctx, session);
        });
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            places(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        (intents, texts)
    }

    /// Clicks the last text on screen that equals `label`.
    fn click(&self, screens: &mut Pregame, session: &SessionSnapshot, label: &str) -> Vec<Intent> {
        self.run(screens, session, Vec::new());
        let (_, texts) = self.run(screens, session, Vec::new());
        let at = texts.iter().rev().find(|(text, _)| text == label);
        let pos = at.unwrap_or_else(|| panic!("{label} is not in {texts:?}")).1;
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let mut intents = self.run(screens, session, vec![Event::PointerMoved(pos), button(true)]).0;
        intents.extend(self.run(screens, session, vec![button(false)]).0);
        intents
    }
}

/// Collects each text of `shape` that is inside `clip`, with the position of the text.
fn places(shape: &Shape, clip: egui::Rect, texts: &mut Vec<(String, Pos2)>) {
    match shape {
        Shape::Text(t) => {
            let center = t.galley.rect.translate(t.pos.to_vec2()).center();
            if clip.contains(center) {
                texts.push((t.galley.text().to_string(), center));
            }
        }
        Shape::Vec(shapes) => shapes.iter().for_each(|s| places(s, clip, texts)),
        _ => {}
    }
}

fn wide() -> Window {
    Window::new(1280.0, 720.0)
}

#[test]
fn the_last_played_character_is_preselected() {
    let session = select(vec![character("Brom", 10), character("Aldric", 30), character("Cedd", 20)]);
    let intents = press(&mut filled(""), &session, &[Key::Enter]);
    assert!(matches!(&intents[..], [Intent::Submit(SessionCommand::Enter { name })] if name == "Aldric"), "{intents:?}");
    let text = shown(&mut filled(""), &session);
    for expected in ["Brom", "5", "Human", "Warrior", "The Plane of Knowledge"] {
        assert!(text.contains(expected), "{expected} is not in {text}");
    }
}

#[test]
fn a_new_character_is_preselected_after_create() {
    let mut screens = filled("");
    shown(&mut screens, &select(vec![character("Aldric", 30)]));
    shown(&mut screens, &creation());
    let session = select(vec![character("Aldric", 30), character("Nyx", 0)]);
    let intents = press(&mut screens, &session, &[Key::Enter]);
    assert!(matches!(&intents[..], [Intent::Submit(SessionCommand::Enter { name })] if name == "Nyx"), "{intents:?}");
}

#[test]
fn delete_needs_the_exact_name() {
    let session = select(vec![character("Aldric", 30)]);
    let mut screens = filled("");
    let window = wide();
    assert!(window.click(&mut screens, &session, "Delete").is_empty());
    screens.select.confirm = Some("aldric".into());
    assert!(press(&mut screens, &session, &[Key::Enter]).is_empty());
    screens.select.confirm = Some("Aldric".into());
    let intents = press(&mut screens, &session, &[Key::Enter]);
    assert!(matches!(&intents[..], [Intent::Submit(SessionCommand::Delete { name })] if name == "Aldric"), "{intents:?}");
}

#[test]
fn a_full_account_disables_create() {
    let session = SessionSnapshot { max_characters: Some(1), ..select(vec![character("Aldric", 30)]) };
    assert!(wide().click(&mut filled(""), &session, "Create character").is_empty());
    assert!(shown(&mut filled(""), &session).contains("The account is full"));
}

#[test]
fn an_empty_account_offers_create() {
    let session = select(Vec::new());
    let intents = wide().click(&mut filled(""), &session, "Create character");
    assert!(matches!(intents[..], [Intent::Submit(SessionCommand::BeginCreate)]), "{intents:?}");
    assert!(press(&mut filled(""), &session, &[Key::Enter]).is_empty());
}

#[test]
fn create_submits_only_a_draft_without_problems() {
    let session = creation();
    let mut screens = filled("");
    let window = wide();
    assert!(window.click(&mut screens, &session, "Review").is_empty());
    assert!(!shown(&mut screens, &session).contains("Back to edit"));
    screens.create.draft.as_mut().unwrap().name = "Nyx".into();
    assert!(shown(&mut screens, &session).contains("name:"), "a short name is a problem");
    screens.create.draft.as_mut().unwrap().name = "Nyxia".into();
    assert!(window.click(&mut screens, &session, "Review").is_empty());
    let intents = window.click(&mut screens, &session, "Create character");
    assert!(
        matches!(&intents[..], [Intent::Submit(SessionCommand::Create { name, choices })]
            if name == "Nyxia" && choices.race == 1 && choices.str_ == 85 && choices.haircolor == 0),
        "{intents:?}"
    );
}

#[test]
fn roll_name_fills_the_name_field() {
    let mut screens = filled("");
    let stale = SessionSnapshot { rolled_name: Some("Stale".into()), ..creation() };
    let intents = wide().click(&mut screens, &stale, "Random name");
    assert!(matches!(intents[..], [Intent::Submit(SessionCommand::RollName { race: 1, gender: 0 })]), "{intents:?}");
    assert_eq!(screens.create.draft.as_ref().unwrap().name, "");
    let rolled = SessionSnapshot { rolled_name: Some("Vexa".into()), ..creation() };
    shown(&mut screens, &rolled);
    assert_eq!(screens.create.draft.as_ref().unwrap().name, "Vexa");
}

#[test]
fn preview_follows_the_selected_character_and_the_draft() {
    let mut equipment = [EquipLook::default(); 9];
    equipment[1] = EquipLook { material: 3, color: 0xFF0A_141E, ..Default::default() };
    let worn = CharacterEntry { race: 6, gender: 1, face: 2, hair_color: 4, hair_style: 1, beard: 5, beard_color: 6, eye_color1: 7, eye_color2: 8, equipment, ..character("Aldric", 30) };
    let session = select(vec![worn, character("Brom", 10)]);
    let mut screens = filled("");
    shown(&mut screens, &session);
    let subject = screens.preview(&session).unwrap();
    assert_eq!((subject.race.as_str(), subject.gender, subject.face), ("DKE", 1, 2));
    assert_eq!((subject.hair_color, subject.hair_style), (4, 1));
    assert_eq!(
        (subject.beard, subject.beard_color, subject.eye_color1, subject.eye_color2),
        (5, 6, 7, 8));
    assert_eq!((subject.equipment[1], subject.tint[1]), (3, [10, 20, 30]));
    press(&mut screens, &session, &[Key::ArrowDown]);
    assert_eq!(screens.preview(&session).unwrap().race, "HUM");

    let session = creation();
    shown(&mut screens, &session);
    screens.create.draft.as_mut().unwrap().set_race(session.options.as_ref().unwrap(), 6);
    let choices = &mut screens.create.draft.as_mut().unwrap().choices;
    (choices.beard, choices.beardcolor, choices.eyecolor1, choices.eyecolor2) = (5, 6, 7, 8);
    let subject = screens.preview(&session).unwrap();
    assert_eq!((subject.race.as_str(), subject.equipment, subject.close_up), ("DKE", [0; 9], false));
    assert_eq!(
        (subject.beard, subject.beard_color, subject.eye_color1, subject.eye_color2),
        (5, 6, 7, 8));
    wide().click(&mut screens, &session, "Face view");
    assert!(screens.preview(&session).unwrap().close_up);
    let before = screens.preview(&session).unwrap().heading;
    wide().click(&mut screens, &session, "Turn right");
    assert_ne!(screens.preview(&session).unwrap().heading, before);

    assert_eq!(screens.preview(&at(SessionPhase::Login)), None);
}

#[test]
fn face_picker_offers_only_model_variants() {
    let session = creation();
    let mut screens = filled("");
    shown(&mut screens, &session);
    assert!(!shown(&mut screens, &session).contains("Face\n"), "no picker before the model loads");
    screens.set_appearance_options(faces(vec![0, 3]));
    let text = shown(&mut screens, &session);
    assert!(text.contains("Face 1") && text.contains("Face 4") && !text.contains("Face 2"), "{text}");
    wide().click(&mut screens, &session, "Face 4");
    assert_eq!(screens.create.draft.as_ref().unwrap().choices.face, 3);
    screens.set_appearance_options(faces(vec![0, 1]));
    shown(&mut screens, &session);
    assert_eq!(screens.create.draft.as_ref().unwrap().choices.face, 0);
}

fn faces(faces: Vec<u8>) -> Available {
    Available { faces, ..Default::default() }
}

fn all_options() -> Available {
    Available { faces: vec![0, 3], hair_styles: vec![1, 2], beards: vec![2, 4], eye_colors: vec![3, 9], ..Default::default() }
}

fn chosen(screens: &Pregame) -> eqoxide_core::config::CharacterCreate {
    screens.create.draft.as_ref().unwrap().choices.clone()
}

/// Returns the screens of the creation phase with `options`, and the text of the screen.
fn creating(options: Available) -> (Pregame, String) {
    let mut screens = filled("");
    shown(&mut screens, &creation());
    screens.set_appearance_options(options);
    let text = shown(&mut screens, &creation());
    (screens, text)
}

#[test]
fn an_appearance_picker_needs_a_list_with_a_choice() {
    let (_, text) = creating(faces(vec![0]));
    for absent in ["Hair style", "Hair color", "Beard", "Beard color", "Left eye", "Right eye"] {
        assert!(!text.contains(absent), "{absent}: {text}");
    }
    // one eye color is no choice
    let (_, text) = creating(Available { eye_colors: vec![0], ..Default::default() });
    assert!(!text.contains("Left eye"), "{text}");
    let (_, text) = creating(all_options());
    for present in ["Hair 2", "Hair 3", "No hair", "Beard 3", "Beard 5", "No beard", "Left eye", "Right eye"] {
        assert!(text.contains(present), "{present}: {text}");
    }
}

#[test]
fn a_color_picker_needs_something_to_tint() {
    // the head of a male dark elf is bare skin and takes no hair color
    let mut screens = filled("");
    shown(&mut screens, &creation());
    screens.create.draft.as_mut().unwrap().set_race(creation().options.as_ref().unwrap(), 6);
    let text = shown(&mut screens, &creation());
    assert!(!text.contains("Hair color") && !text.contains("Beard color"), "{text}");
    // a human takes a color on a hair model and on a beard model only
    let (_, text) = creating(faces(vec![0, 1]));
    assert!(!text.contains("Hair color"), "{text}");
    let (_, text) = creating(Available { hair_styles: vec![0], ..Default::default() });
    assert!(text.contains("Hair color") && !text.contains("Beard color"), "{text}");
    let (_, text) = creating(Available { beards: vec![0], ..Default::default() });
    assert!(text.contains("Beard color") && !text.contains("Hair color"), "{text}");
}

#[test]
fn a_choice_outside_its_list_is_repaired() {
    let (screens, _) = creating(all_options());
    let c = chosen(&screens);
    assert_eq!((c.face, c.hairstyle, c.beard, c.eyecolor1, c.eyecolor2), (0, 1, 2, 3, 3));

    let (mut screens, _) = creating(all_options());
    let choices = &mut screens.create.draft.as_mut().unwrap().choices;
    (choices.hairstyle, choices.beard, choices.eyecolor2) = (255, 255, 9);
    shown(&mut screens, &creation());
    let c = chosen(&screens);
    assert_eq!((c.hairstyle, c.beard, c.eyecolor1, c.eyecolor2), (255, 255, 3, 9));
}

#[test]
fn the_hair_and_beard_pickers_offer_none() {
    let (mut screens, _) = creating(all_options());
    wide().click(&mut screens, &creation(), "Hair 3");
    wide().click(&mut screens, &creation(), "Beard 5");
    assert_eq!((chosen(&screens).hairstyle, chosen(&screens).beard), (2, 4));
    wide().click(&mut screens, &creation(), "No hair");
    wide().click(&mut screens, &creation(), "No beard");
    assert_eq!((chosen(&screens).hairstyle, chosen(&screens).beard), (255, 255));
}

#[test]
fn randomize_stays_inside_the_lists() {
    let (mut screens, _) = creating(all_options());
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..40 {
        wide().click(&mut screens, &creation(), "Randomize");
        screens.set_appearance_options(all_options());
        let c = chosen(&screens);
        assert!([0, 3].contains(&c.face), "{c:?}");
        assert!([1, 2, 255].contains(&c.hairstyle), "{c:?}");
        assert!([2, 4, 255].contains(&c.beard), "{c:?}");
        assert!([3, 9].contains(&c.eyecolor1) && [3, 9].contains(&c.eyecolor2), "{c:?}");
        assert!(c.haircolor < 24 && c.beardcolor < 24, "{c:?}");
        seen.insert((c.beard, c.eyecolor1, c.eyecolor2));
    }
    assert!(seen.len() > 1, "{seen:?}");
}

#[test]
fn the_created_character_has_every_chosen_value() {
    let (mut screens, _) = creating(all_options());
    let draft = screens.create.draft.as_mut().unwrap();
    draft.name = "Nyxia".into();
    let c = &mut draft.choices;
    (c.face, c.hairstyle, c.haircolor) = (3, 2, 5);
    (c.beard, c.beardcolor, c.eyecolor1, c.eyecolor2) = (4, 6, 9, 3);
    wide().click(&mut screens, &creation(), "Review");
    let intents = wide().click(&mut screens, &creation(), "Create character");
    assert!(
        matches!(&intents[..], [Intent::Submit(SessionCommand::Create { choices: c, .. })]
            if (c.face, c.hairstyle, c.haircolor) == (3, 2, 5)
                && (c.beard, c.beardcolor, c.eyecolor1, c.eyecolor2) == (4, 6, 9, 3)),
        "{intents:?}"
    );
}

/// Returns the screens of the creation phase for `race` with `details`, and the text of the screen.
fn creating_race(race: u32, details: Vec<u8>) -> (Pregame, String) {
    let mut screens = filled("");
    shown(&mut screens, &creation());
    screens.create.draft.as_mut().unwrap().set_race(creation().options.as_ref().unwrap(), race);
    let options = Available { faces: vec![0, 3], details, ..Default::default() };
    screens.set_appearance_options(options.clone());
    let text = shown(&mut screens, &creation());
    (screens, text)
}

#[test]
fn a_detail_picker_is_named_after_the_race() {
    // a barbarian has a tattoo, an erudite a hair style and a dark elf a beard
    for (race, name, none) in [(2, "Tattoo", "No tattoo"), (3, "Hair", "No hair"), (6, "Beard", "No beard")] {
        let (_, text) = creating_race(race, vec![1, 2]);
        for present in [format!("{name} 1"), format!("{name} 2"), none.to_string()] {
            assert!(text.contains(&present), "{present}: {text}");
        }
    }
    let (_, text) = creating_race(2, Vec::new());
    assert!(!text.contains("Tattoo"), "{text}");
}

#[test]
fn a_detail_is_stored_in_the_face_and_in_the_field_of_the_race() {
    for (race, name, expected) in [(2, "Tattoo", (23, 255, 255)), (3, "Hair", (23, 2, 255)), (6, "Beard", (23, 255, 2))] {
        let (mut screens, _) = creating_race(race, vec![1, 2]);
        let choices = &mut screens.create.draft.as_mut().unwrap().choices;
        (choices.face, choices.hairstyle, choices.beard) = (3, 255, 255);
        wide().click(&mut screens, &creation(), &format!("{name} 2"));
        let c = chosen(&screens);
        assert_eq!((c.face, c.hairstyle, c.beard), expected, "{name}");
        // the face picker keeps the detail
        wide().click(&mut screens, &creation(), "Face 1");
        assert_eq!(chosen(&screens).face, 20, "{name}");
    }
}

#[test]
fn a_detail_outside_the_model_is_removed() {
    let (mut screens, _) = creating_race(2, vec![1]);
    screens.create.draft.as_mut().unwrap().choices.face = 23;
    shown(&mut screens, &creation());
    assert_eq!(chosen(&screens).face, 3);
}

#[test]
fn randomize_chooses_a_listed_detail() {
    let (mut screens, _) = creating_race(3, vec![1, 2]);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..40 {
        wide().click(&mut screens, &creation(), "Randomize");
        screens.set_appearance_options(Available { faces: vec![0, 3], details: vec![1, 2], ..Default::default() });
        let c = chosen(&screens);
        let (face, detail) = (c.face % 10, c.face / 10);
        assert!([0, 3].contains(&face) && detail <= 2, "{c:?}");
        // randomize can change the race, and an erudite stores the detail in the hair style
        if c.race == 3 {
            assert_eq!(c.hairstyle, if detail == 0 { 255 } else { detail }, "{c:?}");
        }
        seen.insert(detail);
    }
    assert!(seen.len() > 1, "{seen:?}");
}

#[test]
fn a_painted_beard_offers_the_beard_color() {
    let (_, text) = creating_race(6, vec![1]);
    assert!(text.contains("Beard color"), "{text}");
    let (_, text) = creating_race(2, vec![1]);
    assert!(!text.contains("Beard color"), "{text}");
}

#[test]
fn every_screen_draws_at_640x480() {
    let many: Vec<_> = (0..8).map(|i| character(&format!("Name{i}"), i)).collect();
    let window = Window::new(640.0, 480.0);
    let scroll = vec![
        Event::PointerMoved(Pos2::new(150.0, 240.0)),
        Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -10_000.0), modifiers: Modifiers::NONE },
    ];
    for (session, button) in [(select(many), "Disconnect"), (creation(), "Review")] {
        let mut screens = filled("");
        window.run(&mut screens, &session, Vec::new());
        window.run(&mut screens, &session, scroll.clone());
        for _ in 0..30 {
            window.run(&mut screens, &session, Vec::new());
        }
        let (_, texts) = window.run(&mut screens, &session, Vec::new());
        let found = texts.iter().find(|(text, _)| text == button);
        assert!(found.is_some_and(|(_, at)| at.y < 480.0 && at.x < 640.0), "{button}: {texts:?}");
    }
}

#[test]
fn a_tall_window_shows_the_whole_creation_screen() {
    let window = Window::new(1280.0, 720.0);
    let session = creation();
    let mut screens = filled("");
    screens.set_appearance_options(Available {
        faces: (0..8).collect(),
        hair_styles: (0..4).collect(),
        beards: (0..6).collect(),
        eye_colors: (0..21).collect(),
        ..Default::default()
    });
    let mut texts = Vec::new();
    for _ in 0..5 {
        texts = window.run(&mut screens, &session, Vec::new()).1;
    }
    let found = texts.iter().find(|(text, _)| text == "Review");
    assert!(found.is_some_and(|(_, at)| at.y < 720.0), "{texts:?}");
}

fn key(key: Key) -> Event {
    Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }
}

#[test]
fn a_held_enter_does_not_act_on_the_next_screen() {
    let worlds = vec![WorldEntry { id: 7, ..Default::default() }];
    let session = SessionSnapshot { worlds, ..at(SessionPhase::World) };
    let window = wide();
    let mut screens = filled("pw");
    window.run(&mut screens, &at(SessionPhase::Login), Vec::new());
    window.run(&mut screens, &at(SessionPhase::Login), vec![key(Key::Enter)]);
    // no release arrives, so egui marks the second event as a repeat
    assert!(window.run(&mut screens, &session, vec![key(Key::Enter)]).0.is_empty());
}

#[test]
fn enter_on_a_focused_button_presses_only_that_button() {
    let session = select(vec![character("Aldric", 30)]);
    let mut delete_reached = false;
    for tabs in 1..=12 {
        let window = wide();
        let mut screens = filled("");
        window.run(&mut screens, &session, Vec::new());
        for _ in 0..tabs {
            window.run(&mut screens, &session, vec![key(Key::Tab)]);
            let mut release = key(Key::Tab);
            if let Event::Key { pressed, .. } = &mut release {
                *pressed = false;
            }
            window.run(&mut screens, &session, vec![release]);
        }
        let intents = window.run(&mut screens, &session, vec![key(Key::Enter)]).0;
        assert!(intents.len() <= 1, "{tabs} tabs: {intents:?}");
        if screens.select.confirm.is_some() {
            delete_reached = true;
            assert!(intents.is_empty(), "Delete must not enter the world: {intents:?}");
        }
    }
    assert!(delete_reached);
}

#[test]
fn escape_that_closes_a_drop_down_keeps_the_creation_screen() {
    let session = creation();
    let window = wide();
    let mut screens = filled("");
    assert!(window.click(&mut screens, &session, "Human").is_empty());
    let intents = window.run(&mut screens, &session, vec![key(Key::Escape)]).0;
    assert!(intents.is_empty(), "{intents:?}");
}

#[test]
fn entering_the_world_can_be_cancelled() {
    let session = SessionSnapshot { pending: Some("enter"), ..at(SessionPhase::EnteringWorld) };
    let intents = wide().click(&mut filled(""), &session, "Cancel");
    assert!(matches!(intents[..], [Intent::Submit(SessionCommand::Disconnect)]), "{intents:?}");
    let intents = press(&mut filled(""), &session, &[Key::Escape]);
    assert!(matches!(intents[..], [Intent::Submit(SessionCommand::Disconnect)]), "{intents:?}");
}
