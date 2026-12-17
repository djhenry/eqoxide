use eqoxide_assets::static_visual::{decode_static_visual, DecodeLimits, StaticAlphaMode};
use serde_json::{json, Value};
const FIXTURE: &[u8] = include_bytes!("fixtures/static-visual-v1.glb");
fn parts(bytes: &[u8]) -> (Value, Vec<u8>) {
    let n = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let j = serde_json::from_slice(&bytes[20..20 + n]).unwrap();
    (j, bytes[28 + n..].to_vec())
}
fn glb(j: Value, bin: Vec<u8>) -> Vec<u8> {
    let mut j = serde_json::to_vec(&j).unwrap();
    while j.len() % 4 != 0 {
        j.push(b' ');
    }
    let mut b = b"glTF".to_vec();
    b.extend(2u32.to_le_bytes());
    b.extend(((28 + j.len() + bin.len()) as u32).to_le_bytes());
    b.extend((j.len() as u32).to_le_bytes());
    b.extend(b"JSON");
    b.extend(j);
    b.extend((bin.len() as u32).to_le_bytes());
    b.extend(b"BIN\0");
    b.extend(bin);
    b
}
fn edited(f: impl FnOnce(&mut Value)) -> Vec<u8> {
    let (mut j, b) = parts(FIXTURE);
    f(&mut j);
    glb(j, b)
}
fn rejected(bytes: &[u8]) {
    assert!(decode_static_visual(bytes, &DecodeLimits::default()).is_err());
}
#[test]
fn producer_fixture_preserves_geometry_materials_and_instances() {
    let s = decode_static_visual(FIXTURE, &DecodeLimits::default()).unwrap();
    assert_eq!(s.header.schema_version, 1);
    assert_eq!(s.header.requirements.reader_version, 2);
    assert_eq!(s.meshes.len(), 1);
    assert_eq!(s.instances.len(), 2);
    for (a, b) in s.bounds.min.into_iter().zip([-3., -7., 2.]) {
        assert!((a - b).abs() < 1e-4);
    }
    for (a, b) in s.bounds.max.into_iter().zip([16.44179, 13., 6.5]) {
        assert!((a - b).abs() < 1e-4);
    }
    assert_eq!(
        s.materials[0].alpha_mode,
        StaticAlphaMode::Mask { cutoff: 0.37 }
    );
    assert_eq!(s.materials[0].base_color, [0.8, 0.6, 0.2, 0.65]);
    assert!(s.meshes[0].primitives[0].colors.is_some());
    assert!(s.meshes[0].primitives[1].colors.is_none());
    assert_eq!(s.images.len(), 1);
    assert_eq!(s.textures[0].image_index, 0);
    assert_eq!((s.images[0].width, s.images[0].height), (1, 1));
}
#[test]
fn header_requires_declared_color_support_and_semantic_integral_versions() {
    let equivalent = edited(|j| {
        j["extras"]["eqoxideAsset"]["schemaVersion"] = json!(1.0);
        j["extras"]["eqoxideAsset"]["requirements"]["reader_version"] = json!(2.0);
    });
    assert!(decode_static_visual(&equivalent, &DecodeLimits::default()).is_ok());
    rejected(&edited(|j| {
        j["extras"]["eqoxideAsset"]["requirements"]["capabilities"] = json!(["static-visual-v1"])
    }));
    for change in [json!(1.5), json!(-1), json!(4294967296u64)] {
        rejected(&edited(|j| {
            j["extras"]["eqoxideAsset"]["schemaVersion"] = change
        }));
    }
}
#[test]
fn external_images_and_unsupported_features_fail() {
    rejected(&edited(|j| {
        j["images"][0] = json!({
            "uri": "data:image/png;base64,AA=="
        })
    }));
    rejected(&edited(|j| {
        j["images"][0] = json!({
            "uri": "file:///secret.png"
        })
    }));
    rejected(&edited(|j| j["nodes"][0]["children"] = json!([1])));
    rejected(&edited(|j| {
        j["materials"][0]["extras"] = json!({
            "eqAdditive": true
        })
    }));
    rejected(&edited(|j| j["animations"] = json!([])));
}
#[test]
fn truncated_accessor_and_budget_fail_without_mutating_source() {
    let source = edited(|j| j["accessors"][0]["count"] = json!(100000000));
    let before = source.clone();
    rejected(&source);
    assert_eq!(source, before);
    let mut limits = DecodeLimits::default();
    limits.max_geometry_bytes = 1;
    assert!(decode_static_visual(FIXTURE, &limits).is_err());
    limits = DecodeLimits::default();
    limits.max_png_bytes = 1;
    assert!(decode_static_visual(FIXTURE, &limits).is_err());
}
fn replace_accessor(
    j: &mut Value,
    bin: &mut Vec<u8>,
    accessor: usize,
    data: &[u8],
    component: u32,
    normalized: bool,
) {
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let offset = bin.len();
    bin.extend(data);
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let view = j["bufferViews"].as_array().unwrap().len();
    j["bufferViews"].as_array_mut().unwrap().push(json!({
        "buffer": 0,
        "byteOffset": offset,
        "byteLength": data.len(),
        "target": 34962
    }));
    j["buffers"][0]["byteLength"] = json!(bin.len());
    j["accessors"][accessor]["bufferView"] = json!(view);
    j["accessors"][accessor]["componentType"] = json!(component);
    j["accessors"][accessor]["normalized"] = json!(normalized);
}
#[test]
fn normalized_integer_primary_uvs_and_full_rgba_are_retained() {
    let (mut j, mut bin) = parts(FIXTURE);
    replace_accessor(
        &mut j,
        &mut bin,
        2,
        &[0, 255, 0, 0, 128, 0, 0, 0, 255, 255, 0, 0],
        5121,
        true,
    );
    let uv_view = j["accessors"][2]["bufferView"].as_u64().unwrap() as usize;
    j["bufferViews"][uv_view]["byteStride"] = json!(4);
    let colors: Vec<u8> = [
        65535u16, 0, 32768, 16384, 0, 65535, 0, 65535, 0, 0, 65535, 0,
    ]
    .into_iter()
    .flat_map(u16::to_le_bytes)
    .collect();
    replace_accessor(&mut j, &mut bin, 4, &colors, 5123, true);
    let s = decode_static_visual(&glb(j, bin), &DecodeLimits::default()).unwrap();
    assert_eq!(s.meshes[0].uvs[0], [0., 1.]);
    assert!((s.meshes[0].uvs[1][0] - 128. / 255.).abs() < 1e-7);
    assert_eq!(
        s.meshes[0].primitives[0].colors.as_ref().unwrap()[0],
        [1., 0., 32768. / 65535., 16384. / 65535.]
    );
}
#[test]
fn packed_unsigned_byte_uvs_fail_descriptor_validation_even_when_unused() {
    for used in [true, false] {
        for target in [true, false] {
            let (mut j, mut bin) = parts(FIXTURE);
            let accessor = if used {
                2
            } else {
                let descriptor = j["accessors"][2].clone();
                let accessors = j["accessors"].as_array_mut().unwrap();
                accessors.push(descriptor);
                accessors.len() - 1
            };
            replace_accessor(
                &mut j,
                &mut bin,
                accessor,
                &[0, 255, 128, 0, 255, 255],
                5121,
                true,
            );
            let view = j["accessors"][accessor]["bufferView"].as_u64().unwrap() as usize;
            if !target {
                j["bufferViews"][view]
                    .as_object_mut()
                    .unwrap()
                    .remove("target");
            }
            let error = decode_static_visual(&glb(j, bin), &DecodeLimits::default()).unwrap_err();
            assert!(
                error.to_string().contains("invalid vertex accessor layout"),
                "{error:#}"
            );
        }
    }
}
#[test]
fn distinct_bound_vertex_accessors_sharing_a_view_require_explicit_stride() {
    let (mut j, bin) = parts(FIXTURE);
    let normal_view = j["accessors"][1]["bufferView"].as_u64().unwrap() as usize;
    j["accessors"][2]["bufferView"] = json!(normal_view);
    let error =
        decode_static_visual(&glb(j.clone(), bin.clone()), &DecodeLimits::default()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("shared vertex attribute bufferView requires byteStride"),
        "{error:#}"
    );
    j["bufferViews"][normal_view]["byteStride"] = json!(12);
    let scene = decode_static_visual(&glb(j, bin), &DecodeLimits::default()).unwrap();
    assert_eq!(scene.meshes[0].uvs[0], [0.0, 2.0 / 5.0_f32.sqrt()]);

    // The original fixture reuses the same accessors across primitives without
    // explicit strides. An unused distinct alias must not change that validity.
    let (mut j, bin) = parts(FIXTURE);
    let alias = j["accessors"][1].clone();
    j["accessors"].as_array_mut().unwrap().push(alias);
    assert!(decode_static_visual(&glb(j, bin), &DecodeLimits::default()).is_ok());
}
#[test]
fn framing_bounds_include_unreferenced_vertices_in_the_instanced_pool() {
    let (mut j, mut bin) = parts(FIXTURE);
    for (accessor, lanes) in [(0, 3), (1, 3), (2, 2), (4, 4)] {
        let view = j["accessors"][accessor]["bufferView"].as_u64().unwrap() as usize;
        let offset = j["bufferViews"][view]["byteOffset"].as_u64().unwrap() as usize;
        let mut data = bin[offset..offset + 3 * lanes * 4].to_vec();
        if accessor == 0 {
            data.extend(
                [100.0_f32, 200.0, 300.0]
                    .into_iter()
                    .flat_map(f32::to_le_bytes),
            );
            j["accessors"][accessor]["max"] = json!([100.0, 200.0, 300.0]);
        } else {
            data.extend_from_slice(&bin[offset..offset + lanes * 4]);
        }
        replace_accessor(&mut j, &mut bin, accessor, &data, 5126, false);
        j["accessors"][accessor]["count"] = json!(4);
    }
    j["nodes"] = json!([{"mesh": 0}]);
    j["scenes"][0]["nodes"] = json!([0]);
    let scene = decode_static_visual(&glb(j, bin), &DecodeLimits::default()).unwrap();
    assert!(scene.meshes[0]
        .primitives
        .iter()
        .flat_map(|p| &p.indices)
        .all(|i| *i < 3));
    assert_eq!(scene.meshes[0].positions[3], [100.0, -300.0, 200.0]);
    assert_eq!(scene.bounds.min, [0.0, -300.0, 0.0]);
    assert_eq!(scene.bounds.max, [100.0, 2.0, 200.0]);
}
#[test]
fn embedded_sixteen_bit_png_is_fully_validated_and_preserved_exactly() {
    use image::ImageEncoder;
    let mut png = vec![];
    let pixels: Vec<u8> = [0x1234u16, 0xabcd, 0x5678, 0x9abc]
        .into_iter()
        .flat_map(u16::to_ne_bytes)
        .collect();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&pixels, 1, 1, image::ExtendedColorType::Rgba16)
        .unwrap();
    let (mut j, mut bin) = parts(FIXTURE);
    let offset = bin.len();
    bin.extend(&png);
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    j["bufferViews"][0]["byteOffset"] = json!(offset);
    j["bufferViews"][0]["byteLength"] = json!(png.len());
    j["buffers"][0]["byteLength"] = json!(bin.len());
    let s = decode_static_visual(&glb(j.clone(), bin.clone()), &DecodeLimits::default()).unwrap();
    assert_eq!(s.images[0].png_bytes, png);
    let mut limits = DecodeLimits::default();
    limits.max_decoded_png_bytes = 7;
    assert!(decode_static_visual(&glb(j.clone(), bin.clone()), &limits).is_err());
    // Corrupt actual IDAT content, not just a declaration.
    let idat = png.windows(4).position(|w| w == b"IDAT").unwrap();
    bin[offset + idat + 4] ^= 0x80;
    rejected(&glb(j, bin));
}
#[test]
fn geometry_axes_normals_winding_and_color_isolation_are_explicit() {
    let (j, bin) = parts(FIXTURE);
    let s = decode_static_visual(FIXTURE, &DecodeLimits::default()).unwrap();
    let pos = j["bufferViews"][1]["byteOffset"].as_u64().unwrap() as usize;
    for i in 0..3 {
        let floats: Vec<f32> = bin[pos + 12 * i..pos + 12 * i + 12]
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        assert_eq!(s.meshes[0].positions[i], [floats[0], -floats[2], floats[1]]);
    }
    assert_eq!(
        s.meshes[0].normals,
        vec![[0., -1. / 5.0_f32.sqrt(), 2. / 5.0_f32.sqrt()]; 3]
    );
    assert_eq!(s.meshes[0].primitives[0].indices, vec![0, 1, 2]);
    assert_eq!(s.meshes[0].primitives[1].indices, vec![0, 2, 1]);
    assert_eq!(
        s.meshes[0].primitives[0].colors.as_ref().unwrap()[0],
        [0.2, 0.4, 0.8, 0.35]
    );
}
#[test]
fn source_names_and_collision_names_do_not_control_visual_dispatch() {
    let renamed = edited(|j| {
        j["asset"]["generator"] = json!("another importer");
        j["meshes"][0]["name"] = json!("__collision__");
        j["images"][0]["name"] = json!("different source.png");
        j["materials"][0]["name"] = json!("opaque-native-label");
    });
    let s = decode_static_visual(&renamed, &DecodeLimits::default()).unwrap();
    assert_eq!(s.meshes[0].name, "__collision__");
    assert_eq!(s.meshes[0].primitives.len(), 2);
    assert_eq!(s.materials[0].texture_index, Some(0));
    assert_eq!(s.bounds.min, [-3., -7., 2.]);
}
#[test]
fn strict_material_features_reject_loss_and_preserve_blend() {
    for (key, val) in [
        (
            "extras",
            json!({
                "eqAnim": {
                }
            }),
        ),
        (
            "normalTexture",
            json!({
                "index": 0
            }),
        ),
        (
            "occlusionTexture",
            json!({
                "index": 0
            }),
        ),
        ("emissiveFactor", json!([0., 0., 0.])),
        ("extensions", json!({})),
    ] {
        rejected(&edited(|j| j["materials"][0][key] = val));
    }
    for (key, val) in [
        ("metallicFactor", json!(0.5)),
        ("roughnessFactor", json!(0.8)),
        (
            "metallicRoughnessTexture",
            json!({
                "index": 0
            }),
        ),
    ] {
        rejected(&edited(|j| {
            j["materials"][0]["pbrMetallicRoughness"][key] = val
        }));
    }
    rejected(&edited(|j| {
        j["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["texCoord"] = json!(1)
    }));
    rejected(&edited(|j| {
        j["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["extensions"] = json!({
            "KHR_texture_transform": {
            }
        })
    }));
    let blend = edited(|j| {
        j["materials"][0]["alphaMode"] = json!("BLEND");
        j["materials"][0]
            .as_object_mut()
            .unwrap()
            .remove("alphaCutoff");
        j["materials"][0]["doubleSided"] = json!(true);
    });
    let s = decode_static_visual(&blend, &DecodeLimits::default()).unwrap();
    assert_eq!(s.materials[0].alpha_mode, StaticAlphaMode::Blend);
    assert!(s.materials[0].double_sided);
}
#[test]
fn unused_resources_are_validated_and_image_aliases_are_budgeted() {
    rejected(&edited(|j| {
        j["images"].as_array_mut().unwrap().push(json!({
            "uri": "https://example.com/bad.png"
        }))
    }));
    rejected(&edited(|j| {
        j["textures"].as_array_mut().unwrap().push(json!({
            "source": 999
        }))
    }));
    rejected(&edited(|j| {
        j["accessors"].as_array_mut().unwrap().push(json!({
            "bufferView": 99,
            "componentType": 5126,
            "count": 3,
            "type": "VEC3"
        }))
    }));
    rejected(&edited(|j| {
        j["bufferViews"].as_array_mut().unwrap().push(json!({
            "buffer": 0,
            "byteOffset": u64::MAX,
            "byteLength": 5
        }))
    }));
    let aliases = edited(|j| {
        let image = j["images"][0].clone();
        j["images"].as_array_mut().unwrap().push(image);
        j["textures"].as_array_mut().unwrap().push(json!({
            "source": 0
        }));
    });
    let s = decode_static_visual(&aliases, &DecodeLimits::default()).unwrap();
    assert_eq!(s.images.len(), 2);
    assert_eq!(s.textures.len(), 2);
    let mut limits = DecodeLimits::default();
    limits.max_png_bytes = s.images[0].png_bytes.len();
    assert!(decode_static_visual(&aliases, &limits).is_err());
}
#[test]
fn malformed_header_and_unsupported_scene_contracts_are_rejected() {
    for (key, value) in [
        ("schemaVersion", json!(2)),
        ("role", json!("collision")),
        ("coordinateProfile", json!("legacy")),
        ("unitScale", json!(0.01)),
        ("bakeRevision", json!("AB")),
        ("unknownFlag", json!(true)),
    ] {
        rejected(&edited(|j| j["extras"]["eqoxideAsset"][key] = value));
    }
    rejected(&edited(|j| {
        j.as_object_mut()
            .unwrap()
            .remove("extras")
            .map(|_| ())
            .unwrap()
    }));
    rejected(&edited(|j| {
        j["extras"]["eqoxideAsset"]["requirements"]["capabilities"] =
            json!(["static-visual-v1", "future-effect"])
    }));
    rejected(&edited(|j| {
        j["meshes"][0]["primitives"][0]["targets"] = json!([])
    }));
    rejected(&edited(|j| {
        j["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_1"] = json!(2)
    }));
    rejected(&edited(|j| j["accessors"][0]["sparse"] = json!({})));
    rejected(&edited(|j| j["samplers"] = json!([])));
    rejected(&edited(|j| j["textures"][0]["sampler"] = json!(0)));
    rejected(&edited(|j| j["scenes"][0]["nodes"] = json!([0, 0])));
    rejected(&edited(|j| j["nodes"][1]["mesh"] = json!(99)));
    rejected(&edited(|j| {
        j["buffers"][0]["uri"] = json!("data:application/octet-stream;base64,AA==")
    }));
}
#[test]
fn matrix_profile_rejects_reflection_shear_nonuniform_and_projective() {
    for (index, value) in [(0, -1.), (0, 2.), (1, 0.1), (3, 0.000001), (15, 0.)] {
        rejected(&edited(|j| {
            j["nodes"][1]["matrix"][index] = json!(value);
        }));
    }
    let huge = edited(|j| {
        for index in [0, 5, 10, 12] {
            j["nodes"][1]["matrix"][index] = json!(f32::MAX);
        }
    });
    rejected(&huge);
}
#[test]
fn all_payload_budgets_and_truncation_are_enforced() {
    for field in 0..7 {
        let mut limits = DecodeLimits::default();
        match field {
            0 => limits.max_glb_bytes = 1,
            1 => limits.max_json_bytes = 1,
            2 => limits.max_geometry_bytes = 1,
            3 => limits.max_png_bytes = 1,
            4 => limits.max_decoded_png_bytes = 1,
            5 => limits.max_single_png_bytes = 1,
            _ => limits.max_resources = 1,
        };
        assert!(
            decode_static_visual(FIXTURE, &limits).is_err(),
            "budget {field}"
        );
    }
    let mut limits = DecodeLimits::default();
    limits.max_png_dimension = 0;
    assert!(decode_static_visual(FIXTURE, &limits).is_err());
    for end in 0..FIXTURE.len() {
        rejected(&FIXTURE[..end]);
    }
    rejected(&edited(|j| {
        j["accessors"][0]["byteOffset"] = json!(u64::MAX)
    }));
    rejected(&edited(|j| j["accessors"][0]["count"] = json!(u64::MAX)));
    rejected(&edited(|j| j["accessors"][0]["normalized"] = json!(true)));
}
#[test]
fn declared_accessor_extents_and_vertex_layout_must_be_truthful() {
    rejected(&edited(|j| j["accessors"][0]["min"] = json!([4., 0., -2.])));
    rejected(&edited(|j| j["accessors"][0]["max"] = json!([0., 1., 0.])));
    rejected(&edited(|j| {
        j["accessors"][0].as_object_mut().unwrap().remove("min");
    }));
    rejected(&edited(|j| j["bufferViews"][1]["target"] = json!(34963)));
    rejected(&edited(|j| j["bufferViews"][4]["target"] = json!(34962)));
    rejected(&edited(|j| {
        j["accessors"][0]["max"] = json!([1e100, 1., 0.])
    }));
    let (mut j, mut bin) = parts(FIXTURE);
    replace_accessor(&mut j, &mut bin, 2, &[0, 255, 128, 0, 255, 255], 5121, true);
    rejected(&glb(j, bin));
}
#[test]
fn json_material_normalization_cannot_be_rounded_into_range() {
    rejected(&edited(|j| {
        j["materials"][0]["alphaCutoff"] = json!(1.00000001)
    }));
    rejected(&edited(|j| {
        j["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"][0] = json!(1.00000001)
    }));
    rejected(&edited(|j| {
        j["materials"][0]["pbrMetallicRoughness"]["metallicFactor"] = json!(1e-100)
    }));
}
fn replace_png(j: &mut Value, bin: &mut Vec<u8>, png: &[u8]) {
    let offset = bin.len();
    bin.extend(png);
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    j["bufferViews"][0]["byteOffset"] = json!(offset);
    j["bufferViews"][0]["byteLength"] = json!(png.len());
    j["buffers"][0]["byteLength"] = json!(bin.len());
}
#[test]
fn png_requires_complete_static_stream_including_end_and_crc() {
    let (j, bin) = parts(FIXTURE);
    let n = j["bufferViews"][0]["byteLength"].as_u64().unwrap() as usize;
    let original = &bin[..n];
    let mut no_end = original.to_vec();
    no_end.truncate(n - 12);
    let mut trailing = original.to_vec();
    trailing.extend(b"junk");
    let mut bad_crc = original.to_vec();
    bad_crc[n - 1] ^= 1;
    for png in [no_end, trailing, bad_crc] {
        let (mut j, mut bin) = parts(FIXTURE);
        replace_png(&mut j, &mut bin, &png);
        rejected(&glb(j, bin));
    }
}
#[test]
fn animated_png_is_not_silently_reduced_to_one_frame() {
    let (mut j, mut bin) = parts(FIXTURE);
    let n = j["bufferViews"][0]["byteLength"].as_u64().unwrap() as usize;
    let mut png = bin[..33].to_vec();
    png.extend(8u32.to_be_bytes());
    let mut chunk = b"acTL".to_vec();
    chunk.extend(1u32.to_be_bytes());
    chunk.extend(0u32.to_be_bytes());
    png.extend(&chunk);
    png.extend(crc32fast::hash(&chunk).to_be_bytes());
    png.extend(&bin[33..n]);
    replace_png(&mut j, &mut bin, &png);
    rejected(&glb(j, bin));
}
#[test]
fn header_numbers_are_exact_even_beyond_f64_precision() {
    let (j, bin) = parts(FIXTURE);
    let json = serde_json::to_string(&j).unwrap();
    for (old, new) in [
        (
            "\"schemaVersion\":1",
            "\"schemaVersion\":1.00000000000000001",
        ),
        (
            "\"reader_version\":2",
            "\"reader_version\":2.00000000000000001",
        ),
        ("\"unitScale\":1.0", "\"unitScale\":1.00000000000000001"),
    ] {
        assert!(json.contains(old));
        let changed = json.replace(old, new);
        rejected(&raw_glb(changed, bin.clone()));
    }
    for version in ["1.0", "1e0", "10e-1", "0.001e3", "1.00000000000000000000"] {
        let changed = json.replace(
            "\"schemaVersion\":1",
            &format!("\"schemaVersion\":{version}"),
        );
        assert!(
            decode_static_visual(&raw_glb(changed, bin.clone()), &DecodeLimits::default()).is_ok(),
            "{version}"
        );
    }
}
fn raw_glb(json: String, bin: Vec<u8>) -> Vec<u8> {
    let mut json = json.into_bytes();
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let mut b = b"glTF".to_vec();
    b.extend(2u32.to_le_bytes());
    b.extend(((28 + json.len() + bin.len()) as u32).to_le_bytes());
    b.extend((json.len() as u32).to_le_bytes());
    b.extend(b"JSON");
    b.extend(json);
    b.extend((bin.len() as u32).to_le_bytes());
    b.extend(b"BIN\0");
    b.extend(bin);
    b
}
#[test]
fn world_evaluation_budget_counts_shared_mesh_instances_before_bounds_work() {
    let mut limits = DecodeLimits::default();
    limits.max_world_vertices = 5;
    let source = FIXTURE.to_vec();
    let before = source.clone();
    assert!(decode_static_visual(&source, &limits).is_err());
    assert_eq!(source, before);
    limits.max_world_vertices = 6;
    assert!(decode_static_visual(FIXTURE, &limits).is_ok());
}
#[test]
fn resource_count_cannot_round_fractional_json_to_unsigned_integer() {
    let (j, bin) = parts(FIXTURE);
    let json = serde_json::to_string(&j).unwrap();
    let changed = json.replacen("\"count\":3", "\"count\":3.00000000000000001", 1);
    assert_ne!(changed, json);
    rejected(&raw_glb(changed, bin));
}
#[test]
fn material_reference_cannot_round_fractional_json_to_unsigned_integer() {
    let (j, bin) = parts(FIXTURE);
    let json = serde_json::to_string(&j).unwrap();
    let changed = json.replacen("\"material\":1", "\"material\":1.00000000000000001", 1);
    assert_ne!(changed, json);
    rejected(&raw_glb(changed, bin));
}
#[test]
fn scene_root_reference_cannot_round_fractional_json_to_unsigned_integer() {
    let (j, bin) = parts(FIXTURE);
    let json = serde_json::to_string(&j).unwrap();
    let changed = json.replacen("\"nodes\":[0,1]", "\"nodes\":[0,1.00000000000000001]", 1);
    assert_ne!(changed, json);
    rejected(&raw_glb(changed, bin));
}
#[test]
fn mesh_reference_cannot_round_fractional_json_to_unsigned_integer() {
    let (mut j, bin) = parts(FIXTURE);
    let mesh = j["meshes"][0].clone();
    j["meshes"].as_array_mut().unwrap().push(mesh);
    j["nodes"][1]["mesh"] = json!(1);
    let json = serde_json::to_string(&j).unwrap();
    let changed = json.replacen("\"mesh\":1", "\"mesh\":1.00000000000000001", 1);
    assert_ne!(changed, json);
    rejected(&raw_glb(changed, bin));
}
#[test]
fn accessor_validation_work_budget_counts_unused_aliases_before_payload_scan() {
    let mut limits = DecodeLimits::default();
    limits.max_accessor_validation_bytes = 156;
    assert!(decode_static_visual(FIXTURE, &limits).is_ok());
    let aliases = edited(|j| {
        let accessor = j["accessors"][0].clone();
        j["accessors"].as_array_mut().unwrap().push(accessor);
    });
    let before = aliases.clone();
    assert!(decode_static_visual(&aliases, &limits).is_err());
    assert_eq!(aliases, before);
    limits.max_accessor_validation_bytes = 192;
    assert!(decode_static_visual(&aliases, &limits).is_ok());
}
#[test]
fn accessor_work_preflight_precedes_even_the_first_invalid_payload_value() {
    let (mut j, mut bin) = parts(FIXTURE);
    let alias = j["accessors"][0].clone();
    j["accessors"].as_array_mut().unwrap().push(alias);
    let offset = j["bufferViews"][1]["byteOffset"].as_u64().unwrap() as usize;
    bin[offset..offset + 4].copy_from_slice(&f32::NAN.to_le_bytes());
    let source = glb(j, bin);
    let mut limits = DecodeLimits::default();
    limits.max_accessor_validation_bytes = 156;
    let error = decode_static_visual(&source, &limits)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("accessor validation bytes exceeds limit"),
        "{error}"
    );
    limits.max_accessor_validation_bytes = 192;
    let error = decode_static_visual(&source, &limits)
        .unwrap_err()
        .to_string();
    assert!(error.contains("nonfinite value"), "{error}");
}

