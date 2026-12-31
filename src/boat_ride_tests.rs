//! Tests for a character riding a ship: the carry moves the rider with the deck, and the controller
//! grounds on the deck the collision layer reports each frame.

use crate::boat_surfaces::{BoatCarry, ShipDeck, ShipPose};
use crate::lift_ride_tests::{flat_zone, idle};
use crate::movement::{CharacterController, MoveIntent};
use eqoxide_assets::{MeshData, RenderMode};
use eqoxide_renderer::models::ModelBounds;
use eqoxide_zone_geometry::collision::Collision;
use eqoxide_zone_geometry::surface::{SurfaceId, SurfaceLayer};

const DT: f32 = 1.0 / 60.0;

/// A deck 40 units square at height 25, which the ship scale of 1.0 leaves as it is.
fn deck() -> ShipDeck {
    let mesh = MeshData {
        positions: vec![[-20.0, 25.0, -20.0], [20.0, 25.0, -20.0], [20.0, 25.0, 20.0], [-20.0, 25.0, 20.0]],
        normals: vec![[0.0, 1.0, 0.0]; 4], uvs: vec![[0.0, 0.0]; 4],
        indices: vec![0, 1, 2, 0, 2, 3], texture_name: None, base_color: [1.0; 4],
        center: [0.0; 3], render_mode: RenderMode::Opaque, anim: None,
    };
    ShipDeck::from_meshes(&[mesh], ModelBounds { y_bottom: 24.0, y_extent: 100.0, x_center: 0.0, z_center: 0.0 })
}

/// One frame of the loop the app runs: advance the poses, publish the deck, carry the rider by the
/// surface they stood on at the end of the frame before, step, and keep the surface they stand on.
fn frame(
    c: &Collision, deck: &ShipDeck, carry: &mut BoatCarry, ctl: &mut CharacterController,
    rider: &mut Option<SurfaceId>, ship: ShipPose,
) {
    carry.advance(&[ship], DT);
    c.set_surfaces(SurfaceLayer { surfaces: carry.surfaces(deck, &[ship]) });
    ctl.pos = carry.carry(*rider, ctl.pos);
    ctl.step(idle(), DT, c);
    *rider = ctl.standing_on(c);
}

fn ship(pos: [f32; 3], heading: f32) -> ShipPose {
    ShipPose { spawn_id: 7, pos, heading }
}

#[test]
fn a_rider_on_the_deck_sails_with_the_ship() {
    let c = flat_zone();
    let (deck, mut carry, mut rider) = (deck(), BoatCarry::default(), None);
    let mut ctl = CharacterController::new([0.0, -80.0, 25.0]);
    for _ in 0..30 { frame(&c, &deck, &mut carry, &mut ctl, &mut rider, ship([0.0, -80.0, 0.0], 0.0)); }
    assert!(ctl.on_ground && (ctl.pos[2] - 25.0).abs() < 0.05, "setup: {:?}", ctl.pos);

    // ten seconds due north at 10 units per second
    for n in 1..=600 {
        let at = ship([0.0, -80.0 + 10.0 * DT * n as f32, 0.0], 0.0);
        frame(&c, &deck, &mut carry, &mut ctl, &mut rider, at);
        assert!(ctl.on_ground, "left the deck on frame {n}");
        assert!((ctl.pos[1] - at.pos[1]).abs() < 0.2, "frame {n}: rider {} ship {}", ctl.pos[1], at.pos[1]);
    }
    assert_eq!(ctl.standing_on(&c), Some(ship([0.0; 3], 0.0).surface_id()));
}

#[test]
fn a_rider_off_the_deck_is_left_behind() {
    let c = flat_zone();
    let (deck, mut carry, mut rider) = (deck(), BoatCarry::default(), None);
    // 30 units east of the ship, past the 20 unit deck edge, on the floor
    let mut ctl = CharacterController::new([30.0, -80.0, 0.0]);
    for _ in 0..30 { frame(&c, &deck, &mut carry, &mut ctl, &mut rider, ship([0.0, -80.0, 0.0], 0.0)); }
    for n in 1..=300 {
        frame(&c, &deck, &mut carry, &mut ctl, &mut rider, ship([0.0, -80.0 + 10.0 * DT * n as f32, 0.0], 0.0));
    }
    assert!((ctl.pos[0] - 30.0).abs() < 0.01 && (ctl.pos[1] + 80.0).abs() < 0.01, "{:?}", ctl.pos);
}

#[test]
fn a_rider_turns_with_the_ship() {
    let c = flat_zone();
    let (deck, mut carry, mut rider) = (deck(), BoatCarry::default(), None);
    // 10 units east of the ship's origin, which is on the deck
    let mut ctl = CharacterController::new([10.0, -50.0, 25.0]);
    for _ in 0..30 { frame(&c, &deck, &mut carry, &mut ctl, &mut rider, ship([0.0, -50.0, 0.0], 0.0)); }
    // a quarter turn counterclockwise over three seconds
    for n in 1..=180 {
        frame(&c, &deck, &mut carry, &mut ctl, &mut rider, ship([0.0, -50.0, 0.0], 90.0 * n as f32 / 180.0));
    }
    assert!(ctl.pos[0].abs() < 0.05 && (ctl.pos[1] - (-40.0)).abs() < 0.05, "{:?}", ctl.pos);
}

