//! Interface sounds and a soft background for the home screen.
//!
//! The interface sounds are short recordings from Kenney's "Interface Sounds"
//! pack (CC0), built into the binary and decoded once when the sound thread
//! starts, so playing one costs nothing but a copy. `scripts/sounds.sh` made
//! the files in `assets/sounds` from the pack.
//!
//! The background is made here, sample by sample: a few slow notes from a
//! pentatonic scale over a quiet low drone, chosen at random so it never
//! repeats. It is very quiet, fades in and out over about a second and a
//! half, and stops costing anything once it has faded out.
//!
//! One audio thread owns the output stream; `play` and `ambient` just send it
//! a message. `MOLCAJETE_MUTE` turns all of it off.

use std::{
    io::Cursor,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU8, Ordering},
        mpsc::{Sender, channel},
    },
    time::{Duration, Instant},
};

use rodio::{Decoder, OutputStreamBuilder, Source, buffer::SamplesBuffer};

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
    /// A move that went nowhere: the end of a row. The key click, quieter.
    Bump,
}

const SOUNDS: [(Sound, &[u8]); 9] = [
    (Sound::Move, include_bytes!("../assets/sounds/move.ogg")),
    (Sound::Shelf, include_bytes!("../assets/sounds/shelf.ogg")),
    (Sound::Select, include_bytes!("../assets/sounds/select.ogg")),
    (Sound::Back, include_bytes!("../assets/sounds/back.ogg")),
    (Sound::Open, include_bytes!("../assets/sounds/open.ogg")),
    (Sound::Close, include_bytes!("../assets/sounds/close.ogg")),
    (Sound::Key, include_bytes!("../assets/sounds/key.ogg")),
    (Sound::Notice, include_bytes!("../assets/sounds/notice.ogg")),
    (Sound::Error, include_bytes!("../assets/sounds/error.ogg")),
];

enum Message {
    Play(Sound),
    Ambient(bool),
}

static PLAYER: OnceLock<Option<Sender<Message>>> = OnceLock::new();

/// The least time between two plays of a sound that can come from a held
/// button: repeats arrive every 70 ms, and a tick each time machine-guns.
/// Plays that come sooner are dropped.
fn spacing(sound: Sound) -> Duration {
    match sound {
        Sound::Move | Sound::Shelf | Sound::Key => Duration::from_millis(90),
        // Held against the end of a row: a bump now and then, not a buzz.
        Sound::Bump => Duration::from_millis(400),
        _ => Duration::ZERO,
    }
}

/// When each spaced sound last played.
static LAST: Mutex<Vec<(Sound, Instant)>> = Mutex::new(Vec::new());

/// Whether `sound` may play at `now`, given when sounds last played; notes
/// the play if so.
fn due(last: &mut Vec<(Sound, Instant)>, sound: Sound, now: Instant) -> bool {
    let gap = spacing(sound);
    if gap.is_zero() {
        return true;
    }
    match last.iter_mut().find(|(played, _)| *played == sound) {
        Some((_, at)) if now.saturating_duration_since(*at) < gap => false,
        Some((_, at)) => {
            *at = now;
            true
        }
        None => {
            last.push((sound, now));
            true
        }
    }
}

pub fn play(sound: Sound) {
    let now = Instant::now();
    if due(&mut LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner()), sound, now) {
        send(Message::Play(sound));
    }
}

/// Turns the background on or off. Calling it again with the same value
/// does nothing.
pub fn ambient(on: bool) {
    send(Message::Ambient(on));
}

