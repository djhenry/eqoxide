//! `eqoxide-ui` — the egui window system (issue #162).
//!
//! One registry of windows ([`registry`]), chromed + persisted per character
//! ([`chrome`], [`persist`]), themed after the native RoF2 client ([`theme`]),
//! with the Window Selector as the always-available control panel.
//!
//! Windows are dumb views: they read the per-frame [`SceneState`] snapshot and
//! write user actions into the same shared request slots the agent API uses
//! ([`Actions`]).
//!
//! Extracted as its own workspace crate (#544 Step 2o). It is the View half of the app's egui
//! surface: it depends on `eqoxide-core` (game_state/spells/skills/config/zone_map/pet),
//! `eqoxide-ipc` (the request-slot types `Actions` writes into, plus the `enabled` profiling
//! toggle), `eqoxide-command` (`CommandState`, the typed write-path facade), and `eqoxide-renderer`
//! (`SceneState`/`Billboard`, the per-frame render snapshot windows read) — plus egui/image/
//! shellexpand/serde/tracing. It has ZERO up-refs into the app crate (never `app`/`movement`/
//! `model`/`eq_net`/`agent_ops`). The app crate re-exports this crate as its `ui` module
//! (`pub use eqoxide_ui as ui;`), so every existing `crate::ui::…` / `eqoxide::ui::…` call site
//! (app.rs, main.rs, hud.rs) keeps resolving unchanged.

// #730: `epaint`'s `Stroke::new`/`PathStroke::new` take `width: impl Into<f32>`, which gives no
// hint that a bare literal is wrong — it infers `f64` and only compiles via the legacy
// `float_literal_f32_fallback` fallback rustc is phasing out (#723/#729 fixed 23 such sites).
// Denied here, not workspace-wide: this crate is the only `epaint`/egui-stroke consumer, so the
// blast radius of `deny` is contained to this one crate. Verified clean under
// `cargo check -p eqoxide-ui --all-targets --all-features --locked` before adding this (this
// crate has no [features] of its own, so `--all-features` is a no-op combinatorially, not a gap).
#![deny(float_literal_f32_fallback)]

pub mod chrome;
pub mod icons;
pub mod persist;
pub mod pregame;
pub mod registry;
pub mod theme;
pub mod widgets;
pub mod windows;

use eqoxide_renderer::scene::SceneState;
use eqoxide_core::zone_map::ZoneMap;
use chrome::WinSys;
use registry::REGISTRY;

/// Design-space the UI zoom normalizes to (points). The zoom factor is
/// `ui_scale × min(w/REF_W, h/REF_H) / dpi` so the whole UI scales with the
/// window while text stays DPI-crisp.
pub const REF_W: f32 = 1280.0;
pub const REF_H: f32 = 720.0;

/// All the shared request slots UI windows can write. One clone lives on
/// `App`; the agent ops and net threads hold the other ends.
#[derive(Clone)]
pub struct Actions {
    /// The typed write-path facade (#446, #459). Combat/camera/lifecycle write via
    /// `cx.acts.command.request_*` — no direct slot fields for those domains any more; the rest
    /// still use the raw slot fields below until they're migrated. See `eqoxide_command`.
    pub command: eqoxide_command::CommandState,
    pub hail: eqoxide_ipc::HailReq,
    pub say: eqoxide_ipc::SayReq,
    pub chat_send: eqoxide_ipc::ChatSendShared,
    pub dialogue_click: eqoxide_ipc::DialogueClickReq,
    pub sit: eqoxide_ipc::SitReq,
    pub move_item: eqoxide_ipc::MoveReq,
    pub loot: eqoxide_ipc::LootReq,
    pub accept_task: eqoxide_ipc::AcceptTaskReq,
    pub cancel_task: eqoxide_ipc::CancelTaskReq,
    pub group_invite: eqoxide_ipc::GroupInviteReq,
    pub group_accept: eqoxide_ipc::GroupAcceptReq,
    pub group_decline: eqoxide_ipc::GroupDeclineReq,
    pub group_leave: eqoxide_ipc::GroupLeaveReq,
    pub group_kick: eqoxide_ipc::GroupKickReq,
    pub group_make_leader: eqoxide_ipc::GroupMakeLeaderReq,
    /// Published camp deadline (read-path) for the HUD Camp button's countdown/toggle display.
    /// The camp REQUEST itself (and the HUD death-overlay Respawn button) route through
    /// `command.request_camp`/`request_respawn` (#459).
    pub camp_until: eqoxide_ipc::CampUntil,
}

