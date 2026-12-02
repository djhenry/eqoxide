//! `eqoxide-audio` — sound playback for the client (issue #226).
//!
//! Every sound is Ogg Vorbis fetched from the asset server into the shared asset tree; the
//! client ships no native audio. Layout under the asset root (see the asset server's
//! `build_audio_from_raw`):
//!
//! - `sound/common/sounds.json`        sound number → name, animation code → number
//! - `sound/<zone>/emitters.json`      positional ambience for a zone
//! - `sound/ogg/<name>.ogg`            sound-bank effects
//! - `music/<zone>.ogg`                zone background music
//!
//! With no output device (CI, headless, a failed open) the system degrades to a silent no-op.

pub mod ambient;
pub mod manifest;

use ambient::{distance_gain, Ambient};
use eqoxide_core::audio_settings::AudioSettings;
use manifest::{SoundTable, ZoneSounds};
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use std::collections::HashMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};

/// Concurrent one-shot cap; further requests are dropped rather than piling up.
const MAX_ONE_SHOTS: usize = 24;
/// Concurrent looping ambient voices.
const MAX_LOOPS: usize = 8;

/// An endlessly looping Ogg file. rodio's `repeat_infinite()` cannot be used: it buffers the
/// source by `current_span_len()`, which the Vorbis decoder reports as 0 until its first packet is
/// decoded, so the buffer sees an empty stream and the loop is silent. Reopening the file when it
/// ends has no such dependency.
pub struct LoopingFile {
    path: PathBuf,
    inner: Decoder<BufReader<File>>,
}

impl LoopingFile {
    pub fn open(path: &Path) -> Option<Self> {
        Some(LoopingFile { path: path.to_path_buf(), inner: AudioSystem::open(path)? })
    }
}

impl Iterator for LoopingFile {
    type Item = <Decoder<BufReader<File>> as Iterator>::Item;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(v) = self.inner.next() {
            return Some(v);
        }
        // End of file: start over. A file that vanished or is empty ends the loop.
        self.inner = AudioSystem::open(&self.path)?;
        self.inner.next()
    }
}

impl Source for LoopingFile {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

pub struct AudioSystem {
    root: PathBuf,
    settings: AudioSettings,
    /// Held to keep the device open; `None` when there is no output.
    sink: Option<MixerDeviceSink>,
    music: Option<Player>,
    one_shots: Vec<(Player, f32)>,
    loops: HashMap<usize, (Player, f32)>,
    /// The voice each one-shot emitter is currently playing; an emitter never overlaps itself.
    emitter_voices: HashMap<usize, Player>,
    ambient: Ambient,
    table: SoundTable,
    zone: Option<String>,
}

impl AudioSystem {
    /// `root` is the asset tree root (`models_dir()`).
    pub fn new(root: PathBuf, settings: AudioSettings) -> Self {
        let sink = match DeviceSinkBuilder::open_default_sink() {
            Ok(mut s) => {
                s.log_on_drop(false);
                Some(s)
            }
            Err(e) => {
                tracing::info!("audio disabled: no output device ({e})");
                None
            }
        };
        let mut sys = Self::without_device(root, settings);
        sys.sink = sink;
        sys.reload_table();
        sys
    }

    /// A system with no output device: every call is a cheap no-op. Used by tests and headless runs.
    pub fn without_device(root: PathBuf, settings: AudioSettings) -> Self {
        AudioSystem {
            root,
            settings: settings.clamped(),
            sink: None,
            music: None,
            one_shots: Vec::new(),
            loops: HashMap::new(),
            emitter_voices: HashMap::new(),
            ambient: Ambient::new(0x5eed_0226),
            table: SoundTable::default(),
            zone: None,
        }
    }

    pub fn has_device(&self) -> bool {
        self.sink.is_some()
    }

    pub fn settings(&self) -> AudioSettings {
        self.settings
    }

    pub fn set_settings(&mut self, s: AudioSettings) {
        self.settings = s.clamped();
        if let Some(m) = &self.music {
            m.set_volume(self.settings.music_gain());
        }
        for (p, g) in self.loops.values() {
            p.set_volume(g * self.settings.ambient_gain());
        }
    }

    /// Re-read `sound/common/sounds.json` (call after the common set syncs).
    pub fn reload_table(&mut self) {
        let p = self.root.join("sound").join("common").join("sounds.json");
        self.table = std::fs::read(&p)
            .ok()
            .and_then(|b| SoundTable::parse(&b).map_err(|e| tracing::warn!("{}: {e}", p.display())).ok())
            .unwrap_or_default();
    }

    fn ogg_path(&self, name: &str) -> Option<PathBuf> {
        // Names come from server manifests; refuse anything that is not a bare file stem.
        if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
            return None;
        }
        Some(self.root.join("sound").join("ogg").join(format!("{name}.ogg")))
    }

    fn open(path: &Path) -> Option<Decoder<BufReader<File>>> {
        Decoder::try_from(File::open(path).ok()?).ok()
    }

    /// Switch zones: restart music and load the zone's ambience. Missing assets are not errors
    /// (a server may not ship sound for every zone).
    pub fn enter_zone(&mut self, zone: &str) {
        if self.zone.as_deref() == Some(zone) {
            return;
        }
        self.zone = Some(zone.to_string());
        self.music = None;
        self.loops.clear();
        self.one_shots.clear();
        self.emitter_voices.clear();
        let emitters = self.root.join("sound").join(zone).join("emitters.json");
        self.ambient.set_zone(std::fs::read(&emitters).ok().and_then(|b| ZoneSounds::parse(&b).ok()));

        let Some(sink) = &self.sink else { return };
        let track = self.root.join("music").join(format!("{zone}.ogg"));
        if let Some(looped) = LoopingFile::open(&track) {
            let p = Player::connect_new(sink.mixer());
            p.set_volume(self.settings.music_gain());
            p.append(looped);
            self.music = Some(p);
        }
    }

