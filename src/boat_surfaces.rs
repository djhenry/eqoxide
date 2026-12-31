//! Collision surfaces for ships such as the Freeport ferry, and the carry that moves a rider, and
//! turns them, with the ship under their feet.
//!
//! The collision triangles come from the same glb the renderer draws and are placed with the
//! renderer's own matrix, so the drawn ship and the ship a character collides with never differ.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use eqoxide_assets::{MeshData, RenderMode};
use eqoxide_renderer::camera::entity_model_matrix_static;
use eqoxide_renderer::models::{archetype_correction, static_placement, ModelAsset, ModelBounds};
use eqoxide_zone_geometry::surface::{Surface, SurfaceId, SurfaceKind};

/// The archetype of the ship model, whose glb the deck triangles come from.
pub const SHIP_ARCHETYPE: &str = "ship";

/// Model height above which the mesh is rigging (masts, yards, sails, the crow's nest), which the
/// native collision hull leaves out. Everything below it is the hull, the decks, the rails and the
/// cabins. They are floors and ceilings only: a ship's side does not stop a walking character (see
/// [`eqoxide_zone_geometry::surface::SurfaceKind::blocks_walking`]).
const MAX_SOLID_Y: f32 = 60.0;

/// A ship that moves farther than this in one frame was moved by the server, not by sailing, so
/// its riders are not carried along.
const MAX_CARRY_SHIFT: f32 = 50.0;

/// The [`SurfaceId`] of a ship deck is this plus the spawn id of the ship, which keeps it apart from
/// the door ids of the lift platforms.
const BOAT_ID_BASE: u32 = 0x1_0000;

/// The pose of one ship this frame, in client coordinates `[east, north, up]` and EQ heading
/// degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShipPose {
    pub spawn_id: u32,
    pub pos: [f32; 3],
    pub heading: f32,
}

impl ShipPose {
    /// Returns the id of the deck surface of this ship.
    pub fn surface_id(&self) -> SurfaceId {
        SurfaceId(BOAT_ID_BASE + self.spawn_id)
    }
}

/// Returns the pose of every ship among `billboards`: the entities drawn with the ship model.
pub fn ship_poses(billboards: &[eqoxide_renderer::scene::Billboard]) -> Vec<ShipPose> {
    billboards.iter()
        .filter(|b| eqoxide_renderer::models::race_to_archetype(&b.race) == SHIP_ARCHETYPE)
        .map(|b| ShipPose { spawn_id: b.id, pos: b.pos, heading: b.heading })
        .collect()
}

/// The walkable triangles of a ship model, in the glb's own space, with the bounds the renderer
/// places that model by.
pub struct ShipDeck {
    tris: Vec<[[f32; 3]; 3]>,
    bounds: ModelBounds,
}

impl ShipDeck {
    /// Returns the deck of the ship model in the glb at `path`.
    pub fn load(path: &Path) -> Result<Self> {
        let asset = ModelAsset::load(path)?;
        let bounds = ModelBounds {
            y_bottom: asset.y_bottom, y_extent: asset.y_extent,
            x_center: asset.x_center, z_center: asset.z_center,
        };
        if asset.collision_meshes.is_empty() {
            return Ok(Self::from_meshes(&asset.meshes, bounds));
        }
        Ok(Self::from_hull(&asset.collision_meshes, bounds))
    }

    /// Returns the collider made of the authored collision hull `hull`, every triangle of it: the
    /// native client collides with that hull, not with the drawn mesh, so no cut applies.
    pub fn from_hull(hull: &[MeshData], bounds: ModelBounds) -> Self {
        let mut tris = Vec::new();
        for mesh in hull {
            for idx in mesh.indices.chunks_exact(3) {
                let corner = |i: u32| mesh.positions.get(i as usize).copied();
                let (Some(a), Some(b), Some(c)) = (corner(idx[0]), corner(idx[1]), corner(idx[2])) else { continue };
                tris.push([a, b, c]);
            }
        }
        Self { tris, bounds }
    }

