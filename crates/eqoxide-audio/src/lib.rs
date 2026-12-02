//! `eqoxide-audio` — sound playback for the client (issue #226).
//!
//! Every sound is Ogg Vorbis fetched from the asset server into the shared asset tree; the
//! client ships no native audio. Layout under the asset root (see the asset server's
//! `build_audio_from_raw`):
//!
//! - `sound/<zone>/emitters.json`      positional ambience for a zone
//! - `sound/ogg/<name>.ogg`            ambient sounds
//! - `music/<zone>.ogg`                zone background music
//!
//! File reads happen on a loader thread, never on the caller's (render) thread, and playback runs
//! over in-memory bytes, so neither the frame loop nor the audio callback touches the disk.
//!
//! With no output device (CI, headless, a failed open) the system degrades to a silent no-op.

pub mod ambient;
pub mod manifest;

use ambient::Ambient;
use eqoxide_core::audio_settings::AudioSettings;
use eqoxide_core::creature_sound;
use eqoxide_core::sound_cue::{CueSound, SoundCue};
use manifest::{SoundTable, ZoneSounds};
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

/// Concurrent one-shot ambient voices; further ones are dropped rather than piling up.
const MAX_ONE_SHOTS: usize = 24;
/// Concurrent looping ambient voices (playing or being loaded).
const MAX_LOOPS: usize = 8;
/// Concurrent combat/spell effect voices; a melee brawl drops the excess rather than piling up.
const MAX_EFFECTS: usize = 16;

type Bytes = Arc<[u8]>;
type Mem = Cursor<Bytes>;

/// Zone names come off the wire and become path components; accept only what a short zone name
/// can be, so `..` or a separator can never reach the filesystem.
pub fn is_safe_zone_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// An endlessly looping Ogg stream over in-memory bytes. rodio's `repeat_infinite()` cannot be
/// used: it buffers the source by `current_span_len()`, which the Vorbis decoder reports as 0
/// until its first packet is decoded, so the loop is silent. Restarting means building a new
/// decoder over the same bytes, which does no I/O.
pub struct LoopingFile {
    bytes: Bytes,
    inner: Decoder<Mem>,
}

impl LoopingFile {
    pub fn new(bytes: Bytes) -> Option<Self> {
        Some(LoopingFile { inner: Decoder::try_from(Cursor::new(bytes.clone())).ok()?, bytes })
    }
}

impl Iterator for LoopingFile {
    type Item = <Decoder<Mem> as Iterator>::Item;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(v) = self.inner.next() {
            return Some(v);
        }
        // End of stream: start over. A stream that decodes to nothing ends the loop.
        self.inner = Decoder::try_from(Cursor::new(self.bytes.clone())).ok()?;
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

/// What a loaded file is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Voice {
    Music,
    Loop(usize),
    OneShot(usize),
    /// A cue's sound, by `soundassets.txt` number.
    Effect(u64),
}

struct Request {
    gen: u64,
    voice: Voice,
    gain: f32,
    path: PathBuf,
}

struct Loaded {
    gen: u64,
    voice: Voice,
    gain: f32,
    bytes: Option<Bytes>,
}

/// Reads audio files on its own thread; ends when the sender is dropped.
struct Loader {
    tx: Sender<Request>,
    rx: Receiver<Loaded>,
}