fn duplicate_fixture(from: &str, to: &str) -> Vec<u8> {
    let (j, bin) = parts(FIXTURE);
    let raw = serde_json::to_string(&j).unwrap();
    assert!(raw.contains(from), "missing source token {from}");
    raw_glb(raw.replacen(from, to, 1), bin)
}
fn duplicate_refused(bytes: &[u8]) {
    let error = decode_static_visual(bytes, &DecodeLimits::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains("duplicate object key"), "{error}");
}
#[test]
fn duplicate_visual_header_tokens_cannot_hide_version_role_or_requirements() {
    for (from, to) in [
        ("\"schemaVersion\":1", "\"schemaVersion\":1.00000000000000000001,\"schemaVersion\":1"),
        ("\"reader_version\":2", "\"reader_version\":2.00000000000000000001,\"reader_version\":2"),
        ("\"unitScale\":1.0", "\"unitScale\":2,\"unitScale\":1.0"),
        ("\"role\":\"visual\"", "\"role\":\"collision\",\"role\":\"visual\""),
        ("\"capabilities\":[\"static-visual-v1\",\"vertex-rgba-v1\"]", "\"capabilities\":[\"unsupported-v1\"],\"capabilities\":[\"static-visual-v1\",\"vertex-rgba-v1\"]"),
    ] {
        duplicate_refused(&duplicate_fixture(from,to));
    }
}
#[test]
fn duplicate_visual_keys_are_refused_in_ancestor_resource_material_and_matrix_records() {
    for (from, to) in [
        (
            "\"extras\":{\"eqoxideAsset\"",
            "\"extras\":null,\"extras\":{\"eqoxideAsset\"",
        ),
        (
            "\"eqoxideAsset\":{",
            "\"eqoxideAsset\":null,\"eqoxideAsset\":{",
        ),
        ("\"count\":3", "\"count\":0,\"count\":3"),
        ("\"material\":1", "\"material\":999,\"material\":1"),
        (
            "\"alphaMode\":\"MASK\"",
            "\"alphaMode\":\"UNSUPPORTED\",\"alphaMode\":\"MASK\"",
        ),
    ] {
        duplicate_refused(&duplicate_fixture(from, to));
    }
    let (j, _) = parts(FIXTURE);
    let matrix = format!("\"matrix\":{}", j["nodes"][0]["matrix"]);
    duplicate_refused(&duplicate_fixture(
        &matrix,
        &format!("\"matrix\":[0],{matrix}"),
    ));
}
#[test]
fn identical_and_escaped_equivalent_visual_keys_are_still_duplicates() {
    for (from, to) in [
        (
            "\"schemaVersion\":1",
            "\"schemaVersion\":1,\"schemaVersion\":1",
        ),
        (
            "\"schemaVersion\":1",
            "\"schemaVersion\":1,\"schema\\u0056ersion\":1",
        ),
        ("\"count\":3", "\"count\":3,\"count\":3"),
    ] {
        duplicate_refused(&duplicate_fixture(from, to));
    }
}
#[test]
fn visual_duplicate_scan_preserves_chunk_byte_preflight_and_default_recursion_limit() {
    let source = duplicate_fixture(
        "\"schemaVersion\":1",
        "\"schemaVersion\":1,\"schemaVersion\":1",
    );
    let mut limits = DecodeLimits::default();
    limits.max_glb_bytes = source.len() - 1;
    assert!(decode_static_visual(&source, &limits)
        .unwrap_err()
        .to_string()
        .contains("encoded GLB exceeds byte limit"));
    let mut limits = DecodeLimits::default();
    limits.max_json_bytes = 1;
    assert!(decode_static_visual(&source, &limits)
        .unwrap_err()
        .to_string()
        .contains("invalid or excessive JSON chunk"));
    let nested = format!("\"schemaVersion\":{}1{}", "[".repeat(256), "]".repeat(256));
    let source = duplicate_fixture("\"schemaVersion\":1", &nested);
    let error = decode_static_visual(&source, &DecodeLimits::default()).unwrap_err();
    assert!(
        format!("{error:#}").contains("recursion limit exceeded"),
        "{error:#}"
    );
}

