use super::{
    blake3_hex, charge, decode_package_files, package_file_limit, requested_set,
    validate_manifest_identity, validate_manifest_work, Manifest, PackageDecodeLimits, PackageFile,
    StaticScenePackage,
};
use anyhow::{ensure, Context, Result};
use std::{fs, io::Read, path::Path};

pub(super) const MAX_MANIFEST_BYTES: usize = 8 << 20;

/// Open one immutable package from the asset server's local manifest and CAS store.
/// This verifies each chunk and the assembled components without writing to the store.
pub fn load_static_scene_package_from_store(
    store: &Path,
    expected_zone: &str,
    expected_revision: &str,
    limits: &PackageDecodeLimits,
) -> Result<StaticScenePackage> {
    let set = requested_set(expected_zone, expected_revision)?;
    let manifest_path = store
        .join("manifests")
        .join(&set)
        .join(format!("{expected_revision}.json"));
    let mut manifest_bytes = Vec::new();
    append_file(&manifest_path, MAX_MANIFEST_BYTES, &mut manifest_bytes)
        .context("read immutable package manifest")?;
    let manifest: Manifest =
        serde_json::from_slice(&manifest_bytes).context("invalid manifest JSON")?;
    drop(manifest_bytes);
    let cas = store.join("cas");
    load_chunked_package(
        expected_zone,
        expected_revision,
        &set,
        manifest,
        limits,
        |hash, max, bytes| append_file(&cas.join(hash), max, bytes),
    )
}

pub(super) fn load_chunked_package(
    expected_zone: &str,
    expected_revision: &str,
    set: &str,
    manifest: Manifest,
    limits: &PackageDecodeLimits,
    mut append_chunk: impl FnMut(&str, usize, &mut Vec<u8>) -> Result<()>,
) -> Result<StaticScenePackage> {
    validate_manifest_work(&manifest, manifest.files.len(), limits)?;
    validate_manifest_identity(&manifest, set, expected_revision)?;
    ensure!(
        manifest.files.iter().any(|file| file.path == "scene.json"),
        "scene.json entry missing"
    );
    let mut total = 0;
    for file in &manifest.files {
        let size = usize::try_from(file.size)?;
        ensure!(
            size > 0 && size <= package_file_limit(&file.path, limits),
            "declared file byte limit exceeded for {}",
            file.path
        );
        ensure!(
            !file.chunks.is_empty(),
            "missing chunk references for {}",
            file.path
        );
        charge(
            &mut total,
            size,
            limits.max_assembled_bytes,
            "assembled byte",
        )?;
    }

    let mut files = Vec::with_capacity(manifest.files.len());
    for file in &manifest.files {
        let size = usize::try_from(file.size)?;
        let mut bytes = Vec::new();
        for hash in &file.chunks {
            let start = bytes.len();
            ensure!(start < size, "surplus chunk for {}", file.path);
            append_chunk(hash, size - start, &mut bytes)
                .with_context(|| format!("read chunk {hash} for {}", file.path))?;
            let chunk = &bytes[start..];
            ensure!(!chunk.is_empty(), "empty chunk for {}", file.path);
            ensure!(
                blake3_hex(chunk) == *hash,
                "chunk content identity mismatch for {}",
                file.path
            );
        }
        ensure!(
            bytes.len() == size,
            "assembled size mismatch for {}",
            file.path
        );
        files.push(bytes);
    }
    let supplied: Vec<_> = manifest
        .files
        .iter()
        .zip(&files)
        .map(|(entry, bytes)| PackageFile {
            path: &entry.path,
            bytes,
        })
        .collect();
    let paths = supplied.iter().map(|file| file.path).collect();
    decode_package_files(expected_zone, set, &manifest, &supplied, paths, limits)
}

fn append_file(path: &Path, maximum: usize, bytes: &mut Vec<u8>) -> Result<()> {
    let max = u64::try_from(maximum)?;
    let metadata = fs::metadata(path)?;
    ensure!(
        metadata.is_file() && metadata.len() <= max,
        "store input must be a regular file within the byte limit"
    );
    let file = fs::File::open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= max,
        "opened store input exceeds regular-file or byte limits"
    );
    append_bounded(file, maximum, bytes)
}

pub(super) fn append_bounded(reader: impl Read, maximum: usize, bytes: &mut Vec<u8>) -> Result<()> {
    let start = bytes.len();
    reader
        .take(
            u64::try_from(maximum)?
                .checked_add(1)
                .context("input byte allowance overflow")?,
        )
        .read_to_end(bytes)?;
    ensure!(bytes.len() - start <= maximum, "input byte limit exceeded");
    Ok(())
}
