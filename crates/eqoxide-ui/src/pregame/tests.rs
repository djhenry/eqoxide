use super::*;
use eqoxide_core::session::{SessionPhase, WorldEntry};
use egui::{Event, Key, Modifiers, RawInput, Shape};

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
