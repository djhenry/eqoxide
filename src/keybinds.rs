//! Rebindable movement keys (#1239). The bindings are stored per character as `KeyCode` names by the
//! UI layout; this module turns those names into the key codes the input handler compares against.

use winit::keyboard::KeyCode;

/// Keys a movement action may be bound to.
const BINDABLE_KEYS: &[(&str, KeyCode)] = &[
    ("KeyA", KeyCode::KeyA),
    ("KeyB", KeyCode::KeyB),
    ("KeyC", KeyCode::KeyC),
    ("KeyD", KeyCode::KeyD),
    ("KeyE", KeyCode::KeyE),
    ("KeyF", KeyCode::KeyF),
    ("KeyG", KeyCode::KeyG),
    ("KeyH", KeyCode::KeyH),
    ("KeyI", KeyCode::KeyI),
    ("KeyJ", KeyCode::KeyJ),
    ("KeyK", KeyCode::KeyK),
    ("KeyL", KeyCode::KeyL),
    ("KeyM", KeyCode::KeyM),
    ("KeyN", KeyCode::KeyN),
    ("KeyO", KeyCode::KeyO),
    ("KeyP", KeyCode::KeyP),
    ("KeyQ", KeyCode::KeyQ),
    ("KeyR", KeyCode::KeyR),
    ("KeyS", KeyCode::KeyS),
    ("KeyT", KeyCode::KeyT),
    ("KeyU", KeyCode::KeyU),
    ("KeyV", KeyCode::KeyV),
    ("KeyW", KeyCode::KeyW),
    ("KeyX", KeyCode::KeyX),
    ("KeyY", KeyCode::KeyY),
    ("KeyZ", KeyCode::KeyZ),
    ("Digit0", KeyCode::Digit0),
    ("Digit1", KeyCode::Digit1),
    ("Digit2", KeyCode::Digit2),
    ("Digit3", KeyCode::Digit3),
    ("Digit4", KeyCode::Digit4),
    ("Digit5", KeyCode::Digit5),
    ("Digit6", KeyCode::Digit6),
    ("Digit7", KeyCode::Digit7),
    ("Digit8", KeyCode::Digit8),
    ("Digit9", KeyCode::Digit9),
    ("ArrowUp", KeyCode::ArrowUp),
    ("ArrowDown", KeyCode::ArrowDown),
    ("ArrowLeft", KeyCode::ArrowLeft),
    ("ArrowRight", KeyCode::ArrowRight),
    ("Space", KeyCode::Space),
    ("Tab", KeyCode::Tab),
];

/// The key code for a stored key name, if it is one a movement action may use.
pub fn keycode(name: &str) -> Option<KeyCode> {
    BINDABLE_KEYS.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// The stored name for a pressed key, if a movement action may be bound to it.
pub fn bindable_name(code: KeyCode) -> Option<&'static str> {
    BINDABLE_KEYS.iter().find(|(_, c)| *c == code).map(|(n, _)| *n)
}

/// The movement keys in force this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveKeys {
    pub forward: KeyCode,
    pub back: KeyCode,
    pub left: KeyCode,
    pub right: KeyCode,
    pub strafe_left: KeyCode,
    pub strafe_right: KeyCode,
    pub jump: KeyCode,
}

impl MoveKeys {
    /// Build from a lookup of action id to stored key name. An unrecognised name falls back to the
    /// action's default key.
    pub fn from_names(name_of: impl Fn(&str) -> String) -> Self {
        let get = |id: &str, default: KeyCode| keycode(&name_of(id)).unwrap_or(default);
        MoveKeys {
            forward: get("forward", KeyCode::KeyW),
            back: get("back", KeyCode::KeyS),
            left: get("left", KeyCode::KeyA),
            right: get("right", KeyCode::KeyD),
            strafe_left: get("strafe_left", KeyCode::KeyQ),
            strafe_right: get("strafe_right", KeyCode::KeyE),
            jump: get("jump", KeyCode::Space),
        }
    }

    /// Whether `code` is one of the movement keys.
    pub fn is_bound(&self, code: KeyCode) -> bool {
        [self.forward, self.back, self.left, self.right, self.strafe_left, self.strafe_right, self.jump]
            .contains(&code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_defaults_apply() {
        assert_eq!(keycode("KeyW"), Some(KeyCode::KeyW));
        assert_eq!(bindable_name(KeyCode::ArrowUp), Some("ArrowUp"));
        assert_eq!(keycode("F5"), None);
        let mk = MoveKeys::from_names(|id| if id == "forward" { "ArrowUp".into() } else { String::new() });
        assert_eq!(mk.forward, KeyCode::ArrowUp);
        assert_eq!(mk.back, KeyCode::KeyS);
        assert!(mk.is_bound(KeyCode::ArrowUp) && !mk.is_bound(KeyCode::KeyW));
    }
}
