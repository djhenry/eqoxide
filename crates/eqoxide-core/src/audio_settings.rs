//! User-facing audio preferences (issue #226). Pure data + persistence so the UI can edit it
//! and the audio engine can apply it without either depending on the other.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Volumes are linear 0..=1 multipliers; the effective gain of a sound is
/// `master * bus * per-sound gain`, or 0 when `muted`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    pub master: f32,
    pub music: f32,
    pub effects: f32,
    pub ambient: f32,
    pub muted: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        AudioSettings { master: 0.8, music: 0.6, effects: 0.8, ambient: 0.6, muted: false }
    }
}

impl AudioSettings {
    /// Pin every volume into 0..=1 (a hand-edited file or NaN must not reach the mixer).
    pub fn clamped(mut self) -> Self {
        for v in [&mut self.master, &mut self.music, &mut self.effects, &mut self.ambient] {
            *v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        }
        self
    }

    pub fn music_gain(&self) -> f32 {
        self.bus(self.music)
    }
    pub fn effects_gain(&self) -> f32 {
        self.bus(self.effects)
    }
    pub fn ambient_gain(&self) -> f32 {
        self.bus(self.ambient)
    }

    fn bus(&self, bus: f32) -> f32 {
        if self.muted {
            0.0
        } else {
            self.master * bus
        }
    }

    /// `<config dir>/eqoxide/audio.json`.
    pub fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|d| d.join("eqoxide").join("audio.json"))
    }

    /// Load from `path`; a missing or unreadable file yields the defaults.
    pub fn load_from(path: &std::path::Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<AudioSettings>(&b).ok())
            .unwrap_or_default()
            .clamped()
    }

    pub fn load() -> Self {
        Self::path().map(|p| Self::load_from(&p)).unwrap_or_default()
    }

    pub fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)
    }

    pub fn save(&self) {
        if let Some(p) = Self::path() {
            if let Err(e) = self.save_to(&p) {
                tracing::warn!("audio settings not saved to {}: {e}", p.display());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mute_silences_every_bus() {
        let s = AudioSettings { muted: true, ..Default::default() };
        assert_eq!((s.music_gain(), s.effects_gain(), s.ambient_gain()), (0.0, 0.0, 0.0));
    }

    #[test]
    fn gain_is_master_times_bus() {
        let s = AudioSettings { master: 0.5, music: 0.5, ..Default::default() };
        assert!((s.music_gain() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn clamps_out_of_range_and_nan() {
        let s = AudioSettings { master: 7.0, music: f32::NAN, effects: -1.0, ..Default::default() }.clamped();
        assert_eq!((s.master, s.music, s.effects), (1.0, 0.0, 0.0));
    }

    #[test]
    fn roundtrips_and_tolerates_partial_or_garbage_files() {
        let dir = std::env::temp_dir().join(format!("eqoxide-audio-settings-{}", std::process::id()));
        let p = dir.join("audio.json");
        let s = AudioSettings { master: 0.3, muted: true, ..Default::default() };
        s.save_to(&p).unwrap();
        assert_eq!(AudioSettings::load_from(&p), s);
        std::fs::write(&p, br#"{"music": 0.1}"#).unwrap();
        let partial = AudioSettings::load_from(&p);
        assert_eq!(partial.music, 0.1);
        assert_eq!(partial.master, AudioSettings::default().master);
        std::fs::write(&p, b"not json").unwrap();
        assert_eq!(AudioSettings::load_from(&p), AudioSettings::default());
        let _ = std::fs::remove_dir_all(dir);
    }
}