fn send(message: Message) {
    let player = PLAYER.get_or_init(|| {
        if std::env::var_os("MOLCAJETE_MUTE").is_some() {
            return None;
        }
        let (send, receive) = channel::<Message>();
        std::thread::Builder::new()
            .name("sound".into())
            .spawn(move || {
                let stream = match OutputStreamBuilder::open_default_stream() {
                    Ok(stream) => stream,
                    Err(error) => return eprintln!("molcajete: no sound: {error}"),
                };
                let sounds: Vec<(Sound, Decoded)> =
                    SOUNDS.iter().filter_map(|&(sound, bytes)| Some((sound, decode(bytes)?))).collect();
                let state = Arc::new(AtomicU8::new(STOPPED));
                let rate = stream.config().sample_rate();
                for message in receive {
                    match message {
                        Message::Play(sound) => {
                            let (sound, gain) = if sound == Sound::Bump { (Sound::Key, BUMP_GAIN) } else { (sound, 1.) };
                            if let Some((_, decoded)) = sounds.iter().find(|(name, _)| *name == sound) {
                                let samples = decoded.samples.clone();
                                stream.mixer().add(SamplesBuffer::new(decoded.channels, decoded.rate, samples).amplify(gain));
                            }
                        }
                        Message::Ambient(true) => {
                            // A background that is fading out picks up
                            // again; only start a new one if it had ended.
                            if state.swap(ON, Ordering::AcqRel) == STOPPED {
                                stream.mixer().add(Ambient::new(state.clone(), rate, seed()));
                            }
                        }
                        Message::Ambient(false) => {
                            let _ = state.compare_exchange(ON, FADING, Ordering::AcqRel, Ordering::Acquire);
                        }
                    }
                }
            })
            .ok()?;
        Some(send)
    });
    if let Some(player) = player {
        let _ = player.send(message);
    }
}

/// How loud the end-of-row bump is against the key click it reuses (-10 dB).
const BUMP_GAIN: f32 = 0.32;

struct Decoded {
    channels: u16,
    rate: u32,
    samples: Vec<f32>,
}

fn decode(bytes: &'static [u8]) -> Option<Decoded> {
    let decoder = Decoder::new(Cursor::new(bytes)).map_err(|error| eprintln!("molcajete: bad sound: {error}")).ok()?;
    let (channels, rate) = (decoder.channels(), decoder.sample_rate());
    let mut samples: Vec<f32> = decoder.collect();
    // Lossy coding leaves the first and last samples a little off zero,
    // enough to click. A millisecond fade at each end removes that.
    let fade = (rate as usize / 1000 * channels as usize).min(samples.len() / 2);
    let length = samples.len();
    for i in 0..fade {
        let scale = i as f32 / fade as f32;
        samples[i] *= scale;
        samples[length - 1 - i] *= scale;
    }
    Some(Decoded { channels, rate, samples })
}

fn seed() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    now.as_nanos() as u64 | 1
}

// What the background is doing, shared between the sound thread and the
// background itself. Only the background moves FADING to STOPPED, and only
// once it is silent, so the two never disagree on whether one is playing.
const STOPPED: u8 = 0;
const ON: u8 = 1;
const FADING: u8 = 2;

/// Loudest the background can ever get: -30 dBFS.
const AMBIENT_PEAK: f32 = 0.0316;
/// How long the background takes to fade in or out.
const AMBIENT_FADE: f32 = 1.5;
/// Notes that can sound at once, counting ones still dying away.
const VOICES: usize = 4;
/// Notes that can be near full strength at once. Notes start at least 2.5 s
/// apart and hold for a few seconds, so this is less than `VOICES`.
const LOUD_VOICES: f32 = 1.6;
/// Share of the peak the drone may use.
const DRONE_SHARE: f32 = 0.2;
/// Work that does not have to happen every sample (fades of the drone,
/// starting notes) happens once per this many samples.
const BLOCK: u32 = 64;

/// D major pentatonic from A3 to A5, in semitones from D4.
const SCALE: [i32; 11] = [-5, -3, 0, 2, 4, 7, 9, 12, 14, 16, 19];
const D4: f32 = 293.66;

/// A sine made by turning a point around a circle: a few multiplications a
/// sample instead of a call to `sin`.
#[derive(Clone, Copy, Default)]
struct Sine {
    x: f32,
    y: f32,
    cos: f32,
    sin: f32,
}

impl Sine {
    fn new(frequency: f32, rate: u32, phase: f32) -> Self {
        let step = std::f32::consts::TAU * frequency / rate as f32;
        Sine { x: phase.cos(), y: phase.sin(), cos: step.cos(), sin: step.sin() }
    }

    fn next(&mut self) -> f32 {
        let y = self.y;
        (self.x, self.y) = (self.x * self.cos - self.y * self.sin, self.x * self.sin + self.y * self.cos);
        y
    }

    /// Rounding slowly changes the radius; put it back to 1.
    fn settle(&mut self) {
        let scale = (self.x * self.x + self.y * self.y).sqrt().recip();
        self.x *= scale;
        self.y *= scale;
    }
}

