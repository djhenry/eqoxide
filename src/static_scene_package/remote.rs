use super::{
    local_store::{append_bounded, load_chunked_package, MAX_MANIFEST_BYTES},
    requested_set, Manifest, PackageDecodeLimits, StaticScenePackage,
};
use crate::asset_sync::AssetSync;
use anyhow::{Context, Result};
use eqoxide_assets::{
    static_collision::{LOCAL_TRIANGLES_CAPABILITY, SOURCE_QUERY_FRAMES_PRESERVED_CAPABILITY},
    static_visual::{
        PBR_BLEND_CAPABILITY, PBR_EMISSION_CAPABILITY, PBR_FACTORS_CAPABILITY,
        PBR_NORMAL_TEXTURE_CAPABILITY,
    },
};

const CAPABILITIES: &[&str] = &[
    "static-scene-package-v1",
    "static-visual-v1",
    "vertex-rgba-v1",
    PBR_FACTORS_CAPABILITY,
    PBR_BLEND_CAPABILITY,
    PBR_EMISSION_CAPABILITY,
    PBR_NORMAL_TEXTURE_CAPABILITY,
    "static-collision-triangles-v1",
    LOCAL_TRIANGLES_CAPABILITY,
    SOURCE_QUERY_FRAMES_PRESERVED_CAPABILITY,
];

/// Fetch the current server manifest only when it matches the caller's expected
/// inspection revision. Each chunk and assembled component is verified before use.
pub fn fetch_static_scene_package(
    session: &AssetSync,
    zone: &str,
    expected_revision: &str,
    limits: &PackageDecodeLimits,
) -> Result<StaticScenePackage> {
    let set = requested_set(zone, expected_revision)?;
    let response = session
        .get_inspection_response(&format!("/manifest/{set}"), Some(&CAPABILITIES.join(",")))
        .context("request inspection package manifest")?;
    let mut bytes = Vec::new();
    append_bounded(response.into_reader(), MAX_MANIFEST_BYTES, &mut bytes)
        .context("read inspection package manifest")?;
    let manifest: Manifest = serde_json::from_slice(&bytes).context("invalid manifest JSON")?;
    drop(bytes);
    load_chunked_package(
        zone,
        expected_revision,
        &set,
        manifest,
        limits,
        |hash, max, bytes| {
            let response = session.get_inspection_response(&format!("/chunk/{hash}"), None)?;
            append_bounded(response.into_reader(), max, bytes)
        },
    )
}