const PBR_CAPABILITY: &str = "pbr-metallic-roughness-factors-v1";
fn modern(f: impl FnOnce(&mut Value)) -> Vec<u8> {
    edited(|j| {
        j["extras"]["eqoxideAsset"]["requirements"]["capabilities"]
            .as_array_mut()
            .unwrap()
            .push(json!(PBR_CAPABILITY));
        f(j);
    })
}
#[test]
fn pbr_profile_preserves_factors_and_core_defaults_without_relaxing_legacy() {
    let bytes = modern(|j| {
        j["materials"][0]["pbrMetallicRoughness"]["metallicFactor"] = json!(0.7);
        j["materials"][0]["pbrMetallicRoughness"]["roughnessFactor"] = json!(0.23);
    });
    let scene = decode_static_visual(&bytes, &DecodeLimits::default()).unwrap();
    assert_eq!(
        scene.materials[0].surface,
        eqoxide_assets::static_visual::StaticSurfaceModel::Pbr {
            metallic: 0.7,
            roughness: 0.23
        }
    );
    let defaults = modern(|j| {
        let pbr = j["materials"][0]["pbrMetallicRoughness"]
            .as_object_mut()
            .unwrap();
        pbr.remove("metallicFactor");
        pbr.remove("roughnessFactor");
    });
    assert_eq!(
        decode_static_visual(&defaults, &DecodeLimits::default())
            .unwrap()
            .materials[0]
            .surface,
        eqoxide_assets::static_visual::StaticSurfaceModel::Pbr {
            metallic: 1.0,
            roughness: 1.0
        }
    );
    let (j, b) = parts(&bytes);
    let source = serde_json::to_string(&j).unwrap();
    for token in ["1.0000000000000000000001", "-1e-999"] {
        let source = source.replace(
            "\"metallicFactor\":0.7",
            &format!("\"metallicFactor\":{token}"),
        );
        let mut raw = source.into_bytes();
        while raw.len() % 4 != 0 {
            raw.push(b' ');
        }
        let mut glb = b"glTF".to_vec();
        glb.extend(2u32.to_le_bytes());
        glb.extend(((28 + raw.len() + b.len()) as u32).to_le_bytes());
        glb.extend((raw.len() as u32).to_le_bytes());
        glb.extend(b"JSON");
        glb.extend(raw);
        glb.extend((b.len() as u32).to_le_bytes());
        glb.extend(b"BIN\0");
        glb.extend(&b);
        rejected(&glb);
    }
    for value in [json!(-0.01), json!(1.0000000001), json!("0.5"), json!(null)] {
        for key in ["metallicFactor", "roughnessFactor"] {
            rejected(&modern(|j| {
                j["materials"][0]["pbrMetallicRoughness"][key] = value.clone()
            }));
        }
    }
    rejected(&edited(|j| {
        j["materials"][0]["pbrMetallicRoughness"]["metallicFactor"] = json!(0.7)
    }));
}
#[test]
fn pbr_unlit_intent_requires_consistent_standard_extension_declarations() {
    let valid = modern(|j| {
        j["extensionsUsed"] = json!(["KHR_materials_unlit"]);
        j["extensionsRequired"] = json!(["KHR_materials_unlit"]);
        j["materials"][0]["extensions"] = json!({"KHR_materials_unlit":{}});
    });
    assert!(decode_static_visual(&valid, &DecodeLimits::default()).is_ok());
    let (base, bin) = parts(&valid);
    for field in ["extensionsUsed", "extensionsRequired"] {
        let mut j = base.clone();
        j.as_object_mut().unwrap().remove(field);
        rejected(&glb(j, bin.clone()));
        let mut j = base.clone();
        j[field] = json!(["KHR_materials_unlit", "KHR_materials_unlit"]);
        rejected(&glb(j, bin.clone()));
    }
    let mut j = base.clone();
    j["materials"][0]["extensions"]["KHR_materials_unlit"] = json!({"unknown":true});
    rejected(&glb(j, bin.clone()));
    let mut j = base.clone();
    j["materials"][0]
        .as_object_mut()
        .unwrap()
        .remove("extensions");
    rejected(&glb(j, bin.clone()));
    let mut j = base.clone();
    j["extras"]["eqoxideAsset"]["requirements"]["capabilities"] =
        json!(["static-visual-v1", "vertex-rgba-v1"]);
    rejected(&glb(j, bin));
}
#[test]
fn pbr_profile_refuses_maps_unknown_extensions_and_lit_transparency() {
    for field in ["normalTexture", "occlusionTexture", "emissiveTexture"] {
        rejected(&modern(|j| j["materials"][0][field] = json!({"index":0})));
    }
    rejected(&modern(|j| {
        j["materials"][0]["pbrMetallicRoughness"]["metallicRoughnessTexture"] = json!({"index":0})
    }));
    rejected(&modern(|j| j["extensionsUsed"] = json!(["Unknown_visual"])));
    rejected(&modern(|j| {
        j["materials"][0]["alphaMode"] = json!("BLEND");
        j["materials"][0]
            .as_object_mut()
            .unwrap()
            .remove("alphaCutoff");
    }));
    let unlit_blend = modern(|j| {
        j["extensionsUsed"] = json!(["KHR_materials_unlit"]);
        j["extensionsRequired"] = json!(["KHR_materials_unlit"]);
        j["materials"][0]["extensions"] = json!({"KHR_materials_unlit":{}});
        j["materials"][0]["alphaMode"] = json!("BLEND");
        j["materials"][0]
            .as_object_mut()
            .unwrap()
            .remove("alphaCutoff");
    });
    assert!(decode_static_visual(&unlit_blend, &DecodeLimits::default()).is_ok());
}