/// One note: its tone and a smooth rise and fall.
#[derive(Clone, Copy, Default)]
struct Voice {
    playing: bool,
    /// The note, a copy a few cents sharp so the two beat slowly, and the
    /// octave above, quieter.
    tone: [Sine; 3],
    level: f32,
    /// Two one-pole smoothers in a row: the rise and fall come out S-shaped,
    /// with no corner that could click.
    rise: f32,
    fall: f32,
    first: f32,
    envelope: f32,
    /// Samples left before the note starts to fade.
    hold: u32,
}

/// Mix of the three parts of a voice's tone.
const TONE: [f32; 3] = [1.0, 0.5, 0.12];

impl Voice {
    fn next(&mut self) -> f32 {
        let (target, speed) = if self.hold > 0 {
            self.hold -= 1;
            (1.0, self.rise)
        } else {
            (0.0, self.fall)
        };
        self.first += (target - self.first) * speed;
        self.envelope += (self.first - self.envelope) * speed;
        let [a, b, c] = &mut self.tone;
        (a.next() * TONE[0] + b.next() * TONE[1] + c.next() * TONE[2]) * self.envelope * self.level
    }
}

/// The background: an endless mono `Source`.
struct Ambient {
    state: Arc<AtomicU8>,
    rate: u32,
    random: u64,
    /// Overall fade, 0 to 1, and how far it moves each sample.
    gain: f32,
    gain_step: f32,
    voices: [Voice; VOICES],
    /// Where the last note was in `SCALE`.
    step: usize,
    /// Blocks until the next note.
    wait: u32,
    /// Root, fifth and octave, each fading in and out on its own slow cycle.
    drone: [Sine; 3],
    drone_cycle: [Sine; 3],
    drone_level: [f32; 3],
    /// Samples into the current block.
    in_block: u32,
    done: bool,
}

/// Loudest a single voice may be, so that the loud voices plus the drone
/// stay under `AMBIENT_PEAK`.
const VOICE_LEVEL: f32 = AMBIENT_PEAK * (1.0 - DRONE_SHARE) / (LOUD_VOICES * (TONE[0] + TONE[1] + TONE[2]));
const DRONE_MIX: [f32; 3] = [0.45, 0.3, 0.25];

impl Ambient {
    fn new(state: Arc<AtomicU8>, rate: u32, seed: u64) -> Self {
        let mut ambient = Ambient {
            state,
            rate,
            random: seed,
            gain: 0.0,
            gain_step: 1.0 / (AMBIENT_FADE * rate as f32),
            voices: [Voice::default(); VOICES],
            step: 4,
            wait: 0,
            drone: [Sine::default(); 3],
            drone_cycle: [Sine::default(); 3],
            drone_level: [0.0; 3],
            in_block: 0,
            done: false,
        };
        let root = D4 / 4.0;
        let block_rate = rate / BLOCK;
        for (i, (frequency, period)) in [(root, 29.0), (root * 1.5, 41.0), (root * 2.0, 53.0)].into_iter().enumerate() {
            let phase = ambient.uniform(0.0, std::f32::consts::TAU);
            ambient.drone[i] = Sine::new(frequency, rate, 0.0);
            // Counted in blocks, not samples.
            ambient.drone_cycle[i] = Sine::new(1.0 / period, block_rate, phase);
        }
        ambient.step = ambient.below(SCALE.len());
        // The first note comes soon after the fade starts.
        ambient.wait = (0.6 * block_rate as f32) as u32;
        ambient
    }