impl Loader {
    fn spawn() -> Self {
        let (tx, req_rx) = channel::<Request>();
        let (done_tx, rx) = channel::<Loaded>();
        let spawned = std::thread::Builder::new().name("audio-loader".into()).spawn(move || {
            for r in req_rx {
                let bytes = std::fs::read(&r.path).ok().map(Bytes::from);
                if done_tx.send(Loaded { gen: r.gen, voice: r.voice, gain: r.gain, bytes }).is_err() {
                    break;
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("audio loader thread failed to start: {e}");
        }
        Loader { tx, rx }
    }
}

pub struct AudioSystem {
    root: PathBuf,
    settings: AudioSettings,
    loader: Option<Loader>,
    music: Option<Player>,
    loops: HashMap<usize, (Player, f32)>,
    /// The voice each one-shot emitter is currently playing; an emitter never overlaps itself.
    emitter_voices: HashMap<usize, Player>,
    /// Files requested from the loader and not yet answered.
    pending: HashSet<Voice>,
    /// Emitters whose file would not load or decode; not retried until the next zone.
    failed: HashSet<usize>,
    /// Number → file; empty until a zone is entered with `sound/common` synced.
    table: SoundTable,
    /// Playing combat/spell effects.
    effects: Vec<Player>,
    /// Effect numbers whose file would not load or decode; not retried until the next zone.
    failed_effects: HashSet<u64>,
    ambient: Ambient,
    zone: Option<String>,
    /// Bumped on every zone change so a late loader reply for the old zone is dropped.
    gen: u64,
    /// Held to keep the device open; `None` when there is no output. Declared last so it drops
    /// after the players that feed it.
    sink: Option<MixerDeviceSink>,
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
        if sink.is_some() {
            sys.loader = Some(Loader::spawn());
        }
        sys.sink = sink;
        sys
    }

    /// A system with no output device: every call is a cheap no-op. Used by tests and headless runs.
    pub fn without_device(root: PathBuf, settings: AudioSettings) -> Self {
        AudioSystem {
            root,
            settings: settings.clamped(),
            loader: None,
            music: None,
            loops: HashMap::new(),
            emitter_voices: HashMap::new(),
            pending: HashSet::new(),
            failed: HashSet::new(),
            table: SoundTable::default(),
            effects: Vec::new(),
            failed_effects: HashSet::new(),
            ambient: Ambient::new(0x5eed_0226),
            zone: None,
            gen: 0,
            sink: None,
        }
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

    /// Names come from server manifests; refuse anything that is not a bare file stem.
    fn ogg_path(&self, name: &str) -> Option<PathBuf> {
        if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
            return None;
        }
        Some(self.root.join("sound").join("ogg").join(format!("{name}.ogg")))
    }

    fn request(&mut self, voice: Voice, gain: f32, path: PathBuf) {
        let Some(loader) = &self.loader else { return };
        if loader.tx.send(Request { gen: self.gen, voice, gain, path }).is_ok() {
            self.pending.insert(voice);
        }
    }

    fn reset(&mut self) {
        self.gen += 1;
        self.music = None;
        self.loops.clear();
        self.emitter_voices.clear();
        self.pending.clear();
        self.failed.clear();
        self.effects.clear();
        self.failed_effects.clear();
    }

    /// Switch zones: restart music and load the zone's ambience. Missing assets are not errors
    /// (a server may not ship sound for every zone). Entering the zone already entered is a no-op.
    pub fn enter_zone(&mut self, zone: &str) {
        if self.zone.as_deref() == Some(zone) {
            return;
        }
        if !is_safe_zone_name(zone) {
            tracing::warn!("audio: refusing unsafe zone name {zone:?}");
            self.leave_zone();
            return;
        }
        self.reset();
        self.zone = Some(zone.to_string());
        let table = self.root.join("sound").join("common").join("sounds.json");
        self.table = std::fs::read(&table).ok().and_then(|b| SoundTable::parse(&b).ok()).unwrap_or_default();
        let emitters = self.root.join("sound").join(zone).join("emitters.json");
        self.ambient.set_zone(std::fs::read(&emitters).ok().and_then(|b| ZoneSounds::parse(&b).ok()));
        let track = self.root.join("music").join(format!("{zone}.ogg"));
        self.request(Voice::Music, 1.0, track);
    }

    pub fn leave_zone(&mut self) {
        self.reset();
        self.zone = None;
        self.ambient.set_zone(None);
    }

    /// Play the sound a game event raised (combat, spells). Positioned cues fade with distance from
    /// `listener` (same falloff as ambience); one that is out of range, unknown to the sound table,
    /// or whose file is missing is silently dropped. Never blocks: the file is read off-thread.
    pub fn play_cue(&mut self, cue: &SoundCue, listener: [f32; 3]) {
        let gain = match cue.at {
            Some(p) => {
                let d = ((p[0] - listener[0]).powi(2) + (p[1] - listener[1]).powi(2) + (p[2] - listener[2]).powi(2)).sqrt();
                ambient::distance_gain(d)
            }
            None => 1.0,
        };
        self.effects.retain(|p| !p.empty());
        let key = cue.sound.key();
        let voice = Voice::Effect(key);
        if gain * self.settings.effects_gain() <= 0.0
            || self.zone.is_none()
            || self.failed_effects.contains(&key)
            || self.pending.contains(&voice)
            || self.effects.len() + self.pending.iter().filter(|v| matches!(v, Voice::Effect(_))).count() >= MAX_EFFECTS
        {
            return;
        }
        let path = match cue.sound {
            CueSound::Number(n) => self.table.name(n).and_then(|n| self.ogg_path(n)),
            CueSound::Creature { race, kind } => {
                creature_sound::file_stem(race, kind).and_then(|n| self.ogg_path(&n))
            }
            CueSound::Spell { id, land } => {
                let number = self.spell_number(id, land, cue.seq);
                self.table.name(number).and_then(|n| self.ogg_path(n))
            }
        };
        let Some(path) = path else { return };
        self.request(voice, gain, path);
    }

    /// The sound a spell makes: its own if its effect record names one, otherwise the generic cast
    /// or landing sound (harmful or beneficial by the spell's own flag).
    fn spell_number(&self, id: u32, land: bool, variant: u64) -> u32 {
        use eqoxide_core::sound_cue::number as snd;
        let db = eqoxide_core::spells::global();
        let own = db
            .and_then(|d| d.get(id))
            .and_then(|s| self.table.spell_sound(s.effect_index, land));
        own.unwrap_or(match (land, db.is_some_and(|d| d.is_beneficial(id))) {
            (false, _) => snd::SPELL_CAST,
            (true, true) => snd::SPELL_LANDS_GOOD,
            (true, false) => snd::SPELL_LANDS_BAD[variant as usize % snd::SPELL_LANDS_BAD.len()],
        })
    }

    /// Start whatever the loader has finished reading.
    fn drain_loaded(&mut self) {
        let done: Vec<Loaded> = match &self.loader {
            Some(l) => l.rx.try_iter().collect(),
            None => return,
        };
        let amb = self.settings.ambient_gain();
        let fx = self.settings.effects_gain();
        for l in done {
            self.pending.remove(&l.voice);
            if l.gen != self.gen {
                continue;
            }
            let mut player = None;
            if let (Some(bytes), Some(sink)) = (l.bytes, &self.sink) {
                let p = Player::connect_new(sink.mixer());
                let ok = match l.voice {
                    Voice::Music | Voice::Loop(_) => LoopingFile::new(bytes).map(|s| p.append(s)).is_some(),
                    Voice::OneShot(_) | Voice::Effect(_) => Decoder::try_from(Cursor::new(bytes)).map(|d| p.append(d)).is_ok(),
                };
                if ok {
                    player = Some(p);
                }
            }
            match (l.voice, player) {
                (Voice::Music, Some(p)) => {
                    p.set_volume(self.settings.music_gain());
                    self.music = Some(p);
                }
                (Voice::Loop(i), Some(p)) => {
                    p.set_volume(l.gain * amb);
                    self.loops.insert(i, (p, l.gain));
                }
                (Voice::OneShot(i), Some(p)) => {
                    p.set_volume(l.gain * amb);
                    self.emitter_voices.insert(i, p);
                }
                (Voice::Effect(_), Some(p)) => {
                    p.set_volume(l.gain * fx);
                    self.effects.push(p);
                }
                (Voice::Effect(n), None) => {
                    self.failed_effects.insert(n);
                }
                // Missing music is normal (classic zones only have MIDI); a missing emitter file is not retried.
                (Voice::Music, None) => {}
                (Voice::Loop(i) | Voice::OneShot(i), None) => {
                    self.failed.insert(i);
                }
            }
        }
    }

    /// Drive ambience. `listener` is the player in server coordinates; `night` selects the
    /// emitter's night slot. Never blocks: files are read by the loader thread.
    pub fn tick(&mut self, dt: f32, listener: [f32; 3], night: bool) {
        if self.loader.is_none() {
            return;
        }
        self.drain_loaded();
        let frame = self.ambient.tick(dt, listener, night);
        let amb = self.settings.ambient_gain();

        let live: HashSet<usize> = frame.loops.iter().map(|l| l.0).collect();
        self.loops.retain(|i, _| live.contains(i));
        for (i, name, gain) in frame.loops {
            if let Some((p, g)) = self.loops.get_mut(&i) {
                *g = gain;
                p.set_volume(gain * amb);
                continue;
            }
            let loading = self.pending.iter().filter(|v| matches!(v, Voice::Loop(_))).count();
            if self.failed.contains(&i) || self.pending.contains(&Voice::Loop(i)) || self.loops.len() + loading >= MAX_LOOPS {
                continue;
            }
            if let Some(path) = self.ogg_path(&name) {
                self.request(Voice::Loop(i), gain, path);
            }
        }

        self.emitter_voices.retain(|_, p| !p.empty());
        for (i, name, gain) in frame.one_shots {
            if gain * amb <= 0.0
                || self.failed.contains(&i)
                || self.emitter_voices.contains_key(&i)
                || self.pending.contains(&Voice::OneShot(i))
                || self.emitter_voices.len() >= MAX_ONE_SHOTS
            {
                continue;
            }
            if let Some(path) = self.ogg_path(&name) {
                self.request(Voice::OneShot(i), gain, path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("eqoxide-audio-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Run `tick` until `done` or two seconds pass.
    fn tick_until(a: &mut AudioSystem, done: impl Fn(&AudioSystem) -> bool) {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < end {
            a.tick(0.016, [0.0; 3], false);
            if done(a) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn headless_system_is_a_safe_noop() {
        let mut a = AudioSystem::without_device(std::env::temp_dir().join("eqoxide-no-such-assets"), AudioSettings::default());
        a.enter_zone("qeynos2");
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
    fn zone_names_are_vetted_before_they_become_paths() {
        for ok in ["anguish", "qeynos2", "the_nexus", "fear-2"] {
            assert!(is_safe_zone_name(ok), "{ok}");
        }
        for bad in ["", "..", "../x", "a/b", "a\\b", ".hidden", "a b", "é", &"z".repeat(65)] {
            assert!(!is_safe_zone_name(bad), "{bad}");
        }
        let mut a = AudioSystem::without_device(PathBuf::from("/x"), AudioSettings::default());
        a.loader = Some(Loader::spawn());
        a.enter_zone("../etc");
        assert!(a.zone.is_none(), "an unsafe zone must not become the current zone");
        assert!(a.pending.is_empty(), "and must not request any file");
    }

    fn fx_pending(a: &AudioSystem) -> usize {
        a.pending.iter().filter(|v| matches!(v, Voice::Effect(_))).count()
    }

    fn cue(number: u32, at: Option<[f32; 3]>) -> SoundCue {
        SoundCue { seq: 1, sound: CueSound::Number(number), at }
    }

    #[test]
    fn a_cue_is_looked_up_asked_for_once_and_remembered_when_its_file_is_missing() {
        let root = temp_root("cue");
        let common = root.join("sound").join("common");
        std::fs::create_dir_all(&common).unwrap();
        std::fs::write(common.join("sounds.json"), br#"{"sounds":{"118":"swing"},"animations":{}}"#).unwrap();
        let mut a = AudioSystem::without_device(root.clone(), AudioSettings::default());
        a.loader = Some(Loader::spawn());
        a.enter_zone("testzone");
        assert_eq!(a.table.name(118), Some("swing"));

        a.play_cue(&cue(999, None), [0.0; 3]);
        assert_eq!(fx_pending(&a), 0, "a number the table does not know requests nothing");

        a.play_cue(&cue(118, None), [0.0; 3]);
        assert!(a.pending.contains(&Voice::Effect(118)));
        a.play_cue(&cue(118, None), [0.0; 3]);
        assert_eq!(fx_pending(&a), 1, "not asked for twice while loading");

        tick_until(&mut a, |a| a.failed_effects.contains(&118)); // swing.ogg does not exist
        assert!(a.failed_effects.contains(&118));
        a.play_cue(&cue(118, None), [0.0; 3]);
        assert!(!a.pending.contains(&Voice::Effect(118)), "a file that would not load is not asked for again");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_cue_out_of_earshot_or_with_effects_muted_is_dropped() {
        let root = temp_root("cue-range");
        let common = root.join("sound").join("common");
        std::fs::create_dir_all(&common).unwrap();
        std::fs::write(common.join("sounds.json"), br#"{"sounds":{"118":"swing"}}"#).unwrap();
        let mut a = AudioSystem::without_device(root.clone(), AudioSettings::default());
        a.loader = Some(Loader::spawn());
        a.enter_zone("testzone");

        a.play_cue(&cue(118, Some([500.0, 0.0, 0.0])), [0.0; 3]);
        assert_eq!(fx_pending(&a), 0, "beyond the cut-off distance");
        a.play_cue(&cue(118, Some([30.0, 0.0, 0.0])), [0.0; 3]);
        assert!(a.pending.contains(&Voice::Effect(118)), "within range, attenuated but heard");

        a.reset();
        a.set_settings(AudioSettings { muted: true, ..Default::default() });
        a.play_cue(&cue(118, None), [0.0; 3]);
        assert_eq!(fx_pending(&a), 0, "muted");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn settings_are_clamped_on_the_way_in() {
        let mut a = AudioSystem::without_device(PathBuf::from("/x"), AudioSettings::default());
        a.set_settings(AudioSettings { master: 9.0, ..Default::default() });
        assert_eq!(a.settings().master, 1.0);
    }

    #[test]
    fn a_missing_emitter_file_is_asked_for_once_not_every_frame() {
        let root = temp_root("failed");
        let zone = root.join("sound").join("testzone");
        std::fs::create_dir_all(&zone).unwrap();
        std::fs::write(
            zone.join("emitters.json"),
            br#"{"zone":"testzone","emitters":[{"x":0,"y":0,"z":0,"radius":100,"type":0,
               "day":{"kind":"sound","name":"gone","looping":true},"night":{"kind":"none"}}]}"#,
        )
        .unwrap();
        let mut a = AudioSystem::without_device(root.clone(), AudioSettings::default());
        a.loader = Some(Loader::spawn());
        a.enter_zone("testzone");

        tick_until(&mut a, |a| a.failed.contains(&0));
        assert!(a.failed.contains(&0), "the unreadable file is remembered");
        assert!(a.pending.is_empty());
        for _ in 0..20 {
            a.tick(0.016, [0.0; 3], false);
        }
        assert!(a.pending.is_empty(), "and never requested again");

        a.leave_zone();
        assert!(a.failed.is_empty(), "a new zone starts with a clean slate");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_late_reply_for_a_previous_zone_is_dropped() {
        let root = temp_root("stale");
        let mut a = AudioSystem::without_device(root.clone(), AudioSettings::default());
        a.loader = Some(Loader::spawn());
        a.enter_zone("zone_a");
        a.enter_zone("zone_b"); // bumps the generation before zone_a's music reply is drained
        tick_until(&mut a, |a| a.pending.is_empty());
        assert!(a.pending.is_empty());
        assert!(a.music.is_none());
        let _ = std::fs::remove_dir_all(root);
    }
}