#[test]
fn lit_blend_refusal_identifies_later_material() {
    let bytes = include_bytes!("fixtures/static-pbr-factors-v1.glb");
    assert!(decode_static_visual(bytes, &DecodeLimits::default()).is_ok());
    let (mut j, bin) = parts(bytes);
    j["materials"][1]["alphaMode"] = json!("BLEND");
    let error =
        decode_static_visual(&glb(j.clone(), bin.clone()), &DecodeLimits::default()).unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("material 1:"), "{message}");
    assert!(
        message.contains("lit BLEND requires a later HDR transparency profile"),
        "{message}"
    );
    j["materials"][1]["extensions"] = json!({"KHR_materials_unlit":{}});
    let scene = decode_static_visual(&glb(j, bin), &DecodeLimits::default()).unwrap();
    assert_eq!(scene.materials[1].alpha_mode, StaticAlphaMode::Blend);
    assert_eq!(
        scene.materials[1].surface,
        eqoxide_assets::static_visual::StaticSurfaceModel::Unlit
    );
}

#[test]
fn paired_producer_pbr_fixture_preserves_shared_geometry_and_material_intent() {
    use eqoxide_assets::static_visual::StaticSurfaceModel::{Pbr, Unlit};
    let bytes = include_bytes!("fixtures/static-pbr-factors-v1.glb");
    let scene = decode_static_visual(bytes, &DecodeLimits::default()).unwrap();
    assert_eq!(scene.header.requirements.reader_version, 2);
    assert_eq!(
        scene.header.requirements.capabilities,
        vec!["pbr-metallic-roughness-factors-v1", "static-visual-v1"]
    );
    assert_eq!(
        (
            scene.meshes.len(),
            scene.instances.len(),
            scene.materials.len()
        ),
        (5, 7, 5)
    );
    assert_eq!(
        scene.instances.iter().filter(|i| i.mesh_index == 0).count(),
        3
    );
    assert_eq!(
        scene
            .materials
            .iter()
            .map(|m| m.surface)
            .collect::<Vec<_>>(),
        vec![
            Pbr {
                metallic: 0.,
                roughness: 1.
            },
            Pbr {
                metallic: 0.,
                roughness: 0.08
            },
            Pbr {
                metallic: 1.,
                roughness: 0.8
            },
            Pbr {
                metallic: 1.,
                roughness: 0.08
            },
            Unlit
        ]
    );
    assert_eq!((scene.images.len(), scene.textures.len()), (0, 0));
    for material in &scene.materials {
        assert_eq!(material.base_color, [0.65, 0.38, 0.18, 1.]);
    }
    let (mut j, b) = parts(bytes);
    j["extras"]["eqoxideAsset"]["requirements"]["capabilities"] = json!(["static-visual-v1"]);
    rejected(&glb(j, b));
}