    /// Returns the collider of `meshes`: every opaque triangle below [`MAX_SOLID_Y`], whichever way
    /// it faces, so that the hull and the decks hold a rider.
    pub fn from_meshes(meshes: &[MeshData], bounds: ModelBounds) -> Self {
        let mut tris = Vec::new();
        for mesh in meshes {
            if !matches!(mesh.render_mode, RenderMode::Opaque | RenderMode::Masked) { continue; }
            for idx in mesh.indices.chunks_exact(3) {
                let corner = |i: u32| mesh.positions.get(i as usize).copied();
                let (Some(a), Some(b), Some(c)) = (corner(idx[0]), corner(idx[1]), corner(idx[2])) else { continue };
                if a[1].max(b[1]).max(c[1]) <= MAX_SOLID_Y {
                    tris.push([a, b, c]);
                }
            }
        }
        Self { tris, bounds }
    }

    /// Returns the number of collision triangles.
    pub fn len(&self) -> usize {
        self.tris.len()
    }

    /// Returns the matrix that places the glb at `pose`, the one the renderer draws the ship with.
    fn matrix(&self, pose: &ShipPose) -> glam::Mat4 {
        let placement = static_placement(SHIP_ARCHETYPE, &self.bounds, true);
        glam::Mat4::from_cols_array_2d(&entity_model_matrix_static(
            pose.pos, pose.heading, &placement, archetype_correction(SHIP_ARCHETYPE)))
    }

    /// Returns the deck of one ship at `pose` as a surface moving at `velocity`.
    fn surface(&self, pose: &ShipPose, velocity: [f32; 3]) -> Surface {
        let m = self.matrix(pose);
        let place = |p: [f32; 3]| m.transform_point3(glam::Vec3::from(p)).to_array();
        Surface {
            id: pose.surface_id(),
            kind: SurfaceKind::Boat,
            tris: self.tris.iter().map(|t| [place(t[0]), place(t[1]), place(t[2])]).collect(),
            velocity,
        }
    }
}

/// Tracks the poses of the ships over frames, for the velocity of each deck and for the carry of
/// a rider.
#[derive(Default)]
pub struct BoatCarry {
    before: HashMap<SurfaceId, ShipPose>,
    now: HashMap<SurfaceId, ShipPose>,
    velocity: HashMap<SurfaceId, [f32; 3]>,
}

impl BoatCarry {
    /// Records the poses of this frame, keeping those of the frame before.
    pub fn advance(&mut self, ships: &[ShipPose], dt: f32) {
        self.before = std::mem::take(&mut self.now);
        self.now = ships.iter().map(|s| (s.surface_id(), *s)).collect();
        self.velocity = self.now.iter()
            .filter_map(|(id, cur)| {
                let prev = self.before.get(id)?;
                if dt <= 0.0 { return Some((*id, [0.0; 3])); }
                Some((*id, [
                    (cur.pos[0] - prev.pos[0]) / dt,
                    (cur.pos[1] - prev.pos[1]) / dt,
                    (cur.pos[2] - prev.pos[2]) / dt,
                ]))
            })
            .collect();
    }

    /// Returns the decks of `ships` as surfaces at the poses of the last [`BoatCarry::advance`].
    pub fn surfaces(&self, deck: &ShipDeck, ships: &[ShipPose]) -> Vec<Surface> {
        let mut out: Vec<Surface> = ships.iter()
            .map(|s| deck.surface(s, self.velocity.get(&s.surface_id()).copied().unwrap_or([0.0; 3])))
            .collect();
        out.sort_by_key(|s| s.id);
        out
    }

    /// Returns how many degrees of heading the ship `standing_on` turned between its previous pose
    /// and its current one, which is how far its rider turns with it. Zero when the rider is not on
    /// a ship, or the ship was moved by the server.
    pub fn turn(&self, standing_on: Option<SurfaceId>) -> f32 {
        let Some(id) = standing_on else { return 0.0 };
        let (Some(prev), Some(cur)) = (self.before.get(&id), self.now.get(&id)) else { return 0.0 };
        if (cur.pos[0] - prev.pos[0]).hypot(cur.pos[1] - prev.pos[1]) > MAX_CARRY_SHIFT { return 0.0; }
        (cur.heading - prev.heading + 180.0).rem_euclid(360.0) - 180.0
    }

