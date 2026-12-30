//! Non-window overlays drawn over the 3D scene: world-projected entity
//! nameplates (tinted by consider color), the loading screen, the
//! connection-lost banner, and the fps/profile/debug readouts.
//!
//! All interactive windows live in `crate::ui` (the window system, #162);
//! overlays here are fixed, non-interactive chrome.

use crate::camera::project_to_screen;
use crate::scene::SceneState;

/// A top-center red banner shown when the server connection has gone silent (#8), so a frozen/dead
/// session is visible to a human player instead of looking like a normal idle scene.
/// Death overlay (#284): while the player is slain the client HOLDS them dead (no auto-respawn), so
/// a HUMAN needs a way to revive. Show a centered panel naming the killer with a "Respawn at Bind"
/// button. Returns true the frame the button is clicked (the caller sets the respawn request, the
/// same flag POST /v1/lifecycle/respawn drives).
pub fn draw_death_overlay(ctx: &egui::Context, dead: bool, killed_by: &str) -> bool {
    if !dead { return false; }
    let mut clicked = false;
    egui::Area::new(egui::Id::new("death_overlay"))
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(egui::Color32::from_rgba_unmultiplied(20, 0, 0, 220))
                .inner_margin(egui::Margin::symmetric(24.0, 18.0))
                .rounding(8.0)
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(egui::RichText::new("You have died.")
                            .size(22.0).strong().color(egui::Color32::from_rgb(230, 60, 60)));
                        if !killed_by.is_empty() {
                            ui.label(egui::RichText::new(format!("Slain by {killed_by}"))
                                .color(egui::Color32::from_rgb(220, 200, 200)));
                        }
                        ui.add_space(10.0);
                        if ui.button(egui::RichText::new("⚰  Respawn at Bind").size(16.0)).clicked() {
                            clicked = true;
                        }
                    });
                });
        });
    clicked
}

pub fn draw_connection_banner(ctx: &egui::Context, disconnected: bool) {
    if !disconnected { return; }
    egui::Area::new(egui::Id::new("connection_banner"))
        .anchor(egui::Align2::CENTER_TOP, [0.0, 6.0])
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(egui::Color32::from_rgb(140, 20, 20))
                .inner_margin(egui::Margin::symmetric(12.0, 6.0))
                .rounding(4.0)
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new("⚠ Connection lost — server not responding")
                            .size(16.0)
                            .color(egui::Color32::WHITE)
                            .strong(),
                    );
                });
        });
}

pub fn draw_fps(ctx: &egui::Context, fps: f32) {
    egui::Area::new(egui::Id::new("fps_counter"))
        .anchor(egui::Align2::LEFT_TOP, [8.0, 8.0])
        .interactable(false)
        .show(ctx, |ui| {
            let color = if fps >= 55.0 {
                egui::Color32::from_rgb(80, 220, 80)
            } else if fps >= 30.0 {
                egui::Color32::from_rgb(255, 200, 60)
            } else {
                egui::Color32::from_rgb(255, 80, 80)
            };
            ui.label(
                egui::RichText::new(format!("{:.0} fps", fps))
                    .monospace()
                    .size(14.0)
                    .color(color)
                    .strong(),
            );
        });
}

/// `--profile` overlay: smoothed per-phase frame timings (update / 3D render / egui / submit) plus the
/// total CPU-side frame cost and the wall-clock frame interval. Anchored top-left under the fps line.
pub fn draw_profile(ctx: &egui::Context, p: &crate::profiling::FrameProfile) {
    egui::Area::new(egui::Id::new("profile_overlay"))
        .anchor(egui::Align2::LEFT_TOP, [8.0, 30.0])
        .interactable(false)
        .show(ctx, |ui| {
            let line = |ui: &mut egui::Ui, label: &str, ms: f32| {
                ui.label(
                    egui::RichText::new(format!("{label:<7}{ms:6.2} ms"))
                        .monospace()
                        .size(12.0)
                        .color(egui::Color32::from_rgb(180, 220, 255)),
                );
            };
            line(ui, "update", p.update_ms);
            line(ui, " scene", p.scene_ms);
            line(ui, " smooth", p.smooth_ms);
            line(ui, "render", p.render_ms);
            line(ui, "egui",   p.egui_ms);
            line(ui, "submit", p.submit_ms);
            line(ui, "cpu",    p.total_ms);
            ui.label(
                egui::RichText::new(format!("frame  {:6.2} ms", p.frame_ms))
                    .monospace()
                    .size(12.0)
                    .color(egui::Color32::from_rgb(255, 220, 120)),
            );
        });
}