fn hdr_profile_fixture(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let (mut j, bin) = parts(include_bytes!("fixtures/static-pbr-factors-v1.glb"));
    let capabilities = j["extras"]["eqoxideAsset"]["requirements"]["capabilities"]
        .as_array_mut()
        .unwrap();
    capabilities.push(json!("pbr-metallic-roughness-blend-v1"));
    capabilities.sort_by_key(|v| v.as_str().unwrap().to_owned());
    edit(&mut j);
    glb(j, bin)
}

#[test]
fn hdr_capability_admits_lit_blend_without_changing_material_factors() {
    let bytes = hdr_profile_fixture(|j| {
        j["materials"][0]["alphaMode"] = json!("BLEND");
        j["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"][3] = json!(0.375);
    });
    let scene = decode_static_visual(&bytes, &DecodeLimits::default()).unwrap();
    assert_eq!(scene.materials[0].alpha_mode, StaticAlphaMode::Blend);
    assert_eq!(scene.materials[0].base_color[3], 0.375);
    assert!(matches!(
        scene.materials[0].surface,
        eqoxide_assets::static_visual::StaticSurfaceModel::Pbr {
            metallic: 0.,
            roughness: 1.
        }
    ));
}

#[test]
fn hdr_capability_requires_the_scalar_pbr_prerequisite() {
    let bytes = hdr_profile_fixture(|j| {
        j["extras"]["eqoxideAsset"]["requirements"]["capabilities"]
            .as_array_mut()
            .unwrap()
            .retain(|v| v != "pbr-metallic-roughness-factors-v1");
    });
    let error = decode_static_visual(&bytes, &DecodeLimits::default()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("HDR transparency requires scalar PBR factor capability"),
        "{error:#}"
    );
}