/// Chat window runtime state (input buffer, active tab).
#[derive(Default)]
pub struct ChatState {
    pub input: String,
    pub tab: usize,
    /// Pre-filled recipient for /r (last incoming tell sender).
    pub reply_to: String,
}

/// Deferred command a window issues against the manager (applied after the
/// draw pass, since the layout is borrowed while windows draw).
pub enum UiCmd {
    Open(&'static str),
    Close(&'static str),
    Toggle(&'static str),
    SetUiScale(f32),
    SetLocked(bool),
    SetFades(bool),
    /// Start capturing the next key press as the binding for this action id (#1239).
    BeginKeyCapture(&'static str),
    ResetKeyBindings,
    SetCombatText(bool),
    ResetAllWindows,
}

/// Everything a window body may read or write while drawing.
pub struct UiCtx<'a> {
    pub scene: &'a SceneState,
    pub spells: &'a eqoxide_core::spells::SpellDb,
    pub icons: &'a mut icons::Icons,
    pub acts: &'a Actions,
    pub chat: &'a mut ChatState,
    pub cmds: &'a mut Vec<UiCmd>,
    // Read-only mirrors of manager state (mutations go through cmds).
    pub locked: bool,
    pub ui_scale: f32,
    pub fades: bool,
    /// `(id, label, key name)` for every rebindable action.
    pub key_rows: &'a [(&'static str, &'static str, String)],
    /// The action currently waiting for a key press, if any.
    pub key_capture: Option<&'static str>,
    pub combat_text: bool,
    /// (id, title, open, hotkey) for every non-transient window — the Selector list.
    pub window_list: &'a [(&'static str, &'static str, bool, Option<egui::Key>)],
    // Map data.
    pub zone_min: [f32; 2],
    pub zone_max: [f32; 2],
    pub zone_map: Option<&'a ZoneMap>,
    /// #873: why `zone_map` is `None`, **when its absence is a defect** — a base file or detail
    /// layer that is present and could not be read. Lets the map window show a short "map data
    /// unavailable: …" line instead of a silently blank canvas.
    ///
    /// A zone that simply ships no map is NOT a defect and arrives here as `None` (#877 round 2):
    /// the caller filters that case out (`hud_zone_map_view` in the client's `app.rs`), because
    /// **at least 27** zones in the shipped map pack are in exactly that ordinary state and painting
    /// a failure-shaped line over all of them would be a false alarm. ("27" is exact only under the
    /// measurement behind it — of the 497 zones shipping a `water/<zone>.wtr`, exactly 27 have no
    /// base `<zone>.txt`; zones shipping neither were not counted. See `hud_zone_map_view`.) This
    /// field being `Some` means
    /// something is genuinely broken; drawing it must not be softened into "no map here".
    pub zone_map_error: Option<&'a str>,
    pub minimap_zoom: &'a mut f32,
    /// Audio volumes/mute, edited in place by the Options window (#226).
    pub audio: &'a mut eqoxide_core::audio_settings::AudioSettings,
    pub fps: f32,
}

/// Owns all UI runtime state on the render thread.
pub struct UiState {
    pub sys: WinSys,
    pub icons: icons::Icons,
    pub chat: ChatState,
    pub minimap_zoom: f32,
    pub audio: eqoxide_core::audio_settings::AudioSettings,
    cmds: Vec<UiCmd>,
    /// Transient windows the user dismissed with the ✕ this session; cleared
    /// when the window's game-state gate goes false, so the next session
    /// (merchant visit, NPC reply, …) reopens it.
    dismissed: std::collections::HashSet<&'static str>,
    theme_applied: bool,
    key_capture: Option<&'static str>,
}

impl UiState {
    pub fn new(character_name: &str, icons_dir: Option<String>) -> Self {
        UiState {
            sys: WinSys::new(persist::Layout::load(character_name)),
            icons: icons::Icons::new(icons_dir),
            chat: ChatState::default(),
            minimap_zoom: 1.0,
            audio: eqoxide_core::audio_settings::AudioSettings::load(),
            key_capture: None,
            cmds: Vec::new(),
            dismissed: std::collections::HashSet::new(),
            theme_applied: false,
        }
    }

    pub fn layout(&self) -> &persist::Layout {
        &self.sys.layout
    }
    pub fn layout_mut(&mut self) -> &mut persist::Layout {
        &mut self.sys.layout
    }

    /// True while the Options window is waiting for the user to press the new key for an action.
    pub fn is_capturing(&self) -> bool { self.key_capture.is_some() }

    /// Hand the waiting action the pressed key (a winit `KeyCode` name); `"Escape"` cancels.
    /// Returns whether a capture was waiting, i.e. whether the key press was consumed.
    pub fn capture_key(&mut self, key_name: &str) -> bool {
        let Some(id) = self.key_capture.take() else { return false };
        if key_name != "Escape" { self.sys.layout.set_key_binding(id, key_name); }
        true
    }

    /// Toggle a window from a hotkey (no-op for unknown / transient ids).
    pub fn hotkey(&mut self, key: egui::Key) -> bool {
        for def in REGISTRY {
            if def.hotkey == Some(key) && !def.transient {
                self.sys.layout.toggle_open(def.id, def.default_open);
                return true;
            }
        }
        false
    }

    /// Is a transient window forced open/closed by game state this frame?
    fn transient_open(id: &str, scene: &SceneState, acts: &Actions) -> bool {
        match id {
            registry::MERCHANT => scene.merchant_open.is_some(),
            registry::TRAINER => scene.trainer_open.is_some(),
            registry::CASTING => scene.casting.is_some(),
            registry::LOOT => scene.loot_active,
            registry::NPC_DIALOGUE => {
                !scene.dialogue_choices.is_empty()
                    || scene
                        .messages
                        .iter()
                        .any(|m| m.kind == "npc" && m.timestamp.elapsed().as_secs() < 45)
            }
            _ => {
                let _ = acts;
                false
            }
        }
    }

    /// Draw every open window. Call once per frame inside `egui::Context::run`.
    /// `screen_pts` is the TRUE point-space screen size computed by the caller
    /// — `ctx.screen_rect()` is wrong on the first frame after a zoom change.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_all(
        &mut self,
        ctx: &egui::Context,
        screen_pts: [f32; 2],
        scene: &SceneState,
        spells: &eqoxide_core::spells::SpellDb,
        acts: &Actions,
        zone_min: [f32; 2],
        zone_max: [f32; 2],
        zone_map: Option<&ZoneMap>,
        zone_map_error: Option<&str>,
        fps: f32,
    ) {
        if !self.theme_applied {
            theme::apply(ctx);
            self.theme_applied = true;
        }
        // Clear LAST frame's reset flags before drawing, so a reset issued
        // during frame N is actually observed by chrome during frame N+1.
        self.sys.layout.end_frame();
        self.sys.layout.remap_all(screen_pts);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, screen_pts.into());

        // Keep /r working: remember the sender of the most recent incoming tell
        // (logged as kind "tell" with a "<Sender> text" prefix).
        if let Some(sender) = scene
            .messages
            .iter()
            .rev()
            .find(|m| m.kind == "tell")
            .and_then(|m| m.text.strip_prefix('<'))
            .and_then(|t| t.split('>').next())
        {
            if !sender.is_empty() && !sender.eq_ignore_ascii_case(&scene.player_name) {
                self.chat.reply_to = sender.to_string();
            }
        }

        let window_list: Vec<(&'static str, &'static str, bool, Option<egui::Key>)> = REGISTRY
            .iter()
            .filter(|d| !d.transient && d.id != registry::SELECTOR)
            .map(|d| {
                (
                    d.id,
                    d.title,
                    self.sys.layout.is_open(d.id, d.default_open),
                    d.hotkey,
                )
            })
            .collect();

        let mut cmds = std::mem::take(&mut self.cmds);
        for def in REGISTRY {
            let open = if def.transient {
                let gate = Self::transient_open(def.id, scene, acts);
                if !gate {
                    // Gate closed: forget any dismissal so the next session
                    // (new merchant visit, new NPC reply…) reopens the window.
                    self.dismissed.remove(def.id);
                }
                gate && !self.dismissed.contains(def.id)
            } else {
                // A pending group invite must be answerable even when the
                // Group window is closed: force it open while one is up.
                (def.id == registry::GROUP && scene.pending_invite.is_some())
                    || self.sys.layout.is_open(def.id, def.default_open)
            };
            if !open {
                continue;
            }
            let key_rows: Vec<(&'static str, &'static str, String)> = persist::BINDABLE.iter()
                .map(|(id, label, _)| (*id, *label, self.sys.layout.key_for(id))).collect();
            let mut cx = UiCtx {
                scene,
                spells,
                icons: &mut self.icons,
                acts,
                chat: &mut self.chat,
                cmds: &mut cmds,
                locked: self.sys.layout.locked,
                ui_scale: self.sys.layout.ui_scale,
                fades: self.sys.layout.fades,
                key_rows: &key_rows,
                key_capture: self.key_capture,
                combat_text: self.sys.layout.combat_text,
                window_list: &window_list,
                zone_min,
                zone_max,
                zone_map,
                zone_map_error,
                minimap_zoom: &mut self.minimap_zoom,
                audio: &mut self.audio,
                fps,
            };
            let win_t0 = eqoxide_ipc::enabled().then(std::time::Instant::now);
            let result = chrome::eq_window(ctx, &mut self.sys, def, screen, |ui| {
                windows::draw(def.id, ui, &mut cx)
            });
            if let Some(t0) = win_t0 {
                let ms = t0.elapsed().as_secs_f32() * 1000.0;
                if ms > 2.0 {
                    tracing::info!("ui profile: window '{}' took {ms:.1} ms", def.id);
                }
            }
            if result.close_clicked {
                if def.transient {
                    // Hide immediately; also tell the game to end the session
                    // where a protocol path exists.
                    self.dismissed.insert(def.id);
                    match def.id {
                        registry::MERCHANT => {
                            acts.command.request_merchant_trade(eqoxide_ipc::TradeCmd::Close);
                        }
                        // Some(0) = end-training sentinel (see action_loop.rs).
                        registry::TRAINER => {
                            acts.command.request_open_trainer(0);
                        }
                        _ => {}
                    }
                } else {
                    self.sys.layout.set_open(def.id, false);
                }
            }
        }

        // Apply deferred window commands.
        for cmd in cmds.drain(..) {
            match cmd {
                UiCmd::Open(id) => self.sys.layout.set_open(id, true),
                UiCmd::Close(id) => self.sys.layout.set_open(id, false),
                UiCmd::Toggle(id) => {
                    let d = registry::get(id).map(|d| d.default_open).unwrap_or(false);
                    self.sys.layout.toggle_open(id, d);
                }
                UiCmd::SetUiScale(s) => self.sys.layout.set_ui_scale(s),
                UiCmd::SetLocked(l) => self.sys.layout.set_locked(l),
                UiCmd::SetFades(f) => self.sys.layout.set_fades(f),
                UiCmd::BeginKeyCapture(id) => self.key_capture = Some(id),
                UiCmd::ResetKeyBindings => self.sys.layout.reset_key_bindings(),
                UiCmd::SetCombatText(c) => self.sys.layout.set_combat_text(c),
                UiCmd::ResetAllWindows => self.sys.layout.reset_all(),
            }
        }
        self.cmds = cmds;

        self.sys.layout.maybe_save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn actions() -> Actions {
        use std::sync::{Arc, Mutex};
        Actions {
            command: eqoxide_command::CommandState::default(),
            hail: Arc::new(Mutex::new(None)),
            say: Arc::new(Mutex::new(None)),
            chat_send: Arc::new(Mutex::new(Vec::new())),
            dialogue_click: Arc::new(Mutex::new(None)),
            sit: Arc::new(Mutex::new(None)),
            move_item: Arc::new(Mutex::new(None)),
            loot: Arc::new(Mutex::new(None)),
            accept_task: Arc::new(Mutex::new(None)),
            cancel_task: Arc::new(Mutex::new(None)),
            group_invite: Arc::new(Mutex::new(None)),
            group_accept: Arc::new(Mutex::new(None)),
            group_decline: Arc::new(Mutex::new(None)),
            group_leave: Arc::new(Mutex::new(None)),
            group_kick: Arc::new(Mutex::new(None)),
            group_make_leader: Arc::new(Mutex::new(None)),
            camp_until: Arc::new(Mutex::new(None)),
        }
    }

    /// Headless smoke test: every registered window draws without panicking,
    /// in both lock states, on an empty scene and again on a populated one.
    #[test]
    fn all_windows_draw_headless() {
        let mut ui = UiState::new("__uitest__", None);
        let acts = actions();
        let spells = eqoxide_core::spells::SpellDb::empty();
        // Force every non-transient window open.
        for def in REGISTRY {
            if !def.transient {
                ui.sys.layout.set_open(def.id, true);
            }
        }
        let mut scene = SceneState::default();
        for locked in [false, true] {
            ui.sys.layout.set_locked(locked);
            let ctx = egui::Context::default();
            let _ = ctx.run(Default::default(), |ctx| {
                ui.draw_all(ctx, [1280.0, 720.0], &scene, &spells, &acts, [0.0; 2], [100.0; 2], None, None, 60.0);
            });
        }
        // Populated-ish scene (merchant open forces the transient path too).
        scene.player_name = "Testy".into();
        scene.player_level = 10;
        scene.player_hp_pct = 55.0;
        scene.merchant_open = Some(42);
        scene.coin = [1, 2, 3, 4];
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            ui.draw_all(ctx, [1280.0, 720.0], &scene, &spells, &acts, [0.0; 2], [100.0; 2], None, None, 60.0);
        });
        // #873: a `zone_map_error` with no `zone_map` (map load failed) must draw without panicking
        // — this is the map window's new "map data unavailable: …" text path, otherwise unexercised
        // by every other `draw_all` call in this test (all pass `None, None`). Crash-safety ONLY;
        // `zone_map_error_reaches_the_frames_shape_list_873` below is what proves it renders anything.
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            ui.draw_all(
                ctx, [1280.0, 720.0], &scene, &spells, &acts, [0.0; 2], [100.0; 2],
                None, Some("zone_map_layer_unreadable test reason"), 60.0,
            );
        });
        let _ = std::fs::remove_file(eqoxide_core::config::config_dir().join("ui_layout___uitest__.json"));
    }

    /// Collect every string egui actually laid out into a frame, by walking the untessellated
    /// `FullOutput.shapes` for `Shape::Text` (which owns the `Galley` the text was shaped into) and
    /// recursing through the `Shape::Vec` nesting painters produce. This is the whole of the
    /// "assert on rendered content" machinery — no new dependency, no snapshot harness.
    fn rendered_text(shape: &egui::Shape, out: &mut String) {
        match shape {
            egui::Shape::Text(ts) => {
                out.push_str(ts.galley.text());
                out.push('\n');
            }
            egui::Shape::Vec(v) => {
                for s in v {
                    rendered_text(s, out);
                }
            }
            _ => {}
        }
    }

    /// #873 (PR #877 round 2, BLOCKING 2): the map-load reason must reach the frame's SHAPE LIST.
    ///
    /// `all_windows_draw_headless` above only proves the new branch doesn't panic — measured by
    /// #877's reviewer: with the entire `else if let Some(err) = cx.zone_map_error { … }` block in
    /// `windows/map.rs` deleted, that test stays green, and so does the whole workspace with the
    /// production call site in `src/app.rs` reverted to the pre-fix `.ok()` + `None`. Nothing
    /// between `try_load`'s `Err` and pixels was red-able: a unit-tested helper the product is not
    /// obliged to call, plus a smoke test that cannot see what it drew.
    ///
    /// This closes the rendering half: it asserts the reason STRING is in the frame's shape list, so
    /// deleting *or wrapping out* the render branch fails it (both measured, #877 round 2). The
    /// threading half is pinned separately — `zone_map::ZoneMapLoad` makes "keep the map, drop the
    /// reason" un-writable outside its own module, and
    /// `zone_map_load_attempt_keeps_both_halves_873` pins the production loader by execution.
    ///
    /// **The bound of this test, stated rather than left to be inferred** (#877 round 3, N2). It
    /// measures exactly one thing: the string was laid out into a `Shape::Text` galley in
    /// `FullOutput.shapes`. It does NOT establish that the text is at a sensible position, is a
    /// legible size, survives clipping or window occlusion, or that the map window is even visible
    /// to a user — the frame is headless, the shapes are untessellated, and every non-transient
    /// window is force-opened above. The test is named for the shape list, not for the screen,
    /// because "reaches the screen" is a claim only a photographed live client could carry.
    ///
    /// It also pins the OTHER half of the #877 design call: `zone_map_error: None` — the ordinary
    /// no-map-for-this-zone state, at least 27 zones in the shipped pack (see `UiCtx::zone_map_error`
    /// for why that figure is a floor) — must put NO unavailability text on screen. A false alarm on
    /// an ordinary state is as dishonest as hiding a real failure.
    #[test]
    fn zone_map_error_reaches_the_frames_shape_list_873() {
        let mut ui = UiState::new("__uiprobe__", None);
        let acts = actions();
        let spells = eqoxide_core::spells::SpellDb::empty();
        for def in REGISTRY {
            if !def.transient {
                ui.sys.layout.set_open(def.id, true);
            }
        }
        let scene = SceneState::default();

        // Deliberately a string no other window could ever produce, so a match cannot come from
        // some unrelated label that happens to share a word.
        const REASON: &str = "PROBE-REASON-877-zonemap";

        let frame_text = |ui: &mut UiState, err: Option<&str>| -> String {
            let ctx = egui::Context::default();
            // Two frames: egui's first frame has no meaningful `screen_rect`/window geometry yet, so
            // read the second — the same reason the layout tests below run more than one frame.
            let mut found = String::new();
            for _ in 0..2 {
                found.clear();
                let out = ctx.run(Default::default(), |ctx| {
                    ui.draw_all(ctx, [1280.0, 720.0], &scene, &spells, &acts,
                                [0.0; 2], [100.0; 2], None, err, 60.0);
                });
                for cs in &out.shapes {
                    rendered_text(&cs.shape, &mut found);
                }
            }
            found
        };

        let with_err = frame_text(&mut ui, Some(REASON));
        assert!(with_err.contains(REASON),
            "a failed map load's reason never reached the frame's shape list — the HUD is back to \
             a wordlessly blank minimap, which is the whole of what #873 asked to fix. Text found \
             in the frame: {with_err:?}");

        let without_err = frame_text(&mut ui, None);
        assert!(!without_err.contains("map data unavailable"),
            "a zone with no map-load failure at all still painted an unavailability line — that is \
             a false alarm on an ordinary state (at least 27 zones in the shipped map pack simply \
             have no .txt map), and a warning that fires on ordinary states stops being read. Text found \
             in the frame: {without_err:?}");

        let _ = std::fs::remove_file(eqoxide_core::config::config_dir().join("ui_layout___uiprobe__.json"));
    }

    /// #921: pin the PAINT ORDER, not just presence.
    ///
    /// `zone_map_error_reaches_the_frames_shape_list_873` above walks the untessellated shape list
    /// looking for the reason STRING and therefore cannot see ordering — it stays green whether
    /// #921 is fixed or not (the issue calls this out explicitly, and it was confirmed locally by
    /// reverting the `windows/map.rs` fix and re-running that test: still green). egui paints
    /// `FullOutput.shapes` in emission order, so what actually determines whether the minimap's
    /// grid ticks occlude the "map data unavailable" text is each shape's INDEX in the flattened
    /// paint list, not merely whether both shapes are present in it.
    ///
    /// This flattens the frame's shapes (recursing through `Shape::Vec`, same nesting
    /// `rendered_text` above walks) into one ordered list, finds the index of the error-text
    /// shape, and asserts every grid-tick `LineSegment` — identified by the exact stroke
    /// `windows/map.rs` uses for ticks (width 0.5, `Color32::from_white_alpha(16)`) — comes
    /// BEFORE it. A tick emitted after the text paints on top of it.
    #[test]
    fn zone_map_error_text_paints_after_the_grid_ticks_921() {
        fn flatten<'a>(shape: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
            match shape {
                egui::Shape::Vec(v) => {
                    for s in v {
                        flatten(s, out);
                    }
                }
                other => out.push(other),
            }
        }
        fn is_grid_tick(shape: &egui::Shape) -> bool {
            matches!(
                shape,
                egui::Shape::LineSegment { stroke, .. }
                    if stroke.width == 0.5
                        && stroke.color
                            == egui::epaint::ColorMode::Solid(egui::Color32::from_white_alpha(16))
            )
        }

        let mut ui = UiState::new("__uiprobe_921__", None);
        let acts = actions();
        let spells = eqoxide_core::spells::SpellDb::empty();
        for def in REGISTRY {
            if !def.transient {
                ui.sys.layout.set_open(def.id, true);
            }
        }
        let scene = SceneState::default();
        const REASON: &str = "PROBE-REASON-921-paintorder";

        let ctx = egui::Context::default();
        // First frame has no meaningful window geometry yet (same reason the #873 test above
        // reads its second frame); discard it and inspect the second.
        let _ = ctx.run(Default::default(), |ctx| {
            ui.draw_all(
                ctx, [1280.0, 720.0], &scene, &spells, &acts, [0.0; 2], [100.0; 2],
                None, Some(REASON), 60.0,
            );
        });
        let out = ctx.run(Default::default(), |ctx| {
            ui.draw_all(
                ctx, [1280.0, 720.0], &scene, &spells, &acts, [0.0; 2], [100.0; 2],
                None, Some(REASON), 60.0,
            );
        });

        let mut ordered: Vec<&egui::Shape> = Vec::new();
        for cs in &out.shapes {
            flatten(&cs.shape, &mut ordered);
        }

        let text_idx = ordered
            .iter()
            .position(|s| matches!(s, egui::Shape::Text(ts) if ts.galley.text().contains(REASON)))
            .expect(
                "the #873 test above already pins that this text reaches the shape list at all",
            );

        let tick_idxs: Vec<usize> = ordered
            .iter()
            .enumerate()
            .filter(|(_, s)| is_grid_tick(s))
            .map(|(i, _)| i)
            .collect();
        assert!(
            !tick_idxs.is_empty(),
            "no grid-tick shapes found in the frame at all — the map window's background grid \
             failed to draw, so this test cannot say anything about paint order without them"
        );

        let ticks_after_text: Vec<usize> =
            tick_idxs.iter().copied().filter(|&i| i > text_idx).collect();
        assert!(
            ticks_after_text.is_empty(),
            "{} grid-tick shape(s) painted AFTER the \"map data unavailable\" text (text at shape \
             index {text_idx}, offending tick indices {ticks_after_text:?} of {tick_idxs:?} total) \
             — egui paints in emission order, so a tick emitted after the text lands on top of it. \
             The `else if let Some(err) = cx.zone_map_error` arm in windows/map.rs must flush the \
             pending grid-tick `shapes` (`painter.extend(shapes.drain(..))`) BEFORE its \
             `painter.text` call for the error line.",
            ticks_after_text.len()
        );

        let _ = std::fs::remove_file(
            eqoxide_core::config::config_dir().join("ui_layout___uiprobe_921__.json"),
        );
    }

    /// Regression: window sizes must STABILIZE across frames WITHIN ONE
    /// SESSION. A body that sizes its canvas from `available - <hardcoded
    /// footer>` and then draws a taller footer overflows its allotment; the
    /// window grows to fit, the body re-derives from the new size, and the
    /// window creeps across the screen forever while pinning the render loop
    /// (chat grew right, map grew down). Bodies must let bottom panels
    /// measure themselves.
    ///
    /// This does NOT cover the #613 bug (growth across a client *restart*,
    /// driven by egui's own per-window/per-panel state in `ctx.data`, which
    /// doesn't survive a real restart any more than it survives this
    /// in-session test's persistent `egui::Context`) — that needs a fresh
    /// `egui::Context` and a fresh persisted layout each cycle to simulate a
    /// real restart, which this in-session test never does. See
    /// `map_window_size_is_idempotent_across_reloads` below.
    #[test]
    fn window_sizes_do_not_creep() {
        let mut ui = UiState::new("__uitest_growth__", None);
        let acts = actions();
        let spells = eqoxide_core::spells::SpellDb::empty();
        for def in REGISTRY {
            if !def.transient {
                ui.sys.layout.set_open(def.id, true);
            }
        }
        let mut scene = SceneState {
            player_name: "Testy".into(),
            merchant_open: Some(42), // exercise the merchant transient too
            ..Default::default()
        };
        for i in 0..80 {
            scene.messages.push(eqoxide_core::game_state::LogEntry {
                kind: "chat".into(),
                text: format!("chatter line {i} with some width to it"),
                timestamp: std::time::Instant::now(),
                item_links: vec![],
            });
        }

        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 720.0),
            )),
            ..Default::default()
        };
        let frame = |ui: &mut UiState, ctx: &egui::Context| {
            let _ = ctx.run(raw.clone(), |ctx| {
                ui.draw_all(ctx, [1280.0, 720.0], &scene, &spells, &acts, [0.0; 2], [100.0; 2], None, None, 60.0);
            });
        };

        // Warm up (initial placement + first-frame sizing), then snapshot.
        for _ in 0..5 {
            frame(&mut ui, &ctx);
        }
        let snapshot: Vec<(&str, [f32; 2])> = REGISTRY
            .iter()
            .filter_map(|d| ui.sys.layout.observed(d.id).map(|(_, size)| (d.id, size)))
            .collect();
        assert!(!snapshot.is_empty(), "warmup produced no window rects");

        // 30 more frames: no window may keep growing.
        for _ in 0..30 {
            frame(&mut ui, &ctx);
        }
        for (id, before) in snapshot {
            let (_, after) = ui.sys.layout.observed(id).expect("window vanished");
            assert!(
                after[0] - before[0] < 3.0 && after[1] - before[1] < 3.0,
                "window '{id}' creeps: {before:?} -> {after:?} over 30 frames"
            );
        }
        let _ = std::fs::remove_file(
            eqoxide_core::config::config_dir().join("ui_layout___uitest_growth__.json"),
        );
    }

    /// #613 regression: save -> load -> save (simulating a client restart,
    /// including a FRESH `egui::Context` and a FRESH `persist::Layout`
    /// loaded from an isolated temp file each cycle — NOT the real
    /// `~/.config/eqoxide` dir; egui's own per-window Resize memory lives in
    /// `ctx.data`, which does not survive a real restart any more than our
    /// own layout file would if we didn't write it) must reproduce the
    /// EXACT same stored size, not merely "close to" it.
    ///
    /// This drives the REAL `windows/map.rs` body — via `windows::draw`, the
    /// exact dispatch `UiState::draw_all` uses in production — rather than a
    /// synthetic stand-in. An earlier version of this test used a synthetic
    /// `self_filling_body` fixture (a bottom panel + a central canvas
    /// allocating `ui.available_size()`) modeled on map.rs's own pattern,
    /// but it measured ZERO drift even under the ORIGINAL pre-fix bug — so
    /// it silently could not detect #613 despite looking like a faithful
    /// reproduction. Driving the actual production body through the actual
    /// production dispatch function closes that gap: there is no fixture
    /// left to get wrong.
    ///
    /// The bug itself has NOTHING to do with the title strip or with
    /// `chrome::eq_window`'s own size bookkeeping (an earlier fix attempt
    /// assumed it did, and turned out to be algebraically vacuous — see
    /// `windows/map.rs`'s `MAP_FOOTER_HEIGHT` doc comment for the real
    /// mechanism and why the fix lives there instead).
    #[test]
    fn map_window_size_is_idempotent_across_reloads() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ui_layout_test.json");
        let map_def = REGISTRY.iter().find(|d| d.id == registry::MAP).expect("map window registered");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };

        let spells = eqoxide_core::spells::SpellDb::empty();
        let acts = actions();
        let scene = SceneState {
            player_name: "Testy".into(),
            zone: "qeytoqrg".into(),
            player_pos: [100.0, 200.0, 0.0],
            ..Default::default()
        };

        // Seed a baseline "already used once" layout — a brand-new window
        // (no stored size at all) isn't where this bug lives; it only bites
        // once a size has actually been persisted at least once, exactly
        // like the owner's real files.
        {
            let mut sys = WinSys::new(persist::Layout::from_path(path.clone()));
            sys.layout.set_geometry(map_def.id, [40.0, 40.0], Some([240.0, 261.0]));
            sys.layout.save_now();
        }

        let window_list: Vec<(&'static str, &'static str, bool, Option<egui::Key>)> = Vec::new();
        let mut sizes = Vec::new();
        // 25 simulated restarts — comfortably past the coordinator's ≥20
        // requirement (and matching the reviewer's own validation count).
        for _ in 0..25 {
            // Fresh Layout (reload from disk), fresh egui::Context (simulated
            // restart), and fresh runtime UI state (icons/chat/zoom) each
            // cycle — nothing survives a restart except the persisted file.
            let mut sys = WinSys::new(persist::Layout::from_path(path.clone()));
            let ctx = egui::Context::default();
            let mut icons = icons::Icons::new(None);
            let mut chat = ChatState::default();
            let mut minimap_zoom = 1.0f32;
            let mut audio = eqoxide_core::audio_settings::AudioSettings::default();
            // A few settle frames per "session": with the `MAP_FOOTER_HEIGHT`
            // fix in `windows/map.rs`, the map body's measured size already
            // matches what it was given on frame 0 (no settling actually
            // needed any more) — kept at 5 anyway as margin, so this test
            // stays a faithful "several real frames elapse before a save"
            // simulation rather than a single-frame best case.
            for _ in 0..5 {
                let mut cmds = Vec::new();
                let _ = ctx.run(raw.clone(), |ctx| {
                    let mut cx = UiCtx {
                        scene: &scene,
                        spells: &spells,
                        icons: &mut icons,
                        acts: &acts,
                        chat: &mut chat,
                        cmds: &mut cmds,
                        locked: false,
                        ui_scale: 1.0,
                        fades: false,
                        key_rows: &[],
                        key_capture: None,
                        combat_text: true,
                        window_list: &window_list,
                        zone_min: [0.0, 0.0],
                        zone_max: [100.0, 100.0],
                        zone_map: None,
                        zone_map_error: None,
                        minimap_zoom: &mut minimap_zoom,
                        audio: &mut audio,
                        fps: 60.0,
                    };
                    chrome::eq_window(ctx, &mut sys, map_def, screen, |ui| {
                        windows::draw(registry::MAP, ui, &mut cx)
                    });
                });
            }
            sys.layout.save_now();
            let size = sys.layout.win(map_def.id).and_then(|w| w.size).expect("size not persisted");
            sizes.push(size);
        }

        for pair in sizes.windows(2) {
            assert_eq!(
                pair[0], pair[1],
                "map window's persisted size drifted across a reload cycle — full history: {sizes:?}"
            );
        }
    }

    #[test]
    fn hotkey_toggles_registered_window() {
        let mut ui = UiState::new("__uitest_hotkey__", None);
        assert!(!ui.layout().is_open(registry::INVENTORY, false));
        assert!(ui.hotkey(egui::Key::I));
        assert!(ui.layout().is_open(registry::INVENTORY, false));
        assert!(!ui.hotkey(egui::Key::F35));
        let _ = std::fs::remove_file(
            eqoxide_core::config::config_dir().join("ui_layout___uitest_hotkey__.json"),
        );
    }
}