    /// xorshift64*: plenty for picking notes.
    fn random(&mut self) -> u64 {
        self.random ^= self.random >> 12;
        self.random ^= self.random << 25;
        self.random ^= self.random >> 27;
        self.random.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn uniform(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * (self.random() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn below(&mut self, count: usize) -> usize {
        (self.random() % count as u64) as usize
    }

    /// Done once per block: the drone's slow swells, the overall fade
    /// finishing, and new notes.
    fn block(&mut self) {
        for i in 0..3 {
            let swell = 0.5 + 0.5 * self.drone_cycle[i].next();
            self.drone_level[i] = AMBIENT_PEAK * DRONE_SHARE * DRONE_MIX[i] * swell;
            self.drone[i].settle();
            self.drone_cycle[i].settle();
        }
        for voice in &mut self.voices {
            if voice.playing {
                voice.tone.iter_mut().for_each(Sine::settle);
                // A thousandth of its loudest is far below hearing here.
                if voice.hold == 0 && voice.envelope < 1e-3 {
                    voice.playing = false;
                }
            }
        }
        let fading = self.state.load(Ordering::Acquire) == FADING;
        if fading && self.gain <= 0.0 {
            if self.state.compare_exchange(FADING, STOPPED, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                self.done = true;
            }
            return;
        }
        if self.wait > 0 {
            self.wait -= 1;
            return;
        }
        let block_rate = (self.rate / BLOCK) as f32;
        // Walk up or down the scale by one or two notes, never staying put,
        // and turn back at the ends.
        let walk = [-2, -1, -1, 1, 1, 2][self.below(6)];
        let next = self.step as i32 + walk;
        let next = if next < 0 || next >= SCALE.len() as i32 { self.step as i32 - walk } else { next };
        self.step = next as usize;
        let strength = self.uniform(0.6, 1.0);
        self.start_note(self.step, strength);
        // Now and then a second note two steps up sounds with it.
        if self.below(5) == 0 && self.step + 2 < SCALE.len() {
            let strength = self.uniform(0.35, 0.6);
            self.start_note(self.step + 2, strength);
        }
        // Gaps of 2.5 to 7 seconds, and once in a while a longer rest.
        let mut gap = self.uniform(2.5, 7.0);
        if self.below(8) == 0 {
            gap += self.uniform(4.0, 9.0);
        }
        self.wait = (gap * block_rate) as u32;
    }

    fn start_note(&mut self, step: usize, strength: f32) {
        let Some(free) = self.voices.iter().position(|voice| !voice.playing) else {
            return;
        };
        let rate = self.rate as f32;
        let frequency = D4 * 2f32.powf(SCALE[step] as f32 / 12.0) * 2f32.powf(self.uniform(-3.0, 3.0) / 1200.0);
        let rise_time = self.uniform(1.2, 2.4);
        let fall_time = self.uniform(0.9, 1.5);
        let hold = (rise_time + self.uniform(0.8, 2.5)) * rate;
        let tau = std::f32::consts::TAU;
        let phases = [self.uniform(0.0, tau), self.uniform(0.0, tau), self.uniform(0.0, tau)];
        self.voices[free] = Voice {
            playing: true,
            tone: [
                Sine::new(frequency, self.rate, phases[0]),
                Sine::new(frequency * 1.0029, self.rate, phases[1]),
                Sine::new(frequency * 2.0, self.rate, phases[2]),
            ],
            level: VOICE_LEVEL * strength,
            // A rise time of T reaches about 90% in T, which is four time
            // constants for two smoothers in a row.
            rise: 1.0 - (-4.0 / (rise_time * rate)).exp(),
            fall: 1.0 - (-1.0 / (fall_time * rate)).exp(),
            first: 0.0,
            envelope: 0.0,
            hold: hold as u32,
        };
    }
}

impl Iterator for Ambient {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.in_block == 0 {
            self.block();
        }
        if self.done {
            return None;
        }
        self.in_block = (self.in_block + 1) % BLOCK;
        let on = self.state.load(Ordering::Relaxed) == ON;
        self.gain = if on { (self.gain + self.gain_step).min(1.0) } else { (self.gain - self.gain_step).max(0.0) };
        let mut out = 0.0;
        for (sine, level) in self.drone.iter_mut().zip(self.drone_level) {
            out += sine.next() * level;
        }
        for voice in &mut self.voices {
            if voice.playing {
                out += voice.next();
            }
        }
        // An S-shaped fade: it starts and ends gently.
        let gain = self.gain * self.gain * (3.0 - 2.0 * self.gain);
        // `LOUD_VOICES` makes this rare; the clamp makes sure of it.
        Some((out * gain).clamp(-AMBIENT_PEAK, AMBIENT_PEAK))
    }
}

impl Source for Ambient {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        1
    }

    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    //! Renders every sound and some background to measure their levels.
    //! Set MOLCAJETE_SOUND_OUT to a directory to also get WAV files.

    use super::*;

    fn db(value: f32) -> f32 {
        20.0 * value.max(1e-9).log10()
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0f32, |peak, sample| peak.max(sample.abs()))
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
    }

    /// The loudest 50 ms stretch, which is what an ear notices in a short sound.
    fn loudest_rms(samples: &[f32], rate: u32) -> f32 {
        let window = (rate / 20) as usize;
        if samples.len() <= window {
            return rms(samples);
        }
        samples.windows(window).step_by(window / 4).map(rms).fold(0., f32::max)
    }