#[test]
fn historical_profile_still_refuses_lit_blend_with_material_context() {
    let (mut j, bin) = parts(include_bytes!("fixtures/static-pbr-factors-v1.glb"));
    j["materials"][1]["alphaMode"] = json!("BLEND");
    let error = decode_static_visual(&glb(j, bin), &DecodeLimits::default()).unwrap_err();
    assert!(error.to_string().contains("material 1:"), "{error:#}");
    assert!(
        error.to_string().contains("lit BLEND requires"),
        "{error:#}"
    );
}

const EMISSION_CAPABILITY: &str = "pbr-emission-v1";

fn emissive(edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    modern(|json| {
        json["extras"]["eqoxideAsset"]["requirements"]["capabilities"]
            .as_array_mut()
            .unwrap()
            .push(json!(EMISSION_CAPABILITY));
        edit(json);
    })
}

#[test]
fn pbr_emission_accepts_standard_fields_and_a_shared_image() {
    let bytes = emissive(|doc| {
        // Separate texture indices may reference the same validated image.
        doc["textures"]
            .as_array_mut()
            .unwrap()
            .push(json!({"source": 0}));
        doc["materials"][0]["emissiveTexture"] = json!({"index": 1, "texCoord": 0});
        doc["materials"][0]["emissiveFactor"] = json!([0.25, 1, 0]);
        doc["materials"][1]["emissiveFactor"] = json!([1, 0, 0.5]);
    });
    let scene = decode_static_visual(&bytes, &DecodeLimits::default()).unwrap();
    assert_eq!(scene.images.len(), 1);
    assert_eq!(scene.textures[1].image_index, 0);
    assert_eq!(scene.materials[0].emission.factor, [0.25, 1., 0.]);
    assert_eq!(scene.materials[0].emission.texture_index, Some(1));
    assert_eq!(scene.materials[1].emission.factor, [1., 0., 0.5]);
    assert_eq!(scene.materials[1].emission.texture_index, None);

    let defaults = emissive(|doc| {
        doc["materials"][0]["emissiveTexture"] = json!({"index": 0});
    });
    let defaults = decode_static_visual(&defaults, &DecodeLimits::default()).unwrap();
    assert_eq!(defaults.materials[0].emission.factor, [0.; 3]);
    assert_eq!(defaults.materials[0].emission.texture_index, Some(0));
    assert_eq!(defaults.materials[1].emission, Default::default());
}

