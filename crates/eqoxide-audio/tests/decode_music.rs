//! Smoke test against a real baked track: run with
//! `EQ_MUSIC_OGG=/path/to/anguish.ogg cargo test -p eqoxide-audio --test decode_music -- --ignored --nocapture`.

use eqoxide_audio::LoopingFile;
use std::sync::Arc;

#[test]
#[ignore = "needs a real baked music file (EQ_MUSIC_OGG)"]
fn real_music_loops_past_its_end() {
    let path = std::env::var("EQ_MUSIC_OGG").expect("set EQ_MUSIC_OGG");
    let bytes: Arc<[u8]> = std::fs::read(&path).expect("read").into();
    let looped = LoopingFile::new(bytes).expect("decode");
    // A 100 s stereo track: pull 2.5x its length to cross the loop point twice.
    let want = 44_100usize * 2 * 250;
    let n = looped.take(want).count();
    assert_eq!(n, want, "loop ended early");
}