/// A deck at `height` over the eastern half (model z from 0 to 20), with a bulwark along its west
/// edge that reaches 12 units above it when `bulwark` is set.
fn side(height: f32, bulwark: bool) -> ShipDeck {
    let mut positions = vec![[-20.0, height, 0.0], [20.0, height, 0.0], [20.0, height, 20.0], [-20.0, height, 20.0]];
    let mut indices: Vec<u32> = vec![0, 1, 2, 0, 2, 3];
    if bulwark {
        positions.extend([[-20.0, 0.5, 0.0], [20.0, 0.5, 0.0], [20.0, height + 12.0, 0.0], [-20.0, height + 12.0, 0.0]]);
        indices.extend([4, 5, 6, 4, 6, 7]);
    }
    let mesh = MeshData {
        positions, indices, normals: vec![], uvs: vec![], texture_name: None, base_color: [1.0; 4],
        center: [0.0; 3], render_mode: RenderMode::Opaque, anim: None,
    };
    // A model y_bottom of 24 does not move the triangles: the ship is placed at its origin.
    ShipDeck::from_meshes(&[mesh], ModelBounds { y_bottom: 24.0, y_extent: 100.0, x_center: 0.0, z_center: 0.0 })
}

fn walk_east() -> MoveIntent {
    MoveIntent { wish_dir: [1.0, 0.0], speed: 20.0, ..idle() }
}

fn walk_aboard(deck: &ShipDeck) -> CharacterController {
    let c = flat_zone();
    let at = ship([0.0, 0.0, 0.0], 0.0);
    let (mut carry, mut ctl) = (BoatCarry::default(), CharacterController::new([-10.0, 0.0, 0.0]));
    for _ in 0..60 {
        carry.advance(&[at], DT);
        c.set_surfaces(SurfaceLayer { surfaces: carry.surfaces(deck, &[at]) });
        ctl.step(walk_east(), DT, &c);
    }
    ctl
}

/// The native client's walking move skips boats, so a ship's side does not stop a character.
#[test]
fn a_ships_side_does_not_block_walking() {
    let ctl = walk_aboard(&side(25.0, true));
    assert!(ctl.pos[0] > 5.0 && ctl.pos[2].abs() < 0.05, "{:?}", ctl.pos);
}

/// With no side to be blocked by, a deck step within the step height still lifts the walker.
#[test]
fn a_walker_steps_up_onto_a_low_deck() {
    let ctl = walk_aboard(&side(1.8, true));
    assert!(ctl.pos[0] > 5.0 && (ctl.pos[2] - 1.8).abs() < 0.05, "{:?}", ctl.pos);
}

#[test]
fn a_jump_from_the_ground_lands_on_the_deck() {
    let deck = side(4.0, true);
    let c = flat_zone();
    let at = ship([0.0, 0.0, 0.0], 0.0);
    c.set_surfaces(SurfaceLayer { surfaces: BoatCarry::default().surfaces(&deck, &[at]) });
    let mut ctl = CharacterController::new([-6.0, 0.0, 0.0]);
    ctl.step(idle(), DT, &c);
    for i in 0..60 {
        ctl.step(MoveIntent { jump: i == 0, ..walk_east() }, DT, &c);
    }
    assert!(ctl.pos[0] > 5.0 && (ctl.pos[2] - 4.0).abs() < 0.05, "{:?}", ctl.pos);
}

/// A character inside the hull's side is not embedded, so nothing pushes them out of it.
#[test]
fn a_character_inside_a_ships_side_is_not_pushed_out() {
    let c = flat_zone();
    let at = ship([0.0, 0.0, 0.0], 0.0);
    c.set_surfaces(SurfaceLayer { surfaces: BoatCarry::default().surfaces(&side(25.0, true), &[at]) });
    let start = [-0.2, 0.0, 0.0];
    assert!(!c.body_placement(start).is_embedded());
    let mut ctl = CharacterController::new(start);
    for _ in 0..30 { ctl.step(idle(), DT, &c); }
    assert_eq!(ctl.pos, start);
}

/// With no side to be blocked by, a swimmer still climbs onto a deck within the step height.
#[test]
fn a_swimmer_hauls_out_onto_a_low_deck() {
    let mut c = flat_zone();
    c.set_water(Some(std::sync::Arc::new(eqoxide_core::region_map::RegionMap::water_slab(-1.0, 20.0))));
    let at = ship([0.0, 0.0, 0.0], 0.0);
    c.set_surfaces(SurfaceLayer { surfaces: BoatCarry::default().surfaces(&side(19.0, true), &[at]) });
    let mut ctl = CharacterController::new([-6.0, 0.0, 18.0]);
    for _ in 0..60 {
        ctl.step(MoveIntent { want_swim: true, ..walk_east() }, DT, &c);
    }
    assert!(ctl.pos[0] > 2.0 && (ctl.pos[2] - 19.0).abs() < 0.05, "{:?}", ctl.pos);
}

#[test]
fn the_path_check_crosses_a_ships_side() {
    let c = flat_zone();
    let at = ship([0.0, 0.0, 0.0], 0.0);
    c.set_surfaces(SurfaceLayer { surfaces: BoatCarry::default().surfaces(&side(25.0, true), &[at]) });
    let (from, to) = ([-5.0, 0.0, 3.0], [5.0, 0.0, 3.0]);
    assert!(c.path_clear(from, to, 1.0));
    assert!(c.edge_clear(from, to, 1.0, 64.0));
    assert!(c.carrot_los_clear([-5.0, 0.0, 0.0], [5.0, 0.0, 0.0], 1.0));
    assert!(!c.line_clear(from, to, 1.0), "a ship still blocks sight");
}