pub fn draw_debug_overlay(
    ctx: &egui::Context,
    player_pos: [f32; 3],
    player_heading: f32,
    zone: &str,
    corrections: u32,
) {
    let h_cw = crate::eq_net::protocol::ccw_to_cw(player_heading);
    let info = format!(
        "DEBUG\nzone: {}\npos: ({:.1}, {:.1}, {:.1})\nheading CCW: {:.0}°  CW: {:.0}°\ncorrections: {}",
        zone, player_pos[0], player_pos[1], player_pos[2], player_heading, h_cw, corrections
    );
    egui::Area::new(egui::Id::new("debug_overlay"))
        .anchor(egui::Align2::LEFT_TOP, [8.0, 52.0])
        .interactable(false)
        .show(ctx, |ui| {
            ui.label(egui::RichText::new(&info)
                .monospace()
                .size(11.0)
                .color(egui::Color32::from_rgb(0, 255, 0)));
        });
}

/// Zone-transition fade overlay (#286): a full-screen black rectangle at `alpha` (0.0 = clear,
/// 1.0 = opaque black). Drawn as a background layer so the loading text / HUD render on top of it.
/// A no-op at alpha 0 so it costs nothing outside a transition.
pub fn draw_fade(ctx: &egui::Context, alpha: f32) {
    if alpha <= 0.0 { return; }
    let a = (alpha.clamp(0.0, 1.0) * 255.0) as u8;
    let rect = ctx.screen_rect();
    ctx.layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::new("zone_fade")))
        .rect_filled(rect, 0.0, egui::Color32::from_rgba_unmultiplied(0, 0, 0, a));
}

/// Human-readable, EXPLICITLY LABELED download-rate string for the loading screen (#708
/// requirement 3). "avg" marks this as the phase-average rate produced by
/// `asset_sync::download_rate_bytes_per_sec` (cumulative bytes / elapsed time since the CURRENT
/// downloading phase began) — never an instantaneous or windowed rate — so it can't be mistaken
/// for either kind of number.
///
/// Invariant (#714): any strictly positive `bytes_per_sec` renders a string that does NOT read as
/// zero. A naive KB/s-below-1-MB/s split rounds anything under ~512 B/s down to "0 KB/s avg" —
/// false, since the transfer is genuinely progressing. To hold the invariant at every unit
/// boundary, each branch's divisor is chosen so `{:.0}`/`{:.1}` can never floor a positive input
/// to zero within that branch, and the one range that still could (under 1 B/s, i.e. less than one
/// byte moved per second) gets an explicit "<1 B/s avg" instead of a rounded number.
pub fn format_download_rate(bytes_per_sec: f64) -> String {
    if bytes_per_sec >= 1_048_576.0 {
        format!("{:.1} MB/s avg", bytes_per_sec / 1_048_576.0)
    } else if bytes_per_sec >= 1024.0 {
        format!("{:.0} KB/s avg", bytes_per_sec / 1024.0)
    } else if bytes_per_sec >= 1.0 {
        format!("{:.0} B/s avg", bytes_per_sec)
    } else if bytes_per_sec > 0.0 {
        "<1 B/s avg".to_string()
    } else {
        format!("{:.0} B/s avg", bytes_per_sec)
    }
}

/// Splits a `load_status` string into its main phase line and an optional trailing download-speed
/// line (#708). The caller (`app.rs`) embeds the speed line as a second, `\n`-separated line ONLY
/// while it is actively constructing a `Downloading`-phase status string; every other phase writes
/// a plain single-line string. That makes a stale speed line structurally impossible to render here
/// — there is no separate "current speed" field this function reads, only whatever the status
/// string itself was built with at the moment of the last phase-appropriate write, so a phase
/// change (a new single-line string) makes the old speed unrepresentable rather than something this
/// code must remember to clear.
fn split_status_line(status: &str) -> (&str, Option<&str>) {
    match status.split_once('\n') {
        Some((main, speed)) => (main, Some(speed)),
        None => (status, None),
    }
}