#[test]
fn pbr_emission_refuses_missing_capabilities_bad_bounds_and_incompatible_texture_info() {
    rejected(&modern(|doc| {
        doc["materials"][0]["emissiveFactor"] = json!([1, 1, 1]);
    }));
    rejected(&edited(|doc| {
        doc["extras"]["eqoxideAsset"]["requirements"]["capabilities"]
            .as_array_mut()
            .unwrap()
            .push(json!(EMISSION_CAPABILITY));
    }));
    for bad in [
        json!([0, 0]),
        json!([-1, 0, 0]),
        json!([0, 2, 0]),
        json!([0, 0, "0.5"]),
    ] {
        rejected(&emissive(|doc| doc["materials"][0]["emissiveFactor"] = bad));
    }
    for bad in [
        json!({"index": 99}),
        json!({"index": 0.5}),
        json!({"index": 0, "texCoord": 1}),
    ] {
        rejected(&emissive(|doc| {
            doc["materials"][0]["emissiveTexture"] = bad
        }));
    }
    let bytes = emissive(|doc| doc["materials"][0]["emissiveFactor"] = json!([0, 0, 1]));
    let (doc, bin) = parts(&bytes);
    let exact_overflow = doc.to_string().replace(
        "\"emissiveFactor\":[0,0,1]",
        "\"emissiveFactor\":[0,0,1.0000000000000000000001]",
    );
    assert_ne!(exact_overflow, doc.to_string());
    rejected(&raw_glb(exact_overflow, bin));

    let unlit = emissive(|doc| {
        let extension = json!(["KHR_materials_unlit"]);
        doc["extensionsUsed"] = extension.clone();
        doc["extensionsRequired"] = extension;
        doc["materials"][0]["extensions"] = json!({"KHR_materials_unlit": {}});
    });
    assert!(decode_static_visual(&unlit, &DecodeLimits::default()).is_ok());
    let (mut doc, bin) = parts(&unlit);
    doc["materials"][0]["emissiveFactor"] = json!([1, 1, 1]);
    let error = decode_static_visual(&glb(doc, bin), &DecodeLimits::default()).unwrap_err();
    assert!(error
        .to_string()
        .contains("emissive fields require a lit PBR material"));
}

