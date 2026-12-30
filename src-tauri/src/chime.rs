//! The optional alert chime (Settings → General): two short notes made in
//! code and played from Rust. The notification itself never carries a sound
//! file: on Windows a file path as the toast's sound makes the toast silent.
//!
//! A machine with no sound device plays nothing and nothing fails.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rodio::source::{SineWave, Source};

/// The chime's notes: pitch in hertz and length in milliseconds.
const NOTES: [(f32, u64); 2] = [(880.0, 140), (1174.7, 220)];

/// How loud the chime is against full scale.
const VOLUME: f32 = 0.18;

static PLAYING: AtomicBool = AtomicBool::new(false);

/// Takes the one playing slot; `false` while a chime is still sounding, so
/// alerts that land together make one chime.
fn begin() -> bool {
    !PLAYING.swap(true, Ordering::SeqCst)
}

fn end() {
    PLAYING.store(false, Ordering::SeqCst);
}

fn sound() -> Result<(), String> {
    let mut sink = rodio::DeviceSinkBuilder::open_default_sink().map_err(|e| e.to_string())?;
    sink.log_on_drop(false);
    let player = rodio::Player::connect_new(sink.mixer());
    for (hz, ms) in NOTES {
        player.append(
            SineWave::new(hz)
                .take_duration(Duration::from_millis(ms))
                .amplify(VOLUME),
        );
    }
    player.sleep_until_end();
    Ok(())
}

/// Plays the chime on its own thread and returns at once.
pub fn play() {
    if !begin() {
        return;
    }
    let started = std::thread::Builder::new().name("chime".into()).spawn(|| {
        if let Err(err) = sound() {
            eprintln!("chime: {err}");
        }
        end();
    });
    if started.is_err() {
        end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_chime_waits_for_the_first_to_end() {
        assert!(begin());
        assert!(!begin(), "one chime at a time");
        end();
        assert!(begin());
        end();
    }
}