pub fn draw_loading(ctx: &egui::Context, zone: &str, status: &str, progress: Option<f32>) {
    egui::Area::new(egui::Id::new("loading"))
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                let title = match zone {
                    "" => "Entering the world…".to_string(),
                    zone => format!("Loading zone: {zone}"),
                };
                ui.label(egui::RichText::new(title)
                    .size(24.0)
                    .color(egui::Color32::WHITE));
                if !status.is_empty() {
                    ui.add_space(8.0);
                    let (main, speed) = split_status_line(status);
                    ui.label(egui::RichText::new(main)
                        .size(16.0)
                        .color(egui::Color32::from_gray(200)));
                    if let Some(speed) = speed {
                        ui.label(egui::RichText::new(speed)
                            .size(13.0)
                            .color(egui::Color32::from_gray(150)));
                    }
                }
                if let Some(frac) = progress {
                    ui.add_space(8.0);
                    ui.add(egui::ProgressBar::new(frac.clamp(0.0, 1.0))
                        .desired_width(260.0));
                }
            });
        });
}

/// Rise (world units above the head) and opacity of a floating number `age` seconds after it spawned.
pub fn floating_text_style(age: f32) -> (f32, f32) {
    let life = eqoxide_core::game_state::FLOATING_TEXT_LIFETIME.as_secs_f32();
    let t = (age / life).clamp(0.0, 1.0);
    (3.0 + 6.0 * t, if t < 0.6 { 1.0 } else { 1.0 - (t - 0.6) / 0.4 })
}

fn draw_floating_text(ctx: &egui::Context, scene: &SceneState, view_proj: [[f32; 4]; 4], screen_w: u32, screen_h: u32) {
    use eqoxide_core::game_state::FloatingKind;
    let ppp = ctx.pixels_per_point();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("combat_text")));
    for f in &scene.floating_text {
        let age = f.born.elapsed().as_secs_f32();
        if age >= eqoxide_core::game_state::FLOATING_TEXT_LIFETIME.as_secs_f32() { continue; }
        let base = if f.target_id == scene.player_id { Some(scene.player_pos) }
                   else { scene.billboards.iter().find(|b| b.id == f.target_id).map(|b| b.pos) };
        let Some(base) = base else { continue };
        let (rise, alpha) = floating_text_style(age);
        let Some([sx, sy]) = project_to_screen([base[0], base[1], base[2] + 5.0 + rise], view_proj, screen_w, screen_h) else { continue };
        let [r, g, b] = match f.kind {
            FloatingKind::Damage => [255, 90, 70],
            FloatingKind::Heal => [110, 230, 110],
            FloatingKind::Miss => [200, 200, 200],
        };
        let a = (alpha * 255.0) as u8;
        painter.text(egui::pos2(sx / ppp, sy / ppp), egui::Align2::CENTER_CENTER, &f.text,
            egui::FontId::proportional(18.0), egui::Color32::from_rgba_unmultiplied(r, g, b, a));
    }
}

