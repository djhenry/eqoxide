//! Server presets, the login servers that a person can select.

use crate::session::ServerTarget;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

/// One server of `servers.yaml`. A preset never stores a password.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerPreset {
    pub name: String,
    pub login_host: String,
    pub login_port: u16,
    pub world_port: u16,
    pub asset_server_url: String,
    #[serde(default)]
    pub last_username: Option<String>,
}

/// Returns the presets of the file at `path`. A missing or blank file contains no presets.
///
/// An error that names `path` means that the file exists and is unreadable.
pub fn load_presets(path: &Path) -> std::io::Result<Vec<ServerPreset>> {
    let unreadable = |e: &dyn std::fmt::Display| {
        std::io::Error::other(format!("could not read {}: {e}", path.display()))
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(unreadable(&e)),
    };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    serde_yaml::from_str(&text).map_err(|e| unreadable(&e))
}

/// Stores `preset` in the file at `path`, in place of an earlier preset of the same name.
pub fn remember(path: &Path, preset: ServerPreset) -> std::io::Result<()> {
    let mut presets = load_presets(path)?;
    match presets.iter_mut().find(|p| p.name == preset.name) {
        Some(slot) => *slot = preset,
        None => presets.push(preset),
    }
    store(path, &presets)
}

/// Removes the preset that has `name` from the file at `path`, and returns `false` if the file
/// has no such preset.
pub fn forget(path: &Path, name: &str) -> std::io::Result<bool> {
    let mut presets = load_presets(path)?;
    let before = presets.len();
    presets.retain(|p| p.name != name);
    if presets.len() == before {
        return Ok(false);
    }
    store(path, &presets)?;
    Ok(true)
}

fn store(path: &Path, presets: &[ServerPreset]) -> std::io::Result<()> {
    let text = serde_yaml::to_string(presets).map_err(std::io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // rename a complete copy over the file, a failed write leaves the earlier presets
    static WRITES: AtomicU32 = AtomicU32::new(0);
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut copy = target.clone().into_os_string();
    copy.push(format!(".{}-{}.tmp", std::process::id(), WRITES.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&copy, text)
        .and_then(|()| std::fs::rename(&copy, &target))
        .inspect_err(|_| {
            // the write error is the one to report
            let _ = std::fs::remove_file(&copy);
        })
}

/// Stores `username` in the preset that has the name and the login server of `server`.
///
/// A file with no such preset stays unchanged.
pub fn record_login(path: &Path, server: &ServerTarget, username: &str) -> std::io::Result<()> {
    let preset = load_presets(path)?.into_iter().find(|p| {
        p.name == server.name && p.login_host == server.login_host && p.login_port == server.login_port
    });
    match preset {
        Some(preset) if preset.last_username.as_deref() != Some(username) => {
            remember(path, ServerPreset { last_username: Some(username.to_string()), ..preset })
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(name: &str) -> ServerPreset {
        ServerPreset {
            name: name.into(),
            login_host: "eq.example.net".into(),
            login_port: 5999,
            world_port: 9000,
            asset_server_url: "http://eq.example.net:8088".into(),
            last_username: Some("bob".into()),
        }
    }

    #[test]
    fn presets_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("eqoxide").join("servers.yaml");
        remember(&path, preset("home")).unwrap();
        remember(&path, preset("away")).unwrap();
        let changed = ServerPreset { last_username: Some("sue".into()), ..preset("home") };
        remember(&path, changed.clone()).unwrap();
        assert_eq!(load_presets(&path).unwrap(), [changed, preset("away")]);
    }

    #[test]
    fn preset_file_never_contains_a_password() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.yaml");
        remember(&path, preset("home")).unwrap();
        assert!(!std::fs::read_to_string(&path).unwrap().contains("password"));
    }

    #[test]
    fn a_login_to_a_server_with_no_preset_writes_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.yaml");
        let server = ServerTarget { name: "home".into(), ..Default::default() };
        record_login(&path, &server, "bob").unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn forget_removes_one_preset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.yaml");
        remember(&path, preset("home")).unwrap();
        remember(&path, preset("away")).unwrap();
        assert!(forget(&path, "home").unwrap());
        assert!(!forget(&path, "home").unwrap());
        assert_eq!(load_presets(&path).unwrap(), [preset("away")]);
    }

    #[test]
    fn a_missing_preset_file_gives_no_presets() {
        assert_eq!(load_presets(Path::new("/nonexistent/servers.yaml")).unwrap(), []);
    }

    #[test]
    fn an_unreadable_preset_file_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("servers.yaml");
        let broken = "- name: home\n  login_port: lots\n";
        std::fs::write(&path, broken).unwrap();
        assert!(load_presets(&path).is_err());
        assert!(remember(&path, preset("away")).is_err());
        assert!(forget(&path, "home").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    }

    #[cfg(unix)]
    #[test]
    fn a_save_replaces_the_file_in_one_step() {
        let dir = tempfile::tempdir().unwrap();
        let (path, link, old) = (dir.path().join("real.yaml"), dir.path().join("servers.yaml"), dir.path().join("old"));
        remember(&path, preset("home")).unwrap();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        std::fs::hard_link(&path, &old).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        remember(&link, preset("away")).unwrap();
        // a write in place would also change the hard link
        assert_eq!(std::fs::read_to_string(&old).unwrap(), before);
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(load_presets(&path).unwrap(), [preset("home"), preset("away")]);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }
}