    fn write_wav(name: &str, rate: u32, samples: &[f32]) {
        let Some(dir) = std::env::var_os("MOLCAJETE_SOUND_OUT") else {
            return;
        };
        let data: Vec<u8> =
            samples.iter().flat_map(|sample| ((sample.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + data.len() as u32).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend(1u16.to_le_bytes()); // PCM
        wav.extend(1u16.to_le_bytes()); // mono
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 2).to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(16u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((data.len() as u32).to_le_bytes());
        wav.extend(data);
        std::fs::write(std::path::Path::new(&dir).join(format!("{name}.wav")), wav).unwrap();
    }

    #[test]
    fn interface_sounds_are_quiet_and_clean() {
        for (sound, bytes) in SOUNDS {
            let decoded = decode(bytes).expect("decodes");
            let samples = &decoded.samples;
            assert_eq!((decoded.channels, decoded.rate), (1, 48_000), "{sound:?}");
            let (first, last) = (samples[0].abs(), samples[samples.len() - 1].abs());
            println!(
                "{sound:?}: {} ms, peak {:.1} dBFS, rms {:.1} dBFS, loudest 50 ms {:.1} dBFS, ends {:.1} / {:.1} dBFS",
                samples.len() * 1000 / 48_000,
                db(peak(samples)),
                db(rms(samples)),
                db(loudest_rms(samples, decoded.rate)),
                db(first),
                db(last),
            );
            assert!(db(peak(samples)) < -6.0, "{sound:?} peaks too high");
            assert!(first < 0.01 && last < 0.01, "{sound:?} would click");
            write_wav(&format!("{sound:?}").to_lowercase(), decoded.rate, samples);
        }
    }

    #[test]
    fn held_moves_tick_at_most_every_90_ms() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut last = Vec::new();
        // Repeats every 70 ms: every other one can tick.
        let ticks: Vec<u64> = (0..8).map(|n| n * 70).filter(|&ms| due(&mut last, Sound::Move, at(ms))).collect();
        assert_eq!(ticks, [0, 140, 280, 420]);
        // Other sounds keep their own time, and selecting is never held back.
        assert!(due(&mut last, Sound::Shelf, at(500)));
        assert!(due(&mut last, Sound::Select, at(500)));
        assert!(due(&mut last, Sound::Select, at(501)));
        assert!(due(&mut last, Sound::Bump, at(500)));
        assert!(!due(&mut last, Sound::Bump, at(800)));
        assert!(due(&mut last, Sound::Bump, at(900)));
    }

    #[test]
    fn ambient_is_quiet_and_fades() {
        let rate = 48_000;
        let state = Arc::new(AtomicU8::new(ON));
        let mut ambient = Ambient::new(state.clone(), rate, 12345);
        let playing: Vec<f32> = ambient.by_ref().take(30 * rate as usize).collect();
        state.store(FADING, Ordering::Release);
        let fading: Vec<f32> = ambient.by_ref().take(5 * rate as usize).collect();
        assert!(ambient.next().is_none(), "ends once faded");
        assert_eq!(state.load(Ordering::Acquire), STOPPED);
        let ended_after = fading.len() as f32 / rate as f32;
        // Largest jump between two samples, against the loudest the signal
        // gets: a click would show as a jump far above the rest.
        let all: Vec<f32> = playing.iter().chain(&fading).copied().collect();
        let jump = all.windows(2).map(|pair| (pair[1] - pair[0]).abs()).fold(0., f32::max);
        println!(
            "ambient: peak {:.1} dBFS, rms {:.1} dBFS, largest step {:.1} dBFS, silent {ended_after:.2} s after off",
            db(peak(&playing)),
            db(rms(&playing)),
            db(jump),
        );
        assert!(peak(&all) <= AMBIENT_PEAK);
        assert!(playing[0].abs() < 1e-6 && fading.last().unwrap().abs() < 1e-6);
        assert!((1.4..1.7).contains(&ended_after), "fade out took {ended_after} s");
        write_wav("ambient", rate, &all);

        // Ten minutes, to see the loudest it gets and how long it takes.
        let state = Arc::new(AtomicU8::new(ON));
        let started = std::time::Instant::now();
        let long = Ambient::new(state, rate, 999).take(600 * rate as usize).fold(0f32, |peak, sample| peak.max(sample.abs()));
        println!("ten minutes: peak {:.1} dBFS, rendered in {:?}", db(long), started.elapsed());
        assert!(long <= AMBIENT_PEAK);
    }
}