pub fn draw_labels(
    ctx: &egui::Context,
    scene: &SceneState,
    view_proj: [[f32; 4]; 4],
    screen_w: u32,
    screen_h: u32,
    cam_eye: [f32; 3],
    collision: Option<&eqoxide_zone_geometry::collision::Collision>,
    show_combat_text: bool,
) {
    let ppp = ctx.pixels_per_point();
    if show_combat_text { draw_floating_text(ctx, scene, view_proj, screen_w, screen_h); }

    // NPC labels
    for (i, b) in scene.billboards.iter().enumerate() {
        // Cull nameplates on the SAME distance+frustum test the model draw uses
        // (pass.rs), so a plate never shows for a spawn whose model isn't rendered —
        // and, unlike the occlusion test below, this is independent of whether zone
        // geometry is loaded. Without it, far-off spawns (past ENTITY_DRAW_DIST) and
        // — when collision is None (asset server down / mid-reload) — every on-screen
        // spawn showed a floating label with no model (#177).
        if !crate::camera::entity_in_view(b.pos, scene.player_pos, view_proj,
                                          crate::pass::ENTITY_DRAW_DIST, crate::pass::ENTITY_CULL_MARGIN) {
            continue;
        }
        let Some([sx, sy]) = project_to_screen(b.pos, view_proj, screen_w, screen_h) else {
            continue; // behind camera or outside depth range
        };
        // In view only: drop labels whose anchor projects off the visible viewport.
        if sx < 0.0 || sy < 0.0 || sx > screen_w as f32 || sy > screen_h as f32 {
            continue;
        }
        // Not behind a wall: skip if zone geometry occludes the line of sight. Aim a
        // little above the entity base (toward the head/label) so a knee-high lip of
        // floor in front doesn't hide an otherwise-visible NPC.
        if let Some(col) = collision {
            let head = [b.pos[0], b.pos[1], b.pos[2] + 4.0];
            if col.segment_blocked(cam_eye, head) {
                continue;
            }
        }
        let (sx, sy) = (sx / ppp, sy / ppp);
        let hp_str = if b.hp_pct == 0.0 && !b.dead {
            "??".to_string()
        } else {
            format!("{:.0}%", b.hp_pct)
        };
        let label_line2 = format!("L{}  {}", b.level, hp_str);

        // The current target's name is tinted by its consider color (set from the
        // OP_Consider reply); everyone else stays white.
        let name_color = match (b.is_target, scene.target_con) {
            (true, Some([r, g, bl])) => egui::Color32::from_rgb(r, g, bl),
            _ => egui::Color32::WHITE,
        };

        egui::Area::new(egui::Id::new(("npc_label", i)))
            .fixed_pos(egui::pos2(sx - 35.0, sy - 80.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(egui::Color32::from_black_alpha(160))
                    .inner_margin(egui::Margin { left: 4.0, right: 4.0, top: 2.0, bottom: 2.0 })
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(&b.name)
                            .size(12.0)
                            .color(name_color));
                        ui.label(egui::RichText::new(&label_line2)
                            .size(11.0)
                            .color(egui::Color32::WHITE));
                    });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::SceneState;

    // ── #708: loading-screen download-speed line ────────────────────────────────

    #[test]
    fn loading_with_no_zone_names_no_zone() {
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        for _ in 0..3 {
            let output = ctx.run(Default::default(), |ctx| draw_loading(ctx, "", "", None));
            texts = output.shapes.iter().filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            }).collect();
        }
        assert_eq!(texts, ["Entering the world…"]);
    }

    #[test]
    fn floating_text_rises_and_fades_out() {
        let (r0, a0) = floating_text_style(0.0);
        let (r1, a1) = floating_text_style(1.5);
        assert!(r1 > r0);
        assert_eq!(a0, 1.0);
        assert!(a1 < 0.5);
    }

    #[test]
    fn format_download_rate_picks_units_and_labels_avg() {
        // Below 1 MiB/s: KB/s. At/above: MB/s. Both MUST carry "avg" (req 3) so this can never be
        // mistaken for an instantaneous or windowed rate.
        assert_eq!(format_download_rate(2048.0), "2 KB/s avg");
        assert_eq!(format_download_rate(1_572_864.0), "1.5 MB/s avg");
        let low = format_download_rate(512.0);
        assert!(low.ends_with("avg"), "must be labeled: {low}");
        let high = format_download_rate(1_048_576.0 * 3.0);
        assert!(high.ends_with("avg"), "must be labeled: {high}");
    }

    /// Returns true if `s` — a `format_download_rate` output — parses as a zero rate: its leading
    /// whitespace-delimited token parses as `f64` and equals `0.0`. This is a NUMERIC-branch check
    /// only. It does not, and structurally cannot, constrain non-numeric output: any token that
    /// fails to parse (including `"<1"`, but also an empty string or garbage) counts as "not zero"
    /// here. `format_download_rate_never_reads_as_zero_for_a_positive_rate` therefore pins the
    /// sub-1-B/s branch with a separate exact-string assertion instead of routing it through this
    /// helper — see that test.
    fn reads_as_zero(s: &str) -> bool {
        match s.split_whitespace().next() {
            Some(tok) => tok.parse::<f64>().map(|v| v == 0.0).unwrap_or(false),
            None => false,
        }
    }

    #[test]
    fn format_download_rate_never_reads_as_zero_for_a_positive_rate() {
        // #714: `format_download_rate` must hold this invariant over the WHOLE positive-rate
        // domain, not just the unit boundaries someone thought to hand-pick — a rate under
        // ~512 B/s used to floor to "0 KB/s avg" while the transfer was genuinely progressing,
        // which is exactly the false statement #708 banned, wearing a KB/s costume.
        //
        // Two different checks cover the domain, because one helper can't honestly cover both:
        //   - For v >= 1.0 (the B/s, KB/s, and MB/s branches all round a real number), `reads_as_zero`
        //     asserts the leading numeric token isn't literally 0.
        //   - For 0 < v < 1.0 (the sub-1-B/s branch), the output is the fixed literal "<1 B/s avg",
        //     not a rounded number, so it's pinned by exact string equality instead. This is
        //     deliberate: `reads_as_zero` would pass for ANY unparseable string in that branch —
        //     including an empty one — so it cannot be the thing standing between that branch and a
        //     regression. Sweep the domain both deterministically (every unit-boundary neighbor plus
        //     sub-1-B/s and huge-rate extremes) and with a seeded random sweep across magnitude
        //     decades, so the property is checked densely rather than only at chosen points.
        let mut rng = rand::rngs::StdRng::seed_from_u64(0x714);
        use rand::Rng;
        use rand::SeedableRng;

        let assert_not_a_false_zero = |v: f64| {
            let s = format_download_rate(v);
            if v < 1.0 {
                assert_eq!(
                    s, "<1 B/s avg",
                    "sub-1-B/s positive rate {v} must render the fixed '<1 B/s avg' literal, got {s:?}"
                );
            } else {
                assert!(
                    !reads_as_zero(&s),
                    "positive rate {v} formatted as a zero-reading string: {s:?}"
                );
            }
        };

        // Deterministic boundary/edge values, including the exact unit thresholds and their
        // neighbors, plus sub-B/s and huge-rate extremes.
        let fixed: &[f64] = &[
            f64::MIN_POSITIVE,
            1e-300,
            1e-10,
            0.001,
            0.5,
            0.999,
            1.0,
            1.000001,
            2.0,
            511.0,
            512.0,
            513.0,
            1023.0,
            1023.999,
            1024.0,
            1024.000001,
            2000.0,
            1_048_575.0,
            1_048_575.999,
            1_048_576.0,
            1_048_576.000001,
            5_000_000.0,
            1e12,
            f64::MAX,
        ];
        for &v in fixed {
            assert_not_a_false_zero(v);
        }

        // Seeded random sweep across magnitude decades from ~1e-6 to ~1e9 bytes/sec, several
        // samples per decade. Seeded (not `thread_rng`) so a failure is reproducible from the seed
        // alone — every swept branch has a provable minimum non-zero/pinned output, so this isn't
        // guarding against flakiness, only against an unreproducible failure if one ever occurs.
        for decade in -6..=9i32 {
            let lo = 10f64.powi(decade);
            let hi = 10f64.powi(decade + 1);
            for _ in 0..50 {
                let v = rng.gen_range(lo..hi);
                assert_not_a_false_zero(v);
            }
        }
    }

    #[test]
    fn split_status_line_has_no_speed_for_a_plain_phase_string() {
        // Every non-downloading phase writes a plain, single-line status (see app.rs's
        // `set_status`). Without an embedded '\n' there is nothing to split out — a leftover speed
        // from a previous downloading phase is unrepresentable here, not merely absent by chance.
        let (main, speed) = split_status_line("Building collision grid…");
        assert_eq!(main, "Building collision grid…");
        assert_eq!(speed, None, "a single-line phase status must never yield a speed line");
    }

    #[test]
    fn split_status_line_extracts_an_embedded_speed_line() {
        let (main, speed) = split_status_line("Downloading zone 3/9 (1.2 MB)…\n1.4 MB/s avg");
        assert_eq!(main, "Downloading zone 3/9 (1.2 MB)…");
        assert_eq!(speed, Some("1.4 MB/s avg"));
    }

    /// Overlays must render headlessly without panicking on an empty scene.
    #[test]
    fn overlays_draw_headless() {
        let scene = SceneState::default();
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            draw_fps(ctx, 60.0);
            draw_connection_banner(ctx, true);
            draw_loading(ctx, "qeynos", "syncing", Some(0.5));
            // Must also render a status with an embedded speed line without panicking (#708).
            draw_loading(ctx, "qeynos", "Downloading zone 3/9 (1.2 MB)…\n1.4 MB/s avg", Some(0.3));
            draw_debug_overlay(ctx, [1.0, 2.0, 3.0], 90.0, "qeynos", 4);
            draw_labels(
                ctx,
                &scene,
                [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]],
                800,
                600,
                [0.0; 3],
                None,
                true,
            );
        });
    }
}
