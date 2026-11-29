//! Interface sounds, synthesized at start: short, soft, and nothing to license.
//!
//! One audio thread owns the output stream; `play` just sends it a name.

use std::sync::{
    OnceLock,
    mpsc::{Sender, channel},
};

use rodio::{OutputStreamBuilder, buffer::SamplesBuffer};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
    /// Focus moved to another tile or key.
    Move,
    /// Moved to another shelf.
    Shelf,
    /// Opened something.
    Select,
    Back,
    /// The keyboard slid in or out.
    Open,
    Close,
    /// A key typed on the keyboard.
    Key,
    /// A notice slid in.
    Notice,
    /// Something did not work.
    Error,
}

const RATE: u32 = 48_000;
/// Overall loudness. Interface sounds should sit well under whatever plays.
const VOLUME: f32 = 0.22;

static PLAYER: OnceLock<Option<Sender<Sound>>> = OnceLock::new();

pub fn play(sound: Sound) {
    let player = PLAYER.get_or_init(|| {
        if std::env::var_os("MOLCAJETE_MUTE").is_some() {
            return None;
        }
        let (send, receive) = channel::<Sound>();
        std::thread::Builder::new()
            .name("sound".into())
            .spawn(move || {
                let stream = match OutputStreamBuilder::open_default_stream() {
                    Ok(stream) => stream,
                    Err(error) => return eprintln!("molcajete: no sound: {error}"),
                };
                let sounds: Vec<(Sound, Vec<f32>)> = [
                    Sound::Move,
                    Sound::Shelf,
                    Sound::Select,
                    Sound::Back,
                    Sound::Open,
                    Sound::Close,
                    Sound::Key,
                    Sound::Notice,
                    Sound::Error,
                ]
                .into_iter()
                .map(|sound| (sound, synthesize(sound)))
                .collect();
                for sound in receive {
                    if let Some((_, samples)) = sounds.iter().find(|(name, _)| *name == sound) {
                        stream.mixer().add(SamplesBuffer::new(1, RATE, samples.clone()));
                    }
                }
            })
            .ok()?;
        Some(send)
    });
    if let Some(player) = player {
        let _ = player.send(sound);
    }
}

/// A note: frequency in Hz sliding to `to`, a length, a start delay, a
/// loudness, and how fast it fades (bigger is a shorter tail).
struct Note {
    from: f32,
    to: f32,
    start: f32,
    length: f32,
    loudness: f32,
    fade: f32,
}

fn note(from: f32, to: f32, start: f32, length: f32, loudness: f32, fade: f32) -> Note {
    Note { from, to, start, length, loudness, fade }
}

fn synthesize(sound: Sound) -> Vec<f32> {
    let notes = match sound {
        // A quiet, high tick.
        Sound::Move => vec![note(1760., 1650., 0., 0.045, 0.55, 70.)],
        Sound::Shelf => vec![note(1320., 1180., 0., 0.06, 0.55, 50.)],
        // Rising pair.
        Sound::Select => vec![note(660., 660., 0., 0.12, 0.7, 22.), note(990., 990., 0.06, 0.2, 0.7, 16.)],
        // Falling pair.
        Sound::Back => vec![note(880., 880., 0., 0.1, 0.6, 25.), note(587., 587., 0.05, 0.16, 0.6, 18.)],
        // Soft sweeps up and down.
        Sound::Open => vec![note(420., 900., 0., 0.16, 0.5, 14.)],
        Sound::Close => vec![note(900., 420., 0., 0.16, 0.5, 14.)],
        // A very short click.
        Sound::Key => vec![note(2600., 2200., 0., 0.025, 0.45, 140.)],
        // A small bell: a note and a fifth above, long tail.
        Sound::Notice => vec![note(1047., 1047., 0., 0.6, 0.55, 6.), note(1568., 1568., 0.09, 0.6, 0.45, 7.)],
        Sound::Error => vec![note(330., 300., 0., 0.18, 0.6, 14.), note(262., 240., 0.12, 0.24, 0.6, 12.)],
    };
    let length = notes.iter().map(|note| note.start + note.length).fold(0., f32::max);
    let count = (length * RATE as f32) as usize;
    let mut out = vec![0f32; count];
    for note in &notes {
        let first = (note.start * RATE as f32) as usize;
        let samples = (note.length * RATE as f32) as usize;
        let mut phase = 0f32;
        for i in 0..samples.min(count.saturating_sub(first)) {
            let t = i as f32 / RATE as f32;
            let progress = i as f32 / samples as f32;
            let frequency = note.from + (note.to - note.from) * progress;
            phase += frequency / RATE as f32 * std::f32::consts::TAU;
            // A few milliseconds of fade-in so nothing clicks, then an
            // exponential fade out.
            let attack = (t / 0.004).min(1.);
            let envelope = attack * (-t * note.fade).exp();
            // A sine with a little of its octave, for a rounder tone.
            let tone = phase.sin() + 0.25 * (phase * 2.).sin();
            out[first + i] += tone * envelope * note.loudness * VOLUME;
        }
    }
    out
}