    pub fn leave_zone(&mut self) {
        self.zone = None;
        self.music = None;
        self.loops.clear();
        self.one_shots.clear();
        self.emitter_voices.clear();
        self.ambient.set_zone(None);
    }

    /// Play a sound-bank effect by name. `gain` is the per-sound (e.g. distance) multiplier.
    pub fn play_named(&mut self, name: &str, gain: f32) {
        self.play_effect(name, gain, self.settings.effects_gain());
    }

    /// Play a sound by its `soundassets.txt` number (spells, combat, animations).
    pub fn play_number(&mut self, number: u32, gain: f32) {
        if let Some(name) = self.table.name(number).map(str::to_owned) {
            self.play_named(&name, gain);
        }
    }

    /// Play a number at `source` as heard from `listener` (server coordinates).
    pub fn play_number_at(&mut self, number: u32, source: [f32; 3], listener: [f32; 3]) {
        let d = ((source[0] - listener[0]).powi(2) + (source[1] - listener[1]).powi(2) + (source[2] - listener[2]).powi(2)).sqrt();
        self.play_number(number, distance_gain(d));
    }

    fn start_voice(&self, name: &str, vol: f32) -> Option<Player> {
        let (sink, path) = (self.sink.as_ref()?, self.ogg_path(name)?);
        let p = Player::connect_new(sink.mixer());
        p.set_volume(vol);
        p.append(Self::open(&path)?);
        Some(p)
    }

    fn play_effect(&mut self, name: &str, gain: f32, bus: f32) {
        let vol = gain * bus;
        if vol <= 0.0 {
            return;
        }
        self.one_shots.retain(|(p, _)| !p.empty());
        if self.one_shots.len() >= MAX_ONE_SHOTS {
            return;
        }
        if let Some(p) = self.start_voice(name, vol) {
            self.one_shots.push((p, gain));
        }
    }

    /// Drive ambience. `listener` is the player in server coordinates; `night` selects the
    /// emitter's night slot.
    pub fn tick(&mut self, dt: f32, listener: [f32; 3], night: bool) {
        if self.sink.is_none() {
            return;
        }
        let frame = self.ambient.tick(dt, listener, night);
        let amb = self.settings.ambient_gain();

        let live: Vec<usize> = frame.loops.iter().map(|l| l.0).collect();
        self.loops.retain(|i, _| live.contains(i));
        for (i, name, gain) in frame.loops {
            if let Some((p, g)) = self.loops.get_mut(&i) {
                *g = gain;
                p.set_volume(gain * amb);
                continue;
            }
            if self.loops.len() >= MAX_LOOPS {
                continue;
            }
            let (Some(sink), Some(path)) = (&self.sink, self.ogg_path(&name)) else { continue };
            let Some(looped) = LoopingFile::open(&path) else { continue };
            let p = Player::connect_new(sink.mixer());
            p.set_volume(gain * amb);
            p.append(looped);
            self.loops.insert(i, (p, gain));
        }
        self.emitter_voices.retain(|_, p| !p.empty());
        for (i, name, gain) in frame.one_shots {
            let vol = gain * amb;
            if vol <= 0.0 || self.emitter_voices.contains_key(&i) || self.emitter_voices.len() >= MAX_ONE_SHOTS {
                continue;
            }
            if let Some(p) = self.start_voice(&name, vol) {
                self.emitter_voices.insert(i, p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_system_is_a_safe_noop() {
        let mut a = AudioSystem::without_device(std::env::temp_dir().join("eqoxide-no-such-assets"), AudioSettings::default());
        assert!(!a.has_device());
        a.enter_zone("qeynos2");
        a.play_number(1, 1.0);
        a.play_named("../etc/passwd", 1.0);
        a.tick(0.1, [0.0; 3], false);
        a.leave_zone();
    }

    #[test]
    fn rejects_path_traversal_in_sound_names() {
        let a = AudioSystem::without_device(PathBuf::from("/x"), AudioSettings::default());
        assert!(a.ogg_path("../evil").is_none());
        assert!(a.ogg_path("a/b").is_none());
        assert!(a.ogg_path(".hidden").is_none());
        assert!(a.ogg_path("").is_none());
        assert_eq!(a.ogg_path("torch3d"), Some(PathBuf::from("/x/sound/ogg/torch3d.ogg")));
    }

    #[test]
    fn settings_are_clamped_on_the_way_in() {
        let mut a = AudioSystem::without_device(PathBuf::from("/x"), AudioSettings::default());
        a.set_settings(AudioSettings { master: 9.0, ..Default::default() });
        assert_eq!(a.settings().master, 1.0);
    }

    #[test]
    fn number_table_loads_from_the_asset_tree() {
        let dir = std::env::temp_dir().join(format!("eqoxide-audio-table-{}", std::process::id()));
        let common = dir.join("sound").join("common");
        std::fs::create_dir_all(&common).unwrap();
        std::fs::write(common.join("sounds.json"), br#"{"sounds":{"5":"bell"}}"#).unwrap();
        let mut a = AudioSystem::without_device(dir.clone(), AudioSettings::default());
        a.reload_table();
        assert_eq!(a.table.name(5), Some("bell"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
