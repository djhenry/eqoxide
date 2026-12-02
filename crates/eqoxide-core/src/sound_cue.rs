//! Sound cues raised by game events (combat, spells) for the audio system to play (#226).
//!
//! `GameState` is published to the render thread as an immutable snapshot, so cues are not drained;
//! each carries a sequence number and the player keeps the last one it played (same scheme as the
//! `chat_events` feed). The queue is bounded, so a run that never plays them (headless) cannot grow it.
//!
//! Numbers are entries of the install's `soundassets.txt`, which the asset server bakes into
//! `sound/common/sounds.json` (number → file). They are the classic client's generic effects.

/// The sounds the client raises itself, by `soundassets.txt` number.
pub mod number {
    /// `SpelCast.WAV` — the player's own cast begins.
    pub const SPELL_CAST: u32 = 108;
    /// `SpelGdHt.WAV` — a beneficial spell lands.
    pub const SPELL_LANDS_GOOD: u32 = 109;
    /// `SpelHit1..4.WAV` — a harmful spell lands (the variant is picked per cue).
    pub const SPELL_LANDS_BAD: [u32; 4] = [110, 111, 112, 113];
    /// `Swing.WAV` — a melee swing that did not connect.
    pub const SWING: u32 = 118;
    /// `SwordBlk.WAV` — a blocked, parried, riposted or dodged attack.
    pub const BLOCKED: u32 = 120;
    /// `LevelUp.WAV`.
    pub const LEVEL_UP: u32 = 139;
    /// `FlshHit1/2.WAV` — a melee hit.
    pub const MELEE_HIT: [u32; 2] = [147, 148];
}

/// How many cues are kept; older ones are dropped.
pub const MAX_CUES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundCue {
    /// Increases with every cue pushed, starting at 1.
    pub seq: u64,
    /// A `soundassets.txt` number.
    pub number: u32,
    /// Where it sounds, in server coordinates; `None` plays it at full volume on the listener.
    pub at: Option<[f32; 3]>,
}

/// The cues the caller has not played yet, oldest first; `last_seen` is advanced past them. A
/// sequence that restarted lower (a new `GameState`, e.g. after a relog) is played from its start
/// rather than ignored until it catches up.
pub fn take_new(cues: &std::collections::VecDeque<SoundCue>, last_seen: &mut u64) -> Vec<SoundCue> {
    let Some(newest) = cues.back().map(|c| c.seq) else { return Vec::new() };
    if newest < *last_seen {
        *last_seen = 0;
    }
    let fresh: Vec<SoundCue> = cues.iter().filter(|c| c.seq > *last_seen).copied().collect();
    *last_seen = newest;
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn q(seqs: &[u64]) -> VecDeque<SoundCue> {
        seqs.iter().map(|&seq| SoundCue { seq, number: 1, at: None }).collect()
    }

    #[test]
    fn only_unseen_cues_are_returned_once() {
        let mut last = 0;
        assert_eq!(take_new(&q(&[1, 2, 3]), &mut last).len(), 3);
        assert_eq!(last, 3);
        assert!(take_new(&q(&[1, 2, 3]), &mut last).is_empty());
        let fresh = take_new(&q(&[2, 3, 4, 5]), &mut last);
        assert_eq!(fresh.iter().map(|c| c.seq).collect::<Vec<_>>(), vec![4, 5]);
    }

    #[test]
    fn a_restarted_sequence_plays_from_its_start() {
        let mut last = 40;
        assert_eq!(take_new(&q(&[1, 2]), &mut last).len(), 2);
        assert_eq!(last, 2);
    }

    #[test]
    fn an_empty_queue_changes_nothing() {
        let mut last = 7;
        assert!(take_new(&VecDeque::new(), &mut last).is_empty());
        assert_eq!(last, 7);
    }
}