    /// Returns where a rider at `rider` ends up when the ship they stand on, `standing_on`, moved
    /// from its previous pose to its current one: it shifts by the ship's translation and swings
    /// around the ship's origin by the ship's turn. The height is left to the floor probe.
    pub fn carry(&self, standing_on: Option<SurfaceId>, rider: [f32; 3]) -> [f32; 3] {
        let Some(id) = standing_on else { return rider };
        let (Some(prev), Some(cur)) = (self.before.get(&id), self.now.get(&id)) else { return rider };
        let shift = (cur.pos[0] - prev.pos[0]).hypot(cur.pos[1] - prev.pos[1]);
        if shift > MAX_CARRY_SHIFT { return rider; }
        let turn = (cur.heading - prev.heading).to_radians();
        let (sin, cos) = turn.sin_cos();
        let (dx, dy) = (rider[0] - prev.pos[0], rider[1] - prev.pos[1]);
        [
            cur.pos[0] + dx * cos - dy * sin,
            cur.pos[1] + dx * sin + dy * cos,
            rider[2],
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eqoxide_assets::RenderMode;

    fn bounds() -> ModelBounds {
        ModelBounds { y_bottom: 24.0, y_extent: 100.0, x_center: 0.0, z_center: 0.0 }
    }

    /// A one-triangle mesh at model height `y` whose normals point `ny` in y.
    fn tri_at(y: f32, ny: f32) -> MeshData {
        MeshData {
            positions: vec![[10.0, y, 4.0], [10.0, y, 5.0], [11.0, y, 4.0]],
            normals: vec![[0.0, ny, 0.0]; 3], uvs: vec![[0.0, 0.0]; 3], indices: vec![0, 1, 2],
            texture_name: None, base_color: [1.0; 4], center: [0.0; 3],
            render_mode: RenderMode::Opaque, anim: None,
        }
    }

    fn deck() -> ShipDeck {
        ShipDeck::from_meshes(&[tri_at(25.0, 1.0)], bounds())
    }

    fn billboard(id: u32, race: &str, pos: [f32; 3], heading: f32) -> eqoxide_renderer::scene::Billboard {
        eqoxide_renderer::scene::Billboard {
            id, pos, level: 1, hp_pct: 100.0, is_target: false, dead: false,
            name: format!("npc{id}"), race: race.into(), action: "idle".into(), heading,
            equipment: [0; 9], equipment_tint: [[0; 3]; 9], gender: 0, face: 0, hairstyle: 0,
            haircolor: 0, beard_color: 0, beard: 0, eye_color1: 0, eye_color2: 0, floating: true, gait: None, untargetable: false,
        }
    }

    #[test]
    fn only_ships_have_a_deck() {
        let all = [
            billboard(1, "SHP", [1.0, 2.0, 3.0], 90.0),  // the ferry
            billboard(2, "BOT", [0.0; 3], 0.0),          // a rowboat
            billboard(3, "HUM", [0.0; 3], 0.0),
        ];
        assert_eq!(ship_poses(&all), vec![pose(1, [1.0, 2.0, 3.0], 90.0)]);
    }

    fn pose(id: u32, pos: [f32; 3], heading: f32) -> ShipPose {
        ShipPose { spawn_id: id, pos, heading }
    }

    #[test]
    fn the_collider_is_the_whole_solid_mesh_below_the_rigging() {
        let meshes = [
            tri_at(25.0, 1.0),   // main deck
            tri_at(25.0, -1.0),  // its underside: the hull is solid from below too
            tri_at(5.0, 1.0),    // hull interior
            tri_at(91.0, 1.0),   // crow's nest: rigging, not collision
        ];
        assert_eq!(ShipDeck::from_meshes(&meshes, bounds()).len(), 3);
    }

    #[test]
    fn a_wall_is_collision() {
        let mut wall = tri_at(30.0, 0.0);
        wall.positions = vec![[10.0, 20.0, 4.0], [10.0, 40.0, 4.0], [10.0, 20.0, 9.0]];
        assert_eq!(ShipDeck::from_meshes(&[wall], bounds()).len(), 1);
    }

    #[test]
    fn the_authored_hull_is_all_collision_with_no_cut_or_mode_filter() {
        let mut high = tri_at(90.0, 1.0);
        high.render_mode = RenderMode::Blend;
        assert_eq!(ShipDeck::from_hull(&[tri_at(30.0, 1.0), high], bounds()).len(), 2);
    }

    #[test]
    fn a_hull_triangle_with_a_bad_index_is_dropped_not_a_panic() {
        let mut bad = tri_at(30.0, 1.0);
        bad.indices = vec![0, 1, 9];
        assert_eq!(ShipDeck::from_hull(&[bad], bounds()).len(), 0);
    }

    #[test]
    fn a_see_through_surface_is_not_collision() {
        let mut sail = tri_at(30.0, 1.0);
        sail.render_mode = RenderMode::Blend;
        assert_eq!(ShipDeck::from_meshes(&[sail], bounds()).len(), 0);
    }

    #[test]
    fn a_deck_triangle_is_placed_where_the_renderer_draws_the_model() {
        // The model-to-world mapping at heading 0: model x runs north, model z runs east, model y
        // runs up, at the ship scale and about the ship's position.
        let s = deck().surface(&pose(7, [100.0, 200.0, -5.0], 0.0), [0.0; 3]);
        let scale = eqoxide_renderer::models::archetype_scale(SHIP_ARCHETYPE);
        let v = s.tris[0][0];
        assert!((v[0] - (100.0 + 4.0 * scale)).abs() < 1e-3, "east {v:?}");
        assert!((v[1] - (200.0 + 10.0 * scale)).abs() < 1e-3, "north {v:?}");
        assert!((v[2] - (-5.0 + 25.0 * scale)).abs() < 1e-3, "up {v:?}");
        assert_eq!(s.id, SurfaceId(BOAT_ID_BASE + 7));
        assert_eq!(s.kind, SurfaceKind::Boat);
    }

    #[test]
    fn the_deck_follows_the_ship() {
        let d = deck();
        let a = d.surface(&pose(7, [0.0, 0.0, 0.0], 0.0), [0.0; 3]).tris[0][0];
        let b = d.surface(&pose(7, [30.0, 40.0, 0.0], 0.0), [0.0; 3]).tris[0][0];
        assert!((b[0] - a[0] - 30.0).abs() < 1e-3 && (b[1] - a[1] - 40.0).abs() < 1e-3);
    }

    #[test]
    fn velocity_is_the_pose_change_over_the_frame() {
        let mut c = BoatCarry::default();
        c.advance(&[pose(7, [0.0, 0.0, 0.0], 0.0)], 0.1);
        c.advance(&[pose(7, [1.0, 2.0, 0.0], 0.0)], 0.5);
        let s = c.surfaces(&deck(), &[pose(7, [1.0, 2.0, 0.0], 0.0)]);
        assert_eq!(s[0].velocity, [2.0, 4.0, 0.0]);
    }

    #[test]
    fn a_ship_seen_for_the_first_time_is_at_rest() {
        let mut c = BoatCarry::default();
        c.advance(&[pose(7, [5.0, 5.0, 0.0], 0.0)], 0.1);
        assert_eq!(c.surfaces(&deck(), &[pose(7, [5.0, 5.0, 0.0], 0.0)])[0].velocity, [0.0; 3]);
    }

    fn sailed(from: ShipPose, to: ShipPose) -> BoatCarry {
        let mut c = BoatCarry::default();
        c.advance(&[from], 0.1);
        c.advance(&[to], 0.1);
        c
    }

    #[test]
    fn a_rider_moves_with_the_ship_they_stand_on() {
        let c = sailed(pose(7, [0.0, 0.0, 0.0], 0.0), pose(7, [3.0, -2.0, 0.0], 0.0));
        let p = c.carry(Some(SurfaceId(BOAT_ID_BASE + 7)), [10.0, 5.0, 8.0]);
        assert!((p[0] - 13.0).abs() < 1e-4 && (p[1] - 3.0).abs() < 1e-4 && p[2] == 8.0, "{p:?}");
    }

    #[test]
    fn a_rider_swings_around_the_ship_when_it_turns() {
        // 90 degrees of heading is a quarter turn counterclockwise: a rider east of the ship ends
        // north of it.
        let c = sailed(pose(7, [100.0, 100.0, 0.0], 0.0), pose(7, [100.0, 100.0, 0.0], 90.0));
        let p = c.carry(Some(SurfaceId(BOAT_ID_BASE + 7)), [110.0, 100.0, 3.0]);
        assert!((p[0] - 100.0).abs() < 1e-3 && (p[1] - 110.0).abs() < 1e-3, "{p:?}");
    }

    #[test]
    fn a_rider_turns_with_the_ship_by_the_ships_turn() {
        let c = sailed(pose(7, [0.0; 3], 350.0), pose(7, [1.0, 0.0, 0.0], 10.0));
        let id = Some(SurfaceId(BOAT_ID_BASE + 7));
        assert!((c.turn(id) - 20.0).abs() < 1e-4, "across the wrap: {}", c.turn(id));
        assert_eq!(c.turn(None), 0.0);
        let moved = sailed(pose(7, [0.0; 3], 0.0), pose(7, [400.0, 0.0, 0.0], 90.0));
        assert_eq!(moved.turn(id), 0.0, "a ship the server moved turns nobody");
    }

    #[test]
    fn a_rider_off_the_ship_stays_put() {
        let c = sailed(pose(7, [0.0, 0.0, 0.0], 0.0), pose(7, [3.0, 0.0, 0.0], 0.0));
        assert_eq!(c.carry(None, [1.0, 2.0, 3.0]), [1.0, 2.0, 3.0]);
        assert_eq!(c.carry(Some(SurfaceId(5)), [1.0, 2.0, 3.0]), [1.0, 2.0, 3.0], "a lift, not a ship");
    }

    #[test]
    fn a_ship_the_server_moved_does_not_fling_its_rider() {
        let c = sailed(pose(7, [0.0, 0.0, 0.0], 0.0), pose(7, [400.0, 0.0, 0.0], 0.0));
        assert_eq!(c.carry(Some(SurfaceId(BOAT_ID_BASE + 7)), [1.0, 0.0, 3.0]), [1.0, 0.0, 3.0]);
    }

    #[test]
    fn a_ship_seen_for_the_first_time_carries_nobody() {
        let mut c = BoatCarry::default();
        c.advance(&[pose(7, [50.0, 0.0, 0.0], 0.0)], 0.1);
        assert_eq!(c.carry(Some(SurfaceId(BOAT_ID_BASE + 7)), [1.0, 0.0, 3.0]), [1.0, 0.0, 3.0]);
    }

    #[test]
    fn a_ship_that_left_carries_nobody() {
        let mut c = BoatCarry::default();
        c.advance(&[pose(7, [0.0, 0.0, 0.0], 0.0)], 0.1);
        c.advance(&[], 0.1);
        assert_eq!(c.carry(Some(SurfaceId(BOAT_ID_BASE + 7)), [1.0, 0.0, 3.0]), [1.0, 0.0, 3.0]);
    }

    /// The carry must turn a rider the way the renderer turns the drawn deck: a deck point placed at
    /// the old pose and carried to the new one lands where the deck point is drawn at the new pose.
    /// This ties the carry direction to `entity_model_matrix_static` and not to its own tests.
    #[test]
    fn the_carry_follows_the_deck_the_renderer_draws() {
        let bounds = ModelBounds { y_bottom: 24.0, y_extent: 100.0, x_center: 3.0, z_center: -2.0 };
        let deck = ShipDeck::from_meshes(&[tri_at(25.0, 1.0)], bounds);
        let deck_point = |at: &ShipPose| deck.surface(at, [0.0; 3]).tris[0][1];
        for (h0, h1) in [(0.0, 30.0), (100.0, 70.0), (250.0, 251.0), (359.0, 1.0), (2.0, 358.0)] {
            let (p0, p1) = (pose(7, [100.0, -40.0, 5.0], h0), pose(7, [103.0, -38.0, 5.0], h1));
            let mut c = BoatCarry::default();
            c.advance(&[p0], 0.1);
            c.advance(&[p1], 0.1);
            let carried = c.carry(Some(p0.surface_id()), deck_point(&p0));
            let drawn = deck_point(&p1);
            assert!((carried[0] - drawn[0]).abs() < 1e-3 && (carried[1] - drawn[1]).abs() < 1e-3,
                "heading {h0} to {h1}: carried {carried:?}, drawn {drawn:?}");
        }
    }

    /// The same deck point at the two poses differs, so the test above cannot pass by a no-op carry.
    #[test]
    fn a_turn_moves_the_drawn_deck_point() {
        let deck = deck();
        let a = deck.surface(&pose(7, [0.0; 3], 0.0), [0.0; 3]).tris[0][1];
        let b = deck.surface(&pose(7, [0.0; 3], 30.0), [0.0; 3]).tris[0][1];
        assert!((a[0] - b[0]).hypot(a[1] - b[1]) > 1.0, "{a:?} {b:?}");
    }

    /// The real galleon: its main deck must stand at the Freeport pier, which is 28 units above the
    /// ferry's z (pier -56, ferry -84), and the crow's nests must be left out.
    #[test]
    #[ignore = "needs ship.glb: set $EQOXIDE_ZONE_ASSETS to a local baked-asset models dir"]
    fn the_real_ship_deck_meets_the_pier() {
        let dir = std::env::var("EQOXIDE_ZONE_ASSETS").expect("EQOXIDE_ZONE_ASSETS");
        let glb = Path::new(&dir).join("ship.glb");
        let deck = ShipDeck::load(&glb).unwrap();
        let hull = ModelAsset::load(&glb).unwrap().collision_meshes;
        let hull_tris: usize = hull.iter().map(|m| m.indices.len() / 3).sum();
        assert_eq!(deck.len(), if hull.is_empty() { deck.len() } else { hull_tris },
            "the collider is the baked hull when there is one");
        assert!(deck.len() > 500, "{} collision triangles", deck.len());
        let s = deck.surface(&pose(7, [0.0, 0.0, 0.0], 0.0), [0.0; 3]);
        let (lo, hi) = s.tris.iter().flatten()
            .fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v[2]), hi.max(v[2])));
        println!("collider {} tris, world z {lo:.2}..{hi:.2}, center {:?}", s.tris.len(), s.center());
        // A floor at the height of the pier, which is 28 above the ship origin.
        let floor_at_pier = s.tris.iter().any(|t| {
            let z = (t[0][2] + t[1][2] + t[2][2]) / 3.0;
            (z - 28.0).abs() <= 5.0 && t.iter().all(|v| (v[2] - z).abs() < 1.0)
        });
        assert!(floor_at_pier, "no flat floor near the pier height");
        assert!(lo < 0.0, "the hull reaches below the waterline: {lo}");
        // With a hull baked in, the collider is the authored `col_shi.mod` (721 triangles), not the
        // 2212 triangles of the drawn mesh below the rigging. A glb baked before that has neither.
        if !hull.is_empty() {
            assert!(hi > 100.0, "the authored hull includes the masts and cabins: {hi}");
        } else {
            assert!(hi < 70.0, "the rigging is left out: {hi}");
        }
        let at_dock = deck.surface(&pose(7, [-1084.0, -32.0, -84.0], 168.57), [0.0; 3]);
        let ext = |i: usize| at_dock.tris.iter().flatten()
            .fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v[i]), hi.max(v[i])));
        println!("at the dock x {:?} y {:?} z {:?}", ext(0), ext(1), ext(2));
        for heading in [90.0, 270.0] {
            let oot = deck.surface(&pose(7, [-9195.9, 216.5, -17.9], heading), [0.0; 3]);
            let e = |i: usize| oot.tris.iter().flatten()
                .fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v[i]), hi.max(v[i])));
            println!("oot spawn heading {heading}: x {:?} y {:?} z {:?}", e(0), e(1), e(2));
        }
    }
}
