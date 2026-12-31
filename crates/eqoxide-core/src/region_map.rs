//! EQEmu zone BSP region map (`.wtr`) loader + point query.
//!
//! The zone WLD's BSP classifies every point into a region type — used here for two things:
//! swimming (let navigation descend through water where there's no walkable connection) and
//! **zone-line crossing** (detect when the player stands in a `DRNTP` zone-line trigger region).
//!
//! Format: 10-byte magic `"EQEMUWATER"`, u32 version, u32 node_count, then `node_count` fixed
//! records. A point's leaf is found by walking the tree from node 1 (1-based). Region types
//! (EQEmu water_map.h): Normal=0, Water=1, Lava=2, ZoneLine=3, PVP=4, Slime=5, VWater(icy)=7.
//! - **v1** record = 36 bytes: `i32 node_number; f32 normal[3]; f32 split; i32 region; i32 special;
//!   i32 left; i32 right`.
//! - **v2** record = 40 bytes: v1 + trailing `i32 zone_line_index` — the zone-point index of a
//!   zone-line leaf (0 otherwise), which the asset server decodes from the `DRNTP00255<index>_ZONE`
//!   region name. That index matches the `OP_SendZonepoints` `iterator` field, so the client can
//!   resolve where a zone line leads. Both versions are accepted (v1 → every index reads as 0).
//!
//! EQEmu's version 2 uses the same header with 52-byte oriented region records.
//! Its nonempty payloads require a separate reader. Both layouts use the same
//! empty header for a map with zero records.
//!
//! NOTE the coordinate swap: EQEmu queries the BSP with `(y, x, z)` (see WaterMapV1::ReturnRegionType),
//! so our `is_water(server_x, server_y, server_z)` passes `(server_y, server_x, server_z)` as the
//! BSP location to match the server's classification exactly.

use std::path::Path;

/// EQEmu region type for a zone-line region.
const REGION_ZONE_LINE: i32 = 3;

/// **Why a zone's `.wtr` region data is NOT available** — the fact the old lossy
/// `RegionMap::load`'s `Option` threw away (#762; that function is now deleted, #803).
///
/// A `None` from the old loader collapsed five different facts into one value: *there is no file*,
/// *the file is there but couldn't be read* (permission error, bad mount, a directory in its
/// place), *the file is not region data*, *this build cannot read that version*, *the file is
/// truncated*. Worse, every caller then stored that `None` on a collision grid, where it stops
/// being an absence and becomes an **answer**: the zone reads as having no water anywhere and no
/// zone-line regions anywhere. A measurement over such a grid reports `0` water events — a
/// confident claim, made without ever consulting any water data, and indistinguishable from a
/// perfect score.
///
/// So the load failure is a VALUE now. [`RegionMap::try_load`] returns it; carry it (see
/// `eqoxide_zone_geometry::water_grid::ZoneWater`) rather than discarding it into a `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegionLoadError {
    /// No readable `.wtr` at `<dir>/<zone>.wtr` — specifically, `std::fs::read` failed with
    /// `ErrorKind::NotFound`. **This is the #762 case** — the one that used to read as "this zone
    /// has no water".
    Missing,
    /// `std::fs::read` failed for a reason OTHER than "not found" — a permission error, a corrupt
    /// mount, a directory sitting where the file should be. Round-2 finding (N1): collapsing this
    /// into `Missing` reports "this zone has no water data" for a fact that isn't that at all — the
    /// exact substitution #762 exists to kill, one level up. Carries the raw `io::ErrorKind` so the
    /// message names what actually happened.
    Unreadable(std::io::ErrorKind),
    /// The file exists but is not region data: shorter than the 18-byte header (10-byte magic + u32
    /// version + u32 node count), or wrong magic.
    NotRegionData,
    /// A `.wtr` format version this build cannot read (only v1 and v2 are supported).
    UnsupportedVersion(u32),
    /// The payload has EQEmu's 52-byte oriented region layout.
    UnsupportedOrientedBoxes { declared_regions: usize },
    /// The v2 payload size matches neither complete layout.
    UnexpectedV2Length { declared_records: usize, bytes: usize },
    /// The header declares more BSP nodes than the file actually carries.
    Truncated { declared_nodes: usize, bytes: usize },
}

impl std::fmt::Display for RegionLoadError {
    // Deliberately names no path: these strings land in logs, corpus tables and PR bodies, and the
    // repo is public (the zone + the failure kind are the whole diagnostic anyway).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(f, "no .wtr file for this zone"),
            Self::Unreadable(kind) => write!(f, ".wtr present but unreadable ({kind:?}), not confirmed absent"),
            Self::NotRegionData => write!(f, ".wtr present but not region data (bad magic/header)"),
            Self::UnsupportedVersion(v) => write!(f, ".wtr is v{v}; only v1/v2 are supported"),
            Self::UnsupportedOrientedBoxes { declared_regions } =>
                write!(f, ".wtr v2 carries {declared_regions} oriented regions and requires an EQEmu oriented-map reader"),
            Self::UnexpectedV2Length { declared_records, bytes } =>
                write!(f, ".wtr v2 declares {declared_records} records with an unexpected file length of {bytes} bytes"),
            Self::Truncated { declared_nodes, bytes } =>
                write!(f, ".wtr is truncated: header declares {declared_nodes} BSP nodes, file is {bytes} bytes"),
        }
    }
}

/// **Why a collision grid has no region data to answer from** — the fact a `None` water slot used
/// to throw away (#803).
///
/// [`RegionLoadError`] says why a `.wtr` *load* failed. This says why a grid cannot answer a
/// water/zone-line question at all, which is strictly larger: it also covers the grid that was
/// never handed any region data in the first place (a synthetic test scene, or a grid read before
/// the zone's `.wtr` was consulted). Both are **absences**, and neither is a fact about the world —
/// but the code they feed used to turn them into one, because
/// `Collision::zone_line_indices()` answered an empty `Vec` in every case and
/// `/v1/observe/zone_exits` published that as `[]` with 200 OK.
///
/// `[]` is also the true, common answer for a zone that genuinely has no zone lines, so the agent
/// could not tell the two apart — and exits are the only way out of a zone. Carrying the reason
/// here is what lets the endpoint refuse instead of inventing an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegionDataAbsent {
    /// No region data was ever attached to this collision grid — nothing was loaded and nothing
    /// failed. A grid in this state has not been *asked* about the zone's `.wtr`, so any water or
    /// zone-line answer off it is about nothing.
    NotAttached,
    /// The zone's `.wtr` was consulted and did not load. Carries the loader's own verdict.
    LoadFailed(RegionLoadError),
}

impl RegionDataAbsent {
    /// The machine-readable `reason` an agent reads off a refusal. Distinct per cause on purpose:
    /// "the file isn't there" and "the file is truncated" call for different operator action
    /// (re-sync the asset pack vs. re-bake it), and collapsing them would repeat the substitution
    /// this type exists to kill one level up.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NotAttached => "region_data_not_attached",
            Self::LoadFailed(e) => match e {
                RegionLoadError::Missing            => "region_data_missing",
                RegionLoadError::Unreadable(_)      => "region_data_unreadable",
                RegionLoadError::NotRegionData      => "region_data_not_region_data",
                RegionLoadError::UnsupportedVersion(_) => "region_data_unsupported_version",
                RegionLoadError::UnsupportedOrientedBoxes { .. } => "region_data_unsupported_oriented_boxes",
                RegionLoadError::UnexpectedV2Length { .. } => "region_data_unexpected_v2_length",
                RegionLoadError::Truncated { .. }   => "region_data_truncated",
            },
        }
    }
}

impl std::fmt::Display for RegionDataAbsent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAttached =>
                write!(f, "no region data has been attached to this collision grid"),
            Self::LoadFailed(e) => write!(f, "{e}"),
        }
    }
}

#[derive(Clone, Copy)]
struct BspNode {
    normal: [f32; 3],
    split:  f32,
    special: i32,
    left:   i32,
    right:  i32,
    /// v2: zone-point index for a zone-line leaf (`special == 3`); 0 otherwise.
    zone_line_index: i32,
}

pub struct RegionMap {
    nodes: Vec<BspNode>,
}

// Concise on purpose: a `{:?}` on a real zone map would dump tens of thousands of BSP nodes. What a
// reader actually needs is "there IS a map, and it read this much" — the thing #762's `None` hid.
impl std::fmt::Debug for RegionMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RegionMap({} BSP nodes)", self.nodes.len())
    }
}

