# Static collision geometry decoder

The `eqoxide-assets::static_collision` module decodes the source-independent collision component based on the [asset server's historical version-1 geometry contract](https://github.com/djhenry/eqoxide_asset_server/blob/b3faa47e70f88d81c58ac90ef33d3488ecde7c4d/docs/static-collision-contract.md). It implements the geometry-only step tracked in [issue #1154](https://github.com/djhenry/eqoxide/issues/1154), part of [project #1126](https://github.com/djhenry/eqoxide/issues/1126).

`decode_static_collision(bytes, &CollisionDecodeLimits)` returns owned server-axis position pools, indexed triangle primitives and flat instances with stable opaque owner identities. Each mesh retains one shared position pool. Indices preserve counterclockwise orientation. The decoder applies the inverse proper asset rotation `(x,y,z) -> (x,-z,y)` and conjugates instance matrices without reversing winding or adding an actor height offset.

The returned `CollisionHeader` requires artifact schema 1, collision metadata version 1, reader contract 2 and mandatory `static-collision-triangles-v1`. The optional capabilities are `eqoxide-source-query-frames-preserved-v1`, its earlier spelling, and `static-collision-local-triangles-v1`. Each capability must appear once at most, and the source-frame declaration may use only one spelling. `CollisionAvailability` distinguishes `Available` from `AvailableEmpty`. Missing or unsupported data is an error. `InspectionQueryPolicy` records front-face or both-face segment inspection metadata. It describes the file's declared policy and adds no runtime query support.

`CollisionHeader::query_unit_frames` is `QueryUnitFrames::DeclaredSourceQueryFramesPreserved` only when the explicit required capability `eqoxide-source-query-frames-preserved-v1` is present. Otherwise it is `Unspecified`, including older packages with scaled instances. Capability ordering does not change the declaration. The decoder preserves the supported capability set in the header and continues to apply the resource limit to it, even for known-empty geometry.

The source-frame declaration is eqoxide's producer assertion that it preserves the supplied source collision query frames: terrain uses decoded world query units, while models use decoded model-local query units with scale retained in instance transforms. It establishes no universal EQ/RoF2 unit or source/game authentication, and does not verify native behavior. Folding instance scale into local vertices or otherwise changing those units violates the declaration even when the world surface looks identical. Importers must establish the source frames before opting in; bare coordinates cannot prove preservation. The decoder reports the declaration, not source verification, native agreement or query support. Future query policy and reference-engine fidelity are separate work. No additional metric fields or new query policy IDs are introduced. The earlier `static-collision-query-unit-frames-v1` capability spelling is accepted as an alias for the same declaration and reports the same identifier.

Available geometry requires embedded FLOAT VEC3 positions with truthful min/max, u32 scalar indices, explicit TRIANGLES, one JSON and one BIN chunk, and one scene selecting every flat owner node exactly once. Every declared descriptor and mesh primitive is validated, including unused resources. The collision profile refuses duplicate object keys recursively before interpreting original header tokens or resource/owner metadata, including equivalent escaped key spellings. Unsupported visual attributes, materials, extensions, URI resources and hidden application keys are refused. Owner IDs are required and unique; names and local node order cannot invent identities. Placement allows only finite affine proper rotation, positive uniform scale and translation.

Known-empty components use a JSON-only GLB with `scenes: [{}]`, omitted core geometry arrays and no BIN chunk. This legal core scene representation does not need a dummy triangle. Its decoded bounds are absent; it certifies only an empty declared triangle candidate dataset, not an empty world.

The default `CollisionHeader::geometry_profile` is `CollisionGeometryProfile::WorldF32`.
That profile requires nonzero cross products widened from f32 positions to f64
for local triangles and for instanced triangles evaluated in f32 world coordinates.

The [local-triangle profile](https://github.com/djhenry/eqoxide_asset_server/blob/main/docs/static-collision-local-triangles.md)
selects `CollisionGeometryProfile::LocalTriangles` through its required capability.
The decoder tests the represented local triangles for exact zero area and retains
their position pools and instance matrices. The finite affine transform checks
ensure each represented linear map is invertible and preserves orientation.
Each indexed world coordinate is enclosed using exact f32 products in f64 and
outward-rounded sums. The resulting server bounds round outward to finite f32.
Values outside the finite f32 bounds range are refused. Earlier decoders refuse
the required capability. The GLB layout uses the same positions and node
transforms, and the source-unit declaration is independent.

Both profiles use indexed transformed surfaces for world bounds. Unreferenced
positions still require finite local coordinates and enter accessor min/max.
The visual decoder retains its existing framing rule, which includes
unreferenced vertices.

Private shared helpers handle bounded GLB chunks, original fixed-number tokens, dense accessor layouts and coordinate mechanics. Validated accessor handles contain their borrowed BIN and private descriptors; read methods check type, width and index instead of accepting substitute bytes. Visual and collision APIs retain distinct role validation, output types and limits. The visual profile still requires BIN, materials and its existing attribute formats.

## Limits

All counters use checked arithmetic before their corresponding scans or retained copies. These limits bound logical bytes and work; they do not measure allocator overhead or total process memory. Accessor validation charges all declared aliases before payload scans. Mesh primitive, retained pool/index and expanded instance budgets are separate. World work counts paired asset/server evaluations at each indexed reference, three per instanced triangle.

| `CollisionDecodeLimits` field | Default |
| --- | ---: |
| `max_glb_bytes` | 134217728 |
| `max_json_bytes` | 8388608 |
| `max_geometry_bytes` | 134217728 |
| `max_accessor_validation_bytes` | 268435456 |
| `max_resources` | 100000 |
| `max_vertices` | 5000000 |
| `max_indices` | 15000000 |
| `max_expanded_triangles` | 5000000 |
| `max_world_vertices` | 50000000 |

Callers must bound ingestion before allocating the input slice. The [inspection example](../crates/eqoxide-assets/examples/static_collision_probe.rs) checks file size and uses a capped read that also handles growth during ingestion:

```sh
cargo run -p eqoxide-assets --example static_collision_probe -- INPUT.glb
```

The example reports geometry/instance counts, bounded samples, indexed bounds, availability, declared policy and `query_unit_frames` (`unspecified` or `declared-source-query-frames-preserved`); it explicitly reports segment operations unimplemented. It is a decoder inspection tool. Hashed scene-component pairing, query arithmetic and operation budgets, transactional activation, source coverage and gameplay acceptance remain separate work.

The [synthetic fixture provenance](../crates/eqoxide-assets/tests/fixtures/static-collision-v1.md) records regeneration through the actual producer. These producer-to-decoder checks establish the geometry boundary; they do not demonstrate gameplay or native collision completeness.