#[test]
fn normal_texture_requires_the_capability_lit_material_and_primary_uvs() {
    use eqoxide_assets::static_visual::{StaticNormalTexture, PBR_NORMAL_TEXTURE_CAPABILITY};

    let normal = |value: Value| {
        modern(|doc| {
            doc["extras"]["eqoxideAsset"]["requirements"]["capabilities"]
                .as_array_mut()
                .unwrap()
                .push(json!(PBR_NORMAL_TEXTURE_CAPABILITY));
            doc["materials"][0]["normalTexture"] = value;
        })
    };
    for (info, scale) in [
        (json!({"index": 0}), 1.),
        (json!({"index": 0, "texCoord": 0, "scale": -0.5}), -0.5),
    ] {
        let scene = decode_static_visual(&normal(info), &DecodeLimits::default()).unwrap();
        assert_eq!(
            scene.materials[0].normal_texture,
            Some(StaticNormalTexture {
                texture_index: 0,
                scale
            })
        );
        assert_eq!(scene.materials[1].normal_texture, None);
    }
    for invalid in [
        json!(null),
        json!({"index": 2}),
        json!({"index": 0, "texCoord": 1}),
        json!({"index": 0, "scale": "1"}),
        json!({"index": 0, "scale": 1e100}),
        json!({"index": 0, "extensions": {}}),
    ] {
        rejected(&normal(invalid));
    }
    let (mut doc, bin) = parts(&normal(json!({"index": 0})));
    doc["extensionsUsed"] = json!(["KHR_materials_unlit"]);
    doc["extensionsRequired"] = json!(["KHR_materials_unlit"]);
    doc["materials"][0]["extensions"] = json!({"KHR_materials_unlit": {}});
    rejected(&glb(doc, bin));
    rejected(&edited(|doc| {
        doc["extras"]["eqoxideAsset"]["requirements"]["capabilities"]
            .as_array_mut()
            .unwrap()
            .push(json!(PBR_NORMAL_TEXTURE_CAPABILITY));
    }));
}