impl RegionMap {
    /// Test-only: a map where everything below `top_z` is water (two-leaf BSP split on z).
    /// Lets nav tests exercise swim edges without a real `.wtr` file.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn flat_below(top_z: f32) -> RegionMap {
        RegionMap { nodes: vec![
            // node 1: dist = z - top_z; above → leaf 2 (dry), below → leaf 3 (water)
            BspNode { normal: [0.0, 0.0, 1.0], split: -top_z, special: 0, left: 2, right: 3, zone_line_index: 0 },
            BspNode { normal: [0.0; 3], split: 0.0, special: 0, left: 0, right: 0, zone_line_index: 0 },
            BspNode { normal: [0.0; 3], split: 0.0, special: 1, left: 0, right: 0, zone_line_index: 0 },
        ]}
    }

    /// Test-only: water only inside the XY box `[n0,n1] x [e0,e1]` and below `top_z` — everywhere
    /// else (including below `top_z` outside the box) reads as dry. Unlike `flat_below` (a single
    /// z-split, water at that depth EVERYWHERE), this lets a nav test build a spatially bounded
    /// pond so swim edges can't misfire against unrelated dry terrain elsewhere in the scene.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn box_below(n0: f32, n1: f32, e0: f32, e1: f32, top_z: f32) -> RegionMap {
        let dry   = BspNode { normal: [0.0; 3], split: 0.0, special: 0, left: 0, right: 0, zone_line_index: 0 };
        let water = BspNode { normal: [0.0; 3], split: 0.0, special: 1, left: 0, right: 0, zone_line_index: 0 };
        RegionMap { nodes: vec![
            // 1: north >= n0 → 2, else dry(6)
            BspNode { normal: [1.0, 0.0, 0.0], split: -n0, special: 0, left: 2, right: 6, zone_line_index: 0 },
            // 2: north <= n1 → 3, else dry(6)
            BspNode { normal: [-1.0, 0.0, 0.0], split: n1, special: 0, left: 3, right: 6, zone_line_index: 0 },
            // 3: east >= e0 → 4, else dry(6)
            BspNode { normal: [0.0, 1.0, 0.0], split: -e0, special: 0, left: 4, right: 6, zone_line_index: 0 },
            // 4: east <= e1 → 5, else dry(6)
            BspNode { normal: [0.0, -1.0, 0.0], split: e1, special: 0, left: 5, right: 6, zone_line_index: 0 },
            // 5: up < top_z → water(7), else dry(6)
            BspNode { normal: [0.0, 0.0, 1.0], split: -top_z, special: 0, left: 6, right: 7, zone_line_index: 0 },
            dry,   // 6
            water, // 7
        ]}
    }

    /// Test-only: water in the SLAB `bottom_z ..= top_z` — bounded BELOW as well as above. This is
    /// the shape real `.wtr` water actually has, and the shape that matters: a water volume's lower
    /// bound need not meet the floor beneath it (the qcat spawn shaft's floor is at -69.97 while its
    /// water starts at -69.5), so a character standing on that floor has its FEET outside the water
    /// while its body is submerged. `flat_below` cannot express that — it makes everything below the
    /// surface wet, which silently hides the bug (#329).
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn water_slab(bottom_z: f32, top_z: f32) -> RegionMap {
        RegionMap { nodes: vec![
            // 1: z < top_z → 2, else dry(3)
            BspNode { normal: [0.0, 0.0, 1.0], split: -top_z, special: 0, left: 3, right: 2, zone_line_index: 0 },
            // 2: z > bottom_z → water(4), else dry(3)
            BspNode { normal: [0.0, 0.0, 1.0], split: -bottom_z, special: 0, left: 4, right: 3, zone_line_index: 0 },
            BspNode { normal: [0.0; 3], split: 0.0, special: 0, left: 0, right: 0, zone_line_index: 0 }, // 3 dry
            BspNode { normal: [0.0; 3], split: 0.0, special: 1, left: 0, right: 0, zone_line_index: 0 }, // 4 water
        ]}
    }

    /// Test-only: SEVERAL independent water AABBs, each with its own surface height — the shape a
    /// real `.wtr` has wherever two water volumes with DIFFERENT surfaces sit side by side (a
    /// lidded pocket next to an open shaft; a stepped canal). Neither [`water_slab`] (one global
    /// z-slab) nor [`box_below`] (one XY box, unbounded below) can express that, and it is exactly
    /// the situation the swim-capability claims are about: a swimmer moving LATERALLY crosses from
    /// one surface to another and buoyancy re-reads the surface at its new position (#648/#649).
    ///
    /// Each box is `[n0, n1, e0, e1, zbot, ztop]` in server coords (north, east, up). Boxes are
    /// tested in order and the FIRST containing box wins; everywhere outside every box reads dry.
    ///
    /// The tree is a CHAIN (box 1's six planes, falling through to box 2's, …), so a later box's
    /// subtree is entered from several parents and [`water_region_aabbs`](Self::water_region_aabbs)
    /// reports it more than once, some of them zero-width slivers. That is the safe direction and
    /// the same one real `.wtr` BSPs already put that method in: a LOOSE or duplicated AABB costs
    /// the water-span-grid builder TIME, never correctness, because it confirms every candidate
    /// column with `is_water`. What is guaranteed here is COVERAGE — every wet point lies inside at
    /// least one reported AABB — and `is_water`/`surface_z`, which are exact.
    ///
    /// Keep query points off the exact face planes — the BSP walk treats a `dist == 0.0` as a
    /// degenerate node and answers `None` (dry), same as every other constructor here.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn water_boxes(boxes: &[[f32; 6]]) -> RegionMap {
        let k = boxes.len() as i32;
        let dry_leaf = 6 * k + 1;
        let mut nodes: Vec<BspNode> = Vec::with_capacity((6 * k + 1 + k) as usize);
        for (i, b) in boxes.iter().enumerate() {
            let i = i as i32;
            let [n0, n1, e0, e1, zbot, ztop] = *b;
            let water_leaf = dry_leaf + 1 + i;
            // Outside ANY plane of this box → try the next box, or dry if this was the last.
            let out = if i + 1 < k { 6 * (i + 1) + 1 } else { dry_leaf };
            // leaf_at swaps to (north, east, z), so normal = [north, east, z].
            let planes: [([f32; 3], f32); 6] = [
                ([1.0, 0.0, 0.0], -n0),    // north >= n0
                ([-1.0, 0.0, 0.0], n1),    // north <= n1
                ([0.0, 1.0, 0.0], -e0),    // east  >= e0
                ([0.0, -1.0, 0.0], e1),    // east  <= e1
                ([0.0, 0.0, 1.0], -zbot),  // z     >= zbot
                ([0.0, 0.0, -1.0], ztop),  // z     <= ztop
            ];
            for (p, (normal, split)) in planes.into_iter().enumerate() {
                let inside = if p < 5 { 6 * i + 2 + p as i32 } else { water_leaf };
                nodes.push(BspNode { normal, split, special: 0, left: inside, right: out, zone_line_index: 0 });
            }
        }
        nodes.push(BspNode { normal: [0.0; 3], split: 0.0, special: 0, left: 0, right: 0, zone_line_index: 0 }); // dry
        for _ in boxes {
            nodes.push(BspNode { normal: [0.0; 3], split: 0.0, special: 1, left: 0, right: 0, zone_line_index: 0 });
        }
        RegionMap { nodes }
    }

    /// Test-only: SEVERAL zone-line (`DRNTP`) boxes, each with its OWN index — the shape a real
    /// zone with a MIX of resolvable and index-0 lines has (qeynos: a resolvable catacombs line
    /// next to index-0 gate lines, #683/#672). Each entry is `([n0, n1, e0, e1, zbot, ztop], index)`
    /// in server coords; boxes are tested in order (first containing box wins), everywhere outside
    /// every box reads dry. Same chain construction as [`water_boxes`] — see its doc for the
    /// duplicate-AABB caveat (safe direction; every candidate is `zone_line_at`-validated).
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn zone_line_boxes(boxes: &[([f32; 6], i32)]) -> RegionMap {
        let k = boxes.len() as i32;
        let dry_leaf = 6 * k + 1;
        let mut nodes: Vec<BspNode> = Vec::with_capacity((6 * k + 1 + k) as usize);
        for (i, (b, _)) in boxes.iter().enumerate() {
            let i = i as i32;
            let [n0, n1, e0, e1, zbot, ztop] = *b;
            let zl_leaf = dry_leaf + 1 + i;
            // Outside ANY plane of this box → try the next box, or dry if this was the last.
            let out = if i + 1 < k { 6 * (i + 1) + 1 } else { dry_leaf };
            // leaf_at swaps to (north, east, z), so normal = [north, east, z].
            let planes: [([f32; 3], f32); 6] = [
                ([1.0, 0.0, 0.0], -n0),    // north >= n0
                ([-1.0, 0.0, 0.0], n1),    // north <= n1
                ([0.0, 1.0, 0.0], -e0),    // east  >= e0
                ([0.0, -1.0, 0.0], e1),    // east  <= e1
                ([0.0, 0.0, 1.0], -zbot),  // z     >= zbot
                ([0.0, 0.0, -1.0], ztop),  // z     <= ztop
            ];
            for (p, (normal, split)) in planes.into_iter().enumerate() {
                let inside = if p < 5 { 6 * i + 2 + p as i32 } else { zl_leaf };
                nodes.push(BspNode { normal, split, special: 0, left: inside, right: out, zone_line_index: 0 });
            }
        }
        nodes.push(BspNode { normal: [0.0; 3], split: 0.0, special: 0, left: 0, right: 0, zone_line_index: 0 }); // dry
        for (_, index) in boxes {
            nodes.push(BspNode { normal: [0.0; 3], split: 0.0, special: REGION_ZONE_LINE, left: 0, right: 0, zone_line_index: *index });
        }
        RegionMap { nodes }
    }

    /// Test-only: a map where everything below `top_z` is a zone-line region carrying `index`.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn zone_line_below(top_z: f32, index: i32) -> RegionMap {
        RegionMap { nodes: vec![
            BspNode { normal: [0.0, 0.0, 1.0], split: -top_z, special: 0, left: 2, right: 3, zone_line_index: 0 },
            BspNode { normal: [0.0; 3], split: 0.0, special: 0, left: 0, right: 0, zone_line_index: 0 },
            BspNode { normal: [0.0; 3], split: 0.0, special: REGION_ZONE_LINE, left: 0, right: 0, zone_line_index: index },
        ]}
    }

    /// Test-only: a zone-line (`DRNTP`) region carrying `index`, bounded to the XY box
    /// `[n0,n1] × [e0,e1]` (north × east) AND the z-slab `[zbot,ztop]` — everywhere else reads as
    /// Normal. Unlike [`zone_line_below`] (a single z-split, so the WHOLE zone below it is a zone
    /// line), this places a spatially-bounded pad footprint on ONE part of a scene, which is what an
    /// intra-zone teleport pad (#403) actually is — a small trigger volume you can walk onto and off.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn zone_line_box(n0: f32, n1: f32, e0: f32, e1: f32, zbot: f32, ztop: f32, index: i32) -> RegionMap {
        let dry = BspNode { normal: [0.0; 3], split: 0.0, special: 0, left: 0, right: 0, zone_line_index: 0 };
        let zl  = BspNode { normal: [0.0; 3], split: 0.0, special: REGION_ZONE_LINE, left: 0, right: 0, zone_line_index: index };
        // leaf_at swaps to (lx,ly,lz) = (north, east, z), so normal[0]=north, normal[1]=east, normal[2]=z.
        // Six axis planes; the leaf inside ALL of them (node 8) is the zone line, dry (node 7) otherwise.
        RegionMap { nodes: vec![
            BspNode { normal: [ 1.0, 0.0, 0.0], split: -n0,  special: 0, left: 2, right: 7, zone_line_index: 0 }, // north >= n0
            BspNode { normal: [-1.0, 0.0, 0.0], split:  n1,  special: 0, left: 3, right: 7, zone_line_index: 0 }, // north <= n1
            BspNode { normal: [ 0.0, 1.0, 0.0], split: -e0,  special: 0, left: 4, right: 7, zone_line_index: 0 }, // east  >= e0
            BspNode { normal: [ 0.0,-1.0, 0.0], split:  e1,  special: 0, left: 5, right: 7, zone_line_index: 0 }, // east  <= e1
            BspNode { normal: [ 0.0, 0.0, 1.0], split: -zbot,special: 0, left: 6, right: 7, zone_line_index: 0 }, // z     >= zbot
            BspNode { normal: [ 0.0, 0.0,-1.0], split:  ztop,special: 0, left: 8, right: 7, zone_line_index: 0 }, // z     <= ztop
            dry, // 7
            zl,  // 8
        ]}
    }

    /// Test-only: TWO same-`index` zone-line (`DRNTP`) footprint leaves — one in each north band
    /// `[na0,na1]` and `[nb0,nb1]`, both over east `[e0,e1]` and z-slab `[zbot,ztop]`. Models a pad
    /// footprint baked as several horizontally-separated leaves (#403 review A): the planner must
    /// emit an edge for EACH standable leaf, not just the first.
    #[cfg(any(test, feature = "test-fixtures"))]
    #[allow(clippy::too_many_arguments)]
    pub fn zone_line_two_boxes(na0: f32, na1: f32, nb0: f32, nb1: f32,
        e0: f32, e1: f32, zbot: f32, ztop: f32, index: i32) -> RegionMap {
        let dry = BspNode { normal: [0.0; 3], split: 0.0, special: 0, left: 0, right: 0, zone_line_index: 0 };
        let zl  = BspNode { normal: [0.0; 3], split: 0.0, special: REGION_ZONE_LINE, left: 0, right: 0, zone_line_index: index };
        // Leaves: dry=9, zl_a=10, zl_b=11 (two distinct zone-line leaves, same index).
        RegionMap { nodes: vec![
            BspNode { normal: [ 0.0, 1.0, 0.0], split: -e0,  special: 0, left: 2,  right: 9, zone_line_index: 0 }, // east >= e0
            BspNode { normal: [ 0.0,-1.0, 0.0], split:  e1,  special: 0, left: 3,  right: 9, zone_line_index: 0 }, // east <= e1
            BspNode { normal: [ 0.0, 0.0, 1.0], split: -zbot,special: 0, left: 4,  right: 9, zone_line_index: 0 }, // z    >= zbot
            BspNode { normal: [ 0.0, 0.0,-1.0], split:  ztop,special: 0, left: 5,  right: 9, zone_line_index: 0 }, // z    <= ztop
            BspNode { normal: [ 1.0, 0.0, 0.0], split: -na0, special: 0, left: 6,  right: 9, zone_line_index: 0 }, // north >= na0 ? : dry
            BspNode { normal: [-1.0, 0.0, 0.0], split:  na1, special: 0, left: 10, right: 7, zone_line_index: 0 }, // north <= na1 → box A, else box B?
            BspNode { normal: [ 1.0, 0.0, 0.0], split: -nb0, special: 0, left: 8,  right: 9, zone_line_index: 0 }, // north >= nb0 ?
            BspNode { normal: [-1.0, 0.0, 0.0], split:  nb1, special: 0, left: 11, right: 9, zone_line_index: 0 }, // north <= nb1 → box B
            dry, // 9
            zl,  // 10 (box A)
            zl,  // 11 (box B)
        ]}
    }

    /// Load `<dir>/<zone>.wtr` (v1 or v2 BSP), **keeping the failure** ([`RegionLoadError`]) instead
    /// of collapsing it to a bare absence (#762). This is the ONLY loader — the lossy
    /// `Option`-returning wrapper it used to share this impl with was deleted in #803, so a caller
    /// can no longer answer off data it never read without first writing the discard by hand.
    pub fn try_load(dir: &Path, zone: &str) -> Result<RegionMap, RegionLoadError> {
        let path = dir.join(format!("{zone}.wtr"));
        let d = std::fs::read(&path).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound {
            RegionLoadError::Missing
        } else {
            RegionLoadError::Unreadable(e.kind())
        })?;
        if d.len() < 18 || &d[..10] != b"EQEMUWATER" { return Err(RegionLoadError::NotRegionData); }
        let version = u32::from_le_bytes(d[10..14].try_into().unwrap());
        // v1 = 36-byte nodes (no zone-line index); v2 = 40-byte nodes (trailing index).
        let stride = match version {
            1 => 36,
            2 => 40,
            _ => {
                tracing::warn!("region_map: {} is v{version}, only v1/v2 supported", path.display());
                return Err(RegionLoadError::UnsupportedVersion(version));
            }
        };
        let mut off = 18;
        let count = u32::from_le_bytes(d[14..off].try_into().unwrap()) as usize;
        let payload_bytes = d.len() - off;
        let Some(bsp_bytes) = count.checked_mul(stride).filter(|&size| size <= payload_bytes) else {
            return Err(RegionLoadError::Truncated { declared_nodes: count, bytes: d.len() });
        };
        if version == 2 && payload_bytes != bsp_bytes {
            // A complete 52-byte payload would look long enough for BSP.
            // Check the full record length before reading any node fields.
            if count.checked_mul(52) == Some(payload_bytes) {
                return Err(RegionLoadError::UnsupportedOrientedBoxes { declared_regions: count });
            }
            return Err(RegionLoadError::UnexpectedV2Length {
                declared_records: count,
                bytes: d.len(),
            });
        }
        let mut nodes = Vec::with_capacity(count);
        for _ in 0..count {
            // ZBSP_Node: i32 node_number, f32 normal[3], f32 split, i32 region, i32 special, i32 left, i32 right [, i32 zone_line_index]
            let rd_f = |o: usize| f32::from_le_bytes(d[o..o + 4].try_into().unwrap());
            let rd_i = |o: usize| i32::from_le_bytes(d[o..o + 4].try_into().unwrap());
            nodes.push(BspNode {
                normal:  [rd_f(off + 4), rd_f(off + 8), rd_f(off + 12)],
                split:   rd_f(off + 16),
                special: rd_i(off + 24),
                left:    rd_i(off + 28),
                right:   rd_i(off + 32),
                zone_line_index: if stride == 40 { rd_i(off + 36) } else { 0 },
            });
            off += stride;
        }
        tracing::info!("region_map: loaded {} (v{version}, {} BSP nodes)", path.display(), nodes.len());
        Ok(RegionMap { nodes })
    }

    // `RegionMap::load` — `try_load` with the failure discarded — WAS here. It is gone (#803), not
    // merely unused: while it existed, `load(..).map(Arc::new)` remained the shortest way to get a
    // region map onto a collision grid, and it is lossy in the direction that lies. Its `None` was
    // indistinguishable from "loaded, and this zone simply has no water and no zone lines", and
    // every caller stored it where that absence stops being an absence and becomes an ANSWER — the
    // zone reads as having no water anywhere and, worse, **no zone-line regions anywhere**, which
    // `/v1/observe/zone_exits` published as a bare `[]` with 200 OK. Exits are the only way out of a
    // zone, so an agent read that as "sealed in" (#803). Use `try_load` and keep the
    // [`RegionLoadError`]; `Collision::set_region_data` takes exactly that `Result`.

    /// Walk the BSP from node 1 to the leaf containing the server-coord point. The swap to (y,x,z)
    /// matches EQEmu's WaterMapV1::ReturnRegionType. Returns `None` if the tree is empty or the walk
    /// falls off (degenerate node / missing child).
    fn leaf_at(&self, sx: f32, sy: f32, sz: f32) -> Option<&BspNode> {
        if self.nodes.is_empty() { return None; }
        let (lx, ly, lz) = (sy, sx, sz);
        let mut nn: i32 = 1;
        for _ in 0..256 { // depth guard
            let node = self.nodes.get((nn - 1) as usize)?;
            if node.left == 0 && node.right == 0 { return Some(node); }
            let dist = lx * node.normal[0] + ly * node.normal[1] + lz * node.normal[2] + node.split;
            if dist == 0.0 { return None; }
            nn = if dist > 0.0 { node.left } else { node.right };
            if nn == 0 { return None; }
        }
        None
    }

    /// Region type at a server-coord point. 1=Water, 2=Lava, 3=ZoneLine, 7=VWater.
    fn region_type(&self, sx: f32, sy: f32, sz: f32) -> i32 {
        self.leaf_at(sx, sy, sz).map(|n| n.special).unwrap_or(0)
    }

    /// True if the point is in liquid you can swim through (water or icy water).
    pub fn is_water(&self, sx: f32, sy: f32, sz: f32) -> bool {
        matches!(self.region_type(sx, sy, sz), 1 | 7)
    }

    /// How many BSP nodes this map carries. Reported in diagnostics so "loaded" is visibly
    /// different from "there is no map here" (#762) — a map that loaded says how much it read.
    pub fn node_count(&self) -> usize { self.nodes.len() }

    /// If the point is inside a zone-line (`DRNTP`) region, the zone-point index it carries — the
    /// same value as the `OP_SendZonepoints` `iterator` for that line, used to resolve the
    /// destination zone. `None` only when the point isn't in a zone-line region at all.
    ///
    /// A ZERO index reads as `Some(0)`, NOT `None` (#683): zero means the bake carried no
    /// resolvable index (a short-form/unresolved region, or a v1 map) — but the region is still a
    /// real zone line and must still trigger a crossing. Gating recognition on the index locked a
    /// character into qrg forever (its only exit region is baked `special=3, index=0`), while the
    /// retail client fires OP_ZoneChange on ANY zone-line region hit and lets the server resolve
    /// the destination from position. The index is a destination-resolution HINT, never a trigger
    /// gate.
    pub fn zone_line_at(&self, sx: f32, sy: f32, sz: f32) -> Option<i32> {
        let node = self.leaf_at(sx, sy, sz)?;
        if node.special == REGION_ZONE_LINE {
            Some(node.zone_line_index)
        } else {
            None
        }
    }

    /// Distinct zone-point indices of every zone-line (`DRNTP`) region in this map — the set of
    /// exits the current zone has. Each index links to an entrance via the `OP_SendZonepoints`
    /// `iterator`. Index 0 (a region baked without a resolvable index, or any v1-map zone line) IS
    /// included (#683): it is a real exit whose destination only the server can resolve, not a
    /// non-exit.
    pub fn zone_line_indices(&self) -> Vec<i32> {
        let mut v: Vec<i32> = self
            .nodes
            .iter()
            .filter(|n| n.left == 0 && n.right == 0 && n.special == REGION_ZONE_LINE)
            .map(|n| n.zone_line_index)
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Precompute a representative interior `[east, north, z]` point for every zone-line region, so
    /// "where is the line to zone X?" is an O(1) lookup at request time instead of an exhaustive
    /// runtime scan that stalled the network thread and linkdead-ed the client (#204). Runs ONCE at
    /// zone load (off the net thread). `bounds` = `(min_e, max_e, min_n, max_n, zmin, zmax)` (server
    /// coords). Returns `(zone_line_index, [east, north, z])` per zone-line leaf.
    ///
    /// Walks the BSP once (O(nodes)), carrying an AABB tightened by each axis-aligned split plane
    /// (oblique planes are left as a superset), then grid-samples inside each zone-line leaf's AABB
    /// and validates every candidate with `zone_line_at`, so a slightly loose AABB can never yield a
    /// wrong point — only fail to find one (logged). Sample count per leaf is capped, so the whole
    /// pass is bounded regardless of zone size.
    pub fn zone_line_region_points(&self, bounds: (f32, f32, f32, f32, f32, f32)) -> Vec<(i32, [f32; 3])> {
        let (min_e, max_e, min_n, max_n, zmin, zmax) = bounds;
        if self.nodes.is_empty() || min_e > max_e || min_n > max_n || zmin > zmax { return Vec::new(); }
        // BSP axes (leaf_at swaps to `(sy, sx, sz)`): axis0 = north, axis1 = east, axis2 = z.
        let root = [[min_n, max_n], [min_e, max_e], [zmin, zmax]];
        let mut out = Vec::new();
        let mut obliques: Vec<([f32; 3], f32, bool)> = Vec::new();
        self.collect_zone_line_leaves(1, root, &mut obliques, 0, &mut out);
        out
    }

    /// Tighten `aabb` to a plane's half-space for an axis-aligned plane; leave it unchanged (a
    /// superset) for an oblique one. `positive` selects the `dist > 0` side.
    fn tighten_aabb(mut aabb: [[f32; 2]; 3], normal: [f32; 3], split: f32, positive: bool) -> [[f32; 2]; 3] {
        // Only axis-aligned planes tighten an AABB cleanly.
        let axis = (0..3).find(|&k| normal[k].abs() > 1e-4 && (0..3).all(|j| j == k || normal[j].abs() < 1e-4));
        if let Some(k) = axis {
            let bound = -split / normal[k]; // coord[k] on the plane
            if (normal[k] > 0.0) == positive { aabb[k][0] = aabb[k][0].max(bound); } // coord > bound
            else                             { aabb[k][1] = aabb[k][1].min(bound); } // coord < bound
        }
        aabb
    }

    /// True if `normal` is axis-aligned (captured exactly by the AABB); false = oblique.
    fn is_axis_aligned(normal: [f32; 3]) -> bool {
        (0..3).any(|k| normal[k].abs() > 1e-4 && (0..3).all(|j| j == k || normal[j].abs() < 1e-4))
    }

    /// DFS the BSP once, carrying the AABB (tightened by axis-aligned split planes) AND the list of
    /// OBLIQUE half-space constraints on the current leaf (which the AABB can't represent). At each
    /// zone-line leaf, find a point inside its convex region for the O(1) find_zone_line_near lookup.
    fn collect_zone_line_leaves(&self, nn: i32, aabb: [[f32; 2]; 3],
        obliques: &mut Vec<([f32; 3], f32, bool)>, depth: u32, out: &mut Vec<(i32, [f32; 3])>) {
        if nn <= 0 || depth > 256 { return; }
        let Some(node) = self.nodes.get((nn - 1) as usize) else { return; };
        if node.left == 0 && node.right == 0 {
            // Index 0 leaves are included (#683): an index-0 zone line is still an exit, and the
            // precomputed point is what lets `find_zone_line_near`/the auto-cross reach it.
            if node.special == REGION_ZONE_LINE {
                match self.find_interior_point(node.zone_line_index, aabb, obliques) {
                    Some(p) => out.push((node.zone_line_index, p)),
                    None => tracing::warn!(
                        "region_map: no interior point found for zone-line index {} (AABB {:?}) — /zone_cross to it may fail",
                        node.zone_line_index, aabb),
                }
            }
            return;
        }
        let oblique = !Self::is_axis_aligned(node.normal);
        // left child: dist > 0 (positive side); right child: dist < 0.
        for (child, positive) in [(node.left, true), (node.right, false)] {
            let child_aabb = Self::tighten_aabb(aabb, node.normal, node.split, positive);
            if oblique { obliques.push((node.normal, node.split, positive)); }
            self.collect_zone_line_leaves(child, child_aabb, obliques, depth + 1, out);
            if oblique { obliques.pop(); }
        }
    }

    /// Find a point inside a zone-line leaf's convex region — the intersection of its AABB (axis-
    /// aligned planes) and the `obliques` half-spaces. Start at the AABB centre and iteratively
    /// project onto any violated oblique constraint (re-clamping into the AABB each round), which
    /// converges to an interior point of the convex region. Validate with `zone_line_at`; if that
    /// somehow fails, fall back to the old grid sample. Returns `[east, north, z]`. #230
    fn find_interior_point(&self, index: i32, aabb: [[f32; 2]; 3], obliques: &[([f32; 3], f32, bool)]) -> Option<[f32; 3]> {
        if (0..3).any(|k| aabb[k][1] < aabb[k][0]) { return None; }
        // BSP space p = (north, east, z) (leaf_at's (sy,sx,sz) swap).
        let mut p = [(aabb[0][0] + aabb[0][1]) * 0.5, (aabb[1][0] + aabb[1][1]) * 0.5, (aabb[2][0] + aabb[2][1]) * 0.5];
        const MARGIN: f32 = 1.0; // aim a little inside the plane, not exactly on it
        for _ in 0..48 {
            let mut moved = false;
            for &(n, s, positive) in obliques {
                let d = n[0] * p[0] + n[1] * p[1] + n[2] * p[2] + s;
                let inside = if positive { d > 0.0 } else { d < 0.0 };
                if !inside {
                    let n2 = n[0] * n[0] + n[1] * n[1] + n[2] * n[2];
                    if n2 < 1e-9 { continue; }
                    let target = if positive { MARGIN } else { -MARGIN };
                    let t = (target - d) / n2;
                    p[0] += n[0] * t; p[1] += n[1] * t; p[2] += n[2] * t;
                    moved = true;
                }
            }
            for k in 0..3 { p[k] = p[k].clamp(aabb[k][0], aabb[k][1]); }
            if !moved { break; }
        }
        let cand = [p[1], p[0], p[2]]; // (east, north, z)
        if self.zone_line_at(cand[0], cand[1], cand[2]) == Some(index) {
            return Some(cand);
        }
        self.sample_region_point(index, aabb)
    }

    /// Grid-sample `aabb` (`[north, east, z]` ranges) for points classifying as zone-line `index`;
    /// return their centroid as `[east, north, z]`. Step is chosen to cap total samples (bounded
    /// work even for a loose AABB). `None` if the region isn't hit (too small for the step).
    fn sample_region_point(&self, index: i32, aabb: [[f32; 2]; 3]) -> Option<[f32; 3]> {
        let ext = [aabb[0][1] - aabb[0][0], aabb[1][1] - aabb[1][0], aabb[2][1] - aabb[2][0]];
        if ext.iter().any(|&e| e < 0.0) { return None; }
        const MAX_SAMPLES: f64 = 120_000.0;
        let vol = ext[0].max(1.0) as f64 * ext[1].max(1.0) as f64 * ext[2].max(1.0) as f64;
        let step = ((vol / MAX_SAMPLES).cbrt() as f32).clamp(2.0, 64.0);
        let (mut sum, mut hits) = ([0f64; 3], 0u32);
        let mut north = aabb[0][0];
        while north <= aabb[0][1] {
            let mut east = aabb[1][0];
            while east <= aabb[1][1] {
                let mut z = aabb[2][0];
                while z <= aabb[2][1] {
                    if self.zone_line_at(east, north, z) == Some(index) {
                        sum[0] += east as f64; sum[1] += north as f64; sum[2] += z as f64; hits += 1;
                    }
                    z += step;
                }
                east += step;
            }
            north += step;
        }
        (hits > 0).then(|| [(sum[0] / hits as f64) as f32, (sum[1] / hits as f64) as f32, (sum[2] / hits as f64) as f32])
    }

    /// Height of the water surface directly above a submerged point `(sx, sy, submerged_z)`.
    /// Binary-searches upward for the water→air boundary. Returns `None` if the point isn't in
    /// water, or if it's still water `MAX_UP` above it (unbounded / not a normal surface). Used by
    /// the controller's buoyancy so a character floats up to the surface instead of sinking (#172).
    pub fn surface_z(&self, sx: f32, sy: f32, submerged_z: f32) -> Option<f32> {
        if !self.is_water(sx, sy, submerged_z) { return None; }
        const MAX_UP: f32 = 200.0;
        let mut lo = submerged_z;            // in water
        let mut hi = submerged_z + MAX_UP;   // expected air
        if self.is_water(sx, sy, hi) { return None; } // still water at the top → not a normal surface
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if self.is_water(sx, sy, mid) { lo = mid; } else { hi = mid; }
        }
        Some(hi) // first non-water height ≈ the surface
    }

    /// Height of the water volume's BOTTOM directly below a submerged point `(sx, sy, submerged_z)`
    /// — the symmetric downward mirror of [`surface_z`] (3D-water-volume nav design §5.2). Binary-
    /// searches DOWNWARD for the water→(air/solid) boundary. Returns `None` if the point isn't in
    /// water, or if it's still water `MAX_DOWN` below it (unbounded below — no normal bottom).
    ///
    /// This is the one genuinely-new `.wtr` primitive the water-span grid needs: the water volume's
    /// lower bound. The `.wtr` BSP *is* bounded below (design §3, `region_map.rs` `water_slab` doc:
    /// "a water volume's lower bound need not meet the floor beneath it — the qcat spawn shaft's
    /// floor is at -69.97 while its water starts at -69.5"), so this query is well-defined; the
    /// `None` return is the honest answer for the pathological unbounded case, never a fabricated
    /// bottom. Same 24-iteration / 200u-cap shape as `surface_z`. No `.wtr` format change.
    pub fn bottom_z(&self, sx: f32, sy: f32, submerged_z: f32) -> Option<f32> {
        if !self.is_water(sx, sy, submerged_z) { return None; }
        const MAX_DOWN: f32 = 200.0;
        let mut hi = submerged_z;              // in water
        let mut lo = submerged_z - MAX_DOWN;   // expected dry/solid below the volume
        if self.is_water(sx, sy, lo) { return None; } // still water at the bottom → unbounded below
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if self.is_water(sx, sy, mid) { hi = mid; } else { lo = mid; }
        }
        Some(lo) // first non-water height below ≈ the bottom
    }

    /// Server-coord AABBs of every WATER leaf's region (`special ∈ {1, 7}`), for the water-span-grid
    /// builder (3D-water-volume nav design §5.3). Single-DFS AABB tightening, exactly the
    /// `zone_line_region_points` pattern (`collect_zone_line_leaves`): each axis-aligned split plane
    /// tightens the box; an oblique plane leaves it a superset. A loose AABB costs the builder TIME
    /// (it iterates the 4u lattice inside and confirms each column with `is_water`), never
    /// correctness — the same argument as `zone_line_region_points`. Returns
    /// `(east:[min,max], north:[min,max], z:[min,max])` per water leaf. `bounds` =
    /// `(min_e, max_e, min_n, max_n, zmin, zmax)` (server coords), same shape as
    /// `zone_line_region_points`.
    pub fn water_region_aabbs(&self, bounds: (f32, f32, f32, f32, f32, f32)) -> Vec<([f32; 2], [f32; 2], [f32; 2])> {
        let (min_e, max_e, min_n, max_n, zmin, zmax) = bounds;
        if self.nodes.is_empty() || min_e > max_e || min_n > max_n || zmin > zmax { return Vec::new(); }
        // BSP axes (leaf_at swaps to `(sy, sx, sz)`): axis0 = north, axis1 = east, axis2 = z.
        let root = [[min_n, max_n], [min_e, max_e], [zmin, zmax]];
        let mut out = Vec::new();
        self.collect_water_leaves(1, root, 0, &mut out);
        out
    }

    /// DFS the BSP once, carrying the AABB tightened by axis-aligned split planes, emitting each
    /// water leaf's box. Oblique planes leave the AABB a superset (the builder's `is_water` probes
    /// make that safe). Mirror of `collect_zone_line_leaves`, minus the interior-point search (a box
    /// is all the builder needs).
    fn collect_water_leaves(&self, nn: i32, aabb: [[f32; 2]; 3], depth: u32,
        out: &mut Vec<([f32; 2], [f32; 2], [f32; 2])>) {
        if nn <= 0 || depth > 256 { return; }
        let Some(node) = self.nodes.get((nn - 1) as usize) else { return; };
        if node.left == 0 && node.right == 0 {
            if matches!(node.special, 1 | 7) {
                // aabb is [north, east, z]; return server-coord (east, north, z).
                out.push(([aabb[1][0], aabb[1][1]], [aabb[0][0], aabb[0][1]], [aabb[2][0], aabb[2][1]]));
            }
            return;
        }
        // left child: dist > 0 (positive side); right child: dist < 0.
        for (child, positive) in [(node.left, true), (node.right, false)] {
            let child_aabb = Self::tighten_aabb(aabb, node.normal, node.split, positive);
            self.collect_water_leaves(child, child_aabb, depth + 1, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `.wtr` v2 leaf record: (normal, split, special, left, right, zone_line_index).
    type WtrV2Node = ([f32; 3], f32, i32, i32, i32, i32);

    /// Build a v2 `.wtr` byte blob for the given leaf records so the loader path is exercised.
    fn wtr_v2(nodes: &[WtrV2Node]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"EQEMUWATER");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(nodes.len() as u32).to_le_bytes());
        for (i, (normal, split, special, left, right, zli)) in nodes.iter().enumerate() {
            out.extend_from_slice(&(i as i32).to_le_bytes());
            for c in normal { out.extend_from_slice(&c.to_le_bytes()); }
            out.extend_from_slice(&split.to_le_bytes());
            out.extend_from_slice(&0i32.to_le_bytes()); // region ordinal (unused by the reader)
            out.extend_from_slice(&special.to_le_bytes());
            out.extend_from_slice(&left.to_le_bytes());
            out.extend_from_slice(&right.to_le_bytes());
            out.extend_from_slice(&zli.to_le_bytes());
        }
        out
    }

    /// `water_boxes` must give each box its OWN surface, bound each box BELOW as well as above,
    /// and read dry everywhere outside every box. This is the property the synthetic swim fixtures
    /// (#659) rest on: a swimmer crossing from one box to the next must see a DIFFERENT surface.
    #[test]
    fn water_boxes_gives_each_box_its_own_bounded_surface() {
        // Two boxes side by side in east, surfaces 16 u apart, both bottomed at -79.5.
        let m = RegionMap::water_boxes(&[
            [-30.0, 30.0, -60.0, 0.0, -79.5, -56.0],
            [-30.0, 30.0, 0.0, 60.0, -79.5, -40.0],
        ]);
        assert!(m.is_water(-40.0, 0.0, -70.0) && m.is_water(40.0, 0.0, -70.0));
        assert_eq!(m.surface_z(-40.0, 0.0, -70.0).map(|z| (z * 100.0).round() / 100.0), Some(-56.0));
        assert_eq!(m.surface_z(40.0, 0.0, -70.0).map(|z| (z * 100.0).round() / 100.0), Some(-40.0));
        // Bounded below: a point under the volume is dry even though it is under the surface.
        assert!(!m.is_water(-40.0, 0.0, -85.0), "must be bounded BELOW, like real .wtr water");
        // Above each surface, and outside the XY footprint, is dry.
        assert!(!m.is_water(-40.0, 0.0, -50.0));
        assert!(!m.is_water(40.0, 0.0, -30.0));
        assert!(!m.is_water(-40.0, 45.0, -70.0), "outside the north band must be dry");
        assert!(!m.is_water(-80.0, 0.0, -70.0), "outside the east band must be dry");
        // COVERAGE (not uniqueness — see the constructor doc): every wet point the water-span grid
        // builder must find lies inside at least one reported AABB.
        let aabbs = m.water_region_aabbs((-100.0, 100.0, -100.0, 100.0, -100.0, 0.0));
        for p in [[-40.0f32, 0.0, -70.0], [40.0, 0.0, -70.0], [-5.0, 25.0, -60.0]] {
            assert!(aabbs.iter().any(|(e, n, z)| p[0] >= e[0] && p[0] <= e[1]
                    && p[1] >= n[0] && p[1] <= n[1] && p[2] >= z[0] && p[2] <= z[1]),
                "wet point {p:?} must be covered by some reported AABB: {aabbs:?}");
        }
    }

    /// **#762: every way region data can fail to load is a DISTINCT value, and none of them is
    /// "loaded with nothing in it".**
    ///
    /// The bug this pins: `load` answered `None` for all four, and a caller storing that `None`
    /// published "this zone has no water and no zone lines" — a claim about the world, derived from
    /// data it never read. `try_load` names the failure instead, so a measurement can say
    /// *unmeasured*.
    ///
    /// Mutation check: make `try_load` return `Ok(RegionMap { nodes: vec![] })` on any of these
    /// (the moral equivalent of the old silent `None` reaching a collision grid) and the matching
    /// arm goes RED.
    #[test]
    fn every_wtr_load_failure_is_a_distinct_named_value_762() {
        let dir = tempfile::tempdir().unwrap();

        // 1. No file at all — the #762 case (a build host holding 2 of 497 `.wtr` files).
        assert_eq!(RegionMap::try_load(dir.path(), "absent").unwrap_err(), RegionLoadError::Missing);

        // 1b. Round-2 finding N1: a `.wtr` that exists but can't be READ (permission error,
        // corrupt mount, a directory sitting where the file should be) is NOT the same fact as
        // "no file" and must not report "no .wtr file for this zone". Reproduced without touching
        // real permissions: create a DIRECTORY named `isadir.wtr` — `std::fs::read` on it fails
        // with an io error whose kind is NOT `NotFound` on every platform this workspace targets.
        std::fs::create_dir(dir.path().join("isadir.wtr")).unwrap();
        match RegionMap::try_load(dir.path(), "isadir").unwrap_err() {
            RegionLoadError::Unreadable(kind) => assert_ne!(kind, std::io::ErrorKind::NotFound,
                "a directory that exists must not be reported as the NotFound kind"),
            other => panic!("a directory in place of the file must not read as {other:?} (Missing \
                would claim the water is confirmed absent, which is false here)"),
        }

        // 2. A file that is not region data.
        std::fs::write(dir.path().join("junk.wtr"), b"not a wtr file at all").unwrap();
        assert_eq!(RegionMap::try_load(dir.path(), "junk").unwrap_err(), RegionLoadError::NotRegionData);

        // 2b. Right magic, but too short to even carry the node count. (The old loader INDEXED
        // `d[14..18]` here after a `len < 14` check — a panic, not a `None`.)
        let mut stub = b"EQEMUWATER".to_vec();
        stub.extend_from_slice(&2u32.to_le_bytes());
        std::fs::write(dir.path().join("stub.wtr"), &stub).unwrap();
        assert_eq!(RegionMap::try_load(dir.path(), "stub").unwrap_err(), RegionLoadError::NotRegionData);

        // 3. A version this build cannot read.
        let mut v9 = b"EQEMUWATER".to_vec();
        v9.extend_from_slice(&9u32.to_le_bytes());
        v9.extend_from_slice(&1u32.to_le_bytes());
        v9.extend_from_slice(&[0u8; 40]);
        std::fs::write(dir.path().join("v9.wtr"), &v9).unwrap();
        assert_eq!(RegionMap::try_load(dir.path(), "v9").unwrap_err(), RegionLoadError::UnsupportedVersion(9));

        // 4. Header promises more nodes than the file holds.
        let mut cut = wtr_v2(&[([0.0, 0.0, 1.0], -2.0, 0, 2, 3, 0)]);
        cut.truncate(cut.len() - 8);
        std::fs::write(dir.path().join("cut.wtr"), &cut).unwrap();
        assert!(matches!(RegionMap::try_load(dir.path(), "cut").unwrap_err(),
            RegionLoadError::Truncated { declared_nodes: 1, .. }));

        // …and a GOOD file loads, so the taxonomy is not just "everything fails".
        std::fs::write(dir.path().join("ok.wtr"), wtr_v2(&[
            ([0.0, 0.0, 1.0], -2.0, 0, 2, 3, 0),
            ([0.0; 3], 0.0, 0, 0, 0, 0),
            ([0.0; 3], 0.0, 1, 0, 0, 0),
        ])).unwrap();
        assert!(RegionMap::try_load(dir.path(), "ok").is_ok());

        // Every failure prints its own sentence — a corpus row that says "unmeasured" can always
        // say WHY, and no two reasons read alike.
        let msgs: Vec<String> = [
            RegionLoadError::Missing,
            RegionLoadError::Unreadable(std::io::ErrorKind::PermissionDenied),
            RegionLoadError::NotRegionData,
            RegionLoadError::UnsupportedVersion(9),
            RegionLoadError::UnsupportedOrientedBoxes { declared_regions: 2 },
            RegionLoadError::UnexpectedV2Length { declared_records: 2, bytes: 101 },
            RegionLoadError::Truncated { declared_nodes: 1, bytes: 40 },
        ].iter().map(|e| e.to_string()).collect();
        let unique: std::collections::HashSet<&String> = msgs.iter().collect();
        assert_eq!(unique.len(), msgs.len(), "reasons must be distinguishable: {msgs:?}");
    }

    /// Every absence an agent can be shown must be a DIFFERENT machine-readable `reason` — the same
    /// rule `region_load_error_messages_are_distinguishable` applies to the loader verdicts, carried
    /// one level up to the value `/v1/observe/zone_exits` refuses with (#803). If two collapsed, an
    /// agent handed one could not tell "re-sync the asset pack" from "re-bake it".
    #[test]
    fn region_data_absent_reasons_are_distinguishable() {
        let all = [
            RegionDataAbsent::NotAttached,
            RegionDataAbsent::LoadFailed(RegionLoadError::Missing),
            RegionDataAbsent::LoadFailed(RegionLoadError::Unreadable(std::io::ErrorKind::PermissionDenied)),
            RegionDataAbsent::LoadFailed(RegionLoadError::NotRegionData),
            RegionDataAbsent::LoadFailed(RegionLoadError::UnsupportedVersion(9)),
            RegionDataAbsent::LoadFailed(RegionLoadError::UnsupportedOrientedBoxes { declared_regions: 2 }),
            RegionDataAbsent::LoadFailed(RegionLoadError::UnexpectedV2Length { declared_records: 2, bytes: 101 }),
            RegionDataAbsent::LoadFailed(RegionLoadError::Truncated { declared_nodes: 1, bytes: 40 }),
        ];
        let reasons: std::collections::HashSet<&str> = all.iter().map(|a| a.as_str()).collect();
        assert_eq!(reasons.len(), all.len(), "reasons must be distinguishable: {reasons:?}");
        // And none of them may read as an empty answer: the whole point is that they are NOT `[]`.
        for a in &all { assert!(!a.as_str().is_empty() && !a.to_string().is_empty()); }
        // The load failures must carry the loader's own sentence through, not a flattened summary.
        assert_eq!(RegionDataAbsent::LoadFailed(RegionLoadError::Missing).to_string(),
                   RegionLoadError::Missing.to_string());
    }

    #[test]
    fn distinguishes_v2_oriented_regions_from_bsp_nodes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("zone.wtr");
        let mut oriented = wtr_v2(&[]);
        oriented[14..18].copy_from_slice(&2u32.to_le_bytes());
        for region_type in [1u32, REGION_ZONE_LINE as u32] {
            oriented.extend_from_slice(&region_type.to_le_bytes());
            // Center, angles, scale, and signed half-extents.
            for value in [100f32, 200., 30., 0., 0., 0., 1., 1., 1., 10., -20., 4.] {
                oriented.extend_from_slice(&value.to_le_bytes());
            }
        }
        std::fs::write(&file, &oriented).unwrap();
        assert_eq!(
            RegionMap::try_load(dir.path(), "zone").unwrap_err(),
            RegionLoadError::UnsupportedOrientedBoxes { declared_regions: 2 },
        );

        oriented.pop();
        std::fs::write(&file, &oriented).unwrap();
        assert_eq!(
            RegionMap::try_load(dir.path(), "zone").unwrap_err(),
            RegionLoadError::UnexpectedV2Length { declared_records: 2, bytes: oriented.len() },
        );

        std::fs::write(&file, wtr_v2(&[])).unwrap();
        let empty = RegionMap::try_load(dir.path(), "zone").unwrap();
        assert_eq!(empty.node_count(), 0);
        assert!(empty.zone_line_indices().is_empty());
    }

    #[test]
    fn v2_load_exposes_zone_line_index() {
        // node 1 splits on z: above top_z (2.0) → dry leaf 2, below → zone-line leaf 3 index 1.
        let blob = wtr_v2(&[
            ([0.0, 0.0, 1.0], -2.0, 0, 2, 3, 0),
            ([0.0; 3], 0.0, 0, 0, 0, 0),
            ([0.0; 3], 0.0, REGION_ZONE_LINE, 0, 0, 1),
        ]);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("z.wtr"), &blob).unwrap();
        let rm = RegionMap::try_load(dir.path(), "z").expect("v2 loads");
        // A point below the split is in the zone-line region carrying index 1.
        assert_eq!(rm.zone_line_at(10.0, 20.0, -5.0), Some(1));
        // A point above is not a zone line.
        assert_eq!(rm.zone_line_at(10.0, 20.0, 5.0), None);
        // The zone-line leaf isn't water.
        assert!(!rm.is_water(10.0, 20.0, -5.0));
    }

    #[test]
    fn v1_load_has_no_zone_line_index() {
        // A v1 blob (36-byte nodes) must still load, with every zone_line_index reading as 0/None.
        let mut out = Vec::new();
        out.extend_from_slice(b"EQEMUWATER");
        out.extend_from_slice(&1u32.to_le_bytes());
        let nodes: &[([f32; 3], f32, i32, i32, i32)] = &[
            ([0.0, 0.0, 1.0], -2.0, 0, 2, 3),
            ([0.0; 3], 0.0, 0, 0, 0),
            ([0.0; 3], 0.0, 1, 0, 0), // water leaf
        ];
        out.extend_from_slice(&(nodes.len() as u32).to_le_bytes());
        for (i, (normal, split, special, left, right)) in nodes.iter().enumerate() {
            out.extend_from_slice(&(i as i32).to_le_bytes());
            for c in normal { out.extend_from_slice(&c.to_le_bytes()); }
            out.extend_from_slice(&split.to_le_bytes());
            out.extend_from_slice(&0i32.to_le_bytes());
            out.extend_from_slice(&special.to_le_bytes());
            out.extend_from_slice(&left.to_le_bytes());
            out.extend_from_slice(&right.to_le_bytes());
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("z.wtr"), &out).unwrap();
        let rm = RegionMap::try_load(dir.path(), "z").expect("v1 still loads");
        assert!(rm.is_water(10.0, 20.0, -5.0));
        assert_eq!(rm.zone_line_at(10.0, 20.0, -5.0), None); // v1 carries no index
    }

    /// **#683 (qrg / Surefall Glade total exit lockout): a zone-line leaf baked with index 0 is
    /// STILL a zone line and MUST be recognized.**
    ///
    /// qrg's only exit region is baked correctly as `special == REGION_ZONE_LINE` but carries
    /// `zone_line_index == 0`. The old `&& zone_line_index != 0` gates made every recognition path
    /// (`zone_line_at`, `zone_line_indices`, the precompute) silently treat it as "not a zone line
    /// at all", so the character could never leave the zone — while the retail client fires
    /// OP_ZoneChange on ANY zone-line region hit and lets the server resolve the destination. The
    /// index is a HINT for destination resolution, not a trigger gate.
    ///
    /// Mutation check: restore `&& node.zone_line_index != 0` in any of `zone_line_at`,
    /// `zone_line_indices`, or `collect_zone_line_leaves` → the corresponding assertion goes RED.
    /// On unmodified main all three fail (Some(0)→None, [0]→[], 1 point→0 points).
    #[test]
    fn a_zero_index_zone_line_region_is_still_recognized_683() {
        // The qrg shape, via the fixture: everything below z=0 is a zone line carrying index 0.
        let rm = RegionMap::zone_line_below(0.0, 0);
        // 1. Point classification: recognized, with the (unresolvable) index reported as-is.
        assert_eq!(rm.zone_line_at(1.0, 2.0, -3.0), Some(0),
            "an index-0 zone-line region must be recognized (Some(0)), not erased (None)");
        assert_eq!(rm.zone_line_at(1.0, 2.0, 3.0), None, "outside the region stays None");
        // 2. Exit enumeration: the zone HAS an exit; hiding it made /observe/zone_exits report [].
        assert_eq!(rm.zone_line_indices(), vec![0],
            "an index-0 exit must be enumerated — a zone with one is not exit-less");
        // 3. Precompute: the region gets a representative point, so find_zone_line_near can route
        //    a character onto it and the standing auto-cross can fire.
        let pts = rm.zone_line_region_points((-100.0, 100.0, -50.0, 50.0, -30.0, 20.0));
        assert_eq!(pts.len(), 1, "the index-0 zone-line leaf must yield a precomputed point");
        let (idx, p) = pts[0];
        assert_eq!(idx, 0);
        assert_eq!(rm.zone_line_at(p[0], p[1], p[2]), Some(0), "returned point validates: {p:?}");
        // 4. End-to-end through the REAL v2 loader (the exact bake shape qrg ships).
        let blob = wtr_v2(&[
            ([0.0, 0.0, 1.0], -2.0, 0, 2, 3, 0),
            ([0.0; 3], 0.0, 0, 0, 0, 0),
            ([0.0; 3], 0.0, REGION_ZONE_LINE, 0, 0, 0), // special=3, index=0 — the qrg bake
        ]);
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("z.wtr"), &blob).unwrap();
        let loaded = RegionMap::try_load(dir.path(), "z").expect("v2 loads");
        assert_eq!(loaded.zone_line_at(10.0, 20.0, -5.0), Some(0),
            "a loaded special=3/index=0 leaf must classify as a zone line");
        assert_eq!(loaded.zone_line_indices(), vec![0]);
    }

    #[test]
    fn zone_line_below_helper_reports_index() {
        let rm = RegionMap::zone_line_below(0.0, 7);
        assert_eq!(rm.zone_line_at(1.0, 2.0, -3.0), Some(7));
        assert_eq!(rm.zone_line_at(1.0, 2.0, 3.0), None);
    }

    #[test]
    fn zone_line_indices_enumerates_distinct_indices() {
        assert_eq!(RegionMap::zone_line_below(0.0, 7).zone_line_indices(), vec![7]);
        // A water-only map (no zone-line leaves) has no exit indices.
        assert!(RegionMap::flat_below(0.0).zone_line_indices().is_empty());
    }

    #[test]
    fn zone_line_region_points_finds_a_validated_interior_point() {
        // zone-line region = everywhere z < 0. Precompute must return one point actually inside it.
        let rm = RegionMap::zone_line_below(0.0, 7);
        let pts = rm.zone_line_region_points((-100.0, 100.0, -50.0, 50.0, -30.0, 20.0));
        assert_eq!(pts.len(), 1, "one zone-line region");
        let (idx, p) = pts[0];
        assert_eq!(idx, 7);
        assert!(p[2] < 0.0, "point is below the z=0 boundary (inside the region): {p:?}");
        // Ground-truth: the returned [east, north, z] classifies as the zone-line region.
        assert_eq!(rm.zone_line_at(p[0], p[1], p[2]), Some(7), "returned point validates: {p:?}");
        // A water-only map yields no zone-line region points.
        assert!(RegionMap::flat_below(0.0)
            .zone_line_region_points((-100.0, 100.0, -50.0, 50.0, -30.0, 20.0)).is_empty());
    }

    #[test]
    fn bottom_z_mirrors_surface_z_on_a_bounded_slab() {
        // Water slab in [-44, -4]: surface at -4, bottom at -44. Both queries resolve the boundary
        // by binary search; assert against the HAND-AUTHORED slab bounds, not the model.
        let rm = RegionMap::water_slab(-44.0, -4.0);
        let (e, n, probe) = (10.0, 20.0, -24.0); // mid-water
        assert!(rm.is_water(e, n, probe));
        let s = rm.surface_z(e, n, probe).expect("bounded surface");
        let b = rm.bottom_z(e, n, probe).expect("bounded bottom");
        assert!((s - (-4.0)).abs() < 0.1, "surface ≈ -4, got {s}");
        assert!((b - (-44.0)).abs() < 0.1, "bottom ≈ -44, got {b}");
        // Mutation-check: a different slab bottom moves bottom_z but not surface_z.
        let rm2 = RegionMap::water_slab(-30.0, -4.0);
        let b2 = rm2.bottom_z(e, n, probe).expect("bounded bottom");
        assert!((b2 - (-30.0)).abs() < 0.1, "bottom tracks the slab: {b2}");
        assert!((rm2.surface_z(e, n, probe).unwrap() - (-4.0)).abs() < 0.1);
        // A dry point has no bottom.
        assert_eq!(rm.bottom_z(e, n, 10.0), None);
    }

    #[test]
    fn bottom_z_is_none_for_water_unbounded_below() {
        // `flat_below`: everything below top_z is water forever — no bottom exists. bottom_z must
        // return None (the honest answer), NOT a fabricated floor. This is the design's STOP
        // condition (§5.2): if real `.wtr` volumes were unbounded below, that would be an owner
        // finding — this test pins the primitive's behaviour so the harness can count such columns.
        let rm = RegionMap::flat_below(0.0);
        assert!(rm.is_water(0.0, 0.0, -100.0));
        assert_eq!(rm.bottom_z(0.0, 0.0, -100.0), None, "unbounded-below water has no bottom");
    }

    #[test]
    fn water_region_aabbs_bounds_a_boxed_pond() {
        // `box_below`: water only inside north[0,64] × east[0,32] and below top_z=-4. The water leaf
        // is bounded on all six sides by axis-aligned planes, so the AABB is TIGHT — assert against
        // the hand-authored box, not the model.
        let rm = RegionMap::box_below(0.0, 64.0, 0.0, 32.0, -4.0);
        let boxes = rm.water_region_aabbs((-100.0, 100.0, -100.0, 100.0, -80.0, 40.0));
        assert_eq!(boxes.len(), 1, "one water leaf");
        let (ex, ny, zr) = boxes[0];
        // east ∈ [0,32], north ∈ [0,64], z ∈ [-80, -4] (bottom = the query's zmin here).
        assert!((ex[0] - 0.0).abs() < 0.5 && (ex[1] - 32.0).abs() < 0.5, "east {ex:?}");
        assert!((ny[0] - 0.0).abs() < 0.5 && (ny[1] - 64.0).abs() < 0.5, "north {ny:?}");
        assert!(zr[1] <= -4.0 + 0.5, "z top ≈ -4: {zr:?}");
        // Every corner-centre of the reported box that tests wet must lie within the box we asked.
        assert!(rm.is_water((ex[0] + ex[1]) * 0.5, (ny[0] + ny[1]) * 0.5, -20.0));
        // A dry map yields no water AABBs.
        assert!(RegionMap::zone_line_below(0.0, 7)
            .water_region_aabbs((-100.0, 100.0, -100.0, 100.0, -80.0, 40.0)).is_empty());
    }

    #[test]
    fn find_interior_point_handles_oblique_region() {
        // Zone-line region = the half-space north+east > 50, bounded by an OBLIQUE plane the AABB
        // can't represent. The AABB centre (0,0) is on the WRONG side, so constraint projection must
        // move the candidate into the region (a coarse grid could otherwise miss a thin slice). #230
        let rm = RegionMap { nodes: vec![
            // node1: dist = north + east - 50; >0 → leaf2 (zone-line idx 7), <0 → leaf3 (normal)
            BspNode { normal: [1.0, 1.0, 0.0], split: -50.0, special: 0, left: 2, right: 3, zone_line_index: 0 },
            BspNode { normal: [0.0; 3], split: 0.0, special: REGION_ZONE_LINE, left: 0, right: 0, zone_line_index: 7 },
            BspNode { normal: [0.0; 3], split: 0.0, special: 0, left: 0, right: 0, zone_line_index: 0 },
        ] };
        let pts = rm.zone_line_region_points((-100.0, 100.0, -100.0, 100.0, -10.0, 10.0));
        assert_eq!(pts.len(), 1, "one zone-line region");
        let (idx, p) = pts[0];
        assert_eq!(idx, 7);
        // p = [east, north, z]; must be inside the oblique region and classify correctly.
        assert!(p[0] + p[1] > 50.0, "point inside north+east>50: {p:?}");
        assert_eq!(rm.zone_line_at(p[0], p[1], p[2]), Some(7), "returned point validates: {p:?}");
    }
}
